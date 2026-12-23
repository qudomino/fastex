//! Runs TeX Live's pdfTeX as a separate process: for `fastex render` and
//! `fastex compare`, and for the preview when it is asked for with `--engine texlive`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use fastex_lsp::Settings;
use fastex_lsp::format::Format;
use fastex_lsp::root::read_from_disk;

use crate::bibliography::{Maker, Traces, build_until_settled};
use crate::sourcemap::{SourceMap, normalize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Dvi,
    Pdf,
}

pub struct Engine {
    pub source: PathBuf,
    pub format: Format,
    pub out_dir: PathBuf,
    /// The directory TeX runs in, against which relative `\input` names resolve.
    pub working_dir: PathBuf,
    /// The editor's unsaved buffers, searched before every other directory.
    pub shadow: Option<PathBuf>,
    /// Where the project's own runs of TeX write their files, searched after `shadow`.
    pub project_output: Option<PathBuf>,
}

pub struct RunResult {
    pub output: Option<PathBuf>,
    pub log_tail: String,
    pub log: String,
    pub errors: Vec<String>,
    pub elapsed: Duration,
    pub success: bool,
    /// Read from SyncTeX, with files named as the editor knows them.
    pub source_map: Option<SourceMap>,
}

impl Engine {
    pub fn new(source: &Path, format: Option<Format>, out_dir: PathBuf) -> Result<Engine> {
        let source = source.canonicalize().with_context(|| format!("cannot find {}", source.display()))?;
        let settings = Settings::of_project(&source)?;
        let format = match format.or(settings.format) {
            Some(format) => format,
            None => detect_format(&source)?,
        };
        std::fs::create_dir_all(&out_dir)
            .with_context(|| format!("cannot create output directory {}", out_dir.display()))?;
        let working_dir = source.parent().unwrap_or(Path::new(".")).to_path_buf();
        let project_output = settings.output_directory.map(|directory| working_dir.join(directory));
        Ok(Engine { source, format, out_dir, working_dir, shadow: None, project_output })
    }

    pub fn jobname(&self) -> String {
        self.source.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn run(&self, output: Output) -> Result<RunResult> {
        let run = self.run_cancellable(output, &|| false)?;
        Ok(run.expect("a run that is never cancelled completes"))
    }

    /// Runs TeX, and BibTeX or biber as the document asks, until the files TeX writes
    /// stay the same.
    pub fn run_until_settled(&self, output: Output, maker: &mut Maker) -> Result<RunResult> {
        let directory = self.out_dir.to_string_lossy();
        build_until_settled(maker, &self.source, Some(&directory), |bibliographies| {
            for (name, bytes) in bibliographies {
                std::fs::write(self.out_dir.join(&name), bytes).with_context(|| format!("cannot write {name}"))?;
            }
            let before = self.auxiliary_files();
            let run = self.run(output)?;
            let after = self.auxiliary_files();
            let bibliography = |name: &str| {
                let name = format!("{}.bbl", name.strip_suffix(".aux").or_else(|| name.strip_suffix(".bcf"))?);
                let dirs = [Some(&self.out_dir), self.project_output.as_ref(), Some(&self.working_dir)];
                let bytes = dirs.into_iter().flatten().find_map(|dir| std::fs::read(dir.join(&name)).ok())?;
                Some((name, bytes.into()))
            };
            let traces = Traces {
                read: after.keys().filter_map(|name| bibliography(name)).collect(),
                settled: after == before,
                written: after.into_iter().filter(|(name, _)| Traces::concerns(name)).collect(),
            };
            Ok((run, Some(traces)))
        })
    }

    /// What TeX wrote for its next run, by name.
    fn auxiliary_files(&self) -> BTreeMap<String, Arc<[u8]>> {
        let mut files = BTreeMap::new();
        let mut directories = vec![self.out_dir.clone()];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(&directory).into_iter().flatten().flatten() {
                let path = entry.path();
                let extension = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                if path.is_dir() {
                    directories.push(path);
                } else if !["log", "pdf", "dvi", "synctex", "bbl"].contains(&extension.as_str())
                    && let Ok(name) = path.strip_prefix(&self.out_dir)
                    && let Ok(bytes) = std::fs::read(&path)
                {
                    files.insert(name.to_string_lossy().into_owned(), bytes.into());
                }
            }
        }
        files
    }

    /// Runs TeX, polling `cancelled` while it works and killing it once that returns
    /// true; a cancelled run yields `None`.
    pub fn run_cancellable(&self, output: Output, cancelled: &dyn Fn() -> bool) -> Result<Option<RunResult>> {
        let program = self.format.progname();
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
            .arg("-synctex=-1")
            .arg(format!("-output-directory={}", self.out_dir.display()))
            .arg(&self.source)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let first: Vec<&PathBuf> = self.shadow.iter().chain(&self.project_output).collect();
        if !first.is_empty() {
            command.env("TEXINPUTS", texinputs_with_first(&first));
        }
        let child = command.spawn().with_context(|| format!("cannot run {program}; is TeX Live on PATH?"))?;
        let Some(status) = wait_for(child, program, cancelled)? else { return Ok(None) };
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
        if !status.success() && !fresh && errors.is_empty() {
            bail!("{program} failed without producing {}:\n{log_tail}", produced.display());
        }
        let source_map = fresh.then(|| self.source_map(&synctex)).flatten();
        Ok(Some(RunResult {
            source_map,
            output: fresh.then_some(produced),
            log_tail,
            log,
            errors,
            elapsed,
            success: status.success(),
        }))
    }

    fn source_map(&self, synctex: &Path) -> Option<SourceMap> {
        let shadow = self.shadow.as_deref().map(normalize);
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
}

/// Waits until `child` ends, or kills it once `cancelled` returns true and yields `None`.
pub fn wait_for(mut child: Child, program: &str, cancelled: &dyn Fn() -> bool) -> Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait().with_context(|| format!("cannot wait for {program}"))? {
            return Ok(Some(status));
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The format of the saved document `source`, when no setting chooses it.
pub fn detect_format(source: &Path) -> Result<Format> {
    let text = read_from_disk(source).with_context(|| format!("cannot read {}", source.display()))?;
    Ok(Format::detect(source, &text, &read_from_disk))
}

/// The value of `TEXINPUTS` that makes TeX search `first` before the directories it
/// searches otherwise.
pub fn texinputs_with_first(first: &[&PathBuf]) -> OsString {
    let mut value = OsString::new();
    for dir in first {
        value.push(dir);
        value.push(":");
    }
    if let Some(existing) = std::env::var_os("TEXINPUTS") {
        value.push(existing);
    }
    value
}
