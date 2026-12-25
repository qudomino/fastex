//! What a build tells the language server: the engine's record of the run (see
//! fastex-core's `provenance` module) with names, meanings and files spelt out,
//! and an index over it that answers "what was in force here".

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};

pub use fastex_record::{Event, MathClass, MessageKind, OpenKind, Pos, Record};

use crate::arguments::Params;
use crate::source::Text;
use crate::structure::Structure;
use crate::syntax::{brace_texts, following_groups, list_items};
use crate::trials::{Findings, Results, Trials};

pub type NameId = u32;
pub type MeaningId = u32;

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

#[derive(Clone, Debug)]
pub struct MeaningInfo {
    /// What `\meaning` gives, shortened for long macros.
    pub text: Arc<str>,
    pub kind: MeaningKind,
    /// TeX accepts the token only in math mode.
    pub math_only: bool,
    /// The class of the atom it makes in a formula, or begins to make. Macros have none.
    pub atom: Option<MathClass>,
    pub params: Option<Params>,
    /// For registers: the register's kind (`count`, `dimen`, …) and number.
    pub register: Option<(Arc<str>, u32)>,
    /// For macros: the control sequences the body names, in order.
    pub refs: Vec<NameId>,
    /// For macros: the body is nothing but the names in `refs`, each once.
    pub only_refs: bool,
    /// For macros: the names the body builds with `\csname` around one of its
    /// parameters, as (prefix, suffix).
    pub csname_patterns: Vec<NamePattern>,
}

impl MeaningInfo {
    /// Whether both are spelled out alike, and so stand for the same meaning.
    pub fn reads_as(&self, other: &MeaningInfo) -> bool {
        self.kind == other.kind && self.text == other.text && self.refs == other.refs
    }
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

/// The category code of each character.
pub type CatcodeTable = Arc<[u8; 256]>;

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
    /// What the engine recorded, in its own numbering; [`Analysis::events`] gives the
    /// entries in the analysis's.
    pub record: Record,
    pub names: Vec<Arc<str>>,
    /// For each control sequence of the engine, its index in `names`, if it has one.
    pub names_of: Vec<NameId>,
    /// The meanings, catcode tables and texts by the engine's numbers, with gaps where a
    /// number is not in use.
    pub meanings: Vec<Option<Arc<MeaningInfo>>>,
    pub catcodes: Vec<Option<CatcodeTable>>,
    pub strings: Vec<Option<Arc<str>>>,
    /// For each text that names a file the run opened or wrote, the index in `strings` of
    /// its path; for a written file, the path from which TeX reads it back.
    pub opened: HashMap<u32, u32>,
    pub written: HashMap<u32, u32>,
    /// The meanings in force when the run began, from the format.
    pub initial: Vec<(NameId, MeaningId)>,
    /// Where the format assigned the initial meanings, when it recorded that.
    pub initial_sites: HashMap<NameId, (PathBuf, u32, u32)>,
    pub initial_catcodes: Option<CatcodeTable>,
    /// The classes of the ASCII characters in formulas. Those that open or close something
    /// but cannot be delimiters, such as `!`, count as ordinary.
    pub math_classes: Option<Arc<[MathClass; 128]>>,
    pub typeset: Option<Arc<dyn Typeset>>,
    /// The bibliographies the build asked for.
    pub bibliographies: Vec<Bibliography>,
    pub library: Option<Arc<dyn Library>>,
    pub trials: Option<Arc<dyn Trials>>,
    /// What earlier trials showed, where a trial in this run would show the same.
    pub tried: Results,
}

impl Analysis {
    pub fn file(&self, file: u32) -> Option<&Path> {
        self.files.get((file as usize).checked_sub(1)?).map(PathBuf::as_path)
    }

    pub fn name(&self, name: NameId) -> &str {
        &self.names[name as usize]
    }

    pub fn string(&self, i: u32) -> &str {
        self.strings[i as usize].as_deref().expect("a text that an entry refers to is kept")
    }

    pub fn meaning(&self, i: MeaningId) -> &MeaningInfo {
        self.meanings[i as usize].as_deref().expect("a meaning that an entry refers to is kept")
    }

    pub fn catcodes(&self, i: u32) -> &CatcodeTable {
        self.catcodes[i as usize].as_ref().expect("a catcode table that an entry refers to is kept")
    }

    /// An entry as recorded, with its names numbered as in `names` and its files as in
    /// `strings`.
    #[inline]
    fn renumbered(&self, mut event: Event) -> Event {
        match &mut event {
            Event::Define { name, .. }
            | Event::Restore { name, .. }
            | Event::Call { name, .. }
            | Event::Atom { name, .. }
            | Event::WideSpace { name }
            | Event::Row { name }
            | Event::NoAlign { name }
            | Event::Lookup { name, .. } => *name = self.names_of[*name as usize],
            Event::Open { path, .. } => *path = self.opened[path],
            Event::Write { file, .. } => *file = self.written[file],
            _ => {}
        }
        event
    }

    /// The entries in order. An entry's index is its run time.
    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        self.record.entries().map(|e| self.renumbered(e))
    }

    /// The entries at the run times in `range`.
    pub fn events_in(&self, range: Range<u32>) -> impl Iterator<Item = Event> + '_ {
        let entries = self.record.entries_from(range.start as usize);
        entries.take(range.len()).map(|e| self.renumbered(e))
    }

    /// How many entries there are: the run time at the end of the run.
    pub fn end(&self) -> u32 {
        self.record.len() as u32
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
    Assigned(Assignment),
    Undefined,
}

/// An assignment to a control sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Assignment {
    /// The run time of its `Define` entry.
    pub time: u32,
    pub meaning: MeaningId,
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
    /// The run time of the first lookup that found the name
    /// defined, or of the first one.
    pub event: u32,
    /// The call did not look the name up, but wrote the line whose reading defined it.
    pub written: bool,
}

/// `\csname` built `name` for the call at `site`, when the engine had read up to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Lookup {
    pub name: NameId,
    pub site: Pos,
    pub end: Pos,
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

