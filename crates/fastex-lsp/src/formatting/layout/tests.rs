use super::*;

/// Stands in for a run of LaTeX: knows a few commands and environments, and which of
/// them typeset paragraphs.
#[derive(Default)]
struct Reader {
    names: Vec<String>,
    lines: Vec<Line>,
    in_paragraph: bool,
    apart: usize,
    depth: usize,
    verbatim: bool,
}

const BETWEEN: [&str; 6] = ["item", "section", "centering", "caption", "medskip", "par"];
const SILENT: [&str; 5] = ["label", "includegraphics", "vspace", "centering", "noindent"];
const WITHOUT_PARAGRAPHS: [&str; 6] = ["tabular", "align", "equation", "tikzpicture", "pmatrix", "cases"];
const DISPLAYS: [&str; 2] = ["align", "equation"];

impl Reader {
    fn name(&mut self, name: &str) -> u32 {
        if let Some(i) = self.names.iter().position(|n| n == name) {
            return i as u32;
        }
        self.names.push(name.to_string());
        self.names.len() as u32 - 1
    }

    fn read(text: &str) -> Vec<Line> {
        let mut reader = Reader::default();
        let mut start = 0;
        for with_ending in text.split_inclusive('\n') {
            let line = with_ending.trim_end_matches(['\r', '\n']);
            reader.line(line, start);
            start += with_ending.len();
        }
        if text.is_empty() || text.ends_with('\n') {
            reader.line("", start);
        }
        reader.lines
    }

    fn line(&mut self, line: &str, start: usize) {
        let range = start..start + line.len();
        if self.verbatim {
            self.verbatim = line != "\\end{verbatim}";
            let token = Token { start, end: range.end, kind: Kind::Text };
            self.lines.push(Line { range, tokens: vec![token], ..Line::default() });
            return;
        }
        let from_the_start = self.in_paragraph;
        let mut tokens: Vec<Token> = Vec::new();
        let bytes = line.as_bytes();
        let mut i = line.len() - line.trim_start().len();
        if i == line.len() {
            self.in_paragraph = false;
        }
        let mut named = false;
        let mut silent = line.trim_start().starts_with('\\');
        while i < line.trim_end().len() {
            let from = i;
            let rest = &line[i..];
            let kind = match bytes[i] {
                b' ' | b'\t' => {
                    i += rest.len() - rest.trim_start().len();
                    let after_item =
                        matches!(tokens.last(), Some(Token { kind: Kind::Command { run: Run::Between, .. }, .. }));
                    Kind::Space { fills: self.in_paragraph && self.apart == 0 && !after_item }
                }
                b'%' => {
                    i = line.len();
                    Kind::Comment
                }
                b'{' => {
                    i += 1;
                    self.depth += 1;
                    Kind::OpenBrace { names: std::mem::take(&mut named) }
                }
                b'}' => {
                    i += 1;
                    self.depth -= 1;
                    Kind::CloseBrace
                }
                b'[' | b']' => {
                    i += 1;
                    if rest.starts_with('[') { Kind::OpenBracket } else { Kind::CloseBracket }
                }
                b'&' => {
                    i += 1;
                    Kind::Cell
                }
                b'$' if rest.starts_with("$$") => {
                    i += 2;
                    silent = false;
                    let opens = self.apart == 0;
                    self.apart = usize::from(opens);
                    self.in_paragraph = true;
                    Kind::DisplayShift
                }
                b'$' => {
                    i += 1;
                    self.in_paragraph = true;
                    silent = false;
                    Kind::MathShift
                }
                b'\\' if rest.starts_with("\\[") || rest.starts_with("\\]") => {
                    i += 2;
                    silent = false;
                    let opens = rest.starts_with("\\[");
                    self.apart = if opens { self.apart + 1 } else { self.apart - 1 };
                    if opens { Kind::OpenDisplay } else { Kind::CloseDisplay }
                }
                b'\\' if rest.starts_with("\\begin{") || rest.starts_with("\\end{") => {
                    i += rest.find('}').unwrap() + 1;
                    silent = false;
                    let word = &rest[rest.find('{').unwrap() + 1..rest.find('}').unwrap()];
                    let opens = rest.starts_with("\\begin{");
                    let apart = usize::from(WITHOUT_PARAGRAPHS.contains(&word));
                    self.apart = if opens { self.apart + apart } else { self.apart - apart };
                    self.in_paragraph &= apart > 0;
                    self.in_paragraph |= !opens && DISPLAYS.contains(&word);
                    self.verbatim = opens && word == "verbatim";
                    let name = self.name(word);
                    if word == "document" {
                        Kind::Text
                    } else if opens {
                        Kind::Begin { name, display: DISPLAYS.contains(&word) }
                    } else {
                        Kind::End { name }
                    }
                }
                b'\\' if rest.starts_with("\\\\") => {
                    i += 2;
                    let name = self.name("\\");
                    if self.apart > 0 { Kind::Command { name, run: Run::Unseen } } else { Kind::LineBreak { name } }
                }
                b'\\' => {
                    let letters = rest[1..].find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len() - 1);
                    let word = &rest[1..1 + letters];
                    i += 1 + word.len().max(1);
                    let name = self.name(word);
                    named = word == "label" || word == "cite";
                    silent &= SILENT.contains(&word);
                    if BETWEEN.contains(&word) {
                        self.in_paragraph = false;
                    } else if word != "label" {
                        self.in_paragraph |= self.apart == 0 && self.depth == 0 && word != "newcommand";
                    }
                    let run = match self.in_paragraph {
                        _ if self.apart > 0 => Run::Unseen,
                        true => Run::Within,
                        false => Run::Between,
                    };
                    Kind::Command { name, run }
                }
                _ => {
                    i += rest.find([' ', '\t', '%', '{', '}', '[', ']', '&', '$', '\\']).unwrap_or(rest.len());
                    silent &= self.depth > 0 || tokens.iter().any(|t| t.kind == Kind::OpenBracket);
                    self.in_paragraph |= self.depth == 0 && self.apart == 0;
                    Kind::Text
                }
            };
            tokens.push(Token { start: start + from, end: start + i, kind });
        }
        let paragraph = !tokens.is_empty() && self.apart == 0 && (from_the_start || self.in_paragraph);
        let fills = self.in_paragraph && self.apart == 0;
        self.lines.push(Line { range, tokens, indentable: true, fills, paragraph, silent });
    }
}

