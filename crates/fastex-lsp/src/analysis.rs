//! What a build tells the language server: the engine's record of the run (see
//! fastex-core's `provenance` module) with names, meanings and files spelt out,
//! and an index over it that answers "what was in force here".

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::source::Text;
use crate::structure::Structure;
use crate::syntax::{brace_texts, list_items};
use crate::trials::{Findings, Trials};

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

/// The files TeX finds outside the document's directory, supplied by the host.
pub trait Library: Send + Sync {
    /// The names, without `extension`, of the files with it.
    fn names(&self, extension: &str) -> Arc<[String]>;
}

/// A build's record, in terms the language server can use on any thread.
#[derive(Default)]
pub struct Analysis {
    pub generation: u64,
    /// The run reached the document's end, rather than stopping at an error.
    pub complete: bool,
    pub main: PathBuf,
    pub dir: PathBuf,
    /// Absolute paths, by file index minus one.
    pub files: Vec<PathBuf>,
    /// The text the build read for every file in the document's directory.
    pub sources: HashMap<PathBuf, Arc<str>>,
    pub names: Vec<Arc<str>>,
    pub meanings: Vec<Arc<MeaningInfo>>,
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
    pub library: Option<Arc<dyn Library>>,
    pub trials: Option<Arc<dyn Trials>>,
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

/// The extensions of the files a run of TeX, BibTeX or biber writes for the next one.
const WRITTEN_EXTENSIONS: [&str; 6] = ["aux", "bbl", "toc", "lof", "lot", "out"];

/// Whether a file of this name is TeX source, as opposed to a file TeX or BibTeX
/// wrote or a bibliography.
pub fn is_tex(path: &Path) -> bool {
    !path.extension().is_some_and(|e| e == "bib" || WRITTEN_EXTENSIONS.iter().any(|w| e == *w))
}

/// Which assignment gave a control sequence its meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    /// The index in [`Analysis::events`] of the first lookup that found the name
    /// defined, or of the first one.
    pub event: u32,
    /// The call did not look the name up, but wrote the line whose reading defined it.
    pub written: bool,
}

/// A line of a file as the engine first read it: the run time at which it was
/// loaded, and at which the file's next line was, or one of a file including it.
/// What the line made the engine read in between lies in that interval.
#[derive(Clone, Copy, Debug)]
struct ReadLine {
    line: u32,
    start: u32,
    end: u32,
}

/// A kind of file that a command opens by a name in its arguments.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OpenedFile {
    pub kind: OpenKind,
    pub extension: String,
    /// The argument held the extension too.
    pub extension_given: bool,
    /// The file lay outside the document's directory.
    pub library: bool,
}

/// Whether `argument`, or an item of it as a comma-separated list, names the
/// file `path`: whether it ends in the item, with or without its extension.
pub fn names_file(argument: &str, path: &Path) -> bool {
    list_items(argument).into_iter().any(|item| {
        let item = item.trim_start_matches("./");
        path.ends_with(item) || path.with_extension("").ends_with(item)
    })
}

/// A control sequence's assignment in force with its level, and those its
/// groups saved, as TeX's save stack holds them.
type SaveState = ((Origin, u16), Vec<(Origin, u16)>);

