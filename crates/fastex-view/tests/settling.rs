//! Documents built again without an edit until the files they write for the next build
//! stay the same.

mod common;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{Preview, Server, insert, open, project, text, until, until_quiet, until_shown, uri, write};
use serde_json::{Value, json};

const REFERENCES: &str = "\\documentclass{article}\n\\begin{document}\n\\tableofcontents\n\\newpage\n\
    \\section{Alpha}\\label{alpha}\nSee~\\ref{omega} on page~\\pageref{omega}, not~\\ref{nowhere}.\n\\newpage\n\
    \\section{Omega}\\label{omega}\nThe end.\n\\end{document}\n";
const LINE_IN_ALPHA: u32 = 5;
const REFERENCE_TO_OMEGA: &str = "\\ref{omega}";

/// The settings of an editor that keeps the files TeX writes beside the document, and of
/// one that keeps them apart.
fn settings() -> [Value; 2] {
    [json!({"debounceMs": 0}), json!({"debounceMs": 0, "outputDirectory": "out"})]
}

/// How often the server has built since this was last asked, once nothing is left to build.
fn builds(server: &mut Server, main: &Path) -> usize {
    server.wait_until_built(main);
    let built = server.logs.iter().filter(|l| l.starts_with("fastex: built ")).count();
    server.logs.clear();
    built
}

