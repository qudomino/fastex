use crate::checkpoint::{EngineCheckpoint, position_key};
use crate::codes;
use crate::engine::{Engine, History, R, Stop, Unsupported};
use crate::hash::H128;
use crate::held::Held;
use crate::input::{FileName, FileRead, InputLevel, Source, TokenType};
use crate::maincontrol::RunState;
use crate::page::EMPTY;
use crate::pdfmode::PageMarks;
use crate::pdfobj::{ObjectUse, Patched, Table, WrittenObjects};
use crate::print::{PrintedLine, PrintedUpTo};
use crate::provenance::{ProvenanceLog, ProvenanceMark};
use crate::reuse::{EarlierRun, LastReaders, Progress, share_identities};
use crate::segments::{Segment, Segments};
use crate::spans::{LineShift, line_moved_through, moves_by_file};
use crate::stretched::FontsLoaded;
use crate::text::{Place, Text};
use fastex_display::Page;
use fastex_display::spans::SpanTable;
use fastex_display::state::ObjectTexts;
use rustc_hash::FxHashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintedNumber {
    pub value: usize,
    pub log: Range<usize>,
    pub term: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenStream {
    pub name: String,
    pub len: usize,
}

#[derive(Clone, Debug)]
pub struct OutputLengths {
    pub term: usize,
    pub log: usize,
    pub printed_lines: usize,
    pub pages: usize,
    pub page_errors: usize,
    pub pdf_objects: usize,
    pub page_marks: usize,
    pub unsupported: usize,
    pub written: usize,
    pub streams: Vec<Option<OpenStream>>,
    pub dvi: usize,
    pub last_bop: i32,
    pub reads: usize,
    pub provenance: ProvenanceMark,
}

pub struct Mark {
    /// Where the run is in its input: the input stack and the text each open file has left
    /// to read. A re-run compares states only at marks with the same position.
    pub position: H128,
    /// The state apart from the table of equivalents, the position, the line numbers and
    /// the PDF objects.
    pub state: H128,
    /// The table of equivalents in the recorded run, kept up to date after a cut-off only
    /// with [`Engine::checks_differences`].
    pub table: H128,
    pub lines: H128,
    /// The work of the run up to here ([`Engine::work`]).
    pub work: u64,
    pub line_numbers_read: u64,
    font_order: H128,
    font_order_uses: u64,
    /// The line being read of each open text, with the file's number as in
    /// [`PrintedLine`].
    lines_read: Vec<(Option<u32>, u32)>,
    /// How many paragraph ends the run had passed, which orders marks as the run met
    /// them whichever spacing chose them.
    pub paragraph_end: u64,
    pub out: OutputLengths,
    pub checkpoint: Option<EngineCheckpoint>,
    /// How many segments of the run come before the mark.
    pub segments: usize,
    held: Held,
    input: H128,
    texts: Vec<Place>,
    pdf_objects: Table,
    /// How the run used PDF objects between the mark before and this one.
    pdf_objects_used: Vec<ObjectUse>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenFile {
    pub name: String,
    pub data: Rc<[u8]>,
    pub stream: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct DviOutput {
    pub written: usize,
    pub pages: Vec<Range<usize>>,
    pub postamble: usize,
    pub size_printed: Option<PrintedNumber>,
}

pub struct RunOutputs {
    pub term: Vec<u8>,
    pub log: Vec<u8>,
    pub printed_lines: Vec<PrintedLine>,
    pub written: Vec<WrittenFile>,
    pub pages: Vec<Arc<Page>>,
    pub page_errors: Vec<String>,
    pub pdf_objects: WrittenObjects,
    /// The contents of those that a page refers to.
    pub objects_of_pages: ObjectTexts,
    pub page_marks: Vec<Rc<PageMarks>>,
    pub unsupported: Vec<Unsupported>,
    pub dvi: Option<DviOutput>,
    pub history: History,
    pub fatal: bool,
    pub provenance: ProvenanceLog,
}

pub struct Recorded {
    pub marks: Vec<Mark>,
    pub out: RunOutputs,
    pub reads: Vec<FileRead>,
    /// The work of the run from the start of the document to its end ([`Engine::work`]).
    pub work: u64,
    pub line_numbers_read: u64,
    font_order_uses: u64,
    /// The fonts that it loaded, without stretched ones.
    fonts_loaded: FontsLoaded,
    pub interrupted: Option<InterruptedRerun>,
    pub segments: Vec<Segment>,
    last_readers: LastReaders,
    /// How the run used PDF objects after the last mark.
    pdf_objects_used_last: Vec<ObjectUse>,
    /// How many source positions the engine held after the last run from the start.
    spans_at_start: usize,
    pub edits_seen: usize,
    /// How many of the edits to the texts the engine's source positions have been moved
    /// through. Interrupted re-runs move them, but leave `edits_seen` as it is.
    edits_followed_by_spans: usize,
    /// After a cut-off, the mark the engine is paused at, from which
    /// [`Engine::catch_up`] can run on to give the adopted marks checkpoints.
    pub catch_up: Option<usize>,
    /// Checkpoints a restore abandoned, dropped by [`Engine::catch_up`] rather than
    /// while an edit waits, since freeing hundreds of them takes tens of
    /// milliseconds.
    pub abandoned: Vec<EngineCheckpoint>,
}

type LastUses<'r> = FxHashMap<&'r ObjectUse, usize>;

/// What a re-run works out once when a comparison with the recorded run needs it.
#[derive(Default)]
struct WorkedOut<'r> {
    last_uses_of_pdf_objects: Option<LastUses<'r>>,
    moves: Option<Vec<Vec<LineShift>>>,
}

impl Recorded {
    /// For each use of PDF objects, the first mark after the last time that the run made it.
    fn last_uses_of_pdf_objects(&self) -> LastUses<'_> {
        let uses = self.marks.iter().map(|m| &m.pdf_objects_used).chain([&self.pdf_objects_used_last]);
        uses.enumerate().flat_map(|(i, uses)| uses.iter().map(move |used| (used, i))).collect()
    }

    /// Whether [`Engine::catch_up`] has anything to do.
    pub fn has_idle_work(&self) -> bool {
        self.catch_up.is_some() || !self.abandoned.is_empty()
    }
}

/// How far a run from the start has come.
pub enum Recording {
    Finished(Box<Recorded>),
    HeldUp(HeldUp),
    Interrupted,
}

/// A recording that waits to go on.
pub struct HeldUp {
    marks: Vec<Mark>,
    cost: MarkingCost,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CatchUp {
    /// One more paragraph end has its checkpoint.
    Advanced,
    /// Nothing is left to catch up; `agrees` says whether the run's own outputs
    /// equal the spliced ones.
    Finished {
        agrees: bool,
    },
    /// The engine reached a state the recorded marks did not predict, which
    /// would make the splice wrong; the record should be rebuilt from scratch.
    Diverged,
    Idle,
}

/// The paragraph ends an interrupted re-run checkpointed after `rec.marks[after]`,
/// with the files it had opened: places to restore later, though without outputs
/// to splice.
pub struct InterruptedRerun {
    pub after: usize,
    pub marks: Vec<Mark>,
    pub reads: Vec<FileRead>,
    segments: Vec<Segment>,
    /// Where the re-run was in the recorded run at each of `marks`.
    progress: Vec<Progress>,
}

enum RestoredFrom {
    Recorded(usize),
    Interrupted(usize),
}

#[derive(Clone, Debug, Default)]
pub struct RerunReport {
    pub restored: Option<usize>,
    pub cut_off: Option<usize>,
    pub interrupted: bool,
    pub marks_taken: usize,
    pub marks_compared: usize,
    /// How many commands the re-run executed, without those of segments it took over.
    pub steps_run: u64,
    pub segments_taken_over: usize,
    pub steps_taken_over: u64,
    pub blocked: Blocked,
    pub triage: Duration,
    pub rerun: Duration,
    pub marking: Duration,
    pub compare: Duration,
    pub splice: Duration,
}

/// Why paragraph ends at the same source position as one of the recorded run's
/// could not cut the run off, counted over the re-run.
#[derive(Clone, Debug, Default)]
pub struct Blocked {
    pub state: usize,
    pub line_numbers_read_later: usize,
    /// The runs made their fonts in another order, and the recorded one used that later.
    pub font_order_used_later: usize,
    /// A line number printed later would no longer have as many digits, or the edits do
    /// not say what becomes of it.
    pub line_numbers_printed_later: usize,
    pub changed_file_read_later: usize,
    pub written_file_read_back: usize,
    pub dvi_size_digits: usize,
    /// PDF objects differed, and the recorded run used one of these later.
    pub pdf_objects_used_later: usize,
    /// Locations held other values, and the recorded run read one of these later.
    pub values_read_later: usize,
    /// The states were equal, but held material from other places in the source.
    pub places_of_material: usize,
}

struct ChangedNames<'a>(&'a [String]);

fn bare(name: &str) -> &str {
    name.strip_prefix("./").unwrap_or(name)
}

impl ChangedNames<'_> {
    fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|c| bare(c) == bare(name))
    }
}

