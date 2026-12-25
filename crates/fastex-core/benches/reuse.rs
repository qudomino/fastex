mod common;

use common::docs::{self, EditKind, Generated};
use common::{SplitMix, instructions};
use fastex_core::engine::{Engine, Interaction};
use fastex_core::files::DateTime;
use fastex_core::format::Format;
use fastex_core::input::FileSystem;
use fastex_core::reads::ReadSet;
use fastex_core::segments::{Segment, Uses};
use fastex_font::FontStore;
use std::rc::Rc;
use std::time::Instant;

const JOB: &str = "edited";
const PASSES: usize = 3;
const PLACES: [f64; 3] = [0.25, 0.5, 0.75];
const INSERTED_EQUATION: &str = "An inserted equation\n\\begin{equation}\n  a = b\n\\end{equation}\nstands here.\n\n";
/// Lines are justified by stretching their characters too.
const STRETCHED_FONTS: &str = "\\usepackage{amsmath}\n\\usepackage{microtype}\n";

struct Document {
    label: String,
    generated: Generated,
    format: Rc<Format>,
    numbered_item: &'static str,
}

struct Cost {
    instructions: f64,
    millis: f64,
}

fn costed<T>(f: impl FnOnce() -> T) -> (T, Cost) {
    let started = Instant::now();
    let before = instructions::of_this_thread();
    let result = f();
    let instructions = (instructions::of_this_thread() - before) as f64 / 1e6;
    (result, Cost { instructions, millis: started.elapsed().as_secs_f64() * 1e3 })
}

fn cheapest(costs: Vec<Cost>) -> Cost {
    let least = |f: fn(&Cost) -> f64| costs.iter().map(f).fold(f64::INFINITY, f64::min);
    Cost { instructions: least(|c| c.instructions), millis: least(|c| c.millis) }
}

fn engine(text: &str, format: &Format, store: &mut FontStore) -> Engine {
    let mut fs = FileSystem::new(std::env::temp_dir());
    fs.add_overlay(format!("{JOB}.tex"), Rc::from(text.as_bytes()));
    let mut e = Engine::from_format(format, fs);
    e.interaction = Interaction::Batch;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.set_random_seed(1);
    e.enable_display(std::mem::take(store));
    e.dvi.relocatable = true;
    e
}

fn take_store(e: &mut Engine, store: &mut FontStore) {
    *store = std::mem::take(&mut e.display.as_mut().expect("the engine keeps display pages").store);
}

/// What the segments of a run are, those of the main text apart from the pages shipped.
fn describe(segments: &[Segment]) -> String {
    let steps = |of: &[&Segment]| of.iter().map(|s| s.effect.steps).sum::<u64>();
    let (pages, text): (Vec<&Segment>, Vec<&Segment>) = segments.iter().partition(|s| s.effect.output);
    let using = |u: Uses| text.iter().copied().filter(|s| s.effect.uses.has(u)).collect::<Vec<_>>();
    let sum = |f: fn(&Segment) -> usize| segments.iter().map(f).sum::<usize>();
    let outside = using(Uses::OUTSIDE);
    let mut sets_of_the_page_builder: Vec<&Rc<ReadSet>> = segments.iter().map(|s| &s.page_builder_reads).collect();
    sets_of_the_page_builder.dedup_by(|a, b| Rc::ptr_eq(a, b));
    format!(
        "{} segments with {} locations read ({} kB) and {} written. The page builder read {} more, in {} sets \
         ({} kB). {} ship pages, in {} commands. Of the {} others, with {} commands, {} with {} commands are always \
         run; {} read the last item, {} print, {} leave a group or conditional open and {} use line numbers.",
        segments.len(),
        sum(|s| s.effect.reads.len()),
        sum(|s| s.effect.reads.heap_bytes()) / 1000,
        sum(|s| s.effect.writes.len()),
        sum(|s| s.page_builder_reads.len()),
        sets_of_the_page_builder.len(),
        sets_of_the_page_builder.iter().map(|s| s.heap_bytes()).sum::<usize>() / 1000,
        pages.len(),
        steps(&pages),
        text.len(),
        steps(&text),
        outside.len(),
        steps(&outside),
        using(Uses::LAST_ITEM).len(),
        using(Uses::PRINTER).len(),
        using(Uses::LEAVES_OPEN).len(),
        using(Uses::LINE_NUMBERS).len(),
    )
}

