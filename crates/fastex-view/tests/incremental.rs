mod common;

use common::{Preview, Server, assert_exact, text, until_quiet};
use serde_json::{Value, json};

const WORDS: &[&str] =
    &["the", "state", "engine", "paragraph", "token", "macro", "page", "box", "glue", "cache", "hash", "font", "line"];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }

    fn word(&mut self) -> &'static str {
        WORDS[self.below(WORDS.len())]
    }
}

fn body(rng: &mut Rng, paragraphs: usize, section: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for p in 0..paragraphs {
        if p % 10 == 0 {
            lines.push(section.replace("N", &(p / 10 + 1).to_string()));
            lines.push(String::new());
        }
        for _ in 0..6 {
            lines.push((0..12).map(|_| rng.word()).collect::<Vec<_>>().join(" "));
        }
        lines.push(String::new());
    }
    lines
}

fn plain(paragraphs: usize) -> (Vec<String>, usize) {
    let mut lines = vec![
        "\\newcount\\secno".to_string(),
        "\\def\\section#1{\\global\\advance\\secno by 1 \\bigskip\\noindent{\\bf\\the\\secno. #1}\\par\\medskip}"
            .into(),
        String::new(),
    ];
    let start = lines.len();
    lines.extend(body(&mut Rng(1), paragraphs, "\\section{Part N}"));
    lines.push("\\bye".into());
    (lines, start)
}

fn latex(paragraphs: usize) -> (Vec<String>, usize) {
    latex_with(paragraphs, &[], &[])
}

fn latex_with(paragraphs: usize, preamble: &[&str], opening: &[&str]) -> (Vec<String>, usize) {
    let mut lines = vec!["\\documentclass{article}".to_string()];
    lines.extend(preamble.iter().map(|l| l.to_string()));
    lines.extend(["\\begin{document}".into(), String::new()]);
    lines.extend(opening.iter().map(|l| l.to_string()));
    let start = lines.len();
    lines.extend(body(&mut Rng(2), paragraphs, "\\section{Part N}\\label{sec:N}"));
    lines.push("See Section~\\ref{sec:2}.".into());
    lines.push("\\end{document}".into());
    (lines, start)
}

fn edit(rng: &mut Rng, lines: &mut Vec<String>, from: usize) -> Value {
    let candidates: Vec<usize> =
        (from..lines.len()).filter(|&l| lines[l].starts_with(|c: char| c.is_ascii_lowercase())).collect();
    let l = candidates[rng.below(candidates.len())];
    let end = lines[l].len() as u32;
    let at = |line: usize, character: u32| json!({"line": line, "character": character});
    let (range, text) = match rng.below(4) {
        0 => {
            let word = rng.word();
            let first = lines[l].find(' ').unwrap_or(lines[l].len());
            lines[l].replace_range(..first, word);
            (json!({"start": at(l, 0), "end": at(l, first as u32)}), word.to_string())
        }
        1 => {
            let added = format!(" {} {}", rng.word(), rng.word());
            lines[l].push_str(&added);
            (json!({"start": at(l, end), "end": at(l, end)}), added)
        }
        2 => {
            let added = format!("an inserted line about the {}", rng.word());
            lines.insert(l + 1, added.clone());
            (json!({"start": at(l, end), "end": at(l, end)}), format!("\n{added}"))
        }
        _ => {
            let added = format!("A new paragraph about the {}.", rng.word());
            lines.insert(l + 1, String::new());
            lines.insert(l + 2, added.clone());
            (json!({"start": at(l, end), "end": at(l, end)}), format!("\n\n{added}"))
        }
    };
    json!([{"range": range, "text": text}])
}

async fn edit_and_verify(name: &str, document: (Vec<String>, usize), edits: usize) {
    for language_features in [true, false] {
        edit_and_verify_with(name, document.clone(), edits, language_features).await;
    }
}

