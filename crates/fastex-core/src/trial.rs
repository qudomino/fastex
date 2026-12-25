//! Trying a command out: running it on a dummy argument at a checkpoint to
//! learn what it does, and then going on as if nothing had happened. A trial
//! writes to memory only, looks files up without reading them, ships nothing
//! out and ends when its text, its time or its number of macro calls is used
//! up. The rules are in `docs/core-design.md` ("Trials").

use crate::checkpoint::{EngineCheckpoint, RestoreError, Sink};
use crate::cmd::Cmd;
use crate::engine::{Engine, Interaction, R, ScannerStatus, Stop};
use crate::hash::H128;
use crate::input::{FileName, InputLevel, LineState, Lookup, Source};
use crate::interrupt::StopRequest;
use crate::node::list_hash;
use crate::page::PageBuilder;
use crate::provenance::{Event, Provenance};
use crate::segments::Uses;
use crate::state::{Level, Loc, Meaning, Value};
use crate::text::Text;
use crate::token::{CsId, Token};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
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

/// What a trial depended on. A trial of the same text does the same wherever this
/// holds, as [`Engine::has_basis`] says, though its messages name another place.
#[derive(Default)]
pub struct Basis {
    /// The table of equivalents' locations read before they were written, each with the
    /// hash of its value and its level.
    read: Vec<(Loc, u64, Level)>,
    /// The state that is not in the table, compared whole.
    surroundings: H128,
    /// Every name looked up and what it was found as.
    lookups: Vec<Lookup>,
    /// The trial used something of which there is no record.
    unrecorded: bool,
}

impl Basis {
    pub fn lookups(&self) -> &[Lookup] {
        &self.lookups
    }
}

/// What a trial did.
pub struct Trial {
    pub end: TrialEnd,
    pub basis: Basis,
    /// The record of the trial alone, with numbers of its own for meanings and texts.
    /// Its positions are in [`TRIAL_FILE`].
    pub prov: Provenance,
    /// The names behind the `file` of every position, by span file index.
    pub files: Vec<Rc<str>>,
    /// The names of the TeX files looked for.
    pub sought: Vec<String>,
    /// What was written to each file at once. A `\write` that waits for its page to be
    /// shipped out is not carried out.
    pub written: Vec<(String, Vec<u8>)>,
    /// The control sequences outside braces in the text of each `\write` to a file,
    /// whether that was carried out or not.
    pub named_in_writes: FxHashSet<CsId>,
    /// The values the count registers assigned had before.
    pub counts_before: Vec<(u16, i32)>,
    /// The level of the group the text was read in.
    pub level: Level,
    pub calls: u32,
}

/// The trial being run.
pub struct Running {
    limits: TrialLimits,
    started: Instant,
    calls: u32,
    interrupt: Option<StopRequest>,
    /// How many files are open while the trial's own text is read.
    files_open: usize,
    named_in_writes: FxHashSet<CsId>,
    end: Option<TrialEnd>,
}

impl Engine {
    /// Counts a macro call or a command against the limits of the trial being run.
    #[cold]
    pub(crate) fn spend_on_trial(&mut self) -> R<()> {
        let called = (Cmd::CALL..=Cmd::LONG_OUTER_CALL).contains(&self.cur_cmd).then_some(self.cur_cs).flatten();
        let of_arguments: usize = self.param_stack.iter().rev().take(ARGUMENTS_COUNTED).map(|a| a.len()).sum();
        let of_macro = called.map_or(0, |cs| match self.st.eqtb.meaning(cs) {
            Meaning::Macro(m) => m.toks.len(),
            _ => 0,
        });
        let Some(running) = self.trial.as_deref_mut() else { return Ok(()) };
        running.calls += 1;
        let interrupted = || running.interrupt.as_ref().is_some_and(|request| request.is_due(self.steps));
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
        let reads_on = self.scanner_status != ScannerStatus::Normal;
        let Some(running) = self.trial.as_deref_mut().filter(|t| t.files_open == self.in_open) else { return Ok(()) };
        running.end = Some(if reads_on { TrialEnd::ReadsOn } else { TrialEnd::TextEnded });
        Err(Stop::End)
    }

    /// Notes that a command opens or closes a file to write to, of which a trial has a
    /// record and a segment has not.
    #[inline]
    pub(crate) fn uses_files(&mut self) {
        if self.trial.is_none() {
            self.segments.uses(Uses::OUTSIDE);
        }
    }

