//! Formatting through the real server.

mod common;

use std::path::PathBuf;

use common::{QUIET, Server, insert, uri};
use serde_json::{Value, json};

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    server: Server,
    version: i32,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Fixture {
        Fixture::with(files, json!({"debounceMs": 10}))
    }

    fn with(files: &[(&str, &str)], options: Value) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, contents) in files {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), contents).unwrap();
        }
        let (server, _) = Server::start(&root, options);
        let mut fixture = Fixture { _dir: dir, root, server, version: 1 };
        for (name, contents) in files.iter().filter(|(name, _)| name.ends_with(".tex")) {
            let path = fixture.root.join(name);
            fixture.server.open(&path, contents);
        }
        fixture
    }

    fn document(&self, name: &str) -> Value {
        json!({
            "textDocument": {"uri": uri(&self.root.join(name))},
            "options": {"tabSize": 2, "insertSpaces": true},
        })
    }

    fn edits(&mut self, name: &str) -> Value {
        let params = self.document(name);
        self.server.request("textDocument/formatting", params)
    }

    /// Formats `name`, whose text is `text`, makes the edits as an editor does, checks that
    /// formatting again asks for none, and returns the text.
    fn format(&mut self, name: &str, text: &str) -> String {
        let edits = self.edits(name);
        let formatted = apply(text, &edits);
        self.make(name, &edits);
        assert_eq!(self.edits(name), json!([]), "formatting twice changes something, from\n{formatted}");
        self.server.drain_for(QUIET);
        formatted
    }

    fn make(&mut self, name: &str, edits: &Value) {
        let from_the_end: Vec<Value> = edits
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .map(|e| json!({"range": e["range"], "text": e["newText"]}))
            .collect();
        self.change(name, json!(from_the_end));
    }

    fn change(&mut self, name: &str, changes: Value) {
        self.version += 1;
        let path = self.root.join(name);
        self.server.change(&path, self.version, changes);
    }
}

fn apply(text: &str, edits: &Value) -> String {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let offset = |p: &Value| {
        let line = starts[p["line"].as_u64().unwrap() as usize];
        let units = p["character"].as_u64().unwrap() as usize;
        let mut count = 0;
        let at = text[line..].char_indices().find(|(_, c)| {
            let here = count >= units;
            count += c.len_utf16();
            here
        });
        at.map_or(text.len(), |(i, _)| line + i)
    };
    let mut out = String::new();
    let mut at = 0;
    for edit in edits.as_array().unwrap() {
        let (from, to) = (offset(&edit["range"]["start"]), offset(&edit["range"]["end"]));
        assert!(text[from..to].trim().is_empty(), "{edit} replaces more than white space");
        out.push_str(&text[at..from]);
        out.push_str(edit["newText"].as_str().unwrap());
        at = to;
    }
    out + &text[at..]
}

fn with_body(body: &str) -> String {
    format!(
        "\\documentclass{{article}}\n\\usepackage{{amsmath}}\n\\newcommand{{\\pair}}[2]{{%\n  (#1,\n   #2)%\n}}\n\\begin{{document}}\n{body}\\end{{document}}\n"
    )
}

#[track_caller]
fn check(body: &str, expected: &str) {
    let text = with_body(body);
    let mut fixture = Fixture::new(&[("main.tex", &text)]);
    let formatted = fixture.format("main.tex", &text);
    let expected = with_body(expected);
    assert_eq!(formatted, expected, "\n--- got ---\n{formatted}\n--- expected ---\n{expected}");
    assert_eq!(fixture.server.shown, Vec::<String>::new(), "the pages stay the same");
}

const WORDS: &str = "one two three four five six seven eight nine ten eleven twelve thirteen aaaaaaa";

