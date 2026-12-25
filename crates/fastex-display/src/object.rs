//! Reads PDF objects from the text of dictionaries that documents give to pdfTeX.

#[derive(Clone, Debug)]
pub enum Object {
    Number(f64),
    Bool(bool),
    Name(Vec<u8>),
    Array(Vec<Object>),
    Dict(Vec<(Vec<u8>, Object)>),
    /// The number of an object that is written elsewhere.
    Reference(i32),
    Other,
}

impl Object {
    /// The dictionary with these entries, which stand without `<<` and `>>`.
    pub fn dictionary(entries: &[u8]) -> Object {
        let mut parser = Parser::new(entries);
        let mut found = Vec::new();
        while let Some(object) = parser.object() {
            if let Object::Name(key) = object
                && let Some(value) = parser.object()
            {
                found.push((key, value));
            }
        }
        Object::Dict(found)
    }

    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        match self {
            Object::Dict(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn numbers(&self) -> Option<Vec<f32>> {
        match self {
            Object::Array(items) => items
                .iter()
                .map(|o| match o {
                    Object::Number(n) => Some(*n as f32),
                    _ => None,
                })
                .collect(),
            Object::Number(n) => Some(vec![*n as f32]),
            _ => None,
        }
    }

    /// The numbers of the objects that an array names.
    pub fn references(&self) -> Vec<i32> {
        let Object::Array(items) = self else { return Vec::new() };
        items.iter().filter_map(|o| if let Object::Reference(number) = o { Some(*number) } else { None }).collect()
    }

    pub fn number(&self) -> Option<f32> {
        match self {
            Object::Number(n) => Some(*n as f32),
            _ => None,
        }
    }
}

pub struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    pub fn new(data: &'a [u8]) -> Parser<'a> {
        Parser { data, pos: 0 }
    }

    /// What has not been read.
    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    fn skip_space(&mut self) {
        while let Some(&b) = self.data.get(self.pos) {
            if b == b'%' {
                while self.data.get(self.pos).is_some_and(|&b| b != b'\n' && b != b'\r') {
                    self.pos += 1;
                }
            } else if b.is_ascii_whitespace() || b == 0 {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn regular(b: u8) -> bool {
        !(b.is_ascii_whitespace() || b"()<>[]{}/%".contains(&b))
    }

    fn word(&mut self) -> &[u8] {
        let start = self.pos;
        while self.data.get(self.pos).is_some_and(|&b| Self::regular(b)) {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    /// The next object, or `None` at the end or inside an unfinished one.
    pub fn object(&mut self) -> Option<Object> {
        self.skip_space();
        let b = *self.data.get(self.pos)?;
        match b {
            b'/' => {
                self.pos += 1;
                Some(Object::Name(self.word().to_vec()))
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                let mut entries = Vec::new();
                loop {
                    self.skip_space();
                    if self.data[self.pos..].starts_with(b">>") {
                        self.pos += 2;
                        return Some(Object::Dict(entries));
                    }
                    match self.object()? {
                        Object::Name(key) => {
                            let value = self.object()?;
                            entries.push((key, value));
                        }
                        _ => continue,
                    }
                }
            }
            b'<' => {
                while self.data.get(self.pos).is_some_and(|&b| b != b'>') {
                    self.pos += 1;
                }
                self.pos += 1;
                Some(Object::Other)
            }
            b'(' => {
                let mut depth = 0usize;
                while let Some(&b) = self.data.get(self.pos) {
                    self.pos += 1;
                    match b {
                        b'\\' => self.pos += 1,
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                Some(Object::Other)
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    match self.data.get(self.pos) {
                        None => return Some(Object::Array(items)),
                        Some(b']') => {
                            self.pos += 1;
                            return Some(Object::Array(items));
                        }
                        _ => items.push(self.object()?),
                    }
                }
            }
            b']' | b'>' | b')' | b'{' | b'}' => {
                self.pos += 1;
                Some(Object::Other)
            }
            _ => {
                let word = self.word().to_vec();
                if word.is_empty() {
                    self.pos += 1;
                    return Some(Object::Other);
                }
                match &word[..] {
                    b"true" => Some(Object::Bool(true)),
                    b"false" => Some(Object::Bool(false)),
                    _ => match std::str::from_utf8(&word).ok().and_then(|s| s.parse::<f64>().ok()) {
                        Some(n) => {
                            let save = self.pos;
                            if self.reference_follows() {
                                return Some(Object::Reference(n as i32));
                            }
                            self.pos = save;
                            Some(Object::Number(n))
                        }
                        None => Some(Object::Other),
                    },
                }
            }
        }
    }

    fn reference_follows(&mut self) -> bool {
        self.skip_space();
        let generation = self.word();
        if generation.is_empty() || !generation.iter().all(u8::is_ascii_digit) {
            return false;
        }
        self.skip_space();
        self.word() == b"R"
    }
}
