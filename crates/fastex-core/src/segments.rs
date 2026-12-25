//! The run cut into segments, each with a record of what it read, wrote and gave to the
//! page builder, so that a later run can take its effect over instead of running it.
//! The rules are in `docs/core-design.md` ("Reuse of unaffected segments").

use crate::checkpoint::{Conditions, Grouping, Input, Scanner, Sink};
use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, MAX_IN_OPEN, ReadFile, ScannerStatus};
use crate::font::LoadedFont;
use crate::hash::H128;
use crate::input::{AskedOfFile, FileLevel, FileQuestion, InputLevel, LineState, Source};
use crate::nest::ListState;
use crate::node::{BoxNode, InsNode, Node, list_hash};
use crate::pdfobj::{MadeObjects, ObjectsBefore};
use crate::print::{PrintedLine, PrintedUpTo};
use crate::provenance::ProvenanceMark;
use crate::reads::ReadSet;
use crate::reuse::{EarlierRun, Trial};
use crate::spans::SourcePos;
use crate::state::{Glue, Loc, Written};
use crate::text::Place;
use std::ops::RangeInclusive;
use std::rc::Rc;

/// How a segment depends on state that is neither a location of the table of equivalents
/// nor compared whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uses(u16);

impl Uses {
    /// It read or changed something no record describes, so it is always run.
    pub const OUTSIDE: Uses = Uses(1);
    /// It read `\lastpenalty` and the like from what the page builder saw last.
    pub const LAST_ITEM: Uses = Uses(2);
    /// It printed, or would have had the line not been empty.
    pub const PRINTER: Uses = Uses(4);
    /// It read `\badness` before packaging a box of its own.
    pub const BADNESS: Uses = Uses(8);
    pub const SETS_BADNESS: Uses = Uses(16);
    /// It left open a group or a conditional that it began, whose line the engine keeps.
    pub const LEAVES_OPEN: Uses = Uses(32);
    /// It issued a warning, or wrote diagnostics to the log alone, which the run's
    /// history keeps.
    pub const WARNS: Uses = Uses(64);
    /// It used the number of an earlier line, or left a meaning that holds one, which may
    /// be of any text that was open when it started.
    pub const LINE_NUMBERS: Uses = Uses(128);
    /// It read `\prevgraf` of the main vertical list before setting it.
    pub const PREV_GRAF: Uses = Uses(256);
    pub const SETS_PREV_GRAF: Uses = Uses(512);

    #[inline]
    pub fn add(&mut self, u: Uses) {
        self.0 |= u.0;
    }

    #[inline]
    pub fn has(self, u: Uses) -> bool {
        self.0 & u.0 != 0
    }
}

/// The state that a segment leaves apart from the table of equivalents, the page builder
/// and what only shipping a page changes. The save stack holds only the entries above
/// those that stayed throughout the segment.
pub(crate) struct Surroundings {
    pub grouping: Grouping,
    pub conditions: Conditions,
    pub input: Input,
    pub scanner: Scanner,
    pub level: ListState,
    pub in_paragraph: bool,
    pub reswitch: bool,
    pub error_count: i32,
}

/// What a segment may read of the main vertical list, the page builder and the printer, as
/// it found them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Before {
    pub last_penalty: i32,
    pub last_kern: i32,
    pub last_glue: Option<Glue>,
    pub last_node_type: i32,
    pub badness: i32,
    pub prev_graf: i32,
    pub term_offset: usize,
    pub file_offset: usize,
}

impl Before {
    /// Whether a segment with these uses can tell the two apart.
    pub fn looks_like(&self, o: &Before, uses: Uses) -> bool {
        let item = |b: &Before| (b.last_penalty, b.last_kern, b.last_glue, b.last_node_type);
        (!uses.has(Uses::LAST_ITEM) || item(self) == item(o))
            && (!uses.has(Uses::BADNESS) || self.badness == o.badness)
            && (!uses.has(Uses::PREV_GRAF) || self.prev_graf == o.prev_graf)
            && (!uses.has(Uses::PRINTER) || (self.term_offset, self.file_offset) == (o.term_offset, o.file_offset))
    }
}

#[derive(Default, Clone)]
pub(crate) struct Printed {
    pub term: Box<[u8]>,
    pub log: Box<[u8]>,
    /// The line numbers in it, with places counted from the segment's start.
    pub lines: Box<[PrintedLine]>,
    pub term_offset: usize,
    pub file_offset: usize,
}

/// What a segment did with a stream for `\read`.
pub(crate) struct ReadStream {
    pub stream: usize,
    /// The stream as the segment found it, if it depends on that.
    pub before: Option<Option<ReadFile>>,
    pub after: Option<ReadFile>,
    /// It opened the file that the stream has after it.
    pub opened: bool,
}

/// What a segment did with a stream for `\write`.
pub(crate) enum StreamChange {
    Opened { stream: usize, file: Box<str> },
    Written { stream: usize, text: Box<[u8]> },
    Closed { stream: usize },
}

impl Segment {
    /// Whether it did the same wherever the innermost text goes on.
    pub(crate) fn stays_in_innermost(&self) -> bool {
        self.start.len() == self.texts_kept && self.stayed_at.last().is_some_and(Option::is_some)
    }

    /// Whether it starts where the open texts, which have been read as far as `reached`
    /// says, go on at `unread`.
    pub(crate) fn starts_at(&self, unread: &[Place], reached: &[Option<SourcePos>]) -> bool {
        self.start.len() == unread.len()
            && (0..unread.len()).all(|i| match self.stayed_at.get(i) {
                Some(Some(at)) => reached[i] == Some(*at),
                _ => self.start[i].is_same(&unread[i]),
            })
    }

