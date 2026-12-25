//! BibTeX: reads the citations in an `.aux` file, a style and its databases,
//! and produces the `.bbl` and `.blg` files byte for byte as BibTeX 0.99d of
//! TeX Live 2025 does. Nothing is read from or written to disk here.

mod auxiliary;
mod builtins;
mod database;
mod entry;
mod execute;
mod input;
mod names;
mod report;
mod strings;
mod style;
mod syntax;
mod tables;

pub use report::{History, Message, Severity};
pub use syntax::{Item, Token, TokenKind, items};

use database::Database;
use execute::{Frame, Literal};
use input::{BufferSize, Input, Line};
use report::Report;
use std::borrow::Cow;
use strings::{FunctionClass, HashLocation, HashTable, Ilk, StrNumber, StringPool};
use style::Code;

const BANNER: &str = "This is BibTeX, Version 0.99d (TeX Live 2025)\n";
const MINIMUM_ENTRY_STRING: usize = 100;
const MINIMUM_GLOBAL_STRING: usize = 1000;
const MINIMUM_STRINGS: usize = 4000;
const MINIMUM_PRINT_LINE: usize = 60;
const MINIMUM_HASH_SIZE: usize = 5000;
const INITIAL_CITES: usize = 750;
const INITIAL_FIELDS: usize = 5000;
const DATABASES_INCREMENT: usize = 20;
const STEPS_BETWEEN_CHECKS: u64 = 1024;

/// What a file is wanted for, and so where to look for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// An `.aux` file, named with its extension. One that another includes is
    /// asked for as named there, then in the directory of the top-level one.
    Auxiliary,
    /// A `.bst` file, named as in `\bibstyle`, usually without its extension.
    Style,
    /// A `.bib` file, named as in `\bibdata`, usually without its extension.
    Database,
}

impl FileKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Auxiliary => "aux",
            Self::Style => "bst",
            Self::Database => "bib",
        }
    }
}

/// The settings of a run. The defaults are those of TeX Live 2025, where the
/// first four can be changed in `texmf.cnf` and the fifth on the command line.
#[derive(Clone, Debug)]
pub struct Options {
    pub max_strings: usize,
    pub entry_string_size: usize,
    pub global_string_size: usize,
    pub max_print_line: usize,
    /// How many entries must refer to another one for it to be included.
    pub min_crossrefs: i32,
    /// The number of steps after which the execution of a style is taken to be
    /// endless and stopped with a fatal error. BibTeX has no such limit.
    pub max_steps: u64,
    /// The number of bytes that the strings, or the output, may occupy before
    /// the run is stopped with a fatal error. BibTeX has no such limit.
    pub max_memory: usize,
    /// The depth of function calls at which the run is stopped with a fatal
    /// error. BibTeX crashes when its call stack is exhausted.
    pub max_call_depth: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_strings: 200_000,
            entry_string_size: 500,
            global_string_size: 200_000,
            max_print_line: 79,
            min_crossrefs: 2,
            max_steps: 1 << 32,
            max_memory: 1 << 30,
            max_call_depth: 1 << 20,
        }
    }
}

/// The result of a run, including one that ended with errors.
#[derive(Clone, Debug)]
pub struct Output {
    pub bbl: Vec<u8>,
    pub blg: Vec<u8>,
    pub terminal: Vec<u8>,
    pub history: History,
    pub messages: Vec<Message>,
}

/// Why a run produced no output at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The top-level `.aux` file, named here, does not exist.
    NoAuxiliaryFile(String),
    Cancelled,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAuxiliaryFile(name) => write!(f, "I couldn't open file name `{name}'"),
            Self::Cancelled => write!(f, "BibTeX was cancelled"),
        }
    }
}

impl std::error::Error for Failure {}

/// Returns the bytes of a file, given its name as written in the document.
pub type Files<'a> = dyn Fn(&[u8], FileKind) -> Option<Cow<'a, [u8]>> + 'a;

