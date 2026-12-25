//! What BibTeX and biber say, as diagnostics where it belongs.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{Server, uri};
use serde_json::{Value, json};

const BIBTEX: &str = "\\documentclass{article}\n\\begin{document}\nA word \\cite{KEYS}.\n\n\
    \\bibliographystyle{plain}\n\\bibliography{refs}\n\\end{document}\n";
const BIBLATEX: &str = "\\documentclass{article}\n\\usepackage[backend=biber]{biblatex}\n\\addbibresource{refs.bib}\n\
    \\begin{document}\nA word \\cite{KEYS}.\n\n\\printbibliography\n\\end{document}\n";
const KNUTH: &str =
    "@book{knuth, author = {Donald E. Knuth}, title = {Computers}, publisher = {Addison}, year = 1986}\n";
const TURING: &str = "@article{turing, author = {Alan Turing}, title = {Machinery}, journal = {Mind}, year = 1950}\n";

/// Longer than any pause between an edit and the last answer to it.
const QUIET: Duration = Duration::from_millis(2500);

fn citing(document: &str, keys: &str) -> String {
    document.replace("KEYS", keys)
}

/// Both kinds of document, or only the first where biber is not installed.
fn documents() -> Vec<(&'static str, &'static str)> {
    let mut documents = vec![("bibtex", BIBTEX)];
    if Command::new("biber").arg("--version").output().is_ok_and(|o| o.status.success()) {
        documents.push(("biber", BIBLATEX));
    } else {
        eprintln!("skipped: biber is not installed");
    }
    documents
}

/// A diagnostic: the text it marks and its line from 0, whether it is an error, where
/// it comes from and what it says.
#[derive(Clone, Debug, PartialEq)]
struct Problem {
    marked: String,
    line: u32,
    error: bool,
    source: String,
    message: String,
    related: Vec<Problem>,
}

impl Problem {
    fn is(&self, marked: &str, line: u32, error: bool, source: &str, says: &str) -> bool {
        (self.marked.as_str(), self.line, self.error, self.source.as_str()) == (marked, line, error, source)
            && self.message.contains(says)
    }
}

struct Editor {
    _dir: tempfile::TempDir,
    root: PathBuf,
    server: Server,
    open: Vec<(String, String)>,
    version: i32,
}

impl Editor {
    fn new(files: &[(&str, &str)], open: &[&str]) -> Editor {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, text) in files {
            std::fs::write(root.join(name), text).unwrap();
        }
        let (server, _) = Server::start_unverified(&root, json!({"debounceMs": 0}));
        let mut editor = Editor { _dir: dir, root, server, open: Vec::new(), version: 1 };
        for name in open {
            editor.open(name);
        }
        editor.settle_after_run();
        editor
    }

    fn open(&mut self, name: &str) {
        let text = std::fs::read_to_string(self.root.join(name)).unwrap();
        self.server.open(&self.root.join(name), &text);
        self.open.push((name.to_string(), text));
    }

    fn close(&mut self, name: &str) {
        self.server.notify("textDocument/didClose", json!({"textDocument": {"uri": uri(&self.root.join(name))}}));
        self.open.retain(|(n, _)| n != name);
        self.settle();
    }

    fn type_in(&mut self, name: &str, text: &str) {
        self.server.drain_logs();
        self.server.logs.clear();
        self.version += 1;
        self.server.change(&self.root.join(name), self.version, json!([{ "text": text }]));
        self.open.iter_mut().find(|(n, _)| n == name).unwrap().1 = text.to_string();
    }

    /// Makes a change that alters the bibliography.
    fn edit(&mut self, name: &str, text: &str) {
        self.type_in(name, text);
        self.settle_after_run();
    }

    /// Waits until the server is quiet and BibTeX or biber has run since the last change.
    fn settle_after_run(&mut self) {
        let is_run =
            |log: &String| ["fastex: BibTeX ", "fastex: biber "].iter().any(|program| log.starts_with(program));
        for _ in 0..40 {
            self.server.drain_for(QUIET);
            if self.server.logs.iter().any(is_run) {
                return;
            }
        }
        panic!("neither BibTeX nor biber has run: {:#?}", self.server.logs);
    }

    fn settle(&mut self) {
        self.server.wait_for_index();
        self.server.drain_for(QUIET);
    }

    fn text(&self, path: &Path) -> String {
        let buffer = self.open.iter().find(|(name, _)| self.root.join(name) == path).map(|(_, text)| text.clone());
        buffer.unwrap_or_else(|| std::fs::read_to_string(path).unwrap())
    }

    fn problem(&self, path: &Path, diagnostic: &Value) -> Problem {
        let text = self.text(path);
        let (from, to) = (&diagnostic["range"]["start"], &diagnostic["range"]["end"]);
        let line = from["line"].as_u64().unwrap();
        let units: Vec<u16> = text.encode_utf16().collect();
        let offset = |at: &Value| {
            let before = text.split_inclusive('\n').take(at["line"].as_u64().unwrap() as usize);
            before.map(|line| line.encode_utf16().count()).sum::<usize>() + at["character"].as_u64().unwrap() as usize
        };
        let related = diagnostic["relatedInformation"].as_array().cloned().unwrap_or_default();
        Problem {
            marked: String::from_utf16(&units[offset(from)..offset(to)]).unwrap(),
            line: line as u32,
            error: diagnostic["severity"] == 1,
            source: diagnostic["source"].as_str().unwrap_or_default().to_string(),
            message: diagnostic["message"].as_str().unwrap().to_string(),
            related: related
                .iter()
                .map(|r| {
                    let file = r["location"]["uri"].as_str().unwrap().strip_prefix("file://").unwrap();
                    let diagnostic = json!({"range": r["location"]["range"], "message": r["message"], "source": file});
                    self.problem(Path::new(file), &diagnostic)
                })
                .collect(),
        }
    }

    fn all(&self, name: &str) -> Vec<Problem> {
        let path = self.root.join(name);
        let published = self.server.diagnostics.get(&uri(&path)).and_then(Value::as_array).cloned();
        published.unwrap_or_default().iter().map(|d| self.problem(&path, d)).collect()
    }

    /// What is marked in `name`, other than what the document printed itself.
    fn problems(&self, name: &str) -> Vec<Problem> {
        let printed = |p: &Problem| p.source == "fastex" && name.ends_with(".tex");
        self.all(name).into_iter().filter(|p| !printed(p)).collect()
    }

    fn printed(&self, name: &str) -> Vec<String> {
        self.all(name).into_iter().filter(|p| p.source == "fastex").map(|p| p.message).collect()
    }
}

