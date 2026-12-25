//! The language features through the real server, on documents whose answers a
//! static analyser has to guess.

mod common;

use std::path::{Path, PathBuf};

use common::{QUIET, Server, insert, uri};
use serde_json::{Value, json};

const DOC: &str = r"\documentclass{article}
\usepackage{amsmath}
\newcommand{\vect}[1]{\mathbf{#1}}
\makeatletter
\def\my@helper{help}
\makeatother
\catcode`\!=0
!def!bang{exclaimed}
\catcode`\!=12
\let\alias=\vect
\expandafter\def\csname built\endcsname{made by csname}
\newenvironment{note}{\par\textbf{Note.}}{\par}
\newcommand{\remember}[1]{\label{mem:#1}}
\begin{document}
\section{Intro}\label{sec:intro}
See Section~\ref{sec:intro} and $\vect{x} + \alias{y}$, \bang, \built.
\begin{note}
Text in a note.
\end{note}
\subsection{Details}
\remember{deep}As \ref{mem:deep} says, \cite{knuth84}.
\undefinedthing
\message{}
\end{document}
";

const BIB: &str = "@book{knuth84,\n  title = {The {\\TeX}book},\n  author = {Donald E. Knuth},\n  year = 1984\n}\n@article{lamport86,\n  title = {Document Preparation},\n  year = 1986\n}\n";

/// The 0-based line and UTF-16 column of the `nth` occurrence of `needle`,
/// plus `offset` characters.
fn find(text: &str, needle: &str, nth: usize, offset: u32) -> (u32, u32) {
    let at = text.match_indices(needle).nth(nth).unwrap_or_else(|| panic!("{needle:?} occurs {nth} times")).0;
    let line = text[..at].matches('\n').count() as u32;
    let column = text[..at].rsplit('\n').next().unwrap().encode_utf16().count() as u32;
    (line, column + offset)
}

fn at(path: &Path, (line, character): (u32, u32)) -> Value {
    json!({"textDocument": {"uri": uri(path)}, "position": {"line": line, "character": character}})
}

fn document(path: &Path) -> Value {
    json!({"textDocument": {"uri": uri(path)}})
}

struct Fixture {
    _dir: tempfile::TempDir,
    main: PathBuf,
    bib: PathBuf,
    server: Server,
}

fn fixture() -> Fixture {
    fixture_of(DOC, &[])
}

/// Opens `text` as `main.tex`, beside `files` and `refs.bib`, and builds it three
/// times, so that the last build reads an `.aux` written by a build that had read one.
fn fixture_of(text: &str, files: &[(&str, &str)]) -> Fixture {
    fixture_with(text, files, json!({"debounceMs": 10}))
}

fn fixture_with(text: &str, files: &[(&str, &str)], options: Value) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("main.tex");
    let bib = root.join("refs.bib");
    std::fs::write(&main, text).unwrap();
    std::fs::write(&bib, BIB).unwrap();
    for (name, contents) in files {
        std::fs::write(root.join(name), contents).unwrap();
    }
    let (mut server, _) = Server::start(&root, options);
    server.open(&main, text);
    server.wait_for_index();
    let (line, _) = find(text, "\\end{document}", 0, 0);
    server.change(&main, 2, insert(line, 0, " "));
    server.wait_for_index();
    let removal = json!([{"range": {"start": {"line": line, "character": 0}, "end": {"line": line, "character": 1}}, "text": ""}]);
    server.change(&main, 3, removal);
    server.wait_for_index();
    Fixture { _dir: dir, main, bib, server }
}

/// Types `text` at the start of the line `needle` is on, and completes at its
/// end, or where `|` stands in it, before the next build.
fn complete_typed(fixture: &mut Fixture, document: &str, needle: &str, text: &str) -> Vec<Value> {
    let (line, _) = find(document, needle, 0, 0);
    let cursor = text.find('|').unwrap_or(text.len()) as u32;
    let Fixture { main, server, .. } = fixture;
    server.change(main, 4, insert(line, 0, &format!("{}\n", text.replace('|', ""))));
    let items = server.request("textDocument/completion", at(main, (line, cursor)));
    let removal = json!([{"range": {"start": {"line": line, "character": 0}, "end": {"line": line + 1, "character": 0}}, "text": ""}]);
    server.change(main, 5, removal);
    items.as_array().unwrap().clone()
}

fn item<'a>(items: &'a [Value], label: &str) -> &'a Value {
    items.iter().find(|i| i["label"] == label).unwrap_or_else(|| {
        panic!("{label} is not among {:?}", items.iter().map(|i| i["label"].as_str().unwrap()).collect::<Vec<_>>())
    })
}

/// The columns an item's edit replaces, and what it puts there.
fn edit_of(item: &Value) -> (u64, u64, &str) {
    let edit = &item["textEdit"];
    let column = |end: &str| edit["range"][end]["character"].as_u64().unwrap();
    (column("start"), column("end"), edit["newText"].as_str().unwrap())
}

fn definitions(server: &mut Server, main: &Path, position: (u32, u32)) -> Vec<(String, u32, u32)> {
    let result = server.request("textDocument/definition", at(main, position));
    result
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let file = l["uri"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
            let start = &l["range"]["start"];
            (file, start["line"].as_u64().unwrap() as u32, start["character"].as_u64().unwrap() as u32)
        })
        .collect()
}

fn hover(server: &mut Server, main: &Path, position: (u32, u32)) -> String {
    let result = server.request("textDocument/hover", at(main, position));
    result["contents"]["value"].as_str().unwrap_or_default().to_string()
}

fn labels(result: &Value) -> Vec<String> {
    let items = result.as_array().cloned().or_else(|| result["items"].as_array().cloned()).unwrap_or_default();
    items.iter().map(|i| i["label"].as_str().unwrap().to_string()).collect()
}

fn names_of(symbols: &Value) -> Vec<String> {
    symbols.as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect()
}

fn references(server: &mut Server, main: &Path, position: (u32, u32)) -> Value {
    let mut params = at(main, position);
    params["context"] = json!({"includeDeclaration": true});
    server.request("textDocument/references", params)
}

fn rename(server: &mut Server, main: &Path, position: (u32, u32), new_name: &str) -> Value {
    let mut params = at(main, position);
    params["newName"] = json!(new_name);
    server.request("textDocument/rename", params)
}

