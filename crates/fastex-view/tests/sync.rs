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

const PLAIN: &str = r"\def\bird{a heron by the water}
Opening words on the first line.
Then a line about a pelican.
A macro call on its own line: \bird.

\input chapter
\bye
";

#[tokio::test(flavor = "multi_thread")]
async fn fastex_builds_map_words_to_their_lines_and_columns() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("plain.tex");
    let chapter = root.join("chapter.tex");
    std::fs::write(&main, PLAIN).unwrap();
    std::fs::write(&chapter, CHAPTER).unwrap();
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 20}), &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&main, PLAIN);
    server.open(&chapter, CHAPTER);
    server.change(&chapter, 2, insert(1, 0, "\nAn unsaved paragraph about a zebra.\n"));
    let mut doc = preview.next_build().await;
    while preview.word_center(0, "zebra").is_none() {
        doc = preview.next_build().await;
    }
    assert_eq!(doc["engine"], "fastex", "{doc}");
    assert_eq!(doc["sync"], json!(true), "fastex builds carry a source map: {doc}");

    let pelican = preview.word_center(0, "pelican").unwrap();
    let source = source_at(&mut preview, 0, pelican).await;
    assert_eq!(source["file"], json!(main), "{source}");
    assert_eq!((&source["line"], &source["column"]), (&json!(3), &json!(20)), "the word's own place: {source}");

    let heron = preview.word_center(0, "heron").unwrap();
    let source = source_at(&mut preview, 0, heron).await;
    assert_eq!(source["line"], json!(4), "a macro's text maps to where it was called, not defined: {source}");

    let zebra = preview.word_center(0, "zebra").unwrap();
    let source = source_at(&mut preview, 0, zebra).await;
    assert_eq!(source["file"], json!(chapter), "{source}");
    assert_eq!((&source["line"], &source["column"]), (&json!(3), &json!(29)), "in the unsaved buffer: {source}");

    let targets = targets_of(&mut preview, &chapter, 3).await;
    assert!(targets.iter().any(|t| t["page"] == 0 && contains(t, zebra)), "line 3 lands on the zebra: {targets:?}");
    assert!(!targets.iter().any(|t| contains(t, pelican)), "and not on the pelican: {targets:?}");
    let targets = targets_of(&mut preview, &main, 3).await;
    assert!(targets.iter().any(|t| contains(t, pelican)), "line 3 lands on the pelican: {targets:?}");
    let opening = preview.word_center(0, "Opening").unwrap();
    assert!(!targets.iter().any(|t| contains(t, opening)), "and not on line 2's words: {targets:?}");
    server.shutdown();
}

/// Words of at least four letters that occur once in `text`, even inside other
/// words, outside control-sequence names, with the line and byte column they
/// start at.
fn unique_words(text: &str) -> Vec<(String, u32, u32)> {
    let mut words = Vec::new();
    for (line, content) in text.lines().enumerate() {
        let bytes = content.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                break;
            }
            let escaped = bytes[i] == b'\\';
            let start = if escaped { i + 1 } else { i };
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            if !escaped && end - start >= 4 {
                words.push((content[start..end].to_string(), line as u32 + 1, start as u32));
            }
            i = end.max(i + 1);
        }
    }
    words.into_iter().filter(|(w, ..)| text.matches(w.as_str()).count() == 1).collect()
}

/// A document of `count` distinct invented words, so that every word names its
/// line, set in paragraphs with emphasis, footnotes, inline mathematics and
/// headings; a LaTeX article when `latex`, plain TeX otherwise.
fn invented_words(count: usize, latex: bool) -> String {
    let syllables = ["ka", "lo", "mi", "ne", "su", "ta", "ri", "vo", "pe", "du", "go", "ha", "zu", "be", "fi", "wo"];
    let word = |n: usize| -> String { (0..4).map(|k| syllables[(n >> (4 * k)) % 16]).collect() };
    let mut text = String::new();
    text.push_str(if latex { "\\documentclass{article}\n\\begin{document}\n" } else { "\\parindent=1em\n" });
    for n in 0..count {
        let w = word(n * 7919 % 65536);
        match n % 97 {
            0 if latex => text.push_str(&format!("\n\\section{{{w} heading}}\n")),
            0 => text.push_str(&format!("\n\\bigskip\\noindent{{\\bf {w} heading}}\\par\\medskip\n")),
            13 => text.push_str(&format!("{{\\it {w}}} ")),
            29 if latex => text.push_str(&format!("{w}\\footnote{{note}} ")),
            29 => text.push_str(&format!("{w}\\footnote*{{note}} ")),
            41 => text.push_str(&format!("{w} $x_{{{}}}^2$ ", n % 10)),
            _ => text.push_str(&format!("{w} ")),
        }
        if n % 11 == 10 {
            text.push('\n');
        }
        if n % 120 == 119 {
            text.push('\n');
        }
    }
    text.push_str(if latex { "\n\\end{document}\n" } else { "\n\\bye\n" });
    text
}

