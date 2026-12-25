//! Builds with fastex's own engine, in process. The engine is not `Send`, so it
//! lives on a thread of its own, which also keeps the formats it has loaded and the
//! engines for each format, which build incrementally (see [`crate::incremental`]).

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use fastex_core::display::PageSink;
use fastex_core::engine::{Engine as Tex, Interaction, Unsupported};
use fastex_core::format::Format as Dumped;
use fastex_core::input::FileSystem;
use fastex_display::Page;
use fastex_display::spans::SpanTable;
use fastex_font::FontStore;
use fastex_lsp::Cancel;
use fastex_lsp::format::Format;
use fastex_lsp::trials::Trials;

use crate::bibliography::{NamedFile, Traces};
use crate::incremental::{Requests, Sessions};
use crate::language::{FormatSites, format_sites};
use crate::trials::{EngineTrials, Request, Waiting};
use fastex_lsp::analysis::Analysis;

/// The `-translate-file` TeX Live's fmtutil.cnf gives every pdfTeX format, which
/// makes characters 128-255 print as themselves in logs and `\write` files.
pub const TRANSLATE_FILE: &str = "cp227.tcx";

/// The first construct in `unsupported` that fastex does not implement, with its
/// line and how often the run met it.
pub fn describe_unsupported(unsupported: &[Unsupported]) -> Option<String> {
    let first = unsupported.first()?;
    let count = unsupported.iter().filter(|u| u.what == first.what).count();
    let times = if count > 1 { format!(", {count} times") } else { String::new() };
    Some(format!("{} [line {}{times}]", first.what, first.line))
}

pub struct Job {
    pub dir: PathBuf,
    /// The root document's name relative to `dir`, as pdfTeX would be given it.
    pub main: String,
    pub buffers: Vec<(PathBuf, Arc<str>)>,
    pub format: Format,
    /// The directory the job's files are written to and first looked for in, relative to
    /// `dir`; `dir` itself when unset.
    pub output_directory: Option<String>,
    /// The `.bbl` files made for the document, by the names it reads them under. They
    /// take precedence over the buffers and the files on disk.
    pub bibliographies: Vec<NamedFile>,
    pub store: FontStore,
    /// Gets each page of the document as soon as it is made.
    pub on_page: Option<PageSink>,
    /// Record the run for the language server.
    pub language: bool,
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
    pub pages: Vec<Arc<Page>>,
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
    pub spans: Option<Arc<SpanTable>>,
    /// How much of the document the build re-ran, and where its time went.
    pub incremental: Option<String>,
    /// What the build leaves for the bibliography and the next build, unless it ended early.
    pub traces: Option<Traces>,
}

impl Done {
    pub fn with_store(store: FontStore) -> Done {
        Done {
            store,
            pages: Vec::new(),
            log: String::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            outcome: Outcome::Finished { success: false },
            format_load: None,
            start: Duration::ZERO,
            run: Duration::ZERO,
            spans: None,
            incremental: None,
            traces: None,
        }
    }
}

pub enum Message {
    Job(Job),
    Idle(FontStore),
    Export(Sender<Option<Analysis>>),
    Written(PathBuf, Sender<Vec<(String, Vec<u8>)>>),
    Try(Request),
}

/// Gives the files the engine wrote, which it keeps in memory.
pub struct WrittenFiles {
    jobs: Sender<Message>,
}

impl WrittenFiles {
    /// The files the builds of the root document `main` left for the next one, by name;
    /// none when there was no build, or when `cancelled` returns true before a running one ends.
    pub fn of(&self, main: &Path, cancelled: &dyn Fn() -> bool) -> Vec<(String, Vec<u8>)> {
        let (reply, answer) = crossbeam_channel::bounded(1);
        if self.jobs.send(Message::Written(main.to_path_buf(), reply)).is_err() {
            return Vec::new();
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(2)) {
                Ok(written) => return written,
                Err(RecvTimeoutError::Timeout) if !cancelled() => {}
                Err(_) => return Vec::new(),
            }
        }
    }
}

