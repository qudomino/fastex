mod common;

use common::{Driver, Mark, summarize_journal};
use fastex_core::hash::H128;
use fastex_core::state::{Cell, Glue, JournalEntry, Meaning};
use fastex_core::token::TokList;
use std::time::Duration;

struct CpuInstant(f64);

impl CpuInstant {
    fn now() -> CpuInstant {
        CpuInstant(common::thread_cpu_secs())
    }

    fn elapsed(&self) -> Duration {
        Duration::from_secs_f64((common::thread_cpu_secs() - self.0).max(0.0))
    }
}

fn env_num(var: &str, default: f64) -> f64 {
    std::env::var(var).ok().map_or(default, |v| v.parse().unwrap_or_else(|_| panic!("{var}={v} is not a number")))
}

struct Forward {
    marks: Vec<Mark>,
    hashes: Vec<H128>,
    final_hash: H128,
    elapsed: Duration,
    mark_time: Duration,
    driver: Driver,
}

fn forward(doc: &str, journaling: bool, checkpoints: bool) -> Forward {
    let mut d = Driver::new(doc, journaling, checkpoints).expect("the benchmark program starts");
    let mut marks = Vec::new();
    let mut hashes = Vec::new();
    let mut mark_time = Duration::ZERO;
    let start = CpuInstant::now();
    if checkpoints {
        let t = CpuInstant::now();
        marks.push(d.mark());
        mark_time += t.elapsed();
        hashes.push(d.e.st.hash());
    }
    while d.run_segment().expect("the benchmark program runs") {
        let t = CpuInstant::now();
        marks.push(d.mark());
        mark_time += t.elapsed();
        hashes.push(d.e.st.hash());
    }
    let elapsed = start.elapsed();
    let final_hash = d.e.st.hash();
    Forward { marks, hashes, final_hash, elapsed, mark_time, driver: d }
}

fn replay_from(f: &mut Forward, k: usize) -> (Duration, usize, bool) {
    let undone = f.driver.e.st.journal_len() - f.marks[k].journal_len;
    let t = CpuInstant::now();
    f.driver.restore(&f.marks[k]);
    let restore_time = t.elapsed();
    assert_eq!(f.driver.e.st.hash(), f.hashes[k], "restoring a checkpoint restores its hash");
    f.marks.truncate(k + 1);
    let mut same = true;
    let mut i = k;
    while f.driver.run_segment().expect("the replay runs") {
        i += 1;
        f.marks.push(f.driver.mark());
        same &= f.driver.e.st.hash() == f.hashes[i];
    }
    same &= i + 1 == f.hashes.len() && f.driver.e.st.hash() == f.final_hash;
    (restore_time, undone, same)
}

