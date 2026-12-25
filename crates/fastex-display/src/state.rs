//! What the operator `gs` sets: parameters of the graphics state that a document keeps in
//! `/ExtGState` dictionaries. Documents may write these dictionaries as objects of their
//! own after the pages that name them, so a page can hold states that are still to be
//! read; [`Page::resolved_states`] reads them.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use serde::Serialize;

use crate::Page;
use crate::object::{Object, Parser};

/// Index into [`Page::states`], offset by one; 0 is the state in which a page or group
/// begins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct StateIndex(pub u32);

impl StateIndex {
    pub const INITIAL: StateIndex = StateIndex(0);
}

/// An opacity from 0 to 1 in steps of 1/65535.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Opacity(u16);

impl Opacity {
    pub const OPAQUE: Opacity = Opacity(u16::MAX);

    pub fn new(value: f32) -> Opacity {
        Opacity((value.clamp(0.0, 1.0) * u16::MAX as f32).round() as u16)
    }

    pub fn get(self) -> f32 {
        self.0 as f32 / u16::MAX as f32
    }
}

/// The parameters that are drawn. One that is `None` is as it was before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct Parameters {
    pub fill_opacity: Option<Opacity>,
    pub stroke_opacity: Option<Opacity>,
}

impl Parameters {
    pub fn after(self, before: Parameters) -> Parameters {
        Parameters {
            fill_opacity: self.fill_opacity.or(before.fill_opacity),
            stroke_opacity: self.stroke_opacity.or(before.stroke_opacity),
        }
    }

    fn stroke_for_fill(self) -> Parameters {
        Parameters { fill_opacity: self.stroke_opacity, ..self }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
enum Source {
    Read(Parameters),
    /// The object with this number is the dictionary itself, or one that has it under the
    /// name.
    Object {
        number: i32,
        name: Option<Vec<u8>>,
    },
    /// The state before, with its opacity of strokes also for fills.
    StrokeForFill,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct State {
    before: StateIndex,
    source: Source,
    /// All parameters in force, as far as they have been read.
    pub parameters: Parameters,
    /// What the dictionary asks for that is not drawn.
    pub unsupported: Vec<String>,
}

/// Leaves out where the parameters come from.
impl Hash for State {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parameters.hash(state);
    }
}

/// Entries of the dictionary that change how a page looks on a screen.
const NOT_DRAWN: [(&[u8], &str); 8] = [
    (b"LW", "line width"),
    (b"LC", "line cap"),
    (b"LJ", "line join"),
    (b"ML", "miter limit"),
    (b"D", "dash pattern"),
    (b"Font", "font"),
    (b"BM", "blend mode"),
    (b"SMask", "soft mask"),
];

fn read(dictionary: &Object) -> (Parameters, Vec<String>) {
    let opacity = |key: &[u8]| dictionary.get(key).and_then(Object::number).map(Opacity::new);
    let parameters = Parameters { fill_opacity: opacity(b"ca"), stroke_opacity: opacity(b"CA") };
    let is_initial =
        |value: &Object| matches!(value, Object::Name(n) if [&b"Normal"[..], b"Compatible", b"None"].contains(&&n[..]));
    let unsupported = NOT_DRAWN
        .iter()
        .filter(|(key, _)| dictionary.get(key).is_some_and(|value| !is_initial(value)))
        .map(|(key, what)| format!("{what} of a graphics state (/{})", String::from_utf8_lossy(key)))
        .collect();
    (parameters, unsupported)
}

/// The texts of PDF objects by their numbers.
pub type ObjectTexts = HashMap<i32, Arc<[u8]>>;

/// Reads PDF objects by their numbers, each at most once.
pub struct Objects<'a> {
    text: &'a mut dyn FnMut(i32) -> Option<Arc<[u8]>>,
    read: HashMap<i32, Option<Rc<Object>>>,
}

impl<'a> Objects<'a> {
    pub fn new(text: &'a mut dyn FnMut(i32) -> Option<Arc<[u8]>>) -> Objects<'a> {
        Objects { text, read: HashMap::new() }
    }

    fn get(&mut self, number: i32) -> Option<Rc<Object>> {
        let text = &mut self.text;
        self.read.entry(number).or_insert_with(|| Parser::new(&text(number)?).object().map(Rc::new)).clone()
    }
}

/// Reads what `pages` have in `objects`, and leaves a page alone that has nothing new.
pub fn read_objects(pages: &mut [Arc<Page>], objects: &mut Objects) {
    for page in pages.iter_mut().filter(|page| !page.states.is_empty()) {
        let states = page.resolved_states(objects);
        if states != page.states {
            Arc::make_mut(page).states = states;
        }
    }
}

impl Source {
    fn named(states: &Object, name: &[u8]) -> Option<(Source, Vec<String>)> {
        let object = |number, name| Some((Source::Object { number, name }, Vec::new()));
        match states {
            Object::Reference(number) => object(*number, Some(name.to_vec())),
            _ => match states.get(name)? {
                Object::Reference(number) => object(*number, None),
                dictionary => {
                    let (parameters, unsupported) = read(dictionary);
                    Some((Source::Read(parameters), unsupported))
                }
            },
        }
    }
}

fn read_from(objects: &mut Objects, number: i32, name: Option<&[u8]>) -> Option<(Parameters, Vec<String>)> {
    let object = objects.get(number)?;
    let Some(name) = name else { return Some(read(&object)) };
    match object.get(name)? {
        Object::Reference(number) => Some(read(&*objects.get(*number)?)),
        dictionary => Some(read(dictionary)),
    }
}

impl Page {
    /// The parameters in force in this state, as far as something set them.
    pub fn parameters(&self, state: StateIndex) -> Parameters {
        state.0.checked_sub(1).and_then(|i| self.states.get(i as usize)).map_or(Parameters::default(), |s| s.parameters)
    }

