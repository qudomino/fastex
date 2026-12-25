use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use fastex_bib::bibtex::{self, FileKind, Options};

use super::*;

const REFILLED: Style = Style { refill: true, width: 80 };

fn made(text: &str, changes: &[Change]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for change in changes {
        assert!(text[change.range.clone()].chars().all(|c| WHITE.contains(&c)), "{change:?}");
        assert!(change.text.chars().all(|c| WHITE.contains(&c)), "{change:?}");
        out += &text[at..change.range.start];
        out += &change.text;
        at = change.range.end;
    }
    out + &text[at..]
}

#[track_caller]
fn check_with(style: Style, text: &str, expected: &str) {
    let formatted = made(text, &changes(text, style, None).unwrap().0);
    assert_eq!(formatted, expected, "\n--- got ---\n{formatted}\n--- expected ---\n{expected}");
    assert_eq!(changes(expected, style, None).unwrap().0, [], "formatting twice changes something");
}

#[track_caller]
fn check(text: &str, expected: &str) {
    check_with(REFILLED, text, expected);
}

#[test]
fn fields_stand_on_lines_of_their_own_with_their_signs_lined_up() {
    check(
        "Text  \n  @Book {Key ,Author=\"A.  Bee\"\t,\n    YEAR  =  1999 ,note = {x}#y #  \" z \" ,}  text\n@misc ( k, a = 1)\n",
        "Text  \n@Book{Key,\n  Author = \"A. Bee\",\n  YEAR   = 1999,\n  note   = {x} # y # \" z \",\n}  text\n@misc(k,\n  a = 1\n)\n",
    );
    check("@misc{ k }@misc{k , }@misc{,a=1}\n\n", "@misc{k}@misc{k,}@misc{,\n  a = 1\n}\n\n");
    check("@misc(k )", "@misc(k )");
}

#[test]
fn a_long_value_is_refilled_behind_its_delimiter() {
    let long = "one two three four five six seven eight nine ten eleven twelve thirteen";
    check(
        &format!("@misc{{k,\n  title = {{{long} a\n fourteen}},\n  howpublished = \"{long}\"}}"),
        "@misc{k,
  title        = {one two three four five six seven eight nine ten eleven twelve
                  thirteen a fourteen},
  howpublished = \"one two three four five six seven eight nine ten eleven twelve
                  thirteen\"
}",
    );
    let url = "https://example.org/".repeat(5);
    check(&format!("@misc{{k, url = {{ {url} }}}}"), &format!("@misc{{k,\n  url = {{{url}}}\n}}"));
    let name = "a-name-that-leaves-less-than-half-of-the-line";
    check(
        &format!("@misc{{k, {name} = {{one two three four five six seven eight}}}}"),
        &format!("@misc{{k,\n  {name} = {{one two three four five six\n    seven eight}}\n}}"),
    );
}

#[test]
fn the_comma_after_a_value_counts() {
    let fits = "x".repeat(33);
    check(
        &format!("@misc{{k, title = {{{fits} {fits}}}, a = 1}}"),
        &format!("@misc{{k,\n  title = {{{fits} {fits}}},\n  a     = 1\n}}"),
    );
    check(
        &format!("@misc{{k, title = {{{fits} x{fits}}}, a = 1}}"),
        &format!("@misc{{k,\n  title = {{{fits}\n           x{fits}}},\n  a     = 1\n}}"),
    );
}

#[test]
fn blank_lines_stay() {
    check(
        "@misc{k,\n\n\n  a = {one\ntwo\n \nthree}\n\n  , b = 2\n\n}\n\n\n@misc{l}",
        "@misc{k,\n\n\n  a = {one two\n\n       three},\n\n  b = 2\n\n}\n\n\n@misc{l}",
    );
}

#[test]
fn a_project_can_keep_its_line_breaks() {
    check_with(
        Style { refill: false, width: 80 },
        "@misc{k, title={one\n two  three\n\n    four\n}, a =\n{x  y}}",
        "@misc{k,\n  title = {one\n           two  three\n\n           four\n           },\n  a     = {x  y}\n}",
    );
}

#[test]
fn line_endings_are_those_of_the_source() {
    check("@misc{k, a=1,\r\n\r\n b=2}\r\n", "@misc{k,\r\n  a = 1,\r\n\r\n  b = 2\r\n}\r\n");
    check("@misc{k, a=1,\r\r b=2}\r", "@misc{k,\r  a = 1,\r\r  b = 2\r}\r");
}

