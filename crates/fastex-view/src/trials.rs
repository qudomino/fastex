//! Trying commands out for the language server (see [`fastex_lsp::trials`]): the
//! engine goes to a checkpoint of the last run where the command has the meaning
//! asked about, runs it there on a dummy argument, and comes back.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::cmd::Cmd;
use fastex_core::engine::Engine as Tex;
use fastex_core::incremental::Recorded;
use fastex_core::token::CsId;
use fastex_core::trial::{TRIAL_FILE, Trial, TrialEnd, TrialLimits};
use fastex_lsp::analysis::{Event, MeaningInfo};
use fastex_lsp::trials::{Learnt, MOST_GROUPS, Reply, Trials, Tried, trial_text};

use crate::bibliography::asked_in;
use crate::fastex::{Message, panic_message};
use crate::language::{Exporter, name_of, resolve};

/// The most places a command's meaning is looked for at, before anything is typeset
/// and after that.
const PLACES_VISITED: usize = 12;

/// The most meanings of one command whose trials are kept.
const MEANINGS_KEPT: usize = 8;

/// A request to the engine thread for a trial.
pub struct Request {
    command: String,
    meaning: Arc<MeaningInfo>,
    replies: Vec<Sender<Reply>>,
}

/// Requests that wait until nothing else does.
#[derive(Default)]
pub struct Waiting(VecDeque<Request>);

