//! What a build says about the structure of a document: its numbering, its
//! outline, its groups and the assignments its files make.

use std::collections::{BTreeMap, HashMap, HashSet};

use rustc_hash::FxHashSet;

use crate::analysis::{Event, Index, MeaningId, NameId, Pos};

/// A global assignment to a count register at a document site.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub register: u16,
    pub value: i32,
    level: u16,
    pub site: Pos,
    pub end: Pos,
}

#[derive(Clone, Debug)]
pub struct OutlineEntry {
    pub site: Pos,
    pub end: Pos,
    pub depth: usize,
    pub number: String,
    pub title: String,
    pub leads_to: Option<Destination>,
}

/// The destination in the PDF that an entry of a declared outline leads to.
#[derive(Clone, Copy, Debug)]
pub struct Destination {
    pub site: Pos,
    /// When the destination was made, and when the entry was after that.
    pub made: u32,
    pub declared: u32,
}

/// The parts of the record that describe a document's structure, by file.
pub struct Structure {
    /// The steps of the registers the document numbers things with.
    pub steps: Vec<Step>,
    /// The control sequence last defined to be each count register.
    pub register_names: HashMap<u32, NameId>,
    pub outline: Vec<OutlineEntry>,
    /// The groups opened and closed over several lines of a file: the site of the
    /// command that opened each, and the read positions then and at its end.
    pub groups: HashMap<u32, Vec<(Pos, Pos, Pos)>>,
    /// How far the engine had read the file when it did what a call at a site
    /// caused, where that is on a later line: the end of what the call collected.
    pub reach: HashMap<Pos, Pos>,
    /// The assignments made at a site in the file, other than by a call of the name
    /// assigned: for each name, site and call the first one.
    pub assignments: HashMap<u32, Vec<NamedAt>>,
}

/// An assignment to `name` at `site`, where the last macro read before was at `call`.
#[derive(Clone, Copy, Debug)]
pub struct NamedAt {
    pub name: NameId,
    pub site: Pos,
    pub call: Option<Pos>,
    pub meaning: MeaningId,
}

impl Structure {
    pub fn new(index: &Index) -> Structure {
        let analysis = &index.analysis;
        let mut called: FxHashSet<(NameId, Pos)> = FxHashSet::default();
        let documents: FxHashSet<u32> =
            (1..=analysis.files.len() as u32).filter(|&file| analysis.is_document(file)).collect();
        let in_document = |site: Pos| documents.contains(&site.file);
        let mut register_names: HashMap<u32, NameId> = HashMap::new();
        let mut name_register = |name: NameId, meaning: MeaningId| {
            if let Some((kind, n)) = &analysis.meaning(meaning).register
                && &**kind == "count"
            {
                register_names.insert(*n, name);
            }
        };
        for &(name, meaning) in &analysis.initial {
            name_register(name, meaning);
        }
        let mut open: HashMap<u16, (Pos, Pos)> = HashMap::new();
        let mut groups: HashMap<u32, Vec<(Pos, Pos, Pos)>> = HashMap::new();
        let mut values: HashMap<u16, i32> = HashMap::new();
        let mut steps: Vec<Step> = Vec::new();
        let mut reach: HashMap<Pos, Pos> = HashMap::new();
        for e in analysis.events() {
            if let Event::Lookup { site, end, .. }
            | Event::Count { site, end, .. }
            | Event::Group { open: true, site, at: end, .. } = e
                && site.file == end.file
                && site.line < end.line
                && in_document(site)
            {
                let furthest = reach.entry(site).or_insert(end);
                *furthest = end.max(*furthest);
            }
            match e {
                Event::Call { name, site, .. } if in_document(site) => {
                    called.insert((name, site));
                }
                Event::Define { name, meaning, .. } => name_register(name, meaning),
                Event::Count { register, value, level, site, end } if in_document(site) => {
                    if values.insert(register, value) != Some(value) || value <= 0 {
                        steps.push(Step { register, value, level, site, end });
                    }
                }
                Event::Group { open: true, level, site, at } => {
                    open.insert(level, (site, at));
                }
                Event::Group { open: false, level, at, .. } => {
                    if let Some((site, from)) = open.remove(&level)
                        && site.file == at.file
                        && from.line < at.line
                    {
                        groups.entry(at.file).or_default().push((site, from, at));
                    }
                }
                _ => {}
            }
        }
        let numbering = numbering_registers(&steps);
        steps.retain(|s| numbering.contains(&s.register));
        let mut assignments: HashMap<u32, Vec<NamedAt>> = HashMap::new();
        let mut known: FxHashSet<(NameId, Pos, Option<Pos>)> = FxHashSet::default();
        let mut call = None;
        for e in analysis.events() {
            match e {
                Event::Call { site, .. } => call = Some(site),
                Event::Define { name, site, meaning, implicit: false, .. }
                    if in_document(site) && !called.contains(&(name, site)) && known.insert((name, site, call)) =>
                {
                    assignments.entry(site.file).or_default().push(NamedAt { name, site, call, meaning });
                }
                _ => {}
            }
        }
        let mut outline = declared_outline(index);
        if outline.is_empty() {
            outline = numbered_outline(index, &steps);
        }
        Structure { steps, register_names, outline, groups, reach, assignments }
    }
}