#[test]
fn definitions_follow_the_assignments_the_run_made() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let vect_def = find(DOC, "\\vect}[1]", 0, 0);
    let used = find(DOC, "\\vect{x}", 0, 2);
    assert_eq!(definitions(&mut server, &main, used), [("main.tex".to_string(), vect_def.0, vect_def.1)]);

    let alias = find(DOC, "\\alias{y}", 0, 2);
    let let_line = find(DOC, "\\let\\alias", 0, 0).0;
    assert_eq!(definitions(&mut server, &main, alias)[0].1, let_line, "\\let is an assignment too");

    let bang = find(DOC, "\\bang,", 0, 2);
    let bang_def = find(DOC, "!def!bang", 0, 0).0;
    assert_eq!(definitions(&mut server, &main, bang)[0].1, bang_def, "defined under a changed escape character");

    let built = find(DOC, "\\built.", 0, 2);
    let built_def = find(DOC, "\\csname built", 0, 0).0;
    assert_eq!(definitions(&mut server, &main, built)[0].1, built_def, "a name \\csname built");

    let label = find(DOC, "\\ref{sec:intro}", 0, 7);
    let label_at = find(DOC, "\\label{sec:intro}", 0, 0);
    assert_eq!(
        definitions(&mut server, &main, label),
        [("main.tex".to_string(), label_at.0, label_at.1)],
        "\\ref's name, read from the .aux, goes back to the \\write that wrote that line"
    );

    let deep = find(DOC, "\\ref{mem:deep}", 0, 8);
    let remember_call = find(DOC, "\\remember{deep}", 0, 0);
    assert_eq!(
        definitions(&mut server, &main, deep)[0].1,
        remember_call.0,
        "a label issued by a user macro goes to the macro's call"
    );

    let cite = find(DOC, "\\cite{knuth84}", 0, 8);
    assert_eq!(definitions(&mut server, &main, cite), [("refs.bib".to_string(), 0, 6)], "the .bib entry");

    let section = find(DOC, "\\section{Intro}", 0, 2);
    let defs = definitions(&mut server, &main, section);
    assert_eq!(defs[0].0, "article.cls", "\\section is assigned by the class: {defs:?}");
    server.shutdown();
}

#[test]
fn a_reference_leads_to_its_label_with_an_output_directory() {
    let mut f = fixture_with(DOC, &[], json!({"debounceMs": 10, "outputDirectory": "out"}));
    let (label, _) = find(DOC, r"\label{sec:intro}", 0, 0);
    let found = definitions(&mut f.server, &f.main, find(DOC, r"\ref{sec:intro}", 0, 7));
    assert_eq!(found.iter().map(|(file, line, _)| (file.as_str(), *line)).collect::<Vec<_>>(), [("main.tex", label)]);
}

#[test]
fn hover_shows_the_meaning_in_force_and_what_was_typeset() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let text = hover(&mut server, &main, find(DOC, "\\vect{x}", 0, 2));
    assert!(text.contains("\\vect=\\long macro:#1->\\mathbf {#1}"), "{text}");
    let text = hover(&mut server, &main, find(DOC, "\\my@helper", 0, 3));
    assert!(text.contains("\\my@helper=macro:->help"), "@ is a letter there: {text}");
    let text = hover(&mut server, &main, find(DOC, "\\ref{sec:intro}", 0, 7));
    assert!(text.contains("\\r@sec:intro=macro:->{1}{1}"), "{text}");
    assert!(text.contains("Typeset: 1"), "the reference's real number: {text}");
    let text = hover(&mut server, &main, find(DOC, "\\vect{x} +", 0, 9));
    assert!(text.contains("data:image/svg+xml;base64,"), "a formula shows its rendering: {text}");
    let text = hover(&mut server, &main, find(DOC, "\\cite{knuth84}", 0, 8));
    assert!(text.contains("Knuth"), "{text}");
    server.shutdown();
}

#[test]
fn completion_offers_what_is_defined_at_the_cursor() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let names = labels(&server.request("textDocument/completion", at(&main, find(DOC, "\\vect{x}", 0, 3))));
    assert!(names.contains(&"\\vect".to_string()), "{names:?}");
    assert!(!names.iter().any(|n| n.contains('@')), "@ is not a letter in the document body");
    let names = labels(&server.request("textDocument/completion", at(&main, find(DOC, "\\ref{sec:intro}", 0, 6))));
    assert!(names.contains(&"sec:intro".to_string()) && names.contains(&"mem:deep".to_string()), "{names:?}");
    assert!(!names.contains(&"knuth84".to_string()), "{names:?}");
    let names = labels(&server.request("textDocument/completion", at(&main, find(DOC, "\\begin{note}", 0, 8))));
    for env in ["note", "itemize", "document"] {
        assert!(names.contains(&env.to_string()), "{env} in {names:?}");
    }
    assert!(!names.contains(&"vect".to_string()), "\\vect has no \\endvect: {names:?}");
    let names = labels(&server.request("textDocument/completion", at(&main, find(DOC, "\\cite{knuth84}", 0, 6))));
    assert!(names.contains(&"lamport86".to_string()), "an uncited .bib key: {names:?}");

    let line = find(DOC, "\\undefinedthing", 0, 0).0;
    server.change(&main, 4, insert(line, 0, "Again \\ref{ and \\pageref{\n"));
    let names = labels(&server.request("textDocument/completion", at(&main, (line, 11))));
    assert!(names.contains(&"sec:intro".to_string()), "a brace group still being typed: {names:?}");
    let names = labels(&server.request("textDocument/completion", at(&main, (line, 26))));
    assert!(
        names.contains(&"sec:intro".to_string()),
        "\\pageref, never called, builds r@ in its definition: {names:?}"
    );
    assert!(!names.iter().any(|n| n.starts_with('@')), "only the document's labels: {names:?}");
    server.shutdown();
}