/// Runs BibTeX on the `.aux` file called `name`, with or without its extension.
/// `cancelled` is asked regularly whether to give up.
pub fn run<'a>(
    name: &str,
    files: &'a Files<'a>,
    options: &Options,
    cancelled: &'a dyn Fn() -> bool,
) -> Result<Output, Failure> {
    let stem = name.strip_suffix(".aux").unwrap_or(name);
    let file_name = format!("{stem}.aux");
    let Some(contents) = files(file_name.as_bytes(), FileKind::Auxiliary) else {
        return Err(Failure::NoAuxiliaryFile(file_name));
    };
    let mut run = Run::new(files, options, cancelled);
    let outcome = run.start(stem.as_bytes(), contents).and_then(|()| run.process());
    if let Err(Stop::Cancelled) = outcome {
        return Err(Failure::Cancelled);
    }
    run.finish();
    let (bbl, report) = (run.bbl, run.report);
    Ok(Output { bbl, history: report.history(), blg: report.log, terminal: report.terminal, messages: report.messages })
}

/// Why the current activity ends early.
#[derive(Clone, Copy, Debug)]
enum Stop {
    /// An error was reported and the rest of the command or entry is skipped.
    Skip,
    EndOfStyle,
    Fatal,
    Cancelled,
}

type Step<T = ()> = Result<T, Stop>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryType {
    Absent,
    Undefined,
    Function(HashLocation),
}

#[derive(Clone, Copy)]
struct Cite {
    key: StrNumber,
    entry_type: EntryType,
    exists: bool,
    /// For an entry that is included because others refer to it, their number;
    /// when the whole database is included, the key first written here.
    info: usize,
}

impl Cite {
    const UNUSED: Self = Self { key: 0, entry_type: EntryType::Absent, exists: false, info: 0 };
}

struct AuxFile<'a> {
    name: StrNumber,
    input: Input<'a>,
    line: usize,
}

struct GlobalString {
    /// A string that outlives the command being executed, or 0.
    lasting: StrNumber,
    copy: Vec<u8>,
}

struct Run<'a> {
    files: &'a Files<'a>,
    cancelled: &'a dyn Fn() -> bool,
    options: Options,
    steps: u64,

    report: Report,
    pool: StringPool,
    table: HashTable,
    null: StrNumber,
    default_type_name: StrNumber,

    buffer_size: BufferSize,
    line: Line,
    scratch: Vec<u8>,
    name: Vec<u8>,
    /// Where the tokens of the name start, and its end.
    name_tokens: Vec<usize>,
    /// The character that separates each token from the one before. Those of longer names formatted earlier
    /// remain, and are used where a name has too many commas.
    name_separators: Vec<u8>,
    out: Vec<u8>,
    bbl: Vec<u8>,

    aux: Vec<AuxFile<'a>>,
    top_level_name: Vec<u8>,
    bibdata_seen: bool,
    bibstyle_seen: bool,
    citation_seen: bool,

    style: Option<StrNumber>,
    style_input: Input<'a>,
    style_line: usize,
    entry_seen: bool,
    read_seen: bool,
    reading_started: bool,
    reading_completed: bool,
    code: Vec<Code>,
    /// How many locations the code would occupy in BibTeX, where a quoted
    /// function takes two.
    code_length: usize,
    code_space: usize,
    implicit_functions: i32,
    default_type: HashLocation,
    global_strings: Vec<GlobalString>,
    global_string_space: usize,

    databases: Vec<Database<'a>>,
    database_space: usize,
    current_database: usize,
    database_line: usize,
    entry_key: Vec<u8>,
    field_value: Vec<u8>,
    preambles: Vec<StrNumber>,
    /// The tokens of the current item, for [`items`].
    tokens: Option<Vec<Token>>,

    cites: Vec<Cite>,
    cite_count: usize,
    cites_from_aux: usize,
    /// The number of entries as it is shown in the log.
    cites_reported: usize,
    all_entries: bool,
    /// Where entries that are included only because of `\citation{*}` start.
    all_marker: usize,
    order: Vec<usize>,
    fields: Vec<StrNumber>,
    fields_per_entry: usize,
    entry_integers: Vec<i32>,
    integers_per_entry: usize,
    entry_strings: Vec<Vec<u8>>,
    strings_per_entry: usize,

    stack: Vec<Literal>,
    stack_space: usize,
    frames: Vec<Frame>,
    /// Strings from this one on belong to the command being executed.
    first_temporary: StrNumber,
    entry: Option<usize>,
    brace_level: i32,
    after_colon: bool,
    call_counts: [i32; builtins::COUNT],
}

