//! Runs stock TeX Live as a stand-in for our own engine.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Latex,
    Plain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Dvi,
    Pdf,
}

pub fn detect_format(source: &Path) -> Result<Format> {
    let text =
        std::fs::read(source).with_context(|| format!("cannot read {}", source.display()))?;
    let text = String::from_utf8_lossy(&text);
    let is_latex = text.lines().any(|line| {
        let code = line.split('%').next().unwrap_or("");
        code.contains("\\documentclass") || code.contains("\\documentstyle")
    });
    Ok(if is_latex {
        Format::Latex
    } else {
        Format::Plain
    })
}

pub struct Engine {
    pub source: PathBuf,
    pub format: Format,
    pub out_dir: PathBuf,
}

pub struct RunResult {
    pub output: Option<PathBuf>,
    pub log_tail: String,
    pub errors: Vec<String>,
    pub inputs: BTreeSet<PathBuf>,
    pub elapsed: Duration,
    pub success: bool,
}

impl Engine {
    pub fn new(source: &Path, format: Option<Format>, out_dir: PathBuf) -> Result<Engine> {
        let source = source
            .canonicalize()
            .with_context(|| format!("cannot find {}", source.display()))?;
        let format = match format {
            Some(f) => f,
            None => detect_format(&source)?,
        };
        std::fs::create_dir_all(&out_dir)
            .with_context(|| format!("cannot create output directory {}", out_dir.display()))?;
        Ok(Engine {
            source,
            format,
            out_dir,
        })
    }

    pub fn jobname(&self) -> String {
        self.source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub fn run(&self, output: Output) -> Result<RunResult> {
        let program = match self.format {
            Format::Latex => "pdflatex",
            Format::Plain => "pdftex",
        };
        let format_flag = match output {
            Output::Dvi => "-output-format=dvi",
            Output::Pdf => "-output-format=pdf",
        };
        let dir = self.source.parent().unwrap_or(Path::new("."));
        let started = Instant::now();
        let status = Command::new(program)
            .current_dir(dir)
            .arg(format_flag)
            .arg("-interaction=nonstopmode")
            .arg("-file-line-error")
            .arg("-recorder")
            .arg(format!("-output-directory={}", self.out_dir.display()))
            .arg(&self.source)
            .stdin(std::process::Stdio::null())
            .output()
            .with_context(|| format!("cannot run {program}; is TeX Live on PATH?"))?;
        let elapsed = started.elapsed();
        let jobname = self.jobname();
        let extension = match output {
            Output::Dvi => "dvi",
            Output::Pdf => "pdf",
        };
        let produced = self.out_dir.join(format!("{jobname}.{extension}"));
        let log = std::fs::read(self.out_dir.join(format!("{jobname}.log"))).unwrap_or_default();
        let log = String::from_utf8_lossy(&log).into_owned();
        let errors: Vec<String> = log
            .lines()
            .filter(|l| l.starts_with('!') || l.contains(".tex:") && l.contains(": "))
            .take(20)
            .map(str::to_string)
            .collect();
        let tail: Vec<&str> = log.lines().rev().take(15).collect();
        let log_tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
        let fresh = std::fs::metadata(&produced)
            .and_then(|m| m.modified())
            .map(|t| {
                t.elapsed()
                    .map_or(true, |age| age <= elapsed + Duration::from_secs(1))
            })
            .unwrap_or(false);
        let inputs = self.recorded_inputs(&jobname);
        if !status.status.success() && !fresh && errors.is_empty() {
            bail!(
                "{program} failed without producing {}:\n{log_tail}",
                produced.display()
            );
        }
        Ok(RunResult {
            output: fresh.then_some(produced),
            log_tail,
            errors,
            inputs,
            elapsed,
            success: status.status.success(),
        })
    }

    fn recorded_inputs(&self, jobname: &str) -> BTreeSet<PathBuf> {
        let text = std::fs::read_to_string(self.out_dir.join(format!("{jobname}.fls")))
            .unwrap_or_default();
        let mut pwd = self
            .source
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut inputs = BTreeSet::new();
        for line in text.lines() {
            if let Some(dir) = line.strip_prefix("PWD ") {
                pwd = PathBuf::from(dir);
            } else if let Some(file) = line.strip_prefix("INPUT ") {
                let path = pwd.join(file);
                if !path.starts_with(&self.out_dir) {
                    inputs.insert(path.canonicalize().unwrap_or(path));
                }
            }
        }
        inputs
    }
}
