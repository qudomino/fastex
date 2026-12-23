//! A reader for BibTeX databases: entries, their keys and fields, with their
//! byte offsets, tolerant of the half-typed entry being edited. The language
//! server uses it for citation keys. [`bibtex`] processes bibliographies, and
//! has a reader of its own that accepts exactly what BibTeX accepts.

pub mod bibtex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// In lower case.
    pub name: String,
    pub value: String,
    pub name_span: std::ops::Range<usize>,
    /// The parts of the value outside braces and quotation marks: numbers and
    /// the names `@string` defines.
    pub words: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The entry type as written, such as `article`.
    pub kind: String,
    /// Empty in what [`items`] finds besides entries.
    pub key: String,
    /// Byte offsets: the `@` to the closing delimiter, and the key.
    pub span: std::ops::Range<usize>,
    pub key_span: std::ops::Range<usize>,
    pub fields: Vec<Field>,
    /// The closing delimiter was found.
    pub closed: bool,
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

struct Unterminated;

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
                b'}' if depth == 0 => return None,
                b'}' => depth -= 1,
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

    /// Reads a value and the words in it that are neither braced nor quoted.
    fn value(&mut self, end: u8) -> Result<(String, Vec<String>), Unterminated> {
        let mut value = String::new();
        let mut words = Vec::new();
        loop {
            self.skip_space();
            let piece = match self.peek() {
                Some(open @ (b'{' | b'"')) => self.balanced(open).ok_or(Unterminated)?,
                Some(_) => {
                    let word = self.word(&[b',', b'#', end]);
                    if word.is_empty() {
                        break;
                    }
                    words.push(String::from_utf8_lossy(&self.text[word.clone()]).into_owned());
                    word
                }
                None => break,
            };
            value.push_str(&String::from_utf8_lossy(&self.text[piece]));
            self.skip_space();
            if self.peek() == Some(b'#') {
                self.i += 1;
                continue;
            }
            break;
        }
        Ok((value.split_whitespace().collect::<Vec<_>>().join(" "), words))
    }

    /// Moves past the `end` that closes a command, braces before it balanced.
    fn close_command(&mut self, end: u8) -> Result<(), Unterminated> {
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                _ if c == end && depth == 0 => return Ok(()),
                b'\\' => self.i += 1,
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        Err(Unterminated)
    }

    /// Moves to the next line that starts an entry or a command, or to the end.
    fn skip_to_next_item(&mut self, from: usize) {
        self.i = from;
        while let Some(k) = self.text[self.i..].iter().position(|&c| c == b'\n') {
            self.i += k + 1;
            let line = self.i;
            self.skip_space();
            let at = self.i;
            if self.peek() == Some(b'@') {
                self.i += 1;
                let kind = self.word(b"{(");
                self.skip_space();
                if !kind.is_empty() && matches!(self.peek(), Some(b'{' | b'(')) {
                    self.i = at;
                    return;
                }
            }
            self.i = line;
        }
        self.i = self.text.len();
    }
}

/// The entries of a database.
pub fn entries(text: &str) -> Vec<Entry> {
    items(text).into_iter().filter(|e| !e.key.is_empty()).collect()
}

/// The entries of a database, those without a key too, and its `@string` and
/// `@preamble` commands. One that is never closed ends where the next begins at the
/// start of a line.
pub fn items(text: &str) -> Vec<Entry> {
    let mut r = Reader { text: text.as_bytes(), i: 0 };
    let mut out = Vec::new();
    while let Some(at) = text.get(r.i..).and_then(|rest| rest.find('@')).map(|k| r.i + k) {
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
        let start = r.i;
        let mut entry = Entry {
            kind,
            key: String::new(),
            span: at..start,
            key_span: start..start,
            fields: Vec::new(),
            closed: true,
        };
        let read = match entry.kind.to_ascii_lowercase().as_str() {
            "comment" => continue,
            "string" | "preamble" => r.close_command(end),
            _ => read_entry(&mut r, text, end, &mut entry),
        };
        if read.is_err() {
            entry.closed = false;
            if r.peek() != Some(b'@') {
                r.skip_to_next_item(start);
            }
        }
        entry.span.end = at + text[at..r.i.min(text.len())].trim_end().len();
        out.push(entry);
    }
    out
}

/// Reads the key and the fields up to the closing delimiter, or up to an `@` in place
/// of a key or a field, where another entry begins.
fn read_entry(r: &mut Reader, text: &str, end: u8, entry: &mut Entry) -> Result<(), Unterminated> {
    r.skip_space();
    if r.peek() == Some(b'@') {
        return Err(Unterminated);
    }
    entry.key_span = r.word(&[b',', end]);
    entry.key = text[entry.key_span.clone()].to_string();
    loop {
        r.skip_space();
        match r.peek() {
            Some(b',') => r.i += 1,
            Some(c) if c == end => {
                r.i += 1;
                return Ok(());
            }
            Some(b'@') | None => return Err(Unterminated),
            _ => {}
        }
        r.skip_space();
        if matches!(r.peek(), Some(c) if c == end) {
            continue;
        }
        let name_span = r.word(&[b'=', b',', end]);
        if name_span.is_empty() {
            r.i += 1;
            continue;
        }
        let name = text[name_span.clone()].to_ascii_lowercase();
        r.skip_space();
        if r.peek() != Some(b'=') {
            continue;
        }
        r.i += 1;
        let (value, words) = r.value(end)?;
        entry.fields.push(Field { name, value, name_span, words });
    }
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
        assert_eq!(e.iter().map(|e| e.closed).collect::<Vec<_>>(), [true, true, false]);
        assert_eq!(&text[e[0].fields[1].name_span.clone()], "title");
        assert_eq!((&e[0].fields[2].words[..], e[0].fields[1].words.len()), (&["1984".to_string()][..], 0));
    }

    #[test]
    fn an_unterminated_entry_ends_where_the_next_begins() {
        let next = "\n\n@article{next, title = {N}}\n@book{last, title = {L}}\n";
        for (half, keys) in [
            ("@book{half, title = {{open", &["half", "next", "last"][..]),
            ("@book{half, title = \"open,\n  year = 1990\n}", &["half", "next", "last"]),
            ("@book{half, title = {closed}", &["half", "next", "last"]),
            ("@book{half, title = {{mail a@b.c},\n", &["half", "next", "last"]),
            ("@book{half", &["half", "next", "last"]),
            ("@book{", &["", "next", "last"]),
            ("@string{x = {open", &["", "next", "last"]),
            ("@", &["next", "last"]),
        ] {
            let text = format!("{half}{next}");
            let found = items(&text);
            assert_eq!(found.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), keys, "{half}");
            if keys.len() == 3 {
                assert!(!found[0].closed, "{half}");
                assert_eq!(&text[found[0].span.clone()], half.trim_end());
            }
            assert!(found.iter().rev().take(2).all(|e| e.closed), "{half}");
        }
    }

    #[test]
    fn an_at_sign_in_a_value_starts_no_entry() {
        let text = "@book{a, title = {{x},\n note = {\n @handle {b}},\n}\n@book{b, title = {B}}";
        let keys: Vec<String> = entries(text).into_iter().map(|e| e.key).collect();
        assert_eq!(keys, ["a", "b"]);
    }
}
