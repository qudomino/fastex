//! Knuth's trip test and e-TeX's etrip test, run as TeX Live's `etriptest.test` runs
//! them, with the installed pdfTeX as the oracle.
//!
//! `tests/trip` holds the unchanged inputs from TeX Live's `triptrap` and
//! `etexdir/etrip` (`etrip-trip2.in` is `etexdir/etrip/trip2.in`). TeX Live runs these
//! tests on `tex` and `etex`, never on pdfTeX, whose nodes need more than `trip`'s
//! 3000 words of `mem`; so pdfTeX runs with `etexdir/etrip/texmf.cnf`, whose
//! `main_memory` is 3999, and `PDFTEX_CNF` raises only `pool_size` and `max_strings`,
//! which pdfTeX's own strings exceed. Like that file it leaves `log_openout` unset, so
//! `\openout` is not logged.
//!
//! Each test runs two jobs: INITEX, started without `-etex`, reads the first terminal
//! file and dumps a format, then a second job loads it and reads the second terminal
//! file. `ctrip` is Knuth's test in e-TeX's compatibility mode, `xtrip` the same in
//! extended mode, which a first line beginning with `*` selects. fastex keeps the
//! format in memory instead of writing a `.fmt` file. The terminal output, the logs,
//! the files the jobs write and `dvitype`'s listing of the DVI file are compared byte
//! for byte except for what [`mask`] lists.

use md5::{Digest, Md5};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use fastex_core::engine::Engine;
use fastex_core::format::Format;
use fastex_core::input::FileSystem;
use fastex_core::terminal::{Terminal, requested_format};

const SOURCE_DATE_EPOCH: &str = "1700000000";
const TIMEOUT: Duration = Duration::from_secs(120);

const PDFTEX_CNF: &str = "\
error_line = 64
half_error_line = 32
max_print_line = 72
main_memory = 3999
max_strings = 20000
pool_size = 200000
string_vacancies = 8000
font_mem_size = 20000
font_max = 75
stack_size = 200
nest_size = 40
buf_size = 500
save_size = 600
dvi_buf_size = 800
MAKETEXTFM = 0
MAKETEXTEX = 0
MAKETEXMF = 0
TEXINPUTS = .
TFMFONTS = .
TEXFORMATS = .
TEXPOOL = .
";

struct Trip {
    name: &'static str,
    job: &'static str,
    font: &'static str,
    first_job: &'static str,
    second_job: &'static str,
}

const TRIPS: &[Trip] = &[
    Trip { name: "ctrip", job: "trip", font: "trip", first_job: "trip1.in", second_job: "trip2.in" },
    Trip { name: "xtrip", job: "trip", font: "trip", first_job: "etrip1.in", second_job: "etrip-trip2.in" },
    Trip { name: "etrip", job: "etrip", font: "etrip", first_job: "etrip2.in", second_job: "etrip3.in" },
];

type Outputs = BTreeMap<String, Vec<u8>>;

fn material() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/trip")
}

