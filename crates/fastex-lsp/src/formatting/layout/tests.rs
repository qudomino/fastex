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
const WITHOUT_PARAGRAPHS: [&str; 8] =
    ["tabular", "array", "align", "gather", "equation", "tikzpicture", "pmatrix", "cases"];
const DISPLAYS: [&str; 3] = ["align", "gather", "equation"];
const ENDING_ROWS: [&str; 2] = ["\\", "tabularnewline"];
const BETWEEN_ROWS: [&str; 3] = ["hline", "cmidrule", "intertext"];
const RELATIONS: [&str; 3] = ["to", "le", "in"];
const ORDINARY: [&str; 3] = ["alpha", "frac", "infty"];

fn class_of(ch: char) -> Option<MathClass> {
    Some(match ch {
        '=' | '<' | '>' | ':' => MathClass::Relation,
        '+' | '-' | '*' => MathClass::Operator,
        '(' | '[' => MathClass::Opening,
        ')' | ']' => MathClass::Closing,
        ',' | ';' => MathClass::Punctuation,
        _ => return None,
    })
}

fn meaning_of(command: &str) -> Option<Meant> {
    Some(match command {
        _ if ENDING_ROWS.contains(&command) => Meant::RowEnd { seen: false },
        _ if BETWEEN_ROWS.contains(&command) => Meant::BetweenRows,
        _ if RELATIONS.contains(&command) => Meant::Atom(MathClass::Relation),
        _ if ORDINARY.contains(&command) => Meant::Atom(MathClass::Ordinary),
        "quad" => Meant::Apart,
        "left" => Meant::Atom(MathClass::Opening),
        "right" => Meant::Atom(MathClass::Closing),
        "times" => Meant::Atom(MathClass::Operator),
        "infer" => Meant::OfFormulas,
        "item" => Meant::Item,
        "both" => Meant::Span(1),
        _ => return None,
    })
}

/// What the characters and commands in `tokens` mean in formulas.
fn marks(text: &str, tokens: &[Token]) -> Vec<Mark> {
    let mut marks = Vec::new();
    for token in tokens {
        let source = &text[token.start..token.end];
        if let Some(name) = source.strip_prefix('\\') {
            let meant = meaning_of(name);
            marks.extend(meant.map(|meant| Mark { range: token.start..token.end, meant }));
        } else if token.kind != Kind::Comment {
            let atoms = source.char_indices().filter_map(|(at, ch)| Some((token.start + at, class_of(ch)?)));
            marks.extend(atoms.map(|(at, class)| Mark { range: at..at + 1, meant: Meant::Atom(class) }));
        }
    }
    marks
}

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
        for line in &mut reader.lines {
            line.marks = marks(text, &line.tokens);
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
                    let last = tokens.iter().rev().find(|t| !matches!(t.kind, Kind::Space { .. }));
                    let last = last.or(self.lines.last().and_then(|l| l.tokens.last()));
                    let argument = matches!(last, Some(t) if matches!(t.kind, Kind::CloseBrace | Kind::CloseBracket));
                    Kind::OpenBrace { names: std::mem::take(&mut named), argument }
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
                        Kind::Begin { name, display: DISPLAYS.contains(&word), math: None }
                    } else {
                        Kind::End { name }
                    }
                }
                b'\\' if rest.starts_with("\\\\") => {
                    i += 2;
                    if self.apart > 0 { Kind::Command { run: Run::Unseen } } else { Kind::LineBreak }
                }
                b'\\' => {
                    let letters = rest[1..].find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len() - 1);
                    let word = &rest[1..1 + letters];
                    i += 1 + word.len().max(1);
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
                    Kind::Command { run }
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
        self.lines.push(Line { range, tokens, marks: Vec::new(), indentable: true, fills, paragraph, silent });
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
    formatted_to(80, text)
}

