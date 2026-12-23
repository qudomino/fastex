//! A PDF when one is asked for. Until fastex writes PDFs itself, TeX Live's pdfTeX makes
//! it, starting from the auxiliary files fastex's engine wrote in its last build and the
//! bibliographies made for it, so that one run is normally enough.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use fastex_lsp::analysis::BibliographyMessage;
use fastex_lsp::format::Format;
use fastex_lsp::root::{normalise, read_from_disk, root_of};
use fastex_lsp::{Pdf, PdfMaker, Settings};

use crate::bibliography::{Bibliographies, Built, MadeFrom, Maker, NamedFile, Shared, Traces};
use crate::fastex::WrittenFiles;
use crate::texlive::{texinputs_with_first, wait_for};

const MAX_RUNS: usize = 5;
const MAX_ERRORS: usize = 10;
/// Longer than any message that matters here: TeX breaks the lines of its log at this width.
const LOG_WIDTH: &str = "10000";
const EMERGENCY_STOP: &str = "Emergency stop.";

/// Makes the PDFs the editor asks for.
pub struct TexLivePdf {
    /// Gives the files fastex's engine wrote, when it builds the preview.
    pub written: Option<WrittenFiles>,
    pub bibliographies: Shared,
}

impl PdfMaker for TexLivePdf {
    fn make(&self, main: &Path, settings: &Settings, cancelled: &dyn Fn() -> bool) -> Result<Pdf> {
        let written = self.written.as_ref().map(|files| files.of(main, cancelled)).unwrap_or_default();
        let bibliographies = self.bibliographies.lock().unwrap_or_else(|e| e.into_inner()).get(main).cloned();
        make(main, settings, &written, bibliographies.unwrap_or_default(), cancelled)
    }
}

/// Makes the PDF of the document `file` belongs to, for the command line. `explicit`
/// settings take precedence over the project's.
pub fn make_from_command_line(file: &Path, explicit: Settings) -> Result<Pdf> {
    let file = normalise(file);
    let text = read_from_disk(&file).with_context(|| format!("cannot read {}", file.display()))?;
    let settings_for = |file: &Path| Settings::of_project(file).map(|project| explicit.clone().or(project));
    let main = match settings_for(&file)?.main {
        Some(main) => normalise(&main),
        None => root_of(&file, &text, None, &read_from_disk).unwrap_or(file),
    };
    make(&main, &settings_for(&main)?, &[], Vec::new(), &|| false)
}

