//! The fastex side of `tools/latex-sweep.py`. It makes the LaTeX format from
//! `pdflatex.ini` once, in memory, then reads jobs from standard input, one per line:
//! a directory and the main file's name, separated by a tab. Each job is run twice,
//! as `pdflatex -output-format=dvi` would be, the second run reading the files the
//! first one wrote. The log and every written file land in the directory, and one
//! line reports the outcome: `done <history>`, or `panic <message>`.

use fastex_core::codes::PDF_OUTPUT_CODE;
use fastex_core::engine::{Engine, Interaction};
use fastex_core::format::Format;
use fastex_core::input::FileSystem;
use fastex_core::state::{LEVEL_ONE, Loc};
use std::io::{BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

const PROGNAME: &str = "pdflatex";

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_string())
}

fn make_format(scratch: &Path) -> Format {
    let mut engine = Engine::new(FileSystem::with_progname(scratch, PROGNAME));
    engine.interaction = Interaction::Nonstop;
    engine.st.journaling = false;
    engine.read_tcx_file("cp227.tcx").unwrap_or_else(|e| panic!("fmtutil's translation file: {e}"));
    let format = engine.dump_format("pdflatex.ini");
    std::fs::write(scratch.join("pdflatex.log"), &engine.out.log).ok();
    format.unwrap_or_else(|e| panic!("the LaTeX format could not be made: {e}; see {}/pdflatex.log", scratch.display()))
}

fn run_once(format: &Format, dir: &Path, main: &str) -> Result<String, String> {
    let mut engine = Engine::from_format(format, FileSystem::with_progname(dir, PROGNAME));
    engine.interaction = Interaction::Nonstop;
    engine.st.write(Loc::IntPar(PDF_OUTPUT_CODE as u16), 0i32, LEVEL_ONE);
    let ran = catch_unwind(AssertUnwindSafe(|| engine.run(main)));
    if let Some(log) = &engine.log_name {
        std::fs::write(dir.join(log), &engine.out.log).map_err(|e| format!("cannot write the log: {e}"))?;
    }
    for (name, data) in &engine.written {
        std::fs::write(dir.join(name), data).map_err(|e| format!("cannot write {name}: {e}"))?;
    }
    match ran {
        Ok(_) => Ok(format!("{:?}", engine.history)),
        Err(payload) => Err(panic_message(payload.as_ref())),
    }
}

fn serve(scratch: &Path) {
    let format = make_format(scratch);
    let mut out = std::io::stdout().lock();
    writeln!(out, "ready").ok();
    out.flush().ok();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Some((dir, main)) = line.split_once('\t') else {
            writeln!(out, "panic the job line has no tab between the directory and the file").ok();
            out.flush().ok();
            continue;
        };
        let dir = Path::new(dir);
        let reply = run_once(&format, dir, main).and_then(|_| run_once(&format, dir, main));
        match reply {
            Ok(history) => writeln!(out, "done {history}").ok(),
            Err(message) => writeln!(out, "panic {}", message.replace('\n', " ")).ok(),
        };
        out.flush().ok();
    }
}

fn main() {
    let scratch = std::env::args().nth(1).expect("usage: latex-sweep-worker SCRATCH-DIRECTORY");
    std::fs::create_dir_all(&scratch).expect("the scratch directory can be made");
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || serve(Path::new(&scratch)))
        .expect("the engine thread starts")
        .join()
        .ok();
}