fn formatted_to(width: usize, text: &str) -> String {
    let style = Style { width, ..Style::default() };
    let once = apply(text, &changes(text, &Reader::read(text), style, None));
    let again = changes(&once, &Reader::read(&once), style, None);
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
fn text_behind_what_begins_an_environment_continues_only_if_it_is_too_long() {
    let short = "\\begin{quote} Some words that fit there\nand others.\n\\end{quote}\n";
    check(short, "\\begin{quote} Some words that fit there\n  and others.\n\\end{quote}\n");
    check(
        "\\begin{quote} Some words on the line with the beginning, which are more than fit there now\nand others.\n\\end{quote}\n",
        "\\begin{quote} Some words on the line with the beginning, which are more than fit\n  there now and others.\n\\end{quote}\n",
    );
}

#[test]
fn no_line_of_a_paragraph_begins_with_the_end_of_an_argument() {
    let words = ["word"; 14].join(" ");
    check(&format!("{words} \\emph{{abc }}\nand more.\n"), &format!("{words}\n\\emph{{abc }} and more.\n"));
}

#[test]
fn a_name_that_is_too_long_for_a_line_is_indented_as_an_argument() {
    let words = ["word"; 14].join(" ");
    let names = |count| ["some name"].repeat(count).join(" ");
    check(
        &format!("\\infer{{{words} \\label{{{}}}}}\n", names(12)),
        &format!("\\infer{{{words}\n  \\label{{{}\n    {}}}}}\n", names(7), names(5)),
    );
}

#[test]
fn a_comment_behind_what_begins_a_table_stays_there() {
    for between in ["", "\\hline\n"] {
        let indented = if between.is_empty() { String::new() } else { format!("  {between}") };
        check(
            &format!("\\begin{{tabular}}{{ll}} % note\n{between}a & b \\\\\nlonger & c \\\\\n\\end{{tabular}}\n"),
            &format!(
                "\\begin{{tabular}}{{ll}} % note\n{indented}  a      & b \\\\\n  longer & c \\\\\n\\end{{tabular}}\n"
            ),
        );
    }
}

#[test]
fn a_long_last_cell_is_continued_behind_its_beginning() {
    check(
        "\\begin{align}
f(x) &= a_0 + a_1 x + a_2 x^2 + a_3 x^3 + a_4 x^4 + a_5 x^5 + a_6 x^6 + a_7 x^7 \\\\
g &= 1
\\end{align}
",
        "\\begin{align}
  f(x) &= a_0 + a_1 x + a_2 x^2 + a_3 x^3 + a_4 x^4 + a_5 x^5 + a_6 x^6
          + a_7 x^7 \\\\
  g    &= 1
\\end{align}
",
    );
    check(
        "\\begin{tabular}{ll}
short & a remark that says so much about its subject that it does not fit on the line \\\\
longer & none \\\\
\\end{tabular}
",
        "\\begin{tabular}{ll}
  short  & a remark that says so much about its subject that it does not fit on
             the line \\\\
  longer & none \\\\
\\end{tabular}
",
    );
}

#[test]
fn a_long_first_cell_stands_on_a_line_of_its_own() {
    check(
        "\\begin{align}
F(x) &= x^2 + 1 \\\\
(a_0 + a_1 x + a_2 x^2 + a_3 x^3 + a_4 x^4) \\times (b_0 + b_1 x) &= a_0 b_0 + (a_0 b_1 + a_1 b_0) x \\\\
G(x) &= x^3 - 1
\\end{align}
",
        "\\begin{align}
  F(x) &= x^2 + 1 \\\\
  (a_0 + a_1 x + a_2 x^2 + a_3 x^3 + a_4 x^4) \\times (b_0 + b_1 x)
       &= a_0 b_0 + (a_0 b_1 + a_1 b_0) x \\\\
  G(x) &= x^3 - 1
\\end{align}
",
    );
}

#[test]
fn separators_stay_in_their_columns_after_several_long_cells() {
    check(
        "\\begin{tabular}{llll}
group & operation & unit & remarks \\\\
\\hline
integers & addition & zero & every element has an inverse, its negative, and the order does not matter \\\\
integers modulo a number & addition of remainders & the remainder zero & \\\\
permutations & composition & identity & not commutative \\\\
\\end{tabular}
",
        "\\begin{tabular}{llll}
  group        & operation   & unit               & remarks \\\\
  \\hline
  integers     & addition    & zero               & every element has an
                                                      inverse, its negative, and
                                                      the order does not
                                                      matter \\\\
  integers modulo a number
               & addition of remainders
                             & the remainder zero & \\\\
  permutations & composition & identity           & not commutative \\\\
\\end{tabular}
",
    );
}

#[test]
fn line_ends_in_rows_stay_and_what_follows_is_indented() {
    check(
        "\\begin{tabular}{ll}\na & b\n  & c \\\\\nlonger & d\ne \\\\\n\\end{tabular}\n",
        "\\begin{tabular}{ll}\n  a      & b\n             & c \\\\\n  longer & d\n             e \\\\\n\\end{tabular}\n",
    );
    check(
        "\\begin{align}\nx &= y % why\n+ z\n\\\\\n&=\nw\n\\end{align}\n",
        "\\begin{align}\n  x &= y % why\n       + z\n  \\\\\n    &=\n       w\n\\end{align}\n",
    );
}

#[test]
fn formulas_are_split_outside_brackets_first() {
    let long = |a: &str, b: &str| format!("\\begin{{equation}}\n{a} {b}\n\\end{{equation}}\n");
    let split = |a: &str, b: &str| format!("\\begin{{equation}}\n  {a}\n    {b}\n\\end{{equation}}\n");
    let halves = [
        ("f(aaaaaaaaaa + bbbbbbbbbbbb + cccccccccccc)", "= g(aaaaaaaaaaaa + bbbbbbbbbbbbb + ccccccccccc)"),
        ("f(aaaaaaaaaaa + bbbbbbbbbbbb) - cccccccccccc", "+ g[0, aaaaaaaaaaaa + bbbbbbbbbbbbb) ddddd eeee"),
        ("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbb", "(cccccccccccccccccccccccc dddddd + eeeee eeeee)"),
        ("a = f(aaaaaaaaaa, bbbbbbbbbbbbb, cccccccccccccc, ddddddddddd,", "eeeeeeeeeeeeeeeeeeeeeeee, ffffffffff)"),
    ];
    for (a, b) in halves {
        check(&long(a, b), &split(a, b));
    }
}

#[test]
fn arguments_of_a_command_that_does_not_fit_begin_lines() {
    let (a, b) = ("aaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbb", "cccccccccccccccccccccc ddddddddddddddd");
    check(
        &format!("\\begin{{equation}}\nx = \\frac{{{a}}}{{{b}}}\n\\end{{equation}}\n"),
        &format!("\\begin{{equation}}\n  x = \\frac\n    {{{a}}}\n    {{{b}}}\n\\end{{equation}}\n"),
    );
    check(
        &format!("\\infer[Rule] {{a = b}}{{b = a}} \\infer[Long]{{{a}}} {{{b}}} text\n"),
        &format!("\\infer[Rule]{{a = b}}{{b = a}}\n\\infer[Long]\n  {{{a}}}\n  {{{b}}} text\n"),
    );
}

#[test]
fn formulas_in_paragraphs_are_split_at_the_same_places() {
    let start = "x".repeat(60);
    let (a, b) = ("aaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbb cccccccccccccccc", "ddddddddddddddddd eeeeeeeeeeeeeeee");
    check(&format!("{start} so $a = {a} + {b}$ and so on.\n"), &format!("{start} so $a\n= {a}\n+ {b}$ and so on.\n"));
}

#[test]
fn an_environment_in_a_row_takes_several_lines_if_it_has_to() {
    check(
        "\\begin{align}
f(x) &= \\begin{cases} x + 1 & \\text{if $x$ is small} \\\\ x - 1 & \\text{otherwise, that is, if it is large} \\end{cases} \\\\
g(x) &= \\begin{cases} 1 \\\\ 2 \\end{cases}
\\end{align}
",
        "\\begin{align}
  f(x) &= \\begin{cases}
    x + 1 & \\text{if $x$ is small} \\\\
    x - 1 & \\text{otherwise, that is, if it is large}
  \\end{cases} \\\\
  g(x) &= \\begin{cases} 1 \\\\ 2 \\end{cases}
\\end{align}
",
    );
    check(
        "\\begin{align}\nx &= \\left(\\begin{array}{cc} a & bb \\\\\nccc & d\n\\end{array}\\right) & y &= 1 \\\\\nxx &= 2 & yy &= 3\n\\end{align}\n",
        "\\begin{align}\n  x  &= \\left(\\begin{array}{cc}\n    a   & bb \\\\\n    ccc & d\n  \\end{array}\\right) & y  &= 1 \\\\\n  xx &= 2            & yy &= 3\n\\end{align}\n",
    );
}

#[test]
fn commands_between_rows_and_cells_over_several_columns_are_seen() {
    check(
        "\\begin{tabular}{lll}
\\hline
\\both{lll} & c \\\\ \\hline
\\cmidrule(lr){2-3}
a & b & c \\\\ d & e & f \\\\
\\end{tabular}
",
        "\\begin{tabular}{lll}
  \\hline
  \\both{lll} & c \\\\ \\hline
  \\cmidrule(lr){2-3}
  a & b      & c \\\\
  d & e      & f \\\\
\\end{tabular}
",
    );
    check(
        "\\begin{align}
a &= b \\label{one} \\\\
\\intertext{and, since this is so and a long line of text that explains it does not fit,}
ccc &= d
\\label{two} \\nonumber
\\end{align}
",
        "\\begin{align}
  a   &= b \\label{one} \\\\
  \\intertext{and, since this is so and a long line of text that explains it does
    not fit,}
  ccc &= d
  \\label{two} \\nonumber
\\end{align}
",
    );
}

#[test]
fn a_line_end_in_an_argument_puts_the_arguments_on_lines_of_their_own() {
    check(
        "\\infer[Rule]{a = b \\\\\n  b = c}{a = c} and\n",
        "\\infer[Rule]\n  {a = b \\\\\n   b = c}\n  {a = c} and\n",
    );
    check("\\[\n\\under\n{a}{b}\n\\]\n", "\\[\n  \\under\n    {a}\n    {b}\n\\]\n");
    check(
        "\\[\nx = \\frac{a}\n{\\under{b +\nc}}\n\\]\n",
        "\\[\n  x = \\frac\n    {a}\n    {\\under{b +\n      c}}\n\\]\n",
    );
    check("\\[\nx = \\frac{a\n+ b}{c}\n\\]\n", "\\[\n  x = \\frac\n    {a\n     + b}\n    {c}\n\\]\n");
    check(
        "\\begin{align}\nx &= \\frac{\n  a\n}{\n  b\n} \\\\\n\\end{align}\n",
        "\\begin{align}\n  x &= \\frac{\n    a\n  }{\n    b\n  } \\\\\n\\end{align}\n",
    );
    check("\\[\nx = \\alpha{a\n+ b}\n\\]\n", "\\[\n  x = \\alpha{a\n    + b}\n\\]\n");
}

#[test]
fn formulas_are_split_after_wide_white_space_first() {
    let (a, b) = ("aaaaaaaaaaaaaaaaaaaa = bbbbbbbbbbbbbbbbbb", "ccccccccccccccccccccc = ddddddddddddddd");
    check(&format!("\\[\n{a} \\quad {b}\n\\]\n"), &format!("\\[\n  {a} \\quad\n    {b}\n\\]\n"));
    check(
        &format!("\\infer[Rule]{{{a} \\quad {b}}}{{x}}\n"),
        &format!("\\infer[Rule]\n  {{{a} \\quad\n   {b}}}\n  {{x}}\n"),
    );
}

#[test]
fn the_last_cells_of_shorter_rows_do_not_widen_columns() {
    check(
        "\\begin{tabular}{lll}\na & b & c \\\\\na & longer \\\\\nthe longest \\\\\n\\end{tabular}\n",
        "\\begin{tabular}{lll}\n  a & b & c \\\\\n  a & longer \\\\\n  the longest \\\\\n\\end{tabular}\n",
    );
}

#[test]
fn lines_are_as_long_as_the_style_says() {
    let text = "\\begin{align}\nf(x) &= a_0 + a_1 x + a_2 x^2 + a_3 x^3 \\\\\ng &= 1\n\\end{align}\nsome words in a line that is long enough\n";
    let narrow = "\\begin{align}\n  f(x) &= a_0 + a_1 x + a_2 x^2\n          + a_3 x^3 \\\\\n  g    &= 1\n\\end{align}\nsome words in a line that is\nlong enough\n";
    assert_eq!(formatted_to(32, text), narrow);
    let words = "word ".repeat(30);
    let filled = formatted_to(120, &format!("{words}\n"));
    assert_eq!(filled.lines().map(str::len).collect::<Vec<_>>(), [119, 29]);
}

/// Numbers that look random, the same ones each time.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn of<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn formula(&mut self, depth: usize) -> String {
        let parts = (0..=self.below(5)).map(|_| match self.below(if depth > 1 { 5 } else { 9 }) {
            0 | 1 => self.of(&["= ", "+ ", "\\to ", "- ", "\\quad ", "=\n"]).to_string(),
            2..5 => self
                .of(&["a", "bbb ", "\\alpha x ", "x^2 ", "[0, 1) ", "yyyyyyyyyyyy\n", "\\nonumber ", "\\label{x} "])
                .to_string(),
            5 => format!("({}) ", self.formula(depth + 1).trim()),
            6 => self.command(depth + 1),
            7 => format!("\\left[{}\\right] ", self.formula(depth + 1)),
            _ => format!("\\begin{{array}}{{ll}} {} \\end{{array}} ", self.rows(2, depth + 1)),
        });
        parts.collect()
    }

    /// A command with two arguments.
    fn command(&mut self, depth: usize) -> String {
        let mut command = self.of(&["\\frac", "\\infer"]).to_string();
        for _ in 0..2 {
            command += self.of(&["", "", "\n", " "]);
            command += &format!("{{{}}}", self.formula(depth).trim());
        }
        command + " "
    }

    fn rows(&mut self, columns: usize, depth: usize) -> String {
        let mut rows = String::new();
        for _ in 0..=self.below(3) {
            for n in 0..=self.below(columns) {
                rows += if n > 0 { self.of(&["& ", "& ", "&", "\n& "]) } else { "" };
                rows += &self.formula(depth);
                rows += self.of(&["", " "]);
            }
            rows += self.of(&[" \\\\\n", "\\\\ ", " \\\\ \\hline\n", " % why\n\\\\\n"]);
        }
        rows
    }
}

