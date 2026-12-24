//! Trying a command out: running it on a dummy argument at a checkpoint to
//! learn what it does, and then going on as if nothing had happened. A trial
//! writes to memory only, looks files up without reading them, ships nothing
//! out and ends when its text, its time or its number of macro calls is used
//! up. The rules are in `docs/core-design.md` ("Trials").

use crate::checkpoint::{EngineCheckpoint, RestoreError};
use crate::cmd::Cmd;
use crate::engine::{Engine, Interaction, R, ScannerStatus, Stop};
use crate::input::{FileName, InputLevel, LineState, Source};
use crate::provenance::{Event, Provenance};
use crate::state::{Level, Loc, Meaning, Value};
use crate::token::CsId;
use rustc_hash::FxHashMap;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The name of the file a trial's text is read from.
pub const TRIAL_FILE: &str = "trial.tex";

/// The arguments on top of the parameter stack that count as held.
const ARGUMENTS_COUNTED: usize = 32;

/// In milliseconds.
const TIME_LIMIT: u64 = if cfg!(debug_assertions) { 2000 } else { 50 };

#[derive(Clone, Copy, Debug)]
pub struct TrialLimits {
    /// Macro calls and commands.
    pub calls: u32,
    pub time: Duration,
    /// Tokens in the arguments held and in the macro called. Together with the time,
    /// which is looked at before every call, this bounds the memory.
    pub tokens: usize,
}