#[track_caller]
fn assert_problems(found: &[Problem], expected: &[(&str, u32, bool, &str, &str)]) {
    let is_expected = |p: &Problem| expected.iter().any(|&(m, l, e, s, t)| p.is(m, l, e, s, t));
    assert!(found.len() == expected.len() && found.iter().all(is_expected), "expected {expected:#?}, found {found:#?}");
}

#[test]
fn messages_of_bibtex_stand_at_the_key_or_the_field_they_are_about() {
    let refs = format!(
        "{KNUTH}@article{{extra,\n  author = {{E}},\n  title = {{One}},\n  journal = {{J}},\n  year = 1999,\n  \
         title = {{Two}}\n}}\n@article{{macro,\n  author = {{M}}, title = {{T}},\n  journal = nought, year = 1999\n}}\n\
         @bok{{odd, author = {{O}}, title = {{T}}}}\n@book{{bare, author = {{Donald E. Knuth}}, title = {{T}}, year = 1999}}\n\
         @article{{child, author = {{C}}, title = {{T}}, journal = {{J}}, year = 1999, crossref = {{nowhere}}}}\n\
         @article{{blank, author = {{B}}, title = {{T}},\n  journal = {{}}, year = 1999}}\n"
    );
    let main = citing(BIBTEX, "knuth,extra,macro,odd,bare,child,blank");
    let editor = Editor::new(&[("main.tex", &main), ("refs.bib", &refs)], &["main.tex", "refs.bib"]);
    let found = editor.problems("refs.bib");
    assert_problems(
        &found,
        &[
            ("title", 6, false, "bibtex", "I'm ignoring extra's extra \"title\" field"),
            ("journal", 10, false, "bibtex", "string name \"nought\" is undefined"),
            ("odd", 12, false, "bibtex", "entry type for \"odd\" isn't style-file defined"),
            ("bare", 13, false, "bibtex", "empty publisher in bare"),
            ("crossref", 14, true, "bibtex", "refers to entry \"nowhere\", which doesn't exist"),
            ("journal", 10, false, "bibtex", "empty journal in macro"),
            ("journal", 16, false, "bibtex", "empty journal in blank"),
        ],
    );
    assert_problems(&editor.problems("main.tex"), &[]);
    editor.server.shutdown();
}

