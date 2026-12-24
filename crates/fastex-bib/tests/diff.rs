//! Compares this crate's BibTeX with the installed `bibtex`. The cases are the
//! files below `tests/diff`, every style of the TeX Live tree applied to
//! `xampl.bib`, `plain.bst` applied to every database of the tree, and
//! databases that exceed the limits set in `texmf.cnf`.
//!
//! `--mutations=N` adds N cases made by damaging the files of others at random,
//! and `--seed=N` chooses different ones.
//!
//! The first line of the terminal output and of the `.blg` file, which names
//! the version, is left out of the comparison; everything else is included.

use fastex_bib::bibtex::{self, Failure, FileKind, Options};
use md5::{Digest, Md5};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const FILE_MARKER: &[u8] = b"%%% file: ";
const DIRECTIVE: &str = "%! ";
const TIMEOUT: Duration = Duration::from_secs(60);
const TIMEOUT_FOR_MUTATED: Duration = Duration::from_secs(4);
const MEMORY_FOR_MUTATED: usize = 1 << 26;
const KILLED_BY_SIGNAL: &str = "signal";
const TIMED_OUT: &str = "timeout";
const DIFF_LINES_SHOWN: usize = 60;
const JOB: &str = "job";
const TEX_LIVE_STYLE_CASES: &str = "tex-live-styles";
const TEX_LIVE_DATABASE_CASES: &str = "tex-live-databases";
const LIMIT_CASES: &str = "limits";
const MUTATED_CASES: &str = "mutations";
const LARGEST_CASE_TO_MUTATE: usize = 60_000;
const MOST_MUTATIONS: usize = 4;
const SIGNIFICANT_BYTES: &[u8] = b"{}\"'#%@,=()*$~- \t\n\r\\:.a1\x00\x7f\xe9";

struct Case {
    category: String,
    name: String,
    aux: Vec<u8>,
    files: Vec<(String, Contents)>,
    min_crossrefs: Option<i32>,
    expected_problem: Option<String>,
}

#[derive(Clone)]
enum Contents {
    Bytes(Vec<u8>),
    File(PathBuf),
}

impl Contents {
    fn read(&self) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => bytes.clone(),
            Self::File(path) => std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display())),
        }
    }
}

#[derive(Default)]
struct RunOutput {
    terminal: Vec<u8>,
    bbl: Vec<u8>,
    blg: Vec<u8>,
    exit: String,
}

enum Verdict {
    Pass,
    Fail(String),
    ExpectedFail(String),
    UnexpectedPass(String),
    Skip(&'static str),
}

fn split_case(text: &[u8]) -> (Vec<u8>, Vec<(String, Contents)>) {
    let mut main = Vec::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for line in text.split_inclusive(|&b| b == b'\n') {
        if let Some(name) = line.strip_prefix(FILE_MARKER) {
            files.push((String::from_utf8_lossy(name).trim_end().to_string(), Vec::new()));
            continue;
        }
        files.last_mut().map_or(&mut main, |(_, body)| body).extend_from_slice(line);
    }
    (main, files.into_iter().map(|(name, body)| (name, Contents::Bytes(body))).collect())
}

fn load_case(category: &str, path: &Path) -> Case {
    let text = std::fs::read(path).unwrap_or_else(|e| panic!("cannot read case {}: {e}", path.display()));
    let (aux, files) = split_case(&text);
    let mut min_crossrefs = None;
    let mut expected_problem = None;
    for line in String::from_utf8_lossy(&aux).lines() {
        let Some(directive) = line.strip_prefix(DIRECTIVE) else { break };
        if let Some(n) = directive.strip_prefix("min-crossrefs=") {
            min_crossrefs = Some(n.trim().parse().unwrap_or_else(|e| panic!("{}: {e}", path.display())));
        } else if let Some(reason) = directive.strip_prefix("xfail ") {
            expected_problem = Some(reason.trim().to_string());
        } else {
            panic!("{}: unknown directive `{DIRECTIVE}{directive}'", path.display());
        }
    }
    Case {
        category: category.to_string(),
        name: path.file_stem().unwrap().to_string_lossy().into_owned(),
        aux,
        files,
        min_crossrefs,
        expected_problem,
    }
}

fn written_cases(root: &Path) -> Vec<Case> {
    let mut paths = Vec::new();
    files_below(root, "case", &mut paths);
    paths.sort();
    let category = |p: &Path| p.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    paths.iter().map(|p| load_case(&category(p), p)).collect()
}

fn files_below(directory: &Path, extension: &str, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_below(&path, extension, found);
        } else if path.extension().is_some_and(|x| x == extension) {
            found.push(path);
        }
    }
}