/// The readings of the files' lines.
struct Readings {
    /// For each file, the lines read of it, in order.
    lines: FxHashMap<u32, Vec<ReadLine>>,
    /// The lines the build copied to a file and read back from there, by their
    /// place in the document, as read back. The positions of the entries made then
    /// are those of the original.
    copies: FxHashMap<(u32, u32), ReadLine>,
}

impl Readings {
    fn line(&self, file: u32, line: u32) -> Option<ReadLine> {
        let lines = self.lines.get(&file)?;
        lines.binary_search_by_key(&line, |l| l.line).ok().map(|i| lines[i])
    }

    /// When the engine executed `line` of `file`: as it read it, or as it read the
    /// copy it had made.
    fn of(&self, file: u32, line: u32) -> Option<ReadLine> {
        self.copies.get(&(file, line)).copied().or_else(|| self.line(file, line))
    }
}

/// How far the engine had read a line: up to `column`, but not beyond it, until `time`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ColumnTime {
    file: u32,
    line: u32,
    column: u32,
    time: u32,
}

/// An index over an [`Analysis`] built once per build.
pub struct Index {
    pub analysis: Arc<Analysis>,
    pub name_ids: HashMap<Arc<str>, NameId>,
    pub(crate) initial: HashMap<NameId, MeaningId>,
    /// For each control sequence, the run times from which each assignment was
    /// in force, in order, without those no longer in force at any observed time.
    timelines: Vec<Box<[(u32, Origin)]>>,
    readings: Readings,
    /// Sorted.
    column_times: Vec<ColumnTime>,
    /// The changes of the catcode table: the run time, the table and the read position.
    catcodes: Vec<(u32, u32, Pos)>,
    /// Where math mode was entered (true) or left, with the run time.
    math: Vec<(u32, bool, Pos)>,
    /// The text of each file of the document as the build read it.
    texts: HashMap<u32, Text>,
    /// When each line the build wrote was written, and the site of its `\write`, by file and
    /// hash.
    writes: HashMap<(u32, u64), (u32, Pos)>,
    /// The files the build wrote.
    pub written_files: HashSet<PathBuf>,
    pub files: HashMap<PathBuf, u32>,
    pub argument_uses: Vec<ArgumentUse>,
    /// For each macro called from a file, how often in math mode and how often not.
    pub call_modes: HashMap<NameId, (usize, usize)>,
    /// The run time and the site of each macro read from a file, in order.
    calls: Vec<(u32, Pos)>,
    /// The sites of each macro's calls in the document.
    call_sites: HashMap<NameId, Vec<Pos>>,
    /// The run time of each message and of each `\pdfoutline`, in order.
    messages: Vec<u32>,
    outline: Vec<u32>,
    /// The run time and the site of what made each destination in the PDF, by its hash.
    destinations: HashMap<u64, (u32, Pos)>,
    /// The run time and the site of everything put into a vertical list, in order.
    material: Vec<(u32, Pos)>,
    /// Where `\csname` built each name, as the site and the read position, each once.
    /// Sorted by name.
    lookups: Vec<Lookup>,
    /// The first assignment to each name, by run time and site, and where the lines were
    /// written whose reading assigned it; without the `\relax` that `\csname` gives.
    first_assignments: Vec<Option<(u32, Pos)>>,
    written_assignments: HashMap<NameId, Vec<Pos>>,
    /// The names that reading a line the build wrote assigned, with the run time, by the
    /// argument in that line which their name holds.
    assigned_from_argument: HashMap<Arc<str>, Vec<(NameId, u32)>>,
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
        let mut lines = read_lines(&analysis);
        let copies = trace_copied_lines(&mut analysis, &files, &lines, &texts);
        for of_file in lines.values_mut() {
            of_file.sort_by_key(|l| (l.line, l.start));
            of_file.dedup_by_key(|l| l.line);
        }
        let readings = Readings { lines, copies };
        let analysis = Arc::new(analysis);
        let name_ids = analysis.names.iter().enumerate().map(|(i, n)| (n.clone(), i as NameId)).collect();
        let initial: HashMap<NameId, MeaningId> = analysis.initial.iter().copied().collect();
        let mut writes = HashMap::new();
        let mut written_files = HashSet::new();
        let mut catcodes = Vec::new();
        let mut math = Vec::new();
        let mut calls = Vec::new();
        let mut called = Vec::new();
        let mut call_modes: HashMap<NameId, (usize, usize)> = HashMap::new();
        let mut messages = Vec::new();
        let mut outline = Vec::new();
        let mut destinations = HashMap::new();
        let mut material = Vec::new();
        let mut looked_up: FxHashSet<Lookup> = FxHashSet::default();
        let mut lookups = Vec::new();
        for (t, e) in (0..).zip(analysis.events()) {
            match e {
                Event::Write { file, hash, site } => {
                    let path = Path::new(analysis.string(file));
                    if let Some(&file) = files.get(path) {
                        writes.entry((file, hash)).or_insert((t, site));
                    }
                    if !written_files.contains(path) {
                        written_files.insert(path.to_path_buf());
                    }
                }
                Event::Catcodes { at, table } => catcodes.push((t, table, at)),
                Event::Math { at, entering, .. } => math.push((t, entering, at)),
                Event::Message { .. } => messages.push(t),
                Event::Outline { .. } => outline.push(t),
                Event::Destination { target, site } => {
                    destinations.entry(target).or_insert((t, site));
                }
                Event::Material { site } => material.push((t, site)),
                Event::Lookup { name, site, end, .. } => {
                    let lookup = Lookup { name, site, end };
                    if looked_up.insert(lookup) {
                        lookups.push(lookup);
                    }
                }
                Event::Call { name, math, site } => {
                    calls.push((t, site));
                    called.push(name);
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
        lookups.sort_by_key(|l| l.name);
        lookups.shrink_to_fit();
        let sources: HashSet<u32> = files
            .iter()
            .filter(|(path, _)| path.starts_with(&analysis.dir) && is_tex(path) && !written_files.contains(*path))
            .map(|(_, &file)| file)
            .collect();
        let mut call_sites: HashMap<NameId, Vec<Pos>> = HashMap::new();
        for (&name, &(_, site)) in called.iter().zip(&calls).filter(|(_, (_, site))| sources.contains(&site.file)) {
            call_sites.entry(name).or_default().push(site);
        }
        let (assigned, arguments, column_times, closing_commands) = std::thread::scope(|scope| {
            let column_times = scope.spawn(|| column_times(&analysis, &readings));
            let closing_commands = scope.spawn(|| closing_commands(&analysis, &texts, &sources));
            let assigned = Assigned::of(&analysis, &sources, &texts, &writes);
            let arguments = Arguments::of(&analysis, &texts, &assigned.by_reading, &sources);
            (assigned, arguments, result_of(column_times), result_of(closing_commands))
        });
        let assigned_in_library = initial.keys().copied().chain(assigned.in_library).collect();
        let Arguments { uses: argument_uses, opened_files, files_of_call } = arguments;
        let observed = observed_times(analysis.end(), &readings, &calls, &column_times, &argument_uses);
        let timelines = timelines(&analysis, &initial, &observed);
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
        let mut written_assignments: HashMap<NameId, Vec<Pos>> = HashMap::new();
        let mut assigned_from_argument: HashMap<Arc<str>, Vec<(NameId, u32)>> = HashMap::new();
        for AssignedByReading { time, name, site, writer } in assigned.by_reading {
            written_assignments.entry(name).or_default().push(writer);
            let line_end = Pos { column: u32::MAX, ..site };
            let line = texts.get(&site.file).map(|text| CallArguments::of(text, site, line_end));
            if let Some(argument) = line.as_ref().and_then(|line| line.within(analysis.name(name)).next()) {
                assigned_from_argument.entry(argument.clone()).or_default().push((name, time));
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
            readings,
            column_times,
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
            messages,
            outline,
            destinations,
            material,
            lookups,
            first_assignments: assigned.first,
            written_assignments,
            assigned_from_argument,
            sorted_names,
            uses_of_call,
            uses_of_argument,
            arguments_of,
            files_of_call,
            opened_files,
            closing_commands,
            beginnings,
            assigned_by_writes: assigned.by_writes,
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

    /// The text of `file` as the build read it, when it is part of the document.
    pub fn text(&self, file: u32) -> Option<&Text> {
        self.texts.get(&file)
    }

    /// The run time at which the engine had read `file` up to `line` and
    /// `column`: the entries recorded before then happened before that text was
    /// tokenised. A line never read takes the time after the ones before it.
    pub fn time_at(&self, file: u32, line: u32, column: u32) -> Option<u32> {
        let Some(read) = self.readings.of(file, line) else { return self.time_after(file, line) };
        let beyond = self.column_times.partition_point(|c| (c.file, c.line, c.column) <= (file, line, column));
        let next = self.column_times.get(beyond).filter(|c| (c.file, c.line) == (file, line));
        Some(next.map_or(read.end, |c| c.time))
    }

    /// What the call at `site` built from its arguments.
    pub fn uses_at(&self, site: Pos) -> impl Iterator<Item = &ArgumentUse> {
        self.uses_of_call.get(&site).into_iter().flatten().map(|&i| &self.argument_uses[i as usize])
    }

    /// The calls before run time `time`.
    fn calls_before(&self, time: u32) -> &[(u32, Pos)] {
        &self.calls[..self.calls.partition_point(|&(t, _)| t < time)]
    }

    /// The site of the last macro read from a file before run time `time`.
    pub fn call_before(&self, time: u32) -> Option<Pos> {
        self.calls_before(time).last().map(|&(_, site)| site)
    }

    /// The site of the last macro read from a file of the document before run time `time`.
    pub fn document_call_before(&self, time: u32) -> Option<Pos> {
        let mut sites = self.calls_before(time).iter().rev().map(|&(_, site)| site);
        sites.find(|site| self.analysis.is_document(site.file))
    }

    /// The run time and the site of each macro read from a file of the document's source,
    /// in order.
    pub fn source_calls(&self) -> impl Iterator<Item = (u32, Pos)> + '_ {
        let sources: HashSet<u32> = self.texts.keys().copied().filter(|&file| self.is_source(file)).collect();
        self.calls.iter().copied().filter(move |(_, site)| sources.contains(&site.file))
    }

    /// The run times from the last macro read from a file before `time` up to the next one.
    pub fn during_call(&self, time: u32) -> Range<u32> {
        let before = self.calls_before(time);
        let next = self.calls[before.len()..].first();
        before.last().map_or(0, |&(t, _)| t)..next.map_or(self.analysis.end(), |&(t, _)| t)
    }

    /// The run time of each message, with the message, in order.
    pub fn messages(&self) -> impl Iterator<Item = (u32, Event)> + '_ {
        self.messages.iter().filter_map(|&t| Some((t, self.analysis.record.get(t as usize)?)))
    }

    /// The run time of each entry that `\pdfoutline` made, with the entry, in order.
    pub fn declared_outline(&self) -> impl Iterator<Item = (u32, Event)> + '_ {
        self.outline.iter().filter_map(|&t| Some((t, self.analysis.record.get(t as usize)?)))
    }

    /// The run time and the site of what made the destination that hashes to `target`.
    pub fn destination(&self, target: u64) -> Option<(u32, Pos)> {
        self.destinations.get(&target).copied()
    }

    /// The sites of what was put into vertical lists at the run times in `range`.
    pub fn material_in(&self, range: Range<u32>) -> impl Iterator<Item = Pos> + '_ {
        let from = self.material.partition_point(|&(t, _)| t < range.start);
        self.material[from..].iter().take_while(move |&&(t, _)| t < range.end).map(|&(_, site)| site)
    }

    /// The macros of which a call in a file the build wrote made an entry of the declared
    /// outline.
    pub fn commands_read_into_outline(&self) -> HashSet<NameId> {
        let command = |(time, entry)| {
            let Event::Outline { site, .. } = entry else { return None };
            let &(time, _) = self.calls_before(time).last().filter(|(_, call)| call.file == site.file)?;
            self.written_from(site)?;
            match self.analysis.events_in(time..time + 1).next()? {
                Event::Call { name, .. } => Some(name),
                _ => None,
            }
        };
        self.declared_outline().filter_map(command).collect()
    }

    /// Where `\csname` built `name`, each place once.
    pub fn lookups_of(&self, name: NameId) -> &[Lookup] {
        let from = self.lookups.partition_point(|l| l.name < name);
        let count = self.lookups[from..].partition_point(|l| l.name == name);
        &self.lookups[from..from + count]
    }

    /// The run time and the site of the first assignment to `name`.
    pub fn first_assignment(&self, name: NameId) -> Option<(u32, Pos)> {
        self.first_assignments[name as usize]
    }

    /// The sites of the `\write`s that wrote the lines whose reading assigned `name`.
    pub fn written_assignments(&self, name: NameId) -> &[Pos] {
        self.written_assignments.get(&name).map_or(&[], |w| &w[..])
    }

    /// The names that reading a line with the argument `argument` assigned, where the build
    /// wrote the line, each with the run time.
    pub fn assigned_from_argument(&self, argument: &str) -> &[(NameId, u32)] {
        self.assigned_from_argument.get(argument).map_or(&[], |names| &names[..])
    }

    /// Where math mode was entered (true) or left, in order.
    pub fn math_shifts(&self) -> impl Iterator<Item = (bool, Pos)> + '_ {
        self.math.iter().map(|&(_, entering, at)| (entering, at))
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

    /// The brace groups that each call of `command` in the document is followed by, with
    /// nothing in between that begins something else.
    pub fn arguments_given(&self, command: NameId) -> impl Iterator<Item = String> + '_ {
        self.call_sites.get(&command).into_iter().flatten().flat_map(|site| {
            let after = self
                .texts
                .get(&site.file)
                .map(|text| text.between((site.line, site.column), (site.line + CALL_LINES, u32::MAX)));
            following_groups(&after.unwrap_or_default())
        })
    }

