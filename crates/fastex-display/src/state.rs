//! What applies to the items of a page beyond the page itself: the parameters that the
//! operator `gs` takes from `/ExtGState` dictionaries, and whether the item's layer
//! (optional content) is shown. Documents may write what this depends on as objects of
//! their own after the pages that name them, so a page can hold states that are still to
//! be read; [`read_objects`] reads them.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use serde::Serialize;

use crate::graphics::Matrix;
use crate::mask::{self, Mask, MaskIndex};
use crate::object::{Object, Parser};
use crate::{Item, Page};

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
    pub mask: Option<MaskIndex>,
    /// On a layer that is not shown.
    pub hidden: bool,
}

impl Parameters {
    pub fn after(self, before: Parameters) -> Parameters {
        Parameters {
            fill_opacity: self.fill_opacity.or(before.fill_opacity),
            stroke_opacity: self.stroke_opacity.or(before.stroke_opacity),
            mask: self.mask.or(before.mask),
            hidden: self.hidden || before.hidden,
        }
    }

    fn stroke_for_fill(self) -> Parameters {
        Parameters { fill_opacity: self.stroke_opacity, ..self }
    }
}

/// Where a dictionary is: in the object with this number, or in the entry with the name of
/// the dictionary there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub(crate) struct Place {
    number: i32,
    name: Option<Vec<u8>>,
}

impl Place {
    /// The place of the entry `name` of `dictionary`, unless it is right there.
    pub(crate) fn of(dictionary: &Object, name: &[u8]) -> Option<Place> {
        match dictionary {
            Object::Reference(number) => Some(Place { number: *number, name: Some(name.to_vec()) }),
            _ => match dictionary.get(name)? {
                Object::Reference(number) => Some(Place { number: *number, name: None }),
                _ => None,
            },
        }
    }

    /// The number of the object that is the dictionary.
    pub(crate) fn number(&self, objects: &mut Objects) -> Option<i32> {
        let Some(name) = &self.name else { return Some(self.number) };
        match objects.get(self.number)?.get(name)? {
            Object::Reference(number) => Some(*number),
            _ => None,
        }
    }

