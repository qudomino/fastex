#![cfg(not(feature = "no-journal"))]

#[path = "../benches/common/mod.rs"]
mod common;

use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::engine::{Engine, Interaction, R};
use fastex_core::files::DateTime;
use fastex_core::hash::H128;
use fastex_core::input::{FileSystem, InputLevel, Source};
use fastex_core::maincontrol::RunState;
use fastex_core::spans::Span;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct Doc {
    name: String,
    main: Vec<u8>,
    files: Vec<(String, Vec<u8>)>,
    interaction: Interaction,
    first_line: String,
}

#[derive(PartialEq, Debug)]
struct Outcome {
    result: R<RunState>,
    term: String,
    log: String,
    written: Vec<(String, Vec<u8>)>,
    dvi: Option<Vec<u8>>,
    pages: usize,
    spans: Vec<(String, u32, u32)>,
    hash: H128,
}

fn outcome(e: &Engine, result: R<RunState>) -> Outcome {
    Outcome {
        result,
        term: String::from_utf8_lossy(&e.out.term).into_owned(),
        log: String::from_utf8_lossy(&e.out.log).into_owned(),
        written: e.written.iter().map(|(n, d)| (n.clone(), d.to_vec())).collect(),
        dvi: e.dvi_file.as_ref().map(|d| d.to_vec()),
        pages: e.dvi.pages.len(),
        spans: (1..=e.spans.len() as u32)
            .filter_map(|i| e.spans.get(Span(i)))
            .map(|p| (e.spans.file_name(p.file).unwrap_or_default().to_string(), p.line, p.column))
            .collect(),
        hash: e.state_hash(),
    }
}

fn work_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("checkpoint-empty-cwd");
    std::fs::create_dir_all(&d).unwrap();
    d
}

const FIXED_SEED: i32 = 1_234_567;

fn engine(doc: &Doc) -> Engine {
    let mut fs = FileSystem::new(work_dir());
    fs.overlay.insert(format!("{}.tex", doc.name), Rc::from(&doc.main[..]));
    for (n, d) in &doc.files {
        fs.overlay.insert(n.clone(), Rc::from(&d[..]));
    }
    let mut e = Engine::new(fs);
    e.interaction = doc.interaction;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.set_random_seed(FIXED_SEED);
    e
}

fn run_with_pauses(
    e: &mut Engine,
    first: Option<&str>,
    pauses: &[u64],
    mut at_pause: impl FnMut(&mut Engine),
) -> R<RunState> {
    let from = e.steps;
    let mut next = pauses.iter().copied().filter(move |&p| p >= from);
    e.pause_at_step = next.next().unwrap_or(u64::MAX);
    let mut r = match first {
        Some(f) => e.start_run(f),
        None => e.resume(),
    };
    while r == Ok(RunState::Paused) {
        at_pause(e);
        e.pause_at_step = next.next().unwrap_or(u64::MAX);
        r = e.resume();
    }
    r
}

fn reads_the_clock(doc: &Doc) -> bool {
    String::from_utf8_lossy(&doc.main).contains("pdfelapsedtime")
}

