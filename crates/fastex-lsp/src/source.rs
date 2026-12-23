//! A document's text as the editor has it now and as the last build read it,
//! with the map between the two and the conversions between byte columns and
//! the client's position encoding.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_types::{Position, Range};

use crate::analysis::{Index, Pos};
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
        let mut starts = vec![0];
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => starts.push(i + 1),
                b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                    starts.push(i + 2);
                    i += 1;
                }
                b'\r' => starts.push(i + 1),
                _ => {}
            }
            i += 1;
        }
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

    pub fn all_lines(&self) -> Vec<&str> {
        (1..=self.lines()).map(|n| self.line(n)).collect()
    }
}

/// Which lines of the text now correspond to which lines of the text built: the
/// equal lines at the start and at the end; lines between are new.
#[derive(Clone, Copy, Debug)]
pub struct LineMap {
    prefix: u32,
    suffix: u32,
    built: u32,
    current: u32,
}

impl LineMap {
    pub fn new(built: &Text, current: &Text) -> LineMap {
        let (b, c) = (built.lines(), current.lines());
        let prefix = (1..=b.min(c)).take_while(|&n| built.line(n) == current.line(n)).count() as u32;
        let room = b.min(c) - prefix;
        let suffix = (0..room).take_while(|&k| built.line(b - k) == current.line(c - k)).count() as u32;
        LineMap { prefix, suffix, built: b, current: c }
    }

    pub fn identity(lines: u32) -> LineMap {
        LineMap { prefix: lines, suffix: 0, built: lines, current: lines }
    }

    pub fn to_built(&self, line: u32) -> Option<u32> {
        if line <= self.prefix {
            Some(line)
        } else if line > self.current - self.suffix {
            Some(line + self.built - self.current)
        } else {
            None
        }
    }

    pub fn to_current(&self, line: u32) -> Option<u32> {
        if line <= self.prefix {
            Some(line)
        } else if line > self.built - self.suffix && line <= self.built {
            Some(line + self.current - self.built)
        } else {
            None
        }
    }

    /// The built line at or before `line` that still exists.
    pub fn nearest_built(&self, line: u32) -> u32 {
        self.to_built(line).unwrap_or(self.prefix.max(1))
    }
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

/// One document as the language features see it.
pub struct Doc {
    pub path: PathBuf,
    pub text: Text,
    /// Its index in the analysis, when the build read it.
    pub file: Option<u32>,
    pub map: LineMap,
    pub encoding: Encoding,
}

impl Doc {
    pub fn new(path: &Path, current: Arc<str>, built: Option<Arc<str>>, file: Option<u32>, encoding: Encoding) -> Doc {
        let text = Text::new(current);
        let map = match &built {
            Some(b) if **b != *text.text => LineMap::new(&Text::new(b.clone()), &text),
            _ => LineMap::identity(text.lines()),
        };
        Doc { path: path.to_path_buf(), text, file, map, encoding }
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
            None => index.time_at(file, self.map.nearest_built(line), u32::MAX),
        }
    }

    /// The catcode tables for a line, as for [`syntax::tokenize`].
    pub fn tables(&self, index: Option<&Index>, line: u32) -> Vec<(u32, [u8; 256])> {
        let fallback = || vec![(0, syntax::plain_catcodes())];
        let (Some(index), Some(file)) = (index, self.file) else { return fallback() };
        match self.map.to_built(line) {
            Some(built) => {
                let tables: Vec<(u32, [u8; 256])> =
                    index.line_tables(file, built).into_iter().map(|(c, t)| (c, *t)).collect();
                if tables.is_empty() { fallback() } else { tables }
            }
            None => {
                let time = index.time_at(file, self.map.nearest_built(line), u32::MAX);
                match time.and_then(|t| index.catcodes_at(t)) {
                    Some(t) => vec![(0, *t)],
                    None => fallback(),
                }
            }
        }
    }

    pub fn tokens(&self, index: Option<&Index>, line: u32) -> Vec<Tok> {
        let tables = self.tables(index, line);
        let refs: Vec<(u32, &[u8; 256])> = tables.iter().map(|(c, t)| (*c, t)).collect();
        syntax::tokenize(self.text.line(line).as_bytes(), &refs)
    }

    /// The tokens of lines `from` to `to`.
    pub fn tokens_between(&self, index: Option<&Index>, from: u32, to: u32) -> Vec<LineTok> {
        let mut out = Vec::new();
        for line in from.max(1)..=to.min(self.text.lines()) {
            for tok in self.tokens(index, line) {
                out.push(LineTok { line, tok });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn columns_convert_between_bytes_and_utf16() {
        let line = "é\u{1F600}x";
        assert_eq!(unit_column(line, 6, Encoding::Utf16), 3);
        assert_eq!(byte_column(line, 3, Encoding::Utf16), 6);
        assert_eq!(unit_column(line, 6, Encoding::Utf8), 6);
    }
}
