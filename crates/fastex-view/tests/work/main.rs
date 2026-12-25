//! Fails when `fastex lsp` does noticeably more work than before for what a user waits
//! for. It counts instructions, which hardly depend on what else the machine does, and
//! compares them with those in `figures.txt`. That file says how to renew them.

#[path = "../common/mod.rs"]
mod common;
mod instructions;

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use common::{Preview, Server, uri};
use instructions::Counter;
use serde_json::json;

const PLATFORMS: [&str; 2] = ["x86_64-linux", "aarch64-macos"];
const FIGURES: &str = include_str!("figures.txt");
const RENEW: &str = "cargo test --release -p fastex-view --test work -- --renew";

/// How much more than its figure a case may take. Runs of the same program differ by up to
/// 0.8 % on Linux, also when the server gets half a processor, and by up to 1.9 % on macOS,
/// which counts the kernel's work as well. The margin is more than twice that.
const MARGIN: f64 = 0.05;

const SECTIONS: [(&str, usize); 2] = [("short", 10), ("long", 120)];
const PLACES: [(&str, usize); 3] = [("at the end", 90), ("in the middle", 50), ("at the beginning", 10)];
const EARLIER_LETTERS: usize = 300;
const NEW_LINE: &str = "This line is new, and it is long enough to add another one to the page.\n";
const WORDS: &str = "the a of to and in that every one page line text number reader paragraph formula \
    measure result value section method simple general follows shows depends changes remains between \
    before after small large ordinary common example argument order given";

/// An article of so many sections, each about a page long.
fn article(sections: usize) -> String {
    let words: Vec<&str> = WORDS.split_whitespace().collect();
    let mut state = 1u32;
    let mut word = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        words[(state >> 16) as usize % words.len()]
    };
    let mut text = String::from(
        "\\documentclass{article}\n\\usepackage{amsmath}\n\\newcommand{\\keyword}[1]{\\emph{#1}}\n\
         \\begin{document}\n\\tableofcontents\n\n",
    );
    for s in 1..=sections {
        write!(text, "\\section{{Section number {s}}}\\label{{sec:{s}}}\n\n").unwrap();
        for p in 0..5 {
            for line in 0..6 {
                text.push_str(if line == 0 { "Lines" } else { "of" });
                (0..12).for_each(|_| write!(text, " {}", word()).unwrap());
                text.push('\n');
            }
            if p == 2 {
                let other = s % sections + 1;
                write!(
                    text,
                    "By Section~\\ref{{sec:{other}}} and~\\eqref{{eq:{other}}}, a \\keyword{{{}}} has\n\
                     \\begin{{equation}}\\label{{eq:{s}}}\n  \\sum_{{k=1}}^{{n}} x_k^2 \\le {s}\n\\end{{equation}}\n",
                    word()
                )
                .unwrap();
            }
            text.push('\n');
        }
    }
    text + "\\end{document}\n"
}

/// Paragraphs without headings, as many as in an article of so many sections, each
/// after a single empty line.
fn plain_text(sections: usize) -> String {
    let mut text = String::from("\\documentclass{article}\n\\begin{document}\n");
    for line in article(sections).lines() {
        if line.starts_with("Lines") {
            text.push('\n');
        }
        if line.starts_with("Lines") || line.starts_with("of") {
            text.push_str(line);
            text.push('\n');
        }
    }
    text + "\n\\end{document}\n"
}

/// What the server does for an edit.
#[derive(Clone, Copy, PartialEq)]
enum Work {
    /// What the update of the preview takes.
    Update,
    /// The preparations for the next edit as well, which follow the update.
    UpdateAndRest,
    /// The analysis for the language server as well.
    Everything,
}

/// A document in a server that has built it.
struct Session {
    _dir: tempfile::TempDir,
    main: PathBuf,
    text: String,
    version: i32,
    server: Server,
    preview: Preview,
    counter: Counter,
}

impl Session {
    /// Opens `text`, and gives the instructions of its first builds as well.
    async fn open(text: &str, work: Work) -> Result<(Session, f64), String> {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let main = root.join("main.tex");
        std::fs::write(&main, text).unwrap();
        let options = json!({"debounceMs": 0, "languageFeatures": work == Work::Everything});
        let (server, url) = Server::start_counted(&root, options, work != Work::Update);
        let preview = Preview::connect(&url).await;
        let counter = Counter::of(server.process_id())?;
        let mut session = Session { _dir: dir, main, text: text.to_string(), version: 1, server, preview, counter };
        let before = session.count_when_idle()?;
        session.server.open(&session.main, text);
        session.preview.next_build().await;
        let first = session.count_when_idle()? - before;
        Ok((session, first))
    }

