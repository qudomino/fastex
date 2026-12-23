//! Bibliographies made by the preview itself, from unsaved buffers, compared with
//! those of TeX Live's pdfLaTeX with BibTeX or biber.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use common::{BUILD_WAIT, Preview, Server, insert, uri};
use serde_json::{Value, json};

const PDF_MODE_SP: i64 = 34;
/// Longer than any pause between the builds that follow an edit.
const QUIET: Duration = Duration::from_millis(1500);

const BIBTEX: &str = "\\documentclass{article}\n\\begin{document}\n\\section{One}\\label{one}\n\
    A word \\cite{knuth}, and Section~\\ref{one}.\n\n\\bibliographystyle{unsrt}\n\\bibliography{refs}\n\\end{document}\n";
const BIBLATEX: &str = "\\documentclass{article}\n\\usepackage[backend=biber]{biblatex}\n\\addbibresource{refs.bib}\n\
    \\begin{document}\n\\section{One}\\label{one}\nA word \\cite{knuth}, and Section~\\ref{one}.\n\n\
    \\printbibliography\n\\end{document}\n";
const REFS: &str = "@book{knuth, author = {Donald E. Knuth}, title = {Computers}, publisher = {Addison}, year = 1986}\n\
    @article{turing, author = {Alan Turing}, title = {Machinery}, journal = {Mind}, year = 1950}\n\
    @article{zebra, author = {Zoe Zebra}, title = {Stripes}, journal = {Zoology}, year = 1999}\n";
const LINE_WITH_CITATION: u32 = 3;
const BIBLATEX_LINE_WITH_CITATION: u32 = 5;

fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    write(&root, files);
    (dir, root)
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn contents(root: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let modified = path.metadata().unwrap().modified().unwrap();
            let bytes = if path.is_dir() { Vec::new() } else { std::fs::read(&path).unwrap() };
            if path.is_dir() {
                directories.push(path.clone());
            }
            found.insert(path, (modified, bytes));
        }
    }
    found
}

fn runs(program: &str) -> bool {
    let found = Command::new(program).arg("--version").output().is_ok_and(|o| o.status.success());
    if !found {
        eprintln!("skipped: {program} is not installed");
    }
    found
}

/// The text of all pages without spaces, which depend on how runs are split.
fn text(preview: &Preview) -> String {
    let pages = (0..preview.pages.len()).flat_map(|i| preview.texts(i));
    pages.collect::<String>().split_whitespace().collect()
}

fn assert_exact(doc: &Value) {
    let errors = doc["errors"].to_string();
    assert!(!errors.contains("differs from a build from scratch"), "{errors}");
}

/// Waits for the build whose pages contain every one of `wanted`, and returns the
/// number of builds it took.
async fn until(preview: &mut Preview, wanted: &[&str]) -> usize {
    let deadline = Instant::now() + BUILD_WAIT;
    for builds in 1.. {
        let doc = preview.next_build().await;
        assert_exact(&doc);
        let shown = text(preview);
        if wanted.iter().all(|w| shown.contains(w)) {
            return builds;
        }
        assert!(Instant::now() < deadline, "no build shows {wanted:?}; the last shows {shown}");
    }
    unreachable!()
}

/// Waits until no more builds arrive and returns how many did.
async fn until_quiet(preview: &mut Preview) -> usize {
    let mut builds = 0;
    while let Ok(doc) = tokio::time::timeout(QUIET, preview.next_build()).await {
        assert_exact(&doc);
        builds += 1;
        assert!(builds < 20, "the builds do not stop");
    }
    builds
}

fn drawn(preview: &Preview) -> Vec<Vec<String>> {
    (0..preview.pages.len()).map(|i| preview.drawn(i)).collect()
}