fn tex_live_cases() -> Vec<Case> {
    let Some(root) = kpsewhich(&["-var-value=TEXMFDIST"]).map(PathBuf::from) else { return Vec::new() };
    let (Some(xampl), Some(plain)) = (kpsewhich(&["xampl.bib"]), kpsewhich(&["plain.bst"])) else {
        return Vec::new();
    };
    let case = |category: &str, path: &Path, style: &Path, database: &Path| Case {
        category: category.to_string(),
        name: path.strip_prefix(&root).unwrap_or(path).to_string_lossy().into_owned(),
        aux: b"\\citation{*}\n\\bibdata{database}\n\\bibstyle{style}\n".to_vec(),
        files: vec![
            ("style.bst".to_string(), Contents::File(style.to_path_buf())),
            ("database.bib".to_string(), Contents::File(database.to_path_buf())),
        ],
        min_crossrefs: None,
        expected_problem: None,
    };
    let listed = |extension: &str| {
        let mut paths = Vec::new();
        files_below(&root, extension, &mut paths);
        paths.sort();
        paths
    };
    let styles = listed("bst").into_iter().map(|p| case(TEX_LIVE_STYLE_CASES, &p, &p, Path::new(&xampl)));
    let databases = listed("bib").into_iter().map(|p| case(TEX_LIVE_DATABASE_CASES, &p, Path::new(&plain), &p));
    styles.chain(databases).collect()
}

fn limit_cases(options: &Options) -> Vec<Case> {
    const STYLE: &[u8] = b"ENTRY {title} {} {}\nREAD\n";
    let case = |name: &str, database: String| Case {
        category: LIMIT_CASES.to_string(),
        name: name.to_string(),
        aux: b"\\citation{*}\n\\bibdata{database}\n\\bibstyle{style}\n".to_vec(),
        files: vec![
            ("style.bst".to_string(), Contents::Bytes(STYLE.to_vec())),
            ("database.bib".to_string(), Contents::Bytes(database.into_bytes())),
        ],
        min_crossrefs: None,
        expected_problem: None,
    };
    let half = options.max_strings / 2;
    let definitions = |n: usize| (0..n).map(|i| format!("@string{{a{i} = {{b{i}}}}}\n")).collect::<String>();
    let entries = |n: usize| (0..n).map(|i| format!("@what{{k{i}}}\n")).collect::<String>();
    vec![
        case("strings", definitions(half)),
        case("strings-nearly", definitions(half - 100)),
        case("hash-table", entries(half)),
        case("hash-table-nearly", entries(half - 100)),
    ]
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    fn mutate(&mut self, text: &mut Vec<u8>) {
        let at = self.below(text.len() + 1);
        let length = self.below(12).min(text.len() - at);
        match self.below(5) {
            0 => drop(text.drain(at..at + length)),
            1 => {
                let copy = text[at..at + length].to_vec();
                let to = self.below(text.len() + 1);
                text.splice(to..to, copy);
            }
            2 if at < text.len() => text[at] = SIGNIFICANT_BYTES[self.below(SIGNIFICANT_BYTES.len())],
            3 => text.truncate(at),
            _ => text.insert(at, SIGNIFICANT_BYTES[self.below(SIGNIFICANT_BYTES.len())]),
        }
    }
}

fn mutated_cases(originals: &[Case], count: usize, seed: u64) -> Vec<Case> {
    let size = |c: &Case| c.aux.len() + c.files.iter().map(|(_, contents)| contents.read().len()).sum::<usize>();
    let originals: Vec<&Case> = originals.iter().filter(|c| size(c) <= LARGEST_CASE_TO_MUTATE).collect();
    let mut random = Random(seed);
    let mut cases = Vec::new();
    while cases.len() < count && !originals.is_empty() {
        let original = originals[random.below(originals.len())];
        let mut aux = original.aux.clone();
        let mut files: Vec<(String, Vec<u8>)> = original.files.iter().map(|(n, c)| (n.clone(), c.read())).collect();
        for _ in 0..=random.below(MOST_MUTATIONS) {
            let chosen = random.below(10 * files.len() + 1).checked_sub(1).map(|i| i / 10);
            random.mutate(chosen.map_or(&mut aux, |i| &mut files[i].1));
        }
        cases.push(Case {
            category: MUTATED_CASES.to_string(),
            name: format!("{}-{}", cases.len(), original.name),
            aux,
            files: files.into_iter().map(|(name, body)| (name, Contents::Bytes(body))).collect(),
            min_crossrefs: original.min_crossrefs,
            expected_problem: None,
        });
    }
    cases
}

