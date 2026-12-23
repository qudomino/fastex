mod common;

use std::path::Path;

use common::{Preview, Server, insert, uri};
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

const BIRDS: &str = "Opening words on the first line.

É😀é before a heron by the water.

\\input chapter
\\bye
";

const HERON_LINE: u32 = 2;

fn utf16_column(text: &str, word: &str) -> u32 {
    let line = text.lines().find(|l| l.contains(word)).unwrap();
    line[..line.find(word).unwrap()].encode_utf16().count() as u32
}

async fn click(preview: &mut Preview, word: &str) -> Value {
    let (x, y) = preview.word_center(0, word).unwrap_or_else(|| panic!("{word} is on page 1"));
    let reply = preview.query(json!({"t": "open", "page": 0, "x": x, "y": y})).await;
    assert_eq!(reply["t"], "open", "{reply}");
    assert_eq!(reply["gen"], json!(preview.generation), "{reply}");
    reply["source"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_in_the_browser_opens_the_source_in_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let real = root.join("real");
    let link = root.join("link");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let main = link.join("birds.tex");
    std::fs::write(&main, BIRDS).unwrap();
    std::fs::write(real.join("chapter.tex"), "   An indented line about a zebra.\n").unwrap();

    for (engine, language) in [("fastex", true), ("fastex", false), ("texlive", false)] {
        let options = json!({"debounceMs": 20, "languageFeatures": language});
        let (mut server, url) = Server::start_showing_documents(&root, options, &["--engine", engine]);
        let mut preview = Preview::connect(&url).await;
        server.open(&main, BIRDS);
        preview.next_build().await;

        let source = click(&mut preview, "heron").await;
        assert_eq!(source["file"], json!(real.join("birds.tex")), "{source}");
        let shown = server.wait_for_request("window/showDocument");
        let character = if engine == "fastex" { utf16_column(BIRDS, "heron") } else { 0 };
        let at = json!({"line": HERON_LINE, "character": character});
        assert_eq!(
            shown["params"],
            json!({"uri": uri(&main), "takeFocus": true, "selection": {"start": at, "end": at}}),
            "{engine}: the URI is the one the editor opened"
        );
        server.send(json!({"jsonrpc": "2.0", "id": shown["id"], "result": {"success": true}}));

        click(&mut preview, "zebra").await;
        let shown = server.wait_for_request("window/showDocument");
        assert_eq!(shown["params"]["uri"], json!(uri(&real.join("chapter.tex"))), "a file that is not open: {shown}");
        let character = if engine == "fastex" { 28 } else { 3 };
        assert_eq!(shown["params"]["selection"]["start"], json!({"line": 0, "character": character}), "{engine}");
        server.send(json!({"jsonrpc": "2.0", "id": shown["id"], "error": {"code": -32603, "message": "no window"}}));

        let (x, y) = preview.word_center(0, "heron").unwrap();
        source_at(&mut preview, 0, (x, y)).await;
        let methods = server.drain_methods();
        assert!(!methods.iter().any(|m| m == "window/showDocument"), "an inverse query opens nothing: {methods:?}");
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_editor_that_cannot_show_documents_is_not_asked_to() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("birds.tex");
    std::fs::write(&main, BIRDS.replace("\\input chapter\n", "")).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 20}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, &std::fs::read_to_string(&main).unwrap());
    preview.next_build().await;
    let source = click(&mut preview, "heron").await;
    assert_eq!(source["file"], json!(main), "the client still learns the source: {source}");
    let methods = server.drain_methods();
    assert!(!methods.iter().any(|m| m == "window/showDocument"), "{methods:?}");
    server.shutdown();
}

fn lands_on(reveal: &Value, at: (i64, i64)) -> bool {
    reveal["targets"].as_array().unwrap().iter().any(|t| t["page"] == 0 && contains(t, at))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_shows_the_position_the_editor_reveals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("birds.tex");
    let text = BIRDS.replace("\\input chapter\n", "");
    std::fs::write(&main, &text).unwrap();
    let options = json!({"debounceMs": 300, "languageFeatures": false});
    let (mut server, url) = Server::start(&root, options);
    let mut preview = Preview::connect(&url).await;
    server.open(&main, &text);
    preview.next_build().await;

    server.reveal(&main, HERON_LINE, utf16_column(&text, "heron"));
    let reveal = preview.next_reveal().await;
    assert_eq!(reveal["gen"], json!(preview.generation), "{reveal}");
    assert!(lands_on(&reveal, preview.word_center(0, "heron").unwrap()), "{reveal}");
    assert!(!lands_on(&reveal, preview.word_center(0, "before").unwrap()), "the column counts UTF-16 units: {reveal}");

    let mut later = Preview::connect(&url).await;
    later.next_build().await;
    let reveal = later.next_reveal().await;
    assert!(lands_on(&reveal, later.word_center(0, "heron").unwrap()), "a client that connects later: {reveal}");

    server.change(&main, 2, insert(3, 0, "\nAn unsaved paragraph about a zebra.\n"));
    server.reveal(&main, 4, 29);
    let early = preview.next_reveal().await;
    assert_eq!(early["gen"], json!(preview.generation), "shown at once on the pages there are: {early}");
    preview.next_build().await;
    let reveal = preview.next_reveal().await;
    assert_eq!(reveal["gen"], json!(preview.generation), "{reveal}");
    let zebra = preview.word_center(0, "zebra").unwrap();
    assert!(lands_on(&reveal, zebra), "shown again once the text is built: {reveal}");

    server.change(&main, 3, insert(0, 0, "Newly "));
    preview.next_build().await;
    source_at(&mut preview, 0, zebra).await;
    assert!(preview.reveals.is_empty(), "a position already shown is not repeated: {:?}", preview.reveals);

    server.notify("fastex/reveal", json!(null));
    server.request("fastex/preview", json!(null));
    let mut last = Preview::connect(&url).await;
    last.next_build().await;
    source_at(&mut last, 0, zebra).await;
    assert!(last.reveals.is_empty(), "null makes the server forget the position: {:?}", last.reveals);

    server.reveal(&root.join("elsewhere.tex"), 0, 0);
    server.request("fastex/preview", json!(null));
    source_at(&mut last, 0, zebra).await;
    assert!(last.reveals.is_empty(), "a position on no page moves nothing: {:?}", last.reveals);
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