fn check_replays(doc: &Doc, checkpoints: usize, seed: u64) -> Result<(), String> {
    let mut reference = engine(doc);
    let result = run_with_pauses(&mut reference, Some(&doc.first_line), &[], |_| {});
    let mut expected = outcome(&reference, result);
    let volatile = reads_the_clock(doc);
    let total = reference.steps;

    let mut rng = common::SplitMix::new(seed);
    let mut positions: Vec<u64> = (0..checkpoints).map(|_| rng.below(total + 1)).collect();
    positions.push(0);
    positions.sort_unstable();
    positions.dedup();

    let mut e = engine(doc);
    let mut marks: Vec<(EngineCheckpoint, H128)> = Vec::new();
    let result = run_with_pauses(&mut e, Some(&doc.first_line), &positions, |e| {
        let h = e.state_hash();
        let cp = e.checkpoint();
        assert_eq!(e.state_hash(), h, "taking a checkpoint changes the state hash");
        marks.push((cp, h));
    });
    let mut got = outcome(&e, result);
    if volatile {
        expected.hash = got.hash;
    }
    if got != expected {
        return Err(format!(
            "{}: pausing for checkpoints changed the run\n{}",
            doc.name,
            first_difference(&expected, &got)
        ));
    }
    let hashes: Vec<(u64, H128)> = marks.iter().map(|(cp, h)| (cp.steps(), *h)).collect();
    for k in (0..marks.len()).rev() {
        let (cp, h) = &marks[k];
        e.restore(cp).map_err(|err| format!("{}: restoring checkpoint at step {}: {err}", doc.name, cp.steps()))?;
        if e.state_hash() != *h {
            let now = e.state_hashes();
            return Err(format!(
                "{}: restoring the checkpoint at step {} does not restore its state hash ({:?})",
                doc.name,
                cp.steps(),
                now
            ));
        }
        let later: Vec<u64> = hashes[k + 1..].iter().map(|(s, _)| *s).collect();
        let mut seen = Vec::new();
        let result = run_with_pauses(&mut e, None, &later, |e| seen.push((e.steps, e.state_hash())));
        if seen != hashes[k + 1..] && !volatile {
            return Err(format!(
                "{}: after restoring step {}, the state hashes at later checkpoints differ",
                doc.name,
                cp.steps()
            ));
        }
        got = outcome(&e, result);
        if volatile {
            got.hash = expected.hash;
        }
        if got != expected {
            return Err(format!(
                "{}: continuing from the checkpoint at step {} of {total} differs from the original run\n{}",
                doc.name,
                cp.steps(),
                first_difference(&expected, &got)
            ));
        }
    }
    Ok(())
}

fn with_deep_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(1 << 30).spawn(f).unwrap().join().unwrap()
}

fn first_difference(a: &Outcome, b: &Outcome) -> String {
    fn diff(what: &str, a: &str, b: &str) -> Option<String> {
        if a == b {
            return None;
        }
        let i = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
        let at = |s: &str| s.get(i.saturating_sub(80)..(i + 80).min(s.len())).unwrap_or("").to_string();
        Some(format!("{what} differs at byte {i}:\n  expected …{:?}…\n  got      …{:?}…", at(a), at(b)))
    }
    let mut out = Vec::new();
    if a.result != b.result {
        out.push(format!("result: expected {:?}, got {:?}", a.result, b.result));
    }
    out.extend(diff("terminal", &a.term, &b.term));
    out.extend(diff("log", &a.log, &b.log));
    if a.written != b.written {
        out.push("written files differ".into());
    }
    if a.dvi != b.dvi {
        out.push(format!("dvi differs ({} pages vs {})", a.pages, b.pages));
    }
    if a.hash != b.hash {
        out.push("final state hash differs".into());
    }
    out.join("\n")
}

fn split_case(text: &[u8]) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let mut main = Vec::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for line in text.split_inclusive(|&b| b == b'\n') {
        let s = String::from_utf8_lossy(line);
        if let Some(name) = s.strip_prefix("%%% file: ") {
            files.push((name.trim_end().to_string(), Vec::new()));
            continue;
        }
        match files.last_mut() {
            Some((_, body)) => body.extend_from_slice(line),
            None => main.extend_from_slice(line),
        }
    }
    (main, files)
}

