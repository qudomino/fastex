//! `fastex lsp`: the language server, with a preview built from the editor's
//! buffers by fastex's own engine or by TeX Live.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use fastex_lsp::format::Format;
use fastex_lsp::shadow::{Overlay, ShadowTree};
use fastex_lsp::{BuildOutcome, Builder, Cancel, Host, Options, Project, Revealed, Settings};
use tokio::sync::watch;

use crate::bibliography::background::Background;
use crate::bibliography::{Bibliographies, Built, Maker, Shared};
use crate::fastex::{Done, FastexEngine, Job, Outcome};
use crate::pdf::TexLivePdf;
use crate::reformatted;
use crate::server::{self, Cue, Pages, Preview, Report, Snapshot};
use crate::settling::Settling;
use crate::texlive::{Engine, Output, RunResult};
use fastex_lsp::analysis::Analysis;

/// Which engine builds the preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum EngineChoice {
    /// fastex's own engine, in process; a build that needs a feature fastex lacks
    /// shows fastex's pages and errors.
    Fastex,
    /// TeX Live's pdfTeX, run as a separate process, for comparing the two engines.
    Texlive,
}

struct TexLiveJob {
    shadow: ShadowTree,
    out_dir: PathBuf,
}

/// Runs pdfTeX in DVI mode. Unsaved buffers go into a shadow tree that TeX
/// searches before the project directory, so files reached through `\input`,
/// `\include` or `\usepackage` by a relative name see the buffer. Names written
/// explicitly relative (`./x`, `../x`) bypass the search and read the disk file.
struct TexLive {
    session: PathBuf,
    jobs: HashMap<PathBuf, TexLiveJob>,
}

impl TexLive {
    fn run(
        &mut self,
        project: &Project,
        settings: &Settings,
        format: Format,
        cancelled: &dyn Fn() -> Cancel,
    ) -> Result<Option<(Result<RunResult>, Overlay)>> {
        let dir = project.dir();
        let next = self.jobs.len();
        let job = self.jobs.entry(project.main.clone()).or_insert_with(|| {
            let root = self.session.join(format!("job-{next}"));
            TexLiveJob { shadow: ShadowTree::new(root.join("src")), out_dir: root.join("out") }
        });
        let overlay = job.shadow.sync(&dir, &project.buffers)?;
        let main = project.main.strip_prefix(&dir).expect("the main file lies in its own directory");
        let source =
            if overlay.overlaid.iter().any(|p| p == main) { job.shadow.path_of(main) } else { project.main.clone() };
        let mut engine = Engine::new(&source, Some(format), job.out_dir.clone())?;
        engine.working_dir = dir.clone();
        engine.shadow = Some(job.shadow.dir().to_path_buf());
        engine.project_output = settings.output_directory.as_ref().map(|directory| dir.join(directory));
        let aux = job.out_dir.join(format!("{}.aux", engine.jobname()));
        let aux_before = job.out_dir.join(format!("{}.aux-before-run", engine.jobname()));
        let had_aux = std::fs::copy(&aux, &aux_before).is_ok();
        match engine.run_cancellable(Output::Dvi, &|| cancelled() != Cancel::No) {
            Ok(Some(run)) => Ok(Some((Ok(run), overlay))),
            Ok(None) => {
                restore(&aux_before, &aux, had_aux);
                Ok(None)
            }
            Err(error) => Ok(Some((Err(error), overlay))),
        }
    }
}

fn restore(saved: &Path, target: &Path, existed: bool) {
    if existed {
        let _ = std::fs::rename(saved, target);
    } else {
        let _ = std::fs::remove_file(target);
    }
}

fn millis(duration: Duration) -> String {
    format!("{:.1} ms", duration.as_secs_f64() * 1000.0)
}

enum Attempt {
    Published(String),
    Cancelled,
    Failed(String),
}

fn format_of(project: &Project, settings: &Settings) -> Format {
    settings.format.unwrap_or_else(|| {
        let text = project.read(&project.main).unwrap_or_default();
        Format::detect(&project.main, &text, &|path| project.read(path))
    })
}

/// What the builds of a root document leave for later ones.
#[derive(Default)]
struct Document {
    bibliographies: Bibliographies,
    settling: Settling,
}