fn kpsewhich(arguments: &[&str]) -> Option<String> {
    let out = Command::new("kpsewhich").arg("-progname=bibtex").args(arguments).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn installed_options() -> Options {
    let value = |name: &str| kpsewhich(&[&format!("-var-value={name}")]).and_then(|v| v.parse().ok());
    let default = Options::default();
    Options {
        max_strings: value("max_strings").unwrap_or(default.max_strings),
        entry_string_size: value("ent_str_size").unwrap_or(default.entry_string_size),
        global_string_size: value("glob_str_size").unwrap_or(default.global_string_size),
        max_print_line: value("max_print_line").unwrap_or(default.max_print_line),
        ..default
    }
}

impl Case {
    fn id(&self) -> String {
        format!("{}/{}", self.category, self.name)
    }

    fn timeout(&self) -> Duration {
        if self.category == MUTATED_CASES { TIMEOUT_FOR_MUTATED } else { TIMEOUT }
    }

    fn cache_key(&self, setup: &str) -> String {
        let mut h = Md5::new();
        h.update(format!("{setup}\0{:?}\0", self.min_crossrefs));
        h.update(&self.aux);
        for (name, contents) in &self.files {
            h.update([1]);
            h.update(name.as_bytes());
            h.update([0]);
            h.update(contents.read());
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn run_installed(&self, directory: &Path) -> RunOutput {
        if directory.exists() {
            std::fs::remove_dir_all(directory).unwrap();
        }
        std::fs::create_dir_all(directory).unwrap();
        std::fs::write(directory.join(format!("{JOB}.aux")), &self.aux).unwrap();
        for (name, contents) in &self.files {
            let path = directory.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents.read()).unwrap();
        }
        let mut child = Command::new("bibtex")
            .args(self.min_crossrefs.map(|n| format!("-min-crossrefs={n}")))
            .arg(JOB)
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot run bibtex: {e}"));
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut text = Vec::new();
            std::io::Read::read_to_end(&mut stdout, &mut text).ok();
            text
        });
        let start = Instant::now();
        let exit = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code().map_or(KILLED_BY_SIGNAL.to_string(), |c| c.to_string());
            }
            if start.elapsed() > self.timeout() {
                child.kill().ok();
                child.wait().ok();
                break TIMED_OUT.to_string();
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let written = |extension: &str| std::fs::read(directory.join(JOB).with_extension(extension));
        RunOutput {
            terminal: reader.join().unwrap(),
            bbl: written("bbl").unwrap_or_default(),
            blg: written("blg").unwrap_or_default(),
            exit,
        }
    }

    fn run_library(&self, options: &Options) -> RunOutput {
        let files = |name: &[u8], kind: FileKind| {
            let name = String::from_utf8_lossy(name);
            if name == format!("{JOB}.aux") {
                return Some(Cow::Borrowed(&self.aux[..]));
            }
            let with_extension = format!("{name}.{}", kind.extension());
            let found = |wanted: &str| self.files.iter().find(|(n, _)| n == wanted);
            let (_, contents) = found(&with_extension).or_else(|| found(&name))?;
            Some(Cow::Owned(contents.read()))
        };
        let options = Options {
            min_crossrefs: self.min_crossrefs.unwrap_or(options.min_crossrefs),
            max_memory: if self.category == MUTATED_CASES { MEMORY_FOR_MUTATED } else { options.max_memory },
            ..options.clone()
        };
        let start = Instant::now();
        match bibtex::run(JOB, &files, &options, &|| start.elapsed() > self.timeout()) {
            Ok(output) => RunOutput {
                terminal: output.terminal,
                bbl: output.bbl,
                blg: output.blg,
                exit: output.history.exit_status().to_string(),
            },
            Err(Failure::Cancelled) => RunOutput { exit: TIMED_OUT.to_string(), ..Default::default() },
            Err(failure) => {
                RunOutput { terminal: format!("{failure}\n").into_bytes(), exit: "1".to_string(), ..Default::default() }
            }
        }
    }
}