/// Runs pdfTeX on the saved root document `main` until the files it writes stay the same,
/// starting from `written` and `made`, and puts the PDF and its SyncTeX file into the
/// project. The bibliographies are made again if the saved files differ from what `made`
/// was made from.
fn make(
    main: &Path,
    settings: &Settings,
    written: &[(String, Vec<u8>)],
    made: Vec<MadeFrom>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Pdf> {
    let text = read_from_disk(main).with_context(|| format!("cannot read {}", main.display()))?;
    let dir = main.parent().unwrap_or(Path::new("/"));
    let project_output = settings.output_directory.as_ref().map(|directory| normalise(&dir.join(directory)));
    let scratch = tempfile::Builder::new().prefix("fastex-pdf-").tempdir().context("cannot create a directory")?;
    let job = Job {
        main,
        dir,
        format: settings.format.unwrap_or_else(|| Format::detect(main, &text, &read_from_disk)),
        jobname: main.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        out: &scratch.path().join("out"),
        destination: project_output.as_deref().unwrap_or(dir),
        project_output: project_output.as_ref(),
    };
    std::fs::create_dir(job.out).with_context(|| format!("cannot create {}", job.out.display()))?;
    job.start_from(written)?;
    let mut maker = Maker::new(scratch.path().join("bibliography"));
    let mut bibliographies = Bibliographies::default();
    job.add_bibliography(made, &mut maker)?;
    let mut before = job.auxiliary_files()?;
    let mut runs = 0;
    loop {
        let run = job.run(cancelled)?;
        if let Some(directory) = job.missing_directory(&run.log) {
            std::fs::create_dir_all(&directory).with_context(|| format!("cannot create {}", directory.display()))?;
            before = job.auxiliary_files()?;
            continue;
        }
        runs += 1;
        let mut errors = job.errors_in(&run.log);
        if !run.made_pdf {
            let found = if errors.is_empty() { crate::server::tail(&run.log, 15) } else { errors.join("\n") };
            bail!("TeX made no PDF of {}:\n{found}", main.display());
        }
        job.make_bibliographies(settings, &mut maker, &mut bibliographies, cancelled)?;
        errors.extend(bibliographies.messages().iter().filter(|m| m.error).map(as_error));
        errors.truncate(MAX_ERRORS);
        let after = job.auxiliary_files()?;
        let changed = changed_names(&before, &after);
        if changed.is_empty() || runs == MAX_RUNS {
            if !changed.is_empty() {
                let names = changed.iter().map(|name| name.display().to_string()).collect::<Vec<_>>().join(", ");
                errors.insert(0, format!("the document does not settle: run {runs} of TeX still changed {names}"));
            }
            return Ok(Pdf { path: job.install()?, runs, errors });
        }
        before = after;
    }
}

type Files = BTreeMap<PathBuf, Vec<u8>>;

fn changed_names<'a>(before: &'a Files, after: &'a Files) -> BTreeSet<&'a Path> {
    let names = before.keys().chain(after.keys());
    names.filter(|name| before.get(*name) != after.get(*name)).map(PathBuf::as_path).collect()
}

struct Job<'a> {
    main: &'a Path,
    dir: &'a Path,
    format: Format,
    jobname: String,
    /// The private directory pdfTeX writes to.
    out: &'a Path,
    destination: &'a Path,
    project_output: Option<&'a PathBuf>,
}

struct Run {
    log: String,
    made_pdf: bool,
}

