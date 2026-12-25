//! Requests whose answers depend on the trial of a command that has not ended.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Receiver, Sender};
use lsp_server::{Request, RequestId, Response};

use crate::analysis::Index;
use crate::trials::NotYet;

pub(crate) struct Pending {
    pub request: Request,
    /// The answer that can be given without the trial.
    pub without: Response,
    trial: Trial,
}

/// A trial that is given up when this is dropped.
struct Trial(Arc<AtomicBool>);

impl Drop for Trial {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Ended {
    trial: Arc<AtomicBool>,
    /// The index has the result, rather than that the engine is gone.
    pub known: bool,
}

pub(crate) struct PendingRequests {
    pending: Vec<Pending>,
    end: Sender<Ended>,
    pub ended: Receiver<Ended>,
}

impl PendingRequests {
    pub fn new() -> PendingRequests {
        let (end, ended) = crossbeam_channel::unbounded();
        PendingRequests { pending: Vec::new(), end, ended }
    }

    /// Has the command tried that the answer to `request` depends on, for `index` to know
    /// the result.
    pub fn add(&mut self, request: Request, without: Response, index: Arc<Index>, NotYet { command, origin }: NotYet) {
        let trial = Arc::new(AtomicBool::new(false));
        self.pending.push(Pending { request, without, trial: Trial(trial.clone()) });
        let end = self.end.clone();
        std::thread::spawn(move || {
            let known = index.learnt(command, origin, &|| trial.load(Ordering::Relaxed)).is_ok();
            let _ = end.send(Ended { trial, known });
        });
    }

    /// The request that waited for the trial that `ended`, unless it does not wait any more.
    pub fn take(&mut self, ended: &Ended) -> Option<Pending> {
        self.take_where(|p| Arc::ptr_eq(&p.trial.0, &ended.trial))
    }

    pub fn cancel(&mut self, id: &RequestId) -> Option<Pending> {
        self.take_where(|p| p.request.id == *id)
    }

    pub fn take_all(&mut self) -> Vec<Pending> {
        std::mem::take(&mut self.pending)
    }

    fn take_where(&mut self, is_wanted: impl Fn(&Pending) -> bool) -> Option<Pending> {
        let at = self.pending.iter().position(is_wanted)?;
        Some(self.pending.remove(at))
    }
}
