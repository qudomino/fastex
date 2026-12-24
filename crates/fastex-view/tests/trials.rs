//! What the language features learn by trying commands out, through the real server.
//! Every server checks its incremental builds against builds from scratch, and that a
//! trial leaves the engine's state as it was.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Server, insert, uri};
use serde_json::{Value, json};

const BIB: &str = "@book{knuth84,\n  title = {The TeXbook},\n  author = {Knuth},\n  year = 1984\n}\n";

struct Fixture {
    dir: tempfile::TempDir,
    main: PathBuf,
    text: String,
    version: i32,
    server: Server,
}

fn line_of(text: &str, needle: &str) -> u32 {
    let at = text.find(needle).unwrap_or_else(|| panic!("{needle:?} is in the document"));
    text[..at].matches('\n').count() as u32
}

impl Fixture {
    /// Opens `text` beside `refs.bib`, `chapter.tex` and `plot.png`, and builds it once.
    fn new(text: &str, output_directory: Option<&str>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let main = root.join("main.tex");
        for (name, contents) in [("main.tex", text), ("refs.bib", BIB), ("chapter.tex", "Text.\n"), ("plot.png", "")] {
            std::fs::write(root.join(name), contents).unwrap();
        }
        let mut options = json!({"debounceMs": 200});
        if let Some(directory) = output_directory {
            options["outputDirectory"] = json!(directory);
        }
        let (mut server, _) = Server::start(&root, options);
        server.open(&main, text);
        wait_for_trials(&mut server);
        Fixture { dir, main, text: text.to_string(), version: 1, server }
    }

    fn change(&mut self, changes: Value) {
        self.version += 1;
        self.server.change(&self.main, self.version, changes);
    }

    /// Replaces the line `needle` is on, and waits for the build.
    fn replace_line(&mut self, needle: &str, new: &str) {
        let line = line_of(&self.text, needle);
        let old = self.text.lines().nth(line as usize).unwrap().to_string();
        self.text = self.text.replacen(&old, new, 1);
        let range = json!({"start": {"line": line, "character": 0}, "end": {"line": line, "character": old.len()}});
        self.change(json!([{"range": range, "text": new}]));
        wait_for_trials(&mut self.server);
    }

    /// What [`Fixture::typing_once`] gives, asked for again while it is incomplete, as
    /// an editor does.
    fn typing(&mut self, needle: &str, typed: &str) -> Vec<String> {
        let asked = Instant::now();
        loop {
            if let Some(offered) = self.typing_once(needle, typed) {
                return offered;
            }
            assert!(asked.elapsed() < Duration::from_secs(60), "{typed} is never complete");
        }
    }

    /// What is offered at the end of `typed`, typed on a line of its own before the
    /// line `needle` is on and taken away again, before any build sees it. `None` when
    /// the server says that the list is incomplete.
    fn typing_once(&mut self, needle: &str, typed: &str) -> Option<Vec<String>> {
        let line = line_of(&self.text, needle);
        self.change(insert(line, 0, &format!("{typed}\n")));
        let position = json!({"line": line, "character": typed.len()});
        let params = json!({"textDocument": {"uri": uri(&self.main)}, "position": position});
        let items = self.server.request("textDocument/completion", params);
        let offered = labels(&items);
        let end = json!({"line": line + 1, "character": 0});
        self.change(json!([{"range": {"start": {"line": line, "character": 0}, "end": end}, "text": ""}]));
        offered
    }

    /// What is offered behind the first `before` in the document as it was last built, asked
    /// for again while it is incomplete.
    fn offered_behind(&mut self, before: &str) -> Vec<String> {
        let line = line_of(&self.text, before);
        let text = self.text.lines().nth(line as usize).unwrap();
        let position = json!({"line": line, "character": text.find(before).unwrap() + before.len()});
        let params = json!({"textDocument": {"uri": uri(&self.main)}, "position": position});
        let asked = Instant::now();
        loop {
            if let Some(offered) = labels(&self.server.request("textDocument/completion", params.clone())) {
                return offered;
            }
            assert!(asked.elapsed() < Duration::from_secs(60), "what is behind {before} is never complete");
        }
    }

