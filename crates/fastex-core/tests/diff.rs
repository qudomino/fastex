use md5::{Digest, Md5};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const FILE_MARKER: &str = "%%% file: ";
const TIMEOUT: Duration = Duration::from_secs(20);
const KPATHSEA_MISSING_FONTS_LOG: &str = "missfont.log";
const KILLED_BY_SIGNAL: &str = "signal";
const SOURCE_DATE_EPOCH: &str = "1700000000";
const DIFF_LINES_SHOWN: usize = 60;

struct Case {
    category: String,
    name: String,
    main: Vec<u8>,
    files: Vec<(String, Vec<u8>)>,
    interaction: String,
    first_line: Option<String>,
    translate_file: Option<String>,
    compat: bool,
    xfail: Option<String>,
}

#[derive(Default)]
struct RunOutput {
    term: Vec<u8>,
    log: Vec<u8>,
    exit: String,
    written: BTreeMap<String, Vec<u8>>,
}

fn reference_run_lost_its_files(o: &RunOutput) -> bool {
    let term = String::from_utf8_lossy(&o.term);
    term.contains("! I can't write on file `texput.log'") || o.log.is_empty() && term.contains("! I can't find file")
}

enum Verdict {
    Pass,
    Fail(String),
    XFail(String),
    XPass(String),
    /// pdfTeX itself crashed, so there is nothing to compare with.
    Skip,
}

fn split_case(text: &[u8]) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let mut main = Vec::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for line in text.split_inclusive(|&b| b == b'\n') {
        let s = String::from_utf8_lossy(line);
        if let Some(name) = s.strip_prefix(FILE_MARKER) {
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

fn load_case(category: &str, path: &Path) -> Case {
    let text = std::fs::read(path).unwrap_or_else(|e| panic!("cannot read case {}: {e}", path.display()));
    let (main, files) = split_case(&text);
    let mut interaction = "nonstopmode".to_string();
    let mut first_line = None;
    let mut translate_file = None;
    let mut xfail = None;
    let mut compat = false;
    for line in String::from_utf8_lossy(&main).lines() {
        let Some(d) = line.strip_prefix("%! ") else { break };
        if let Some(v) = d.strip_prefix("interaction=") {
            interaction = v.trim().to_string();
        } else if let Some(v) = d.strip_prefix("firstline ") {
            first_line = Some(v.to_string());
        } else if let Some(v) = d.strip_prefix("translate-file ") {
            translate_file = Some(v.trim().to_string());
        } else if d.trim() == "compat" {
            compat = true;
        } else if let Some(v) = d.strip_prefix("xfail ") {
            xfail = Some(v.trim().to_string());
        } else {
            panic!("{}: unknown directive `%! {d}'", path.display());
        }
    }
    Case {
        category: category.to_string(),
        name: path.file_stem().unwrap().to_string_lossy().into_owned(),
        main,
        files,
        interaction,
        first_line,
        translate_file,
        compat,
        xfail,
    }
}

fn discover(root: &Path) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap_or_else(|e| panic!("cannot list corpus {}: {e}", root.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let category = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "tex"))
            .collect();
        files.sort();
        cases.extend(files.iter().map(|p| load_case(&category, p)));
    }
    cases
}

impl Case {
    fn id(&self) -> String {
        format!("{}/{}", self.category, self.name)
    }

    fn input_names(&self) -> Vec<String> {
        let mut v = vec![format!("{}.tex", self.name)];
        v.extend(self.files.iter().map(|(n, _)| n.clone()));
        v
    }

    fn args(&self) -> Vec<String> {
        let mut args = vec!["-ini".into()];
        if !self.compat {
            args.push("-etex".into());
        }
        args.push(format!("-interaction={}", self.interaction));
        args.extend(self.translate_file.iter().map(|t| format!("-translate-file={t}")));
        args.push(self.first_line.clone().unwrap_or_else(|| format!("{}.tex", self.name)));
        args
    }