/// The outline the document declares with `\pdfoutline`, each entry at the call
/// behind it. None when it was declared all at once, away from the document's text.
fn declared_outline(index: &Index) -> Vec<OutlineEntry> {
    let analysis = &index.analysis;
    let mut outline: Vec<OutlineEntry> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (time, e) in index.declared_outline() {
        let Event::Outline { count, title, target, site } = e else { continue };
        while open.last() == Some(&0) {
            open.pop();
        }
        if let Some(left) = open.last_mut() {
            *left -= 1;
        }
        let written_from = index.written_from(site);
        let declared = if written_from.is_some() { index.call_behind(site) } else { Some(time) };
        let site = written_from.unwrap_or(site);
        if index.is_source(site.file) {
            let title = pdf_string(analysis.string(title));
            let destination = target.and_then(|target| index.destination(target));
            let both = destination.zip(declared).filter(|&((made, _), declared)| made < declared);
            let leads_to = both.map(|((made, site), declared)| Destination { site, made, declared });
            outline.push(OutlineEntry { site, end: site, depth: open.len(), number: String::new(), title, leads_to });
        }
        open.push(count.unsigned_abs() as usize);
    }
    outline.sort_by_key(|o| o.site);
    let sites = outline.chunk_by(|a, b| a.site == b.site).count();
    if sites * 2 <= outline.len() {
        outline.clear();
    }
    outline
}

/// The numbered structure: count steps at document sites at the shallowest
/// group level among registers that reset one another, numbered by the values of
/// the registers above them.
fn numbered_outline(index: &Index, steps: &[Step]) -> Vec<OutlineEntry> {
    let mut parents: HashMap<u16, HashSet<u16>> = HashMap::new();
    let mut by_site: BTreeMap<Pos, Vec<&Step>> = BTreeMap::new();
    for s in steps {
        by_site.entry(s.site).or_default().push(s);
    }
    for at_site in by_site.values() {
        for a in at_site.iter().filter(|a| a.value > 0) {
            for b in at_site.iter().filter(|b| b.register != a.register && b.value == 0) {
                parents.entry(b.register).or_default().insert(a.register);
            }
        }
    }
    let structural: HashSet<u16> =
        parents.keys().copied().chain(parents.values().flat_map(|p| p.iter().copied())).collect();
    let within = |s: &&Step| structural.contains(&s.register) && s.value > 0;
    let Some(shallowest) = steps.iter().filter(within).map(|s| s.level).min() else { return Vec::new() };
    let depths: HashMap<u16, usize> = structural.iter().map(|&r| (r, depth(r, &parents, &mut Vec::new()))).collect();
    let mut values: HashMap<u16, i32> = HashMap::new();
    let mut entries = Vec::new();
    for s in steps {
        values.insert(s.register, s.value);
        if !within(&s) || s.level != shallowest || index.beginnings.contains(&s.site) {
            continue;
        }
        let mut chain = vec![s.register];
        while let Some(p) =
            parents.get(&chain[chain.len() - 1]).and_then(|ps| ps.iter().max_by_key(|p| (depths[p], **p)))
            && !chain.contains(p)
        {
            chain.push(*p);
        }
        let number: Vec<String> = chain.iter().rev().map(|r| values.get(r).copied().unwrap_or(0).to_string()).collect();
        entries.push(OutlineEntry {
            site: s.site,
            end: s.end,
            depth: depths[&s.register],
            number: number.join("."),
            title: String::new(),
            leads_to: None,
        });
    }
    entries.dedup_by(|b, a| a.site == b.site && a.depth == b.depth);
    entries
}

