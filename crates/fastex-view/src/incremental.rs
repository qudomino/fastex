//! Incremental builds for the preview. Each format's engine keeps the last
//! document it built: its run, recorded with a checkpoint at every paragraph end,
//! and the files that run read. A later build of the same document applies the
//! edited buffers to the engine's files as edits, restores the latest checkpoint
//! the edits leave valid, re-runs from there and stops as soon as the state
//! matches the recorded run again, splicing the rest of the recorded output on.
//!
//! When the last run has written `.aux` or similar files that the next one would read,
//! they count as edited too. If no checkpoint precedes their reading, a second engine runs
//! the document from the start ([`SettlingRun`]). It pauses whenever another build is
//! wanted, and edits are built on the last run until the second engine's takes its place.
//!
//! Setting `FASTEX_VERIFY_INCREMENTAL=1` also builds every incremental result
//! from scratch and reports any difference as an error on the build.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::display::{DisplayOutput, PageSink};
use fastex_core::engine::{Engine as Tex, History, Interaction};
use fastex_core::files::DateTime;
use fastex_core::format::Format as Dumped;
use fastex_core::incremental::{CatchUp, HeldUp, Recorded, Recording, RerunReport, RunOutputs, first_differing_page};
use fastex_core::input::{FileRead, FileSystem, Lookup};
use fastex_display::spans::SpanTable;
use fastex_display::state::{CATALOG, ObjectTexts, Objects, read_objects};
use fastex_font::FontStore;
use fastex_lsp::analysis::{Analysis, MeaningInfo};
use fastex_lsp::format::Format;
use fastex_lsp::root::normalise;
use fastex_lsp::trials::Reply;

use crate::bibliography::Traces;
use crate::carried::{CarriedFiles, Run, bare, same};
use crate::fastex::{Done, Job, Outcome, describe_unsupported, errors_in, panic_message};
use crate::language::{Exporter, FormatSites, TypesetCache};
use crate::trials::{self, KnownTrials, Ran};

type Texts = BTreeMap<String, Rc<[u8]>>;

fn file_system(job: &Job) -> FileSystem {
    let mut fs = FileSystem::with_progname(&job.dir, job.format.progname());
    if let Some(directory) = &job.output_directory {
        fs.set_output_directory(directory);
    }
    fs
}

struct Inputs {
    texts: Texts,
    /// The names of each text whose changes are followed as edits.
    buffers: Vec<Vec<String>>,
}

impl Inputs {
    fn of(job: &Job, carried: &CarriedFiles) -> Inputs {
        let mut texts = Texts::new();
        let fs = file_system(job);
        for (name, data) in carried.iter() {
            texts.insert(fs.written_name(name), data.clone());
        }
        let mut buffers = Vec::new();
        for (name, data) in &job.bibliographies {
            let name = fs.written_name(name);
            texts.insert(name.clone(), Rc::from(&data[..]));
            buffers.push(vec![name]);
        }
        let made: Vec<PathBuf> = buffers.iter().map(|names| normalise(&job.dir.join(&names[0]))).collect();
        for (path, text) in job.buffers.iter().filter(|(path, _)| !made.contains(path)) {
            let data: Rc<[u8]> = Rc::from(text.as_bytes());
            let mut names = Vec::new();
            if let Ok(relative) = path.strip_prefix(&job.dir) {
                names.push(format!("./{}", relative.display()));
            }
            names.push(path.to_string_lossy().into_owned());
            for name in &names {
                texts.insert(name.clone(), data.clone());
            }
            buffers.push(names);
        }
        Inputs { texts, buffers }
    }

    fn file_system(&self, job: &Job) -> FileSystem {
        let mut fs = file_system(job);
        for (name, data) in &self.texts {
            fs.add_overlay(name.clone(), data.clone());
        }
        fs
    }
}

fn changed_names(from: &Texts, to: &Texts) -> Vec<String> {
    to.iter().filter(|(name, data)| !from.get(*name).is_some_and(|d| same(d, data))).map(|(n, _)| n.clone()).collect()
}

/// The single replacement that turns `old` into `new`: their common prefix and
/// suffix stay, the middle is replaced.
fn difference(old: &[u8], new: &[u8]) -> (std::ops::Range<usize>, Vec<u8>) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    (prefix..old.len() - suffix, new[prefix..new.len() - suffix].to_vec())
}

type DiskStamp = (PathBuf, Option<(SystemTime, u64)>);

fn stamp(path: &Path) -> DiskStamp {
    let meta = std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
    (path.to_path_buf(), meta)
}

/// The files on disk whose change or appearance makes the recorded run out of date.
#[derive(Default)]
struct Disk {
    read: Vec<DiskStamp>,
    /// Paths where the run would have found a file, had there been one.
    absent: BTreeSet<PathBuf>,
    /// The directories of `absent`, whose times change when a file appears in them.
    directories: Vec<DiskStamp>,
    /// Every name under which the run would have found a file, had there been one.
    looked_for: HashSet<String>,
    lookups_seen: usize,
}

impl Disk {
    fn update(&mut self, job: &Job, fs: &FileSystem, reads: &[FileRead], installed: &Texts) {
        let output = job.output_directory.as_ref().map(|d| job.dir.join(d));
        let in_project = |p: &PathBuf| p.starts_with(&job.dir) || output.as_ref().is_some_and(|o| p.starts_with(o));
        let read: BTreeSet<PathBuf> = reads
            .iter()
            .filter(|r| !installed.contains_key(&r.name))
            .map(|r| job.dir.join(&r.name))
            .filter(in_project)
            .collect();
        self.read = read.iter().map(|p| stamp(p)).collect();
        for name in fs.unused_candidates_since(self.lookups_seen) {
            let path = job.dir.join(&name);
            let installed = fs.overlay(&name).or_else(|| fs.overlay(&format!("./{name}"))).is_some();
            if !installed && !path.exists() {
                self.absent.insert(path);
            }
            self.looked_for.insert(name);
        }
        self.lookups_seen = fs.lookups_mark();
        let directories: BTreeSet<&Path> = self.absent.iter().filter_map(|p| p.parent()).collect();
        self.directories = directories.into_iter().map(stamp).collect();
    }

    fn unchanged(&self) -> bool {
        let same = |stamps: &[DiskStamp]| stamps.iter().all(|(path, before)| stamp(path).1 == *before);
        same(&self.read) && (same(&self.directories) || !self.absent.iter().any(|p| p.exists()))
    }
}

struct Document {
    dir: PathBuf,
    main: String,
    output_directory: Option<String>,
    /// The files of earlier runs that the recorded run was given.
    given: CarriedFiles,
    /// The run left files that would make the next one read something else.
    unsettled: bool,
    recorded_inputs: Texts,
    installed: Texts,
    recorded: Recorded,
    disk: Disk,
}