impl<'a> Run<'a> {
    fn new(files: &'a Files<'a>, options: &Options, cancelled: &'a dyn Fn() -> bool) -> Self {
        let options = Options {
            max_strings: options.max_strings.clamp(MINIMUM_STRINGS, i32::MAX as usize - 1),
            entry_string_size: options.entry_string_size.max(MINIMUM_ENTRY_STRING),
            global_string_size: options.global_string_size.max(MINIMUM_GLOBAL_STRING),
            max_print_line: options.max_print_line.max(MINIMUM_PRINT_LINE),
            max_memory: options.max_memory.min(i32::MAX as usize),
            ..options.clone()
        };
        Self {
            files,
            cancelled,
            steps: 0,
            report: Report::new(options.max_memory),
            pool: StringPool::new(options.max_strings),
            table: HashTable::new(options.max_strings.max(MINIMUM_HASH_SIZE)),
            null: 0,
            default_type_name: 0,
            buffer_size: BufferSize::new(),
            line: Line::default(),
            scratch: Vec::new(),
            name: Vec::new(),
            name_tokens: Vec::new(),
            name_separators: Vec::new(),
            out: Vec::new(),
            bbl: Vec::new(),
            aux: Vec::new(),
            top_level_name: Vec::new(),
            bibdata_seen: false,
            bibstyle_seen: false,
            citation_seen: false,
            style: None,
            style_input: Input::default(),
            style_line: 0,
            entry_seen: false,
            read_seen: false,
            reading_started: false,
            reading_completed: false,
            code: Vec::new(),
            code_length: 0,
            code_space: style::CODE_INCREMENT,
            implicit_functions: 0,
            default_type: 0,
            global_strings: Vec::new(),
            global_string_space: style::GLOBAL_STRINGS_INCREMENT,
            databases: Vec::new(),
            database_space: DATABASES_INCREMENT,
            current_database: 0,
            database_line: 0,
            entry_key: Vec::new(),
            field_value: Vec::new(),
            preambles: Vec::new(),
            tokens: None,
            cites: vec![Cite::UNUSED; INITIAL_CITES],
            cite_count: 0,
            cites_from_aux: 0,
            cites_reported: 0,
            all_entries: false,
            all_marker: 0,
            order: Vec::new(),
            fields: vec![0; INITIAL_FIELDS],
            fields_per_entry: 0,
            entry_integers: Vec::new(),
            integers_per_entry: 0,
            entry_strings: Vec::new(),
            strings_per_entry: 0,
            stack: Vec::new(),
            stack_space: execute::STACK_INCREMENT,
            frames: Vec::new(),
            first_temporary: 0,
            entry: None,
            brace_level: 0,
            after_colon: false,
            call_counts: [0; builtins::COUNT],
            options,
        }
    }

    fn start(&mut self, stem: &[u8], contents: Cow<'a, [u8]>) -> Step {
        self.define_known_strings()?;
        self.top_level_name = stem.to_vec();
        self.insert_text(stem, Ilk::Text)?;
        let file_name = [stem, b".aux"].concat();
        let at = self.insert_text(&file_name, Ilk::AuxFile)?;
        self.aux.push(AuxFile { name: self.table.text(at), input: Input::new(contents), line: 0 });
        self.report.print(BANNER);
        self.report.log(format!(
            "Capacity: max_strings={}, hash_size={}, hash_prime={}\n",
            self.options.max_strings,
            self.table.size(),
            self.table.prime()
        ));
        Ok(())
    }

    fn insert_text(&mut self, text: &[u8], ilk: Ilk) -> Step<HashLocation> {
        Ok(self.table.find_or_insert(&mut self.pool, &mut self.report, text, ilk)?.at)
    }