impl Waiting {
    /// Adds a request, to be answered together with an earlier one for the same trial.
    pub fn push(&mut self, request: Request) {
        let same = |r: &&mut Request| r.command == request.command && Arc::ptr_eq(&r.meaning, &request.meaning);
        match self.0.iter_mut().find(same) {
            Some(earlier) => earlier.replies.extend(request.replies),
            None => self.0.push_back(request),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Answers the first request with `run`.
    pub fn answer_next(&mut self, run: impl FnOnce(&str, &Arc<MeaningInfo>) -> Reply) {
        let Some(request) = self.0.pop_front() else { return };
        let answer = run(&request.command, &request.meaning);
        for reply in request.replies {
            let _ = reply.send(answer.clone());
        }
    }
}

/// Asks the engine thread for trials.
pub struct EngineTrials {
    pub jobs: Sender<Message>,
}

impl EngineTrials {
    /// Sends a request for a trial. `None` when the engine thread has stopped.
    fn ask(&self, command: &str, meaning: &Arc<MeaningInfo>) -> Option<Receiver<Reply>> {
        let (reply, answer) = crossbeam_channel::bounded(1);
        let request = Request { command: command.to_string(), meaning: meaning.clone(), replies: vec![reply] };
        self.jobs.send(Message::Try(request)).ok()?;
        Some(answer)
    }
}

impl Trials for EngineTrials {
    fn try_out(&self, command: &str, meaning: &Arc<MeaningInfo>, give_up: &dyn Fn() -> bool) -> Reply {
        while let Some(answer) = self.ask(command, meaning) {
            let reply = loop {
                match answer.recv_timeout(Duration::from_millis(1)) {
                    Ok(reply) => break reply,
                    Err(RecvTimeoutError::Timeout) if !give_up() => {}
                    Err(_) => return Reply::NotNow,
                }
            };
            if give_up() || !matches!(reply, Reply::NotNow) {
                return reply;
            }
        }
        Reply::NotNow
    }
}

/// A trial's result and the macros it called with the hashes of their meanings: it
/// holds wherever they have those.
struct Known {
    called: Vec<(CsId, u64)>,
    learnt: Arc<Learnt>,
}

/// The results of the trials in a session, by command.
#[derive(Default)]
pub struct KnownTrials(HashMap<String, Vec<Known>>);

impl KnownTrials {
    fn find(&self, engine: &Tex, command: &str) -> Option<Arc<Learnt>> {
        let holds = |k: &&Known| k.called.iter().all(|&(cs, hash)| engine.meaning(cs).hash64() == hash);
        self.0.get(command)?.iter().find(holds).map(|k| k.learnt.clone())
    }

    fn add(&mut self, command: &str, known: Known) {
        let of_command = self.0.entry(command.to_string()).or_default();
        if of_command.len() == MEANINGS_KEPT {
            of_command.remove(0);
        }
        of_command.push(known);
    }
}

/// The document whose last run the trials go back into.
pub struct Ran<'a> {
    pub dir: &'a Path,
    pub recorded: &'a Recorded,
}

/// Tries `command` at a place where it has the meaning `meaning`, unless `stop` is
/// set before the trial ends. An earlier result is used without going anywhere when
/// it holds where the engine stands.
pub fn try_out(
    engine: &mut Tex,
    exporter: &mut Exporter,
    known: &mut KnownTrials,
    ran: &Ran,
    (command, meaning): (&str, &Arc<MeaningInfo>),
    stop: &Arc<AtomicBool>,
) -> Reply {
    let characters: Vec<u32> = command.chars().map(u32::from).collect();
    let Some(cs) = engine.cs.lookup_chars(&characters) else { return Reply::Nowhere };
    let learnt_here =
        engine.apart_from_run(|e| exporter.has_meaning(e, cs, meaning).then(|| known.find(e, command)).flatten());
    if let Some(learnt) = learnt_here {
        return Reply::Learnt(learnt);
    }
    let apart = std::mem::take(&mut engine.places_to_visit);
    let interrupt = engine.interrupt.replace(stop.clone());
    let mut reply = Reply::Nowhere;
    for place in places(engine, ran, &apart) {
        if stop.load(Ordering::Relaxed) {
            reply = Reply::NotNow;
            break;
        }
        let has_meaning = |engine: &mut Tex, exporter: &mut Exporter| exporter.has_meaning(engine, cs, meaning);
        let there = engine.visit(place, |e| has_meaning(e, exporter).then(|| known.find(e, command)));
        let Ok(Some(found)) = there else { continue };
        reply = match found.or_else(|| run(engine, known, place, command, stop)) {
            Some(learnt) => Reply::Learnt(learnt),
            None => Reply::NotNow,
        };
        break;
    }
    engine.interrupt = interrupt;
    engine.places_to_visit = apart;
    reply
}

/// The checkpoints to look for the command's meaning at: the last and the first place
/// outside groups after something was typeset, those before that from the last one
/// back, and places spread over the document. They are the marks of the run and those
/// it keeps `apart`.
fn places<'a>(engine: &Tex, ran: &'a Ran, apart: &'a [EngineCheckpoint]) -> Vec<&'a EngineCheckpoint> {
    let written: Vec<_> =
        ran.recorded.out.written.iter().map(|w| resolve(ran.dir, &engine.fs.written_name(&w.name))).collect();
    let in_source = |cp: &&EngineCheckpoint| {
        let file = cp.file_read_next().map(|name| resolve(ran.dir, name));
        file.is_some_and(|f| f.starts_with(ran.dir) && !written.contains(&f))
    };
    let marks = ran.recorded.marks.iter().filter_map(|m| m.checkpoint.as_ref());
    let mut all: Vec<&EngineCheckpoint> = apart.iter().chain(marks).filter(in_source).collect();
    all.sort_by_key(|cp| cp.steps());
    let (mut body, preamble): (Vec<_>, Vec<_>) = all.into_iter().partition(|cp| cp.typeset_anything());
    let outermost = body.iter().map(|cp| cp.group_level()).min();
    body.retain(|cp| Some(cp.group_level()) == outermost);
    let ends = body.last().into_iter().chain(body.first());
    let before = preamble.iter().rev().take(PLACES_VISITED);
    let spread = (1..PLACES_VISITED).filter_map(|i| body.get(i * body.len() / PLACES_VISITED));
    let mut chosen: Vec<&EngineCheckpoint> = Vec::new();
    for &cp in ends.chain(before).chain(spread) {
        if !chosen.iter().any(|c| std::ptr::eq(*c, cp)) {
            chosen.push(cp);
        }
    }
    chosen
}

/// Runs the trial at `place`, with more arguments as long as the command reads on
/// for them. `None` when it was interrupted.
fn run(
    engine: &mut Tex,
    known: &mut KnownTrials,
    place: &EngineCheckpoint,
    command: &str,
    stop: &Arc<AtomicBool>,
) -> Option<Arc<Learnt>> {
    let mut groups = 1;
    let (text, trial) = loop {
        let text = trial_text(command, groups);
        let trial = engine.visit(place, |e| e.run_trial(&text, TrialLimits::default())).ok()?;
        if trial.end == TrialEnd::Interrupted || stop.load(Ordering::Relaxed) {
            return None;
        }
        if trial.end != TrialEnd::ReadsOn || groups == MOST_GROUPS {
            break (text, trial);
        }
        groups += 1;
    };
    let called = trial.called.clone();
    let learnt = match trial.end {
        TrialEnd::Panicked => Learnt::default(),
        _ => Learnt::of(command, tried(engine, text, trial)),
    };
    let learnt = Arc::new(learnt);
    known.add(command, Known { called, learnt: learnt.clone() });
    Some(learnt)
}

/// The record of a trial in the language server's terms.
fn tried(engine: &Tex, text: String, trial: Trial) -> Tried {
    let trial_file = trial.files.iter().position(|f| **f == *TRIAL_FILE).map(|i| i as u32 + 1);
    let mut names: Vec<Arc<str>> = Vec::new();
    let mut ids: HashMap<u32, Option<u32>> = HashMap::new();
    let mut events = Vec::new();
    for mut event in trial.prov.record.entries() {
        let name = match &mut event {
            Event::Define { name, meaning, implicit, .. } => {
                *implicit |= trial.prov.meaning_of(*meaning).meaning.cmd() == Cmd::RELAX;
                *meaning = 0;
                Some(name)
            }
            Event::Call { name, .. } | Event::Lookup { name, .. } => Some(name),
            Event::Count { .. } => None,
            _ => continue,
        };
        if let Some(name) = name {
            let id = *ids.entry(*name).or_insert_with(|| {
                names.push(name_of(engine, CsId(*name))?);
                Some(names.len() as u32 - 1)
            });
            let Some(id) = id else { continue };
            *name = id;
        }
        event.places_mut().for_each(|p| p.file = u32::from(Some(p.file) == trial_file));
        events.push(event);
    }
    let asked = asked_in(&trial.written);
    Tried {
        text,
        names,
        events,
        sought: trial.sought,
        citations: asked.citations,
        naming: asked.naming,
        counts_before: trial.counts_before,
        level: trial.level,
        ended: matches!(trial.end, TrialEnd::TextEnded | TrialEnd::Stopped),
    }
}

/// Runs `trial`, checking that it leaves the state of `engine` as it was when `verify`
/// is set. `None` when it panicked or did not: the engine cannot be used any more.
pub fn guarded(engine: &mut Tex, verify: bool, trial: impl FnOnce(&mut Tex) -> Reply) -> Option<Reply> {
    let before = verify.then(|| engine.state_hash());
    let reply = catch_unwind(AssertUnwindSafe(|| trial(engine)));
    match reply {
        Ok(_) if before.is_some_and(|before| before != engine.state_hash()) => {
            eprintln!("fastex: trying a command out changed the engine's state");
            None
        }
        Ok(reply) => Some(reply),
        Err(payload) => {
            eprintln!("fastex: trying a command out panicked: {}", panic_message(payload.as_ref()));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastex_lsp::analysis::MeaningKind;

    fn meaning() -> Arc<MeaningInfo> {
        Arc::new(MeaningInfo {
            text: "macro:#1->".into(),
            kind: MeaningKind::Macro,
            math_only: false,
            params: None,
            register: None,
            refs: Vec::new(),
            csname_patterns: Vec::new(),
        })
    }

    fn learnt() -> Reply {
        Reply::Learnt(Arc::default())
    }

    #[test]
    fn all_who_ask_for_the_same_trial_get_its_result() {
        let meaning = meaning();
        let mut waiting = Waiting::default();
        let answers = [(); 2].map(|()| {
            let (reply, answer) = crossbeam_channel::bounded(1);
            waiting.push(Request { command: "cmd".into(), meaning: meaning.clone(), replies: vec![reply] });
            answer
        });
        waiting.answer_next(|_, _| learnt());
        assert!(waiting.is_empty(), "the trial is run once");
        assert!(answers.iter().all(|a| matches!(a.try_recv(), Ok(Reply::Learnt(_)))));
    }

    #[test]
    fn an_interrupted_trial_is_asked_for_until_it_is_run() {
        let (jobs, incoming) = crossbeam_channel::unbounded();
        let engine = std::thread::spawn(move || {
            for reply in std::iter::repeat_n(Reply::NotNow, 5).chain([learnt()]) {
                let Ok(Message::Try(request)) = incoming.recv() else { panic!("a request for a trial") };
                request.replies[0].send(reply).unwrap();
            }
        });
        let trials = EngineTrials { jobs };
        let meaning = meaning();
        assert!(matches!(trials.try_out("cmd", &meaning, &|| false), Reply::Learnt(_)));
        engine.join().unwrap();
        assert!(matches!(trials.try_out("cmd", &meaning, &|| false), Reply::NotNow), "the engine is gone");
    }
}
