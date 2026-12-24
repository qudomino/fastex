//! TeX's tokeniser (The TeXbook, chapter 8), run over source lines under the
//! catcode tables the engine had when it read them.

use crate::source::Text;

pub const ESCAPE: u8 = 0;
pub const BEGIN_GROUP: u8 = 1;
pub const END_GROUP: u8 = 2;
pub const MATH_SHIFT: u8 = 3;
pub const PARAMETER: u8 = 6;
pub const SUPERSCRIPT: u8 = 7;
pub const IGNORED: u8 = 9;
pub const SPACE: u8 = 10;
pub const LETTER: u8 = 11;
pub const OTHER: u8 = 12;
pub const ACTIVE: u8 = 13;
pub const COMMENT: u8 = 14;
pub const INVALID: u8 = 15;
pub const END_OF_LINE: u8 = 5;

/// IniTeX's catcodes, for text the engine never read and no table covers.
pub fn initex_catcodes() -> [u8; 256] {
    let mut t = [OTHER; 256];
    for c in b'a'..=b'z' {
        t[c as usize] = LETTER;
    }
    for c in b'A'..=b'Z' {
        t[c as usize] = LETTER;
    }
    t[b'\\' as usize] = ESCAPE;
    t[b'%' as usize] = COMMENT;
    t[b' ' as usize] = SPACE;
    t[b'\r' as usize] = END_OF_LINE;
    t[0] = IGNORED;
    t[127] = INVALID;
    t
}

/// The catcodes of plain TeX and LaTeX outside `\makeatletter`.
pub fn plain_catcodes() -> [u8; 256] {
    let mut t = initex_catcodes();
    t[b'{' as usize] = BEGIN_GROUP;
    t[b'}' as usize] = END_GROUP;
    t[b'$' as usize] = MATH_SHIFT;
    t[b'&' as usize] = 4;
    t[b'#' as usize] = PARAMETER;
    t[b'^' as usize] = SUPERSCRIPT;
    t[b'_' as usize] = 8;
    t[b'~' as usize] = ACTIVE;
    t[b'\t' as usize] = SPACE;
    t
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokKind {
    /// A control sequence, by its name without the escape character.
    Cs(String),
    Active(u8),
    Char {
        cat: u8,
        ch: u8,
    },
    Comment,
    Invalid,
}

/// A token of a line: its kind and the byte range it was made from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tok {
    pub start: u32,
    pub end: u32,
    pub kind: TokKind,
}

impl Tok {
    pub fn cs(&self) -> Option<&str> {
        match &self.kind {
            TokKind::Cs(name) => Some(name),
            _ => None,
        }
    }

    pub fn is_char(&self, cat: u8) -> bool {
        matches!(self.kind, TokKind::Char { cat: c, .. } if c == cat)
    }
}

/// The character at `i`, with `^^` notation decoded under `cat`, and where the
/// next one starts.
fn char_at<'t>(line: &[u8], i: usize, cat: &dyn Fn(usize) -> &'t [u8; 256]) -> (u8, usize) {
    let c = line[i];
    if cat(i)[c as usize] == SUPERSCRIPT && line.get(i + 1) == Some(&c) && i + 2 < line.len() {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if let (Some(&a), Some(&b)) = (line.get(i + 2), line.get(i + 3))
            && hex(a)
            && hex(b)
        {
            let v = u8::from_str_radix(std::str::from_utf8(&[a, b]).unwrap_or("0"), 16).unwrap_or(0);
            return (v, i + 4);
        }
        let x = line[i + 2];
        if x < 128 {
            return (if x < 64 { x + 64 } else { x - 64 }, i + 3);
        }
    }
    (c, i + 1)
}

/// Tokenises `line` as TeX would, under `tables`: the table in force from each
/// byte column on, in order, starting at column 0.
pub fn tokenize(line: &[u8], tables: &[(u32, &[u8; 256])]) -> Vec<Tok> {
    let fallback = plain_catcodes();
    let table_at = |i: usize| -> &[u8; 256] {
        let k = tables.partition_point(|&(c, _)| c as usize <= i);
        match k.checked_sub(1) {
            Some(k) => tables[k].1,
            None => tables.first().map_or(&fallback, |t| t.1),
        }
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let (c, next) = char_at(line, i, &table_at);
        let cat = table_at(i)[c as usize];
        match cat {
            ESCAPE => {
                if next >= line.len() {
                    out.push(Tok { start: i as u32, end: next as u32, kind: TokKind::Cs(String::new()) });
                    i = next;
                    continue;
                }
                let (first, mut j) = char_at(line, next, &table_at);
                let mut name = vec![first];
                if table_at(next)[first as usize] == LETTER {
                    while j < line.len() {
                        let (d, after) = char_at(line, j, &table_at);
                        if table_at(j)[d as usize] != LETTER {
                            break;
                        }
                        name.push(d);
                        j = after;
                    }
                }
                let name = String::from_utf8_lossy(&name).into_owned();
                out.push(Tok { start: i as u32, end: j as u32, kind: TokKind::Cs(name) });
                i = j;
            }
            COMMENT => {
                out.push(Tok { start: i as u32, end: line.len() as u32, kind: TokKind::Comment });
                break;
            }
            END_OF_LINE => break,
            IGNORED => i = next,
            INVALID => {
                out.push(Tok { start: i as u32, end: next as u32, kind: TokKind::Invalid });
                i = next;
            }
            ACTIVE => {
                out.push(Tok { start: i as u32, end: next as u32, kind: TokKind::Active(c) });
                i = next;
            }
            _ => {
                out.push(Tok { start: i as u32, end: next as u32, kind: TokKind::Char { cat, ch: c } });
                i = next;
            }
        }
    }
    out
}