    /// The headings among the symbols, indented by their depth.
    fn headings(&mut self) -> Vec<String> {
        fn collect(symbols: &Value, depth: usize, out: &mut Vec<String>) {
            for s in symbols.as_array().into_iter().flatten() {
                let heading = s["kind"] == 2;
                if heading {
                    out.push(format!("{}{}", "  ".repeat(depth), s["name"].as_str().unwrap()));
                }
                collect(&s["children"], depth + usize::from(heading), out);
            }
        }
        let params = json!({"textDocument": {"uri": uri(&self.main)}});
        let symbols = self.server.request("textDocument/documentSymbol", params);
        let mut out = Vec::new();
        collect(&symbols, 0, &mut out);
        out
    }

    fn finish(self) {
        let faults = ["differs from a build from scratch", "panicked"];
        for log in &self.server.logs {
            assert!(!faults.iter().any(|f| log.contains(f)), "{log}");
        }
        self.server.shutdown();
        drop(self.dir);
    }
}

/// The labels of a completion, or `None` when the server says that it is incomplete.
fn labels(items: &Value) -> Option<Vec<String>> {
    if items["isIncomplete"] == true {
        assert_eq!(items["items"], json!([]));
        return None;
    }
    Some(items.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap().to_string()).collect())
}

fn wait_for_trials(server: &mut Server) {
    loop {
        let message = server.next_message();
        if message["params"]["message"].as_str().is_some_and(|m| m.starts_with("fastex: tried")) {
            return;
        }
    }
}

