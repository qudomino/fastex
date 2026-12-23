//! What a build tells the language server: the engine's record of the run (see
//! fastex-core's `provenance` module) with names, meanings and files spelt out,
//! and an index over it that answers "what was in force here".

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub type NameId = u32;
pub type MeaningId = u32;

/// A place in a file the build read: `file` indexes [`Analysis::files`] from 1
/// (0 is no file), `line` counts from 1 and `column` is a byte offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pos {
    pub file: u32,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageKind {
    Error,
    Overfull,
    Underfull,
    Terminal,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpenKind {
    Input,
    Read,
    Image,
}

/// One entry of the engine's record; see fastex-core's `provenance::Event`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Define { name: NameId, site: Pos, level: u16, meaning: MeaningId, implicit: bool },
    Restore { name: NameId, retained: bool },
    Catcodes { at: Pos, table: u32 },
    Line { file: u32, line: u32 },
    Call { name: NameId, site: Pos, math: bool },
    Lookup { name: NameId, site: Pos, end: Pos, defined: bool },
    Open { path: u32, kind: OpenKind, site: Pos, end: Pos },
    Write { file: u32, hash: u64, site: Pos },
    Message { kind: MessageKind, text: u32, site: Pos, end: Pos, stack: u32 },
    Math { at: Pos, entering: bool },
    Count { register: u16, value: i32, level: u16, site: Pos, end: Pos },
    Group { open: bool, level: u16, site: Pos, at: Pos },
    Outline { count: i32, title: u32, site: Pos },
}

/// What a meaning is, from TeX's command codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeaningKind {
    Undefined,
    Relax,
    Macro,
    /// A primitive under its own name or under another.
    Primitive,
    /// `\countdef` and the like: a register of the kind `\count`, `\dimen`, …
    Register,
    /// `\chardef` and `\mathchardef`.
    CharCode,
    Font,
    /// A character token given by `\let`.
    Character,
}

/// A macro's parameter text: for each parameter, whether it is undelimited (the
/// next parameter or the body follows it directly).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Params {
    pub text: String,
    pub undelimited: Vec<bool>,
}

#[derive(Clone, Debug)]
pub struct MeaningInfo {
    /// What `\meaning` gives, shortened for long macros.
    pub text: Arc<str>,
    pub kind: MeaningKind,
    /// TeX accepts the token only in math mode.
    pub math_only: bool,
    pub params: Option<Params>,
    /// For registers: the register's kind (`count`, `dimen`, …) and number.
    pub register: Option<(Arc<str>, u32)>,
    /// For macros: the control sequences the body names, in order.
    pub refs: Vec<NameId>,
    /// For macros: the names the body builds with `\csname` around one of its
    /// parameters, as (prefix, suffix).
    pub csname_patterns: Vec<NamePattern>,
}

/// A name built as `prefix + argument + suffix`.
pub type NamePattern = (Arc<str>, Arc<str>);

/// What the pages say about the source, supplied by the host.
pub trait Typeset: Send + Sync {
    /// The text typeset from material whose source lies in `file` from
    /// `from` to `to` (each a line and a byte column), in reading order.
    fn text_in(&self, file: &Path, from: (u32, u32), to: (u32, u32)) -> Option<String>;
    /// The first page (counting from 1) with material from that range.
    fn page_of(&self, file: &Path, from: (u32, u32), to: (u32, u32)) -> Option<usize>;
    /// An SVG image of the page region that material from that range covers.
    fn svg_of(&self, file: &Path, from: (u32, u32), to: (u32, u32)) -> Option<String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BibliographyProgram {
    Bibtex,
    Biber,
}

/// What BibTeX and biber report in the same way for every style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BibliographyProblem {
    /// No database has an entry with the key.
    MissingEntry,
    /// The key belongs to an earlier entry too.
    RepeatedEntry,
    #[default]
    Other,
}

/// Something BibTeX or biber said about the document's bibliography.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BibliographyMessage {
    /// An error rather than a warning.
    pub error: bool,
    pub text: String,
    /// The database, style or `.aux` file it is about, and the line reached there.
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
    /// The citation key it is about.
    pub key: Option<String>,
    pub problem: BibliographyProblem,
    /// biber's number for the part of the document it is about.
    pub section: u32,
    /// The text of the line, when that is in a file the document wrote.
    pub written: Option<String>,
}

