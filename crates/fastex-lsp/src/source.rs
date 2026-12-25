//! A document's text as the editor has it now and as the last build read it,
//! with the map between the two and the conversions between byte columns and
//! the client's position encoding.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use lsp_types::{Position, Range};
use memchr::memchr2_iter;
use rustc_hash::FxHashMap;

use crate::analysis::{CatcodeTable, Index, Pos};
use crate::documents::Encoding;
use crate::syntax::{self, LineTok, Tok};

/// A text split into lines; lines count from 1 and exclude their line ending.
#[derive(Clone, Debug)]
pub struct Text {
    pub text: Arc<str>,
    starts: Vec<usize>,
}

impl Text {
    pub fn new(text: Arc<str>) -> Text {
        let bytes = text.as_bytes();
        let ends = memchr2_iter(b'\n', b'\r', bytes).filter(|&i| !bytes[i..].starts_with(b"\r\n"));
        let starts = std::iter::once(0).chain(ends.map(|i| i + 1)).collect();
        Text { text, starts }
    }

    pub fn lines(&self) -> u32 {
        self.starts.len() as u32
    }

    pub fn line(&self, n: u32) -> &str {
        let Some(&start) = self.starts.get((n as usize).wrapping_sub(1)) else { return "" };
        let end = self.starts.get(n as usize).copied().unwrap_or(self.text.len());
        self.text[start..end].trim_end_matches(['\n', '\r'])
    }

    /// The line (from 1) and byte column of a byte offset.
    pub fn at(&self, offset: usize) -> (u32, u32) {
        let i = self.starts.partition_point(|&s| s <= offset).max(1);
        (i as u32, (offset - self.starts[i - 1]) as u32)
    }

    pub fn offset(&self, line: u32, column: u32) -> usize {
        let start = self.starts.get((line as usize).wrapping_sub(1)).copied().unwrap_or(self.text.len());
        (start + column as usize).min(self.text.len())
    }

    /// The text from `from` to `to`, each a line (from 1) and a byte column.
    pub fn between(&self, from: (u32, u32), to: (u32, u32)) -> String {
        let last = to.0.min(self.lines());
        let lines: Vec<&str> = (from.0..=last).map(|n| self.line(n)).collect();
        let to = if to.0 > last { u32::MAX } else { to.1 };
        syntax::text_between(&lines, (1, from.1), (last.saturating_sub(from.0) + 1, to))
    }
}

/// Which lines of the text now are which lines of the text built: the equal
/// lines at the start and at the end and, between them, those around each line
/// that occurs once in both.
#[derive(Clone, Debug)]
pub struct LineMap {
    /// Runs of equal lines, in order.
    runs: Vec<Run>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    built: u32,
    current: u32,
    lines: u32,
}

impl LineMap {
    pub fn new(built: &Text, current: &Text) -> LineMap {
        let (b, c) = (built.lines(), current.lines());
        let prefix = (1..=b.min(c)).take_while(|&n| built.line(n) == current.line(n)).count() as u32;
        let room = b.min(c) - prefix;
        let suffix = (0..room).take_while(|&k| built.line(b - k) == current.line(c - k)).count() as u32;
        let mut runs = vec![Run { built: 1, current: 1, lines: prefix }];
        let (b_end, c_end) = (b - suffix, c - suffix);
        for (b_anchor, c_anchor) in lines_in_both_once(built, current, prefix + 1..b_end + 1, prefix + 1..c_end + 1) {
            let last = runs[runs.len() - 1];
            let (b_free, c_free) = (last.built + last.lines, last.current + last.lines);
            if b_anchor < b_free || c_anchor < c_free {
                continue;
            }
            let equal = |b: u32, c: u32| built.line(b) == current.line(c);
            let before = (1..=(b_anchor - b_free).min(c_anchor - c_free))
                .take_while(|&k| equal(b_anchor - k, c_anchor - k))
                .count() as u32;
            let after = (1..=(b_end - b_anchor).min(c_end - c_anchor))
                .take_while(|&k| equal(b_anchor + k, c_anchor + k))
                .count() as u32;
            runs.push(Run { built: b_anchor - before, current: c_anchor - before, lines: before + 1 + after });
        }
        runs.push(Run { built: b_end + 1, current: c_end + 1, lines: suffix });
        runs.retain(|r| r.lines > 0);
        LineMap { runs }
    }

    pub fn identity(lines: u32) -> LineMap {
        LineMap { runs: vec![Run { built: 1, current: 1, lines }] }
    }

    pub fn to_built(&self, line: u32) -> Option<u32> {
        let run = self.runs[..self.runs.partition_point(|r| r.current <= line)].last()?;
        (line < run.current + run.lines).then(|| run.built + (line - run.current))
    }

