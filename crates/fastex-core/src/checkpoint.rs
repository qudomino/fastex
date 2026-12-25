use crate::align::Alignments;
use crate::arith::{Arith, Randoms};
use crate::cmd::Cmd;
use crate::display::{DisplayMark, DisplayOutput};
use crate::dvi::DviWriter;
use crate::engine::{Engine, History, Interaction, MAX_IN_OPEN, ReadFile, ScannerStatus, Unsupported};
use crate::expand::CondEntry;
use crate::files::DateTime;
use crate::font::Font;
use crate::group::SaveStack;
use crate::hash::H128;
use crate::incremental::PrintedNumber;
use crate::input::{AnchorError, FileName, FileQuestion, FileSystem, InputLevel, LookupsAside, Source};
use crate::math::MathState;
use crate::nest::NestSnapshot;
use crate::node::{BoxNode, Node, list_hash};
use crate::page::{EMPTY, PageBuilder};
use crate::pdfstr::LastMatch;
use crate::print::{MAX_ERROR_LINE, PrintedLine, Selector};
use crate::segments::{Segments, Uses};
use crate::spans::{SpansAside, SpansMark};
use crate::state::{Checkpoint, Glue, Left, Level, RecordAside};
use crate::text::{EditedBefore, Place, Text};
use crate::token::{CsId, TokList, Token, token_bytes};
use crate::tounicode::GlyphUnicodeMap;
use crate::trie::HyphCheckpoint;
use std::ops::Range;
use std::rc::Rc;
use xxhash_rust::xxh3::Xxh3;

#[derive(Default)]
pub struct Lineage {
    next: u64,
    abandoned: Vec<Range<u64>>,
}

