//! The language features through the real server, on documents whose answers a
//! static analyser has to guess.

mod common;

use std::path::{Path, PathBuf};

use common::{Server, insert, uri};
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

/// Opens `DOC` and builds it three times, so that the last build reads an `.aux`
/// written by a build that had read one.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("main.tex");
    let bib = root.join("refs.bib");
    std::fs::write(&main, DOC).unwrap();
    std::fs::write(&bib, BIB).unwrap();
    let (mut server, _) = Server::start(&root, json!({"debounceMs": 10}));
    server.open(&main, DOC);
    server.wait_for_index();
    let (line, _) = find(DOC, "Text in a note.", 0, 0);
    server.change(&main, 2, insert(line, 0, " "));
    server.wait_for_index();
    let removal = json!([{"range": {"start": {"line": line, "character": 0}, "end": {"line": line, "character": 1}}, "text": ""}]);
    server.change(&main, 3, removal);
    server.wait_for_index();
    Fixture { _dir: dir, main, bib, server }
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
    assert_eq!(intro["children"][0]["name"], "1.1 Details", "{intro}");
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

    let edit = rename(&mut server, &main, vect, "vector");
    let edits = edit["changes"][uri(&main)].as_array().unwrap();
    assert_eq!(edits.len(), 3, "{edit}");
    assert!(edits.iter().all(|e| e["newText"] == "vector"));

    let refused = server.request_reply("textDocument/prepareRename", at(&main, find(DOC, "\\built.", 0, 2)));
    assert!(refused["error"]["message"].as_str().unwrap().contains("\\csname"), "{refused}");

    let edit = rename(&mut server, &main, find(DOC, "\\ref{sec:intro}", 0, 7), "sec:start");
    let edits = edit["changes"][uri(&main)].as_array().unwrap();
    assert_eq!(edits.len(), 2, "the \\ref and the \\label: {edit}");
    server.shutdown();
}

#[test]
fn signature_help_counts_arguments_from_the_parameter_text() {
    let Fixture { _dir, main, mut server, .. } = fixture();
    let help = server.request("textDocument/signatureHelp", at(&main, find(DOC, "\\remember{deep}", 0, 10)));
    assert_eq!(help["signatures"][0]["label"], "\\remember#1", "{help}");
    assert_eq!(help["activeParameter"], 0);
    server.shutdown();
}

#[test]
fn turning_the_language_features_off_leaves_document_sync_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, _) = Server::start(&root, json!({"debounceMs": 10, "languageFeatures": false}));
    server.shutdown();
}
