//! What a language server needs to know about a run, recorded as the run goes:
//! where each meaning was assigned and restored, which catcode table was in
//! force from where, which lines were read, which macros were called from the
//! source, which names `\csname` built, which files were opened and written,
//! which messages were issued, where formulas start and end, which count
//! registers were stepped, and where destinations and vertical material were
//! made. The rules are in `docs/core-design.md` ("Provenance record").

use crate::arith::UNITY;
use crate::codes;
use crate::cs::CsName;
use crate::engine::Engine;
use crate::input::{InputLevel, TokenType};
use crate::mathmode::math_class;
use crate::node::first_span;
use crate::pdfobj::Ident as ObjKey;
use crate::spans::{LineShift, SourcePos, moved_through};
use crate::state::{LEVEL_ONE, Level, Loc, Meaning};
use crate::token::{CsId, Token};
use rustc_hash::FxHashMap;
use std::borrow::Borrow;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

pub use fastex_record::{Event, MathClass, MessageKind, OpenKind, Record};

/// A meaning as assigned. A font's meaning names a font a restore may unload,
/// so its text is kept as it was then.
#[derive(Clone)]
pub struct RecordedMeaning {
    pub meaning: Meaning,
    pub text: Option<Rc<str>>,
}

/// Meanings are the same when they have the same text or, for macros, the same
/// tokens, whichever assignments made them. A body expanded from a line number
/// is kept apart from an equal one that was not, as the state hash does.
impl PartialEq for RecordedMeaning {
    fn eq(&self, other: &RecordedMeaning) -> bool {
        match (&self.text, &other.text) {
            (Some(a), Some(b)) => return a == b,
            (None, None) => {}
            _ => return false,
        }
        match (&self.meaning, &other.meaning) {
            (Meaning::Macro(a), Meaning::Macro(b)) => {
                Rc::ptr_eq(a.rc(), b.rc())
                    || (a.flags, a.body_start, a.holds_line_number) == (b.flags, b.body_start, b.holds_line_number)
                        && a.toks == b.toks
            }
            (Meaning::Simple(a, x), Meaning::Simple(b, y)) => a == b && x == y,
            _ => false,
        }
    }
}

impl Eq for RecordedMeaning {}

impl Hash for RecordedMeaning {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match (&self.text, &self.meaning) {
            (Some(text), _) => text.hash(state),
            (None, Meaning::Macro(mac)) => mac.hash.0.hash(state),
            (None, Meaning::Simple(cmd, chr)) => (cmd.0, *chr).hash(state),
        }
    }
}

/// Values that entries refer to by number, each kept once. A value keeps its number
/// until [`Provenance::forget_unused`] finds no entry with it.
pub struct Shared<T> {
    values: Vec<Option<T>>,
    numbers: FxHashMap<T, u32>,
    free: Vec<u32>,
}

impl<T> Default for Shared<T> {
    fn default() -> Shared<T> {
        Shared { values: Vec::new(), numbers: FxHashMap::default(), free: Vec::new() }
    }
}

impl<T: Clone + Eq + Hash> Shared<T> {
    /// The number of `value`, which `make` turns into what is kept if it is new.
    pub fn number_of<Q: Eq + Hash + ?Sized>(&mut self, value: &Q, make: impl FnOnce(&Q) -> T) -> u32
    where
        T: Borrow<Q>,
    {
        if let Some(&number) = self.numbers.get(value) {
            return number;
        }
        let made = make(value);
        let number = self.free.pop().unwrap_or(self.values.len() as u32);
        if number as usize == self.values.len() {
            self.values.push(Some(made.clone()));
        } else {
            self.values[number as usize] = Some(made.clone());
        }
        self.numbers.insert(made, number);
        number
    }

    /// The value with this number, while an entry refers to it.
    pub fn get(&self, number: u32) -> Option<&T> {
        self.values.get(number as usize)?.as_ref()
    }

    /// How many values are kept.
    pub fn len(&self) -> usize {
        self.numbers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.numbers.is_empty()
    }

    /// Every value by its number, with gaps where one was forgotten.
    pub fn values(&self) -> &[Option<T>] {
        &self.values
    }

    fn retain(&mut self, used: &Used) {
        let Shared { values, numbers, free } = self;
        numbers.retain(|_, &mut number| {
            let kept = used.0.get(number as usize) == Some(&true);
            if !kept {
                values[number as usize] = None;
                free.push(number);
            }
            kept
        });
        free.sort_unstable_by(|a, b| b.cmp(a));
    }
}

/// Which numbers are in use.
#[derive(Default)]
struct Used(Vec<bool>);

impl Used {
    fn mark(&mut self, number: u32) {
        let i = number as usize;
        if i >= self.0.len() {
            self.0.resize(i + 1, false);
        }
        self.0[i] = true;
    }
}

