//! Trying commands out for the language server (see [`fastex_lsp::trials`]): the
//! engine goes to a checkpoint of the last run where the command has the meaning
//! asked about, runs it there on a dummy argument, and comes back.

use std::collections::{HashMap, HashSet, VecDeque};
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
use fastex_core::state::Meaning;
use fastex_core::token::CsId;
use fastex_core::trial::{Basis, TRIAL_FILE, Trial, TrialEnd, TrialLimits};
use fastex_lsp::analysis::{Event, MeaningInfo};
use fastex_lsp::trials::{Learnt, MOST_GROUPS, Reply, Results, Trials, Tried, trial_text};

use crate::bibliography::asked_in;
use crate::fastex::{Message, panic_message};
use crate::language::{Exporter, name_of, resolve};

/// The most places a command's meaning is looked for at, before anything is typeset
/// and after that.
const PLACES_VISITED: usize = 12;

/// The most results of trials of one command that are kept.
const RESULTS_KEPT: usize = 8;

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

/// A command's trials at one place, with one brace group more in each, and what they
/// showed.
struct Known {
    bases: Vec<Basis>,
    learnt: Arc<Learnt>,
    /// The checkpoints, by serial number, where these trials were run or looked at again,
    /// and whether they would show the same there.
    holds_at: HashMap<u64, bool>,
}

impl Known {
    fn finds_the_same_files(&self, engine: &Tex) -> bool {
        self.bases.iter().all(|b| engine.fs.finds_as_before(b.lookups()))
    }
}

#[derive(Default)]
struct OfCommand {
    trials: Vec<Known>,
    /// The meanings that the server has asked about and that a result was given for.
    asked: Vec<Arc<MeaningInfo>>,
    /// The meaning the command had at each checkpoint it was looked up at.
    meanings: HashMap<u64, Meaning>,
}

/// The results of the trials in a session, by command.
#[derive(Default)]
pub struct KnownTrials(HashMap<String, OfCommand>);

impl KnownTrials {
    /// Forgets the checkpoints that are not among `places`.
    fn keep_places(&mut self, places: &[&EngineCheckpoint]) {
        let kept: HashSet<u64> = places.iter().map(|cp| cp.serial()).collect();
        for of_command in self.0.values_mut() {
            of_command.meanings.retain(|serial, _| kept.contains(serial));
            of_command.trials.iter_mut().for_each(|k| k.holds_at.retain(|serial, _| kept.contains(serial)));
        }
    }

    /// The first of `places` where `is_wanted` holds of the meaning of `cs`.
    fn place_with<'a>(
        &mut self,
        engine: &mut Tex,
        (command, cs): (&str, CsId),
        places: &[&'a EngineCheckpoint],
        mut is_wanted: impl FnMut(&mut Tex, &Meaning) -> bool,
    ) -> Option<&'a EngineCheckpoint> {
        let meanings = &mut self.0.entry(command.to_string()).or_default().meanings;
        let mut unlike: Vec<Meaning> = Vec::new();
        for (i, place) in places.iter().enumerate() {
            if !meanings.contains_key(&place.serial()) {
                let ahead = if i == 0 { &places[..1] } else { &places[i..] };
                let new: Vec<_> = ahead.iter().filter(|cp| !meanings.contains_key(&cp.serial())).collect();
                let marks: Vec<usize> = new.iter().map(|cp| cp.journal_len()).collect();
                let found = engine.st.meanings_at(cs, &marks);
                meanings.extend(new.iter().map(|cp| cp.serial()).zip(found));
            }
            let meaning = &meanings[&place.serial()];
            if unlike.iter().any(|m| m.same(meaning)) {
                continue;
            }
            if is_wanted(engine, meaning) {
                return Some(place);
            }
            unlike.push(meaning.clone());
        }
        None
    }

    /// The result that holds at the checkpoint `serial`, if one is known to.
    fn holding_at(&self, engine: &Tex, command: &str, serial: u64) -> Option<Arc<Learnt>> {
        let holds = |k: &&Known| k.holds_at.get(&serial) == Some(&true) && k.finds_the_same_files(engine);
        self.0.get(command)?.trials.iter().find(holds).map(|k| k.learnt.clone())
    }

    /// Whether it is known of every result for `command` if it holds at the checkpoint `serial`.
    fn looked_at(&self, command: &str, serial: u64) -> bool {
        self.0.get(command).is_none_or(|c| c.trials.iter().all(|k| k.holds_at.contains_key(&serial)))
    }

    /// Looks which results hold here, at the checkpoint `serial`, those of other commands
    /// included, so that they need not be looked at in visits of their own, until `stop`
    /// is set.
    fn look_again(&mut self, engine: &mut Tex, serial: u64, stop: &AtomicBool) {
        let known = self.0.values_mut().flat_map(|c| &mut c.trials);
        for known in known.take_while(|_| !stop.load(Ordering::Relaxed)) {
            known.holds_at.entry(serial).or_insert_with(|| known.bases.iter().all(|b| engine.has_basis(b)));
        }
    }

    fn add(&mut self, command: &str, serial: u64, bases: Vec<Basis>, learnt: Arc<Learnt>) {
        let trials = &mut self.0.entry(command.to_string()).or_default().trials;
        trials.retain(|k| k.holds_at.get(&serial) != Some(&true));
        if trials.len() == RESULTS_KEPT {
            trials.remove(0);
        }
        trials.push(Known { bases, learnt, holds_at: HashMap::from([(serial, true)]) });
    }

    fn remember_asked(&mut self, command: &str, meaning: &Arc<MeaningInfo>) {
        let asked = &mut self.0.entry(command.to_string()).or_default().asked;
        if !asked.iter().any(|m| m.reads_as(meaning)) {
            asked.push(meaning.clone());
        }
    }

    fn take_asked(&mut self) -> Vec<(String, Vec<Arc<MeaningInfo>>)> {
        let commands = self.0.iter_mut().filter(|(_, c)| !c.asked.is_empty());
        commands.map(|(name, c)| (name.clone(), std::mem::take(&mut c.asked))).collect()
    }
}