impl Lineage {
    fn issue(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn is_abandoned(&self, serial: u64) -> bool {
        self.abandoned.iter().any(|r| r.contains(&serial))
    }

    fn abandon_after(&mut self, serial: u64) {
        if serial < self.next {
            self.abandoned.push(serial + 1..self.next + 1);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RestoreError {
    Abandoned,
    Anchor(AnchorError),
    FilesOpen,
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestoreError::Abandoned => {
                write!(
                    f,
                    "this checkpoint was taken after one that has since been restored, so its future was discarded"
                )
            }
            RestoreError::Anchor(e) => e.fmt(f),
            RestoreError::FilesOpen => write!(
                f,
                "this checkpoint has input files open or files written, so it cannot move to another file system; \
                 take it before the job starts"
            ),
        }
    }
}

impl From<AnchorError> for RestoreError {
    fn from(e: AnchorError) -> Self {
        RestoreError::Anchor(e)
    }
}

pub(crate) struct Grouping {
    pub(crate) save: SaveStack,
    pub(crate) cur_level: Level,
    pub(crate) cur_group: u32,
    pub(crate) cur_boundary: usize,
    pub(crate) grp_stack: [usize; MAX_IN_OPEN + 1],
    pub(crate) if_stack: [usize; MAX_IN_OPEN + 1],
}

pub(crate) struct Conditions {
    pub(crate) cond_stack: Vec<CondEntry>,
    pub(crate) cur_if: u8,
    pub(crate) if_limit: u8,
    pub(crate) if_line: i32,
    pub(crate) skip_line: i32,
}

pub(crate) struct Input {
    pub(crate) cur: InputLevel,
    pub(crate) input_stack: Vec<InputLevel>,
    pub(crate) param_stack: Vec<Rc<[Token]>>,
    pub(crate) in_open: usize,
    pub(crate) open_parens: usize,
    pub(crate) line: i32,
    pub(crate) line_file: Option<u32>,
    pub(crate) force_eof: bool,
    pub(crate) align_state: i32,
    pub(crate) scanner_status: ScannerStatus,
    pub(crate) warning_index: Option<CsId>,
}

pub(crate) struct Scanner {
    pub(crate) cur_cmd: Cmd,
    pub(crate) cur_chr: u32,
    pub(crate) cur_cs: Option<CsId>,
    pub(crate) cur_tok: Token,
    pub(crate) cur_val: i32,
    pub(crate) cur_val_level: u32,
    pub(crate) cur_glue: Glue,
    pub(crate) cur_toks: Option<TokList>,
    pub(crate) radix: i32,
    pub(crate) cur_order: u8,
    pub(crate) ar: (bool, i32),
    pub(crate) mag_set: i32,
    pub(crate) expand_depth: usize,
    pub(crate) long_state: Cmd,
    pub(crate) is_in_csname: bool,
    pub(crate) name_in_progress: bool,
    pub(crate) after_token: Option<Token>,
    pub(crate) par_loc: CsId,
    pub(crate) write_loc: CsId,
    pub(crate) shown_mode: i32,
}

pub(crate) struct Diagnostics {
    pub(crate) interaction: Interaction,
    pub(crate) history: History,
    pub(crate) error_count: i32,
    pub(crate) help_lines: Vec<&'static str>,
    pub(crate) use_err_help: bool,
    pub(crate) deletions_allowed: bool,
    pub(crate) diag_old_selector: Selector,
    pub(crate) long_help_seen: bool,
    pub(crate) unsupported: usize,
}

struct Printer {
    selector: Selector,
    term_len: usize,
    log_len: usize,
    printed_lines: usize,
    term_offset: usize,
    file_offset: usize,
    tally: usize,
    trick_buf: [u32; MAX_ERROR_LINE],
    trick_count: usize,
    first_count: usize,
    string: Vec<u32>,
    printable: [bool; 256],
}

struct OpenWrite {
    name: String,
    generation: u64,
    len: usize,
}

struct Files {
    log_opened: bool,
    job_name: Option<String>,
    log_name: Option<String>,
    first_line: String,
    read_files: Vec<Option<ReadFile>>,
    writes: Vec<Option<OpenWrite>>,
    write_generations: [u64; 16],
    written: usize,
    written_overlays: usize,
    reads: usize,
}

/// The material that waits to be shipped, or to be put back on the page.
pub(crate) struct Unshipped {
    page: Vec<Node>,
    contributions: Vec<Node>,
    page_discards: Vec<Node>,
    split_discards: Vec<Node>,
}

impl Unshipped {
    pub fn lists(&self) -> impl Iterator<Item = &[Node]> {
        [&self.page, &self.contributions, &self.page_discards, &self.split_discards].into_iter().map(Vec::as_slice)
    }
}

struct ListsSnapshot {
    nest: NestSnapshot,
    cancel_boundary: bool,
    adjust: Option<Vec<Node>>,
    pre_adjust: Option<Vec<Node>>,
    pack_begin_line: i32,
    pack_begin_file: Option<u32>,
    font_in_short_display: u32,
    reswitch: bool,
    main_loop_flags: [bool; 4],
    auto_kern_tail: bool,
    set_box_forbidden: bool,
    just_box: Option<Rc<BoxNode>>,
    lr_save: Vec<u8>,
    align: Alignments,
}

struct Page {
    /// Without its list, which is in [`Unshipped`].
    builder: PageBuilder,
    cur_mark: [Option<TokList>; 5],
    dead_cycles: i32,
    insert_penalties: i32,
    page_so_far: [i32; 8],
    output_active: bool,
    last_badness: i32,
    last_penalty: i32,
    last_kern: i32,
    last_glue: Option<Glue>,
    last_node_type: i32,
}

struct Shipping {
    dvi: DviWriter,
    dvi_len: usize,
    dvi_file: Option<Rc<[u8]>>,
    dvi_size_printed: Option<PrintedNumber>,
    display: Option<DisplayMark>,
}

struct Pdf {
    glyph_unicode: GlyphUnicodeMap,
    last_match: LastMatch,
    backend: Box<crate::pdfmode::PdfState>,
}

struct Random {
    seed: i32,
    randoms: Randoms,
}

struct OpenFiles {
    cur: InputLevel,
    input_stack: Vec<InputLevel>,
    read_files: Vec<Option<ReadFile>>,
}

/// What [`Engine::depart`] set aside.
pub(crate) struct Away {
    here: EngineCheckpoint,
    there: Checkpoint,
    left: Left,
    fonts: Vec<Font>,
    paused: bool,
    term: Vec<u8>,
    log: Vec<u8>,
    printed_lines: Vec<PrintedLine>,
    writes: Vec<Option<Vec<u8>>>,
    write_names: Vec<Option<String>>,
    write_generations: [u64; 16],
    written: Vec<(String, Rc<[u8]>)>,
    written_streams: Vec<(usize, usize, u64)>,
    unsupported: Vec<Unsupported>,
    dvi: DviWriter,
    display: Option<Box<DisplayOutput>>,
    pdf: Box<crate::pdfmode::PdfState>,
    spans: SpansAside,
    prov: crate::provenance::Provenance,
    looked_up: LookupsAside,
    read_files: Vec<Option<ReadFile>>,
    segment: SegmentAside,
}

/// The record of the segment in progress, while the engine does what is no part of the run.
pub(crate) struct SegmentAside {
    segments: Box<Segments>,
    record: RecordAside,
    questions: Option<Vec<FileQuestion>>,
}

pub struct EngineCheckpoint {
    serial: u64,
    st: Checkpoint,
    hyphenation: HyphCheckpoint,
    grouping: Grouping,
    conditions: Conditions,
    input: Input,
    scanner: Scanner,
    diagnostics: Diagnostics,
    printer: Printer,
    files: Files,
    lists: ListsSnapshot,
    pub(crate) unshipped: Rc<Unshipped>,
    page: Page,
    shipping: Shipping,
    random: Random,
    pdf: Pdf,
    steps: u64,
    macro_calls: u64,
    line_numbers_read: u64,
    font_order_uses: u64,
    in_paragraph: bool,
    paragraph_pause_spacing: u32,
    paragraph_ends_seen: u64,
    start_time: std::time::Instant,
    math: MathState,
    spans: SpansMark,
    prov: crate::provenance::ProvenanceMark,
}

impl EngineCheckpoint {
    pub fn journal_len(&self) -> usize {
        self.st.journal_len()
    }

    /// The number of this checkpoint, which no other of the engine's ever has.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    pub fn steps(&self) -> u64 {
        self.steps
    }

    pub fn input_levels(&self) -> impl Iterator<Item = &InputLevel> {
        self.input.input_stack.iter().chain(std::iter::once(&self.input.cur))
    }

    /// Whether anything was on the current page or on one shipped out.
    pub fn typeset_anything(&self) -> bool {
        self.page.builder.contents != EMPTY || self.shipping.dvi.total_pages + self.pdf.backend.total_pages > 0
    }

    pub fn group_level(&self) -> Level {
        self.grouping.cur_level
    }

    /// The name of the file whose text is read next, below any token lists.
    pub fn file_read_next(&self) -> Option<&str> {
        let levels: Vec<&InputLevel> = self.input_levels().collect();
        levels.into_iter().rev().find_map(|l| match l {
            InputLevel::File(f) => Some(match &f.name {
                FileName::File(name) => Some(&**name),
                _ => None,
            }),
            _ => None,
        })?
    }

    pub fn term_len(&self) -> usize {
        self.printer.term_len
    }

    pub fn log_len(&self) -> usize {
        self.printer.log_len
    }

    pub fn spans(&self) -> &SpansMark {
        &self.spans
    }

    pub fn provenance(&self) -> &crate::provenance::ProvenanceMark {
        &self.prov
    }

    pub fn reads(&self) -> usize {
        self.files.reads
    }

    pub fn read_files(&self) -> impl Iterator<Item = &ReadFile> {
        self.files.read_files.iter().flatten()
    }
}

impl Engine {
    pub fn checkpoint(&mut self) -> EngineCheckpoint {
        let (grouping, conditions, input) =
            (self.grouping_snapshot(), self.conditions_snapshot(), self.input_snapshot());
        let (scanner, diagnostics, lists) =
            (self.scanner_snapshot(), self.diagnostics_snapshot(), self.lists_snapshot());
        let Engine {
            cs: _,
            st,
            out,
            prim_names: _,
            prim_lookup: _,
            cur_cmd: _,
            cur_chr: _,
            cur_cs: _,
            cur_tok: _,
            cur: _,
            input_stack: _,
            param_stack: _,
            in_open: _,
            open_parens: _,
            line: _,
            line_file: _,
            force_eof: _,
            align_state: _,
            scanner_status: _,
            warning_index: _,
            def_buf: _,
            arg_buf: _,
            name_buf: _,
            lig_buf: _,
            fs,
            interaction: _,
            history: _,
            error_count: _,
            help_lines: _,
            use_err_help: _,
            deletions_allowed: _,
            diag_old_selector: _,
            log_opened,
            job_name,
            log_name,
            fonts: _,
            cur_mark,
            save: _,
            cur_level: _,
            cur_group: _,
            cur_boundary: _,
            grp_stack: _,
            if_stack: _,
            cond_stack: _,
            cur_if: _,
            if_limit: _,
            if_line: _,
            skip_line: _,
            cur_val: _,
            cur_val_level: _,
            cur_glue: _,
            cur_toks: _,
            radix: _,
            cur_order: _,
            ar: _,
            mag_set: _,
            expand_depth: _,
            long_state: _,
            is_in_csname: _,
            name_in_progress: _,
            after_token: _,
            long_help_seen: _,
            hold_buf: _,
            par_loc: _,
            write_loc: _,
            read_files,
            first_line,
            ini: _,
            etex_ex: _,
            start_time,
            random_seed,
            mode: _,
            shown_mode: _,
            prev_depth: _,
            space_factor: _,
            prev_graf: _,
            dead_cycles,
            insert_penalties,
            page_so_far,
            output_active,
            last_badness,
            last_penalty,
            last_kern,
            last_glue,
            last_node_type,
            hyphenation,
            date: _,
            start_date: _,
            write_names,
            written,
            write_generations,
            written_streams: _,
            randoms,
            cur_list,
            node_prefix: _,
            lists: list_state,
            page,
            dvi,
            dvi_file,
            dvi_size_printed,
            display,
            math,
            glyph_unicode,
            last_match,
            pdf,
            interrupt: _,
            reprieve: _,
            pause_request: _,
            steps,
            macro_calls,
            line_numbers_read,
            font_order_uses,
            input_line_numbers_scanned: _,
            pause_at_step: _,
            pause_at_paragraph_ends: _,
            places_to_visit: _,
            keeps_places: _,
            paragraph_pause_spacing,
            min_paragraph_pause_spacing: _,
            max_paragraph_pause_spacing: _,
            paragraph_ends_seen,
            in_paragraph,
            segments: _,
            takes_over_segments: _,
            checks_differences: _,
            paused: _,
            held_up: _,
            lineage,
            spans,
            prov,
            unsupported: _,
            trial: _,
        } = self;
        let writes = out
            .writes
            .iter()
            .zip(write_names.iter())
            .enumerate()
            .map(|(j, (w, name))| match (w, name) {
                (Some(buf), Some(name)) => {
                    Some(OpenWrite { name: name.clone(), generation: write_generations[j], len: buf.len() })
                }
                _ => None,
            })
            .collect();
        let unshipped = Unshipped {
            page: std::mem::take(&mut page.list),
            contributions: cur_list.clone(),
            page_discards: list_state.page_discards.clone(),
            split_discards: list_state.split_discards.clone(),
        };
        let builder = page.clone();
        page.list = unshipped.page.clone();
        let bytes = std::mem::take(&mut dvi.bytes);
        let dvi_snapshot = dvi.clone();
        dvi.bytes = bytes;
        EngineCheckpoint {
            serial: lineage.issue(),
            st: st.checkpoint(),
            hyphenation: hyphenation.checkpoint(),
            grouping,
            conditions,
            input,
            scanner,
            diagnostics,
            printer: Printer {
                selector: out.selector,
                term_len: out.term.len(),
                log_len: out.log.len(),
                printed_lines: out.printed_lines.len(),
                term_offset: out.term_offset,
                file_offset: out.file_offset,
                tally: out.tally,
                trick_buf: out.trick_buf,
                trick_count: out.trick_count,
                first_count: out.first_count,
                string: out.string.clone(),
                printable: out.printable,
            },
            files: Files {
                log_opened: *log_opened,
                job_name: job_name.clone(),
                log_name: log_name.clone(),
                first_line: first_line.clone(),
                read_files: read_files.clone(),
                writes,
                write_generations: *write_generations,
                written: written.len(),
                written_overlays: fs.written_overlay_mark(),
                reads: fs.reads_mark(),
            },
            lists,
            unshipped: Rc::new(unshipped),
            page: Page {
                builder,
                cur_mark: cur_mark.clone(),
                dead_cycles: *dead_cycles,
                insert_penalties: *insert_penalties,
                page_so_far: *page_so_far,
                output_active: *output_active,
                last_badness: *last_badness,
                last_penalty: *last_penalty,
                last_kern: *last_kern,
                last_glue: *last_glue,
                last_node_type: *last_node_type,
            },
            shipping: Shipping {
                dvi_len: dvi.bytes.len(),
                dvi: dvi_snapshot,
                dvi_file: dvi_file.clone(),
                dvi_size_printed: dvi_size_printed.clone(),
                display: display.as_deref_mut().map(|d| d.mark()),
            },
            random: Random { seed: *random_seed, randoms: randoms.clone() },
            pdf: Pdf { glyph_unicode: glyph_unicode.clone(), last_match: last_match.clone(), backend: pdf.clone() },
            steps: *steps,
            macro_calls: *macro_calls,
            line_numbers_read: *line_numbers_read,
            font_order_uses: *font_order_uses,
            in_paragraph: *in_paragraph,
            paragraph_pause_spacing: *paragraph_pause_spacing,
            paragraph_ends_seen: *paragraph_ends_seen,
            start_time: *start_time,
            math: math.clone(),
            spans: spans.mark(),
            prov: prov.mark(),
        }
    }

