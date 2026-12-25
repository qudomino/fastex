//! Bibliographies made while the user types. The `.aux` and `.bcf` files a build
//! wrote say what is wanted: `\bibdata`, `\bibstyle` and `\citation` lines call for
//! BibTeX, a `.bcf` file for biber. When those or the files they name have changed,
//! the bibliography is made again, and the document is built with it
//! (see [`crate::settling`]). The `.bbl` files are kept in memory only.

pub mod background;
mod biber;
mod bibtex;
mod inputs;
pub use inputs::asked_in;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use fastex_lsp::analysis::{Bibliography, BibliographyMessage, BibliographyProgram};

use fastex_bib::bibtex::History;
use inputs::{Inputs, Sources};

use crate::settling::Settling;

/// A file by the name the document knows it under.
pub type NamedFile = (String, Arc<[u8]>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Bibtex,
    Biber,
}

impl std::fmt::Display for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Program::Bibtex => "BibTeX",
            Program::Biber => "biber",
        })
    }
}

/// What a build leaves for the bibliography and for the next build.
#[derive(Clone, Debug, Default)]
pub struct Traces {
    /// The files the build wrote that a bibliography can depend on.
    pub written: Vec<NamedFile>,
    /// The `.bbl` files it read.
    pub read: Vec<NamedFile>,
    /// The next build would read the same files, so that it would change nothing.
    pub settled: bool,
}

impl Traces {
    /// Whether a bibliography can depend on a file of this name that a build wrote.
    pub fn concerns(name: &str) -> bool {
        [".aux", ".bcf", ".bib"].iter().any(|extension| name.ends_with(extension))
    }
}

/// A finished build, as BibTeX and biber are to see it.
#[derive(Clone, Debug)]
pub struct Built {
    /// The root document.
    pub main: PathBuf,
    pub output_directory: Option<String>,
    pub buffers: BTreeMap<PathBuf, Arc<str>>,
    pub written: Vec<NamedFile>,
}

impl Built {
    fn dir(&self) -> &Path {
        self.main.parent().unwrap_or(Path::new("."))
    }
}

/// What a run of BibTeX or biber produced.
pub struct Output {
    pub bbl: Vec<u8>,
    pub blg: Vec<u8>,
    pub history: History,
    pub messages: Vec<BibliographyMessage>,
}

/// The end of a run that was not cancelled.
pub struct Finished {
    pub inputs: Arc<Inputs>,
    pub elapsed: Duration,
    /// What was made, or why the program could not be run.
    pub result: Result<Output, String>,
}

impl Finished {
    /// One line on how the run went, and whether it went well.
    pub fn summary(&self) -> (bool, String) {
        let (program, main) = (self.inputs.program, self.inputs.main.display());
        let elapsed = self.elapsed.as_secs_f64() * 1e3;
        match &self.result {
            Err(error) => (false, format!("fastex: {error}")),
            Ok(output) if output.history >= History::Errors => {
                let error = output.messages.iter().find(|m| m.error).map_or("no message", |m| &m.text);
                (false, format!("fastex: {program} failed on {main} after {elapsed:.1} ms: {error}"))
            }
            Ok(_) => (true, format!("fastex: {program} made the bibliography of {main} in {elapsed:.1} ms")),
        }
    }
}

/// Runs BibTeX and biber on what builds left, each only when its inputs have changed.
pub struct Maker {
    sources: Sources,
    /// The directory biber works in.
    scratch: PathBuf,
    made: HashMap<(PathBuf, String), Arc<Inputs>>,
}

impl Maker {
    /// Biber works in `scratch`, a directory of its own.
    pub fn new(scratch: PathBuf) -> Maker {
        let scratch = std::path::absolute(&scratch).unwrap_or(scratch);
        Maker { sources: Sources::default(), scratch, made: HashMap::new() }
    }

    fn next_out_of_date(&self, built: &Built) -> Option<Arc<Inputs>> {
        let is_made = |i: &Inputs| self.made.get(&(i.main.clone(), i.name.clone())).is_some_and(|made| made.same_as(i));
        self.sources.inputs(built).into_iter().find(|i| !is_made(i)).map(Arc::new)
    }