    /// The segment as a run with these open texts takes it over.
    pub(crate) fn taken_over_at(&self, input_stack: &[InputLevel], cur: &InputLevel) -> Segment {
        let mut segment = self.clone();
        let places = unread_texts(input_stack, cur).zip(read_up_to(input_stack, cur));
        for (i, (unread, read)) in
            places.enumerate().filter(|&(i, _)| self.stayed_at.get(i).is_some_and(Option::is_some))
        {
            Rc::make_mut(&mut segment.start)[i] = unread;
            Rc::make_mut(&mut segment.end)[i] = read;
        }
        segment
    }
}

/// What a segment did. It holds for every run that reaches a state the segment cannot
/// tell from the one it started from, wherever the text it read has moved to.
pub struct Effect {
    /// The segment is a page being shipped: the output routine from the point where the
    /// page builder called it.
    pub output: bool,
    /// It ends inside the last of its calls of the page builder, which shipped a page.
    pub(crate) ends_in_call: bool,
    pub uses: Uses,
    pub reads: ReadSet,
    pub writes: Box<[Written]>,
    /// It did a `\vsplit`, which left no marks and discarded nothing.
    pub(crate) splits_a_box: bool,
    /// The stretched fonts that it asked for, and made if the run did not have them.
    pub(crate) stretched: Box<[u16]>,
    pub(crate) fonts_loaded: Box<[Rc<LoadedFont>]>,
    /// The boxes it put back by ending groups that began before it.
    pub(crate) boxes_put_back: Box<[(Loc, Rc<BoxNode>)]>,
    /// The surroundings it started from, as a hash without positions and line numbers.
    pub(crate) surroundings: H128,
    /// The nodes that waited for the page builder when it started.
    pub(crate) waiting: H128,
    /// The hyphenation patterns, fonts, colour stacks and names of open output files there
    /// were, which nothing records reading.
    pub(crate) loaded: H128,
    pub(crate) before: Before,
    /// The number of the line being read of each open text when it started.
    pub(crate) lines: Box<[i32]>,
    /// The texts of which it used the number of the line being read.
    pub(crate) numbered_lines: Texts,
    /// What was left of each of these lines, if it read on there or ended the text.
    pub(crate) rests_of_lines: Box<[Option<H128>]>,
    /// The texts whose lines the conditionals and the groups that it leaves open began on.
    pub(crate) conditionals: OpenedIn,
    pub(crate) groups: OpenedIn,
    /// What each call of the page builder found added to the contributions.
    pub(crate) contributions: Box<[Box<[Node]>]>,
    /// What was added after the last call.
    pub(crate) uncalled: Box<[Node]>,
    pub(crate) after: Surroundings,
    pub(crate) badness: i32,
    pub(crate) printed: Option<Printed>,
    pub(crate) stream_changes: Box<[StreamChange]>,
    pub(crate) questions: Box<[FileQuestion]>,
    /// The file of each read that it made, in order. Checkpoints count the reads before them.
    pub(crate) files_read: Box<[Box<str>]>,
    pub(crate) read_streams: Box<[ReadStream]>,
    /// What it did with objects of the PDF file.
    pub(crate) objects: Option<Box<MadeObjects>>,
    /// What `\pdflastobj` is after it.
    pub(crate) last_raw_object: i32,
    /// The epochs of the state in which it ran.
    pub(crate) epochs: RangeInclusive<u32>,
    pub steps: u64,
    pub(crate) macro_calls: u64,
    pub line_numbers_read: u64,
    pub(crate) paragraph_ends: u64,
}

/// A segment of a run: what it did, and where the text it read was.
#[derive(Clone)]
pub struct Segment {
    pub effect: Rc<Effect>,
    /// What the page builder read in the calls that the segment made. The effect leaves this
    /// out, since it depends on the page and not on the segment.
    pub page_builder_reads: Rc<ReadSet>,
    /// What was left of the open texts to read when it started, innermost last, and after
    /// the lines that had been read when it ended.
    pub(crate) start: Rc<[Place]>,
    pub(crate) end: Rc<[Place]>,
    /// How many of the texts stayed open. It ended the others that were open when it
    /// started, and began the others that were open when it ended.
    pub(crate) texts_kept: usize,
    /// The call sites that each text which it ended goes back to, and those of the texts
    /// that it began.
    pub(crate) outer_call_sites: (Box<[SourcePos]>, Box<[SourcePos]>),
    /// The call sites when it started and when it ended.
    pub(crate) call_sites: (SourcePos, SourcePos),
    /// How far each text that stayed open had been read, if the segment did not read on in
    /// it and this is known. It then does the same wherever that text goes on.
    pub(crate) stayed_at: Box<[Option<SourcePos>]>,
    pub(crate) provenance: (ProvenanceMark, ProvenanceMark),
    /// It grows from each segment of a run to the next.
    pub(crate) order: u64,
    /// A mark was taken where the segment ends.
    pub(crate) marked: bool,
    /// The run took a checkpoint for [`Engine::places_to_visit`] where the segment ends.
    pub(crate) ends_at_place: bool,
    /// A later segment changed the last entry this one made in the provenance record.
    pub(crate) provenance_changed: bool,
}