#[test]
fn paragraphs_lists_displays_and_tables_are_laid_out() {
    check(
        &format!(
            r"\section{{First}}
\label{{sec:first}}
{WORDS} {WORDS} \emph{{and
more}} \[ x = y \] so on.
\begin{{itemize}}
\item {WORDS} fourteen
\item two \\
lines

and a paragraph
\end{{itemize}}
Then
\begin{{align}}
a &= b \\
long + c &= \text{{for $x$}}
\end{{align}}
\begin{{center}}
\begin{{tabular}}{{ll}}
one & two \\
three & four
\end{{tabular}}
\end{{center}}
"
        ),
        &format!(
            r"\section{{First}}
\label{{sec:first}}
{WORDS}
{WORDS}
\emph{{and more}}
\[ x = y \]
so on.
\begin{{itemize}}
  \item one two three four five six seven eight nine ten eleven twelve thirteen
    aaaaaaa fourteen
  \item two \\
    lines

    and a paragraph
\end{{itemize}}
Then
\begin{{align}}
  a        &= b \\
  long + c &= \text{{for $x$}}
\end{{align}}
\begin{{center}}
  \begin{{tabular}}{{ll}}
    one   & two \\
    three & four
  \end{{tabular}}
\end{{center}}
"
        ),
    );
}

#[test]
fn rows_and_formulas_are_known_from_the_run() {
    let input = r"\begin{align*}
& \field : \op{Type} \\[1em]
& \comp : (x : \field) \to (y : \field) \to (z : \field) \to \op{Map}(y, z) \to \op{Map}(x, y) \to \op{Map}(x, z) \\
\end{align*}
\begin{center}
A line \\ another \\
and a third
\end{center}
\begin{tabular}{l}
one \\ two \\ \hline
\end{tabular}

\begin{mathpar}
\inferrule[Var]{(x : A) \in \Gamma}{\Gamma \vdash x : A} \and \inferrule[Abs]{\Gamma, x : A \vdash t : B}{\Gamma \vdash \lambda x.\, t : A \to B}
\and \inferrule[Eq]{\Gamma \vdash t : A \\
\Gamma \vdash A \equiv B}{\Gamma \vdash t : B}
\end{mathpar}
";
    let expected = r"\begin{align*}
  & \field : \op{Type} \\[1em]
  & \comp : (x : \field) \to (y : \field) \to (z : \field) \to \op{Map}(y, z)
      \to \op{Map}(x, y) \to \op{Map}(x, z) \\
\end{align*}
\begin{center}
  A line \\ another \\
  and a third
\end{center}
\begin{tabular}{l}
  one \\
  two \\ \hline
\end{tabular}

\begin{mathpar}
  \inferrule[Var]{(x : A) \in \Gamma}{\Gamma \vdash x : A} \and
  \inferrule[Abs]
    {\Gamma, x : A \vdash t : B}
    {\Gamma \vdash \lambda x.\, t : A \to B} \and
  \inferrule[Eq]
    {\Gamma \vdash t : A \\
     \Gamma \vdash A \equiv B}
    {\Gamma \vdash t : B}
\end{mathpar}
";
    let document = |body: &str| {
        format!(
            "\\documentclass{{article}}\n\\usepackage{{amsmath,mathpartir}}\n\\newcommand{{\\op}}[1]{{\\mathsf{{#1}}}}\n\\newcommand{{\\field}}{{\\op{{F}}}}\n\\newcommand{{\\comp}}{{\\op{{comp}}}}\n\\begin{{document}}\n{body}\\end{{document}}\n"
        )
    };
    let mut fixture = Fixture::new(&[("main.tex", &document(input))]);
    assert_eq!(fixture.format("main.tex", &document(input)), document(expected));
}

#[test]
fn text_read_under_other_category_codes_stays() {
    let body = "\\begin{verbatim}\n a   b\n\tc\n\\end{verbatim}\n{\\obeylines\na  \n  b\n}\n\\verb|a  b| and\n";
    check(
        &format!("{body}more \\verb|x   y| text\n"),
        &format!("{body}more \\verb|x   y| text\n").replace("and\nmore", "and more"),
    );
}

