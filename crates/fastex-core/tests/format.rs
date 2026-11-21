use fastex_core::codes::PDF_OUTPUT_CODE;
use fastex_core::engine::{Engine, Interaction};
use fastex_core::files::DateTime;
use fastex_core::format::{Format, FormatFileError};
use fastex_core::input::FileSystem;
use fastex_core::state::{LEVEL_ONE, Loc};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn work_dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn build(ini: &str, progname: &str, dir: &Path) -> Format {
    let mut maker = Engine::new(FileSystem::with_progname(dir, progname));
    maker.interaction = Interaction::Nonstop;
    maker.st.journaling = false;
    maker.read_tcx_file("cp227.tcx").expect("fmtutil's translation file");
    maker.dump_format(ini).unwrap_or_else(|e| panic!("TeX Live's {ini} does not build: {e}"))
}

fn run(format: &Format, progname: &str, dir: &Path, name: &str, text: &str) -> (Vec<u8>, Vec<u8>) {
    let mut fs = FileSystem::with_progname(dir, progname);
    fs.add_overlay(format!("{name}.tex"), Rc::from(text.as_bytes()));
    let mut e = Engine::from_format(format, fs);
    e.interaction = Interaction::Nonstop;
    e.date = DateTime::from_unix(1_700_000_000);
    e.start_date = e.date;
    e.fix_date_and_time();
    e.set_random_seed(4_242);
    e.st.write(Loc::IntPar(PDF_OUTPUT_CODE as u16), 0i32, LEVEL_ONE);
    let _ = e.run(name);
    let dvi = e.written.iter().find(|(n, _)| n.ends_with(".dvi")).map(|(_, d)| d.to_vec()).unwrap_or_default();
    (e.out.log.clone(), dvi)
}

fn with_deep_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(1 << 30).spawn(f).unwrap().join().unwrap()
}

const LATEX: &str = "\\documentclass{article}\n\\usepackage{amsmath}\n\\begin{document}\n\\section{Saved}\n\
Text with \\emph{emphasis} and $a^2+b^2=c^2$.\n\\begin{equation}\\int_0^1 x\\,dx\\end{equation}\n\\end{document}\n";
const PLAIN: &str = "\\input story\n\\bye\n";

fn loads_as_built(ini: &'static str, progname: &'static str, name: &'static str, text: &'static str) {
    with_deep_stack(move || {
        let dir = work_dir(&format!("format-{progname}"));
        let built = build(ini, progname, &dir);
        let bytes = built.save().expect("the format can be saved");
        let loaded = Format::load(&bytes, &FileSystem::with_progname(&dir, progname)).expect("the saved format loads");
        let mut fresh = Engine::from_format(&built, FileSystem::with_progname(&dir, progname));
        let mut reloaded = Engine::from_format(&loaded, FileSystem::with_progname(&dir, progname));
        fresh.set_random_seed(4_242);
        reloaded.set_random_seed(4_242);
        assert_eq!(fresh.state_hashes().differing(&reloaded.state_hashes()), Vec::<&str>::new());
        assert_eq!(loaded.save().expect("the loaded format can be saved"), bytes, "saving again gives the same bytes");
        let (log, dvi) = run(&built, progname, &dir, name, text);
        let (log_loaded, dvi_loaded) = run(&loaded, progname, &dir, name, text);
        assert!(!dvi.is_empty(), "the document ships pages");
        assert_eq!(String::from_utf8_lossy(&log_loaded), String::from_utf8_lossy(&log));
        assert!(dvi_loaded == dvi, "the DVI from the loaded format differs");
    });
}

#[test]
fn a_saved_latex_format_loads_as_it_was_built() {
    loads_as_built("pdflatex.ini", "pdflatex", "saved", LATEX);
}

#[test]
fn a_saved_plain_format_loads_as_it_was_built() {
    loads_as_built("pdfetex.ini", "pdftex", "saved", PLAIN);
}

#[test]
fn a_saved_format_is_refused_when_an_input_of_its_build_changes() {
    with_deep_stack(|| {
        let dir = work_dir("format-inputs");
        let built = build("pdflatex.ini", "pdflatex", &dir);
        let bytes = built.save().unwrap();
        let missing = built.inputs.lookups.iter().find(|l| l.found.is_none() && !l.key[4..].contains(['/', ':']));
        let missing = missing.expect("the build looks for a file that does not exist").key[4..].to_string();

        let mut added = FileSystem::with_progname(&dir, "pdflatex");
        added.add_overlay(missing.clone(), Rc::from(&b"\\relax\n"[..]));
        let refused = Format::load(&bytes, &added);
        assert!(
            matches!(refused, Err(FormatFileError::InputChanged(_))),
            "adding {missing}, which the build looked for"
        );

        let read =
            built.inputs.reads.iter().find(|(n, _)| n.ends_with("latex.ltx")).expect("latex.ltx is read").0.clone();
        let mut changed = FileSystem::with_progname(&dir, "pdflatex");
        changed.add_overlay(read.clone(), Rc::from(&b"\\dump\n"[..]));
        let refused = Format::load(&bytes, &changed);
        assert!(matches!(refused, Err(FormatFileError::InputChanged(_))), "changing {read}");

        let mut other_build = bytes.clone();
        other_build["fastex format\n".len()] ^= 1;
        let refused = Format::load(&other_build, &FileSystem::with_progname(&dir, "pdflatex"));
        assert!(matches!(refused, Err(FormatFileError::OtherEngineBuild)), "a format saved by another build");

        let truncated = Format::load(&bytes[..bytes.len() / 2], &FileSystem::with_progname(&dir, "pdflatex"));
        assert!(matches!(truncated, Err(FormatFileError::Damaged(_))), "a truncated file");
    });
}