    pub fn to_current(&self, line: u32) -> Option<u32> {
        let run = self.runs[..self.runs.partition_point(|r| r.built <= line)].last()?;
        (line < run.built + run.lines).then(|| run.current + (line - run.built))
    }

    /// The last built line at or before `line` that still exists, or 0.
    pub fn nearest_built(&self, line: u32) -> u32 {
        match self.runs[..self.runs.partition_point(|r| r.current <= line)].last() {
            Some(run) => run.built + (line - run.current).min(run.lines - 1),
            None => 0,
        }
    }
}

/// The lines that occur once in `b_lines` of `built` and once in `c_lines` of
/// `current`, as the longest sequence of pairs in which both increase.
fn lines_in_both_once(
    built: &Text,
    current: &Text,
    b_lines: std::ops::Range<u32>,
    c_lines: std::ops::Range<u32>,
) -> Vec<(u32, u32)> {
    let mut seen: HashMap<&str, (u32, u32, u32, u32)> = HashMap::new();
    for n in b_lines {
        let entry = seen.entry(built.line(n)).or_default();
        (entry.0, entry.1) = (entry.0 + 1, n);
    }
    for n in c_lines {
        let Some(entry) = seen.get_mut(current.line(n)) else { continue };
        (entry.2, entry.3) = (entry.2 + 1, n);
    }
    let mut pairs: Vec<(u32, u32)> =
        seen.values().filter(|e| e.0 == 1 && e.2 == 1).map(|&(_, b, _, c)| (b, c)).collect();
    pairs.sort_unstable();
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
    for (i, &(_, c)) in pairs.iter().enumerate() {
        let length = ends.partition_point(|&k| pairs[k].1 < c);
        before.push(length.checked_sub(1).map(|k| ends[k]));
        if length == ends.len() {
            ends.push(i);
        } else {
            ends[length] = i;
        }
    }
    let mut out = Vec::with_capacity(ends.len());
    let mut at = ends.last().copied();
    while let Some(i) = at {
        out.push(pairs[i]);
        at = before[i];
    }
    out.reverse();
    out
}

/// The byte column of `units` code units into `line`.
pub fn byte_column(line: &str, units: u32, encoding: Encoding) -> u32 {
    let mut count = 0;
    for (i, ch) in line.char_indices() {
        if count >= units {
            return i as u32;
        }
        count += match encoding {
            Encoding::Utf8 => ch.len_utf8() as u32,
            Encoding::Utf16 => ch.len_utf16() as u32,
        };
    }
    line.len() as u32
}

/// The code units of the first `column` bytes of `line`.
pub fn unit_column(line: &str, column: u32, encoding: Encoding) -> u32 {
    let end = (column as usize).min(line.len());
    let mut end = end;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    match encoding {
        Encoding::Utf8 => end as u32,
        Encoding::Utf16 => line[..end].encode_utf16().count() as u32,
    }
}

/// The tokens of a line, and the tables under which they were made.
#[derive(Clone)]
struct LineTokens {
    tables: Rc<[(u32, CatcodeTable)]>,
    tokens: Rc<[Tok]>,
}

/// One document as the language features see it.
pub struct Doc {
    pub path: PathBuf,
    pub text: Text,
    /// Its index in the analysis, when the build read it.
    pub file: Option<u32>,
    pub map: LineMap,
    pub encoding: Encoding,
    /// The tokens of the lines tokenised so far.
    tokens: RefCell<FxHashMap<u32, LineTokens>>,
    /// The tokens that lines had in the document before this one, which they still have if
    /// their tables are the same.
    earlier: FxHashMap<u32, LineTokens>,
}

impl Doc {
    pub fn new(path: &Path, current: Arc<str>, built: Option<&Text>, file: Option<u32>, encoding: Encoding) -> Doc {
        let text = Text::new(current);
        let map = match built {
            Some(b) if *b.text != *text.text => LineMap::new(b, &text),
            _ => LineMap::identity(text.lines()),
        };
        Doc {
            path: path.to_path_buf(),
            text,
            file,
            map,
            encoding,
            tokens: RefCell::default(),
            earlier: FxHashMap::default(),
        }
    }

    /// Takes over the tokens of the lines that are also in `before`.
    pub fn after(mut self, before: &Doc) -> Doc {
        let map = LineMap::new(&before.text, &self.text);
        let made = before.tokens.borrow();
        for (&line, tokens) in before.earlier.iter().chain(made.iter()) {
            if let Some(line) = map.to_current(line) {
                self.earlier.insert(line, tokens.clone());
            }
        }
        self
    }

    pub fn has_tokens(&self) -> bool {
        !self.earlier.is_empty() || !self.tokens.borrow().is_empty()
    }

    pub fn position(&self, line: u32, column: u32) -> Position {
        Position::new(line.saturating_sub(1), unit_column(self.text.line(line), column, self.encoding))
    }