#[test]
fn messages_of_biber_stand_at_the_key_or_the_field_they_are_about() {
    if documents().len() == 1 {
        return;
    }
    let refs = format!(
        "{KNUTH}@article{{dated, author = {{D}}, title = {{T}},\n  journal = {{J}},\n  date = {{abc}}\n}}\n\
         @article{{macro, author = {{M}}, title = {{T}},\n  journal = jacm, year = 1999}}\n\
         @article{{child, author = {{C}}, title = {{T}}, journal = {{J}}, year = 1999, crossref = {{nowhere}}}}\n"
    );
    let main =
        citing(BIBLATEX, "knuth,dated,macro,child").replace("refs.bib}", "refs.bib}\n\\addbibresource{more.bib}");
    let files = [("main.tex", &main[..]), ("refs.bib", &refs), ("more.bib", TURING)];
    let editor = Editor::new(&files, &["main.tex", "refs.bib", "more.bib"]);
    assert_problems(
        &editor.problems("refs.bib"),
        &[
            ("date", 3, false, "biber", "Invalid format 'abc' of date field 'date'"),
            ("journal", 6, false, "biber", "undefined macro \"jacm\""),
            ("crossref", 7, false, "biber", "crossref 'nowhere' in entry 'child'"),
        ],
    );
    assert_problems(&editor.problems("more.bib"), &[]);
    editor.server.shutdown();
}

#[test]
fn a_key_without_an_entry_is_marked_wherever_it_is_cited() {
    for (program, document) in documents() {
        let natbib = document.replace("\\begin{document}", "\\usepackage{natbib}\n\\begin{document}");
        let variants =
            if program == "bibtex" { vec![document.to_string(), natbib] } else { vec![document.to_string()] };
        for document in variants {
            let body = "\\newcommand{\\mine}[1]{\\cite{#1}}\\newcommand{\\fixed}{\\cite{inside}}\n\
                        \\section{Title \\cite{heading}}\\label{lost}\n\
                        \\tableofcontents\n\
                        First \\cite[p.~3]{knuth,\n  lost} and \\mine{lost}.\n\n\
                        Then \\fixed\\ and\\footnote{See \\cite{lost}, \\cite{knuth} and \\cite{lost}.} \\nocite{unseen}.\n\n\
                        A word";
            let main = citing(&document.replace("A word", body), "knuth");
            let line = |needle: &str| main[..main.find(needle).unwrap()].matches('\n').count() as u32;
            let editor = Editor::new(&[("main.tex", &main), ("refs.bib", KNUTH)], &["main.tex", "refs.bib"]);
            let says = "find a database entry for ";
            let foot = line("\\footnote");
            assert_problems(
                &editor.problems("main.tex"),
                &[
                    ("heading", line("\\section"), false, program, says),
                    ("lost", line("  lost}"), false, program, says),
                    ("lost", line("\\mine{lost}"), false, program, says),
                    ("\\fixed", line("\\fixed\\ "), false, program, says),
                    ("lost", foot, false, program, says),
                    ("lost", foot, false, program, says),
                    ("unseen", line("\\nocite"), false, program, says),
                ],
            );
            assert_problems(&editor.problems("refs.bib"), &[]);
            let printed = editor.printed("main.tex");
            let undefined: Vec<&String> =
                printed.iter().filter(|m| m.contains("lost") || m.contains("unseen") || m.contains("inside")).collect();
            assert!(undefined.is_empty(), "the same is not said twice: {undefined:#?}");
            let kept = printed.iter().any(|m| m.contains("There were undefined"));
            assert_eq!(kept, program == "bibtex", "biblatex does not print it: {printed:#?}");
            editor.server.shutdown();
        }
    }
}

#[test]
fn a_repeated_key_is_marked_at_the_later_entry() {
    for (program, document) in documents() {
        let more = format!("{TURING}@book{{knuth, author = {{K}}, title = {{T}}, publisher = {{P}}, year = 2000}}\n");
        let refs = format!("{KNUTH}@misc{{uncited, title = {{U}}}}\n@misc{{uncited, title = {{V}}}}\n");
        let main = citing(document, "knuth,turing")
            .replace("\\bibliography{refs}", "\\bibliography{refs,more}")
            .replace("\\addbibresource{refs.bib}", "\\addbibresource{refs.bib}\\addbibresource{more.bib}");
        let files = [("main.tex", &main[..]), ("refs.bib", &refs), ("more.bib", &more)];
        let mut editor = Editor::new(&files, &["main.tex", "refs.bib", "more.bib"]);
        let (across, within) = (editor.problems("more.bib"), editor.problems("refs.bib"));
        let is_bibtex = program == "bibtex";
        let says = if is_bibtex { "Repeated entry" } else { "Duplicate entry key" };
        assert_problems(&across, &[("knuth", 1, is_bibtex, program, says)]);
        assert_problems(&within, &[("uncited", 2, false, if is_bibtex { "fastex" } else { program }, says)]);
        for (problem, line) in [(&across[0], 0), (&within[0], 1)] {
            let [first] = &problem.related[..] else { panic!("{problem:?}") };
            assert_eq!((first.marked.as_str(), first.line), (problem.marked.as_str(), line));
            assert!(first.source.ends_with("refs.bib"), "{first:?}");
        }
        editor.edit("more.bib", TURING);
        assert_problems(&editor.problems("more.bib"), &[]);
        editor.server.shutdown();
    }
}