impl Document {
    fn of(job: &Job, given: CarriedFiles, inputs: Inputs, recorded: Recorded, disk: Disk) -> Document {
        Document {
            dir: job.dir.clone(),
            main: job.main.clone(),
            output_directory: job.output_directory.clone(),
            given,
            unsettled: false,
            recorded_inputs: inputs.texts.clone(),
            installed: inputs.texts,
            recorded,
            disk,
        }
    }

    fn is_of(&self, job: &Job) -> bool {
        self.dir == job.dir && self.main == job.main && self.output_directory == job.output_directory
    }

    /// The names of the texts that differ from those of the recorded run, or from those
    /// of an interrupted re-run after it.
    fn changed(&self, inputs: &Inputs) -> Vec<String> {
        let mut changed = changed_names(&self.recorded_inputs, &inputs.texts);
        for name in changed_names(&self.installed, &inputs.texts) {
            if !changed.contains(&name) {
                changed.push(name);
            }
        }
        changed
    }

    fn has_texts_of(&self, inputs: &Inputs) -> bool {
        let names = || inputs.texts.keys();
        self.installed.keys().eq(names()) && self.recorded_inputs.keys().eq(names())
    }

    /// The contents that the recorded run read from disk for every input without an
    /// installed text, or `None` when it did not read such a file, or found another one by
    /// its name.
    fn files_read_from_disk(&self, engine: &Tex, inputs: &Inputs) -> Option<Texts> {
        let added = inputs.texts.keys().filter(|name| !self.installed.contains_key(*name));
        let read = added.map(|name| {
            let read = self.recorded.reads.iter().find(|r| r.name == **name && !r.written)?;
            let names_another = |l: &Lookup| {
                l.key.strip_prefix("tex:").is_some_and(|key| bare(key) == bare(name))
                    && l.found.as_deref() != Some(name.as_str())
            };
            let found_another = engine.fs.lookups().iter().any(names_another);
            Some((name.clone(), read.bytes().filter(|_| !found_another)?))
        });
        read.collect()
    }

    /// Whether a run with `inputs` can go on from a checkpoint of the recorded one.
    fn can_be_rerun_with(&self, engine: &Tex, inputs: &Inputs) -> bool {
        self.files_read_from_disk(engine, inputs).is_some()
            && self.installed.keys().all(|name| inputs.texts.contains_key(name))
            && engine.has_mark_before_reading(&self.recorded, &self.changed(inputs))
    }

    /// Installs what the recorded run read from disk for the inputs that have no text
    /// installed yet, so that the input's text counts as an edit of that file.
    fn adopt(&mut self, engine: &mut Tex, job: &Job, read_from_disk: Texts) {
        if read_from_disk.is_empty() {
            return;
        }
        for (name, data) in read_from_disk {
            engine.fs.replace_base(&name, data.clone());
            self.installed.insert(name.clone(), data.clone());
            self.recorded_inputs.insert(name, data);
        }
        self.disk.update(job, &engine.fs, &self.recorded.reads, &self.installed);
    }
}

struct Session {
    engine: Tex,
    start: EngineCheckpoint,
    date: DateTime,
    seed: i32,
    document: Option<Document>,
    /// Present when the session records its runs for the language server.
    exporter: Option<Exporter>,
    known_trials: KnownTrials,
}

impl Session {
    fn new(format: &Dumped, scratch: &Path, job_format: Format, sites: Option<&FormatSites>) -> Session {
        let engine = Tex::from_format(format, FileSystem::with_progname(scratch, job_format.progname()));
        Session::around(engine, sites, None)
    }

    /// A session with an engine of its own whose runs give what those of this one do.
    fn another(&self, format: &Dumped, scratch: &Path, job_format: Format, sites: Option<&FormatSites>) -> Session {
        let mut engine = Tex::from_format(format, FileSystem::with_progname(scratch, job_format.progname()));
        engine.set_clock_and_seed(self.date, self.seed);
        engine.checks_differences = self.engine.checks_differences;
        Session::around(engine, sites, Some(&self.start))
    }

    fn around(mut engine: Tex, sites: Option<&FormatSites>, same_start: Option<&EngineCheckpoint>) -> Session {
        if let Some(spacing) = std::env::var("FASTEX_MARK_SPACING").ok().and_then(|v| v.parse().ok()) {
            engine.fix_mark_spacing(spacing);
        }
        engine.interaction = Interaction::Nonstop;
        engine.enable_display(FontStore::default());
        let exporter = sites.map(|sites| {
            engine.prov.enabled = true;
            Exporter::start(&mut engine, sites)
        });
        let (date, seed) = (engine.date, engine.random_seed);
        if let Some(same) = same_start {
            engine.start_with_hash_of(same);
        }
        let start = engine.checkpoint();
        Session { engine, start, date, seed, document: None, exporter, known_trials: KnownTrials::default() }
    }

    fn is_catching_up(&self) -> bool {
        self.document.as_ref().is_some_and(|d| d.recorded.has_idle_work())
    }

    fn display(&mut self) -> &mut DisplayOutput {
        self.engine.display.as_mut().expect("the session's engine displays its pages")
    }

    fn swap_store(&mut self, store: &mut FontStore) {
        std::mem::swap(&mut self.display().store, store);
    }

    /// Does `work` with `store` lent to the engine for its pages.
    fn with_store<T>(&mut self, store: &mut FontStore, work: impl FnOnce(&mut Session) -> T) -> T {
        self.swap_store(store);
        let done = catch_unwind(AssertUnwindSafe(|| work(self)));
        self.swap_store(store);
        done.unwrap_or_else(|payload| resume_unwind(payload))
    }

    /// As [`Session::with_store`], and hands each page over as soon as it is made. Once one
    /// has changed what is shown, the run may stop for a newer edit.
    fn showing_pages<T>(
        &mut self,
        job: &Job,
        requests: &Requests,
        store: &mut FontStore,
        work: impl FnOnce(&mut Session) -> T,
    ) -> T {
        self.display().on_page = job.on_page.clone().map(|show| requests.stop_after_a_change(show));
        let done = self.with_store(store, work);
        self.display().on_page = None;
        done
    }
}

/// A run from the start with the files that the last one left, in an engine of its own.
/// It reads the sources as they were when it began, so that edits made since take nothing
/// away from it. They are applied once it has ended.
struct SettlingRun {
    session: Session,
    given: CarriedFiles,
    inputs: Inputs,
    held_up: HeldUp,
    disk: Disk,
}

/// What the host may ask of a build.
#[derive(Clone, Default)]
pub struct Requests {
    /// A newer edit waits to be built.
    pub newer_edit: Arc<AtomicBool>,
    /// The build is to stop at once. A run looks at this only once a newer edit waits, and
    /// sets it when it has shown a changed page.
    pub stop: Arc<AtomicBool>,
}