/// Builds each project with the chosen engine and publishes its pages.
pub struct PreviewBuilder {
    choice: EngineChoice,
    texlive: TexLive,
    fastex: Option<FastexEngine>,
    pages: Pages,
    publish: watch::Sender<Arc<Snapshot>>,
    language: bool,
    /// The generation of the last build fastex recorded, until it is exported.
    recorded: Option<u64>,
    /// The root document built last.
    main: PathBuf,
    /// The pages of fastex's last build, those of the last one after which the document had
    /// settled, and those of such a build before the text was formatted.
    built: reformatted::Built,
    settled: reformatted::Built,
    unformatted: reformatted::Built,
    documents: HashMap<PathBuf, Document>,
    background: Option<Background>,
    /// The good bibliographies, for the PDFs.
    good: Shared,
    host: Option<Host>,
    /// The reasons already given for not running BibTeX or biber.
    reported: HashSet<String>,
    /// Dropped last, once nothing writes into it any more.
    session: tempfile::TempDir,
}

impl PreviewBuilder {
    pub fn new(choice: EngineChoice, publish: watch::Sender<Arc<Snapshot>>) -> Result<Self> {
        let session =
            tempfile::Builder::new().prefix("fastex-lsp-").tempdir().context("cannot create the session directory")?;
        let formats = session.path().join("formats");
        std::fs::create_dir_all(&formats).with_context(|| format!("cannot create {}", formats.display()))?;
        let fastex = match choice {
            EngineChoice::Fastex => Some(FastexEngine::start(formats)?),
            EngineChoice::Texlive => None,
        };
        Ok(PreviewBuilder {
            texlive: TexLive { session: session.path().to_path_buf(), jobs: HashMap::new() },
            session,
            choice,
            fastex,
            pages: Pages::default(),
            publish,
            language: false,
            recorded: None,
            main: PathBuf::new(),
            built: reformatted::Built::default(),
            settled: reformatted::Built::default(),
            unformatted: reformatted::Built::default(),
            documents: HashMap::new(),
            background: None,
            good: Shared::default(),
            host: None,
            reported: HashSet::new(),
        })
    }

    fn publish(&mut self, snapshot: Snapshot, project: &Project) -> String {
        let snapshot = Arc::new(snapshot.built_from(project));
        let summary = snapshot.summary();
        self.publish.send_replace(snapshot);
        summary
    }

    fn try_fastex(
        &mut self,
        project: &Project,
        settings: &Settings,
        format: Format,
        cancelled: &dyn Fn() -> Cancel,
    ) -> Attempt {
        let Some(fastex) = &self.fastex else {
            return Attempt::Failed("fastex is not running".to_string());
        };
        let Document { bibliographies, settling } = self.documents.entry(project.main.clone()).or_default();
        self.main = project.main.clone();
        let dir = project.dir();
        let main = project
            .main
            .strip_prefix(&dir)
            .expect("the main file lies in its own directory")
            .to_string_lossy()
            .into_owned();
        let bibliography = bibliographies.files();
        let job = Job {
            dir: dir.clone(),
            main,
            buffers: project.buffers.iter().map(|(path, text)| (path.clone(), text.clone())).collect(),
            format,
            output_directory: settings.output_directory.clone(),
            bibliographies: bibliography.clone(),
            store: std::mem::take(&mut self.pages.store),
            on_page: Some(self.pages.sink(&project.main, &self.publish)),
            language: self.language,
        };
        let done: Done = match fastex.build(job, cancelled) {
            Ok(done) => done,
            Err(error) => return Attempt::Failed(format!("fastex failed: {error:#}")),
        };
        if !matches!(done.outcome, Outcome::Interrupted) {
            settling.built(project.generation, done.traces.as_ref().map(|t| t.settled));
            if let Some(traces) = &done.traces {
                bibliographies.built(traces);
            }
            if let (Some(host), Some(warning)) = (&self.host, settling.warning(&project.main)) {
                host.warn(warning);
            }
        }
        self.pages.store = done.store;
        let format_part = match done.format_load {
            Some(load) => format!("format made in {}", millis(load)),
            None => "format reused".to_string(),
        };
        let (success, lacking) = match done.outcome {
            Outcome::Finished { success } => (success, None),
            Outcome::Interrupted => return Attempt::Cancelled,
            Outcome::Unsupported(feature) => (false, Some(feature)),
            Outcome::FormatFailed(reason) => {
                return Attempt::Failed(format!("fastex cannot make the format: {reason}"));
            }
            Outcome::Panicked(message) => return Attempt::Failed(format!("fastex panicked: {message}")),
        };
        let report = Report {
            engine: "fastex",
            elapsed: done.run,
            errors: done.errors,
            warnings: done.warnings,
            log: done.log,
            bibliography_log: bibliographies.log(),
            success,
            sources: done.spans.clone().map(|spans| (spans, dir)),
        };
        let snapshot = self.pages.snapshot_of_pages(&done.pages, report, &self.publish.borrow());
        let summary = self.publish(snapshot, project);
        if let Some(fastex) = &self.fastex {
            fastex.idle(std::mem::take(&mut self.pages.store));
        }
        self.recorded = self.language.then_some(project.generation);
        if self.language {
            self.built = reformatted::Built {
                generation: project.generation,
                main: project.main.clone(),
                buffers: project.buffers.clone(),
                bibliography,
                pages: done.pages.clone(),
                spans: done.spans,
            };
        }
        if let (Some(traces), Some(background)) = (done.traces, &self.background) {
            background.submit(Built {
                main: project.main.clone(),
                output_directory: settings.output_directory.clone(),
                buffers: project.buffers.clone(),
                written: traces.written,
            });
        }
        let incremental = done.incremental.map(|i| format!("; {i}")).unwrap_or_default();
        let lacking = lacking.map(|feature| format!("; fastex lacks a feature this document needs: {feature}"));
        Attempt::Published(format!(
            "{summary}; {format_part}, engine start {}{incremental}{}",
            millis(done.start),
            lacking.unwrap_or_default()
        ))
    }

