use crate::cmd::Cmd;
use crate::codes;
use crate::cs::Frozen;
use crate::engine::{Engine, Interaction, R, STACK_SIZE, ScannerStatus};
use crate::hash::H128;
use crate::print::Selector;
use crate::segments::Uses;
use crate::spans::SourcePos;
use crate::state::Meaning;
use crate::token::{CsId, TokList, Token};
use fastex_kpse::{Format, Kpse};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use xxhash_rust::xxh3::xxh3_128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TokenType(pub u8);

impl TokenType {
    pub const PARAMETER: TokenType = TokenType(codes::PARAMETER as u8);
    pub const U_TEMPLATE: TokenType = TokenType(codes::U_TEMPLATE as u8);
    pub const V_TEMPLATE: TokenType = TokenType(codes::V_TEMPLATE as u8);
    pub const BACKED_UP: TokenType = TokenType(codes::BACKED_UP as u8);
    pub const INSERTED: TokenType = TokenType(codes::INSERTED as u8);
    pub const MACRO: TokenType = TokenType(codes::MACRO as u8);
    pub const OUTPUT: TokenType = TokenType(codes::OUTPUT_TEXT as u8);
    pub const EVERY_PAR: TokenType = TokenType(codes::EVERY_PAR_TEXT as u8);
    pub const MARK: TokenType = TokenType(codes::MARK_TEXT as u8);
    pub const EVERY_EOF: TokenType = TokenType(codes::EVERY_EOF_TEXT as u8);
    pub const WRITE: TokenType = TokenType(codes::WRITE_TEXT as u8);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineState {
    MidLine,
    SkipBlanks,
    NewLine,
}

#[derive(Clone, PartialEq, Debug)]
pub enum FileName {
    Terminal,
    Read(u8),
    Pseudo { traced: bool },
    File(Rc<str>),
}

impl FileName {
    pub fn code(&self) -> u32 {
        match self {
            FileName::Terminal => 0,
            FileName::Read(n) => *n as u32,
            FileName::Pseudo { traced: false } => 18,
            FileName::Pseudo { traced: true } => 19,
            FileName::File(_) => 20,
        }
    }
}

#[derive(Clone)]
pub enum Source {
    None,
    Text { data: Rc<[u8]>, pos: usize },
    Pseudo(VecDeque<Vec<u32>>),
}

#[derive(Clone)]
pub struct FileLevel {
    pub buf: Vec<u32>,
    pub loc: usize,
    pub limit: isize,
    pub state: LineState,
    pub name: FileName,
    pub index: usize,
    pub line: i32,
    pub saved_line: i32,
    pub saved_line_file: Option<u32>,
    pub eof_seen: bool,
    pub source: Source,
    pub span_file: u32,
    /// The file lies in the job's directory rather than in TeX's library.
    pub document: bool,
    /// The call site when the file was opened, put back when it ends, since the
    /// expansion that opened it is still the one above the file below.
    pub outer_call_site: SourcePos,
}

impl FileLevel {
    /// The file whose lines `line` numbers, as [`crate::print::PrintedLine`] names it, or
    /// `None` within if it has no number. A level that numbers no lines leaves TeX's line
    /// number as it is.
    pub(crate) fn numbers_lines_of(&self) -> Option<Option<u32>> {
        match self.name {
            FileName::File(_) => Some((self.span_file != 0).then_some(self.span_file)),
            FileName::Pseudo { .. } => Some(Some(0)),
            FileName::Terminal | FileName::Read(_) => None,
        }
    }

    /// Up to where the level has been read, unless the files of source positions leave it out.
    pub(crate) fn reached(&self) -> Option<SourcePos> {
        let at = SourcePos { file: self.span_file, line: self.line as u32, column: self.loc as u32 };
        (self.span_file != 0).then_some(at)
    }

    #[inline]
    fn has_more(&self) -> bool {
        (self.loc as isize) <= self.limit
    }
}

#[derive(Clone)]
pub struct TokLevel {
    pub toks: Rc<[Token]>,
    pub loc: usize,
    pub kind: TokenType,
    pub name: Option<CsId>,
    pub param_start: usize,
}

#[derive(Clone)]
pub enum InputLevel {
    Tokens(TokLevel),
    Backed { tok: Token, read: bool },
    File(Box<FileLevel>),
}

impl InputLevel {
    pub fn terminal() -> InputLevel {
        InputLevel::File(Box::new(FileLevel {
            buf: Vec::new(),
            loc: 0,
            limit: -1,
            state: LineState::NewLine,
            name: FileName::Terminal,
            index: 0,
            line: 0,
            saved_line: 0,
            saved_line_file: None,
            eof_seen: false,
            source: Source::None,
            span_file: 0,
            document: false,
            outer_call_site: SourcePos::default(),
        }))
    }

    #[inline]
    pub fn is_token_list(&self) -> bool {
        !matches!(self, InputLevel::File(_))
    }

    #[inline]
    pub(crate) fn exhausted_token_list(&self) -> bool {
        match self {
            InputLevel::Tokens(t) => {
                t.loc >= t.toks.len() && t.kind != TokenType::V_TEMPLATE && t.kind != TokenType::OUTPUT
            }
            InputLevel::Backed { read, .. } => *read,
            InputLevel::File(_) => false,
        }
    }
}

/// Content hashes keyed by the address of the bytes hashed, each kept with those
/// bytes so that the address cannot be reused while the entry exists.
type HashesByAddress = FxHashMap<usize, (Rc<[u8]>, H128)>;

pub struct FileSystem {
    pub cwd: PathBuf,
    pub overlay: FxHashMap<String, Rc<[u8]>>,
    found: RefCell<FxHashMap<String, Option<String>>>,
    contents: RefCell<FxHashMap<String, Rc<[u8]>>>,
    pub kpse: Option<Kpse>,
    output_directory: Option<String>,
    edits: Vec<TextEdit>,
    edit_from: FxHashMap<usize, usize>,
    edit_to: FxHashMap<usize, usize>,
    written_overlays: Vec<(String, Option<Rc<[u8]>>)>,
    content_hashes: RefCell<HashesByAddress>,
    reads: RefCell<Vec<FileRead>>,
    lookups: RefCell<Vec<Lookup>>,
    /// What the segment in progress has asked, if there is one.
    questions: RefCell<Option<Vec<FileQuestion>>>,
    /// How many texts the job had written when these began to be noted, and whether one of
    /// them is about a text written since.
    written_before_questions: Cell<usize>,
    asks_about_written_since: Cell<bool>,
    /// Files are looked up, but read as if they were empty.
    looks_up_only: bool,
}

/// What a file system had found and logged when a trial began.
pub(crate) struct LookupsAside {
    found: FxHashMap<String, Option<String>>,
    lookups: usize,
    reads: usize,
    written_overlays: usize,
}

/// A name looked up and what it resolved to, `None` when nothing was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lookup {
    pub key: String,
    pub found: Option<String>,
}

/// A question of the document about files, with the answer that it got.
#[derive(Clone)]
pub(crate) enum FileQuestion {
    WhatIsFound(Lookup),
    Contents { file: String, asked: AskedOfFile, text: Option<Rc<[u8]>> },
}

/// What an answer about a file depends on.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum AskedOfFile {
    Existence,
    Size,
    Text,
}

#[derive(Clone, Debug)]
pub struct FileRead {
    pub name: String,
    pub data: Option<Rc<[u8]>>,
    /// Whether the job wrote the file it read.
    pub written: bool,
}

pub struct TextEdit {
    pub file: String,
    pub from: Rc<[u8]>,
    pub to: Rc<[u8]>,
    pub range: Range<usize>,
    pub new_len: usize,
}