    fn cache_key(&self, oracle: &str) -> String {
        let mut h = Md5::new();
        h.update(oracle.as_bytes());
        for a in self.args() {
            h.update(a.as_bytes());
            h.update([0]);
        }
        h.update(&self.main);
        for (n, b) in &self.files {
            h.update([1]);
            h.update(n.as_bytes());
            h.update([0]);
            h.update(b);
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn run(&self, exe: &Path, dir: &Path) -> RunOutput {
        if dir.exists() {
            std::fs::remove_dir_all(dir).unwrap();
        }
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{}.tex", self.name)), &self.main).unwrap();
        for (n, b) in &self.files {
            let p = dir.join(n);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, b).unwrap();
        }
        let mut child = Command::new(exe)
            .args(self.args())
            .current_dir(dir)
            .env("SOURCE_DATE_EPOCH", SOURCE_DATE_EPOCH)
            .env("FORCE_SOURCE_DATE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()));
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut v = Vec::new();
            std::io::Read::read_to_end(&mut stdout, &mut v).ok();
            v
        });
        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break Some(s);
            }
            if start.elapsed() > TIMEOUT {
                child.kill().ok();
                child.wait().ok();
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let term = reader.join().unwrap();
        let exit = match status {
            Some(s) => s.code().map_or(KILLED_BY_SIGNAL.to_string(), |c| c.to_string()),
            None => "timeout".to_string(),
        };
        let inputs = self.input_names();
        let mut out = RunOutput { term, exit, ..Default::default() };
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
                if inputs.contains(&rel) || rel == KPATHSEA_MISSING_FONTS_LOG {
                    continue;
                }
                let data = std::fs::read(&p).unwrap();
                if rel.ends_with(".log") {
                    out.log = data;
                } else {
                    out.written.insert(rel, data);
                }
            }
        }
        out
    }
}

fn store(dir: &Path, o: &RunOutput) {
    let tmp = dir.with_extension("tmp");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp).unwrap();
    }
    std::fs::create_dir_all(tmp.join("written")).unwrap();
    std::fs::write(tmp.join("term"), &o.term).unwrap();
    std::fs::write(tmp.join("log"), &o.log).unwrap();
    std::fs::write(tmp.join("exit"), &o.exit).unwrap();
    for (n, b) in &o.written {
        let p = tmp.join("written").join(n);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }
    if dir.exists() {
        std::fs::remove_dir_all(dir).unwrap();
    }
    std::fs::rename(&tmp, dir).unwrap();
}

fn load(dir: &Path) -> Option<RunOutput> {
    let mut o = RunOutput {
        term: std::fs::read(dir.join("term")).ok()?,
        log: std::fs::read(dir.join("log")).ok()?,
        exit: std::fs::read_to_string(dir.join("exit")).ok()?,
        written: BTreeMap::new(),
    };
    let base = dir.join("written");
    let mut stack = vec![base.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p.strip_prefix(&base).unwrap().to_string_lossy().into_owned();
                o.written.insert(rel, std::fs::read(&p).ok()?);
            }
        }
    }
    Some(o)
}

const TERM_HEADER: &[&str] = &[
    "This is pdfTeX, Version ",
    " restricted \\write18 enabled.",
    " \\write18 enabled.",
    " %&-line parsing enabled.",
    "entering extended mode",
];

fn strip_term_header(term: &[u8]) -> Vec<u8> {
    let mut rest = term;
    loop {
        let line_end = rest.iter().position(|&b| b == b'\n').map_or(rest.len(), |i| i + 1);
        let line = String::from_utf8_lossy(&rest[..line_end]);
        let translate_file = line.starts_with(" (") && line.trim_end().ends_with(".tcx)");
        if line_end > 0 && (translate_file || TERM_HEADER.iter().any(|h| line.starts_with(h))) {
            rest = &rest[line_end..];
        } else {
            return rest.to_vec();
        }
    }
}

fn strip_log_header(log: &[u8]) -> Vec<u8> {
    let mut pos = 0;
    while pos < log.len() {
        let end = log[pos..].iter().position(|&b| b == b'\n').map_or(log.len(), |i| pos + i + 1);
        if log[pos..].starts_with(b"**") {
            return log[end..].to_vec();
        }
        pos = end;
    }
    log.to_vec()
}

fn strip_memory_statistics(log: &[u8]) -> Vec<u8> {
    let head = b" \nHere is how much of TeX's memory you used:\n";
    let Some(start) = log.windows(head.len()).position(|w| w == head) else { return log.to_vec() };
    let tail_marker = b"s stack positions out of ";
    let after = start + head.len();
    let Some(q) = log[after..].windows(tail_marker.len()).position(|w| w == tail_marker) else { return log.to_vec() };
    let end = log[after + q..].iter().position(|&b| b == b'\n').map_or(log.len(), |i| after + q + i + 1);
    let mut v = log[..start].to_vec();
    v.extend_from_slice(&log[end..]);
    v
}