/// The document whose last run the trials go back into.
pub struct Ran<'a> {
    pub dir: &'a Path,
    pub recorded: &'a Recorded,
}

/// Tries `command` at a place where it has the meaning `meaning`, unless `stop` is
/// set before the trial ends. An earlier result is used where it holds.
pub fn try_out(
    engine: &mut Tex,
    exporter: &mut Exporter,
    known: &mut KnownTrials,
    ran: &Ran,
    (command, meaning): (&str, &Arc<MeaningInfo>),
    stop: &Arc<AtomicBool>,
) -> Reply {
    let Some(cs) = lookup(engine, command) else { return Reply::Nowhere };
    with_places(engine, known, ran, stop, |engine, known, places| {
        let Some(place) = place_of(engine, exporter, known, places, (command, cs), meaning) else {
            return Reply::Nowhere;
        };
        let Some(learnt) = result_at(engine, known, place, command, stop) else { return Reply::NotNow };
        known.remember_asked(command, meaning);
        Reply::Learnt(learnt)
    })
}

/// The results given for earlier runs that hold in this one, looked for until `stop` is set.
/// No command is tried.
pub fn still_holding(
    engine: &mut Tex,
    exporter: &mut Exporter,
    known: &mut KnownTrials,
    ran: &Ran,
    stop: &Arc<AtomicBool>,
) -> Results {
    let mut holding = Results::new();
    with_places(engine, known, ran, stop, |engine, known, places| {
        for (command, meanings) in known.take_asked() {
            let Some(cs) = lookup(engine, &command) else { continue };
            for meaning in meanings {
                let interrupted = stop.load(Ordering::Relaxed);
                let learnt = (!interrupted)
                    .then(|| place_of(engine, exporter, known, places, (&command, cs), &meaning))
                    .flatten()
                    .and_then(|place| known_at(engine, known, place, &command, stop));
                if learnt.is_some() || stop.load(Ordering::Relaxed) {
                    known.remember_asked(&command, &meaning);
                }
                if let (Some(learnt), Some(name)) = (learnt, exporter.name(engine, cs)) {
                    holding.entry(name).or_default().push((meaning, learnt));
                }
            }
        }
    });
    holding
}

fn lookup(engine: &Tex, command: &str) -> Option<CsId> {
    engine.cs.lookup_chars(&command.chars().map(u32::from).collect::<Vec<u32>>())
}

/// Runs `f` with the places where commands can be tried; `stop` interrupts the engine.
fn with_places<T>(
    engine: &mut Tex,
    known: &mut KnownTrials,
    ran: &Ran,
    stop: &Arc<AtomicBool>,
    f: impl FnOnce(&mut Tex, &mut KnownTrials, &[&EngineCheckpoint]) -> T,
) -> T {
    let apart = std::mem::take(&mut engine.places_to_visit);
    let places = places(engine, ran, &apart);
    known.keep_places(&places);
    let interrupt = engine.interrupt.replace(stop.clone().into());
    let result = f(engine, known, &places);
    engine.interrupt = interrupt;
    engine.places_to_visit = apart;
    result
}