#[test]
fn a_command_that_begins_a_cell_of_formulas_is_no_delimiter() {
    check(
        "\\[\n\\begin{pmatrix} a & \\dots \\\\\nb & \\dots\\end{pmatrix}\n\\]\nso $x\n= y$ holds\n",
        "\\[\n  \\begin{pmatrix}\n    a & \\dots \\\\\n    b & \\dots\\end{pmatrix}\n\\]\nso $x = y$ holds\n",
    );
}

#[test]
fn a_footnote_is_no_part_of_a_formula() {
    let text = format!("a\\footnote{{{WORDS} b}} c\n");
    let filled = format!("a\\footnote{{{} b}} c\n", WORDS.replace(" thirteen", "\nthirteen"));
    check(&text, &filled);
}

#[test]
fn a_command_that_names_the_environment_of_the_document_begins_none() {
    let before = "\\def\\env#1{\\emph{#1}}\n\\begin{center}\n  a\n\\end{center}\n";
    check(
        &format!("{before}The\n\\env{{document}} environment\nis the outermost.\n"),
        &format!("{before}The \\env{{document}} environment is the outermost.\n"),
    );
}

#[test]
fn a_cell_over_several_columns_counts_them_on_a_line_of_its_own() {
    check(
        "\\[\n  \\begin{array}{rrr}\n    a & b & c \\\\\n    \\multicolumn{2}{c}{$d$}\n    & e\n  \\end{array}\n\\]\n",
        "\\[\n  \\begin{array}{rrr}\n    a & b                   & c \\\\\n    \\multicolumn{2}{c}{$d$}\n                            & e\n  \\end{array}\n\\]\n",
    );
}

#[test]
fn an_argument_carried_out_later_keeps_the_lines_that_begin_with_commands() {
    check(
        &format!("so \\parbox{{9cm}}{{%\n\\emph{{{WORDS} a}}\n\\vskip2pt\n\\noindent\\emph{{a}}\nb}}\n"),
        &format!(
            "so \\parbox{{9cm}}{{%\n\\emph{{{} a}}\n\\vskip2pt\n\\noindent\\emph{{a}} b}}\n",
            WORDS.replace(" aaaaaaa", "\naaaaaaa")
        ),
    );
}

#[test]
fn an_environment_in_braces_ends_where_it_begins() {
    check(
        "{\\bfseries\n  \\begin{tabular}{l}\n  a \\\\\n  b\n  \\end{tabular}}\n",
        "{\\bfseries\n  \\begin{tabular}{l}\n    a \\\\\n    b\n  \\end{tabular}}\n",
    );
}

#[test]
fn a_file_that_the_document_also_shows_as_text_stays() {
    let part = "a\nb\n";
    let show = "\\newread\\file \\openin\\file=part.tex \\readline\\file to\\shown \\texttt{\\shown}\n";
    let main = with_body(&format!("\\input{{part}}\n{show}"));
    let mut fixture = Fixture::new(&[("main.tex", &main), ("part.tex", part)]);
    assert_eq!(fixture.format("part.tex", part), part);
    let main = with_body("\\input{part}\n");
    let mut fixture = Fixture::new(&[("main.tex", &main), ("part.tex", part)]);
    assert_eq!(fixture.format("part.tex", part), "a b\n");
}

#[test]
fn labels_of_items_are_not_items() {
    let list = |text: &str| {
        format!(
            "\\begin{{enumerate}}\n{text}\\item \\label{{a}}one\n{text}\\item \\label{{b}}two\n\\end{{enumerate}}\n"
        )
    };
    let quote = |text: &str| format!("\\begin{{quote}}\n{text}\\label{{c}}three\n\n{text}four\n\\end{{quote}}\n");
    check(&(list("") + &quote("")), &(list("  ") + &quote("  ")));
}