/// The record of a run, or of a spliced run. Its entries give control sequences by
/// their [`CsId`] and meanings, catcode tables and texts by their numbers in the
/// [`Provenance`] of the engine that made it.
#[derive(Clone, Default)]
pub struct ProvenanceLog {
    pub record: Record,
    /// The names behind the `file` of every position, by span file index.
    pub files: Vec<Rc<str>>,
}

impl ProvenanceLog {
    pub fn file_name(&self, file: u32) -> Option<&str> {
        self.files.get((file as usize).checked_sub(1)?).map(|n| &**n)
    }
}

/// How many entries the record had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProvenanceMark(pub usize);

impl ProvenanceMark {
    pub fn rebased(&self, old: &ProvenanceMark, new: &ProvenanceMark) -> ProvenanceMark {
        ProvenanceMark(self.0 - old.0 + new.0)
    }
}

/// The engine's record, off unless a host turns it on.
#[derive(Default)]
pub struct Provenance {
    pub enabled: bool,
    pub record: Record,
    pub meanings: Shared<RecordedMeaning>,
    pub catcodes: Shared<Arc<[u8; 256]>>,
    pub texts: Shared<Arc<str>>,
    /// The table of the last `Catcodes` entry, unless a restore made it unknown.
    current_catcodes: Option<u32>,
    pub(crate) name_site: Option<(CsId, SourcePos)>,
    pub(crate) message_start: Option<(bool, usize)>,
    /// The macros called in the formulas being made that have not led to an atom yet.
    math_calls: Vec<MathCall>,
    /// The input level at which a macro began this formula, or that of the cell if a template
    /// did, until an atom comes from an argument, or a macro is called from a file.
    formula_level: Option<usize>,
    /// Since the last macro called from a file, a formula got an atom from an argument.
    argument_noted: bool,
    /// The last macro called straight from the text of the alignment row being made.
    row_call: Option<RowCall>,
}

struct RowCall {
    name: CsId,
    level: usize,
    /// The token list that it was read from, unless that was a file.
    list: Option<Rc<[Token]>>,
}

/// A macro called in a formula, with the input level that its body is read from, or that
/// of the last macro in its body once nothing else of the body is left.
struct MathCall {
    name: CsId,
    /// How many lists were being made around the formula, which tells it from the formulas
    /// inside it.
    nest: usize,
    level: usize,
    body: Rc<[Token]>,
}

impl Provenance {
    pub fn mark(&self) -> ProvenanceMark {
        ProvenanceMark(self.record.len())
    }

    pub fn truncate(&mut self, mark: &ProvenanceMark) {
        self.record.truncate(mark.0);
        self.current_catcodes = None;
        self.name_site = None;
        self.message_start = None;
        self.math_calls.clear();
        self.formula_level = None;
        self.argument_noted = false;
        self.row_call = None;
    }

    /// Adds entries of another record of the same engine, their places passed through `moved`.
    pub(crate) fn append(
        &mut self,
        other: &Record,
        entries: Range<usize>,
        moved: &mut impl FnMut(SourcePos) -> SourcePos,
    ) {
        self.record.append(other, entries, moved);
        self.current_catcodes = None;
        self.name_site = None;
    }

    /// The table of the last `Catcodes` entry.
    fn table_in_force(&self) -> Option<u32> {
        self.current_catcodes.or_else(|| {
            self.record.entries_reversed().find_map(|e| match e {
                Event::Catcodes { table, .. } => Some(table),
                _ => None,
            })
        })
    }

    pub(crate) fn text(&mut self, text: &str) -> u32 {
        self.texts.number_of(text, |text| Arc::from(text))
    }

    /// Writes `line` over the line number at `at` in the text of the message that is entry
    /// `entry` of `record`.
    pub(crate) fn correct_message(&mut self, record: &mut Record, entry: usize, at: Range<usize>, line: u32) {
        let Some(Event::Message { text, .. }) = record.get(entry) else {
            unreachable!("a line number names the message that repeats it")
        };
        let mut corrected = self.text_of(text).as_bytes().to_vec();
        let end = at.end.min(corrected.len());
        crate::incremental::write_digits(&mut corrected[at.start..end], line as usize);
        let corrected = String::from_utf8(corrected).expect("digits replace digits");
        let corrected = self.text(&corrected);
        if corrected != text {
            record.set_text(entry, corrected);
        }
    }

    pub fn meaning(&mut self, meaning: RecordedMeaning) -> u32 {
        self.meanings.number_of(&meaning, RecordedMeaning::clone)
    }

    /// The text with number `i`, which an entry of the record refers to.
    pub fn text_of(&self, i: u32) -> &str {
        self.texts.get(i).expect("a text that an entry refers to is kept")
    }