    /// The run time at which the line after `line` of `file` was loaded.
    pub fn end_of_line(&self, file: u32, line: u32) -> Option<u32> {
        if let Some(read) = self.readings.copies.get(&(file, line)) {
            return Some(read.end);
        }
        let lines = self.readings.lines.get(&file)?;
        let i = lines.partition_point(|l| l.line <= line).checked_sub(1);
        Some(i.map_or(lines[0].start, |i| lines[i].end))
    }

    /// The run time at which the calls on lines up to `line` of `file` were done.
    /// That may be after the next line was loaded: a call that looks for an
    /// optional argument reads that line's first token before it does its work.
    pub fn time_after(&self, file: u32, line: u32) -> Option<u32> {
        let end = self.end_of_line(file, line)?;
        if self.readings.copies.contains_key(&(file, line)) {
            return Some(end);
        }
        let next = self.readings.lines[&file].iter().find(|l| l.line > line && l.start >= end);
        let limit = next.map_or(self.analysis.end(), |next| next.end);
        let calls = self.calls[self.calls_before(end).len()..].iter().take_while(|&&(t, _)| t < limit);
        let mut later = calls.filter(|(_, site)| site.file == file && site.line > line);
        Some(later.next().map_or(limit, |&(t, _)| t))
    }

    /// Whether the run was in math mode at run time `time`.
    pub fn in_math(&self, time: u32) -> bool {
        let i = self.math.partition_point(|&(t, ..)| t < time);
        i.checked_sub(1).is_some_and(|i| self.math[i].1)
    }

