mod common;

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{Preview, Server, get, insert, until, until_quiet, until_shown, uri};
use serde_json::{Value, json};

const MAIN: &str = r"\documentclass{article}
\begin{document}
First page text that stays the same.
\newpage
\input{chapter}
\end{document}
";

const CHAPTER: &str = "Second page, as saved on disk.\n";

#[tokio::test(flavor = "multi_thread")]
async fn unsaved_edits_reach_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("main.tex");
    let chapter = root.join("sections").join("chapter.tex");
    std::fs::create_dir_all(chapter.parent().unwrap()).unwrap();
    std::fs::write(&main, MAIN.replace("chapter", "sections/chapter")).unwrap();
    std::fs::write(&chapter, CHAPTER).unwrap();
    let main_text = MAIN.replace("chapter", "sections/chapter");

    let (mut server, url) = Server::start(&root, json!({"debounceMs": 30}));
    let mut preview = Preview::connect(&url).await;

    server.open(&main, &main_text);
    let doc = preview.next_build().await;
    assert_eq!(doc["errors"], json!([]), "{doc}");
    assert_eq!(preview.pages.len(), 2, "{doc}");
    let saved = preview.pages.clone();
    until_quiet(&mut preview).await;

    server.open(&chapter, CHAPTER);
    server.change(&chapter, 2, insert(1, 0, "\\newpage\nA third page, never saved.\n"));
    preview.next_build().await;
    until_quiet(&mut preview).await;
    assert_eq!(preview.pages.len(), 3, "the unsaved buffer adds a page");
    assert_eq!(preview.pages[0], saved[0], "page 1 is untouched");
    assert_eq!(std::fs::read_to_string(&chapter).unwrap(), CHAPTER, "nothing is written to the project");

    let before = preview.page_messages;
    server.change(
        &chapter,
        3,
        json!([{"range": {"start": {"line": 0, "character": 14}, "end": {"line": 0, "character": 30}}, "text": "edited in the buffer."}]),
    );
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 3);
    assert_ne!(preview.pages[1], saved[1], "page 2 shows the buffer");
    assert_eq!(preview.page_messages - before, 1, "only the changed page is sent");

    server.change(&main, 2, json!([{"text": main_text.replace("\\newpage\n", "")}]));
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 2, "a full-text change to the main file");
    until_quiet(&mut preview).await;

    server.notify("textDocument/didClose", json!({"textDocument": {"uri": uri(&chapter)}}));
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 1, "closing falls back to the saved chapter");
    until_quiet(&mut preview).await;

    server.change(&main, 3, json!([{"text": main_text}]));
    preview.next_build().await;
    assert_eq!(preview.pages, saved, "back to the saved document");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn newer_edits_wait_until_a_running_build_shows_its_edit_and_are_built_together() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("slow.tex");
    let text = r"\documentclass{article}
\begin{document}
\count255=0
\loop\ifnum\count255<40000 Filler text for a slow build. \advance\count255 by 1 \repeat
VERSION
\end{document}
";
    std::fs::write(&main, text).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, text);
    for _build_until_it_settles in 0..2 {
        preview.next_build().await;
    }
    server.drain_logs();
    server.logs.clear();

    server.change(&main, 2, insert(4, 0, "first "));
    tokio::time::sleep(Duration::from_millis(60)).await;
    server.change(&main, 3, insert(4, 0, "second "));
    server.change(&main, 4, insert(4, 0, "third "));
    until_shown(&mut preview, &["firstVERSION"]).await;
    until(&mut preview, &["thirdsecondfirstVERSION"]).await;
    until_quiet(&mut preview).await;
    server.drain_logs();
    let builds = server.logs.iter().filter(|l| l.starts_with("fastex: built ") || l.contains("superseded"));
    assert_eq!(builds.count(), 2, "{:?}", server.logs);
    server.shutdown();
}

fn distinct_runs(page: &Value) -> usize {
    page["runs"].as_array().unwrap().iter().map(|r| r[0].as_str().unwrap()).collect::<HashSet<_>>().len()
}

