//! The training run of `tools/pgo.sh`: what the preview does, on documents of TeX Live's
//! documentation that the benchmark suite does not measure. It makes the plain and
//! LaTeX formats, then records a run of each document with checkpoints, as the preview
//! does, and edits it in three places, re-running after each edit and catching up
//! after the last.
//!
//! Usage: fastex-pgo-train LIST, where LIST names one document per line, relative to
//! TeX Live's `doc/latex` directory.

use fastex_core::engine::{Engine, Interaction};
use fastex_core::format::Format;
use fastex_core::incremental::CatchUp;
use fastex_core::input::FileSystem;
use fastex_font::FontStore;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn make_format(ini: &str, progname: &str, scratch: &Path) -> Format {
    let mut engine = Engine::new(FileSystem::with_progname(scratch, progname));
    engine.interaction = Interaction::Nonstop;
    engine.st.journaling = false;
    engine.read_tcx_file("cp227.tcx").unwrap_or_else(|e| panic!("fmtutil's translation file: {e}"));
    engine.dump_format(ini).unwrap_or_else(|e| panic!("{ini} does not build: {e}"))
}

/// Byte positions a quarter, half and three quarters into the body, each at the start
/// of a paragraph, where a word is typed.
fn edit_places(text: &str) -> Vec<usize> {
    let body = text.find("\\begin{document}").map_or(0, |b| b + "\\begin{document}".len());
    let breaks: Vec<usize> = text[body..].match_indices("\n\n").map(|(i, _)| body + i + 2).collect();
    [1, 2, 3].iter().filter_map(|q| breaks.get(breaks.len() * q / 4).copied()).collect()
}

fn train(format: &Format, dir: &Path, main: &str, store: FontStore) -> FontStore {
    let mut e = Engine::from_format(format, FileSystem::with_progname(dir, "pdflatex"));
    e.interaction = Interaction::Nonstop;
    e.enable_display(store);
    let Some(mut rec) = e.run_recorded(main.trim_end_matches(".tex")) else {
        return e.display.take().map(|d| d.store).unwrap_or_default();
    };
    let text = std::fs::read(dir.join(main)).unwrap_or_default();
    let text = String::from_utf8_lossy(&text).into_owned();
    for at in edit_places(&text).into_iter().rev() {
        if e.fs.apply_edit(main, at..at, b"A typed word. ").is_err() {
            break;
        }
        e.rerun_recorded(&mut rec, &[main.to_string()]);
    }
    while e.catch_up(&mut rec) == CatchUp::Advanced {}
    e.display.take().map(|d| d.store).unwrap_or_default()
}

fn run() {
    let list = std::env::args().nth(1).expect("usage: fastex-pgo-train LIST");
    let scratch = std::env::temp_dir().join(format!("fastex-pgo-train-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).expect("the scratch directory can be made");
    let started = Instant::now();
    make_format("pdfetex.ini", "pdftex", &scratch);
    let latex = make_format("pdflatex.ini", "pdflatex", &scratch);
    let fs = FileSystem::with_progname(&scratch, "pdflatex");
    let dist = fs.kpse.as_ref().and_then(|k| k.var_value("TEXMFDIST")).expect("kpathsea knows TEXMFDIST");
    let docs = PathBuf::from(dist).join("doc/latex");
    let mut store = FontStore::new();
    let names = std::fs::read_to_string(&list).unwrap_or_else(|e| panic!("cannot read {list}: {e}"));
    for name in names.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let path = docs.join(name);
        let (Some(dir), Some(main)) = (path.parent(), path.file_name().and_then(|m| m.to_str())) else { continue };
        let t = Instant::now();
        store = train(&latex, dir, main, store);
        eprintln!("{name}: {:.1} s", t.elapsed().as_secs_f64());
    }
    let _ = std::fs::remove_dir_all(&scratch);
    eprintln!("trained in {:.0} s", started.elapsed().as_secs_f64());
}

fn main() {
    std::thread::Builder::new()
        .name("fastex-engine".to_string())
        .stack_size(256 << 20)
        .spawn(run)
        .expect("the engine thread starts")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}