fn fresh_dir(dir: &Path) {
    if dir.exists() {
        std::fs::remove_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(dir).unwrap();
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

fn prepare(trip: &Trip, dir: &Path) -> Result<(), String> {
    fresh_dir(dir);
    let m = material();
    std::fs::copy(m.join(format!("{}.tex", trip.job)), dir.join(format!("{}.tex", trip.job))).unwrap();
    let status = Command::new("pltotf")
        .arg(m.join(format!("{}.pl", trip.font)))
        .arg(dir.join(format!("{}.tfm", trip.font)))
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run pltotf: {e}"))?;
    if !status.success() {
        return Err(format!("pltotf failed on {}.pl", trip.font));
    }
    Ok(())
}

fn dvitype(dir: &Path, dvi: &str) -> Option<Vec<u8>> {
    let out = Command::new("dvitype")
        .args(["-output-level=2", "-dpi=72.27", "-page-start=*.*.*.*.*.*.*.*.*.*"])
        .arg(dvi)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    Some(out.stdout)
}

fn collect_written(trip: &Trip, dir: &Path, out: &mut Outputs) {
    let inputs = [format!("{}.tex", trip.job), format!("{}.tfm", trip.font), format!("{}.fmt", trip.job)];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if inputs.contains(&name) || name.ends_with(".log") || name.ends_with(".dvi") || name.ends_with(".cnf") {
            continue;
        }
        out.insert(name, read(&e.path()));
    }
}

fn run_pdftex(trip: &Trip, dir: &Path) -> Result<Outputs, String> {
    prepare(trip, dir)?;
    std::fs::write(dir.join("texmf.cnf"), PDFTEX_CNF).unwrap();
    let mut out = Outputs::new();
    for (pass, input, progname) in [("in", trip.first_job, "einitex"), ("", trip.second_job, "etex")] {
        let mut cmd = Command::new("pdftex");
        cmd.arg(format!("--progname={progname}"));
        if pass == "in" {
            cmd.arg("--ini");
        }
        let o = cmd
            .current_dir(dir)
            .env("TEXMFCNF", dir)
            .env("SOURCE_DATE_EPOCH", SOURCE_DATE_EPOCH)
            .env("FORCE_SOURCE_DATE", "1")
            .stdin(std::fs::File::open(material().join(input)).unwrap())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run pdftex: {e}"))?;
        out.insert(format!("{}{pass}.fot", trip.job), o.stdout);
        let log = dir.join(format!("{}.log", trip.job));
        out.insert(format!("{}{pass}.log", trip.job), read(&log));
        std::fs::remove_file(log).unwrap();
    }
    if !dir.join(format!("{}.dvi", trip.job)).exists() {
        return Err("pdftex wrote no DVI file".into());
    }
    let typ = dvitype(dir, &format!("{}.dvi", trip.job)).ok_or("cannot run dvitype")?;
    out.insert(format!("{}.typ", trip.job), typ);
    collect_written(trip, dir, &mut out);
    Ok(out)
}

fn trip_engine(fs: FileSystem, format: Option<&Format>) -> Engine {
    let mut e = match format {
        Some(f) => Engine::from_format(f, fs),
        None => {
            let mut e = Engine::new(fs);
            e.enter_compatibility_mode();
            e
        }
    };
    e.out.error_line = 64;
    e.out.half_error_line = 32;
    e.out.max_print_line = 72;
    e.out.log_openout = false;
    e
}

fn finish_job(e: &Engine, dir: &Path, term: Vec<u8>, pass: &str, job: &str, out: &mut Outputs) {
    let mut fot = term;
    fot.extend_from_slice(&e.out.term);
    out.insert(format!("{job}{pass}.fot"), fot);
    out.insert(format!("{job}{pass}.log"), e.out.log.clone());
    for (name, data) in &e.written {
        std::fs::write(dir.join(name), data).unwrap();
    }
}

fn trip_files(trip: &Trip, dir: &Path) -> FileSystem {
    let mut fs = FileSystem::without_search_paths(dir);
    for name in [format!("{}.tex", trip.job), format!("{}.tfm", trip.font)] {
        fs.add_overlay(format!("./{name}"), read(&dir.join(&name)).into());
    }
    fs
}

fn run_fastex_jobs(trip: &Trip, dir: &Path) -> Result<Outputs, String> {
    let m = material();
    let mut out = Outputs::new();
    let mut term = Vec::new();
    let mut terminal = Terminal::new(&read(&m.join(trip.first_job)));
    let line = terminal.first_line(&mut term).ok_or("the first job's terminal ended")?;
    let mut e = trip_engine(trip_files(trip, dir), None);
    let format = e.dump_format(&line);
    finish_job(&e, dir, term, "in", trip.job, &mut out);
    let Ok(format) = format else {
        return Ok(out);
    };

    let mut term = Vec::new();
    let mut terminal = Terminal::new(&read(&m.join(trip.second_job)));
    let line = terminal.first_line(&mut term).ok_or("the second job's terminal ended")?;
    if requested_format(&line) != Some(format.name.as_str()) {
        return Err(format!("the second job asks for a format other than `{}': {line}", format.name));
    }
    let mut e = trip_engine(trip_files(trip, dir), Some(&format));
    let _ = e.run(&line);
    finish_job(&e, dir, term, "", trip.job, &mut out);
    Ok(out)
}

fn run_fastex(trip: &Trip, dir: &Path) -> Result<Outputs, String> {
    prepare(trip, dir)?;
    let (tx, rx) = mpsc::channel();
    let dir_owned = dir.to_path_buf();
    let name = trip.name;
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let trip = TRIPS.iter().find(|t| t.name == name).unwrap();
            let r = std::panic::catch_unwind(|| run_fastex_jobs(trip, &dir_owned));
            tx.send(r.unwrap_or_else(|_| Err("fastex panicked".into()))).ok();
        })
        .unwrap();
    let mut out = match rx.recv_timeout(TIMEOUT) {
        Ok(r) => r?,
        Err(_) => {
            eprintln!("{}: fastex ran longer than {TIMEOUT:?}; giving up", trip.name);
            std::process::exit(1);
        }
    };
    let dvi = format!("{}.dvi", trip.job);
    if dir.join(&dvi).exists() {
        out.insert(format!("{}.typ", trip.job), dvitype(dir, &dvi).ok_or("cannot run dvitype")?);
    }
    collect_written(trip, dir, &mut out);
    Ok(out)
}

