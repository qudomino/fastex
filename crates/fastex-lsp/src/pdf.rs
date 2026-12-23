//! Requests for a PDF, each answered once the PDF is made, while the server goes on
//! answering others.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender};
use lsp_server::{ErrorCode, RequestId, Response};
use serde::Serialize;

use crate::Settings;

/// The request that makes a PDF from the files on disk and answers with a [`Pdf`]. Its
/// parameters are `{"textDocument": {"uri": …}}`, or `null` for the document being previewed.
pub const PDF_REQUEST: &str = "fastex/pdf";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pdf {
    pub path: PathBuf,
    /// How often TeX ran the document to its end.
    pub runs: usize,
    /// What went wrong although there is a PDF: TeX's first errors, as `file:line: message`
    /// where TeX gives a file and a line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// Makes the PDFs the editor asks for, supplied by the host.
pub trait PdfMaker: Send + Sync + 'static {
    /// Makes the PDF of the saved root document `main`. It polls `cancelled` and fails
    /// early once that returns true.
    fn make(&self, main: &Path, settings: &Settings, cancelled: &dyn Fn() -> bool) -> Result<Pdf>;
}

struct Run {
    thread: JoinHandle<()>,
    waiting: Vec<RequestId>,
}

pub(crate) type Finished = (PathBuf, Result<Pdf, String>);

/// The PDFs being made, each on a thread of its own, at most one for a document.
pub(crate) struct PdfRuns {
    maker: Arc<dyn PdfMaker>,
    running: HashMap<PathBuf, Run>,
    stopping: Arc<AtomicBool>,
    results: Sender<Finished>,
    pub finished: Receiver<Finished>,
}

impl PdfRuns {
    pub fn new(maker: Arc<dyn PdfMaker>) -> PdfRuns {
        let (results, finished) = crossbeam_channel::unbounded();
        PdfRuns { maker, running: HashMap::new(), stopping: Arc::default(), results, finished }
    }

    /// Makes the PDF of `main` for the request `id`, which shares the result of a run on
    /// the same document that has not finished.
    pub fn request(&mut self, id: RequestId, main: PathBuf, settings: Settings) {
        if let Some(run) = self.running.get_mut(&main) {
            run.waiting.push(id);
            return;
        }
        let (maker, stopping, results) = (self.maker.clone(), self.stopping.clone(), self.results.clone());
        let document = main.clone();
        let thread = std::thread::Builder::new()
            .name("fastex-pdf".to_string())
            .spawn(move || {
                let cancelled = || stopping.load(Ordering::Relaxed);
                let make = std::panic::AssertUnwindSafe(|| maker.make(&document, &settings, &cancelled));
                let result = match std::panic::catch_unwind(make) {
                    Ok(made) => made.map_err(|error| format!("{error:#}")),
                    Err(_) => Err("fastex failed while making the PDF".to_string()),
                };
                let _ = results.send((document, result));
            })
            .expect("cannot start a thread for the PDF");
        self.running.insert(main, Run { thread, waiting: vec![id] });
    }

    /// The answers to every request that waited for this result.
    pub fn finish(&mut self, (main, result): Finished) -> Vec<Response> {
        let Some(run) = self.running.remove(&main) else { return Vec::new() };
        let _ = run.thread.join();
        let answer = |id| match &result {
            Ok(pdf) => Response::new_ok(id, pdf),
            Err(message) => Response::new_err(id, ErrorCode::RequestFailed as i32, message.clone()),
        };
        run.waiting.into_iter().map(answer).collect()
    }

    /// Stops every run and waits until its processes have ended.
    pub fn stop(&mut self) -> Vec<Response> {
        self.stopping.store(true, Ordering::Relaxed);
        let mut answers = Vec::new();
        while !self.running.is_empty() {
            let Ok(finished) = self.finished.recv() else { break };
            answers.extend(self.finish(finished));
        }
        answers
    }
}

impl Drop for PdfRuns {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use anyhow::bail;

    use super::*;

    /// Finishes a run for each message, or stops when it is cancelled.
    struct Stepwise {
        started: AtomicUsize,
        steps: Receiver<()>,
    }

    impl PdfMaker for Stepwise {
        fn make(&self, main: &Path, _: &Settings, cancelled: &dyn Fn() -> bool) -> Result<Pdf> {
            let run = self.started.fetch_add(1, Ordering::Relaxed) + 1;
            while self.steps.recv_timeout(Duration::from_millis(1)).is_err() {
                if cancelled() {
                    bail!("stopped");
                }
            }
            Ok(Pdf { path: main.with_extension("pdf"), runs: run, errors: Vec::new() })
        }
    }

    fn runs() -> (PdfRuns, Sender<()>) {
        let (step, steps) = crossbeam_channel::unbounded();
        (PdfRuns::new(Arc::new(Stepwise { started: AtomicUsize::new(0), steps })), step)
    }

    fn answers(runs: &mut PdfRuns) -> Vec<(RequestId, serde_json::Value)> {
        let finished = runs.finished.recv().unwrap();
        runs.finish(finished).into_iter().map(|r| (r.id, r.response_result.unwrap())).collect()
    }

    #[test]
    fn requests_during_a_run_share_its_result_and_later_ones_start_another() {
        let (mut runs, step) = runs();
        for id in 1..=2 {
            runs.request(id.into(), "/nowhere/main.tex".into(), Settings::default());
        }
        step.send(()).unwrap();
        let first = serde_json::json!({"path": "/nowhere/main.pdf", "runs": 1});
        assert_eq!(answers(&mut runs), [(1.into(), first.clone()), (2.into(), first)]);
        runs.request(3.into(), "/nowhere/main.tex".into(), Settings::default());
        step.send(()).unwrap();
        assert_eq!(answers(&mut runs), [(3.into(), serde_json::json!({"path": "/nowhere/main.pdf", "runs": 2}))]);
    }

    #[test]
    fn stopping_ends_every_run_and_answers_its_requests() {
        let (mut runs, _step) = runs();
        runs.request(1.into(), "/nowhere/one.tex".into(), Settings::default());
        runs.request(2.into(), "/nowhere/two.tex".into(), Settings::default());
        let answers = runs.stop();
        assert_eq!(answers.len(), 2);
        assert!(
            answers.iter().all(|a| a.response_result.as_ref().is_err_and(|e| e.message == "stopped")),
            "{answers:?}"
        );
    }
}