    fn texlive(
        &mut self,
        project: &Project,
        settings: &Settings,
        format: Format,
        cancelled: &dyn Fn() -> Cancel,
    ) -> Result<Option<String>> {
        let Some((run, overlay)) = self.texlive.run(project, settings, format, cancelled)? else {
            return Ok(None);
        };
        let snapshot = self.pages.snapshot(run, &self.publish.borrow());
        let mut summary = self.publish(snapshot, project);
        if !overlay.outside.is_empty() {
            summary.push_str(&format!(
                "; {} open buffers lie outside {} and are not seen by TeX",
                overlay.outside.len(),
                project.dir().display()
            ));
        }
        Ok(Some(summary))
    }
}

impl PreviewBuilder {
    /// The warning that the preview leaves something out that the document asks for, for
    /// everything that no earlier warning named.
    fn not_drawn(&mut self) -> Option<String> {
        let main = self.settled.main.display();
        let pages = self.settled.pages.iter().zip(1..);
        let found = pages.flat_map(|(page, number)| page.not_drawn().map(move |what| (what, number)));
        let new: Vec<String> = found
            .filter(|(what, _)| self.reported.insert(format!("{main}: {what}")))
            .map(|(what, page)| format!("{what} on page {page}"))
            .collect();
        (!new.is_empty()).then(|| format!("fastex: the preview of {main} does not show everything: {}", new.join(", ")))
    }

    fn take_finished_bibliographies(&mut self) {
        while let Some(finished) = self.background.as_ref().and_then(Background::finished) {
            let (went_well, summary) = finished.summary();
            let known = finished.result.is_err() && !self.reported.insert(summary.clone());
            if let Some(host) = &self.host {
                match went_well {
                    true => host.log(summary),
                    false if !known => host.warn(summary),
                    false => {}
                }
            }
            let main = finished.inputs.main.clone();
            let Document { bibliographies, settling } = self.documents.entry(main.clone()).or_default();
            if bibliographies.finish(finished) {
                settling.bibliography_changed();
            }
            self.good.lock().unwrap_or_else(|e| e.into_inner()).insert(main, bibliographies.good());
        }
    }
}

impl Builder for PreviewBuilder {
    fn connect(&mut self, host: Host) {
        if self.fastex.is_some() {
            let maker = Maker::new(self.session.path().join("bibliography"));
            match Background::start(maker, host.clone()) {
                Ok(background) => self.background = Some(background),
                Err(error) => host.warn(format!("fastex: no bibliographies will be made: {error:#}")),
            }
        }
        self.host = Some(host);
    }