    /// The millions of instructions so far, once the server has stopped working.
    fn count_when_idle(&mut self) -> Result<f64, String> {
        const LOOK: Duration = Duration::from_millis(30);
        const LOOKS: usize = 5;
        const IDLE: u64 = 200_000;
        let mut before = self.counter.read()?;
        let mut idle = 0;
        while idle < LOOKS {
            self.server.drain_for(LOOK);
            let now = self.counter.read()?;
            idle = if now - before < IDLE && !self.counter.has_work()? { idle + 1 } else { 0 };
            before = now;
        }
        Ok(before as f64 / 1e6)
    }

    /// Replaces `old` by `new` at the start of a line, and waits for the preview.
    async fn change(&mut self, line: usize, old: &str, new: &str) {
        self.version += 1;
        let end = if old.ends_with('\n') {
            json!({"line": line + 1, "character": 0})
        } else {
            json!({"line": line, "character": old.len()})
        };
        let range = json!({"start": {"line": line, "character": 0}, "end": end});
        self.server.change(&self.main, self.version, json!([{"range": range, "text": new}]));
        self.preview.next_build().await;
    }

    /// The instructions of an edit, by which `new` replaces `old` at the start of a line.
    async fn edit(&mut self, line: usize, old: &str, new: &str) -> Result<f64, String> {
        let before = self.count_when_idle()?;
        self.change(line, old, new).await;
        Ok(self.count_when_idle()? - before)
    }

    /// The lines of the text on which a paragraph begins.
    fn paragraphs(&self) -> Vec<usize> {
        self.text.lines().zip(0..).filter(|(l, _)| l.starts_with("Lines")).map(|(_, n)| n).collect()
    }

    /// Types a letter into the paragraph in the middle and takes it away again, `count` times.
    async fn change_back_and_forth(&mut self, count: usize) {
        let paragraphs = self.paragraphs();
        let line = paragraphs[paragraphs.len() / 2] + 2;
        for _ in 0..count {
            self.change(line, "", "x").await;
            self.change(line, "x", "").await;
        }
    }

    /// The instructions that it takes each time to replace `old` by `new` at the start of a
    /// line, and back, in `count` paragraphs from `percent` into the document. The later
    /// ones come first, since an edit continues from what was built before its place.
    async fn edits(&mut self, percent: usize, count: usize, old: &str, new: &str) -> Result<Vec<f64>, String> {
        let paragraphs = self.paragraphs();
        let first = paragraphs.len() * percent / 100;
        let mut counts = Vec::new();
        for paragraph in paragraphs[first..first + count].iter().rev() {
            counts.push(self.edit(paragraph + 2, old, new).await?);
            counts.push(self.edit(paragraph + 2, new, old).await?);
        }
        Ok(counts)
    }

    /// The instructions of each of `count` equal completions behind `needle` in the
    /// document. The C library tidies up freed memory in some of them only.
    fn completions(&mut self, needle: &str, count: usize) -> Result<Vec<f64>, String> {
        let (line, text) = self.text.lines().enumerate().find(|(_, l)| l.contains(needle)).expect("it is there");
        let position = json!({"line": line, "character": text.find(needle).unwrap() + needle.len()});
        let params = json!({"textDocument": {"uri": uri(&self.main)}, "position": position});
        let mut counts = Vec::new();
        for _ in 0..count {
            let before = self.count_when_idle()?;
            let items = self.server.request("textDocument/completion", params.clone());
            assert!(!items.as_array().unwrap().is_empty(), "nothing is offered behind {needle}");
            counts.push(self.count_when_idle()? - before);
        }
        Ok(counts)
    }
}

fn mean(counts: &[f64]) -> f64 {
    counts.iter().sum::<f64>() / counts.len() as f64
}

/// The cases and their millions of instructions, in the order of `figures.txt`.
async fn measure() -> Result<Vec<(String, f64)>, String> {
    let (warm_up, _) = Session::open(&article(1), Work::Update).await?;
    warm_up.server.shutdown();
    let mut measured = Vec::new();
    let mut add = |document: &str, case: &str, count: f64| {
        println!("{count:10.2}  {document}: {case}");
        measured.push((format!("{document}: {case}"), count));
    };
    for (size, sections) in SECTIONS {
        let text = article(sections);
        let (mut session, first) = Session::open(&text, Work::Update).await?;
        add(size, "the first builds", first);
        for (place, percent) in PLACES {
            add(size, &format!("a letter {place}"), mean(&session.edits(percent, 3, "", "x").await?));
        }
        session.change_back_and_forth(EARLIER_LETTERS / 2).await;
        let letter = mean(&session.edits(50, 3, "", "x").await?);
        add(size, &format!("a letter in the middle after {EARLIER_LETTERS} others"), letter);
        session.server.shutdown();
        let (mut session, _) = Session::open(&text, Work::Update).await?;
        add(size, "a line in the middle", mean(&session.edits(50, 3, "", NEW_LINE).await?));
        session.server.shutdown();
        let (mut session, _) = Session::open(&text, Work::UpdateAndRest).await?;
        let letters = session.edits(10, 12, "", "x").await?;
        let costliest = letters.into_iter().fold(0.0, f64::max);
        add(size, "the costliest of 24 letters at the beginning, with the work after the update", costliest);
        session.server.shutdown();
        let (mut session, _) = Session::open(&text, Work::Everything).await?;
        add(
            size,
            "a letter in the middle, with the work after the update and the language index",
            mean(&session.edits(50, 3, "", "x").await?),
        );
        add(size, "completion of a label", mean(&session.completions("\\ref{", 6)?));
        add(size, "completion of a command", mean(&session.completions("a \\keyw", 6)?));
        session.server.shutdown();
    }
    let (mut session, _) = Session::open(&plain_text(120), Work::Update).await?;
    let letter = mean(&session.edits(50, 3, "", "x").await?);
    session.server.shutdown();
    add("long without headings", "a letter in the middle", letter);
    Ok(measured)
}

