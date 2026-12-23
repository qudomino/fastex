mod common;

use common::docs::{self, EditKind, Generated};
use common::{SplitMix, instructions};
use fastex_core::engine::{Engine, Interaction};
use fastex_core::files::DateTime;
use fastex_core::format::Format;
use fastex_core::input::FileSystem;
use fastex_core::segments::Uses;
use fastex_font::FontStore;
use std::rc::Rc;
use std::time::Instant;

const JOB: &str = "edited";
const PASSES: usize = 3;
const PLACES: [f64; 3] = [0.25, 0.5, 0.75];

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

fn measure(d: &Document, store: &mut FontStore) {
    let text = &d.generated.text;
    let mut pages = 0;
    let mut sizes = [0; 4];
    let mut kinds = String::new();
    let mut passes = Vec::new();
    let mut recordings = Vec::new();
    for _ in 0..PASSES {
        let mut e = engine(text, &d.format, store);
        passes.push(costed(|| e.run(JOB)).1);
        pages = e.shipped_pages().len();
        take_store(&mut e, store);
        let mut e = engine(text, &d.format, store);
        recordings.push(costed(|| e.run_recorded(JOB).expect("not interrupted")).1);
        let outside = |o: bool| {
            let run = e.segments.done.iter().filter(|s| s.output == o && s.uses.has(Uses::OUTSIDE));
            (run.clone().count(), run.map(|s| s.steps).sum::<u64>())
        };
        let shipping: Vec<u64> = e.segments.done.iter().filter(|s| s.output).map(|s| s.steps).collect();
        let uses = |u: Uses| e.segments.done.iter().filter(|s| !s.output && s.uses.has(u)).count();
        kinds = format!(
            "{} ship pages in {} of {} commands; of the others {:?} (segments, commands) are always run; {} read the last item, {} print, {} read \\badness, {} leave a group or conditional open, {} read line numbers",
            shipping.len(),
            shipping.iter().sum::<u64>(),
            e.steps,
            outside(false),
            uses(Uses::LAST_ITEM),
            uses(Uses::PRINTER),
            uses(Uses::BADNESS),
            uses(Uses::LEAVES_OPEN),
            e.segments.done.iter().filter(|s| !s.output && s.line_numbers_read > 0).count(),
        );
        sizes = [
            e.segments.done.len(),
            e.segments.done.iter().map(|s| s.reads.len()).sum(),
            e.segments.done.iter().map(|s| s.reads.heap_bytes()).sum(),
            e.segments.done.iter().map(|s| s.writes.len()).sum(),
        ];
        take_store(&mut e, store);
    }
    let (pass, recording) = (cheapest(passes), cheapest(recordings));
    println!("\n### {}: {pages} pages\n", d.label);
    println!("| what | Minstr | ms | of a pass | steps of the rest re-run |\n|---|---:|---:|---:|---:|");
    let row = |what: &str, c: &Cost, rest: Option<f64>| {
        let share = c.instructions / pass.instructions;
        let rest = rest.map_or(String::new(), |r| format!("{r:.2}"));
        println!("| {what} | {:.1} | {:.1} | {share:.3} | {rest} |", c.instructions, c.millis);
    };
    row("plain pass", &pass, None);
    row("recorded pass", &recording, None);
    println!("{sizes:?} segments, locations read, bytes of read sets, locations written\n{kinds}");

    if std::env::var_os("FASTEX_BENCH_PASSES_ONLY").is_some() {
        return;
    }
    for (what, insert) in [("page shift", None), ("numbered item", Some(d.numbered_item))] {
        for place in PLACES {
            let starts = &d.generated.paragraph_starts;
            let at = starts[(starts.len() as f64 * place) as usize];
            let mut rng = SplitMix::new(17);
            let paragraph = docs::edit_in_paragraph(&mut rng, text, at, EditKind::InsertParagraph, "").insert;
            let insert = insert.map_or(paragraph.repeat(3), str::to_string);
            let mut costs = Vec::new();
            let mut rest = 0.0;
            for _ in 0..PASSES {
                let mut e = engine(text, &d.format, store);
                let mut rec = e.run_recorded(JOB).expect("not interrupted");
                let total = e.steps;
                e.fs.apply_edit(&format!("{JOB}.tex"), at..at, insert.as_bytes()).expect("the edit is in range");
                let steps_at = |k: usize, rec: &fastex_core::incremental::Recorded| {
                    rec.marks[k].checkpoint.as_ref().expect("a restored mark has its checkpoint").steps()
                };
                let (report, cost) = costed(|| e.rerun_recorded(&mut rec, &[format!("{JOB}.tex")]));
                let restored = report.restored.expect("a checkpoint precedes every edit of the body");
                let from = steps_at(restored, &rec);
                rest = report.steps_run as f64 / (total - from) as f64;
                costs.push(cost);
                take_store(&mut e, store);
            }
            row(&format!("{what} at {:.0}%", place * 100.0), &cheapest(costs), Some(rest));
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
            format: latex,
            numbered_item: "An inserted equation\n\\begin{equation}\n  a = b\n\\end{equation}\nstands here.\n\n",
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