    /// The meaning with number `i`, which an entry of the record refers to.
    pub fn meaning_of(&self, i: u32) -> &RecordedMeaning {
        self.meanings.get(i).expect("a meaning that an entry refers to is kept")
    }

    /// The catcode table with number `i`, which an entry of the record refers to.
    pub fn catcodes_of(&self, i: u32) -> &[u8; 256] {
        self.catcodes.get(i).expect("a catcode table that an entry refers to is kept")
    }

    /// Forgets the values that no entry of this record or of `other` refers to, except
    /// for `meanings`. Their numbers may be given to new values afterwards.
    pub fn forget_unused(&mut self, other: &ProvenanceLog, meanings: impl Iterator<Item = u32>) {
        let (mut used_meanings, mut catcodes, mut texts) = (Used::default(), Used::default(), Used::default());
        meanings.for_each(|m| used_meanings.mark(m));
        let not_shared = other.record.entries_from(other.record.shared_with(&self.record));
        for event in self.record.entries().chain(not_shared) {
            match event {
                Event::Define { meaning, .. } => used_meanings.mark(meaning),
                Event::Catcodes { table, .. } => catcodes.mark(table),
                Event::Open { path: text, .. }
                | Event::Write { file: text, .. }
                | Event::Message { text, .. }
                | Event::Outline { title: text, .. } => texts.mark(text),
                _ => {}
            }
        }
        self.meanings.retain(&used_meanings);
        self.catcodes.retain(&catcodes);
        self.texts.retain(&texts);
    }
}

impl Engine {
    /// The site of the command being executed.
    pub(crate) fn prov_site(&self) -> SourcePos {
        self.site_in_file().unwrap_or(self.spans.call_site)
    }

    /// The site of the command being executed, if it was read straight from a file.
    #[inline]
    pub(crate) fn site_in_file(&self) -> Option<SourcePos> {
        let level = if self.cur.is_backed_up() { self.input_stack.last()? } else { &self.cur };
        match level {
            InputLevel::File(f) if f.span_file != 0 => {
                Some(SourcePos { file: f.span_file, line: f.line as u32, column: f.loc as u32 })
            }
            _ => None,
        }
    }