impl TextEdit {
    pub fn shift(&self, pos: usize) -> Option<usize> {
        (pos >= self.range.end).then(|| pos - self.range.len() + self.new_len)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AnchorError {
    EditBeforePosition { file: String, edit_start: usize, position: usize },
    UntrackedChange { file: String },
}

impl std::fmt::Display for AnchorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnchorError::EditBeforePosition { file, edit_start, position } => write!(
                f,
                "{file} was edited at byte {edit_start}, before the checkpoint's read position {position}; \
                 restore from an earlier checkpoint"
            ),
            AnchorError::UntrackedChange { file } => write!(
                f,
                "{file} was replaced in the overlay without FileSystem::apply_edit, so the checkpoint's read position \
                 cannot be mapped into the new text"
            ),
        }
    }
}

#[derive(Debug)]
pub enum EditError {
    NoSuchFile(String),
    RangeOutOfBounds { file: String, range: Range<usize>, len: usize },
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::NoSuchFile(name) => write!(f, "cannot edit {name}: it is neither in the overlay nor readable"),
            EditError::RangeOutOfBounds { file, range, len } => {
                write!(f, "cannot edit bytes {range:?} of {file}, which has only {len} bytes")
            }
        }
    }
}

fn address(data: &Rc<[u8]>) -> usize {
    Rc::as_ptr(data) as *const u8 as usize
}

const KPATHSEA_TEX_SUFFIXES: &[&str] = &[".tex", ".sty", ".cls", ".fd", ".aux", ".bbl", ".def", ".clo", ".ldf"];

pub fn shared_kpse(progname: &str) -> Kpse {
    static SHARED: OnceLock<Mutex<FxHashMap<String, Kpse>>> = OnceLock::new();
    let mut map = SHARED.get_or_init(Mutex::default).lock().expect("kpathsea cache lock is not poisoned");
    map.entry(progname.to_string()).or_insert_with(|| Kpse::builder(progname).engine("pdftex").build()).clone()
}

impl FileSystem {
    pub fn new(cwd: impl Into<PathBuf>) -> FileSystem {
        FileSystem::with_progname(cwd, "pdftex")
    }

    pub fn with_progname(cwd: impl Into<PathBuf>, progname: &str) -> FileSystem {
        let cwd = cwd.into();
        let kpse = shared_kpse(progname).with_current_dir(&cwd);
        FileSystem::with_kpse(cwd, Some(kpse))
    }

    pub fn without_search_paths(cwd: impl Into<PathBuf>) -> FileSystem {
        FileSystem::with_kpse(cwd.into(), None)
    }

    fn with_kpse(cwd: PathBuf, kpse: Option<Kpse>) -> FileSystem {
        FileSystem {
            cwd,
            overlay: FxHashMap::default(),
            found: RefCell::default(),
            contents: RefCell::default(),
            kpse,
            output_directory: None,
            edits: Vec::new(),
            edit_from: FxHashMap::default(),
            edit_to: FxHashMap::default(),
            written_overlays: Vec::new(),
            content_hashes: RefCell::default(),
            reads: RefCell::default(),
            lookups: RefCell::default(),
            questions: RefCell::default(),
            written_before_questions: Cell::default(),
            asks_about_written_since: Cell::default(),
            looks_up_only: false,
        }
    }

    pub(crate) fn look_up_only(&mut self, on: bool) {
        self.looks_up_only = on;
    }

    pub(crate) fn set_aside_lookups(&mut self) -> LookupsAside {
        LookupsAside {
            found: self.found.take(),
            lookups: self.lookups_mark(),
            reads: self.reads_mark(),
            written_overlays: self.written_overlay_mark(),
        }
    }

    /// Forgets what was looked up, read and written since `aside` was made.
    pub(crate) fn take_back_lookups(&mut self, aside: LookupsAside) {
        self.undo_written_overlays(aside.written_overlays);
        self.forget_reads_after(aside.reads);
        self.lookups.borrow_mut().truncate(aside.lookups);
        self.found = RefCell::new(aside.found);
    }

    pub fn lookups_since(&self, mark: usize) -> Vec<Lookup> {
        self.lookups.borrow()[mark..].to_vec()
    }

    fn exists(&self, found: &str) -> bool {
        self.known_as(found) || self.cwd.join(found).is_file()
    }

    /// Makes the job write its files to `directory`, relative to the current directory
    /// unless absolute, and look there first for the files it reads, as pdfTeX does with
    /// `-output-directory`.
    pub fn set_output_directory(&mut self, directory: &str) {
        let directory = directory.trim_end_matches('/');
        let directory = directory.strip_prefix("./").unwrap_or(directory);
        self.output_directory = (!directory.is_empty() && directory != ".").then(|| directory.to_string());
        self.found.borrow_mut().clear();
    }

    /// The name under which a file the job writes as `name` can be read.
    pub fn written_name(&self, name: &str) -> String {
        format!("{}/{name}", self.output_directory.as_deref().unwrap_or("."))
    }

    /// The file `name` in the output directory. As in web2c's `open_input`, the name is
    /// tried only as it is, without adding an extension.
    pub fn find_in_output_directory(&self, name: &str) -> Option<String> {
        let directory = self.output_directory.as_ref()?;
        if Path::new(name).is_absolute() {
            return None;
        }
        let path = format!("{directory}/{}", name.strip_prefix("./").unwrap_or(name));
        self.overlay_hit(std::slice::from_ref(&path)).or_else(|| self.cwd.join(&path).is_file().then_some(path))
    }

    /// The names, relative to the current directory, under which a file would be found
    /// ahead of, or in place of, what the lookups from `mark` on found.
    pub fn unused_candidates_since(&self, mark: usize) -> Vec<String> {
        let lookups = self.lookups.borrow();
        let mut names = Vec::new();
        for lookup in &lookups[mark.min(lookups.len())..] {
            let Some(name) = lookup.key.strip_prefix("tex:").filter(|n| !Path::new(n).is_absolute()) else { continue };
            let name = name.strip_prefix("./").unwrap_or(name);
            let in_output = self.output_directory.iter().map(|d| format!("{d}/{name}"));
            let found = lookup.found.as_deref().map(|f| f.strip_prefix("./").unwrap_or(f));
            let candidates = in_output.chain([name.to_string(), format!("{name}.tex")]);
            names.extend(candidates.filter(|candidate| found != Some(candidate)));
        }
        names
    }

    pub fn lookups_mark(&self) -> usize {
        self.lookups.borrow().len()
    }

    fn cached(&self, key: String, find: impl FnOnce() -> Option<String>) -> Option<String> {
        let found = self.found_before_or(key.clone(), find);
        self.note_question(|| FileQuestion::WhatIsFound(Lookup { key, found: found.clone() }));
        found
    }

    fn found_before_or(&self, key: String, find: impl FnOnce() -> Option<String>) -> Option<String> {
        if let Some(r) = self.found.borrow().get(&key) {
            return r.clone();
        }
        let r = find();
        if self.looks_up_only || !r.as_deref().is_some_and(|f| self.written_by_job(f)) {
            self.lookups.borrow_mut().push(Lookup { key: key.clone(), found: r.clone() });
        }
        self.found.borrow_mut().insert(key, r.clone());
        r
    }

    fn written_by_job(&self, name: &str) -> bool {
        self.written_overlays.iter().any(|(n, _)| n == name)
    }

    /// Every name looked up so far, found or not, in order, apart from those that found
    /// a file the job wrote.
    pub fn lookups(&self) -> Vec<Lookup> {
        self.lookups.borrow().clone()
    }

    /// Whether each lookup gives what it gave, when made anew.
    pub fn finds_as_before(&self, lookups: &[Lookup]) -> bool {
        if lookups.is_empty() {
            return true;
        }
        let (known, mark) = (self.found.take(), self.lookups_mark());
        let same = lookups.iter().all(|l| self.look_up_again(&l.key).as_ref() == Some(&l.found));
        self.lookups.borrow_mut().truncate(mark);
        self.found.replace(known);
        same
    }