    fn define_known_strings(&mut self) -> Step {
        const KNOWN: [(Ilk, &[&str]); 5] = [
            (Ilk::FileExtension, &[".aux", ".bbl", ".blg", ".bst", ".bib"]),
            (Ilk::FileArea, &["texinputs:", "texbib:"]),
            (Ilk::AuxCommand, &["\\citation", "\\bibdata", "\\bibstyle", "\\@input"]),
            (
                Ilk::BstCommand,
                &["entry", "execute", "function", "integers", "iterate", "macro", "read", "reverse", "sort", "strings"],
            ),
            (Ilk::BibCommand, &["comment", "preamble", "string"]),
        ];
        const LETTERS: [&str; 13] = ["i", "j", "oe", "OE", "ae", "AE", "aa", "AA", "o", "O", "l", "L", "ss"];
        for (ilk, names) in KNOWN {
            for name in names {
                self.insert_text(name.as_bytes(), ilk)?;
            }
        }
        for (number, (name, _)) in builtins::ALL.iter().enumerate() {
            self.define_function(name, FunctionClass::BuiltIn, number as i32)?;
        }
        let null = self.insert_text(b"", Ilk::Text)?;
        self.table.set_class(null, FunctionClass::StringLiteral);
        self.null = self.table.text(null);
        let default_type = self.insert_text(b"default.type", Ilk::Text)?;
        self.table.set_class(default_type, FunctionClass::StringLiteral);
        self.default_type_name = self.table.text(default_type);
        for name in LETTERS {
            self.insert_text(name.as_bytes(), Ilk::ControlSequence)?;
        }
        self.default_type = self.table.find(&self.pool, b"skip$", Ilk::Function).at;
        self.define_function("crossref", FunctionClass::Field, entry::CROSSREF as i32)?;
        self.fields_per_entry = entry::PREDEFINED_FIELDS;
        self.define_function("sort.key$", FunctionClass::StringEntryVariable, entry::SORT_KEY as i32)?;
        self.strings_per_entry = 1;
        let (entry_size, global_size) = (self.options.entry_string_size, self.options.global_string_size);
        self.define_function("entry.max$", FunctionClass::IntegerGlobalVariable, entry_size as i32)?;
        self.define_function("global.max$", FunctionClass::IntegerGlobalVariable, global_size as i32)
    }

    fn define_function(&mut self, name: &str, class: FunctionClass, info: i32) -> Step {
        let at = self.insert_text(name.as_bytes(), Ilk::Function)?;
        self.table.set_class(at, class);
        self.table.set_info(at, info);
        Ok(())
    }

    fn process(&mut self) -> Step {
        self.read_auxiliary_files()?;
        match self.read_style() {
            Ok(()) | Err(Stop::EndOfStyle) => Ok(()),
            Err(stop) => Err(stop),
        }
    }

    fn check_progress(&mut self) -> Step {
        if (self.cancelled)() {
            return Err(Stop::Cancelled);
        }
        let stack = self.stack.len() * size_of::<Literal>();
        self.report.check_memory(self.report.log.len().max(self.bbl.len()).max(stack))
    }

    fn count_step(&mut self) -> Step {
        self.steps += 1;
        if self.steps.is_multiple_of(STEPS_BETWEEN_CHECKS) {
            self.check_progress()?;
        }
        Ok(())
    }

    fn finish(&mut self) {
        if self.reading_started && !self.reading_completed {
            self.report.print(format!("Aborted at line {} of file ", self.database_line));
            let name = self.database_name();
            self.report.print(name);
            self.report.print("\n");
        }
        self.log_statistics();
        self.report.print_history();
    }

    fn log_statistics(&mut self) {
        let total = self.call_counts.iter().fold(0i32, |sum, &n| sum.wrapping_add(n));
        self.report.log(format!(
            "You've used {} {},\n            {} wiz_defined-function locations,\n            {} strings with {} characters,\nand the built_in function-call counts, {total} in all, are:\n",
            self.cites_reported,
            if self.cites_reported == 1 { "entry" } else { "entries" },
            self.code_length,
            self.pool.next(),
            self.pool.characters(),
        ));
        for ((name, _), count) in builtins::ALL.iter().zip(self.call_counts) {
            self.report.log(format!("{name} -- {count}\n"));
        }
    }

    /// Shows the current line, broken where reading stopped, and counts the error.
    fn show_line_and_mark_error(&mut self) {
        let shown = |c: &u8| if tables::is_white(*c) { b' ' } else { *c };
        let line = &self.line;
        let read: Vec<u8> = line.read().iter().map(shown).collect();
        let unread: Vec<u8> = line.unread().iter().map(shown).collect();
        let blank = line.read().iter().all(|&c| tables::is_white(c));
        self.report.print(" : ");
        self.report.print(&read);
        self.report.print("\n : ");
        self.report.print(vec![b' '; read.len()]);
        self.report.print(&unread);
        self.report.print("\n");
        if blank {
            self.report.print("(Error may have been on previous line)\n");
        }
        self.report.mark_error();
    }

    fn print_string(&mut self, s: StrNumber) {
        self.report.print(self.pool.get(s));
    }

    fn print_token(&mut self) {
        self.report.print(self.line.token());
    }
}