    pub(crate) fn grouping_snapshot(&self) -> Grouping {
        Grouping {
            save: self.save.clone(),
            cur_level: self.cur_level,
            cur_group: self.cur_group,
            cur_boundary: self.cur_boundary,
            grp_stack: self.grp_stack,
            if_stack: self.if_stack,
        }
    }

    pub(crate) fn conditions_snapshot(&self) -> Conditions {
        Conditions {
            cond_stack: self.cond_stack.clone(),
            cur_if: self.cur_if,
            if_limit: self.if_limit,
            if_line: self.if_line,
            skip_line: self.skip_line,
        }
    }

    pub(crate) fn input_snapshot(&self) -> Input {
        Input {
            cur: self.cur.clone(),
            input_stack: self.input_stack.clone(),
            param_stack: self.param_stack.clone(),
            in_open: self.in_open,
            open_parens: self.open_parens,
            line: self.line,
            line_file: self.line_file,
            force_eof: self.force_eof,
            align_state: self.align_state,
            scanner_status: self.scanner_status,
            warning_index: self.warning_index,
        }
    }

    pub(crate) fn scanner_snapshot(&self) -> Scanner {
        Scanner {
            cur_cmd: self.cur_cmd,
            cur_chr: self.cur_chr,
            cur_cs: self.cur_cs,
            cur_tok: self.cur_tok,
            cur_val: self.cur_val,
            cur_val_level: self.cur_val_level,
            cur_glue: self.cur_glue,
            cur_toks: self.cur_toks.clone(),
            radix: self.radix,
            cur_order: self.cur_order,
            ar: (self.ar.error, self.ar.remainder),
            mag_set: self.mag_set,
            expand_depth: self.expand_depth,
            long_state: self.long_state,
            is_in_csname: self.is_in_csname,
            name_in_progress: self.name_in_progress,
            after_token: self.after_token,
            par_loc: self.par_loc,
            write_loc: self.write_loc,
            shown_mode: self.shown_mode,
        }
    }

    pub(crate) fn diagnostics_snapshot(&self) -> Diagnostics {
        Diagnostics {
            interaction: self.interaction,
            history: self.history,
            error_count: self.error_count,
            help_lines: self.help_lines.clone(),
            use_err_help: self.use_err_help,
            deletions_allowed: self.deletions_allowed,
            diag_old_selector: self.diag_old_selector,
            long_help_seen: self.long_help_seen,
            unsupported: self.unsupported.len(),
        }
    }

    fn lists_snapshot(&self) -> ListsSnapshot {
        ListsSnapshot {
            nest: self.nest_snapshot(),
            cancel_boundary: self.lists.cancel_boundary,
            adjust: self.lists.adjust.clone(),
            pre_adjust: self.lists.pre_adjust.clone(),
            pack_begin_line: self.lists.pack_begin_line,
            pack_begin_file: self.lists.pack_begin_file,
            font_in_short_display: self.lists.font_in_short_display,
            reswitch: self.lists.reswitch,
            main_loop_flags: self.lists.main_loop_flags,
            auto_kern_tail: self.lists.auto_kern_tail,
            set_box_forbidden: self.lists.set_box_forbidden,
            just_box: self.lists.just_box.clone(),
            lr_save: self.lists.lr_save.clone(),
            align: self.lists.align.clone(),
        }
    }