    /// When `site` lies in a file the build wrote, the site of the `\write` that
    /// wrote its line, or that of the one behind that line in turn.
    pub fn written_from(&self, site: Pos) -> Option<Pos> {
        self.write_behind(site).map(|(_, site)| site)
    }

    /// As [`Index::written_from`], with the run time at which the line was written.
    fn write_behind(&self, site: Pos) -> Option<(u32, Pos)> {
        write_behind(&self.texts, &self.writes, site)
    }

    /// The run time of the call that gave the `\write` behind the line that `site` lies in.
    /// The line may have been written long after that, when its page was shipped out.
    pub fn call_behind(&self, site: Pos) -> Option<u32> {
        let (written, from) = self.write_behind(site)?;
        self.calls_before(written).iter().rfind(|&&(_, call)| call == from).map(|&(t, _)| t)
    }

    /// The assignment in force for `name` at run time `time`.
    pub fn origin_at(&self, name: NameId, time: u32) -> Origin {
        let base = if self.initial.contains_key(&name) { Origin::Initial } else { Origin::Undefined };
        let timeline = &self.timelines[name as usize];
        let i = timeline.partition_point(|&(t, _)| t < time);
        match i.checked_sub(1) {
            Some(i) => timeline[i].1,
            None => base,
        }
    }

    pub fn meaning_of(&self, name: NameId, origin: Origin) -> Option<&MeaningInfo> {
        match origin {
            Origin::Initial => Some(self.analysis.meaning(*self.initial.get(&name)?)),
            Origin::Assigned(assignment) => Some(self.analysis.meaning(assignment.meaning)),
            Origin::Undefined => None,
        }
    }

    /// The meanings `name` had during the run.
    pub fn meanings_of(&self, name: NameId) -> impl Iterator<Item = &MeaningInfo> {
        let initial = self.initial.contains_key(&name).then_some(Origin::Initial);
        let assigned = self.timelines[name as usize].iter().map(|&(_, origin)| origin);
        initial.into_iter().chain(assigned).filter_map(move |origin| self.meaning_of(name, origin))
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
        let end = self.analysis.end();
        self.is_defined(name, time) || self.assigned_by_writes.contains(&name) && self.is_defined(name, end)
    }

