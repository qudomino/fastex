//! `fastex lsp`: the language server, with a preview built from the editor's
//! buffers by fastex's own engine or by TeX Live.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use fastex_lsp::shadow::{Overlay, ShadowTree};
use fastex_lsp::{BuildOutcome, Builder, Options, Project};
use tokio::sync::watch;

use crate::fastex::{Done, FastexEngine, Job, Outcome};
use crate::format::Format;
use crate::language::{ItemTexts, PagesTypeset};
use crate::server::{self, Pages, Report, Snapshot};
use crate::sourcemap::SourceMap;
use crate::texlive::{Engine, Output, RunResult};
use fastex_display::runs::GlyphText;
use fastex_display::spans::SpanTable;
use fastex_display::{FaceId, GlyphId, GlyphSource, ItemKind, Outline, Page};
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
        format: Format,
        cancelled: &dyn Fn() -> bool,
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
        engine.search_first = Some(job.shadow.dir().to_path_buf());
        let aux = job.out_dir.join(format!("{}.aux", engine.jobname()));
        let aux_before = job.out_dir.join(format!("{}.aux-before-run", engine.jobname()));
        let had_aux = std::fs::copy(&aux, &aux_before).is_ok();
        match engine.run_cancellable(Output::Dvi, cancelled) {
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

/// Builds each project with the chosen engine and publishes its pages.
pub struct PreviewBuilder {
    _session: tempfile::TempDir,
    choice: EngineChoice,
    format: Option<Format>,
    texlive: TexLive,
    fastex: Option<FastexEngine>,
    pages: Pages,
    current: Arc<Snapshot>,
    publish: watch::Sender<Arc<Snapshot>>,
    language: bool,
    /// What the last build's analysis needs of its pages, until it is exported.
    typeset: Option<(u64, PagesTypeset)>,
    page_texts: HashMap<u64, ItemTexts>,
    outlines: HashMap<(FaceId, GlyphId), Arc<Outline>>,
}

impl PreviewBuilder {
    pub fn new(choice: EngineChoice, format: Option<Format>, publish: watch::Sender<Arc<Snapshot>>) -> Result<Self> {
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
            _session: session,
            choice,
            format,
            fastex,
            pages: Pages::default(),
            current: Arc::new(Snapshot::default()),
            publish,
            language: false,
            typeset: None,
            page_texts: HashMap::new(),
            outlines: HashMap::new(),
        })
    }

    fn format_of(&self, project: &Project) -> Format {
        if let Some(format) = self.format {
            return format;
        }
        match project.buffers.get(&project.main) {
            Some(text) => Format::detect_in(text),
            None => Format::detect(&project.main).unwrap_or(Format::Plain),
        }
    }

    fn publish(&mut self, snapshot: Snapshot, project: &Project) -> String {
        let snapshot = Arc::new(snapshot.with_document(&project.main));
        let summary = snapshot.summary();
        self.current = snapshot.clone();
        let _ = self.publish.send(snapshot);
        summary
    }

    fn try_fastex(&mut self, project: &Project, format: Format, cancelled: &dyn Fn() -> bool) -> Attempt {
        let Some(fastex) = &self.fastex else {
            return Attempt::Failed("fastex is not running".to_string());
        };
        let dir = project.dir();
        let main = project
            .main
            .strip_prefix(&dir)
            .expect("the main file lies in its own directory")
            .to_string_lossy()
            .into_owned();
        let job = Job {
            dir: dir.clone(),
            main,
            buffers: project.buffers.iter().map(|(path, text)| (path.clone(), text.clone())).collect(),
            format,
            store: std::mem::take(&mut self.pages.store),
            language: self.language,
        };
        let done: Done = match fastex.build(job, cancelled) {
            Ok(done) => done,
            Err(error) => return Attempt::Failed(format!("fastex failed: {error:#}")),
        };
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
            success,
            source_map: done
                .spans
                .as_ref()
                .map(|spans| SourceMap::from_spans(&done.pages, spans, &self.pages.store, &dir, |path| path)),
        };
        let snapshot = self.pages.snapshot_of_pages(&done.pages, report, &self.current);
        let summary = self.publish(snapshot, project);
        let typeset = match (&done.spans, self.language) {
            (Some(spans), true) => Some(self.typeset(project.dir(), &done.pages, spans)),
            _ => None,
        };
        if let Some(fastex) = &self.fastex {
            fastex.idle(std::mem::take(&mut self.pages.store));
        }
        self.typeset = typeset.map(|t| (project.generation, t));
        let incremental = done.incremental.map(|i| format!("; {i}")).unwrap_or_default();
        let lacking = lacking.map(|feature| format!("; fastex lacks a feature this document needs: {feature}"));
        Attempt::Published(format!(
            "{summary}; {format_part}, engine start {}{incremental}{}",
            millis(done.start),
            lacking.unwrap_or_default()
        ))
    }

    /// What the language server needs of the pages, with the glyphs' text and
    /// outlines taken from the font store while the builder holds it.
    fn typeset(&mut self, dir: PathBuf, pages: &[Arc<Page>], spans: &SpanTable) -> PagesTypeset {
        let store = &self.pages.store;
        let mut fonts = HashMap::new();
        let mut texts = HashMap::new();
        let mut entries = Vec::with_capacity(pages.len());
        for page in pages {
            for item in &page.items {
                if let ItemKind::Glyph { font, glyph, .. } = item.kind
                    && let Some(instance) = store.font(font)
                {
                    fonts.insert(font, instance);
                    self.outlines
                        .entry((instance.face, glyph))
                        .or_insert_with(|| Arc::new(store.outline(instance.face, glyph).cloned().unwrap_or_default()));
                }
            }
            let hash = page.content_hash();
            let page_texts = self
                .page_texts
                .entry(hash)
                .or_insert_with(|| {
                    page.items
                        .iter()
                        .map(|item| match item.kind {
                            ItemKind::Glyph { font, glyph, .. } => {
                                let face = store.font(font)?.face;
                                store.glyph_text(face, glyph).map(|t| Arc::from(t.as_ref()))
                            }
                            _ => None,
                        })
                        .collect()
                })
                .clone();
            texts.insert(hash, page_texts.clone());
            entries.push((page.clone(), page_texts));
        }
        self.page_texts = texts;
        let outlines = self.outlines.clone();
        PagesTypeset { dir, pages: entries, spans: spans.clone(), fonts, outlines }
    }

    fn texlive(&mut self, project: &Project, format: Format, cancelled: &dyn Fn() -> bool) -> Result<Option<String>> {
        let Some((run, overlay)) = self.texlive.run(project, format, cancelled)? else {
            return Ok(None);
        };
        let snapshot = self.pages.snapshot(run, &self.current);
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

impl Builder for PreviewBuilder {
    fn record_for_language_features(&mut self) {
        self.language = true;
    }

    fn analysis(&mut self) -> Option<Analysis> {
        let (generation, typeset) = self.typeset.take()?;
        let mut analysis = self.fastex.as_ref()?.export()?;
        analysis.generation = generation;
        analysis.typeset = Some(Arc::new(typeset));
        Some(analysis)
    }

    fn build(&mut self, project: &Project, cancelled: &dyn Fn() -> bool) -> BuildOutcome {
        let format = self.format_of(project);
        match self.choice {
            EngineChoice::Fastex => match self.try_fastex(project, format, cancelled) {
                Attempt::Published(summary) => BuildOutcome::Built(summary),
                Attempt::Cancelled => BuildOutcome::Cancelled,
                Attempt::Failed(reason) => {
                    BuildOutcome::Failed(format!("fastex could not build this document: {reason}"))
                }
            },
            EngineChoice::Texlive => match self.texlive(project, format, cancelled) {
                Ok(Some(summary)) => BuildOutcome::Built(summary),
                Ok(None) => BuildOutcome::Cancelled,
                Err(error) => BuildOutcome::Failed(format!("{error:#}")),
            },
        }
    }
}

/// Serves the preview over HTTP and the language server on stdio until the editor
/// shuts the server down.
pub fn run(
    main: Option<PathBuf>,
    format: Option<Format>,
    engine: EngineChoice,
    port: u16,
    debounce: Duration,
) -> Result<()> {
    let (publish, snapshots) = watch::channel(Arc::new(Snapshot::default()));
    let runtime = tokio::runtime::Runtime::new()?;
    let listener = runtime.block_on(server::bind(port))?;
    let preview_url = format!("http://{}/", listener.local_addr()?);
    eprintln!("fastex: preview at {preview_url}");
    runtime.spawn(async move {
        if let Err(error) = server::serve(listener, snapshots).await {
            eprintln!("fastex: the preview server stopped: {error:#}");
        }
    });
    let builder = PreviewBuilder::new(engine, format, publish)?;
    let options = Options { debounce, main, preview_url };
    fastex_lsp::serve_stdio(builder, options)?;
    runtime.shutdown_background();
    Ok(())
}
