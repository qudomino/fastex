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

impl Engine {
    /// Makes the run end with a fatal error, at its next macro expansion or command,
    /// once `request` is due. The run returns [`Stop::Interrupted`], whatever becomes
    /// of the request afterwards.
    pub fn set_interrupt(&mut self, request: impl Into<StopRequest>) {
        self.interrupt = Some(request.into());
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
            Some(request) if request.is_due(self.steps) && self.trial.is_some() => self.spend_on_trial(),
            Some(request) if request.is_due(self.steps) => {
                self.fatal_error("*** (job interrupted by its host)");
                Err(Stop::Interrupted)
            }
            _ => Ok(()),
        }
    }
}