    fn dictionary(&self, objects: &mut Objects) -> Option<Rc<Object>> {
        let object = objects.get(self.number)?;
        let Some(name) = &self.name else { return Some(object) };
        objects.follow(object.get(name)?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
enum Source {
    Read(Parameters),
    /// With the matrix in force, which places a mask.
    Dictionary(Place, Matrix),
    Layer(Place),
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

/// The parameters in force in a state, and what it asks for that is not drawn.
type ReadState = (Parameters, Vec<String>);

/// Leaves out where the parameters come from.
impl Hash for State {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.parameters.hash(state);
    }
}

/// Entries of the dictionary that change how a page looks on a screen.
const NOT_DRAWN: [(&[u8], &str); 7] = [
    (b"LW", "line width"),
    (b"LC", "line cap"),
    (b"LJ", "line join"),
    (b"ML", "miter limit"),
    (b"D", "dash pattern"),
    (b"Font", "font"),
    (b"BM", "blend mode"),
];

fn is_initial(value: &Object) -> bool {
    matches!(value, Object::Name(n) if [&b"Normal"[..], b"Compatible", b"None"].contains(&&n[..]))
}

fn read(dictionary: &Object) -> (Parameters, Vec<String>) {
    let opacity = |key: &[u8]| dictionary.get(key).and_then(Object::number).map(Opacity::new);
    let parameters = Parameters {
        fill_opacity: opacity(b"ca"),
        stroke_opacity: opacity(b"CA"),
        mask: dictionary.get(b"SMask").filter(|mask| is_initial(mask)).map(|_| MaskIndex::NONE),
        hidden: false,
    };
    let unsupported = NOT_DRAWN
        .iter()
        .filter(|(key, _)| dictionary.get(key).is_some_and(|value| !is_initial(value)))
        .map(|(key, what)| format!("{what} of a graphics state (/{})", String::from_utf8_lossy(key)))
        .collect();
    (parameters, unsupported)
}

/// The number under which [`ObjectTexts`] have the entries of the document's catalog, which
/// no object has.
pub const CATALOG: i32 = 0;

/// What a document wrote as a PDF object.
#[derive(Clone, Debug)]
pub enum Content {
    /// Of a stream, this is its dictionary, the word `stream`, the end of a line and the
    /// content.
    Text(Arc<[u8]>),
    Form(Arc<Page>),
}

/// The contents of PDF objects by their numbers.
pub type ObjectTexts = HashMap<i32, Content>;

/// Reads PDF objects by their numbers, each at most once.
pub struct Objects<'a> {
    content: &'a mut dyn FnMut(i32) -> Option<Content>,
    read: HashMap<i32, Option<Rc<Object>>>,
    /// Which layers and combinations of layers are shown.
    shown: HashMap<i32, bool>,
    /// The patterns and forms that are being read, which must not contain themselves.
    open: Vec<i32>,
}

impl<'a> Objects<'a> {
    pub fn new(content: &'a mut dyn FnMut(i32) -> Option<Content>) -> Objects<'a> {
        Objects { content, read: HashMap::new(), shown: HashMap::new(), open: Vec::new() }
    }

    /// Runs `read` on what the object with this number contains.
    pub(crate) fn within(&mut self, number: i32, read: impl FnOnce(&mut Self)) {
        if !self.open.contains(&number) {
            self.open.push(number);
            read(self);
            self.open.pop();
        }
    }

    pub(crate) fn form(&mut self, number: i32) -> Option<Arc<Page>> {
        match (self.content)(number)? {
            Content::Form(page) => Some(page),
            Content::Text(_) => None,
        }
    }

    fn text(&mut self, number: i32) -> Option<Arc<[u8]>> {
        match (self.content)(number)? {
            Content::Text(text) => Some(text),
            Content::Form(_) => None,
        }
    }

    pub(crate) fn get(&mut self, number: i32) -> Option<Rc<Object>> {
        if let Some(object) = self.read.get(&number) {
            return object.clone();
        }
        let object = self.text(number).and_then(|text| match number {
            CATALOG => Some(Object::dictionary(&text)),
            _ => Parser::new(&text).object(),
        });
        self.read.entry(number).or_insert(object.map(Rc::new)).clone()
    }

    /// The dictionary and the content of the stream with this number.
    pub(crate) fn stream(&mut self, number: i32) -> Option<(Rc<Object>, Vec<u8>)> {
        let text = self.text(number)?;
        let mut parser = Parser::new(&text);
        let dictionary = parser.object()?;
        let content = parser.rest().trim_ascii_start().strip_prefix(b"stream\n")?;
        Some((Rc::new(dictionary), content.to_vec()))
    }

    fn follow(&mut self, object: &Object) -> Option<Rc<Object>> {
        match object {
            Object::Reference(number) => self.get(*number),
            object => Some(Rc::new(object.clone())),
        }
    }

    fn entry(&mut self, dictionary: &Object, key: &[u8]) -> Option<Rc<Object>> {
        self.follow(dictionary.get(key)?)
    }

    /// Whether the document's default configuration shows this layer.
    fn shows_layer(&mut self, number: i32) -> bool {
        let Some(catalog) = self.get(CATALOG) else { return true };
        let Some(layers) = self.entry(&catalog, b"OCProperties") else { return true };
        let Some(defaults) = self.entry(&layers, b"D") else { return true };
        let mut names = |key| self.entry(&defaults, key).is_some_and(|list| list.references().contains(&number));
        let (on, off) = (names(b"ON"), names(b"OFF"));
        let is_off = |base: &Object| matches!(base, Object::Name(name) if name == b"OFF");
        !off && (on || !defaults.get(b"BaseState").is_some_and(is_off))
    }

    /// Whether what belongs to the layer or to the combination of layers with this number
    /// is shown.
    fn shows(&mut self, number: i32) -> bool {
        if let Some(&shown) = self.shown.get(&number) {
            return shown;
        }
        let shown = self.read_whether_shown(number);
        self.shown.insert(number, shown);
        shown
    }

    fn read_whether_shown(&mut self, number: i32) -> bool {
        let Some(dictionary) = self.get(number) else { return true };
        let Some(members) = dictionary.get(b"OCGs") else { return self.shows_layer(number) };
        let mut members = match members {
            Object::Reference(member) => match self.get(*member).as_deref() {
                Some(Object::Array(_)) => self.get(*member).map(|list| list.references()).unwrap_or_default(),
                _ => vec![*member],
            },
            list => list.references(),
        }
        .into_iter()
        .map(|member| self.shows_layer(member))
        .peekable();
        if members.peek().is_none() {
            return true;
        }
        match dictionary.get(b"P") {
            Some(Object::Name(policy)) if policy == b"AllOn" => members.all(|on| on),
            Some(Object::Name(policy)) if policy == b"AnyOff" => members.any(|on| !on),
            Some(Object::Name(policy)) if policy == b"AllOff" => members.all(|on| !on),
            _ => members.any(|on| on),
        }
    }
}

/// Whether the page refers to objects.
pub fn refers_to_objects(page: &Page) -> bool {
    !page.states.is_empty() || !page.patterns.is_empty()
}

/// Reads what `pages` have in `objects`, and leaves a page alone that has nothing new.
pub fn read_objects(pages: &mut [Arc<Page>], objects: &mut Objects) {
    for page in pages.iter_mut().filter(|page| refers_to_objects(page)) {
        let (states, masks) = page.read_states(objects);
        let is_known =
            |(state, read): (&State, &ReadState)| (state.parameters, &state.unsupported) == (read.0, &read.1);
        if masks != page.masks || !page.states.iter().zip(&states).all(is_known) {
            Arc::make_mut(page).set_states(states, masks);
        }
        let patterns = page.resolved_patterns(objects);
        if patterns != page.patterns {
            Arc::make_mut(page).patterns = patterns;
        }
    }
}

impl Page {
    /// The parameters in force in this state, as far as something set them.
    pub fn parameters(&self, state: StateIndex) -> Parameters {
        state.0.checked_sub(1).and_then(|i| self.states.get(i as usize)).map_or(Parameters::default(), |s| s.parameters)
    }

    /// Reads what this page has in `objects`.
    pub(crate) fn resolve(&mut self, objects: &mut Objects) {
        let (states, masks) = self.read_states(objects);
        self.set_states(states, masks);
        self.patterns = self.resolved_patterns(objects);
    }

    /// The state after `gs` with this name from the `/ExtGState` entry `states` of the
    /// resources, where `matrix` is in force, or `None` if they have no such name.
    pub(crate) fn state_after(
        &mut self,
        before: StateIndex,
        states: &Object,
        name: &[u8],
        matrix: Matrix,
    ) -> Option<StateIndex> {
        let in_force = self.parameters(before);
        if let Some(place) = Place::of(states, name) {
            let source = Source::Dictionary(place, matrix);
            return Some(self.push_state(State { before, source, parameters: in_force, unsupported: Vec::new() }));
        }
        let dictionary = states.get(name)?;
        let (set, mut unsupported) = read(dictionary);
        if set.mask.is_none() && dictionary.get(b"SMask").is_some() {
            unsupported.push("soft mask that is not in an object of its own".to_string());
        }
        let parameters = set.after(in_force);
        let (before, set) = if self.is_read(before) { (StateIndex::INITIAL, parameters) } else { (before, set) };
        Some(self.intern_state(State { before, source: Source::Read(set), parameters, unsupported }))
    }

    /// The state `before` on this layer.
    pub(crate) fn on_layer(&mut self, before: StateIndex, layer: &Place) -> StateIndex {
        let source = Source::Layer(layer.clone());
        let parameters = self.parameters(before);
        self.intern_state(State { before, source, parameters, unsupported: Vec::new() })
    }

    /// Whether the item is on no layer that is hidden.
    pub fn shows(&self, item: &Item) -> bool {
        !self.parameters(item.state).hidden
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
        match self.states.iter().position(|s| *s == state) {
            Some(known) => StateIndex(known as u32 + 1),
            None => self.push_state(state),
        }
    }

    fn push_state(&mut self, state: State) -> StateIndex {
        self.states.push(state);
        StateIndex(self.states.len() as u32)
    }

    fn is_read(&self, state: StateIndex) -> bool {
        let state = state.0.checked_sub(1).map(|i| &self.states[i as usize]);
        state.is_none_or(|s| s.before == StateIndex::INITIAL && matches!(s.source, Source::Read(_)))
    }

    fn set_states(&mut self, states: Vec<ReadState>, masks: Vec<Mask>) {
        for (state, read) in self.states.iter_mut().zip(states) {
            (state.parameters, state.unsupported) = read;
        }
        self.masks = masks;
    }

    /// What the page's states are with those read that are in `objects`, and their masks.
    fn read_states(&self, objects: &mut Objects) -> (Vec<ReadState>, Vec<Mask>) {
        let mut resolved: Vec<ReadState> = Vec::with_capacity(self.states.len());
        let mut masks = Vec::new();
        let mut dictionaries: HashMap<&Place, Option<Rc<Object>>> = HashMap::new();
        for state in &self.states {
            let before = state.before.0.checked_sub(1).map(|i| resolved[i as usize].0).unwrap_or_default();
            let (set, unsupported) = match &state.source {
                Source::Read(set) => (*set, state.unsupported.clone()),
                Source::StrokeForFill => (before.stroke_for_fill(), Vec::new()),
                Source::Dictionary(place, matrix) => {
                    let dictionary = dictionaries.entry(place).or_insert_with(|| place.dictionary(objects)).clone();
                    let (mut set, mut unsupported) = dictionary.as_deref().map(read).unwrap_or_default();
                    let entry = dictionary.and_then(|dictionary| objects.entry(&dictionary, b"SMask"));
                    match entry.filter(|entry| !is_initial(entry)).map(|entry| mask::read(&entry, *matrix, objects)) {
                        Some(Ok(mask)) => {
                            unsupported.extend(mask.not_drawn().map(str::to_string));
                            masks.push(mask);
                            set.mask = Some(MaskIndex(masks.len() as u32));
                        }
                        Some(Err(what)) => unsupported.push(what.to_string()),
                        None => {}
                    }
                    (set, unsupported)
                }
                Source::Layer(place) => {
                    let number = place.number(objects);
                    let hidden = number.is_some_and(|number| !objects.shows(number));
                    let layer = number.and_then(|number| objects.get(number));
                    let expression = layer.filter(|layer| layer.get(b"VE").is_some());
                    let unsupported = expression.map(|_| "visibility expression of layers (/VE)".to_string());
                    (Parameters { hidden, ..Parameters::default() }, unsupported.into_iter().collect())
                }
            };
            resolved.push((set.after(before), unsupported));
        }
        (resolved, masks)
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
        let half = page.state_after(StateIndex::INITIAL, &states, b"half", Matrix::IDENTITY).unwrap();
        let both = page.state_after(half, &states, b"line", Matrix::IDENTITY).unwrap();
        assert_eq!(opacities(&page, half), [Some(0.5), None]);
        assert_eq!(opacities(&page, both), [Some(0.5), Some(0.25)]);
        assert_eq!(page.state_after(half, &states, b"other", Matrix::IDENTITY), None);
        for _ in 0..3 {
            let half_again = page.state_after(both, &states, b"half", Matrix::IDENTITY).unwrap();
            assert_eq!(half_again, both, "states that set the same are one");
        }
    }

    #[test]
    fn layers_are_shown_as_the_default_configuration_says() {
        let mut page = Page::new(1, 1);
        let properties = object(b"<</a 5 0 R /b 6 0 R /any 7 0 R /none 8 0 R>>");
        let states = [&b"a"[..], b"b", b"any", b"none"]
            .map(|name| page.on_layer(StateIndex::INITIAL, &Place::of(&properties, name).unwrap()));
        let mut shown = |defaults: &str| {
            let catalog = "/OCProperties <</OCGs [5 0 R 6 0 R] /D 9 0 R>>";
            let mut text = |number| {
                let text = match number {
                    CATALOG => catalog,
                    5 | 6 => "<</Type /OCG>>",
                    7 => "<</Type /OCMD /OCGs [5 0 R 6 0 R]>>",
                    8 => "<</Type /OCMD /OCGs 10 0 R /P /AllOff /VE [/Not 5 0 R]>>",
                    9 => defaults,
                    10 => "[5 0 R 6 0 R]",
                    _ => return None,
                };
                Some(Content::Text(Arc::from(text.as_bytes())))
            };
            page.resolve(&mut Objects::new(&mut text));
            states.map(|state| !page.parameters(state).hidden)
        };
        assert_eq!(shown("<<>>"), [true, true, true, false]);
        assert_eq!(shown("<</OFF [6 0 R]>>"), [true, false, true, false]);
        assert_eq!(shown("<</BaseState /OFF /ON 10 0 R>>"), [true, true, true, false]);
        assert_eq!(shown("<</BaseState /OFF>>"), [false, false, false, true]);
        assert_eq!(page.not_drawn().collect::<Vec<_>>(), ["visibility expression of layers (/VE)"]);
    }

    #[test]
    fn states_are_read_from_objects_that_come_later() {
        let mut page = Page::new(1, 1);
        let half = page.state_after(StateIndex::INITIAL, &object(b"5 0 R"), b"half", Matrix::IDENTITY).unwrap();
        let line = page.state_after(half, &object(b"<</line 6 0 R>>"), b"line", Matrix::IDENTITY).unwrap();
        assert_eq!(opacities(&page, line), [None, None]);

        let mut outer = Page::new(1, 1);
        outer.state_after(StateIndex::INITIAL, &object(b"<</x <</ca 0>>>>"), b"x", Matrix::IDENTITY).unwrap();
        let offset = outer.import_states(&page);
        let mut text = |number| {
            let text = match number {
                5 => &b"<</half 7 0 R>>"[..],
                6 => b"<</CA .25 /BM /Multiply /SMask /None>>",
                7 => b"<</ca .5>>",
                _ => return None,
            };
            Some(Content::Text(Arc::from(text)))
        };
        for (page, state) in [(&mut page, line), (&mut outer, line.moved(offset))] {
            page.resolve(&mut Objects::new(&mut text));
            assert_eq!(opacities(page, state), [Some(0.5), Some(0.25)]);
            assert_eq!(page.states[state.0 as usize - 1].unsupported, ["blend mode of a graphics state (/BM)"]);
            let (missing, _) = page.read_states(&mut Objects::new(&mut |_| None));
            assert_eq!(missing[state.0 as usize - 1].0.stroke_opacity, None);
        }
    }
}