/// The first of `places` where the command has the meaning `meaning`.
fn place_of<'a>(
    engine: &mut Tex,
    exporter: &mut Exporter,
    known: &mut KnownTrials,
    places: &[&'a EngineCheckpoint],
    command: (&str, CsId),
    meaning: &MeaningInfo,
) -> Option<&'a EngineCheckpoint> {
    engine.apart_from_run(|engine| {
        let is_wanted = |engine: &mut Tex, m: &Meaning| exporter.spells_out_as(engine, m, meaning);
        known.place_with(engine, command, places, is_wanted)
    })
}

/// The result of an earlier trial of the command, if one holds at `place`.
fn known_at(
    engine: &mut Tex,
    known: &mut KnownTrials,
    place: &EngineCheckpoint,
    command: &str,
    stop: &AtomicBool,
) -> Option<Arc<Learnt>> {
    let serial = place.serial();
    if let Some(learnt) = known.holding_at(engine, command, serial) {
        return Some(learnt);
    }
    if !stop.load(Ordering::Relaxed) && !known.looked_at(command, serial) {
        engine.visit(place, |e| known.look_again(e, serial, stop)).ok()?;
    }
    known.holding_at(engine, command, serial)
}

/// What the command does at `place`, from an earlier trial if that holds there. `None`
/// when the trial was interrupted.
fn result_at(
    engine: &mut Tex,
    known: &mut KnownTrials,
    place: &EngineCheckpoint,
    command: &str,
    stop: &Arc<AtomicBool>,
) -> Option<Arc<Learnt>> {
    if let Some(learnt) = known_at(engine, known, place, command, stop) {
        return Some(learnt);
    }
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let serial = place.serial();
    let (bases, learnt) = run(engine, place, command, stop)?;
    let learnt = Arc::new(learnt);
    known.add(command, serial, bases, learnt.clone());
    Some(learnt)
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
    place: &EngineCheckpoint,
    command: &str,
    stop: &Arc<AtomicBool>,
) -> Option<(Vec<Basis>, Learnt)> {
    let mut bases = Vec::new();
    loop {
        let groups = bases.len() + 1;
        let text = trial_text(command, groups);
        let mut trial = engine.visit(place, |e| e.run_trial(&text, TrialLimits::default())).ok()?;
        if trial.end == TrialEnd::Interrupted || stop.load(Ordering::Relaxed) {
            return None;
        }
        bases.push(std::mem::take(&mut trial.basis));
        if trial.end == TrialEnd::ReadsOn && groups < MOST_GROUPS {
            continue;
        }
        let learnt = match trial.end {
            TrialEnd::Panicked => Learnt::default(),
            _ => Learnt::of(command, tried(engine, text, trial)),
        };
        return Some((bases, learnt));
    }
}