    fn wants_another_build(&mut self) -> bool {
        self.take_finished_bibliographies();
        self.documents.get(&self.main).is_some_and(|document| document.settling.wants_another_build())
    }

    fn settled(&mut self, project: &Project) -> Option<String> {
        let Document { bibliographies, settling } = self.documents.get(&self.main)?;
        if self.built.generation != project.generation || !settling.is_settled() {
            return None;
        }
        let before = std::mem::replace(&mut self.settled, std::mem::take(&mut self.built));
        if project.reformats == Some(before.generation) {
            self.unformatted = before;
        }
        let (before, after) = (&self.unformatted, &self.settled);
        let comparable = project.reformats == Some(before.generation)
            && before.main == after.main
            && (before.bibliography == after.bibliography
                || bibliographies.differ_only_by_edits(&before.bibliography, &before.buffers));
        comparable.then(|| after.warning(before)).flatten().or_else(|| self.not_drawn())
    }

    fn record_for_language_features(&mut self) {
        self.language = true;
    }

    fn analysis(&mut self, cancelled: &dyn Fn() -> bool) -> Option<Analysis> {
        let generation = self.recorded?;
        let mut analysis = self.fastex.as_ref()?.export(cancelled)?;
        self.recorded = None;
        analysis.generation = generation;
        analysis.bibliographies =
            self.documents.get(&self.main).map(|document| document.bibliographies.reports()).unwrap_or_default();
        Some(analysis)
    }

    fn build(&mut self, project: &Project, cancelled: &dyn Fn() -> Cancel) -> BuildOutcome {
        let settings = match &project.settings {
            Ok(settings) => settings,
            Err(error) => {
                let snapshot = self.pages.snapshot(Err(anyhow!("{error}")), &self.publish.borrow());
                self.publish(snapshot, project);
                return BuildOutcome::Failed(error.clone());
            }
        };
        let format = format_of(project, settings);
        match self.choice {
            EngineChoice::Fastex => match self.try_fastex(project, settings, format, cancelled) {
                Attempt::Published(summary) => BuildOutcome::Built(summary),
                Attempt::Cancelled => BuildOutcome::Cancelled,
                Attempt::Failed(reason) => {
                    BuildOutcome::Failed(format!("fastex could not build this document: {reason}"))
                }
            },
            EngineChoice::Texlive => match self.texlive(project, settings, format, cancelled) {
                Ok(Some(summary)) => BuildOutcome::Built(summary),
                Ok(None) => BuildOutcome::Cancelled,
                Err(error) => BuildOutcome::Failed(format!("{error:#}")),
            },
        }
    }
}

/// Serves the preview over HTTP and the language server on stdio until the editor
/// shuts the server down.
pub fn run(settings: Settings, engine: EngineChoice, port: u16, debounce: Duration) -> Result<()> {
    let (publish, snapshots) = watch::channel(Arc::new(Snapshot::default()));
    let runtime = tokio::runtime::Runtime::new()?;
    let listener = runtime.block_on(server::bind(port))?;
    let (to_editor, from_preview) = crossbeam_channel::unbounded();
    let (cues, cue) = watch::channel(None);
    let latest = snapshots.clone();
    let reveal = move |revealed: Option<Revealed>| {
        cues.send_replace(revealed.map(|revealed| Cue::new(revealed, &latest.borrow())));
    };
    let preview_url = format!("http://{}/", listener.local_addr()?);
    eprintln!("fastex: preview at {preview_url}");
    runtime.spawn(async move {
        if let Err(error) = server::serve(listener, Preview { snapshots, cue, to_editor }).await {
            eprintln!("fastex: the preview server stopped: {error:#}");
        }
    });
    let builder = PreviewBuilder::new(engine, publish)?;
    let written = builder.fastex.as_ref().map(FastexEngine::written_files);
    let pdf = Arc::new(TexLivePdf { written, bibliographies: builder.good.clone() });
    let options = Options { debounce, settings, preview_url, from_preview, reveal: Box::new(reveal), pdf };
    fastex_lsp::serve_stdio(builder, options)?;
    runtime.shutdown_background();
    Ok(())
}
