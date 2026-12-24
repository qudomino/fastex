//! Which argument of which call the text before a position ends in, found by matching
//! parameter texts as TeX does (The TeXbook, chapter 20).

use crate::syntax::{BEGIN_GROUP, END_GROUP, LineTok, SPACE, Tok, TokKind};

/// A macro's parameter text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Params {
    pub text: String,
    /// The tokens before the first parameter.
    pub before: Vec<TokKind>,
    /// For each parameter, the tokens that end its argument. An undelimited one has none.
    pub delimiters: Vec<Vec<TokKind>>,
    /// Defined with `\long`: an argument may have `\par` in it.
    pub long: bool,
}

/// How far the text after a call gets in matching its macro's parameter text.
#[derive(Debug, PartialEq, Eq)]
enum Match {
    /// The text ends in the argument with this index, or before it.
    Within(usize),
    /// The call reads no further than this many items.
    Over(usize),
}

impl Params {
    /// Whether a call is the command followed by a brace group for each parameter.
    pub fn are_undelimited(&self) -> bool {
        !self.delimiters.is_empty() && self.before.is_empty() && self.delimiters.iter().all(Vec::is_empty)
    }

    fn matched(&self, items: &[Item]) -> Match {
        let mut i = 0;
        for token in &self.before {
            match items.get(i) {
                None => return Match::Within(0),
                Some(item) if item.is(token) => i += 1,
                Some(_) => return Match::Over(i),
            }
        }
        for (n, delimiter) in self.delimiters.iter().enumerate() {
            if delimiter.is_empty() {
                i += items[i..].iter().take_while(|item| item.is_space()).count();
            }
            let start = i;
            loop {
                match items.get(i) {
                    None => return Match::Within(n),
                    Some(item) => {
                        i += 1;
                        if !delimiter.is_empty() && ends_with(&items[start..i], delimiter) {
                            break;
                        }
                        match item {
                            Item::Open => return Match::Within(n),
                            Item::Paragraph if !self.long => return Match::Over(i - 1),
                            _ if delimiter.is_empty() => break,
                            _ => {}
                        }
                    }
                }
            }
        }
        Match::Over(i)
    }
}

fn ends_with(items: &[Item], delimiter: &[TokKind]) -> bool {
    items.len() >= delimiter.len()
        && items[items.len() - delimiter.len()..].iter().zip(delimiter).all(|(item, token)| item.is(token))
}

/// What a macro finds when it reads its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Token(LineTok),
    Space,
    /// The end of a paragraph.
    Paragraph,
    /// A whole brace group.
    Group,
    /// A brace group that the text ends in. Only the last item can be one.
    Open,
}

impl Item {
    fn is(&self, token: &TokKind) -> bool {
        match (self, token) {
            (Item::Token(t), token) => t.tok.kind == *token,
            (Item::Space, TokKind::Char { cat, .. }) => *cat == SPACE,
            (Item::Paragraph, TokKind::Cs(name)) => name == "par",
            (Item::Group | Item::Open, TokKind::Char { cat, .. }) => *cat == BEGIN_GROUP,
            _ => false,
        }
    }

    fn is_space(&self) -> bool {
        *self == Item::Space
    }
}

/// The states of TeX's reader within a line (The TeXbook, chapter 8).
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    NewLine,
    MidLine,
    SkippingBlanks,
}

/// What stands before the byte column `column` of the last of `lines`: a list for each
/// brace group that is open there, the innermost last, after one for what is outside them.
/// `is_letter` says whether a control sequence of one character is a letter.
pub fn before<L: AsRef<[Tok]>>(lines: &[(u32, L)], column: u32, is_letter: impl Fn(char) -> bool) -> Vec<Vec<Item>> {
    let mut outside: Vec<Vec<Item>> = Vec::new();
    let mut items = Vec::new();
    for (n, (line, toks)) in lines.iter().enumerate() {
        let last = n + 1 == lines.len();
        let mut state = State::NewLine;
        let mut ended = !last;
        for tok in toks.as_ref().iter().take_while(|t| !last || t.start < column) {
            match &tok.kind {
                TokKind::Char { cat: SPACE, .. } => {
                    if state == State::MidLine {
                        items.push(Item::Space);
                        state = State::SkippingBlanks;
                    }
                    continue;
                }
                TokKind::Comment => {
                    ended = false;
                    break;
                }
                TokKind::Invalid => continue,
                TokKind::Char { cat: BEGIN_GROUP, .. } => {
                    outside.push(std::mem::take(&mut items));
                }
                TokKind::Char { cat: END_GROUP, .. } => {
                    items.clear();
                    if let Some(around) = outside.pop() {
                        items = around;
                        items.push(Item::Group);
                    }
                }
                TokKind::Cs(name) if name == "par" => items.push(Item::Paragraph),
                _ => items.push(Item::Token(LineTok { line: *line, tok: tok.clone() })),
            }
            state = match &tok.kind {
                TokKind::Cs(name) if name == " " || name.chars().nth(1).is_some() || name.chars().all(&is_letter) => {
                    State::SkippingBlanks
                }
                _ => State::MidLine,
            };
        }
        if ended {
            match state {
                State::NewLine => items.push(Item::Paragraph),
                State::MidLine => items.push(Item::Space),
                State::SkippingBlanks => {}
            }
        }
    }
    for around in &mut outside {
        around.push(Item::Open);
    }
    outside.push(items);
    outside
}