    /// What a [`Lookup`]'s key resolves to now; `None` for a key of no known kind.
    pub fn look_up_again(&self, key: &str) -> Option<Option<String>> {
        let (kind, name) = key.split_once(':')?;
        match kind {
            "tex" => Some(self.find(name)),
            "tfm" => Some(self.find_tfm(name)),
            "web2c" => Some(self.find_web2c(name)),
            _ => None,
        }
    }

    /// A configuration file of web2c's, such as a `-translate-file`.
    pub fn find_web2c(&self, name: &str) -> Option<String> {
        self.cached(format!("web2c:{name}"), || {
            let path = self.kpse.as_ref()?.find_must_exist(name, Format::Web2c)?;
            Some(path.to_string_lossy().into_owned())
        })
    }

    /// The contents of a file as [`FileSystem::read`] would give them, without
    /// recording the read.
    pub fn contents(&self, found: &str) -> Option<Rc<[u8]>> {
        self.read_unlogged(found)
    }

    fn overlay_hit(&self, candidates: &[String]) -> Option<String> {
        candidates
            .iter()
            .find(|c| self.overlay.contains_key(c.as_str()))
            .cloned()
            .or_else(|| candidates.iter().map(|c| format!("./{c}")).find(|c| self.overlay.contains_key(c.as_str())))
    }

    pub fn find(&self, name: &str) -> Option<String> {
        self.cached(format!("tex:{name}"), || {
            let candidates = if KPATHSEA_TEX_SUFFIXES.iter().any(|s| name.ends_with(s)) {
                vec![name.to_string()]
            } else {
                vec![format!("{name}.tex"), name.to_string()]
            };
            self.find_in_output_directory(name).or_else(|| self.overlay_hit(&candidates)).or_else(|| {
                let path = self.kpse.as_ref()?.find_must_exist(name, Format::Tex)?;
                Some(path.to_string_lossy().into_owned())
            })
        })
    }

    pub fn find_tfm(&self, name: &str) -> Option<String> {
        self.cached(format!("tfm:{name}"), || {
            let candidates = if name.ends_with(".tfm") {
                vec![name.to_string()]
            } else {
                vec![format!("{name}.tfm"), name.to_string()]
            };
            self.overlay_hit(&candidates).or_else(|| {
                let path = self.kpse.as_ref()?.find_must_exist(name, Format::Tfm)?;
                Some(path.to_string_lossy().into_owned())
            })
        })
    }

    pub fn add_overlay(&mut self, name: String, data: Rc<[u8]>) {
        self.overlay.insert(name, data);
        self.found.borrow_mut().clear();
    }

    pub fn add_written(&mut self, name: String, data: Rc<[u8]>) {
        let previous = self.overlay.insert(name.clone(), data);
        self.written_overlays.push((name, previous));
        self.found.borrow_mut().clear();
    }

    pub fn written_overlay_mark(&self) -> usize {
        self.written_overlays.len()
    }

    pub fn undo_written_overlays(&mut self, mark: usize) {
        while self.written_overlays.len() > mark {
            let (name, previous) = self.written_overlays.pop().unwrap();
            match previous {
                Some(data) => self.overlay.insert(name, data),
                None => self.overlay.remove(&name),
            };
        }
        self.found.borrow_mut().clear();
    }

    pub fn written_overlays_since(&self, mark: usize) -> impl Iterator<Item = &str> {
        self.written_overlays[mark..].iter().map(|(name, _)| name.as_str())
    }

    /// Fails if `text` of the open file `name` is neither what the job was given under that
    /// name nor a text that it has written there.
    pub(crate) fn check_unreplaced(&self, name: &str, text: &Rc<[u8]>) -> Result<(), AnchorError> {
        let given_and_written =
            self.written_overlays.iter().filter(|(n, _)| n == name).map(|(_, before)| before.as_ref());
        let mut texts = given_and_written.chain([self.overlay.get(name)]).flatten().peekable();
        if texts.peek().is_none() || texts.any(|t| Rc::ptr_eq(t, text)) {
            Ok(())
        } else {
            Err(AnchorError::UntrackedChange { file: name.to_string() })
        }
    }

    pub fn overlay_before_written_since(&self, name: &str, mark: usize) -> Option<Rc<[u8]>> {
        match self.written_overlays[mark..].iter().find(|(n, _)| n == name) {
            Some((_, previous)) => previous.clone(),
            None => self.overlay.get(name).cloned(),
        }
    }

    fn known_as(&self, name: &str) -> bool {
        self.overlay.contains_key(name) || self.contents.borrow().contains_key(name)
    }

    pub fn apply_edit(&mut self, file: &str, range: Range<usize>, new_text: &[u8]) -> Result<(), EditError> {
        let alias = match file.strip_prefix("./") {
            Some(bare) => bare.to_string(),
            None => format!("./{file}"),
        };
        let from = [file, alias.as_str()]
            .iter()
            .find_map(|name| self.overlay.get(*name).cloned().or_else(|| self.contents.borrow().get(*name).cloned()))
            .or_else(|| self.read_unlogged(file))
            .ok_or_else(|| EditError::NoSuchFile(file.to_string()))?;
        if range.start > range.end || range.end > from.len() {
            return Err(EditError::RangeOutOfBounds { file: file.to_string(), range, len: from.len() });
        }
        let mut text = Vec::with_capacity(from.len() - range.len() + new_text.len());
        text.extend_from_slice(&from[..range.start]);
        text.extend_from_slice(new_text);
        text.extend_from_slice(&from[range.end..]);
        let to: Rc<[u8]> = text.into();
        for data in self.overlay.values_mut() {
            if Rc::ptr_eq(data, &from) {
                *data = to.clone();
            }
        }
        if self.known_as(&alias) {
            self.overlay.insert(alias, to.clone());
        }
        self.overlay.insert(file.to_string(), to.clone());
        self.found.borrow_mut().clear();
        let i = self.edits.len();
        self.edit_from.entry(address(&from)).or_insert(i);
        self.edit_to.entry(address(&to)).or_insert(i);
        self.edits.push(TextEdit { file: file.to_string(), from, to, range, new_len: new_text.len() });
        Ok(())
    }

    pub fn edits(&self) -> &[TextEdit] {
        &self.edits
    }

    /// The edit made to this version of a text, if any.
    pub fn edit_of(&self, data: &Rc<[u8]>) -> Option<&TextEdit> {
        self.edit_from.get(&address(data)).map(|&i| &self.edits[i])
    }

    /// The edit that produced this version of a text, if any.
    fn edit_producing(&self, data: &Rc<[u8]>) -> Option<&TextEdit> {
        self.edit_to.get(&address(data)).map(|&i| &self.edits[i])
    }

    /// Moves a read position in `data` through the edits made since, to the same place in
    /// the latest version. Returns `None` when an edit replaced text around the position,
    /// and otherwise whether some edit came after the position, which changes the text
    /// left to read.
    pub fn follow_edits(&self, data: &mut Rc<[u8]>, pos: &mut usize) -> Option<bool> {
        let mut text_left_changed = false;
        while let Some(e) = self.edit_of(data) {
            if *pos <= e.range.start {
                text_left_changed = true;
            } else {
                *pos = e.shift(*pos)?;
            }
            *data = e.to.clone();
        }
        Some(text_left_changed)
    }

    pub fn is_same_or_later_version(&self, earlier: &Rc<[u8]>, later: &Rc<[u8]>) -> bool {
        let mut data = earlier.clone();
        loop {
            if Rc::ptr_eq(&data, later) {
                return true;
            }
            match self.edit_of(&data) {
                Some(e) => data = e.to.clone(),
                None => return false,
            }
        }
    }

    pub fn replace_base(&mut self, name: &str, data: Rc<[u8]>) {
        match self.written_overlays.iter_mut().find(|(n, _)| n == name) {
            Some((_, previous)) => *previous = Some(data),
            None => {
                self.overlay.insert(name.to_string(), data);
            }
        }
        self.found.borrow_mut().clear();
    }