    /// Notes that a command uses the text of a file, which a trial reads as empty.
    pub(crate) fn uses_text_of_files(&mut self) {
        if self.trial.is_some() {
            self.segments.uses(Uses::OUTSIDE);
        }
    }

    /// Makes a trial start on an empty page, without errors and as if no page had been
    /// shipped, so that what it does cannot depend on how far the pages have come, and
    /// records what it reads from here on.
    fn begin_trial(&mut self) {
        self.interaction = Interaction::Nonstop;
        self.error_count = 0;
        self.start_new_page();
        self.page = PageBuilder::default();
        self.page_so_far = [0; 8];
        self.insert_penalties = 0;
        self.dead_cycles = 0;
        self.last_badness = 0;
        self.mag_set = 0;
        self.in_paragraph = false;
        self.segments.uses = Uses::default();
        self.st.discard_record(self.cur_level);
    }

    /// The state that a trial begun here can read outside the table of equivalents.
    fn trial_surroundings(&mut self) -> H128 {
        let mut s = Sink::new("trial");
        self.surroundings_but_input_into(&mut s);
        s.usize(self.in_open);
        s.i32(self.align_state);
        s.h(list_hash(&self.cur_list));
        s.h(self.loaded_hash());
        for file in &self.read_files {
            s.bool(file.is_some());
        }
        s.finish()
    }

    /// Whether a trial begun at this place, reached through [`Engine::visit`], would do
    /// what the one with this basis did.
    pub fn has_basis(&mut self, basis: &Basis) -> bool {
        if basis.unrecorded {
            return false;
        }
        self.begin_trial();
        self.trial_surroundings() == basis.surroundings
            && self.st.holds_values(&basis.read)
            && self.fs.finds_as_before(&basis.lookups)
    }

    /// Runs `text` from here, as if a file with it were read. Leaves the engine in
    /// the state that gives: call it through [`Engine::visit`].
    pub fn run_trial(&mut self, text: &str, limits: TrialLimits) -> Trial {
        self.begin_trial();
        let surroundings = self.trial_surroundings();
        let in_main_list = self.lists.nest.is_empty() && !self.output_active;
        let fonts = self.st.font_count();
        let lookups = self.fs.lookups_mark();
        let (written, journal, level) = (self.written.len(), self.st.journal_len(), self.cur_level);
        let open: Vec<usize> = self.out.writes.iter().map(|w| w.as_ref().map_or(0, Vec::len)).collect();
        let of_the_run = std::mem::take(&mut *self.prov);
        self.prov.enabled = true;
        let interrupt = self.interrupt.replace(StopRequest::AfterCommands(0));
        self.trial = Some(Box::new(Running {
            limits,
            started: Instant::now(),
            calls: 0,
            interrupt: interrupt.clone(),
            files_open: self.in_open + 1,
            named_in_writes: FxHashSet::default(),
            end: None,
        }));
        self.fs.look_up_only(true);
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
        let lookups = self.fs.lookups_since(lookups);
        let basis = Basis {
            read: self.st.take_values_read(journal, fonts),
            surroundings,
            lookups: lookups.clone(),
            unrecorded: !in_main_list || self.segments.uses.has(Uses::OUTSIDE),
        };
        Trial {
            end: if ran.is_err() { TrialEnd::Panicked } else { running.end.unwrap_or(TrialEnd::Stopped) },
            basis,
            prov,
            files: self.spans.file_names(),
            sought: lookups.into_iter().filter_map(|l| Some(l.key.strip_prefix("tex:")?.to_string())).collect(),
            written: files,
            named_in_writes: running.named_in_writes,
            counts_before,
            level,
            calls: running.calls,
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
        let source = Source::Text(Text::new(text.as_bytes().into()).at(0));
        self.begin_file_reading(FileName::File(TRIAL_FILE.into()), source)?;
        if let InputLevel::File(f) = &mut self.cur {
            f.state = LineState::NewLine;
        }
        self.command_loop()
    }

    /// Notes what a `\write` of `toks` to `stream` names in the trial being run, if any.
    pub(crate) fn note_write_in_trial(&mut self, stream: i32, toks: &[Token]) {
        let Some(running) = self.trial.as_deref_mut().filter(|_| (0..16).contains(&stream)) else { return };
        let mut depth = 0;
        for &token in toks {
            if token.is_cs() {
                if depth == 0 {
                    running.named_in_writes.insert(token.cs_id());
                }
            } else if token.cmd() == Cmd::LEFT_BRACE {
                depth += 1;
            } else if token.cmd() == Cmd::RIGHT_BRACE {
                depth -= 1;
            }
        }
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
