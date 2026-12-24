mod common;

use common::{Program, Steps, log_from_first_line};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

struct Variant {
    label: &'static str,
    program: PathBuf,
    args: Vec<&'static str>,
}

impl Variant {
    fn command(&self, dir: &Path, job: &str) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args).arg("-ini").arg("-etex").arg("-interaction=batchmode").arg(format!("{job}.tex"));
        c.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c
    }

    fn time(&self, dir: &Path, job: &str) -> (f64, f64) {
        let cpu0 = common::children_cpu_secs();
        let start = Instant::now();
        let status =
            self.command(dir, job).status().unwrap_or_else(|e| panic!("cannot run {}: {e}", self.program.display()));
        let wall = start.elapsed().as_secs_f64();
        let cpu = common::children_cpu_secs() - cpu0;
        assert!(status.code().is_some(), "{} was killed on {job}", self.label);
        (wall, cpu)
    }

    fn max_rss_mib(&self, dir: &Path, job: &str) -> Option<f64> {
        let inner = self.command(dir, job);
        let out = Command::new("/usr/bin/time")
            .arg("-l")
            .arg(inner.get_program())
            .args(inner.get_args())
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()
            .ok()?;
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().find(|l| l.contains("maximum resident set size"))?;
        line.split_whitespace().next()?.parse::<u64>().ok().map(|b| b as f64 / (1024.0 * 1024.0))
    }
}

fn env_path(var: &str) -> PathBuf {
    let p = std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("set {var} (tools/bench-caching.sh builds the fastex-tex variants and sets it)"));
    assert!(p.exists(), "{var}={} does not exist", p.display());
    p
}

fn env_num(var: &str, default: f64) -> f64 {
    std::env::var(var).ok().map_or(default, |v| v.parse().unwrap_or_else(|_| panic!("{var}={v} is not a number")))
}

struct Timing {
    secs: Vec<f64>,
}

impl Timing {
    fn min(&self) -> f64 {
        self.secs.iter().copied().fold(f64::INFINITY, f64::min)
    }
    fn mean(&self) -> f64 {
        self.secs.iter().sum::<f64>() / self.secs.len() as f64
    }
    fn cv_pct(&self) -> f64 {
        let m = self.mean();
        let var =
            self.secs.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / self.secs.len().max(2).saturating_sub(1) as f64;
        100.0 * var.sqrt() / m
    }
}

fn stats_counts(stats_bin: &Path, dir: &Path, job: &str) -> BTreeMap<String, u64> {
    let out = Command::new(stats_bin)
        .args(["-ini", "-etex", "-interaction=batchmode", &format!("{job}.tex")])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("the stats build of fastex-tex runs");
    let err = String::from_utf8_lossy(&out.stderr);
    let line =
        err.lines().find(|l| l.starts_with("fastex-stats ")).expect("the stats build prints a fastex-stats line");
    line.split_whitespace()
        .skip(1)
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), v.parse().unwrap()))
        .collect()
}

struct Row {
    name: String,
    steps: usize,
    wall: Vec<Timing>,
    cpu: Vec<Timing>,
    identical: String,
    counts: BTreeMap<String, u64>,
    rss: Vec<Option<f64>>,
}

const PDF: usize = 0;
const ON: usize = 1;
const RUNTIME_OFF: usize = 2;
const FEATURE_OFF: usize = 3;

#[derive(Clone, Copy)]
enum Clock {
    Cpu,
    Wall,
}

fn timings(r: &Row, c: Clock) -> &[Timing] {
    match c {
        Clock::Cpu => &r.cpu,
        Clock::Wall => &r.wall,
    }
}

fn net(rows: &[Row], r: &Row, c: Clock, v: usize) -> f64 {
    (timings(r, c)[v].min() - timings(&rows[0], c)[v].min()).max(1e-6)
}

fn geomean(xs: &[f64]) -> f64 {
    (xs.iter().map(|x| x.ln()).sum::<f64>() / xs.len() as f64).exp()
}