#[test]
fn diagnostics_come_from_the_run_at_their_source() {
    let Fixture { _dir, main, server, .. } = fixture();
    let diagnostics = server.diagnostics[&uri(&main)].as_array().unwrap().clone();
    let error = diagnostics.iter().find(|d| d["severity"] == 1).expect("an error");
    assert!(error["message"].as_str().unwrap().starts_with("Undefined control sequence."), "{error}");
    assert_eq!(error["range"]["start"]["line"], find(DOC, "\\undefinedthing", 0, 0).0);
    assert!(diagnostics.iter().all(|d| !d["message"].as_str().unwrap().is_empty()), "clients reject empty messages");
    server.shutdown();
}

#[test]
fn structure_symbols_folding_links_and_hints() {
    let Fixture { _dir, main, bib, mut server } = fixture();
    let symbols = server.request("textDocument/documentSymbol", document(&main));
    let names = names_of(&symbols);
    assert!(names.contains(&"1 Intro".to_string()), "{names:?}");
    let intro = symbols.as_array().unwrap().iter().find(|s| s["name"] == "1 Intro").unwrap();
    let within = names_of(&intro["children"]);
    assert!(within.contains(&"1.1 Details".to_string()), "{intro}");
    assert!(within.contains(&"\\begin{note}".to_string()), "{intro}");
    assert!(names.contains(&"\\vect".to_string()) && names.contains(&"\\bang".to_string()), "{names:?}");
    assert!(!names.contains(&"\\label".to_string()), "{names:?}");

    let folds = server.request("textDocument/foldingRange", document(&main));
    let note = find(DOC, "\\begin{note}", 0, 0).0;
    assert!(folds.as_array().unwrap().iter().any(|f| f["startLine"] == note), "{folds}");

    let links = server.request("textDocument/documentLink", document(&main));
    let targets: Vec<&str> = links.as_array().unwrap().iter().map(|l| l["target"].as_str().unwrap()).collect();
    assert!(targets.iter().any(|t| t.ends_with("amsmath.sty")), "{targets:?}");

    let range = json!({"start": {"line": 0, "character": 0}, "end": {"line": 40, "character": 0}});
    let hints = server.request("textDocument/inlayHint", json!({"textDocument": {"uri": uri(&main)}, "range": range}));
    let hints: Vec<&str> = hints.as_array().unwrap().iter().map(|h| h["label"].as_str().unwrap()).collect();
    assert!(hints.iter().any(|h| h.contains("\\c@section=1") && h.contains("p.1")), "{hints:?}");

    let entries = server.request("textDocument/documentSymbol", document(&bib));
    assert_eq!(names_of(&entries), ["knuth84", "lamport86"]);

    let tokens = server.request("textDocument/semanticTokens/full", document(&main));
    assert!(tokens["data"].as_array().unwrap().len() > 100, "{tokens}");
    server.shutdown();
}

#[test]
fn references_and_rename_cover_written_and_built_names() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let vect = find(DOC, "\\vect{x}", 0, 2);
    let refs = references(&mut server, &main, vect);
    assert_eq!(refs.as_array().unwrap().len(), 3, "the definition, the \\let and the use: {refs}");

    let edit = rename(&mut server, &main, vect, "tensor");
    let edits = edit["changes"][uri(&main)].as_array().unwrap();
    assert_eq!(edits.len(), 3, "{edit}");
    assert!(edits.iter().all(|e| e["newText"] == "tensor"));

    let refused = server.request_reply("textDocument/prepareRename", at(&main, find(DOC, "\\built.", 0, 2)));
    assert!(refused["error"]["message"].as_str().unwrap().contains("\\csname"), "{refused}");

    let edit = rename(&mut server, &main, find(DOC, "\\ref{sec:intro}", 0, 7), "sec:start");
    let edits = edit["changes"][uri(&main)].as_array().unwrap();
    assert_eq!(edits.len(), 2, "the \\ref and the \\label: {edit}");
    server.shutdown();
}

const LABELLED: &str = r"\documentclass{article}
\usepackage{amsmath}
\usepackage{hyperref}
\usepackage[capitalise]{cleveref}
\newtheorem{theorem}{Theorem}
\begin{document}
\section{One}\label{sec:one}
See \ref{sec:one} and \autoref{sec:one}.
\begin{theorem}\label{thm}
Text.
\end{theorem}
By \cref{thm,eq:sum} and \eqref{eq:sum2}.
\begin{align}
a &= b \label{eq:sum} \\
c &= d \label{eq:sum2}
\end{align}
\end{document}
";

fn lines_of(references: &Value) -> Vec<u64> {
    let mut lines: Vec<u64> =
        references.as_array().unwrap().iter().map(|l| l["range"]["start"]["line"].as_u64().unwrap()).collect();
    lines.sort_unstable();
    lines
}

#[test]
fn a_label_and_its_references_find_each_other() {
    for options in [json!({"debounceMs": 10}), json!({"debounceMs": 10, "outputDirectory": "out"})] {
        let Fixture { _dir, main, mut server, .. } = fixture_with(LABELLED, &[], options);
        let label = |key: &str| find(LABELLED, &format!("\\label{{{key}}}"), 0, 8);
        for (key, reference, expected) in [
            ("sec:one", find(LABELLED, "\\autoref{sec:one}", 0, 10), vec![6, 7, 7]),
            ("thm", find(LABELLED, "\\cref{thm", 0, 7), vec![8, 11]),
            ("thm", find(LABELLED, "\\cref{thm", 0, 9), vec![8, 11]),
            ("eq:sum", find(LABELLED, "eq:sum}", 0, 0), vec![11, 13]),
            ("eq:sum", find(LABELLED, "eq:sum}", 0, 5), vec![11, 13]),
            ("eq:sum2", find(LABELLED, "\\eqref{eq:sum2}", 0, 8), vec![11, 14]),
        ] {
            assert_eq!(lines_of(&references(&mut server, &main, reference)), expected, "from a reference to {key}");
            assert_eq!(lines_of(&references(&mut server, &main, label(key))), expected, "from the label {key}");
            let mut params = at(&main, label(key));
            params["context"] = json!({"includeDeclaration": false});
            let only_uses = server.request("textDocument/references", params);
            assert_eq!(lines_of(&only_uses).len(), expected.len() - 1, "without the label {key}: {only_uses}");
        }
        let edit = rename(&mut server, &main, label("eq:sum"), "eq:total");
        assert_eq!(edit["changes"][uri(&main)].as_array().unwrap().len(), 2, "the label and its \\cref: {edit}");
        server.shutdown();
    }
}

