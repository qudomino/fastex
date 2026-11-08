//! Builds with fastex's own engine, in process. The engine is not `Send`, so it
//! lives on a thread of its own, which also keeps the formats it has loaded and one
//! engine per format: each build restores that engine to the checkpoint taken when
//! it was started from the format, which undoes only what the previous build changed.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::codes::PDF_OUTPUT_CODE;
use fastex_core::engine::{Engine as Tex, History, Interaction};
use fastex_core::format::Format as Dumped;
use fastex_core::input::FileSystem;
use fastex_core::state::{LEVEL_ONE, Loc};
use fastex_display::Page;
use fastex_display::spans::SpanTable;
use fastex_font::FontStore;

use crate::engine::Format;

/// The `.ini` file TeX Live's fmtutil builds each format from.
pub fn ini_file(format: Format) -> &'static str {
    match format {
        Format::Plain => "pdfetex.ini",
        Format::Latex => "pdflatex.ini",
    }
}

/// The program name TeX Live runs each format as, which selects the kpathsea
/// search paths (`TEXINPUTS.pdflatex` and the like) and names the program in
/// pdfTeX warnings.
pub fn progname(format: Format) -> &'static str {
    match format {
        Format::Plain => "pdftex",
        Format::Latex => "pdflatex",
    }
}

/// The `-translate-file` TeX Live's fmtutil.cnf gives every pdfTeX format, which
/// makes characters 128-255 print as themselves in logs and `\write` files.
pub const TRANSLATE_FILE: &str = "cp227.tcx";

/// Log messages by which fastex reports a construct it does not implement yet, or
/// an internal inconsistency.
const UNSUPPORTED: &[&str] = &["fastex does not ", "not supported yet", "not implemented yet", "This can't happen"];

/// The first error in `log` that reports a missing engine feature, with the line it occurred on.
pub fn unsupported_feature(log: &str) -> Option<String> {
    let mut lines = log.lines();
    while let Some(line) = lines.next() {
        if line.starts_with("! ") && UNSUPPORTED.iter().any(|m| line.contains(m)) {
            let place = lines.find(|l| l.starts_with("l.") || l.starts_with("<")).unwrap_or("");
            let count = log.lines().filter(|l| *l == line).count();
            let times = if count > 1 { format!(", {count} times") } else { String::new() };
            return Some(format!("{} [{}{times}]", line.trim_start_matches("! "), place.trim_end()));
        }
    }
    None
}

pub struct Job {
    pub dir: PathBuf,
    /// The root document's name relative to `dir`, as pdfTeX would be given it.
    pub main: String,
    pub buffers: Vec<(PathBuf, Arc<str>)>,
    pub format: Format,
    pub store: FontStore,
}

#[derive(Debug)]
pub enum Outcome {
    Finished {
        success: bool,
    },
    Interrupted,
    /// The run hit a construct fastex does not implement.
    Unsupported(String),
    /// The format could not be made.
    FormatFailed(String),
    Panicked(String),
}

pub struct Done {
    pub store: FontStore,
    pub pages: Vec<Page>,
    pub log: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub outcome: Outcome,
    /// How long the format took to make, when this build had to make it.
    pub format_load: Option<Duration>,
    /// Starting the engine from the format, with the buffers overlaid.
    pub start: Duration,
    /// The run itself, including the display list built at each `\shipout`.
    pub run: Duration,
    /// The source positions behind the pages' span ids, when the engine records them;
    /// relative paths are relative to the job's `dir`.
    pub spans: Option<SpanTable>,
}

/// A handle on the engine thread.
pub struct FastexEngine {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    interrupt: Arc<AtomicBool>,
}

impl FastexEngine {
    /// Starts the engine thread; formats are made in `scratch`, an empty directory,
    /// so that no project file shadows a format source.
    pub fn start(scratch: PathBuf) -> Result<FastexEngine> {
        let (jobs, incoming) = crossbeam_channel::unbounded::<Job>();
        let (finished, done) = crossbeam_channel::unbounded();
        let interrupt = Arc::new(AtomicBool::new(false));
        let flag = interrupt.clone();
        std::thread::Builder::new()
            .name("fastex-engine".to_string())
            .stack_size(256 << 20)
            .spawn(move || {
                let mut worker =
                    Worker { scratch, formats: HashMap::new(), engines: HashMap::new(), writes: HashMap::new() };
                for job in incoming {
                    if finished.send(worker.build(job, &flag)).is_err() {
                        return;
                    }
                }
            })
            .context("cannot start the engine thread")?;
        Ok(FastexEngine { jobs, done, interrupt })
    }