    fn run(&self, inputs: Arc<Inputs>, cancelled: &dyn Fn() -> bool) -> Option<Finished> {
        let started = Instant::now();
        let result = match inputs.program {
            Program::Bibtex => bibtex::run(&inputs, &self.sources.bibtex_options(), cancelled),
            Program::Biber => biber::run(&inputs, &self.scratch, cancelled),
        };
        let result = result.map_err(|error| format!("{error:#}")).transpose()?;
        Some(Finished { inputs, elapsed: started.elapsed(), result })
    }

    /// Takes `inputs` for made, so that nothing is run until they change.
    pub fn remember(&mut self, inputs: Arc<Inputs>) {
        self.made.insert((inputs.main.clone(), inputs.name.clone()), inputs);
    }

    /// Makes the bibliographies of the root document `main` again even if their inputs
    /// stay the same.
    fn forget(&mut self, main: &Path) {
        self.made.retain(|(of, _), _| of != main);
        self.sources.forget(main);
    }

    /// Makes every bibliography of `built` whose inputs have changed, until `cancelled`
    /// returns true.
    pub fn make(&mut self, built: &Built, cancelled: &dyn Fn() -> bool) -> Vec<Finished> {
        let mut finished = Vec::new();
        while let Some(inputs) = self.next_out_of_date(built) {
            let Some(run) = self.run(inputs, cancelled) else { break };
            self.remember(run.inputs.clone());
            finished.push(run);
        }
        finished
    }
}

/// A `.bbl` file and what it was made from.
pub type MadeFrom = (Arc<Inputs>, Arc<[u8]>);

/// The good bibliographies of each root document in the preview, for other threads.
pub type Shared = Arc<Mutex<HashMap<PathBuf, Vec<MadeFrom>>>>;

#[derive(Default)]
struct Made {
    bbl: Option<MadeFrom>,
    /// The `.bbl` comes from a run without errors.
    sound: bool,
    log: String,
    messages: Vec<BibliographyMessage>,
    /// What the last run was given, and the one before it.
    given: Option<Arc<Inputs>>,
    given_before: Option<Arc<Inputs>>,
    databases: Vec<(PathBuf, Arc<str>)>,
}

/// The bibliographies of one root document.
#[derive(Default)]
pub struct Bibliographies {
    made: BTreeMap<String, Made>,
    read: Vec<NamedFile>,
    written: Vec<NamedFile>,
}

impl Bibliographies {
    /// The `.bbl` files made so far, for the next build.
    pub fn files(&self) -> Vec<NamedFile> {
        self.made
            .iter()
            .filter_map(|(name, made)| Some((format!("{name}.bbl"), made.bbl.as_ref()?.1.clone())))
            .collect()
    }

    /// The `.bbl` files that come from runs without errors.
    pub fn good(&self) -> Vec<MadeFrom> {
        self.made.values().filter(|made| made.sound).filter_map(|made| made.bbl.clone()).collect()
    }

    /// Takes note of a build that ran to its end.
    pub fn built(&mut self, traces: &Traces) {
        self.read = traces.read.clone();
        self.written = traces.written.clone();
    }

    fn last_read(&self, name: &str) -> Option<&Arc<[u8]>> {
        let file = format!("{name}.bbl");
        let is_it =
            |read: &str| read.strip_suffix(&file).is_some_and(|before| before.is_empty() || before.ends_with('/'));
        self.read.iter().rev().find(|(read, _)| is_it(read)).map(|(_, bytes)| bytes)
    }

