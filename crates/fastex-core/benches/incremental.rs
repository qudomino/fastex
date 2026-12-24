mod common;

use common::SplitMix;
use common::docs::{self, EditKind, Generated};
use fastex_core::engine::{Engine, Interaction};
use fastex_core::files::DateTime;
use fastex_core::format::Format;
use fastex_core::incremental::{CatchUp, RerunReport};
use fastex_core::input::FileSystem;
use fastex_font::FontStore;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const JOB: &str = "edited";

fn engine(text: &str, format: &Format) -> Engine {
    let mut fs = FileSystem::new(std::env::temp_dir());
    fs.add_overlay(format!("{JOB}.tex"), Rc::from(text.as_bytes()));
    let mut e = Engine::from_format(format, fs);
    e.interaction = Interaction::Batch;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.set_random_seed(1);
    e
}

fn millis(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

struct Sample {
    total: f64,
    report: RerunReport,
    catch_up: f64,
}

fn edits_for(kind: EditKind) -> usize {
    match kind {
        EditKind::InsertSection => 8,
        _ => 20,
    }
}

fn bench_document(label: &str, g: Generated, format: &Format, section: &str, store: &mut FontStore) {
    let pages_hint = g.paragraph_starts.len();
    let mut text = g.text.clone();
    let mut paragraphs = g.paragraph_starts.clone();

    let mut from_scratch = || {
        let t = Instant::now();
        let mut plain = engine(&text, format);
        plain.enable_display(std::mem::take(store));
        plain.dvi.relocatable = true;
        let _ = plain.run(JOB);
        let full = t.elapsed();
        let pages = plain.shipped_pages().len();
        if pages == 0 {
            let log = String::from_utf8_lossy(&plain.out.log).into_owned();
            let tail: Vec<&str> = log.lines().rev().take(40).collect();
            eprintln!("no pages shipped; the log ends:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
        }
        *store = plain.display.take().unwrap().store;
        (full, pages)
    };
    from_scratch();
    let (full, pages) = from_scratch();

    let t = Instant::now();
    let mut e = engine(&text, format);
    e.enable_display(std::mem::take(store));
    let mut rec = e.run_recorded(JOB).expect("not interrupted");
    let recorded = t.elapsed();
    let marks = rec.marks.len();
    let overhead = 100.0 * (recorded.as_secs_f64() / full.as_secs_f64() - 1.0);
    println!(
        "### {label}: {pages} pages, {pages_hint} generated paragraphs, {marks} paragraph-end checkpoints\n\
         - from scratch {:.0} ms; recorded with checkpoints {:.0} ms ({overhead:+.1}%)",
        millis(full),
        millis(recorded)
    );
    println!(
        "\n| edit | n | full re-run p50 | incremental p50 | p95 | triage+restore p50 | re-run p50 | checkpointing p50 | compare p50 | splice p50 | cut off | idle catch-up p50 |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    let mut rng = SplitMix::new(0xed17);
    for kind in [
        EditKind::RetypeWord,
        EditKind::ChangeWord,
        EditKind::InsertWords,
        EditKind::InsertLine,
        EditKind::InsertParagraph,
        EditKind::InsertSection,
    ] {
        let mut samples = Vec::new();
        for _ in 0..edits_for(kind) {
            let edit = docs::random_edit(&mut rng, &text, &paragraphs, kind, section);
            text.replace_range(edit.range.clone(), &edit.insert);
            paragraphs = docs::shift_paragraphs(&paragraphs, &edit, &text);
            let t = Instant::now();
            e.fs.apply_edit(&format!("{JOB}.tex"), edit.range.clone(), edit.insert.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, &[format!("{JOB}.tex")]);
            assert!(report.restored.is_some(), "a checkpoint precedes every edit of the body");
            let total = millis(t.elapsed());
            let idle = Instant::now();
            while e.catch_up(&mut rec) == CatchUp::Advanced {}
            samples.push(Sample { total, report, catch_up: millis(idle.elapsed()) });
        }
        let column = |f: &dyn Fn(&Sample) -> f64| {
            let mut v: Vec<f64> = samples.iter().map(f).collect();
            v.sort_by(f64::total_cmp);
            v
        };
        let totals = column(&|s| s.total);
        let triage = column(&|s| millis(s.report.triage));
        let rerun = column(&|s| millis(s.report.rerun));
        let marking = column(&|s| millis(s.report.marking));
        let compare = column(&|s| millis(s.report.compare));
        let splice = column(&|s| millis(s.report.splice));
        let catch_up = column(&|s| s.catch_up);
        let cut = samples.iter().filter(|s| s.report.cut_off.is_some()).count();
        println!(
            "| {kind:?} | {} | {:.0} ms | {:.2} ms | {:.2} ms | {:.2} ms | {:.2} ms | {:.2} ms | {:.3} ms | {:.3} ms | {cut}/{} | {:.0} ms |",
            samples.len(),
            millis(full),
            percentile(&totals, 0.5),
            percentile(&totals, 0.95),
            percentile(&triage, 0.5),
            percentile(&rerun, 0.5),
            percentile(&marking, 0.5),
            percentile(&compare, 0.5),
            percentile(&splice, 0.5),
            samples.len(),
            percentile(&catch_up, 0.5)
        );
        let mut blocked: BTreeMap<&str, usize> = BTreeMap::new();
        for s in &samples {
            let b = &s.report.blocked;
            *blocked.entry("state").or_default() += b.state;
            *blocked.entry("line numbers read later").or_default() += b.line_numbers_read_later;
            *blocked.entry("line numbers printed later").or_default() += b.line_numbers_printed_later;
            *blocked.entry("changed file read later").or_default() += b.changed_file_read_later;
            *blocked.entry("written file read back").or_default() += b.written_file_read_back;
            *blocked.entry("DVI size digits").or_default() += b.dvi_size_digits;
            *blocked.entry("PDF objects used later").or_default() += b.pdf_objects_used_later;
            *blocked.entry("places of material").or_default() += b.places_of_material;
        }
        blocked.retain(|_, n| *n > 0);
        if cut < samples.len() && !blocked.is_empty() {
            eprintln!("  {label} {kind:?}: blocked at recorded positions by {blocked:?}");
        }
    }
    *store = e.display.take().unwrap().store;
    println!();
}

/// TeX Live's format built from `ini`, which runs documents in PDF mode as the
/// preview does.
fn format(ini: &str, progname: &str) -> Format {
    let mut maker = Engine::new(FileSystem::with_progname(std::env::temp_dir(), progname));
    maker.interaction = Interaction::Batch;
    maker.st.journaling = false;
    maker.dump_format(ini).unwrap_or_else(|e| panic!("TeX Live's {ini} does not build: {e}"))
}

fn without_input_plain(g: Generated) -> Generated {
    let line = "\\input plain\n";
    assert!(g.text.starts_with(line));
    Generated {
        text: g.text[line.len()..].to_string(),
        paragraph_starts: g.paragraph_starts.iter().map(|p| p - line.len()).collect(),
    }
}

fn main() {
    let sizes: Vec<usize> = std::env::var("FASTEX_BENCH_PAGES")
        .ok()
        .map(|s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![30, 100, 300]);
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            let mut store = FontStore::new();
            let plain = format("pdfetex.ini", "pdftex");
            for &pages in &sizes {
                bench_document(
                    &format!("plain, {pages} pages"),
                    without_input_plain(docs::plain_document(pages * 8, pages as u64)),
                    &plain,
                    "\\section{TITLE}\n\n",
                    &mut store,
                );
            }
            let latex = format("pdflatex.ini", "pdflatex");
            for &pages in &sizes {
                bench_document(
                    &format!("LaTeX article, {pages} pages"),
                    docs::latex_document(pages * 6, pages as u64),
                    &latex,
                    "\\section{TITLE}\n\n",
                    &mut store,
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