const ARTICLE: &str = r"\documentclass{article}
\usepackage{graphicx}
\newcommand{\seealso}[1]{see also \cite{#1}}
\begin{document}
Some text.
\label{sec:start}

Here.
\end{document}
";

#[test]
fn the_first_use_of_a_command_completes_its_argument() {
    for output_directory in [None, Some("out")] {
        let mut f = Fixture::new(ARTICLE, output_directory);
        f.replace_line("Some text.", "Some more text.");
        for (typed, wanted, unwanted) in [
            ("\\cite{", "knuth84", "sec:start"),
            ("\\seealso{", "knuth84", "sec:start"),
            ("\\ref{", "sec:start", "knuth84"),
            ("\\pageref{", "sec:start", "knuth84"),
            ("\\input{", "chapter", "knuth84"),
            ("\\include{", "chapter", "plot"),
            ("\\includegraphics{", "plot", "chapter"),
            ("\\bibliography{", "refs", "chapter"),
            ("\\setcounter{", "section", "knuth84"),
        ] {
            let offered = f.typing("Here.", typed);
            assert!(offered.iter().any(|l| l == wanted), "{typed} ({output_directory:?}) offers {offered:?}");
            assert!(!offered.iter().any(|l| l == unwanted), "{typed} ({output_directory:?}) offers {unwanted}");
        }
        for typed in ["\\textbf{", "\\section{", "\\label{", "\\newcounter{"] {
            assert_eq!(f.typing("Here.", typed), [""; 0], "{typed} takes no name of anything");
        }
        let packages = f.typing("\\newcommand", "\\usepackage{");
        assert!(packages.iter().any(|l| l == "amsmath"), "{} packages", packages.len());
        assert!(!packages.iter().any(|l| l == "chapter"), "a package is no .tex file");
        f.finish();
    }
}

#[test]
fn a_call_whose_argument_is_part_of_a_name_by_chance_does_not_hide_what_a_trial_shows() {
    let mut f = Fixture::new(ARTICLE, None);
    for (call, expected) in [("\\ref{s}", &["sec:start"][..]), ("\\cite{s}", &["knuth84"]), ("\\textbf{s}", &[])] {
        f.replace_line("Here.", &format!("Here. {call}"));
        assert_eq!(f.offered_behind(call.trim_end_matches('}')), expected, "{call}");
        f.replace_line("Here.", "Here.");
    }
    f.finish();
}

#[test]
fn a_command_without_an_argument_is_not_given_that_of_the_next_command() {
    let text = ARTICLE.replace("Here.", "\\ref{}\n\n\\cite{}\n\\bibliographystyle{plain}\n\\bibliography{refs}");
    let mut f = Fixture::new(&text, None);
    assert_eq!(f.offered_behind("\\ref{"), ["sec:start"]);
    assert_eq!(f.offered_behind("\\cite{"), ["knuth84"]);
    assert_eq!(f.offered_behind("\\bibliography{"), ["refs"]);
    f.finish();
}

#[test]
fn a_command_that_makes_an_unknown_name_relax_still_refers_to_it() {
    let text = ARTICLE.replace("{graphicx}", "[T1]{fontenc}\n\\usepackage{hyperref}");
    let mut f = Fixture::new(&text, Some("out"));
    for typed in ["\\ref{", "\\pageref{", "\\autoref{"] {
        assert_eq!(f.typing("Here.", typed), ["sec:start"], "{typed}");
    }
    f.finish();
}

#[test]
fn the_input_command_offers_no_files_of_the_library() {
    let mut f = Fixture::new(ARTICLE, None);
    assert_eq!(f.typing("Here.", "\\input{"), ["chapter", "main"]);
    f.finish();
}

#[test]
fn citation_commands_of_natbib_and_biblatex_are_learnt() {
    for (package, commands) in [
        ("\\usepackage{natbib}", ["\\citep{", "\\citet{"]),
        ("\\usepackage{biblatex}\\addbibresource{refs.bib}", ["\\textcite{", "\\autocite{"]),
    ] {
        let text = ARTICLE.replace("\\usepackage{graphicx}", package);
        let mut f = Fixture::new(&text, Some("out"));
        for typed in commands {
            assert_eq!(f.typing("Here.", typed), ["knuth84"], "{typed}");
        }
        f.finish();
    }
}

#[test]
fn a_command_defined_anew_is_tried_anew() {
    let text = ARTICLE.replace("see also \\cite{#1}", "see \\ref{#1}");
    let mut f = Fixture::new(&text, None);
    f.replace_line("Some text.", "Some more text.");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["sec:start"]);
    f.replace_line("\\newcommand", "\\newcommand{\\seealso}[1]{see \\cite{#1}}");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["knuth84"]);
    f.replace_line("\\newcommand", "\\newcommand{\\seealso}[1]{see \\ref{#1}}");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["sec:start"]);
    f.finish();
}

#[test]
fn a_command_whose_helper_is_defined_anew_is_tried_anew() {
    let text = ARTICLE.replace(
        "\\newcommand{\\seealso}[1]{see also \\cite{#1}}",
        "\\newcommand{\\helper}[1]{\\ref{#1}}\n\\newcommand{\\seealso}[1]{see \\helper{#1}}",
    );
    let mut f = Fixture::new(&text, None);
    f.replace_line("Some text.", "Some more text.");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["sec:start"]);
    f.replace_line("{\\helper}[1]", "\\newcommand{\\helper}[1]{\\cite{#1}}");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["knuth84"]);
    f.finish();
}

#[test]
fn a_command_whose_switch_is_changed_is_tried_anew() {
    let text = ARTICLE.replace(
        "\\newcommand{\\seealso}[1]{see also \\cite{#1}}",
        r"\newif\ifbooks
\newcommand{\seealso}[1]{see \ifbooks\cite{#1}\else\ref{#1}\fi}
\booksfalse",
    );
    let mut f = Fixture::new(&text, None);
    f.replace_line("Some text.", "Some more text.");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["sec:start"]);
    f.replace_line("\\booksfalse", "\\bookstrue");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["knuth84"]);
    f.replace_line("\\bookstrue", "\\booksfalse");
    assert_eq!(f.typing("Here.", "\\seealso{"), ["sec:start"]);
    f.finish();
}