    /// Runs `job`, interrupting it once `cancelled` returns true; the reply carries
    /// the font store back.
    pub fn build(&self, job: Job, cancelled: &dyn Fn() -> bool) -> Result<Done> {
        self.interrupt.store(false, Ordering::Relaxed);
        if self.jobs.send(job).is_err() {
            bail!("the engine thread has stopped");
        }
        loop {
            match self.done.recv_timeout(Duration::from_millis(2)) {
                Ok(done) => return Ok(done),
                Err(RecvTimeoutError::Timeout) => {
                    if cancelled() {
                        self.interrupt.store(true, Ordering::Relaxed);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => bail!("the engine thread has stopped"),
            }
        }
    }
}

enum Loaded {
    Ready(Dumped),
    Failed(String),
}

struct Worker {
    scratch: PathBuf,
    formats: HashMap<Format, Loaded>,
    engines: HashMap<Format, (Tex, EngineCheckpoint)>,
    writes: HashMap<PathBuf, Vec<(String, Rc<[u8]>)>>,
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_string())
}

fn dump(format: Format, scratch: &Path) -> Loaded {
    let ini = ini_file(format);
    let mut engine = Tex::new(FileSystem::with_progname(scratch, progname(format)));
    engine.interaction = Interaction::Nonstop;
    engine.st.journaling = false;
    if let Err(e) = engine.read_tcx_file(TRANSLATE_FILE) {
        return Loaded::Failed(format!("{ini}: {e}"));
    }
    let dumped = catch_unwind(AssertUnwindSafe(|| engine.dump_format(ini)));
    let log = String::from_utf8_lossy(&engine.out.log).into_owned();
    let log_file = scratch.join(format!("{}.log", ini.trim_end_matches(".ini")));
    let _ = std::fs::write(&log_file, &log);
    let failed = |reason: String| {
        let feature =
            unsupported_feature(&log).map(|f| format!("; the first missing feature: {f}")).unwrap_or_default();
        Loaded::Failed(format!("{ini}: {reason}{feature}; its log is {}", log_file.display()))
    };
    match dumped {
        Ok(Ok(format)) => match unsupported_feature(&log) {
            None => Loaded::Ready(format),
            Some(_) => failed("the format was made despite errors from missing engine features".to_string()),
        },
        Ok(Err(error)) => failed(error.to_string()),
        Err(payload) => failed(format!("the engine panicked: {}", panic_message(payload.as_ref()))),
    }
}

fn errors_in(log: &str) -> Vec<String> {
    log.lines().filter(|l| l.starts_with("! ")).take(20).map(str::to_string).collect()
}

impl Worker {
    fn build(&mut self, job: Job, interrupt: &Arc<AtomicBool>) -> Done {
        let format_started = Instant::now();
        let mut format_load = None;
        if !self.formats.contains_key(&job.format) {
            let loaded = dump(job.format, &self.scratch);
            format_load = Some(format_started.elapsed());
            self.formats.insert(job.format, loaded);
        }
        let mut done = Done {
            store: job.store,
            pages: Vec::new(),
            log: String::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            outcome: Outcome::Finished { success: false },
            format_load,
            start: Duration::ZERO,
            run: Duration::ZERO,
            spans: None,
        };
        let format = match &self.formats[&job.format] {
            Loaded::Ready(format) => format,
            Loaded::Failed(reason) => {
                done.outcome = Outcome::FormatFailed(reason.clone());
                return done;
            }
        };
        let started = Instant::now();
        let main_path = job.dir.join(&job.main);
        let mut fs = FileSystem::with_progname(&job.dir, progname(job.format));
        for (name, data) in self.writes.get(&main_path).into_iter().flatten() {
            fs.add_overlay(format!("./{name}"), data.clone());
        }
        for (path, text) in &job.buffers {
            let data: Rc<[u8]> = Rc::from(text.as_bytes());
            if let Ok(relative) = path.strip_prefix(&job.dir) {
                fs.add_overlay(format!("./{}", relative.display()), data.clone());
            }
            fs.add_overlay(path.to_string_lossy().into_owned(), data);
        }
        let reused = self.engines.remove(&job.format);
        let (mut engine, start) = match reused {
            Some((mut engine, start)) => {
                engine.restart_with(&start, fs).expect("a checkpoint taken before the job starts has no files open");
                (engine, start)
            }
            None => {
                let mut engine = Tex::from_format(format, fs);
                engine.interaction = Interaction::Nonstop;
                engine.st.write(Loc::IntPar(PDF_OUTPUT_CODE as u16), 0i32, LEVEL_ONE);
                let start = engine.checkpoint();
                (engine, start)
            }
        };
        engine.set_interrupt(interrupt.clone());
        engine.enable_display(std::mem::take(&mut done.store));
        done.start = started.elapsed();
        let ran = catch_unwind(AssertUnwindSafe(|| engine.run(&job.main)));
        done.run = started.elapsed() - done.start;
        done.log = String::from_utf8_lossy(&engine.out.log).into_owned();
        done.warnings = engine.display_warnings();
        done.spans = engine.spans.enabled.then(|| engine.span_table());
        if let Some(display) = engine.display.take() {
            done.store = display.store;
            done.pages = display.pages;
        }
        done.errors = errors_in(&done.log);
        let panicked = ran.is_err();
        done.outcome = match ran {
            Err(payload) => Outcome::Panicked(panic_message(payload.as_ref())),
            Ok(_) if interrupt.load(Ordering::Relaxed) && engine.history == History::FatalErrorStop => {
                Outcome::Interrupted
            }
            Ok(_) => match unsupported_feature(&done.log) {
                Some(feature) => Outcome::Unsupported(feature),
                None => {
                    self.writes.insert(main_path, engine.written.clone());
                    Outcome::Finished { success: engine.history <= History::WarningIssued }
                }
            },
        };
        if !panicked {
            self.engines.insert(job.format, (engine, start));
        }
        done
    }
}