    pub fn current_version(&self, data: &Rc<[u8]>, pos: usize) -> Result<(Rc<[u8]>, usize), AnchorError> {
        let mut data = data.clone();
        while let Some(e) = self.edit_of(&data) {
            if e.range.start < pos {
                return Err(AnchorError::EditBeforePosition {
                    file: e.file.clone(),
                    edit_start: e.range.start,
                    position: pos,
                });
            }
            data = e.to.clone();
        }
        Ok((data, pos))
    }

    pub fn suffix_identity(&self, data: &Rc<[u8]>, pos: usize) -> (H128, usize) {
        let (mut data, mut pos) = (data.clone(), pos);
        while let Some(e) = self.edit_producing(&data) {
            if pos < e.range.start + e.new_len {
                break;
            }
            pos = pos - e.new_len + e.range.len();
            data = e.from.clone();
        }
        (self.content_hash(&data), data.len().saturating_sub(pos))
    }

    pub fn content_hash(&self, data: &Rc<[u8]>) -> H128 {
        let key = address(data);
        if let Some((_, h)) = self.content_hashes.borrow().get(&key) {
            return *h;
        }
        let h = xxh3_128(data);
        let h = H128(h as u64, (h >> 64) as u64);
        self.content_hashes.borrow_mut().insert(key, (data.clone(), h));
        h
    }

    pub fn read(&self, found: &str) -> Option<Rc<[u8]>> {
        self.read_to_ask(AskedOfFile::Text, found)
    }

    /// Reads a file for a document that only asks this about it.
    pub(crate) fn read_to_ask(&self, asked: AskedOfFile, found: &str) -> Option<Rc<[u8]>> {
        if self.looks_up_only {
            return self.exists(found).then(|| Rc::from(&[][..]));
        }
        let data = self.read_unlogged(found);
        self.note_contents(asked, found, &data);
        let written = self.written_by_job(found);
        self.reads.borrow_mut().push(FileRead { name: found.to_string(), data: data.clone(), written });
        data
    }

    pub(crate) fn note_contents(&self, asked: AskedOfFile, file: &str, text: &Option<Rc<[u8]>>) {
        self.note_question(|| {
            let mut written = self.written_overlays.iter().skip(self.written_before_questions.get());
            if written.any(|(name, _)| name == file) {
                self.asks_about_written_since.set(true);
            }
            FileQuestion::Contents { file: file.to_string(), asked, text: text.clone() }
        });
    }

    fn note_question(&self, question: impl FnOnce() -> FileQuestion) {
        if let Some(questions) = self.questions.borrow_mut().as_mut() {
            questions.push(question());
        }
    }

    /// Notes the questions asked from here on, for a segment that begins.
    pub(crate) fn begin_noting_questions(&self) {
        self.questions.borrow_mut().get_or_insert_default().clear();
        self.written_before_questions.set(self.written_overlays.len());
        self.asks_about_written_since.set(false);
    }

    /// Whether one of the questions is about a file that the job has written since they
    /// are noted, whose answer another run may give only after writing it too.
    pub(crate) fn asks_about_written_since(&self) -> bool {
        self.asks_about_written_since.get()
    }

    pub(crate) fn set_questions_aside(&self) -> Option<Vec<FileQuestion>> {
        self.questions.take()
    }

    pub(crate) fn take_questions_back(&self, questions: Option<Vec<FileQuestion>>) {
        self.questions.replace(questions);
    }

    /// The different questions asked since they are noted.
    pub(crate) fn take_questions(&self) -> Box<[FileQuestion]> {
        let mut asked = FxHashSet::default();
        let mut questions = self.questions.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default();
        questions.retain(|question| match question {
            FileQuestion::WhatIsFound(lookup) => asked.insert((lookup.key.clone(), None)),
            FileQuestion::Contents { file, asked: what, .. } => asked.insert((file.clone(), Some(*what))),
        });
        questions.into()
    }

    /// Whether the questions have the same answers now.
    pub(crate) fn answers_as_before(&self, questions: &[FileQuestion]) -> bool {
        let being_noted = self.set_questions_aside();
        let same = questions.iter().all(|question| match question {
            FileQuestion::WhatIsFound(lookup) => self.look_up_again(&lookup.key).as_ref() == Some(&lookup.found),
            FileQuestion::Contents { file, asked, text } => {
                let now = self.read_unlogged(file);
                match asked {
                    AskedOfFile::Existence => text.is_some() == now.is_some(),
                    AskedOfFile::Size => text.as_ref().map(|t| t.len()) == now.map(|t| t.len()),
                    AskedOfFile::Text => match (text, now) {
                        (Some(then), Some(now)) => self.is_same_text(then, &now),
                        (then, now) => then.is_none() && now.is_none(),
                    },
                }
            }
        });
        self.take_questions_back(being_noted);
        same
    }

    pub(crate) fn is_same_text(&self, a: &Rc<[u8]>, b: &Rc<[u8]>) -> bool {
        Rc::ptr_eq(a, b) || a.len() == b.len() && self.content_hash(a) == self.content_hash(b)
    }

    /// Logs the reads of a segment that asked these questions.
    pub(crate) fn read_again(&self, questions: &[FileQuestion]) {
        for question in questions {
            if let FileQuestion::Contents { file, asked, .. } = question {
                self.read_to_ask(*asked, file);
            }
        }
    }

    pub fn reads_mark(&self) -> usize {
        self.reads.borrow().len()
    }

    pub fn reads_since(&self, mark: usize) -> Vec<FileRead> {
        self.reads.borrow()[mark..].to_vec()
    }

    pub fn forget_reads_after(&self, mark: usize) {
        self.reads.borrow_mut().truncate(mark);
    }

    fn read_unlogged(&self, found: &str) -> Option<Rc<[u8]>> {
        if let Some(d) = self.overlay.get(found) {
            return Some(d.clone());
        }
        if let Some(d) = self.contents.borrow().get(found) {
            return Some(d.clone());
        }
        let path = if Path::new(found).is_absolute() { PathBuf::from(found) } else { self.cwd.join(found) };
        let data: Rc<[u8]> = std::fs::read(path).ok()?.into();
        self.contents.borrow_mut().insert(found.to_string(), data.clone());
        Some(data)
    }
}

pub fn next_text_line(data: &[u8], pos: &mut usize, out: &mut Vec<u32>) -> bool {
    if *pos >= data.len() {
        return false;
    }
    let start = *pos;
    let mut i = start;
    while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
        i += 1;
    }
    let mut end = i;
    if i < data.len() {
        if data[i] == b'\r' && i + 1 < data.len() && data[i + 1] == b'\n' {
            i += 1;
        }
        i += 1;
    }
    *pos = i;
    while end > start && data[end - 1] == b' ' {
        end -= 1;
    }
    out.clear();
    out.extend(data[start..end].iter().map(|&b| b as u32));
    true
}

fn is_hex(c: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&c) || (b'a' as u32..=b'f' as u32).contains(&c)
}

fn hex_val(c: u32) -> u32 {
    if c <= b'9' as u32 { c - b'0' as u32 } else { c - b'a' as u32 + 10 }
}

const CAT_ESCAPE: i32 = Cmd::ESCAPE.0 as i32;
const CAT_LEFT_BRACE: i32 = Cmd::LEFT_BRACE.0 as i32;
const CAT_RIGHT_BRACE: i32 = Cmd::RIGHT_BRACE.0 as i32;
const CAT_CAR_RET: i32 = Cmd::CAR_RET.0 as i32;
const CAT_IGNORE: i32 = Cmd::IGNORE.0 as i32;
const CAT_SPACER: i32 = Cmd::SPACER.0 as i32;
const CAT_LETTER: i32 = Cmd::LETTER.0 as i32;
const CAT_ACTIVE: i32 = Cmd::ACTIVE_CHAR.0 as i32;
const CAT_COMMENT: i32 = Cmd::COMMENT.0 as i32;
const CAT_INVALID: i32 = Cmd::INVALID_CHAR.0 as i32;
const CAT_SUP_MARK: i32 = Cmd::SUP_MARK.0 as i32;