/// A handle on the engine thread.
pub struct FastexEngine {
    jobs: Sender<Message>,
    done: Receiver<Done>,
    requests: Requests,
    /// Set before a build or an export is sent to the engine thread, which ends a trial.
    wanted: Arc<AtomicBool>,
}

impl FastexEngine {
    /// Starts the engine thread; formats are made in `scratch`, an empty directory,
    /// so that no project file shadows a format source.
    pub fn start(scratch: PathBuf) -> Result<FastexEngine> {
        let (jobs, incoming) = crossbeam_channel::unbounded::<Message>();
        let (finished, done) = crossbeam_channel::unbounded();
        let requests = Requests::default();
        let asked = requests.clone();
        let wanted = Arc::new(AtomicBool::new(false));
        let stop_trial = wanted.clone();
        std::thread::Builder::new()
            .name("fastex-engine".to_string())
            .stack_size(256 << 20)
            .spawn(move || {
                let sessions = Sessions::new(scratch.clone());
                let mut worker =
                    Worker { scratch, saved_formats: saved_formats_dir(), formats: HashMap::new(), sessions };
                let mut idle_store = None;
                let mut trials = Waiting::default();
                loop {
                    let wanted = stop_trial.load(Ordering::Relaxed);
                    let has_idle_work = !trials.is_empty() || worker.sessions.has_idle_work();
                    let message = match &mut idle_store {
                        Some(store) if has_idle_work && !wanted => match incoming.try_recv() {
                            Ok(message) => message,
                            Err(TryRecvError::Empty) => {
                                if trials.is_empty() {
                                    worker.sessions.work_while_idle(store);
                                } else {
                                    trials.answer_next(|command, meaning| {
                                        worker.sessions.try_out(command, meaning, &stop_trial)
                                    });
                                }
                                continue;
                            }
                            Err(TryRecvError::Disconnected) => return,
                        },
                        _ => match incoming.recv() {
                            Ok(message) => message,
                            Err(_) => return,
                        },
                    };
                    match message {
                        Message::Idle(store) => idle_store = Some(store),
                        Message::Try(request) => trials.push(request),
                        Message::Written(main, reply) => {
                            let _ = reply.send(worker.sessions.carried_by(&main));
                        }
                        Message::Export(reply) => {
                            stop_trial.store(false, Ordering::Relaxed);
                            let store = idle_store.as_ref();
                            let analysis =
                                catch_unwind(AssertUnwindSafe(|| worker.sessions.export(&asked.stop, store)));
                            let _ = reply.send(analysis.unwrap_or_else(|payload| {
                                eprintln!(
                                    "fastex: recording the build for the language server panicked: {}",
                                    panic_message(payload.as_ref())
                                );
                                None
                            }));
                        }
                        Message::Job(mut job) => {
                            stop_trial.store(false, Ordering::Relaxed);
                            if let Some(store) = idle_store.take() {
                                job.store = store;
                            }
                            if finished.send(worker.build(job, &asked)).is_err() {
                                return;
                            }
                        }
                    }
                }
            })
            .context("cannot start the engine thread")?;
        Ok(FastexEngine { jobs, done, requests, wanted })
    }

