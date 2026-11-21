//! M10's exit condition: on a 300-page book, completion and hover answer within
//! 50 ms; and the record the language server needs does not slow the preview.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Preview, Server, uri};
use serde_json::{Value, json};

const CHAPTERS: usize = 30;
const SECTIONS: usize = 10;

const PARAGRAPH: &str = "The engine reads every word of this paragraph from the chapter's file, \
    typesets it into lines and breaks the lines into pages, so that the preview and the \
    language server see the same document a reader would. Each sentence adds a little more \
    text, enough that a section fills most of a page and the book runs to about three hundred \
    pages, with references, citations, formulas and a macro of the document's own along the way.";

/// A synthetic book: a main file with a preamble and one `\input` per chapter.
fn book(dir: &Path) -> (PathBuf, Vec<(PathBuf, String)>) {
    let mut main = String::from(
        "\\documentclass{book}\n\\usepackage{amsmath}\n\\newcommand{\\norm}[1]{\\lVert #1\\rVert}\n\
         \\newcommand{\\keyword}[1]{\\emph{#1}}\n\\begin{document}\n",
    );
    let mut chapters = Vec::new();
    for c in 1..=CHAPTERS {
        let name = format!("chapter{c:02}");
        main.push_str(&format!("\\input{{{name}}}\n"));
        let mut text = format!("\\chapter{{Chapter {c}}}\\label{{ch:{c}}}\n");
        for s in 1..=SECTIONS {
            text.push_str(&format!("\\section{{Section {c}.{s}}}\\label{{sec:{c}:{s}}}\n"));
            for p in 0..5 {
                text.push_str(PARAGRAPH);
                if p == 1 {
                    let back = if s > 1 { format!("{c}:{}", s - 1) } else { format!("{c}:{s}") };
                    text.push_str(&format!(" As Section~\\ref{{sec:{back}}} shows, \\keyword{{norms}} satisfy"));
                    text.push_str(&format!(
                        "\n\\begin{{equation}}\\norm{{x_{s}}} \\le \\norm{{y}}\\label{{eq:{c}:{s}}}\\end{{equation}}\n"
                    ));
                }
                text.push_str("\n\n");
            }
        }
        chapters.push((dir.join(format!("{name}.tex")), text));
    }
    main.push_str("\\end{document}\n");
    let main_path = dir.join("book.tex");
    std::fs::write(&main_path, &main).unwrap();
    for (path, text) in &chapters {
        std::fs::write(path, text).unwrap();
    }
    (main_path, chapters)
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    sorted[((sorted.len() as f64 - 1.0) * p).round() as usize]
}

fn summary(what: &str, mut times: Vec<Duration>) -> (Duration, Duration) {
    times.sort();
    let (p50, p95) = (percentile(&times, 0.5), percentile(&times, 0.95));
    eprintln!(
        "{what}: {} samples, p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms",
        times.len(),
        p50.as_secs_f64() * 1e3,
        p95.as_secs_f64() * 1e3,
        times.last().unwrap().as_secs_f64() * 1e3
    );
    (p50, p95)
}

fn position(path: &Path, line: usize, character: usize) -> Value {
    json!({"textDocument": {"uri": uri(path)}, "position": {"line": line, "character": character}})
}

#[test]
fn completion_and_hover_answer_within_50_ms_on_a_300_page_book() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (main, chapters) = book(&root);
    let (mut server, _) = Server::start_unverified(&root, json!({"debounceMs": 10}));
    server.open(&main, &std::fs::read_to_string(&main).unwrap());
    server.wait_for_index();
    let (first, text) = &chapters[0];
    server.open(first, text);
    server.change(first, 2, common::insert(1, 0, " "));
    server.wait_for_index();
    server.drain_logs();
    let built = server.logs.iter().find(|l| l.starts_with("fastex: built ")).cloned().unwrap_or_default();
    assert!(built.contains("pages"), "{built}");
    let mut hovers = Vec::new();
    let mut completions = Vec::new();
    let mut arguments = Vec::new();
    for (k, (path, text)) in chapters.iter().enumerate().step_by(3) {
        for (n, line) in text.lines().enumerate().filter(|(_, l)| l.contains("\\norm{")).take(4) {
            let column = line.find("\\norm{").unwrap();
            let started = Instant::now();
            let hover = server.request("textDocument/hover", position(path, n, column + 2));
            hovers.push(started.elapsed());
            assert!(hover["contents"]["value"].as_str().unwrap().contains("\\norm=\\long macro:#1->"), "{hover}");
            let started = Instant::now();
            let items = server.request("textDocument/completion", position(path, n, column + 3));
            completions.push(started.elapsed());
            assert!(items.as_array().unwrap().iter().any(|i| i["label"] == "\\norm"), "chapter {k}");
        }
        for (n, line) in text.lines().enumerate().filter(|(_, l)| l.contains("\\ref{")).take(2) {
            let column = line.find("\\ref{").unwrap() + 6;
            let started = Instant::now();
            let items = server.request("textDocument/completion", position(path, n, column));
            arguments.push(started.elapsed());
            assert!(items.as_array().unwrap().len() >= CHAPTERS * SECTIONS, "every label is offered");
        }
    }
    let (_, hover_p95) = summary("hover", hovers);
    let (_, completion_p95) = summary("completion of a control sequence", completions);
    let (_, argument_p95) = summary("completion of a \\ref argument", arguments);
    if !cfg!(debug_assertions) {
        let limit = Duration::from_millis(50);
        assert!(hover_p95 < limit && completion_p95 < limit && argument_p95 < limit, "p95 above 50 ms");
    }
    server.shutdown();
}

/// Retypes a word in the middle of the book `edits` times and returns the time
/// from each `didChange` to the page reaching the preview.
async fn edit_latency(language: bool, edits: usize) -> Vec<Duration> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (main, chapters) = book(&root);
    let (mut server, url) = Server::start_unverified(&root, json!({"debounceMs": 0, "languageFeatures": language}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, &std::fs::read_to_string(&main).unwrap());
    preview.next_build().await;
    let (path, text) = &chapters[CHAPTERS / 2];
    server.open(path, text);
    preview.next_build().await;
    let paragraphs: Vec<usize> =
        text.lines().enumerate().filter(|(_, l)| l.starts_with("The engine")).map(|(n, _)| n).collect();
    let line = paragraphs[paragraphs.len() / 2];
    let column = text.lines().nth(line).unwrap().find("engine").unwrap();
    let mut times = Vec::new();
    for k in 0..edits {
        let word = if k % 2 == 0 { "motors" } else { "engine" };
        let change = json!([{"range": {"start": {"line": line, "character": column}, "end": {"line": line, "character": column + 6}}, "text": word}]);
        let started = Instant::now();
        server.change(path, k as i32 + 2, change);
        preview.next_build().await;
        times.push(started.elapsed());
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    server.shutdown();
    times
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement: run with --ignored --nocapture"]
async fn preview_edit_latency_with_and_without_the_language_record() {
    let off = edit_latency(false, 30).await;
    let on = edit_latency(true, 30).await;
    summary("edit to page, language features off", off);
    summary("edit to page, language features on", on);
}
