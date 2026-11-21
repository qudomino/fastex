//! What a language server needs to know about a run, recorded as the run goes:
//! where each meaning was assigned and restored, which catcode table was in
//! force from where, which lines were read, which macros were called from the
//! source, which names `\csname` built, which files were opened and written,
//! which messages were issued, where formulas start and end, and which count
//! registers were stepped. The rules are in `docs/core-design.md`
//! ("Provenance").

use crate::engine::Engine;
use crate::input::InputLevel;
use crate::spans::{LineShift, SourcePos};
use crate::state::{LEVEL_ONE, Level, Loc, Meaning};
use crate::token::CsId;
use std::rc::Rc;

/// TeX's own classification of a message: its errors, its box warnings, and
/// text a document printed with `\message` or `\write`, to the terminal and the
/// log or to the log only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageKind {
    Error,
    Overfull,
    Underfull,
    Terminal,
    LogOnly,
    /// A construct fastex does not implement.
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpenKind {
    Input,
    Read,
    Image,
}

/// One entry of the record. A site is where the command that caused it comes
/// from: the innermost file's read position when that file is the innermost
/// level, or lies directly below a token TeX backed up after looking ahead;
/// otherwise the call site of the expansion above the file. A read position
/// is the innermost file's: the next character it will tokenise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// An assignment to a meaning, at `level` (`LEVEL_ONE` when global). `site`
    /// is right after the name's token when the name was read from a file.
    /// `implicit` marks the `\relax` that `\csname` gives an undefined name.
    Define {
        cs: CsId,
        site: SourcePos,
        level: Level,
        meaning: u32,
        implicit: bool,
    },
    /// The end of a group saved a meaning: it was restored, or retained because
    /// it had been assigned globally since.
    Restore {
        cs: CsId,
        retained: bool,
    },
    /// The catcode table of characters 0–255 from the read position `at` on.
    Catcodes {
        at: SourcePos,
        table: u32,
    },
    /// A line of a file was loaded into TeX's buffer.
    Line {
        file: u32,
        line: u32,
    },
    /// A macro read straight from a file was expanded, in math mode or not.
    Call {
        cs: CsId,
        site: SourcePos,
        math: bool,
    },
    /// `\csname` or `\ifcsname` built `cs`, which was or was not defined then;
    /// `end` is the read position, after the arguments of the call at `site`.
    Lookup {
        cs: CsId,
        site: SourcePos,
        end: SourcePos,
        defined: bool,
    },
    /// A file was found and opened under the name `name`.
    Open {
        name: u32,
        kind: OpenKind,
        site: SourcePos,
        end: SourcePos,
    },
    /// `\write` wrote a line whose text hashes to `hash` to the file `file`.
    Write {
        file: u32,
        hash: u64,
        site: SourcePos,
    },
    /// A message, with the read position of every file level when it was issued
    /// (`stack`) and, for box warnings, the extent of the offending material.
    Message {
        kind: MessageKind,
        text: u32,
        site: SourcePos,
        end: SourcePos,
        stack: u32,
    },
    Math {
        at: SourcePos,
        entering: bool,
    },
    /// A global assignment to `\count<register>` outside the output routine,
    /// made at group level `level`; `end` is the read position then.
    Count {
        register: u16,
        value: i32,
        level: Level,
        site: SourcePos,
        end: SourcePos,
    },
    /// A group began (`open`) or ended at `level`, the level inside it, while
    /// a document file was the innermost one read.
    Group {
        open: bool,
        level: Level,
        site: SourcePos,
        at: SourcePos,
    },
    /// `\pdfoutline` with its `count` and title.
    Outline {
        count: i32,
        title: u32,
        site: SourcePos,
    },
}

/// A meaning as assigned. A font's meaning names a font a restore may unload,
/// so its text is kept as it was then.
#[derive(Clone)]
pub struct RecordedMeaning {
    pub meaning: Meaning,
    pub text: Option<Rc<str>>,
}

/// The record of a run, or of a spliced run: events and the side tables they
/// index, which grow in the events' order.
#[derive(Clone, Default)]
pub struct ProvenanceLog {
    pub events: Vec<Event>,
    pub meanings: Vec<RecordedMeaning>,
    pub catcodes: Vec<Rc<[u8; 256]>>,
    pub texts: Vec<Rc<str>>,
    pub stacks: Vec<Rc<[SourcePos]>>,
    /// The names behind the `file` of every position, by span file index.
    pub files: Vec<Rc<str>>,
}