/// The pages of `main.tex` after pdfLaTeX, `program` and pdfLaTeX twice more.
async fn pages_of_tex_live(files: &[(&str, &str)], program: &str) -> Vec<Vec<String>> {
    let (_dir, root) = project(files);
    let run = |program: &str, arguments: &[&str]| {
        let output = Command::new(program).args(arguments).current_dir(&root).output().unwrap();
        assert!(output.status.success(), "{program}: {}", String::from_utf8_lossy(&output.stdout));
    };
    for program in ["pdflatex", program, "pdflatex", "pdflatex", "pdflatex"] {
        let interaction: &[&str] = if program == "pdflatex" { &["-interaction=nonstopmode"] } else { &[] };
        run(program, &[interaction, &["main"]].concat());
    }
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 0}), &["--engine", "texlive"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&root.join("main.tex"), files.iter().find(|(name, _)| *name == "main.tex").unwrap().1);
    preview.next_build().await;
    let pages = drawn(&preview);
    server.shutdown();
    pages
}

fn assert_same_pages(ours: &[Vec<String>], theirs: &[Vec<String>]) {
    assert_eq!(ours.len(), theirs.len(), "page count");
    for (i, (a, b)) in ours.iter().zip(theirs).enumerate() {
        if let Some(at) = a.iter().zip(b).position(|(x, y)| !Preview::same_drawn_item(x, y, PDF_MODE_SP)) {
            panic!("page {} differs at item {at}: fastex {} vs pdfTeX {}", i + 1, a[at], b[at]);
        }
        assert_eq!(a.len(), b.len(), "page {} item count", i + 1);
    }
    eprintln!("{} pages identical", ours.len());
}

fn with_line_changed(text: &str, line: u32, at: u32, inserted: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    lines[line as usize].insert_str(at as usize, inserted);
    lines.join("\n") + "\n"
}

async fn open(root: &Path, options: Value) -> (Server, Preview, PathBuf) {
    let (mut server, url) = Server::start(root, options);
    let preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, &std::fs::read_to_string(&main).unwrap());
    (server, preview, main)
}

