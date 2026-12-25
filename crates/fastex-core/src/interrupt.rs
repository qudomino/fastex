//! Stopping a run from another thread: for good, the way pdfTeX stops on an interrupt
//! signal, so that a host can abandon a job that an edit has made obsolete, or to go on
//! with it later.

use crate::engine::{Engine, R, Stop};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// When a run is to stop.
#[derive(Clone)]
pub enum StopRequest {
    /// Once another thread has set this.
    Flag(Arc<AtomicBool>),
    /// Once the run has executed this many commands ([`Engine::steps`]).
    AfterCommands(u64),
}

impl StopRequest {
    #[inline]
    pub(crate) fn is_due(&self, commands: u64) -> bool {
        match self {
            StopRequest::Flag(flag) => flag.load(Ordering::Relaxed),
            StopRequest::AfterCommands(n) => commands >= *n,
        }
    }
}

impl From<Arc<AtomicBool>> for StopRequest {
    fn from(flag: Arc<AtomicBool>) -> StopRequest {
        StopRequest::Flag(flag)
    }
}

/// How far a run may go on once its interrupt is due.
pub struct Reprieve {
    work: u64,
    revoked: Arc<AtomicBool>,
    /// The work the run had done when the interrupt was found to be due.
    due_at: Option<u64>,
}

impl Engine {
    /// Makes the run end with a fatal error, at its next macro expansion or command,
    /// once `request` is due. The run returns [`Stop::Interrupted`], whatever becomes
    /// of the request afterwards.
    pub fn set_interrupt(&mut self, request: impl Into<StopRequest>) {
        self.interrupt = Some(request.into());
        self.reprieve = None;
    }

    /// Lets the run go on for as much as `work` ([`Engine::work`]) after its interrupt is
    /// due, unless `revoked` is set.
    pub fn set_reprieve(&mut self, work: u64, revoked: Arc<AtomicBool>) {
        self.reprieve = Some(Reprieve { work, revoked, due_at: None });
    }

    /// The work of a run up to here: its commands and macro calls, including those of the
    /// segments taken over from an earlier run.
    pub fn work(&self) -> u64 {
        self.steps + self.macro_calls
    }

    /// Makes the run stop before its next command, as [`RunState::HeldUp`], while
    /// `request` is due. [`Engine::resume`] goes on as if it had not stopped.
    ///
    /// [`RunState::HeldUp`]: crate::maincontrol::RunState::HeldUp
    pub fn set_pause_request(&mut self, request: Option<StopRequest>) {
        self.pause_request = request;
    }

    #[inline]
    pub(crate) fn asked_to_pause(&self) -> bool {
        self.pause_request.as_ref().is_some_and(|request| request.is_due(self.steps))
    }

    #[inline]
    pub(crate) fn check_interrupt(&mut self) -> R<()> {
        match &self.interrupt {
            Some(request) if request.is_due(self.steps) => self.interrupt_is_due(),
            _ => Ok(()),
        }
    }

    #[cold]
    fn interrupt_is_due(&mut self) -> R<()> {
        if self.trial.is_some() {
            return self.spend_on_trial();
        }
        if self.may_go_on_for_now() { Ok(()) } else { Err(self.stop_for_host()) }
    }

    fn may_go_on_for_now(&mut self) -> bool {
        let work = self.work();
        self.reprieve.as_mut().is_some_and(|Reprieve { work: allowed, revoked, due_at }| {
            work - *due_at.get_or_insert(work) < *allowed && !revoked.load(Ordering::Relaxed)
        })
    }

    /// Whether the run is to end here with [`Engine::stop_for_host`], for a caller that has
    /// something to finish before the message of that error is printed and recorded.
    pub(crate) fn must_stop_for_host(&mut self) -> bool {
        self.interrupt.as_ref().is_some_and(|request| request.is_due(self.steps)) && !self.may_go_on_for_now()
    }

    pub(crate) fn stop_for_host(&mut self) -> Stop {
        self.fatal_error("*** (job interrupted by its host)");
        Stop::Interrupted
    }
}