fn corpus() -> Vec<Doc> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/diff");
    let mut paths: Vec<PathBuf> = walk(&root);
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let (main, files) = split_case(&std::fs::read(&p).unwrap());
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            let mut interaction = Interaction::Nonstop;
            let mut first_line = format!("{name}.tex");
            for line in String::from_utf8_lossy(&main).lines() {
                let Some(d) = line.strip_prefix("%! ") else { break };
                if let Some(v) = d.strip_prefix("interaction=") {
                    interaction = match v.trim() {
                        "batchmode" => Interaction::Batch,
                        "nonstopmode" => Interaction::Nonstop,
                        "scrollmode" => Interaction::Scroll,
                        _ => Interaction::ErrorStop,
                    };
                } else if let Some(v) = d.strip_prefix("firstline ") {
                    first_line = v.to_string();
                }
            }
            let category = p.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
            Doc { name: format!("{category}/{name}").replace('/', "__"), main, files, interaction, first_line }
        })
        .map(|mut d| {
            let short = d.name.rsplit("__").next().unwrap().to_string();
            if d.first_line == format!("{short}.tex") {
                d.first_line = format!("{}.tex", d.name);
            }
            d
        })
        .collect()
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "tex") {
            out.push(p);
        }
    }
    out
}

fn bench_docs(scale: f64) -> Vec<Doc> {
    common::programs(scale)
        .into_iter()
        .map(|p| Doc {
            name: format!("bench-{}", p.name),
            main: p.source(true).into_bytes(),
            files: Vec::new(),
            interaction: Interaction::Batch,
            first_line: format!("bench-{}", p.name),
        })
        .collect()
}

#[test]
fn restoring_any_checkpoint_and_continuing_reproduces_the_run_on_the_diff_corpus() {
    let (failures, total) = with_deep_stack(|| {
        let docs = corpus();
        assert!(docs.len() > 100, "the diff corpus is missing");
        let failures: Vec<String> = docs.iter().filter_map(|d| check_replays(d, 6, 0x5eed).err()).collect();
        (failures, docs.len())
    });
    assert!(failures.is_empty(), "{} of {total} documents fail:\n{}", failures.len(), failures.join("\n\n"));
}

