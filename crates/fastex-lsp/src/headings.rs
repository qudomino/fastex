//! The headings of a document. A command is a heading command when a trial of it
//! steps a counter as headings do or makes an entry of the outline; every call of
//! it is then a heading, also one that does neither.

use std::collections::{HashMap, HashSet};

use crate::analysis::{CALL_LINES, Event, Index, NameId, Origin, Pos};
use crate::structure::{OutlineEntry, depth};
use crate::syntax::brace_texts;

/// The registers a trial of a heading command stepped, and those it reset with them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub stepped: Vec<u16>,
    pub reset: Vec<u16>,
}

/// What a trial at group level `level` numbered as a heading: it added one, once and
/// at that level, to a register, and set others to zero. `before` gives the values
/// the registers had, the first for each being the one before the trial.
pub fn heading_of(events: &[Event], before: &[(u16, i32)], level: u16) -> Option<Heading> {
    let mut steps: Vec<(u16, Vec<(i32, u16)>)> = Vec::new();
    for e in events {
        let Event::Count { register, value, level, .. } = *e else { continue };
        match steps.iter_mut().find(|(r, _)| *r == register) {
            Some((_, values)) => values.push((value, level)),
            None => steps.push((register, vec![(value, level)])),
        }
    }
    let is_step = |register: u16, values: &[(i32, u16)]| {
        let before = before.iter().find(|(r, _)| *r == register).map_or(0, |&(_, v)| v);
        matches!(*values, [(value, at)] if at == level && value > 0 && value == before.max(0) + 1)
    };
    let is_reset =
        |values: &[(i32, u16)]| values.iter().all(|&(v, _)| v <= 0) && values.last().is_some_and(|l| l.0 == 0);
    let stepped: Vec<u16> = steps.iter().filter(|(r, values)| is_step(*r, values)).map(|s| s.0).collect();
    let reset: Vec<u16> = steps.iter().filter(|(_, values)| is_reset(values)).map(|s| s.0).collect();
    (!stepped.is_empty() && !reset.is_empty()).then_some(Heading { stepped, reset })
}

/// A call in the document's source with a brace group after it.
pub struct Call {
    pub name: NameId,
    pub origin: Origin,
    pub site: Pos,
    /// Where the group ends, and its text.
    end: Pos,
    argument: String,
}

impl Call {
    fn holds(&self, site: Pos) -> bool {
        site.file == self.site.file && self.site <= site && site <= self.end
    }
}

/// What the trials showed of the commands a document calls.
#[derive(Default)]
pub struct Known {
    /// Those that number their argument as a heading.
    pub numbering: HashMap<(NameId, Origin), Heading>,
    /// Those that make an entry of the declared outline.
    pub declaring: HashSet<(NameId, Origin)>,
}

/// The first brace group after `text`'s start with only spaces, bracketed runs and
/// single other characters before it, and the offset behind it.
fn first_group(text: &str) -> Option<(String, usize)> {
    let mut brackets = 0;
    for (i, c) in text.char_indices() {
        match c {
            '[' => brackets += 1,
            ']' if brackets > 0 => brackets -= 1,
            '{' if brackets == 0 => {
                let group = brace_texts(&text[i..]).into_iter().next()?;
                let from = i + 1 + text[i + 1..].find(group.as_str())?;
                return Some((group.clone(), from + group.len()));
            }
            _ if brackets > 0 || c.is_whitespace() => {}
            '\\' | '%' | '}' | '$' => return None,
            _ if c.is_alphanumeric() => return None,
            _ => {}
        }
    }
    None
}