/// The figures of each case, by platform.
fn recorded() -> BTreeMap<&'static str, [Option<f64>; 2]> {
    let lines = FIGURES.lines().filter(|l| !l.is_empty() && !l.starts_with('#'));
    lines
        .map(|line| {
            let mut fields = line.trim_start().splitn(2, "  ").map(str::trim);
            let first = fields.next().unwrap().parse().ok();
            let (second, case) = fields.next().unwrap().split_once("  ").expect("a line has two figures and a case");
            (case.trim(), [first, second.trim().parse().ok()])
        })
        .collect()
}

fn renewed(platform: usize, measured: &[(String, f64)]) -> String {
    let recorded = recorded();
    let mut file: String = FIGURES.lines().take_while(|l| l.starts_with('#')).map(|l| format!("{l}\n")).collect();
    for (case, count) in measured {
        let mut figures = recorded.get(case.as_str()).copied().unwrap_or_default();
        figures[platform] = Some(*count);
        let [first, second] = figures.map(|f| f.map_or("-".to_string(), |f| format!("{f:.2}")));
        writeln!(file, "{first:>14}  {second:>14}  {case}").unwrap();
    }
    file
}

/// The names of tests among the arguments that `cargo test` passes on.
fn names_of_tests(arguments: &[String]) -> Vec<&str> {
    const WITH_VALUE: [&str; 6] = ["--test-threads", "--skip", "--color", "--format", "--logfile", "--shuffle-seed"];
    let mut names = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if WITH_VALUE.contains(&argument.as_str()) {
            arguments.next();
        } else if !argument.starts_with('-') {
            names.push(argument.as_str());
        }
    }
    names
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let names = names_of_tests(&arguments);
    if !names.is_empty() && !names.iter().any(|name| "work".contains(name)) {
        println!("work: not run, since the arguments name other tests");
        return ExitCode::SUCCESS;
    }
    let skipped = |why: &str| {
        println!("work: SKIPPED, so nothing shows whether fastex does more work than before: {why}");
        ExitCode::SUCCESS
    };
    if cfg!(debug_assertions) {
        return skipped("the figures are for a release build (cargo test --release)");
    }
    let here = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let Some(platform) = PLATFORMS.iter().position(|p| *p == here) else {
        return skipped(&format!("there are no figures for {here}"));
    };
    println!("work: millions of instructions on {here}");
    let measured = match measure().await {
        Ok(measured) => measured,
        Err(error) => return skipped(&format!("instructions cannot be counted here: {error}")),
    };
    if arguments.iter().any(|a| a == "--renew") {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/work/figures.txt");
        std::fs::write(path, renewed(platform, &measured)).expect("the figures can be written");
        println!("work: renewed the figures for {here} in {path}");
        return ExitCode::SUCCESS;
    }
    let recorded = recorded();
    let mut failed = false;
    for (case, count) in &measured {
        let Some(figure) = recorded.get(case.as_str()).and_then(|f| f[platform]) else {
            println!("FAIL  {case}: there is no figure for {here}");
            failed = true;
            continue;
        };
        let change = 100.0 * (count / figure - 1.0);
        if *count > figure * (1.0 + MARGIN) {
            println!("FAIL  {case}: {count:.2} instead of {figure:.2} million instructions, {change:.1}% more");
            failed = true;
        } else if *count < figure * (1.0 - MARGIN) {
            println!("work: {case} takes {:.1}% less than its figure, which can be renewed: {RENEW}", -change);
        }
    }
    if failed {
        println!(
            "work: failed. If fastex does more work than before, find out why. If the work is worth its cost, \
             renew the figures on each platform, and say why in the commit:\n    {RENEW}"
        );
        return ExitCode::FAILURE;
    }
    println!("work: ok, no case takes over {:.0}% more than its figure", MARGIN * 100.0);
    ExitCode::SUCCESS
}