struct Start {
    surroundings: H128,
    waiting: H128,
    loaded: H128,
    before: Before,
    unread: Rc<[Place]>,
    lines: Box<[i32]>,
    rests_of_lines: Box<[RestOfLine]>,
    call_site: SourcePos,
    outer_call_sites: Box<[SourcePos]>,
    term: usize,
    log: usize,
    provenance: ProvenanceMark,
    epoch: u32,
    steps: u64,
    macro_calls: u64,
    line_numbers_read: u64,
    printed_lines: usize,
    written: [usize; 16],
    reads: usize,
    paragraph_ends: u64,
    group_level: crate::state::Level,
    objects: ObjectsBefore,
}

/// The record of the run in progress.
#[derive(Default)]
pub struct Segments {
    pub recording: bool,
    pub done: Vec<Segment>,
    /// How many segments of the run came before those in `done`.
    pub(crate) earlier_in_run: usize,
    /// The run recorded before, whose segments this one may take over.
    pub(crate) earlier: Option<Box<EarlierRun>>,
    pub(crate) trial: Trial,
    start: Option<Start>,
    /// The segment in progress has just begun, so the engine may take one over instead.
    may_take_over: bool,
    pub(crate) uses: Uses,
    /// Horizontal mode was entered, or a page shipped, since the last segment ended.
    due: bool,
    output: bool,
    pub(crate) splits_a_box: bool,
    contributions: Vec<Box<[Node]>>,
    boxes_put_back: Vec<(Loc, Rc<BoxNode>)>,
    read_streams: Vec<ReadStream>,
    stream_changes: Vec<StreamChange>,
    fonts_loaded: Vec<Rc<LoadedFont>>,
    waiting: usize,
    pub(crate) loaded: Option<H128>,
    /// The fewest conditionals there have been since a text began or ended.
    conditionals_kept: usize,
    conditionals: OpenedIn,
    groups: OpenedIn,
    numbered_lines: Texts,
    /// The fewest files that were being read at once.
    pub(crate) files_kept: usize,
    files_at_start: usize,
    page_builder_call: Option<PageBuilderCall>,
    pub(crate) page_builder_reads: Vec<Loc>,
    /// The run has taken segments over, after which it need not have the very same values
    /// in two places where a run from the start would, only equal ones.
    pub(crate) loses_identities: bool,
    /// A trace of an assignment was printed that depends on such identities.
    pub(crate) unlike_run_from_start: bool,
    /// The last entry in the provenance record before `done` has been changed since.
    pub(crate) changes_entry_before_run: bool,
}

const PAGE_PARAMETERS: [Loc; 4] = [
    Loc::DimenPar(codes::VSIZE_CODE as u16),
    Loc::DimenPar(codes::MAX_DEPTH_CODE as u16),
    Loc::GluePar(codes::TOP_SKIP_CODE as u16),
    Loc::IntPar(codes::SAVING_VDISCARDS_CODE as u16),
];

fn insertion_registers(ins: &InsNode) -> [Loc; 4] {
    let n = ins.number;
    [Loc::Count(n), Loc::Dimen(n), Loc::Skip(n), Loc::Box(n)]
}

/// Where each open text has been read up to, by whole lines.
fn read_up_to<'a>(input_stack: &'a [InputLevel], cur: &'a InputLevel) -> impl Iterator<Item = Place> + 'a {
    text_files(input_stack, cur).filter_map(|f| match &f.source {
        Source::Text(place) => Some(place.clone()),
        _ => None,
    })
}

/// Where in each open text the part begins that has not been read.
pub(crate) fn unread_texts<'a>(input_stack: &'a [InputLevel], cur: &'a InputLevel) -> impl Iterator<Item = Place> + 'a {
    text_files(input_stack, cur).filter_map(FileLevel::unread_text)
}

pub(crate) fn text_files<'a>(
    input_stack: &'a [InputLevel],
    cur: &'a InputLevel,
) -> impl Iterator<Item = &'a FileLevel> {
    input_stack.iter().chain(std::iter::once(cur)).filter_map(|level| match level {
        InputLevel::File(f) if matches!(f.source, Source::Text(_)) => Some(&**f),
        _ => None,
    })
}

/// Some of the open texts, by their numbers among these.
#[derive(Clone, Copy, Default)]
pub(crate) struct Texts(u16);

const _: () = assert!(MAX_IN_OPEN < u16::BITS as usize);

impl Texts {
    fn add(&mut self, index: usize) {
        self.0 |= 1 << index;
    }

    pub(crate) fn has(self, index: usize) -> bool {
        self.0 & (1 << index) != 0
    }
}

/// In which texts the innermost of the open conditionals, or of the entries of the save
/// stack, began. The first `kept` were there before the segment.
#[derive(Default, Clone)]
pub(crate) struct OpenedIn {
    pub(crate) kept: usize,
    /// The first level that began in each text, in order. The text is the number that it
    /// had among the open ones, or none if the segment itself began it.
    texts: Vec<(usize, Option<usize>)>,
}

impl OpenedIn {
    fn none_above(kept: usize) -> OpenedIn {
        OpenedIn { kept, texts: Vec::new() }
    }

    /// Notes that of `open` levels all but the first `kept` began in `text`.
    fn note(&mut self, kept: usize, open: usize, text: Option<usize>) {
        self.kept = self.kept.min(kept);
        self.texts.retain(|&(first, _)| first < kept);
        if open > kept {
            self.texts.push((kept, text));
        }
    }

    pub(crate) fn text_of(&self, level: usize) -> Option<usize> {
        self.texts.iter().rev().find(|&&(first, _)| first <= level)?.1
    }
}