fn print_times(rows: &[Row], c: Clock, title: &str) {
    let ms = |s: f64| s * 1e3;
    let base: Vec<f64> = timings(&rows[0], c).iter().map(Timing::min).collect();
    println!("### {title}");
    println!();
    println!(
        "Startup (`\\end` only), subtracted below: pdfTeX {:.1} ms, fastex {:.1} ms, -no-journal {:.1} ms, no-journal feature {:.1} ms.",
        ms(base[PDF]),
        ms(base[ON]),
        ms(base[RUNTIME_OFF]),
        ms(base[FEATURE_OFF])
    );
    println!();
    println!(
        "| program | steps | pdfTeX ms | fastex ms | fastex / pdfTeX | -no-journal ms | feature-off ms | on vs feature-off | on vs runtime-off | CV % pdf/on/rt/feat | log = pdfTeX |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---|");
    let (mut ratio, mut vs_feat, mut vs_rt) = (Vec::new(), Vec::new(), Vec::new());
    for r in &rows[1..] {
        let n = |v| net(rows, r, c, v);
        let (pdf, on, rt, feat) = (n(PDF), n(ON), n(RUNTIME_OFF), n(FEATURE_OFF));
        ratio.push(on / pdf);
        vs_feat.push(on / feat);
        vs_rt.push(on / rt);
        let cv: Vec<String> = timings(r, c).iter().map(|t| format!("{:.1}", t.cv_pct())).collect();
        println!(
            "| {} | {} | {:.1} | {:.1} | {:.2} | {:.1} | {:.1} | {:+.1}% | {:+.1}% | {} | {} |",
            r.name,
            r.steps,
            ms(pdf),
            ms(on),
            on / pdf,
            ms(rt),
            ms(feat),
            100.0 * (on / feat - 1.0),
            100.0 * (on / rt - 1.0),
            cv.join("/"),
            r.identical
        );
    }
    println!(
        "| geometric mean | | | | {:.2} | | | {:+.1}% | {:+.1}% | | |",
        geomean(&ratio),
        100.0 * (geomean(&vs_feat) - 1.0),
        100.0 * (geomean(&vs_rt) - 1.0)
    );
    println!();
}

