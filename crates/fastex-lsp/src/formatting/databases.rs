//! What a formatted `.bib` file looks like. Only entries are laid out, from the tokens that
//! BibTeX's own reader finds in them. It and biber, which has another reader, take white
//! space in a value for one space, before a style or a field that is copied verbatim gets
//! to see it. Only some tabs are kept by biber, and strings with
//! such a tab stay as they are.

use std::ops::Range;

use fastex_bib::bibtex::{Item, Token, TokenKind, items};
use unicode_width::UnicodeWidthStr;

use super::{Change, NOINDENT, OFF, Style, line_ending};

/// The indentation of the fields.
const STEP: usize = 2;

const WHITE: [char; 4] = [' ', '\t', '\r', '\n'];
const LINE_ENDS: [char; 2] = ['\r', '\n'];

/// The white space before a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Break {
    Never,
    Allowed,
    Always,
}

struct Word {
    /// The white space before it.
    before: Range<usize>,
    width: usize,
    /// The width of the white space when the word stays on the line.
    gap: usize,
    at: Break,
}

/// Why nothing is formatted from the item that begins at `from` on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub from: usize,
    /// Where the reader noticed it.
    pub at: usize,
    pub why: String,
}

/// What there is to format in a database.
#[derive(Default)]
struct Entries {
    /// The tokens of each entry.
    tokens: Vec<Vec<Token>>,
    /// The first item that BibTeX cannot read or that is another one to biber, after which
    /// there are no entries here.
    unreadable: Option<Unreadable>,
    /// Where the comment is that leaves everything after it as it is, for want of an end.
    unended: Option<usize>,
}

/// The changes that format the entries of `text`, or with `range` those that touch these
/// bytes, and where the comment stands, if any, that leaves the rest of them as it is for
/// want of an end. There are no changes if they may come after an error, since what follows
/// one may be something else to BibTeX or biber than it seems.
pub fn changes(
    text: &str,
    style: Style,
    range: Option<Range<usize>>,
) -> Result<(Vec<Change>, Option<usize>), Unreadable> {
    let entries = entries(text);
    let reaches = |at: usize| range.as_ref().is_none_or(|range| range.end >= at);
    if let Some(unreadable) = entries.unreadable.filter(|unreadable| reaches(unreadable.from)) {
        return Err(unreadable);
    }
    let mut changes = Vec::new();
    let mut change = |range: Range<usize>, new: String| {
        if text[range.clone()] != new {
            changes.push(Change { range, text: new });
        }
    };
    for tokens in &entries.tokens {
        let (start, end) = (tokens[0].range.start, tokens[tokens.len() - 1].range.end);
        if range.as_ref().is_none_or(|range| range.start <= end && start <= range.end) {
            lay_out(text, tokens, style, &mut change);
        }
    }
    changes.sort_by_key(|c| c.range.start);
    Ok((changes, entries.unended.filter(|&at| reaches(at))))
}

fn entries(text: &str) -> Entries {
    let mut found = Entries::default();
    let mut between = 0;
    for Item { tokens, end, error } in items(text.as_bytes()) {
        let from = tokens[0].range.start;
        let unreadable = |at: usize, why: &str| Some(Unreadable { from, at, why: why.to_string() });
        let comments = comments(text, between, end);
        let is_hidden = |at: usize| at < between || comments.iter().any(|c| c.contains(&at));
        if is_hidden(from) {
            if let Some(at) = text[from..end].match_indices('@').map(|(k, _)| from + k).find(|&k| !is_hidden(k)) {
                found.unreadable = unreadable(at, "to BibTeX, this is part of an entry that begins in a comment");
                return found;
            }
            continue;
        }
        if let Some(why) = error {
            found.unreadable = unreadable(end, &why);
            return found;
        }
        let mut off = false;
        for comment in comments.iter().filter(|c| c.end <= from) {
            off |= said_by(text, comment) == Some(OFF);
            found.unended = unended_after(text, comment, found.unended);
        }
        between = match tokens.get(2) {
            None => end_of_comment_command(text, end),
            Some(_) => end,
        };
        if between > text.len() {
            found.unreadable = unreadable(from, "this @comment does not end");
            return found;
        }
        let Some(key) = tokens.iter().find(|t| t.kind == TokenKind::Key) else { continue };
        if text[key.range.clone()].contains('%') {
            found.unreadable = unreadable(key.range.start, "to biber, the % in this key begins a comment");
            return found;
        }
        if !off && found.unended.is_none() {
            found.tokens.push(tokens);
        }
    }
    for comment in comments(text, between, text.len()) {
        found.unended = unended_after(text, &comment, found.unended);
    }
    found
}

/// What `comment` says if it has a line of its own.
fn said_by<'t>(text: &'t str, comment: &Range<usize>) -> Option<&'t str> {
    let line = text[..comment.start].trim_end_matches([' ', '\t']);
    let begins_line = line.is_empty() || line.ends_with(LINE_ENDS);
    begins_line.then(|| text[comment.clone()].trim_start_matches(['%', ' ', '\t']).trim_end())
}