/// The columns at which the separators outside inner environments stand, for each row.
fn separators(text: &str) -> Vec<Vec<usize>> {
    let mut rows = vec![Vec::new()];
    let mut depth = 0;
    for line in text.lines() {
        for (at, _) in line.char_indices() {
            let rest = &line[at..];
            depth += usize::from(rest.starts_with("\\begin"));
            depth -= usize::from(rest.starts_with("\\end"));
            if depth == 1 && rest.starts_with('&') {
                rows.last_mut().unwrap().push(at);
            } else if depth == 1 && rest.starts_with("\\\\") && !line[..at].ends_with('\\') {
                rows.push(Vec::new());
            }
        }
    }
    rows
}

/// What is wrong with the table `text` when it is formatted, if anything is.
fn mistake(width: usize, text: &str) -> Option<String> {
    let style = Style { width, ..Style::default() };
    let once = apply(text, &changes(text, &Reader::read(text), style, None));
    let twice = apply(&once, &changes(&once, &Reader::read(&once), style, None));
    if twice != once {
        return Some(format!("formatting twice changes something, from\n{once}to\n{twice}"));
    }
    let is_tight = |(at, _): (usize, &str)| !text[..at].ends_with([' ', '\n']);
    let rows = separators(&once);
    let differ = |a: &Vec<usize>| rows.iter().any(|b| a.iter().zip(b).any(|(a, b)| a != b));
    let not_lined_up = !text.match_indices('&').any(is_tight) && rows.iter().any(differ);
    not_lined_up.then(|| format!("the separators are not lined up in\n{once}"))
}