fn lines(text: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(text).lines().map(str::to_string).collect()
}

/// The differences allowed between pdfTeX and fastex, each a property of TeX's
/// implementation that fastex does not share:
///
/// - the banner, which names the program, its version and the format's date;
/// - `\tracingstats` reports of `mem` usage after each `\shipout`;
/// - the statistics `\dump` prints about the string pool, `mem`, the hash table,
///   `font_info` and pdfTeX's object memory;
/// - the end-of-job report of how much of TeX's memory the job used.
///
/// pdfTeX writes the end-of-job statistics with `wlog`, which leaves its line
/// position alone, so the block is exactly the bytes from its leading blank to the
/// end of the stack line.
fn without_job_statistics(text: &[u8]) -> Vec<u8> {
    let head = b" \nHere is how much of TeX's memory you used:\n";
    let Some(start) = text.windows(head.len()).position(|w| w == head) else { return text.to_vec() };
    let tail = b" stack positions out of ";
    let Some(t) = text[start..].windows(tail.len()).position(|w| w == tail) else { return text.to_vec() };
    let end = text[start + t..].iter().position(|&b| b == b'\n').map_or(text.len(), |i| start + t + i + 1);
    [&text[..start], &text[end..]].concat()
}

fn mask(name: &str, text: &[u8]) -> Vec<String> {
    let mut v = lines(&without_job_statistics(text));
    if name.ends_with(".fot") || name.ends_with(".log") {
        if v.first().is_some_and(|l| l.starts_with("This is ")) {
            v[0] = "<banner>".into();
        } else {
            v.insert(0, "<banner>".into());
        }
    }
    let mut out = Vec::new();
    for l in v {
        let masked = if l.starts_with("Memory usage before: ") {
            "Memory usage before: <mem>".to_string()
        } else if l.starts_with(" (preloaded format=") {
            " (preloaded format=<date>)".to_string()
        } else if l.contains(" strings of total length ") {
            "<strings> strings of total length <pool>".to_string()
        } else if l.contains(" memory locations dumped; current usage is ") {
            "<mem> memory locations dumped; current usage is <mem>".to_string()
        } else if l.ends_with(" multiletter control sequences") {
            "<hash> multiletter control sequences".to_string()
        } else if let Some(i) = l.find(" words of font info for ") {
            format!("<font_info>{}", &l[i..])
        } else if l.ends_with(" words of pdfTeX memory") {
            "<pdf_mem> words of pdfTeX memory".to_string()
        } else {
            l
        };
        out.push(masked);
    }
    out
}

