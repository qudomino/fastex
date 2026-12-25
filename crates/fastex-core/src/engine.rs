use crate::arith::Arith;
use crate::cmd::Cmd;
use crate::cs::{Frozen, Interner};
use crate::expand::CondEntry;
use crate::group::SaveStack;
use crate::input::{FileSystem, InputLevel};
use crate::interrupt::{Reprieve, StopRequest};
use crate::primitives::{ETEX_PRIMITIVES, PRIMITIVES};
use crate::print::{Out, Selector};
use crate::state::{Glue, LEVEL_ONE, Level, Loc, Meaning, State};
use crate::stretched::Fonts;
use crate::text::Place;
use crate::token::{CsId, TokList, Token};
use crate::trie::Hyphenation;
use rustc_hash::FxHashMap;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Interaction {
    Batch = 0,
    Nonstop = 1,
    Scroll = 2,
    ErrorStop = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum History {
    Spotless,
    WarningIssued,
    ErrorMessageIssued,
    FatalErrorStop,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Fatal,
    End,
    /// The host interrupted the run.
    Interrupted,
}

pub type R<T> = Result<T, Stop>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ScannerStatus {
    Normal,
    Skipping,
    Defining,
    Matching,
    Aligning,
    Absorbing,
}

pub struct Engine {
    pub glyph_unicode: crate::tounicode::GlyphUnicodeMap,
    pub cs: Interner,
    pub st: State,
    pub out: Out,
    pub prim_names: FxHashMap<(Cmd, u32), &'static str>,
    pub prim_lookup: FxHashMap<&'static str, (Cmd, u32)>,

    pub cur_cmd: Cmd,
    pub cur_chr: u32,
    pub cur_cs: Option<CsId>,
    pub cur_tok: Token,

    pub cur: InputLevel,
    pub input_stack: Vec<InputLevel>,
    pub param_stack: Vec<Rc<[Token]>>,
    pub in_open: usize,
    pub open_parens: usize,
    pub line: i32,
    /// The file that `line` is a line of, as [`crate::print::PrintedLine`] names it, if
    /// it is one.
    pub line_file: Option<u32>,
    pub force_eof: bool,
    pub align_state: i32,
    pub scanner_status: ScannerStatus,
    pub warning_index: Option<CsId>,
    pub def_buf: Vec<Token>,
    pub arg_buf: Vec<Token>,
    pub(crate) name_buf: Vec<u32>,
    pub(crate) lig_buf: Vec<crate::hmode::LigItem>,
    pub fs: FileSystem,

    pub interaction: Interaction,
    pub history: History,
    pub error_count: i32,
    pub help_lines: Vec<&'static str>,
    pub use_err_help: bool,
    pub deletions_allowed: bool,
    pub diag_old_selector: Selector,
    pub log_opened: bool,
    pub job_name: Option<String>,
    pub log_name: Option<String>,

    pub fonts: Fonts,
    pub cur_mark: [Option<TokList>; 5],

    pub save: SaveStack,
    pub cur_level: Level,
    pub cur_group: u32,
    pub cur_boundary: usize,
    pub grp_stack: [usize; MAX_IN_OPEN + 1],
    pub if_stack: [usize; MAX_IN_OPEN + 1],

    pub cond_stack: Vec<CondEntry>,
    pub cur_if: u8,
    pub if_limit: u8,
    pub if_line: i32,
    pub skip_line: i32,

    pub cur_val: i32,
    pub cur_val_level: u32,
    pub cur_glue: Glue,
    pub cur_toks: Option<TokList>,
    pub radix: i32,
    pub cur_order: u8,
    pub ar: Arith,
    pub mag_set: i32,
    pub expand_depth: usize,
    pub long_state: Cmd,
    pub is_in_csname: bool,
    pub name_in_progress: bool,
    pub after_token: Option<Token>,
    pub long_help_seen: bool,
    pub hold_buf: Vec<Token>,

    pub par_loc: CsId,
    pub write_loc: CsId,
    pub read_files: Vec<Option<ReadFile>>,
    pub first_line: String,
    pub ini: bool,
    pub etex_ex: bool,
    pub start_time: std::time::Instant,
    pub random_seed: i32,

    pub mode: i32,
    pub shown_mode: i32,
    pub prev_depth: i32,
    pub space_factor: i32,
    pub prev_graf: i32,
    pub dead_cycles: i32,
    pub insert_penalties: i32,
    pub page_so_far: [i32; 8],
    pub output_active: bool,
    pub last_badness: i32,
    pub last_penalty: i32,
    pub last_kern: i32,
    pub last_glue: Option<Glue>,
    pub last_node_type: i32,
    pub hyphenation: Hyphenation,
    pub date: crate::files::DateTime,
    pub start_date: crate::files::DateTime,
    pub write_names: Vec<Option<String>>,
    pub written: Vec<(String, Rc<[u8]>)>,
    pub write_generations: [u64; 16],
    pub written_streams: Vec<(usize, usize, u64)>,
    pub randoms: crate::arith::Randoms,
    pub last_match: crate::pdfstr::LastMatch,
    pub cur_list: Vec<crate::node::Node>,
    pub node_prefix: String,
    pub lists: crate::nest::Lists,
    pub page: crate::page::PageBuilder,
    pub dvi: crate::dvi::DviWriter,
    pub dvi_file: Option<Rc<[u8]>>,
    pub dvi_size_printed: Option<crate::incremental::PrintedNumber>,
    pub display: Option<Box<crate::display::DisplayOutput>>,
    pub math: crate::math::MathState,
    pub interrupt: Option<StopRequest>,
    pub(crate) reprieve: Option<Reprieve>,
    pub pause_request: Option<StopRequest>,
    pub steps: u64,
    pub(crate) macro_calls: u64,
    pub line_numbers_read: u64,
    /// How often the run has used the order in which it made its fonts.
    pub(crate) font_order_uses: u64,
    /// How many times `\inputlineno` was read. An `\edef` whose body these reads went
    /// into, and nowhere else, counts them as read only when the body is used.
    pub input_line_numbers_scanned: u64,
    pub pause_at_step: u64,
    pub pause_at_paragraph_ends: bool,
    /// Checkpoints for visits where there may be no mark: between commands of the root
    /// file before anything was typeset, one after each file those commands read, and
    /// after that every so many journal entries, after a paragraph.
    pub places_to_visit: Vec<crate::checkpoint::EngineCheckpoint>,
    /// Whether the run takes checkpoints for `places_to_visit`.
    pub(crate) keeps_places: bool,
    pub paragraph_pause_spacing: u32,
    /// How close together and how far apart a run may space its checkpoints.
    pub min_paragraph_pause_spacing: u32,
    pub max_paragraph_pause_spacing: u32,
    pub paragraph_ends_seen: u64,
    pub in_paragraph: bool,
    pub segments: Box<crate::segments::Segments>,
    /// Whether a re-run takes over the segments that a change does not affect.
    pub takes_over_segments: bool,
    /// Whether a re-run checks, against hashes of the whole table of equivalents, that it
    /// knows all locations that differ from the recorded run.
    pub checks_differences: bool,
    pub paused: bool,
    /// The command loop stopped because the host asked it to.
    pub(crate) held_up: bool,
    pub lineage: crate::checkpoint::Lineage,
    pub pdf: Box<crate::pdfmode::PdfState>,
    pub spans: Box<crate::spans::Spans>,
    pub prov: Box<crate::provenance::Provenance>,
    /// Each construct fastex met that it does not implement, and each internal
    /// inconsistency, in the order they occurred.
    pub unsupported: Vec<Unsupported>,
    pub(crate) trial: Option<Box<crate::trial::Running>>,
}

/// A construct fastex does not implement, or an internal inconsistency
/// (`confusion`), met during a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    pub what: String,
    /// The line of the current input file at the time.
    pub line: i32,
}

