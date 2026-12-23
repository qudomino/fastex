//! Times BibTeX in process: `xampl.bib` and the largest database of the TeX
//! Live tree, or the ones given as arguments, each with `plain.bst` and all
//! entries cited.

use fastex_bib::bibtex::{self, FileKind, Options};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const AUX: &[u8] = b"\\citation{*}\n\\bibdata{database}\n\\bibstyle{plain}\n";
const TIME_PER_DATABASE: Duration = Duration::from_secs(2);
const MINIMUM_RUNS: usize = 5;

fn kpsewhich(argument: &str) -> Option<PathBuf> {
    let out = Command::new("kpsewhich").args(["-progname=bibtex", argument]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

fn largest_database(directory: &Path) -> Option<(u64, PathBuf)> {
    let entries = std::fs::read_dir(directory).ok()?;
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.is_dir() {
                return largest_database(&path);
            }
            path.extension().is_some_and(|x| x == "bib").then(|| Some((e.metadata().ok()?.len(), path)))?
        })
        .max()
}

fn main() {
    let Some(style) = kpsewhich("plain.bst").and_then(|p| std::fs::read(p).ok()) else {
        eprintln!("skipped, because plain.bst cannot be found");
        return;
    };
    let mut databases: Vec<PathBuf> =
        std::env::args().skip(1).filter(|a| !a.starts_with('-')).map(PathBuf::from).collect();
    if databases.is_empty() {
        databases.extend(kpsewhich("xampl.bib"));
        let tree = kpsewhich("-var-value=TEXMFDIST");
        databases.extend(tree.and_then(|t| largest_database(&t)).map(|(_, path)| path));
    }
    for path in databases {
        let database = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let files = |_: &[u8], kind: FileKind| {
            Some(Cow::Borrowed(match kind {
                FileKind::Auxiliary => AUX,
                FileKind::Style => &style[..],
                FileKind::Database => &database[..],
            }))
        };
        let run = || {
            let start = Instant::now();
            let output = bibtex::run("job", &files, &Options::default(), &|| false).expect("the .aux file exists");
            (start.elapsed(), output)
        };
        let started = Instant::now();
        let (first, output) = run();
        let mut times = vec![first];
        while started.elapsed() < TIME_PER_DATABASE || times.len() < MINIMUM_RUNS {
            times.push(run().0);
        }
        times.sort();
        println!(
            "{}: {} bytes, {} bytes of .bbl, {:?}; {} runs, first {first:?}, fastest {:?}, median {:?}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            database.len(),
            output.bbl.len(),
            output.history,
            times.len(),
            times[0],
            times[times.len() / 2],
        );
    }
}