    /// Runs `job`, interrupting it as `cancelled` says; the reply carries the font
    /// store back.
    pub fn build(&self, job: Job, cancelled: &dyn Fn() -> Cancel) -> Result<Done> {
        self.requests.newer_edit.store(false, Ordering::Relaxed);
        self.requests.stop.store(false, Ordering::Relaxed);
        self.wanted.store(true, Ordering::Relaxed);
        if self.jobs.send(Message::Job(job)).is_err() {
            bail!("the engine thread has stopped");
        }
        loop {
            match self.done.recv_timeout(Duration::from_millis(2)) {
                Ok(done) => return Ok(done),
                Err(RecvTimeoutError::Timeout) => {
                    let cancel = cancelled();
                    if cancel == Cancel::AtOnce {
                        self.requests.stop.store(true, Ordering::Relaxed);
                    }
                    if cancel != Cancel::No {
                        self.requests.newer_edit.store(true, Ordering::Relaxed);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => bail!("the engine thread has stopped"),
            }
        }
    }

    pub fn written_files(&self) -> WrittenFiles {
        WrittenFiles { jobs: self.jobs.clone() }
    }

    /// Lends the engine thread the font store until the next build, so that while
    /// no build is waiting it can run on past the last cut-off and checkpoint the
    /// rest of the document (see [`crate::incremental`]). The next build's reply
    /// returns the store, whatever store its job carries.
    pub fn idle(&self, store: FontStore) {
        let _ = self.jobs.send(Message::Idle(store));
    }

    /// The language server's analysis of the last build, when it recorded one.
    /// Gives up once `cancelled` returns true, so that a waiting build is not
    /// held up.
    pub fn export(&self, cancelled: &dyn Fn() -> bool) -> Option<Analysis> {
        self.requests.stop.store(false, Ordering::Relaxed);
        self.wanted.store(true, Ordering::Relaxed);
        let (reply, answer) = crossbeam_channel::bounded(1);
        self.jobs.send(Message::Export(reply)).ok()?;
        loop {
            match answer.recv_timeout(Duration::from_millis(2)) {
                Ok(analysis) => {
                    let trials: Arc<dyn Trials> = Arc::new(EngineTrials { jobs: self.jobs.clone() });
                    return analysis.map(|analysis| Analysis { trials: Some(trials), ..analysis });
                }
                Err(RecvTimeoutError::Timeout) => {
                    if cancelled() {
                        self.requests.stop.store(true, Ordering::Relaxed);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

pub(crate) enum Loaded {
    Ready(Box<Dumped>, Arc<FormatSites>),
    Failed(String),
}

struct Worker {
    scratch: PathBuf,
    saved_formats: Option<PathBuf>,
    formats: HashMap<Format, Loaded>,
    sessions: Sessions,
}

pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_string())
}

/// Where formats are saved between runs: `$FASTEX_FORMAT_CACHE`, which an empty value
/// turns off, or else `fastex/formats` in the user's cache directory.
fn saved_formats_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FASTEX_FORMAT_CACHE") {
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
    let cache = match std::env::var_os("XDG_CACHE_HOME").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            if cfg!(target_os = "macos") { home.join("Library/Caches") } else { home.join(".cache") }
        }
    };
    Some(cache.join("fastex/formats"))
}

/// The saved format's file, named by the format and the engine build, so that builds
/// of fastex side by side keep their own.
fn saved_format_path(dir: &Path, format: Format) -> PathBuf {
    let build = fastex_core::format::engine_build();
    dir.join(format!("{}-{:016x}.fmt", format.progname(), build.0))
}

fn load_saved(format: Format, scratch: &Path, path: &Path) -> Option<Dumped> {
    let bytes = std::fs::read(path).ok()?;
    match Dumped::load(&bytes, &FileSystem::with_progname(scratch, format.progname())) {
        Ok(loaded) => Some(loaded),
        Err(e) => {
            eprintln!("fastex: not using the saved format {}: {e}", path.display());
            None
        }
    }
}

fn save(format: &Dumped, path: &Path) {
    let saved = format.save().map_err(|e| e.to_string()).and_then(|bytes| {
        let dir = path.parent().expect("a saved format's path has a directory");
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let partial = path.with_extension(format!("fmt.{}", std::process::id()));
        std::fs::write(&partial, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&partial, path).map_err(|e| e.to_string())
    });
    if let Err(e) = saved {
        eprintln!("fastex: cannot save the format to {}: {e}", path.display());
    }
}

pub(crate) fn load_or_dump(format: Format, scratch: &Path, saved: Option<&Path>) -> Loaded {
    let path = saved.map(|dir| saved_format_path(dir, format));
    if let Some(loaded) = path.as_deref().and_then(|p| load_saved(format, scratch, p)) {
        let sites = path.as_deref().map(load_sites).unwrap_or_default();
        return Loaded::Ready(Box::new(loaded), Arc::new(sites));
    }
    let made = dump(format, scratch);
    if let (Loaded::Ready(dumped, sites), Some(path)) = (&made, &path) {
        save(dumped, path);
        save_sites(sites, path);
    }
    made
}

/// Where a saved format's definition sites are kept, beside it.
fn sites_path(format: &Path) -> PathBuf {
    format.with_extension("sites.json")
}

fn save_sites(sites: &FormatSites, format: &Path) {
    let rows: Vec<(&str, &Path, u32, u32)> =
        sites.iter().map(|(name, (path, line, column))| (&**name, path.as_path(), *line, *column)).collect();
    let written = serde_json::to_vec(&rows).map_err(|e| e.to_string()).and_then(|bytes| {
        let path = sites_path(format);
        let partial = path.with_extension(format!("json.{}", std::process::id()));
        std::fs::write(&partial, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&partial, &path).map_err(|e| e.to_string())
    });
    if let Err(e) = written {
        eprintln!("fastex: cannot save where the format defined its commands: {e}");
    }
}

/// The definition sites saved beside a format, or none when they are missing.
fn load_sites(format: &Path) -> FormatSites {
    let Ok(bytes) = std::fs::read(sites_path(format)) else { return FormatSites::new() };
    let rows: Vec<(String, PathBuf, u32, u32)> = serde_json::from_slice(&bytes).unwrap_or_default();
    rows.into_iter().map(|(name, path, line, column)| (Arc::from(name), (path, line, column))).collect()
}

fn dump(format: Format, scratch: &Path) -> Loaded {
    let ini = format.ini_file();
    let mut engine = Tex::new(FileSystem::with_progname(scratch, format.progname()));
    engine.interaction = Interaction::Nonstop;
    engine.st.journaling = false;
    engine.prov.enabled = true;
    if let Err(e) = engine.read_tcx_file(TRANSLATE_FILE) {
        return Loaded::Failed(format!("{ini}: {e}"));
    }
    let dumped = catch_unwind(AssertUnwindSafe(|| engine.dump_format(ini)));
    let log = String::from_utf8_lossy(&engine.out.log).into_owned();
    let log_file = scratch.join(format!("{}.log", ini.trim_end_matches(".ini")));
    let _ = std::fs::write(&log_file, &log);
    let missing = describe_unsupported(&engine.unsupported);
    let failed = |reason: String| {
        let feature = missing.as_ref().map(|f| format!("; the first missing feature: {f}")).unwrap_or_default();
        Loaded::Failed(format!("{ini}: {reason}{feature}; its log is {}", log_file.display()))
    };
    match dumped {
        Ok(Ok(format)) => match missing {
            None => Loaded::Ready(Box::new(format), Arc::new(format_sites(&mut engine, scratch))),
            Some(_) => failed("the format was made despite errors from missing engine features".to_string()),
        },
        Ok(Err(error)) => failed(error.to_string()),
        Err(payload) => failed(format!("the engine panicked: {}", panic_message(payload.as_ref()))),
    }
}

pub(crate) fn errors_in(log: &str) -> Vec<String> {
    log.lines().filter(|l| l.starts_with("! ")).take(20).map(str::to_string).collect()
}

impl Worker {
    fn build(&mut self, mut job: Job, requests: &Requests) -> Done {
        let format_started = Instant::now();
        let mut format_load = None;
        if !self.formats.contains_key(&job.format) {
            let loaded = load_or_dump(job.format, &self.scratch, self.saved_formats.as_deref());
            format_load = Some(format_started.elapsed());
            self.formats.insert(job.format, loaded);
        }
        let mut done = Done { format_load, ..Done::with_store(std::mem::take(&mut job.store)) };
        let (format, sites) = match &self.formats[&job.format] {
            Loaded::Ready(format, sites) => (format, sites),
            Loaded::Failed(reason) => {
                done.outcome = Outcome::FormatFailed(reason.clone());
                return done;
            }
        };
        self.sessions.build(&mut job, format, sites, requests, &mut done);
        done
    }
}