/// A token of a document, with its line (counting from 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineTok {
    pub line: u32,
    pub tok: Tok,
}

/// The brace groups that follow a position, across lines: for each, the line
/// and byte columns of its content, and the content as source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub open: (u32, u32),
    pub close: (u32, u32),
    pub text: String,
}

/// The balanced brace groups among `toks` (in document order), with the text
/// between their braces taken from `text`.
pub fn groups(toks: &[LineTok], text: &Text) -> Vec<Group> {
    let mut out = Vec::new();
    let mut stack: Vec<(u32, u32)> = Vec::new();
    for t in toks {
        if t.tok.is_char(BEGIN_GROUP) {
            stack.push((t.line, t.tok.end));
        } else if t.tok.is_char(END_GROUP)
            && let Some(open) = stack.pop()
        {
            let close = (t.line, t.tok.start);
            out.push(Group { open, close, text: text.between(open, close) });
        }
    }
    out
}

/// The source text from `from` to `to`, each a line (from 1) and byte column.
pub fn text_between(lines: &[&str], from: (u32, u32), to: (u32, u32)) -> String {
    let mut text = String::new();
    for l in from.0..=to.0 {
        let Some(line) = lines.get((l as usize).wrapping_sub(1)) else { break };
        let start = if l == from.0 { from.1 as usize } else { 0 };
        let end = if l == to.0 { to.1 as usize } else { line.len() };
        if let Some(part) = line.get(start.min(line.len())..end.min(line.len())) {
            text.push_str(part);
        }
        if l != to.0 {
            text.push('\n');
        }
    }
    text
}

/// The text inside each top-level brace pair of `text`.
pub fn brace_texts(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'{' => {
                if depth == 0 {
                    start = i + 1;
                }
                depth += 1;
            }
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push(text[start..i].trim().to_string());
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// The first brace group after `text`'s start with only spaces, bracketed runs and
/// single other characters before it, and the offset of its end.
pub fn first_group(text: &str) -> Option<(String, usize)> {
    let mut brackets = 0;
    for (i, c) in text.char_indices() {
        match c {
            '[' => brackets += 1,
            ']' if brackets > 0 => brackets -= 1,
            '{' if brackets == 0 => {
                let group = brace_texts(&text[i..]).into_iter().next()?;
                let from = i + 1 + text[i + 1..].find(group.as_str())?;
                return Some((group.clone(), from + group.len()));
            }
            _ if brackets > 0 || c.is_whitespace() => {}
            '\\' | '%' | '}' | '$' => return None,
            _ if c.is_alphanumeric() => return None,
            _ => {}
        }
    }
    None
}

/// The brace groups after `text`'s start with only what [`first_group`] skips between them.
pub fn following_groups(text: &str) -> Vec<String> {
    let mut groups = Vec::new();
    let mut rest = text;
    while let Some((group, end)) = first_group(rest) {
        groups.push(group);
        rest = &rest[end..];
        rest = &rest[rest.find('}').map_or(rest.len(), |i| i + 1)..];
    }
    groups
}

/// The items of a comma-separated list, trimmed; commas inside braces separate nothing.
pub fn list_items(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out.retain(|item| !item.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_groups_that_follow_a_call_end_where_something_else_begins() {
        assert_eq!(following_groups("[a]{b}\n* {c{d} } {} text {e}"), ["b", "c{d}", ""]);
        assert_eq!(following_groups("{}\n\\other{a}"), [""]);
        assert_eq!(following_groups("text {a}"), [""; 0]);
    }

    #[test]
    fn list_items_are_what_lies_between_commas_outside_braces() {
        assert_eq!(list_items(" a, b{c,d} ,, e"), ["a", "b{c,d}", "e"]);
    }

    fn names(toks: &[Tok]) -> Vec<String> {
        toks.iter().filter_map(|t| t.cs().map(str::to_string)).collect()
    }

    #[test]
    fn brace_texts_are_the_top_level_groups() {
        assert_eq!(brace_texts("\\ref{sec:a} and {b{c}}"), ["sec:a", "b{c}"]);
    }

    #[test]
    fn letters_decide_where_a_name_ends() {
        let plain = plain_catcodes();
        let mut at_letter = plain;
        at_letter[b'@' as usize] = LETTER;
        let line = b"\\a@b \\x";
        assert_eq!(names(&tokenize(line, &[(0, &plain)])), ["a", "x"]);
        assert_eq!(names(&tokenize(line, &[(0, &at_letter)])), ["a@b", "x"]);
        assert_eq!(names(&tokenize(line, &[(0, &plain), (3, &at_letter)])), ["a", "x"]);
    }

    #[test]
    fn a_changed_escape_character_and_comments_follow_the_table() {
        let mut t = plain_catcodes();
        t[b'!' as usize] = ESCAPE;
        let toks = tokenize(b"!foo \\bar % \\baz", &[(0, &t)]);
        assert_eq!(names(&toks), ["foo", "bar"]);
        assert_eq!(toks.last().unwrap().kind, TokKind::Comment);
        let toks = tokenize(b"\\^^41b", &[(0, &plain_catcodes())]);
        assert_eq!(names(&toks), ["Ab"]);
    }
}