#[test]
fn any_table_is_lined_up_at_any_width_and_stays_when_formatted_again() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let texts = (0..5000).map(|_| {
        let columns = 1 + random.below(6);
        let width = 20 + random.below(100);
        (width, format!("\\begin{{align}}\n{}\\end{{align}}\n", random.rows(columns, 0)))
    });
    let mistakes = texts.filter_map(|(width, text)| Some((mistake(width, &text)?, width, text)));
    if let Some((mistake, width, text)) = mistakes.min_by_key(|(_, _, text)| text.len()) {
        panic!("at the width {width}, of\n{text}\n{mistake}");
    }
}

#[test]
fn lines_between_noindent_comments_stay() {
    check(
        "a\nb\n% \\begin{noindent}\n  c\nd  \n\n\n e & f\n%% %\\end{noindent}\ng\nh\n",
        "a b\n% \\begin{noindent}\n  c\nd  \n\n\n e & f\n%% %\\end{noindent}\ng h\n",
    );
    check(
        "\\begin{center}\n  %\\begin{noindent}\na\n   \\begin{quote}\n  b\n %\\end{noindent}\nc\nd\n\\end{quote}\ne\n\\end{center}\n",
        "\\begin{center}\n  %\\begin{noindent}\na\n   \\begin{quote}\n  b\n %\\end{noindent}\n     c d\n   \\end{quote}\n  e\n\\end{center}\n",
    );
    check(
        "\\begin{align}\na &= b \\\\\n% \\begin{noindent}\nlonger   &=   c \\\\\n% \\end{noindent}\nddd &= e\n\\end{align}\n",
        "\\begin{align}\n  a   &= b \\\\\n% \\begin{noindent}\nlonger   &=   c \\\\\n% \\end{noindent}\n  ddd &= e\n\\end{align}\n",
    );
}