/// The argument that a list of items ends in, or before which it ends.
#[derive(Debug, PartialEq, Eq)]
pub struct Argument<'a> {
    pub call: &'a LineTok,
    pub params: &'a Params,
    pub index: usize,
}

/// The argument that `items` end in, if `params_of` gives the parameter text of each macro
/// among them that has one.
pub fn argument_at_end<'a>(
    items: &'a [Item],
    params_of: impl Fn(&LineTok) -> Option<&'a Params>,
) -> Option<Argument<'a>> {
    let mut i = 0;
    while let Some(item) = items.get(i) {
        i += 1;
        let Item::Token(call) = item else { continue };
        let Some(params) = params_of(call) else { continue };
        let rest = &items[i..];
        match params.matched(rest) {
            Match::Within(_) if rest.iter().all(Item::is_space) => {}
            Match::Within(index) => return Some(Argument { call, params, index }),
            Match::Over(read) => i += read,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{LETTER, plain_catcodes, tokenize};

    fn tokens(text: &str) -> Vec<TokKind> {
        tokenize(text.as_bytes(), &[(0, &plain_catcodes())]).into_iter().map(|t| t.kind).collect()
    }

    fn params(before: &str, delimiters: &[&str], long: bool) -> Params {
        let delimiters = delimiters.iter().map(|d| tokens(d)).collect();
        Params { text: String::new(), before: tokens(before), delimiters, long }
    }

    /// The command and the number of the argument that `text` ends in.
    fn argument(text: &str) -> String {
        let known = [
            ("two", params("", &["", ""], false)),
            ("long", params("", &["", ""], true)),
            ("bracket", params("[", &["]", ""], false)),
            ("upto", params("", &[";;", ""], false)),
            ("dot", params(".", &[""], false)),
            ("brace", params("", &["{"], false)),
            ("space", params("", &[" ", ""], false)),
        ];
        let table = plain_catcodes();
        let lines: Vec<(u32, Vec<Tok>)> =
            text.split('\n').zip(1..).map(|(l, n)| (n, tokenize(l.as_bytes(), &[(0, &table)]))).collect();
        let column = text.rsplit('\n').next().unwrap().len() as u32;
        let params_of = |t: &LineTok| known.iter().find(|(name, _)| t.tok.cs() == Some(name)).map(|(_, params)| params);
        for items in before(&lines, column, |c| table[c as usize] == LETTER).iter().rev() {
            if let Some(Argument { call, index, .. }) = argument_at_end(items, params_of) {
                return format!("{} {}", call.tok.cs().unwrap(), index + 1);
            }
        }
        String::new()
    }

    #[test]
    fn a_call_ends_with_its_last_argument() {
        for (text, expected) in [
            ("\\two", ""),
            ("\\two ", ""),
            ("\\two{", "two 1"),
            ("\\two{a", "two 1"),
            ("\\two{a}", "two 2"),
            ("\\two{a} %\n  ", "two 2"),
            ("\\two{a}{", "two 2"),
            ("\\two{a}{b}", ""),
            ("\\two{a}{b}{", ""),
            ("\\two{a}{b} text", ""),
            ("\\two ab", ""),
            ("\\two a{", "two 2"),
            ("\\two\\relax{", "two 2"),
            ("a} \\two{a}", "two 2"),
        ] {
            assert_eq!(argument(text), expected, "{text:?}");
        }
    }

    #[test]
    fn behind_an_inner_call_the_outer_one_goes_on() {
        for (text, expected) in [
            ("\\two{\\long{a}{b", "long 2"),
            ("\\two{\\long{a}{b}", "two 1"),
            ("\\two{\\long{a}{b}}", "two 2"),
            ("\\two{a}{x \\long", "two 2"),
            ("\\two{{a", "two 1"),
            ("\\two{\\other[a]{b", "two 1"),
        ] {
            assert_eq!(argument(text), expected, "{text:?}");
        }
    }

    #[test]
    fn delimiters_end_arguments() {
        for (text, expected) in [
            ("\\bracket[", "bracket 1"),
            ("\\bracket[a{]}", "bracket 1"),
            ("\\bracket[a]", "bracket 2"),
            ("\\bracket[a]{b}", ""),
            ("\\bracket{a", ""),
            ("\\upto a;", "upto 1"),
            ("\\upto a;b;;", "upto 2"),
            ("\\upto a;;{b}", ""),
            ("\\dot.{", "dot 1"),
            ("\\dot{", ""),
            ("\\brace a", "brace 1"),
            ("\\brace a{", ""),
            ("\\space a", "space 1"),
            ("\\space a\n", "space 2"),
        ] {
            assert_eq!(argument(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_paragraph_ends_the_call_of_a_macro_that_is_not_long() {
        for (text, expected) in [
            ("\\two{a}\n\n", ""),
            ("\\two{a}\n\n{", ""),
            ("\\two{a}\\par{", ""),
            ("\\two{a\n\nb", "two 1"),
            ("\\upto a\n\nb", ""),
            ("\\long{a}\n\n{", ""),
            ("\\long\\par{", "long 2"),
        ] {
            assert_eq!(argument(text), expected, "{text:?}");
        }
    }
}