fn measure(d: &Document, store: &mut FontStore) {
    let text = &d.generated.text;
    let mut pages = 0;
    let mut segments = String::new();
    let mut passes = Vec::new();
    let mut recordings = Vec::new();
    for _ in 0..PASSES {
        let mut e = engine(text, &d.format, store);
        passes.push(costed(|| e.run(JOB)).1);
        pages = e.shipped_pages().len();
        take_store(&mut e, store);
        let mut e = engine(text, &d.format, store);
        let (rec, cost) = costed(|| e.run_recorded(JOB).expect("not interrupted"));
        recordings.push(cost);
        segments = describe(&rec.segments);
        take_store(&mut e, store);
    }
    let (pass, recording) = (cheapest(passes), cheapest(recordings));
    println!("\n### {}: {pages} pages\n\n{segments}\n", d.label);
    println!("| what | Minstr | ms | of a pass | steps of the rest re-run |\n|---|---:|---:|---:|---:|");
    let row = |what: &str, c: &Cost, rest: Option<f64>| {
        let share = c.instructions / pass.instructions;
        let rest = rest.map_or(String::new(), |r| format!("{r:.2}"));
        println!("| {what} | {:.1} | {:.1} | {share:.3} | {rest} |", c.instructions, c.millis);
    };
    row("plain pass", &pass, None);
    row("recorded pass", &recording, None);

    if std::env::var_os("FASTEX_BENCH_PASSES_ONLY").is_some() {
        return;
    }
    for (what, insert) in
        [("page shift", None), ("page shift on one line", None), ("numbered item", Some(d.numbered_item))]
    {
        for place in PLACES {
            let starts = &d.generated.paragraph_starts;
            let at = starts[(starts.len() as f64 * place) as usize];
            let mut rng = SplitMix::new(17);
            let paragraph = docs::edit_in_paragraph(&mut rng, text, at, EditKind::InsertParagraph, "").insert;
            let mut insert = insert.map_or(paragraph.repeat(3), str::to_string);
            if what.ends_with("on one line") {
                insert = insert.replace('\n', " ");
            }
            for takes_over in [false, true] {
                let mut costs = Vec::new();
                let mut rest = 0.0;
                let mut taken_over = String::new();
                for _ in 0..PASSES {
                    let mut e = engine(text, &d.format, store);
                    e.takes_over_segments = takes_over;
                    let mut rec = e.run_recorded(JOB).expect("not interrupted");
                    let total = e.steps;
                    e.fs.apply_edit(&format!("{JOB}.tex"), at..at, insert.as_bytes()).expect("the edit is in range");
                    let (report, cost) = costed(|| e.rerun_recorded(&mut rec, &[format!("{JOB}.tex")]));
                    let restored = report.restored.expect("a checkpoint precedes every edit of the body");
                    let checkpoint = rec.marks[restored].checkpoint.as_ref();
                    let from = checkpoint.expect("a restored mark has its checkpoint").steps();
                    rest = report.steps_run as f64 / (total - from) as f64;
                    if takes_over {
                        let end = if report.cut_off.is_some() { "stopped early" } else { "ran to the end" };
                        taken_over = format!(", {} segments taken over, {end}", report.segments_taken_over);
                    }
                    costs.push(cost);
                    take_store(&mut e, store);
                }
                row(&format!("{what} at {:.0}%{taken_over}", place * 100.0), &cheapest(costs), Some(rest));
            }
        }
    }
}

fn format(ini: &str, progname: &str) -> Rc<Format> {
    let mut maker = Engine::new(FileSystem::with_progname(std::env::temp_dir(), progname));
    maker.interaction = Interaction::Batch;
    maker.st.journaling = false;
    Rc::new(maker.dump_format(ini).unwrap_or_else(|e| panic!("TeX Live's {ini} does not build: {e}")))
}

fn without_input_plain(g: Generated) -> Generated {
    let line = "\\input plain\n";
    Generated {
        text: g.text.strip_prefix(line).expect("the document reads plain.tex first").to_string(),
        paragraph_starts: g.paragraph_starts.iter().map(|p| p - line.len()).collect(),
    }
}

fn run() {
    let pages: usize = std::env::var("FASTEX_BENCH_PAGES").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
    let mut store = FontStore::new();
    let plain = format("pdfetex.ini", "pdftex");
    let latex = format("pdflatex.ini", "pdflatex");
    let documents = [
        Document {
            label: format!("plain-{pages}"),
            generated: without_input_plain(docs::plain_document(pages * 8, 1)),
            format: plain,
            numbered_item: "\\section{Inserted}\n\n",
        },
        Document {
            label: format!("latex-{pages}"),
            generated: docs::latex_document(pages * 6, 1),
            format: latex.clone(),
            numbered_item: INSERTED_EQUATION,
        },
        Document {
            label: format!("stretched-{pages}"),
            generated: docs::latex_document_with(STRETCHED_FONTS, pages * 6, 1),
            format: latex,
            numbered_item: INSERTED_EQUATION,
        },
    ];
    let wanted = std::env::var("FASTEX_BENCH_DOCS").unwrap_or_default();
    for d in documents.iter().filter(|d| d.label.starts_with(&wanted)) {
        measure(d, &mut store);
    }
}

fn main() {
    std::thread::Builder::new().stack_size(1 << 30).spawn(run).unwrap().join().unwrap();
}
