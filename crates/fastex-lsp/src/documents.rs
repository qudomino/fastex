//! Open editor buffers, kept in sync with full and incremental `didChange` events.

use anyhow::{Result, bail};
use lsp_types::{PositionEncodingKind, TextDocumentContentChangeEvent};
use memchr::memchr2;

use crate::source::byte_column;

/// How the client counts characters within a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
}

impl Encoding {
    /// Picks UTF-8 when the client offers it, and otherwise the UTF-16 every client
    /// must support.
    pub fn negotiate(offered: Option<&[PositionEncodingKind]>) -> Encoding {
        match offered {
            Some(kinds) if kinds.contains(&PositionEncodingKind::UTF8) => Encoding::Utf8,
            _ => Encoding::Utf16,
        }
    }

    pub fn kind(self) -> PositionEncodingKind {
        match self {
            Encoding::Utf8 => PositionEncodingKind::UTF8,
            Encoding::Utf16 => PositionEncodingKind::UTF16,
        }
    }
}

pub fn apply_change(text: &mut String, change: &TextDocumentContentChangeEvent, encoding: Encoding) -> Result<()> {
    let Some(range) = change.range else {
        text.clone_from(&change.text);
        return Ok(());
    };
    if range.start > range.end {
        bail!(
            "change range ends before it starts: {}:{} to {}:{}",
            range.start.line,
            range.start.character,
            range.end.line,
            range.end.character
        );
    }
    let first = line_start(text, 0, range.start.line);
    let last = line_start(text, first, range.end.line - range.start.line);
    let start = place_in_line(text, first, range.start.character, encoding);
    let end = place_in_line(text, last, range.end.character, encoding);
    text.replace_range(start..end, &change.text);
    Ok(())
}

/// Where the line starts that is `lines` after the one that starts at `from`, or the end
/// of the text if it has fewer.
fn line_start(text: &str, from: usize, lines: u32) -> usize {
    let bytes = text.as_bytes();
    let mut start = from;
    for _ in 0..lines {
        let Some(length) = memchr2(b'\n', b'\r', &bytes[start..]) else { return text.len() };
        let end = start + length;
        start = end + if bytes[end..].starts_with(b"\r\n") { 2 } else { 1 };
    }
    start
}

/// The byte offset of `character` in the line that starts at `line_start`, clamped to the
/// end of the line as the protocol requires.
fn place_in_line(text: &str, line_start: usize, character: u32, encoding: Encoding) -> usize {
    let rest = &text[line_start..];
    let line = &rest[..memchr2(b'\n', b'\r', rest.as_bytes()).unwrap_or(rest.len())];
    line_start + byte_column(line, character, encoding) as usize
}

#[cfg(test)]
mod tests {
    use lsp_types::{Position, Range};

    use super::*;

    fn edit(start: (u32, u32), end: (u32, u32), text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(start.0, start.1), Position::new(end.0, end.1))),
            range_length: None,
            text: text.to_string(),
        }
    }

    #[test]
    fn incremental_edits_count_utf16_units() {
        let mut text = "a\u{1F600}b\nsecond\r\nthird".to_string();
        apply_change(&mut text, &edit((0, 3), (0, 4), "B"), Encoding::Utf16).unwrap();
        assert_eq!(text, "a\u{1F600}B\nsecond\r\nthird");
        apply_change(&mut text, &edit((2, 0), (2, 5), "3rd"), Encoding::Utf16).unwrap();
        assert_eq!(text, "a\u{1F600}B\nsecond\r\n3rd");
        apply_change(&mut text, &edit((1, 6), (2, 0), " "), Encoding::Utf16).unwrap();
        assert_eq!(text, "a\u{1F600}B\nsecond 3rd");
    }

    #[test]
    fn incremental_edits_count_utf8_bytes() {
        let mut text = "é=x".to_string();
        apply_change(&mut text, &edit((0, 2), (0, 3), "≠"), Encoding::Utf8).unwrap();
        assert_eq!(text, "é≠x");
    }

    #[test]
    fn positions_past_the_end_clamp() {
        let mut text = "ab\ncd".to_string();
        apply_change(&mut text, &edit((0, 99), (9, 0), "!"), Encoding::Utf16).unwrap();
        assert_eq!(text, "ab!");
        apply_change(&mut text, &edit((5, 0), (5, 0), "\nnew"), Encoding::Utf16).unwrap();
        assert_eq!(text, "ab!\nnew");
    }

    #[test]
    fn a_range_that_ends_before_it_starts_is_refused() {
        let mut text = "ab\ncd".to_string();
        assert!(apply_change(&mut text, &edit((1, 1), (0, 1), ""), Encoding::Utf16).is_err());
        assert!(apply_change(&mut text, &edit((1, 1), (1, 0), ""), Encoding::Utf16).is_err());
        assert_eq!(text, "ab\ncd");
    }

    #[test]
    fn full_sync_replaces_the_text() {
        let mut text = "old".to_string();
        let change = TextDocumentContentChangeEvent { range: None, range_length: None, text: "new".to_string() };
        apply_change(&mut text, &change, Encoding::Utf16).unwrap();
        assert_eq!(text, "new");
    }
}