impl Default for TrialLimits {
    fn default() -> TrialLimits {
        TrialLimits { calls: 200_000, time: Duration::from_millis(TIME_LIMIT), tokens: 500_000 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialEnd {
    /// TeX read the whole text and was ready for more commands.
    TextEnded,
    /// The text ended inside an argument.
    ReadsOn,
    /// TeX gave up, or met its `\end`.
    Stopped,
    OutOfCalls,
    OutOfTime,
    OutOfMemory,
    Interrupted,
    Panicked,
}

/// What a trial did.
pub struct Trial {
    pub end: TrialEnd,
    /// The record of the trial alone, with numbers of its own for meanings and texts.
    /// Its positions are in [`TRIAL_FILE`].
    pub prov: Provenance,
    /// The names behind the `file` of every position, by span file index.
    pub files: Vec<Rc<str>>,
    /// The names of the TeX files looked for, with whether they were found.
    pub sought: Vec<(String, bool)>,
    /// What was written to each file at once. A `\write` that waits for its page to be
    /// shipped out is not carried out.
    pub written: Vec<(String, Vec<u8>)>,
    /// The values the count registers assigned had before.
    pub counts_before: Vec<(u16, i32)>,
    /// The level of the group the text was read in.
    pub level: Level,
    /// The macros called whose meanings the trial had not assigned itself, with the
    /// hashes of those meanings: a trial of the same text does the same as long as
    /// they stay.
    pub called: Vec<(CsId, u64)>,
    pub calls: u32,
    pub elapsed: Duration,
}

/// The trial being run.
pub struct Running {
    limits: TrialLimits,
    started: Instant,
    calls: u32,
    interrupt: Option<Arc<AtomicBool>>,
    called: FxHashMap<CsId, (u64, usize)>,
    end: Option<TrialEnd>,
}

impl Engine {
    /// Counts a macro call or a command against the limits of the trial being run.
    #[cold]
    pub(crate) fn spend_on_trial(&mut self) -> R<()> {
        let events = self.prov.record.len();
        let called = (Cmd::CALL..=Cmd::LONG_OUTER_CALL).contains(&self.cur_cmd).then_some(self.cur_cs).flatten();
        let of_arguments: usize = self.param_stack.iter().rev().take(ARGUMENTS_COUNTED).map(|a| a.len()).sum();
        let of_macro = called.map_or(0, |cs| match self.st.eqtb.meaning(cs) {
            Meaning::Macro(m) => m.toks.len(),
            _ => 0,
        });
        let called = called.map(|cs| (cs, self.st.eqtb.meaning(cs).hash64()));
        let Some(running) = self.trial.as_deref_mut() else { return Ok(()) };
        if let Some((cs, hash)) = called {
            running.called.entry(cs).or_insert((hash, events));
        }
        running.calls += 1;
        let interrupted = || running.interrupt.as_ref().is_some_and(|flag| flag.load(Ordering::Relaxed));
        let end = if running.calls > running.limits.calls {
            TrialEnd::OutOfCalls
        } else if interrupted() {
            TrialEnd::Interrupted
        } else if of_arguments + of_macro > running.limits.tokens {
            TrialEnd::OutOfMemory
        } else if running.started.elapsed() > running.limits.time {
            TrialEnd::OutOfTime
        } else {
            return Ok(());
        };
        running.end = Some(end);
        Err(Stop::End)
    }

    /// Ends the trial when the file whose text has just been used up is its own.
    #[cold]
    pub(crate) fn end_of_trial_text(&mut self) -> R<()> {
        let InputLevel::File(f) = &self.cur else { return Ok(()) };
        if !matches!(&f.name, FileName::File(name) if **name == *TRIAL_FILE) {
            return Ok(());
        }
        let reads_on = self.scanner_status != ScannerStatus::Normal;
        if let Some(running) = self.trial.as_deref_mut() {
            running.end = Some(if reads_on { TrialEnd::ReadsOn } else { TrialEnd::TextEnded });
        }
        Err(Stop::End)
    }

    /// Runs `text` from here, as if a file with it were read. Leaves the engine in
    /// the state that gives: call it through [`Engine::visit`].
    pub fn run_trial(&mut self, text: &str, limits: TrialLimits) -> Trial {
        let lookups = self.fs.lookups_mark();
        let (written, journal, level) = (self.written.len(), self.st.journal_len(), self.cur_level);
        let open: Vec<usize> = self.out.writes.iter().map(|w| w.as_ref().map_or(0, Vec::len)).collect();
        let of_the_run = std::mem::take(&mut *self.prov);
        self.prov.enabled = true;
        let interrupt = self.interrupt.replace(Arc::new(AtomicBool::new(true)));
        self.trial = Some(Box::new(Running {
            limits,
            started: Instant::now(),
            calls: 0,
            interrupt: interrupt.clone(),
            called: FxHashMap::default(),
            end: None,
        }));
        self.fs.look_up_only(true);
        self.interaction = Interaction::Nonstop;
        let pause_at_step = std::mem::replace(&mut self.pause_at_step, u64::MAX);
        let pauses = std::mem::replace(&mut self.pause_at_paragraph_ends, false);
        let keeps_places = std::mem::replace(&mut self.keeps_places, false);
        let ran = catch_unwind(AssertUnwindSafe(|| {
            let _ = self.read_trial_text(text);
        }));
        self.pause_at_step = pause_at_step;
        self.pause_at_paragraph_ends = pauses;
        self.keeps_places = keeps_places;
        self.fs.look_up_only(false);
        self.interrupt = interrupt;
        let running = self.trial.take().expect("the trial just run");
        let mut files: Vec<(String, Vec<u8>)> =
            self.written[written..].iter().map(|(name, data)| (name.clone(), data.to_vec())).collect();
        for (j, buffer) in self.out.writes.iter().enumerate() {
            let (Some(buffer), Some(name)) = (buffer, &self.write_names[j]) else { continue };
            if let Some(new) = buffer.get(open[j]..).filter(|new| !new.is_empty()) {
                files.push((name.clone(), new.to_vec()));
            }
        }
        let prov = std::mem::replace(&mut *self.prov, of_the_run);
        let counts_before = self.counts_before(&prov, journal);
        let mut assigned: FxHashMap<CsId, usize> = FxHashMap::default();
        for (i, e) in prov.record.entries().enumerate() {
            if let Event::Define { name, .. } = e {
                assigned.entry(CsId(name)).or_insert(i);
            }
        }
        let own = |cs: &CsId, at: usize| assigned.get(cs).is_some_and(|&i| i < at);
        let called = running.called.iter().filter(|(cs, (_, at))| !own(cs, *at)).map(|(&cs, &(hash, _))| (cs, hash));
        Trial {
            end: if ran.is_err() { TrialEnd::Panicked } else { running.end.unwrap_or(TrialEnd::Stopped) },
            called: called.collect(),
            prov,
            files: self.spans.file_names(),
            sought: self
                .fs
                .lookups_since(lookups)
                .into_iter()
                .filter_map(|l| Some((l.key.strip_prefix("tex:")?.to_string(), l.found.is_some())))
                .collect(),
            written: files,
            counts_before,
            level,
            calls: running.calls,
            elapsed: running.started.elapsed(),
        }
    }

    /// The values that the registers counted with in `prov` had when the journal was
    /// `journal` entries long: those the journal does not have are what they were.
    fn counts_before(&self, prov: &Provenance, journal: usize) -> Vec<(u16, i32)> {
        let assigned: BTreeSet<u16> = prov
            .record
            .entries()
            .filter_map(|e| match e {
                Event::Count { register, .. } => Some(register),
                _ => None,
            })
            .collect();
        let replaced: FxHashMap<Loc, (Value, Level)> = self.st.changed_since(journal).collect();
        let before = |register: u16| {
            let loc = Loc::Count(register);
            match replaced.get(&loc).cloned().or_else(|| self.st.held(loc))? {
                (Value::Int(value), _) => Some((register, value)),
                _ => None,
            }
        };
        assigned.into_iter().filter_map(before).collect()
    }

    fn read_trial_text(&mut self, text: &str) -> R<()> {
        self.lists.reswitch = false;
        let source = Source::Text { data: Rc::from(text.as_bytes()), pos: 0 };
        self.begin_file_reading(FileName::File(TRIAL_FILE.into()), source)?;
        if let InputLevel::File(f) = &mut self.cur {
            f.state = LineState::NewLine;
        }
        self.command_loop()
    }

    /// `\shipout` in a trial drops the page, with the `\write`s on it.
    pub(crate) fn ship_out_in_trial(&mut self) -> R<()> {
        self.dead_cycles = 0;
        Ok(())
    }

    /// Goes to the state of `cp`, does `there` and comes back to the state here,
    /// whatever `there` did. `cp` and the checkpoints after it stay valid.
    pub fn visit<T>(&mut self, cp: &EngineCheckpoint, there: impl FnOnce(&mut Engine) -> T) -> Result<T, RestoreError> {
        let away = self.depart(cp)?;
        let result = there(self);
        self.come_back(away);
        Ok(result)
    }
}