impl Requests {
    /// Has `engine` heed the requests. Once a newer edit waits, a run may do as much more
    /// work as `last`, the last complete one, took, so that it ends unless it is much longer.
    fn apply_to(&self, engine: &mut Tex, last: Option<u64>) {
        engine.set_interrupt(self.newer_edit.clone());
        if let Some(work) = last {
            engine.set_reprieve(work, self.stop.clone());
        }
    }

    fn stop_after_a_change(&self, show: PageSink) -> PageSink {
        let stop = self.stop.clone();
        Arc::new(move |index, page, store| {
            let changed = show(index, page, store);
            stop.fetch_or(changed, Ordering::Relaxed);
            changed
        })
    }
}

/// The engines for one format.
struct Engines {
    /// Holds the run whose pages were built last.
    shown: Session,
    /// The run that is to take its place, for the same document.
    settling: Option<SettlingRun>,
    /// An engine whose run is of no more use, but still takes up memory.
    done_with: Option<Session>,
}

enum Built {
    Started,
    Edited(Box<RerunReport>),
    /// A settling run has ended; the report is that of the edits made since it began.
    Settled(Option<Box<RerunReport>>),
    Interrupted,
}

impl Built {
    fn report(&self) -> Option<&RerunReport> {
        match self {
            Built::Edited(report) | Built::Settled(Some(report)) => Some(report),
            Built::Started | Built::Settled(None) | Built::Interrupted => None,
        }
    }
}

pub struct Sessions {
    scratch: PathBuf,
    engines: HashMap<Format, Engines>,
    last: Option<Format>,
    typeset: TypesetCache,
    carried: HashMap<PathBuf, CarriedFiles>,
    /// The PDF objects that the pages of each document's last complete run refer to.
    objects: HashMap<PathBuf, ObjectTexts>,
    /// The work of each document's last run that reached the end.
    work: HashMap<PathBuf, u64>,
    verify: bool,
    catches_up: bool,
}

impl Sessions {
    pub fn new(scratch: PathBuf) -> Sessions {
        let verify = std::env::var("FASTEX_VERIFY_INCREMENTAL").is_ok_and(|v| v == "1");
        Sessions {
            scratch,
            engines: HashMap::new(),
            last: None,
            typeset: TypesetCache::default(),
            carried: HashMap::new(),
            objects: HashMap::new(),
            work: HashMap::new(),
            verify,
            catches_up: std::env::var("FASTEX_CATCH_UP").map_or(true, |v| v != "0"),
        }
    }

    /// The files the builds of the root document `main` left for the next one, by name.
    pub fn carried_by(&self, main: &Path) -> Vec<(String, Vec<u8>)> {
        let carried = self.carried.get(main).into_iter().flat_map(CarriedFiles::iter);
        carried.map(|(name, data)| (name.clone(), data.to_vec())).collect()
    }

    pub fn has_idle_work(&self) -> bool {
        let to_free = self.engines.values().any(|e| e.done_with.is_some());
        to_free || self.catches_up && self.engines.values().any(|e| e.shown.is_catching_up())
    }

    /// Frees what a run of no more use takes up, or takes the next paragraph
    /// end of the first document still catching up after a cut-off, with `store` lent to
    /// the engine for its pages.
    pub fn work_while_idle(&mut self, store: &mut FontStore) {
        if let Some(engines) = self.engines.values_mut().find(|e| e.done_with.is_some()) {
            engines.done_with = None;
            return;
        }
        let Some(session) = self.engines.values_mut().map(|e| &mut e.shown).find(|s| s.is_catching_up()) else {
            return;
        };
        session.swap_store(store);
        let Session { engine, document, .. } = session;
        let recorded = &mut document.as_mut().expect("a document catching up").recorded;
        let step = catch_unwind(AssertUnwindSafe(|| engine.catch_up(recorded)));
        session.swap_store(store);
        match step {
            Ok(CatchUp::Advanced | CatchUp::Idle | CatchUp::Finished { agrees: true }) => {}
            Ok(other) => {
                eprintln!(
                    "fastex: catching up after a cut-off found the spliced build wrong ({other:?}); \
                     the next build starts from the beginning"
                );
                session.document = None;
            }
            Err(payload) => {
                eprintln!("fastex: catching up after a cut-off panicked: {}", panic_message(payload.as_ref()));
                session.document = None;
            }
        }
    }

    /// The language server's analysis of the last document built, when its
    /// session records runs.
    /// `store` holds the fonts of the pages, for their text and outlines.
    pub fn export(&mut self, interrupt: &Arc<AtomicBool>, store: Option<&FontStore>) -> Option<Analysis> {
        let format = self.last?;
        let session = &mut self.engines.get_mut(&format)?.shown;
        let document = session.document.as_ref()?;
        let exporter = session.exporter.as_mut()?;
        let main = document.dir.join(&document.main);
        let recorded = &document.recorded;
        let log = &recorded.out.provenance;
        let mut analysis =
            exporter.export(&mut session.engine, log, &document.dir, &main, &recorded.reads, interrupt)?;
        analysis.complete = !recorded.out.fatal;
        if let Some(store) = store
            && session.engine.spans.enabled
        {
            let spans = session.engine.span_table();
            let typeset = self.typeset.view(document.dir.clone(), &recorded.out.pages, spans, store, interrupt)?;
            analysis.typeset = Some(Arc::new(typeset));
        }
        let ran = Ran { dir: &document.dir, recorded };
        let holding = trials::guarded(&mut session.engine, self.verify, |engine| {
            trials::still_holding(engine, exporter, &mut session.known_trials, &ran, interrupt)
        });
        match holding {
            Some(tried) => analysis.tried = tried,
            None => _ = self.engines.remove(&format),
        }
        Some(analysis)
    }

    /// Tries `command`, which has the meaning `meaning`, in the last document built;
    /// `stop` ends the trial.
    pub fn try_out(&mut self, command: &str, meaning: &Arc<MeaningInfo>, stop: &Arc<AtomicBool>) -> Reply {
        let verify = self.verify;
        let Some(format) = self.last else { return Reply::Nowhere };
        let Some(engines) = self.engines.get_mut(&format) else { return Reply::Nowhere };
        let Session { engine, document, exporter, known_trials, .. } = &mut engines.shown;
        let (Some(document), Some(exporter)) = (document, exporter) else { return Reply::Nowhere };
        let ran = Ran { dir: &document.dir, recorded: &document.recorded };
        let tried = trials::guarded(engine, verify, |engine| {
            trials::try_out(engine, exporter, known_trials, &ran, (command, meaning), stop)
        });
        tried.unwrap_or_else(|| {
            self.engines.remove(&format);
            Reply::Nowhere
        })
    }