enum FileStep {
    Token,
    Restart,
    ReadLineEnded,
}

impl Engine {
    fn end_line_char_inactive(&self) -> bool {
        let c = self.int_par(codes::END_LINE_CHAR_CODE);
        !(0..=255).contains(&c)
    }

    pub fn push_input(&mut self, level: InputLevel) -> R<()> {
        if self.input_stack.len() >= STACK_SIZE {
            return Err(self.overflow("input stack size", STACK_SIZE));
        }
        if matches!(self.cur, InputLevel::File(_))
            && !matches!(&level, InputLevel::Tokens(t) if t.kind == TokenType::MACRO)
        {
            self.note_call_site();
        }
        let old = std::mem::replace(&mut self.cur, level);
        self.input_stack.push(old);
        Ok(())
    }

    pub fn pop_input(&mut self) {
        if let Some(prev) = self.input_stack.pop() {
            self.cur = prev;
        }
    }

    pub fn begin_token_list(&mut self, toks: Rc<[Token]>, kind: TokenType) -> R<()> {
        let param_start = self.param_stack.len();
        self.push_input(InputLevel::Tokens(TokLevel { toks, loc: 0, kind, name: None, param_start }))
    }

    pub fn begin_macro_list(&mut self, toks: Rc<[Token]>, body_start: usize, name: CsId, param_start: usize) -> R<()> {
        self.push_input(InputLevel::Tokens(TokLevel {
            toks,
            loc: body_start,
            kind: TokenType::MACRO,
            name: Some(name),
            param_start,
        }))
    }

    pub fn begin_toks_param(&mut self, t: &TokList, kind: TokenType) -> R<()> {
        if self.int_par(codes::TRACING_MACROS_CODE) > 1 {
            self.begin_diagnostic();
            self.print_nl("");
            match kind {
                TokenType::MARK => self.print_esc("mark"),
                TokenType::WRITE => self.print_esc("write"),
                _ => {
                    let loc = kind.0 as u32 - codes::OUTPUT_TEXT + codes::OUTPUT_ROUTINE_LOC;
                    self.print_cmd_chr(Cmd::ASSIGN_TOKS, loc)
                }
            }
            self.print_raw("->");
            self.token_show(&t.toks);
            self.end_diagnostic(false);
        }
        self.begin_token_list(t.toks.clone(), kind)
    }

    pub fn end_token_list(&mut self) -> R<()> {
        if let InputLevel::Tokens(t) = &self.cur {
            if t.kind == TokenType::MACRO {
                let ps = t.param_start;
                self.param_stack.truncate(ps);
            } else if t.kind == TokenType::OUTPUT && !self.page.output_can_end {
                return Err(self.fatal_error("Unbalanced output routine"));
            } else if t.kind == TokenType::U_TEMPLATE {
                if self.align_state > 500_000 {
                    self.align_state = 0;
                } else {
                    return Err(self.fatal_error("(interwoven alignment preambles are not allowed)"));
                }
            }
        }
        self.pop_input();
        Ok(())
    }

    pub fn back_input(&mut self) -> R<()> {
        while self.cur.exhausted_token_list() {
            self.end_token_list()?;
        }
        let t = self.cur_tok;
        if !t.is_cs() {
            match t.cmd() {
                Cmd::LEFT_BRACE => self.align_state -= 1,
                Cmd::RIGHT_BRACE => self.align_state += 1,
                _ => {}
            }
        }
        self.push_input(InputLevel::Backed { tok: t, read: false })
    }

    pub fn back_error(&mut self) -> R<()> {
        self.back_input()?;
        self.error()
    }

    pub fn ins_error(&mut self) -> R<()> {
        self.back_input()?;
        if let InputLevel::Backed { tok, .. } = self.cur {
            self.cur = InputLevel::Tokens(TokLevel {
                toks: Rc::from([tok]),
                loc: 0,
                kind: TokenType::INSERTED,
                name: None,
                param_start: self.param_stack.len(),
            });
        }
        self.error()
    }

    pub fn ins_list(&mut self, toks: Vec<Token>) -> R<()> {
        self.begin_token_list(toks.into(), TokenType::INSERTED)
    }

    pub fn back_list(&mut self, toks: Vec<Token>) -> R<()> {
        self.begin_token_list(toks.into(), TokenType::BACKED_UP)
    }

    pub fn begin_file_reading(&mut self, name: FileName, source: Source) -> R<()> {
        if self.in_open == crate::engine::MAX_IN_OPEN {
            return Err(self.overflow("text input levels", crate::engine::MAX_IN_OPEN));
        }
        self.note_texts_of_open_levels();
        self.in_open += 1;
        self.grp_stack[self.in_open] = self.cur_boundary;
        self.if_stack[self.in_open] = self.cond_stack.len();
        let span_file = match &name {
            FileName::File(file) if self.spans.enabled || self.prov.enabled => self.spans.file(file),
            _ => 0,
        };
        let document = match &name {
            FileName::File(file) if self.prov.enabled => {
                let path = std::path::Path::new(&**file);
                !path.is_absolute() || path.starts_with(&self.fs.cwd)
            }
            _ => false,
        };
        let level = FileLevel {
            document,
            outer_call_site: self.spans.call_site,
            buf: Vec::new(),
            loc: 0,
            limit: -1,
            state: LineState::MidLine,
            name,
            index: self.in_open,
            line: 0,
            saved_line: self.line,
            saved_line_file: self.line_file,
            eof_seen: false,
            source,
            span_file,
        };
        if let Some(file) = level.numbers_lines_of() {
            self.line_file = file;
        }
        self.push_input(InputLevel::File(Box::new(level)))
    }

    pub fn end_file_reading(&mut self) {
        let mut read_a_file = false;
        if let InputLevel::File(f) = &self.cur {
            self.line = f.saved_line;
            self.line_file = f.saved_line_file;
            self.spans.call_site = f.outer_call_site;
            read_a_file = matches!(f.name, FileName::File(_));
        }
        self.pop_input();
        self.note_texts_of_open_levels();
        self.in_open -= 1;
        self.segments.files_kept = self.segments.files_kept.min(self.in_open);
        if read_a_file {
            self.file_ended();
        }
    }

    pub fn firm_up_line(f: &mut FileLevel, end_line_char: i32, inactive: bool) {
        f.limit = f.buf.len() as isize;
        if inactive {
            f.limit -= 1;
        } else {
            f.buf.push(end_line_char as u32);
        }
        f.loc = 0;
    }

    /// TeX's `get_next`. A token from a token list that needs no expansion, alignment or
    /// parameter handling is taken inline; everything else goes to [`Self::get_next_slow`].
    #[inline(always)]
    pub fn get_next(&mut self) -> R<()> {
        if let InputLevel::Tokens(tl) = &mut self.cur
            && let Some(&t) = tl.toks.get(tl.loc)
        {
            let (cs, cmd, chr) = if t.is_cs() {
                let cs = t.cs_id();
                let m = self.st.eqtb.meaning(cs);
                (Some(cs), m.cmd(), m.chr())
            } else {
                (None, t.cmd(), t.chr())
            };
            if cmd < Cmd::OUTER_CALL && !(Cmd::TAB_MARK..=Cmd::CAR_RET).contains(&cmd) {
                crate::stats::bump(crate::stats::Counter::GetNext);
                tl.loc += 1;
                self.cur_cs = cs;
                self.cur_cmd = cmd;
                self.cur_chr = chr;
                if cs.is_none() {
                    if cmd == Cmd::LEFT_BRACE {
                        self.align_state += 1;
                    } else if cmd == Cmd::RIGHT_BRACE {
                        self.align_state -= 1;
                    }
                }
                return Ok(());
            }
        }
        self.get_next_slow()
    }