#[test]
fn white_space_is_neither_made_nor_removed_inside_a_value() {
    check("@misc{k, a={{ x }{y} } # { } # \"\" # { z}}", "@misc{k,\n  a = {{ x }{y} } # { } # \"\" # { z}\n}");
    check("@misc{k, a={x\u{a0}\u{c}y}}", "@misc{k,\n  a = {x\u{a0}\u{c}y}\n}");
}

#[test]
fn strings_with_a_tab_that_biber_keeps_stay() {
    check("@misc{k, a={x\ty  z\nw},b={x\n\ty\tz}}", "@misc{k,\n  a = {x\ty  z\nw},\n  b = {x y z}\n}");
    let filler = "x ".repeat(50);
    check(&format!("@misc{{k, a={{{filler}\ty}}}}"), &format!("@misc{{k,\n  a = {{{filler}\ty}}\n}}"));
}

#[test]
fn no_line_of_a_value_begins_like_a_field_or_an_entry() {
    let filler = "x".repeat(66);
    for like in ["y = 1", "Y+a =1", "@z{1}", "@ z (1"] {
        let before = &filler[..64];
        let text = format!("@misc{{k, a = {{{before} aaaa bb {like}}}}}");
        let formatted = made(&text, &changes(&text, REFILLED, None).unwrap().0);
        assert!(formatted.contains(&format!("\n       bb {like}")), "{formatted}");
    }
    let text = format!("@misc{{k, a = {{{filler} aaaa y z = 1}}}}");
    let formatted = made(&text, &changes(&text, REFILLED, None).unwrap().0);
    assert!(formatted.contains("\n       y z = 1"), "{formatted}");
}

#[test]
fn commands_comments_and_entries_that_are_switched_off_stay() {
    let text = "@string{ a  = {b  c}}\n@preamble{ \"x  y\"  # a }\n@comment{ @misc{k, a=1} me@home }\n\
                % @misc{k, a=1}\n  %  fastex: format off\n@misc{k, a=1}\nx % @misc{k, b =\n";
    let rest = " 1}\n@misc{k, a = 1}";
    check(&format!("{text}{rest}"), &format!("{text}{rest}").replace("@misc{k, a = 1}", "@misc{k,\n  a = 1\n}"));
}

#[test]
fn an_error_stops_what_comes_after_it() {
    let text = "@misc{k, a=1}\n@misc{l, a=1 b=2}\n@misc{m, a=1}\n";
    let error = changes(text, REFILLED, None).unwrap_err();
    assert_eq!((error.from, error.at), (14, text.find("b=2").unwrap()));
    assert!(changes(text, REFILLED, Some(20..20)).is_err());
    assert!(changes(text, REFILLED, Some(40..40)).is_err());
    let formatted = made(text, &changes(text, REFILLED, Some(3..3)).unwrap().0);
    assert_eq!(formatted, text.replacen("@misc{k, a=1}", "@misc{k,\n  a = 1\n}", 1));
}

#[test]
fn what_bibtex_and_biber_read_differently_is_refused() {
    for text in [
        "@comment{ @misc{k, a=1}",
        "@misc{k%l, a=1}",
        "% @misc{k,\n a={@misc{l, a=1}}\n}",
        "@comment( @misc(k, a={))}, b={@})\n\n",
    ] {
        assert!(changes(text, REFILLED, None).is_err(), "{text}");
    }
    check("% @misc{k,\n a=1}\n@misc{l, a=1}", "% @misc{k,\n a=1}\n@misc{l,\n  a = 1\n}");
}

#[test]
fn entries_between_noindent_comments_stay() {
    let (off, on) = ("% \\begin{noindent}\n@misc{k, a=1}\n@misc{l, a=1}\n", "@misc{m,\n  a = 1\n}\n");
    check(&format!("{off}%\\end{{noindent}}\n@misc{{m, a=1}}\n"), &format!("{off}%\\end{{noindent}}\n{on}"));
    check(
        &format!("x {off}"),
        &format!("x {off}").replace("k, a=1", "k,\n  a = 1\n").replace("l, a=1", "l,\n  a = 1\n"),
    );

    let text = format!("@misc{{m, a=1}}\n{off}");
    let (made_changes, unended) = changes(&text, REFILLED, None).unwrap();
    assert_eq!((made(&text, &made_changes), unended), (format!("{on}{off}"), text.find('%')));
    assert_eq!(changes(&text, REFILLED, Some(0..3)).unwrap().1, None);
    let ended = format!("{off}% \\end{{noindent}}");
    assert_eq!(changes(&ended, REFILLED, None).unwrap(), (Vec::new(), None));
}