#[test]
fn a_command_that_begins_the_next_paragraph_begins_an_item() {
    let one = |further: &str| {
        format!("\\begin{{itemize}}\n  \\item one\n{further}two \\\\\n{further}three\n\\end{{itemize}}\n")
    };
    let text = "\\begin{itemize}\n\\item one\ntwo \\\\\nthree\n\\end{itemize}\n";
    check(text, &one("    ").replace("one\n    two", "one two"));

    let empty = "\\begin{itemize}\n\\item one\n\n\\item[] two \\\\\nthree\n\\end{itemize}\n";
    let laid = "\\begin{itemize}\n  \\item one\n\n  \\item[] two \\\\\n    three\n\\end{itemize}\n";
    check(empty, laid);

    let quote = |indent: &str| {
        let lines = ["\\section*{One}", "two \\\\", "three", "\\[ x \\]", "\\LaTeX{} four \\\\", "five"];
        let lines: String = lines.iter().map(|line| format!("{indent}{line}\n")).collect();
        format!("\\begin{{quote}}\n{lines}\\end{{quote}}\n")
    };
    check(&quote(""), &quote("  "));
}

#[test]
fn captions_are_not_the_items_of_a_figure() {
    let rule = "\\rule{1cm}{1cm}";
    let figure = |caption: &str, indent: &str| {
        format!(
            "\\begin{{figure}}\n{indent}\\caption{{{caption}}}\n{indent}{rule}\n{indent}\\caption{{b}}\n{indent}{rule}\n\\end{{figure}}\n"
        )
    };
    let caption = format!("{WORDS} a b c d e f g h i j k l");
    check(&figure(&caption, ""), &figure(&caption, "  "));
}

#[test]
fn lines_with_ignored_characters_stay() {
    let body = "a\nb\n\n\\catcode`\\%=9\n%a\n%b\n%\n%c\n%d\n\\catcode`\\%=14\na^^Mb\nc\n";
    check(body, &body.replacen("a\nb", "a b", 1));
}

#[test]
fn text_the_run_did_not_reach_stays() {
    let text = with_body("a\nb\n") + "after\n  the\n end\n";
    let mut fixture = Fixture::new(&[("main.tex", &text)]);
    assert_eq!(fixture.format("main.tex", &text), text.replace("a\nb", "a b"));
}

#[test]
fn files_of_a_document_are_formatted_with_an_output_directory_and_carriage_returns() {
    let main = with_body("\\input{chapters/one}\n");
    let chapter = "\\section{Größe}\r\nÄ\r\nb \u{1F600}\r\n  c\r\n\r\nd\r\ne\r\n";
    let options = json!({"debounceMs": 10, "outputDirectory": "out"});
    let mut fixture = Fixture::with(&[("main.tex", &main), ("chapters/one.tex", chapter)], options);
    let formatted = fixture.format("chapters/one.tex", chapter);
    assert_eq!(formatted, "\\section{Größe}\r\nÄ b \u{1F600} c\r\n\r\nd e\r\n");
    assert_eq!(fixture.server.shown, Vec::<String>::new());
}

#[test]
fn a_document_with_errors_is_formatted() {
    check("a \\undefinedcommand\nb\n\nc\nd\n", "a \\undefinedcommand b\n\nc d\n");
}

#[test]
fn a_project_can_keep_its_line_breaks() {
    let text = with_body("a\nb\n\\begin{center}\nc\n\\end{center}\n");
    let settings = ("fastex.toml", "refill-paragraphs = false\n");
    let mut fixture = Fixture::new(&[settings, ("main.tex", &text)]);
    assert_eq!(fixture.format("main.tex", &text), text.replace("\nc\n", "\n  c\n"));
}

#[test]
fn a_project_can_set_the_width_of_lines() {
    let text = with_body("one two three four five six seven eight nine ten\n");
    let settings = ("fastex.toml", "line-width = 24\n");
    let mut fixture = Fixture::new(&[settings, ("main.tex", &text)]);
    let expected = with_body("one two three four five\nsix seven eight nine ten\n");
    assert_eq!(fixture.format("main.tex", &text), expected);
}