#[derive(Clone)]
pub struct ReadFile {
    pub path: Rc<str>,
    pub place: Place,
}

pub const MAX_IN_OPEN: usize = 15;
pub const STACK_SIZE: usize = 10000;
pub const PARAM_SIZE: usize = 20000;
pub const EXPAND_DEPTH: usize = 10000;

const STACK_CHECK_INTERVAL: usize = 16;
const STACK_RED_ZONE: usize = 2 << 20;
const STACK_SEGMENT: usize = 32 << 20;

impl Engine {
    /// Runs one level of the recursion that `expand_depth` bounds, moving to a fresh stack segment
    /// when the current one runs low, so that the depth limit is reached before the Rust stack is
    /// exhausted whatever the build profile and the host thread's stack size.
    #[inline]
    pub(crate) fn with_stack_for_expansion<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        if self.expand_depth.is_multiple_of(STACK_CHECK_INTERVAL) { self.with_stack_checked(f) } else { f(self) }
    }

    #[cold]
    #[inline(never)]
    fn with_stack_checked<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        stacker::maybe_grow(STACK_RED_ZONE, STACK_SEGMENT, || f(self))
    }
}

impl Engine {
    pub fn new(fs: FileSystem) -> Engine {
        let mut e = Engine {
            glyph_unicode: crate::tounicode::GlyphUnicodeMap::default(),
            cs: Interner::new(),
            st: State::new(),
            out: Out::default(),
            prim_names: FxHashMap::default(),
            prim_lookup: FxHashMap::default(),
            cur_cmd: Cmd::RELAX,
            cur_chr: 0,
            cur_cs: None,
            cur_tok: Token(0),
            cur: InputLevel::terminal(),
            input_stack: Vec::new(),
            param_stack: Vec::new(),
            in_open: 0,
            open_parens: 0,
            line: 0,
            line_file: None,
            force_eof: false,
            align_state: 1_000_000,
            scanner_status: ScannerStatus::Normal,
            warning_index: None,
            def_buf: Vec::new(),
            arg_buf: Vec::new(),
            name_buf: Vec::new(),
            lig_buf: Vec::new(),
            fs,
            interaction: Interaction::ErrorStop,
            history: History::Spotless,
            error_count: 0,
            help_lines: Vec::new(),
            use_err_help: false,
            deletions_allowed: true,
            diag_old_selector: Selector::TERM_ONLY,
            log_opened: false,
            job_name: None,
            log_name: None,
            fonts: Fonts::default(),
            cur_mark: Default::default(),
            save: SaveStack::default(),
            cur_level: LEVEL_ONE,
            cur_group: crate::codes::BOTTOM_LEVEL,
            cur_boundary: 0,
            grp_stack: [0; MAX_IN_OPEN + 1],
            if_stack: [0; MAX_IN_OPEN + 1],
            cond_stack: Vec::new(),
            cur_if: 0,
            if_limit: 0,
            if_line: 0,
            skip_line: 0,
            cur_val: 0,
            cur_val_level: crate::codes::INT_VAL,
            cur_glue: Glue::ZERO,
            cur_toks: None,
            radix: 0,
            cur_order: 0,
            ar: Arith::default(),
            mag_set: 0,
            expand_depth: 0,
            long_state: Cmd::CALL,
            is_in_csname: false,
            name_in_progress: false,
            after_token: None,
            long_help_seen: false,
            hold_buf: Vec::new(),
            par_loc: CsId(0),
            write_loc: CsId(0),
            read_files: (0..17).map(|_| None).collect(),
            first_line: String::new(),
            ini: true,
            etex_ex: true,
            start_time: std::time::Instant::now(),
            random_seed: 0,
            mode: crate::codes::VMODE as i32,
            shown_mode: 0,
            prev_depth: crate::codes::IGNORE_DEPTH,
            space_factor: 1000,
            prev_graf: 0,
            dead_cycles: 0,
            insert_penalties: 0,
            page_so_far: [0; 8],
            output_active: false,
            last_badness: 0,
            last_penalty: 0,
            last_kern: 0,
            last_glue: None,
            last_node_type: -1,
            hyphenation: Hyphenation::default(),
            date: crate::files::DateTime::now(),
            start_date: crate::files::DateTime::start_time(),
            write_names: (0..16).map(|_| None).collect(),
            written: Vec::new(),
            write_generations: [0; 16],
            written_streams: Vec::new(),
            randoms: crate::arith::Randoms::new(0),
            last_match: Default::default(),
            cur_list: Vec::new(),
            node_prefix: String::new(),
            lists: crate::nest::Lists::default(),
            page: crate::page::PageBuilder::default(),
            dvi: crate::dvi::DviWriter::default(),
            dvi_file: None,
            dvi_size_printed: None,
            display: None,
            math: crate::math::MathState::default(),
            interrupt: None,
            reprieve: None,
            pause_request: None,
            steps: 0,
            macro_calls: 0,
            line_numbers_read: 0,
            font_order_uses: 0,
            input_line_numbers_scanned: 0,
            pause_at_step: u64::MAX,
            pause_at_paragraph_ends: false,
            places_to_visit: Vec::new(),
            keeps_places: false,
            paragraph_pause_spacing: 1,
            min_paragraph_pause_spacing: 1,
            max_paragraph_pause_spacing: 32,
            paragraph_ends_seen: 0,
            in_paragraph: false,
            segments: Box::default(),
            takes_over_segments: true,
            checks_differences: false,
            paused: false,
            held_up: false,
            lineage: crate::checkpoint::Lineage::default(),
            pdf: Box::default(),
            spans: Box::default(),
            prov: Box::default(),
            unsupported: Vec::new(),
            trial: None,
        };
        e.par_loc = e.cs.multi("par");
        e.write_loc = e.cs.multi("write");
        e.install_primitives();
        e.fix_date_and_time();
        let seed = initial_random_seed();
        e.set_random_seed(seed);
        e
    }

