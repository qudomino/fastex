//! `fastex/pdf` and `fastex pdf`: a PDF made by TeX Live's pdfTeX from the files on disk.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use common::{Preview, Server, uri};
use serde_json::{Value, json};

const BOOK: &str = r"\documentclass{article}
\begin{document}
\tableofcontents
See section~\ref{one} on page~\pageref{one}.
\include{chapters/one}
\include{appendix/more/two}
\end{document}
";

const BOOK_FILES: [(&str, &str); 3] = [
    ("main.tex", BOOK),
    ("chapters/one.tex", "\\section{One}\\label{one}\nThe first chapter.\n"),
    ("appendix/more/two.tex", "\\section{Two}\\label{two}\nThe second chapter.\n"),
];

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

fn files_below(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                found.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    found.sort();
    found
}

fn fastex_pdf(arguments: &[&str], in_directory: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fastex")).arg("pdf").args(arguments).current_dir(in_directory).output().unwrap()
}

fn text_of(pdf: &Path) -> String {
    let output = Command::new("pdftotext").arg(pdf).arg("-").output().expect("pdftotext runs");
    assert!(output.status.success(), "{}: {}", pdf.display(), String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

async fn build_twice(root: &Path, text: &str, options: Value) -> (Server, Preview) {
    let (mut server, url) = Server::start(root, options);
    let mut preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, text);
    preview.next_build().await;
    server.change(&main, 2, json!([]));
    preview.next_build().await;
    (server, preview)
}

fn document(path: &Path) -> Value {
    json!({"textDocument": {"uri": uri(path)}})
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_s_auxiliary_files_make_one_run_enough() {
    let (_dir, root) = directory(&BOOK_FILES);
    write(&root, &[("fastex.toml", "output-directory = \"out\"\n")]);
    let (mut server, _preview) = build_twice(&root, BOOK, json!({"debounceMs": 10})).await;
    let expected = json!({"path": root.join("out/main.pdf"), "runs": 1});
    assert_eq!(server.request("fastex/pdf", json!(null)), expected);
    assert_eq!(server.request("fastex/pdf", document(&root.join("chapters/one.tex"))), expected);
    let text = text_of(&root.join("out/main.pdf"));
    assert!(text.contains("See section 1 on page 2."), "{text}");
    let files =
        ["appendix/more/two.tex", "chapters/one.tex", "fastex.toml", "main.tex", "out/main.pdf", "out/main.synctex.gz"];
    assert_eq!(files_below(&root), files, "only the PDF and its SyncTeX file are written to the project");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pdf_is_made_from_the_files_on_disk_and_the_last_one_survives_a_failure() {
    let saved = "\\documentclass{article}\n\\begin{document}\nSaved.\n\\end{document}\n";
    let (_dir, root) = directory(&[("main.tex", saved)]);
    let (mut server, _preview) =
        build_twice(&root, &saved.replace("Saved", "Unsaved"), json!({"debounceMs": 10})).await;
    let main = root.join("main.tex");
    assert_eq!(server.request("fastex/pdf", document(&main))["path"], json!(root.join("main.pdf")));
    let made = std::fs::read(root.join("main.pdf")).unwrap();
    assert!(text_of(&root.join("main.pdf")).contains("Saved."));

    write(&root, &[("main.tex", "\\documentclass{article}\n\\usepackage{no-such-package}\n\\begin{document}\n")]);
    let reply = server.request_reply("fastex/pdf", document(&main));
    let message = reply["error"]["message"].as_str().unwrap_or_else(|| panic!("no failure: {reply}"));
    let error = format!("{}:3: LaTeX Error: File `no-such-package.sty' not found.", main.display());
    assert_eq!(message, format!("TeX made no PDF of {}:\n{error}", main.display()));
    assert_eq!(std::fs::read(root.join("main.pdf")).unwrap(), made, "the old PDF stays");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_are_answered_during_a_run_and_a_shutdown_stops_it() {
    let saved = "\\loop\\iftrue\\repeat\n\\bye\n";
    let (_dir, root) = directory(&[("main.tex", saved)]);
    let (mut server, mut preview) = build_twice(&root, "Text.\n\\bye\n", json!({"debounceMs": 10})).await;
    let main = root.join("main.tex");
    for id in ["first", "second"] {
        server.send(json!({"jsonrpc": "2.0", "id": id, "method": "fastex/pdf", "params": document(&main)}));
    }
    server.request("fastex/preview", json!(null));
    server.change(&main, 3, json!([{"text": "Other text.\n\\bye\n"}]));
    preview.next_build().await;
    std::thread::sleep(Duration::from_millis(300));
    let started = Instant::now();
    server.send(json!({"jsonrpc": "2.0", "id": "stop", "method": "shutdown", "params": null}));
    let mut answered = Vec::new();
    while answered.len() < 3 {
        let message = server.next_message();
        if message.get("method").is_none() {
            answered.push((message["id"].as_str().unwrap().to_string(), message["error"]["message"].clone()));
        }
    }
    let stopped = json!("making the PDF was stopped");
    let expected =
        [("first".to_string(), stopped.clone()), ("second".to_string(), stopped), ("stop".to_string(), json!(null))];
    assert_eq!(answered, expected);
    assert!(started.elapsed() < Duration::from_secs(5), "stopping took {:?}", started.elapsed());
    assert!(!root.join("main.pdf").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_a_document_fails() {
    let (_dir, root) = directory(&[]);
    let (mut server, _) = Server::start(&root, json!({"languageFeatures": false}));
    let reply = server.request_reply("fastex/pdf", json!(null));
    assert_eq!(reply["error"]["message"], json!("no TeX document is open"));
    let reply = server.request_reply("fastex/pdf", document(&root.join("nothing.tex")));
    assert!(reply["error"]["message"].as_str().unwrap().contains("cannot read"), "{reply}");
    server.shutdown();
}

#[test]
fn the_command_line_runs_tex_until_the_document_settles() {
    let (_dir, root) = directory(&BOOK_FILES);
    let output = fastex_pdf(&["main.tex"], &root);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("{}\n", root.join("main.pdf").display()));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    let text = text_of(&root.join("main.pdf"));
    assert!(text.contains("See section 1 on page 2.") && text.contains("The second chapter."), "{text}");
    assert!(!root.join("main.aux").exists());
}

#[test]
fn settings_apply_on_the_command_line_as_in_the_preview() {
    let (_dir, root) = directory(&[
        ("paper/my root.tex", "\\input parts/text \\bye\n"),
        ("paper/parts/text.tex", "Text of a part.\n"),
        ("fastex.toml", "main = \"paper/my root.tex\"\nformat = \"plain\"\noutput-directory = \"../out\"\n"),
    ]);
    let made = |arguments: &[&str]| {
        let output = fastex_pdf(arguments, &root);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim_end().to_string()
    };
    assert_eq!(made(&["paper/parts/text.tex"]), root.join("out/my root.pdf").display().to_string());
    assert!(text_of(&root.join("out/my root.pdf")).contains("Text of a part."));
    let elsewhere = made(&["paper/parts/text.tex", "--output-directory", "elsewhere"]);
    assert_eq!(elsewhere, root.join("paper/elsewhere/my root.pdf").display().to_string());
}

#[test]
fn a_bibliography_in_the_output_directory_is_used() {
    let main = "\\documentclass{article}\n\\begin{document}\n\\cite{a}\n\\bibliography{refs}\n\\end{document}\n";
    let bbl = "\\begin{thebibliography}{1}\n\\bibitem{a} An entry made elsewhere.\n\\end{thebibliography}\n";
    let (_dir, root) = directory(&[("main.tex", main), ("out/main.bbl", bbl)]);
    let output = fastex_pdf(&["main.tex", "--output-directory", "out"], &root);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = text_of(&root.join("out/main.pdf"));
    assert!(text.contains("An entry made elsewhere.") && !text.contains("[?]"), "{text}");
    assert_eq!(std::fs::read_to_string(root.join("out/main.bbl")).unwrap(), bbl);
}

#[test]
fn errors_that_leave_a_pdf_are_reported_beside_it() {
    let main = "\\documentclass{article}\n\\begin{document}\nText \\nothing.\n\\input{part}\n\\end{document}\n";
    let (_dir, root) = directory(&[("main.tex", main), ("part.tex", "Fine.\n\n$x^$\n")]);
    let output = fastex_pdf(&["main.tex"], &root);
    assert!(output.status.success());
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    let lines: Vec<&str> = errors.lines().collect();
    assert_eq!(lines[0], format!("{}:3: Undefined control sequence.", root.join("main.tex").display()));
    assert!(lines[1].starts_with(&format!("{}:3: ", root.join("part.tex").display())), "{errors}");
    assert!(root.join("main.pdf").exists());
}

#[test]
fn a_document_that_never_settles_is_reported() {
    let main = "\\newcount\\n \\n=0 \\newread\\r \\openin\\r=\\jobname.count \\ifeof\\r\\else\\read\\r to\\x \\n=\\x\\fi\\closein\\r
\\advance\\n by1 \\newwrite\\w \\immediate\\openout\\w=\\jobname.count \\immediate\\write\\w{\\the\\n}\\immediate\\closeout\\w
Run \\the\\n. \\bye\n";
    let (_dir, root) = directory(&[("main.tex", main)]);
    let output = fastex_pdf(&["main.tex"], &root);
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{errors}");
    assert_eq!(errors, "the document does not settle: run 5 of TeX still changed main.count\n");
    assert!(text_of(&root.join("main.pdf")).contains("Run 5."));
}