/// A line the document wrote for BibTeX or biber.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WrittenCommand {
    /// The file's name as the document gives it.
    pub file: String,
    pub text: String,
    /// The keys or the databases it names.
    pub arguments: Vec<String>,
    /// biber's number for the part of the document it is about.
    pub section: u32,
}

/// One of the document's bibliographies.
#[derive(Clone, Debug)]
pub struct Bibliography {
    pub program: BibliographyProgram,
    /// What the last run said.
    pub messages: Vec<BibliographyMessage>,
    /// The databases, in the order they are read, with the text the last run read.
    pub databases: Vec<(PathBuf, Arc<str>)>,
    /// What cites entries, and what names the databases, in the files the last build wrote.
    pub citations: Vec<WrittenCommand>,
    pub naming: Vec<WrittenCommand>,
}

/// A build's record, in terms the language server can use on any thread.
#[derive(Default)]
pub struct Analysis {
    pub generation: u64,
    pub main: PathBuf,
    pub dir: PathBuf,
    /// Absolute paths, by file index minus one.
    pub files: Vec<PathBuf>,
    /// The text the build read for every file in the document's directory.
    pub sources: HashMap<PathBuf, Arc<str>>,
    pub names: Vec<Arc<str>>,
    pub meanings: Vec<MeaningInfo>,
    pub events: Vec<Event>,
    pub catcodes: Vec<Arc<[u8; 256]>>,
    pub strings: Vec<Arc<str>>,
    pub stacks: Vec<Arc<[Pos]>>,
    /// The meanings in force when the run began, from the format.
    pub initial: Vec<(NameId, MeaningId)>,
    /// Where the format assigned the initial meanings, when it recorded that.
    pub initial_sites: HashMap<NameId, (PathBuf, u32, u32)>,
    pub initial_catcodes: Option<Arc<[u8; 256]>>,
    pub typeset: Option<Arc<dyn Typeset>>,
    /// The bibliographies the build asked for.
    pub bibliographies: Vec<Bibliography>,
}

impl Analysis {
    pub fn file(&self, file: u32) -> Option<&Path> {
        self.files.get((file as usize).checked_sub(1)?).map(PathBuf::as_path)
    }

    pub fn name(&self, name: NameId) -> &str {
        &self.names[name as usize]
    }

    pub fn string(&self, i: u32) -> &str {
        &self.strings[i as usize]
    }

    /// Whether `file` is part of the document rather than of TeX's library.
    pub fn is_document(&self, file: u32) -> bool {
        self.file(file).is_some_and(|p| p.starts_with(&self.dir))
    }
}

/// Which assignment gave a control sequence its meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The meaning it had when the run began.
    Initial,
    /// The `Define` entry at this index of [`Analysis::events`].
    Assigned(u32),
    Undefined,
}

/// A name a call built from one of its brace-group arguments, as
/// `prefix + argument + suffix`.
#[derive(Clone, Debug)]
pub struct ArgumentUse {
    /// The macro read from the source whose expansion built the name.
    pub command: NameId,
    pub argument: Arc<str>,
    pub prefix: Arc<str>,
    pub suffix: Arc<str>,
    /// The name had a meaning when it was built.
    pub defined: bool,
    /// The site of the call, and the name built.
    pub site: Pos,
    pub name: NameId,
    /// The index of the lookup in [`Analysis::events`].
    pub event: u32,
}

/// A control sequence's assignment in force with its level, and those its
/// groups saved, as TeX's save stack holds them.
type SaveState = ((Origin, u16), Vec<(Origin, u16)>);

/// An index over an [`Analysis`] built once per build.
pub struct Index {
    pub analysis: Arc<Analysis>,
    pub name_ids: HashMap<Arc<str>, NameId>,
    initial: HashMap<NameId, MeaningId>,
    /// For each control sequence, the run times from which each assignment was
    /// in force, in order.
    timelines: HashMap<NameId, Vec<(u32, Origin)>>,
    /// For each file, its lines in order with the time each was first loaded.
    lines: HashMap<u32, Vec<(u32, u32)>>,
    catcodes: Vec<(u32, u32)>,
    pub files: HashMap<PathBuf, u32>,
    pub argument_uses: Vec<ArgumentUse>,
    /// For each macro called from a file, how often in math mode and how often not.
    pub call_modes: HashMap<NameId, (usize, usize)>,
    /// Every name, sorted, for finding the names with a prefix.
    pub sorted_names: Vec<(Arc<str>, NameId)>,
    /// The indices into [`Index::argument_uses`] of each argument's uses.
    pub uses_of_argument: HashMap<Arc<str>, Vec<u32>>,
    /// The arguments each command was given.
    pub arguments_of: HashMap<NameId, Vec<Arc<str>>>,
    /// The extensions of the files in the document's directory each command's calls opened.
    pub opened_extensions: HashMap<NameId, HashSet<String>>,
    /// The names the format or a file outside the document's directory assigned.
    pub assigned_in_library: HashSet<NameId>,
}

