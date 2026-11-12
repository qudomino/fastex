#![allow(dead_code)]

pub mod docs;

use fastex_core::cmd::Cmd;
use fastex_core::codes;
use fastex_core::engine::{Engine, Interaction, R};
use fastex_core::input::{FileLevel, FileSystem, InputLevel, LineState, Source};
use fastex_core::print::Selector;
use fastex_core::state::{LEVEL_ONE, Loc, Meaning, Value};
use std::path::Path;
use std::rc::Rc;

pub const SENTINEL: &str = "checkpointhere";
pub const JOB: &str = "bench";

const PRELUDE: &str =
    "\\catcode`\\{=1 \\catcode`\\}=2 \\catcode`\\#=6 \\catcode`\\^=7\n\\def\\ten#1{#1#1#1#1#1#1#1#1#1#1}\n";

pub enum Steps {
    Repeat(String, usize),
    Each(Vec<String>),
    Verbatim,
}

pub struct Program {
    pub name: String,
    pub preamble: String,
    pub steps: Steps,
    pub epilogue: String,
}

impl Program {
    pub fn step_count(&self) -> usize {
        match &self.steps {
            Steps::Repeat(_, n) => *n,
            Steps::Each(v) => v.len(),
            Steps::Verbatim => 0,
        }
    }

    pub fn needs_search_paths(&self) -> bool {
        matches!(self.steps, Steps::Verbatim)
    }

    pub fn source(&self, define_sentinel_as_relax: bool) -> String {
        if let Steps::Verbatim = self.steps {
            return self.preamble.clone();
        }
        let n = self.step_count();
        let mut s = String::from(PRELUDE);
        if define_sentinel_as_relax {
            s.push_str(&format!("\\let\\{SENTINEL}\\relax\n"));
        }
        s.push_str(&self.preamble.replace("@STEPS@", &n.to_string()));
        let mut push_step = |body: &str| {
            s.push_str(body);
            s.push_str(&format!("\\{SENTINEL}\n"));
        };
        match &self.steps {
            Steps::Repeat(body, n) => (0..*n).for_each(|_| push_step(body)),
            Steps::Each(v) => v.iter().for_each(|b| push_step(b)),
            Steps::Verbatim => unreachable!(),
        }
        s.push_str(&self.epilogue);
        s.push_str("\\end\n");
        s
    }
}

fn rusage_secs(who: libc::c_int) -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(who, &mut ru) };
    assert_eq!(rc, 0, "getrusage failed");
    let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 * 1e-6;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

pub fn children_cpu_secs() -> f64 {
    rusage_secs(libc::RUSAGE_CHILDREN)
}

pub fn thread_cpu_secs() -> f64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(rc, 0, "clock_gettime(CLOCK_THREAD_CPUTIME_ID) failed");
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

pub fn texlive_programs() -> Vec<Program> {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/benches/tex-texlive"));
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("benches/tex-texlive holds the TeX Live workloads")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tex"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| Program {
            name: p.file_stem().unwrap().to_string_lossy().to_string(),
            preamble: std::fs::read_to_string(p).unwrap(),
            steps: Steps::Verbatim,
            epilogue: String::new(),
        })
        .collect()
}

pub fn tex_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/benches/tex"))
}