    /// e-TeX's compatibility mode, in which INITEX starts unless `-etex` or a first
    /// line beginning with `*` asks for extended mode: the e-TeX primitives are
    /// undefined and the e-TeX extensions of TeX's own commands are off.
    pub fn enter_compatibility_mode(&mut self) {
        let journaling = self.st.journaling;
        self.st.journaling = false;
        for &name in ETEX_PRIMITIVES {
            let cs = self.cs.multi(name);
            self.st.write(Loc::Meaning(cs), Meaning::Simple(Cmd::UNDEFINED_CS, 0), LEVEL_ONE);
            self.prim_lookup.remove(name);
        }
        self.st.journaling = journaling;
        self.etex_ex = false;
    }

    /// e-TeX's extended mode: generates the e-TeX primitives.
    pub fn enter_extended_mode(&mut self) {
        let journaling = self.st.journaling;
        self.st.journaling = false;
        for p in PRIMITIVES.iter().filter(|p| ETEX_PRIMITIVES.contains(&p.name)) {
            let cs = self.cs.multi(p.name);
            self.st.write(Loc::Meaning(cs), Meaning::Simple(p.cmd, p.chr), LEVEL_ONE);
            self.prim_lookup.insert(p.name, (p.cmd, p.chr));
        }
        self.st.journaling = journaling;
        self.etex_ex = true;
    }