impl Index {
    pub fn new(analysis: Arc<Analysis>) -> Index {
        let name_ids = analysis.names.iter().enumerate().map(|(i, n)| (n.clone(), i as NameId)).collect();
        let initial: HashMap<NameId, MeaningId> = analysis.initial.iter().copied().collect();
        let mut timelines: HashMap<NameId, Vec<(u32, Origin)>> = HashMap::new();
        let mut states: HashMap<NameId, SaveState> = HashMap::new();
        let mut lines: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
        let mut catcodes = Vec::new();
        let mut call_modes: HashMap<NameId, (usize, usize)> = HashMap::new();
        let mut opened_extensions: HashMap<NameId, HashSet<String>> = HashMap::new();
        let mut last_call = None;
        let start = |name: NameId| {
            let origin = if initial.contains_key(&name) { Origin::Initial } else { Origin::Undefined };
            ((origin, 1u16), Vec::new())
        };
        for (i, e) in analysis.events.iter().enumerate() {
            let t = i as u32;
            match *e {
                Event::Define { name, level, .. } => {
                    let (current, saved) = states.entry(name).or_insert_with(|| start(name));
                    if level > 1 && current.1 != level {
                        saved.push(*current);
                    }
                    *current = (Origin::Assigned(t), level);
                    timelines.entry(name).or_default().push((t, current.0));
                }
                Event::Restore { name, retained } => {
                    let (current, saved) = states.entry(name).or_insert_with(|| start(name));
                    let popped = saved.pop();
                    if !retained && let Some(p) = popped {
                        *current = p;
                        timelines.entry(name).or_default().push((t, current.0));
                    }
                }
                Event::Line { file, line } => {
                    let l = lines.entry(file).or_default();
                    if !l.iter().any(|&(n, _)| n == line) {
                        l.push((line, t));
                    }
                }
                Event::Catcodes { table, .. } => catcodes.push((t, table)),
                Event::Open { path, .. } => {
                    let path = Path::new(analysis.string(path));
                    if let Some(command) = last_call
                        && path.starts_with(&analysis.dir)
                        && let Some(ext) = path.extension()
                    {
                        opened_extensions.entry(command).or_default().insert(ext.to_string_lossy().into_owned());
                    }
                }
                Event::Call { name, math, .. } => {
                    last_call = Some(name);
                    let modes = call_modes.entry(name).or_default();
                    if math {
                        modes.0 += 1;
                    } else {
                        modes.1 += 1;
                    }
                }
                _ => {}
            }
        }
        for l in lines.values_mut() {
            l.sort_unstable();
        }
        let files = analysis.files.iter().enumerate().map(|(i, p)| (p.clone(), i as u32 + 1)).collect();
        let argument_uses = argument_uses(&analysis);
        let mut uses_of_argument: HashMap<Arc<str>, Vec<u32>> = HashMap::new();
        let mut arguments_of: HashMap<NameId, Vec<Arc<str>>> = HashMap::new();
        for (i, u) in argument_uses.iter().enumerate() {
            uses_of_argument.entry(u.argument.clone()).or_default().push(i as u32);
            let args = arguments_of.entry(u.command).or_default();
            if !args.contains(&u.argument) {
                args.push(u.argument.clone());
            }
        }
        let mut assigned_in_library: HashSet<NameId> = initial.keys().copied().collect();
        for e in &analysis.events {
            if let Event::Define { name, site, implicit: false, .. } = *e
                && !analysis.is_document(site.file)
            {
                assigned_in_library.insert(name);
            }
        }
        let mut sorted_names: Vec<(Arc<str>, NameId)> =
            analysis.names.iter().enumerate().map(|(i, n)| (n.clone(), i as NameId)).collect();
        sorted_names.sort();
        Index {
            analysis,
            name_ids,
            initial,
            timelines,
            lines,
            catcodes,
            files,
            argument_uses,
            call_modes,
            sorted_names,
            uses_of_argument,
            arguments_of,
            opened_extensions,
            assigned_in_library,
        }
    }