async fn edit_and_verify_with(
    name: &str,
    (mut lines, from): (Vec<String>, usize),
    edits: usize,
    language_features: bool,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join(name);
    let text = lines.join("\n") + "\n";
    std::fs::write(&path, &text).unwrap();
    let options = json!({"debounceMs": 0, "languageFeatures": language_features});
    let (mut server, url) = Server::start_with(&root, options, &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, &text);
    let doc = preview.next_build().await;
    assert_eq!(doc["errors"], json!([]), "{name}: {doc}");
    assert!(preview.pages.len() >= 10, "{name} should span many pages, not {}", preview.pages.len());
    until_quiet(&mut preview).await;
    let mut rng = Rng(7);
    for version in 2..2 + edits as i32 {
        let change = edit(&mut rng, &mut lines, from);
        server.change(&path, version, change.clone());
        let doc = preview.next_build().await;
        let errors = doc["errors"].to_string();
        assert!(!errors.contains("differs from a build from scratch"), "{name}, after {change}: {errors}");
        assert_eq!(doc["engine"], "fastex", "{name}: {doc}");
    }
    until_quiet(&mut preview).await;
    server.drain_logs();
    let built: Vec<&String> = server.logs.iter().filter(|l| l.starts_with("fastex: built ")).collect();
    let rerun = built.iter().filter(|l| l.contains("re-ran from paragraph end")).count();
    let cut = built.iter().filter(|l| l.contains("cut off after")).count();
    eprintln!("{name}: {} builds, {rerun} re-ran from a checkpoint, {cut} cut off", built.len());
    assert!(rerun >= edits / 2, "{name}: most edits re-run from a checkpoint: {built:#?}");
    assert!(cut >= 1, "{name}: some edits converge: {built:#?}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn incremental_preview_builds_equal_builds_from_scratch() {
    edit_and_verify("long-plain.tex", plain(120), 12).await;
    edit_and_verify("long-latex.tex", latex(80), 10).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn incremental_preview_builds_with_expanded_and_letterspaced_fonts_equal_builds_from_scratch() {
    let opening = ["\\textls[200]{Letterspaced words} open the document.", ""];
    edit_and_verify("microtype.tex", latex_with(80, &["\\usepackage{microtype}"], &opening), 10).await;
}

/// Builds `lines`, replaces `old` in line `edited` by `new`, and returns the text of the
/// pages after a re-run that starts after a paragraph.
async fn text_after_a_rerun(lines: &[String], (edited, old, new): (usize, &str, &str), options: Value) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("edited.tex");
    let source = lines.join("\n") + "\n";
    std::fs::write(&path, &source).unwrap();
    let (mut server, url) = Server::start_with(&root, options, &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, &source);
    preview.next_build().await;
    until_quiet(&mut preview).await;
    let start = lines[edited].find(old).unwrap();
    let range = json!({
        "start": {"line": edited, "character": start},
        "end": {"line": edited, "character": start + old.len()},
    });
    server.change(&path, 2, json!([{"range": range, "text": new}]));
    let doc = preview.next_build().await;
    server.drain_logs();
    let built = server.logs.iter().rev().find(|l| l.starts_with("fastex: built ")).unwrap();
    assert!(built.contains("re-ran from paragraph end"), "{built}");
    assert_exact(&doc);
    server.shutdown();
    text(&preview)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_register_set_to_the_value_it_has_keeps_that_value_after_an_edit_gave_it_another() {
    let (mut lines, _) = plain(40);
    let (set, set_again) = (lines.len() / 4, lines.len() / 2);
    lines.insert(set, "\\count200=5".into());
    lines.insert(set_again, "\\count200=5".into());
    lines.insert(lines.len() - 1, "The register holds \\the\\count200.".into());
    for language_features in [true, false] {
        let options = json!({"debounceMs": 0, "languageFeatures": language_features});
        let shown = text_after_a_rerun(&lines, (set, "5", "7"), options).await;
        assert!(shown.contains("Theregisterholds5."), "language features {language_features}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_space_of_a_font_follows_an_edit_wherever_it_is_used() {
    let space = "\\setbox200\\hbox{\\spaced\\ }";
    let (mut lines, _) = plain(40);
    let (set, used) = (lines.len() / 4, lines.len() / 2);
    lines.insert(set, "\\font\\spaced=cmr7 \\fontdimen2\\spaced=3pt".into());
    lines.insert(used, space.into());
    lines.insert(lines.len() - 1, format!("{space}The space is \\the\\wd200."));
    for language_features in [true, false] {
        let options = json!({"debounceMs": 0, "languageFeatures": language_features});
        let shown = text_after_a_rerun(&lines, (set, "3pt", "8pt"), options).await;
        assert!(shown.contains("Thespaceis8.0pt."), "language features {language_features}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn source_positions_follow_the_edits_after_a_build_from_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("restarted.tex");
    let chapter = root.join("chapter.tex");
    std::fs::write(&chapter, "A chapter on disk.\n").unwrap();
    let (lines, _) = latex_with(40, &[], &["\\input{chapter}", ""]);
    let second_section = lines.iter().position(|l| l.starts_with("\\section{Part 2}")).unwrap();
    let text = lines.join("\n") + "\n";
    std::fs::write(&path, &text).unwrap();
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 0}), &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, &text);
    preview.next_build().await;
    until_quiet(&mut preview).await;
    let at = json!({"line": second_section, "character": 0});
    let insert_a_line = |server: &mut Server, version: i32| {
        let change = json!([{"range": {"start": at, "end": at}, "text": "An inserted line of text.\n"}]);
        server.change(&path, version, change);
    };

    insert_a_line(&mut server, 2);
    assert_exact(&preview.next_build().await);
    until_quiet(&mut preview).await;
    std::fs::write(&chapter, "A chapter that has changed on disk.\n").unwrap();
    insert_a_line(&mut server, 3);
    assert_exact(&preview.next_build().await);
    until_quiet(&mut preview).await;
    insert_a_line(&mut server, 4);
    assert_exact(&preview.next_build().await);

    server.drain_logs();
    let built: Vec<&String> = server.logs.iter().filter(|l| l.starts_with("fastex: built ")).collect();
    let first_rerun = built.iter().position(|l| l.contains("re-ran")).expect("the first edit re-runs");
    let restart = built.iter().rposition(|l| l.contains("built from the start")).unwrap();
    assert!(first_rerun < restart, "a changed file makes the build start from the beginning: {built:#?}");
    assert!(built.last().unwrap().contains("re-ran"), "the last edit re-runs: {built:#?}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_on_a_page_reused_after_a_cut_off_finds_the_shifted_line() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("reused.tex");
    let (mut lines, from) = plain(120);
    let bye = lines.len() - 1;
    lines.insert(bye, "A flamingo stands at the very end.".to_string());
    let text = lines.join("\n") + "\n";
    std::fs::write(&path, &text).unwrap();
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 0}), &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, &text);
    preview.next_build().await;
    let last = preview.pages.len() - 1;
    assert_eq!(flamingo_line(&mut preview, last).await, bye as u64 + 1);

    let at = json!({"line": from + 2, "character": 0});
    server.change(&path, 2, json!([{"range": {"start": at, "end": at}, "text": "% a comment line\n"}]));
    let doc = preview.next_build().await;
    assert_eq!(doc["errors"], json!([]), "{doc}");
    server.drain_logs();
    let built = server.logs.iter().rev().find(|l| l.starts_with("fastex: built ")).unwrap().clone();
    assert!(built.contains("cut off"), "the last page is reused from the recorded run: {built}");
    assert_eq!(flamingo_line(&mut preview, last).await, bye as u64 + 2, "the reused page's words moved down a line");

    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let at = json!({"line": bye + 1, "character": 0});
    server.change(&path, 3, json!([{"range": {"start": at, "end": at}, "text": "% another comment line\n"}]));
    let doc = preview.next_build().await;
    assert_eq!(doc["errors"], json!([]), "{doc}");
    server.drain_logs();
    let built = server.logs.iter().rev().find(|l| l.starts_with("fastex: built ")).unwrap().clone();
    let from: usize = built
        .split("re-ran from paragraph end ")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("the build re-ran from a checkpoint: {built}"));
    assert!(from > 60, "idle time gave the paragraph ends after the first cut-off checkpoints: {built}");
    assert_eq!(flamingo_line(&mut preview, last).await, bye as u64 + 3);
    server.shutdown();
}

async fn flamingo_line(preview: &mut Preview, page: usize) -> u64 {
    let at = preview.word_center(page, "flamingo").expect("the flamingo is on the last page");
    let reply = preview.query(json!({"t": "inverse", "page": page, "x": at.0, "y": at.1})).await;
    reply["source"]["line"].as_u64().unwrap_or_else(|| panic!("the click finds a source line: {reply}"))
}
