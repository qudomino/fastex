//! Trials of commands: what they record, what bounds them, and that nothing of them
//! is left behind.
#![cfg(not(feature = "no-journal"))]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::engine::{Engine, Interaction};
use fastex_core::files::DateTime;
use fastex_core::incremental::Recorded;
use fastex_core::input::FileSystem;
use fastex_core::maincontrol::RunState;
use fastex_core::provenance::{Event, ProvenanceLog};
use fastex_core::segments::{Segment, Segments};
use fastex_core::spans::Span;
use fastex_core::state::{Loc, Meaning, Value};
use fastex_core::token::{CsId, IdentityNumbers};
use fastex_core::trial::{Trial, TrialEnd, TrialLimits};
use fastex_font::FontStore;

const DOC: &str = r"\input plain
\catcode`\@=11
\newcount\sectno \newcount\subno \newwrite\notes
\immediate\openout\notes=notes.txt
\input settings
\def\refer#1{\csname r@#1\endcsname}
\def\heading#1{\global\advance\sectno by 1 \global\subno=0 {\bf\the\sectno. #1}\par}
\def\key#1{\immediate\write\notes{key #1}}
\def\later#1{\write\notes{later #1}}
\def\show#1{\openin1=#1.png \ifeof1 \input #1.fig \fi\closein1 }
\def\two#1#2{\refer{#1}\refer{#2}}
\def\forever#1{\forever{#1}}
\def\double#1{\double{#1#1}}
\def\swell#1{\setbox0\hbox{}\loop\setbox0\hbox{\copy0\copy0}\iftrue\repeat}
\def\broken#1{\undefinedcommand\errmessage{#1}}
\def\dump#1{\immediate\openout\notes=other.txt \immediate\write\notes{#1}\immediate\closeout\notes}
\def\page#1{#1\vfill\eject}
\def\stop#1{\end}
\def\remember#1{\global\hyphenation{rem-em-ber}\gdef\kept{#1}\global\font\big=cmbx12 \big #1}
\catcode`\@=12
First paragraph with some words that are typeset.

\heading{One}
\key{first}\later{second}
Second paragraph with some more words.

{\it Third paragraph.\par}
Fourth paragraph.

\bye
";

fn work_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("trials-empty-cwd");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn engine() -> Engine {
    let mut fs = FileSystem::new(work_dir());
    fs.overlay.insert("doc.tex".into(), Rc::from(DOC.as_bytes()));
    fs.overlay.insert("settings.tex".into(), Rc::from(&b"\\def\\setting{1}\n"[..]));
    fs.overlay.insert("trial.tex".into(), Rc::from(&b"A chapter.\n"[..]));
    let mut e = Engine::new(fs);
    e.interaction = Interaction::Nonstop;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.prov.enabled = true;
    e.enable_display(FontStore::new());
    e
}

fn recorded() -> (Engine, Recorded) {
    let mut e = engine();
    (e.paragraph_pause_spacing, e.max_paragraph_pause_spacing) = (1, 1);
    let rec = e.run_recorded("doc").expect("not interrupted");
    (e, rec)
}

fn marks(rec: &Recorded) -> Vec<&EngineCheckpoint> {
    let in_document = |cp: &&EngineCheckpoint| cp.file_read_next().is_some_and(|f| f.ends_with("doc.tex"));
    rec.marks.iter().filter_map(|m| m.checkpoint.as_ref()).filter(in_document).collect()
}

fn try_at(e: &mut Engine, cp: &EngineCheckpoint, text: &str) -> Trial {
    let before = e.state_hash();
    let trial = e.visit(cp, |e| e.run_trial(text, TrialLimits::default())).expect("a checkpoint of the run");
    assert_eq!(e.state_hash(), before, "{text} leaves the state as it was");
    trial
}

fn names_looked_up(trial: &Trial, e: &Engine) -> Vec<String> {
    let looked_up = trial.prov.record.entries().filter_map(|ev| match ev {
        Event::Lookup { name, .. } => Some(e.cs_text(CsId(name)).to_string()),
        _ => None,
    });
    looked_up.collect()
}

