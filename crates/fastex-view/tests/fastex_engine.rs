mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Preview, Server, get, insert};
use serde_json::{Value, json};

const PLAIN: &str = r"\hsize=4in \vsize=5in
\def\words{The quick brown fox jumps over the lazy dog, while a sphinx of black quartz judges my vow. }
\centerline{\bf A plain document}
\medskip
VERSION one, with inline math $a^2+b^2=c^2$ and $\sum_{n=1}^\infty 1/n^2$, {\it italic} and {\tt typewriter} text.
\words\words
$$\int_0^\infty e^{-x^2}\,dx={\sqrt\pi\over2}\eqno(1)$$
\count1=0 \loop\ifnum\count1<12 \words\words\words\endgraf \advance\count1 by 1 \repeat
Text with a footnote\footnote*{A footnote at the foot of the page.} and more \words
\input chapter
\bye
";

const CHAPTER: &str = "The chapter as saved on disk. \\words\n";

fn project(dir: &Path) -> (PathBuf, PathBuf) {
    let main = dir.join("main.tex");
    let chapter = dir.join("chapter.tex");
    std::fs::write(&main, PLAIN).unwrap();
    std::fs::write(&chapter, CHAPTER).unwrap();
    (main, chapter)
}

fn engine_of(doc: &Value) -> &str {
    doc["engine"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_documents_build_on_fastex_from_unsaved_buffers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (main, chapter) = project(&root);
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 20}), &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;

    server.open(&main, PLAIN);
    let doc = preview.next_build().await;
    assert_eq!(engine_of(&doc), "fastex", "{doc}");
    assert_eq!(doc["errors"], json!([]), "{doc}");
    let saved = preview.pages.clone();
    assert!(saved.len() >= 2, "the document spans pages: {doc}");

    server.change(
        &main,
        2,
        json!([{"range": {"start": {"line": 4, "character": 8}, "end": {"line": 4, "character": 11}}, "text": "eno"}]),
    );
    let doc = preview.next_build().await;
    assert_eq!(engine_of(&doc), "fastex", "{doc}");
    assert_eq!(preview.pages.len(), saved.len());
    assert_ne!(preview.pages[0], saved[0], "page 1 shows the edit");
    assert_eq!(preview.pages[1..], saved[1..], "the other pages are untouched");

    server.open(&chapter, CHAPTER);
    server.change(&chapter, 2, insert(1, 0, "\\vfill\\eject A page that exists only in the buffer.\n"));
    preview.next_build().await;
    if preview.pages.len() == saved.len() {
        preview.next_build().await;
    }
    assert_eq!(preview.pages.len(), saved.len() + 1, "the unsaved chapter adds a page");
    assert_eq!(std::fs::read_to_string(&chapter).unwrap(), CHAPTER, "nothing is written to the project");
    assert!(!root.join("main.log").exists(), "the engine writes no files");

    server.notify("textDocument/didClose", json!({"textDocument": {"uri": common::uri(&chapter)}}));
    preview.next_build().await;
    assert_eq!(preview.pages.len(), saved.len(), "closing falls back to the saved chapter");
    server.drain_logs();
    let built: Vec<&String> = server.logs.iter().filter(|l| l.starts_with("fastex: built ")).collect();
    assert!(built.iter().all(|l| l.contains(", fastex ")), "every build ran on fastex: {built:?}");
    assert!(built[0].contains("format made in"), "{}", built[0]);
    assert!(built[1].contains("format reused"), "{}", built[1]);
    server.shutdown();
}

fn story() -> String {
    let path = std::process::Command::new("kpsewhich").arg("story.tex").output().unwrap().stdout;
    let path = String::from_utf8(path).unwrap();
    std::fs::read_to_string(path.trim()).unwrap() + "\\bye\n"
}

/// A plain document of about `pages` pages of paragraphs, headings, footnotes
/// and inline mathematics.
fn long_plain(pages: usize) -> String {
    let mut text = String::from("\\parindent=1em\n");
    let words = [
        "alpha",
        "brown",
        "cadence",
        "dynamic",
        "efficient",
        "formula",
        "glyph",
        "hyphenation",
        "interword",
        "justified",
        "kerning",
        "ligature",
        "manuscript",
        "numbered",
        "output",
        "paragraph",
    ];
    for section in 0..pages * 2 {
        text.push_str(&format!(
            "\\bigskip\\noindent{{\\bf {}. Section {section}}}\\par\\nobreak\\medskip\n",
            section + 1
        ));
        for paragraph in 0..3 {
            for sentence in 0..6 {
                let mut line = String::new();
                for w in 0..9 {
                    line.push_str(words[(section * 7 + paragraph * 5 + sentence * 3 + w) % words.len()]);
                    line.push(' ');
                }
                text.push_str(&format!("{line}with $x_{sentence}^2+y={paragraph}$.\n"));
            }
            if paragraph == 1 && section % 3 == 0 {
                text.push_str("A remark\\footnote*{A footnote in a long document.} closes it.\n");
            }
            text.push('\n');
        }
    }
    text.push_str("\\bye\n");
    text
}