fn apply(text: &str, changes: &[Change]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for change in changes {
        assert!(at <= change.range.start, "changes overlap or are out of order: {changes:?}");
        assert!(text[change.range.clone()].trim().is_empty(), "{change:?} replaces more than white space");
        assert!(change.text.trim().is_empty());
        out.push_str(&text[at..change.range.start]);
        out.push_str(&change.text);
        at = change.range.end;
    }
    out + &text[at..]
}

fn formatted(text: &str) -> String {
    let once = apply(text, &changes(text, &Reader::read(text), Style { refill: true }, None));
    let again = changes(&once, &Reader::read(&once), Style { refill: true }, None);
    assert_eq!(apply(&once, &again), once, "formatting twice changes something, from\n{once}");
    once
}

#[track_caller]
fn check(text: &str, expected: &str) {
    let got = formatted(text);
    assert_eq!(got, expected, "\n--- got ---\n{got}\n--- expected ---\n{expected}");
}

#[track_caller]
fn unchanged(text: &str) {
    check(text, text);
}

/// Seventy-nine columns.
const WORDS: &str = "one two three four five six seven eight nine ten eleven twelve thirteen aaaaaaa";

#[test]
fn a_paragraph_is_refilled_to_eighty_columns() {
    check(
        &format!("Short\nlines   of\n\ttext.\n\n{WORDS} {WORDS}\n"),
        &format!("Short lines of text.\n\n{WORDS}\n{WORDS}\n"),
    );
    let (a, b) = ("a".repeat(38), "b".repeat(41));
    unchanged(&format!("{a} {b}\nc\n"));
    check(&format!("{a} {b}b c\n"), &format!("{a}\n{b}b c\n"));
}

#[test]
fn width_counts_columns_rather_than_bytes() {
    let accents = "é".repeat(39);
    unchanged(&format!("{accents} {accents}é\nx\n"));
    let wide = "漢".repeat(20);
    check(&format!("{wide} {wide} x\n"), &format!("{wide}\n{wide} x\n"));
}

#[test]
fn blank_lines_are_neither_added_nor_removed() {
    check("one\n\n\n  \ntwo\n\n", "one\n\n\n\ntwo\n\n");
}

#[test]
fn line_endings_are_those_of_the_source() {
    check(&format!("{WORDS} {WORDS}\r\nend\r\n"), &format!("{WORDS}\r\n{WORDS}\r\nend\r\n"));
}