    pub fn build(&mut self, job: &mut Job, format: &Dumped, sites: &FormatSites, requests: &Requests, done: &mut Done) {
        let started = Instant::now();
        let main_path = job.dir.join(&job.main);
        let last_objects = self.objects.entry(main_path.clone()).or_default();
        job.on_page = job.on_page.take().map(|show| completing_pages(show, last_objects.clone()));
        let job = &*job;
        if self.engines.get(&job.format).is_some_and(|e| e.shown.exporter.is_some() != job.language) {
            self.engines.remove(&job.format);
        }
        self.last = Some(job.format);
        let scratch = &self.scratch;
        let sites = job.language.then_some(sites);
        let engines = self.engines.entry(job.format).or_insert_with(|| Engines {
            shown: Session::new(format, scratch, job.format, sites),
            settling: None,
            done_with: None,
        });
        engines.shown.engine.checks_differences = self.verify;
        let latest = self.carried.entry(main_path.clone()).or_default();
        let another = |session: &Session| session.another(format, scratch, job.format, sites);
        let last_work = self.work.get(&main_path).copied();
        let build = || engines.build(job, latest, another, requests, last_work, &mut done.store);
        let built = catch_unwind(AssertUnwindSafe(build));
        done.start = started.elapsed();
        let built = match built {
            Ok(built) => built,
            Err(payload) => {
                self.engines.remove(&job.format);
                done.outcome = Outcome::Panicked(panic_message(payload.as_ref()));
                return;
            }
        };
        if matches!(built, Built::Interrupted) {
            done.outcome = Outcome::Interrupted;
            return;
        }
        let session = &mut engines.shown;
        let document = session.document.as_ref().expect("a recorded document");
        if !document.recorded.out.fatal {
            self.work.insert(main_path, document.recorded.work);
        }
        done.run = match &built {
            Built::Edited(report) => report.rerun + report.marking + report.compare + report.splice,
            _ => done.start,
        };
        done.start = done.start.saturating_sub(done.run);
        publish(done, &document.recorded.out, &session.engine, &built);
        complete_pages(done, &document.recorded.out, last_objects);
        if self.verify && !matches!(built, Built::Started) {
            let inputs = Inputs::of(job, &document.given);
            let fresh = catch_unwind(AssertUnwindSafe(|| from_scratch(format, job, &inputs, session, &mut done.store)));
            let problems = match fresh {
                Ok(fresh) => {
                    let out = &document.recorded.out;
                    let record = session.engine.describe_provenance(&out.provenance);
                    differences(&fresh, out, &session.engine.span_table(), &record)
                }
                Err(payload) => vec![format!("the build from scratch panicked: {}", panic_message(payload.as_ref()))],
            };
            if !problems.is_empty() {
                let message =
                    format!("the incremental build differs from a build from scratch: {}", problems.join("; "));
                eprintln!("fastex: {message}");
                done.errors.insert(0, format!("! {message}"));
                session.document = None;
            }
        }
        if let Outcome::Finished { .. } = done.outcome {
            done.traces = session.document.as_mut().and_then(|d| leave(latest, d, &session.engine.fs));
            if done.traces.as_ref().is_some_and(|t| t.settled)
                && let Some(run) = engines.settling.take()
            {
                engines.done_with = Some(run.session);
            }
        }
    }
}

/// Leaves the files of the last run for the next one. A run that a fatal error ended
/// leaves none if there are earlier ones, and no traces.
fn leave(carried: &mut CarriedFiles, document: &mut Document, fs: &FileSystem) -> Option<Traces> {
    let Recorded { reads, out, .. } = &document.recorded;
    document.unsettled = false;
    if out.fatal && !carried.is_empty() {
        return None;
    }
    *carried = document.given.clone();
    let settled = carried.update(Run {
        reads,
        looked_for: &document.disk.looked_for,
        written: &out.written,
        name_when_read: &|name| fs.written_name(name),
    });
    document.unsettled = !settled;
    let shared = |name: &str, data: &Rc<[u8]>| (name.to_string(), Arc::from(&data[..]));
    let read = reads.iter().filter(|r| r.name.ends_with(".bbl"));
    (!out.fatal).then(|| Traces {
        written: out.written.iter().filter(|w| Traces::concerns(&w.name)).map(|w| shared(&w.name, &w.data)).collect(),
        read: read.filter_map(|r| Some(shared(&r.name, &r.bytes()?))).collect(),
        settled,
    })
}

impl Engines {
    /// Builds `job`: the edits made since the last run if there are any, or else the run
    /// with the files `latest` that it left, if that would read something else. That run
    /// is a re-run of the last one, or a settling run if it has to begin at the start.
    fn build(
        &mut self,
        job: &Job,
        latest: &CarriedFiles,
        another: impl FnOnce(&Session) -> Session,
        requests: &Requests,
        last_work: Option<u64>,
        store: &mut FontStore,
    ) -> Built {
        requests.apply_to(&mut self.shown.engine, last_work);
        let Session { engine, document, .. } = &mut self.shown;
        let last = document.as_mut().filter(|d| d.is_of(job) && d.disk.unchanged());
        let Some(document) = last else { return self.start(job, latest, requests, last_work, store) };
        let mut inputs = Inputs::of(job, &document.given);
        let edited = !document.has_texts_of(&inputs) || !document.changed(&inputs).is_empty();
        if document.unsettled && !edited {
            inputs = Inputs::of(job, latest);
            if !document.can_be_rerun_with(engine, &inputs) {
                return self.settle(job, latest, another, requests, last_work, store);
            }
            document.given = latest.clone();
        }
        match self.shown.showing_pages(job, requests, store, |shown| rebuild(shown, job, &inputs)) {
            Rebuilt::Done(report) => Built::Edited(report),
            Rebuilt::Interrupted => Built::Interrupted,
            Rebuilt::NeedsRunFromStart => self.start(job, latest, requests, last_work, store),
        }
    }

    fn start(
        &mut self,
        job: &Job,
        given: &CarriedFiles,
        requests: &Requests,
        last_work: Option<u64>,
        store: &mut FontStore,
    ) -> Built {
        self.settling = None;
        requests.apply_to(&mut self.shown.engine, last_work);
        let Session { engine, start, document, .. } = &mut self.shown;
        *document = None;
        let inputs = Inputs::of(job, given);
        engine.restart_with(start, inputs.file_system(job)).expect(NO_FILES_OPEN);
        let recorded = self.shown.showing_pages(job, requests, store, |shown| shown.engine.run_recorded(&job.main));
        let Some(recorded) = recorded else { return Built::Interrupted };
        let mut disk = Disk::default();
        disk.update(job, &self.shown.engine.fs, &recorded.reads, &inputs.texts);
        self.shown.document = Some(Document::of(job, given.clone(), inputs, recorded, disk));
        Built::Started
    }

