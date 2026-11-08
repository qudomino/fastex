mod common;

use common::SplitMix;
use fastex_core::checkpoint::{EngineCheckpoint, StateHashes};
use fastex_core::codes;
use fastex_core::engine::{Engine, Interaction};
use fastex_core::files::DateTime;
use fastex_core::hash::H128;
use fastex_core::input::{FileSystem, InputLevel, Source};
use fastex_core::maincontrol::RunState;
use fastex_core::state::Loc;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

const JOB: &str = "cutoff";

const WORDS: &[&str] = &[
    "the",
    "of",
    "a",
    "state",
    "engine",
    "paragraph",
    "token",
    "list",
    "macro",
    "expansion",
    "is",
    "and",
    "to",
    "in",
    "that",
    "we",
    "for",
    "with",
    "page",
    "box",
    "glue",
    "which",
    "every",
    "document",
    "cache",
    "checkpoint",
    "hash",
    "journal",
    "restore",
    "segment",
    "line",
    "break",
    "font",
    "counter",
    "label",
    "reference",
    "section",
    "figure",
    "brown",
    "quick",
    "lazy",
    "dog",
    "jumps",
    "over",
    "typesetting",
    "hyphenation",
    "measure",
    "kerning",
];

struct Document {
    name: String,
    text: String,
    paragraph_starts: Vec<usize>,
}

fn generate(name: &str, paragraphs: usize, footnotes: bool, seed: u64) -> Document {
    let mut rng = SplitMix::new(seed);
    let mut text = String::from(
        "\\input plain\n\\newcount\\secno\n\\def\\section#1{\\global\\advance\\secno by 1 \\bigskip\\mark{\\the\\secno}\
         \\noindent{\\bf\\the\\secno. #1}\\par\\nobreak\\medskip}\n\
         \\headline={\\tenrm Section \\topmark\\hfil}\n\n",
    );
    let mut paragraph_starts = Vec::new();
    for p in 0..paragraphs {
        if p % 12 == 0 {
            text.push_str(&format!("\\section{{Part {}}}\n\n", p / 12 + 1));
        }
        paragraph_starts.push(text.len());
        let words = rng.range(60, 140);
        for w in 0..words {
            let word = WORDS[rng.below(WORDS.len() as u64) as usize];
            if rng.below(40) == 0 {
                text.push_str(&format!("{{\\it {word}}}"));
            } else {
                text.push_str(word);
            }
            if footnotes && rng.below(400) == 0 {
                text.push_str("\\footnote*{A footnote about the state hash.}");
            }
            text.push(if w % 12 == 11 { '\n' } else { ' ' });
        }
        text.push_str(".\n\n");
    }
    text.push_str("\\bye\n");
    Document { name: name.into(), text, paragraph_starts }
}

struct Edit {
    name: &'static str,
    at: usize,
    remove: usize,
    insert: String,
}

fn edits(doc: &Document) -> Vec<Edit> {
    let middle = doc.paragraph_starts[doc.paragraph_starts.len() / 2 + 1];
    let line_end = middle + doc.text[middle..].find('\n').unwrap();
    let word = |w: &str| middle + doc.text[middle..].find(w).unwrap_or(0);
    let first_word_len = doc.text[middle..].find([' ', '\n']).unwrap();
    vec![
        Edit {
            name: "retype a word, same length",
            at: middle,
            remove: first_word_len,
            insert: "X".repeat(first_word_len),
        },
        Edit { name: "change one word", at: word(" "), remove: 1, insert: " typesetting ".into() },
        Edit {
            name: "add words to a source line",
            at: line_end,
            remove: 0,
            insert: " and a few more words to make one more typeset line of text in this paragraph".into(),
        },
        Edit { name: "add a source line", at: line_end, remove: 0, insert: "\nan inserted source line".into() },
        Edit { name: "add a paragraph", at: middle, remove: 0, insert: "A short new paragraph.\n\n".into() },
        Edit { name: "add a section", at: middle, remove: 0, insert: "\\section{Inserted}\n\n".into() },
    ]
}

fn engine(text: &str) -> Engine {
    let cwd = std::env::temp_dir();
    let mut fs = FileSystem::new(cwd);
    fs.overlay.insert(format!("{JOB}.tex"), Rc::from(text.as_bytes()));
    let mut e = Engine::new(fs);
    e.interaction = Interaction::Batch;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.set_random_seed(1);
    e
}