impl Job<'_> {
    fn output(&self, extension: &str) -> PathBuf {
        self.out.join(format!("{}.{extension}", self.jobname))
    }

    fn start_from(&self, written: &[(String, Vec<u8>)]) -> Result<()> {
        for (name, data) in written {
            let Some(path) = self.in_output(name) else { continue };
            let write = || {
                std::fs::create_dir_all(path.parent().unwrap_or(self.out))?;
                std::fs::write(&path, data)
            };
            write().with_context(|| format!("cannot write {}", path.display()))?;
        }
        Ok(())
    }

    /// Where pdfTeX writes the file it calls `name`, if that is below its output directory.
    fn in_output(&self, name: &str) -> Option<PathBuf> {
        let name = Path::new(name);
        let below = name.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        below.then(|| self.out.join(name))
    }

    /// Gives the first run the bibliography: the one made for the preview, or else the
    /// one in the project's output directory.
    fn add_bibliography(&self, made: Vec<MadeFrom>, maker: &mut Maker) -> Result<()> {
        for (inputs, bbl) in made {
            self.start_from(&[(format!("{}.bbl", inputs.name), bbl.to_vec())])?;
            maker.remember(inputs);
        }
        let bibliography = self.output("bbl");
        let made_elsewhere = self.destination.join(format!("{}.bbl", self.jobname));
        if !bibliography.exists() && made_elsewhere.is_file() {
            std::fs::copy(&made_elsewhere, &bibliography)
                .with_context(|| format!("cannot copy {}", made_elsewhere.display()))?;
        }
        Ok(())
    }

    /// Makes the bibliographies the last run asks for from the files on disk, for the
    /// next run.
    fn make_bibliographies(
        &self,
        settings: &Settings,
        maker: &mut Maker,
        bibliographies: &mut Bibliographies,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let files = |concerned: &dyn Fn(&str) -> bool| -> Result<Vec<NamedFile>> {
            let named = self.auxiliary_files()?.into_iter().map(|(name, data)| (name.display().to_string(), data));
            Ok(named.filter(|(name, _)| concerned(name)).map(|(name, data)| (name, data.into())).collect())
        };
        let written = files(&Traces::concerns)?;
        let read = files(&|name| name.ends_with(".bbl"))?;
        bibliographies.built(0, Some(&Traces { written: Vec::new(), read, settled: true }));
        let built = Built {
            main: self.main.to_path_buf(),
            output_directory: settings.output_directory.clone(),
            buffers: BTreeMap::new(),
            written,
        };
        for finished in maker.make(&built, cancelled) {
            bibliographies.finish(finished);
        }
        if cancelled() {
            bail!("making the PDF was stopped");
        }
        let made = bibliographies.files().into_iter().map(|(name, bbl)| (name, bbl.to_vec()));
        self.start_from(&made.collect::<Vec<_>>())
    }

    /// Every file in the output directory that a later run may read.
    fn auxiliary_files(&self) -> Result<Files> {
        let results = ["log", "pdf", "synctex.gz"].map(|extension| self.output(extension));
        let mut files = Files::new();
        let mut directories = vec![self.out.to_path_buf()];
        while let Some(directory) = directories.pop() {
            let entries =
                std::fs::read_dir(&directory).with_context(|| format!("cannot list {}", directory.display()))?;
            for entry in entries {
                let path = entry?.path();
                if path.is_dir() {
                    directories.push(path);
                } else if !results.contains(&path) {
                    let data = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
                    files.insert(path.strip_prefix(self.out).unwrap_or(&path).to_path_buf(), data);
                }
            }
        }
        Ok(files)
    }

    fn run(&self, cancelled: &dyn Fn() -> bool) -> Result<Run> {
        let program = self.format.progname();
        let pdf = self.output("pdf");
        let _ = std::fs::remove_file(&pdf);
        let _ = std::fs::remove_file(self.output("log"));
        let mut command = Command::new(program);
        command
            .current_dir(self.dir)
            .args(["-output-format=pdf", "-interaction=nonstopmode", "-file-line-error", "-synctex=1"])
            .arg(format!("-output-directory={}", self.out.display()))
            .arg(self.main.file_name().unwrap_or_default())
            .env("max_print_line", LOG_WIDTH)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(directory) = self.project_output {
            command.env("TEXINPUTS", texinputs_with_first(&[directory]));
        }
        let child = command.spawn().with_context(|| format!("cannot run {program}; is TeX Live on PATH?"))?;
        if wait_for(child, program, cancelled)?.is_none() {
            bail!("making the PDF was stopped");
        }
        let log = std::fs::read(self.output("log")).unwrap_or_default();
        Ok(Run { log: String::from_utf8_lossy(&log).into_owned(), made_pdf: pdf.is_file() })
    }

    /// The directory for want of which pdfTeX, which creates none, ended the run.
    fn missing_directory(&self, log: &str) -> Option<PathBuf> {
        let name = log.lines().find_map(|line| line.split_once("I can't write on file `")?.1.strip_suffix("'."))?;
        let path = self.in_output(&name.replace('"', ""))?;
        path.parent().filter(|directory| !directory.exists()).map(Path::to_path_buf)
    }

    fn errors_in(&self, log: &str) -> Vec<String> {
        errors_in(log, &|file| {
            let file = self.dir.join(file);
            file.is_file().then(|| normalise(&file))
        })
    }

    /// Puts the PDF and its SyncTeX file where the project keeps them.
    fn install(&self) -> Result<PathBuf> {
        std::fs::create_dir_all(self.destination)
            .with_context(|| format!("cannot create {}", self.destination.display()))?;
        let synctex = self.output("synctex.gz");
        if synctex.is_file() {
            self.replace(&synctex)?;
        }
        self.replace(&self.output("pdf"))
    }

    fn replace(&self, made: &Path) -> Result<PathBuf> {
        let name = made.file_name().unwrap_or_default();
        let target = self.destination.join(name);
        let partial = self.destination.join(format!(".{}.{}", name.to_string_lossy(), std::process::id()));
        let replaced = std::fs::copy(made, &partial).and_then(|_| std::fs::rename(&partial, &target));
        if replaced.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        replaced.with_context(|| format!("cannot write {}", target.display()))?;
        Ok(target)
    }
}

