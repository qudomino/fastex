use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use fastex_kpse::{Format, Kpse};

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

fn ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1e3)
}

fn format_of(name: &str) -> Format {
    Format::from_file_name(name).unwrap_or(Format::Tex)
}

fn main() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/recorded-inputs.txt");
    let names: Vec<String> = std::fs::read_to_string(&fixture)
        .expect("recorded-inputs.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    let empty = tempfile::tempdir().unwrap();

    let cold: Vec<Duration> = (0..15)
        .map(|_| {
            let t = Instant::now();
            let kpse = Kpse::builder("pdflatex").current_dir(empty.path()).build();
            std::hint::black_box(&kpse);
            t.elapsed()
        })
        .collect();
    let config_only: Vec<Duration> = (0..15)
        .map(|_| {
            let t = Instant::now();
            let kpse = Kpse::builder("pdflatex")
                .current_dir(empty.path())
                .env_var("TEXMFDBS", "/nonexistent")
                .build();
            std::hint::black_box(&kpse);
            t.elapsed()
        })
        .collect();
    let kpse = Kpse::builder("pdflatex").current_dir(empty.path()).build();
    let reads: Vec<Duration> = (0..15)
        .map(|_| {
            let t = Instant::now();
            for file in kpse
                .database_files()
                .iter()
                .chain(kpse.config_files().iter())
            {
                std::hint::black_box(std::fs::read(file).unwrap());
            }
            t.elapsed()
        })
        .collect();
    let first_tfm = {
        let fresh = Kpse::builder("pdflatex").current_dir(empty.path()).build();
        let t = Instant::now();
        fresh.find("cmr10", Format::Tfm);
        t.elapsed()
    };
    println!(
        "cold start Kpse::new(\"pdflatex\"): median {} (min {}) over 15",
        ms(median(cold.clone())),
        ms(*cold.iter().min().unwrap())
    );
    println!(
        "  texmf.cnf cascade and search paths alone (TEXMFDBS unset): median {}",
        ms(median(config_only))
    );
    println!(
        "  reading the bytes of texmf.cnf + ls-R files: median {}",
        ms(median(reads))
    );
    let entries: usize = kpse
        .database_files()
        .iter()
        .map(|f| {
            std::fs::read(f)
                .map(|b| b.iter().filter(|&&c| c == b'\n').count())
                .unwrap_or(0)
        })
        .sum();
    println!("  ls-R lines indexed: {entries}");
    println!("  first tfm lookup (reads texfonts.map): {}", ms(first_tfm));

    for (label, queries) in [
        (
            "recorded names (hits)",
            names
                .iter()
                .map(|n| (n.clone(), format_of(n)))
                .collect::<Vec<_>>(),
        ),
        (
            "misses (tex)",
            (0..names.len())
                .map(|i| (format!("fastex-missing-{i}.sty"), Format::Tex))
                .collect(),
        ),
        (
            "misses without suffix (tex)",
            (0..names.len())
                .map(|i| (format!("fastex-missing-{i}"), Format::Tex))
                .collect(),
        ),
    ] {
        let per = (0..20)
            .map(|_| {
                let t = Instant::now();
                for (name, format) in &queries {
                    std::hint::black_box(kpse.find(name, *format));
                }
                t.elapsed() / queries.len() as u32
            })
            .collect::<Vec<_>>();
        println!(
            "per lookup, {label}: min {:.1} µs, median {:.1} µs",
            per.iter().min().unwrap().as_secs_f64() * 1e6,
            median(per.clone()).as_secs_f64() * 1e6
        );
    }

    let threads = 8;
    let t = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let kpse = kpse.clone();
            let names = &names;
            scope.spawn(move || {
                for name in names {
                    std::hint::black_box(kpse.find(name, format_of(name)));
                }
            });
        }
    });
    println!(
        "throughput, {threads} threads sharing one Kpse: {:.0} lookups/s",
        (threads * names.len()) as f64 / t.elapsed().as_secs_f64()
    );

    let kpsewhich = |args: &[&str]| {
        let t = Instant::now();
        let status = Command::new("kpsewhich")
            .args(args)
            .current_dir(empty.path())
            .output()
            .expect("kpsewhich");
        std::hint::black_box(status);
        t.elapsed()
    };
    let single: Vec<Duration> = (0..15)
        .map(|_| kpsewhich(&["-progname=pdflatex", "article.cls"]))
        .collect();
    println!(
        "kpsewhich, one lookup per process: min {}, median {}",
        ms(*single.iter().min().unwrap()),
        ms(median(single.clone()))
    );
    let tfm: Vec<Duration> = (0..15)
        .map(|_| kpsewhich(&["-progname=pdflatex", "-format=tfm", "cmr10"]))
        .collect();
    println!(
        "kpsewhich -format=tfm cmr10: min {}, median {}",
        ms(*tfm.iter().min().unwrap()),
        ms(median(tfm.clone()))
    );
    let tex_names: Vec<&str> = names
        .iter()
        .filter(|n| format_of(n) == Format::Tex)
        .map(String::as_str)
        .collect();
    let mut args = vec!["-progname=pdflatex", "-format=tex"];
    args.extend(&tex_names);
    let batch = (0..5).map(|_| kpsewhich(&args)).min().unwrap();
    let marginal = batch.saturating_sub(*single.iter().min().unwrap()) / tex_names.len() as u32;
    println!(
        "kpsewhich, {} tex names in one process: {} total, {:.1} µs marginal per lookup",
        tex_names.len(),
        ms(batch),
        marginal.as_secs_f64() * 1e6
    );
}