/// The messages among `diagnostics` about references without a label.
fn undefined(diagnostics: &Value) -> Vec<String> {
    let messages = diagnostics.as_array().unwrap().iter().map(|d| d["message"].as_str().unwrap().to_string());
    messages.filter(|m| m.contains("Reference `")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_document_settles_without_an_edit() {
    for settings in settings() {
        let (_dir, root) = project(&[("main.tex", REFERENCES)]);
        let (mut server, mut preview, main) = open(&root, settings).await;
        let first = server.wait_for_diagnostics(&main);
        let found = undefined(&first);
        assert!(found.len() == 1 && found[0].contains("nowhere"), "only the label that does not exist: {found:?}");
        until(&mut preview, &["See2onpage3,not??.", "1Alpha2", "2Omega3"]).await;
        let built = builds(&mut server, &main);
        assert!((2..=4).contains(&built), "{built} builds");

        let line = REFERENCES.lines().nth(LINE_IN_ALPHA as usize).unwrap();
        let character = line.find(REFERENCE_TO_OMEGA).unwrap() + REFERENCE_TO_OMEGA.len() - 2;
        let position = json!({"line": LINE_IN_ALPHA, "character": character});
        let params = json!({"textDocument": {"uri": uri(&main)}, "position": position});
        let found = server.request("textDocument/definition", params);
        let label = REFERENCES.lines().position(|l| l.contains("\\label{omega}")).unwrap();
        let found = found.as_array().map_or(&found, |all| &all[0]);
        assert_eq!((&found["uri"], &found["range"]["start"]["line"]), (&json!(uri(&main)), &json!(label)), "{found}");
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_label_and_its_reference_settle_after_the_edit() {
    for settings in settings() {
        let (_dir, root) = project(&[("main.tex", REFERENCES)]);
        let (mut server, mut preview, main) = open(&root, settings).await;
        until(&mut preview, &["See2onpage3"]).await;
        builds(&mut server, &main);
        let added = "Now~\\ref{new} on page~\\pageref{new}.\n\\newpage\n\\section{New}\\label{new}\n";
        server.change(&main, 2, insert(LINE_IN_ALPHA, 0, added));
        let published = server.wait_for_diagnostics(&main);
        assert_eq!(undefined(&published).len(), 1, "{published}");
        until(&mut preview, &["Now2onpage3.", "See3onpage4", "2New3", "3Omega4"]).await;
        assert!(builds(&mut server, &main) <= 4);
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_that_moves_nothing_is_built_once() {
    for settings in settings() {
        let (_dir, root) = project(&[("main.tex", REFERENCES)]);
        let (mut server, mut preview, main) = open(&root, settings).await;
        until(&mut preview, &["See2onpage3"]).await;
        assert!(builds(&mut server, &main) > 1, "the document had to settle");
        server.change(&main, 2, insert(LINE_IN_ALPHA, 0, "Plain words. "));
        until(&mut preview, &["Plainwords.See2onpage3"]).await;
        assert_eq!(builds(&mut server, &main), 1);
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_opened_with_its_files_on_disk_is_built_once() {
    for settings in settings() {
        let (_dir, root) = project(&[("main.tex", REFERENCES), ("out/keep", "")]);
        let directory = format!("-output-directory={}", settings["outputDirectory"].as_str().unwrap_or("."));
        for _ in 0..3 {
            let mut command = Command::new("pdflatex");
            let run = command.args(["-interaction=batchmode", &directory, "main"]).current_dir(&root).output();
            assert!(run.unwrap().status.success());
        }
        let (mut server, mut preview, main) = open(&root, settings).await;
        until(&mut preview, &["See2onpage3"]).await;
        assert_eq!(builds(&mut server, &main), 1);
        server.shutdown();
    }
}

/// A document that counts its builds in a file, and so never settles.
fn restless() -> String {
    let counter = "\\newcount\\runs \\newread\\counter \\newwrite\\record\n\\openin\\counter=runs.txt \\ifeof\\counter\\else \
        \\read\\counter to\\before \\runs=\\before\\fi\n\\closein\\counter \\advance\\runs by 1\n\\immediate\\openout\\record=runs.txt \
        \\immediate\\write\\record{\\the\\runs}\\immediate\\closeout\\record\n";
    format!(
        "\\documentclass{{article}}\n{counter}\\begin{{document}}\nRun \\the\\runs.\n\n{}\\end{{document}}\n",
        "A paragraph of its own, with several words in it.\n\n".repeat(40)
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_that_never_settles_is_given_up_on() {
    let source = restless();
    let (_dir, root) = project(&[("main.tex", &source)]);
    let (mut server, mut preview, main) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["Run1."]).await;
    server.wait_until_built(&main);
    let given_up = |server: &Server| server.logs.iter().filter(|l| l.contains("does not settle")).count();
    assert_eq!(given_up(&server), 1, "{:#?}", server.logs);
    assert_eq!(builds(&mut server, &main), 8);
    until_quiet(&mut preview).await;

    let line = source.lines().position(|l| l.starts_with("Run")).unwrap() as u32;
    server.change(&main, 2, insert(line, 0, "Once. "));
    until(&mut preview, &["Once.Run"]).await;
    server.wait_until_built(&main);
    assert_eq!(given_up(&server), 0, "it was said before");
    assert!(builds(&mut server, &main) <= 2, "an edit does not start all the builds again");

    for version in 3..23 {
        let word = format!("w{version}");
        let edited = Instant::now();
        server.change(&main, version, insert(line, 0, &format!("{word} ")));
        until(&mut preview, &[&word]).await;
        assert!(edited.elapsed() < Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 2 }));
    }
    server.wait_until_built(&main);
    assert_eq!(given_up(&server), 0);
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_that_ends_early_is_not_repeated() {
    let (_dir, root) = project(&[("main.tex", REFERENCES)]);
    let (mut server, mut preview, main) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["See2onpage3"]).await;
    builds(&mut server, &main);
    server.change(&main, 2, insert(LINE_IN_ALPHA, 0, "\\section{New}\n\\endinput\n"));
    let doc = preview.next_build().await;
    assert!(doc["errors"].to_string().contains("Emergency stop"), "{doc}");
    assert_eq!(builds(&mut server, &main), 1);
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_document_makes_only_when_it_is_missing_follows_the_source() {
    for settings in settings() {
        let source = "\\begin{filecontents}{part.tex}\nThe first text.\n\\end{filecontents}\n\\documentclass{article}\n\
                  \\begin{document}\n\\input{part.tex}\n\nWords.\n\\end{document}\n";
        let (_dir, root) = project(&[("main.tex", source)]);
        let (mut server, mut preview, main) = open(&root, settings).await;
        until(&mut preview, &["Thefirsttext."]).await;
        builds(&mut server, &main);
        server.change(&main, 2, insert(7, 0, "More. "));
        until(&mut preview, &["More.Words."]).await;
        assert_eq!(builds(&mut server, &main), 1);
        for (version, word) in [(3, "one"), (4, "two")] {
            server.change(&main, version, insert(1, 4, &format!("{word} ")));
            until(&mut preview, &[&format!("The{word}")]).await;
            server.wait_until_built(&main);
            until_quiet(&mut preview).await;
            assert!(text(&preview).contains(&format!("The{word}")));
        }
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn chapters_left_out_keep_their_labels() {
    for settings in settings() {
        let main_text =
            "\\documentclass{report}\n\n\\begin{document}\n\\include{one}\n\\include{two}\n\\end{document}\n";
        let (_dir, root) = project(&[("main.tex", main_text)]);
        write(&root, &[("one.tex", "\\chapter{One}\nSee~\\ref{two}.\n"), ("two.tex", "\\chapter{Two}\\label{two}\n")]);
        let (mut server, mut preview, main) = open(&root, settings).await;
        until(&mut preview, &["See2."]).await;
        server.wait_until_built(&main);
        until_quiet(&mut preview).await;
        server.change(&main, 2, insert(1, 0, "\\includeonly{one}"));
        preview.next_build().await;
        server.wait_until_built(&main);
        until_quiet(&mut preview).await;
        let shown = text(&preview);
        assert!(shown.contains("See2.") && !shown.contains("Chapter2"), "{shown}");
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_during_the_update_of_the_references_is_shown_before_they_settle() {
    let slow =
        "\\count255=0\n\\loop\\ifnum\\count255<40000 Filler text for a slow build. \\advance\\count255 by 1 \\repeat\n";
    let source = REFERENCES.replace("The end.", &format!("{slow}The end."));
    let (_dir, root) = project(&[("main.tex", &source)]);
    let (mut server, url) = Server::start_unverified(&root, json!({"debounceMs": 0}));
    let mut preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, &source);
    until(&mut preview, &["See??"]).await;
    server.change(&main, 2, insert(LINE_IN_ALPHA, 0, "Typed. "));
    until(&mut preview, &["Typed.See2onpage3"]).await;
    builds(&mut server, &main);
    server.change(&main, 3, insert(LINE_IN_ALPHA, 0, "\\section{New}"));
    until_shown(&mut preview, &["NewTyped."]).await;
    server.change(&main, 4, insert(LINE_IN_ALPHA, 0, "Again. "));
    until(&mut preview, &["Again.2NewTyped.See3onpage3"]).await;
    server.shutdown();
}
