//! A reader for BibTeX databases: entries, their keys and fields, with their
//! byte offsets, tolerant of the half-typed entry being edited. The language
//! server uses it for citation keys. [`bibtex`] processes bibliographies, and
//! has a reader of its own that accepts exactly what BibTeX accepts.

pub mod bibtex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The entry type as written, such as `article`.
    pub kind: String,
    pub key: String,
    /// Byte offsets: the `@` to the closing delimiter, and the key.
    pub span: std::ops::Range<usize>,
    pub key_span: std::ops::Range<usize>,
    pub fields: Vec<Field>,
}

impl Entry {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.iter().find(|f| f.name.eq_ignore_ascii_case(name)).map(|f| f.value.as_str())
    }
}

struct Reader<'a> {
    text: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn skip_space(&mut self) {
        while self.i < self.text.len() && self.text[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.i).copied()
    }

    fn word(&mut self, stop: &[u8]) -> std::ops::Range<usize> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_whitespace() || stop.contains(&c) {
                break;
            }
            self.i += 1;
        }
        start..self.i
    }

    /// The content of a `{…}` or `"…"` value, braces inside it balanced.
    fn balanced(&mut self, open: u8) -> Option<std::ops::Range<usize>> {
        if self.peek() != Some(open) {
            return None;
        }
        self.i += 1;
        let start = self.i;
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            match c {
                b'\\' => self.i += 1,
                b'{' => depth += 1,
                b'}' if depth == 0 && open == b'{' => {
                    self.i += 1;
                    return Some(start..self.i - 1);
                }
                b'}' => depth = depth.saturating_sub(1),
                b'"' if depth == 0 && open == b'"' => {
                    self.i += 1;
                    return Some(start..self.i - 1);
                }
                _ => {}
            }
            self.i += 1;
        }
        None
    }

    fn value(&mut self, end: u8) -> String {
        let mut value = String::new();
        loop {
            self.skip_space();
            let piece = match self.peek() {
                Some(b'{') => self.balanced(b'{'),
                Some(b'"') => self.balanced(b'"'),
                Some(_) => {
                    let w = self.word(&[b',', b'#', end]);
                    (!w.is_empty()).then_some(w)
                }
                None => None,
            };
            let Some(piece) = piece else { break };
            value.push_str(&String::from_utf8_lossy(&self.text[piece]));
            self.skip_space();
            if self.peek() == Some(b'#') {
                self.i += 1;
                continue;
            }
            break;
        }
        value.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

pub fn entries(text: &str) -> Vec<Entry> {
    let mut r = Reader { text: text.as_bytes(), i: 0 };
    let mut out = Vec::new();
    while let Some(at) = text[r.i..].find('@').map(|k| r.i + k) {
        r.i = at + 1;
        r.skip_space();
        let kind = r.word(b"{(");
        let kind = text[kind].to_string();
        r.skip_space();
        let end = match r.peek() {
            Some(b'{') => b'}',
            Some(b'(') => b')',
            _ => continue,
        };
        r.i += 1;
        let lower = kind.to_ascii_lowercase();
        if lower == "comment" || lower == "preamble" || lower == "string" {
            continue;
        }
        r.skip_space();
        let key_span = r.word(&[b',', end]);
        let key = text[key_span.clone()].to_string();
        let mut fields = Vec::new();
        loop {
            r.skip_space();
            match r.peek() {
                Some(b',') => r.i += 1,
                Some(c) if c == end => {
                    r.i += 1;
                    break;
                }
                Some(b'@') | None => break,
                _ => {}
            }
            r.skip_space();
            if matches!(r.peek(), Some(c) if c == end) {
                continue;
            }
            let name = r.word(&[b'=', b',', end]);
            if name.is_empty() {
                r.i += 1;
                continue;
            }
            let name = text[name].to_ascii_lowercase();
            r.skip_space();
            if r.peek() != Some(b'=') {
                continue;
            }
            r.i += 1;
            let value = r.value(end);
            fields.push(Field { name, value });
        }
        if !key.is_empty() {
            out.push(Entry { kind, key, span: at..r.i, key_span, fields });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_keys_fields_and_spans() {
        let text = "% a comment\n@Article{knuth84,\n  author = {Donald E. Knuth},\n  title = \"Literate {Programming}\",\n  year = 1984\n}\n@string{x = {y}}\n@book(lamport, title={\\LaTeX}, )\n@misc{half, title = {unfinished";
        let e = entries(text);
        let keys: Vec<&str> = e.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["knuth84", "lamport", "half"]);
        assert_eq!(e[0].field("title"), Some("Literate {Programming}"));
        assert_eq!(e[0].field("year"), Some("1984"));
        assert_eq!(&text[e[0].key_span.clone()], "knuth84");
        assert_eq!(e[1].field("title"), Some("\\LaTeX"));
        assert_eq!(e[0].kind, "Article");
    }
}