    /// Every name with a meaning other than undefined at `time`.
    pub fn defined_at(&self, time: u32) -> impl Iterator<Item = (NameId, Origin)> + '_ {
        let has_timeline = |n: &NameId| !self.timelines[*n as usize].is_empty();
        let assigned = (0..self.timelines.len() as NameId).filter(has_timeline);
        let initial = self.initial.keys().copied().filter(move |n| !has_timeline(n));
        assigned.chain(initial).filter_map(move |n| {
            let origin = self.origin_at(n, time);
            let defined = self.meaning_of(n, origin).is_some_and(|m| m.kind != MeaningKind::Undefined);
            defined.then_some((n, origin))
        })
    }

    /// The catcode table in force at run time `time`.
    pub fn catcodes_at(&self, time: u32) -> Option<&CatcodeTable> {
        let i = self.catcodes.partition_point(|&(t, ..)| t < time);
        match i.checked_sub(1) {
            Some(i) => Some(self.analysis.catcodes(self.catcodes[i].1)),
            None => self.analysis.initial_catcodes.as_ref(),
        }
    }

    /// The catcode tables for `line` of `file`: the table at its start and each
    /// change part-way through it, as (byte column, table).
    pub fn line_tables(&self, file: u32, line: u32) -> Vec<(u32, CatcodeTable)> {
        let Some(start) = self.time_at(file, line, 0) else { return Vec::new() };
        let mut tables = Vec::new();
        if let Some(t) = self.catcodes_at(start) {
            tables.push((0, t.clone()));
        }
        let Some(read) = self.readings.of(file, line) else { return tables };
        let first = self.catcodes.partition_point(|&(t, ..)| t < start);
        for &(_, table, at) in self.catcodes[first..].iter().take_while(|&&(t, ..)| t < read.end) {
            if (at.file, at.line) == (file, line) {
                tables.push((at.column, self.analysis.catcodes(table).clone()));
            }
        }
        tables
    }

    /// Whether the engine read `line` of `file`.
    pub fn was_read(&self, file: u32, line: u32) -> bool {
        self.readings.line(file, line).is_some()
    }

    /// Whether the run copied `line` of `file` to a file and read it back from there.
    pub fn was_copied(&self, file: u32, line: u32) -> bool {
        self.readings.copies.contains_key(&(file, line))
    }

    pub fn site_of(&self, origin: Origin) -> Option<Pos> {
        let Origin::Assigned(assignment) = origin else { return None };
        match self.analysis.record.get(assignment.time as usize)? {
            Event::Define { site, .. } => Some(site),
            _ => None,
        }
    }
}

/// What the thread returned; a panic in it goes on in this one.
fn result_of<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// For the first reading of each line, the times until which the engine had not read
/// beyond each column at which an entry was made: those at which it had read the text
/// before and done what it called for.
fn column_times(analysis: &Analysis, readings: &Readings) -> Vec<ColumnTime> {
    struct Reading {
        of: Option<ReadLine>,
        furthest: Option<u32>,
        time: u32,
    }
    let mut out = Vec::new();
    let mut lines: Vec<Reading> = Vec::new();
    let mut by_line: FxHashMap<(u32, u32), usize> = FxHashMap::default();
    let mut current = (0, 0);
    let mut reading = usize::MAX;
    for (t, e) in (0..).zip(analysis.events()) {
        let Some(at) = position_of(&e) else { continue };
        if current != (at.file, at.line) || reading == usize::MAX {
            current = (at.file, at.line);
            reading = *by_line.entry(current).or_insert_with(|| {
                let of = readings.of(at.file, at.line);
                lines.push(Reading { of, furthest: None, time: of.map_or(0, |of| of.start + 1) });
                lines.len() - 1
            });
        }
        let line = &mut lines[reading];
        if !line.of.is_some_and(|of| of.start < t && t < of.end) {
            continue;
        }
        if line.furthest.is_none_or(|furthest| at.column > furthest) {
            out.push(ColumnTime { file: at.file, line: at.line, column: at.column, time: line.time });
            line.furthest = Some(at.column);
        }
        line.time = t + 1;
    }
    out.sort_unstable();
    out
}

/// For each run time, whether a position in a file or a use of an argument stands for it:
/// whether [`Index::time_at`], [`Index::time_after`] and [`Index::end_of_line`] can give it,
/// or the one before it, after which a name is looked up that was read there.
fn observed_times(
    end: u32,
    readings: &Readings,
    calls: &[(u32, Pos)],
    columns: &[ColumnTime],
    uses: &[ArgumentUse],
) -> Vec<bool> {
    let mut observed = vec![false; end as usize + 2];
    let lines = readings.lines.values().flatten().chain(readings.copies.values());
    let times = lines
        .flat_map(|l| [l.start, l.end])
        .chain(calls.iter().map(|&(t, _)| t))
        .chain(columns.iter().map(|c| c.time))
        .flat_map(|t| [t, t + 1])
        .chain(uses.iter().map(|u| u.event + 1));
    times.for_each(|t| observed[t as usize] = true);
    observed
}

/// Replays TeX's grouping rule over the record: for each control sequence, the times from
/// which each assignment was in force. An assignment that was no longer in force at the
/// first of the `observed` times after it is left out.
fn timelines(
    analysis: &Analysis,
    initial: &HashMap<NameId, MeaningId>,
    observed: &[bool],
) -> Vec<Box<[(u32, Origin)]>> {
    /// The assignment in force with its level, those its groups saved, as TeX's save
    /// stack holds them, and the timeline so far.
    struct Name {
        current: (Origin, u16),
        saved: Vec<(Origin, u16)>,
        base: Origin,
        timeline: Vec<(u32, Origin)>,
    }
    let start = |name: usize| {
        let base = if initial.contains_key(&(name as NameId)) { Origin::Initial } else { Origin::Undefined };
        Name { current: (base, 1), saved: Vec::new(), base, timeline: Vec::new() }
    };
    let mut names: Vec<Name> = (0..analysis.names.len()).map(start).collect();
    let mut last_observed = 0;
    for (time, e) in (0..).zip(analysis.events()) {
        if observed[time as usize] {
            last_observed = time;
        }
        let name = match e {
            Event::Define { name, level, meaning, .. } => {
                let name = &mut names[name as usize];
                if level > 1 && name.current.1 != level {
                    name.saved.push(name.current);
                }
                name.current = (Origin::Assigned(Assignment { time, meaning }), level);
                name
            }
            Event::Restore { name, retained } => {
                let name = &mut names[name as usize];
                let popped = name.saved.pop();
                let Some(p) = popped.filter(|_| !retained) else { continue };
                name.current = p;
                name
            }
            _ => continue,
        };
        name.timeline.pop_if(|&mut (since, _)| since >= last_observed);
        if name.timeline.last().map_or(name.base, |&(_, origin)| origin) != name.current.0 {
            name.timeline.push((time, name.current.0));
        }
    }
    names.into_iter().map(|name| name.timeline.into_boxed_slice()).collect()
}