/// The length of the longest chain of registers above `register`.
pub(crate) fn depth(register: u16, parents: &HashMap<u16, HashSet<u16>>, below: &mut Vec<u16>) -> usize {
    if below.contains(&register) {
        return 0;
    }
    below.push(register);
    let above = parents.get(&register).into_iter().flatten();
    let depth = above.map(|&p| 1 + depth(p, parents, below)).max().unwrap_or(0);
    below.pop();
    depth
}
/// The registers a document uses to number things: at each site they step by
/// one at most once, and otherwise are only reset to zero or below.
fn numbering_registers(steps: &[Step]) -> HashSet<u16> {
    let mut previous: HashMap<u16, i32> = HashMap::new();
    let mut increments: HashMap<(u16, Pos), usize> = HashMap::new();
    let mut disqualified = HashSet::new();
    let mut seen = HashSet::new();
    for &Step { register: r, value: v, site, .. } in steps {
        seen.insert(r);
        let before = previous.insert(r, v);
        if v <= 0 {
            continue;
        }
        let stepped = match before {
            None => v == 1,
            Some(b) => v == b + 1 || b <= 0 && v == 1,
        };
        let count = increments.entry((r, site)).or_default();
        *count += 1;
        if !stepped || *count > 1 {
            disqualified.insert(r);
        }
    }
    seen.retain(|r| !disqualified.contains(r));
    seen
}

/// The text of a PDF string: its octal escapes are bytes, and those are UTF-16
/// after a byte order mark (PDF 32000-1, 7.9.2.2).
fn pdf_string(source: &str) -> String {
    let mut bytes: Vec<u8> = Vec::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let digits = rest.get(1..4).filter(|d| c == '\\' && d.bytes().all(|b| (b'0'..b'8').contains(&b)));
        match digits.and_then(|d| u8::from_str_radix(d, 8).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &rest[4..];
            }
            None => {
                rest = &rest[c.len_utf8()..];
                if c != '\\' {
                    bytes.extend(c.encode_utf8(&mut [0; 4]).bytes());
                }
            }
        }
    }
    match bytes.strip_prefix(&[0xfe, 0xff]) {
        Some(text) => {
            let units = text.as_chunks::<2>().0.iter().map(|&unit| u16::from_be_bytes(unit));
            char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
        }
        None => String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::analysis::{Analysis, MeaningInfo, MeaningKind};

    #[test]
    fn pdf_strings_are_decoded() {
        assert_eq!(pdf_string(r"Plain \(text\)"), "Plain (text)");
        assert_eq!(pdf_string(r"\376\377\000A\000\040\003\261"), "A \u{3b1}");
        assert_eq!(pdf_string(r"caf\351"), "caf\u{e9}");
    }

    #[test]
    fn an_assignment_is_listed_once_for_each_name_site_and_call() {
        let at = |line| Pos { file: 1, line, column: 4 };
        let define = |name, line, meaning| Event::Define { name, site: at(line), level: 1, meaning, implicit: false };
        let call = |line| Event::Call { name: 0, site: at(line), math: false };
        let info = MeaningInfo {
            text: "".into(),
            kind: MeaningKind::Macro,
            math_only: false,
            atom: None,
            params: None,
            register: None,
            refs: Vec::new(),
            only_refs: false,
            csname_patterns: Vec::new(),
        };
        let events = [
            call(1),
            define(1, 1, 0),
            define(1, 1, 1),
            define(2, 1, 1),
            define(1, 2, 1),
            call(3),
            define(1, 1, 1),
            define(0, 3, 1),
            call(1),
            define(1, 1, 1),
        ];
        let index = Index::new(Analysis {
            files: vec!["/d/main.tex".into()],
            dir: "/d".into(),
            record: events.into_iter().collect(),
            names: ["call", "one", "two"].map(Arc::from).to_vec(),
            names_of: vec![0, 1, 2],
            meanings: vec![Some(Arc::new(info)); 2],
            ..Analysis::default()
        });
        let listed: Vec<_> =
            index.structure().assignments[&1].iter().map(|a| (a.name, a.site, a.call.unwrap(), a.meaning)).collect();
        assert_eq!(listed, [(1, at(1), at(1), 0), (2, at(1), at(1), 1), (1, at(2), at(1), 1), (1, at(1), at(3), 1),]);
    }
}