#[test]
fn lines_are_as_wide_as_the_project_wants() {
    let narrow = Style { refill: true, width: 30 };
    check_with(
        narrow,
        "@misc{k, title = {one two three four five}, a = 1, a-long-name = {one two three}}",
        "@misc{k,\n  title       = {one two three\n    four five},\n  a           = 1,\n  a-long-name = {one two\n    three}\n}",
    );
    check_with(
        narrow,
        "@misc{k, title = {one two three four five}}",
        "@misc{k,\n  title = {one two three four\n           five}\n}",
    );
}

/// A style that writes the preamble and every field of `database`.
fn writing_everything(database: &str) -> String {
    let tokens = items(database.as_bytes()).into_iter().flat_map(|item| item.tokens);
    let names = tokens.filter(|t| t.kind == TokenKind::Name).map(|t| database[t.range].to_lowercase());
    let fields: BTreeSet<String> = names.filter(|name| name != "crossref").collect();
    let written =
        |name: &String| format!("{name} missing$ 'skip$ {{\"{name}: \" write$ {name} write$ newline$}} if$\n");
    format!(
        "ENTRY {{{}}} {{}} {{}}\nFUNCTION {{default.type}} {{cite$ write$ newline$ type$ write$ newline$\n{}}}\n\
         FUNCTION {{begin}} {{preamble$ write$ newline$}}\nREAD EXECUTE {{begin}} ITERATE {{call.type$}}\n",
        fields.iter().map(String::as_str).collect::<Vec<_>>().join(" "),
        fields.iter().map(written).collect::<String>(),
    )
}

fn output(style: &str, database: &str) -> Vec<u8> {
    let files = |name: &[u8], kind: FileKind| {
        Some(Cow::Borrowed(match (kind, name) {
            (FileKind::Auxiliary, b"job.aux") => &b"\\citation{*}\n\\bibdata{refs}\n\\bibstyle{style}\n"[..],
            (FileKind::Style, b"style") => style.as_bytes(),
            (FileKind::Database, b"refs") => database.as_bytes(),
            _ => return None,
        }))
    };
    let options = Options { max_strings: 2_000_000, ..Options::default() };
    bibtex::run("job", &files, &options, &|| false).unwrap().bbl
}

fn files_below(directory: &Path, extension: &str, found: &mut Vec<PathBuf>) {
    for path in std::fs::read_dir(directory).into_iter().flatten().flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            files_below(&path, extension, found);
        } else if path.extension().is_some_and(|e| e == extension) {
            found.push(path);
        }
    }
}

fn tex_live(extension: &str) -> Vec<(PathBuf, String)> {
    let root = Command::new("kpsewhich").arg("-var-value=TEXMFDIST").output();
    let root = root.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).unwrap_or_default();
    let mut paths = Vec::new();
    if !root.is_empty() {
        files_below(Path::new(&root), extension, &mut paths);
    }
    paths.sort();
    let read = |path: PathBuf| {
        let bytes = std::fs::read(&path).unwrap();
        let text = String::from_utf8(bytes).unwrap_or_else(|e| e.as_bytes().iter().map(|&b| char::from(b)).collect());
        (path, text)
    };
    paths.into_iter().map(read).collect()
}

#[test]
fn bibtex_writes_the_same_for_the_databases_of_tex_live_after_formatting() {
    let databases = tex_live("bib");
    let kept = Style { refill: false, width: 80 };
    let narrow = Style { refill: true, width: 40 };
    let (mut refused, mut written) = (0, 0);
    for (path, text) in &databases {
        let path = path.display();
        if changes(text, REFILLED, None).is_err() {
            refused += 1;
            continue;
        }
        for style in [REFILLED, kept, narrow] {
            let formatted = made(text, &changes(text, style, None).unwrap().0);
            assert_eq!(changes(&formatted, style, None).unwrap().0, [], "{path}: formatting twice changes something");
            if style.width == narrow.width {
                let everything = writing_everything(text);
                let before = output(&everything, text);
                assert!(before == output(&everything, &formatted), "{path}: BibTeX writes something else");
                written += before.len();
            }
        }
    }
    println!("{} databases, {refused} with an error, {written} bytes written by BibTeX", databases.len());
    assert!(databases.is_empty() || written > 0);
}

#[test]
fn the_styles_of_tex_live_write_the_same_after_formatting() {
    let databases = tex_live("bib");
    let Some((_, sample)) = databases.iter().find(|(path, _)| path.ends_with("xampl.bib")) else { return };
    let formatted = made(sample, &changes(sample, REFILLED, None).unwrap().0);
    assert_ne!(*sample, formatted);
    for (path, style) in tex_live("bst") {
        assert!(output(&style, sample) == output(&style, &formatted), "{}", path.display());
    }
}