    pub fn name_id(&self, name: &str) -> Option<NameId> {
        self.name_ids.get(name).copied()
    }

    pub fn file_id(&self, path: &Path) -> Option<u32> {
        self.files.get(path).copied()
    }

    /// The run time at which the engine had read `file` up to `line` and
    /// `column`: the entries recorded before then happened before that text was
    /// tokenised. Lines never read take the time of the nearest earlier line
    /// that was, or of the file's last line.
    pub fn time_at(&self, file: u32, line: u32, column: u32) -> Option<u32> {
        let lines = self.lines.get(&file)?;
        let i = lines.partition_point(|&(l, _)| l <= line);
        let (found, t) = match i.checked_sub(1) {
            Some(i) => lines[i],
            None => lines[0],
        };
        if found != line {
            return Some(self.end_of_line(t));
        }
        let events = &self.analysis.events;
        let mut time = t + 1;
        for (j, e) in events.iter().enumerate().skip(t as usize + 1) {
            if matches!(e, Event::Line { .. }) {
                break;
            }
            match position_of(e) {
                Some(p) if p.file == file && p.line == line => {
                    if p.column > column {
                        break;
                    }
                    time = j as u32 + 1;
                }
                _ => {}
            }
        }
        Some(time)
    }

    fn end_of_line(&self, t: u32) -> u32 {
        let events = &self.analysis.events;
        let next = events.iter().skip(t as usize + 1).position(|e| matches!(e, Event::Line { .. }));
        next.map_or(events.len() as u32, |n| t + 1 + n as u32)
    }

    /// The assignment in force for `name` at run time `time`.
    pub fn origin_at(&self, name: NameId, time: u32) -> Origin {
        let base = if self.initial.contains_key(&name) { Origin::Initial } else { Origin::Undefined };
        let Some(timeline) = self.timelines.get(&name) else { return base };
        let i = timeline.partition_point(|&(t, _)| t < time);
        match i.checked_sub(1) {
            Some(i) => timeline[i].1,
            None => base,
        }
    }

    pub fn meaning_of(&self, name: NameId, origin: Origin) -> Option<&MeaningInfo> {
        let id = match origin {
            Origin::Initial => *self.initial.get(&name)?,
            Origin::Assigned(i) => match self.analysis.events[i as usize] {
                Event::Define { meaning, .. } => meaning,
                _ => return None,
            },
            Origin::Undefined => return None,
        };
        self.analysis.meanings.get(id as usize)
    }