    /// Goes on with the settling run, or begins one with `latest`, until it ends or
    /// another build is wanted.
    fn settle(
        &mut self,
        job: &Job,
        latest: &CarriedFiles,
        another: impl FnOnce(&Session) -> Session,
        requests: &Requests,
        last_work: Option<u64>,
        store: &mut FontStore,
    ) -> Built {
        let (mut session, given, inputs, mut disk, recording) = match self.settling.take() {
            Some(SettlingRun { mut session, given, inputs, held_up, disk }) if disk.unchanged() => {
                session.engine.set_pause_request(Some(requests.newer_edit.clone().into()));
                let recording = session.with_store(store, |s| s.engine.go_on_recording(held_up));
                (session, given, inputs, disk, recording)
            }
            out_of_date => {
                let free = out_of_date.map(|run| run.session).or_else(|| self.done_with.take());
                let mut session = free.unwrap_or_else(|| another(&self.shown));
                session.document = None;
                session.engine.interrupt = None;
                session.engine.set_pause_request(Some(requests.newer_edit.clone().into()));
                let inputs = Inputs::of(job, latest);
                session.engine.restart_with(&session.start, inputs.file_system(job)).expect(NO_FILES_OPEN);
                let recording = session.with_store(store, |s| s.engine.start_recording(&job.main));
                (session, latest.clone(), inputs, Disk::default(), recording)
            }
        };
        let recorded = match recording {
            Recording::Finished(recorded) => *recorded,
            Recording::HeldUp(held_up) => {
                disk.update(job, &session.engine.fs, &session.engine.fs.reads_since(0), &inputs.texts);
                self.settling = Some(SettlingRun { session, given, inputs, held_up, disk });
                return Built::Interrupted;
            }
            Recording::Interrupted => unreachable!("the engine of a settling run is only asked to pause"),
        };
        disk.update(job, &session.engine.fs, &recorded.reads, &inputs.texts);
        session.engine.set_pause_request(None);
        requests.apply_to(&mut session.engine, last_work);
        let now = Inputs::of(job, &given);
        session.document = Some(Document::of(job, given, inputs, recorded, disk));
        self.done_with = Some(std::mem::replace(&mut self.shown, session));
        match self.shown.showing_pages(job, requests, store, |shown| rebuild(shown, job, &now)) {
            Rebuilt::Done(report) => Built::Settled(report.restored.is_some().then_some(report)),
            Rebuilt::Interrupted => Built::Interrupted,
            Rebuilt::NeedsRunFromStart => self.start(job, latest, requests, last_work, store),
        }
    }
}

const NO_FILES_OPEN: &str = "a checkpoint taken before any job has no files open";

enum Rebuilt {
    Done(Box<RerunReport>),
    Interrupted,
    NeedsRunFromStart,
}

/// Applies the edits in `inputs` to the document of `session`.
fn rebuild(session: &mut Session, job: &Job, inputs: &Inputs) -> Rebuilt {
    try_rebuild(session, job, inputs).unwrap_or(Rebuilt::NeedsRunFromStart)
}

fn try_rebuild(session: &mut Session, job: &Job, inputs: &Inputs) -> Option<Rebuilt> {
    let doc = session.document.as_mut()?;
    let read_from_disk = doc.files_read_from_disk(&session.engine, inputs)?;
    doc.adopt(&mut session.engine, job, read_from_disk);
    if !doc.has_texts_of(inputs) {
        return None;
    }
    let changed = doc.changed(inputs);
    let engine = &mut session.engine;
    for name in changed_names(&doc.installed, &inputs.texts) {
        if inputs.buffers.iter().any(|names| names.contains(&name)) {
            continue;
        }
        engine.fs.replace_base(&name, inputs.texts[&name].clone());
        let text = inputs.texts[&name].clone();
        doc.installed.insert(name, text);
    }
    for names in &inputs.buffers {
        let new = &inputs.texts[&names[0]];
        if same(&doc.installed[&names[0]], new) {
            continue;
        }
        let (range, text) = difference(&doc.installed[&names[0]], new);
        engine.fs.apply_edit(&names[0], range, &text).ok()?;
        for name in names {
            let now = engine.fs.overlay(name).map_or_else(|| new.clone(), |text| text.bytes());
            doc.installed.insert(name.clone(), now);
        }
    }
    if changed.is_empty() {
        return Some(Rebuilt::Done(Box::default()));
    }
    let report = engine.rerun_recorded(&mut doc.recorded, &changed);
    if report.interrupted {
        return Some(Rebuilt::Interrupted);
    }
    report.restored?;
    doc.recorded_inputs = doc.installed.clone();
    doc.disk.update(job, &engine.fs, &doc.recorded.reads, &doc.installed);
    Some(Rebuilt::Done(Box::new(report)))
}

fn publish(done: &mut Done, out: &RunOutputs, engine: &Tex, built: &Built) {
    done.pages = out.pages.clone();
    done.log = String::from_utf8_lossy(&out.log).into_owned();
    done.warnings = engine.display_warnings();
    done.spans = engine.spans.enabled.then(|| Arc::new(engine.span_table()));
    done.errors = errors_in(&done.log);
    done.incremental = Some(match (built, built.report()) {
        (_, None) => "built from the start".to_string(),
        (Built::Settled(_), Some(r)) => format!("built from the start, then {}", describe(r)),
        (_, Some(r)) => describe(r),
    });
    done.outcome = match describe_unsupported(&out.unsupported) {
        Some(feature) => Outcome::Unsupported(feature),
        None => Outcome::Finished { success: out.history <= History::WarningIssued && !out.fatal },
    };
}

/// Reads from the objects of the last complete run what a run that a fatal error ended did
/// not come to write, such as the opacities that TikZ defines at the end of the document.
fn complete_pages(done: &mut Done, out: &RunOutputs, last: &mut ObjectTexts) {
    if !out.fatal {
        last.clone_from(&out.objects_of_pages);
        return;
    }
    let mut content = |number| match number {
        CATALOG => last.get(&CATALOG).or_else(|| out.objects_of_pages.get(&CATALOG)).cloned(),
        _ => out.objects_of_pages.get(&number).or_else(|| last.get(&number)).cloned(),
    };
    read_objects(&mut done.pages, &mut Objects::new(&mut content));
}

/// Reads from `objects`, those of the last complete run, what the run that makes a page may
/// write only at its end, before `show` gets the page.
fn completing_pages(show: PageSink, objects: ObjectTexts) -> PageSink {
    Arc::new(move |index, page, store| {
        let mut page = page.clone();
        let mut text = |number| objects.get(&number).cloned();
        read_objects(std::slice::from_mut(&mut page), &mut Objects::new(&mut text));
        show(index, &page, store)
    })
}

fn millis(d: std::time::Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1e3)
}

fn describe(r: &RerunReport) -> String {
    let Some(from) = r.restored else { return "unchanged".to_string() };
    let ending = match r.cut_off {
        Some(_) => format!("cut off after {} paragraph ends", r.marks_taken),
        None => format!("ran to the end, {} paragraph ends", r.marks_taken),
    };
    format!(
        "re-ran from paragraph end {from}, {ending}; triage and restore {}, re-run {}, checkpoints {}, compare {}, splice {}",
        millis(r.triage),
        millis(r.rerun),
        millis(r.marking),
        millis(r.compare),
        millis(r.splice)
    )
}

