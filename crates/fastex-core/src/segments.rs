//! The run cut into segments, each with a record of what it read, wrote and gave to the
//! page builder, so that a later run can take its effect over instead of running it.
//! The rules are in `docs/core-design.md` ("Segments").

use crate::checkpoint::{Conditions, Diagnostics, Grouping, Input, Scanner, Sink};
use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, ScannerStatus};
use crate::hash::H128;
use crate::nest::ListState;
use crate::node::{InsNode, Node, list_hash};
use crate::provenance::ProvenanceMark;
use crate::reads::ReadSet;
use crate::spans::SourcePos;
use crate::state::{Glue, Loc, Written};
use std::rc::Rc;

/// How a segment depends on state that is neither a location of the table of equivalents
/// nor compared whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uses(u8);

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

    #[inline]
    pub fn add(&mut self, u: Uses) {
        self.0 |= u.0;
    }

    #[inline]
    pub fn has(self, u: Uses) -> bool {
        self.0 & u.0 != 0
    }
}

/// The state that a segment starts from and leaves apart from the table of equivalents,
/// the page builder and what only shipping a page changes.
pub(crate) struct Surroundings {
    pub grouping: Grouping,
    pub conditions: Conditions,
    pub input: Input,
    pub scanner: Scanner,
    pub diagnostics: Diagnostics,
    pub level: ListState,
    pub call_site: SourcePos,
    pub in_paragraph: bool,
}

/// What a segment may read of the page builder and the printer, as it found them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Before {
    pub last_penalty: i32,
    pub last_kern: i32,
    pub last_glue: Option<Glue>,
    pub last_node_type: i32,
    pub badness: i32,
    pub term_offset: usize,
    pub file_offset: usize,
}

#[derive(Default, Clone)]
pub(crate) struct Printed {
    pub term: Box<[u8]>,
    pub log: Box<[u8]>,
    pub term_offset: usize,
    pub file_offset: usize,
}

pub struct Segment {
    /// The segment is a page being shipped: the output routine from the point where the
    /// page builder called it.
    pub output: bool,
    pub uses: Uses,
    pub reads: ReadSet,
    pub writes: Box<[Written]>,
    /// The surroundings it started from, as a hash without positions and line numbers.
    pub(crate) surroundings: H128,
    /// The nodes that waited for the page builder when it started.
    pub(crate) waiting: H128,
    /// The hyphenation patterns and fonts loaded, which nothing records reading.
    pub(crate) loaded: H128,
    pub(crate) before: Before,
    pub(crate) texts: Vec<(Rc<[u8]>, usize)>,
    /// What each call of the page builder found added to the contributions.
    pub(crate) contributions: Box<[Box<[Node]>]>,
    /// What was added after the last call.
    pub(crate) uncalled: Box<[Node]>,
    pub(crate) after: Surroundings,
    pub(crate) badness: i32,
    pub(crate) printed: Option<Printed>,
    pub(crate) provenance: (ProvenanceMark, ProvenanceMark),
    pub steps: u64,
    pub line_numbers_read: u64,
    pub(crate) paragraph_ends: u64,
    /// A mark was taken where the segment ends.
    pub(crate) marked: bool,
}

#[derive(Clone)]
struct Start {
    surroundings: H128,
    waiting: H128,
    loaded: H128,
    before: Before,
    texts: Vec<(Rc<[u8]>, usize)>,
    term: usize,
    log: usize,
    provenance: ProvenanceMark,
    steps: u64,
    line_numbers_read: u64,
    paragraph_ends: u64,
    group_level: crate::state::Level,
    conditionals: usize,
}

/// The record of the run in progress.
#[derive(Default)]
pub struct Segments {
    pub recording: bool,
    pub done: Vec<Segment>,
    start: Option<Start>,
    uses: Uses,
    /// Horizontal mode was entered, or a page shipped, since the last segment ended.
    due: bool,
    output: bool,
    contributions: Vec<Box<[Node]>>,
    waiting: usize,
    loaded: Option<H128>,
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

impl Segments {
    pub fn in_progress(&self) -> bool {
        self.start.is_some()
    }

    #[inline]
    pub fn uses(&mut self, u: Uses) {
        self.uses.add(u);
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
            term_offset: self.out.term_offset,
            file_offset: self.out.file_offset,
        }
    }