#[test]
fn what_concerns_no_entry_stands_at_the_command_that_asked_for_it() {
    let broken_style = "ENTRY{}{}{}\nFUNCTION{f}{#1 pop$ pop$}\nREAD\nEXECUTE{f}\n";
    let two = "A word \\cite{knuth} and \\cite{KNUTH}";
    let cases = [
        (citing(BIBTEX, "knuth").replace("{plain}", "{nostyle}"), "nostyle", 4, "I couldn't open style file"),
        (citing(BIBTEX, "knuth").replace("{refs}", "{refs,nofile}"), "nofile", 5, "I couldn't open database file"),
        (citing(BIBTEX, "knuth").replace("A word", two), "KNUTH", 2, "Case mismatch error"),
        (BIBTEX.replace("\\cite{KEYS}", ""), "\\bibliography{refs}", 5, "I found no \\citation commands"),
        (
            citing(BIBTEX, "knuth").replace("{plain}", "{broken}"),
            "\\bibliography{refs}",
            5,
            "can't pop an empty literal stack",
        ),
    ];
    for (main, marked, line, says) in cases {
        let files = [("main.tex", &main[..]), ("refs.bib", KNUTH), ("broken.bst", broken_style)];
        let editor = Editor::new(&files, &["main.tex", "refs.bib"]);
        let found = editor.problems("main.tex");
        assert!(found.iter().any(|p| p.is(marked, line, true, "bibtex", says)), "{says}: {found:#?}");
        assert!(!editor.problems("refs.bib").iter().any(|p| p.error), "the database is sound");
        editor.server.shutdown();
    }
    if documents().len() == 2 {
        let main = citing(BIBLATEX, "knuth,sought").replace("refs.bib}", "refs.bib}\n\\addbibresource{nofile.bib}");
        let editor = Editor::new(&[("main.tex", &main), ("refs.bib", KNUTH)], &["main.tex"]);
        assert_problems(&editor.problems("main.tex"), &[("nofile.bib", 3, true, "biber", "Cannot find")]);
        editor.server.shutdown();
    }
}

#[test]
fn marks_follow_the_entry_and_go_with_the_problem() {
    for (program, document) in documents() {
        let field = if program == "bibtex" { "volume = 1, number = 2, extra = nought" } else { "date = {abc}" };
        let refs = format!("{KNUTH}@article{{turing, author = {{A}}, title = {{T}}, year = nought,\n  {field}}}\n");
        let main = citing(document, "knuth,turing");
        let mut editor = Editor::new(&[("main.tex", &main), ("refs.bib", &refs)], &["main.tex", "refs.bib"]);
        let before = editor.problems("refs.bib");
        assert!(!before.is_empty());

        let moved = format!("% One line,\n% another\n{refs}");
        let path = editor.root.join("refs.bib");
        editor.type_in("refs.bib", &moved);
        editor.server.wait_for_index();
        editor.server.wait_for_diagnostics(&path);
        let shifted: Vec<Problem> = before.iter().map(|p| Problem { line: p.line + 2, ..p.clone() }).collect();
        assert_eq!(editor.problems("refs.bib"), shifted, "before {program} has run again");
        editor.settle_after_run();
        assert_eq!(editor.problems("refs.bib"), shifted);

        editor.type_in("refs.bib", KNUTH);
        editor.server.wait_for_index();
        editor.server.wait_for_diagnostics(&path);
        assert_problems(&editor.problems("refs.bib"), &[]);
        editor.settle_after_run();
        assert_eq!(editor.problems("main.tex").len(), 1, "turing has no entry now");

        editor.edit("refs.bib", &format!("{KNUTH}{TURING}"));
        assert_problems(&editor.problems("refs.bib"), &[]);
        assert_problems(&editor.problems("main.tex"), &[]);

        editor.edit("refs.bib", &refs);
        assert_eq!(editor.problems("refs.bib"), before);
        editor.close("refs.bib");
        assert_problems(&editor.problems("refs.bib"), &[]);
        editor.open("refs.bib");
        editor.settle();
        assert_eq!(editor.problems("refs.bib"), before);
        let naming = main.lines().find(|l| l.contains("{refs")).unwrap();
        editor.type_in("main.tex", &main.replace(naming, "").replace("\\printbibliography", ""));
        editor.settle();
        assert_problems(&editor.problems("refs.bib"), &[]);
        editor.server.shutdown();
    }
}