fn from_scratch(
    format: &Dumped,
    job: &Job,
    inputs: &Inputs,
    session: &Session,
    store: &mut FontStore,
) -> (RunOutputs, SpanTable, Vec<String>) {
    let mut fresh = Tex::from_format(format, inputs.file_system(job));
    fresh.interaction = Interaction::Nonstop;
    fresh.prov.enabled = session.engine.prov.enabled;
    fresh.set_clock_and_seed(session.date, session.seed);
    fresh.dvi.relocatable = true;
    fresh.enable_display(std::mem::take(store));
    let r = fresh.run(&job.main);
    let out = fresh.run_outputs(r.is_err());
    *store = fresh.display.take().expect("display enabled").store;
    let record = fresh.describe_provenance(&out.provenance);
    (out, fresh.span_table(), record)
}

fn differences(
    (expected, expected_spans, expected_record): &(RunOutputs, SpanTable, Vec<String>),
    got: &RunOutputs,
    got_spans: &SpanTable,
    got_record: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    if expected_record[..] != got_record[..] {
        let i = expected_record.iter().zip(got_record).take_while(|(a, b)| a == b).count();
        out.push(format!(
            "the record for the language server, at entry {i}: {:?} from scratch, {:?} incrementally",
            expected_record.get(i),
            got_record.get(i)
        ));
    }
    if expected.log != got.log {
        let i = expected.log.iter().zip(&got.log).take_while(|(a, b)| a == b).count();
        let at = |l: &[u8]| String::from_utf8_lossy(&l[i.saturating_sub(60)..(i + 60).min(l.len())]).into_owned();
        out.push(format!(
            "the log, at byte {i}: {:?} from scratch, {:?} incrementally",
            at(&expected.log),
            at(&got.log)
        ));
    }
    let written = |o: &RunOutputs| o.written.iter().map(|w| (w.name.clone(), w.data.clone())).collect::<Vec<_>>();
    if written(expected) != written(got) {
        out.push("the written files".to_string());
    }
    if expected.pages.len() != got.pages.len() {
        out.push(format!("{} pages from scratch, {} incrementally", expected.pages.len(), got.pages.len()));
    } else if let Some(i) = first_differing_page(&expected.pages, expected_spans, &got.pages, got_spans) {
        out.push(format!("page {}, or the source positions of its items", i + 1));
    }
    if format!("{:?}", expected.page_marks) != format!("{:?}", got.page_marks) {
        out.push("the pages' links and annotations".to_string());
    }
    if expected.unsupported != got.unsupported {
        out.push("the constructs fastex reported as unsupported".to_string());
    }
    if (expected.history, expected.fatal) != (got.history, got.fatal) {
        out.push("the run's outcome".to_string());
    }
    out
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::fastex::{Loaded, load_or_dump};
    use crate::server::{Pages, Report, Snapshot};
    use fastex_lsp::{Project, Settings};
    use std::sync::Mutex;
    use tokio::sync::watch;

    /// A document that shows what the run before it wrote, as LaTeX's do with references.
    const REFERS_BACK: &str = "\\newread\\last \\newwrite\\next \\def\\pages{??}\n\\openin\\last=pages.tex \
        \\ifeof\\last\\else\\closein\\last \\input pages.tex \\fi\n\\immediate\\openout\\next=pages.tex\n";
    const END: &str = "\\vfill\\eject\n\\immediate\\write16{Shown: \\words\\space of \\pages\\space pages.}\n\
        \\immediate\\write\\next{\\def\\string\\pages{\\number\\numexpr\\pageno-1\\relax}}\\immediate\\closeout\\next\n\\bye\n";

    struct Preview {
        sessions: Sessions,
        format: Box<Dumped>,
        sites: Arc<FormatSites>,
        store: Option<FontStore>,
        requests: Requests,
        on_page: Option<PageSink>,
        dir: tempfile::TempDir,
    }

    impl Preview {
        fn new() -> Preview {
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Ready(format, sites) = load_or_dump(Format::Plain, dir.path(), None) else {
                panic!("the plain format cannot be made")
            };
            let sessions = Sessions { verify: true, ..Sessions::new(dir.path().to_path_buf()) };
            let store = Some(FontStore::default());
            Preview { sessions, format, sites, store, requests: Requests::default(), on_page: None, dir }
        }

        fn build(&mut self, text: &str) -> Done {
            let done = self.build_with_errors(text);
            assert_eq!(done.errors, [""; 0]);
            done
        }

        fn build_with_errors(&mut self, text: &str) -> Done {
            let mut job = Job {
                dir: self.dir.path().to_path_buf(),
                main: "main.tex".to_string(),
                buffers: vec![(self.dir.path().join("main.tex"), Arc::from(text))],
                format: Format::Plain,
                output_directory: None,
                bibliographies: Vec::new(),
                store: FontStore::default(),
                on_page: self.on_page.clone(),
                language: true,
            };
            let mut done = Done::with_store(self.store.take().unwrap());
            self.sessions.build(&mut job, &self.format, &self.sites, &self.requests, &mut done);
            self.store = Some(std::mem::take(&mut done.store));
            done
        }

        fn rest(&mut self) {
            while self.sessions.has_idle_work() {
                self.sessions.work_while_idle(self.store.as_mut().unwrap());
            }
        }

        /// How many commands the settling run has executed so far.
        fn commands_settled(&self) -> Option<u64> {
            Some(self.sessions.engines[&Format::Plain].settling.as_ref()?.session.engine.steps)
        }
    }

    fn shown(done: &Done) -> &str {
        done.log.lines().find(|l| l.starts_with("Shown: ")).unwrap()
    }

    fn settled(done: &Done) -> bool {
        done.traces.as_ref().unwrap().settled
    }

    fn how(done: &Done) -> &str {
        done.incremental.as_deref().unwrap()
    }

    /// The document with `words` after half of its paragraphs, which shows nothing before
    /// it reads what the last run wrote.
    fn document(words: &str) -> String {
        let paragraphs = "Some words that fill a line or two of a paragraph, again and again.\n\n".repeat(200);
        format!("{REFERS_BACK}{paragraphs}\\def\\words{{{words}}}\\words\n\n{paragraphs}{END}")
    }

    #[test]
    fn an_edit_during_a_settling_run_is_built_on_the_last_run() {
        let mut preview = Preview::new();
        let first = preview.build(&document("one"));
        assert_eq!((shown(&first), settled(&first)), ("Shown: one of ?? pages.", false));

        preview.requests.newer_edit.store(true, Ordering::Relaxed);
        assert!(matches!(preview.build(&document("one")).outcome, Outcome::Interrupted));
        assert!(preview.commands_settled().is_some());
        preview.requests.newer_edit.store(false, Ordering::Relaxed);

        let edited = preview.build(&document("two"));
        assert_eq!((shown(&edited), settled(&edited)), ("Shown: two of ?? pages.", false));
        assert!(how(&edited).starts_with("re-ran from paragraph end "), "{}", how(&edited));

        let last = preview.build(&document("two"));
        let pages = last.pages.len();
        assert_eq!((shown(&last), settled(&last)), (&*format!("Shown: two of {pages} pages."), true));
        assert!(how(&last).starts_with("built from the start, then re-ran from paragraph end "), "{}", how(&last));
        assert_eq!(how(&preview.build(&document("two"))), "unchanged");
    }

    #[test]
    fn a_settling_run_ends_although_every_pause_is_followed_by_an_edit() {
        let mut preview = Preview::new();
        preview.build(&document("start"));
        let commands_of_a_run = preview.sessions.engines[&Format::Plain].shown.engine.steps;
        let mut settled_so_far = 0;
        for edit in 1..64 {
            let text = document(&format!("edit {edit}"));
            preview.requests.newer_edit.store(false, Ordering::Relaxed);
            let edited = preview.build(&text);
            assert!(how(&edited).starts_with("re-ran from paragraph end "), "{}", how(&edited));
            assert_eq!(shown(&edited), format!("Shown: edit {edit} of ?? pages."));

            let pauses_at_once = edit % 2 == 1;
            preview.requests.newer_edit.store(pauses_at_once, Ordering::Relaxed);
            let wanted = preview.requests.newer_edit.clone();
            let at = std::thread::spawn(move || {
                (0..1u64 << edit).for_each(|_| std::thread::yield_now());
                wanted.store(true, Ordering::Relaxed);
            });
            let built = preview.build(&text);
            at.join().unwrap();
            if let Some(commands) = preview.commands_settled() {
                assert!(matches!(built.outcome, Outcome::Interrupted));
                assert!(commands >= settled_so_far, "{settled_so_far} commands, then {commands}");
                assert!(commands <= commands_of_a_run + 1_000, "{commands} commands, not {commands_of_a_run}");
                settled_so_far = commands;
                continue;
            }
            preview.requests.newer_edit.store(false, Ordering::Relaxed);
            let built = if matches!(built.outcome, Outcome::Interrupted) {
                let built = preview.build(&text);
                assert!(how(&built).starts_with("re-ran from paragraph end "), "the run is lost: {}", how(&built));
                built
            } else {
                built
            };
            assert_eq!(shown(&built), format!("Shown: edit {edit} of {} pages.", built.pages.len()));
            assert!(settled(&built));
            return;
        }
        panic!("the document does not settle");
    }

    /// A document that reads what the last run wrote after a paragraph, from whose end it
    /// can be run again.
    fn after_a_paragraph(words: &str) -> String {
        format!("A title.\n\n{}", document(words))
    }

    #[test]
    fn an_opacity_defined_at_the_end_is_kept_while_an_error_ends_the_run_early() {
        const TRANSPARENT: &str = "\\pdfoutput=1 \\pdfobj reserveobjnum \\count200=\\pdflastobj \
            \\edef\\next{\\pdfpageresources{/ExtGState \\the\\count200 \\space 0 R}}\\next\n\
            \\pdfliteral{/half gs 0 0 9 9 re f}First words.\n\n\\vfill\\eject Second words\n\n";
        const DEFINED: &str = "\\immediate\\pdfobj useobjnum\\count200 {<</half<</ca .5>>>>}\\bye\n";
        let opacity = |done: &Done| {
            let page = &done.pages[0];
            page.parameters(page.items[0].state).fill_opacity.map(|o| (o.get() * 100.0).round())
        };
        let mut preview = Preview::new();
        assert_eq!(opacity(&preview.build(&format!("{TRANSPARENT}{DEFINED}"))), Some(50.0));
        let unfinished = preview.build_with_errors(TRANSPARENT);
        assert!(unfinished.traces.is_none(), "{}", unfinished.log);
        assert_eq!(opacity(&unfinished), Some(50.0));
    }

    #[test]
    fn a_changed_file_that_was_read_before_is_settled_by_a_rerun() {
        let mut preview = Preview::new();
        let long = after_a_paragraph("one").replace("\\eject\n", "\\eject\\null\\vfill\\eject\n");
        preview.build(&after_a_paragraph("one"));
        assert!(settled(&preview.build(&after_a_paragraph("one"))));
        preview.rest();
        assert!(!settled(&preview.build(&long)));

        let last = preview.build(&long);
        let engines = &preview.sessions.engines[&Format::Plain];
        assert!(engines.settling.is_none() && engines.done_with.is_none(), "no second engine takes part");
        assert!(how(&last).starts_with("re-ran from paragraph end 0,"), "{}", how(&last));
        assert_eq!(shown(&last), format!("Shown: one of {} pages.", last.pages.len()));
        assert!(settled(&last));
    }

    /// A preview of `after_a_paragraph("one")` that has settled.
    fn settled_preview() -> Preview {
        let mut preview = Preview::new();
        preview.build(&after_a_paragraph("one"));
        assert!(settled(&preview.build(&after_a_paragraph("one"))));
        preview.rest();
        preview
    }

    #[test]
    fn edits_are_shown_although_newer_ones_always_wait() {
        let mut preview = settled_preview();
        preview.requests.newer_edit.store(true, Ordering::Relaxed);
        let longer = after_a_paragraph("two\\vfill\\eject\\null\\vfill\\eject");
        let edited = preview.build(&longer);
        assert!(how(&edited).starts_with("re-ran from paragraph end "), "{}", how(&edited));
        assert!(!settled(&edited));
        assert!(settled(&preview.build(&longer)), "the pages with the new number");
        assert!(shown(&preview.build(&after_a_paragraph("three"))).starts_with("Shown: three of "));
    }

    #[test]
    fn a_crash_costs_one_build_from_the_start_although_newer_edits_always_wait() {
        let mut preview = settled_preview();
        preview.on_page = Some(Arc::new(|_, _, _| panic!("a crash")));
        assert!(matches!(preview.build(&after_a_paragraph("two")).outcome, Outcome::Panicked(_)));

        preview.on_page = None;
        preview.requests.newer_edit.store(true, Ordering::Relaxed);
        let next = preview.build(&after_a_paragraph("three"));
        assert_eq!(how(&next), "built from the start");
        assert!(shown(&next).starts_with("Shown: three of "));
        let later = preview.build(&after_a_paragraph("four"));
        assert!(how(&later).starts_with("re-ran from paragraph end "), "{}", how(&later));
        assert!(shown(&later).starts_with("Shown: four of "));
    }

    #[test]
    fn an_endless_loop_gives_way_to_a_newer_edit_after_the_work_of_a_run() {
        for endless in ["\\def\\x{\\x}\\x", "\\def\\x{\\relax\\x}\\x"] {
            let mut preview = settled_preview();
            let work_of_a_run = preview.sessions.engines[&Format::Plain].shown.document.as_ref().unwrap().recorded.work;
            preview.requests.newer_edit.store(true, Ordering::Relaxed);
            let words = "Some words that end in a loop. ";
            assert!(matches!(
                preview.build(&after_a_paragraph(&format!("{words}{endless}"))).outcome,
                Outcome::Interrupted
            ));
            let work = preview.sessions.engines[&Format::Plain].shown.engine.work();
            assert!((work_of_a_run..=2 * work_of_a_run).contains(&work), "{work}, a whole run {work_of_a_run}");
            let corrected = preview.build(&after_a_paragraph(words));
            assert_eq!(shown(&corrected), format!("Shown: {words} of {} pages.", corrected.pages.len()));
        }
    }

    #[test]
    fn a_build_stops_at_once_if_there_is_no_complete_run_or_the_host_says_so() {
        let mut preview = Preview::new();
        preview.requests.newer_edit.store(true, Ordering::Relaxed);
        assert!(matches!(preview.build(&document("one")).outcome, Outcome::Interrupted));

        let mut preview = settled_preview();
        preview.requests.newer_edit.store(true, Ordering::Relaxed);
        preview.requests.stop.store(true, Ordering::Relaxed);
        assert!(matches!(preview.build(&after_a_paragraph("two")).outcome, Outcome::Interrupted));
    }

    #[test]
    fn a_build_gives_way_to_a_newer_edit_once_it_has_shown_a_changed_page() {
        for (changed, newer_edit, finishes) in [(false, true, true), (true, false, true), (true, true, false)] {
            let mut preview = settled_preview();
            preview.on_page = Some(Arc::new(move |_, _, _| changed));
            preview.requests.newer_edit.store(newer_edit, Ordering::Relaxed);
            let built = preview.build(&after_a_paragraph("two\\global\\advance\\hsize by-9pt"));
            assert_eq!(matches!(built.outcome, Outcome::Finished { .. }), finishes, "{changed}, {newer_edit}");
        }
    }

    /// Edits a document of fifty short pages, most builds of which are stopped after some
    /// of their pages, and compares what a client is shown with the pages made.
    #[test]
    fn pages_shown_early_are_those_of_a_run_and_give_way_to_those_of_the_last() {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = |n: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % n
        };
        let mut preview = Preview::new();
        let mut pages = Pages::default();
        let (publish, shown) = watch::channel(Arc::new(Snapshot::default()));
        let hashes = || shown.borrow().page_hashes();
        let mut words: Vec<String> = (0..50).map(|i| format!("Page {i}.")).collect();
        let report = |done: &Done| Report {
            engine: "fastex",
            elapsed: done.run,
            errors: Vec::new(),
            warnings: Vec::new(),
            log: String::new(),
            bibliography_log: String::new(),
            success: true,
            sources: None,
        };
        let project = Project {
            main: PathBuf::from("main.tex"),
            buffers: Default::default(),
            settings: Ok(Settings::default()),
            generation: 1,
            reformats: None,
        };
        let (mut stopped, mut replaced_at_the_end) = (0, 0);
        for edit in 0..120 {
            let at = below(words.len());
            match below(4) {
                0 if words.len() < 60 => words.insert(at, format!("New {edit}.")),
                1 if words.len() > 40 => drop(words.remove(at)),
                _ => words[at] = format!("Edit {edit}."),
            }
            let text: String = words.iter().map(|w| format!("{w}\n\n\\vfill\\eject\n")).collect();
            let before = hashes();
            let made = Arc::new(Mutex::new(Vec::new()));
            let stop_after = if [0, 119].contains(&edit) { usize::MAX } else { 1 + below(50) };
            preview.on_page = Some({
                let (show, made, requests) =
                    (pages.sink(Path::new("main.tex"), &publish), made.clone(), preview.requests.clone());
                Arc::new(move |index, page, store| {
                    let changed = show(index, page, store);
                    let mut made = made.lock().unwrap();
                    made.push((index, page.content_hash()));
                    if made.len() == stop_after {
                        requests.stop.store(true, Ordering::Relaxed);
                        requests.newer_edit.store(true, Ordering::Relaxed);
                    }
                    changed
                })
            });
            preview.requests.stop.store(false, Ordering::Relaxed);
            preview.requests.newer_edit.store(false, Ordering::Relaxed);
            let done = preview.build(&format!("{text}\\bye\n"));
            let made = std::mem::take(&mut *made.lock().unwrap());
            if matches!(done.outcome, Outcome::Interrupted) {
                let mut expected = before;
                for (index, hash) in made {
                    match expected.get_mut(index) {
                        Some(place) => *place = hash,
                        None => expected.push(hash),
                    }
                }
                assert_eq!(hashes(), expected, "edit {edit}");
                stopped += 1;
                continue;
            }
            assert_eq!(done.errors, Vec::<String>::new(), "edit {edit}");
            let last: Vec<u64> = done.pages.iter().map(|page| page.content_hash()).collect();
            assert!(
                made.iter().all(|&(index, hash)| last[index] == hash),
                "edit {edit}: a page of the run is taken back"
            );
            replaced_at_the_end += usize::from(hashes() != last);
            pages.store = preview.store.take().unwrap();
            let snapshot = pages.snapshot_of_pages(&done.pages, report(&done), &shown.borrow());
            preview.store = Some(std::mem::take(&mut pages.store));
            publish.send_replace(Arc::new(snapshot.built_from(&project)));
            assert_eq!((hashes(), shown.borrow().is_partial()), (last, false), "edit {edit}");
        }
        assert!(
            stopped > 40 && replaced_at_the_end > 0,
            "{stopped} stopped, {replaced_at_the_end} replaced at the end"
        );
    }

    #[test]
    fn an_edit_that_brings_back_what_was_settled_ends_the_settling_run() {
        let mut preview = Preview::new();
        let short = document("one");
        let long = document("one\\vfill\\eject\\null\\vfill\\eject");
        preview.build(&short);
        assert!(settled(&preview.build(&short)));
        assert!(!settled(&preview.build(&long)));
        preview.requests.newer_edit.store(true, Ordering::Relaxed);
        assert!(matches!(preview.build(&long).outcome, Outcome::Interrupted));
        preview.requests.newer_edit.store(false, Ordering::Relaxed);
        assert!(settled(&preview.build(&short)));
        assert_eq!(preview.commands_settled(), None);
    }

    #[test]
    fn a_difference_keeps_the_common_prefix_and_suffix() {
        assert_eq!(difference(b"abcdef", b"abXYef"), (2..4, b"XY".to_vec()));
        assert_eq!(difference(b"aaa", b"aaaa"), (3..3, b"a".to_vec()));
        assert_eq!(difference(b"abc", b"abc"), (3..3, Vec::new()));
        assert_eq!(difference(b"abcabc", b"abc"), (3..6, Vec::new()));
    }
}