fn main() {
    let filter: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("--")).collect();
    let runs = env_num("FASTEX_BENCH_RUNS", 9.0) as usize;
    let scale = env_num("FASTEX_BENCH_SCALE", 1.0);
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("m3-interp");
    std::fs::create_dir_all(&work).unwrap();

    let fastex = env_path("FASTEX_TEX");
    let variants = [
        Variant { label: "pdfTeX", program: PathBuf::from("pdftex"), args: vec![] },
        Variant { label: "fastex", program: fastex.clone(), args: vec![] },
        Variant { label: "fastex -no-journal", program: fastex, args: vec!["-no-journal"] },
        Variant { label: "fastex --features no-journal", program: env_path("FASTEX_TEX_NO_JOURNAL"), args: vec![] },
    ];
    let stats_bin = env_path("FASTEX_TEX_STATS");

    let set = std::env::var("FASTEX_BENCH_SET").unwrap_or_else(|_| "micro".into());
    let mut programs = match set.as_str() {
        "micro" => common::programs(scale),
        "texlive" => common::texlive_programs(),
        other => panic!("FASTEX_BENCH_SET={other}: expected micro or texlive"),
    };
    programs.retain(|p| filter.is_empty() || filter.iter().any(|f| p.name.contains(f.as_str())));
    programs.insert(
        0,
        Program {
            name: "empty".into(),
            preamble: String::new(),
            steps: Steps::Repeat(String::new(), 0),
            epilogue: String::new(),
        },
    );

    let mut rows: Vec<Row> = Vec::new();
    for p in &programs {
        let source = p.source(true);
        let dirs: Vec<PathBuf> = (0..=variants.len())
            .map(|i| {
                let d = work.join(&set).join(&p.name).join(i.to_string());
                std::fs::create_dir_all(&d).unwrap();
                std::fs::write(d.join(format!("{}.tex", common::JOB)), &source).unwrap();
                d
            })
            .collect();

        let mut differences = Vec::new();
        let mut reference: Option<String> = None;
        for (v, dir) in variants.iter().zip(&dirs) {
            v.time(dir, common::JOB);
            let log = log_from_first_line(&std::fs::read(dir.join(format!("{}.log", common::JOB))).unwrap_or_default());
            match &reference {
                None => reference = Some(log),
                Some(r) if *r != log => {
                    let (a, b): (Vec<&str>, Vec<&str>) = (r.lines().collect(), log.lines().collect());
                    let line = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
                    eprintln!(
                        "{}: the {} log differs from pdfTeX's at line {} of {}:\n  pdfTeX: {}\n  {}: {}",
                        p.name,
                        v.label,
                        line + 1,
                        a.len(),
                        a.get(line).unwrap_or(&"<end>"),
                        v.label,
                        b.get(line).unwrap_or(&"<end>")
                    );
                    differences.push(format!("{}: line {}/{}", v.label, line + 1, a.len()));
                }
                Some(_) => {}
            }
        }
        let identical =
            if differences.is_empty() { "yes".to_string() } else { format!("NO ({})", differences.join("; ")) };

        let mut wall: Vec<Timing> = variants.iter().map(|_| Timing { secs: Vec::new() }).collect();
        let mut cpu: Vec<Timing> = variants.iter().map(|_| Timing { secs: Vec::new() }).collect();
        for _ in 0..runs {
            for (i, v) in variants.iter().enumerate() {
                let (w, c) = v.time(&dirs[i], common::JOB);
                wall[i].secs.push(w);
                cpu[i].secs.push(c);
            }
        }
        let counts = stats_counts(&stats_bin, &dirs[variants.len()], common::JOB);
        let rss = variants.iter().zip(&dirs).map(|(v, d)| v.max_rss_mib(d, common::JOB)).collect();
        let mins: Vec<String> = cpu.iter().map(|t| format!("{:.1}", t.min() * 1e3)).collect();
        eprintln!("{}: min cpu ms {}", p.name, mins.join(" / "));
        rows.push(Row { name: p.name.clone(), steps: p.step_count(), wall, cpu, identical, counts, rss });
    }

    println!("runs per variant: {runs} (minimum reported), scale: {scale}");
    println!();
    print_times(&rows, Clock::Cpu, "CPU time (user + sys)");
    print_times(&rows, Clock::Wall, "Wall time");

    println!("Counts from the stats build; rates use the net CPU times.");
    println!();
    println!(
        "| program | get_next | macro calls | primitive expansions | assignments | journal pushes | save pushes | fastex M macro calls/s | pdfTeX M macro calls/s | fastex M assignments/s | pdfTeX M assignments/s | fastex M get_next/s |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for r in &rows[1..] {
        let g = |k: &str| *r.counts.get(k).unwrap_or(&0) as f64;
        let (pdf, on) = (net(&rows, r, Clock::Cpu, PDF), net(&rows, r, Clock::Cpu, ON));
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {:.2} | {:.2} | {:.2} | {:.2} | {:.1} |",
            r.name,
            g("get_next"),
            g("macro_calls"),
            g("primitive_expansions"),
            g("assignments"),
            g("journal_pushes"),
            g("save_pushes"),
            g("macro_calls") / on / 1e6,
            g("macro_calls") / pdf / 1e6,
            g("assignments") / on / 1e6,
            g("assignments") / pdf / 1e6,
            g("get_next") / on / 1e6,
        );
    }

    println!();
    println!("| program | pdfTeX max RSS MiB | fastex | -no-journal | no-journal feature |");
    println!("|---|---:|---:|---:|---:|");
    for r in &rows {
        let cells: Vec<String> = r.rss.iter().map(|m| m.map_or("?".into(), |m| format!("{m:.1}"))).collect();
        println!("| {} | {} |", r.name, cells.join(" | "));
    }
}