/// How far the line being read of a text has been read, and what is left of it.
#[derive(Clone, Copy)]
pub(crate) struct RestOfLine {
    loc: usize,
    state: LineState,
    pub text: H128,
}

pub(crate) fn rests_of_lines<'a>(
    input_stack: &'a [InputLevel],
    cur: &'a InputLevel,
) -> impl Iterator<Item = RestOfLine> + 'a {
    text_files(input_stack, cur).map(|f| {
        let mut s = Sink::new("rest of line");
        s.u32(f.state as u32);
        s.chars(f.buf.get(f.loc..(f.limit + 1) as usize).unwrap_or_default());
        RestOfLine { loc: f.loc, state: f.state, text: s.finish() }
    })
}

impl Segments {
    pub fn recording() -> Segments {
        Segments { recording: true, ..Segments::default() }
    }

    /// Whether the segment in progress has made the PDF object `n`.
    pub(crate) fn have_made_object(&self, n: i32) -> bool {
        self.start.as_ref().is_some_and(|start| n > start.objects.highest)
    }

    pub fn in_progress(&self) -> bool {
        self.start.is_some()
    }

    pub(crate) fn count(&self) -> usize {
        self.earlier_in_run + self.done.len()
    }

    /// Notes that a trace is printed which says whether an assignment changed the value.
    #[cold]
    pub(crate) fn traces_assignment(&mut self) {
        self.uses(Uses::OUTSIDE);
        self.unlike_run_from_start |= self.loses_identities;
    }

    #[inline]
    pub(crate) fn may_take_over(&self) -> bool {
        self.may_take_over
    }

    pub(crate) fn nothing_to_take_over(&mut self) {
        self.may_take_over = false;
    }

    pub(crate) fn surroundings_at_start(&self) -> Option<H128> {
        self.start.as_ref().map(|s| s.surroundings)
    }

    #[inline]
    pub fn conditional_ended(&mut self, left: usize) {
        self.conditionals_kept = self.conditionals_kept.min(left);
    }

    #[inline]
    pub fn uses(&mut self, u: Uses) {
        self.uses.add(u);
    }

    /// Whether the text being read is another than when the segment in progress started,
    /// where `in_open` are open now.
    fn has_begun_or_ended_a_text(&self, in_open: usize) -> bool {
        self.files_kept < self.files_at_start.max(in_open)
    }

    pub(crate) fn puts_box_back(&mut self, loc: Loc, b: &Rc<BoxNode>) {
        if self.recording {
            self.boxes_put_back.push((loc, b.clone()));
        }
    }

    #[inline]
    pub fn packaged(&mut self) {
        self.uses.add(Uses::SETS_BADNESS);
    }

    #[inline]
    pub fn badness_read(&mut self) {
        if !self.uses.has(Uses::SETS_BADNESS) {
            self.uses.add(Uses::BADNESS);
        }
    }

    /// Notes that `\prevgraf` of the list `level` levels within the main one is used.
    pub fn prev_graf_read_at(&mut self, level: usize) {
        if level == 0 && !self.uses.has(Uses::SETS_PREV_GRAF) {
            self.uses.add(Uses::PREV_GRAF);
        }
    }

    pub fn prev_graf_set_at(&mut self, level: usize) {
        if level == 0 {
            self.uses.add(Uses::SETS_PREV_GRAF);
        }
    }

    /// What the page builder read since this was last asked. Segments in a row mostly share
    /// the same set.
    pub(crate) fn take_page_builder_reads(&mut self) -> Rc<ReadSet> {
        let reads = ReadSet::of(&self.page_builder_reads);
        self.page_builder_reads.clear();
        match self.done.last() {
            Some(last) if *last.page_builder_reads == reads => last.page_builder_reads.clone(),
            _ => Rc::new(reads),
        }
    }

    /// Notes that nodes are about to be removed from the end of the main vertical list,
    /// `len` long, which may reach those that waited there when the segment started.
    pub fn removes_from_list(&mut self, len: usize) {
        if len <= self.waiting {
            self.uses.add(Uses::OUTSIDE);
        }
    }
}

impl Engine {
    /// Marks the state that no command reads before setting it, so that it does not tell
    /// apart runs that agree in everything else.
    fn settle_scratch_state(&mut self) {
        self.cur_val = 0;
        self.cur_val_level = codes::INT_VAL;
        self.cur_glue = Glue::ZERO;
        self.cur_toks = None;
        self.radix = 0;
        self.cur_order = 0;
        self.ar.error = false;
        self.ar.remainder = 0;
        self.long_state = Cmd::CALL;
        if self.scanner_status == ScannerStatus::Normal {
            self.warning_index = None;
        }
        self.math = Default::default();
        self.lists.font_in_short_display = 0;
        self.lists.just_box = None;
        self.lists.cancel_boundary = false;
        self.lists.main_loop_flags = Default::default();
        self.lists.auto_kern_tail = false;
        self.out.tally = 0;
        if self.interaction != crate::engine::Interaction::ErrorStop || self.error_count == 0 {
            self.help_lines.clear();
        }
    }

    pub(crate) fn before(&self) -> Before {
        Before {
            last_penalty: self.last_penalty,
            last_kern: self.last_kern,
            last_glue: self.last_glue,
            last_node_type: self.last_node_type,
            badness: self.last_badness,
            prev_graf: self.prev_graf,
            term_offset: self.out.term_offset,
            file_offset: self.out.file_offset,
        }
    }