#[test]
fn signature_help_counts_arguments_from_the_parameter_text() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let help = server.request("textDocument/signatureHelp", at(&main, find(DOC, "\\remember{deep}", 0, 10)));
    assert_eq!(help["signatures"][0]["label"], "\\remember#1", "{help}");
    assert_eq!(help["activeParameter"], 0);
    server.shutdown();
}

const CALLS: &str = r"\documentclass{article}
\newcommand{\pair}[2]{(#1, #2)}
\newcommand{\optional}[2][x]{(#1, #2)}
\def\bracketed[#1]#2{(#1, #2)}
\DeclareRobustCommand{\robust}[2]{(#1, #2)}
\begin{document}
%
\end{document}
";

/// The macro whose parameters are shown at each `|` in `line`, a line of a document that was
/// built with it, and the number of the parameter in force.
fn signatures(line: &str) -> Vec<String> {
    let text = CALLS.replace("%", &line.replace('|', ""));
    let Fixture { _dir, main, mut server, .. } = fixture_of(&text, &[]);
    let cursors = line.match_indices('|').enumerate().map(|(n, (at, _))| (at - n) as u32);
    let shown = cursors
        .map(|column| {
            let help = server.request("textDocument/signatureHelp", at(&main, (6, column)));
            let Some(label) = help["signatures"][0]["label"].as_str() else {
                assert_eq!(help, Value::Null);
                return String::new();
            };
            assert_eq!(help["activeParameter"], help["signatures"][0]["activeParameter"], "{help}");
            let active = help["activeParameter"].as_u64().unwrap() as usize;
            let place = &help["signatures"][0]["parameters"][active]["label"];
            let [from, to] = [0, 1].map(|i| place[i].as_u64().unwrap() as usize);
            assert_eq!(label[from..to], format!("#{}", active + 1), "{help}");
            format!("{} {}", label.split(['#', '[']).next().unwrap(), active + 1)
        })
        .collect();
    server.shutdown();
    shown
}

#[test]
fn signature_help_ends_with_the_last_argument() {
    for (line, expected) in [
        (
            "\\pair|{|a|}|{|b|}| and| {more|}",
            &["", "\\pair 1", "\\pair 1", "\\pair 2", "\\pair 2", "\\pair 2", "", "", ""][..],
        ),
        ("\\pair{\\pair{a}|{b|}|}|{\\relax{c}|}|", &["\\pair 2", "\\pair 2", "\\pair 1", "\\pair 2", "\\pair 2", ""]),
        ("\\bracketed[|a|]|{b|}|", &["\\bracketed 1", "\\bracketed 1", "\\bracketed 2", "\\bracketed 2", ""]),
        ("\\robust{a|}|{b}|", &["\\robust 1", "\\robust 2", ""]),
        ("$\\frac{a|}|{\\pair{b}|{c}|}|$", &["\\frac 1", "\\frac 2", "\\pair 2", "\\frac 2", ""]),
        ("\\pair{\\optional[a|]{b|}|}|{c}|", &["\\pair 1", "\\pair 1", "\\pair 1", "\\pair 2", ""]),
    ] {
        assert_eq!(signatures(line), expected, "{line}");
    }
}

#[test]
fn turning_the_language_features_off_leaves_document_sync_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, _) = Server::start(&root, json!({"debounceMs": 10, "languageFeatures": false}));
    server.shutdown();
}

const TYPED: &str = r"\documentclass{article}
\usepackage{local}
\begin{document}
\section{One}\label{sec:one}
See \ref{sec:one}, $\alpha$ and \cite{knuth84, lamport86}.
\begin{itemize}
\item \localcommand{x}
\end{itemize}
\end{document}
";

#[test]
fn completion_knows_what_the_line_above_read() {
    let mut fixture = fixture_of(TYPED, &[("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n\\relax\n")]);
    let items = complete_typed(&mut fixture, TYPED, "\\begin{document}", "\\loc");
    assert_eq!(item(&items, "\\localcommand")["textEdit"]["newText"], "\\localcommand{$1}");
    fixture.server.shutdown();
}

#[test]
fn completion_replaces_only_what_is_being_typed() {
    let mut fixture = fixture_of(TYPED, &[("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n")]);
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\cite{knuth84, lam");
    assert_eq!(edit_of(item(&items, "lamport86")), (15, 18, "lamport86"), "one item of the list");
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\cite{knu|x, lamport86}");
    assert_eq!(edit_of(item(&items, "knuth84")), (6, 10, "knuth84"));
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\emph{See \\ref{| for more}");
    assert_eq!(edit_of(item(&items, "sec:one")), (15, 15, "sec:one"), "the text after an unclosed brace stays");
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\| {x}");
    assert_eq!(edit_of(item(&items, "\\alpha")).1, 1, "the space after a lone backslash stays");
    fixture.server.shutdown();
}

#[test]
fn completion_offers_math_commands_in_a_formula_not_built_yet() {
    let mut fixture = fixture_of(TYPED, &[("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n")]);
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "$\\alp");
    item(&items, "\\alpha");
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\");
    let sort = |label: &str| item(&items, label)["sortText"].as_str().unwrap().to_string();
    assert!(sort("\\section") < sort("\\alpha"), "outside a formula they come last");
    fixture.server.shutdown();
}

#[test]
fn completing_an_environment_adds_its_end_unless_it_has_one() {
    let mut fixture = fixture_of(TYPED, &[("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n")]);
    let items = complete_typed(&mut fixture, TYPED, "See", "\\begin{enu|}");
    assert_eq!(edit_of(item(&items, "enumerate")), (7, 11, "enumerate}\n\t$0\n\\\\end{enumerate}"));
    let Fixture { main, server, .. } = &mut fixture;
    let within = find(TYPED, "itemize}", 0, 2);
    let items = server.request("textDocument/completion", at(main, within));
    assert_eq!(edit_of(item(items.as_array().unwrap(), "enumerate")), (7, 14, "enumerate"));
    fixture.server.shutdown();
}

#[test]
fn completion_offers_packages_classes_and_files() {
    let local = [("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n"), ("other.sty", "\\relax\n")];
    let mut fixture = fixture_of(TYPED, &local);
    let items = complete_typed(&mut fixture, TYPED, "\\begin{document}", "\\usepackage{local,o");
    assert_eq!(edit_of(item(&items, "other")), (18, 19, "other"));
    let items = complete_typed(&mut fixture, TYPED, "\\begin{document}", "\\documentclass{boo");
    item(&items, "book");
    fixture.server.shutdown();
}

#[test]
fn a_label_typed_since_the_build_is_offered_and_a_citation_shows_its_entry() {
    let mut fixture = fixture_of(TYPED, &[("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n")]);
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\label{sec:new} \\ref{");
    item(&items, "sec:one");
    item(&items, "sec:new");
    let items = complete_typed(&mut fixture, TYPED, "\\begin{itemize}", "\\cite{");
    let knuth = item(&items, "knuth84");
    assert_eq!(knuth["detail"], "Donald E. Knuth. The \\TeXbook. (1984)");
    assert!(knuth["filterText"].as_str().unwrap().starts_with("knuth84 Donald"), "{knuth}");
    fixture.server.shutdown();
}

#[test]
fn an_argument_has_one_definition() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let environment = definitions(&mut server, &main, find(DOC, "\\begin{note}", 0, 8));
    assert_eq!(environment, [("main.tex".to_string(), find(DOC, "\\newenvironment{note}", 0, 0).0, 0)]);
    let document = definitions(&mut server, &main, find(DOC, "\\begin{document}", 0, 10));
    assert_eq!(document.len(), 1, "{document:?}");
    let package = definitions(&mut server, &main, find(DOC, "\\usepackage{amsmath}", 0, 14));
    assert_eq!(package, [("amsmath.sty".to_string(), 0, 0)]);
    let label = definitions(&mut server, &main, find(DOC, "\\label{sec:intro}", 0, 8));
    assert_eq!(label.iter().map(|l| l.1).collect::<Vec<_>>(), [find(DOC, "\\label{sec:intro}", 0, 0).0]);
    server.shutdown();
}

#[test]
fn rename_is_refused_where_it_would_break_the_document() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let mut refusal = |position, new_name: &str| {
        let mut params = at(&main, position);
        params["newName"] = json!(new_name);
        let reply = server.request_reply("textDocument/rename", params);
        reply["error"]["message"].as_str().unwrap_or_else(|| panic!("renamed: {reply}")).to_string()
    };
    for command in ["\\usepackage", "\\documentclass", "\\section", "\\begin"] {
        let why = refusal(find(DOC, command, 0, 2), "other");
        assert!(why.contains("the document itself defines") || why.contains("\\csname"), "{command}: {why}");
    }
    let vect = find(DOC, "\\vect{x}", 0, 2);
    assert!(refusal(vect, "section").contains("already defined"));
    assert!(refusal(vect, "two words").contains("letters"));
    let deep = refusal(find(DOC, "\\ref{mem:deep}", 0, 8), "mem:other");
    assert!(deep.contains("from other text"), "\\remember{{deep}} makes the label: {deep}");
    let taken = refusal(find(DOC, "\\ref{sec:intro}", 0, 7), "mem:deep");
    assert!(taken.contains("already defined"), "{taken}");
    server.shutdown();
}

#[test]
fn renaming_a_label_leaves_the_files_tex_wrote_alone() {
    let aux = "\\relax\n\\newlabel{sec:one}{{1}{1}}\n";
    let local = [("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n"), ("main.aux", aux)];
    let mut fixture = fixture_of(TYPED, &local);
    let Fixture { main, server, .. } = &mut fixture;
    let edit = rename(server, main, find(TYPED, "\\label{sec:one}", 0, 8), "sec:first");
    let changes = edit["changes"].as_object().unwrap();
    assert_eq!(changes.keys().collect::<Vec<_>>(), [uri(main).as_str()], "{edit}");
    assert_eq!(changes[uri(main).as_str()].as_array().unwrap().len(), 2, "the \\label and the \\ref: {edit}");
    fixture.server.shutdown();
}

#[test]
fn a_symbol_holds_its_name() {
    let Fixture { _dir, main, mut server, .. } = fixture_of(
        "\\documentclass{article}\n\\begin{document}\n\\section{One}\n\\section{Two}\nText.\n\\end{document}",
        &[],
    );
    let symbols = server.request("textDocument/documentSymbol", document(&main));
    let place = |p: &Value| (p["line"].as_u64().unwrap(), p["character"].as_u64().unwrap());
    let mut stack = symbols.as_array().unwrap().clone();
    assert!(!stack.is_empty());
    while let Some(s) = stack.pop() {
        let (range, name) = (&s["range"], &s["selectionRange"]);
        assert!(place(&range["start"]) <= place(&name["start"]) && place(&name["end"]) <= place(&range["end"]), "{s}");
        stack.extend(s["children"].as_array().cloned().unwrap_or_default());
    }
    server.shutdown();
}

#[test]
fn an_argument_within_thousands_of_names_is_answered_quickly() {
    let text = r"\documentclass{article}
\newcount\n
\newcommand{\many}[1]{\n=0 \loop\ifnum\n<20000 \expandafter\def\csname #1\number\n\endcsname{}\advance\n by 1 \repeat}
\begin{document}
\many{frame}
\end{document}
";
    let Fixture { _dir, main, mut server, .. } = fixture_of(text, &[]);
    let argument = find(text, "\\many{frame}", 0, 8);
    let started = std::time::Instant::now();
    assert!(hover(&mut server, &main, argument).contains("\\frame0"));
    assert_eq!(definitions(&mut server, &main, argument).len(), 1);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    server.shutdown();
}

#[test]
fn a_document_without_faults_has_no_diagnostics() {
    let text = r"\documentclass{article}
\usepackage{amsmath}
\typeout{Reading the first chapter}
\message{(done)}
\begin{document}
\section{One}\label{sec:one}
See \ref{sec:one}.
\end{document}
";
    let Fixture { _dir, main, mut server, .. } = fixture_of(text, &[]);
    server.request("fastex/preview", json!(null));
    assert_eq!(server.diagnostics.get(&uri(&main)).cloned().unwrap_or(json!([])), json!([]));

    let line = find(text, "See", 0, 0).0;
    server.change(&main, 4, insert(line, 0, "\\ref{sec:two}"));
    let published = server.wait_for_diagnostics(&main);
    let diagnostics = published.as_array().unwrap();
    let undefined = diagnostics
        .iter()
        .find(|d| d["range"]["start"]["line"] == line)
        .unwrap_or_else(|| panic!("no warning at the \\ref in {diagnostics:?}"));
    assert_eq!(undefined["severity"], 2, "{undefined}");
    assert!(undefined["message"].as_str().unwrap().contains("sec:two"), "{undefined}");
    server.shutdown();
}

/// A figure whose source is written to a file and read back at the end, as
/// packages that collect figures do it.
const COLLECTED: &str = r"\documentclass{article}
\newwrite\figures
\newcommand{\collect}[1]{\immediate\write\figures{\detokenize{#1}}}
\begin{document}
\immediate\openout\figures=\jobname.fig
See \ref{fig:one}.
\collect{\refstepcounter{figure}\label{fig:one}}
\immediate\closeout\figures
\input{\jobname.fig}
\end{document}
";

#[test]
fn a_label_read_back_from_a_file_is_renamed_in_the_source() {
    let Fixture { _dir, main, mut server, .. } = fixture_of(COLLECTED, &[]);
    let reference = find(COLLECTED, "\\ref{fig:one}", 0, 7);
    let label = find(COLLECTED, "\\label{fig:one}", 0, 0);
    assert_eq!(definitions(&mut server, &main, reference), [("main.tex".to_string(), label.0, label.1)]);
    let edit = rename(&mut server, &main, reference, "fig:first");
    let changes = edit["changes"].as_object().unwrap();
    assert_eq!(changes.keys().collect::<Vec<_>>(), [uri(&main).as_str()], "{edit}");
    assert_eq!(changes[uri(&main).as_str()].as_array().unwrap().len(), 2, "{edit}");
    server.shutdown();
}

#[test]
fn internal_names_of_the_class_are_not_offered_as_environments_or_labels() {
    let class =
        "\\LoadClass{article}\n\\newcommand{\\headline}{\\global\\expandafter\\def\\csname r@head\\endcsname{x}}\n";
    let text = TYPED.replace("{article}", "{own}").replace("\\section{One}", "\\headline\\section{One}");
    let mut fixture = fixture_of(&text, &[("local.sty", "\\newcommand{\\localcommand}[1]{#1}\n"), ("own.cls", class)]);
    let items = complete_typed(&mut fixture, &text, "\\begin{itemize}", "\\ref{");
    assert_eq!(items.iter().map(|i| &i["label"]).collect::<Vec<_>>(), ["sec:one"]);
    let items = complete_typed(&mut fixture, &text, "\\begin{itemize}", "\\begin{");
    item(&items, "itemize");
    assert!(!items.iter().any(|i| i["label"].as_str().unwrap().contains('@')), "{items:?}");
    fixture.server.shutdown();
}

/// A command that writes what follows it to a file line by line and then reads it
/// back, as environments that allow verbatim text inside do.
const COPYING: &str = r"\documentclass{article}
\newwrite\body
\makeatletter
\newcommand{\nextline}{}
\begingroup\catcode`\^^M=13 \gdef\copylines{\catcode`\^^M=13 \let\do\@makeother\dospecials\nextline}%
\gdef\nextline#1^^M{\def\typed{#1}\ifx\typed\ending\endgroup\expandafter\readback\else\immediate\write\body{#1}\expandafter\nextline\fi}%
\endgroup
{\catcode`\|=0 \catcode`\\=12 |gdef|ending{\endlater}}
\newcommand{\later}{\immediate\openout\body=\jobname.body \begingroup\copylines}
\newcommand{\readback}{\immediate\closeout\body\input{\jobname.body}}
\makeatother
\begin{document}
\later
First line
\newcommand{\inner}{x}
\begin{itemize}
\item one
\end{itemize}
\endlater
\end{document}
";

#[test]
fn a_body_that_is_written_and_read_back_is_completed_as_what_it_was_read_back_as() {
    let mut fixture = fixture_of(COPYING, &[]);
    let (line, _) = find(COPYING, "\\item one", 0, 0);
    let Fixture { main, server, .. } = &mut fixture;
    let shown = server.request(
        "textDocument/completion",
        json!({"textDocument": {"uri": uri(main)}, "position": {"line": line, "character": 3}}),
    );
    item(shown.as_array().unwrap(), "\\item");
    let items = complete_typed(&mut fixture, COPYING, "\\item one", "\\inn");
    item(&items, "\\inner");
    fixture.server.shutdown();
}

#[test]
fn a_run_that_stops_early_gives_its_error_and_leaves_the_answers_as_they_were() {
    let text = r"\documentclass{article}
\begin{document}
\section{One}\label{sec:one}
Some words.

\section{Two}\label{sec:two}
\begin{quote}
See \ref{sec:one}.
\end{quote}
\end{document}
";
    let mut fixture = fixture_of(text, &[]);
    let (line, _) = find(text, "Some words", 0, 0);
    fixture.server.change(&fixture.main, 4, insert(line, 0, "\\textbf{"));
    let diagnostics = fixture.server.wait_for_diagnostics(&fixture.main);
    let error = &diagnostics[0];
    assert_eq!(error["severity"], 1, "{diagnostics}");
    assert_eq!(error["range"]["start"]["line"], line, "{diagnostics}");
    assert!(error["message"].as_str().unwrap().contains("File ended while scanning"), "{diagnostics}");

    let broken = text.replace("Some words", "\\textbf{Some words");
    let items = complete_typed(&mut fixture, &broken, "See ", "\\ref{");
    assert_eq!(items.iter().map(|i| &i["label"]).collect::<Vec<_>>(), ["sec:one", "sec:two"]);
    let items = complete_typed(&mut fixture, &broken, "See ", "\\begin{");
    item(&items, "quote");
    assert!(!items.iter().any(|i| i["label"] == "ref"), "{} environments", items.len());

    fixture.server.change(&fixture.main, 40, json!([{"text": text}]));
    loop {
        let diagnostics = fixture.server.wait_for_diagnostics(&fixture.main);
        if diagnostics == json!([]) {
            break;
        }
        let text = diagnostics[0]["message"].as_str().unwrap();
        assert!(text.contains("File ended while scanning"), "no warning about labels: {diagnostics}");
    }
    fixture.server.shutdown();
}

#[test]
fn a_box_warning_far_behind_an_added_line_is_shown_at_its_new_line() {
    let paragraphs = "Some words that make a paragraph.\n\n".repeat(30);
    let text = format!(
        "\\documentclass{{article}}\n\\begin{{document}}\n{paragraphs}\\hbox to 99pt{{apart}}\n\n{paragraphs}\\end{{document}}\n"
    );
    let mut fixture = fixture_of(&text, &[]);
    let (warned, _) = find(&text, "\\hbox", 0, 0);
    let place = |diagnostics: &Value| {
        assert_eq!(diagnostics.as_array().unwrap().len(), 1, "{diagnostics}");
        (diagnostics[0]["range"]["start"]["line"].clone(), diagnostics[0]["message"].as_str().unwrap().to_string())
    };
    fixture.server.logs.clear();
    for (version, added) in [(4, 1), (5, 2)] {
        fixture.server.change(&fixture.main, version, insert(4, 0, "An added line.\n"));
        fixture.server.wait_for_index();
        let (line, message) = place(&fixture.server.wait_for_diagnostics(&fixture.main));
        assert_eq!(line, warned + added, "{message}");
        assert!(message.ends_with(&format!("detected at line {}", warned + added + 1)), "{message}");
    }
    let cut_off = fixture.server.logs.iter().filter(|l| l.contains("cut off after")).count();
    assert!(cut_off >= 2, "{:?}", fixture.server.logs);
    fixture.server.shutdown();
}

#[test]
fn sections_read_back_into_the_pdf_outline_are_symbols_of_their_source() {
    let text = r"\documentclass{article}
\usepackage{amsmath}
\usepackage{hyperref}
\begin{document}
\section{Zebra crossings: \(x\)}
\begin{align}
a &= b
\end{align}
\subsection{Größe}
Text.
\section{Two}
\end{document}
";
    let Fixture { _dir, main, mut server, .. } = fixture_of(text, &[]);
    let symbols = server.request("textDocument/documentSymbol", document(&main));
    let sections: Vec<(&str, u64)> = symbols
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == 2)
        .map(|s| (s["name"].as_str().unwrap(), s["range"]["start"]["line"].as_u64().unwrap()))
        .collect();
    assert_eq!(sections, [("Zebra crossings: x", 4), ("Two", 10)], "{symbols}");
    let within: Vec<&str> =
        symbols[0]["children"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(within, ["\\begin{align}", "Größe"], "{symbols}");
    server.shutdown();
}

#[test]
fn numbered_sections_are_symbols_beside_displays_that_restore_counters() {
    let text = r"\documentclass{article}
\usepackage{amsmath}
\begin{document}
\section{One}
\section{Two}
\begin{align}
a &= b \\
c &= d
\end{align}
\section{Three}
\end{document}
";
    let Fixture { _dir, main, mut server, .. } = fixture_of(text, &[]);
    let symbols = server.request("textDocument/documentSymbol", document(&main));
    let names = names_of(&symbols);
    for section in ["1 One", "2 Two", "3 Three"] {
        assert!(names.contains(&section.to_string()), "{names:?}");
    }
    server.shutdown();
}

#[test]
fn a_citation_is_defined_by_its_entry_however_often_it_is_cited() {
    let text = r"\documentclass{article}
\begin{document}
Text \cite{knuth84}.
And again \cite{knuth84}.
\bibliographystyle{plain}
\bibliography{refs}
\end{document}
";
    let Fixture { _dir, main, mut server, .. } = fixture_of(text, &[]);
    for occurrence in [0, 1] {
        let (line, column) = find(text, "\\cite{knuth84}", occurrence, 7);
        let found = definitions(&mut server, &main, (line, column));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, "refs.bib", "{found:?}");
    }
    server.shutdown();
}

#[test]
fn a_label_inside_a_display_collected_before_it_is_typeset_is_defined_and_renamed_there() {
    let text = r"\documentclass{article}
\usepackage{amsmath}
\begin{document}
\begin{align}
a &= b \label{eq:a} \\
c &= d \label{eq:c}
\end{align}
See \ref{eq:c}.
\end{document}
";
    let Fixture { _dir, main, mut server, .. } = fixture_of(text, &[]);
    let reference = find(text, "\\ref{eq:c}", 0, 6);
    let label = find(text, "\\label{eq:c}", 0, 0);
    assert_eq!(definitions(&mut server, &main, reference), [("main.tex".to_string(), label.0, label.1)]);
    let edit = rename(&mut server, &main, reference, "eq:last");
    assert_eq!(edit["changes"][uri(&main).as_str()].as_array().unwrap().len(), 2, "{edit}");
    server.shutdown();
}

#[test]
fn a_reference_in_the_preamble_finds_the_label_and_a_half_typed_one_keeps_its_candidates() {
    let text = r"\documentclass{article}
\newcommand{\foot}{Page of \pageref{last}}
\begin{document}
Text.

Words.

\label{last}
\end{document}
";
    let mut fixture = fixture_of(text, &[]);
    let Fixture { main, server, .. } = &mut fixture;
    let label = find(text, "\\label{last}", 0, 0);
    let reference = find(text, "\\pageref{last}", 0, 10);
    assert_eq!(definitions(server, main, reference), [("main.tex".to_string(), label.0, label.1)]);

    let (line, _) = find(text, "Words", 0, 0);
    server.change(main, 4, insert(line, 0, "\\ref{\n\n"));
    server.wait_for_diagnostics(main);
    let items = server.request("textDocument/completion", at(main, (line, 5)));
    assert_eq!(items.as_array().unwrap().iter().map(|i| &i["label"]).collect::<Vec<_>>(), ["last"]);
    fixture.server.shutdown();
}

#[test]
fn a_frame_that_is_written_and_read_back_belongs_to_the_source() {
    let text = r"\documentclass{beamer}
\begin{document}
\begin{frame}{Plain}
\label{plain}
\end{frame}
\begin{frame}[fragile]{Listing}
\verb|x_y| and \undefinedhere{} \cite{knuth84}
\begin{itemize}
\item one
\end{itemize}
\end{frame}
\bibliography{refs}
\end{document}
";
    let mut fixture = fixture_of(text, &[]);
    let error = find(text, "\\undefinedhere", 0, 0);
    let diagnostics = fixture.server.diagnostics[&uri(&fixture.main)].as_array().unwrap().clone();
    let undefined = diagnostics.iter().find(|d| d["severity"] == 1).unwrap_or_else(|| panic!("{diagnostics:?}"));
    assert_eq!(undefined["range"]["start"]["line"], error.0, "{undefined}");
    let items = complete_typed(&mut fixture, text, "\\item one", "\\cite{");
    item(&items, "lamport86");
    fixture.server.shutdown();
}

#[test]
fn a_citation_command_not_used_yet_offers_the_keys_its_variants_take() {
    let text = r"\documentclass{article}
\makeatletter
\newcommand{\cited}[1]{\@ifundefined{b@#1}{?}{\csname b@#1\endcsname}}
\newcommand{\citeround}{\begingroup\leavevmode\@ifstar{\finish(}{\finish(}}
\newcommand{\citesquare}{\begingroup\leavevmode\@ifstar{\finish[}{\finish[}}
\newcommand{\finish}[2]{#1\cited{#2}\endgroup}
\makeatother
\begin{document}
Text \citeround{knuth84}.

Words.
\nocite{knuth84}
\bibliographystyle{plain}
\bibliography{refs}
\end{document}
";
    let mut fixture = fixture_of(text, &[]);
    let items = complete_typed(&mut fixture, text, "Words", "\\citesquare{");
    item(&items, "lamport86");
    let items = complete_typed(&mut fixture, text, "Words", "\\textbf{");
    assert!(!items.iter().any(|i| i["label"] == "lamport86"), "{items:?}");
    fixture.server.shutdown();
}

#[test]
fn hovering_a_closing_brace_on_a_line_of_its_own_marks_the_whole_argument() {
    let text = "\\documentclass{article}\n\\begin{document}\n\\textbf{Bold words\n  }\n\\end{document}\n";
    let mut fixture = fixture_of(text, &[]);
    let main = fixture.main.clone();
    let mut marked = |needle| {
        let answer = fixture.server.request("textDocument/hover", at(&main, find(text, needle, 0, 0)));
        let range = &answer["range"];
        (range["start"]["line"].as_u64().unwrap(), range["end"]["line"].as_u64().unwrap())
    };
    assert_eq!(marked("words"), (2, 2));
    assert_eq!(marked("}\n\\end"), (2, 3));
    fixture.server.shutdown();
}

#[test]
fn a_switch_is_not_renamed_without_the_commands_that_set_it() {
    let text = "\\documentclass{article}\n\\newif\\ifdraft\n\\newif\\ifunused\n\\newcommand{\\own}[1][x]{(#1)}\n\\drafttrue\n\\begin{document}\n\\ifdraft Draft \\own.\\fi\n\\end{document}\n";
    let mut fixture = fixture_of(text, &[]);
    let main = fixture.main.clone();
    let mut reply = |needle| {
        let mut params = at(&main, find(text, needle, 0, 2));
        params["newName"] = json!("other");
        fixture.server.request_reply("textDocument/rename", params)
    };
    let refused = reply("\\ifdraft Draft");
    assert!(refused["error"]["message"].as_str().is_some_and(|m| m.contains("\\drafttrue")), "{refused}");
    for renamed in ["\\ifunused", "\\own."] {
        let answer = reply(renamed);
        assert!(answer["result"]["changes"].is_object(), "{renamed}: {answer}");
    }
    fixture.server.shutdown();
}

fn tokens(server: &mut Server, main: &Path) -> Value {
    server.request("textDocument/semanticTokens/full", document(main))["data"].take()
}

#[test]
fn tokens_after_many_edits_are_those_of_a_server_that_saw_only_the_last_text() {
    let sensitive = r"\iffalse \one@two |three $x_1$ \fi % \relax";
    let paragraph = format!("Some words. {sensitive}\n\n");
    let begin = "\\documentclass{article}\n\\begin{document}\n";
    let mut lines: Vec<String> =
        format!("{begin}{}\\end{{document}}\n", paragraph.repeat(8)).lines().map(str::to_string).collect();
    let text = |lines: &[String]| lines.join("\n") + "\n";
    let added = [
        r"\catcode`\@=11",
        r"\catcode`\|=0",
        r"\catcode`\%=12",
        r"\catcode`\_=11 Some words. \catcode`\_=8",
        r"\catcode`\@=12 \catcode`\|=12 \catcode`\%=14",
        r"More words. \iffalse \one@two |three \fi",
    ];
    let mut fixture = fixture_of(&text(&lines), &[]);
    let main = fixture.main.clone();
    let mut chosen = 7;
    let mut any_of = |n: usize| {
        chosen = (chosen * 1103515245 + 12345) % (1 << 31);
        (chosen >> 16) % n
    };
    let mut seen = Vec::new();
    for edit in 0..12 {
        let line = 3 + any_of(lines.len() - 4);
        let end = |line, character| json!({"line": line, "character": character});
        let (range, new) = if edit % 3 == 2 {
            lines.remove(line);
            (json!({"start": end(line, 0), "end": end(line + 1, 0)}), String::new())
        } else {
            let added = added[any_of(added.len())];
            lines.insert(line, added.to_string());
            (json!({"start": end(line, 0), "end": end(line, 0)}), format!("{added}\n"))
        };
        fixture.server.change(&main, edit + 4, json!([{"range": range, "text": new}]));
        tokens(&mut fixture.server, &main);
        if edit % 2 == 1 {
            fixture.server.wait_for_index();
            tokens(&mut fixture.server, &main);
        }
        if edit % 6 == 5 {
            fixture.server.drain_for(QUIET);
            let mut fresh = fixture_of(&text(&lines), &[]);
            fresh.server.drain_for(QUIET);
            let diagnostics = &fresh.server.diagnostics;
            assert!(diagnostics.values().all(|d| *d == json!([])), "{diagnostics:?}");
            let expected = tokens(&mut fresh.server, &fresh.main);
            assert_eq!(tokens(&mut fixture.server, &main), expected, "after edit {edit} of\n{}", text(&lines));
            assert!(!seen.contains(&expected), "the edits change the tokens");
            seen.push(expected);
            fresh.server.shutdown();
        }
    }
    fixture.server.shutdown();
}