#[test]
fn noindent_comments_leave_lines_alone_and_one_without_an_end_is_reported() {
    let stretch = "% \\begin{noindent}\na\n  b\n% \\end{noindent}\n";
    let verbatim = "\\begin{verbatim}\n% \\begin{noindent}\n\\end{verbatim}\n";
    check(&format!("{stretch}{verbatim}c\nd\n"), &format!("{stretch}{verbatim}c d\n"));

    let text = with_body("a\nb\n\n% \\begin{noindent}\nc\nd\n");
    let mut fixture = Fixture::new(&[("main.tex", &text)]);
    let format = |fixture: &mut Fixture, line: usize| {
        let mut params = fixture.document("main.tex");
        params["range"] = json!({"start": {"line": line, "character": 0}, "end": {"line": line, "character": 1}});
        fixture.server.request("textDocument/rangeFormatting", params)
    };
    let line = text[..text.find("c\n").unwrap()].matches('\n').count();
    let begins = text[..text.find("% ").unwrap()].matches('\n').count();
    assert_ne!(format(&mut fixture, begins - 3), json!([]));
    assert_eq!(fixture.server.shown, Vec::<String>::new());
    assert_eq!(format(&mut fixture, line), json!([]));
    let warning =
        format!("main.tex:{}: this \\begin{{noindent}} has no end, so nothing after it is formatted", begins + 1);
    assert_eq!(fixture.server.shown, [warning]);
}

#[test]
fn a_range_formats_the_paragraph_it_touches() {
    let text = with_body("a\nb\n\nc\nd\n");
    let mut fixture = Fixture::new(&[("main.tex", &text)]);
    let line = text[..text.find("d\n\\end{document}").unwrap()].matches('\n').count();
    let mut params = fixture.document("main.tex");
    params["range"] = json!({"start": {"line": line, "character": 0}, "end": {"line": line, "character": 1}});
    let edits = fixture.server.request("textDocument/rangeFormatting", params);
    assert_eq!(apply(&text, &edits), text.replace("c\nd", "c d"));
}

#[test]
fn a_request_waits_for_the_build_and_is_refused_when_the_text_changes_first() {
    let text = with_body("a\nb\n");
    let mut fixture = Fixture::with(&[("main.tex", &text)], json!({"debounceMs": 1500}));
    let edits = fixture.edits("main.tex");
    assert_eq!(apply(&text, &edits), text.replace("a\nb", "a b"), "asked before the first build");
    fixture.change("main.tex", insert(0, 0, " "));
    let params = fixture.document("main.tex");
    fixture.server.send(json!({"jsonrpc": "2.0", "id": 7000, "method": "textDocument/formatting", "params": params}));
    fixture.change("main.tex", insert(0, 0, " "));
    let reply = loop {
        let message = fixture.server.next_message();
        if message["id"] == 7000 {
            break message;
        }
    };
    assert_eq!(reply["error"]["code"], -32801, "{reply}");
}

#[test]
fn a_file_that_the_document_does_not_read_is_refused() {
    let text = with_body("a\n");
    let mut fixture = Fixture::new(&[("other.tex", "a\nb\n"), ("main.tex", &text)]);
    let params = fixture.document("other.tex");
    let reply = fixture.server.request_reply("textDocument/formatting", params);
    assert!(reply["error"]["message"].as_str().unwrap().contains("other.tex"), "{reply}");
}

const BIBLIOGRAPHY: &str =
    "@book{key, author={Ann  Author}, title =\n{A \u{1F600} Title}, year=2001 }\n\n@book{b, title={B}}\n";
const FORMATTED: &str = "@book{key,
  author = {Ann Author},
  title  = {A \u{1F600} Title},
  year   = 2001
}

@book{b,
  title = {B}
}
";