/// The journal entries between the places kept for visits, whose cost grows with the
/// entries they undo.
const JOURNAL_BETWEEN_PLACES: usize = 50_000;

const MARKING_BUDGET: f64 = 0.03;
/// How many paragraph ends a re-run checks at the spacing of the checkpoint it
/// restored before it spaces its checkpoints by the marking budget. Most edits that
/// converge do so within a few.
const MARKS_BEFORE_SPACING: usize = 16;

/// The source positions of abandoned runs stay in the engine's table, since the pages and
/// segments taken over from them refer to them. Past this multiple of what the document
/// needs, a re-run declines, so that the host starts afresh.
const MAX_SPAN_GROWTH: usize = 16;
const MIN_SPANS_KEPT: usize = 1 << 16;

/// What the marks of a run have cost so far. It is measured in the processor time of the
/// thread, which other programs hardly change.
struct MarkingCost {
    /// What the parts of the run took that ended when it was held up.
    ran_before: Duration,
    started: Duration,
    measured_at: Duration,
    paragraph_ends_before: u64,
    steps_before: u64,
    marking: Duration,
    marks: u32,
}

impl MarkingCost {
    fn starting(engine: &Engine) -> MarkingCost {
        let started = thread_time();
        MarkingCost {
            ran_before: Duration::ZERO,
            started,
            measured_at: started,
            paragraph_ends_before: engine.paragraph_ends_seen,
            steps_before: engine.steps,
            marking: Duration::ZERO,
            marks: 0,
        }
    }

    fn adding(&mut self, mark: impl FnOnce() -> Mark) -> Mark {
        let before = thread_time();
        let mark = mark();
        self.measured_at = thread_time();
        self.marking += self.measured_at - before;
        self.marks += 1;
        mark
    }

    fn forget_marks(&mut self) {
        (self.marking, self.marks) = (Duration::ZERO, 0);
    }

    /// Leaves out what the thread does from here until the run goes on.
    fn hold_up(&mut self) {
        self.ran_before += thread_time() - self.started;
    }

    fn go_on(&mut self) {
        self.started = thread_time();
    }

    /// What the run had taken when the last mark was added.
    fn run(&self) -> Duration {
        self.ran_before + (self.measured_at - self.started)
    }
}

/// The processor time that this thread has used.
fn thread_time() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the call only writes to `time`.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(status, 0, "{}", std::io::Error::last_os_error());
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

const DVI_TRAILER_BYTE: u8 = 223;
const BOP_BACK_POINTER: usize = 41;

impl OutputLengths {
    fn printed_up_to(&self) -> PrintedUpTo {
        PrintedUpTo { term: self.term, log: self.log, entries: self.provenance.0 }
    }
}

impl Mark {
    /// The lines being read at this mark, taken through `moves`. If these are the ones read
    /// at a mark of a re-run, then `moves` are also right for all lines read later.
    fn lines_read_moved(&self, moves: &[Vec<LineShift>]) -> impl Iterator<Item = (Option<u32>, u32)> {
        self.lines_read.iter().map(|&(file, line)| (file, line_moved_through(moves, file.unwrap_or(0), line)))
    }
}

impl PrintedLine {
    fn keeps_its_length(&self, moves: &[Vec<LineShift>]) -> bool {
        decimal_digits(line_moved_through(moves, self.file, self.line) as usize) == decimal_digits(self.line as usize)
    }
}

fn decimal_digits(n: usize) -> usize {
    n.to_string().len()
}

fn trailer_len(dvi: &[u8]) -> usize {
    dvi.iter().rev().take_while(|&&b| b == DVI_TRAILER_BYTE).count()
}

fn padded_dvi_len(before_trailer: usize) -> usize {
    before_trailer + 4 + (4 - before_trailer % 4) % 4
}

impl Engine {
    pub fn quiescent_in_vertical_mode(&self) -> bool {
        self.mode == codes::VMODE as i32
            && self.lists.nest.is_empty()
            && !self.output_active
            && self.text_left_in_the_file_read_next().is_some()
    }