    pub(crate) fn surroundings_hash(&self) -> H128 {
        let mut s = Sink::new("surroundings");
        self.input_into(&mut s, false);
        self.surroundings_but_input_into(&mut s);
        s.finish()
    }

    pub(crate) fn surroundings_but_input_into(&self, s: &mut Sink) {
        self.grouping_into(s);
        self.conditions_into(s);
        for x in [self.mag_set, self.shown_mode, self.mode, self.prev_depth, self.space_factor] {
            s.i32(x);
        }
        s.i32(self.lists.clang);
        s.i32(self.error_count);
        s.u32(self.interaction as u32);
        s.u32(self.out.selector.0 as u32);
        s.usize(self.expand_depth);
        s.cs(Some(self.par_loc));
        s.cs(Some(self.write_loc));
        s.u64(self.after_token.map_or(u64::MAX, |t| t.0 as u64));
        s.bool(self.in_paragraph);
        s.bool(self.lists.set_box_forbidden);
        s.bool(self.use_err_help);
        s.bool(self.deletions_allowed);
        s.bool(self.long_help_seen);
        s.bytes(&self.lists.lr_save);
        s.bool(self.lists.reswitch);
        if self.lists.reswitch {
            s.u32(self.cur_cmd.0 as u32);
            s.u32(self.cur_chr);
            s.cs(self.cur_cs);
            s.u32(self.cur_tok.0);
        }
    }

    /// Whether a level of the input is neither a text file nor above one.
    fn reads_scanned_tokens(&self) -> bool {
        let levels = self.input_stack.iter().chain(std::iter::once(&self.cur));
        levels.into_iter().any(|l| matches!(l, InputLevel::File(f) if matches!(f.source, Source::Pseudo(_))))
    }

    fn surroundings(&self) -> Surroundings {
        Surroundings {
            grouping: Grouping { save: self.save.above(self.segments.groups.kept), ..self.grouping_snapshot() },
            conditions: self.conditions_snapshot(),
            input: self.input_snapshot(),
            scanner: self.scanner_snapshot(),
            level: self.main_list_state(),
            in_paragraph: self.in_paragraph,
            reswitch: self.lists.reswitch,
            error_count: self.error_count,
        }
    }

    pub(crate) fn loaded_hash(&mut self) -> H128 {
        if let Some(h) = self.segments.loaded {
            return h;
        }
        let mut s = Sink::new("loaded");
        s.h(self.hyphenation.hash());
        for f in self.st.font_contents() {
            s.h(*f);
        }
        s.usize(self.pdf.colorstacks.len());
        for (open, name) in self.out.writes.iter().zip(&self.write_names) {
            s.opt_str(if open.is_some() { name } else { &None });
        }
        let h = s.finish();
        self.segments.loaded = Some(h);
        h
    }

    fn written_since(&self, stream: usize, starts: &[usize; 16]) -> Option<StreamChange> {
        let text = self.out.writes[stream].as_ref()?.get(starts[stream]..).filter(|t| !t.is_empty())?.into();
        Some(StreamChange::Written { stream, text })
    }

    /// Notes that the file of a stream for `\write` is about to be opened or closed.
    pub(crate) fn note_stream_change(&mut self, stream: usize, change: StreamChange) {
        let Some(mut start) = self.segments.start.take() else { return };
        let written = self.written_since(stream, &start.written);
        self.segments.stream_changes.extend(written.into_iter().chain([change]));
        start.written[stream] = 0;
        self.segments.start = Some(start);
    }

    fn written_to_streams(&self) -> [usize; 16] {
        std::array::from_fn(|j| self.out.writes[j].as_ref().map_or(0, Vec::len))
    }

    /// Begins recording at the state the engine is in, which must be the top of the
    /// command loop.
    pub(crate) fn begin_segment(&mut self) {
        self.settle_scratch_state();
        let start = Start {
            surroundings: self.surroundings_hash(),
            waiting: list_hash(&self.cur_list),
            loaded: self.loaded_hash(),
            before: self.before(),
            unread: unread_texts(&self.input_stack, &self.cur).collect(),
            lines: text_files(&self.input_stack, &self.cur).map(|f| f.line).collect(),
            rests_of_lines: rests_of_lines(&self.input_stack, &self.cur).collect(),
            call_site: self.spans.call_site,
            outer_call_sites: self.outer_call_sites(),
            term: self.out.term.len(),
            log: self.out.log.len(),
            provenance: self.prov.mark(),
            epoch: self.st.epoch(),
            steps: self.steps,
            macro_calls: self.macro_calls,
            line_numbers_read: self.line_numbers_read,
            printed_lines: self.out.printed_lines.len(),
            written: self.written_to_streams(),
            reads: self.fs.reads_mark(),
            paragraph_ends: self.paragraph_ends_seen,
            group_level: self.cur_level,
            objects: self.pdf.objs.before(),
        };
        self.save.watch_floor();
        let scanned_tokens = self.reads_scanned_tokens();
        let r = &mut self.segments;
        r.start = Some(start);
        r.may_take_over = true;
        r.uses = if scanned_tokens { Uses::OUTSIDE } else { Uses::default() };
        r.conditionals_kept = self.cond_stack.len();
        r.conditionals = OpenedIn::none_above(self.cond_stack.len());
        r.groups = OpenedIn::none_above(self.save.len());
        r.numbered_lines = Texts::default();
        r.files_kept = self.in_open;
        r.files_at_start = self.in_open;
        r.page_builder_call = None;
        r.page_builder_reads.clear();
        r.due = false;
        r.output = false;
        r.splits_a_box = false;
        r.contributions.clear();
        r.boxes_put_back.clear();
        r.read_streams.clear();
        r.fonts_loaded.clear();
        r.stream_changes.clear();
        r.waiting = self.cur_list.len();
        self.fs.begin_noting_questions();
    }