fn quiescent_in_vertical_mode(e: &Engine) -> bool {
    e.input_stack.len() == 1
        && matches!(&e.cur, InputLevel::File(f) if f.index == 1)
        && e.cur_level == 1
        && e.cond_stack.is_empty()
        && e.lists.nest.is_empty()
        && e.mode == codes::VMODE as i32
        && e.cur_list.is_empty()
        && !e.output_active
}

fn remaining_in_main_file(e: &Engine) -> Option<(usize, usize)> {
    let InputLevel::File(f) = &e.cur else { return None };
    let Source::Text { data, pos } = &f.source else { return None };
    Some((e.fs.suffix_identity(data, *pos).1, f.loc))
}

fn hashes_ignoring_line_numbers(e: &mut Engine) -> H128 {
    let InputLevel::File(f) = &mut e.cur else { unreachable!() };
    let saved = (f.line, e.line, e.skip_line, e.if_line, e.lists.mode_line);
    let InputLevel::File(f) = &mut e.cur else { unreachable!() };
    f.line = 0;
    (e.line, e.skip_line, e.if_line, e.lists.mode_line) = (0, 0, 0, 0);
    let h = e.state_hash();
    let InputLevel::File(f) = &mut e.cur else { unreachable!() };
    f.line = saved.0;
    (e.line, e.skip_line, e.if_line, e.lists.mode_line) = (saved.1, saved.2, saved.3, saved.4);
    h
}

fn eqtb_terms(e: &Engine) -> FxHashMap<Loc, H128> {
    e.st.eqtb.locations().map(|l| (l, e.st.eqtb.location_term(l))).filter(|(_, t)| *t != H128::default()).collect()
}

fn loc_name(e: &Engine, loc: Loc) -> String {
    match loc {
        Loc::Meaning(cs) => format!("\\{}", e.cs_text(cs)),
        Loc::Count(i) => format!("\\count{i}"),
        Loc::Dimen(i) => format!("\\dimen{i}"),
        Loc::Skip(i) => format!("\\skip{i}"),
        Loc::Toks(i) => format!("\\toks{i}"),
        Loc::Box(i) => format!("\\box{i}"),
        other => format!("{other:?}"),
    }
}

struct Point {
    steps: u64,
    position: (usize, usize),
    hashes: StateHashes,
    no_lines: H128,
    pages: usize,
    terms: Option<FxHashMap<Loc, H128>>,
}

struct Run {
    points: Vec<Point>,
    checkpoints: Vec<EngineCheckpoint>,
    seconds: f64,
    hashing: f64,
    checkpointing: f64,
    steps: u64,
}

fn drive(
    e: &mut Engine,
    start: bool,
    keep_checkpoints: bool,
    terms_after: usize,
    mut stop: impl FnMut(&Point) -> bool,
) -> Run {
    let t = Instant::now();
    let (mut hashing, mut checkpointing, mut diagnosing) = (0.0, 0.0, 0.0);
    let mut points = Vec::new();
    let mut checkpoints = Vec::new();
    let mut was_horizontal = false;
    e.pause_at_step = e.steps + 1;
    let mut r = if start { e.start_run(JOB) } else { e.resume() };
    while r == Ok(RunState::Paused) {
        was_horizontal |= e.mode.unsigned_abs() == codes::HMODE;
        if was_horizontal && quiescent_in_vertical_mode(e) {
            was_horizontal = false;
            let position = remaining_in_main_file(e).unwrap();
            let h = Instant::now();
            let hashes = e.state_hashes();
            hashing += h.elapsed().as_secs_f64();
            let d = Instant::now();
            let no_lines = hashes_ignoring_line_numbers(e);
            let terms = (position.0 <= terms_after).then(|| eqtb_terms(e));
            diagnosing += d.elapsed().as_secs_f64();
            let p = Point { steps: e.steps, position, hashes, no_lines, pages: e.dvi.pages.len(), terms };
            let c = Instant::now();
            let cp = e.checkpoint();
            checkpointing += c.elapsed().as_secs_f64();
            if keep_checkpoints {
                checkpoints.push(cp);
            }
            let done = stop(&p);
            points.push(p);
            if done {
                break;
            }
        }
        e.pause_at_step = e.steps + 1;
        r = e.resume();
    }
    let seconds = t.elapsed().as_secs_f64() - diagnosing;
    Run { points, checkpoints, seconds, hashing, checkpointing, steps: e.steps }
}