#[test]
fn a_noindent_comment_without_an_end_holds_for_the_rest() {
    let text = "a\nb\n% \\begin{noindent}\nc\nd\n\ne\nf\n";
    check(text, &text.replace("a\nb", "a b"));
    assert_eq!(unended(text, &Reader::read(text)), Some(2));
    check("a\nb\n% \\end{noindent}\nc\nd\n", "a b\n% \\end{noindent}\nc d\n");
    check("a % \\begin{noindent}\nb\nc\n", "a % \\begin{noindent}\nb c\n");
    check("% \\begin{noindent} here\nb\nc\n", "% \\begin{noindent} here\nb c\n");
}

#[test]
fn rows_in_an_argument_outside_a_paragraph_follow_its_brace() {
    let broken = "\\infer\n  {lr}\n  {a &= b\\\\\n   \\hline c &= d}\n";
    check("\\infer{lr}{a &= b\\\\\n  \\hline c &= d}\n", broken);
    check(broken, broken);
}

#[test]
fn a_space_in_an_argument_of_a_command_that_ends_a_row_begins_no_row() {
    check(
        "\\begin{tabular}{ll}\na & b \\tabularnewline{1. 2}{3 4}\nc & d \\\\\n\\end{tabular}\n",
        "\\begin{tabular}{ll}\n  a & b \\tabularnewline{1. 2}{3 4}\n  c & d \\\\\n\\end{tabular}\n",
    );
}