/// The calls in the document's source that are followed by a brace group, each once,
/// in the order they were made. A command that begins a part of the document calls the
/// one its first group names, right behind that group: such a call is not among them.
pub fn calls_with_arguments(index: &Index) -> Vec<Call> {
    let mut seen: HashSet<Pos> = HashSet::new();
    let mut calls = Vec::new();
    let mut behind_beginning: Option<Pos> = None;
    for (time, site) in index.source_calls() {
        if !seen.insert(site) || behind_beginning == Some(site) {
            continue;
        }
        let Some(text) = index.text(site.file) else { continue };
        let after = text.between((site.line, site.column), (site.line + CALL_LINES, u32::MAX));
        let Some((argument, length)) = first_group(&after) else { continue };
        let Some(Event::Call { name, .. }) = index.analysis.events_in(time..time + 1).next() else { continue };
        let (line, column) = text.at(text.offset(site.line, site.column) + length);
        let end = Pos { file: site.file, line, column };
        if index.beginnings.contains(&site) {
            behind_beginning = Some(Pos { column: column + 1, ..end });
        }
        calls.push(Call { name, origin: index.origin_at(name, time), site, end, argument });
    }
    calls
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The commands in `known` of which a call stepped the counter of the heading: had it
/// been one, a declared outline would list it.
fn omitted_from_declared(
    index: &Index,
    calls: &[Call],
    known: &HashMap<(NameId, Origin), Heading>,
) -> HashSet<(NameId, Origin)> {
    let step = |e: Event| match e {
        Event::Count { register, value, site, .. } if value > 0 => Some((site, register)),
        _ => None,
    };
    let mut steps: Vec<(Pos, u16)> = index.analysis.events().filter_map(step).collect();
    steps.sort_unstable();
    let numbers_itself = |call: &&Call| {
        let from = steps.partition_point(|&(site, _)| site < call.site);
        let within = steps[from..].iter().take_while(|&&(site, _)| site <= call.end);
        known.get(&(call.name, call.origin)).is_some_and(|h| within.into_iter().any(|(_, r)| h.stepped.contains(r)))
    };
    calls.iter().filter(numbers_itself).map(|call| (call.name, call.origin)).collect()
}

/// The outline of the document's structure and, as entries without a number, the
/// others of its `calls` that are of the heading commands in `known`. A call is left out
/// when an entry made after it leads to it.
pub fn outline(index: &Index, calls: &[Call], known: &Known) -> Vec<OutlineEntry> {
    let Known { numbering, declaring } = known;
    let mut outline = index.structure().outline.clone();
    let declared = outline.iter().any(|e| !e.title.is_empty());
    let entry_of = |call: &Call| outline.iter().find(|e| call.holds(e.site));
    let mut parents: HashMap<u16, HashSet<u16>> = HashMap::new();
    for heading in numbering.values() {
        for &r in &heading.reset {
            parents.entry(r).or_default().extend(&heading.stepped);
        }
    }
    let nesting = |h: &Heading| h.stepped.iter().map(|&r| depth(r, &parents, &mut Vec::new())).max().unwrap_or(0);
    let mut declared_at: HashMap<(NameId, Origin), usize> = HashMap::new();
    let mut listed: Vec<(usize, usize)> = Vec::new();
    let mut renested: HashMap<Pos, usize> = HashMap::new();
    for call in calls {
        let Some(entry) = entry_of(call) else { continue };
        let command = (call.name, call.origin);
        let heading = numbering.get(&command);
        if !declared {
            renested.extend(heading.map(|h| (entry.site, nesting(h))));
        } else if heading.is_some() || declaring.contains(&command) {
            let depth = declared_at.entry(command).or_insert(entry.depth);
            *depth = entry.depth.min(*depth);
            listed.extend(heading.map(|h| (nesting(h), entry.depth)));
        }
    }
    let omitted = if declared { omitted_from_declared(index, calls, numbering) } else { HashSet::new() };
    let depth_of = |command: &(NameId, Origin)| {
        if let Some(&depth) = declared_at.get(command) {
            return Some(depth);
        }
        if omitted.contains(command) {
            return None;
        }
        let nested = nesting(numbering.get(command)?);
        let nearest = listed.iter().min_by_key(|(n, _)| n.abs_diff(nested));
        Some(nearest.map_or(nested, |&(n, depth)| (depth + nested).saturating_sub(n)))
    };
    let declared_after = |call: &Call| {
        let mut leading_here = outline.iter().filter_map(|e| e.leads_to).filter(|to| call.holds(to.site));
        leading_here.any(|to| index.material_in(to.made..to.declared).all(|site| call.holds(site)))
    };
    let mut others = Vec::new();
    for call in calls.iter().filter(|call| entry_of(call).is_none() && !declared_after(call)) {
        let Some(depth) = depth_of(&(call.name, call.origin)) else { continue };
        let title = one_line(&call.argument);
        others.push(OutlineEntry {
            site: call.site,
            end: call.end,
            depth,
            number: String::new(),
            title,
            leads_to: None,
        });
    }
    for entry in &mut outline {
        entry.depth = renested.get(&entry.site).copied().unwrap_or(entry.depth);
    }
    outline.extend(others);
    outline.sort_by_key(|e| e.site);
    outline
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(register: u16, value: i32, level: u16) -> Event {
        let site = Pos { file: 1, line: 1, column: 8 };
        Event::Count { register, value, level, site, end: site }
    }

    #[test]
    fn a_step_that_resets_others_is_a_heading() {
        let section = [count(1, 4, 1), count(2, -1, 2), count(2, 0, 2)];
        let heading = Heading { stepped: vec![1], reset: vec![2] };
        assert_eq!(heading_of(&section, &[(1, 3), (2, 5)], 1), Some(heading));
    }

    #[test]
    fn steps_alone_deeper_or_by_more_than_one_are_not() {
        assert_eq!(heading_of(&[count(1, 4, 1)], &[(1, 3)], 1), None, "a footnote");
        assert_eq!(heading_of(&[count(1, 1, 3), count(2, 0, 3)], &[(1, 0), (2, 0)], 1), None, "a loop in a group");
        assert_eq!(heading_of(&[count(1, 7, 1), count(2, 0, 1)], &[(1, 3), (2, 1)], 1), None, "an assignment");
        let twice = [count(1, 4, 1), count(1, 5, 1), count(2, 0, 1)];
        assert_eq!(heading_of(&twice, &[(1, 3), (2, 1)], 1), None, "two steps");
    }

    #[test]
    fn the_argument_is_the_first_group_after_a_star_or_brackets() {
        let group = |text: &str| first_group(text).map(|(g, _)| g);
        assert_eq!(group("{One}"), Some("One".into()));
        assert_eq!(group("*{Two \\emph{x}} {no}"), Some("Two \\emph{x}".into()));
        assert_eq!(group("[short {a}]\n  {Long}"), Some("Long".into()));
        assert_eq!(group(" text {no}"), None);
        assert_eq!(group("\\relax{no}"), None);
        assert_eq!(group("* and no group"), None);
    }
}