/// An error of BibTeX's or biber's as TeX's are given.
fn as_error(message: &BibliographyMessage) -> String {
    match (&message.file, message.line) {
        (Some(file), Some(line)) => format!("{}:{line}: {}", file.display(), message.text),
        _ => message.text.clone(),
    }
}

/// The first errors in `log`, each once, with their files named as `find` does; it knows
/// only files that exist. An emergency stop is what an earlier error led to, if there is
/// one, and has a place even when that error has none; otherwise the log explains it on a
/// line of its own.
fn errors_in(log: &str, find: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<String> {
    struct Error {
        place: String,
        message: String,
    }
    let mut errors: Vec<Error> = Vec::new();
    for line in log.lines() {
        let (place, message) = if let Some(message) = line.strip_prefix("! ") {
            (String::new(), message.trim())
        } else if let Some((file, number, message)) = located(line) {
            let Some(file) = find(file) else { continue };
            (format!("{}:{number}: ", file.display()), message)
        } else {
            let reason = line.strip_prefix("*** (").and_then(|rest| rest.strip_suffix(')'));
            if let (Some(reason), Some(stop)) = (reason, errors.last_mut().filter(|e| e.message == EMERGENCY_STOP)) {
                stop.message = reason.to_string();
            }
            continue;
        };
        if message.starts_with("==>") {
            continue;
        }
        if message == EMERGENCY_STOP
            && let Some(cause) = errors.last_mut()
        {
            if cause.place.is_empty() {
                cause.place = place;
            }
            continue;
        }
        if errors.iter().any(|e| e.place == place && e.message == message) {
            continue;
        }
        errors.push(Error { place, message: message.to_string() });
    }
    errors.into_iter().take(MAX_ERRORS).map(|e| e.place + &e.message).collect()
}

/// Splits an error as `-file-line-error` prints it into its file, line number and message.
fn located(line: &str) -> Option<(&str, &str, &str)> {
    line.match_indices(':').find_map(|(colon, _)| {
        let (number, message) = line[colon + 1..].split_once(": ")?;
        let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
        (colon > 0 && is_number).then(|| (&line[..colon], number, message.trim()))
    })
}

#[cfg(test)]
mod tests {
    use super::{errors_in, located};

    fn errors(log: &str) -> Vec<String> {
        errors_in(log, &|file| file.ends_with(".tex").then(|| file.into()))
    }

    #[test]
    fn an_emergency_stop_gives_its_place_to_the_error_that_led_to_it() {
        let log = "! LaTeX Error: File `x.sty' not found.\n\nEnter file name: \nmain.tex:3: Emergency stop.\n<read *> \n\
                   l.3 \\begin\n*** (cannot \\read from terminal in nonstop modes)\n\
                   main.tex:3:  ==> Fatal error occurred, no output PDF file produced!\n";
        assert_eq!(errors(log), ["main.tex:3: LaTeX Error: File `x.sty' not found."]);
        let log = "! Emergency stop.\n<*> main.tex\n            \n*** (job aborted, no legal \\end found)\n";
        assert_eq!(errors(log), ["job aborted, no legal \\end found"]);
    }

    #[test]
    fn errors_are_listed_once_and_other_lines_of_the_log_are_not() {
        let log = "a.tex:1: Undefined control sequence.\nPackage: x 2024/06/29 at 10:30\nclock:12: text\n\
                   a.tex:1: Undefined control sequence.\na.tex:2: Undefined control sequence.\n";
        assert_eq!(errors(log), ["a.tex:1: Undefined control sequence.", "a.tex:2: Undefined control sequence."]);
    }

    #[test]
    fn an_error_is_split_at_its_line_number() {
        let error = "./a: b/main.tex:12: LaTeX Error: File `x.sty' not found.";
        assert_eq!(located(error), Some(("./a: b/main.tex", "12", "LaTeX Error: File `x.sty' not found.")));
        assert_eq!(located("Package: article 2024/06/29 at 10:30"), None);
        assert_eq!(located(":3: text"), None);
    }
}