    /// Notes that the groups and conditionals begun since a text last began or ended were
    /// begun in the one being read. Must be called before another is.
    pub(crate) fn note_texts_of_open_levels(&mut self) {
        let r = &mut self.segments;
        let text = (self.in_open <= r.files_kept).then_some(self.in_open);
        r.conditionals.note(r.conditionals_kept, self.cond_stack.len(), text);
        r.conditionals_kept = self.cond_stack.len();
        r.groups.note(self.save.floor(), self.save.len(), text);
        self.save.watch_floor();
    }

    /// Notes that the segment uses the number of the line being read. If it began the text
    /// itself, the number does not depend on where the segment starts.
    pub(crate) fn segment_uses_number_of_this_line(&mut self) {
        let mut levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        let numbered = levels.find_map(|level| match level {
            InputLevel::File(f) if f.numbers_lines_of().is_some() => Some(f.index),
            _ => None,
        });
        match numbered {
            Some(index) if index <= self.segments.files_kept => self.segments.numbered_lines.add(index),
            Some(_) => {}
            None => self.segments.uses(Uses::LINE_NUMBERS),
        }
    }

    /// The call site that each open text goes back to when it ends.
    pub(crate) fn outer_call_sites(&self) -> Box<[SourcePos]> {
        text_files(&self.input_stack, &self.cur).map(|f| f.outer_call_site).collect()
    }

    /// Forgets the segment in progress and what it read, as when a checkpoint has been
    /// restored, and begins one here.
    pub(crate) fn restart_segment(&mut self) {
        self.st.discard_record(self.cur_level);
        self.segments.loaded = None;
        self.begin_segment();
    }

    /// Called at the top of the command loop, before the next command.
    #[inline]
    pub(crate) fn next_segment_may_begin(&mut self) {
        if !self.segments.in_progress() {
            self.begin_segment();
        } else if self.mode == codes::HMODE as i32 {
            self.segments.due |= self.lists.nest.len() == 1;
        } else if self.segments.due
            && self.mode == codes::VMODE as i32
            && self.lists.nest.is_empty()
            && !self.output_active
            && !self.lists.reswitch
        {
            self.end_segment(false);
            self.begin_segment();
            self.keep_place_after_paragraph();
        } else if self.mode == codes::VMODE as i32
            && self.segments.has_begun_or_ended_a_text(self.in_open)
            && self.between_commands_of_a_file()
        {
            self.cut_segment();
        }
    }