    /// Takes the end of a run, and returns whether another build would show something new
    /// of it. A run with errors replaces only the result of another such run, so that the
    /// last good bibliography stays.
    pub fn finish(&mut self, finished: Finished) -> bool {
        let (name, program) = (finished.inputs.name.clone(), finished.inputs.program);
        let read = self.last_read(&name).cloned();
        let made = self.made.entry(name.clone()).or_default();
        made.databases = finished.inputs.databases();
        made.given_before = made.given.replace(finished.inputs.clone());
        let messages = match finished.result {
            Ok(output) => {
                let sound = output.history < History::Errors;
                let replaceable = !made.sound && (made.bbl.is_some() || read.is_none());
                if sound || replaceable && !output.bbl.is_empty() {
                    made.bbl = Some((finished.inputs, output.bbl.into()));
                    made.sound = sound;
                }
                made.log = format!("\n{program} on {name}:\n{}", String::from_utf8_lossy(&output.blg));
                output.messages
            }
            Err(error) => {
                made.log = format!("\n{program} on {name}:\n{error}\n");
                vec![BibliographyMessage { error: true, text: error, ..BibliographyMessage::default() }]
            }
        };
        let read_another = made.bbl.as_ref().is_some_and(|(_, bbl)| Some(bbl) != read.as_ref());
        let changed = read_another || made.messages != messages;
        made.messages = messages;
        changed
    }

    /// Whether each `.bbl` file that is not as in `before` was made anew only because the
    /// editor's buffers are no longer `buffers`.
    pub fn differ_only_by_edits(&self, before: &[NamedFile], buffers: &BTreeMap<PathBuf, Arc<str>>) -> bool {
        self.made.iter().all(|(name, made)| {
            let bbl = made.bbl.as_ref().map(|(_, bbl)| bbl);
            let earlier = before.iter().find(|(n, _)| n.strip_suffix(".bbl") == Some(name)).map(|(_, bbl)| bbl);
            let runs = made.given_before.as_ref().zip(made.given.as_ref());
            bbl == earlier || runs.is_some_and(|(earlier, now)| now.is_edited(earlier, buffers))
        })
    }

    /// The logs of the last runs, to follow TeX's own.
    pub fn log(&self) -> String {
        self.made.values().map(|made| made.log.as_str()).collect()
    }

    pub fn messages(&self) -> Vec<BibliographyMessage> {
        self.made.values().flat_map(|made| made.messages.iter().cloned()).collect()
    }

    /// The bibliographies the last build asked for, for the language features.
    pub fn reports(&self) -> Vec<Bibliography> {
        let mut reports = Vec::new();
        for made in self.made.values() {
            let Some(given) = &made.given else { continue };
            let asked = given.commands_in(&self.written);
            if asked.naming.is_empty() {
                continue;
            }
            reports.push(Bibliography {
                program: match given.program {
                    Program::Bibtex => BibliographyProgram::Bibtex,
                    Program::Biber => BibliographyProgram::Biber,
                },
                messages: made.messages.clone(),
                databases: made.databases.clone(),
                citations: asked.citations,
                naming: asked.naming,
            });
        }
        reports
    }
}