fn experiment(doc: &Document, edit: &Edit) {
    let mut e = engine(&doc.text);
    let remaining_after_edit = doc.text.len() - (edit.at + edit.remove);
    let old = drive(&mut e, true, true, remaining_after_edit, |_| false);
    let by_position: BTreeMap<(usize, usize), usize> = old
        .points
        .iter()
        .enumerate()
        .filter(|(_, p)| p.position.0 <= remaining_after_edit)
        .map(|(i, p)| (p.position, i))
        .collect();

    e.fs.apply_edit(&format!("{JOB}.tex"), edit.at..edit.at + edit.remove, edit.insert.as_bytes()).unwrap();
    let k = (0..old.checkpoints.len())
        .rev()
        .find(|&k| e.restore(&old.checkpoints[k]).is_ok())
        .expect("some checkpoint precedes the edit");
    let restored_steps = old.points[k].steps;

    let mut converged: Option<(usize, usize)> = None;
    let mut converged_no_lines: Option<usize> = None;
    let mut differing: BTreeMap<Vec<&'static str>, usize> = BTreeMap::new();
    let mut last_terms: Option<(FxHashMap<Loc, H128>, usize)> = None;
    let mut matched = 0;
    let mut after_edit = 0;
    let new = drive(&mut e, false, true, remaining_after_edit, |p| {
        if p.position.0 > remaining_after_edit {
            return false;
        }
        after_edit += 1;
        let Some(&i) = by_position.get(&p.position) else { return false };
        matched += 1;
        let o = &old.points[i];
        if converged_no_lines.is_none() && p.no_lines == o.no_lines {
            converged_no_lines = Some(after_edit);
        }
        if p.hashes.combined() == o.hashes.combined() {
            converged = Some((after_edit, i));
            return true;
        }
        *differing.entry(p.hashes.differing(&o.hashes)).or_default() += 1;
        last_terms = Some((p.terms.clone().unwrap(), i));
        false
    });
    let old_after_restore: f64 = old.steps as f64 - restored_steps as f64;
    let paragraphs_after_edit = old.points.iter().filter(|p| p.position.0 <= remaining_after_edit).count();
    println!("#### {} — {}", doc.name, edit.name);
    println!(
        "- old run: {} paragraph-end checkpoints, {} pages, {:.0} ms; restored checkpoint {} (step {}), {} paragraph ends after the edit",
        old.points.len(),
        old.points.last().map_or(0, |p| p.pages),
        old.seconds * 1e3,
        k,
        restored_steps,
        paragraphs_after_edit
    );
    let n = old.points.len().max(1) as f64;
    println!(
        "- per paragraph end in the old run: state_hashes {:.1} µs, checkpoint {:.1} µs (included in the run time)",
        old.hashing / n * 1e6,
        old.checkpointing / n * 1e6
    );
    match converged {
        Some((n, i)) => println!(
            "- **converged** at the {n}th paragraph end after the edit (old checkpoint {i}, page {} of {}), after {} of the {} remaining steps ({:.1}%), {:.0} ms of re-run",
            old.points[i].pages,
            old.points.last().unwrap().pages,
            new.steps - restored_steps,
            old_after_restore,
            100.0 * (new.steps - restored_steps) as f64 / old_after_restore,
            new.seconds * 1e3
        ),
        None => println!(
            "- **did not converge**: {matched} of {after_edit} paragraph ends after the edit matched an old position; re-ran {:.0} ms",
            new.seconds * 1e3
        ),
    }
    match converged_no_lines {
        Some(n) => println!("- ignoring line numbers it would converge at the {n}th paragraph end after the edit"),
        None => println!("- ignoring line numbers it still does not converge"),
    }
    for (components, count) in &differing {
        println!("  - {count} checkpoints differ in: {}", components.join(", "));
    }
    if converged.is_none()
        && let Some((terms, i)) = last_terms
        && let Some(old_terms) = &old.points[i].terms
    {
        let mut locs: Vec<Loc> = terms.iter().filter(|(l, t)| old_terms.get(l) != Some(t)).map(|(l, _)| *l).collect();
        locs.extend(old_terms.keys().filter(|l| !terms.contains_key(l)));
        locs.sort_by_key(|l| format!("{l:?}"));
        locs.dedup();
        let names: Vec<String> = locs.iter().take(20).map(|&l| loc_name(&e, l)).collect();
        println!("  - at the last matched checkpoint, {} eqtb locations differ: {}", locs.len(), names.join(" "));
    }
}

fn main() {
    let docs = [
        generate("plain, 240 paragraphs", 240, false, 11),
        generate("plain with footnotes, 240 paragraphs", 240, true, 12),
    ];
    for doc in &docs {
        for edit in edits(doc) {
            experiment(doc, &edit);
        }
    }
}