    fn install_primitives(&mut self) {
        let journaling = self.st.journaling;
        self.st.journaling = false;
        for p in PRIMITIVES {
            let cs = self.cs.from_chars(&p.name.chars().map(|c| c as u32).collect::<Vec<_>>());
            self.st.write(Loc::Meaning(cs), Meaning::Simple(p.cmd, p.chr), LEVEL_ONE);
            self.prim_names.entry((p.cmd, p.chr)).or_insert(p.name);
            self.prim_lookup.insert(p.name, (p.cmd, p.chr));
        }
        self.prim_names.insert((Cmd::ASSIGN_INT, crate::codes::PDF_MINOR_VERSION_CODE), "pdfminorversion");
        for &(name, cmd, chr) in WEB2C_PRIMITIVES {
            let cs = self.cs.multi(name);
            self.st.write(Loc::Meaning(cs), Meaning::Simple(cmd, chr), LEVEL_ONE);
            self.prim_names.entry((cmd, chr)).or_insert(name);
            self.prim_lookup.insert(name, (cmd, chr));
        }
        let frozen = [
            (Frozen::Protection, Meaning::Simple(Cmd::UNDEFINED_CS, 0)),
            (Frozen::Cr, Meaning::Simple(Cmd::CAR_RET, crate::codes::CR_CODE)),
            (Frozen::EndGroup, Meaning::Simple(Cmd::END_GROUP, 0)),
            (Frozen::Right, Meaning::Simple(Cmd::LEFT_RIGHT, crate::codes::RIGHT_NOAD)),
            (Frozen::Fi, Meaning::Simple(Cmd::FI_OR_ELSE, crate::codes::FI_CODE)),
            (Frozen::EndTemplate, Meaning::Simple(Cmd::END_TEMPLATE, 0)),
            (Frozen::EndV, Meaning::Simple(Cmd::ENDV, 0)),
            (Frozen::Relax, Meaning::Simple(Cmd::RELAX, RELAX_CHR)),
            (
                Frozen::EndWrite,
                Meaning::new_macro(crate::token::Macro::new(
                    vec![Token::char(Cmd::END_MATCH, 0)],
                    1,
                    crate::token::MacroFlags(crate::token::MacroFlags::OUTER),
                )),
            ),
            (Frozen::DontExpand, Meaning::Simple(Cmd::DONT_EXPAND, 0)),
            (Frozen::Primitive, Meaning::Simple(Cmd::IGNORE_SPACES, 1)),
            (Frozen::Special, Meaning::Simple(Cmd::EXTENSION, crate::codes::SPECIAL_NODE)),
            (Frozen::NullFont, Meaning::Simple(Cmd::SET_FONT, 0)),
            (Frozen::Undefined, Meaning::Simple(Cmd::UNDEFINED_CS, 0)),
        ];
        for (f, m) in frozen {
            let cs = self.cs.frozen(f);
            self.st.write(Loc::Meaning(cs), m, LEVEL_ONE);
        }
        let nullfont = self.cs.multi("nullfont");
        self.st.write(Loc::Meaning(nullfont), Meaning::Simple(Cmd::SET_FONT, 0), LEVEL_ONE);
        self.st.journaling = journaling;
    }

