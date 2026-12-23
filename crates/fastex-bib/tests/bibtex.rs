use fastex_bib::bibtex::{self, Failure, FileKind, History, Message, Options, Output, Severity};
use std::borrow::Cow;
use std::cell::Cell;

const STYLE: &str = "ENTRY {title} {} {}
FUNCTION {article} {title empty$ {\"no title in \" cite$ * warning$} {title write$ newline$} if$}
READ
ITERATE {call.type$}
";

fn run_with(style: &str, database: &str, options: &Options, cancelled: &dyn Fn() -> bool) -> Result<Output, Failure> {
    let files = |name: &[u8], kind: FileKind| {
        Some(Cow::Borrowed(match (kind, name) {
            (FileKind::Auxiliary, b"job.aux") => &b"\\citation{*}\n\\bibdata{refs}\n\\bibstyle{sty}\n"[..],
            (FileKind::Style, b"sty") => style.as_bytes(),
            (FileKind::Database, b"refs") => database.as_bytes(),
            _ => return None,
        }))
    };
    bibtex::run("job", &files, options, &|| cancelled())
}

fn run(style: &str, database: &str) -> Output {
    run_with(style, database, &Options::default(), &|| false).expect("the .aux file exists")
}

fn message(severity: Severity, text: &str, place: Option<(&str, usize)>, entry: Option<&str>) -> Message {
    Message {
        severity,
        text: text.to_string(),
        file: place.map(|(file, _)| file.to_string()),
        line: place.map(|(_, line)| line),
        entry: entry.map(str::to_string),
    }
}

#[test]
fn messages_name_file_line_and_entry() {
    let output = run(
        STYLE,
        "@article{a, title = undefined}\n@article{b,\n  title = {B},\n  title = {C}}\n@article{c title = {C}}\n",
    );
    assert_eq!(
        output.messages,
        [
            message(Severity::Warning, "string name \"undefined\" is undefined", Some(("refs.bib", 1)), Some("a")),
            message(Severity::Warning, "I'm ignoring b's extra \"title\" field", Some(("refs.bib", 4)), Some("b")),
            message(Severity::Error, "I was expecting a `,' or a `}'", Some(("refs.bib", 5)), Some("c")),
            message(Severity::Warning, "no title in a", None, Some("a")),
            message(Severity::Warning, "no title in c", None, Some("c")),
        ]
    );
    assert_eq!(output.history, History::Errors);
    assert_eq!(output.bbl, b"B\n");
}

#[test]
fn messages_from_a_style_name_its_command() {
    let output = run(
        "ENTRY {title} {} {}\nFUNCTION {article} {#1 write$ unknown}\nREAD\nITERATE {call.type$}\nEXECUTE {title}\n",
        "@article{a, title = {A}}\n",
    );
    assert_eq!(
        output.messages,
        [
            message(Severity::Error, "unknown is an unknown function", Some(("sty.bst", 2)), None),
            message(Severity::Error, "1 is an integer literal, not a string,", Some(("sty.bst", 4)), Some("a")),
            message(Severity::Error, "title has bad function type field", Some(("sty.bst", 5)), None),
        ]
    );
}

#[test]
fn missing_auxiliary_file() {
    let failure = bibtex::run("job", &|_, _| None, &Options::default(), &|| false).unwrap_err();
    assert_eq!(failure, Failure::NoAuxiliaryFile("job.aux".to_string()));
}

const DATABASE: &str = "@article{a, title = {A}}\n";

fn stopped_by(options: Options, style: &str, database: &str) -> String {
    let output = run_with(style, database, &options, &|| false).expect("the .aux file exists");
    assert_eq!(output.history, History::Fatal);
    output.messages.last().expect("a fatal error is reported").text.clone()
}

fn style_executing(body: &str) -> String {
    format!("ENTRY {{title}} {{}} {{}}\nSTRINGS {{s}}\nFUNCTION {{f}} {{{body}}}\nREAD\nEXECUTE {{f}}\n")
}

#[test]
fn endless_loops_are_stopped() {
    for body in ["{#1} {} while$", "{#1} {\"x\" write$ newline$} while$", "{#1 #1} 'skip$ while$"] {
        let options = Options { max_steps: 100_000, ..Options::default() };
        let text = stopped_by(options, &style_executing(body), DATABASE);
        assert_eq!(text, "Sorry---you've exceeded BibTeX's number of steps 100000");
    }
}

#[test]
fn endless_recursion_is_stopped() {
    let style = "ENTRY {title} {} {}\nFUNCTION {article} {call.type$ skip$}\nREAD\nITERATE {call.type$}\n";
    let text = stopped_by(Options::default(), style, DATABASE);
    assert!(text.starts_with("Sorry---you've exceeded BibTeX's function-call depth"), "{text}");
}

#[test]
fn runaway_growth_is_stopped() {
    let options = Options { max_memory: 1 << 24, ..Options::default() };
    let doubled_strings = style_executing("\"x\" {#1} {duplicate$ *} while$");
    let mut doubled_macros = "@string{m0 = {0123456789}}\n".to_string();
    for i in 1..40 {
        doubled_macros += &format!("@string{{m{i} = m{} # m{}}}\n", i - 1, i - 1);
    }
    for (style, database) in [(doubled_strings.as_str(), DATABASE), (STYLE, doubled_macros.as_str())] {
        let text = stopped_by(options.clone(), style, database);
        assert_eq!(text, format!("Sorry---you've exceeded BibTeX's memory size {}", 1 << 24));
    }
}

#[test]
fn a_run_can_be_cancelled() {
    let asked = Cell::new(0);
    let cancelled = || {
        asked.set(asked.get() + 1);
        asked.get() > 3
    };
    let failure = run_with(&style_executing("{#1} {} while$"), DATABASE, &Options::default(), &cancelled);
    assert_eq!(failure.unwrap_err(), Failure::Cancelled);
    assert_eq!(asked.get(), 4);
}

#[test]
fn deeply_nested_input_is_read() {
    let depth = 100_000;
    let style = format!(
        "ENTRY {{title}} {{}} {{}}\nFUNCTION {{article}} {{{} skip$ {}}}\nREAD\n",
        "{".repeat(depth),
        "}".repeat(depth)
    );
    let database = format!("@article{{a, title = {{{}{}}}}}\n", "{".repeat(depth), "}".repeat(depth));
    assert_eq!(run(&style, &database).history, History::Spotless);
}