async fn log_page(url: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let address = url.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!("GET /log HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.unwrap();
    String::from_utf8_lossy(&reply).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_citation_in_an_unsaved_buffer_appears_with_its_number_and_entry() {
    let files = [("main.tex", BIBTEX), ("refs.bib", REFS)];
    let (_dir, root) = project(&files);
    let before = contents(&root);
    let (mut server, mut preview, main) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["word[1]", "[1]DonaldE.Knuth"]).await;
    until_quiet(&mut preview).await;
    assert_same_pages(&drawn(&preview), &pages_of_tex_live(&files, "bibtex").await);

    server.change(&main, 2, insert(LINE_WITH_CITATION, 0, "First \\cite{turing}. "));
    let builds = until(&mut preview, &["First[1]", "word[2]", "[1]AlanTuring", "[2]DonaldE.Knuth"]).await;
    let more = until_quiet(&mut preview).await;
    eprintln!("the citation shows after {builds} builds, {more} more settle the document");
    let edited = with_line_changed(BIBTEX, LINE_WITH_CITATION, 0, "First \\cite{turing}. ");
    let reference = pages_of_tex_live(&[("main.tex", &edited), ("refs.bib", REFS)], "bibtex").await;
    assert_same_pages(&drawn(&preview), &reference);
    assert_eq!(contents(&root), before, "nothing is written into the project");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_that_leaves_the_citations_alone_makes_no_bibliography() {
    let (_dir, root) = project(&[("main.tex", BIBTEX), ("refs.bib", REFS)]);
    let (mut server, mut preview, main) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["word[1]"]).await;
    until_quiet(&mut preview).await;
    server.drain_logs();
    server.logs.clear();
    server.change(&main, 2, insert(LINE_WITH_CITATION, 0, "More. "));
    until(&mut preview, &["More.Aword[1]"]).await;
    assert_eq!(until_quiet(&mut preview).await, 0, "one build suffices");
    server.drain_logs();
    assert!(!server.logs.iter().any(|l| l.contains("BibTeX")), "{:#?}", server.logs);
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_of_an_unsaved_database_shows() {
    let (_dir, root) = project(&[("main.tex", BIBTEX), ("refs.bib", REFS)]);
    let (mut server, mut preview, _) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["[1]DonaldE.Knuth.Computers."]).await;
    until_quiet(&mut preview).await;
    let refs = root.join("refs.bib");
    server.open(&refs, REFS);
    assert!(until_quiet(&mut preview).await <= 1, "opening the file changes nothing");
    let at = REFS.lines().next().unwrap().find("Computers").unwrap() as u32;
    server.change(&refs, 2, insert(0, at, "Unsaved "));
    until(&mut preview, &["[1]DonaldE.Knuth.UnsavedComputers."]).await;
    until_quiet(&mut preview).await;
    server.notify("textDocument/didClose", json!({"textDocument": {"uri": uri(&refs)}}));
    until(&mut preview, &["[1]DonaldE.Knuth.Computers."]).await;
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_bibliography_on_disk_loses() {
    let stale = "\\begin{thebibliography}{1}\n\\bibitem{knuth} Stale entry.\n\\end{thebibliography}\n";
    for (place, settings) in [("out/main.bbl", "output-directory = \"out\"\n"), ("main.bbl", "")] {
        let (_dir, root) =
            project(&[("main.tex", BIBTEX), ("refs.bib", REFS), (place, stale), ("fastex.toml", settings)]);
        let before = contents(&root);
        let (mut server, mut preview, main) = open(&root, json!({"debounceMs": 0})).await;
        let doc = preview.next_build().await;
        assert_exact(&doc);
        assert!(text(&preview).contains("Staleentry"), "the file on disk is used until there is another");
        until(&mut preview, &["word[1]", "[1]DonaldE.Knuth"]).await;
        assert!(!text(&preview).contains("Staleentry"));
        until_quiet(&mut preview).await;
        server.change(&main, 2, insert(LINE_WITH_CITATION, 0, "First \\cite{turing}. "));
        until(&mut preview, &["First[1]", "[1]AlanTuring"]).await;
        until_quiet(&mut preview).await;
        assert_eq!(contents(&root), before, "nothing is written into the project");
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bibliography_on_disk_is_replaced_without_building_from_the_start() {
    for settings in ["output-directory = \"out\"\n", ""] {
        let long = BIBTEX.replace("A word", &format!("{}A word", "A paragraph of its own.\n\n".repeat(20)));
        let (_dir, root) = project(&[("main.tex", &long), ("refs.bib", REFS), ("fastex.toml", settings)]);
        let out = if settings.is_empty() { root.clone() } else { root.join("out") };
        std::fs::create_dir_all(&out).unwrap();
        for program in ["pdflatex", "bibtex", "pdflatex", "pdflatex"] {
            let mut command = Command::new(program);
            command.current_dir(&out).arg("main").env("TEXINPUTS", format!("{}:", root.display()));
            assert!(command.env("BIBINPUTS", &root).output().unwrap().status.success(), "{program}");
        }
        write(&root, &[("refs.bib", &REFS.replace("Computers", "Newer Computers"))]);
        let (mut server, mut preview, _) = open(&root, json!({"debounceMs": 0})).await;
        let doc = preview.next_build().await;
        assert_exact(&doc);
        assert!(text(&preview).contains("[1]DonaldE.Knuth.Computers"), "{}", text(&preview));
        until(&mut preview, &["word[1]", "[1]DonaldE.Knuth.NewerComputers"]).await;
        until_quiet(&mut preview).await;
        server.drain_logs();
        let built: Vec<&String> = server.logs.iter().filter(|l| l.starts_with("fastex: built ")).collect();
        let from_the_start = built.iter().filter(|l| l.contains("built from the start")).count();
        assert_eq!(from_the_start, 1, "only the first build starts from the beginning: {built:#?}");
        server.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn citations_in_included_chapters_count() {
    let main = "\\documentclass{report}\n\\begin{document}\n\\include{one}\n\\include{two}\n\
                \\bibliographystyle{plain}\n\\bibliography{refs}\n\\end{document}\n";
    let two = "\\chapter{Two}\nLater \\cite{zebra}.\n";
    let files = [("main.tex", main), ("one.tex", "\\chapter{One}\nEarly \\cite{knuth}.\n"), ("two.tex", two)];
    let files = [&files[..], &[("refs.bib", REFS)]].concat();
    let (_dir, root) = project(&files);
    let (mut server, mut preview, _) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["Early[1]", "Later[2]", "[2]ZoeZebra"]).await;
    until_quiet(&mut preview).await;
    assert_same_pages(&drawn(&preview), &pages_of_tex_live(&files, "bibtex").await);
    let chapter = root.join("two.tex");
    server.open(&chapter, two);
    server.change(&chapter, 2, insert(1, 0, "Also \\cite{turing}. "));
    until(&mut preview, &["Early[1]", "Also[2]", "Later[3]", "[2]AlanTuring"]).await;
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_in_a_database_keeps_the_last_bibliography() {
    let (_dir, root) = project(&[("main.tex", BIBTEX), ("refs.bib", REFS)]);
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 0}));
    let mut preview = Preview::connect(&url).await;
    server.open(&root.join("main.tex"), BIBTEX);
    until(&mut preview, &["[1]DonaldE.Knuth.Computers."]).await;
    until_quiet(&mut preview).await;
    let refs = root.join("refs.bib");
    server.open(&refs, REFS);
    let at = REFS.find("title").unwrap() as u32;
    server.change(&refs, 2, insert(0, at, "{ "));
    let failed = server.wait_for_log("fastex: BibTeX failed on ");
    until_quiet(&mut preview).await;
    assert!(text(&preview).contains("[1]DonaldE.Knuth.Computers."), "{}", text(&preview));
    let log = log_page(&url).await;
    assert!(log.contains("BibTeX on main:") && log.contains("of file refs.bib"), "{failed}\n{log}");
    server.change(&refs, 3, json!([{"range": {"start": {"line": 0, "character": at}, "end": {"line": 0, "character": at + 2}}, "text": ""}]));
    until_quiet(&mut preview).await;
    let log = log_page(&url).await;
    assert!(!log.contains("error message"), "{log}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn biber_makes_the_bibliography_of_a_biblatex_document() {
    if !runs("biber") {
        return;
    }
    let files = [("main.tex", BIBLATEX), ("refs.bib", REFS)];
    let (_dir, root) = project(&files);
    let before = contents(&root);
    let (mut server, mut preview, main) = open(&root, json!({"debounceMs": 0})).await;
    until(&mut preview, &["word[1]", "[1]DonaldE.Knuth"]).await;
    until_quiet(&mut preview).await;
    assert_same_pages(&drawn(&preview), &pages_of_tex_live(&files, "biber").await);

    let refs = root.join("refs.bib");
    server.open(&refs, REFS);
    let at = REFS.lines().nth(1).unwrap().find("Machinery").unwrap() as u32;
    server.change(&refs, 2, insert(1, at, "Unsaved "));
    server.change(&main, 2, insert(BIBLATEX_LINE_WITH_CITATION, 0, "First \\cite{turing}. "));
    until(&mut preview, &["First[2]", "word[1]", "[2]AlanTuring.\u{201c}UnsavedMachinery"]).await;
    until_quiet(&mut preview).await;
    let edited = with_line_changed(BIBLATEX, BIBLATEX_LINE_WITH_CITATION, 0, "First \\cite{turing}. ");
    let database = with_line_changed(REFS, 1, at, "Unsaved ");
    let reference = pages_of_tex_live(&[("main.tex", &edited), ("refs.bib", &database)], "biber").await;
    assert_same_pages(&drawn(&preview), &reference);
    assert_eq!(contents(&root), before, "nothing is written into the project");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_goes_on_while_biber_runs() {
    if !runs("biber") {
        return;
    }
    let (_dir, root) = project(&[("main.tex", BIBLATEX), ("refs.bib", REFS)]);
    let (mut server, url) = Server::start_unverified(&root, json!({"debounceMs": 0}));
    let mut preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, BIBLATEX);
    until(&mut preview, &["word[1]"]).await;
    until_quiet(&mut preview).await;
    server.drain_logs();
    server.logs.clear();
    server.change(&main, 2, insert(BIBLATEX_LINE_WITH_CITATION, 0, " First \\cite{zebra}. "));
    let mut waits = Vec::new();
    let mut version = 3;
    while !text(&preview).contains("ZoeZebra") {
        let word = format!("w{version}");
        let edited = Instant::now();
        server.change(&main, version, insert(BIBLATEX_LINE_WITH_CITATION, 0, &word));
        until(&mut preview, &[&word]).await;
        waits.push(edited.elapsed());
        tokio::time::sleep(Duration::from_millis(50)).await;
        version += 1;
        assert!(version < 2000, "biber never finished");
    }
    waits.sort();
    let (median, longest) = (waits[waits.len() / 2], waits[waits.len() - 1]);
    eprintln!("{} edits while biber ran: median {median:.1?}, longest {longest:.1?}", waits.len());
    assert!(waits.len() >= 5, "biber ran during the edits");
    assert!(longest < Duration::from_millis(1000), "{waits:?}");
    server.shutdown();
}

/// A directory with only the programs of TeX Live named here, and scripts of our own.
fn programs(names: &[&str], scripts: &[(&str, String)]) -> (tempfile::TempDir, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        let path = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|d| d.join(name)).find(|p| p.exists());
        std::os::unix::fs::symlink(path.unwrap(), dir.path().join(name)).unwrap();
    }
    for (name, script) in scripts {
        let path = dir.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:/usr/bin:/bin", dir.path().display());
    (dir, path)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_biber_is_reported_once() {
    if ["/usr/bin/biber", "/bin/biber"].iter().any(|p| Path::new(p).exists()) {
        eprintln!("skipped: biber is in a system directory");
        return;
    }
    let (_dir, root) = project(&[("main.tex", BIBLATEX), ("refs.bib", REFS)]);
    let (_programs, path) = programs(&["pdftex", "kpsewhich"], &[]);
    let (mut server, url) = Server::start_with_path(&root, json!({"debounceMs": 0}), &path);
    let mut preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, BIBLATEX);
    until(&mut preview, &["word"]).await;
    until_quiet(&mut preview).await;
    server.change(&main, 2, insert(BIBLATEX_LINE_WITH_CITATION, 0, "First \\cite{turing}. "));
    until_quiet(&mut preview).await;
    server.drain_logs();
    let about: Vec<&String> = server.logs.iter().filter(|l| l.contains("tlmgr install biber")).collect();
    assert_eq!(about.len(), 1, "{:#?}", server.logs);
    assert!(log_page(&url).await.contains("tlmgr install biber"));
    server.shutdown();
}

fn alive(pid: &str) -> bool {
    Command::new("kill").args(["-0", pid]).output().unwrap().status.success()
}

#[tokio::test(flavor = "multi_thread")]
async fn biber_is_killed_when_out_of_date_and_at_shutdown() {
    let (_dir, root) = project(&[("main.tex", BIBLATEX), ("refs.bib", REFS)]);
    let record = tempfile::NamedTempFile::new().unwrap();
    let script = format!("#!/bin/sh\necho $$ >> '{}'\nexec sleep 600\n", record.path().display());
    let (_programs, path) = programs(&["pdftex", "kpsewhich"], &[("biber", script)]);
    let (mut server, url) = Server::start_with_path(&root, json!({"debounceMs": 0}), &path);
    let mut preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, BIBLATEX);
    let started = async |count: usize| {
        let deadline = Instant::now() + BUILD_WAIT;
        loop {
            let text = std::fs::read_to_string(record.path()).unwrap();
            let pids: Vec<String> = text.lines().map(str::to_string).collect();
            if pids.len() >= count {
                return pids;
            }
            assert!(Instant::now() < deadline, "biber was started {} times", pids.len());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let first = started(1).await;
    server.change(&main, 2, insert(BIBLATEX_LINE_WITH_CITATION, 0, "More. "));
    until(&mut preview, &["More."]).await;
    tokio::time::sleep(QUIET).await;
    assert!(alive(&first[0]), "an edit that leaves the citations alone does not stop it");
    server.change(&main, 3, insert(BIBLATEX_LINE_WITH_CITATION, 0, "First \\cite{turing}. "));
    let both = started(2).await;
    assert!(!alive(&both[0]), "the run that is out of date is stopped");
    assert!(alive(&both[1]));
    server.shutdown();
    assert!(!alive(&both[1]), "shutting down stops the run");
}

#[test]
fn compare_needs_no_other_program_to_have_run() {
    let documents = [("main.tex", BIBTEX), ("biblatex.tex", BIBLATEX)];
    let documents = if runs("biber") { &documents[..] } else { &documents[..1] };
    let (_dir, root) = project(&[documents, &[("refs.bib", REFS)]].concat());
    let before = contents(&root);
    let work = tempfile::tempdir().unwrap();
    let fastex = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_fastex")).args(arguments).output().unwrap();
        let (out, err) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{arguments:?}:\n{out}\n{err}");
        out.into_owned()
    };
    for (name, _) in documents {
        let source = root.join(name);
        let source = source.to_str().unwrap();
        let table = fastex(&["compare", "--fastex", "--work-dir", work.path().to_str().unwrap(), source]);
        eprintln!("{table}");
        let row = table.lines().last().unwrap();
        let tolerant = row.split('|').nth(6).unwrap();
        let percent: f64 = tolerant[tolerant.find('(').unwrap() + 1..tolerant.find('%').unwrap()].parse().unwrap();
        assert!(percent <= 0.5, "{name}: {row}");
        let reference = work.path().join(format!("{}-pdf", name.trim_end_matches(".tex")));
        let bbl = std::fs::read_to_string(reference.join(name.replace(".tex", ".bbl"))).unwrap();
        assert!(bbl.contains("Knuth"), "{bbl}");
        let page = work.path().join("page.svg");
        fastex(&["render", source, "-o", page.to_str().unwrap()]);
    }
    assert_eq!(contents(&root), before, "nothing is written into the project");
}

fn text_of(pdf: &Path) -> String {
    let output = Command::new("pdftotext").arg(pdf).arg("-").output().expect("pdftotext runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).split_whitespace().collect()
}

#[test]
fn a_pdf_from_the_command_line_has_its_bibliography() {
    let documents = [("main.tex", BIBTEX), ("biblatex.tex", BIBLATEX)];
    let documents = if runs("biber") { &documents[..] } else { &documents[..1] };
    let stale = "\\begin{thebibliography}{1}\n\\bibitem{knuth} Stale entry.\n\\end{thebibliography}\n";
    let library = tempfile::tempdir().unwrap();
    write(library.path(), &[("refs.bib", REFS)]);
    for (name, text) in documents {
        for files in [&[][..], &[("main.bbl", stale)]] {
            let (_dir, root) = project(&[&[(*name, *text)], files].concat());
            let output = Command::new(env!("CARGO_BIN_EXE_fastex"))
                .arg("pdf")
                .arg(root.join(name))
                .env("BIBINPUTS", format!("{}:", library.path().display()))
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            let made = text_of(&root.join(name.replace(".tex", ".pdf")));
            assert!(made.contains("word[1]") && made.contains("[1]DonaldE.Knuth"), "{made}");
            let kept = std::fs::read_to_string(root.join("main.bbl")).ok();
            assert_eq!(kept.as_deref(), files.first().map(|(_, text)| *text), "no .bbl is written");
        }
    }
}

#[test]
fn a_pdf_names_the_errors_in_a_database() {
    let (_dir, root) = project(&[("main.tex", BIBTEX), ("refs.bib", &REFS.replace("title = {Machinery},", "title {"))]);
    let main = root.join("main.tex");
    let output = Command::new(env!("CARGO_BIN_EXE_fastex")).arg("pdf").arg(main).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert!(errors.contains(&format!("{}:2: ", root.join("refs.bib").display())), "{errors}");
    assert!(text_of(&root.join("main.pdf")).contains("[1]DonaldE.Knuth"), "the rest of the database is used");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_preview_s_bibliography_makes_one_run_enough_and_unsaved_databases_stay_out_of_the_pdf() {
    let documents = [("BibTeX", BIBTEX), ("biber", BIBLATEX)];
    for (program, text) in if runs("biber") { &documents[..] } else { &documents[..1] } {
        let (_dir, root) = project(&[("main.tex", text), ("refs.bib", REFS)]);
        let (mut server, mut preview, _) = open(&root, json!({"debounceMs": 0})).await;
        until(&mut preview, &["word[1]", "[1]DonaldE.Knuth"]).await;
        until_quiet(&mut preview).await;
        let made = server.request("fastex/pdf", json!(null));
        assert_eq!(made, json!({"path": root.join("main.pdf"), "runs": 1}), "{program}");
        assert!(text_of(&root.join("main.pdf")).contains("[1]DonaldE.Knuth.Computers"), "{program}");

        let refs = root.join("refs.bib");
        server.open(&refs, REFS);
        let at = REFS.lines().next().unwrap().find("Computers").unwrap() as u32;
        server.change(&refs, 2, insert(0, at, "Unsaved "));
        until(&mut preview, &["UnsavedComputers"]).await;
        until_quiet(&mut preview).await;
        server.request("fastex/pdf", json!(null));
        let saved = text_of(&root.join("main.pdf"));
        assert!(saved.contains("[1]DonaldE.Knuth.Computers"), "{program}: {saved}");
        server.shutdown();
    }
}

const SAMPLES: i32 = 11;

/// Prints how long a new citation takes to show with its number and entry, on a
/// document of about 30 pages with 60 entries.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement"]
async fn time_from_a_citation_to_the_final_pages() {
    let entries: String = (0..90)
        .map(|i| {
            format!("@article{{key{i:02}, author = {{Author Number{i:02}}}, title = {{Title {i:02}}}, journal = {{Journal}}, year = {}}}\n", 1900 + i)
        })
        .collect();
    for (program, preamble, ending) in [
        ("BibTeX", "", "\\bibliographystyle{unsrt}\n\\bibliography{refs}\n"),
        (
            "biber",
            "\\usepackage[backend=biber,sorting=none]{biblatex}\n\\addbibresource{refs.bib}\n",
            "\\printbibliography\n",
        ),
    ] {
        let mut main = format!("\\documentclass{{article}}\n{preamble}\\begin{{document}}\n");
        for i in 0..60 {
            main.push_str(&format!("\\section{{Part {i}}}\\label{{s{i}}}\n"));
            for _ in 0..4 {
                main.push_str(&format!(
                    "{} See \\cite{{key{i:02}}} and Section~\\ref{{s{i}}}.\n\n",
                    "Words fill this line of the paragraph. ".repeat(12)
                ));
            }
        }
        main.push_str(ending);
        main.push_str("\\end{document}\n");
        let (_dir, root) = project(&[("main.tex", &main), ("refs.bib", &entries)]);
        let (mut server, url) = Server::start_unverified(&root, json!({}));
        let mut preview = Preview::connect(&url).await;
        let path = root.join("main.tex");
        server.open(&path, &main);
        until(&mut preview, &["[60]", "Number59"]).await;
        until_quiet(&mut preview).await;
        let pages = preview.pages.len();
        let line = main.lines().position(|l| l.starts_with("\\section{Part 30}")).unwrap() as u32 + 1;
        let (mut first, mut last) = (Vec::new(), Vec::new());
        for sample in 0..SAMPLES {
            let key = 60 + sample;
            let mark = format!("Mark{key}");
            let edited = Instant::now();
            server.change(&path, 2 + sample, insert(line, 0, &format!("{mark} \\cite{{key{key}}}. ")));
            until(&mut preview, &[&mark]).await;
            first.push(edited.elapsed());
            let (mut finished, mut shown) = (edited.elapsed(), drawn(&preview));
            while tokio::time::timeout(QUIET * 6, preview.next_build()).await.is_ok() {
                let now = drawn(&preview);
                if now != shown {
                    (finished, shown) = (edited.elapsed(), now);
                }
            }
            let pages = text(&preview);
            let shown = pages.split(&mark).nth(1).map(|after| after.chars().take(40).collect::<String>());
            assert!(shown.as_ref().is_some_and(|s| s.starts_with("[31]")), "{mark} is followed by {shown:?}");
            assert!(text(&preview).contains(&format!("Number{key}")), "the entry is listed");
            last.push(finished);
        }
        for (what, times) in [("first pages", &mut first), ("final pages", &mut last)] {
            times.sort();
            println!(
                "{program}, {pages} pages, {what}: median {} ms, fastest {} ms, slowest {} ms",
                times[times.len() / 2].as_millis(),
                times[0].as_millis(),
                times[times.len() - 1].as_millis()
            );
        }
        server.drain_logs();
        for line in server.logs.iter().rev().take(6).collect::<Vec<_>>().into_iter().rev() {
            println!("  {line}");
        }
        server.shutdown();
    }
}
