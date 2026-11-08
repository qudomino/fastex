mod common;

use std::path::Path;

use common::{Preview, Server, insert};
use serde_json::{Value, json};

const MAIN: &str = r"\documentclass{article}
\begin{document}
Opening words on the first line.
Then a line about a pelican.

\input{chapter}
\end{document}
";

const CHAPTER: &str = "A chapter as saved on disk.\n";

fn contains(target: &Value, (x, y): (i64, i64)) -> bool {
    let field = |k: &str| target[k].as_i64().unwrap();
    (field("x")..=field("x") + field("w")).contains(&x) && (field("y")..=field("y") + field("h")).contains(&y)
}

async fn source_at(preview: &mut Preview, page: usize, (x, y): (i64, i64)) -> Value {
    let reply = preview.query(json!({"t": "inverse", "page": page, "x": x, "y": y})).await;
    reply["source"].clone()
}

async fn targets_of(preview: &mut Preview, file: &Path, line: u32) -> Vec<Value> {
    let reply = preview.query(json!({"t": "forward", "file": file, "line": line, "column": null})).await;
    reply["targets"].as_array().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn clicks_and_cursor_lines_map_through_synctex_and_unsaved_buffers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("main.tex");
    let chapter = root.join("chapter.tex");
    std::fs::write(&main, MAIN).unwrap();
    std::fs::write(&chapter, CHAPTER).unwrap();

    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 20}), &["--engine", "texlive"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&main, MAIN);
    server.open(&chapter, CHAPTER);
    server.change(&chapter, 2, insert(1, 0, "\nAn unsaved paragraph about a zebra.\n"));
    let mut doc = preview.next_build().await;
    while preview.word_center(0, "zebra").is_none() {
        doc = preview.next_build().await;
    }
    assert_eq!(doc["sync"], json!(true), "TeX Live builds carry a source map: {doc}");
    assert_eq!(doc["document"], json!(main), "the doc names the root document");

    let pelican = preview.word_center(0, "pelican").expect("the pelican is on page 1");
    let source = source_at(&mut preview, 0, pelican).await;
    assert_eq!(source["file"], json!(main), "{source}");
    assert_eq!(source["line"], json!(4), "{source}");

    let zebra = preview.word_center(0, "zebra").unwrap();
    let source = source_at(&mut preview, 0, zebra).await;
    assert_eq!(source["file"], json!(chapter), "the buffer's project path, not the shadow copy: {source}");
    assert_eq!(source["line"], json!(3), "the line in the unsaved buffer: {source}");

    let targets = targets_of(&mut preview, &chapter, 3).await;
    assert!(targets.iter().any(|t| t["page"] == 0 && contains(t, zebra)), "line 3 lands on the zebra: {targets:?}");
    assert!(!targets.iter().any(|t| contains(t, pelican)), "and not on the pelican: {targets:?}");
    let targets = targets_of(&mut preview, &main, 4).await;
    assert!(targets.iter().any(|t| contains(t, pelican)), "main.tex line 4 lands on the pelican: {targets:?}");
    assert!(targets_of(&mut preview, &root.join("elsewhere.tex"), 1).await.is_empty());

    let error = preview.query(json!({"t": "inverse", "page": 0})).await;
    assert_eq!(error["t"], "error", "a malformed query is answered with an explanation: {error}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn fastex_builds_without_spans_report_no_source_map() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("plain.tex");
    let text = "Plain words for fastex.\n\\bye\n";
    std::fs::write(&main, text).unwrap();
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 20}), &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&main, text);
    let doc = preview.next_build().await;
    assert_eq!(doc["engine"], "fastex", "{doc}");
    assert_eq!(doc["sync"], json!(false), "{doc}");
    let center = preview.word_center(0, "words").unwrap();
    assert_eq!(source_at(&mut preview, 0, center).await, Value::Null);
    assert!(targets_of(&mut preview, &main, 1).await.is_empty());
    server.shutdown();
}