    /// The names that start with `prefix`.
    pub fn names_with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, NameId)> + 'a {
        let start = self.sorted_names.partition_point(|(n, _)| &**n < prefix);
        self.sorted_names[start..].iter().take_while(move |(n, _)| n.starts_with(prefix)).map(|(n, id)| (&**n, *id))
    }

    /// Whether `name` has a meaning other than undefined and `\relax` at `time`.
    pub fn is_defined(&self, name: NameId, time: u32) -> bool {
        let origin = self.origin_at(name, time);
        self.meaning_of(name, origin).is_some_and(|m| !matches!(m.kind, MeaningKind::Undefined | MeaningKind::Relax))
    }

    /// Every name with a meaning other than undefined at `time`.
    pub fn defined_at(&self, time: u32) -> impl Iterator<Item = (NameId, Origin)> + '_ {
        let assigned = self.timelines.keys().copied();
        let initial = self.initial.keys().copied().filter(|n| !self.timelines.contains_key(n));
        assigned.chain(initial).filter_map(move |n| {
            let origin = self.origin_at(n, time);
            let defined = self.meaning_of(n, origin).is_some_and(|m| m.kind != MeaningKind::Undefined);
            defined.then_some((n, origin))
        })
    }

    /// The catcode table in force at run time `time`.
    pub fn catcodes_at(&self, time: u32) -> Option<&[u8; 256]> {
        let i = self.catcodes.partition_point(|&(t, _)| t < time);
        match i.checked_sub(1) {
            Some(i) => Some(&self.analysis.catcodes[self.catcodes[i].1 as usize]),
            None => self.analysis.initial_catcodes.as_deref(),
        }
    }

    /// The catcode tables for `line` of `file`: the table at its start and each
    /// change part-way through it, as (byte column, table).
    pub fn line_tables(&self, file: u32, line: u32) -> Vec<(u32, &[u8; 256])> {
        let Some(start) = self.time_at(file, line, 0) else { return Vec::new() };
        let mut tables = Vec::new();
        if let Some(t) = self.catcodes_at(start) {
            tables.push((0, t));
        }
        let read = self.lines.get(&file).is_some_and(|l| l.iter().any(|&(n, _)| n == line));
        if !read {
            return tables;
        }
        let events = &self.analysis.events;
        for e in events.iter().skip(start as usize) {
            match *e {
                Event::Line { .. } => break,
                Event::Catcodes { at, table } if at.file == file && at.line == line => {
                    tables.push((at.column, &self.analysis.catcodes[table as usize]));
                }
                _ => {}
            }
        }
        tables
    }

    /// Whether the engine read `line` of `file`.
    pub fn was_read(&self, file: u32, line: u32) -> bool {
        self.lines.get(&file).is_some_and(|l| l.binary_search_by_key(&line, |&(n, _)| n).is_ok())
    }

    pub fn site_of(&self, origin: Origin) -> Option<Pos> {
        match origin {
            Origin::Assigned(i) => match self.analysis.events[i as usize] {
                Event::Define { site, .. } => Some(site),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn events_in(&self, range: Range<usize>) -> &[Event] {
        &self.analysis.events[range]
    }
}

/// The position an entry was recorded at, where it has one.
pub fn position_of(e: &Event) -> Option<Pos> {
    match *e {
        Event::Define { site, .. }
        | Event::Call { site, .. }
        | Event::Write { site, .. }
        | Event::Count { site, .. }
        | Event::Outline { site, .. } => Some(site),
        Event::Group { at, .. } => Some(at),
        Event::Lookup { end, .. } | Event::Open { end, .. } | Event::Message { end, .. } => Some(end),
        Event::Catcodes { at, .. } | Event::Math { at, .. } => Some(at),
        Event::Restore { .. } | Event::Line { .. } => None,
    }
}

/// The names each call in the document built from its arguments: every
/// lookup is attributed to the last macro read from a document file before
/// it, whose arguments lie between that macro's site and the lookup's read
/// position.
fn argument_uses(analysis: &Analysis) -> Vec<ArgumentUse> {
    let mut out = Vec::new();
    let mut texts: HashMap<u32, Option<crate::source::Text>> = HashMap::new();
    let mut last_call: Option<(NameId, Pos)> = None;
    let mut strings: HashMap<String, Arc<str>> = HashMap::new();
    let mut intern = |s: &str| strings.entry(s.to_string()).or_insert_with(|| Arc::from(s)).clone();
    for (i, e) in analysis.events.iter().enumerate() {
        let (name, end, defined) = match *e {
            Event::Call { name, site, .. } => {
                last_call = analysis.is_document(site.file).then_some((name, site));
                continue;
            }
            Event::Lookup { name, end, defined, .. } => (name, end, defined),
            _ => continue,
        };
        let Some((command, site)) = last_call else { continue };
        if site.file != end.file || end.line > site.line + 3 {
            continue;
        }
        let text = texts.entry(site.file).or_insert_with(|| {
            analysis.file(site.file).and_then(|p| analysis.sources.get(p)).map(|t| crate::source::Text::new(t.clone()))
        });
        let Some(text) = text else { continue };
        let lines: Vec<&str> = (site.line..=end.line).map(|n| text.line(n)).collect();
        let call = crate::syntax::text_between(&lines, (1, site.column), (end.line - site.line + 1, end.column));
        let built = analysis.name(name);
        for argument in crate::syntax::brace_texts(&call) {
            if argument.is_empty() {
                continue;
            }
            if let Some(at) = built.find(&argument) {
                out.push(ArgumentUse {
                    command,
                    prefix: intern(&built[..at]),
                    suffix: intern(&built[at + argument.len()..]),
                    argument: intern(&argument),
                    defined,
                    site,
                    name,
                    event: i as u32,
                });
            }
        }
    }
    out
}