/// fastex writes no PDF file, so it reports neither the PDF it wrote nor its
/// statistics; pdfTeX's report of them is left out of the comparison.
fn strip_pdf_report(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut lines = text.split_inclusive(|&b| b == b'\n').peekable();
    while let Some(line) = lines.next() {
        let s = String::from_utf8_lossy(line);
        if s.starts_with("Output written on ") && s.contains(".pdf (") && s.trim_end().ends_with("bytes).") {
            if lines.peek().is_some_and(|l| l.starts_with(b"PDF statistics:")) {
                lines.next();
                while lines.peek().is_some_and(|l| l.starts_with(b" ")) {
                    lines.next();
                }
                if lines.peek().is_some_and(|l| *l == b"\n") {
                    lines.next();
                }
            }
            continue;
        }
        out.extend_from_slice(line);
    }
    out
}

fn normalise_log(log: &[u8]) -> Vec<u8> {
    strip_pdf_report(&strip_memory_statistics(&strip_log_header(log)))
}

fn unified_diff(work: &Path, what: &str, expected: &[u8], actual: &[u8]) -> String {
    std::fs::create_dir_all(work).unwrap();
    let a = work.join(format!("{what}.pdftex"));
    let b = work.join(format!("{what}.fastex"));
    std::fs::write(&a, expected).unwrap();
    std::fs::write(&b, actual).unwrap();
    let out = Command::new("diff")
        .arg("-u")
        .arg("--label")
        .arg(format!("pdftex {what}"))
        .arg("--label")
        .arg(format!("fastex {what}"))
        .arg(&a)
        .arg(&b)
        .output()
        .expect("`diff' is on the PATH");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn dvitype_listing(path: &Path) -> Option<Vec<u8>> {
    let out = Command::new("dvitype").arg(path).stdin(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    Some(text.lines().skip(2).flat_map(|l| [l.as_bytes(), b"\n"].concat()).collect())
}

fn dvi_report(work: &Path, what: &str, expected: &[u8], actual: &[u8]) -> String {
    let first = expected.iter().zip(actual).position(|(e, a)| e != a).unwrap_or(expected.len().min(actual.len()));
    let mut report = format!(
        "file {what}: DVI differs (pdftex {} bytes, fastex {} bytes, first difference at byte {first})\n",
        expected.len(),
        actual.len()
    );
    std::fs::create_dir_all(work).unwrap();
    let (a, b) = (work.join(format!("pdftex-{what}")), work.join(format!("fastex-{what}")));
    std::fs::write(&a, expected).unwrap();
    std::fs::write(&b, actual).unwrap();
    if let (Some(la), Some(lb)) = (dvitype_listing(&a), dvitype_listing(&b)) {
        report += &unified_diff(work, &format!("{what}.dvitype"), &la, &lb);
    }
    report
}

fn compare(case_work: &Path, expected: &RunOutput, actual: &RunOutput) -> Option<String> {
    let mut report = String::new();
    if expected.exit != actual.exit {
        report += &format!("exit status: pdftex {} fastex {}\n", expected.exit, actual.exit);
    }
    let (et, at) = (strip_pdf_report(&strip_term_header(&expected.term)), strip_term_header(&actual.term));
    if et != at {
        report += &unified_diff(case_work, "terminal", &et, &at);
    }
    let (el, al) = (normalise_log(&expected.log), normalise_log(&actual.log));
    if el != al {
        report += &unified_diff(case_work, "log", &el, &al);
    }
    let names: std::collections::BTreeSet<&String> =
        expected.written.keys().chain(actual.written.keys()).filter(|n| !n.ends_with(".pdf")).collect();
    for n in names {
        match (expected.written.get(n), actual.written.get(n)) {
            (Some(e), Some(a)) if e == a => {}
            (Some(e), Some(a)) if n.ends_with(".dvi") => report += &dvi_report(case_work, n, e, a),
            (Some(e), Some(a)) => report += &unified_diff(case_work, n, e, a),
            (Some(_), None) => report += &format!("file {n}: written by pdftex only\n"),
            (None, Some(_)) => report += &format!("file {n}: written by fastex only\n"),
            (None, None) => unreachable!(),
        }
    }
    if report.is_empty() { None } else { Some(report) }
}

fn truncate_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= n {
        return s.to_string();
    }
    format!("{}\n... ({} more lines)\n", lines[..n].join("\n"), lines.len() - n)
}

fn main() -> ExitCode {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let corpus = manifest.join("tests/diff");
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| manifest.join("../../target"));
    let cache_root = target.join("diff-cache");
    let work_root = target.join("diff-work");
    let fastex = PathBuf::from(env!("CARGO_BIN_EXE_fastex-tex"));

    let mut filters = Vec::new();
    let mut verbose = false;
    let mut full = false;
    let mut use_cache = true;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "-v" | "--verbose" => verbose = true,
            "--full" => full = true,
            "--no-cache" => use_cache = false,
            "--nocapture" | "--quiet" | "-q" | "--exact" | "--include-ignored" | "--ignored" => {}
            s if s.starts_with("--") => {}
            s => filters.push(s.to_string()),
        }
    }

    let pdftex_version = match Command::new("pdftex").arg("--version").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string(),
        Err(e) => {
            eprintln!("diff harness: skipped, because pdftex (the oracle) cannot be run: {e}");
            return ExitCode::SUCCESS;
        }
    };

    let texmf_root =
        Command::new("kpsewhich").arg("-var-value=TEXMFROOT").output().expect("kpsewhich comes with pdftex");
    let oracle = format!("{pdftex_version} {}", String::from_utf8_lossy(&texmf_root.stdout).trim());

    let cases: Vec<Case> = discover(&corpus)
        .into_iter()
        .filter(|c| filters.is_empty() || filters.iter().any(|f| c.id().contains(f.as_str())))
        .collect();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Verdict)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(case) = cases.get(i) else { break };
                    let key = case.cache_key(&oracle);
                    let cache_dir = cache_root.join(&key);
                    let expected = match use_cache.then(|| load(&cache_dir)).flatten() {
                        Some(o) => o,
                        None => {
                            let o = case.run(Path::new("pdftex"), &work_root.join("pdftex").join(case.id()));
                            if o.exit != "timeout" && !reference_run_lost_its_files(&o) {
                                store(&cache_dir, &o);
                            }
                            o
                        }
                    };
                    let actual = case.run(&fastex, &work_root.join("fastex").join(case.id()));
                    let cmp = compare(&work_root.join("diffs").join(case.id()), &expected, &actual);
                    let verdict = match (cmp, &case.xfail) {
                        _ if expected.exit == KILLED_BY_SIGNAL && actual.exit != KILLED_BY_SIGNAL => Verdict::Skip,
                        (None, None) => Verdict::Pass,
                        (None, Some(r)) => Verdict::XPass(r.clone()),
                        (Some(d), None) => Verdict::Fail(d),
                        (Some(d), Some(r)) => Verdict::XFail(format!("{r}\n{d}")),
                    };
                    results.lock().unwrap().push((i, verdict));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(i, _)| *i);

    let mut table: BTreeMap<String, [usize; 5]> = BTreeMap::new();
    let mut out = std::io::stdout().lock();
    let mut unexpected = 0;
    for (i, v) in &results {
        let case = &cases[*i];
        let row = table.entry(case.category.clone()).or_default();
        match v {
            Verdict::Pass => row[0] += 1,
            Verdict::Fail(d) => {
                row[1] += 1;
                unexpected += 1;
                let d = if full { d.clone() } else { truncate_lines(d, DIFF_LINES_SHOWN) };
                writeln!(out, "FAIL  {}\n{d}", case.id()).ok();
            }
            Verdict::XFail(d) => {
                row[2] += 1;
                if verbose {
                    let d = if full { d.clone() } else { truncate_lines(d, DIFF_LINES_SHOWN) };
                    writeln!(out, "XFAIL {}: {d}", case.id()).ok();
                }
            }
            Verdict::XPass(r) => {
                row[3] += 1;
                writeln!(out, "XPASS {} (marked expected-to-fail: {r})", case.id()).ok();
            }
            Verdict::Skip => {
                row[4] += 1;
                writeln!(out, "SKIP  {} (pdftex crashed)", case.id()).ok();
            }
        }
    }
    writeln!(
        out,
        "\n{:<20} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}",
        "category", "total", "pass", "fail", "xfail", "xpass", "skip"
    )
    .ok();
    let mut tot = [0usize; 5];
    for (cat, r) in &table {
        writeln!(
            out,
            "{:<20} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}",
            cat,
            r.iter().sum::<usize>(),
            r[0],
            r[1],
            r[2],
            r[3],
            r[4]
        )
        .ok();
        for k in 0..5 {
            tot[k] += r[k];
        }
    }
    writeln!(
        out,
        "{:<20} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}",
        "TOTAL",
        tot.iter().sum::<usize>(),
        tot[0],
        tot[1],
        tot[2],
        tot[3],
        tot[4]
    )
    .ok();
    if unexpected > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