    /// See [`State::start_with_hash_of`].
    pub fn start_with_hash_of(&mut self, cp: &EngineCheckpoint) {
        self.st.start_with_hash_of(&cp.st);
    }

    pub fn restore(&mut self, cp: &EngineCheckpoint) -> Result<(), RestoreError> {
        if self.lineage.is_abandoned(cp.serial) {
            return Err(RestoreError::Abandoned);
        }
        let open = self.open_files_now(cp)?;
        self.lineage.abandon_after(cp.serial);
        let lineage = &self.lineage;
        self.places_to_visit.retain(|place| !lineage.is_abandoned(place.serial));

        self.st.restore(&cp.st);
        self.sync_fonts_with_state();
        self.hyphenation.restore(&cp.hyphenation);
        self.put_back(cp, open.cur, open.input_stack);
        self.restore_files(&cp.files, open.read_files);

        let sh = &cp.shipping;
        let mut bytes = std::mem::take(&mut self.dvi.bytes);
        assert!(bytes.len() >= sh.dvi_len, "the DVI bytes written before a restorable checkpoint are never removed");
        bytes.truncate(sh.dvi_len);
        self.dvi = sh.dvi.clone();
        self.dvi.bytes = bytes;
        self.dvi_file = sh.dvi_file.clone();
        self.dvi_size_printed = sh.dvi_size_printed.clone();
        if let (Some(d), Some(m)) = (self.display.as_deref_mut(), &sh.display) {
            d.rollback(m);
        }
        self.pdf.restore_from(&cp.pdf.backend, self.st.font_count());
        self.spans.truncate(&cp.spans);
        self.prov.truncate(&cp.prov);
        self.paused = false;
        if self.segments.recording {
            self.restart_segment();
        }
        Ok(())
    }

    /// The input files open at `cp`, with the latest version of each text.
    fn open_files_now(&self, cp: &EngineCheckpoint) -> Result<OpenFiles, RestoreError> {
        let mut cur = cp.input.cur.clone();
        let mut input_stack = cp.input.input_stack.clone();
        for level in input_stack.iter_mut().chain(std::iter::once(&mut cur)) {
            if let InputLevel::File(f) = level
                && let Source::Text(place) = &mut f.source
            {
                let FileName::File(name) = &f.name else { unreachable!("only files have a text") };
                *place = place_before_edits(name, place)?;
                self.fs.check_unreplaced(name, place.text())?;
            }
        }
        let mut read_files = cp.files.read_files.clone();
        for r in read_files.iter_mut().flatten() {
            r.place = place_before_edits(&r.path, &r.place)?;
            self.fs.check_unreplaced(&r.path, r.place.text())?;
        }
        Ok(OpenFiles { cur, input_stack, read_files })
    }

    /// Puts back what `cp` holds a copy of.
    fn put_back(&mut self, cp: &EngineCheckpoint, cur: InputLevel, input_stack: Vec<InputLevel>) {
        self.restore_grouping(&cp.grouping);
        self.restore_conditions(&cp.conditions);
        self.restore_input(&cp.input, cur, input_stack);
        self.restore_scanner(&cp.scanner);
        self.restore_diagnostics(&cp.diagnostics);
        self.unsupported.truncate(cp.diagnostics.unsupported);

        let p = &cp.printer;
        self.out.selector = p.selector;
        self.out.term.truncate(p.term_len);
        self.out.log.truncate(p.log_len);
        self.out.printed_lines.truncate(p.printed_lines);
        self.out.term_offset = p.term_offset;
        self.out.file_offset = p.file_offset;
        self.out.tally = p.tally;
        self.out.trick_buf = p.trick_buf;
        self.out.trick_count = p.trick_count;
        self.out.first_count = p.first_count;
        self.out.string = p.string.clone();
        self.out.printable = p.printable;

        self.restore_lists(&cp.lists);

        let pg = &cp.page;
        self.page = PageBuilder { list: cp.unshipped.page.clone(), ..pg.builder.clone() };
        self.lists.page_discards = cp.unshipped.page_discards.clone();
        self.lists.split_discards = cp.unshipped.split_discards.clone();
        self.cur_mark = pg.cur_mark.clone();
        self.dead_cycles = pg.dead_cycles;
        self.insert_penalties = pg.insert_penalties;
        self.page_so_far = pg.page_so_far;
        self.output_active = pg.output_active;
        self.last_badness = pg.last_badness;
        self.last_penalty = pg.last_penalty;
        self.last_kern = pg.last_kern;
        self.last_glue = pg.last_glue;
        self.last_node_type = pg.last_node_type;

        self.random_seed = cp.random.seed;
        self.randoms = cp.random.randoms.clone();
        self.glyph_unicode = cp.pdf.glyph_unicode.clone();
        self.last_match = cp.pdf.last_match.clone();
        self.steps = cp.steps;
        self.macro_calls = cp.macro_calls;
        self.line_numbers_read = cp.line_numbers_read;
        self.font_order_uses = cp.font_order_uses;
        self.in_paragraph = cp.in_paragraph;
        self.paragraph_pause_spacing = cp.paragraph_pause_spacing;
        self.paragraph_ends_seen = cp.paragraph_ends_seen;
        self.start_time = cp.start_time;
        self.math = cp.math.clone();
    }

    /// Does `f`, which must leave the state as it finds it, without recording what it
    /// reads as read by the run.
    pub fn apart_from_run<T>(&mut self, f: impl FnOnce(&mut Engine) -> T) -> T {
        let segment = self.set_segment_aside();
        let result = f(self);
        self.take_segment_back(segment);
        result
    }

    fn set_segment_aside(&mut self) -> SegmentAside {
        SegmentAside {
            segments: std::mem::take(&mut self.segments),
            record: self.st.set_record_aside(),
            questions: self.fs.set_questions_aside(),
        }
    }

    fn take_segment_back(&mut self, aside: SegmentAside) {
        self.segments = aside.segments;
        self.fs.take_questions_back(aside.questions);
        self.st.take_record_back(aside.record);
    }

    /// Takes the state to that of `cp`, keeping what [`Engine::come_back`] needs to
    /// return from there: the values eqtb had here, and everything produced so far,
    /// which is set aside whole. Unlike a restore, this abandons no checkpoint. The
    /// hyphenation tables stay as they are here.
    pub(crate) fn depart(&mut self, cp: &EngineCheckpoint) -> Result<Away, RestoreError> {
        if self.lineage.is_abandoned(cp.serial) {
            return Err(RestoreError::Abandoned);
        }
        let open = self.open_files_now(cp)?;
        let segment = self.set_segment_aside();
        let here = self.checkpoint();
        let paused = self.paused;
        let left = self.st.leave(&cp.st);
        let fonts = self.fonts.split_off(self.st.font_count());
        let writes = cp.files.writes.iter().map(|w| w.as_ref().map(|_| Vec::new())).collect();
        let write_names = cp.files.writes.iter().map(|w| w.as_ref().map(|w| w.name.clone())).collect();
        let away = Away {
            there: cp.st,
            left,
            fonts,
            paused,
            term: std::mem::take(&mut self.out.term),
            log: std::mem::take(&mut self.out.log),
            printed_lines: std::mem::take(&mut self.out.printed_lines),
            writes: std::mem::replace(&mut self.out.writes, writes),
            write_names: std::mem::replace(&mut self.write_names, write_names),
            write_generations: self.write_generations,
            written: std::mem::take(&mut self.written),
            written_streams: std::mem::take(&mut self.written_streams),
            unsupported: std::mem::take(&mut self.unsupported),
            dvi: std::mem::replace(&mut self.dvi, cp.shipping.dvi.clone()),
            display: self.display.take(),
            pdf: std::mem::replace(&mut self.pdf, cp.pdf.backend.clone()),
            spans: self.spans.set_aside(),
            prov: std::mem::take(&mut *self.prov),
            looked_up: self.fs.set_aside_lookups(),
            read_files: std::mem::replace(&mut self.read_files, open.read_files),
            here,
            segment,
        };
        self.log_opened = cp.files.log_opened;
        self.job_name = cp.files.job_name.clone();
        self.log_name = cp.files.log_name.clone();
        self.first_line = cp.files.first_line.clone();
        self.put_back(cp, open.cur, open.input_stack);
        self.paused = false;
        Ok(away)
    }

