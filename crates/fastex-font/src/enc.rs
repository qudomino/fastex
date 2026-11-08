//! PostScript encoding vectors (`.enc` files).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum EncError {
    #[error("encoding file has no `[` ... `]` array")]
    NoArray,
}

/// Parses an encoding file into exactly 256 slots; `.notdef` becomes `None`.
pub fn parse_encoding(text: &str) -> Result<Vec<Option<String>>, EncError> {
    let mut cleaned = String::with_capacity(text.len());
    for line in text.lines() {
        let content = match line.find('%') {
            Some(i) => &line[..i],
            None => line,
        };
        cleaned.push_str(content);
        cleaned.push('\n');
    }
    let open = cleaned.find('[').ok_or(EncError::NoArray)?;
    let close = cleaned[open..].find(']').ok_or(EncError::NoArray)? + open;
    let mut slots: Vec<Option<String>> = cleaned[open + 1..close]
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|t| !t.is_empty())
        .map(|name| (name != ".notdef").then(|| name.to_string()))
        .collect();
    slots.resize(256, None);
    Ok(slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_and_comments() {
        let text = "% comment /bogus\n/MyEnc [ /.notdef /A/B % trailing\n /C ] def\n";
        let enc = parse_encoding(text).unwrap();
        assert_eq!(enc.len(), 256);
        assert_eq!(enc[0], None);
        assert_eq!(enc[1].as_deref(), Some("A"));
        assert_eq!(enc[2].as_deref(), Some("B"));
        assert_eq!(enc[3].as_deref(), Some("C"));
        assert_eq!(enc[4], None);
    }
}