#[test]
fn the_contents_of_environments_are_indented() {
    check(
        "\\begin{document}\n  \\begin{figure}\n\\centering\n      \\includegraphics{a}\n\\caption{b}\n\\end{figure}\n\\end{document}\n",
        "\\begin{document}\n\\begin{figure}\n  \\centering\n  \\includegraphics{a}\n  \\caption{b}\n\\end{figure}\n\\end{document}\n",
    );
}

#[test]
fn the_lines_of_an_item_after_its_first_are_indented_further() {
    check(
        "\\begin{itemize}
\\item one two three four five six seven eight nine ten eleven twelve thirteen fourteen

more
\\begin{itemize}
\\item a
\\item b
\\end{itemize}
\\item c
d
\\end{itemize}
",
        "\\begin{itemize}
  \\item one two three four five six seven eight nine ten eleven twelve thirteen
    fourteen

    more
    \\begin{itemize}
      \\item a
      \\item b
    \\end{itemize}
  \\item c d
\\end{itemize}
",
    );
}

#[test]
fn items_on_one_line_are_put_on_lines_of_their_own() {
    check(
        "\\begin{itemize}\n\\item a \\item b\n\\item c\n\\end{itemize}\n",
        "\\begin{itemize}\n  \\item a\n  \\item b\n  \\item c\n\\end{itemize}\n",
    );
    unchanged("\\begin{itemize} \\item a \\item b \\end{itemize}\n");
}

#[test]
fn columns_are_lined_up_where_every_row_fits_on_its_line() {
    check(
        "\\begin{tabular}{ll}\na & b \\\\\n\\hline\nlonger & c \\\\\n & e   \\\\ % note\n\\end{tabular}\n",
        "\\begin{tabular}{ll}\n  a      & b \\\\\n  \\hline\n  longer & c \\\\\n         & e \\\\ % note\n\\end{tabular}\n",
    );
    check(
        "\\begin{align}\nx &= y \\\\\n xx + 1 &= z \\\\\n &= 0\n\\end{align}\n",
        "\\begin{align}\n  x      &= y \\\\\n  xx + 1 &= z \\\\\n         &= 0\n\\end{align}\n",
    );
    check(
        "\\begin{tabular}{ll}\n\\hline\n   & b \\\\\na & c \\\\\n\\end{tabular}\n",
        "\\begin{tabular}{ll}\n  \\hline\n    & b \\\\\n  a & c \\\\\n\\end{tabular}\n",
    );
}

#[test]
fn columns_stay_when_a_row_takes_several_lines_or_is_too_wide() {
    check(
        "\\begin{tabular}{ll}\na & b\n  & c \\\\\nlonger & d \\\\\n\\end{tabular}\n",
        "\\begin{tabular}{ll}\n  a & b\n    & c \\\\\n  longer & d \\\\\n\\end{tabular}\n",
    );
    let wide = "x".repeat(70);
    check(
        &format!("\\begin{{tabular}}{{ll}}\na & bbbbb \\\\\n{wide} & bbbbbbbbbbb \\\\\n\\end{{tabular}}\n"),
        &format!("\\begin{{tabular}}{{ll}}\n  a & bbbbb \\\\\n  {wide} & bbbbbbbbbbb \\\\\n\\end{{tabular}}\n"),
    );
}

#[test]
fn no_space_is_added_where_there_is_none() {
    unchanged("\\begin{tabular}{ll}\n  1&2 \\\\\n  10&20 \\\\\n\\end{tabular}\n");
    unchanged("text\\[ x \\]more\n");
}

#[test]
fn a_displayed_equation_stands_on_lines_of_its_own() {
    check("We have \\[ x = y \\] and so on.\n", "We have\n\\[ x = y \\]\nand so on.\n");
    check("We have $$ x = y $$ and\nso on.\n", "We have\n$$ x = y $$\nand so on.\n");
    check("We have\n\\[\nx\n    = y\n\\]\nand\nso on.\n", "We have\n\\[\n  x\n      = y\n\\]\nand so on.\n");
    check("So \\begin{equation} x \\end{equation} holds.\n", "So\n\\begin{equation} x \\end{equation}\nholds.\n");
}

#[test]
fn an_environment_inside_a_line_stays_there() {
    check(
        "The matrix $\\begin{pmatrix} a & b \\end{pmatrix}$ is\ninvertible.\n",
        "The matrix $\\begin{pmatrix} a & b \\end{pmatrix}$ is invertible.\n",
    );
}