fn percentile(v: &mut [usize], p: f64) -> usize {
    v.sort_unstable();
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn texlive(runs: usize, filter: &[String]) {
    println!(
        "| program | run ms (journal on) | journal-off ms | journal entries | journal MiB alloc | by kind (int, glue, cmd, macro, toks, other) | retained tok | restore to start ms | ns/entry | replay = | fresh run = |"
    );
    println!("|---|---:|---:|---:|---:|---|---:|---:|---:|---|---|");
    for p in common::texlive_programs() {
        if !filter.is_empty() && !filter.iter().any(|f| p.name.contains(f.as_str())) {
            continue;
        }
        let doc = p.source(false);
        let timed = |journaling: bool| -> (Duration, Driver, Option<Mark>) {
            let mut d = Driver::start(&doc, journaling, true, true).expect("the workload starts");
            let mark = journaling.then(|| d.mark());
            let t = CpuInstant::now();
            while d.run_segment().expect("the workload runs") {}
            (t.elapsed(), d, mark)
        };
        let on = (0..runs).map(|_| timed(true).0).min().unwrap();
        let off = (0..runs).map(|_| timed(false).0).min().unwrap();
        let mut restore_best = Duration::MAX;
        let (mut same, mut fresh, mut undone) = (true, true, 0);
        let mut summary = None;
        let mut bytes = 0;
        for run in 0..runs {
            let (_, mut d, mark) = timed(true);
            let mark = mark.unwrap();
            let end = d.e.st.hash();
            if run == 0 {
                summary = Some(summarize_journal(d.e.st.journal()));
                bytes = d.e.st.journal_capacity_bytes();
                fresh = timed(true).1.e.st.hash() == end;
            }
            undone = d.e.st.journal_len() - mark.journal_len;
            let t = CpuInstant::now();
            d.restore(&mark);
            restore_best = restore_best.min(t.elapsed());
            while d.run_segment().expect("the replay runs") {}
            same &= d.e.st.hash() == end;
        }
        let s = summary.unwrap();
        let yes = |b: bool| if b { "yes" } else { "NO" };
        println!(
            "| {} | {:.1} | {:.1} | {} | {:.2} | {}, {}, {}, {}, {}, {} | {} | {:.3} | {:.1} | {} | {} |",
            p.name,
            on.as_secs_f64() * 1e3,
            off.as_secs_f64() * 1e3,
            s.entries,
            bytes as f64 / (1024.0 * 1024.0),
            s.by_kind[0],
            s.by_kind[1],
            s.by_kind[2],
            s.by_kind[3],
            s.by_kind[4],
            s.by_kind[5],
            s.retained_tokens,
            restore_best.as_secs_f64() * 1e3,
            restore_best.as_secs_f64() * 1e9 / undone.max(1) as f64,
            yes(same),
            yes(fresh)
        );
    }
}

fn main() {
    let filter: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with("--")).collect();
    let runs = env_num("FASTEX_BENCH_RUNS", 5.0) as usize;
    let scale = env_num("FASTEX_BENCH_SCALE", 1.0);
    let entry = std::mem::size_of::<JournalEntry>();
    if std::env::var("FASTEX_BENCH_SET").is_ok_and(|s| s == "texlive") {
        texlive(runs, &filter);
        return;
    }

    println!(
        "journal entry: {entry} bytes; eqtb cells: Cell<i32> {} B, Cell<Glue> {} B, Cell<Meaning> {} B, Cell<Option<TokList>> {} B (each includes a 4-byte checkpoint epoch)",
        std::mem::size_of::<Cell<i32>>(),
        std::mem::size_of::<Cell<Glue>>(),
        std::mem::size_of::<Cell<Meaning>>(),
        std::mem::size_of::<Cell<Option<TokList>>>()
    );
    println!("runs: {runs}, scale: {scale}");
    println!();
    println!(
        "| program | checkpoints | run no-cp ms | run cp ms | cp overhead | journal-off ms | mark µs | entries/segment p50/p95/max | bytes/segment mean | journal at end | retained tok | restore mid (entries, ms, ns/entry) | restore start (entries, ms, ns/entry) | replay mid = | replay start = | fresh run = |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---|---:|---|---:|---|---|---|---|---|");

    for p in common::programs(scale) {
        if !filter.is_empty() && !filter.iter().any(|f| p.name.contains(f.as_str())) {
            continue;
        }
        let doc = p.source(false);
        let best = |journaling: bool, checkpoints: bool| -> Duration {
            (0..runs).map(|_| forward(&doc, journaling, checkpoints).elapsed).min().unwrap()
        };
        let no_cp = best(true, false);
        let off = best(false, false);
        let mut cp_best = Duration::MAX;
        let mut mark_best = Duration::MAX;
        let mut restore_mid = Duration::MAX;
        let mut restore_start = Duration::MAX;
        let (mut undone_mid, mut undone_start) = (0, 0);
        let (mut same_mid, mut same_start, mut same_fresh) = (true, true, true);
        let mut seg_entries = Vec::new();
        let mut end_summary = None;
        let mut journal_bytes = 0;
        let mut checkpoints = 0;
        for run in 0..runs {
            let mut f = forward(&doc, true, true);
            cp_best = cp_best.min(f.elapsed);
            mark_best = mark_best.min(f.mark_time / f.marks.len() as u32);
            checkpoints = f.marks.len();
            if run == 0 {
                seg_entries = f.marks.windows(2).map(|w| w[1].journal_len - w[0].journal_len).collect();
                seg_entries.push(f.driver.e.st.journal_len() - f.marks.last().unwrap().journal_len);
                end_summary = Some(summarize_journal(f.driver.e.st.journal()));
                journal_bytes = f.driver.e.st.journal_capacity_bytes();
                let g = forward(&doc, true, true);
                same_fresh = g.hashes == f.hashes && g.final_hash == f.final_hash;
            }
            let mid = f.marks.len() / 2;
            let (t, u, s) = replay_from(&mut f, mid);
            restore_mid = restore_mid.min(t);
            undone_mid = u;
            same_mid &= s;
            let (t, u, s) = replay_from(&mut f, 0);
            restore_start = restore_start.min(t);
            undone_start = u;
            same_start &= s;
        }
        let s = end_summary.unwrap();
        let mean_bytes = seg_entries.iter().sum::<usize>() as f64 / seg_entries.len() as f64 * entry as f64;
        let (p50, p95, max) =
            (percentile(&mut seg_entries, 0.5), percentile(&mut seg_entries, 0.95), *seg_entries.iter().max().unwrap());
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let per = |d: Duration, n: usize| if n == 0 { 0.0 } else { d.as_secs_f64() * 1e9 / n as f64 };
        let yes = |b: bool| if b { "yes" } else { "NO" };
        println!(
            "| {} | {} | {:.1} | {:.1} | {:+.1}% | {:.1} | {:.2} | {}/{}/{} | {:.0} | {} entries, {:.2} MiB alloc (int {}, glue {}, cmd {}, macro {}, toks {}) | {} | {}, {:.3}, {:.1} | {}, {:.3}, {:.1} | {} | {} | {} |",
            p.name,
            checkpoints,
            ms(no_cp),
            ms(cp_best),
            100.0 * (cp_best.as_secs_f64() - no_cp.as_secs_f64()) / no_cp.as_secs_f64(),
            ms(off),
            mark_best.as_secs_f64() * 1e6,
            p50,
            p95,
            max,
            mean_bytes,
            s.entries,
            journal_bytes as f64 / (1024.0 * 1024.0),
            s.by_kind[0],
            s.by_kind[1],
            s.by_kind[2],
            s.by_kind[3],
            s.by_kind[4],
            s.retained_tokens,
            undone_mid,
            ms(restore_mid),
            per(restore_mid, undone_mid),
            undone_start,
            ms(restore_start),
            per(restore_start, undone_start),
            yes(same_mid),
            yes(same_start),
            yes(same_fresh),
        );
        assert!(
            same_mid && same_start && same_fresh,
            "{}: re-running from a restored checkpoint must reproduce the state hashes",
            p.name
        );
    }
}
