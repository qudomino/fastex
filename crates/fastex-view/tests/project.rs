//! How the preview decides which document to build, in which format and with which
//! directories: from the sources, `fastex.toml`, the command line and the editor.

mod common;

use std::path::{Path, PathBuf};

use common::{Preview, Server, insert, until_quiet};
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

const READS_LIST: &str = "\\documentclass{article}\n\\begin{document}\nText.\n\\IfFileExists{main.list}{\\input{main.list}}{}\n\\end{document}\n";
const TWO_PAGES: &str = "\\newpage Two.\\newpage Three.\n";

#[tokio::test(flavor = "multi_thread")]
async fn files_in_the_output_directory_are_read_before_those_beside_the_document() {
    let files = [("main.tex", READS_LIST), ("main.list", "\\newpage Two.\n"), ("out/main.list", TWO_PAGES)];
    let (_dir, root) = directory(&files);
    let other = "output-directory = \"elsewhere\"\n";
    let cases: [(&str, Value, &[&str], usize); 5] = [
        ("", json!({"debounceMs": 10}), &[], 2),
        ("", json!({"debounceMs": 10, "outputDirectory": "out"}), &[], 3),
        ("output-directory = \"out/\"\n", json!({"debounceMs": 10, "outputDirectory": "elsewhere"}), &[], 3),
        (other, json!({"debounceMs": 10, "outputDirectory": "out"}), &["--output-directory", "./out"], 3),
        ("output-directory = \"out\"\n", json!({"debounceMs": 10}), &["--engine", "texlive"], 3),
    ];
    for (settings, options, args, pages) in cases {
        std::fs::write(root.join("fastex.toml"), settings).unwrap();
        let (server, preview, doc) = first_build(&root, options.clone(), args).await;
        assert_eq!(doc["errors"], json!([]), "{doc}");
        assert_eq!(preview.pages.len(), pages, "fastex.toml {settings:?}, editor {options}, arguments {args:?}");
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_appears_in_the_output_directory_is_read_by_the_next_build() {
    let (_dir, root) = directory(&[("main.tex", READS_LIST), ("fastex.toml", "output-directory = \"out\"\n")]);
    let (mut server, mut preview, _) = first_build(&root, json!({"debounceMs": 10}), &[]).await;
    assert_eq!(preview.pages.len(), 1);
    for version in 2..4 {
        server.change(&root.join("main.tex"), version, insert(2, 0, "More. "));
        preview.next_build().await;
        assert_eq!(preview.pages.len(), 1);
    }
    write(&root, &[("out/main.list", TWO_PAGES)]);
    server.change(&root.join("main.tex"), 4, insert(2, 0, "More. "));
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 3, "the new file is read");
    until_quiet(&mut preview).await;
    write(&root, &[("out/main.list", "\\newpage Two again.\n")]);
    server.change(&root.join("main.tex"), 5, insert(2, 0, "More. "));
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 2, "the changed file is read");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_s_own_auxiliary_files_replace_those_in_the_output_directory() {
    let main = "\\documentclass{article}\n\\begin{document}\nText.\n\\makeatletter\\@ifundefined{r@old}{}{\\newpage Old.}\n\\end{document}\n";
    let aux = "\\relax\n\\newlabel{old}{{1}{1}}\n";
    let settings = "output-directory = \"out\"\n";
    let (_dir, root) = directory(&[("main.tex", main), ("out/main.aux", aux), ("fastex.toml", settings)]);
    let (server, mut preview, _) = first_build(&root, json!({"debounceMs": 10}), &[]).await;
    assert_eq!(preview.pages.len(), 2, "the first build reads the auxiliary file on disk");
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 1, "the second build reads the one the first wrote");
    assert_eq!(std::fs::read_to_string(root.join("out/main.aux")).unwrap(), aux, "nothing is written to the project");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn fastex_toml_names_the_root_document_and_its_mistakes_are_shown() {
    let files = [
        ("main.tex", "\\documentclass{article}\n\\begin{document}\nRoot.\n\\end{document}\n"),
        ("figures/one.tex", "\\documentclass{article}\n\\begin{document}\nFigure.\n\\end{document}\n"),
        ("fastex.toml", "main = \"main.tex\"\n"),
    ];
    let (_dir, root) = directory(&files);
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    let figure = root.join("figures/one.tex");
    server.open(&figure, files[1].1);
    let doc = preview.next_build().await;
    assert_eq!(doc["document"], json!(root.join("main.tex")), "{doc}");
    assert_eq!(doc["errors"], json!([]), "{doc}");
    let pages = preview.pages.clone();
    until_quiet(&mut preview).await;

    write(&root, &[("fastex.toml", "main = \"main.tex\"\noutput = \"out\"\n")]);
    server.change(&figure, 2, insert(2, 0, "More. "));
    let doc = preview.next_build().await;
    let error = doc["errors"][0].as_str().unwrap();
    assert!(error.contains("fastex.toml") && error.contains("line 2") && error.contains("output"), "{error}");
    assert_eq!(preview.pages, pages, "the last good pages stay");
    server.shutdown();
}