/// How far fastex's PDF-mode pages may place an item from where TeX Live's DVI
/// puts it: pdfTeX writes PDF positions in big points rounded to
/// `\pdfdecimaldigits` (3 in TeX Live), half of 0.001bp being 33sp.
const PDF_MODE_SP: i64 = 34;

async fn pages_from(engine: &str, dir: &Path, name: &str, text: &str) -> (Vec<Vec<String>>, String) {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    let (mut server, url) = Server::start_with(dir, json!({"debounceMs": 0}), &["--engine", engine]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, text);
    let doc = preview.next_build().await;
    let drawn = (0..preview.pages.len()).map(|i| preview.drawn(i)).collect();
    server.shutdown();
    (drawn, engine_of(&doc).to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn fastex_pages_equal_those_of_pdftex() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("chapter.tex"), CHAPTER).unwrap();
    for (name, text) in [("plain.tex", PLAIN.to_string()), ("story.tex", story()), ("long.tex", long_plain(60))] {
        let (ours, engine) = pages_from("fastex", &root, name, &text).await;
        assert_eq!(engine, "fastex", "{name} builds on fastex");
        let (theirs, engine) = pages_from("texlive", &root, name, &text).await;
        assert_eq!(engine, "TeX Live");
        assert_eq!(ours.len(), theirs.len(), "{name}: page count");
        for (i, (a, b)) in ours.iter().zip(&theirs).enumerate() {
            assert!(a.len() > 1, "{name}: page {} carries items", i + 1);
            if let Some(at) = a.iter().zip(b).position(|(x, y)| !Preview::same_drawn_item(x, y, PDF_MODE_SP)) {
                panic!("{name}: page {} differs at item {at}: fastex {} vs pdfTeX {}", i + 1, a[at], b[at]);
            }
            assert_eq!(a.len(), b.len(), "{name}: page {} item count", i + 1);
        }
        eprintln!("{name}: {} pages identical", ours.len());
    }
}

const LACKING_FEATURE: &str = r"\TeXXeTstate=1
Some text, \beginR then some reversed text\endR.
\bye
";