#[test]
fn a_display_that_does_not_fit_on_its_line_takes_several() {
    let (a, b) =
        ("aaaaaaaaaaaaaaaaaaaaa + bbbbbbbbbbbbbbbbb + ccccccccccccccccc", "+ ddddddddddddddddd + eeeeeeeeeeeeeeee");
    check(
        &format!("We have \\[ {a} {b} \\] and so on.\n"),
        &format!("We have\n\\[\n  {a}\n    {b}\n\\]\nand so on.\n"),
    );
    check(
        "\\begin{gather}\na = b \\\\ c = d \\\\\n  e\n= f\n\\end{gather}\n",
        "\\begin{gather}\n  a = b \\\\\n  c = d \\\\\n  e\n    = f\n\\end{gather}\n",
    );
}

#[test]
fn rows_are_only_lined_up_if_nothing_is_refilled() {
    let long = "b".repeat(90);
    let text = format!("\\begin{{align}}\na &= {long} + c \\\\ d &= e \\\\\nff &= g\n\\end{{align}}\n");
    let got = apply(&text, &changes(&text, &Reader::read(&text), Style { refill: false, ..Style::default() }, None));
    let expected = format!("\\begin{{align}}\n  a  &= {long} + c \\\\ d &= e \\\\\n  ff &= g\n\\end{{align}}\n");
    assert_eq!(got, expected);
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
    check("We have\n\\[\nx\n    = y\n\\]\nand\nso on.\n", "We have\n\\[\n  x\n    = y\n\\]\nand so on.\n");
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
    assert!(filled.lines().all(|l| l.len() <= 80) && filled.starts_with("Then $a + a"), "{filled}");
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
    let got = apply(text, &changes(text, &Reader::read(text), Style { refill: false, ..Style::default() }, None));
    assert_eq!(got, "short\nlines\n\\begin{figure}\n  \\centering\n\\end{figure}\n");
}

#[test]
fn a_range_formats_only_what_it_touches() {
    let text = "a\nb\n\nc\nd\n\n\\begin{tabular}{l}\na & b \\\\\nlong & c \\\\\n\\end{tabular}\n";
    let format = |from, to| apply(text, &changes(text, &Reader::read(text), Style::default(), Some((from, to))));
    assert_eq!(format(1, 1), text.replace("a\nb\n\nc", "a b\n\nc"));
    assert_eq!(format(3, 3), text.replace("c\nd\n", "c d\n"));
    assert_eq!(format(8, 8), "a\nb\n\nc\nd\n\n\\begin{tabular}{l}\n  a    & b \\\\\n  long & c \\\\\n\\end{tabular}\n");
}
