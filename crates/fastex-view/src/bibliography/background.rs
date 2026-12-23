//! Makes bibliographies on a thread of its own, so that no build waits for one.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender};
use fastex_lsp::Host;

use super::{Built, Finished, Maker, Program};

/// How long the inputs must stay unchanged before biber, which takes seconds, is run.
const UNCHANGED_BEFORE_BIBER: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Slot {
    built: Option<Built>,
    stopping: bool,
}

#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next build, or `None` once the thread is to stop.
    fn wait(&self) -> Option<Built> {
        let mut slot = self.lock();
        loop {
            if slot.stopping {
                return None;
            }
            if let Some(built) = slot.built.take() {
                return Some(built);
            }
            slot = self.changed.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Returns after `time`, or earlier when a build has arrived or the thread is to stop.
    fn pause(&self, time: Duration) {
        let slot = self.lock();
        if slot.built.is_none() && !slot.stopping {
            drop(self.changed.wait_timeout(slot, time));
        }
    }
}

/// The thread that makes the bibliographies of the preview. Dropping it stops a run.
pub struct Background {
    shared: Arc<Shared>,
    finished: Receiver<Finished>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Background {
    /// Starts the thread, which wakes `host` whenever a run has finished.
    pub fn start(maker: Maker, host: Host) -> Result<Background> {
        let shared = Arc::new(Shared::default());
        let (sender, finished) = crossbeam_channel::unbounded();
        let thread = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("fastex-bibliography".to_string())
                .spawn(move || work(maker, &shared, &sender, &host))
                .context("cannot start the bibliography thread")?
        };
        Ok(Background { shared, finished, thread: Some(thread) })
    }

    /// Hands over the latest build. A run whose inputs it leaves unchanged goes on;
    /// any other is cancelled.
    pub fn submit(&self, built: Built) {
        self.shared.lock().built = Some(built);
        self.shared.changed.notify_all();
    }

    /// The next run that has finished, if any.
    pub fn finished(&self) -> Option<Finished> {
        self.finished.try_recv().ok()
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.shared.lock().stopping = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn work(mut maker: Maker, shared: &Shared, finished: &Sender<Finished>, host: &Host) {
    let Some(first) = shared.wait() else { return };
    let latest = RefCell::new(first);
    loop {
        let next = maker.next_out_of_date(&latest.borrow());
        let Some(inputs) = next else {
            let Some(built) = shared.wait() else { return };
            latest.replace(built);
            continue;
        };
        let out_of_date = Cell::new(false);
        let cancelled = || {
            let (newer, stopping) = {
                let mut slot = shared.lock();
                (slot.built.take(), slot.stopping)
            };
            if let Some(built) = newer {
                out_of_date.set(!maker.sources.inputs(&built).iter().any(|i| i.same_as(&inputs)));
                latest.replace(built);
            }
            stopping || out_of_date.get()
        };
        if inputs.program == Program::Biber {
            let since = Instant::now();
            while !cancelled() && since.elapsed() < UNCHANGED_BEFORE_BIBER {
                shared.pause(UNCHANGED_BEFORE_BIBER.saturating_sub(since.elapsed()));
            }
        }
        let run = if cancelled() { None } else { maker.run(inputs.clone(), &cancelled) };
        if let Some(run) = run {
            maker.remember(inputs);
            if finished.send(run).is_err() {
                return;
            }
            host.wake();
        } else if shared.lock().stopping {
            return;
        }
    }
}
