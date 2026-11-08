//! File lookup through `kpsewhich`, batched so a document costs a handful of
//! subprocesses rather than one per file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Default)]
pub struct Kpse {
    found: HashMap<String, Option<PathBuf>>,
    pub lookups: usize,
    pub invocations: usize,
}

impl Kpse {
    pub fn new() -> Kpse {
        Kpse::default()
    }

    /// Resolves every name not yet cached with a single `kpsewhich` call.
    pub fn prefetch<S: AsRef<str>>(&mut self, names: &[S]) {
        let mut missing: Vec<&str> = names
            .iter()
            .map(|n| n.as_ref())
            .filter(|n| !n.is_empty() && !self.found.contains_key(*n))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        if missing.is_empty() {
            return;
        }
        self.invocations += 1;
        self.lookups += missing.len();
        let mut by_basename: HashMap<String, PathBuf> = HashMap::new();
        match Command::new("kpsewhich").args(&missing).output() {
            Ok(output) => {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let path = PathBuf::from(line);
                    if let Some(base) = path.file_name().and_then(|b| b.to_str()) {
                        by_basename.entry(base.to_string()).or_insert(path);
                    }
                }
            }
            Err(error) => {
                eprintln!("fastex: cannot run kpsewhich ({error}); is TeX Live on PATH?");
            }
        }
        for name in missing {
            let base = Path::new(name)
                .file_name()
                .and_then(|b| b.to_str())
                .unwrap_or(name)
                .to_string();
            let path = by_basename.get(&base).cloned();
            self.found.insert(name.to_string(), path);
        }
    }

    pub fn find(&mut self, name: &str) -> Option<PathBuf> {
        if !self.found.contains_key(name) {
            self.prefetch(&[name]);
        }
        self.found.get(name).cloned().flatten()
    }
}