    fn text_left_in_the_file_read_next(&self) -> Option<usize> {
        let mut levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        match levels.find(|l| !l.exhausted_token_list()) {
            Some(InputLevel::File(f)) if matches!(f.name, FileName::File(_)) => match &f.source {
                Source::Text(place) => Some(place.text_left()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether nothing is left to do before the file read next is read on, apart from
    /// tokens already read from it: a command that looks ahead for an optional argument
    /// leaves one behind.
    pub(crate) fn between_commands_of_a_file(&self) -> bool {
        let mut levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        let next = levels.find(|l| match l {
            InputLevel::Backed { .. } => false,
            InputLevel::Tokens(t) if t.kind == TokenType::BACKED_UP => false,
            _ => !l.exhausted_token_list(),
        });
        self.mode == codes::VMODE as i32
            && self.lists.nest.is_empty()
            && !self.output_active
            && !self.lists.reswitch
            && matches!(next, Some(InputLevel::File(f)) if matches!(f.name, FileName::File(_)))
    }

    /// Whether a paragraph end is one of the 1 in `paragraph_pause_spacing` that
    /// pause. The choice depends only on the text left to read, so a re-run after an
    /// edit pauses where the recorded run did once it is past the edit, and a
    /// spacing's choices include those of every larger power of two.
    pub(crate) fn chosen_paragraph_end(&self) -> bool {
        let spacing = self.paragraph_pause_spacing.max(1) as u64;
        let left = self.text_left_in_the_file_read_next().unwrap_or(0) as u64;
        xxhash_rust::xxh3::xxh3_64(&left.to_le_bytes()).is_multiple_of(spacing)
    }

    /// Asks for a pause at the next command when a file the root file read has ended
    /// before anything was typeset.
    pub(crate) fn file_ended(&mut self) {
        if self.keeps_places && self.in_open == 1 && !self.typeset_anything() {
            self.pause_at_step = self.steps + 1;
        }
    }

    /// Takes a checkpoint where a segment has just begun after a paragraph when the
    /// journal has grown by [`JOURNAL_BETWEEN_PLACES`] since the last such one. The
    /// commands that ended the paragraph may have left something to expand.
    pub(crate) fn keep_place_after_paragraph(&mut self) {
        if !self.keeps_places || !self.typeset_anything() {
            return;
        }
        let last = self.places_to_visit.last().filter(|p| p.typeset_anything());
        let far = last.is_none_or(|p| self.st.journal_len().saturating_sub(p.journal_len()) >= JOURNAL_BETWEEN_PLACES);
        if far {
            self.keep_place();
        }
    }

    pub(crate) fn keep_place(&mut self) {
        let place = self.checkpoint();
        self.places_to_visit.push(place);
    }

    fn typeset_anything(&self) -> bool {
        self.page.contents != EMPTY || self.dvi.total_pages + self.pdf.total_pages > 0
    }

    fn resume_to_mark(&mut self) -> R<RunState> {
        let r = self.resume();
        self.run_on_to_mark(r)
    }

    /// Takes a checkpoint between two commands of the root file at a pause
    /// [`Engine::file_ended`] asked for and runs on, up to a paragraph end.
    fn run_on_to_mark(&mut self, mut r: R<RunState>) -> R<RunState> {
        while r == Ok(RunState::Paused) && self.steps == self.pause_at_step {
            self.pause_at_step = match self.in_open {
                1 if self.between_commands_of_a_file() => {
                    self.end_segment_at_place();
                    self.keep_place();
                    u64::MAX
                }
                1 if self.mode != codes::HMODE as i32 => self.steps + 1,
                _ => u64::MAX,
            };
            r = self.resume();
        }
        r
    }

    /// Whether a paragraph has ended in the main vertical list since the last pause was
    /// possible. What its end left to expand, as LaTeX's `\par` does, is then expanded
    /// before the file is read on, so that the run can pause between the two.
    #[inline]
    pub(crate) fn a_paragraph_has_just_ended(&self) -> bool {
        self.in_paragraph && self.pause_at_paragraph_ends && self.mode == codes::VMODE as i32
    }

    pub(crate) fn paragraph_ended(&mut self) -> bool {
        if self.mode.unsigned_abs() == codes::HMODE {
            self.in_paragraph = true;
            return false;
        }
        if self.in_paragraph && self.quiescent_in_vertical_mode() {
            self.in_paragraph = false;
            self.paragraph_ends_seen += 1;
            return self.chosen_paragraph_end();
        }
        false
    }

    pub fn output_lengths(&self) -> OutputLengths {
        let (pages, page_errors, pdf_objects) =
            (self.display.as_deref()).map_or((0, 0, 0), |d| (d.pages.len(), d.errors.len(), d.pdf_objects.len()));
        let streams = self
            .out
            .writes
            .iter()
            .zip(&self.write_names)
            .map(|(w, name)| match (w, name) {
                (Some(buf), Some(name)) => Some(OpenStream { name: name.clone(), len: buf.len() }),
                _ => None,
            })
            .collect();
        OutputLengths {
            term: self.out.term.len(),
            log: self.out.log.len(),
            printed_lines: self.out.printed_lines.len(),
            pages,
            page_errors,
            pdf_objects,
            page_marks: self.pdf_page_marks().len(),
            unsupported: self.unsupported.len(),
            written: self.written.len(),
            streams,
            dvi: self.dvi.pos(),
            last_bop: self.dvi.last_bop,
            reads: self.fs.reads_mark(),
            provenance: self.prov.mark(),
        }
    }

    pub fn mark(&mut self) -> Mark {
        if self.segments.recording {
            self.end_segment_at_mark();
        }
        let pdf_objects_used = self.pdf.objs.take_uses();
        let checkpoint = self.checkpoint();
        let held = self.held(checkpoint.unshipped.clone());
        let hashes = self.state_hashes();
        Mark {
            position: position_key(hashes.input, hashes.positions),
            state: hashes.beside_mark(),
            table: hashes.eqtb,
            lines: hashes.lines,
            work: self.work(),
            line_numbers_read: self.line_numbers_read,
            font_order: self.font_order_hash(),
            font_order_uses: self.font_order_uses,
            lines_read: self.lines_read(),
            paragraph_end: self.paragraph_ends_seen,
            out: self.output_lengths(),
            checkpoint: Some(checkpoint),
            segments: self.segments.count(),
            held,
            input: hashes.input,
            texts: self.open_texts(),
            pdf_objects: self.pdf.objs.table().clone(),
            pdf_objects_used,
        }
    }

    /// Re-keys marks kept from before the edits made since they were keyed, so that their
    /// positions name the files' latest versions. Called once `rec` describes a run over
    /// those versions: each kept mark before an edit is a state the new text also reaches,
    /// and the recording's continuation from it is the new text's.
    fn follow_edits(&self, rec: &mut Recorded) {
        for m in &mut rec.marks {
            let mut text_left_changed = false;
            for place in &mut m.texts {
                text_left_changed |= place.follow_edits().unwrap_or(false);
            }
            if text_left_changed {
                m.position = position_key(m.input, self.positions_hash(&m.texts));
            }
        }
    }

    fn lines_read(&self) -> Vec<(Option<u32>, u32)> {
        let levels = self.input_stack.iter().chain(std::iter::once(&self.cur));
        let files = levels.filter_map(|level| match level {
            InputLevel::File(f) => f.numbers_lines_of().map(|file| (file, f.line as u32)),
            _ => None,
        });
        files.collect()
    }

    fn written_files(&self) -> Vec<WrittenFile> {
        let stream_of = |i: usize| self.written_streams.iter().find(|w| w.0 == i).map(|w| w.1);
        let files = self.written.iter().enumerate();
        files
            .map(|(i, (name, data))| WrittenFile { name: name.clone(), data: data.clone(), stream: stream_of(i) })
            .collect()
    }

    fn displayed(&self) -> (Vec<Arc<Page>>, Vec<String>, WrittenObjects) {
        let displayed = self.display.as_deref();
        displayed.map(|d| (d.pages.clone(), d.errors.clone(), d.pdf_objects.clone())).unwrap_or_default()
    }

    pub fn run_outputs(&mut self, fatal: bool) -> RunOutputs {
        let dvi = self.dvi_file.as_ref().and_then(|file| {
            let written = self.written.iter().position(|(_, d)| Rc::ptr_eq(d, file))?;
            Some(DviOutput {
                written,
                pages: self.dvi.pages.clone(),
                postamble: self.dvi.last_bop as usize,
                size_printed: self.dvi_size_printed.clone(),
            })
        });
        let (mut pages, page_errors, pdf_objects) = self.displayed();
        let objects_of_pages = self.read_objects_of_pages(&mut pages, &pdf_objects);
        RunOutputs {
            term: self.out.term.clone(),
            log: self.out.log.clone(),
            printed_lines: self.out.printed_lines.clone(),
            written: self.written_files(),
            pages,
            page_errors,
            pdf_objects,
            objects_of_pages,
            page_marks: self.pdf_page_marks().to_vec(),
            unsupported: self.unsupported.clone(),
            dvi,
            history: self.history,
            fatal,
            provenance: self.provenance_log(),
        }
    }

    fn recorded(&mut self, marks: Vec<Mark>, result: &R<RunState>) -> Recorded {
        self.end_last_segment();
        let mut segments = std::mem::take(&mut self.segments.done);
        let last_readers = LastReaders::of(&mut segments);
        Recorded {
            marks,
            out: self.run_outputs(result.is_err()),
            reads: self.fs.reads_since(0),
            work: self.work(),
            line_numbers_read: self.line_numbers_read,
            font_order_uses: self.font_order_uses,
            fonts_loaded: self.fonts_loaded(),
            interrupted: None,
            segments,
            last_readers,
            pdf_objects_used_last: self.pdf.objs.take_uses(),
            spans_at_start: self.spans.len(),
            edits_seen: self.fs.edits().len(),
            edits_followed_by_spans: self.fs.edits().len(),
            catch_up: None,
            abandoned: Vec::new(),
        }
    }

    /// Makes runs mark one in `spacing` paragraph ends, whatever the marks cost.
    pub fn fix_mark_spacing(&mut self, spacing: u32) {
        self.paragraph_pause_spacing = spacing;
        self.min_paragraph_pause_spacing = spacing;
        self.max_paragraph_pause_spacing = spacing;
    }

    /// Sets `paragraph_pause_spacing` to the power of two that keeps the marks of a run
    /// within `MARKING_BUDGET` of what the run would take if it took no segments over. A
    /// later re-run that starts at one of the marks has to run the paragraphs after it.
    fn space_marks(&mut self, cost: &MarkingCost) {
        let paragraph_ends = self.paragraph_ends_seen - cost.paragraph_ends_before;
        let steps = self.steps - cost.steps_before;
        let taken_over = self.segments.earlier.as_ref().map_or(0, |e| e.steps_taken_over);
        let without_taking_over = steps as f64 / (steps - taken_over).max(1) as f64;
        let run = cost.run().as_secs_f64() * without_taking_over;
        let per_mark = cost.marking.as_secs_f64() / cost.marks.max(1) as f64;
        let per_paragraph = run / paragraph_ends.max(1) as f64;
        let wanted = (per_mark / (MARKING_BUDGET * per_paragraph)).ceil() as u32;
        self.paragraph_pause_spacing =
            wanted.next_power_of_two().clamp(self.min_paragraph_pause_spacing, self.max_paragraph_pause_spacing);
    }

    /// Runs the job from the start, checkpointing at every paragraph end. Returns
    /// `None` when the host interrupted the run or asked it to pause.
    pub fn run_recorded(&mut self, first_line: &str) -> Option<Recorded> {
        match self.start_recording(first_line) {
            Recording::Finished(recorded) => Some(*recorded),
            Recording::HeldUp(_) | Recording::Interrupted => None,
        }
    }

    /// Starts to run the job as [`Engine::run_recorded`] does, up to its end or until the
    /// host interrupts it or asks it to pause.
    ///
    /// A checkpoint costs about as much as a short paragraph, so the run spaces them
    /// out: after each it sets `paragraph_pause_spacing` to the power of two that keeps
    /// checkpoints within `MARKING_BUDGET` of the run, at the cost per checkpoint and
    /// the time per paragraph end measured so far. The first checkpoint, which hashes
    /// all of eqtb, is left out of the cost.
    pub fn start_recording(&mut self, first_line: &str) -> Recording {
        self.pause_at_paragraph_ends = true;
        *self.segments = Segments::recording();
        self.pdf.objs.record_uses();
        self.dvi.relocatable = true;
        self.paragraph_ends_seen = 0;
        self.places_to_visit.clear();
        self.keeps_places = self.prov.enabled;
        let so_far = HeldUp { marks: Vec::new(), cost: MarkingCost::starting(self) };
        let r = self.start_run(first_line);
        let r = self.run_on_to_mark(r);
        self.record_on(so_far, r)
    }

    /// Goes on with a recording where the host's request to pause stopped it. Nothing else
    /// may have been done with the engine in the meantime.
    pub fn go_on_recording(&mut self, mut held_up: HeldUp) -> Recording {
        held_up.cost.go_on();
        let r = self.resume_to_mark();
        self.record_on(held_up, r)
    }

    fn record_on(&mut self, mut so_far: HeldUp, mut r: R<RunState>) -> Recording {
        while r == Ok(RunState::Paused) {
            let mark = so_far.cost.adding(|| self.mark());
            so_far.marks.push(mark);
            if so_far.marks.len() == 1 {
                so_far.cost.forget_marks();
            } else {
                self.space_marks(&so_far.cost);
            }
            r = self.resume_to_mark();
        }
        match r {
            Ok(RunState::HeldUp) => {
                so_far.cost.hold_up();
                Recording::HeldUp(so_far)
            }
            Err(Stop::Interrupted) => Recording::Interrupted,
            r => Recording::Finished(Box::new(self.recorded(so_far.marks, &r))),
        }
    }

    /// Brings `rec` up to date with files the host has changed since it was recorded:
    /// restores the latest checkpoint that read none of `changed` (apart from text
    /// still ahead of an open file's read position), runs from there, and stops at
    /// the first paragraph end whose state equals one of `rec`'s, splicing on what
    /// `rec`'s run produced after that point. Segments of the recorded run that the
    /// change does not affect are taken over on the way. Reports no restored mark when no
    /// checkpoint qualifies or the document needs a run from the start. After an
    /// interruption `rec` keeps its outputs and the checkpoints the interrupted run took,
    /// for the next re-run to restore.
    pub fn rerun_recorded(&mut self, rec: &mut Recorded, changed: &[String]) -> RerunReport {
        debug_assert!(self.pause_request.is_none(), "only a run from the start can be held up");
        let changed = ChangedNames(changed);
        rec.catch_up = None;
        let mut report = RerunReport::default();
        let too_many_spans = self.spans.len() > MAX_SPAN_GROWTH * rec.spans_at_start.max(MIN_SPANS_KEPT);
        if too_many_spans || self.stretched_fonts_run_out() {
            return report;
        }
        let started = Instant::now();
        let restored = self.restore_latest_unaffected(rec, &changed);
        report.triage = started.elapsed();
        let Some(restored) = restored else { return report };
        let interrupted = rec.interrupted.take();
        let (k, mut fresh, mut progress, done) = match (restored, interrupted) {
            (RestoredFrom::Interrupted(p), Some(mut earlier)) => {
                earlier.marks.truncate(p + 1);
                earlier.progress.truncate(p + 1);
                let taken = earlier.marks[p].segments - rec.marks[earlier.after].segments;
                earlier.segments.truncate(taken);
                (earlier.after, earlier.marks, earlier.progress, earlier.segments)
            }
            (RestoredFrom::Recorded(k) | RestoredFrom::Interrupted(k), _) => (k, Vec::new(), Vec::new(), Vec::new()),
        };
        let segments_kept = rec.marks[k].segments;
        self.spans.follow_edits(&self.fs.edits()[rec.edits_followed_by_spans..]);
        rec.edits_followed_by_spans = self.fs.edits().len();
        self.segments.done = done;
        self.segments.earlier_in_run = segments_kept;
        self.segments.changes_entry_before_run = false;
        let so_far = progress.last().cloned().unwrap_or_else(|| Progress::starting(self.st.epoch()));
        let edits = rec.edits_seen..self.fs.edits().len();
        let segments = rec.segments.split_off(segments_kept);
        let files = self.spans.file_names();
        let earlier = EarlierRun::new(&self.fs, segments, edits, &rec.out.provenance, &files, so_far);
        self.segments.earlier = Some(Box::new(earlier));
        report.restored = Some(k + fresh.len());
        let abandoned = rec.marks[k + 1..].iter_mut().filter_map(|m| m.checkpoint.take());
        rec.abandoned.extend(abandoned);
        let mut candidates: FxHashMap<H128, Vec<usize>> = FxHashMap::default();
        for (i, m) in rec.marks.iter().enumerate().skip(k + 1) {
            candidates.entry(m.position).or_default().push(i);
        }
        let mut worked_out = WorkedOut::default();
        self.pause_at_paragraph_ends = true;
        let mut cost = MarkingCost::starting(self);
        let steps_before = self.steps;
        let rerun_started = Instant::now();
        let r = loop {
            let r = self.resume_to_mark();
            if r != Ok(RunState::Paused) {
                break r;
            }
            if self.segments.unlike_run_from_start {
                self.finish_report(rec, &mut report, steps_before);
                return RerunReport::default();
            }
            let marking = Instant::now();
            let n = cost.adding(|| self.mark());
            progress.push(self.segments.earlier.as_ref().map_or_else(Progress::default, |e| e.progress()));
            report.marking += marking.elapsed();
            report.marks_taken += 1;
            if report.marks_taken > MARKS_BEFORE_SPACING {
                self.space_marks(&cost);
            }
            let Some(old) = candidates.get(&n.position) else {
                fresh.push(n);
                continue;
            };
            let comparing = Instant::now();
            report.marks_compared += 1;
            let mut may_cut_off = |o| self.may_cut_off(&n, rec, o, &changed, &mut worked_out, &mut report.blocked);
            let matched = old.iter().copied().find(|&o| may_cut_off(o));
            let matched = matched.filter(|&o| {
                let old = &rec.marks[o];
                let to = old.segments - segments_kept;
                let line_numbers_used_later = rec.line_numbers_read != old.line_numbers_read;
                let earlier = self.segments.earlier.as_mut().expect("the recorded run");
                if !earlier.pass(&self.st, &self.spans, to) {
                    return false;
                }
                if self.checks_differences {
                    let differing = earlier.hash_changes(&self.st).fold(old.table, |h, (_, change)| h ^ change);
                    assert_eq!(differing, n.table, "no location differs from the recorded run unnoticed");
                }
                let agrees = earlier.leaves_unread(&self.st, to, &rec.last_readers, line_numbers_used_later);
                report.blocked.values_read_later += usize::from(!agrees);
                agrees
            });
            let matched = matched.filter(|&o| {
                let same = n.held.is_from_same_places(&rec.marks[o].held, &self.spans);
                report.blocked.places_of_material += usize::from(!same);
                same
            });
            report.compare += comparing.elapsed();
            if let Some(o) = matched {
                report.rerun = rerun_started.elapsed() - report.marking - report.compare;
                if self.checks_differences {
                    self.correct_tables(rec, o, segments_kept);
                }
                self.finish_report(rec, &mut report, steps_before);
                let splicing = Instant::now();
                self.splice(rec, k, fresh, n, o);
                report.splice = splicing.elapsed();
                report.cut_off = Some(o);
                return report;
            }
            fresh.push(n);
        };
        report.rerun = rerun_started.elapsed() - report.marking - report.compare;
        self.finish_report(rec, &mut report, steps_before);
        if self.segments.unlike_run_from_start {
            return RerunReport::default();
        }
        if r == Err(Stop::Interrupted) {
            report.interrupted = true;
            rec.interrupted = Some(InterruptedRerun {
                after: k,
                marks: fresh,
                reads: self.fs.reads_since(0),
                segments: std::mem::take(&mut self.segments.done),
                progress,
            });
            return report;
        }
        let mut marks: Vec<Mark> = rec.marks.drain(..=k).collect();
        marks.extend(fresh);
        let abandoned = std::mem::take(&mut rec.abandoned);
        let mut segments = self.segments_kept(rec);
        let spans_at_start = rec.spans_at_start;
        let run = self.recorded(marks, &r);
        segments.extend(run.segments);
        let last_readers = LastReaders::of(&mut segments);
        *rec = Recorded { abandoned, segments, last_readers, spans_at_start, ..run };
        self.follow_edits(rec);
        report
    }

    /// Corrects the hashes of the marks after `rec.marks[o]`, where this run stops, for the
    /// locations in which it differs, each up to the segment that writes it. The segments
    /// after the first `kept` are those that this run may take over.
    fn correct_tables(&self, rec: &mut Recorded, o: usize, kept: usize) {
        let earlier = self.segments.earlier.as_ref().expect("the recorded run");
        let mut changes: Vec<_> = earlier.hash_changes(&self.st).collect();
        let mut passed = rec.marks[o].segments;
        for m in &mut rec.marks[o + 1..] {
            for segment in &earlier.segments()[passed - kept..m.segments - kept] {
                changes.retain(|(loc, _)| !segment.effect.writes.iter().any(|w| w.loc == *loc));
            }
            passed = m.segments;
            m.table = changes.iter().fold(m.table, |h, &(_, change)| h ^ change);
        }
    }

    /// Ends the comparison with the recorded run, whose segments `rec` gets back.
    fn finish_report(&mut self, rec: &mut Recorded, report: &mut RerunReport, steps_before: u64) {
        let earlier = self.segments.earlier.take().expect("the recorded run");
        report.segments_taken_over = earlier.taken_over;
        report.steps_taken_over = earlier.steps_taken_over;
        rec.segments.append(&mut earlier.into_segments());
        report.steps_run = self.steps - steps_before - report.steps_taken_over;
    }

    /// Takes the segments before the mark a re-run restored out of the recorded run.
    fn segments_kept(&self, rec: &mut Recorded) -> Vec<Segment> {
        let mut kept = std::mem::take(&mut rec.segments);
        kept.truncate(self.segments.earlier_in_run);
        if self.segments.changes_entry_before_run {
            kept.iter_mut().rev().take(1).for_each(|s| s.provenance_changed = true);
        }
        kept
    }

    /// Runs on from where a cut-off left the engine to the next paragraph end and
    /// gives the recorded mark there its checkpoint, so that a later edit past the
    /// cut-off restores nearby instead of from the cut-off. Hosts call it while idle.
    pub fn catch_up(&mut self, rec: &mut Recorded) -> CatchUp {
        if !rec.abandoned.is_empty() {
            rec.abandoned.clear();
            return CatchUp::Advanced;
        }
        let Some(at) = rec.catch_up else { return CatchUp::Idle };
        let r = self.resume_to_mark();
        if r != Ok(RunState::Paused) {
            rec.catch_up = None;
            if r == Err(Stop::Interrupted) {
                return CatchUp::Idle;
            }
            let own = self.run_outputs(r.is_err());
            let agrees = own.log == rec.out.log
                && own.unsupported == rec.out.unsupported
                && own.pages.len() == rec.out.pages.len()
                && own.written.iter().map(|w| (&w.name, &w.data)).eq(rec
                    .out
                    .written
                    .iter()
                    .map(|w| (&w.name, &w.data)));
            return CatchUp::Finished { agrees };
        }
        let mut n = self.mark();
        let mut next = at + 1;
        while rec.marks.get(next).is_some_and(|m| m.paragraph_end < n.paragraph_end) {
            next += 1;
        }
        let first = rec.marks[at].segments;
        match rec.marks.get_mut(next) {
            Some(m) if m.paragraph_end == n.paragraph_end => {
                if m.position != n.position
                    || m.state != n.state
                    || self.checks_differences && m.table != n.table
                    || m.pdf_objects.hash() != n.pdf_objects.hash()
                    || m.out.log != n.out.log
                    || m.out.printed_lines != n.out.printed_lines
                    || m.out.pages != n.out.pages
                {
                    rec.catch_up = None;
                    return CatchUp::Diverged;
                }
                n.segments = m.segments;
                n.pdf_objects_used = std::mem::take(&mut m.pdf_objects_used);
                *m = n;
            }
            _ => {
                let Some(count) = segments_with_steps(&rec.segments[first..], &self.segments.done) else {
                    return CatchUp::Advanced;
                };
                n.segments = first + count;
                rec.marks.insert(next, n);
            }
        }
        let repeated = &rec.segments[first..rec.marks[next].segments];
        share_identities(repeated.iter().map(|s| &*s.effect), &self.st, &self.save);
        self.segments.done.clear();
        rec.catch_up = Some(next);
        CatchUp::Advanced
    }

    fn restore_latest_unaffected(&mut self, rec: &Recorded, changed: &ChangedNames) -> Option<RestoredFrom> {
        if let Some(earlier) = &rec.interrupted {
            for (i, m) in earlier.marks.iter().enumerate().rev() {
                let Some(cp) = &m.checkpoint else { continue };
                if !self.read_a_changed_file_before(cp, &earlier.reads, changed) && self.restore_keeping_spans(cp) {
                    return Some(RestoredFrom::Interrupted(i));
                }
            }
        }
        for (i, m) in rec.marks.iter().enumerate().rev() {
            let Some(cp) = &m.checkpoint else { continue };
            if !self.read_a_changed_file_before(cp, &rec.reads, changed) && self.restore_keeping_spans(cp) {
                return Some(RestoredFrom::Recorded(i));
            }
        }
        None
    }

    /// Restores a checkpoint, but keeps every source position there is, since pages and
    /// segments of the recorded run refer to them.
    fn restore_keeping_spans(&mut self, cp: &EngineCheckpoint) -> bool {
        let spans = self.spans.take();
        let restored = self.restore(cp).is_ok();
        self.spans.put_back(spans);
        restored
    }

    /// Whether a run with other texts for `files` can begin at one of `rec`'s marks.
    pub fn has_mark_before_reading(&self, rec: &Recorded, files: &[String]) -> bool {
        let files = ChangedNames(files);
        let mut checkpoints = rec.marks.iter().filter_map(|m| m.checkpoint.as_ref());
        checkpoints.any(|cp| !rec.reads[..cp.reads()].iter().any(|r| files.contains(&r.name)))
    }

    fn read_a_changed_file_before(&self, cp: &EngineCheckpoint, reads: &[FileRead], changed: &ChangedNames) -> bool {
        let text_of = |l: &InputLevel| match l {
            InputLevel::File(f) => match &f.source {
                Source::Text(place) => Some(place.text().clone()),
                _ => None,
            },
            _ => None,
        };
        let mut open: Vec<Text> =
            cp.input_levels().filter_map(text_of).chain(cp.read_files().map(|r| r.place.text().clone())).collect();
        let is_present_text = |r: &FileRead| {
            let present = self.fs.overlay_before_written_since(&r.name, 0);
            r.text.as_ref().zip(present).is_some_and(|(read, present)| read.is_latest() && read.text().is(&present))
        };
        for r in reads[..cp.reads()].iter().filter(|r| changed.contains(&r.name) && !is_present_text(r)) {
            let still_open = r.text.as_ref().and_then(|read| open.iter().position(|o| o.is(read.text())));
            match still_open {
                Some(i) => {
                    open.swap_remove(i);
                }
                None => return true,
            }
        }
        false
    }

    fn may_cut_off<'r>(
        &self,
        n: &Mark,
        rec: &'r Recorded,
        o: usize,
        changed: &ChangedNames,
        worked_out: &mut WorkedOut<'r>,
        blocked: &mut Blocked,
    ) -> bool {
        let old = &rec.marks[o];
        if old.state != n.state {
            blocked.state += 1;
            return false;
        }
        if old.lines != n.lines && rec.line_numbers_read != old.line_numbers_read {
            blocked.line_numbers_read_later += 1;
            return false;
        }
        let same_fonts_later =
            rec.font_order_uses == old.font_order_uses && self.stretched_fonts_fit_with(&rec.fonts_loaded);
        if old.font_order != n.font_order && !same_fonts_later {
            blocked.font_order_used_later += 1;
            return false;
        }
        let printed_later = &rec.out.printed_lines[old.out.printed_lines..];
        if !printed_later.is_empty() {
            let moves = worked_out
                .moves
                .get_or_insert_with(|| moves_by_file(&self.spans.file_names(), &self.fs.edits()[rec.edits_seen..]));
            let same_lines = old.lines_read_moved(moves).eq(n.lines_read.iter().copied());
            if !same_lines || !printed_later.iter().all(|p| p.keeps_its_length(moves)) {
                blocked.line_numbers_printed_later += 1;
                return false;
            }
        }
        let later_reads = &rec.reads[old.out.reads..];
        if later_reads.iter().any(|r| changed.contains(&r.name)) {
            blocked.changed_file_read_later += 1;
            return false;
        }
        let mut read_back = later_reads.iter().filter(|r| r.written);
        if read_back.any(|r| !self.has_written_as_before(rec, &old.out, &r.name)) {
            blocked.written_file_read_back += 1;
            return false;
        }
        if let Some(d) = &rec.out.dvi
            && let Some(printed) = &d.size_printed
            && decimal_digits(spliced_dvi_len(rec, d, &old.out, &n.out)) != decimal_digits(printed.value)
        {
            blocked.dvi_size_digits += 1;
            return false;
        }
        let differing = old.pdf_objects.differing(&n.pdf_objects, &|a, b| self.spans.same_place(a, b));
        if differing.is_empty() {
            return true;
        }
        let last_uses = worked_out.last_uses_of_pdf_objects.get_or_insert_with(|| rec.last_uses_of_pdf_objects());
        let used_later = differing.telling_uses().any(|used| last_uses.get(&used).is_some_and(|&at| at > o));
        blocked.pdf_objects_used_later += usize::from(used_later);
        !used_later
    }

    /// Whether the file found as `found` has the same text in both runs, if this one has
    /// written to it.
    fn has_written_as_before(&self, rec: &Recorded, old: &OutputLengths, found: &str) -> bool {
        let is_found = |name: &str| bare(&self.fs.written_name(name)) == bare(found);
        let closed = self.written.iter().rev().find(|(name, _)| is_found(name)).map(|(_, text)| text);
        let closed_then = rec.out.written[..old.written].iter().rev().find(|w| is_found(&w.name)).map(|w| &w.data);
        let open = |j: &usize| self.write_names[*j].as_deref().is_some_and(is_found);
        closed == closed_then && (0..self.write_names.len()).filter(open).all(|j| self.stream_matches_old(rec, old, j))
    }

    fn stream_matches_old(&self, rec: &Recorded, old: &OutputLengths, j: usize) -> bool {
        let (Some(now), Some(then)) = (&self.out.writes[j], &old.streams[j]) else { return false };
        let closing = rec.out.written[old.written..].iter().find(|w| w.stream == Some(j));
        closing.is_some_and(|w| w.data.get(..then.len) == Some(now.as_slice()))
    }

    fn splice(&mut self, rec: &mut Recorded, k: usize, fresh: Vec<Mark>, n: Mark, o: usize) {
        let mut later_segments = rec.segments.split_off(rec.marks[o].segments);
        let replaced = rec.segments.split_off(self.segments.earlier_in_run);
        let mut segments = self.segments_kept(rec);
        let kept_segments = segments.len();
        segments.append(&mut self.segments.done);
        let old_marks = std::mem::take(&mut rec.marks);
        let old = old_marks[o].out.clone();
        let new = n.out.clone();
        let mut term = self.out.term.clone();
        term.extend_from_slice(&rec.out.term[old.term..]);
        let mut log = self.out.log.clone();
        log.extend_from_slice(&rec.out.log[old.log..]);
        let moves = moves_by_file(&self.spans.file_names(), &self.fs.edits()[rec.edits_seen..]);
        let (mut pages, mut page_errors, mut written_objects) = self.displayed();
        pages.extend_from_slice(&rec.out.pages[old.pages..]);
        page_errors.extend(rec.out.page_errors[old.page_errors..].iter().cloned());
        written_objects.extend_from_slice(&rec.out.pdf_objects[old.pdf_objects..]);
        let objects_of_pages = self.read_objects_of_pages(&mut pages, &written_objects);
        let mut page_marks = self.pdf_page_marks().to_vec();
        page_marks.extend(rec.out.page_marks[old.page_marks..].iter().cloned());
        let mut unsupported = self.unsupported.clone();
        unsupported.extend(rec.out.unsupported[old.unsupported..].iter().cloned());
        let mut provenance = if self.prov.enabled {
            self.splice_provenance(&rec.out.provenance, &old_marks[k].out.provenance, &old.provenance, &moves)
        } else {
            ProvenanceLog::default()
        };

        let mut written = self.written_files();
        let mut dvi = None;
        let mut continued = vec![false; new.streams.len()];
        for (i, w) in rec.out.written.iter().enumerate().skip(old.written) {
            let data = match (&rec.out.dvi, w.stream) {
                (Some(d), _) if d.written == i => {
                    let (bytes, out) = self.spliced_dvi(rec, d, &old, &new, written.len());
                    dvi = Some(out);
                    bytes
                }
                (_, Some(j)) if old.streams[j].is_some() && !continued[j] => {
                    continued[j] = true;
                    let mut data = self.out.writes[j].clone().expect("a stream open at both paragraph ends");
                    data.extend_from_slice(&w.data[old.streams[j].as_ref().unwrap().len..]);
                    data.into()
                }
                _ => w.data.clone(),
            };
            written.push(WrittenFile { name: w.name.clone(), data, stream: w.stream });
        }
        if let Some(printed) = dvi.as_ref().and_then(|d: &DviOutput| d.size_printed.as_ref()) {
            write_digits(&mut log[printed.log.clone()], printed.value);
            write_digits(&mut term[printed.term.clone()], printed.value);
        }

        let mut printed_lines = self.out.printed_lines.clone();
        let later = rec.out.printed_lines[old.printed_lines..].iter();
        printed_lines.extend(later.map(|p| p.rebased(old.printed_up_to(), new.printed_up_to())));
        for p in &mut printed_lines[new.printed_lines..] {
            let line = line_moved_through(&moves, p.file, p.line);
            if line != p.line {
                p.line = line;
                write_digits(&mut term[p.term.clone()], line as usize);
                write_digits(&mut log[p.log.clone()], line as usize);
                if let Some((entry, at)) = &p.message {
                    self.prov.correct_message(&mut provenance.record, *entry, at.clone(), line);
                }
            }
        }

        let mut reads = self.fs.reads_since(0);
        reads.extend_from_slice(&rec.reads[old.reads..]);
        let line_numbers_read = n.line_numbers_read + (rec.line_numbers_read - old_marks[o].line_numbers_read);
        let work = n.work + (rec.work - old_marks[o].work);
        let font_order_uses = n.font_order_uses + (rec.font_order_uses - old_marks[o].font_order_uses);

        debug_assert_eq!(segments.len(), n.segments);
        for s in &mut later_segments {
            s.follow_cut_off(&moves, &old.provenance, &new.provenance);
        }
        segments.append(&mut later_segments);
        let mut last_readers = std::mem::take(&mut rec.last_readers);
        last_readers.replace(&mut segments, kept_segments..n.segments, &replaced);
        let same_place = |a, b| self.spans.same_place(a, b);
        let differing_objects = old_marks[o].pdf_objects.differing(&n.pdf_objects, &same_place);
        let segments_before = old_marks[o].segments;
        let segments_now = n.segments;

        let work_shift = n.work as i64 - old_marks[o].work as i64;
        let lines_shift = n.line_numbers_read as i64 - old_marks[o].line_numbers_read as i64;
        let font_order_shift = n.font_order_uses as i64 - old_marks[o].font_order_uses as i64;
        let paragraph_shift = n.paragraph_end as i64 - old_marks[o].paragraph_end as i64;
        let mut marks: Vec<Mark> =
            old_marks.into_iter().enumerate().filter_map(|(i, m)| (i <= k || i > o).then_some(m)).collect();
        let later: Vec<Mark> = marks.split_off(k + 1);
        marks.extend(fresh);
        let caught_up_to = marks.len();
        let (pdf_objects, mut patched) = (n.pdf_objects.clone(), Patched::default());
        marks.push(n);
        for m in later {
            let out = rebase(&m.out, &old, &new, &rec.out.written);
            let work = (m.work as i64 + work_shift) as u64;
            let line_numbers_read = (m.line_numbers_read as i64 + lines_shift) as u64;
            let font_order_uses = (m.font_order_uses as i64 + font_order_shift) as u64;
            let paragraph_end = (m.paragraph_end as i64 + paragraph_shift) as u64;
            let segments = m.segments - segments_before + segments_now;
            let pdf_objects = m.pdf_objects.with(&differing_objects, &pdf_objects, &mut patched);
            let lines_read = m.lines_read_moved(&moves).collect();
            marks.push(Mark {
                out,
                work,
                line_numbers_read,
                font_order_uses,
                lines_read,
                paragraph_end,
                checkpoint: None,
                segments,
                pdf_objects,
                ..m
            });
        }
        *rec = Recorded {
            marks,
            out: RunOutputs {
                term,
                log,
                printed_lines,
                written,
                pages,
                page_errors,
                pdf_objects: written_objects,
                objects_of_pages,
                page_marks,
                unsupported,
                dvi,
                history: rec.out.history,
                fatal: rec.out.fatal,
                provenance,
            },
            reads,
            work,
            line_numbers_read,
            font_order_uses,
            fonts_loaded: rec.fonts_loaded,
            interrupted: None,
            segments,
            last_readers,
            pdf_objects_used_last: std::mem::take(&mut rec.pdf_objects_used_last),
            spans_at_start: rec.spans_at_start,
            edits_seen: self.fs.edits().len(),
            edits_followed_by_spans: self.fs.edits().len(),
            catch_up: Some(caught_up_to),
            abandoned: std::mem::take(&mut rec.abandoned),
        };
        self.follow_edits(rec);
    }

    fn spliced_dvi(
        &self,
        rec: &Recorded,
        d: &DviOutput,
        old: &OutputLengths,
        new: &OutputLengths,
        written: usize,
    ) -> (Rc<[u8]>, DviOutput) {
        assert!(self.dvi.relocatable, "only relocatable DVI can be spliced");
        let file = &rec.out.written[d.written].data;
        let end = file.len() - trailer_len(file);
        let delta = new.dvi as i64 - old.dvi as i64;
        let moved = |p: usize| (p as i64 + delta) as usize;
        let back_pointer = |v: i32| -> i32 {
            if v == old.last_bop {
                new.last_bop
            } else {
                assert!(v as usize >= old.dvi, "a DVI back pointer after the splice point reaches before it");
                (v as i64 + delta) as i32
            }
        };
        let mut bytes = Vec::with_capacity(padded_dvi_len(moved(end)));
        bytes.extend_from_slice(&self.dvi.bytes[..new.dvi]);
        bytes.extend_from_slice(&file[old.dvi..end]);
        let at = |p: usize| moved(p);
        let later_pages: Vec<Range<usize>> = d.pages.iter().filter(|r| r.start >= old.dvi).cloned().collect();
        for r in &later_pages {
            patch_four(&mut bytes, at(r.start) + BOP_BACK_POINTER, back_pointer);
        }
        patch_four(&mut bytes, at(d.postamble) + 1, back_pointer);
        let post_post_pointer = at(end - 5);
        patch_four(&mut bytes, post_post_pointer, |v| {
            assert_eq!(v as usize, d.postamble, "the postamble's pointer to itself");
            moved(d.postamble) as i32
        });
        let padded = padded_dvi_len(bytes.len());
        bytes.resize(padded, DVI_TRAILER_BYTE);
        let mut pages = self.dvi.pages.clone();
        pages.extend(later_pages.iter().map(|r| at(r.start)..at(r.end)));
        let size_printed = d.size_printed.as_ref().map(|p| PrintedNumber {
            value: bytes.len(),
            log: p.log.start - old.log + new.log..p.log.end - old.log + new.log,
            term: p.term.start - old.term + new.term..p.term.end - old.term + new.term,
        });
        (bytes.into(), DviOutput { written, pages, postamble: moved(d.postamble), size_printed })
    }
}

/// The first page that differs between two runs' pages, comparing each item's
/// source position, also in groups, through its run's span table rather than by span id.
pub fn first_differing_page(
    a: &[Arc<Page>],
    a_spans: &SpanTable,
    b: &[Arc<Page>],
    b_spans: &SpanTable,
) -> Option<usize> {
    let source = |table: &SpanTable, item: &fastex_display::Item| {
        item.span.and_then(|id| table.get(id)).map(|s| (table.path(s.file).map(|p| p.to_path_buf()), s.line, s.column))
    };
    let same_page = |p: &Page, q: &Page| {
        let unspanned = |page: &Page| {
            let mut page = page.clone();
            let in_groups = page.groups.iter_mut().flat_map(|group| &mut group.items);
            page.items.iter_mut().chain(in_groups).for_each(|item| item.span = None);
            page
        };
        let sources = |page: &Page, spans| {
            let in_groups = page.groups.iter().flat_map(|group| &group.items);
            page.items.iter().chain(in_groups).map(|item| source(spans, item)).collect::<Vec<_>>()
        };
        unspanned(p) == unspanned(q) && sources(p, a_spans) == sources(q, b_spans)
    };
    (0..a.len().max(b.len())).find(|&i| match (a.get(i), b.get(i)) {
        (Some(p), Some(q)) => !same_page(p, q),
        _ => true,
    })
}

/// How many of `segments` have as many commands as all of `run`.
fn segments_with_steps(segments: &[Segment], run: &[Segment]) -> Option<usize> {
    let mut left: u64 = run.iter().map(|s| s.effect.steps).sum();
    let mut count = 0;
    while left > 0 {
        left = left.checked_sub(segments.get(count)?.effect.steps)?;
        count += 1;
    }
    Some(count)
}

fn spliced_dvi_len(rec: &Recorded, d: &DviOutput, old: &OutputLengths, new: &OutputLengths) -> usize {
    let file = &rec.out.written[d.written].data;
    padded_dvi_len(file.len() - trailer_len(file) - old.dvi + new.dvi)
}

fn patch_four(bytes: &mut [u8], at: usize, f: impl FnOnce(i32) -> i32) {
    let field: &mut [u8; 4] = (&mut bytes[at..at + 4]).try_into().unwrap();
    *field = f(i32::from_be_bytes(*field)).to_be_bytes();
}

pub(crate) fn write_digits(printed: &mut [u8], value: usize) {
    if printed.is_empty() {
        return;
    }
    let digits = value.to_string();
    let mut digits = digits.bytes();
    for b in printed.iter_mut().filter(|b| b.is_ascii_digit()) {
        *b = digits.next().expect("the new number has as many digits as the old");
    }
    assert!(digits.next().is_none(), "the new number has as many digits as the old");
}

fn rebase(m: &OutputLengths, old: &OutputLengths, new: &OutputLengths, written: &[WrittenFile]) -> OutputLengths {
    let shift = |x: usize, from: usize, to: usize| x - from + to;
    let streams = m
        .streams
        .iter()
        .enumerate()
        .map(|(j, s)| match (s, &old.streams[j], &new.streams[j]) {
            (Some(s), Some(from), Some(to)) if !written[old.written..m.written].iter().any(|w| w.stream == Some(j)) => {
                Some(OpenStream { name: s.name.clone(), len: shift(s.len, from.len, to.len) })
            }
            (s, ..) => s.clone(),
        })
        .collect();
    let delta = new.dvi as i64 - old.dvi as i64;
    OutputLengths {
        term: shift(m.term, old.term, new.term),
        log: shift(m.log, old.log, new.log),
        printed_lines: shift(m.printed_lines, old.printed_lines, new.printed_lines),
        pages: shift(m.pages, old.pages, new.pages),
        pdf_objects: shift(m.pdf_objects, old.pdf_objects, new.pdf_objects),
        page_errors: shift(m.page_errors, old.page_errors, new.page_errors),
        page_marks: shift(m.page_marks, old.page_marks, new.page_marks),
        unsupported: shift(m.unsupported, old.unsupported, new.unsupported),
        written: shift(m.written, old.written, new.written),
        streams,
        dvi: (m.dvi as i64 + delta) as usize,
        last_bop: if m.last_bop == old.last_bop { new.last_bop } else { (m.last_bop as i64 + delta) as i32 },
        reads: shift(m.reads, old.reads, new.reads),
        provenance: m.provenance.rebased(&old.provenance, &new.provenance),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::FileSystem;

    #[test]
    fn a_held_up_run_does_not_count_what_its_thread_does_in_the_meantime() {
        let engine = Engine::new(FileSystem::new(std::env::temp_dir()));
        let mut cost = MarkingCost::starting(&engine);
        cost.hold_up();
        let held_up = thread_time();
        let other_work = Duration::from_millis(50);
        while thread_time() - held_up < other_work {}
        cost.go_on();
        cost.measured_at = thread_time();
        assert!(cost.run() < other_work, "{:?}", cost.run());
    }
}