    /// Ends the segment in progress; `begin_segment` must follow. `in_call` says that it
    /// ends inside a call of the page builder that ships a page.
    pub(crate) fn end_segment(&mut self, in_call: bool) {
        self.settle_scratch_state();
        if let Some(mut earlier) = self.segments.earlier.take() {
            earlier.note_changes(&self.st, &self.spans);
            self.segments.earlier = Some(earlier);
        }
        let opened = (self.cur_level as usize).saturating_sub(self.st.level_open_since_start() as usize);
        let epoch = self.st.epoch();
        let record = self.st.take_record(self.save.saved_in(opened), self.cur_level);
        let start = self.segments.start.take().expect("a segment is in progress");
        let mut uses = self.segments.uses;
        self.note_texts_of_open_levels();
        let opened_conditional = self.cond_stack.len() > self.segments.conditionals.kept;
        if opened > 0 || self.cur_level < start.group_level || opened_conditional {
            uses.add(Uses::LEAVES_OPEN);
        }
        let printed_lines = &self.out.printed_lines[start.printed_lines..];
        if record.writes.iter().any(|w| w.value.holds_line_number_from_before(start.epoch)) {
            uses.add(Uses::LINE_NUMBERS);
        }
        let unread: Vec<Place> = unread_texts(&self.input_stack, &self.cur).collect();
        if self.reads_scanned_tokens() || self.lists.pack_begin_line != 0 || self.fs.asks_about_written_since() {
            uses.add(Uses::OUTSIDE);
        }
        let texts_kept =
            text_files(&self.input_stack, &self.cur).filter(|f| f.index <= self.segments.files_kept).count();
        let mut rests_of_lines: Box<[Option<H128>]> = start.rests_of_lines.iter().map(|rest| Some(rest.text)).collect();
        let kept = text_files(&self.input_stack, &self.cur).zip(&unread).take(texts_kept);
        for (i, (f, now)) in kept.enumerate() {
            let rest = &start.rests_of_lines[i];
            if (now.pos(), f.loc, f.state) == (start.unread[i].pos(), rest.loc, rest.state) {
                rests_of_lines[i] = None;
            }
        }
        let objects = match self.pdf.objs.made_since(&start.objects) {
            Some(objects) => (!objects.is_empty()).then(|| Box::new(objects)),
            None => {
                uses.add(Uses::OUTSIDE);
                None
            }
        };
        let fonts_loaded: Box<[_]> = std::mem::take(&mut self.segments.fonts_loaded).into();
        if uses.has(Uses::OUTSIDE) || !fonts_loaded.is_empty() {
            self.segments.loaded = None;
        }
        let printed = (self.out.term.len() > start.term || self.out.log.len() > start.log).then(|| Printed {
            term: self.out.term[start.term..].into(),
            log: self.out.log[start.log..].into(),
            lines: {
                let from = PrintedUpTo { term: start.term, log: start.log, entries: start.provenance.0 };
                printed_lines.iter().map(|n| n.rebased(from, PrintedUpTo::default())).collect()
            },
            term_offset: self.out.term_offset,
            file_offset: self.out.file_offset,
        });
        if printed.is_some() {
            uses.add(Uses::PRINTER);
        }
        let mut stream_changes = std::mem::take(&mut self.segments.stream_changes);
        if stream_changes.iter().any(|c| !matches!(c, StreamChange::Written { .. })) {
            self.segments.loaded = None;
        }
        if uses.has(Uses::OUTSIDE) {
            stream_changes.clear();
        } else {
            stream_changes.extend((0..start.written.len()).filter_map(|j| self.written_since(j, &start.written)));
        }
        let waiting = self.segments.waiting.min(self.cur_list.len());
        let read_streams = self.take_read_streams();
        let after = self.surroundings();
        let effect = Effect {
            output: self.segments.output,
            splits_a_box: self.segments.splits_a_box,
            ends_in_call: in_call,
            uses,
            reads: record.reads,
            writes: record.writes,
            stretched: record.stretched,
            fonts_loaded,
            boxes_put_back: std::mem::take(&mut self.segments.boxes_put_back).into(),
            surroundings: start.surroundings,
            waiting: start.waiting,
            loaded: start.loaded,
            before: start.before,
            lines: start.lines,
            numbered_lines: self.segments.numbered_lines,
            rests_of_lines,
            conditionals: std::mem::take(&mut self.segments.conditionals),
            groups: std::mem::take(&mut self.segments.groups),
            contributions: std::mem::take(&mut self.segments.contributions).into(),
            uncalled: if in_call { Box::default() } else { self.cur_list[waiting..].into() },
            after,
            badness: self.last_badness,
            printed,
            stream_changes: stream_changes.into(),
            questions: self.fs.take_questions(),
            files_read: self.fs.files_read_since(start.reads),
            read_streams,
            objects,
            last_raw_object: self.pdf.last_obj,
            epochs: start.epoch..=epoch,
            steps: self.steps - start.steps,
            macro_calls: self.macro_calls - start.macro_calls,
            line_numbers_read: self.line_numbers_read - start.line_numbers_read,
            paragraph_ends: self.paragraph_ends_seen - start.paragraph_ends,
        };
        let page_builder_reads = self.segments.take_page_builder_reads();
        let kept = text_files(&self.input_stack, &self.cur).zip(&effect.rests_of_lines).take(texts_kept);
        let stayed_at = kept.map(|(f, read_on)| f.reached().filter(|_| read_on.is_none())).collect();
        let ended = start.outer_call_sites[texts_kept..].into();
        let begun = self.outer_call_sites()[texts_kept..].into();
        self.segments.done.push(Segment {
            stayed_at,
            effect: Rc::new(effect),
            page_builder_reads,
            start: start.unread,
            end: read_up_to(&self.input_stack, &self.cur).collect(),
            texts_kept,
            outer_call_sites: (ended, begun),
            call_sites: (start.call_site, self.spans.call_site),
            provenance: (start.provenance, self.prov.mark()),
            order: 0,
            marked: false,
            ends_at_place: false,
            provenance_changed: false,
        });
    }

    /// Ends the segment in progress, if any, at the end of the run, which every run reaches
    /// by itself.
    pub(crate) fn end_last_segment(&mut self) {
        if self.segments.in_progress() {
            self.segments.uses(Uses::OUTSIDE);
            self.end_segment(false);
        }
    }

    /// Ends the segment in progress, unless it has done nothing yet, and begins one.
    pub(crate) fn cut_segment(&mut self) {
        let steps_before = self.segments.start.as_ref().map(|s| s.steps);
        if steps_before.is_some_and(|steps| steps != self.steps) {
            self.end_segment(false);
        }
        if steps_before != Some(self.steps) {
            self.begin_segment();
        }
    }

    /// Ends the segment in progress at a mark, unless it has done nothing yet.
    pub(crate) fn end_segment_at_mark(&mut self) {
        self.cut_segment();
        if let Some(s) = self.segments.done.last_mut() {
            s.marked = true;
        }
    }

    /// Ends the segment in progress where the run takes a checkpoint to visit later.
    pub(crate) fn end_segment_at_place(&mut self) {
        self.cut_segment();
        if let Some(s) = self.segments.done.last_mut() {
            s.ends_at_place = true;
        }
    }

    /// Notes that a stream for `\read` is used, before it changes. `depends` says that the
    /// command depends on what the stream was, not only on what it becomes.
    pub(crate) fn uses_read_stream(&mut self, stream: usize, depends: bool) {
        if !self.segments.recording || self.trial.is_some() {
            return;
        }
        let used = &mut self.segments.read_streams;
        if used.iter().all(|s| s.stream != stream) {
            let before = depends.then(|| self.read_files[stream].clone());
            used.push(ReadStream { stream, before, after: None, opened: false });
        }
    }

    pub(crate) fn is_at_end_of_read_stream(&mut self, stream: usize) -> bool {
        self.uses_read_stream(stream, true);
        self.read_files[stream].is_none()
    }

    /// Notes that the segment has just opened the file that the stream has now.
    pub(crate) fn has_opened_read_stream(&mut self, stream: usize) {
        if let Some(used) = self.segments.read_streams.iter_mut().find(|s| s.stream == stream) {
            used.opened = true;
        }
    }

