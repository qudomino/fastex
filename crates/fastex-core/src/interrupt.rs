//! Stopping a run from another thread: for good, the way pdfTeX stops on an interrupt
//! signal, so that a host can abandon a job that an edit has made obsolete, or to go on
//! with it later.

use crate::engine::{Engine, R, Stop};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

impl Engine {
    /// Makes the run end with a fatal error, at its next macro expansion or command,
    /// once `flag` becomes true. The run returns [`Stop::Interrupted`], whatever becomes
    /// of the flag afterwards.
    pub fn set_interrupt(&mut self, flag: Arc<AtomicBool>) {
        self.interrupt = Some(flag);
    }

    /// Makes the run stop before its next command, as [`RunState::HeldUp`], while `flag`
    /// is true. [`Engine::resume`] goes on as if it had not stopped.
    ///
    /// [`RunState::HeldUp`]: crate::maincontrol::RunState::HeldUp
    pub fn set_pause_request(&mut self, flag: Option<Arc<AtomicBool>>) {
        self.pause_request = flag;
    }

    #[inline]
    pub(crate) fn asked_to_pause(&self) -> bool {
        self.pause_request.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    #[inline]
    pub(crate) fn check_interrupt(&mut self) -> R<()> {
        match &self.interrupt {
            Some(flag) if flag.load(Ordering::Relaxed) && self.trial.is_some() => self.spend_on_trial(),
            Some(flag) if flag.load(Ordering::Relaxed) => {
                self.fatal_error("*** (job interrupted by its host)");
                Err(Stop::Interrupted)
            }
            _ => Ok(()),
        }
    }
}