const STORED: [&str; 4] = ["terminal", "bbl", "blg", "exit"];

fn store(directory: &Path, o: &RunOutput) {
    let temporary = directory.with_extension("tmp");
    std::fs::create_dir_all(&temporary).unwrap();
    for (name, contents) in STORED.iter().zip([&o.terminal, &o.bbl, &o.blg, &o.exit.clone().into_bytes()]) {
        std::fs::write(temporary.join(name), contents).unwrap();
    }
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
    std::fs::rename(&temporary, directory).ok();
}

fn load(directory: &Path) -> Option<RunOutput> {
    let [terminal, bbl, blg, exit] = STORED.map(|name| std::fs::read(directory.join(name)).ok());
    Some(RunOutput { terminal: terminal?, bbl: bbl?, blg: blg?, exit: String::from_utf8(exit?).ok()? })
}

fn without_banner(text: &[u8]) -> &[u8] {
    if !text.starts_with(b"This is BibTeX, Version ") {
        return text;
    }
    &text[text.iter().position(|&b| b == b'\n').map_or(text.len(), |i| i + 1)..]
}

fn unified_diff(work: &Path, what: &str, expected: &[u8], actual: &[u8]) -> String {
    std::fs::create_dir_all(work).unwrap();
    let a = work.join(format!("{what}.bibtex"));
    let b = work.join(format!("{what}.fastex"));
    std::fs::write(&a, expected).unwrap();
    std::fs::write(&b, actual).unwrap();
    let out = Command::new("diff")
        .args(["-a", "-u", "--label", &format!("bibtex {what}"), "--label", &format!("fastex {what}")])
        .arg(&a)
        .arg(&b)
        .output()
        .expect("`diff' is on the PATH");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn compare(work: &Path, expected: &RunOutput, actual: &RunOutput) -> Option<String> {
    let mut report = String::new();
    if expected.exit != actual.exit {
        report += &format!("exit status: bibtex {} fastex {}\n", expected.exit, actual.exit);
    }
    for (what, e, a) in [
        ("terminal", without_banner(&expected.terminal), without_banner(&actual.terminal)),
        ("bbl", &expected.bbl[..], &actual.bbl[..]),
        ("blg", without_banner(&expected.blg), without_banner(&actual.blg)),
    ] {
        if e != a {
            report += &unified_diff(work, what, e, a);
        }
    }
    (!report.is_empty()).then_some(report)
}

fn truncate_lines(text: &str, limit: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= limit {
        return text.to_string();
    }
    format!("{}\n... ({} more lines)\n", lines[..limit].join("\n"), lines.len() - limit)
}

type SharedOutput = Arc<OnceLock<RunOutput>>;

struct Harness {
    options: Options,
    setup: String,
    cache_root: PathBuf,
    work_root: PathBuf,
    use_cache: bool,
    /// What the installed `bibtex` gives, by cache key and time-out: the TeX Live tree
    /// has some files several times, and their cases share a key.
    expected: Mutex<HashMap<(String, Duration), SharedOutput>>,
}

impl Harness {
    fn expected_of(&self, case: &Case, key: &str) -> RunOutput {
        let cached = self.cache_root.join(key);
        self.use_cache.then(|| load(&cached)).flatten().unwrap_or_else(|| {
            let output = case.run_installed(&self.work_root.join("bibtex").join(case.id()));
            if output.exit != TIMED_OUT && case.category != MUTATED_CASES {
                store(&cached, &output);
            }
            output
        })
    }

    fn check(&self, case: &Case) -> Verdict {
        let key = case.cache_key(&self.setup);
        let shared = self.expected.lock().unwrap().entry((key.clone(), case.timeout())).or_default().clone();
        let expected = shared.get_or_init(|| self.expected_of(case, &key));
        let actual = case.run_library(&self.options);
        if expected.exit == KILLED_BY_SIGNAL {
            return Verdict::Skip("bibtex crashed");
        }
        if expected.exit == TIMED_OUT {
            return Verdict::Skip("bibtex did not finish in time");
        }
        let difference = compare(&self.work_root.join("differences").join(case.id()), expected, &actual);
        match (difference, &case.expected_problem) {
            (None, None) => Verdict::Pass,
            (None, Some(reason)) => Verdict::UnexpectedPass(reason.clone()),
            (Some(d), None) => Verdict::Fail(d),
            (Some(d), Some(reason)) => Verdict::ExpectedFail(format!("{reason}\n{d}")),
        }
    }
}

fn main() -> ExitCode {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| manifest.join("../../target"));
    let mut filters = Vec::new();
    let mut verbose = false;
    let mut full = false;
    let mut use_cache = true;
    let (mut mutations, mut seed) = (0, 1);
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "-v" | "--verbose" => verbose = true,
            "--full" => full = true,
            "--no-cache" => use_cache = false,
            s if s.starts_with("--mutations=") => mutations = s["--mutations=".len()..].parse().expect("a number"),
            s if s.starts_with("--seed=") => seed = s["--seed=".len()..].parse().expect("a number"),
            s if s.starts_with('-') => {}
            s => filters.push(s.to_string()),
        }
    }
    let version = match Command::new("bibtex").arg("--version").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string(),
        Err(e) => {
            eprintln!("diff harness: skipped, because bibtex (the oracle) cannot be run: {e}");
            return ExitCode::SUCCESS;
        }
    };
    let options = installed_options();
    let harness = Harness {
        setup: format!("{version} {options:?}"),
        options,
        cache_root: target.join("bibtex-diff-cache"),
        work_root: target.join("bibtex-diff-work"),
        use_cache,
        expected: Mutex::default(),
    };
    let mut cases = written_cases(&manifest.join("tests/diff"));
    cases.extend(tex_live_cases());
    let mutated = mutated_cases(&cases, mutations, seed);
    cases.extend(limit_cases(&harness.options));
    cases.extend(mutated);
    let cases: Vec<Case> = cases
        .into_iter()
        .filter(|c| filters.is_empty() || filters.iter().any(|f| c.id().contains(f.as_str())))
        .collect();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Verdict)>> = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some((i, case)) =
                    Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|i| Some((i, cases.get(i)?)))
                {
                    let verdict = harness.check(case);
                    results.lock().unwrap().push((i, verdict));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(i, _)| *i);
    report(&cases, &results, verbose, full)
}