#[derive(Debug, Default)]
struct Precision {
    words: usize,
    inverse_line: usize,
    inverse_column: usize,
    forward: usize,
}

async fn precision(engine: &str, root: &Path, name: &str, text: &str) -> Precision {
    let path = root.join(name);
    std::fs::write(&path, text).unwrap();
    let (mut server, url) = Server::start_with(root, json!({"debounceMs": 0}), &["--engine", engine]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, text);
    let doc = preview.next_build().await;
    let expected_engine = if engine == "texlive" { "TeX Live" } else { engine };
    assert_eq!(doc["engine"], expected_engine, "{name} builds on {engine}: {doc}");
    assert_eq!(doc["sync"], json!(true), "{engine} has a source map for {name}: {doc}");
    let texts: Vec<Vec<String>> = (0..preview.pages.len()).map(|page| preview.texts(page)).collect();
    let mut result = Precision::default();
    let mut misses = Vec::new();
    for (word, line, column) in unique_words(text) {
        let on = |page: &Vec<String>| page.iter().map(|t| t.matches(word.as_str()).count()).sum::<usize>();
        if texts.iter().map(on).sum::<usize>() != 1 {
            continue;
        }
        let page = texts.iter().position(|t| on(t) == 1).unwrap();
        let at = preview.word_center(page, &word).unwrap();
        result.words += 1;
        let source = source_at(&mut preview, page, at).await;
        let column_close = source["column"].as_u64().is_some_and(|c| c.abs_diff(column as u64) <= 8);
        if source["file"] == json!(path) && source["line"] == json!(line) {
            result.inverse_line += 1;
            result.inverse_column += column_close as usize;
        }
        if source["line"] != json!(line) || (source["column"] != Value::Null && !column_close) {
            misses.push(format!("{word} at {line}:{column} -> {}:{}", source["line"], source["column"]));
        }
        let targets = targets_of(&mut preview, &path, line).await;
        if targets.iter().any(|t| t["page"] == json!(page) && contains(t, at)) {
            result.forward += 1;
        }
    }
    misses.sort();
    eprintln!("{engine} {name}: {result:?}; inverse misses: {misses:?}");
    server.shutdown();
    result
}

async fn compare_with_synctex(documents: &[(&str, String)]) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for (name, text) in documents {
        let synctex = precision("texlive", &root, name, text).await;
        let ours = precision("fastex", &root, name, text).await;
        assert!(ours.words >= 15, "{name}: enough unique words to judge by: {ours:?}");
        assert_eq!(ours.words, synctex.words, "{name}: both builds draw the same words");
        assert!(ours.inverse_line >= synctex.inverse_line, "{name}: lines: fastex {ours:?}, SyncTeX {synctex:?}");
        assert!(ours.forward >= synctex.forward, "{name}: forward: fastex {ours:?}, SyncTeX {synctex:?}");
        assert!(ours.inverse_line * 100 >= ours.words * 95, "{name}: {ours:?}");
        assert!(ours.inverse_column * 100 >= ours.words * 80, "{name}: columns: {ours:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn fastex_source_maps_of_plain_documents_are_at_least_as_precise_as_synctex() {
    let story = {
        let path = std::process::Command::new("kpsewhich").arg("story.tex").output().unwrap().stdout;
        std::fs::read_to_string(String::from_utf8(path).unwrap().trim()).unwrap() + "\\bye\n"
    };
    let corpus =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/plain.tex")).unwrap();
    compare_with_synctex(&[
        ("story.tex", story),
        ("corpus.tex", corpus),
        ("invented.tex", invented_words(2400, false)),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(debug_assertions, ignore = "a debug build takes over a minute to make the LaTeX format")]
async fn fastex_source_maps_of_latex_documents_are_at_least_as_precise_as_synctex() {
    compare_with_synctex(&[("article.tex", invented_words(1500, true))]).await;
}