    pub(crate) fn surroundings_hash(&self) -> H128 {
        let mut s = Sink::new("surroundings");
        self.grouping_into(&mut s);
        self.conditions_into(&mut s);
        self.input_into(&mut s);
        for x in [self.mag_set, self.shown_mode, self.mode, self.prev_depth, self.space_factor, self.prev_graf] {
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
        s.finish()
    }

    fn surroundings(&self) -> Surroundings {
        Surroundings {
            grouping: self.grouping_snapshot(),
            conditions: self.conditions_snapshot(),
            input: self.input_snapshot(),
            scanner: self.scanner_snapshot(),
            diagnostics: self.diagnostics_snapshot(),
            level: self.main_list_state(),
            call_site: self.spans.call_site,
            in_paragraph: self.in_paragraph,
        }
    }

    fn loaded_hash(&mut self) -> H128 {
        if let Some(h) = self.segments.loaded {
            return h;
        }
        let mut s = Sink::new("loaded");
        s.h(self.hyphenation.hash());
        for f in self.st.font_contents() {
            s.h(*f);
        }
        let h = s.finish();
        self.segments.loaded = Some(h);
        h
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
            texts: self.open_texts(),
            term: self.out.term.len(),
            log: self.out.log.len(),
            provenance: self.prov.mark(),
            steps: self.steps,
            line_numbers_read: self.line_numbers_read,
            paragraph_ends: self.paragraph_ends_seen,
            group_level: self.cur_level,
            conditionals: self.cond_stack.len(),
        };
        let r = &mut self.segments;
        r.start = Some(start);
        r.uses = Uses::default();
        r.due = false;
        r.output = false;
        r.contributions.clear();
        r.waiting = self.cur_list.len();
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
    pub(crate) fn segment_may_end(&mut self) {
        if self.mode == codes::HMODE as i32 {
            self.segments.due |= self.lists.nest.len() == 1;
        } else if self.segments.due
            && self.mode == codes::VMODE as i32
            && self.lists.nest.is_empty()
            && !self.output_active
            && !self.lists.reswitch
        {
            self.end_segment(false);
            self.begin_segment();
        }
    }

    /// Ends the segment in progress; `begin_segment` must follow. `calls_output` says that
    /// it ends inside a call of the page builder that ships a page.
    pub(crate) fn end_segment(&mut self, calls_output: bool) {
        self.settle_scratch_state();
        let opened = (self.cur_level as usize).saturating_sub(self.st.level_open_since_start() as usize);
        let record = self.st.take_record(self.save.saved_in(opened), self.cur_level);
        let start = self.segments.start.take().expect("a segment is in progress");
        let mut uses = self.segments.uses;
        if opened > 0 || self.cur_level < start.group_level || self.cond_stack.len() > start.conditionals {
            uses.add(Uses::LEAVES_OPEN);
        }
        if uses.has(Uses::OUTSIDE) {
            self.segments.loaded = None;
        }
        let printed = (self.out.term.len() > start.term || self.out.log.len() > start.log).then(|| Printed {
            term: self.out.term[start.term..].into(),
            log: self.out.log[start.log..].into(),
            term_offset: self.out.term_offset,
            file_offset: self.out.file_offset,
        });
        if printed.is_some() {
            uses.add(Uses::PRINTER);
        }
        let waiting = self.segments.waiting.min(self.cur_list.len());
        let segment = Segment {
            output: self.segments.output,
            uses,
            reads: record.reads,
            writes: record.writes,
            surroundings: start.surroundings,
            waiting: start.waiting,
            loaded: start.loaded,
            before: start.before,
            texts: start.texts,
            contributions: std::mem::take(&mut self.segments.contributions).into(),
            uncalled: if calls_output { Box::default() } else { self.cur_list[waiting..].into() },
            after: self.surroundings(),
            badness: self.last_badness,
            printed,
            provenance: (start.provenance, self.prov.mark()),
            steps: self.steps - start.steps,
            line_numbers_read: self.line_numbers_read - start.line_numbers_read,
            paragraph_ends: self.paragraph_ends_seen - start.paragraph_ends,
            marked: false,
        };
        self.segments.done.push(segment);
    }

    /// Records what is about to go through the page builder: `contributions` is the whole
    /// list, of which the part added since the last call counts.
    pub(crate) fn note_page_builder_call(&mut self, contributions: &[Node]) -> PageBuilderCall {
        if !self.segments.recording || self.segments.output {
            return PageBuilderCall(None);
        }
        let added: Box<[Node]> = contributions.get(self.segments.waiting..).unwrap_or_default().into();
        let changed = |e: &Engine, locs: &[Loc]| locs.iter().any(|&loc| e.st.written_in_segment(loc));
        if changed(self, &PAGE_PARAMETERS)
            || added.iter().any(|n| matches!(n, Node::Ins(ins) if changed(self, &insertion_registers(ins))))
        {
            self.segments.uses(Uses::OUTSIDE);
        }
        self.segments.contributions.push(added);
        PageBuilderCall(Some(CallStart {
            segment: self.segments.done.len(),
            reads: self.st.reads_so_far(),
            uses: self.segments.uses,
            printed: (self.out.term.len(), self.out.log.len()),
            provenance: self.prov.mark(),
        }))
    }

    /// Leaves what the page builder read out of the segment's record, since a run that
    /// takes the segment over calls the page builder itself.
    pub(crate) fn page_builder_returned(&mut self, call: PageBuilderCall) {
        let Some(start) = call.0 else { return };
        if self.segments.done.len() != start.segment || self.segments.output {
            return;
        }
        let fired = self.output_active;
        if fired || (self.out.term.len(), self.out.log.len()) != start.printed || self.prov.mark() != start.provenance {
            self.segments.uses(Uses::OUTSIDE);
        } else {
            self.segments.uses = start.uses;
            self.st.forget_reads_since(start.reads);
        }
        self.segments.waiting = self.contrib_mut().len();
    }

    /// Called when the page builder starts to ship a page. In the main vertical list, where
    /// the call is the last thing the current command does, the segment ends here and one
    /// for the page begins.
    pub(crate) fn page_is_shipped(&mut self) {
        if !self.segments.recording || self.segments.output {
            return;
        }
        if self.lists.nest.is_empty() && self.mode == codes::VMODE as i32 {
            self.end_segment(true);
            self.begin_segment();
            self.segments.output = true;
            self.segments.due = true;
        } else {
            self.segments.uses(Uses::OUTSIDE);
        }
    }
}

pub(crate) struct PageBuilderCall(Option<CallStart>);

struct CallStart {
    segment: usize,
    reads: usize,
    uses: Uses,
    printed: (usize, usize),
    provenance: ProvenanceMark,
}