fn report(cases: &[Case], results: &[(usize, Verdict)], verbose: bool, full: bool) -> ExitCode {
    let mut table: BTreeMap<&str, [usize; 5]> = BTreeMap::new();
    let mut out = std::io::stdout().lock();
    let shown = |d: &String| if full { d.clone() } else { truncate_lines(d, DIFF_LINES_SHOWN) };
    for (i, verdict) in results {
        let case = &cases[*i];
        let column = match verdict {
            Verdict::Pass => 0,
            Verdict::Fail(d) => {
                writeln!(out, "FAIL  {}\n{}", case.id(), shown(d)).ok();
                1
            }
            Verdict::ExpectedFail(d) => {
                if verbose {
                    writeln!(out, "XFAIL {}: {}", case.id(), shown(d)).ok();
                }
                2
            }
            Verdict::UnexpectedPass(reason) => {
                writeln!(out, "XPASS {} (marked expected-to-fail: {reason})", case.id()).ok();
                3
            }
            Verdict::Skip(reason) => {
                writeln!(out, "SKIP  {} ({reason})", case.id()).ok();
                4
            }
        };
        table.entry(&case.category).or_default()[column] += 1;
    }
    let mut total = [0; 5];
    let heading = ["total", "pass", "fail", "xfail", "xpass", "skip"].map(|h| format!(" {h:>6}")).concat();
    writeln!(out, "\n{:<20}{heading}", "category").ok();
    let mut row = |name: &str, r: &[usize; 5]| {
        let columns: String = r.iter().map(|n| format!(" {n:>6}")).collect();
        writeln!(out, "{name:<20} {:>6}{columns}", r.iter().sum::<usize>()).ok();
    };
    for (category, r) in &table {
        row(category, r);
        for (sum, n) in total.iter_mut().zip(r) {
            *sum += n;
        }
    }
    row("TOTAL", &total);
    if total[1] > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
