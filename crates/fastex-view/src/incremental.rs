//! Incremental builds for the preview. Each format's engine keeps the last
//! document it built: its run, recorded with a checkpoint at every paragraph end,
//! and the files that run read. A later build of the same document applies the
//! edited buffers to the engine's files as edits, restores the latest checkpoint
//! the edits leave valid, re-runs from there and stops as soon as the state
//! matches the recorded run again, splicing the rest of the recorded output on.
//!
//! Setting `FASTEX_VERIFY_INCREMENTAL=1` also builds every incremental result
//! from scratch and reports any difference as an error on the build.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime};

use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::engine::{Engine as Tex, History, Interaction};
use fastex_core::files::DateTime;
use fastex_core::format::Format as Dumped;
use fastex_core::incremental::{CatchUp, Recorded, RerunReport, RunOutputs, first_differing_page};
use fastex_core::input::{FileSystem, Lookup};
use fastex_display::spans::SpanTable;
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
    fn of(job: &Job, carried: Option<&CarriedFiles>) -> Inputs {
        let mut texts = Texts::new();
        let fs = file_system(job);
        for (name, data) in carried.into_iter().flat_map(CarriedFiles::iter) {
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
    fn update(&mut self, job: &Job, fs: &FileSystem, recorded: &Recorded, installed: &Texts) {
        let output = job.output_directory.as_ref().map(|d| job.dir.join(d));
        let in_project = |p: &PathBuf| p.starts_with(&job.dir) || output.as_ref().is_some_and(|o| p.starts_with(o));
        let read: BTreeSet<PathBuf> = recorded
            .reads
            .iter()
            .filter(|r| !installed.contains_key(&r.name))
            .map(|r| job.dir.join(&r.name))
            .filter(in_project)
            .collect();
        self.read = read.iter().map(|p| stamp(p)).collect();
        for name in fs.unused_candidates_since(self.lookups_seen) {
            let path = job.dir.join(&name);
            let installed = fs.overlay.contains_key(&name) || fs.overlay.contains_key(&format!("./{name}"));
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
    recorded_inputs: Texts,
    installed: Texts,
    recorded: Recorded,
    disk: Disk,
}

impl Document {
    /// Installs the contents the recorded run read from disk for every input that has
    /// no text installed yet, so that the input's text counts as an edit of that file.
    /// Returns false when the run did not read such a file, or found another one by its
    /// name.
    fn adopt_files_read_from_disk(&mut self, engine: &mut Tex, job: &Job, inputs: &Inputs) -> bool {
        let added: Vec<&String> = inputs.texts.keys().filter(|name| !self.installed.contains_key(*name)).collect();
        for name in &added {
            let read = self.recorded.reads.iter().find(|r| r.name == **name && !r.written);
            let Some(data) = read.and_then(|r| r.data.clone()) else { return false };
            let names_another = |l: &Lookup| {
                l.key.strip_prefix("tex:").is_some_and(|key| bare(key) == bare(name))
                    && l.found.as_deref() != Some(name.as_str())
            };
            if engine.fs.lookups().iter().any(names_another) {
                return false;
            }
            engine.fs.replace_base(name, data.clone());
            self.installed.insert(name.to_string(), data.clone());
            self.recorded_inputs.insert(name.to_string(), data);
        }
        if !added.is_empty() {
            self.disk.update(job, &engine.fs, &self.recorded, &self.installed);
        }
        true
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
        let mut engine = Tex::from_format(format, FileSystem::with_progname(scratch, job_format.progname()));
        if let Some(spacing) = std::env::var("FASTEX_MARK_SPACING").ok().and_then(|v| v.parse().ok()) {
            (engine.paragraph_pause_spacing, engine.max_paragraph_pause_spacing) = (spacing, spacing);
        }
        engine.interaction = Interaction::Nonstop;
        engine.enable_display(FontStore::default());
        let exporter = sites.map(|sites| {
            engine.prov.enabled = true;
            Exporter::start(&mut engine, sites)
        });
        let (date, seed) = (engine.date, engine.random_seed);
        let start = engine.checkpoint();
        Session { engine, start, date, seed, document: None, exporter, known_trials: KnownTrials::default() }
    }

    fn swap_store(&mut self, store: &mut FontStore) {
        let display = self.engine.display.as_mut().expect("the session's engine displays its pages");
        std::mem::swap(&mut display.store, store);
    }
}

enum Built {
    Recorded(Option<Box<RerunReport>>),
    Interrupted,
}

pub struct Sessions {
    scratch: PathBuf,
    sessions: HashMap<Format, Session>,
    last: Option<Format>,
    typeset: TypesetCache,
    carried: HashMap<PathBuf, CarriedFiles>,
    verify: bool,
    catches_up: bool,
}

impl Sessions {
    pub fn new(scratch: PathBuf) -> Sessions {
        let verify = std::env::var("FASTEX_VERIFY_INCREMENTAL").is_ok_and(|v| v == "1");
        Sessions {
            scratch,
            sessions: HashMap::new(),
            last: None,
            typeset: TypesetCache::default(),
            carried: HashMap::new(),
            verify,
            catches_up: std::env::var("FASTEX_CATCH_UP").map_or(true, |v| v != "0"),
        }
    }

    /// The files the builds of the root document `main` left for the next one, by name.
    pub fn carried_by(&self, main: &Path) -> Vec<(String, Vec<u8>)> {
        let carried = self.carried.get(main).into_iter().flat_map(CarriedFiles::iter);
        carried.map(|(name, data)| (name.clone(), data.to_vec())).collect()
    }

    pub fn catching_up(&self) -> bool {
        self.catches_up
            && self.sessions.values().any(|s| s.document.as_ref().is_some_and(|d| d.recorded.has_idle_work()))
    }

    /// Takes the next paragraph end of the first document still catching up
    /// after a cut-off, with `store` lent to the engine for its pages.
    pub fn catch_up(&mut self, store: &mut FontStore) {
        let Some(session) =
            self.sessions.values_mut().find(|s| s.document.as_ref().is_some_and(|d| d.recorded.has_idle_work()))
        else {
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
    pub fn export(&mut self, interrupt: &AtomicBool, store: Option<&FontStore>) -> Option<Analysis> {
        let session = self.sessions.get_mut(&self.last?)?;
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
        Some(analysis)
    }

    /// Tries `command`, which has the meaning `meaning`, in the last document built;
    /// `stop` ends the trial.
    pub fn try_out(&mut self, command: &str, meaning: &Arc<MeaningInfo>, stop: &Arc<AtomicBool>) -> Reply {
        let verify = self.verify;
        let Some(format) = self.last else { return Reply::Nowhere };
        let Some(session) = self.sessions.get_mut(&format) else { return Reply::Nowhere };
        let Session { engine, document, exporter, known_trials, .. } = session;
        let (Some(document), Some(exporter)) = (document, exporter) else { return Reply::Nowhere };
        let ran = Ran { dir: &document.dir, recorded: &document.recorded };
        let tried = trials::guarded(engine, verify, |engine| {
            trials::try_out(engine, exporter, known_trials, &ran, (command, meaning), stop)
        });
        tried.unwrap_or_else(|| {
            self.sessions.remove(&format);
            Reply::Nowhere
        })
    }

    pub fn build(
        &mut self,
        job: &Job,
        format: &Dumped,
        sites: &FormatSites,
        interrupt: &Arc<AtomicBool>,
        done: &mut Done,
    ) {
        let started = Instant::now();
        let main_path = job.dir.join(&job.main);
        let inputs = Inputs::of(job, self.carried.get(&main_path));
        if self.sessions.get(&job.format).is_some_and(|s| s.exporter.is_some() != job.language) {
            self.sessions.remove(&job.format);
        }
        self.last = Some(job.format);
        let scratch = &self.scratch;
        let session = self
            .sessions
            .entry(job.format)
            .or_insert_with(|| Session::new(format, scratch, job.format, job.language.then_some(sites)));
        session.engine.set_interrupt(interrupt.clone());
        session.swap_store(&mut done.store);
        let built = catch_unwind(AssertUnwindSafe(|| build_in(session, job, &inputs)));
        session.swap_store(&mut done.store);
        done.start = started.elapsed();
        let built = match built {
            Ok(built) => built,
            Err(payload) => {
                self.sessions.remove(&job.format);
                done.outcome = Outcome::Panicked(panic_message(payload.as_ref()));
                return;
            }
        };
        let report = match built {
            Built::Interrupted => {
                done.outcome = Outcome::Interrupted;
                return;
            }
            Built::Recorded(report) => report,
        };
        let session = self.sessions.get_mut(&job.format).expect("the session that just built");
        let recorded = &session.document.as_ref().expect("a recorded document").recorded;
        done.run = match &report {
            Some(report) => report.rerun + report.marking + report.compare + report.splice,
            None => done.start,
        };
        done.start = done.start.saturating_sub(done.run);
        publish(done, &recorded.out, &session.engine, report.as_deref());
        if self.verify && report.is_some() {
            let fresh = catch_unwind(AssertUnwindSafe(|| from_scratch(format, job, &inputs, session, &mut done.store)));
            let problems = match fresh {
                Ok(fresh) => {
                    let out = &session.document.as_ref().unwrap().recorded.out;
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
            let carried = self.carried.entry(main_path).or_default();
            done.traces = session.document.as_ref().and_then(|d| leave(carried, d, &session.engine.fs));
        }
    }
}

/// Leaves the files of the last run for the next one. A run that a fatal error ended
/// leaves none if there are earlier ones, and no traces.
fn leave(carried: &mut CarriedFiles, document: &Document, fs: &FileSystem) -> Option<Traces> {
    let Recorded { reads, out, .. } = &document.recorded;
    if out.fatal && !carried.is_empty() {
        return None;
    }
    let settled = carried.update(Run {
        reads,
        looked_for: &document.disk.looked_for,
        written: &out.written,
        name_when_read: &|name| fs.written_name(name),
    });
    let shared = |name: &str, data: &Rc<[u8]>| (name.to_string(), Arc::from(&data[..]));
    let read = reads.iter().filter(|r| r.name.ends_with(".bbl"));
    (!out.fatal).then(|| Traces {
        written: out.written.iter().filter(|w| Traces::concerns(&w.name)).map(|w| shared(&w.name, &w.data)).collect(),
        read: read.filter_map(|r| Some(shared(&r.name, r.data.as_ref()?))).collect(),
        settled,
    })
}

fn build_in(session: &mut Session, job: &Job, inputs: &Inputs) -> Built {
    if let Some(built) = rebuild(session, job, inputs) {
        return built;
    }
    session.document = None;
    let fs = inputs.file_system(job);
    session.engine.restart_with(&session.start, fs).expect("a checkpoint taken before any job has no files open");
    let Some(recorded) = session.engine.run_recorded(&job.main) else { return Built::Interrupted };
    let installed = inputs.texts.clone();
    let mut disk = Disk::default();
    disk.update(job, &session.engine.fs, &recorded, &installed);
    session.document = Some(Document {
        dir: job.dir.clone(),
        main: job.main.clone(),
        output_directory: job.output_directory.clone(),
        recorded_inputs: installed.clone(),
        installed,
        recorded,
        disk,
    });
    Built::Recorded(None)
}

fn rebuild(session: &mut Session, job: &Job, inputs: &Inputs) -> Option<Built> {
    let doc = session.document.as_mut()?;
    let same_job = doc.dir == job.dir && doc.main == job.main && doc.output_directory == job.output_directory;
    if !same_job || !doc.disk.unchanged() || !doc.adopt_files_read_from_disk(&mut session.engine, job, inputs) {
        return None;
    }
    let same_files = doc.installed.keys().eq(inputs.texts.keys()) && doc.recorded_inputs.keys().eq(inputs.texts.keys());
    if !same_files {
        return None;
    }
    let mut changed = changed_names(&doc.recorded_inputs, &inputs.texts);
    for name in changed_names(&doc.installed, &inputs.texts) {
        if !changed.contains(&name) {
            changed.push(name);
        }
    }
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
            let now = engine.fs.overlay.get(name).cloned().unwrap_or_else(|| new.clone());
            doc.installed.insert(name.clone(), now);
        }
    }
    if changed.is_empty() {
        return Some(Built::Recorded(Some(Box::default())));
    }
    let report = engine.rerun_recorded(&mut doc.recorded, &changed);
    if report.interrupted {
        return Some(Built::Interrupted);
    }
    report.restored?;
    doc.recorded_inputs = doc.installed.clone();
    doc.disk.update(job, &engine.fs, &doc.recorded, &doc.installed);
    Some(Built::Recorded(Some(Box::new(report))))
}

fn publish(done: &mut Done, out: &RunOutputs, engine: &Tex, report: Option<&RerunReport>) {
    done.pages = out.pages.clone();
    done.log = String::from_utf8_lossy(&out.log).into_owned();
    done.warnings = engine.display_warnings();
    done.spans = engine.spans.enabled.then(|| Arc::new(engine.span_table()));
    done.errors = errors_in(&done.log);
    done.incremental = Some(match report {
        None => "built from the start".to_string(),
        Some(r) => describe(r),
    });
    done.outcome = match describe_unsupported(&out.unsupported) {
        Some(feature) => Outcome::Unsupported(feature),
        None => Outcome::Finished { success: out.history <= History::WarningIssued && !out.fatal },
    };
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
    fresh.date = session.date;
    fresh.start_date = session.date;
    fresh.fix_date_and_time();
    fresh.set_random_seed(session.seed);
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
    use super::difference;

    #[test]
    fn a_difference_keeps_the_common_prefix_and_suffix() {
        assert_eq!(difference(b"abcdef", b"abXYef"), (2..4, b"XY".to_vec()));
        assert_eq!(difference(b"aaa", b"aaaa"), (3..3, b"a".to_vec()));
        assert_eq!(difference(b"abc", b"abc"), (3..3, Vec::new()));
        assert_eq!(difference(b"abcabc", b"abc"), (3..6, Vec::new()));
    }
}