    /// Returns to where [`Engine::depart`] left from, forgetting all that happened since.
    pub(crate) fn come_back(&mut self, away: Away) {
        let here = away.here;
        self.st.restore(&away.there);
        self.fonts.truncate(self.st.font_count());
        self.st.come_back(away.left);
        self.fonts.extend(away.fonts);
        self.hyphenation.restore(&here.hyphenation);
        self.put_back(&here, here.input.cur.clone(), here.input.input_stack.clone());
        self.out.term = away.term;
        self.out.log = away.log;
        self.out.printed_lines = away.printed_lines;
        self.out.writes = away.writes;
        self.write_names = away.write_names;
        self.write_generations = away.write_generations;
        self.written = away.written;
        self.written_streams = away.written_streams;
        self.unsupported = away.unsupported;
        self.dvi = away.dvi;
        self.dvi_file = here.shipping.dvi_file;
        self.dvi_size_printed = here.shipping.dvi_size_printed;
        self.display = away.display;
        self.pdf = away.pdf;
        self.spans.take_back(away.spans, &here.spans);
        *self.prov = away.prov;
        self.fs.take_back_lookups(away.looked_up);
        self.read_files = away.read_files;
        self.log_opened = here.files.log_opened;
        self.job_name = here.files.job_name;
        self.log_name = here.files.log_name;
        self.first_line = here.files.first_line;
        self.paused = away.paused;
        self.take_segment_back(away.segment);
    }

    pub(crate) fn restore_grouping(&mut self, g: &Grouping) {
        self.save = g.save.clone();
        self.cur_level = g.cur_level;
        self.cur_group = g.cur_group;
        self.cur_boundary = g.cur_boundary;
        self.grp_stack = g.grp_stack;
        self.if_stack = g.if_stack;
    }

    pub(crate) fn restore_conditions(&mut self, c: &Conditions) {
        self.cond_stack = c.cond_stack.clone();
        self.cur_if = c.cur_if;
        self.if_limit = c.if_limit;
        self.if_line = c.if_line;
        self.skip_line = c.skip_line;
    }

    pub(crate) fn restore_input(&mut self, i: &Input, cur: InputLevel, input_stack: Vec<InputLevel>) {
        self.cur = cur;
        self.input_stack = input_stack;
        self.param_stack = i.param_stack.clone();
        self.in_open = i.in_open;
        self.open_parens = i.open_parens;
        self.line = i.line;
        self.line_file = i.line_file;
        self.force_eof = i.force_eof;
        self.align_state = i.align_state;
        self.scanner_status = i.scanner_status;
        self.warning_index = i.warning_index;
    }

    pub(crate) fn restore_scanner(&mut self, s: &Scanner) {
        self.cur_cmd = s.cur_cmd;
        self.cur_chr = s.cur_chr;
        self.cur_cs = s.cur_cs;
        self.cur_tok = s.cur_tok;
        self.cur_val = s.cur_val;
        self.cur_val_level = s.cur_val_level;
        self.cur_glue = s.cur_glue;
        self.cur_toks = s.cur_toks.clone();
        self.radix = s.radix;
        self.cur_order = s.cur_order;
        self.ar = Arith { error: s.ar.0, remainder: s.ar.1 };
        self.mag_set = s.mag_set;
        self.expand_depth = s.expand_depth;
        self.long_state = s.long_state;
        self.is_in_csname = s.is_in_csname;
        self.name_in_progress = s.name_in_progress;
        self.after_token = s.after_token;
        self.par_loc = s.par_loc;
        self.write_loc = s.write_loc;
        self.shown_mode = s.shown_mode;
    }

    pub(crate) fn restore_diagnostics(&mut self, d: &Diagnostics) {
        self.interaction = d.interaction;
        self.history = d.history;
        self.error_count = d.error_count;
        self.help_lines = d.help_lines.clone();
        self.use_err_help = d.use_err_help;
        self.deletions_allowed = d.deletions_allowed;
        self.diag_old_selector = d.diag_old_selector;
        self.long_help_seen = d.long_help_seen;
    }

    pub fn restart_with(&mut self, start: &EngineCheckpoint, fs: FileSystem) -> Result<(), RestoreError> {
        let reads_text =
            start.input_levels().any(|l| matches!(l, InputLevel::File(f) if !matches!(f.source, Source::None)));
        let opened = start.files.read_files.iter().any(Option::is_some) || start.files.written_overlays > 0;
        if reads_text || opened {
            return Err(RestoreError::FilesOpen);
        }
        self.restore(start)?;
        self.forget_stretched_fonts_not_made();
        self.fs = fs;
        Ok(())
    }

    fn restore_files(&mut self, f: &Files, read_files: Vec<Option<ReadFile>>) {
        self.log_opened = f.log_opened;
        self.job_name = f.job_name.clone();
        self.log_name = f.log_name.clone();
        self.first_line = f.first_line.clone();
        self.read_files = read_files;
        for (j, w) in f.writes.iter().enumerate() {
            let Some(w) = w else {
                self.out.writes[j] = None;
                self.write_names[j] = None;
                continue;
            };
            let same_stream_still_open = self.write_generations[j] == w.generation && self.out.writes[j].is_some();
            let buf = if same_stream_still_open {
                let mut buf = self.out.writes[j].take().unwrap();
                buf.truncate(w.len);
                buf
            } else {
                let closed = self
                    .written_streams
                    .iter()
                    .rev()
                    .find(|&&(_, s, g)| s == j && g == w.generation)
                    .map(|&(k, ..)| k)
                    .expect("a stream open at the checkpoint and not open now was closed after it, into `written`");
                self.written[closed].1[..w.len].to_vec()
            };
            self.out.writes[j] = Some(buf);
            self.write_names[j] = Some(w.name.clone());
        }
        self.write_generations = f.write_generations;
        self.written.truncate(f.written);
        self.written_streams.retain(|&(k, ..)| k < f.written);
        self.fs.undo_written_overlays(f.written_overlays);
        self.fs.forget_reads_after(f.reads);
    }