    /// The read position of the innermost level that reads a file.
    pub(crate) fn read_position(&self) -> SourcePos {
        let mut levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        levels
            .find_map(|l| match l {
                InputLevel::File(f) if f.span_file != 0 => {
                    Some(SourcePos { file: f.span_file, line: f.line as u32, column: f.loc as u32 })
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    fn file_stack(&self) -> Arc<[SourcePos]> {
        let levels = self.input_stack.iter().chain(std::iter::once(&self.cur));
        levels
            .filter_map(|l| match l {
                InputLevel::File(f) if f.span_file != 0 => {
                    Some(SourcePos { file: f.span_file, line: f.line as u32, column: f.loc as u32 })
                }
                _ => None,
            })
            .collect()
    }

    #[inline]
    pub(crate) fn note(&mut self, event: Event) {
        self.prov.record.push(event);
    }

    /// Remembers where the name a command is about to define was read.
    #[inline]
    pub(crate) fn note_name_site(&mut self) {
        if self.prov.enabled
            && let Some(cs) = self.cur_cs
        {
            let site = self.prov_site();
            self.prov.name_site = Some((cs, site));
        }
    }

    /// Whether the record has an entry for each assignment to `loc` at `level`.
    pub(crate) fn records_assignments_to(&self, loc: Loc, level: Level) -> bool {
        match loc {
            Loc::Meaning(cs) => !self.cs.is_frozen(cs),
            Loc::Cat(c) => c < 256,
            Loc::IntPar(p) => p as u32 == codes::END_LINE_CHAR_CODE,
            Loc::Count(_) => level == LEVEL_ONE && !self.output_active,
            _ => false,
        }
    }

    /// Records an assignment `define` just made to `loc`.
    pub(crate) fn note_assignment(&mut self, loc: Loc, level: Level) {
        if !self.records_assignments_to(loc, level) {
            return;
        }
        match loc {
            Loc::Meaning(cs) => {
                let site = match self.prov.name_site.take() {
                    Some((named, site)) if named == cs => site,
                    _ => self.prov_site(),
                };
                let meaning = self.meaning(cs).clone();
                let text = (meaning.cmd() == crate::cmd::Cmd::SET_FONT).then(|| self.meaning_text(&meaning, 0).into());
                let meaning = self.prov.meaning(RecordedMeaning { meaning, text });
                self.note(Event::Define { name: cs.0, site, level, meaning, implicit: false });
            }
            Loc::Cat(_) => self.note_catcodes(),
            Loc::IntPar(_) => self.note_line_end(),
            Loc::Count(register) => {
                let value = self.st.eqtb.count(register);
                let (site, end) = (self.prov_site(), self.read_position());
                let level = self.cur_level;
                self.note(Event::Count { register, value, level, site, end });
            }
            _ => {}
        }
    }

    pub(crate) fn note_restore(&mut self, loc: Loc, retained: bool) {
        match loc {
            Loc::Meaning(cs) if !self.cs.is_frozen(cs) => self.note(Event::Restore { name: cs.0, retained }),
            Loc::Cat(c) if c < 256 && !retained => self.note_catcodes(),
            Loc::IntPar(p) if p as u32 == codes::END_LINE_CHAR_CODE && !retained => self.note_line_end(),
            _ => {}
        }
    }

    fn note_catcodes(&mut self) {
        let mut table = [0u8; 256];
        for (c, t) in table.iter_mut().enumerate() {
            *t = self.st.eqtb.cat(c as u32) as u8;
        }
        let at = self.read_position();
        let prov = &mut *self.prov;
        let table = prov.catcodes.number_of(&table, |t| Arc::new(*t));
        if let Some(Event::Catcodes { at: last_at, .. }) = prov.record.last()
            && last_at == at
        {
            if let Some(Event::Catcodes { table: last, .. }) = prov.record.last_mut() {
                *last = table;
            }
            self.prov.current_catcodes = Some(table);
            self.note_last_entry_changed();
            return;
        } else if prov.table_in_force() != Some(table) {
            prov.record.push(Event::Catcodes { at, table });
        }
        prov.current_catcodes = Some(table);
    }

    fn note_line_end(&mut self) {
        let value = self.int_par(codes::END_LINE_CHAR_CODE);
        self.note(Event::LineEnd { value });
    }

    /// Whether the innermost file read is part of the document.
    fn reads_document(&self) -> bool {
        let mut levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        let document = levels.find_map(|l| match l {
            InputLevel::File(f) if f.span_file != 0 => Some(f.document),
            _ => None,
        });
        document == Some(true)
    }

    /// Whether the token being carried out was read straight from a file.
    fn reads_file_directly(&self) -> bool {
        match (&self.cur, self.input_stack.last()) {
            (InputLevel::File(_), _) => true,
            (InputLevel::Backed { .. }, Some(below)) => matches!(below, InputLevel::File(_)),
            _ => false,
        }
    }

    fn in_alignment(&self) -> bool {
        self.lists.align.is_active()
    }

    /// Whether TeX is making a paragraph outside alignments, or a formula in a line of one.
    fn makes_paragraph(&self) -> bool {
        let inline_formula = -(codes::MMODE as i32);
        let mut modes = std::iter::once(self.mode).chain(self.lists.nest.iter().rev().map(|l| l.mode));
        modes.find(|&m| m != inline_formula) == Some(codes::HMODE as i32) && !self.in_alignment()
    }

    pub(crate) fn note_line(&mut self, file: u32, line: u32) {
        let paragraph = self.makes_paragraph();
        self.note(Event::Line { file, line, paragraph });
    }

    pub(crate) fn note_paragraph(&mut self, open: bool) {
        if !self.output_active && !self.in_alignment() && self.reads_document() {
            let (direct, at) = (self.reads_file_directly(), self.read_position());
            self.note(Event::Paragraph { open, direct, at });
        }
        if !open && self.lists.nest.len() <= 1 {
            self.forget_noted_argument();
        }
    }

    /// Records where the first material in the paragraph being read comes from.
    pub(crate) fn note_beginning(&mut self) {
        if !self.output_active
            && !self.in_alignment()
            && self.reads_document()
            && let Some(site) = first_span(&self.cur_list).and_then(|span| self.spans.get(span))
        {
            self.note(Event::Beginning { site });
        }
    }

    /// Called at the places where a run can be taken up, which must not depend on what was
    /// noted before them.
    pub(crate) fn forget_noted_argument(&mut self) {
        self.prov.argument_noted = false;
    }

    /// Records that a penalty of `penalty` ends the line of a paragraph.
    pub(crate) fn note_penalty(&mut self, penalty: i32) {
        if penalty <= crate::linebreak::EJECT_PENALTY
            && !self.output_active
            && !self.reads_file_directly()
            && self.makes_paragraph()
            && self.reads_document()
        {
            self.note(Event::LineBreak);
        }
    }

    fn input_level(&self, level: usize) -> Option<&InputLevel> {
        self.input_stack.get(level).or_else(|| (level == self.input_stack.len()).then_some(&self.cur))
    }

    fn is_read(&self, call: &MathCall) -> bool {
        matches!(self.input_level(call.level), Some(InputLevel::Tokens(t)) if Rc::ptr_eq(&t.toks, &call.body))
    }

    /// Whether the token being carried out comes from an argument of a macro at input level
    /// `level` or above it.
    fn is_from_argument(&self, level: usize) -> bool {
        let is_argument = |l: &InputLevel| matches!(l, InputLevel::Tokens(t) if t.kind == TokenType::PARAMETER);
        is_argument(&self.cur) || self.input_stack.iter().skip(level).any(is_argument)
    }

    /// The kind of token list that the token being carried out comes from.
    fn list_being_read(&self) -> Option<TokenType> {
        let level = match &self.cur {
            InputLevel::Backed { .. } => self.input_stack.last()?,
            level => level,
        };
        match level {
            InputLevel::Tokens(t) => Some(t.kind),
            _ => None,
        }
    }

    /// The input level that the token being carried out comes from.
    fn level_being_read(&self) -> usize {
        self.input_stack.len() - usize::from(matches!(self.cur, InputLevel::Backed { .. }))
    }

    pub(crate) fn note_alignment(&mut self) {
        self.prov.row_call = None;
    }

    /// Records what ended a row, when `\cr` or something like it has just been read.
    pub(crate) fn note_row_end(&mut self) {
        if let Some(name) = self.command_in_row() {
            self.note(Event::Row { name });
        }
    }

    /// Records what adds material between rows, when `\noalign` has just been read.
    pub(crate) fn note_no_align(&mut self) {
        if let Some(name) = self.command_in_row() {
            self.note(Event::NoAlign { name });
        }
    }

    /// The macro in the text of an alignment that led to the primitive just read, or that
    /// primitive if it is in the text itself.
    fn command_in_row(&mut self) -> Option<u32> {
        if !self.prov.enabled || !self.reads_document() {
            return None;
        }
        let level = self.level_being_read();
        let called = self.prov.row_call.take();
        let is_read = |call: &RowCall| match (self.input_level(call.level), &call.list) {
            (Some(InputLevel::File(_)), None) => true,
            (Some(InputLevel::Tokens(t)), Some(list)) => Rc::ptr_eq(&t.toks, list),
            _ => false,
        };
        let caller = called.filter(|call| call.level < level && is_read(call));
        let own = self.cur_cs.filter(|_| self.list_being_read() != Some(TokenType::MACRO));
        caller.map(|call| call.name).or(own).map(|name| name.0)
    }

    pub(crate) fn note_call(&mut self, name: CsId, read_from_file: bool) {
        if self.in_alignment() {
            let level = self.level_being_read();
            if self.prov.row_call.as_ref().is_none_or(|call| level <= call.level) {
                let list = match self.input_level(level) {
                    Some(InputLevel::Tokens(t)) => Some(t.toks.clone()),
                    _ => None,
                };
                self.prov.row_call = Some(RowCall { name, level, list });
            }
        }
        if read_from_file {
            self.prov.formula_level = None;
            self.prov.argument_noted = false;
            let site = self.prov_site();
            let math = self.mode.unsigned_abs() == codes::MMODE;
            self.note(Event::Call { name: name.0, site, math });
        }
    }

    pub(crate) fn note_formula_begin(&mut self) {
        let at = self.read_position();
        self.note(Event::Math { at, entering: true, display: false });
        let level = match self.list_being_read() {
            Some(TokenType::MACRO) => Some(self.input_stack.len()),
            Some(TokenType::U_TEMPLATE) => {
                let below = &self.input_stack[..self.level_being_read()];
                below.iter().rposition(|level| !matches!(level, InputLevel::Backed { .. }))
            }
            _ => None,
        };
        self.prov.formula_level = level.filter(|_| !self.prov.argument_noted);
    }

    /// Keeps only the calls whose own bodies led to the macro that is about to be called, and
    /// says whether that macro is itself called from the body of another.
    pub(crate) fn keep_math_calls_being_read(&mut self) -> bool {
        if !self.prov.math_calls.is_empty() {
            let nest = self.lists.nest.len();
            let mut calls = std::mem::take(&mut self.prov.math_calls);
            calls.retain(|call| self.is_read(call) && (call.nest < nest || !self.is_from_argument(call.level)));
            self.prov.math_calls = calls;
        }
        self.list_being_read() == Some(TokenType::MACRO)
    }

    /// Follows a macro whose body is about to be read in a formula. One that leads to itself is
    /// followed already.
    pub(crate) fn note_math_call(&mut self, name: CsId, from_macro: bool) {
        if from_macro && self.prov.math_calls.is_empty() {
            return;
        }
        let InputLevel::Tokens(body) = &self.cur else { return };
        let (level, body) = (self.input_stack.len(), body.toks.clone());
        let mut calls = std::mem::take(&mut self.prov.math_calls);
        for call in calls.iter_mut().filter(|call| !self.is_read(call)) {
            (call.level, call.body) = (level, body.clone());
        }
        let is_followed = calls.iter().any(|call| call.name == name);
        if !from_macro && !is_followed {
            calls.push(MathCall { name, nest: self.lists.nest.len(), level, body });
        }
        self.prov.math_calls = calls;
    }

    /// The macros called in the formula being made that the token being carried out is from.
    pub(crate) fn math_calls_read(&self) -> Vec<CsId> {
        let nest = self.lists.nest.len();
        let calls = self.prov.math_calls.iter().filter(|call| call.nest == nest && self.is_read(call));
        calls.filter(|call| !self.is_from_argument(call.level)).map(|call| call.name).collect()
    }

    /// Records that `macros` made white space in a formula, if it is at least an em wide. Its
    /// width counts in math units if it is `mu` glue.
    pub(crate) fn note_math_space(&mut self, macros: &[CsId], width: i32, mu: bool) {
        let em = match mu {
            true => 18 * UNITY,
            false => self.font_param(self.cur_font() as usize, codes::QUAD_CODE),
        };
        if em > 0 && width >= em {
            macros.iter().for_each(|name| self.note(Event::WideSpace { name: name.0 }));
        }
    }

    /// Records the class of an atom of kind `noad` for the macros that it is the first of.
    pub(crate) fn note_atom(&mut self, noad: u8) {
        if !self.prov.math_calls.is_empty() {
            let nest = self.lists.nest.len();
            let mut calls = std::mem::take(&mut self.prov.math_calls);
            for call in calls.iter().filter(|call| call.nest == nest) {
                if self.is_read(call) && !self.is_from_argument(call.level) {
                    self.note(Event::Atom { name: call.name.0, class: math_class(noad) });
                }
            }
            calls.retain(|call| call.nest < nest);
            self.prov.math_calls = calls;
        }
        if self.prov.formula_level.is_some_and(|level| self.is_from_argument(level)) {
            self.prov.formula_level = None;
            self.prov.argument_noted = true;
            self.note(Event::MathArgument);
        }
    }

    /// Records that a cell of an alignment goes on in the next column.
    pub(crate) fn note_span(&mut self) {
        if self.prov.enabled && self.reads_document() {
            let site = self.prov_site();
            self.note(Event::Span { site });
        }
    }

    /// Records that the left brace just read begins an undelimited argument, if it comes
    /// straight from a document's file and does not follow a letter.
    pub(crate) fn note_argument(&mut self) {
        if let InputLevel::File(f) = &self.cur
            && f.span_file != 0
            && f.document
            && let before = f.loc.checked_sub(2).and_then(|i| f.buf.get(i))
            && before.is_none_or(|&c| self.st.eqtb.cat(c) != crate::cmd::Cmd::LETTER.0.into())
        {
            let at = self.read_position();
            self.note(Event::Argument { at });
        }
    }

    pub(crate) fn note_formula_end(&mut self) {
        let at = self.read_position();
        let display = codes::MMODE as i32;
        let numbers_display = self.lists.nest.last().is_some_and(|below| below.mode == display);
        self.note(Event::Math { at, entering: false, display: self.mode == display || numbers_display });
        let nest = self.lists.nest.len() - usize::from(numbers_display);
        self.prov.math_calls.retain(|call| call.nest < nest);
    }

    /// Records a group's beginning or end when the innermost file read is part of
    /// the document.
    pub(crate) fn note_group(&mut self, open: bool) {
        if self.reads_document() {
            let (site, at) = (self.prov_site(), self.read_position());
            let level = if open { self.cur_level } else { self.cur_level + 1 };
            self.note(Event::Group { open, level, site, at });
        }
    }

    pub(crate) fn note_outline(&mut self, count: i32, title: &[crate::token::Token], target: Option<ObjKey>) {
        let tally = self.out.tally;
        let ns = self.begin_new_string();
        self.token_show(title);
        let text: String = self.end_new_string(ns).into_iter().filter_map(char::from_u32).collect();
        self.out.tally = tally;
        let title = self.prov.text(&text);
        let site = self.prov_site();
        self.note(Event::Outline { count, title, target: target.as_ref().map(target_hash), site });
    }

    pub(crate) fn note_destination(&mut self, target: &ObjKey) {
        if self.prov.enabled {
            let site = self.prov_site();
            self.note(Event::Destination { target: target_hash(target), site });
        }
    }

    /// Records that something is added to the list being made, if that is a vertical one.
    pub(crate) fn note_material(&mut self) {
        if self.prov.enabled && self.mode.unsigned_abs() == codes::VMODE && !self.output_active {
            let site = self.prov_site();
            self.note(Event::Material { site });
        }
    }

    pub(crate) fn note_lookup(&mut self, cs: CsId, defined: bool) {
        let site = self.prov_site();
        let end = self.read_position();
        self.note(Event::Lookup { name: cs.0, site, end, defined });
    }

    /// Marks the `\relax` just given to a name `\csname` built as implicit.
    pub(crate) fn note_implicit_definition(&mut self) {
        if let Some(Event::Define { implicit, .. }) = self.prov.record.last_mut() {
            *implicit = true;
        }
    }

    pub(crate) fn note_open(&mut self, name: &str, kind: OpenKind, site: SourcePos, end: SourcePos) {
        let path = self.prov.text(name);
        self.note(Event::Open { path, kind, site, end });
    }

    /// Records that `\read` is about to take the first line of stream `stream`.
    pub(crate) fn note_first_read(&mut self, stream: usize) {
        if self.prov.enabled
            && let Some(path) = self.read_files[stream].as_ref().filter(|f| f.place.pos() == 0).map(|f| f.path.clone())
        {
            let (site, end) = (self.prov_site(), self.read_position());
            self.note_open(&path, OpenKind::Lines, site, end);
        }
    }

    pub(crate) fn note_message(&mut self, kind: MessageKind, text: String, site: SourcePos, end: SourcePos) {
        let text = self.prov.text(&text);
        let stack = self.file_stack();
        self.prov.record.push_message(kind, text, site, end, stack);
    }

    /// Starts capturing what is printed for a message.
    pub(crate) fn begin_message_capture(&mut self) {
        if self.prov.enabled {
            self.prov.message_start = Some(self.printed_position());
        }
    }

    fn printed_position(&self) -> (bool, usize) {
        if self.log_opened { (true, self.out.log.len()) } else { (false, self.out.term.len()) }
    }

    /// What was printed since [`Engine::begin_message_capture`].
    pub(crate) fn captured_message(&mut self) -> Option<String> {
        let (log, start) = self.prov.message_start.take()?;
        let bytes = if log { &self.out.log } else { &self.out.term };
        let text = String::from_utf8_lossy(bytes.get(start..)?);
        Some(text.trim_matches(|c: char| c == '\n' || c == '\r').to_string())
    }

    /// The record so far, with the names of its files.
    pub fn provenance_log(&self) -> ProvenanceLog {
        ProvenanceLog { files: self.spans.file_names(), record: self.prov.record.clone() }
    }

    /// The record of a run cut off against `old`: `old`'s entries up to `kept`,
    /// the mark this run restored and shares with `old`; this run's entries
    /// after it; and `old`'s entries after `matched`, moved through `moves`.
    pub(crate) fn splice_provenance(
        &self,
        old: &ProvenanceLog,
        kept: &ProvenanceMark,
        matched: &ProvenanceMark,
        moves: &[Vec<LineShift>],
    ) -> ProvenanceLog {
        let mut record = old.record.clone();
        record.truncate(kept.0);
        record.append(&self.prov.record, kept.0..self.prov.record.len(), &mut |p| p);
        record.append(&old.record, matched.0..old.record.len(), &mut |p| moved_through(moves, p));
        ProvenanceLog { record, files: self.spans.file_names() }
    }
}

fn target_hash(target: &ObjKey) -> u64 {
    let (named, codes) = match target {
        ObjKey::Num(n) => (0, vec![*n as u32]),
        ObjKey::Name(name) => (1, name.clone()),
    };
    let bytes: Vec<u8> = codes.into_iter().flat_map(u32::to_le_bytes).collect();
    xxhash_rust::xxh3::xxh3_64_with_seed(&bytes, named)
}

/// A hash of a written line, the same for the same bytes in any run.
pub fn line_hash(line: &[u8]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(line)
}

impl Engine {
    /// What `\meaning` gives for `m`, with at most about `limit` characters of a
    /// macro's text. The printer's state is left as it was, so a paused run is
    /// unaffected.
    pub fn meaning_text(&mut self, m: &Meaning, limit: usize) -> String {
        let tally = self.out.tally;
        let ns = self.begin_new_string();
        match m {
            Meaning::Macro(mac) => {
                let mac = mac.clone();
                self.print_macro_prefix(&mac);
                self.print_raw("macro:");
                self.show_token_list(&mac.toks, None, limit);
            }
            Meaning::Simple(cmd, chr) => self.print_cmd_chr(*cmd, *chr),
        }
        let text = self.end_new_string(ns);
        self.out.tally = tally;
        text.into_iter().filter_map(char::from_u32).collect()
    }

    pub fn recorded_meaning_text(&mut self, m: &RecordedMeaning, limit: usize) -> String {
        match &m.text {
            Some(text) => text.to_string(),
            None => self.meaning_text(&m.meaning, limit),
        }
    }

    /// A meaning spelt out token by token, with names in place of control
    /// sequence numbers: unlike [`Engine::meaning_text`], it does not depend on
    /// the catcodes, `\\escapechar` and names of fonts in force when it is made. A body
    /// expanded from a line number is left out, as the state hash leaves it
    /// out: after a cut-off the record keeps the recorded run's.
    fn meaning_key(&self, m: &RecordedMeaning) -> String {
        if let Some(text) = &m.text {
            return text.to_string();
        }
        match &m.meaning {
            Meaning::Macro(mac) if mac.holds_line_number => format!("macro {} holding a line number", mac.flags.0),
            Meaning::Macro(mac) => {
                let mut key = format!("macro {} {}:", mac.flags.0, mac.body_start);
                for t in mac.toks.iter() {
                    let token = if !t.is_cs() {
                        format!(" {}/{}", t.cmd().0, t.chr())
                    } else if let CsName::FontId(font, _) = self.cs.name(t.cs_id()) {
                        format!(" font {font}")
                    } else {
                        format!(" \\{}", self.cs_text(t.cs_id()))
                    };
                    key.push_str(&token);
                }
                key
            }
            Meaning::Simple(cmd, chr) => format!("{}/{chr}", cmd.0),
        }
    }

    /// One line per entry of `log`, with names, files and meanings spelt out, so
    /// that the records of two engines with different interners can be compared.
    pub fn describe_provenance(&self, log: &ProvenanceLog) -> Vec<String> {
        let at = |p: SourcePos| format!("{}:{}:{}", log.file_name(p.file).unwrap_or("-"), p.line, p.column);
        let named = |name: u32| self.cs_text(CsId(name));
        let mut lines = Vec::with_capacity(log.record.len());
        for e in log.record.entries() {
            let line = match e {
                Event::Define { name, site, level, meaning, implicit } => {
                    let text = self.meaning_key(self.prov.meaning_of(meaning));
                    format!("define {} at {} level {level} implicit {implicit}: {text}", named(name), at(site))
                }
                Event::Restore { name, retained } => format!("restore {} retained {retained}", named(name)),
                Event::Catcodes { at: p, table } => {
                    format!("catcodes at {}: {:?}", at(p), &self.prov.catcodes_of(table)[..])
                }
                Event::Line { file, line, paragraph } => {
                    format!("line {}:{line} paragraph {paragraph}", log.file_name(file).unwrap_or("-"))
                }
                Event::Call { name, site, math } => format!("call {} at {} math {math}", named(name), at(site)),
                Event::Lookup { name, site, end, defined } => {
                    format!("lookup {} at {}..{} defined {defined}", named(name), at(site), at(end))
                }
                Event::Open { path, kind, site, end } => {
                    format!("open {kind:?} {} at {}..{}", self.prov.text_of(path), at(site), at(end))
                }
                Event::Write { file, hash, site } => {
                    format!("write {} {hash:x} at {}", self.prov.text_of(file), at(site))
                }
                Event::Message { kind, text, site, end, stack } => {
                    let stack: Vec<String> = log.record.stacks[stack as usize].iter().map(|&p| at(p)).collect();
                    format!("message {kind:?} at {}..{} in {stack:?}: {}", at(site), at(end), self.prov.text_of(text))
                }
                Event::Math { at: p, entering, display } => {
                    format!("math {entering} display {display} at {}", at(p))
                }
                Event::Paragraph { open, direct, at: p } => {
                    format!("paragraph {open} direct {direct} at {}", at(p))
                }
                Event::LineBreak => "line break".to_string(),
                Event::Atom { name, class } => format!("atom {class:?} of {}", named(name)),
                Event::WideSpace { name } => format!("wide space from {}", named(name)),
                Event::MathArgument => "math argument".to_string(),
                Event::Row { name } => format!("row ended by {}", named(name)),
                Event::NoAlign { name } => format!("material between rows from {}", named(name)),
                Event::Span { site } => format!("span at {}", at(site)),
                Event::Argument { at: p } => format!("argument at {}", at(p)),
                Event::LineEnd { value } => format!("line end {value}"),
                Event::Count { register, value, level, site, end } => {
                    format!("count{register}={value} level {level} at {}..{}", at(site), at(end))
                }
                Event::Group { open, level, site, at: p } => {
                    format!("group {open} {level} at {} read {}", at(site), at(p))
                }
                Event::Outline { count, title, target, site } => {
                    format!("outline {count} to {target:x?} at {}: {}", at(site), self.prov.text_of(title))
                }
                Event::Destination { target, site } => format!("destination {target:x} at {}", at(site)),
                Event::Material { site } => format!("material at {}", at(site)),
                Event::Beginning { site } => format!("beginning from {}", at(site)),
            };
            lines.push(line);
        }
        lines
    }
}