#[test]
fn a_trial_records_what_the_command_does_with_its_argument() {
    let (mut e, rec) = recorded();
    let last = *marks(&rec).last().unwrap();
    let trial = try_at(&mut e, last, "\\refer{qzx}.\n");
    assert_eq!(trial.end, TrialEnd::TextEnded);
    assert_eq!(names_looked_up(&trial, &e), ["r@qzx"]);

    let trial = try_at(&mut e, last, "\\heading{qzx}.\n");
    let counts: Vec<i32> = trial
        .prov
        .record
        .entries()
        .filter_map(|e| match e {
            Event::Count { value, .. } => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(counts, [2, 0], "the document's one heading was counted before it");
    assert!(trial.counts_before.iter().any(|&(_, before)| before == 1), "{:?}", trial.counts_before);

    let trial = try_at(&mut e, last, "\\key{qzx}\\later{no}.\n");
    let written: Vec<(&str, &[u8])> = trial.written.iter().map(|(n, d)| (n.as_str(), &d[..])).collect();
    assert_eq!(written, [("notes.txt", &b"key qzx\n"[..])]);

    let trial = try_at(&mut e, last, "\\show{qzx}.\n");
    assert_eq!(trial.sought, ["qzx.png", "qzx.fig"]);
}

#[test]
fn a_command_that_reads_on_says_so() {
    let (mut e, rec) = recorded();
    let last = *marks(&rec).last().unwrap();
    assert_eq!(try_at(&mut e, last, "\\two{qzx}.\n").end, TrialEnd::TextEnded, "the full stop is its argument");
    assert_eq!(try_at(&mut e, last, "\\two{qzx}\n").end, TrialEnd::ReadsOn);
    assert_eq!(try_at(&mut e, last, "\\two{qzx").end, TrialEnd::ReadsOn);
}

#[test]
fn a_trial_goes_on_after_a_file_with_the_name_of_its_own() {
    let (mut e, rec) = recorded();
    let last = *marks(&rec).last().unwrap();
    let trial = try_at(&mut e, last, "\\input trial \\refer{qzx}.\n");
    assert_eq!(trial.sought, ["trial"]);
    assert_eq!(names_looked_up(&trial, &e), ["r@qzx"]);
}

#[test]
fn a_run_without_a_record_keeps_no_places_to_visit() {
    let mut e = engine();
    e.prov.enabled = false;
    e.run_recorded("doc").expect("not interrupted");
    assert!(e.places_to_visit.is_empty());
}

/// What a trial did, in words, apart from its messages, which name the place in the document.
fn described(e: &mut Engine, trial: &mut Trial) -> String {
    let log = ProvenanceLog { record: trial.prov.record.clone(), files: trial.files.clone() };
    std::mem::swap(&mut *e.prov, &mut trial.prov);
    let mut record = e.describe_provenance(&log);
    record.retain(|line| !line.starts_with("message"));
    std::mem::swap(&mut *e.prov, &mut trial.prov);
    let Trial { end, sought, written, counts_before, level, .. } = trial;
    format!("{end:?} {sought:?} {written:?} {counts_before:?} {level} {record:?}")
}

const SWITCHED: &str = r"\input plain
\catcode`\@=11
\newcount\seen \newif\iflong \newwrite\notes
\def\refer#1{\csname r@#1\endcsname}
\def\choose#1{\iflong\csname long@#1\endcsname\else\csname short@#1\endcsname\fi}
\def\number@#1{\advance\seen by 1 \csname\the\seen @#1\endcsname}
\def\note#1{\immediate\write\notes{#1}}
\def\look#1{\openin1=#1.png \ifeof1 \else\csname found@#1\endcsname\fi\closein1 }
\def\filling#1{\hrule height 0.97\vsize \penalty0 \csname fill@#1\endcsname}
\def\skewed#1{\csname\the\skewchar\tenrm @#1\endcsname}
First paragraph.\par
Second paragraph.\par
\longtrue \advance\seen by 1
Third paragraph.\par
\longfalse \immediate\openout\notes=notes
Fourth paragraph.\par
\skewchar\tenrm=65 \immediate\closeout\notes
Fifth paragraph.\par
\vskip 100pt
Sixth paragraph.\par
Last paragraph.\par
\bye
";

/// Whether the trial of `text` at each mark of [`SWITCHED`] holds at each other mark,
/// after checking that it does the same at those where it does.
fn holds(text: &str) -> Vec<Vec<bool>> {
    let mut e = engine();
    e.fs.overlay.insert("doc.tex".into(), Rc::from(SWITCHED.as_bytes()));
    (e.paragraph_pause_spacing, e.max_paragraph_pause_spacing) = (1, 1);
    let rec = e.run_recorded("doc").expect("not interrupted");
    let marks = marks(&rec);
    assert_eq!(marks.len(), 7);
    let mut trials: Vec<(Trial, String)> = Vec::new();
    for cp in &marks {
        let mut trial = try_at(&mut e, cp, text);
        let done = described(&mut e, &mut trial);
        trials.push((trial, done));
    }
    let mut holds = Vec::new();
    for (i, (trial, done)) in trials.iter().enumerate() {
        let there: Vec<bool> = marks.iter().map(|cp| e.visit(cp, |e| e.has_basis(&trial.basis)).unwrap()).collect();
        for (j, _) in there.iter().enumerate().filter(|(_, holds)| **holds) {
            assert_eq!(done, &trials[j].1, "{text} at mark {i} and at mark {j}");
        }
        holds.push(there);
    }
    holds
}

#[test]
fn a_trial_holds_where_all_that_it_read_is_the_same() {
    let same = |of_mark: [u8; 7]| -> Vec<Vec<bool>> {
        of_mark.iter().map(|a| of_mark.iter().map(|b| a == b).collect()).collect()
    };
    let file_is_open = same([0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(holds("\\refer{x}\n"), file_is_open);
    assert_eq!(holds("\\note{x}\n"), file_is_open);
    assert_eq!(holds("\\look{x}\n"), file_is_open);
    assert_eq!(holds("\\filling{x}\n"), file_is_open, "a trial starts on an empty page");
    assert_eq!(holds("\\choose{x}\n"), same([0, 0, 1, 2, 0, 0, 0]));
    assert_eq!(holds("\\number@{x}\n"), same([0, 0, 1, 2, 1, 1, 1]));
    assert_eq!(holds("\\skewed{x}\n"), same([0, 0, 0, 1, 2, 2, 2]));
}

#[test]
fn a_trial_that_uses_what_nothing_records_holds_nowhere_else() {
    for text in ["\\undefinedcommand.\n", "\\csname\\the\\pdfelapsedtime\\endcsname\n"] {
        assert_eq!(holds(text), vec![vec![false; 7]; 7], "{text}");
    }
}

#[test]
fn a_trial_holds_as_long_as_the_same_files_are_found() {
    let (mut e, rec) = recorded();
    let last = *marks(&rec).last().unwrap();
    let trial = try_at(&mut e, last, "\\show{qzx}.\n");
    let holds = |e: &mut Engine| e.visit(last, |e| e.has_basis(&trial.basis)).unwrap();
    assert!(!holds(&mut e), "a missing file is an error, of which there is no record");
    assert!(e.fs.finds_as_before(trial.basis.lookups()));
    e.fs.overlay.insert("qzx.png".into(), Rc::from(&b""[..]));
    assert!(!e.fs.finds_as_before(trial.basis.lookups()));
    let trial = try_at(&mut e, last, "\\show{qzx}.\n");
    let holds = |e: &mut Engine| e.visit(last, |e| e.has_basis(&trial.basis)).unwrap();
    assert!(holds(&mut e));
    e.fs.overlay.remove("qzx.png");
    assert!(!holds(&mut e));
}

#[test]
fn the_meanings_at_checkpoints_are_those_found_in_visits() {
    let (mut e, rec) = recorded();
    let apart = std::mem::take(&mut e.places_to_visit);
    let places: Vec<&EngineCheckpoint> = apart.iter().chain(marks(&rec)).collect();
    let marks: Vec<usize> = places.iter().map(|cp| cp.journal_len()).collect();
    for name in ["setting", "refer", "bye", "it", "undefinedhere", "bf"] {
        let cs = e.cs.multi(name);
        let found = e.st.meanings_at(cs, &marks);
        for (cp, found) in places.iter().zip(found) {
            let there = e.visit(cp, |e| e.meaning(cs).clone()).unwrap();
            assert!(there.same(&found), "\\{name}");
        }
    }
}

fn on_the_stack_of_a_host(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(256 << 20).spawn(f).unwrap().join().unwrap()
}

#[test]
fn trials_end_whatever_the_command_does() {
    on_the_stack_of_a_host(|| {
        let (mut e, rec) = recorded();
        let last = *marks(&rec).last().unwrap();
        let limit = Duration::from_secs(if cfg!(debug_assertions) { 20 } else { 2 });
        for (text, ends) in [
            ("\\forever{x}.\n", &[TrialEnd::OutOfCalls, TrialEnd::OutOfTime][..]),
            ("\\double{x}.\n", &[TrialEnd::OutOfMemory, TrialEnd::OutOfTime]),
            ("\\swell{x}.\n", &[TrialEnd::OutOfCalls, TrialEnd::OutOfTime]),
            ("\\broken{x}.\n", &[TrialEnd::TextEnded]),
            ("\\stop{x}.\n", &[TrialEnd::Stopped]),
            ("\\input qzxnofile \n", &[TrialEnd::Stopped]),
        ] {
            let started = Instant::now();
            let trial = try_at(&mut e, last, text);
            assert!(ends.contains(&trial.end), "{text} ends with {:?}", trial.end);
            assert!(started.elapsed() < limit, "{text} took {:?}", started.elapsed());
        }
    });
}

#[test]
fn a_trial_stops_when_it_is_interrupted() {
    let (mut e, rec) = recorded();
    let last = *marks(&rec).last().unwrap();
    e.interrupt = Some(Arc::new(AtomicBool::new(true)));
    let trial = try_at(&mut e, last, "\\forever{x}.\n");
    assert_eq!((trial.end, trial.calls), (TrialEnd::Interrupted, 1));
}

/// Everything a build or the preview reads from the engine after a run, by name.
fn observable(e: &mut Engine) -> Vec<(&'static str, String)> {
    let out = e.run_outputs(false);
    let written: Vec<_> = out.written.iter().map(|w| (&w.name, String::from_utf8_lossy(&w.data), w.stream)).collect();
    let reads: Vec<String> = e.fs.reads_since(0).into_iter().map(|r| r.name).collect();
    vec![
        ("terminal", String::from_utf8_lossy(&out.term).into_owned()),
        ("log", String::from_utf8_lossy(&out.log).into_owned()),
        ("written files", format!("{written:?}")),
        ("pages", format!("{:?}", out.pages.iter().map(|p| p.content_hash()).collect::<Vec<_>>())),
        ("record", e.describe_provenance(&out.provenance).join("\n")),
        ("spans", format!("{:?}", (0..=e.spans.len() as u32).map(|i| e.spans.get(Span(i))).collect::<Vec<_>>())),
        ("files read", format!("{reads:?}")),
        ("files looked up", format!("{:?}", e.fs.lookups_mark())),
        ("state", format!("{:?} {} {}", e.state_hash(), e.steps, e.paragraph_ends_seen)),
    ]
}

#[test]
fn nothing_of_a_trial_is_left_behind() {
    let (mut e, rec) = recorded();
    let before = observable(&mut e);
    let places: Vec<&EngineCheckpoint> = marks(&rec);
    assert!(places.len() >= 4, "{} marks", places.len());
    let hashes: Vec<_> = places.iter().map(|cp| e.visit(cp, |e| e.state_hash()).unwrap()).collect();
    for text in [
        "\\refer{x}.\n",
        "\\heading{x}.\n",
        "\\key{x}\\later{x}.\n",
        "\\show{x}.\n",
        "\\broken{x}.\n",
        "\\dump{x}.\n",
        "\\page{x}.\n",
        "\\stop{x}.\n",
        "\\remember{x}.\n",
        "\\double{x}.\n",
        "\\input plain \\bye\n",
        "{\\bf unfinished",
        "$x^2",
    ] {
        for cp in &places {
            try_at(&mut e, cp, text);
        }
        for (now, before) in observable(&mut e).iter().zip(&before) {
            assert!(now == before, "after {text}: {}\n{}\nbefore:\n{}", now.0, now.1, before.1);
        }
    }
    for (cp, hash) in places.iter().zip(&hashes) {
        assert_eq!(e.visit(cp, |e| e.state_hash()).unwrap(), *hash, "the checkpoints stay valid");
    }
    assert_eq!(std::fs::read_dir(work_dir()).unwrap().count(), 0, "no file is written");
    e.restore(places[0]).expect("a restore after the trials");
    while e.resume().expect("the run goes on") == RunState::Paused {}
    let again = e.run_outputs(false);
    assert_eq!(again.log, rec.out.log, "the run goes on from an earlier checkpoint as it did");
    assert_eq!(again.pages.len(), rec.out.pages.len());
}

#[test]
fn places_before_the_first_paragraph_can_be_visited() {
    let (mut e, _rec) = recorded();
    let places = std::mem::take(&mut e.places_to_visit);
    let (body, places): (Vec<_>, Vec<_>) = places.into_iter().partition(|p| p.typeset_anything());
    assert_eq!(body.len(), 1, "a short document has one in its body");
    assert_eq!(places.len(), 2, "after plain and after settings");
    let defined = |e: &mut Engine, cp: &EngineCheckpoint| {
        let trial = try_at(e, cp, "\\ifx\\setting\\undefined\\message{no}\\else\\message{yes}\\fi\n");
        let text = trial.prov.record.entries().find_map(|ev| match ev {
            Event::Message { text, .. } => Some(trial.prov.text_of(text).to_string()),
            _ => None,
        });
        text.unwrap()
    };
    assert_eq!(defined(&mut e, &places[0]).trim(), "no");
    assert_eq!(defined(&mut e, &places[1]).trim(), "yes");
}

/// What the segments of a run read, wrote and used, with the numbers of the macros written,
/// which are given out in order in each engine.
fn recorded_in(segments: &[Segment]) -> Vec<String> {
    let number = |v: &Value| match v {
        Value::Meaning(Meaning::Macro(m)) => m.identity.number().map(|n| n % IdentityNumbers::BLOCK),
        _ => None,
    };
    let of_segment = |s: &Segment| {
        let writes = s.effect.writes.iter().map(|w| (w.loc, w.value.hash64(), w.level, number(&w.value)));
        let (reads, writes): (BTreeSet<u32>, Vec<_>) = (s.effect.reads.indices().collect(), writes.collect());
        format!("{:?} {} steps, reads {reads:?}, writes {writes:?}", s.effect.uses, s.effect.steps)
    };
    segments.iter().map(of_segment).collect()
}

const TRIED_AT_PAUSES: [&str; 3] = [
    "\\global\\sectno=7 \\let\\kept\\heading \\heading{x}\\refer{x}.\n",
    "{\\hsize=3in \\parindent=9pt \\subno=4 \\bf x\\par}\\the\\hsize\n",
    "\\remember{x}\\gdef\\heading{}\\catcode`\\?=13 \\setbox7\\hbox{x}\n",
];

/// Runs the document with a pause at every command after the first paragraph, and does
/// `at_pause` at each, with the checkpoint at the end of that paragraph.
/// All the texts are tried there first, since the numbers of the names they introduce stay
/// given out.
fn segments_of_run(mut at_pause: impl FnMut(&mut Engine, &EngineCheckpoint)) -> Vec<String> {
    let mut e = engine();
    *e.segments = Segments::recording();
    e.pause_at_paragraph_ends = true;
    assert_eq!(e.start_run("doc"), Ok(RunState::Paused));
    e.pause_at_paragraph_ends = false;
    let earlier = e.mark().checkpoint.unwrap();
    for text in TRIED_AT_PAUSES {
        try_at(&mut e, &earlier, text);
    }
    loop {
        at_pause(&mut e, &earlier);
        e.pause_at_step = e.steps + 1;
        if e.resume().expect("the run goes on") != RunState::Paused {
            return recorded_in(&e.segments.done);
        }
    }
}

#[test]
fn a_trial_leaves_the_segment_in_progress_as_it_was() {
    let untouched = segments_of_run(|_, _| {});
    assert!(untouched.len() > 4, "{} segments", untouched.len());
    let mut turn = 0;
    let tried = segments_of_run(|e, earlier| {
        try_at(e, earlier, TRIED_AT_PAUSES[turn % TRIED_AT_PAUSES.len()]);
        turn += 1;
    });
    assert!(turn > 20, "{turn} pauses");
    for (tried, untouched) in tried.iter().zip(&untouched) {
        assert_eq!(tried, untouched);
    }
    assert_eq!(tried.len(), untouched.len());
}

#[test]
fn a_trial_leaves_the_macros_of_a_format_their_identities() {
    let mut fs = FileSystem::new(work_dir());
    fs.overlay.insert("small.ini".into(), Rc::from(&b"\\input plain \\def\\old{x}\\dump"[..]));
    let format = Engine::new(fs).dump_format("small.ini").expect("a format");
    let mut fs = FileSystem::new(work_dir());
    fs.overlay.insert("doc.tex".into(), Rc::from(&b"\\let\\new\\old A paragraph.\\par Another.\\par\\bye\n"[..]));
    let mut e = Engine::from_format(&format, fs);
    e.interaction = Interaction::Nonstop;
    let rec = e.run_recorded("doc").expect("not interrupted");
    let old = e.cs.multi("old");
    let identity = |e: &Engine| match e.meaning(old) {
        Meaning::Macro(m) => m.identity.number(),
        _ => panic!("\\old is a macro"),
    };
    let before = identity(&e);
    assert!(before.is_some());
    let place = rec.marks.iter().find_map(|m| m.checkpoint.as_ref()).unwrap();
    try_at(&mut e, place, "\\let\\other\\old \\let\\another\\old \\other\n");
    assert_eq!(identity(&e), before);
}

#[test]
fn places_to_visit_leave_the_record_of_the_run_whole() {
    let (mut e, rec) = recorded();
    for name in ["bye", "sectno", "setting", "refer"] {
        let loc = Loc::Meaning(e.cs.multi(name));
        let written = rec.segments.iter().any(|s| s.effect.writes.iter().any(|w| w.loc == loc));
        assert!(written, "no segment has the definition of \\{name}");
    }
}