/// Where the comment stands whose end is missing after `comment`, if it was `unended` before.
fn unended_after(text: &str, comment: &Range<usize>, unended: Option<usize>) -> Option<usize> {
    let [begins, ends] = NOINDENT;
    match said_by(text, comment) {
        Some(says) if says == begins => unended.or(Some(comment.start)),
        Some(says) if says == ends => None,
        _ => unended,
    }
}

/// The comments that biber finds in `text`, outside entries, if they begin between `start`
/// and `end`: from a `%` at the beginning of a word to the end of the line. BibTeX knows no
/// comments, and reads entries in them.
fn comments(text: &str, start: usize, end: usize) -> Vec<Range<usize>> {
    let mut comments = Vec::new();
    let mut at = start;
    while at < end {
        let rest = &text[at..];
        at = if rest.starts_with('%') {
            let to = rest.find(LINE_ENDS).map_or(text.len(), |n| at + n + 1);
            comments.push(at..to);
            to
        } else if rest.starts_with(WHITE) {
            text.len() - rest.trim_start_matches(WHITE).len()
        } else {
            rest.find(WHITE).map_or(text.len(), |n| at + n)
        };
    }
    comments
}

/// Where the text of an `@comment` ends to biber, whose name ends at `after`; behind the end
/// of `text` if its delimiter is missing. BibTeX finds entries in this text.
fn end_of_comment_command(text: &str, after: usize) -> usize {
    let body = text[after..].trim_start_matches(WHITE);
    let (open, close) = match body.chars().next() {
        Some('{') => ('{', '}'),
        Some('(') => ('(', ')'),
        _ => return after,
    };
    let mut depth = 0;
    for (k, c) in body.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return text.len() - body.len() + k + 1;
            }
        }
    }
    text.len() + 1
}

/// Puts each field of an entry on a line of its own, with the `=` signs lined up, and the
/// closing delimiter on the last.
fn lay_out(text: &str, tokens: &[Token], style: Style, change: &mut impl FnMut(Range<usize>, String)) {
    let start = tokens[0].range.start;
    let line = text[..start].trim_end_matches([' ', '\t']);
    if line.is_empty() || line.ends_with(LINE_ENDS) {
        change(line.len()..start, String::new());
    }
    let width = |token: &Token| text[token.range.clone()].width();
    let names = tokens.iter().filter(|t| t.kind == TokenKind::Name).map(width).max();
    let column = STEP + names.unwrap_or(0) + " = ".len();
    for (i, pair) in tokens.windows(2).enumerate() {
        let (before, token) = (&pair[0], &pair[1]);
        let gap = before.range.end..token.range.start;
        let begins_line = |indent: usize| {
            let before_comma = match before.kind {
                TokenKind::Comma => blank_lines(&text[tokens[i - 1].range.end..before.range.start]),
                _ => 0,
            };
            new_line(text, &gap, before_comma, indent)
        };
        match token.kind {
            TokenKind::Name => change(gap.clone(), begins_line(STEP)),
            TokenKind::Equals => change(gap.clone(), " ".repeat(column - 2 - STEP - width(before))),
            TokenKind::Close if names.is_some() => change(gap.clone(), begins_line(0)),
            TokenKind::Part if before.kind == TokenKind::Equals => {
                change(gap, " ".to_string());
                let end = i + 1 + tokens[i + 1..].iter().take_while(|t| is_of_value(t.kind)).count();
                let comma_follows = tokens[end].kind == TokenKind::Comma;
                lay_out_value(text, &tokens[i + 1..end], comma_follows, style, column, change);
            }
            TokenKind::Part | TokenKind::Hash => {}
            TokenKind::Close if before.kind == TokenKind::Key && &text[token.range.clone()] == ")" => {}
            _ => change(gap.clone(), String::new()),
        }
    }
}

fn is_of_value(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Part | TokenKind::Hash)
}

fn line_ends(white_space: &str) -> usize {
    white_space.replace("\r\n", "\n").matches(LINE_ENDS).count()
}

fn blank_lines(white_space: &str) -> usize {
    line_ends(white_space).saturating_sub(1)
}

/// What to put in place of `gap` to begin a new line, with the blank lines in it and as many
/// as `more`.
fn new_line(text: &str, gap: &Range<usize>, more: usize, indent: usize) -> String {
    let count = 1 + blank_lines(&text[gap.clone()]) + more;
    format!("{}{}", line_ending(text, gap).repeat(count), " ".repeat(indent))
}