fn paragraphs(marker: &str) -> String {
    let mut text = String::from("\\documentclass{article}\n\\begin{document}\n");
    for i in 0..8 {
        let word = if i == 3 { marker } else { "steady" };
        text.push_str(&format!(
            "Paragraph {i} is {word} filler whose lines are set by \\TeX\\ in the usual way, long enough to wrap over several lines of the page so that edits can shift what follows it.\n\n"
        ));
    }
    text.push_str("\\end{document}\n");
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_arrive_as_run_diffs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("runs.tex");
    let text = paragraphs("steady");
    std::fs::write(&main, &text).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, &text);
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 1);
    let first = preview.sent[0].clone();
    until_quiet(&mut preview).await;
    let total = first["runs"].as_array().unwrap().len();
    assert_eq!(first["defs"].as_object().unwrap().len(), distinct_runs(&first), "the first page arrives whole");
    assert!(total > 20, "one run per line: {total}");

    let edits = [
        ("a word that keeps the line count", paragraphs("sturdy")),
        ("a word that adds a line", paragraphs("steady and, after this edit, noticeably longer and wordier")),
    ];
    for (version, (what, edited)) in edits.into_iter().enumerate() {
        server.change(&main, version as i32 + 2, json!([{"text": edited}]));
        preview.next_build().await;
        assert_eq!(preview.sent.len(), 1, "{what}: one page message");
        let message = &preview.sent[0];
        let runs = distinct_runs(message);
        let defs = message["defs"].as_object().unwrap().len();
        eprintln!("{what}: {defs} of {runs} distinct runs sent");
        assert!(defs * 4 < runs, "{what}: a diff, not the whole page ({defs} of {runs} runs sent)");

        let mut fresh = Preview::connect(&url).await;
        fresh.next_build().await;
        assert_eq!(fresh.pages, preview.pages);
        assert_eq!(
            fresh.sent[0]["defs"].as_object().unwrap().len(),
            distinct_runs(&fresh.sent[0]),
            "a new client gets every run"
        );
        assert_eq!(preview.resolved(0), fresh.resolved(0), "{what}: the patched page equals a fresh one");
    }
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_preview_cannot_draw_is_reported_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("blend.tex");
    let text = "\\documentclass{article}\n\\pdfpageresources{/ExtGState <</blend <</BM /Multiply>>>>}\n\
        \\begin{document}\nText \\pdfliteral{q /blend gs 0 0 9 9 re f Q}\n\\end{document}\n";
    std::fs::write(&main, text).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, text);
    preview.next_build().await;
    until_quiet(&mut preview).await;
    server.change(&main, 2, json!([{"text": text.replace("Text", "More text")}]));
    preview.next_build().await;
    until_quiet(&mut preview).await;
    server.drain_logs();
    let shown = &server.shown;
    assert!(shown.len() == 1 && shown[0].contains("blend mode") && shown[0].contains("page 1"), "{shown:?}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_that_cannot_be_drawn_is_reported_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("picture.tex");
    let text = "\\documentclass{article}\n\\usepackage{graphicx}\n\\begin{document}\n\\includegraphics{square}\n\\end{document}\n";
    std::fs::write(&main, text).unwrap();
    let square = "%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
        2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF\n";
    std::fs::write(root.join("square.pdf"), square).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, text);
    preview.next_build().await;
    until_quiet(&mut preview).await;
    let images = preview.images();
    assert_eq!(images.len(), 1);
    assert!(get(&url, &images[0]).await.starts_with("HTTP/1.1 200"));

    std::fs::remove_file(root.join("square.pdf")).unwrap();
    for _ in 0..2 {
        assert!(get(&url, &images[0]).await.starts_with("HTTP/1.1 422"));
    }
    server.drain_logs();
    let shown = &server.shown;
    assert!(shown.len() == 1 && shown[0].contains("pdftocairo") && shown[0].contains("square.pdf"), "{shown:?}");
    server.shutdown();
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

async fn measure(document: &str, line: u32, debounce_ms: u64, edits: usize) -> (f64, f64) {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").canonicalize().unwrap();
    let path = corpus.join(document);
    let text = std::fs::read_to_string(&path).unwrap();
    let (mut server, url) = Server::start(&corpus, json!({"debounceMs": debounce_ms}));
    let mut preview = Preview::connect(&url).await;
    server.open(&path, &text);
    preview.next_build().await;
    let mut latencies = Vec::new();
    for edit in 0..edits {
        let started = Instant::now();
        server.change(&path, edit as i32 + 2, insert(line, 0, "x"));
        let doc = preview.next_build().await;
        latencies.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(doc["pages"].as_array().is_some_and(|p| !p.is_empty()));
    }
    server.drain_logs();
    server.shutdown();
    latencies.sort_by(f64::total_cmp);
    (percentile(&latencies, 0.5), percentile(&latencies, 0.95))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures latency; run with --ignored --nocapture"]
async fn edit_to_page_latency() {
    for (document, line) in [("latex-ams.tex", 6), ("plain.tex", 5)] {
        for debounce_ms in [15, 0] {
            let (p50, p95) = measure(document, line, debounce_ms, 50).await;
            println!("{document}, debounce {debounce_ms} ms: edit→page p50 {p50:.0} ms, p95 {p95:.0} ms over 50 edits");
        }
    }
}