#[test]
fn commands_that_loop_fail_or_write_do_no_harm() {
    let text = ARTICLE.replace(
        "\\begin{document}",
        r"\newcommand{\forever}[1]{\forever{#1}}
\newcommand{\grows}[1]{\grows{#1#1}}
\newcommand{\fails}[1]{\undefinedthing\errmessage{#1}\errmessage{again}}
\newwrite\notes
\newcommand{\dumps}[1]{\immediate\openout\notes=dumped.txt \immediate\write\notes{#1}\immediate\closeout\notes}
\newcommand{\finishes}[1]{\end{document}}
\begin{document}",
    );
    for output_directory in [None, Some("out")] {
        let mut f = Fixture::new(&text, output_directory);
        let limit = Duration::from_secs(if cfg!(debug_assertions) { 30 } else { 1 });
        for typed in ["\\forever{", "\\grows{", "\\fails{", "\\dumps{", "\\finishes{"] {
            let asked = Instant::now();
            assert_eq!(f.typing_once("Here.", typed).unwrap_or_default(), [""; 0], "{typed}");
            assert!(asked.elapsed() < limit, "{typed} took {:?}", asked.elapsed());
        }
        f.replace_line("Some text.", "Some more text.");
        assert!(f.typing("Here.", "\\ref{").contains(&"sec:start".to_string()));
        let written = |dir: &Path| std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!(written(f.dir.path()).len(), 4, "{:?}", written(f.dir.path()));
        f.finish();
    }
}

fn headings_of(text: &str) -> Vec<String> {
    let mut found: Option<Vec<String>> = None;
    for output_directory in [None, Some("out")] {
        let mut f = Fixture::new(text, output_directory);
        f.replace_line("Last.", "Last line.");
        f.replace_line("Last line.", "Last.");
        let headings = f.headings();
        assert_eq!(found.get_or_insert_with(|| headings.clone()), &headings, "with and without an output directory");
        f.finish();
    }
    found.unwrap()
}

#[test]
fn a_document_with_only_unnumbered_sections_has_an_outline() {
    let body = r"\documentclass{article}
\usepackage{amsmath}
\begin{document}
\section*{First things}
Text.
\subsection*{A detail}
Text.
\section* [short] {Second
  things}
Last.
\end{document}
";
    let expected = ["First things", "  A detail", "Second things"];
    assert_eq!(headings_of(body), expected);
    assert_eq!(headings_of(&body.replace("{amsmath}", "{hyperref}")), expected);
}

#[test]
fn unnumbered_sections_stand_among_the_numbered_ones() {
    let body = r"\documentclass{book}
\newcommand{\topic}[1]{\section{#1}}
\begin{document}
\chapter*{Preface}
\chapter{One}
\section{First}
\section*{Aside}
\subsection*{Deeper}
\topic{Mine}
\chapter{Two}
\section*{Notes}
Last.
\end{document}
";
    let expected = ["Preface", "1 One", "  1.1 First", "  Aside", "    Deeper", "  1.2 Mine", "2 Two", "  Notes"];
    assert_eq!(headings_of(body), expected);
}

#[test]
fn unnumbered_sections_stand_among_the_entries_of_the_pdf_outline() {
    let body = r"\documentclass{article}
\usepackage{hyperref}
\begin{document}
\section{One}
\subsection{Within}
\subsection*{Beside}
\section*{Listed by hand}
\addcontentsline{toc}{section}{Listed by hand}
\addcontentsline{lof}{figure}{Not a heading}
\section*{Unlisted}
Last.
\end{document}
";
    let expected = ["One", "  Within", "  Beside", "Listed by hand", "Unlisted"];
    assert_eq!(headings_of(body), expected);
}

#[test]
fn a_heading_command_without_a_counter_is_known_by_the_entries_it_makes() {
    let body = r"\documentclass{scrartcl}
\usepackage{hyperref}
\newcommand{\boxed}[1]{#1}
\newcommand{\framed}[1]{\section{#1}}
\begin{document}
\section{One}
\addsec{Added \emph{here}}
\addsec*{Added \emph{there}}
\boxed{\section{Two}}
\boxed{Words}
\framed{Three}
\addcontentsline{toc}{section}{By hand}
\addcontentsline{lof}{figure}{A figure}
Last.
\end{document}
";
    let expected = ["One", "Added here", "Added \\emph{there}", "Two", "Three", "By hand"];
    assert_eq!(headings_of(body), expected);
}

#[test]
fn a_heading_command_can_make_its_entries_when_the_page_is_shipped_out_or_itself() {
    let shipped = r"\documentclass{article}
\usepackage{hyperref}
\setcounter{secnumdepth}{0}
\begin{document}
\section{Listed}
\section*{Starred}
Last.
\end{document}
";
    assert_eq!(headings_of(shipped), ["Listed", "Starred"]);
    let itself = r"\documentclass{article}
\makeatletter
\newcommand{\listed}[1]{\pdfoutline goto page 1 {/Fit} {#1}\textbf{#1}\par}
\newcommand{\topic}{\@ifstar\textbf\listed}
\makeatother
\begin{document}
\topic{One}
\topic*{Two}

\textbf{Three}
Last.
\end{document}
";
    assert_eq!(headings_of(itself), ["One", "Two"]);
}

#[test]
fn an_entry_made_by_hand_stands_for_the_heading_it_leads_to() {
    let body = r"\documentclass{CLASS}
\usepackage{hyperref}
\begin{document}
\section{One}
\section*{Notes}
\addcontentsline{toc}{section}{Notes}
Text.
\section*{Notes}
Text.
\section*{Short}
\label{short}
% A remark
% on several lines
% before the entry.

\addcontentsline{toc}{section}{A longer title}
Text.
\section*{With $x$ and \emph{more}}\addcontentsline{toc}{section}{With \texorpdfstring{$x$}{x} and \emph{more}}
\section*{Thanks}
Text.

\addcontentsline{toc}{section}{Thanks}
\subsection*{Apart}
\rule{1cm}{1cm}

\addcontentsline{toc}{subsection}{Another}
\section*{Above}
\phantomsection\addcontentsline{toc}{section}{Below}
\section*{Below}
Last.
\end{document}
";
    let expected = [
        "One",
        "Notes",
        "Notes",
        "A longer title",
        "With x and more",
        "Thanks",
        "Thanks",
        "  Apart",
        "  Another",
        "Above",
        "Below",
        "Below",
    ];
    for class in ["article", "scrartcl"] {
        assert_eq!(headings_of(&body.replace("CLASS", class)), expected, "{class}");
    }
}

#[test]
fn what_is_numbered_but_no_heading_stays_out_of_the_outline() {
    let body = r"\documentclass{CLASS}
\usepackage{PACKAGE}
\newtheorem{claim}{Claim}[section]
\begin{document}
\section{One}
\begin{equation}\label{e} x \end{equation}
Text\footnote{A note} and \textbf{bold} \emph{words}, \mbox{boxed}.
\begin{figure}\caption{A figure}\end{figure}
\begin{table}\caption*{No number}\caption{A table}\end{table}
\begin{enumerate}\item[{x}] {A} \item {B}\end{enumerate}
\begin{claim}{Yes.}\end{claim}
\section*{Two}
Again\footnote{Another}.
\begin{thebibliography}{9}\bibitem{k} {An} entry.\end{thebibliography}
Last.
\end{document}
";
    for (class, package, first) in [
        ("article", "caption", "1 One"),
        ("article", "caption,hyperref", "One"),
        ("scrartcl", "caption", "1 One"),
        ("report", "caption", "1 One"),
    ] {
        let headings = headings_of(&body.replace("CLASS", class).replace("PACKAGE", package));
        assert_eq!(headings, [first, "Two"], "{class} with {package}");
    }
}

#[test]
fn frames_with_an_argument_are_no_headings() {
    let body = r"\documentclass{beamer}
\begin{document}
\section{One}
\frame{Shown}
\section*{Two}
\frame{\frametitle{Title} Shown too}
Last.
\end{document}
";
    assert_eq!(headings_of(body), ["One", "Two"]);
}