    fn restore_lists(&mut self, l: &ListsSnapshot) {
        self.restore_nest(l.nest.clone());
        self.lists.cancel_boundary = l.cancel_boundary;
        self.lists.adjust = l.adjust.clone();
        self.lists.pre_adjust = l.pre_adjust.clone();
        self.lists.pack_begin_line = l.pack_begin_line;
        self.lists.pack_begin_file = l.pack_begin_file;
        self.lists.font_in_short_display = l.font_in_short_display;
        self.lists.reswitch = l.reswitch;
        self.lists.main_loop_flags = l.main_loop_flags;
        self.lists.auto_kern_tail = l.auto_kern_tail;
        self.lists.set_box_forbidden = l.set_box_forbidden;
        self.lists.just_box = l.just_box.clone();
        self.lists.lr_save = l.lr_save.clone();
        self.lists.align = l.align.clone();
    }
}

fn place_before_edits(file: &str, place: &Place) -> Result<Place, AnchorError> {
    place.before_edits().map_err(|EditedBefore { edit_start }| AnchorError::EditBeforePosition {
        file: file.to_string(),
        edit_start,
        position: place.pos(),
    })
}

pub(crate) struct Sink(Xxh3);

impl Sink {
    pub(crate) fn new(component: &str) -> Sink {
        let mut s = Sink(Xxh3::new());
        s.str(component);
        s
    }

    pub(crate) fn u64(&mut self, x: u64) {
        self.0.update(&x.to_le_bytes());
    }

    pub(crate) fn usize(&mut self, x: usize) {
        self.u64(x as u64);
    }

    pub(crate) fn i32(&mut self, x: i32) {
        self.0.update(&x.to_le_bytes());
    }

    pub(crate) fn u32(&mut self, x: u32) {
        self.0.update(&x.to_le_bytes());
    }

    pub(crate) fn bool(&mut self, x: bool) {
        self.0.update(&[x as u8]);
    }

    pub(crate) fn h(&mut self, h: H128) {
        self.u64(h.0);
        self.u64(h.1);
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) {
        self.usize(b.len());
        self.0.update(b);
    }

    pub(crate) fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    pub(crate) fn opt_str(&mut self, s: &Option<String>) {
        self.bool(s.is_some());
        if let Some(s) = s {
            self.str(s);
        }
    }

    pub(crate) fn chars(&mut self, c: &[u32]) {
        self.usize(c.len());
        for &x in c {
            self.u32(x);
        }
    }

    pub(crate) fn tokens(&mut self, t: &[Token]) {
        self.bytes(token_bytes(t));
    }

    pub(crate) fn cs(&mut self, cs: Option<CsId>) {
        self.u64(cs.map_or(u64::MAX, |c| c.0 as u64));
    }

    pub(crate) fn glue(&mut self, g: &Glue) {
        self.u64(g.hash64());
    }

    pub(crate) fn opt_toks(&mut self, t: &Option<TokList>) {
        match t {
            None => self.u64(0),
            Some(t) => {
                self.u64(1);
                self.h(t.hash);
            }
        }
    }

    pub(crate) fn list(&mut self, l: &[Node]) {
        self.usize(l.len());
        self.h(list_hash(l));
    }