/// Builds the root document `main` with `build`, which is given the `.bbl` files made
/// so far, and makes the bibliographies it asks for, until neither they nor the files it
/// writes change any more.
pub fn build_until_settled<T>(
    maker: &mut Maker,
    main: &Path,
    output_directory: Option<&str>,
    mut build: impl FnMut(Vec<NamedFile>) -> Result<(T, Option<Traces>)>,
) -> Result<T> {
    maker.forget(main);
    let mut bibliographies = Bibliographies::default();
    let mut settling = Settling::default();
    loop {
        let (result, traces) = build(bibliographies.files())?;
        settling.built(0, traces.as_ref().map(|t| t.settled));
        if let Some(traces) = traces {
            bibliographies.built(&traces);
            let built = Built {
                main: main.to_path_buf(),
                output_directory: output_directory.map(str::to_string),
                buffers: BTreeMap::new(),
                written: traces.written,
            };
            for finished in maker.make(&built, &|| false) {
                if let (false, problem) = finished.summary() {
                    eprintln!("{problem}");
                }
                if bibliographies.finish(finished) {
                    settling.bibliography_changed();
                }
            }
        }
        if let Some(warning) = settling.warning(main) {
            eprintln!("{warning}");
        }
        if !settling.wants_another_build() {
            return Ok(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finished(history: History, bbl: &str, message: &str) -> Finished {
        let error = history >= History::Errors;
        let messages = vec![BibliographyMessage { error, text: message.to_string(), ..BibliographyMessage::default() }];
        Finished {
            inputs: Arc::new(Inputs {
                main: PathBuf::from("/p/main.tex"),
                name: "main".to_string(),
                program: Program::Bibtex,
                commands: Vec::new(),
                sources: Vec::new(),
                auxiliary: Vec::new(),
            }),
            elapsed: Duration::ZERO,
            result: Ok(Output { bbl: bbl.into(), blg: message.into(), history, messages }),
        }
    }

    fn traces(read: &[(&str, &str)]) -> Traces {
        let read = read.iter().map(|(name, text)| (name.to_string(), Arc::from(text.as_bytes()))).collect();
        Traces { written: Vec::new(), read, settled: true }
    }

    fn text(bibliographies: &Bibliographies) -> Option<String> {
        let files = bibliographies.files();
        files.first().map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
    }

    #[test]
    fn a_failed_run_keeps_the_last_good_bibliography() {
        let mut b = Bibliographies::default();
        b.built(&traces(&[]));
        b.finish(finished(History::Errors, "flawed", "a mistake"));
        assert_eq!(text(&b).as_deref(), Some("flawed"), "better than none");
        b.finish(finished(History::Warnings, "good", "a warning"));
        assert_eq!(text(&b).as_deref(), Some("good"));
        b.finish(finished(History::Errors, "flawed", "a mistake"));
        assert_eq!(text(&b).as_deref(), Some("good"));
        assert!(b.log().contains("a mistake"), "{}", b.log());
        assert!(b.messages()[0].error);
        assert_eq!(b.good().len(), 1);
    }

    #[test]
    fn a_failed_run_does_not_hide_a_bibliography_on_disk() {
        let mut b = Bibliographies::default();
        b.built(&traces(&[("out/main.bbl", "on disk")]));
        b.finish(finished(History::Errors, "flawed", "a mistake"));
        assert_eq!(text(&b), None);
    }

    #[test]
    fn only_a_bibliography_the_last_build_did_not_show_calls_for_another() {
        let mut b = Bibliographies::default();
        b.built(&traces(&[]));
        assert!(b.finish(finished(History::Spotless, "new", "")));
        b.built(&traces(&[("./main.bbl", "new")]));
        assert!(!b.finish(finished(History::Spotless, "new", "")), "the build read this bibliography");
        assert!(b.finish(finished(History::Spotless, "newer", "")));
        b.built(&traces(&[("./main.bbl", "newer")]));
        assert!(b.finish(finished(History::Warnings, "newer", "a warning")), "its messages are shown as well");
    }

    #[test]
    fn a_bibliography_differs_by_edits_if_the_run_before_saw_the_earlier_text() {
        let path = PathBuf::from("/p/refs.bib");
        let run = |database: &str, commands: &str, bbl: &str| {
            let mut run = finished(History::Spotless, bbl, "");
            let source = inputs::Source {
                name: "refs".to_string(),
                kind: inputs::SourceKind::Database,
                path: Some(path.clone()),
                bytes: Some(database.as_bytes().into()),
            };
            let given = Inputs { commands: commands.into(), sources: vec![source], ..(*run.inputs).clone() };
            run.inputs = Arc::new(given);
            run
        };
        let buffers = BTreeMap::from([(path.clone(), Arc::from("old"))]);
        let differ_only_by_edits = |runs: [(&str, &str, &str); 2]| {
            let mut b = Bibliographies::default();
            let [first, second] = runs.map(|(database, commands, bbl)| run(database, commands, bbl));
            b.finish(first);
            let before = b.files();
            b.finish(second);
            b.differ_only_by_edits(&before, &buffers)
        };
        assert!(differ_only_by_edits([("old", "cite a", "one"), ("new", "cite a", "two")]));
        assert!(!differ_only_by_edits([("older", "cite a", "one"), ("new", "cite a", "two")]));
        assert!(!differ_only_by_edits([("old", "cite a", "one"), ("new", "cite b", "two")]));
        assert!(differ_only_by_edits([("older", "cite a", "one"), ("new", "cite b", "one")]), "it is the same");
    }
}
