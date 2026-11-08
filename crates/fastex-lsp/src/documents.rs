//! Open editor buffers, kept in sync with full and incremental `didChange` events.

use anyhow::{Result, bail};
use lsp_types::{Position, PositionEncodingKind, TextDocumentContentChangeEvent};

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

pub fn apply_change(
    text: &mut String,
    change: &TextDocumentContentChangeEvent,
    encoding: Encoding,
) -> Result<()> {
    let Some(range) = change.range else {
        text.clone_from(&change.text);
        return Ok(());
    };
    let start = offset(text, range.start, encoding);
    let end = offset(text, range.end, encoding);
    if start > end {
        bail!(
            "change range ends before it starts: {}:{} to {}:{}",
            range.start.line,
            range.start.character,
            range.end.line,
            range.end.character
        );
    }
    text.replace_range(start..end, &change.text);
    Ok(())
}

/// The byte offset of `position`, clamped to the end of its line and of the text as
/// the protocol requires.
pub fn offset(text: &str, position: Position, encoding: Encoding) -> usize {
    let bytes = text.as_bytes();
    let mut line_start = 0;
    let mut line = 0;
    while line < position.line {
        let Some(next) = next_line_start(bytes, line_start) else {
            return text.len();
        };
        line_start = next;
        line += 1;
    }
    let line_end = bytes[line_start..]
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .map_or(text.len(), |i| line_start + i);
    let mut units = 0;
    for (index, ch) in text[line_start..line_end].char_indices() {
        if units >= position.character {
            return line_start + index;
        }
        units += match encoding {
            Encoding::Utf8 => ch.len_utf8() as u32,
            Encoding::Utf16 => ch.len_utf16() as u32,
        };
    }
    line_end
}

fn next_line_start(bytes: &[u8], from: usize) -> Option<usize> {
    let i = from
        + bytes[from..]
            .iter()
            .position(|&b| b == b'\n' || b == b'\r')?;
    if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
        Some(i + 2)
    } else {
        Some(i + 1)
    }
}

#[cfg(test)]
mod tests {
    use lsp_types::Range;

    use super::*;

    fn edit(start: (u32, u32), end: (u32, u32), text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: Some(Range::new(
                Position::new(start.0, start.1),
                Position::new(end.0, end.1),
            )),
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
    fn full_sync_replaces_the_text() {
        let mut text = "old".to_string();
        let change = TextDocumentContentChangeEvent {
            range: None,
            range_length: None,
            text: "new".to_string(),
        };
        apply_change(&mut text, &change, Encoding::Utf16).unwrap();
        assert_eq!(text, "new");
    }
}
