//! How the preview decides which document to build, and in which format.

mod common;

use std::path::{Path, PathBuf};

use common::{Preview, Server, insert};
use serde_json::{Value, json};

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn directory(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    write(&root, files);
    (dir, root)
}

async fn first_build(root: &Path, options: Value, args: &[&str]) -> (Server, Preview, Value) {
    let (mut server, url) = Server::start_with(root, options, args);
    let mut preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, &std::fs::read_to_string(&main).unwrap());
    let doc = preview.next_build().await;
    (server, preview, doc)
}

const SPLIT: &str = "\\input{preamble.tex}\n\\begin{document}\nOne page.\n\\end{document}\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_document_class_in_an_input_file_selects_latex() {
    let (_dir, root) = directory(&[("main.tex", SPLIT), ("preamble.tex", "\\documentclass{article}\n")]);
    let (mut server, mut preview, doc) = first_build(&root, json!({"debounceMs": 10}), &[]).await;
    assert_eq!(doc["errors"], json!([]), "{doc}");
    assert_eq!(preview.pages.len(), 1);

    server.open(&root.join("preamble.tex"), "\\documentclass{article}\n");
    server.change(&root.join("preamble.tex"), 2, insert(1, 0, "\\pagestyle{empty}\n"));
    let doc = preview.next_build().await;
    assert_eq!(doc["document"], json!(root.join("main.tex")), "the preamble does not become the document");
    assert_eq!(doc["errors"], json!([]), "{doc}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_class_only_in_an_unsaved_buffer_selects_latex() {
    let (_dir, root) = directory(&[("main.tex", SPLIT), ("preamble.tex", "")]);
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 200}));
    let mut preview = Preview::connect(&url).await;
    server.open(&root.join("preamble.tex"), "\\documentclass{article}\n");
    server.open(&root.join("main.tex"), SPLIT);
    let doc = preview.next_build().await;
    assert_eq!(doc["document"], json!(root.join("main.tex")), "{doc}");
    assert_eq!(doc["errors"], json!([]), "{doc}");
    server.shutdown();
}