    /// Notes that the text of the file open as `stream` is read.
    pub(crate) fn note_text_of_read_stream(&self, stream: usize) {
        let opened = self.segments.read_streams.iter().any(|s| s.stream == stream && s.opened);
        if let Some(file) = self.read_files[stream].as_ref().filter(|_| opened) {
            self.fs.note_contents(AskedOfFile::Text, &file.path, &Some(file.place.text().at(0)));
        }
    }

    /// Notes that a font is about to be loaded. pdfTeX numbers fonts in the order in which
    /// they are made, of which the record does not keep how loaded and stretched ones mix.
    pub(crate) fn note_font_loaded(&mut self, font: &Rc<LoadedFont>) {
        if self.st.fonts_made.has_asked_in_segment() {
            self.segments.uses(Uses::OUTSIDE);
        }
        if self.segments.recording {
            self.segments.fonts_loaded.push(font.clone());
        }
    }

    fn take_read_streams(&mut self) -> Box<[ReadStream]> {
        let mut used = std::mem::take(&mut self.segments.read_streams);
        for s in &mut used {
            s.after = self.read_files[s.stream].clone();
            if let Some(file) = s.after.as_ref().filter(|_| s.opened) {
                self.fs.note_contents(AskedOfFile::Text, &file.path, &Some(file.place.text().at(0)));
            }
        }
        used.into()
    }

    /// Notes that the last entry of the provenance record is changed, after which the
    /// segments that hold it are always run.
    pub(crate) fn note_last_entry_changed(&mut self) {
        let Some(start) = &self.segments.start else { return };
        let last = self.prov.mark().0 - 1;
        if start.provenance.0 <= last {
            return;
        }
        self.segments.uses(Uses::OUTSIDE);
        self.segments.changes_entry_before_run |= self.segments.done.first().is_none_or(|s| s.provenance.0.0 > last);
        for s in self.segments.done.iter_mut().rev() {
            if s.provenance.1.0 <= last {
                break;
            }
            s.provenance_changed = true;
        }
    }

    /// Records what is about to go through the page builder: `contributions` is the whole
    /// list, of which the part added since the last call counts.
    pub(crate) fn note_page_builder_call(&mut self, contributions: &[Node]) {
        if !self.segments.recording || self.segments.output || !self.segments.in_progress() {
            return;
        }
        let added: Box<[Node]> = contributions.get(self.segments.waiting..).unwrap_or_default().into();
        let changed = |e: &Engine, locs: &[Loc]| locs.iter().any(|&loc| e.st.written_in_segment(loc));
        if changed(self, &PAGE_PARAMETERS)
            || added.iter().any(|n| matches!(n, Node::Ins(ins) if changed(self, &insertion_registers(ins))))
        {
            self.segments.uses(Uses::OUTSIDE);
        }
        self.segments.contributions.push(added);
        self.segments.page_builder_call = Some(PageBuilderCall {
            reads: self.st.reads_so_far(),
            uses: self.segments.uses,
            printed: (self.out.term.len(), self.out.log.len()),
            provenance: self.prov.mark(),
        });
    }

    /// Keeps what the page builder read apart from what the segment read, since a run that
    /// takes the segment over calls the page builder itself.
    pub(crate) fn page_builder_returned(&mut self) {
        let Some(call) = self.segments.page_builder_call.take() else { return };
        self.set_page_builder_call_apart(call);
        if self.output_active {
            self.segments.uses(Uses::OUTSIDE);
        }
        self.segments.waiting = self.contrib_mut().len();
    }

    fn set_page_builder_call_apart(&mut self, call: PageBuilderCall) {
        self.segments.page_builder_reads.extend(self.st.take_reads_since(call.reads));
        let printed = (self.out.term.len(), self.out.log.len()) != call.printed;
        if printed || self.prov.mark() != call.provenance {
            self.segments.uses(Uses::OUTSIDE);
        } else {
            self.segments.uses = call.uses;
        }
    }

    /// Called when the page builder starts to ship a page. In the main vertical list, where
    /// the call is the last thing the current command does, the segment ends here and one
    /// for the page begins.
    pub(crate) fn page_is_shipped(&mut self) {
        self.forget_noted_argument();
        if !self.segments.recording || self.segments.output {
            return;
        }
        if !self.lists.nest.is_empty() || self.mode != codes::VMODE as i32 {
            self.segments.uses(Uses::OUTSIDE);
            return;
        }
        if let Some(call) = self.segments.page_builder_call.take() {
            self.set_page_builder_call_apart(call);
        }
        if self.segments.in_progress() {
            self.end_segment(true);
        }
        self.begin_segment();
        self.segments.may_take_over = false;
        self.segments.output = true;
        self.segments.due = true;
    }

    /// Leaves the engine without a segment in progress while it takes over others.
    pub(crate) fn abandon_segment_just_begun(&mut self) {
        self.segments.start = None;
        self.segments.page_builder_call = None;
    }
}

impl Segment {
    /// The locations, by [`index`](crate::reads::index), whose values when the segment
    /// started were read while it ran.
    pub fn reads(&self) -> impl Iterator<Item = u32> + '_ {
        self.effect.reads.indices().chain(self.page_builder_reads.indices())
    }
}

struct PageBuilderCall {
    reads: usize,
    uses: Uses,
    printed: (usize, usize),
    provenance: ProvenanceMark,
}