#[tokio::test(flavor = "multi_thread")]
async fn constructs_fastex_lacks_show_fastex_s_error_without_switching_engines() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("rtl.tex");
    std::fs::write(&main, LACKING_FEATURE).unwrap();
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 10}), &[]);
    let mut preview = Preview::connect(&url).await;
    server.open(&main, LACKING_FEATURE);
    let doc = preview.next_build().await;
    assert_eq!(engine_of(&doc), "fastex", "fastex is the default engine: {doc}");
    assert_eq!(doc["ok"], json!(false), "{doc}");
    assert_eq!(preview.pages.len(), 1, "the pages fastex made are shown");
    let errors = doc["errors"].to_string();
    assert!(
        errors.contains("fastex does not reverse right-to-left text"),
        "the errors name the missing feature: {doc}"
    );
    let built = server.wait_for_log("fastex: built ");
    assert!(
        built.contains(
            "fastex lacks a feature this document needs: fastex does not reverse right-to-left text at shipout yet [line 3]"
        ),
        "{built}"
    );

    server.change(&main, 2, json!([{"text": "Some text.\n\\bye\n"}]));
    let doc = preview.next_build().await;
    assert_eq!(engine_of(&doc), "fastex", "{doc}");
    assert_eq!(doc["errors"], json!([]), "{doc}");
    let log = get(&url, "log").await;
    assert!(log.contains("(./rtl.tex"), "/log shows the engine's log: {log}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_endless_loop_is_interrupted_by_the_next_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("loop.tex");
    let looping = "Before the loop. \\loop\\iftrue\\repeat\n\\bye\n";
    std::fs::write(&main, looping).unwrap();
    let (mut server, url) = Server::start_with(&root, json!({"debounceMs": 10}), &["--engine", "fastex"]);
    let mut preview = Preview::connect(&url).await;
    server.open(&main, looping);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    server.change(&main, 2, json!([{"text": "No loop any more.\n\\bye\n"}]));
    let doc = preview.next_build().await;
    assert_eq!(engine_of(&doc), "fastex", "{doc}");
    assert_eq!(preview.pages.len(), 1);
    server.drain_logs();
    assert!(
        server.logs.iter().any(|l| l.starts_with("fastex: superseded a build")),
        "the looping build was interrupted: {:?}",
        server.logs
    );
    server.shutdown();
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

/// The number before ` ms` that follows `label` in a build summary.
fn field(summary: &str, label: &str) -> Option<f64> {
    let rest = &summary[summary.find(label)? + label.len()..];
    rest.split_once(" ms")?.0.trim().parse().ok()
}

struct Sample {
    total: f64,
    build: f64,
    engine: f64,
    publish: f64,
    start: f64,
}

async fn measure(engine: &str, dir: &Path, name: &str, text: &str, line: u32, edits: usize) -> Vec<Sample> {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    let (mut server, url) = Server::start_with(dir, json!({"debounceMs": 0}), &["--engine", engine]);
    let mut preview = Preview::connect(&url).await;
    server.open(&path, text);
    let first = preview.next_build().await;
    eprintln!("{name} on {engine}: {} pages, built by {}", preview.pages.len(), engine_of(&first));
    server.drain_logs();
    let mut samples = Vec::new();
    for edit in 0..edits {
        let seen = server.logs.len();
        let started = Instant::now();
        server.change(&path, edit as i32 + 2, insert(line, 0, "x"));
        preview.next_build().await;
        let total = started.elapsed().as_secs_f64() * 1000.0;
        let summary = loop {
            server.drain_logs();
            if let Some(l) = server.logs[seen..].iter().find(|l| l.starts_with("fastex: built ")) {
                break l.clone();
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        let engine_label = if summary.contains(", fastex ") { ", fastex " } else { ", TeX Live " };
        samples.push(Sample {
            total,
            build: field(&summary, " in ").unwrap(),
            engine: field(&summary, engine_label).unwrap(),
            publish: field(&summary, "display list ").unwrap(),
            start: field(&summary, "engine start ").unwrap_or(0.0),
        });
    }
    server.shutdown();
    samples
}

fn stats(values: impl Iterator<Item = f64>) -> String {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    format!("p50 {:.1} / p95 {:.1}", percentile(&values, 0.5), percentile(&values, 0.95))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures latency; run with --ignored --nocapture"]
async fn edit_to_page_latency_on_fastex_and_texlive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("chapter.tex"), CHAPTER).unwrap();
    let corpus =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/plain.tex")).unwrap();
    let documents = [
        ("corpus-plain.tex", corpus, 5),
        ("story.tex", story(), 7),
        ("plain.tex", PLAIN.to_string(), 4),
        ("long50.tex", long_plain(25), 3),
        ("long200.tex", long_plain(100), 3),
    ];
    for (name, text, line) in &documents {
        for engine in ["fastex", "texlive"] {
            let samples = measure(engine, &root, name, text, *line, 30).await;
            println!(
                "{name:18} {engine:8} edit→page {} | build {} | engine run {} | publish {} | engine start {} | protocol {} (ms)",
                stats(samples.iter().map(|s| s.total)),
                stats(samples.iter().map(|s| s.build)),
                stats(samples.iter().map(|s| s.engine)),
                stats(samples.iter().map(|s| s.publish)),
                stats(samples.iter().map(|s| s.start)),
                stats(samples.iter().map(|s| s.total - s.build)),
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn latex_pages_from_fastex_equal_those_of_pdflatex() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["latex-ams.tex", "color.tex", "lmodern-t1.tex", "cmsuper-t1.tex", "times-vf.tex"] {
        let text = std::fs::read_to_string(corpus.join(name)).unwrap();
        let (ours, engine) = pages_from("fastex", &root, name, &text).await;
        assert_eq!(engine, "fastex", "{name} builds on fastex");
        let (theirs, _) = pages_from("texlive", &root, name, &text).await;
        assert_eq!(ours.len(), theirs.len(), "{name}: page count");
        for (i, (a, b)) in ours.iter().zip(&theirs).enumerate() {
            if let Some(at) = a.iter().zip(b).position(|(x, y)| !Preview::same_drawn_item(x, y, PDF_MODE_SP)) {
                panic!("{name}: page {} differs at item {at}: fastex {} vs pdfTeX {}", i + 1, a[at], b[at]);
            }
            assert_eq!(a.len(), b.len(), "{name}: page {} item count", i + 1);
        }
        eprintln!("{name}: {} pages identical", ours.len());
    }
}

/// The first two runs come to a loop without an end, so that their pages can only be
/// shown while they are running.
#[tokio::test(flavor = "multi_thread")]
async fn pages_are_shown_before_the_run_that_makes_them_has_ended() {
    let pages = "First.\\vfill\\eject\nSecond.\\vfill\\eject\nThird.\\vfill\\eject\n";
    let looping = format!("{pages}\\loop\\iftrue\\repeat\n\\bye\n");
    let (_dir, root) = common::project(&[("main.tex", &looping)]);
    let (mut server, mut preview, main) = common::open(&root, json!({"debounceMs": 20})).await;
    while preview.pages.len() < 3 {
        let doc = preview.next_doc().await;
        assert_eq!([&doc["gen"], &doc["partial"]], [&json!(0), &json!(true)], "{doc}");
    }
    let first = preview.pages.clone();

    server.change(&main, 2, json!([{"text": looping.replace("Second", "Changed")}]));
    while preview.pages[1] == first[1] {
        let doc = preview.next_doc().await;
        assert_eq!([&doc["gen"], &doc["partial"]], [&json!(0), &json!(true)], "{doc}");
    }
    assert!(common::text(&preview).contains("Changed."));
    assert_eq!([&preview.pages[0], &preview.pages[2]], [&first[0], &first[2]], "the other pages stay");
    assert_eq!(preview.pages.len(), 3);

    server.change(&main, 3, json!([{"text": "Only.\n\\bye\n"}]));
    let doc = preview.next_build().await;
    assert_eq!((&doc["partial"], preview.pages.len()), (&json!(false), 1), "{doc}");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_shown_early_have_what_the_end_of_the_document_defines() {
    const SETUP: &str = r"\pdfoutput=1
\pdfobj reserveobjnum \count200=\pdflastobj
\pdfobj reserveobjnum \count201=\pdflastobj
\pdfobj reserveobjnum \count202=\pdflastobj
\setbox0=\hbox{\pdfliteral{1 g 0 0 5 9 re f}\vrule width0pt height9bp\hskip9bp}
\immediate\pdfxform attr{/Group <</S/Transparency/CS/DeviceGray>>}0 \count203=\pdflastxform
\edef\next{\pdfpageresources{/ExtGState \the\count200 \space 0 R
  /Properties <</hidden \the\count201 \space 0 R>> /Pattern <</tiles \the\count202 \space 0 R>>}}\next
\def\area{\pdfliteral{q /half gs 0 0 9 9 re f Q q 1 0 0 1 20 0 cm /faded gs 0 0 9 9 re f Q
  /OC /hidden BDC q 0 1 0 rg 40 0 9 9 re f Q EMC q /Pattern cs /tiles scn 60 0 9 9 re f Q}}
";
    const END: &str = r"\immediate\pdfobj useobjnum\count200
  {<</half<</ca .5>>/faded<</SMask<</S/Luminosity/G \the\count203 \space 0 R>>>>>>}
\immediate\pdfobj useobjnum\count201{<</Type/OCG/Name(Hidden)>>}
\immediate\pdfobj useobjnum\count202 stream
  attr{/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 2 2]/XStep 4/YStep 4/Resources<<>>}{1 0 0 rg 0 0 1 1 re f}
\pdfcatalog{/OCProperties<</OCGs[\the\count201 \space 0 R]/D<</OFF[\the\count201 \space 0 R]>>>>}
\bye
";
    let document = |first: &str, third: &str, before_the_end: &str| {
        let pages = [first, "Second.", third].map(|words| format!("{words}\\area\\vfill\\eject\n"));
        format!("{SETUP}{}{before_the_end}{END}", pages.concat())
    };
    let is_complete = |preview: &Preview, page| {
        let drawn: String = preview.resolved(page).iter().map(|(body, _, _)| body["vectors"].to_string()).collect();
        ["\"fo\":0.5", "\"mask\":", "\"pattern\":"].iter().all(|what| drawn.contains(what))
            && !drawn.contains("#00ff00")
    };
    let source = document("First.", "Third.", "");
    let (_dir, root) = common::project(&[("main.tex", &source)]);
    let (mut server, mut preview, main) = common::open(&root, json!({"debounceMs": 20})).await;
    let doc = preview.next_build().await;
    assert_eq!((&doc["errors"], preview.pages.len()), (&json!([]), 3), "{doc}");
    assert!((0..3).all(|page| is_complete(&preview, page)));
    let first = preview.pages.clone();

    let looping = document("Typed.", "Changed.", "\\loop\\iftrue\\repeat\n");
    server.change(&main, 2, json!([{"text": looping}]));
    while preview.pages[2] == first[2] {
        let doc = preview.next_doc().await;
        assert_eq!(doc["partial"], true, "{doc}");
        assert!((0..3).all(|page| is_complete(&preview, page)), "{doc}");
    }
    assert_ne!(preview.pages[0], first[0]);
    assert_eq!(preview.pages[1], first[1], "a page that is the same is not shown again");

    server.change(&main, 3, json!([{"text": document("Typed.", "Changed.", "")}]));
    let shown = preview.pages.clone();
    preview.next_build().await;
    assert_eq!(preview.pages, shown, "the pages shown early were those of the document");
    server.shutdown();
}