#[test]
fn comments_are_never_joined_with_text() {
    unchanged("one % a remark\ntwo%\nthree\n% another\nfour\n");
    check(
        "\\begin{figure}\n% above\n\\centering\n% below\n\\end{figure}\n",
        "\\begin{figure}\n  % above\n  \\centering\n  % below\n\\end{figure}\n",
    );
}

#[test]
fn line_breaks_and_commands_without_text_keep_their_lines() {
    unchanged("one \\\\\ntwo\n\\label{a}\nthree\n");
    check("\\section{One}\n\\label{a}\nText\nhere.\n", "\\section{One}\n\\label{a}\nText here.\n");
}

#[test]
fn formulas_and_names_are_kept_on_a_line() {
    let start = "x".repeat(70);
    check(&format!("{start} $a + b + c$ and\n"), &format!("{start}\n$a + b + c$ and\n"));
    check(&format!("{start} \\cite{{a, b, c}} and\n"), &format!("{start}\n\\cite{{a, b, c}} and\n"));
    let long = ["a +"; 30].join(" ");
    let filled = formatted(&format!("Then ${long} b$.\n"));
    assert!(filled.lines().all(|l| l.len() <= WIDTH) && filled.starts_with("Then $a + a"), "{filled}");
}

#[test]
fn lines_inside_braces_keep_their_distance_from_the_line_that_opens_them() {
    unchanged("\\newcommand{\\a}{%\n  b\n    c\n}\n");
    check(
        "\\begin{figure}\n\\caption{%\n    b\n}\n\\end{figure}\n",
        "\\begin{figure}\n  \\caption{%\n      b\n  }\n\\end{figure}\n",
    );
    check(
        "\\begin{center}\n\\[ a\nb \\]\nhence\n\\[ \\mbox{%\nb} \\]\n\\end{center}\n",
        "\\begin{center}\n  \\[ a\n    b \\]\n  hence\n  \\[ \\mbox{%\n    b} \\]\n\\end{center}\n",
    );
    check("\\[ \\mbox{%\nb}\n\\]\n", "\\[ \\mbox{%\n  b}\n\\]\n");
}

#[test]
fn an_environment_begins_after_its_arguments() {
    let long = "word ".repeat(16);
    unchanged(&format!("a\n\\begin{{center}}[{long}word]\n  b\n\\end{{center}}\n"));
    check("a\n\\begin{center}[one\ntwo]\nb\n\\end{center}\n", "a\n\\begin{center}[one two]\n  b\n\\end{center}\n");
}

#[test]
fn verbatim_text_stays() {
    unchanged("\\begin{verbatim}\n a   b\n\tc\n\\end{verbatim}\n");
}

#[test]
fn a_comment_switches_formatting_off() {
    check(
        "% fastex: format off\nshort\n  lines\n\nshort\nlines\n",
        "% fastex: format off\nshort\n  lines\n\nshort lines\n",
    );
    check(
        "% fastex: format off\n\\begin{itemize}\n\\item a\n\n  \\item b\n\\end{itemize}\nshort\nlines\n",
        "% fastex: format off\n\\begin{itemize}\n\\item a\n\n  \\item b\n\\end{itemize}\nshort lines\n",
    );
}

#[test]
fn refilling_can_be_turned_off() {
    let text = "short\nlines\n\\begin{figure}\n\\centering\n\\end{figure}\n";
    let got = apply(text, &changes(text, &Reader::read(text), Style { refill: false }, None));
    assert_eq!(got, "short\nlines\n\\begin{figure}\n  \\centering\n\\end{figure}\n");
}

#[test]
fn a_range_formats_only_what_it_touches() {
    let text = "a\nb\n\nc\nd\n\n\\begin{tabular}{l}\na & b \\\\\nlong & c \\\\\n\\end{tabular}\n";
    let format = |from, to| apply(text, &changes(text, &Reader::read(text), Style { refill: true }, Some((from, to))));
    assert_eq!(format(1, 1), text.replace("a\nb\n\nc", "a b\n\nc"));
    assert_eq!(format(3, 3), text.replace("c\nd\n", "c d\n"));
    assert_eq!(format(8, 8), "a\nb\n\nc\nd\n\n\\begin{tabular}{l}\n  a    & b \\\\\n  long & c \\\\\n\\end{tabular}\n");
}