    pub fn frozen(&self, f: Frozen) -> CsId {
        self.cs.frozen(f)
    }

    #[inline]
    pub fn meaning(&self, cs: CsId) -> &Meaning {
        self.st.eqtb.meaning(cs)
    }

    #[inline]
    pub fn int_par(&self, code: u32) -> i32 {
        self.st.eqtb.int(code)
    }
}

pub const RELAX_CHR: u32 = 256;

fn initial_random_seed() -> i32 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let micros = now.subsec_micros() as i64;
    let seconds = now.as_secs() as i64;
    (micros * 1000 + seconds % 1_000_000) as i32
}

pub const PARTOKEN_NAME_CHR: u32 = 1;

const WEB2C_PRIMITIVES: &[(&str, Cmd, u32)] = &[
    ("tracingstacklevels", Cmd::ASSIGN_INT, crate::state::TRACING_STACK_LEVELS_CODE),
    ("partokenname", Cmd::AFTER_GROUP, PARTOKEN_NAME_CHR),
    ("partokencontext", Cmd::ASSIGN_INT, crate::state::PARTOKEN_CONTEXT_CODE),
    ("showstream", Cmd::ASSIGN_INT, crate::state::SHOW_STREAM_CODE),
    ("synctex", Cmd::ASSIGN_INT, crate::state::SYNCTEX_CODE),
];