/// An index over an [`Analysis`] built once per build.
pub struct Index {
    pub analysis: Arc<Analysis>,
    pub name_ids: HashMap<Arc<str>, NameId>,
    pub(crate) initial: HashMap<NameId, MeaningId>,
    /// For each control sequence, the run times from which each assignment was
    /// in force, in order.
    timelines: HashMap<NameId, Vec<(u32, Origin)>>,
    /// For each file, the lines read of it, in order.
    lines: HashMap<u32, Vec<ReadLine>>,
    /// The lines the build copied to a file and read back from there, by their
    /// place in the document, as read back. The positions of the entries made then
    /// are those of the original.
    copies: HashMap<(u32, u32), ReadLine>,
    catcodes: Vec<(u32, u32)>,
    /// The run times at which math mode was entered (true) or left.
    math: Vec<(u32, bool)>,
    /// The text of each file of the document as the build read it.
    texts: HashMap<u32, Text>,
    /// The site of the `\write` behind each line the build wrote, by file and hash.
    writes: HashMap<(u32, u64), Pos>,
    /// The files the build wrote.
    pub written_files: HashSet<PathBuf>,
    pub files: HashMap<PathBuf, u32>,
    pub argument_uses: Vec<ArgumentUse>,
    /// For each macro called from a file, how often in math mode and how often not.
    pub call_modes: HashMap<NameId, (usize, usize)>,
    /// The entries that record calls, in order.
    calls: Vec<u32>,
    /// The sites of each macro's calls in the document.
    call_sites: HashMap<NameId, Vec<Pos>>,
    /// Every name, sorted, for finding the names with a prefix.
    pub sorted_names: Vec<(Arc<str>, NameId)>,
    /// The indices into [`Index::argument_uses`] of each call's uses, by its site.
    uses_of_call: HashMap<Pos, Vec<u32>>,
    /// The indices into [`Index::argument_uses`] of each argument's uses.
    pub uses_of_argument: HashMap<Arc<str>, Vec<u32>>,
    /// The arguments each command was given.
    pub arguments_of: HashMap<NameId, Vec<Arc<str>>>,
    /// The files each call in the document opened by a name in its arguments, by its site.
    pub files_of_call: BTreeMap<Pos, Vec<PathBuf>>,
    /// The kinds of file each command's calls opened by a name in their arguments.
    pub opened_files: HashMap<NameId, HashSet<OpenedFile>>,
    /// For each command that begins something in the document, the one that ended
    /// it most often.
    pub closing_commands: HashMap<NameId, NameId>,
    /// The sites of the calls of those commands in the document.
    pub beginnings: HashSet<Pos>,
    /// The names defined by reading a line the build wrote.
    pub assigned_by_writes: HashSet<NameId>,
    /// The names the format or a file outside the document's directory assigned.
    pub assigned_in_library: HashSet<NameId>,
    structure: OnceLock<Structure>,
    pub(crate) findings: Findings,
}