    pub fn range(&self, from: (u32, u32), to: (u32, u32)) -> Range {
        Range::new(self.position(from.0, from.1), self.position(to.0, to.1))
    }

    /// The line (from 1) and byte column of a client position.
    pub fn at(&self, p: Position) -> (u32, u32) {
        let line = p.line + 1;
        (line, byte_column(self.text.line(line), p.character, self.encoding))
    }

    /// Where a position the build recorded is now, when that text still exists.
    pub fn current(&self, pos: Pos) -> Option<(u32, u32)> {
        Some((self.map.to_current(pos.line)?, pos.column))
    }

    /// The run time at which the engine had read up to `line` and `column`.
    pub fn time(&self, index: &Index, line: u32, column: u32) -> Option<u32> {
        let file = self.file?;
        match self.map.to_built(line) {
            Some(built) => index.time_at(file, built, column),
            None => index.time_after(file, self.map.nearest_built(line)),
        }
    }

    /// The catcode tables for a line, as for [`syntax::tokenize`].
    fn tables(&self, index: Option<&Index>, line: u32) -> Vec<(u32, CatcodeTable)> {
        static PLAIN: LazyLock<CatcodeTable> = LazyLock::new(|| Arc::new(syntax::plain_catcodes()));
        let tables = index.zip(self.file).map_or_else(Vec::new, |(index, file)| match self.map.to_built(line) {
            Some(built) => index.line_tables(file, built),
            None => {
                let time = index.end_of_line(file, self.map.nearest_built(line));
                time.and_then(|t| index.catcodes_at(t)).map(|table| (0, table.clone())).into_iter().collect()
            }
        });
        if tables.is_empty() { vec![(0, PLAIN.clone())] } else { tables }
    }

    /// The tokens of `line`; `index` is the one this document was made with.
    pub fn tokens(&self, index: Option<&Index>, line: u32) -> Rc<[Tok]> {
        if let Some(known) = self.tokens.borrow().get(&line) {
            return known.tokens.clone();
        }
        let tables = self.tables(index, line);
        let made = match self.earlier.get(&line) {
            Some(earlier) if *earlier.tables == *tables => earlier.clone(),
            _ => {
                let refs: Vec<(u32, &[u8; 256])> = tables.iter().map(|(column, table)| (*column, &**table)).collect();
                let tokens = syntax::tokenize(self.text.line(line).as_bytes(), &refs).into();
                LineTokens { tables: tables.into(), tokens }
            }
        };
        let tokens = made.tokens.clone();
        self.tokens.borrow_mut().insert(line, made);
        tokens
    }

    /// The tokens of lines `from` to `to`.
    pub fn tokens_between(&self, index: Option<&Index>, from: u32, to: u32) -> Vec<LineTok> {
        let mut out = Vec::new();
        for line in from.max(1)..=to.min(self.text.lines()) {
            out.extend(self.tokens(index, line).iter().map(|tok| LineTok { line, tok: tok.clone() }));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_ends_at_either_character_or_at_both_together() {
        let text = Text::new("a\nb\r\nc\rd\n\r".into());
        assert_eq!((1..=text.lines()).map(|n| text.line(n)).collect::<Vec<_>>(), ["a", "b", "c", "d", "", ""]);
        assert_eq!(text.at(7), (4, 0));
    }

    #[test]
    fn lines_before_and_after_an_edit_keep_their_correspondence() {
        let built = Text::new("a\nb\nc\nd\n".into());
        let now = Text::new("a\nB\nB2\nc\nd\n".into());
        let map = LineMap::new(&built, &now);
        assert_eq!(map.to_built(1), Some(1));
        assert_eq!(map.to_built(2), None);
        assert_eq!(map.to_built(4), Some(3));
        assert_eq!(map.to_current(3), Some(4));
        assert_eq!(map.to_current(2), None);
        assert_eq!(map.nearest_built(3), 1);
    }

    #[test]
    fn lines_between_two_edits_keep_their_correspondence() {
        let built = Text::new("a\nb\nx\nc\nx\nd\ne\n".into());
        let now = Text::new("a\nB\nx\nc\nx\nnew\nD\ne\n".into());
        let map = LineMap::new(&built, &now);
        assert_eq!(
            (2..=8).map(|n| map.to_built(n)).collect::<Vec<_>>(),
            [None, Some(3), Some(4), Some(5), None, None, Some(7)]
        );
        assert_eq!(map.to_current(4), Some(4));
        assert_eq!(map.to_current(6), None);
        assert_eq!(map.nearest_built(7), 5);
    }

    #[test]
    fn columns_convert_between_bytes_and_utf16() {
        let line = "é\u{1F600}x";
        assert_eq!(unit_column(line, 6, Encoding::Utf16), 3);
        assert_eq!(byte_column(line, 3, Encoding::Utf16), 6);
        assert_eq!(unit_column(line, 6, Encoding::Utf8), 6);
    }
}