    /// The state after `gs` with this name from the `/ExtGState` entry `states` of the
    /// resources, or `None` if they have no such name.
    pub(crate) fn state_after(&mut self, before: StateIndex, states: &Object, name: &[u8]) -> Option<StateIndex> {
        let (source, unsupported) = Source::named(states, name)?;
        let in_force = self.parameters(before);
        let state = match source {
            Source::Read(set) if self.is_read(before) => {
                let parameters = set.after(in_force);
                State { before: StateIndex::INITIAL, source: Source::Read(parameters), parameters, unsupported }
            }
            Source::Read(set) => State { before, source, parameters: set.after(in_force), unsupported },
            _ => State { before, source, parameters: in_force, unsupported },
        };
        Some(self.intern_state(state))
    }

    /// The state for a filled area that a PDF file draws as a line.
    pub(crate) fn stroke_for_fill(&mut self, before: StateIndex) -> StateIndex {
        if before == StateIndex::INITIAL {
            return before;
        }
        let parameters = self.parameters(before).stroke_for_fill();
        self.intern_state(State { before, source: Source::StrokeForFill, parameters, unsupported: Vec::new() })
    }

    fn intern_state(&mut self, state: State) -> StateIndex {
        let known = self.states.iter().position(|s| *s == state);
        let index = known.unwrap_or_else(|| {
            self.states.push(state);
            self.states.len() - 1
        });
        StateIndex(index as u32 + 1)
    }

    fn is_read(&self, state: StateIndex) -> bool {
        let state = state.0.checked_sub(1).map(|i| &self.states[i as usize]);
        state.is_none_or(|s| s.before == StateIndex::INITIAL && matches!(s.source, Source::Read(_)))
    }

    /// The page's states with those read that are in `objects`.
    fn resolved_states(&self, objects: &mut Objects) -> Vec<State> {
        let mut resolved: Vec<State> = Vec::with_capacity(self.states.len());
        for state in &self.states {
            let before = state.before.0.checked_sub(1).map(|i| resolved[i as usize].parameters).unwrap_or_default();
            let (set, unsupported) = match &state.source {
                Source::Read(set) => (*set, state.unsupported.clone()),
                Source::StrokeForFill => (before.stroke_for_fill(), Vec::new()),
                Source::Object { number, name } => read_from(objects, *number, name.as_deref()).unwrap_or_default(),
            };
            resolved.push(State { parameters: set.after(before), unsupported, ..state.clone() });
        }
        resolved
    }

    /// Adds the states of `from`, whose indices from then on are higher by the result.
    pub(crate) fn import_states(&mut self, from: &Page) -> u32 {
        let offset = self.states.len() as u32;
        self.states.extend(from.states.iter().map(|state| {
            let before = state.before.moved(offset);
            State { before, ..state.clone() }
        }));
        offset
    }
}

impl StateIndex {
    pub(crate) fn moved(self, offset: u32) -> StateIndex {
        if self == StateIndex::INITIAL { self } else { StateIndex(self.0 + offset) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opacities(page: &Page, state: StateIndex) -> [Option<f32>; 2] {
        let p = page.parameters(state);
        [p.fill_opacity, p.stroke_opacity].map(|o| o.map(|o| (o.get() * 100.0).round() / 100.0))
    }

    fn object(text: &[u8]) -> Object {
        Parser::new(text).object().unwrap()
    }

    #[test]
    fn a_state_keeps_what_the_next_one_does_not_set() {
        let mut page = Page::new(1, 1);
        let states = object(b"<</half <</ca .5>> /line <</CA .25>>>>");
        let half = page.state_after(StateIndex::INITIAL, &states, b"half").unwrap();
        let both = page.state_after(half, &states, b"line").unwrap();
        assert_eq!(opacities(&page, half), [Some(0.5), None]);
        assert_eq!(opacities(&page, both), [Some(0.5), Some(0.25)]);
        assert_eq!(page.state_after(half, &states, b"other"), None);
        for _ in 0..3 {
            let half_again = page.state_after(both, &states, b"half").unwrap();
            assert_eq!(half_again, both, "states that set the same are one");
        }
    }

    #[test]
    fn states_are_read_from_objects_that_come_later() {
        let mut page = Page::new(1, 1);
        let half = page.state_after(StateIndex::INITIAL, &object(b"5 0 R"), b"half").unwrap();
        let line = page.state_after(half, &object(b"<</line 6 0 R>>"), b"line").unwrap();
        assert_eq!(opacities(&page, line), [None, None]);

        let mut outer = Page::new(1, 1);
        outer.state_after(StateIndex::INITIAL, &object(b"<</x <</ca 0>>>>"), b"x").unwrap();
        let offset = outer.import_states(&page);
        let mut text = |number| {
            let text = match number {
                5 => &b"<</half 7 0 R>>"[..],
                6 => b"<</CA .25 /BM /Multiply /SMask /None>>",
                7 => b"<</ca .5>>",
                _ => return None,
            };
            Some(Arc::from(text))
        };
        for (page, state) in [(&mut page, line), (&mut outer, line.moved(offset))] {
            page.states = page.resolved_states(&mut Objects::new(&mut text));
            assert_eq!(opacities(page, state), [Some(0.5), Some(0.25)]);
            assert_eq!(page.states[state.0 as usize - 1].unsupported, ["blend mode of a graphics state (/BM)"]);
            let missing = page.resolved_states(&mut Objects::new(&mut |_| None));
            assert_eq!(missing[state.0 as usize - 1].parameters.stroke_opacity, None);
        }
    }
}