/// The record of a trial in the language server's terms.
fn tried(engine: &Tex, text: String, trial: Trial) -> Tried {
    let trial_file = trial.files.iter().position(|f| **f == *TRIAL_FILE).map(|i| i as u32 + 1);
    let mut names: Vec<Arc<str>> = Vec::new();
    let mut ids: HashMap<u32, Option<u32>> = HashMap::new();
    let mut events = Vec::new();
    let mut outlines = false;
    for mut event in trial.prov.record.entries() {
        let name = match &mut event {
            Event::Define { name, meaning, implicit, .. } => {
                *implicit |= trial.prov.meaning_of(*meaning).meaning.cmd() == Cmd::RELAX;
                *meaning = 0;
                Some(name)
            }
            Event::Call { name, .. } | Event::Lookup { name, .. } => Some(name),
            Event::Count { .. } => None,
            Event::Outline { .. } => {
                outlines = true;
                continue;
            }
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
        named_in_writes: trial.named_in_writes.iter().filter_map(|&cs| name_of(engine, cs)).collect(),
        outlines,
        counts_before: trial.counts_before,
        level: trial.level,
        ended: matches!(trial.end, TrialEnd::TextEnded | TrialEnd::Stopped),
    }
}

/// Runs `trial`, checking that it leaves the state of `engine` as it was when `verify`
/// is set. `None` when it panicked or did not: the engine cannot be used any more.
pub fn guarded<T>(engine: &mut Tex, verify: bool, trial: impl FnOnce(&mut Tex) -> T) -> Option<T> {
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
    use fastex_core::input::FileSystem;
    use fastex_lsp::analysis::{MeaningKind, NameId};

    fn meaning() -> Arc<MeaningInfo> {
        Arc::new(MeaningInfo {
            text: "macro:#1->".into(),
            kind: MeaningKind::Macro,
            math_only: false,
            atom: None,
            params: None,
            register: None,
            refs: Vec::new(),
            only_refs: false,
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

    const DOCUMENT: &str = "\\input plain \\newif\\iflong
\\def\\refer#1{\\iflong\\csname long@#1\\endcsname\\else\\csname short@#1\\endcsname\\fi}
The beginning.\\par
One paragraph.\\par
\\longfalse{}
Another paragraph.\\par
\\bye
";

    #[test]
    fn a_command_is_tried_again_only_when_what_its_trial_read_has_changed() {
        let mut fs = FileSystem::new(std::env::temp_dir());
        fs.overlay.insert("doc.tex".into(), DOCUMENT.as_bytes().into());
        let mut engine = Tex::new(fs);
        engine.prov.enabled = true;
        engine.fix_mark_spacing(1);
        let mut recorded = engine.run_recorded("doc").expect("not interrupted");
        let mut known = KnownTrials::default();
        let stop = Arc::new(AtomicBool::new(false));
        let mut try_at_last_place = |engine: &mut Tex, recorded: &Recorded| {
            let last = recorded.marks.iter().filter_map(|m| m.checkpoint.as_ref()).next_back().unwrap();
            let learnt = result_at(engine, &mut known, last, "refer", &stop).expect("not interrupted");
            (last.serial(), learnt)
        };
        let mut results = vec![try_at_last_place(&mut engine, &recorded)];
        let mut text = DOCUMENT.to_string();
        for (old, new) in [("One", "A first"), ("longfalse", "longtrue"), ("Another", "Yet another")] {
            let at = text.find(old).unwrap();
            engine.fs.apply_edit("doc.tex", at..at + old.len(), new.as_bytes()).unwrap();
            text.replace_range(at..at + old.len(), new);
            assert!(engine.rerun_recorded(&mut recorded, &["doc.tex".into()]).restored.is_some());
            results.push(try_at_last_place(&mut engine, &recorded));
        }
        assert!(results.windows(2).all(|r| r[0].0 != r[1].0), "every edit gives a new last place");
        let kept: Vec<bool> = results.windows(2).map(|r| Arc::ptr_eq(&r[0].1, &r[1].1)).collect();
        assert_eq!(kept, [true, false, true]);
    }

    #[test]
    fn a_run_takes_over_the_results_whose_trials_would_do_the_same_in_it() {
        let dir = std::env::temp_dir();
        let mut fs = FileSystem::new(dir.clone());
        fs.overlay.insert("doc.tex".into(), DOCUMENT.as_bytes().into());
        let mut engine = Tex::new(fs);
        engine.prov.enabled = true;
        engine.fix_mark_spacing(1);
        let mut exporter = Exporter::start(&mut engine, &HashMap::new());
        let mut recorded = engine.run_recorded("doc").expect("not interrupted");
        let stop = Arc::new(AtomicBool::new(false));
        let log = &recorded.out.provenance;
        let analysis = exporter.export(&mut engine, log, &dir, &dir.join("doc.tex"), &recorded.reads, &stop).unwrap();
        let refer = analysis.names.iter().position(|n| **n == *"refer").unwrap() as NameId;
        let defined = analysis.events().find_map(|e| match e {
            Event::Define { name, meaning, .. } if name == refer => Some(meaning),
            _ => None,
        });
        let meaning = analysis.meanings[defined.unwrap() as usize].clone().unwrap();
        let mut known = KnownTrials::default();
        let mut text = DOCUMENT.to_string();
        let mut taken_over = Vec::new();
        for (old, new) in [("One", "A first"), ("longfalse", "longtrue"), ("Another", "Yet another")] {
            let ran = Ran { dir: &dir, recorded: &recorded };
            let tried = try_out(&mut engine, &mut exporter, &mut known, &ran, ("refer", &meaning), &stop);
            let Reply::Learnt(learnt) = tried else { panic!("{tried:?}") };
            let at = text.find(old).unwrap();
            engine.fs.apply_edit("doc.tex", at..at + old.len(), new.as_bytes()).unwrap();
            text.replace_range(at..at + old.len(), new);
            assert!(engine.rerun_recorded(&mut recorded, &["doc.tex".into()]).restored.is_some());
            let ran = Ran { dir: &dir, recorded: &recorded };
            let holding = still_holding(&mut engine, &mut exporter, &mut known, &ran, &stop);
            let same =
                holding.get(&refer).is_some_and(|found| matches!(&found[..], [(_, l)] if Arc::ptr_eq(l, &learnt)));
            assert!(same || holding.is_empty());
            taken_over.push(same);
        }
        assert_eq!(taken_over, [true, false, true]);
    }
}