fn compare(work: &Path, expected: &Outputs, actual: &Outputs) -> Vec<String> {
    let mut failures = Vec::new();
    let names: std::collections::BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
    for name in names {
        let (e, a) = match (expected.get(name), actual.get(name)) {
            (Some(e), Some(a)) => (mask(name, e), mask(name, a)),
            (Some(_), None) => {
                failures.push(format!("{name}: written by pdftex only"));
                continue;
            }
            (None, Some(_)) => {
                failures.push(format!("{name}: written by fastex only"));
                continue;
            }
            (None, None) => unreachable!(),
        };
        if e == a {
            continue;
        }
        let (pe, pa) = (work.join(format!("{name}.pdftex")), work.join(format!("{name}.fastex")));
        std::fs::write(&pe, e.join("\n") + "\n").unwrap();
        std::fs::write(&pa, a.join("\n") + "\n").unwrap();
        let diff = Command::new("diff").arg("-u").arg(&pe).arg(&pa).output().map(|o| o.stdout).unwrap_or_default();
        let changed = String::from_utf8_lossy(&diff).lines().filter(|l| l.starts_with(['-', '+'])).count();
        failures.push(format!("{name}: differs ({changed} changed lines; diff -u {} {})", pe.display(), pa.display()));
    }
    failures
}

fn cache_key(trip: &Trip, version: &str) -> String {
    let mut h = Md5::new();
    h.update(version.as_bytes());
    h.update(PDFTEX_CNF.as_bytes());
    for f in [format!("{}.tex", trip.job), format!("{}.pl", trip.font), trip.first_job.into(), trip.second_job.into()] {
        h.update(f.as_bytes());
        h.update(read(&material().join(&f)));
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn load_cache(dir: &Path) -> Option<Outputs> {
    let mut out = Outputs::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        out.insert(e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).ok()?);
    }
    (!out.is_empty()).then_some(out)
}

fn store_cache(dir: &Path, out: &Outputs) {
    fresh_dir(dir);
    for (n, d) in out {
        std::fs::write(dir.join(n), d).unwrap();
    }
}

fn main() -> ExitCode {
    let filters: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("--")).collect();
    let version = match Command::new("pdftex").arg("--version").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string(),
        Err(e) => {
            eprintln!("trip: skipped, because pdftex (the oracle) cannot be run: {e}");
            return ExitCode::SUCCESS;
        }
    };
    // SAFETY: no other thread exists yet.
    unsafe {
        std::env::set_var("SOURCE_DATE_EPOCH", SOURCE_DATE_EPOCH);
        std::env::set_var("FORCE_SOURCE_DATE", "1");
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let work = target.join("trip-work");
    let mut failed = false;
    for trip in TRIPS.iter().filter(|t| filters.is_empty() || filters.iter().any(|f| t.name.contains(f.as_str()))) {
        let cache = target.join("trip-cache").join(cache_key(trip, &version));
        let expected = match load_cache(&cache) {
            Some(o) => o,
            None => match run_pdftex(trip, &work.join(trip.name).join("pdftex")) {
                Ok(o) => {
                    store_cache(&cache, &o);
                    o
                }
                Err(e) => {
                    eprintln!("{}: skipped, because the pdftex reference run failed: {e}", trip.name);
                    continue;
                }
            },
        };
        let actual = match run_fastex(trip, &work.join(trip.name).join("fastex")) {
            Ok(o) => o,
            Err(e) => {
                println!("FAIL  {}: {e}", trip.name);
                failed = true;
                continue;
            }
        };
        let diffs = work.join(trip.name).join("diffs");
        fresh_dir(&diffs);
        let failures = compare(&diffs, &expected, &actual);
        if failures.is_empty() {
            println!("PASS  {}", trip.name);
        } else {
            failed = true;
            println!("FAIL  {}", trip.name);
            for f in failures {
                println!("      {f}");
            }
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