    #[inline(never)]
    fn get_next_slow(&mut self) -> R<()> {
        crate::stats::bump(crate::stats::Counter::GetNext);
        'restart: loop {
            self.cur_cs = None;
            match &mut self.cur {
                InputLevel::Backed { tok, read } => {
                    if *read {
                        self.end_token_list()?;
                        continue 'restart;
                    }
                    *read = true;
                    let t = *tok;
                    if self.token_from_list(t, false)? {
                        continue 'restart;
                    }
                }
                InputLevel::Tokens(tl) => {
                    if tl.loc >= tl.toks.len() {
                        self.end_token_list()?;
                        continue 'restart;
                    }
                    let t = tl.toks[tl.loc];
                    tl.loc += 1;
                    if self.token_from_list(t, true)? {
                        continue 'restart;
                    }
                }
                InputLevel::File(_) => match self.next_from_file()? {
                    FileStep::Token => {}
                    FileStep::Restart => continue 'restart,
                    FileStep::ReadLineEnded => return Ok(()),
                },
            }
            if self.cur_cmd <= Cmd::CAR_RET && self.cur_cmd >= Cmd::TAB_MARK && self.align_state == 0 {
                self.insert_v_template()?;
                continue 'restart;
            }
            return Ok(());
        }
    }

    #[inline]
    fn token_from_list(&mut self, t: Token, in_list: bool) -> R<bool> {
        if t.is_cs() {
            let cs = t.cs_id();
            self.cur_cs = Some(cs);
            let m = self.st.eqtb.meaning(cs);
            self.cur_cmd = m.cmd();
            self.cur_chr = m.chr();
            if self.cur_cmd >= Cmd::OUTER_CALL {
                if self.cur_cmd == Cmd::DONT_EXPAND {
                    self.next_unexpanded(in_list);
                } else {
                    if self.mode == 0 && cs == self.frozen(Frozen::EndWrite) {
                        return Err(self.fatal_error("Unbalanced write command"));
                    }
                    self.check_outer_validity()?;
                }
            }
            Ok(false)
        } else {
            self.cur_cmd = t.cmd();
            self.cur_chr = t.chr();
            match self.cur_cmd {
                Cmd::LEFT_BRACE => self.align_state += 1,
                Cmd::RIGHT_BRACE => self.align_state -= 1,
                Cmd::OUT_PARAM => {
                    let ps = match &self.cur {
                        InputLevel::Tokens(tl) => tl.param_start,
                        _ => 0,
                    };
                    let arg = self.param_stack[ps + self.cur_chr as usize - 1].clone();
                    self.begin_token_list(arg, TokenType::PARAMETER)?;
                    return Ok(true);
                }
                _ => {}
            }
            Ok(false)
        }
    }

    fn next_unexpanded(&mut self, in_list: bool) {
        let next = match &mut self.cur {
            InputLevel::Tokens(tl) if in_list => {
                let t = tl.toks.get(tl.loc).copied();
                tl.loc = tl.toks.len();
                t
            }
            _ => None,
        };
        if let Some(t) = next.filter(|t| t.is_cs()) {
            let cs = t.cs_id();
            self.cur_cs = Some(cs);
            let m = self.st.eqtb.meaning(cs);
            self.cur_cmd = m.cmd();
            self.cur_chr = m.chr();
            if self.cur_cmd > Cmd::MAX_COMMAND {
                self.cur_cmd = Cmd::RELAX;
                self.cur_chr = codes::NO_EXPAND_FLAG;
            }
        }
    }

    fn next_from_file(&mut self) -> R<FileStep> {
        loop {
            let InputLevel::File(f) = &mut self.cur else { unreachable!() };
            if !f.has_more() {
                f.state = LineState::NewLine;
                match self.next_line()? {
                    FileStep::Token => continue,
                    other => return Ok(other),
                }
            }
            let mut chr = f.buf[f.loc];
            f.loc += 1;
            loop {
                let InputLevel::File(f) = &mut self.cur else { unreachable!() };
                let cat = self.st.eqtb.cat(chr);
                self.cur_chr = chr;
                self.cur_cmd = Cmd(cat as u8);
                match cat {
                    CAT_IGNORE => break,
                    CAT_SPACER if f.state != LineState::MidLine => break,
                    CAT_ESCAPE => {
                        self.scan_control_sequence()?;
                        return Ok(FileStep::Token);
                    }
                    CAT_ACTIVE => {
                        let cs = self.cs.active(chr);
                        self.cur_cs = Some(cs);
                        let m = self.st.eqtb.meaning(cs);
                        self.cur_cmd = m.cmd();
                        self.cur_chr = m.chr();
                        if let InputLevel::File(f) = &mut self.cur {
                            f.state = LineState::MidLine;
                        }
                        if self.cur_cmd >= Cmd::OUTER_CALL {
                            self.check_outer_validity()?;
                        }
                        return Ok(FileStep::Token);
                    }
                    CAT_SUP_MARK => {
                        if (f.loc as isize) < f.limit && f.buf[f.loc] == chr {
                            let c = f.buf[f.loc + 1];
                            if c < 0o200 {
                                f.loc += 2;
                                if is_hex(c) && (f.loc as isize) <= f.limit {
                                    let cc = f.buf[f.loc];
                                    if is_hex(cc) {
                                        f.loc += 1;
                                        chr = 16 * hex_val(c) + hex_val(cc);
                                        continue;
                                    }
                                }
                                chr = if c < 0o100 { c + 0o100 } else { c - 0o100 };
                                continue;
                            }
                        }
                        f.state = LineState::MidLine;
                        return Ok(FileStep::Token);
                    }
                    CAT_INVALID => {
                        self.print_err("Text line contains an invalid character");
                        self.help(&[
                            "A funny symbol that I can't read has just been input.",
                            "Continue, and I'll forget that it ever happened.",
                        ]);
                        self.deletions_allowed = false;
                        self.error()?;
                        self.deletions_allowed = true;
                        return Ok(FileStep::Restart);
                    }
                    CAT_SPACER => {
                        f.state = LineState::SkipBlanks;
                        self.cur_chr = b' ' as u32;
                        return Ok(FileStep::Token);
                    }
                    CAT_CAR_RET => {
                        f.loc = (f.limit + 1) as usize;
                        match f.state {
                            LineState::MidLine => {
                                self.cur_cmd = Cmd::SPACER;
                                self.cur_chr = b' ' as u32;
                                return Ok(FileStep::Token);
                            }
                            LineState::SkipBlanks => break,
                            LineState::NewLine => {
                                let par = self.par_loc;
                                self.cur_cs = Some(par);
                                let m = self.st.eqtb.meaning(par);
                                self.cur_cmd = m.cmd();
                                self.cur_chr = m.chr();
                                if self.cur_cmd >= Cmd::OUTER_CALL {
                                    self.check_outer_validity()?;
                                }
                                return Ok(FileStep::Token);
                            }
                        }
                    }
                    CAT_COMMENT => {
                        f.loc = (f.limit + 1) as usize;
                        break;
                    }
                    CAT_LEFT_BRACE => {
                        f.state = LineState::MidLine;
                        self.align_state += 1;
                        return Ok(FileStep::Token);
                    }
                    CAT_RIGHT_BRACE => {
                        f.state = LineState::MidLine;
                        self.align_state -= 1;
                        return Ok(FileStep::Token);
                    }
                    _ => {
                        f.state = LineState::MidLine;
                        return Ok(FileStep::Token);
                    }
                }
            }
        }
    }

    fn scan_control_sequence(&mut self) -> R<()> {
        let InputLevel::File(f) = &mut self.cur else { unreachable!() };
        let cs;
        if !f.has_more() {
            cs = self.cs.null_cs();
        } else {
            'start_cs: loop {
                let InputLevel::File(f) = &mut self.cur else { unreachable!() };
                let mut k = f.loc;
                let mut chr = f.buf[k];
                let mut cat = self.st.eqtb.cat(chr);
                k += 1;
                f.state =
                    if cat == CAT_LETTER || cat == CAT_SPACER { LineState::SkipBlanks } else { LineState::MidLine };
                if cat == CAT_LETTER && (k as isize) <= f.limit {
                    loop {
                        chr = f.buf[k];
                        cat = self.st.eqtb.cat(chr);
                        k += 1;
                        if !(cat == CAT_LETTER && (k as isize) <= f.limit) {
                            break;
                        }
                    }
                    if Self::reduce_expanded(f, k, chr, cat) {
                        continue 'start_cs;
                    }
                    if cat != CAT_LETTER {
                        k -= 1;
                    }
                    if k > f.loc + 1 {
                        let id = self.cs.from_chars(&f.buf[f.loc..k]);
                        f.loc = k;
                        cs = id;
                        break 'start_cs;
                    }
                } else if Self::reduce_expanded(f, k, chr, cat) {
                    continue 'start_cs;
                }
                let c = f.buf[f.loc];
                f.loc += 1;
                cs = self.cs.single(c);
                break 'start_cs;
            }
        }
        self.cur_cs = Some(cs);
        let m = self.st.eqtb.meaning(cs);
        self.cur_cmd = m.cmd();
        self.cur_chr = m.chr();
        if self.cur_cmd >= Cmd::OUTER_CALL {
            self.check_outer_validity()?;
        }
        Ok(())
    }

    fn reduce_expanded(f: &mut FileLevel, k: usize, chr: u32, cat: i32) -> bool {
        if (k as isize) > f.limit || f.buf[k] != chr || cat != CAT_SUP_MARK || (k as isize) >= f.limit {
            return false;
        }
        let c = f.buf[k + 1];
        if c >= 0o200 {
            return false;
        }
        let mut d = 2;
        if is_hex(c) && (k + 2) as isize <= f.limit && is_hex(f.buf[k + 2]) {
            d = 3;
        }
        f.buf[k - 1] = if d > 2 {
            16 * hex_val(c) + hex_val(f.buf[k + 2])
        } else if c < 0o100 {
            c + 0o100
        } else {
            c - 0o100
        };
        f.buf.drain(k..k + d);
        f.limit -= d as isize;
        true
    }

    fn next_line(&mut self) -> R<FileStep> {
        let elc = self.int_par(codes::END_LINE_CHAR_CODE);
        let inactive = self.end_line_char_inactive();
        let InputLevel::File(f) = &mut self.cur else { unreachable!() };
        if f.name.code() > 17 {
            f.line += 1;
            self.line = f.line;
            if !self.force_eof {
                let got = match &mut f.source {
                    Source::Text { data, pos } => {
                        let data = data.clone();
                        next_text_line(&data, pos, &mut f.buf)
                    }
                    Source::Pseudo(lines) => match lines.pop_front() {
                        Some(l) => {
                            f.buf = l;
                            true
                        }
                        None => false,
                    },
                    Source::None => false,
                };
                if got {
                    Self::firm_up_line(f, elc, inactive);
                    if self.prov.enabled && f.span_file != 0 {
                        let (file, line) = (f.span_file, f.line as u32);
                        self.note_line(file, line);
                    }
                    return Ok(FileStep::Token);
                }
                let every_eof = self.st.eqtb.toks_par(codes::EVERY_EOF_LOC).clone();
                if let Some(t) = every_eof.filter(|_| !f.eof_seen) {
                    f.limit = -1;
                    f.buf.clear();
                    f.eof_seen = true;
                    self.begin_toks_param(&t, TokenType::EVERY_EOF)?;
                    return Ok(FileStep::Restart);
                }
                self.force_eof = true;
            }
            if self.trial.is_some() {
                self.end_of_trial_text()?;
            }
            let InputLevel::File(f) = &self.cur else { unreachable!() };
            let unbalanced = self.grp_stack[self.in_open] != self.cur_boundary
                || self.if_stack[self.in_open] != self.cond_stack.len();
            let traced = f.name.code() >= 19;
            if self.int_par(codes::TRACING_NESTING_CODE) > 0 && unbalanced {
                self.file_warning();
            }
            if traced {
                self.print_char(b')' as u32);
                self.open_parens -= 1;
            }
            self.force_eof = false;
            self.end_file_reading();
            self.check_outer_validity()?;
            return Ok(FileStep::Restart);
        }
        if f.name != FileName::Terminal {
            self.cur_cmd = Cmd(0);
            self.cur_chr = 0;
            return Ok(FileStep::ReadLineEnded);
        }
        if !self.input_stack.is_empty() {
            self.end_file_reading();
            return Ok(FileStep::Restart);
        }
        if self.out.selector < Selector::LOG_ONLY {
            self.open_log_file();
        }
        if self.interaction > Interaction::Nonstop {
            let InputLevel::File(f) = &mut self.cur else { unreachable!() };
            if inactive {
                f.limit += 1;
            }
            if f.limit == 0 {
                self.print_nl("(Please type a command or say `\\end')");
            }
            self.print_ln();
            return Err(self.prompt_input("*"));
        }
        Err(self.fatal_error("*** (job aborted, no legal \\end found)"))
    }

    pub fn check_outer_validity(&mut self) -> R<()> {
        if self.scanner_status == ScannerStatus::Normal {
            return Ok(());
        }
        self.deletions_allowed = false;
        if let Some(cs) = self.cur_cs {
            let reread = match &self.cur {
                InputLevel::File(f) => !matches!(f.name, FileName::Read(_)),
                _ => true,
            };
            if reread {
                self.back_list(vec![Token::cs(cs)])?;
            }
            self.cur_cmd = Cmd::SPACER;
            self.cur_chr = b' ' as u32;
        }
        if self.scanner_status > ScannerStatus::Skipping {
            self.runaway();
            if self.cur_cs.is_none() {
                self.print_err("File ended");
            } else {
                self.cur_cs = None;
                self.print_err("Forbidden control sequence found");
            }
            self.print_raw(" while scanning ");
            let ins = match self.scanner_status {
                ScannerStatus::Defining => {
                    self.print_raw("definition");
                    vec![Token::char(Cmd::RIGHT_BRACE, b'}' as u32)]
                }
                ScannerStatus::Matching => {
                    self.print_raw("use");
                    self.long_state = Cmd::OUTER_CALL;
                    vec![Token::cs(self.par_loc)]
                }
                ScannerStatus::Aligning => {
                    self.print_raw("preamble");
                    self.align_state = -1_000_000;
                    vec![Token::cs(self.frozen(Frozen::Cr)), Token::char(Cmd::RIGHT_BRACE, b'}' as u32)]
                }
                _ => {
                    self.print_raw("text");
                    vec![Token::char(Cmd::RIGHT_BRACE, b'}' as u32)]
                }
            };
            self.ins_list(ins)?;
            self.print_raw(" of ");
            match self.warning_index {
                Some(w) => self.sprint_cs(w),
                None => self.print_raw("???"),
            }
            self.help(&[
                "I suspect you have forgotten a `}', causing me",
                "to read past where you wanted me to stop.",
                "I'll try to recover; but if the error is serious,",
                "you'd better type `E' or `X' now and fix your file.",
            ]);
            self.error()?;
        } else {
            self.print_err("Incomplete ");
            self.print_cmd_chr(Cmd::IF_TEST, self.cur_if as u32);
            self.print_raw("; all text was ignored after line ");
            self.line_number_read();
            self.print_int(self.skip_line);
            self.help(&[
                "A forbidden control sequence occurred in skipped text.",
                "This kind of error happens when you say `\\if...' and forget",
                "the matching `\\fi'. I've inserted a `\\fi'; this might work.",
            ]);
            if self.cur_cs.is_some() {
                self.cur_cs = None;
            } else {
                self.help_lines[0] = "The file ended while I was skipping conditional text.";
            }
            self.cur_tok = Token::cs(self.frozen(Frozen::Fi));
            self.ins_error()?;
        }
        self.deletions_allowed = true;
        Ok(())
    }

    pub fn runaway(&mut self) {
        if self.scanner_status <= ScannerStatus::Skipping {
            return;
        }
        self.print_nl("Runaway ");
        let toks = match self.scanner_status {
            ScannerStatus::Defining => {
                self.print_raw("definition");
                self.def_buf.clone()
            }
            ScannerStatus::Matching => {
                self.print_raw("argument");
                self.arg_buf.clone()
            }
            ScannerStatus::Aligning => {
                self.print_raw("preamble");
                self.hold_buf.clone()
            }
            _ => {
                self.print_raw("text");
                self.def_buf.clone()
            }
        };
        self.print_char(b'?' as u32);
        self.print_ln();
        self.show_token_list(&toks, None, self.out.error_line - 10);
    }

    /// Shows how far each level has been read, which includes text that the segment in
    /// progress has not read.
    pub fn show_context(&mut self) {
        self.segments.uses(Uses::OUTSIDE);
        let depth = self.input_stack.len();
        let mut nn: i32 = -1;
        let mut bottom_line = false;
        let error_context_lines = self.int_par(codes::ERROR_CONTEXT_LINES_CODE);
        let mut base = depth;
        loop {
            let level: &InputLevel = if base == depth { &self.cur } else { &self.input_stack[base] };
            if let InputLevel::File(f) = level
                && (f.name.code() > 19 || base == 0)
            {
                bottom_line = true;
            }
            if base == depth || bottom_line || nn < error_context_lines {
                let skip = match level {
                    InputLevel::Backed { read, .. } => *read && base != depth,
                    InputLevel::Tokens(t) => t.kind == TokenType::BACKED_UP && t.loc >= t.toks.len() && base != depth,
                    InputLevel::File(_) => false,
                };
                if !skip {
                    self.display_context(base, depth);
                    nn += 1;
                }
            } else if nn == error_context_lines {
                self.print_nl("...");
                nn += 1;
            }
            if bottom_line || base == 0 {
                break;
            }
            base -= 1;
        }
    }

    fn display_context(&mut self, base: usize, depth: usize) {
        enum Ctx {
            File { name: FileName, line: i32, buf: Vec<u32>, loc: usize, limit: isize },
            Toks { kind: TokenType, name: Option<CsId>, toks: Rc<[Token]>, loc: usize },
        }
        let level = if base == depth { &self.cur } else { &self.input_stack[base] };
        let ctx = match level {
            InputLevel::File(f) => {
                Ctx::File { name: f.name.clone(), line: f.line, buf: f.buf.clone(), loc: f.loc, limit: f.limit }
            }
            InputLevel::Tokens(t) => Ctx::Toks { kind: t.kind, name: t.name, toks: t.toks.clone(), loc: t.loc },
            InputLevel::Backed { tok, read } => {
                Ctx::Toks { kind: TokenType::BACKED_UP, name: None, toks: Rc::from([*tok]), loc: *read as usize }
            }
        };
        self.out.tally = 0;
        let old = self.out.selector;
        let l = match ctx {
            Ctx::File { name, line, buf, loc, limit } => {
                match name {
                    FileName::Terminal if base == 0 => self.print_nl("<*>"),
                    FileName::Terminal => self.print_nl("<insert> "),
                    FileName::Read(n) => {
                        self.print_nl("<read ");
                        if n == 17 {
                            self.print_char(b'*' as u32)
                        } else {
                            self.print_int(n as i32 - 1)
                        }
                        self.print_char(b'>' as u32);
                    }
                    _ => {
                        self.print_nl("l.");
                        self.line_number_read();
                        self.print_int(line);
                    }
                }
                self.print_char(b' ' as u32);
                let l = self.begin_pseudoprint();
                let elc = self.int_par(codes::END_LINE_CHAR_CODE);
                let j = if limit >= 0 && buf.get(limit as usize).copied() == Some(elc as u32) {
                    limit as usize
                } else {
                    (limit + 1) as usize
                };
                for (i, &c) in buf.iter().enumerate().take(j) {
                    if i == loc {
                        self.set_trick_count();
                    }
                    self.print(c);
                }
                l
            }
            Ctx::Toks { kind, name, toks, loc } => {
                self.print_token_type(kind, loc >= toks.len(), name);
                let l = self.begin_pseudoprint();
                self.show_token_list(&toks, Some(loc), 100_000);
                l
            }
        };
        self.out.selector = old;
        self.print_two_context_lines(l);
    }

    fn print_token_type(&mut self, kind: TokenType, exhausted: bool, name: Option<CsId>) {
        match kind {
            TokenType::PARAMETER => self.print_nl("<argument> "),
            TokenType::U_TEMPLATE | TokenType::V_TEMPLATE => self.print_nl("<template> "),
            TokenType::BACKED_UP => {
                if exhausted {
                    self.print_nl("<recently read> ")
                } else {
                    self.print_nl("<to be read again> ")
                }
            }
            TokenType::INSERTED => self.print_nl("<inserted text> "),
            TokenType::MACRO => {
                self.print_ln();
                if let Some(n) = name {
                    self.print_cs(n);
                }
            }
            TokenType::OUTPUT => self.print_nl("<output> "),
            TokenType::EVERY_PAR => self.print_nl("<everypar> "),
            TokenType(k) if k == codes::EVERY_MATH_TEXT as u8 => self.print_nl("<everymath> "),
            TokenType(k) if k == codes::EVERY_DISPLAY_TEXT as u8 => self.print_nl("<everydisplay> "),
            TokenType(k) if k == codes::EVERY_HBOX_TEXT as u8 => self.print_nl("<everyhbox> "),
            TokenType(k) if k == codes::EVERY_VBOX_TEXT as u8 => self.print_nl("<everyvbox> "),
            TokenType(k) if k == codes::EVERY_JOB_TEXT as u8 => self.print_nl("<everyjob> "),
            TokenType(k) if k == codes::EVERY_CR_TEXT as u8 => self.print_nl("<everycr> "),
            TokenType::MARK => self.print_nl("<mark> "),
            TokenType::EVERY_EOF => self.print_nl("<everyeof> "),
            TokenType::WRITE => self.print_nl("<write> "),
            _ => self.print_nl("?"),
        }
    }

    fn begin_pseudoprint(&mut self) -> usize {
        let l = self.out.tally;
        self.out.tally = 0;
        self.out.selector = Selector::PSEUDO;
        self.out.trick_count = 1_000_000;
        l
    }

    fn print_two_context_lines(&mut self, l: usize) {
        let (error_line, half_error_line) = (self.out.error_line, self.out.half_error_line);
        if self.out.trick_count == 1_000_000 {
            self.set_trick_count();
        }
        let tally = self.out.tally;
        let first = self.out.first_count;
        let m = if tally < self.out.trick_count { tally - first } else { self.out.trick_count - first };
        let (p, n) = if l + first <= half_error_line {
            (0, l + first)
        } else {
            self.print_raw("...");
            (l + first - half_error_line + 3, half_error_line)
        };
        for q in p..first {
            let c = self.out.trick_buf[q % error_line];
            self.print_char(c);
        }
        self.print_ln();
        for _ in 0..n {
            self.print_char(b' ' as u32);
        }
        let p = if m + n <= error_line { first + m } else { first + (error_line - n - 3) };
        for q in first..p {
            let c = self.out.trick_buf[q % error_line];
            self.print_char(c);
        }
        if m + n > error_line {
            self.print_raw("...");
        }
    }

    pub fn meaning_of_cur(&self) -> Meaning {
        match self.cur_cs {
            Some(cs) if self.cur_cmd >= Cmd::CALL && self.cur_cmd <= Cmd::LONG_OUTER_CALL => {
                self.st.eqtb.meaning(cs).clone()
            }
            _ => Meaning::Simple(self.cur_cmd, self.cur_chr),
        }
    }
}
