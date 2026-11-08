//! Runs stock TeX Live as a stand-in for our own engine.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::sourcemap::{SourceMap, normalize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, clap::ValueEnum)]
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
    Ok(detect_format_in(&String::from_utf8_lossy(&text)))
}

/// LaTeX if `text` declares a document class outside a comment, plain TeX otherwise.
pub fn detect_format_in(text: &str) -> Format {
    let is_latex = text.lines().any(|line| {
        let code = line.split('%').next().unwrap_or("");
        code.contains("\\documentclass") || code.contains("\\documentstyle")
    });
    if is_latex {
        Format::Latex
    } else {
        Format::Plain
    }
}

pub struct Engine {
    pub source: PathBuf,
    pub format: Format,
    pub out_dir: PathBuf,
    /// The directory TeX runs in, against which relative `\input` names resolve.
    pub working_dir: PathBuf,
    /// A directory searched before every other `TEXINPUTS` entry.
    pub search_first: Option<PathBuf>,
}

pub struct RunResult {
    pub output: Option<PathBuf>,
    pub log_tail: String,
    pub log: String,
    pub errors: Vec<String>,
    pub inputs: BTreeSet<PathBuf>,
    pub elapsed: Duration,
    pub success: bool,
    /// Read from SyncTeX, with files named as the editor knows them.
    pub source_map: Option<SourceMap>,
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
        let working_dir = source.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok(Engine {
            source,
            format,
            out_dir,
            working_dir,
            search_first: None,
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
        let run = self.run_cancellable(output, &|| false)?;
        Ok(run.expect("a run that is never cancelled completes"))
    }

    /// Runs TeX, polling `cancelled` while it works and killing it once that returns
    /// true; a cancelled run yields `None`.
    pub fn run_cancellable(
        &self,
        output: Output,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<RunResult>> {
        let program = match self.format {
            Format::Latex => "pdflatex",
            Format::Plain => "pdftex",
        };
        let format_flag = match output {
            Output::Dvi => "-output-format=dvi",
            Output::Pdf => "-output-format=pdf",
        };
        let jobname = self.jobname();
        let extension = match output {
            Output::Dvi => "dvi",
            Output::Pdf => "pdf",
        };
        let produced = self.out_dir.join(format!("{jobname}.{extension}"));
        let _ = std::fs::remove_file(&produced);
        let synctex = self.out_dir.join(format!("{jobname}.synctex"));
        let _ = std::fs::remove_file(&synctex);
        let started = Instant::now();
        let mut command = Command::new(program);
        command
            .current_dir(&self.working_dir)
            .arg(format_flag)
            .arg("-interaction=nonstopmode")
            .arg("-file-line-error")
            .arg("-recorder")
            .arg("-synctex=-1")
            .arg(format!("-output-directory={}", self.out_dir.display()))
            .arg(&self.source)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(first) = &self.search_first {
            command.env("TEXINPUTS", texinputs_with_first(first));
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("cannot run {program}; is TeX Live on PATH?"))?;
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .with_context(|| format!("cannot wait for {program}"))?
            {
                break status;
            }
            if cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let elapsed = started.elapsed();
        let log = std::fs::read(self.out_dir.join(format!("{jobname}.log"))).unwrap_or_default();
        let log = String::from_utf8_lossy(&log).into_owned();
        let errors: Vec<String> = log
            .lines()
            .filter(|l| l.starts_with('!') || l.contains(".tex:") && l.contains(": "))
            .take(20)
            .map(str::to_string)
            .collect();
        let log_tail = crate::server::tail(&log, 15);
        let fresh = produced.exists();
        let inputs = self.recorded_inputs(&jobname);
        if !status.success() && !fresh && errors.is_empty() {
            bail!(
                "{program} failed without producing {}:\n{log_tail}",
                produced.display()
            );
        }
        let source_map = fresh.then(|| self.source_map(&synctex)).flatten();
        Ok(Some(RunResult {
            source_map,
            output: fresh.then_some(produced),
            log_tail,
            log,
            errors,
            inputs,
            elapsed,
            success: status.success(),
        }))
    }

    fn source_map(&self, synctex: &Path) -> Option<SourceMap> {
        let shadow = self.search_first.as_deref().map(normalize);
        let working_dir = normalize(&self.working_dir);
        let rename = |path: PathBuf| match shadow.as_deref().and_then(|s| path.strip_prefix(s).ok()) {
            Some(relative) => normalize(&working_dir.join(relative)),
            None => path,
        };
        match crate::synctex::read(synctex, &self.working_dir, rename) {
            Ok(map) => Some(map),
            Err(error) => {
                eprintln!("fastex: no source map for this build: {error:#}");
                None
            }
        }
    }

    fn recorded_inputs(&self, jobname: &str) -> BTreeSet<PathBuf> {
        let text = std::fs::read_to_string(self.out_dir.join(format!("{jobname}.fls")))
            .unwrap_or_default();
        let mut pwd = self.working_dir.clone();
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

fn texinputs_with_first(first: &Path) -> OsString {
    let mut value = first.as_os_str().to_os_string();
    value.push(":");
    if let Some(existing) = std::env::var_os("TEXINPUTS") {
        value.push(existing);
    }
    value
}