impl ProvenanceLog {
    /// Removes and returns the entries after `mark`, with the file names.
    fn split_off(&mut self, mark: &ProvenanceMark) -> ProvenanceLog {
        ProvenanceLog {
            events: self.events.split_off(mark.events),
            meanings: self.meanings.split_off(mark.meanings),
            catcodes: self.catcodes.split_off(mark.catcodes),
            texts: self.texts.split_off(mark.texts),
            stacks: self.stacks.split_off(mark.stacks),
            files: self.files.clone(),
        }
    }

    fn truncate(&mut self, mark: &ProvenanceMark) {
        self.events.truncate(mark.events);
        self.meanings.truncate(mark.meanings);
        self.catcodes.truncate(mark.catcodes);
        self.texts.truncate(mark.texts);
        self.stacks.truncate(mark.stacks);
    }

    pub fn file_name(&self, file: u32) -> Option<&str> {
        self.files.get((file as usize).checked_sub(1)?).map(|n| &**n)
    }

    pub fn text(&self, i: u32) -> &str {
        &self.texts[i as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProvenanceMark {
    pub events: usize,
    pub meanings: usize,
    pub catcodes: usize,
    pub texts: usize,
    pub stacks: usize,
}

impl ProvenanceMark {
    pub fn rebased(&self, old: &ProvenanceMark, new: &ProvenanceMark) -> ProvenanceMark {
        let shift = |x: usize, from: usize, to: usize| x - from + to;
        ProvenanceMark {
            events: shift(self.events, old.events, new.events),
            meanings: shift(self.meanings, old.meanings, new.meanings),
            catcodes: shift(self.catcodes, old.catcodes, new.catcodes),
            texts: shift(self.texts, old.texts, new.texts),
            stacks: shift(self.stacks, old.stacks, new.stacks),
        }
    }
}

/// The engine's record, off unless a host turns it on.
#[derive(Default)]
pub struct Provenance {
    pub enabled: bool,
    pub log: ProvenanceLog,
    pub(crate) name_site: Option<(CsId, SourcePos)>,
    pub(crate) message_start: Option<(bool, usize)>,
}

impl Provenance {
    pub fn mark(&self) -> ProvenanceMark {
        ProvenanceMark {
            events: self.log.events.len(),
            meanings: self.log.meanings.len(),
            catcodes: self.log.catcodes.len(),
            texts: self.log.texts.len(),
            stacks: self.log.stacks.len(),
        }
    }

    pub fn truncate(&mut self, mark: &ProvenanceMark) {
        let log = &mut self.log;
        log.events.truncate(mark.events);
        log.meanings.truncate(mark.meanings);
        log.catcodes.truncate(mark.catcodes);
        log.texts.truncate(mark.texts);
        log.stacks.truncate(mark.stacks);
        self.name_site = None;
        self.message_start = None;
    }

    pub(crate) fn text(&mut self, text: impl Into<Rc<str>>) -> u32 {
        self.log.texts.push(text.into());
        (self.log.texts.len() - 1) as u32
    }
}

impl Engine {
    /// The site of the command being executed.
    pub(crate) fn prov_site(&self) -> SourcePos {
        let file_position = |l: &InputLevel| match l {
            InputLevel::File(f) if f.span_file != 0 => {
                Some(SourcePos { file: f.span_file, line: f.line as u32, column: f.loc as u32 })
            }
            _ => None,
        };
        if let Some(p) = file_position(&self.cur) {
            return p;
        }
        match (&self.cur, self.input_stack.last()) {
            (InputLevel::Backed { .. }, Some(below)) => file_position(below).unwrap_or(self.spans.call_site),
            _ => self.spans.call_site,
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

    fn file_stack(&self) -> Rc<[SourcePos]> {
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
        self.prov.log.events.push(event);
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

    /// Records an assignment `define` just made to `loc`.
    pub(crate) fn note_assignment(&mut self, loc: Loc, level: Level) {
        match loc {
            Loc::Meaning(cs) => {
                let site = match self.prov.name_site.take() {
                    Some((named, site)) if named == cs => site,
                    _ => self.prov_site(),
                };
                let meaning = self.meaning(cs).clone();
                let text = (meaning.cmd() == crate::cmd::Cmd::SET_FONT).then(|| self.meaning_text(&meaning, 0).into());
                self.prov.log.meanings.push(RecordedMeaning { meaning, text });
                let meaning = (self.prov.log.meanings.len() - 1) as u32;
                self.note(Event::Define { cs, site, level, meaning, implicit: false });
            }
            Loc::Cat(c) if c < 256 => self.note_catcodes(),
            Loc::Count(register) if level == LEVEL_ONE && !self.output_active => {
                let value = self.st.eqtb.counts.get(register as usize).map_or(0, |c| c.v);
                let (site, end) = (self.prov_site(), self.read_position());
                let level = self.cur_level;
                self.note(Event::Count { register, value, level, site, end });
            }
            _ => {}
        }
    }

    pub(crate) fn note_restore(&mut self, loc: Loc, retained: bool) {
        match loc {
            Loc::Meaning(cs) => self.note(Event::Restore { cs, retained }),
            Loc::Cat(c) if c < 256 && !retained => self.note_catcodes(),
            _ => {}
        }
    }

    fn note_catcodes(&mut self) {
        let mut table = [0u8; 256];
        for (c, t) in table.iter_mut().enumerate() {
            *t = self.st.eqtb.cat.get(c as u32) as u8;
        }
        let at = self.read_position();
        let log = &mut self.prov.log;
        if let Some(Event::Catcodes { at: last_at, table: last }) = log.events.last().copied()
            && last_at == at
            && last as usize == log.catcodes.len() - 1
        {
            log.catcodes[last as usize] = Rc::new(table);
            return;
        }
        let current = log.events.iter().rev().find_map(|e| match e {
            Event::Catcodes { table, .. } => Some(*table),
            _ => None,
        });
        if current.is_some_and(|t| *log.catcodes[t as usize] == table) {
            return;
        }
        log.catcodes.push(Rc::new(table));
        let table = (log.catcodes.len() - 1) as u32;
        self.note(Event::Catcodes { at, table });
    }

    /// Records a group's beginning or end when the innermost file read is part of
    /// the document.
    pub(crate) fn note_group(&mut self, open: bool) {
        let mut levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        let document = levels.find_map(|l| match l {
            InputLevel::File(f) if f.span_file != 0 => Some(f.document),
            _ => None,
        });
        if document == Some(true) {
            let (site, at) = (self.prov_site(), self.read_position());
            let level = if open { self.cur_level } else { self.cur_level + 1 };
            self.note(Event::Group { open, level, site, at });
        }
    }

    pub(crate) fn note_outline(&mut self, count: i32, title: &[crate::token::Token]) {
        let tally = self.out.tally;
        let ns = self.begin_new_string();
        self.token_show(title);
        let text: String = self.end_new_string(ns).into_iter().filter_map(char::from_u32).collect();
        self.out.tally = tally;
        let title = self.prov.text(text);
        let site = self.prov_site();
        self.note(Event::Outline { count, title, site });
    }

    pub(crate) fn note_lookup(&mut self, cs: CsId, defined: bool) {
        let site = self.prov_site();
        let end = self.read_position();
        self.note(Event::Lookup { cs, site, end, defined });
    }

    /// Marks the `\relax` just given to a name `\csname` built as implicit.
    pub(crate) fn note_implicit_definition(&mut self) {
        if let Some(Event::Define { implicit, .. }) = self.prov.log.events.last_mut() {
            *implicit = true;
        }
    }

    pub(crate) fn note_open(&mut self, name: &str, kind: OpenKind, site: SourcePos, end: SourcePos) {
        let name = self.prov.text(name);
        self.note(Event::Open { name, kind, site, end });
    }

    pub(crate) fn note_message(&mut self, kind: MessageKind, text: String, site: SourcePos, end: SourcePos) {
        let text = self.prov.text(text);
        let stack = self.file_stack();
        self.prov.log.stacks.push(stack);
        let stack = (self.prov.log.stacks.len() - 1) as u32;
        self.note(Event::Message { kind, text, site, end, stack });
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
        ProvenanceLog { files: self.spans.file_names(), ..self.prov.log.clone() }
    }

    /// The record of a run cut off against `old`: `old`'s entries up to `kept`,
    /// the mark this run restored and shares with `old`; this run's entries
    /// after it; and `old`'s entries after `matched`, moved through `shifts`.
    /// Only this run's part is copied: `old`'s parts are moved, and its file
    /// numbers kept, with this run's mapped to them by name.
    pub(crate) fn splice_provenance(
        &self,
        mut old: ProvenanceLog,
        kept: &ProvenanceMark,
        matched: &ProvenanceMark,
        shifts: &[LineShift],
    ) -> ProvenanceLog {
        let tail = old.split_off(matched);
        old.truncate(kept);
        let live = &self.prov.log;
        let now = self.prov.mark();
        let names = self.spans.file_names();
        let mut by_name: rustc_hash::FxHashMap<Rc<str>, u32> =
            old.files.iter().enumerate().map(|(i, n)| (n.clone(), i as u32 + 1)).collect();
        let mut renumbered: Vec<Option<u32>> = vec![None; names.len()];
        let mut files = std::mem::take(&mut old.files);
        let mut ours = |p: SourcePos| -> SourcePos {
            if p.file == 0 {
                return p;
            }
            let file = *renumbered[p.file as usize - 1].get_or_insert_with(|| {
                let name = &names[p.file as usize - 1];
                *by_name.entry(name.clone()).or_insert_with(|| {
                    files.push(name.clone());
                    files.len() as u32
                })
            });
            SourcePos { file, ..p }
        };
        old.meanings.extend_from_slice(&live.meanings[kept.meanings..now.meanings]);
        old.catcodes.extend_from_slice(&live.catcodes[kept.catcodes..now.catcodes]);
        old.texts.extend_from_slice(&live.texts[kept.texts..now.texts]);
        for stack in &live.stacks[kept.stacks..now.stacks] {
            old.stacks.push(stack.iter().map(|&p| ours(p)).collect());
        }
        for e in &live.events[kept.events..now.events] {
            old.events.push(renumber(*e, &mut ours, &|i, _| i));
        }
        let spliced = ProvenanceMark {
            events: old.events.len(),
            meanings: old.meanings.len(),
            catcodes: old.catcodes.len(),
            texts: old.texts.len(),
            stacks: old.stacks.len(),
        };
        let moved = |p: SourcePos| -> SourcePos {
            if p.file == 0 {
                return p;
            }
            let name = &tail.files[p.file as usize - 1];
            shifts.iter().fold(p, |q, s| s.apply(name, q))
        };
        let mut moved = moved;
        let offset = |i: u32, table: Table| {
            let (from, to) = match table {
                Table::Meanings => (matched.meanings, spliced.meanings),
                Table::Catcodes => (matched.catcodes, spliced.catcodes),
                Table::Texts => (matched.texts, spliced.texts),
                Table::Stacks => (matched.stacks, spliced.stacks),
            };
            (i as usize - from + to) as u32
        };
        old.meanings.extend(tail.meanings);
        old.catcodes.extend(tail.catcodes);
        old.texts.extend(tail.texts);
        for stack in &tail.stacks {
            old.stacks.push(stack.iter().map(|&p| moved(p)).collect());
        }
        old.events.reserve(tail.events.len());
        for e in &tail.events {
            old.events.push(renumber(*e, &mut moved, &offset));
        }
        old.files = files;
        old
    }
}

/// The side tables entries index into.
#[derive(Clone, Copy)]
enum Table {
    Meanings,
    Catcodes,
    Texts,
    Stacks,
}

/// `e` with its positions passed through `pos` and its side-table indices
/// through `index`.
fn renumber(e: Event, pos: &mut impl FnMut(SourcePos) -> SourcePos, index: &impl Fn(u32, Table) -> u32) -> Event {
    match e {
        Event::Define { cs, site, level, meaning, implicit } => {
            Event::Define { cs, site: pos(site), level, meaning: index(meaning, Table::Meanings), implicit }
        }
        Event::Restore { .. } => e,
        Event::Catcodes { at, table } => Event::Catcodes { at: pos(at), table: index(table, Table::Catcodes) },
        Event::Line { file, line } => {
            let p = pos(SourcePos { file, line, column: 0 });
            Event::Line { file: p.file, line: p.line }
        }
        Event::Call { cs, site, math } => Event::Call { cs, site: pos(site), math },
        Event::Lookup { cs, site, end, defined } => Event::Lookup { cs, site: pos(site), end: pos(end), defined },
        Event::Open { name, kind, site, end } => {
            Event::Open { name: index(name, Table::Texts), kind, site: pos(site), end: pos(end) }
        }
        Event::Write { file, hash, site } => Event::Write { file: index(file, Table::Texts), hash, site: pos(site) },
        Event::Message { kind, text, site, end, stack } => Event::Message {
            kind,
            text: index(text, Table::Texts),
            site: pos(site),
            end: pos(end),
            stack: index(stack, Table::Stacks),
        },
        Event::Math { at, entering } => Event::Math { at: pos(at), entering },
        Event::Count { register, value, level, site, end } => {
            Event::Count { register, value, level, site: pos(site), end: pos(end) }
        }
        Event::Group { open, level, site, at } => Event::Group { open, level, site: pos(site), at: pos(at) },
        Event::Outline { count, title, site } => {
            Event::Outline { count, title: index(title, Table::Texts), site: pos(site) }
        }
    }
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
    /// the catcodes and `\\escapechar` in force when it is made. A body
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
                    if t.is_cs() {
                        key.push_str(&format!(" \\{}", self.cs_text(t.cs_id())));
                    } else {
                        key.push_str(&format!(" {}/{}", t.cmd().0, t.chr()));
                    }
                }
                key
            }
            Meaning::Simple(cmd, chr) => format!("{}/{chr}", cmd.0),
        }
    }

    /// One line per entry of `log`, with names, files and meanings spelt out, so
    /// that the records of two engines with different interners can be compared.
    pub fn describe_provenance(&mut self, log: &ProvenanceLog) -> Vec<String> {
        let at = |p: SourcePos| format!("{}:{}:{}", log.file_name(p.file).unwrap_or("-"), p.line, p.column);
        let mut lines = Vec::with_capacity(log.events.len());
        for e in &log.events {
            let line = match *e {
                Event::Define { cs, site, level, meaning, implicit } => {
                    let text = self.meaning_key(&log.meanings[meaning as usize]);
                    format!("define {} at {} level {level} implicit {implicit}: {text}", self.cs_text(cs), at(site))
                }
                Event::Restore { cs, retained } => format!("restore {} retained {retained}", self.cs_text(cs)),
                Event::Catcodes { at: p, table } => {
                    format!("catcodes at {}: {:?}", at(p), &log.catcodes[table as usize][..])
                }
                Event::Line { file, line } => format!("line {}:{line}", log.file_name(file).unwrap_or("-")),
                Event::Call { cs, site, math } => format!("call {} at {} math {math}", self.cs_text(cs), at(site)),
                Event::Lookup { cs, site, end, defined } => {
                    format!("lookup {} at {}..{} defined {defined}", self.cs_text(cs), at(site), at(end))
                }
                Event::Open { name, kind, site, end } => {
                    format!("open {kind:?} {} at {}..{}", log.text(name), at(site), at(end))
                }
                Event::Write { file, hash, site } => format!("write {} {hash:x} at {}", log.text(file), at(site)),
                Event::Message { kind, text, site, end, stack } => {
                    let stack: Vec<String> = log.stacks[stack as usize].iter().map(|&p| at(p)).collect();
                    format!("message {kind:?} at {}..{} in {stack:?}: {}", at(site), at(end), log.text(text))
                }
                Event::Math { at: p, entering } => format!("math {entering} at {}", at(p)),
                Event::Count { register, value, level, site, end } => {
                    format!("count{register}={value} level {level} at {}..{}", at(site), at(end))
                }
                Event::Group { open, level, site, at: p } => {
                    format!("group {open} {level} at {} read {}", at(site), at(p))
                }
                Event::Outline { count, title, site } => {
                    format!("outline {count} at {}: {}", at(site), log.text(title))
                }
            };
            lines.push(line);
        }
        lines
    }
}