#[test]
fn a_new_citation_of_a_missing_key_is_marked_too() {
    for (program, document) in documents() {
        let main = citing(document, "knuth,lost");
        let mut editor = Editor::new(&[("main.tex", &main), ("refs.bib", KNUTH)], &["main.tex"]);
        let line = main.lines().position(|l| l.contains("A word")).unwrap() as u32;
        editor.edit("main.tex", &main.replace("A word", "More \\cite{lost}\nA word"));
        let says = "find a database entry for ";
        let expected = [("lost", line, false, program, says), ("lost", line + 1, false, program, says)];
        assert_problems(&editor.problems("main.tex"), &expected);
        editor.server.shutdown();
    }
}

#[test]
fn a_half_typed_entry_gives_one_diagnostic_where_it_starts() {
    let half_typed = [
        ("half", "@article{half,\n  author = {H},\n  title = {{Open"),
        ("half", "@article{half,\n  author = {H},\n  title = {Closed}"),
        ("half", "@article{half,\n  author = {H},\n  abstract = {{Mail a@b.org, c@d.org},\n  year = 1999\n}"),
        ("half", "@article{half,\n  author = \"H,\n  title = \"T\",\n  year = 1999\n}"),
        ("half", "@article{half,\n  author = {H}\n  title = {T}\n}"),
        ("half", "@article{half,\n  author\n}"),
        ("half", "@article{half"),
        ("@string{name = {half", "@string{name = {half"),
    ];
    for (program, document) in documents() {
        let main = citing(document, "knuth,half,turing,last");
        let last = TURING.replace("turing", "last");
        let whole = format!("{KNUTH}{}\n{TURING}{last}", TURING.replace("turing", "half"));
        let mut editor = Editor::new(&[("main.tex", &main), ("refs.bib", &whole)], &["main.tex", "refs.bib"]);
        assert_problems(&editor.problems("refs.bib"), &[]);
        for (marked, half) in half_typed {
            editor.edit("refs.bib", &format!("{KNUTH}{half}\n\n{TURING}{last}"));
            let found = editor.problems("refs.bib");
            assert!(
                found.len() == 1 && (found[0].marked.as_str(), found[0].line, found[0].error) == (marked, 1, true),
                "{program} on {half}: {found:#?}"
            );
            let cited = editor.problems("main.tex");
            let is_nowhere = marked != "half";
            assert!(
                cited.iter().all(|p| is_nowhere && p.marked == "half"),
                "only a key that is nowhere is missing: {cited:#?}"
            );
        }
        editor.edit("refs.bib", &whole);
        assert_problems(&editor.problems("refs.bib"), &[]);
        editor.server.shutdown();
    }
}

#[test]
fn other_databases_and_an_editor_without_the_language_features_get_none() {
    let bad = "@misc{twice, title = {A}}\n@misc{twice, title = {B}}\n@misc{open, title = {";
    let main = citing(BIBTEX, "knuth,lost");
    let files = [("main.tex", &main[..]), ("refs.bib", bad), ("unused.bib", bad)];
    let editor = Editor::new(&files, &["main.tex", "refs.bib", "unused.bib"]);
    assert!(!editor.problems("refs.bib").is_empty());
    assert_problems(&editor.problems("unused.bib"), &[]);
    editor.server.shutdown();

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["main.tex", "refs.bib"] {
        std::fs::write(root.join(name), files.iter().find(|(n, _)| *n == name).unwrap().1).unwrap();
    }
    let (mut server, _) = Server::start(&root, json!({"debounceMs": 0, "languageFeatures": false}));
    server.open(&root.join("main.tex"), &main);
    server.open(&root.join("refs.bib"), bad);
    server.wait_for_log("fastex: BibTeX failed on ");
    server.drain_for(QUIET);
    assert!(server.diagnostics.is_empty(), "{:#?}", server.diagnostics);
    server.shutdown();
}