/// Fills lines with a value that begins at `column`, its paragraphs apart from each other, or
/// lines up the lines that it has. They begin behind its opening delimiter, unless that
/// leaves them less than half of the width.
fn lay_out_value(
    text: &str,
    value: &[Token],
    comma_follows: bool,
    style: Style,
    column: usize,
    change: &mut impl FnMut(Range<usize>, String),
) {
    let is_delimited = text[value[0].range.clone()].starts_with(['{', '"']);
    let behind = column + usize::from(is_delimited);
    let indent = if behind <= style.width / 2 { behind } else { 2 * STEP };
    let mut words = words(text, value);
    if let Some(last) = words.last_mut() {
        last.width += usize::from(comma_follows);
    }
    if !style.refill {
        for word in words.iter().skip(1).filter(|w| line_ends(&text[w.before.clone()]) > 0) {
            change(word.before.clone(), new_line(text, &word.before, 0, indent));
        }
        return;
    }
    let mut column = column;
    let mut rest = &words[..];
    while !rest.is_empty() {
        let next = rest.iter().skip(1).position(|word| word.at == Break::Always).map_or(rest.len(), |k| k + 1);
        fill(text, &rest[..next], style.width, column, indent, change);
        rest = &rest[next..];
        if let Some(word) = rest.first() {
            change(word.before.clone(), new_line(text, &word.before, 0, indent));
            column = indent;
        }
    }
}

/// Fills lines with `words`, of which the first stands at `column` and those that begin a
/// line at `indent`.
fn fill(
    text: &str,
    words: &[Word],
    limit: usize,
    column: usize,
    indent: usize,
    change: &mut impl FnMut(Range<usize>, String),
) {
    let mut column = column + words[0].width;
    let mut i = 1;
    while i < words.len() {
        let glued = 1 + words[i + 1..].iter().take_while(|w| w.at == Break::Never).count();
        let group = &words[i..i + glued];
        let width = group[0].width + group[1..].iter().map(|w| w.gap + w.width).sum::<usize>();
        let breaks = group[0].at == Break::Allowed && column + group[0].gap + width > limit;
        if breaks {
            change(group[0].before.clone(), new_line(text, &group[0].before, 0, indent));
            column = indent + width;
        } else {
            column += group[0].gap + width;
        }
        for word in &group[usize::from(breaks)..] {
            change(word.before.clone(), " ".repeat(word.gap));
        }
        i += glued;
    }
}

/// The words of a value, those at the ends of its parts together with the delimiters.
fn words(text: &str, value: &[Token]) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut end = value[0].range.start;
    let mut push = |range: Range<usize>, gap: usize, at: Break| {
        let before = end..range.start;
        end = range.end;
        words.push(Word { before, width: text[range].width(), gap, at });
    };
    for (i, token) in value.iter().enumerate() {
        let whole = token.range.clone();
        let at = if i == 0 || token.kind == TokenKind::Hash { Break::Never } else { Break::Allowed };
        if !text[whole.clone()].starts_with(['{', '"']) || has_kept_tab(&text[whole.clone()]) {
            push(whole, 1, at);
            continue;
        }
        push(whole.start..whole.start + 1, 1, at);
        let inside = whole.start + 1..whole.end - 1;
        let at_edge = |white: bool| usize::from(white && value.len() > 1);
        let trimmed = text[inside.clone()].trim_start_matches(WHITE);
        let mut from = inside.end - trimmed.len();
        let content = from..from + trimmed.trim_end_matches(WHITE).len();
        let mut gap = at_edge(from > inside.start);
        let mut at = Break::Never;
        while from < content.end {
            let length = text[from..content.end].find(WHITE).unwrap_or(content.end - from);
            push(from..from + length, gap, at);
            let next = content.end - text[from + length..content.end].trim_start_matches(WHITE).len();
            (gap, at) = match &text[from + length..next] {
                white if blank_lines(white) > 0 => (1, Break::Always),
                _ if looks_like_field(&text[next..content.end]) => (1, Break::Never),
                _ => (1, Break::Allowed),
            };
            from = next;
        }
        let is_white_before_end = if content.is_empty() { !inside.is_empty() } else { content.end < inside.end };
        push(whole.end - 1..whole.end, at_edge(is_white_before_end), Break::Never);
    }
    words
}

/// Whether biber would keep a tab of the string `text`, which it does only before the first
/// line end in it, so that another line end could change what it reads.
fn has_kept_tab(text: &str) -> bool {
    text.split(LINE_ENDS).next().is_some_and(|line| line.contains('\t'))
}

/// Whether biber would warn of a missing delimiter if a line in a value began with `text`,
/// since it looks like the beginning of a field or of an entry.
fn looks_like_field(text: &str) -> bool {
    let (name, then) = match text.strip_prefix('@') {
        Some(rest) => (rest.trim_start_matches(WHITE), &['{', '('][..]),
        None => (text, &['='][..]),
    };
    let after = name.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || ":+/'.-".contains(c));
    name.starts_with(|c: char| c.is_ascii_alphabetic()) && after.trim_start_matches(WHITE).starts_with(then)
}

#[cfg(test)]
mod tests;