fn parse_template(name: &str, text: &str, scale: f64) -> Program {
    let mut steps = None;
    let (mut preamble, mut step, mut epilogue) = (String::new(), String::new(), String::new());
    let mut section = 0;
    for line in text.lines() {
        if let Some(n) = line.strip_prefix("%% steps: ") {
            steps = Some(
                n.trim().parse::<usize>().unwrap_or_else(|_| panic!("{name}: `%% steps:` takes a number, not {n:?}")),
            );
            continue;
        }
        match line {
            "%% step" => section = 1,
            "%% end" => section = 2,
            _ => {
                let out = match section {
                    0 => &mut preamble,
                    1 => &mut step,
                    _ => &mut epilogue,
                };
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    let steps = steps.unwrap_or_else(|| panic!("{name}: the template needs a `%% steps: N` line"));
    let n = ((steps as f64 * scale).round() as usize).max(2);
    Program { name: name.to_string(), preamble, steps: Steps::Repeat(step, n), epilogue }
}

pub struct SplitMix(u64);

impl SplitMix {
    pub fn new(seed: u64) -> SplitMix {
        SplitMix(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        lo + self.below((hi_inclusive - lo + 1) as u64) as usize
    }
}

fn random_cs_names(rng: &mut SplitMix, n: usize) -> Vec<String> {
    (0..n).map(|_| (0..rng.range(5, 15)).map(|_| (b'a' + rng.below(26) as u8) as char).collect()).collect()
}

fn random_macro(rng: &mut SplitMix, names: &[String], lines: usize) -> String {
    const WEIGHTS: [u64; 8] = [10, 10, 20, 20, 5, 200, 100, 100];
    let total: u64 = WEIGHTS.iter().sum();
    let mut out = String::from("\\def\\macro#1#2#3{\n");
    for _ in 0..lines {
        out.push_str("  ");
        let mut commenting = false;
        let mut depth = 0u32;
        let len = rng.range(80, 100);
        let mut i = 0;
        while i < len {
            let mut pick = rng.below(total);
            let mut kind = 0;
            while pick >= WEIGHTS[kind] {
                pick -= WEIGHTS[kind];
                kind += 1;
            }
            let s: String = match kind {
                0 => {
                    if !commenting {
                        depth += 1;
                    }
                    "{".into()
                }
                1 => {
                    if !commenting && depth == 0 {
                        continue;
                    }
                    if !commenting {
                        depth -= 1;
                    }
                    "}".into()
                }
                2 => ["#1", "#2", "#3", "##"][rng.below(4) as usize].into(),
                3 => " ".into(),
                4 => {
                    for _ in 0..depth {
                        out.push('}');
                    }
                    depth = 0;
                    commenting = true;
                    "%".into()
                }
                5 => {
                    let base = if rng.below(4) == 0 { b'A' } else { b'a' };
                    ((base + rng.below(26) as u8) as char).to_string()
                }
                6 => ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ".", ",", ";", ":"][rng.below(14) as usize]
                    .into(),
                _ => format!("\\{} ", names[rng.below(names.len() as u64) as usize]),
            };
            i += s.len();
            out.push_str(&s);
        }
        for _ in 0..depth {
            out.push('}');
        }
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

pub fn lexer_program(scale: f64) -> Program {
    let target_bytes = (8_000_000.0 * scale) as usize;
    let mut rng = SplitMix::new(43);
    let names = random_cs_names(&mut rng, 1000);
    let mut steps = Vec::new();
    let mut bytes = 0;
    while bytes < target_bytes {
        let lines = rng.range(20, 50);
        let m = random_macro(&mut rng, &names, lines);
        bytes += m.len();
        steps.push(m);
    }
    Program {
        name: "lexer".into(),
        preamble: "% Random macro definitions, ported from Texcraft's lexer-throughput benchmark.\n".into(),
        steps: Steps::Each(steps),
        epilogue: "\\message{done}\n".into(),
    }
}

const WORDS: &[&str] = &[
    "the",
    "of",
    "a",
    "state",
    "engine",
    "paragraph",
    "token",
    "list",
    "macro",
    "expansion",
    "is",
    "and",
    "to",
    "in",
    "that",
    "we",
    "for",
    "with",
    "page",
    "box",
    "glue",
    "which",
    "every",
    "document",
    "cache",
    "checkpoint",
    "hash",
    "journal",
    "restore",
    "segment",
    "line",
    "break",
    "font",
    "counter",
    "label",
    "reference",
    "section",
    "figure",
];

pub fn document_program(scale: f64) -> Program {
    let paragraphs = ((10_000.0 * scale) as usize).max(4);
    let mut rng = SplitMix::new(7);
    let preamble = r"% Paragraph-equivalents of a LaTeX-like document: counters, \csname labels,
% scratch macros, a group of local settings, and prose read as one delimited argument.
\countdef\cpar=20 \countdef\csec=21 \countdef\clab=22 \countdef\ca=10 \toksdef\ta=10 \dimendef\da=10
\long\def\gobblepar#1\endpara{}
\def\para{\begingroup \ca=\cpar \def\tempa{p}\edef\currentlabel{\the\csec.\the\cpar}%
  \ta=\expandafter{\currentlabel}\da=1pt \endgroup
  \global\advance\cpar1 \global\advance\clab1
  \expandafter\xdef\csname r@p\the\clab\endcsname{\the\csec.\the\cpar}%
  \def\tempb{xyz}\ifnum\cpar>0 \fi \gobblepar}
\def\section{\global\advance\csec1 \global\cpar=0 \gdef\sectionname}
"
    .to_string();
    let steps = (0..paragraphs)
        .map(|i| {
            let mut p = String::new();
            if i % 25 == 0 {
                p.push_str(&format!("\\section{{Section {}}}\n", i / 25 + 1));
            }
            p.push_str("\\para ");
            let words = rng.range(60, 120);
            for w in 0..words {
                p.push_str(WORDS[rng.below(WORDS.len() as u64) as usize]);
                p.push(if w % 12 == 11 { '\n' } else { ' ' });
            }
            p.push_str("\\endpara\n");
            p
        })
        .collect();
    Program {
        name: "document".into(),
        preamble,
        steps: Steps::Each(steps),
        epilogue: "\\message{\\the\\clab}\n".into(),
    }
}

pub fn programs(scale: f64) -> Vec<Program> {
    let mut names: Vec<_> = std::fs::read_dir(tex_dir())
        .expect("benches/tex holds the benchmark programs")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "tex"))
        .collect();
    names.sort();
    let mut out: Vec<Program> = names
        .iter()
        .map(|p| {
            let name = p.file_stem().unwrap().to_string_lossy().to_string();
            parse_template(&name, &std::fs::read_to_string(p).unwrap(), scale)
        })
        .collect();
    out.push(lexer_program(scale));
    out.push(document_program(scale));
    out
}

pub fn log_from_first_line(log: &[u8]) -> String {
    let s = String::from_utf8_lossy(log);
    let body = match s.find("\n**") {
        Some(i) => s[i + 1..].split_once('\n').map_or("", |(_, rest)| rest),
        None => &s,
    };
    body.replace(&format!("(./{JOB}.tex"), &format!("({JOB}.tex"))
}

pub fn engine_for(doc: &str, journaling: bool) -> Engine {
    engine_with(doc, journaling, false)
}

pub fn engine_with(doc: &str, journaling: bool, search_paths: bool) -> Engine {
    let cwd = std::env::temp_dir();
    let mut fs = if search_paths { FileSystem::new(cwd) } else { FileSystem::without_search_paths(cwd) };
    fs.overlay.insert(format!("{JOB}.tex"), Rc::from(doc.as_bytes()));
    let mut e = Engine::new(fs);
    e.interaction = Interaction::Batch;
    e.st.journaling = journaling;
    e.date = fastex_core::files::DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e
}

pub fn run_to_end(doc: &str, journaling: bool) -> Engine {
    let mut e = engine_for(doc, journaling);
    e.run(JOB).expect("the benchmark program runs to \\end");
    e
}

pub struct InputMark {
    level: FileLevel,
    line: i32,
}

fn clone_file_level(f: &FileLevel) -> FileLevel {
    let source = match &f.source {
        Source::Text { data, pos } => Source::Text { data: data.clone(), pos: *pos },
        _ => panic!("checkpoints are taken only while reading the benchmark file"),
    };
    FileLevel {
        buf: f.buf.clone(),
        loc: f.loc,
        limit: f.limit,
        state: f.state,
        name: f.name.clone(),
        index: f.index,
        line: f.line,
        saved_line: f.saved_line,
        eof_seen: f.eof_seen,
        source,
        span_file: f.span_file,
    }
}

pub struct Mark {
    pub cp: fastex_core::state::Checkpoint,
    pub save_hash: fastex_core::hash::H128,
    pub input: InputMark,
    pub journal_len: usize,
    pub hyph: fastex_core::trie::HyphCheckpoint,
    pub hyph_hash: fastex_core::hash::H128,
}

pub struct Driver {
    pub e: Engine,
    sentinel: fastex_core::token::CsId,
}

impl Driver {
    pub fn new(doc: &str, journaling: bool, checkpoints: bool) -> R<Driver> {
        Driver::start(doc, journaling, checkpoints, false)
    }

    pub fn start(doc: &str, journaling: bool, checkpoints: bool, search_paths: bool) -> R<Driver> {
        let mut e = engine_with(doc, journaling, search_paths);
        let sentinel = e.cs.multi(SENTINEL);
        let meaning = if checkpoints { Meaning::Simple(Cmd::STOP, 0) } else { Meaning::Simple(Cmd::RELAX, 256) };
        e.st.write(Loc::Meaning(sentinel), meaning, LEVEL_ONE);
        if let InputLevel::File(f) = &mut e.cur {
            f.buf = JOB.chars().map(|c| c as u32).collect();
            f.state = LineState::NewLine;
            let elc = e.st.eqtb.int(codes::END_LINE_CHAR_CODE);
            Engine::firm_up_line(f, elc, !(0..=255).contains(&elc));
        }
        e.first_line = JOB.to_string();
        e.out.selector = Selector::NO_PRINT;
        e.start_input()?;
        Ok(Driver { e, sentinel })
    }

    pub fn run_segment(&mut self) -> R<bool> {
        self.e.main_control()?;
        Ok(self.e.cur_cs == Some(self.sentinel))
    }

    pub fn finish(&mut self) -> R<()> {
        self.e.final_cleanup()?;
        self.e.close_files_and_terminate();
        Ok(())
    }

    pub fn assert_quiescent(&self) {
        assert_eq!(self.e.cur_level, LEVEL_ONE, "a checkpoint is taken outside every group");
        assert!(self.e.cond_stack.is_empty(), "a checkpoint is taken outside every conditional");
        assert!(self.e.param_stack.is_empty(), "a checkpoint is taken outside every macro");
        assert_eq!(self.e.input_stack.len(), 1, "a checkpoint is taken while only the benchmark file is open");
        assert!(matches!(self.e.cur, InputLevel::File(_)), "a checkpoint is taken while reading the benchmark file");
    }

    pub fn mark(&mut self) -> Mark {
        self.assert_quiescent();
        let InputLevel::File(f) = &self.e.cur else { unreachable!() };
        let input = InputMark { level: clone_file_level(f), line: self.e.line };
        let cp = self.e.st.checkpoint();
        let hyph = self.e.hyphenation.checkpoint();
        let hyph_hash = self.e.hyphenation.hash();
        Mark { journal_len: cp.journal_len(), cp, save_hash: self.e.save.hash(), input, hyph, hyph_hash }
    }

    pub fn restore(&mut self, m: &Mark) {
        self.e.st.restore(&m.cp);
        self.e.sync_fonts_with_state();
        self.e.hyphenation.restore(&m.hyph);
        self.e.cur = InputLevel::File(Box::new(clone_file_level(&m.input.level)));
        self.e.line = m.input.line;
    }
}

pub struct JournalSummary {
    pub entries: usize,
    pub entry_bytes: usize,
    pub retained_tokens: usize,
    pub by_kind: [usize; 6],
}

pub fn summarize_journal(entries: &[fastex_core::state::JournalEntry]) -> JournalSummary {
    let mut by_kind = [0usize; 6];
    let mut retained_tokens = 0;
    for e in entries {
        let k = match &e.old {
            Value::Int(_) => 0,
            Value::Glue(_) => 1,
            Value::Meaning(Meaning::Simple(..)) => 2,
            Value::Meaning(Meaning::Macro(m)) => {
                if Rc::strong_count(m) == 1 {
                    retained_tokens += m.toks.len();
                }
                3
            }
            Value::Toks(t) => {
                if let Some(t) = t
                    && Rc::strong_count(&t.toks) == 1
                {
                    retained_tokens += t.toks.len();
                }
                4
            }
            Value::Box(_) | Value::Shape(_) | Value::Str(_) => 5,
        };
        by_kind[k] += 1;
    }
    JournalSummary {
        entries: entries.len(),
        entry_bytes: entries.len() * std::mem::size_of::<fastex_core::state::JournalEntry>(),
        retained_tokens,
        by_kind,
    }
}