#[test]
fn a_bibliography_is_formatted_with_and_without_a_document() {
    for files in [vec![("refs.bib", BIBLIOGRAPHY)], vec![("refs.bib", BIBLIOGRAPHY), ("main.tex", &with_body("a\n"))]] {
        let mut fixture = Fixture::new(&files);
        let path = fixture.root.join("refs.bib");
        fixture.server.open(&path, BIBLIOGRAPHY);
        assert_eq!(fixture.format("refs.bib", BIBLIOGRAPHY), FORMATTED);
        assert_eq!(fixture.server.shown, Vec::<String>::new());
    }
}

#[test]
fn the_pages_show_the_same_bibliography_after_formatting() {
    let main = with_body("\\cite{key}\n\\bibliographystyle{plain}\n\\bibliography{refs}\n");
    let bibliography = BIBLIOGRAPHY.replace("\u{1F600} ", "");
    let mut fixture = Fixture::new(&[("refs.bib", &bibliography), ("main.tex", &main)]);
    let path = fixture.root.join("refs.bib");
    fixture.server.open(&path, &bibliography);
    fixture.server.wait_for_log("fastex: BibTeX made");
    fixture.server.drain_for(QUIET);
    let edits = fixture.edits("refs.bib");
    fixture.make("refs.bib", &edits);
    fixture.server.wait_for_log("fastex: BibTeX made");
    fixture.server.drain_for(QUIET);
    assert_eq!(fixture.server.shown, Vec::<String>::new());
}

#[test]
fn a_range_formats_the_entries_it_touches() {
    let mut fixture = Fixture::new(&[("refs.bib", BIBLIOGRAPHY)]);
    let path = fixture.root.join("refs.bib");
    fixture.server.open(&path, BIBLIOGRAPHY);
    let mut params = fixture.document("refs.bib");
    params["range"] = json!({"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 3}});
    let edits = fixture.server.request("textDocument/rangeFormatting", params);
    let expected = FORMATTED.replace("@book{b,\n  title = {B}\n}", "@book{b, title={B}}");
    assert_eq!(apply(BIBLIOGRAPHY, &edits), expected);
}

#[test]
fn a_bibliography_with_an_error_is_refused() {
    let bibliography = "@book{a, title={A}}\n@book{b, title={B} year=1}\n";
    let mut fixture = Fixture::new(&[("refs.bib", bibliography)]);
    let path = fixture.root.join("refs.bib");
    fixture.server.open(&path, bibliography);
    let params = fixture.document("refs.bib");
    let reply = fixture.server.request_reply("textDocument/formatting", params);
    assert_eq!(reply["error"]["code"], -32803, "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("refs.bib") && message.contains("line 2"), "{reply}");
}

#[test]
fn a_document_that_cannot_be_built_is_refused_at_once() {
    let mut fixture = Fixture::new(&[("fastex.toml", "main = 1\n"), ("main.tex", &with_body("a\nb\n"))]);
    fixture.server.wait_for_log("fastex: cannot build");
    for _ in 0..2 {
        let params = fixture.document("main.tex");
        let reply = fixture.server.request_reply("textDocument/formatting", params);
        assert_eq!(reply["error"]["code"], -32803, "{reply}");
    }
}

#[test]
fn a_warning_names_the_place_where_formatting_changed_a_page() {
    let text = with_body("Here \\the\\inputlineno\nis a line,\nand here \\the\\inputlineno.\n");
    let mut fixture = Fixture::new(&[("main.tex", &text)]);
    fixture.format("main.tex", &text);
    let shown = &fixture.server.shown;
    assert!(
        shown.len() == 1 && shown[0].contains("page 1 of main.tex") && shown[0].contains("main.tex:8"),
        "{shown:?}"
    );
}

#[test]
fn no_warning_follows_when_something_else_changes_too() {
    let text = with_body("Here \\the\\inputlineno\nis a line,\nand here \\the\\inputlineno.\n");
    let mut fixture = Fixture::new(&[("main.tex", &text)]);
    let edits = fixture.edits("main.tex");
    fixture.make("main.tex", &edits);
    fixture.change("main.tex", insert(7, 0, "x"));
    fixture.server.drain_for(QUIET);
    assert_eq!(fixture.server.shown, Vec::<String>::new());
}
