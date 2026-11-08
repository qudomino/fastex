//! `fastex lsp`: the language server, with a preview built by TeX Live from the
//! editor's buffers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use fastex_lsp::shadow::ShadowTree;
use fastex_lsp::{BuildOutcome, Builder, Options, Project};
use tokio::sync::watch;

use crate::engine::{Engine, Format, Output};
use crate::server::{self, Pages, Snapshot};

struct Job {
    shadow: ShadowTree,
    out_dir: PathBuf,
}

/// Builds with pdfTeX in DVI mode. Unsaved buffers go into a shadow tree that TeX
/// searches before the project directory, so files reached through `\input`,
/// `\include` or `\usepackage` by a relative name see the buffer. Names written
/// explicitly relative (`./x`, `../x`) bypass the search and read the disk file.
pub struct TexLiveBuilder {
    session: tempfile::TempDir,
    format: Option<Format>,
    jobs: HashMap<PathBuf, Job>,
    pages: Pages,
    current: Arc<Snapshot>,
    publish: watch::Sender<Arc<Snapshot>>,
}

impl TexLiveBuilder {
    pub fn new(format: Option<Format>, publish: watch::Sender<Arc<Snapshot>>) -> Result<Self> {
        let session = tempfile::Builder::new()
            .prefix("fastex-lsp-")
            .tempdir()
            .context("cannot create the session directory")?;
        Ok(TexLiveBuilder {
            session,
            format,
            jobs: HashMap::new(),
            pages: Pages::default(),
            current: Arc::new(Snapshot::default()),
            publish,
        })
    }

    fn try_build(
        &mut self,
        project: &Project,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<String>> {
        let dir = project.dir();
        let next = self.jobs.len();
        let job = self.jobs.entry(project.main.clone()).or_insert_with(|| {
            let root = self.session.path().join(format!("job-{next}"));
            Job {
                shadow: ShadowTree::new(root.join("src")),
                out_dir: root.join("out"),
            }
        });
        let overlay = job.shadow.sync(&dir, &project.buffers)?;
        let main = project
            .main
            .strip_prefix(&dir)
            .expect("the main file lies in its own directory");
        let source = if overlay.overlaid.iter().any(|p| p == main) {
            job.shadow.path_of(main)
        } else {
            project.main.clone()
        };
        let mut engine = Engine::new(&source, self.format, job.out_dir.clone())?;
        engine.working_dir = dir.clone();
        engine.search_first = Some(job.shadow.dir().to_path_buf());
        let aux = job.out_dir.join(format!("{}.aux", engine.jobname()));
        let aux_before = job
            .out_dir
            .join(format!("{}.aux-before-run", engine.jobname()));
        let had_aux = std::fs::copy(&aux, &aux_before).is_ok();
        let run = match engine.run_cancellable(Output::Dvi, cancelled) {
            Ok(Some(run)) => Ok(run),
            Ok(None) => {
                restore(&aux_before, &aux, had_aux);
                return Ok(None);
            }
            Err(error) => Err(error),
        };
        let snapshot = Arc::new(self.pages.snapshot(run, &self.current));
        let mut summary = snapshot.summary();
        if !overlay.outside.is_empty() {
            summary.push_str(&format!(
                "; {} open buffers lie outside {} and are not seen by TeX",
                overlay.outside.len(),
                dir.display()
            ));
        }
        self.current = snapshot.clone();
        let _ = self.publish.send(snapshot);
        Ok(Some(summary))
    }
}

fn restore(saved: &Path, target: &Path, existed: bool) {
    if existed {
        let _ = std::fs::rename(saved, target);
    } else {
        let _ = std::fs::remove_file(target);
    }
}

impl Builder for TexLiveBuilder {
    fn build(&mut self, project: &Project, cancelled: &dyn Fn() -> bool) -> BuildOutcome {
        match self.try_build(project, cancelled) {
            Ok(Some(summary)) => BuildOutcome::Built(summary),
            Ok(None) => BuildOutcome::Cancelled,
            Err(error) => BuildOutcome::Failed(format!("{error:#}")),
        }
    }
}

/// Serves the preview over HTTP and the language server on stdio until the editor
/// shuts the server down.
pub fn run(
    main: Option<PathBuf>,
    format: Option<Format>,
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
    let builder = TexLiveBuilder::new(format, publish)?;
    let options = Options {
        debounce,
        main,
        preview_url,
    };
    fastex_lsp::serve_stdio(builder, options)?;
    runtime.shutdown_background();
    Ok(())
}