/// The position an entry was recorded at, where it has one.
pub fn position_of(e: &Event) -> Option<Pos> {
    match *e {
        Event::Define { site, .. }
        | Event::Call { site, .. }
        | Event::Write { site, .. }
        | Event::Count { site, .. }
        | Event::Outline { site, .. }
        | Event::Destination { site, .. }
        | Event::Material { site }
        | Event::Span { site } => Some(site),
        Event::Group { at, .. } => Some(at),
        Event::Lookup { end, .. } | Event::Open { end, .. } | Event::Message { end, .. } => Some(end),
        Event::Catcodes { at, .. } | Event::Math { at, .. } | Event::Paragraph { at, .. } | Event::Argument { at } => {
            Some(at)
        }
        Event::Restore { .. }
        | Event::Line { .. }
        | Event::LineBreak
        | Event::Beginning { .. }
        | Event::Atom { .. }
        | Event::WideSpace { .. }
        | Event::MathArgument
        | Event::Row { .. }
        | Event::NoAlign { .. }
        | Event::LineEnd { .. } => None,
    }
}

fn read_lines(analysis: &Analysis) -> FxHashMap<u32, Vec<ReadLine>> {
    let mut lines: FxHashMap<u32, Vec<ReadLine>> = FxHashMap::default();
    let mut reading: Vec<(u32, usize)> = Vec::new();
    for (t, e) in (0..).zip(analysis.record.entries()) {
        let Event::Line { file, line, .. } = e else { continue };
        if let Some(depth) = reading.iter().rposition(|&(f, _)| f == file) {
            for (f, i) in reading.drain(depth..) {
                if let Some(l) = lines.get_mut(&f) {
                    l[i].end = t;
                }
            }
        }
        let of_file = lines.entry(file).or_default();
        reading.push((file, of_file.len()));
        of_file.push(ReadLine { line, start: t, end: analysis.end() });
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
    lines: &FxHashMap<u32, Vec<ReadLine>>,
    texts: &HashMap<u32, Text>,
) -> FxHashMap<(u32, u32), ReadLine> {
    let mut copies = FxHashMap::default();
    let mut hashes: HashMap<u32, Vec<u64>> = HashMap::new();
    let mut nth_read: HashMap<u32, usize> = HashMap::new();
    let mut written: HashMap<u32, Written> = HashMap::new();
    let mut originals: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    let mut last: Option<(u32, u32)> = None;
    let mut record = std::mem::take(&mut analysis.record);
    record.rewrite(|e, stack| {
        let original = |p: Pos| match originals.get(&(p.file, p.line)) {
            Some(&(file, line)) => Pos { file, line, column: p.column },
            None => p,
        };
        if !originals.is_empty() {
            e.places_mut().for_each(|p| *p = original(*p));
            if let Some(stack) = stack {
                *stack = stack.iter().map(|&p| original(p)).collect();
            }
        }
        match analysis.renumbered(*e) {
            Event::Write { file, hash, site } => {
                let Some(&file) = files.get(Path::new(analysis.string(file))) else { return };
                let content = written.entry(file).or_default();
                if content.read {
                    *content = Written::default();
                }
                content.lines.push((hash, site));
            }
            Event::Line { file, line, .. } => {
                let n = nth_read.entry(file).or_default();
                let read = lines[&file][*n];
                *n += 1;
                let Some(content) = written.get_mut(&file) else { return };
                content.read = true;
                originals.remove(&(file, line));
                let Some(&(hash, site)) = content.lines.get(line as usize - 1) else { return };
                let Some(text) = texts.get(&site.file) else { return };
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
    });
    analysis.record = record;
    copies
}

/// The lines after the start of a command that are searched for one it copied.
const COPIED_LINES: u32 = 500;

/// What was written to a file since it was last read.
#[derive(Default)]
struct Written {
    lines: Vec<(u64, Pos)>,
    read: bool,
}

fn write_behind(texts: &HashMap<u32, Text>, writes: &HashMap<(u32, u64), (u32, Pos)>, site: Pos) -> Option<(u32, Pos)> {
    let writer = |site: Pos| {
        let hash = xxhash(texts.get(&site.file)?.line(site.line).as_bytes());
        writes.get(&(site.file, hash)).copied()
    };
    let mut origin = writer(site)?;
    for _ in 0..3 {
        match writer(origin.1) {
            Some(further) => origin = further,
            None => break,
        }
    }
    Some(origin)
}

/// The first assignment to `name` made by reading a line that the `\write` at `writer` wrote.
pub(crate) struct AssignedByReading {
    time: u32,
    name: NameId,
    site: Pos,
    writer: Pos,
}

/// What the assignments other than the `\relax` of `\csname` say about the names.
struct Assigned {
    /// By name, the run time and the site of the first one.
    first: Vec<Option<(u32, Pos)>>,
    /// Those made by reading lines the build wrote, in order.
    by_reading: Vec<AssignedByReading>,
    /// The names that a file outside the document's directory assigned.
    in_library: HashSet<NameId>,
    /// The names that reading a line which the build wrote assigned.
    by_writes: HashSet<NameId>,
}

impl Assigned {
    fn of(
        analysis: &Analysis,
        sources: &HashSet<u32>,
        texts: &HashMap<u32, Text>,
        writes: &HashMap<(u32, u64), (u32, Pos)>,
    ) -> Assigned {
        let document: Vec<bool> = (0..=analysis.files.len() as u32).map(|file| analysis.is_document(file)).collect();
        let mut first = vec![None; analysis.names.len()];
        let mut in_library = vec![false; analysis.names.len()];
        let mut by_reading = Vec::new();
        let mut by_writes = HashSet::new();
        let mut read: FxHashSet<(NameId, Pos)> = FxHashSet::default();
        let mut last = None;
        for (time, e) in (0..).zip(analysis.events()) {
            let Event::Define { name, site, implicit: false, .. } = e else { continue };
            first[name as usize].get_or_insert((time, site));
            let writer = match last {
                Some((known, writer)) if known == site => writer,
                _ => write_behind(texts, writes, site).map(|(_, site)| site),
            };
            last = Some((site, writer));
            if let Some(writer) = writer
                && read.insert((name, writer))
            {
                by_reading.push(AssignedByReading { time, name, site, writer });
            }
            if document.get(site.file as usize) != Some(&true) {
                in_library[name as usize] = true;
            } else if writer.is_some() && !sources.contains(&site.file) {
                by_writes.insert(name);
            }
        }
        let in_library = (0..).zip(in_library).filter(|&(_, assigned)| assigned).map(|(name, _)| name).collect();
        Assigned { first, by_reading, in_library, by_writes }
    }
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
        by_reading: &[AssignedByReading],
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
        for (i, e) in (0..).zip(analysis.events()) {
            match e {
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
                                out[k].event = i;
                            }
                            Some(_) => {}
                            None => {
                                of_call.insert((name, argument.clone()), out.len());
                                out.extend(use_of(command, argument, name, site, i, defined, false));
                            }
                        }
                    }
                }
                Event::Open { path, kind, end, .. } if kind != OpenKind::Lines => {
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
        let mut written: Option<CallArguments> = None;
        for &AssignedByReading { time, name, writer: origin, .. } in by_reading {
            let Some(&command) = calls.get(&origin) else { continue };
            if !written.as_ref().is_some_and(|a| a.from == origin) {
                let Some(text) = texts.get(&origin.file) else { continue };
                let to = Pos { line: origin.line + CALL_LINES, column: u32::MAX, ..origin };
                written = Some(CallArguments::of(text, origin, to));
            }
            let Some(arguments) = &written else { continue };
            if let Some((first, items)) = arguments.texts.first() {
                let argument = std::iter::once(first).chain(items).find(|a| analysis.name(name).contains(&***a));
                if let Some(argument) = argument {
                    out.extend(use_of(command, argument, name, origin, time, true, true));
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
/// same first argument. When no group shows what the command of the last call read
/// ends, as when `\end{document}` is the only `\end`, that is what the earlier calls
/// with its argument began.
fn closing_commands(
    analysis: &Analysis,
    texts: &HashMap<u32, Text>,
    sources: &HashSet<u32>,
) -> HashMap<NameId, NameId> {
    let mut calls: HashMap<Pos, NameId> = HashMap::new();
    let mut open: HashMap<u16, Pos> = HashMap::new();
    let mut pairs: HashMap<(Pos, Pos), (NameId, NameId)> = HashMap::new();
    let mut last = None;
    for e in analysis.events() {
        match e {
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
        && !counts.keys().any(|&(_, ends)| ends == end)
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
            record: [
                Event::Line { file: 1, line: 1, paragraph: false },
                Event::Call { name: 0, site: at(1, 1, 6), math: false },
                Event::Line { file: 2, line: 1, paragraph: false },
                define(1, at(2, 1, 5)),
                Event::Line { file: 2, line: 2, paragraph: false },
                define(2, at(2, 2, 5)),
                Event::Line { file: 1, line: 2, paragraph: false },
            ]
            .into_iter()
            .collect(),
            names: ["input", "one", "two"].map(Arc::from).to_vec(),
            names_of: vec![0, 1, 2],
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

    /// Numbers that repeat for the same seed.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u32 {
            self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            ((self.0 >> 33) % n) as u32
        }
    }

    const NAMES: u64 = 4;
    const FILES: u64 = 2;
    const LINES: u64 = 6;
    const COLUMNS: u64 = 4;

    /// A record of files read into one another, with groups, assignments and calls.
    fn random_events(random: &mut Random, len: usize) -> Vec<Event> {
        let mut events = Vec::new();
        let mut line = [0u32; FILES as usize];
        let mut place = Pos::default();
        let mut groups: Vec<Vec<NameId>> = Vec::new();
        while events.len() < len {
            let name = random.below(NAMES);
            match random.below(16) {
                0 => {
                    let file = random.below(FILES);
                    line[file as usize] += 1;
                    place = Pos { file: file + 1, line: line[file as usize] % LINES as u32 + 1, column: 0 };
                    events.push(Event::Line { file: place.file, line: place.line, paragraph: false });
                }
                1..=3 => place.column = random.below(COLUMNS),
                4 => events.push(Event::Call { name, site: place, math: false }),
                5 => groups.push(Vec::new()),
                6..=8 => {
                    for name in groups.pop().unwrap_or_default() {
                        events.push(Event::Restore { name, retained: random.below(4) == 0 });
                    }
                }
                n => {
                    let level = if n == 9 || groups.is_empty() { 1 } else { groups.len() as u16 + 1 };
                    if let Some(group) = groups.last_mut().filter(|g| level > 1 && !g.contains(&name)) {
                        group.push(name);
                    }
                    let meaning = events.len() as u32;
                    events.push(Event::Define { name, site: place, level, meaning, implicit: false });
                }
            }
        }
        events
    }

    /// The assignment in force for `name` after the entries of `events`, by TeX's rule.
    fn origin_after(events: &[Event], name: NameId, base: Origin) -> Origin {
        let mut current = (base, 1);
        let mut saved = Vec::new();
        for (time, e) in (0..).zip(events) {
            match *e {
                Event::Define { name: n, level, meaning, .. } if n == name => {
                    if level > 1 && current.1 != level {
                        saved.push(current);
                    }
                    current = (Origin::Assigned(Assignment { time, meaning }), level);
                }
                Event::Restore { name: n, retained } if n == name => {
                    current = saved.pop().filter(|_| !retained).unwrap_or(current);
                }
                _ => {}
            }
        }
        current.0
    }

    /// When the engine had read `line` of `file` up to `column`, by going through the
    /// entries of its first reading.
    fn time_after_reading(events: &[Event], (file, line): (u32, u32), column: u32) -> Option<u32> {
        let is_line = |e: &Event| *e == Event::Line { file, line, paragraph: false };
        let start = events.iter().position(is_line)?;
        let next = |e: &Event| matches!(e, Event::Line { file: f, .. } if *f == file);
        let mut end = events[start + 1..].iter().position(next).map_or(events.len(), |n| start + 1 + n);
        let mut above = Vec::new();
        for (t, e) in events[..start].iter().enumerate() {
            let Event::Line { file: f, .. } = *e else { continue };
            if let Some(depth) = above.iter().rposition(|&(g, _)| g == f) {
                above.truncate(depth);
            }
            above.push((f, t));
        }
        if let Some(depth) = above.iter().rposition(|&(g, _)| g == file) {
            above.truncate(depth);
        }
        for (outer, _) in above {
            let next = |e: &Event| matches!(e, Event::Line { file: f, .. } if *f == outer);
            end = end.min(events[start + 1..].iter().position(next).map_or(events.len(), |n| start + 1 + n));
        }
        let mut time = start + 1;
        for (i, e) in events.iter().enumerate().take(end).skip(start + 1) {
            if let Some(p) = position_of(e).filter(|p| (p.file, p.line) == (file, line)) {
                if p.column > column {
                    return Some(time as u32);
                }
                time = i + 1;
            }
        }
        Some(end as u32)
    }

    fn index_of(events: &[Event]) -> Index {
        let names: Vec<Arc<str>> = (0..NAMES).map(|n| Arc::from(format!("name{n}"))).collect();
        let info = |n: usize| {
            Some(Arc::new(MeaningInfo {
                text: n.to_string().into(),
                kind: MeaningKind::Macro,
                math_only: false,
                atom: None,
                params: None,
                register: None,
                refs: Vec::new(),
                only_refs: false,
                csname_patterns: Vec::new(),
            }))
        };
        Index::new(Analysis {
            record: events.iter().copied().collect(),
            names,
            names_of: (0..NAMES as NameId).collect(),
            meanings: (0..=events.len()).map(info).collect(),
            initial: vec![(0, events.len() as MeaningId)],
            ..Analysis::default()
        })
    }

    #[test]
    fn what_is_in_force_at_a_position_is_what_a_replay_of_the_whole_record_gives() {
        let mut random = Random(7);
        for round in 0..300 {
            let events = random_events(&mut random, 20 + round);
            let index = index_of(&events);
            let end = events.len() as u32;
            let mut times = vec![end];
            for (file, line) in (1..=FILES as u32).flat_map(|f| (0..=LINES as u32 + 1).map(move |l| (f, l))) {
                times.extend(index.time_after(file, line));
                times.extend(index.end_of_line(file, line));
                for column in 0..=COLUMNS as u32 {
                    let time = index.time_at(file, line, column);
                    let expected = time_after_reading(&events, (file, line), column);
                    assert!(expected.is_none() || time == expected, "{file}:{line}:{column} in {events:?}");
                    times.extend(time);
                }
            }
            times.extend(times.clone().iter().map(|t| t + 1));
            for (time, name) in times.iter().flat_map(|&t| (0..NAMES as NameId).map(move |n| (t, n))) {
                let base = if name == 0 { Origin::Initial } else { Origin::Undefined };
                let expected = origin_after(&events[..events.len().min(time as usize)], name, base);
                assert_eq!(index.origin_at(name, time), expected, "name {name} at {time} in {events:?}");
            }
        }
    }

    #[test]
    fn only_assignments_in_force_at_a_position_are_kept() {
        let at = |line, column| Pos { file: 1, line, column };
        let define = |level, site| Event::Define { name: 1, site, level, meaning: 0, implicit: false };
        let mut events = vec![Event::Line { file: 1, line: 1, paragraph: false }, define(1, at(1, 2))];
        for _ in 0..1000 {
            events.extend([define(2, at(1, 5)), define(2, at(1, 5)), Event::Restore { name: 1, retained: false }]);
        }
        events.push(define(1, at(1, 9)));
        let index = index_of(&events);
        assert!(index.timelines[1].len() <= 5, "at the columns 2, 5 and 9, once inside a group and once after it");
    }

    #[test]
    fn what_is_said_twice_about_a_name_is_kept_once() {
        let at = |file, line| Pos { file, line, column: 9 };
        let lookup = |name, line, end| Event::Lookup { name, site: at(1, line), end: at(1, end), defined: true };
        let define =
            |file, line| Event::Define { name: 1, site: at(file, line), level: 1, meaning: 0, implicit: false };
        let write = |line: u32, text: &str| Event::Write { file: 0, hash: xxhash(text.as_bytes()), site: at(1, line) };
        let events = [
            Event::Line { file: 1, line: 1, paragraph: false },
            write(1, "one"),
            write(2, "two"),
            lookup(1, 1, 1),
            lookup(1, 1, 1),
            lookup(1, 1, 2),
            lookup(1, 2, 2),
            lookup(2, 1, 1),
            Event::Define { name: 1, site: at(1, 1), level: 1, meaning: 0, implicit: true },
            define(1, 3),
            define(2, 1),
            define(2, 1),
            define(2, 2),
            define(2, 3),
        ];
        let paths = ["/d/main.tex", "/d/main.aux"];
        let index = Index::new(Analysis {
            dir: "/d".into(),
            files: paths.map(PathBuf::from).to_vec(),
            sources: [(paths[0].into(), Arc::from("")), (paths[1].into(), Arc::from("one\ntwo\none\n"))].into(),
            strings: vec![Some(paths[1].into())],
            written: HashMap::from([(0, 0)]),
            record: events.into_iter().collect(),
            names: ["zero", "one", "two"].map(Arc::from).to_vec(),
            names_of: vec![0, 1, 2],
            ..Analysis::default()
        });
        let lines = |name| index.lookups_of(name).iter().map(|l| (l.site.line, l.end.line)).collect::<Vec<_>>();
        assert_eq!(lines(1), [(1, 1), (1, 2), (2, 2)]);
        assert_eq!((lines(0), lines(2)), (vec![], vec![(1, 1)]));
        assert_eq!(index.first_assignment(1), Some((9, at(1, 3))), "the implicit one does not count");
        assert_eq!(index.written_assignments(1), [at(1, 1), at(1, 2)]);
        assert!(index.assigned_by_writes.contains(&1) && index.assigned_in_library.is_empty());
    }
}