#[test]
fn restoring_any_checkpoint_and_continuing_reproduces_the_run_on_the_benchmark_programs() {
    let failures: Vec<String> = bench_docs(0.01).iter().filter_map(|d| check_replays(d, 12, 0xbe9c).err()).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn plain_doc(name: &str, body: &str) -> Doc {
    Doc {
        name: name.into(),
        main: body.as_bytes().to_vec(),
        files: Vec::new(),
        interaction: Interaction::Nonstop,
        first_line: format!("{name}.tex"),
    }
}

#[test]
fn the_dvi_writer_keeps_its_bytes_and_position_once_the_file_is_finished() {
    let d = plain_doc("finished", "\\catcode`\\{=1 \\catcode`\\}=2 \\shipout\\hbox{}\\shipout\\hbox{}\\end\n");
    let mut e = engine(&d);
    start_paused(&mut e, "finished");
    let start = e.checkpoint();
    let start_layout = e.state_hashes().dvi_layout;
    e.pause_at_step = u64::MAX;
    assert_eq!(e.resume(), Ok(RunState::Finished));
    let file = e.dvi_file.clone().expect("two pages are shipped out");
    assert_eq!(e.dvi.pos(), file.len());
    assert_eq!(e.dvi.bytes[..], file[..]);
    let finished = e.state_hashes();
    e.restore(&start).unwrap();
    assert_eq!(e.dvi.pos(), 0);
    assert_eq!(e.state_hashes().dvi_layout, start_layout);
    e.pause_at_step = u64::MAX;
    assert_eq!(e.resume(), Ok(RunState::Finished));
    assert_eq!(e.dvi_file.as_deref(), Some(&file[..]));
    assert_eq!(e.state_hashes(), finished);
}

fn run_until(e: &mut Engine, mut stop: impl FnMut(&Engine) -> bool) -> bool {
    loop {
        if stop(e) {
            return true;
        }
        e.pause_at_step = e.steps + 1;
        if e.resume() != Ok(RunState::Paused) {
            return false;
        }
    }
}

fn start_paused(e: &mut Engine, first_line: &str) {
    e.pause_at_step = 0;
    assert_eq!(e.start_run(first_line), Ok(RunState::Paused));
}

fn main_file_line(e: &Engine) -> Option<i32> {
    let levels = e.input_stack.iter().chain(std::iter::once(&e.cur));
    levels
        .filter_map(|l| if let InputLevel::File(f) = l { Some(f) } else { None })
        .find(|f| f.index == 1)
        .map(|f| f.line)
}

fn at_top_level_of_main_file(e: &Engine) -> bool {
    e.input_stack.len() == 1 && matches!(&e.cur, InputLevel::File(f) if f.index == 1)
}

const PRE_A: &str = "\\catcode`\\{=1 \\catcode`\\}=2 \\count1=5 \\count1=7 \\def\\a{x}\\def\\a{y}\\begingroup\\count2=3 \\def\\b{z}\\endgroup\n";
const PRE_B: &str =
    "\\catcode`\\{=1 \\catcode`\\}=2 \\count1=7 \\def\\a{y}\\begingroup\\def\\b{w}\\count2=4 \\endgroup\n";

fn history_engine(pre: &str) -> Engine {
    let mut d = plain_doc("hist", "\\input pre\n\\count3=1\n\\count4=2\n\\end\n");
    d.files.push(("pre.tex".into(), pre.as_bytes().to_vec()));
    let mut e = engine(&d);
    for n in ["input", "catcode", "count", "def", "a", "begingroup", "b", "endgroup", "end"] {
        e.cs.multi(n);
    }
    start_paused(&mut e, "hist");
    assert!(run_until(&mut e, |e| main_file_line(e) == Some(2) && at_top_level_of_main_file(e)));
    e
}

#[test]
fn different_histories_reaching_the_same_state_hash_equal() {
    let a = history_engine(PRE_A);
    let mut b = history_engine(PRE_B);
    assert_eq!(a.state_hashes().differing(&b.state_hashes()), Vec::<&str>::new());
    assert_eq!(a.state_hash(), b.state_hash());
    b.checkpoint();
    assert_eq!(a.state_hash(), b.state_hash(), "taking a checkpoint is invisible to the hash");
}

#[test]
fn any_single_differing_component_changes_the_state_hash() {
    use fastex_core::expand::CondEntry;
    use fastex_core::group::SaveEntry;
    use fastex_core::node::Node;
    use fastex_core::state::{LEVEL_ONE, Loc};
    let mut e = history_engine(PRE_A);
    let base_hashes = e.state_hashes();
    let base = base_hashes.combined();
    let cp = e.checkpoint();
    type Change = (&'static str, &'static str, fn(&mut Engine));
    let changes: [Change; 14] = [
        ("an eqtb cell", "eqtb", |e| e.st.write(Loc::Count(200), 1, LEVEL_ONE)),
        ("a font dimen", "eqtb", |e| e.st.write(Loc::FontDimen(0, 2), 65536, LEVEL_ONE)),
        ("a save-stack entry", "grouping", |e| e.save.push(SaveEntry::Int(3))),
        ("the input position", "input", |e| {
            if let InputLevel::File(f) = &mut e.cur {
                f.loc += 1;
            }
        }),
        ("the position in the source text", "positions", |e| {
            if let InputLevel::File(f) = &mut e.cur
                && let Source::Text { pos, .. } = &mut f.source
            {
                *pos += 1;
            }
        }),
        ("a cond-stack entry", "conditions", |e| e.cond_stack.push(CondEntry { if_limit: 2, cur_if: 0, if_line: 1 })),
        ("the current list", "nest", |e| e.cur_list.push(Node::Penalty(10))),
        ("the current page", "page", |e| e.page.list.push(Node::Penalty(10))),
        ("dead cycles", "page", |e| e.dead_cycles = 1),
        ("the random generator", "random", |e| {
            e.unif_rand(100);
        }),
        ("the error count", "diagnostics", |e| e.error_count += 1),
        ("the current line number", "lines", |e| e.line += 1),
        ("the terminal column", "printer", |e| e.out.term_offset += 1),
        ("a glyph-to-Unicode entry", "pdf", |e| {
            e.glyph_unicode.insert("ff".into(), fastex_core::tounicode::GlyphUnicode::Code(0xfb00))
        }),
    ];
    for (what, component, change) in changes {
        change(&mut e);
        let h = e.state_hashes();
        assert_ne!(h.combined(), base, "changing {what} leaves the state hash unchanged");
        assert!(h.differing(&base_hashes).contains(&component), "changing {what} does not show in {component}");
        e.restore(&cp).unwrap();
        assert_eq!(e.state_hash(), base, "restoring after changing {what} does not restore the hash");
    }
}

fn line_numbers_read(body: &str) -> u64 {
    let mut e = engine(&plain_doc("lines", body));
    run_with_pauses(&mut e, Some("lines"), &[], |_| {}).unwrap();
    e.line_numbers_read
}

#[test]
fn only_printing_or_reading_a_line_number_counts_as_reading_it() {
    let prelude = "\\catcode`\\{=1 \\catcode`\\}=2\n\\begingroup\\gdef\\x{y}\\endgroup\n";
    assert_eq!(line_numbers_read(&format!("{prelude}\\message{{\\x}}\n\\end\n")), 0);
    assert!(line_numbers_read(&format!("{prelude}\\count1=\\inputlineno\n\\end\n")) > 0);
    assert!(line_numbers_read(&format!("{prelude}\\undefined\n\\end\n")) > 0, "an error shows its line");
    assert!(
        line_numbers_read(&format!("{prelude}\\iftrue\n\\end\n")) > 0,
        "an incomplete \\if is reported with its line"
    );
}

#[test]
fn the_files_a_run_opens_are_logged_and_restoring_forgets_later_ones() {
    let mut d = plain_doc("reads", "\\catcode`\\{=1 \\catcode`\\}=2\n\\input part\n\\end\n");
    d.files.push(("part.tex".into(), b"\\message{part}\n".to_vec()));
    let mut e = engine(&d);
    start_paused(&mut e, "reads");
    let names =
        |e: &Engine, from: usize| -> Vec<String> { e.fs.reads_since(from).into_iter().map(|r| r.name).collect() };
    assert_eq!(names(&e, 0), ["reads.tex"]);
    let cp = e.checkpoint();
    run_with_pauses(&mut e, None, &[], |_| {}).unwrap();
    assert_eq!(names(&e, cp.reads()), ["part.tex"]);
    e.restore(&cp).unwrap();
    assert_eq!(e.fs.reads_mark(), cp.reads());
}

#[test]
fn an_edit_reaches_every_name_its_text_is_overlaid_under() {
    let mut fs = FileSystem::new(work_dir());
    let text: Rc<[u8]> = Rc::from(&b"one\ntwo\n"[..]);
    fs.add_overlay("./a.tex".into(), text.clone());
    fs.add_overlay("/elsewhere/a.tex".into(), text.clone());
    fs.apply_edit("./a.tex", 4..7, b"TWO").unwrap();
    assert_eq!(&*fs.overlay["/elsewhere/a.tex"], b"one\nTWO\n");
    assert!(fs.is_same_or_later_version(&text, &fs.overlay["./a.tex"]));
    assert!(!fs.is_same_or_later_version(&fs.overlay["./a.tex"].clone(), &text));
}

#[test]
fn replacing_a_base_text_survives_undoing_the_files_a_run_wrote_over_it() {
    let mut fs = FileSystem::new(work_dir());
    fs.add_overlay("./x.aux".into(), Rc::from(&b"old base"[..]));
    let mark = fs.written_overlay_mark();
    fs.add_written("./x.aux".into(), Rc::from(&b"written"[..]));
    fs.replace_base("./x.aux", Rc::from(&b"new base"[..]));
    assert_eq!(&*fs.overlay["./x.aux"], b"written");
    fs.undo_written_overlays(mark);
    assert_eq!(&*fs.overlay["./x.aux"], b"new base");
}

const EDIT_DOC: &str = r"\catcode`\{=1 \catcode`\}=2 \catcode`\#=6
\countdef\n=10 \n=0
\def\step#1{\advance\n by 1 \message{[#1:\the\n]}}
\step{one}
\step{two}
\step{three}
\step{four}
\step{five}
\begingroup \step{six}
\step{seven} \endgroup
\step{eight}
\immediate\openout3=edited-out \immediate\write3{\the\n}
\step{nine}
\step{ten}
\immediate\closeout3
\end
";

fn line_offset(text: &str, line: usize) -> usize {
    text.split_inclusive('\n').take(line - 1).map(str::len).sum()
}

fn edited(text: &str, line: usize, from: &str, to: &str) -> (std::ops::Range<usize>, String) {
    let start = line_offset(text, line);
    let l = text[start..].split_inclusive('\n').next().unwrap();
    let i = l.find(from).expect("the text to replace is on that line");
    let range = start + i..start + i + from.len();
    let mut s = text.to_string();
    s.replace_range(range.clone(), to);
    (range, s)
}

fn check_edit(text: &str, checkpoint_before_line: i32, edit_line: usize, from: &str, to: &str) {
    let name = "edited";
    let (range, new_text) = edited(text, edit_line, from, to);
    let mut fresh = engine(&plain_doc(name, &new_text));
    let r = run_with_pauses(&mut fresh, Some(name), &[], |_| {});
    let expected = outcome(&fresh, r);

    let mut e = engine(&plain_doc(name, text));
    start_paused(&mut e, name);
    assert!(run_until(&mut e, |e| main_file_line(e).is_some_and(|l| l == checkpoint_before_line)));
    let cp = e.checkpoint();
    let r = run_with_pauses(&mut e, None, &[], |_| {});
    assert_ne!(outcome(&e, r), expected, "the edit makes a difference");
    e.fs.apply_edit(&format!("{name}.tex"), range, to.as_bytes()).unwrap();
    e.restore(&cp).unwrap();
    let r = run_with_pauses(&mut e, None, &[], |_| {});
    let got = outcome(&e, r);
    assert!(
        got == expected,
        "restoring before line {checkpoint_before_line} and re-running the edit of line {edit_line} differs from a fresh run\n{}",
        first_difference(&expected, &got)
    );
}

#[test]
fn an_edit_after_the_checkpoint_replays_like_a_fresh_run_of_the_edited_document() {
    check_edit(EDIT_DOC, 4, 7, "four", "FOUR");
    check_edit(EDIT_DOC, 4, 7, "four", "four and more");
    check_edit(EDIT_DOC, 5, 9, "\\step{six}", "\\step{six}\n\\step{six and a half}");
    check_edit(EDIT_DOC, 3, 12, "\\the\\n", "\\the\\n-\\the\\n");
    check_edit(EDIT_DOC, 6, 14, "ten", "");
}

#[test]
fn an_edit_before_the_checkpoint_refuses_to_restore() {
    let name = "edited";
    let (range, _) = edited(EDIT_DOC, 4, "one", "ONE");
    let mut e = engine(&plain_doc(name, EDIT_DOC));
    start_paused(&mut e, name);
    assert!(run_until(&mut e, |e| main_file_line(e) == Some(8)));
    let cp = e.checkpoint();
    run_with_pauses(&mut e, None, &[], |_| {}).unwrap();
    e.fs.apply_edit(&format!("{name}.tex"), range, b"ONE").unwrap();
    let err = e.restore(&cp).unwrap_err();
    assert!(err.to_string().contains("edited.tex was edited at byte"), "{err}");
}

#[test]
fn a_text_replaced_without_apply_edit_refuses_to_restore() {
    let name = "edited";
    let mut e = engine(&plain_doc(name, EDIT_DOC));
    start_paused(&mut e, name);
    assert!(run_until(&mut e, |e| main_file_line(e) == Some(8)));
    let cp = e.checkpoint();
    run_with_pauses(&mut e, None, &[], |_| {}).unwrap();
    e.fs.overlay.insert(format!("{name}.tex"), Rc::from(EDIT_DOC.replace("ten", "TEN").as_bytes()));
    let err = e.restore(&cp).unwrap_err();
    assert!(err.to_string().contains("without FileSystem::apply_edit"), "{err}");
}

const PLAIN_DOC: &str = r"\input plain
\hsize=3in \vsize=2in
\def\words{The quick brown fox jumps over the lazy dog, again and again, until the line is full. }
\def\para{\words\words\words\par}
\para
\para
\para
\para
\para
\para
\para
\para
\para
\para
\bye
";

#[test]
fn an_edit_of_a_paginated_plain_document_replays_like_a_fresh_run() {
    check_edit(PLAIN_DOC, 6, 9, "\\para", "\\words\\par");
    check_edit(PLAIN_DOC, 5, 12, "\\para", "\\para\\para\\para");
}

#[test]
fn a_run_pauses_once_at_the_end_of_each_paragraph_and_is_otherwise_unchanged() {
    let doc = plain_doc("paragraphs", PLAIN_DOC);
    let mut reference = engine(&doc);
    let r = run_with_pauses(&mut reference, Some("paragraphs"), &[], |_| {});
    let expected = outcome(&reference, r);
    let mut e = engine(&doc);
    e.pause_at_paragraph_ends = true;
    let mut pauses = 0;
    let mut r = e.start_run("paragraphs");
    while r == Ok(RunState::Paused) {
        assert!(e.quiescent_in_vertical_mode());
        pauses += 1;
        r = e.resume();
    }
    let got = outcome(&e, r);
    assert!(got == expected, "{}", first_difference(&expected, &got));
    assert!(pauses >= 10, "the document has ten paragraphs, but the run paused only {pauses} times");
}

const FORMAT_SOURCE: &str =
    "\\catcode`\\{=1 \\catcode`\\}=2 \\catcode`\\#=6 \\def\\greet#1{\\message{[hello #1]}}\\dump\n";

fn format_job(name: &str, body: &str) -> Doc {
    plain_doc(name, body)
}

fn engine_from(format: &fastex_core::format::Format, doc: &Doc) -> Engine {
    let mut e = Engine::from_format(format, doc_fs(doc));
    e.interaction = doc.interaction;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.set_random_seed(FIXED_SEED);
    e
}

fn doc_fs(doc: &Doc) -> FileSystem {
    let mut fs = FileSystem::new(work_dir());
    fs.overlay.insert(format!("{}.tex", doc.name), Rc::from(&doc.main[..]));
    fs
}

#[test]
fn a_job_restarted_from_a_format_checkpoint_matches_a_fresh_engine_from_the_format() {
    let mut maker = engine(&plain_doc("fmtsrc", FORMAT_SOURCE));
    let format = maker.dump_format("fmtsrc").expect("the format source reaches \\dump");
    let jobs = [
        format_job("first", "\\greet{one}\\def\\extra{x}\\count7=3 \\begingroup\\greet{two}\\end\n"),
        format_job("second", "\\ifdefined\\extra\\message{leaked}\\fi\\greet{\\the\\count7}\\end\n"),
    ];
    let mut reused = engine_from(&format, &jobs[0]);
    let start = reused.checkpoint();
    for (i, job) in jobs.iter().enumerate() {
        let mut fresh = engine_from(&format, job);
        let r = run_with_pauses(&mut fresh, Some(&job.first_line), &[], |_| {});
        let expected = outcome(&fresh, r);
        if i > 0 {
            reused.restart_with(&start, doc_fs(job)).unwrap();
        }
        let r = run_with_pauses(&mut reused, Some(&job.first_line), &[], |_| {});
        let got = outcome(&reused, r);
        assert!(got == expected, "job {} differs\n{}", job.name, first_difference(&expected, &got));
    }
    reused.restart_with(&start, doc_fs(&jobs[0])).unwrap();
}