    pub(crate) fn finish(self) -> H128 {
        let d = self.0.digest128();
        H128(d as u64, (d >> 64) as u64)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StateHashes {
    pub eqtb: H128,
    pub fonts: H128,
    pub hyphenation: H128,
    pub grouping: H128,
    pub conditions: H128,
    pub input: H128,
    /// Which text each open file, input or `\openin`, has left to read.
    pub positions: H128,
    pub scanner: H128,
    pub diagnostics: H128,
    pub printer: H128,
    pub files: H128,
    /// The texts of the files that the run has written and closed.
    pub written: H128,
    pub nest: H128,
    pub page: H128,
    pub dvi: H128,
    pub display: H128,
    pub random: H128,
    pub pdf: H128,
    pub pdf_objects: H128,
    pub constants: H128,
    pub lines: H128,
    pub lines_in_meanings: H128,
    pub dvi_layout: H128,
}

impl StateHashes {
    pub fn components(&self) -> [(&'static str, H128); 23] {
        [
            ("eqtb", self.eqtb),
            ("fonts", self.fonts),
            ("hyphenation", self.hyphenation),
            ("grouping", self.grouping),
            ("conditions", self.conditions),
            ("input", self.input),
            ("positions", self.positions),
            ("scanner", self.scanner),
            ("diagnostics", self.diagnostics),
            ("printer", self.printer),
            ("files", self.files),
            ("written", self.written),
            ("nest", self.nest),
            ("page", self.page),
            ("dvi", self.dvi),
            ("display", self.display),
            ("random", self.random),
            ("pdf", self.pdf),
            ("pdf_objects", self.pdf_objects),
            ("constants", self.constants),
            ("lines", self.lines),
            ("lines_in_meanings", self.lines_in_meanings),
            ("dvi_layout", self.dvi_layout),
        ]
    }

    pub fn combined(&self) -> H128 {
        self.combined_except(&["dvi_layout"])
    }

    pub fn without_lines(&self) -> H128 {
        self.combined_except(&["dvi_layout", "lines", "lines_in_meanings"])
    }

    /// The state apart from what a re-run compares in other ways: the table of equivalents,
    /// line numbers, where the open files are in their texts, the texts of written files, and
    /// the PDF objects.
    pub fn beside_mark(&self) -> H128 {
        let compared_apart = ["eqtb", "lines", "lines_in_meanings", "positions", "written", "pdf_objects"];
        self.combined_except(&[&["dvi_layout"], &compared_apart[..]].concat())
    }

    fn combined_except(&self, left_out: &[&str]) -> H128 {
        let mut s = Sink::new("state");
        for (name, h) in self.components() {
            if !left_out.contains(&name) {
                s.h(h);
            }
        }
        s.finish()
    }

    pub fn differing(&self, o: &StateHashes) -> Vec<&'static str> {
        self.components().iter().zip(o.components()).filter(|(a, b)| a.1 != b.1).map(|(a, _)| a.0).collect()
    }
}

/// Where a run is in its input, from the input stack's hash and the open texts' positions.
pub fn position_key(input: H128, positions: H128) -> H128 {
    let mut s = Sink::new("position");
    s.h(input);
    s.h(positions);
    s.finish()
}

fn file_name(s: &mut Sink, n: &FileName) {
    s.u32(n.code());
    if let FileName::File(name) = n {
        s.str(name);
    }
}

impl Engine {
    pub fn state_hash(&self) -> H128 {
        self.state_hashes().combined()
    }

    pub fn state_hashes(&self) -> StateHashes {
        StateHashes {
            eqtb: self.st.hash(),
            fonts: self.fonts_hash(),
            hyphenation: self.hyphenation.hash(),
            grouping: self.grouping_hash(),
            conditions: self.conditions_hash(),
            input: self.input_hash(),
            positions: self.positions_hash(&self.open_texts()),
            scanner: self.scanner_hash(),
            diagnostics: self.diagnostics_hash(),
            printer: self.printer_hash(),
            files: self.files_hash(),
            written: self.written_hash(),
            nest: self.lists_hash(),
            page: self.page_hash(),
            dvi: self.dvi_hash(),
            display: self.display_hash(),
            random: self.random_hash(),
            pdf: self.pdf_hash(),
            pdf_objects: self.pdf.objs.table().hash(),
            constants: self.constants_hash(),
            lines: self.lines_hash(),
            lines_in_meanings: self.st.line_number_meanings_hash(),
            dvi_layout: self.dvi_layout_hash(),
        }
    }

    fn fonts_hash(&self) -> H128 {
        let mut s = Sink::new("fonts");
        self.st.font_contents().iter().for_each(|&content| s.h(content));
        s.finish()
    }

    fn grouping_hash(&self) -> H128 {
        let mut s = Sink::new("grouping");
        self.grouping_into(&mut s);
        s.finish()
    }

    pub(crate) fn grouping_into(&self, s: &mut Sink) {
        s.h(self.save.hash());
        s.usize(self.save.len());
        s.u32(self.cur_level as u32);
        s.u32(self.cur_group);
        s.usize(self.cur_boundary);
        for &b in &self.grp_stack[..=self.in_open] {
            s.usize(b);
        }
    }

    fn conditions_hash(&self) -> H128 {
        let mut s = Sink::new("conditions");
        self.conditions_into(&mut s);
        s.finish()
    }

    pub(crate) fn conditions_into(&self, s: &mut Sink) {
        s.usize(self.cond_stack.len());
        for e in &self.cond_stack {
            s.u32(e.cur_if as u32 | (e.if_limit as u32) << 8);
        }
        s.u32(self.cur_if as u32 | (self.if_limit as u32) << 8);
        for &b in &self.if_stack[..=self.in_open] {
            s.usize(b);
        }
    }

    fn input_level_hash(&self, s: &mut Sink, level: &InputLevel, rest_of_line: bool) {
        match level {
            InputLevel::Tokens(t) => {
                s.u32(0);
                s.tokens(&t.toks);
                s.usize(t.loc);
                s.u32(t.kind.0 as u32);
                s.cs(t.name);
                s.usize(t.param_start);
            }
            InputLevel::Backed { tok, read } => {
                s.u32(1);
                s.u32(tok.0);
                s.bool(*read);
            }
            InputLevel::File(f) => {
                s.u32(2);
                file_name(s, &f.name);
                if rest_of_line || !matches!(f.source, Source::Text(_)) {
                    s.chars(&f.buf);
                    s.usize(f.loc);
                    s.u64(f.limit as u64);
                    s.u32(f.state as u32);
                }
                s.usize(f.index);
                s.bool(f.eof_seen);
                match &f.source {
                    Source::None => s.u32(0),
                    Source::Text(_) => s.u32(1),
                    Source::Pseudo(lines) => {
                        s.u32(2);
                        s.usize(lines.len());
                        for l in lines {
                            s.chars(l);
                        }
                    }
                }
            }
        }
    }

    /// Each open text with its read position: the input stack's files, innermost last, then
    /// the files open for `\read`.
    pub(crate) fn open_texts(&self) -> Vec<Place> {
        let levels = self.input_stack.iter().chain(std::iter::once(&self.cur));
        let inputs = levels.filter_map(|level| match level {
            InputLevel::File(f) => match &f.source {
                Source::Text(place) => Some(place.clone()),
                _ => None,
            },
            _ => None,
        });
        let reads = self.read_files.iter().flatten().map(|r| r.place.clone());
        inputs.chain(reads).collect()
    }

    /// Identifies the text each of `texts` has left to read, so that a position after an
    /// edit hashes as the same position before it.
    pub(crate) fn positions_hash(&self, texts: &[Place]) -> H128 {
        let mut s = Sink::new("positions");
        for place in texts {
            let (origin, remaining) = place.identity_of_text_left();
            s.h(origin);
            s.usize(remaining);
        }
        s.finish()
    }

    fn input_hash(&self) -> H128 {
        let mut s = Sink::new("input");
        self.input_into(&mut s, true);
        s.finish()
    }

    /// `rest_of_lines` says whether that includes the lines of the texts being read.
    pub(crate) fn input_into(&self, s: &mut Sink, rest_of_lines: bool) {
        s.usize(self.input_stack.len());
        for level in self.input_stack.iter().chain(std::iter::once(&self.cur)) {
            self.input_level_hash(s, level, rest_of_lines);
        }
        s.usize(self.param_stack.len());
        for p in &self.param_stack {
            s.tokens(p);
        }
        s.usize(self.in_open);
        s.usize(self.open_parens);
        s.bool(self.force_eof);
        s.i32(self.align_state);
        s.u32(self.scanner_status as u32);
        s.cs(self.warning_index);
    }

    fn scanner_hash(&self) -> H128 {
        let mut s = Sink::new("scanner");
        s.bool(self.lists.reswitch);
        if self.lists.reswitch {
            s.u32(self.cur_cmd.0 as u32);
            s.u32(self.cur_chr);
            s.cs(self.cur_cs);
            s.u32(self.cur_tok.0);
        }
        s.i32(self.cur_val);
        s.u32(self.cur_val_level);
        s.glue(&self.cur_glue);
        s.opt_toks(&self.cur_toks);
        s.i32(self.radix);
        s.u32(self.cur_order as u32);
        s.bool(self.ar.error);
        s.i32(self.ar.remainder);
        s.i32(self.mag_set);
        s.usize(self.expand_depth);
        s.u32(self.long_state.0 as u32);
        s.bool(self.is_in_csname);
        s.bool(self.name_in_progress);
        s.u64(self.after_token.map_or(u64::MAX, |t| t.0 as u64));
        s.cs(Some(self.par_loc));
        s.cs(Some(self.write_loc));
        s.i32(self.shown_mode);
        let m = &self.math;
        s.u32(m.cur_style as u32 | (m.cur_c as u32) << 8);
        s.u32(m.cur_size);
        s.i32(m.cur_mu);
        s.u32(m.cur_f);
        s.str(&format!("{:?}", m.cur_i));
        s.finish()
    }

    fn diagnostics_hash(&self) -> H128 {
        let mut s = Sink::new("diagnostics");
        s.u32(self.interaction as u32);
        s.u32(self.history as u32);
        s.i32(self.error_count);
        s.usize(self.help_lines.len());
        for l in &self.help_lines {
            s.str(l);
        }
        s.bool(self.use_err_help);
        s.bool(self.deletions_allowed);
        s.bool(self.long_help_seen);
        s.finish()
    }

    fn printer_hash(&self) -> H128 {
        let mut s = Sink::new("printer");
        s.u32(self.out.selector.0 as u32);
        s.usize(self.out.term_offset);
        s.usize(self.out.file_offset);
        s.usize(self.out.tally);
        s.chars(&self.out.string);
        for &p in &self.out.printable {
            s.bool(p);
        }
        s.finish()
    }

    fn files_hash(&self) -> H128 {
        let mut s = Sink::new("files");
        s.bool(self.log_opened);
        s.opt_str(&self.job_name);
        s.opt_str(&self.log_name);
        for r in &self.read_files {
            match r {
                None => s.u32(0),
                Some(file) => {
                    s.u32(1);
                    s.str(&file.path);
                }
            }
        }
        for (w, name) in self.out.writes.iter().zip(&self.write_names) {
            s.bool(w.is_some());
            s.opt_str(name);
        }
        for name in self.files_found_written() {
            s.str(name);
        }
        s.finish()
    }

    fn written_hash(&self) -> H128 {
        let mut s = Sink::new("written");
        for name in self.files_found_written() {
            s.h(self.fs.overlay(name).map_or(H128::default(), Text::identity));
        }
        s.finish()
    }

    /// The names under which files that the run writes can be found.
    fn files_found_written(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.fs.written_overlays_since(0).collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    fn lists_hash(&self) -> H128 {
        let l = &self.lists;
        let mut s = Sink::new("nest");
        s.h(self.nest_hash());
        s.bool(l.cancel_boundary);
        for a in [&l.adjust, &l.pre_adjust] {
            s.bool(a.is_some());
            if let Some(a) = a {
                s.list(a);
            }
        }
        s.i32(l.pack_begin_line.signum());
        s.u32(l.font_in_short_display);
        s.list(&l.page_discards);
        s.list(&l.split_discards);
        for f in l.main_loop_flags {
            s.bool(f);
        }
        s.bool(l.auto_kern_tail);
        s.bool(l.set_box_forbidden);
        s.h(l.just_box.as_ref().map_or(H128::default(), |b| b.hash));
        s.bytes(&l.lr_save);
        s.h(l.align.hash());
        s.finish()
    }

    fn page_hash(&self) -> H128 {
        let p = &self.page;
        let mut s = Sink::new("page");
        s.u32(p.contents as u32);
        s.list(&p.list);
        s.usize(p.ins.len());
        for r in &p.ins {
            s.u32(r.number as u32);
            s.bool(r.split_up);
            s.i32(r.height);
            s.u64(r.broken_ptr.map_or(u64::MAX, |x| x as u64));
            s.usize(r.broken_ins);
            s.usize(r.last_ins_ptr);
            s.u64(r.best_ins_ptr.map_or(u64::MAX, |x| x as u64));
        }
        s.i32(p.max_depth);
        s.usize(p.best_break);
        s.i32(p.least_cost);
        s.i32(p.best_size);
        s.usize(p.class_marks.len());
        for (class, marks) in &p.class_marks {
            s.i32(*class);
            for m in marks {
                s.opt_toks(m);
            }
        }
        s.bool(p.output_can_end);
        for m in &self.cur_mark {
            s.opt_toks(m);
        }
        s.i32(self.dead_cycles);
        s.i32(self.insert_penalties);
        for x in self.page_so_far {
            s.i32(x);
        }
        s.bool(self.output_active);
        s.i32(self.last_badness);
        s.i32(self.last_penalty);
        s.i32(self.last_kern);
        s.bool(self.last_glue.is_some());
        if let Some(g) = &self.last_glue {
            s.glue(g);
        }
        s.i32(self.last_node_type);
        s.finish()
    }

    fn dvi_hash(&self) -> H128 {
        let d = &self.dvi;
        let mut s = Sink::new("dvi");
        for x in
            [d.total_pages, d.max_v, d.max_h, d.max_push, d.cur_s, d.dvi_h, d.dvi_v, d.cur_h, d.cur_v, d.lr_problems]
        {
            s.i32(x);
        }
        s.bool(d.doing_leaders);
        s.u32(d.cur_dir as u32);
        s.u32(d.dvi_f);
        s.usize(d.font_used.len());
        for &u in &d.font_used {
            s.bool(u);
        }
        s.opt_str(&d.output_file_name);
        s.usize(d.pages.len());
        s.bytes(&d.lr);
        for (w, _, info) in d.movements() {
            s.i32(w);
            s.u32(info as u32);
        }
        s.bool(self.dvi_file.is_some());
        s.finish()
    }

    fn dvi_layout_hash(&self) -> H128 {
        let d = &self.dvi;
        let mut s = Sink::new("dvi_layout");
        for x in d.buffer_phase() {
            s.usize(x);
        }
        s.usize(d.pos());
        s.i32(d.last_bop);
        for (_, location, _) in d.movements() {
            s.usize(location);
        }
        s.finish()
    }

    fn display_hash(&self) -> H128 {
        let mut s = Sink::new("display");
        if let Some(d) = self.display.as_deref() {
            s.str(&d.carried_state());
        }
        s.finish()
    }

    fn pdf_hash(&self) -> H128 {
        let mut s = Sink::new("pdf");
        s.h(self.glyph_unicode.hash());
        s.h(self.pdf.hash());
        let m = &self.last_match;
        s.i32(m.sub_match_count);
        s.usize(m.spans.len());
        for &(start, end) in &m.spans {
            s.u64(start as u64);
            s.u64(end as u64);
        }
        s.bool(m.subject.is_some());
        s.bytes(m.subject.as_deref().unwrap_or_default());
        s.bool(m.succeeded);
        s.finish()
    }

    fn random_hash(&self) -> H128 {
        let mut s = Sink::new("random");
        s.i32(self.random_seed);
        let (randoms, j) = self.randoms.state();
        for &r in randoms {
            s.i32(r);
        }
        s.usize(j);
        s.finish()
    }

    fn lines_hash(&self) -> H128 {
        let mut s = Sink::new("lines");
        s.i32(self.line);
        for level in self.input_stack.iter().chain(std::iter::once(&self.cur)) {
            if let InputLevel::File(f) = level {
                s.i32(f.line);
                s.i32(f.saved_line);
            }
        }
        for e in &self.cond_stack {
            s.i32(e.if_line);
        }
        s.i32(self.if_line);
        if self.scanner_status == ScannerStatus::Skipping {
            s.i32(self.skip_line);
        }
        for line in self.save.boundary_lines() {
            s.i32(line);
        }
        for l in &self.lists.nest {
            s.i32(l.mode_line);
        }
        s.i32(self.lists.mode_line);
        s.i32(self.lists.pack_begin_line);
        s.h(self.save.line_number_hash());
        s.finish()
    }

    /// Notes that a line number stored earlier is used.
    pub fn line_number_read(&mut self) {
        self.line_numbers_read += 1;
        self.segments.uses(Uses::LINE_NUMBERS);
    }

    /// Notes that the number of the line being read is used.
    pub fn number_of_this_line_read(&mut self) {
        self.line_numbers_read += 1;
        self.segment_uses_number_of_this_line();
    }

    /// Counts using a macro body expanded from a line number as reading one. The macro is
    /// among what the segment reads.
    pub fn note_macro_body_read(&mut self, m: &crate::token::Macro) {
        if m.holds_line_number {
            self.line_numbers_read += 1;
        }
    }

    fn constants_hash(&self) -> H128 {
        let mut s = Sink::new("constants");
        s.str(&self.first_line);
        for d in [self.date, self.start_date] {
            date(&mut s, d);
        }
        s.finish()
    }
}

fn date(s: &mut Sink, d: DateTime) {
    for x in [d.year, d.month, d.day, d.minutes, d.seconds] {
        s.i32(x);
    }
}