impl Index {
    pub fn new(mut analysis: Analysis) -> Index {
        let files: HashMap<PathBuf, u32> =
            analysis.files.iter().enumerate().map(|(i, p)| (p.clone(), i as u32 + 1)).collect();
        let texts: HashMap<u32, Text> = analysis
            .sources
            .iter()
            .filter_map(|(path, text)| Some((*files.get(path)?, Text::new(text.clone()))))
            .collect();
        let mut lines = read_lines(&analysis.events);
        let copies = trace_copied_lines(&mut analysis, &files, &lines, &texts);
        for of_file in lines.values_mut() {
            of_file.sort_by_key(|l| (l.line, l.start));
            of_file.dedup_by_key(|l| l.line);
        }
        let analysis = Arc::new(analysis);
        let name_ids = analysis.names.iter().enumerate().map(|(i, n)| (n.clone(), i as NameId)).collect();
        let initial: HashMap<NameId, MeaningId> = analysis.initial.iter().copied().collect();
        let mut writes = HashMap::new();
        let mut written_files = HashSet::new();
        for e in &analysis.events {
            let Event::Write { file, hash, site } = *e else { continue };
            let path = Path::new(analysis.string(file));
            if let Some(&file) = files.get(path) {
                writes.entry((file, hash)).or_insert(site);
            }
            if !written_files.contains(path) {
                written_files.insert(path.to_path_buf());
            }
        }
        let sources: HashSet<u32> = files
            .iter()
            .filter(|(path, _)| path.starts_with(&analysis.dir) && is_tex(path) && !written_files.contains(*path))
            .map(|(_, &file)| file)
            .collect();
        let mut timelines: HashMap<NameId, Vec<(u32, Origin)>> = HashMap::new();
        let mut states: HashMap<NameId, SaveState> = HashMap::new();
        let mut catcodes = Vec::new();
        let mut math = Vec::new();
        let mut call_modes: HashMap<NameId, (usize, usize)> = HashMap::new();
        let mut calls = Vec::new();
        let mut call_sites: HashMap<NameId, Vec<Pos>> = HashMap::new();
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
                Event::Catcodes { table, .. } => catcodes.push((t, table)),
                Event::Math { entering, .. } => math.push((t, entering)),
                Event::Call { name, math, site } => {
                    calls.push(t);
                    if sources.contains(&site.file) {
                        call_sites.entry(name).or_default().push(site);
                    }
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
        let Arguments { uses: argument_uses, opened_files, files_of_call } =
            Arguments::of(&analysis, &texts, &writes, &sources);
        let closing_commands = closing_commands(&analysis, &texts, &sources);
        let begun = closing_commands.keys().filter_map(|c| call_sites.get(c));
        let beginnings: HashSet<Pos> = begun.flatten().copied().collect();
        let mut uses_of_argument: HashMap<Arc<str>, Vec<u32>> = HashMap::new();
        let mut arguments_of: HashMap<NameId, Vec<Arc<str>>> = HashMap::new();
        let mut uses_of_call: HashMap<Pos, Vec<u32>> = HashMap::new();
        for (i, u) in argument_uses.iter().enumerate() {
            uses_of_call.entry(u.site).or_default().push(i as u32);
        }
        for (i, u) in argument_uses.iter().enumerate().filter(|(_, u)| !u.written) {
            uses_of_argument.entry(u.argument.clone()).or_default().push(i as u32);
            let args = arguments_of.entry(u.command).or_default();
            if !args.contains(&u.argument) {
                args.push(u.argument.clone());
            }
        }
        let mut assigned_in_library: HashSet<NameId> = initial.keys().copied().collect();
        let mut assigned_by_writes = HashSet::new();
        for e in &analysis.events {
            let Event::Define { name, site, implicit: false, .. } = *e else { continue };
            if !analysis.is_document(site.file) {
                assigned_in_library.insert(name);
            } else if !sources.contains(&site.file) && written_from(&texts, &writes, site).is_some() {
                assigned_by_writes.insert(name);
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
            copies,
            catcodes,
            math,
            texts,
            writes,
            written_files,
            files,
            argument_uses,
            call_modes,
            calls,
            call_sites,
            sorted_names,
            uses_of_call,
            uses_of_argument,
            arguments_of,
            files_of_call,
            opened_files,
            closing_commands,
            beginnings,
            assigned_by_writes,
            assigned_in_library,
            structure: OnceLock::new(),
            findings: Findings::default(),
        }
    }

    /// The document's structure, found on the first call.
    pub fn structure(&self) -> &Structure {
        self.structure.get_or_init(|| Structure::new(self))
    }

    /// Whether `file` is part of the document's own source.
    pub fn is_source(&self, file: u32) -> bool {
        self.analysis.is_document(file)
            && self.analysis.file(file).is_some_and(|p| is_tex(p) && !self.written_files.contains(p))
    }

    pub fn name_id(&self, name: &str) -> Option<NameId> {
        self.name_ids.get(name).copied()
    }

    pub fn file_id(&self, path: &Path) -> Option<u32> {
        self.files.get(path).copied()
    }

    fn read_line(&self, file: u32, line: u32) -> Option<ReadLine> {
        let lines = self.lines.get(&file)?;
        lines.binary_search_by_key(&line, |l| l.line).ok().map(|i| lines[i])
    }

    /// When the engine executed `line` of `file`: as it read it, or as it read the
    /// copy it had made.
    fn reading_of(&self, file: u32, line: u32) -> Option<ReadLine> {
        self.copies.get(&(file, line)).copied().or_else(|| self.read_line(file, line))
    }

    /// The text of `file` as the build read it, when it is part of the document.
    pub fn text(&self, file: u32) -> Option<&Text> {
        self.texts.get(&file)
    }

    /// The run time at which the engine had read `file` up to `line` and
    /// `column`: the entries recorded before then happened before that text was
    /// tokenised. A line never read takes the time after the ones before it.
    pub fn time_at(&self, file: u32, line: u32, column: u32) -> Option<u32> {
        let Some(read) = self.reading_of(file, line) else { return self.time_after(file, line) };
        let mut time = read.start + 1;
        for i in read.start + 1..read.end {
            match position_of(&self.analysis.events[i as usize]) {
                Some(p) if p.file == file && p.line == line => {
                    if p.column > column {
                        return Some(time);
                    }
                    time = i + 1;
                }
                _ => {}
            }
        }
        Some(read.end)
    }

    /// What the call at `site` built from its arguments.
    pub fn uses_at(&self, site: Pos) -> impl Iterator<Item = &ArgumentUse> {
        self.uses_of_call.get(&site).into_iter().flatten().map(|&i| &self.argument_uses[i as usize])
    }

    /// The site of the last macro read from a file before entry `i`.
    pub fn call_before(&self, i: usize) -> Option<Pos> {
        let last = self.calls.partition_point(|&t| (t as usize) < i).checked_sub(1)?;
        match self.analysis.events[self.calls[last] as usize] {
            Event::Call { site, .. } => Some(site),
            _ => None,
        }
    }

    /// The site of the last macro read from a file of the document before entry `i`.
    pub fn document_call_before(&self, i: usize) -> Option<Pos> {
        let end = self.calls.partition_point(|&t| (t as usize) < i);
        self.calls[..end].iter().rev().find_map(|&t| match self.analysis.events[t as usize] {
            Event::Call { site, .. } if self.analysis.is_document(site.file) => Some(site),
            _ => None,
        })
    }

    /// The arguments `command` was given.
    pub fn arguments_seen(&self, command: NameId) -> Vec<&str> {
        self.arguments_of.get(&command).map_or(Vec::new(), |a| a.iter().map(|s| &**s).collect())
    }

    /// The sites of `command`'s calls in the document.
    pub fn sites_of(&self, command: NameId) -> &[Pos] {
        self.call_sites.get(&command).map_or(&[], |sites| &sites[..])
    }

    /// Whether the call at `site` is followed by a brace that its paragraph does
    /// not close: a command being typed.
    pub fn lacks_argument(&self, site: Pos) -> bool {
        let Some(text) = self.texts.get(&site.file) else { return false };
        let after = text.between((site.line, site.column), (site.line + CALL_LINES, u32::MAX));
        let paragraph = after.split("\n\n").next().unwrap_or_default().trim_start();
        let first_line = paragraph.lines().next().unwrap_or_default();
        paragraph.starts_with('{') && !brace_texts(paragraph).iter().any(|t| paragraph[1..].trim_start().starts_with(t))
            || first_line == "{"
    }

    /// The brace groups after each call of `command` in the document.
    pub fn arguments_given(&self, command: NameId) -> impl Iterator<Item = String> + '_ {
        self.call_sites.get(&command).into_iter().flatten().flat_map(|site| {
            let after = self
                .texts
                .get(&site.file)
                .map(|text| text.between((site.line, site.column), (site.line + CALL_LINES, u32::MAX)));
            brace_texts(&after.unwrap_or_default())
        })
    }

    /// The run time at which the line after `line` of `file` was loaded.
    pub fn end_of_line(&self, file: u32, line: u32) -> Option<u32> {
        if let Some(read) = self.copies.get(&(file, line)) {
            return Some(read.end);
        }
        let lines = self.lines.get(&file)?;
        let i = lines.partition_point(|l| l.line <= line).checked_sub(1);
        Some(i.map_or(lines[0].start, |i| lines[i].end))
    }

    /// The run time at which the calls on lines up to `line` of `file` were done.
    /// That may be after the next line was loaded: a call that looks for an
    /// optional argument reads that line's first token before it does its work.
    pub fn time_after(&self, file: u32, line: u32) -> Option<u32> {
        let end = self.end_of_line(file, line)?;
        if self.copies.contains_key(&(file, line)) {
            return Some(end);
        }
        let next = self.lines[&file].iter().find(|l| l.line > line && l.start >= end);
        let limit = next.map_or(self.analysis.events.len() as u32, |next| next.end);
        let is_later_call = |e: &Event| matches!(*e, Event::Call { site, .. } if site.file == file && site.line > line);
        let later = self.analysis.events[end as usize..limit as usize].iter().position(is_later_call);
        Some(later.map_or(limit, |n| end + n as u32))
    }

    /// Whether the run was in math mode at run time `time`.
    pub fn in_math(&self, time: u32) -> bool {
        let i = self.math.partition_point(|&(t, _)| t < time);
        i.checked_sub(1).is_some_and(|i| self.math[i].1)
    }

    /// When `site` lies in a file the build wrote, the site of the `\write` that
    /// wrote its line, or that of the one behind that line in turn.
    pub fn written_from(&self, site: Pos) -> Option<Pos> {
        written_from(&self.texts, &self.writes, site)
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
        self.analysis.meanings.get(id as usize).map(|m| &**m)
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

    /// Whether an argument that builds `name` at `time` finds it defined, then or on
    /// the next run: what the build wrote is defined once that has been read.
    pub fn is_defined_for(&self, name: NameId, time: u32) -> bool {
        let end = self.analysis.events.len() as u32;
        self.is_defined(name, time) || self.assigned_by_writes.contains(&name) && self.is_defined(name, end)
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
        let Some(read) = self.reading_of(file, line) else { return tables };
        let first = self.catcodes.partition_point(|&(t, _)| t < start);
        for &(t, table) in self.catcodes[first..].iter().take_while(|&&(t, _)| t < read.end) {
            if let Event::Catcodes { at, .. } = self.analysis.events[t as usize]
                && at.file == file
                && at.line == line
            {
                tables.push((at.column, &self.analysis.catcodes[table as usize]));
            }
        }
        tables
    }

    /// Whether the engine read `line` of `file`.
    pub fn was_read(&self, file: u32, line: u32) -> bool {
        self.read_line(file, line).is_some()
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

fn read_lines(events: &[Event]) -> HashMap<u32, Vec<ReadLine>> {
    let mut lines: HashMap<u32, Vec<ReadLine>> = HashMap::new();
    let mut reading: Vec<(u32, usize)> = Vec::new();
    for (t, e) in events.iter().enumerate() {
        let Event::Line { file, line } = *e else { continue };
        if let Some(depth) = reading.iter().rposition(|&(f, _)| f == file) {
            for (f, i) in reading.drain(depth..) {
                if let Some(l) = lines.get_mut(&f) {
                    l[i].end = t as u32;
                }
            }
        }
        let of_file = lines.entry(file).or_default();
        reading.push((file, of_file.len()));
        of_file.push(ReadLine { line, start: t as u32, end: events.len() as u32 });
    }
    lines
}

/// The hash by which the record tells written lines apart.
pub(crate) fn xxhash(bytes: &[u8]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(bytes)
}

/// The hash of a source line as a `\write` of it records it: TeX drops the
/// spaces at a line's end.
fn line_hash(line: &str) -> u64 {
    xxhash(line.trim_end_matches([' ', '\r', '\n']).as_bytes())
}

/// The lines of the document that the build wrote to a file unchanged and read
/// back from it, as environments that take their body verbatim do. A file may be
/// written and read several times over. Entries made while reading such a copy are
/// given the position of the original.
fn trace_copied_lines(
    analysis: &mut Analysis,
    files: &HashMap<PathBuf, u32>,
    lines: &HashMap<u32, Vec<ReadLine>>,
    texts: &HashMap<u32, Text>,
) -> HashMap<(u32, u32), ReadLine> {
    let mut copies = HashMap::new();
    let mut hashes: HashMap<u32, Vec<u64>> = HashMap::new();
    let mut nth_read: HashMap<u32, usize> = HashMap::new();
    let mut written: HashMap<u32, Written> = HashMap::new();
    let mut originals: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    let mut last: Option<(u32, u32)> = None;
    let mut events = std::mem::take(&mut analysis.events);
    for e in &mut events {
        let original = |p: Pos| match originals.get(&(p.file, p.line)) {
            Some(&(file, line)) => Pos { file, line, column: p.column },
            None => p,
        };
        if !originals.is_empty() {
            positions_in(e).for_each(|p| *p = original(*p));
        }
        match *e {
            Event::Message { stack, .. } if !originals.is_empty() => {
                let stack = &mut analysis.stacks[stack as usize];
                *stack = stack.iter().map(|&p| original(p)).collect();
            }
            Event::Write { file, hash, site } => {
                let Some(&file) = files.get(Path::new(analysis.string(file))) else { continue };
                let content = written.entry(file).or_default();
                if content.read {
                    *content = Written::default();
                }
                content.lines.push((hash, site));
            }
            Event::Line { file, line } => {
                let n = nth_read.entry(file).or_default();
                let read = lines[&file][*n];
                *n += 1;
                let Some(content) = written.get_mut(&file) else { continue };
                content.read = true;
                originals.remove(&(file, line));
                let Some(&(hash, site)) = content.lines.get(line as usize - 1) else { continue };
                let Some(text) = texts.get(&site.file) else { continue };
                let hashes = hashes
                    .entry(site.file)
                    .or_insert_with(|| (1..=text.lines()).map(|n| line_hash(text.line(n))).collect());
                let is_copied = |n: &u32| hashes.get(*n as usize - 1) == Some(&hash);
                let next = last.filter(|&(f, _)| f == site.file).map(|(_, n)| n + 1).filter(is_copied);
                let source = next.or_else(|| (site.line..site.line + COPIED_LINES).find(is_copied));
                if let Some(n) = source {
                    copies.entry((site.file, n)).or_insert(read);
                    originals.insert((file, line), (site.file, n));
                    last = Some((site.file, n));
                }
            }
            _ => {}
        }
    }
    analysis.events = events;
    copies
}

/// The positions an entry holds.
fn positions_in(e: &mut Event) -> impl Iterator<Item = &mut Pos> {
    let (first, second) = match e {
        Event::Define { site, .. }
        | Event::Call { site, .. }
        | Event::Write { site, .. }
        | Event::Outline { site, .. } => (Some(site), None),
        Event::Lookup { site, end, .. }
        | Event::Open { site, end, .. }
        | Event::Message { site, end, .. }
        | Event::Count { site, end, .. }
        | Event::Group { site, at: end, .. } => (Some(site), Some(end)),
        Event::Catcodes { at, .. } | Event::Math { at, .. } => (Some(at), None),
        Event::Restore { .. } | Event::Line { .. } => (None, None),
    };
    first.into_iter().chain(second)
}

/// The lines after the start of a command that are searched for one it copied.
const COPIED_LINES: u32 = 500;

/// What was written to a file since it was last read.
#[derive(Default)]
struct Written {
    lines: Vec<(u64, Pos)>,
    read: bool,
}

fn written_from(texts: &HashMap<u32, Text>, writes: &HashMap<(u32, u64), Pos>, site: Pos) -> Option<Pos> {
    let writer = |site: Pos| {
        let hash = xxhash(texts.get(&site.file)?.line(site.line).as_bytes());
        writes.get(&(site.file, hash)).copied()
    };
    let mut origin = writer(site)?;
    for _ in 0..3 {
        match writer(origin) {
            Some(further) => origin = further,
            None => break,
        }
    }
    Some(origin)
}

/// The arguments a call may have built names from: the text of each of its
/// brace groups and, where that is a list, each item between commas.
struct CallArguments {
    from: Pos,
    to: Pos,
    texts: Vec<(Arc<str>, Vec<Arc<str>>)>,
}

impl CallArguments {
    fn of(text: &Text, from: Pos, to: Pos) -> CallArguments {
        let call = text.between((from.line, from.column), (to.line, to.column));
        let texts = brace_texts(&call)
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(|t| {
                let items = if t.contains(',') { list_items(&t) } else { Vec::new() };
                (Arc::from(t.as_str()), items.into_iter().map(Arc::from).collect())
            })
            .collect();
        CallArguments { from, to, texts }
    }

    /// The arguments that occur in `name`, a list as a whole before its items.
    fn within<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Arc<str>> + 'a {
        self.texts.iter().flat_map(move |(whole, items)| {
            let whole_occurs = name.contains(&**whole);
            let items = if whole_occurs { &[][..] } else { &items[..] };
            whole_occurs.then_some(whole).into_iter().chain(items.iter().filter(move |i| name.contains(&***i)))
        })
    }
}

/// The lines after a call's first in which its arguments are looked for.
pub(crate) const CALL_LINES: u32 = 3;

/// What the calls in the document did with their arguments. Every entry is
/// attributed to the last macro read from a document file before it, whose
/// arguments lie between that macro's site and the read position.
#[derive(Default)]
pub(crate) struct Arguments {
    /// The names each call built from its arguments, each once, and those defined
    /// by reading a line that a call wrote.
    pub(crate) uses: Vec<ArgumentUse>,
    pub(crate) opened_files: HashMap<NameId, HashSet<OpenedFile>>,
    files_of_call: BTreeMap<Pos, Vec<PathBuf>>,
}

impl Arguments {
    pub(crate) fn of(
        analysis: &Analysis,
        texts: &HashMap<u32, Text>,
        writes: &HashMap<(u32, u64), Pos>,
        sources: &HashSet<u32>,
    ) -> Arguments {
        let mut out: Vec<ArgumentUse> = Vec::new();
        let mut opened_files: HashMap<NameId, HashSet<OpenedFile>> = HashMap::new();
        let mut files_of_call: BTreeMap<Pos, Vec<PathBuf>> = BTreeMap::new();
        let mut last_call: Option<(NameId, Pos)> = None;
        let mut arguments: Option<CallArguments> = None;
        let mut of_call: HashMap<(NameId, Arc<str>), usize> = HashMap::new();
        let mut calls: HashMap<Pos, NameId> = HashMap::new();
        let mut affixes: HashSet<Arc<str>> = HashSet::new();
        let mut intern = |s: &str| match affixes.get(s) {
            Some(known) => known.clone(),
            None => {
                let new: Arc<str> = Arc::from(s);
                affixes.insert(new.clone());
                new
            }
        };
        let mut use_of = |command, argument: &Arc<str>, name, site, event, defined, written| {
            let built = analysis.name(name);
            let at = built.find(&**argument)?;
            let (prefix, suffix) = (intern(&built[..at]), intern(&built[at + argument.len()..]));
            Some(ArgumentUse {
                command,
                argument: argument.clone(),
                prefix,
                suffix,
                defined,
                site,
                name,
                event,
                written,
            })
        };
        for (i, e) in analysis.events.iter().enumerate() {
            match *e {
                Event::Call { name, site, .. } => {
                    last_call = sources.contains(&site.file).then_some((name, site));
                    if last_call.is_some() {
                        calls.insert(site, name);
                    }
                    arguments = None;
                    of_call.clear();
                }
                Event::Lookup { name, end, defined, .. } => {
                    let Some((command, site)) = last_call else { continue };
                    if site.file != end.file || end.line > site.line + CALL_LINES {
                        continue;
                    }
                    if !arguments.as_ref().is_some_and(|a| a.to == end) {
                        arguments = texts.get(&site.file).map(|t| CallArguments::of(t, site, end));
                    }
                    let Some(arguments) = &arguments else { continue };
                    for argument in arguments.within(analysis.name(name)) {
                        match of_call.get(&(name, argument.clone())) {
                            Some(&k) if defined && !out[k].defined => {
                                out[k].defined = true;
                                out[k].event = i as u32;
                            }
                            Some(_) => {}
                            None => {
                                of_call.insert((name, argument.clone()), out.len());
                                out.extend(use_of(command, argument, name, site, i as u32, defined, false));
                            }
                        }
                    }
                }
                Event::Open { path, kind, end, .. } => {
                    let Some((command, site)) = last_call.filter(|(_, site)| site.file == end.file) else { continue };
                    let Some(text) = texts.get(&site.file) else { continue };
                    let path = Path::new(analysis.string(path));
                    let Some(extension) = path.extension().map(|e| e.to_string_lossy().into_owned()) else { continue };
                    let argument =
                        CallArguments::of(text, site, end).texts.into_iter().find(|(t, _)| names_file(t, path));
                    if let Some((argument, _)) = argument {
                        let extension_given = list_items(&argument).iter().any(|item| path.ends_with(item));
                        let library = !path.starts_with(&analysis.dir);
                        let file = OpenedFile { kind, extension, extension_given, library };
                        opened_files.entry(command).or_default().insert(file);
                        let files = files_of_call.entry(site).or_default();
                        if !files.iter().any(|f| f == path) {
                            files.push(path.to_path_buf());
                        }
                    }
                }
                _ => {}
            }
        }
        let mut seen = HashSet::new();
        let mut written: Option<CallArguments> = None;
        for (i, e) in analysis.events.iter().enumerate() {
            let Event::Define { name, site, implicit: false, .. } = *e else { continue };
            let Some(origin) = written_from(texts, writes, site) else { continue };
            let Some(&command) = calls.get(&origin) else { continue };
            if !seen.insert((name, origin)) {
                continue;
            }
            if !written.as_ref().is_some_and(|a| a.from == origin) {
                let Some(text) = texts.get(&origin.file) else { continue };
                let to = Pos { line: origin.line + CALL_LINES, column: u32::MAX, ..origin };
                written = Some(CallArguments::of(text, origin, to));
            }
            let Some(arguments) = &written else { continue };
            if let Some((first, items)) = arguments.texts.first() {
                let argument = std::iter::once(first).chain(items).find(|a| analysis.name(name).contains(&***a));
                if let Some(argument) = argument {
                    out.extend(use_of(command, argument, name, origin, i as u32, true, true));
                }
            }
        }
        Arguments { uses: out, opened_files, files_of_call }
    }
}

/// The first brace group after a call at `site`.
fn first_argument(texts: &HashMap<u32, Text>, site: Pos) -> Option<String> {
    let text = texts.get(&site.file)?.between((site.line, site.column), (site.line + CALL_LINES, u32::MAX));
    text.trim_start().starts_with('{').then(|| brace_texts(&text).into_iter().next())?
}

/// The command whose calls ended the groups that calls of another began with the
/// same first argument. The last call read also ends what the earlier calls with
/// its argument began, unless they begin such groups, as `\end{document}` does.
fn closing_commands(
    analysis: &Analysis,
    texts: &HashMap<u32, Text>,
    sources: &HashSet<u32>,
) -> HashMap<NameId, NameId> {
    let mut calls: HashMap<Pos, NameId> = HashMap::new();
    let mut open: HashMap<u16, Pos> = HashMap::new();
    let mut pairs: HashMap<(Pos, Pos), (NameId, NameId)> = HashMap::new();
    let mut last = None;
    for e in &analysis.events {
        match *e {
            Event::Call { name, site, .. } if sources.contains(&site.file) => {
                calls.insert(site, name);
                last = Some((name, site));
            }
            Event::Group { open: true, level, site, .. } => {
                open.insert(level, site);
            }
            Event::Group { open: false, level, site, .. } => {
                let Some(from) = open.remove(&level) else { continue };
                if let Some((&begin, &end)) = calls.get(&from).zip(calls.get(&site))
                    && begin != end
                {
                    pairs.insert((from, site), (begin, end));
                }
            }
            _ => {}
        }
    }
    let mut counts: BTreeMap<(NameId, NameId), usize> = BTreeMap::new();
    for (&(from, to), &pair) in &pairs {
        let argument = first_argument(texts, from);
        if argument.is_some() && argument == first_argument(texts, to) {
            *counts.entry(pair).or_default() += 1;
        }
    }
    if let Some((end, site)) = last
        && let Some(argument) = first_argument(texts, site)
    {
        let begun: HashSet<NameId> = counts.keys().map(|&(begin, _)| begin).collect();
        let begins =
            |s: Pos, c: NameId| c != end && !begun.contains(&c) && first_argument(texts, s).as_ref() == Some(&argument);
        counts.extend(calls.iter().filter(|&(&s, &c)| begins(s, c)).map(|(_, &c)| ((c, end), 1)));
    }
    let mut out = HashMap::new();
    let mut most: HashMap<NameId, usize> = HashMap::new();
    for ((begin, end), n) in counts {
        if n > most.get(&begin).copied().unwrap_or(0) {
            most.insert(begin, n);
            out.insert(begin, end);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_line_makes_the_engine_read_happens_before_its_end() {
        let at = |file, line, column| Pos { file, line, column };
        let define = |name, site| Event::Define { name, site, level: 1, meaning: 0, implicit: false };
        let analysis = Analysis {
            events: vec![
                Event::Line { file: 1, line: 1 },
                Event::Call { name: 0, site: at(1, 1, 6), math: false },
                Event::Line { file: 2, line: 1 },
                define(1, at(2, 1, 5)),
                Event::Line { file: 2, line: 2 },
                define(2, at(2, 2, 5)),
                Event::Line { file: 1, line: 2 },
            ],
            names: ["input", "one", "two"].map(Arc::from).to_vec(),
            ..Analysis::default()
        };
        let index = Index::new(analysis);
        assert_eq!(index.time_at(1, 1, 0), Some(1), "before the call");
        assert_eq!(index.time_at(1, 1, 20), Some(6), "after the file the call read");
        assert_eq!(index.time_at(2, 1, 9), Some(4));
        assert_eq!(index.time_at(1, 7, 0), Some(7), "a line never read comes after the last one before it");
        assert_eq!(index.time_after(1, 0), Some(1), "before the first call");
        assert_eq!(index.time_after(1, 1), Some(7));
    }
}
