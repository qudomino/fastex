//! Type 1 font programs (PFB and PFA): segment unpacking, eexec and charstring
//! decryption, and extraction of the encoding, Subrs and CharStrings.

use std::collections::HashMap;

use fastex_display::Outline;
use thiserror::Error;

use crate::charstring::{self, CharstringError};
use crate::standard_encoding::STANDARD_ENCODING;

#[derive(Debug, Error)]
pub enum Type1Error {
    #[error("PFB segment header is malformed at byte {0}")]
    BadSegment(usize),
    #[error("font program has no `eexec` section")]
    NoEexec,
    #[error("font program has no /CharStrings dictionary")]
    NoCharStrings,
    #[error("binary data for {what} runs past the end of the private dictionary")]
    TruncatedBinary { what: String },
}

const EEXEC_KEY: u16 = 55665;
const CHARSTRING_KEY: u16 = 4330;

pub fn decrypt(cipher: &[u8], key: u16, skip: usize) -> Vec<u8> {
    let mut r = key;
    let mut plain = Vec::with_capacity(cipher.len());
    for &c in cipher {
        plain.push(c ^ (r >> 8) as u8);
        r = (c as u16)
            .wrapping_add(r)
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    plain.drain(..skip.min(plain.len()));
    plain
}

pub fn encrypt(plain: &[u8], key: u16) -> Vec<u8> {
    let mut r = key;
    let mut cipher = Vec::with_capacity(plain.len());
    for &p in plain {
        let c = p ^ (r >> 8) as u8;
        cipher.push(c);
        r = (c as u16)
            .wrapping_add(r)
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    cipher
}

/// Splits a font file into its cleartext part and its eexec-encrypted bytes.
pub fn split_font_file(data: &[u8]) -> Result<(Vec<u8>, Vec<u8>), Type1Error> {
    if data.first() == Some(&0x80) {
        let mut clear = Vec::new();
        let mut binary = Vec::new();
        let mut pos = 0;
        while pos < data.len() {
            if data[pos] != 0x80 || pos + 2 > data.len() {
                return Err(Type1Error::BadSegment(pos));
            }
            let kind = data[pos + 1];
            if kind == 3 {
                break;
            }
            let header = data
                .get(pos + 2..pos + 6)
                .ok_or(Type1Error::BadSegment(pos))?;
            let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
            let body = data
                .get(pos + 6..pos + 6 + len)
                .ok_or(Type1Error::BadSegment(pos))?;
            match kind {
                1 if binary.is_empty() => clear.extend_from_slice(body),
                1 => {}
                2 => binary.extend_from_slice(body),
                _ => return Err(Type1Error::BadSegment(pos)),
            }
            pos += 6 + len;
        }
        return Ok((clear, binary));
    }
    let at = memchr::memmem::find(data, b"eexec").ok_or(Type1Error::NoEexec)?;
    let mut start = at + 5;
    while start < data.len() && data[start].is_ascii_whitespace() {
        start += 1;
    }
    let rest = &data[start..];
    let is_hex = rest.len() >= 4 && rest[..4].iter().all(u8::is_ascii_hexdigit);
    let binary = if is_hex {
        let digits: Vec<u8> = rest
            .iter()
            .filter(|b| !b.is_ascii_whitespace())
            .take_while(|b| b.is_ascii_hexdigit())
            .map(|&b| (b as char).to_digit(16).unwrap() as u8)
            .collect();
        digits
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| p[0] << 4 | p[1])
            .collect()
    } else {
        rest.to_vec()
    };
    Ok((data[..at + 5].to_vec(), binary))
}

#[derive(Clone, Debug, PartialEq)]
enum Token<'a> {
    Name(&'a [u8]),
    Word(&'a [u8]),
    Other,
}

struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn is_delimiter(b: u8) -> bool {
        matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
    }

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            while self.pos < self.data.len()
                && (self.data[self.pos].is_ascii_whitespace() || self.data[self.pos] == 0)
            {
                self.pos += 1;
            }
            let &b = self.data.get(self.pos)?;
            if b == b'%' {
                while self.pos < self.data.len() && !matches!(self.data[self.pos], b'\n' | b'\r') {
                    self.pos += 1;
                }
                continue;
            }
            if b == b'(' {
                let mut depth = 0usize;
                while self.pos < self.data.len() {
                    match self.data[self.pos] {
                        b'\\' => self.pos += 1,
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                self.pos += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    self.pos += 1;
                }
                return Some(Token::Other);
            }
            if b == b'/' {
                self.pos += 1;
                let start = self.pos;
                while self.pos < self.data.len()
                    && !self.data[self.pos].is_ascii_whitespace()
                    && !Self::is_delimiter(self.data[self.pos])
                {
                    self.pos += 1;
                }
                return Some(Token::Name(&self.data[start..self.pos]));
            }
            if Self::is_delimiter(b) {
                self.pos += 1;
                return Some(Token::Other);
            }
            let start = self.pos;
            while self.pos < self.data.len()
                && !self.data[self.pos].is_ascii_whitespace()
                && !Self::is_delimiter(self.data[self.pos])
            {
                self.pos += 1;
            }
            return Some(Token::Word(&self.data[start..self.pos]));
        }
    }

    fn int(&mut self) -> Option<i64> {
        match self.next()? {
            Token::Word(w) => std::str::from_utf8(w).ok()?.parse().ok(),
            _ => None,
        }
    }

    fn binary(&mut self, len: usize, what: impl Fn() -> String) -> Result<&'a [u8], Type1Error> {
        self.next();
        let start = self.pos + 1;
        let bytes = self
            .data
            .get(start..start + len)
            .ok_or_else(|| Type1Error::TruncatedBinary { what: what() })?;
        self.pos = start + len;
        Ok(bytes)
    }
}

#[derive(Clone, Debug)]
pub enum BuiltinEncoding {
    Standard,
    Custom(Vec<Option<String>>),
}

#[derive(Clone, Debug)]
pub struct Type1Font {
    pub font_name: String,
    pub font_matrix: [f64; 6],
    pub encoding: BuiltinEncoding,
    pub glyph_names: Vec<String>,
    pub(crate) charstrings: Vec<Vec<u8>>,
    pub(crate) subrs: Vec<Vec<u8>>,
    glyph_index: HashMap<String, u32>,
}

impl Type1Font {
    pub fn parse(data: &[u8]) -> Result<Type1Font, Type1Error> {
        let (clear, cipher) = split_font_file(data)?;
        let private = decrypt(&cipher, EEXEC_KEY, 4);
        let (font_name, font_matrix, encoding) = parse_cleartext(&clear);
        let mut lexer = Lexer {
            data: &private,
            pos: 0,
        };
        let mut len_iv: i64 = 4;
        let mut raw_subrs: Vec<(usize, &[u8])> = Vec::new();
        let mut raw_charstrings: Vec<(String, &[u8])> = Vec::new();
        let mut in_subrs = false;
        let mut in_charstrings = false;
        while let Some(token) = lexer.next() {
            match token {
                Token::Name(b"lenIV") if !in_charstrings => {
                    if let Some(v) = lexer.int() {
                        len_iv = v;
                    }
                }
                Token::Name(b"Subrs") if !in_charstrings => in_subrs = true,
                Token::Name(b"CharStrings") => {
                    in_subrs = false;
                    in_charstrings = true;
                    lexer.int();
                }
                Token::Word(b"dup") if in_subrs => {
                    let Some(index) = lexer.int() else { continue };
                    let Some(len) = lexer.int() else { continue };
                    let bytes = lexer.binary(len as usize, || format!("Subrs entry {index}"))?;
                    raw_subrs.push((index as usize, bytes));
                }
                Token::Name(name) if in_charstrings => {
                    let name = String::from_utf8_lossy(name).into_owned();
                    let Some(len) = lexer.int() else { continue };
                    let bytes =
                        lexer.binary(len as usize, || format!("CharStrings entry /{name}"))?;
                    raw_charstrings.push((name, bytes));
                }
                Token::Word(b"end") if in_charstrings && !raw_charstrings.is_empty() => break,
                _ => {}
            }
        }
        if raw_charstrings.is_empty() {
            return Err(Type1Error::NoCharStrings);
        }
        let decrypt_charstring = |bytes: &[u8]| -> Vec<u8> {
            if len_iv < 0 {
                bytes.to_vec()
            } else {
                decrypt(bytes, CHARSTRING_KEY, len_iv as usize)
            }
        };
        let subr_count = raw_subrs.iter().map(|(i, _)| i + 1).max().unwrap_or(0);
        let mut subrs = vec![Vec::new(); subr_count];
        for (index, bytes) in raw_subrs {
            subrs[index] = decrypt_charstring(bytes);
        }
        let mut glyph_names = Vec::with_capacity(raw_charstrings.len());
        let mut charstrings = Vec::with_capacity(raw_charstrings.len());
        let mut glyph_index = HashMap::with_capacity(raw_charstrings.len());
        for (name, bytes) in raw_charstrings {
            if glyph_index.contains_key(&name) {
                continue;
            }
            glyph_index.insert(name.clone(), glyph_names.len() as u32);
            glyph_names.push(name);
            charstrings.push(decrypt_charstring(bytes));
        }
        Ok(Type1Font {
            font_name,
            font_matrix,
            encoding,
            glyph_names,
            charstrings,
            subrs,
            glyph_index,
        })
    }

    pub fn glyph_count(&self) -> usize {
        self.charstrings.len()
    }

    pub fn glyph_by_name(&self, name: &str) -> Option<u32> {
        self.glyph_index.get(name).copied()
    }

    pub fn builtin_encoding(&self) -> Vec<Option<String>> {
        match &self.encoding {
            BuiltinEncoding::Standard => STANDARD_ENCODING
                .iter()
                .map(|n| n.map(str::to_string))
                .collect(),
            BuiltinEncoding::Custom(v) => v.clone(),
        }
    }

    pub fn charstring(&self, glyph: u32) -> Option<&[u8]> {
        self.charstrings.get(glyph as usize).map(Vec::as_slice)
    }

    pub fn outline(&self, glyph: u32) -> Result<Outline, CharstringError> {
        charstring::interpret(self, glyph)
    }
}

fn parse_cleartext(clear: &[u8]) -> (String, [f64; 6], BuiltinEncoding) {
    let mut lexer = Lexer {
        data: clear,
        pos: 0,
    };
    let mut font_name = String::new();
    let mut matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
    let mut encoding = BuiltinEncoding::Standard;
    while let Some(token) = lexer.next() {
        match token {
            Token::Name(b"FontName") => {
                if let Some(Token::Name(name)) = lexer.next() {
                    font_name = String::from_utf8_lossy(name).into_owned();
                }
            }
            Token::Name(b"FontMatrix") => {
                let mut values = Vec::new();
                while values.len() < 6 {
                    match lexer.next() {
                        Some(Token::Word(w)) => {
                            match std::str::from_utf8(w).ok().and_then(|s| s.parse().ok()) {
                                Some(v) => values.push(v),
                                None => break,
                            }
                        }
                        Some(Token::Other) => {}
                        _ => break,
                    }
                }
                if values.len() == 6 {
                    matrix.copy_from_slice(&values);
                }
            }
            Token::Name(b"Encoding") => match lexer.next() {
                Some(Token::Word(b"StandardEncoding")) => encoding = BuiltinEncoding::Standard,
                Some(Token::Word(_)) => {
                    let mut slots = vec![None; 256];
                    loop {
                        match lexer.next() {
                            Some(Token::Word(b"dup")) => {
                                let Some(code) = lexer.int() else { continue };
                                if let Some(Token::Name(name)) = lexer.next()
                                    && (0..256).contains(&code)
                                    && name != b".notdef"
                                {
                                    slots[code as usize] =
                                        Some(String::from_utf8_lossy(name).into_owned());
                                }
                            }
                            Some(Token::Word(b"def" | b"readonly")) | None => break,
                            _ => {}
                        }
                    }
                    encoding = BuiltinEncoding::Custom(slots);
                }
                _ => {}
            },
            Token::Word(b"eexec") => break,
            _ => {}
        }
    }
    (font_name, matrix, encoding)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eexec_round_trip() {
        let plain = b"abcd/Private 8 dict dup begin";
        let cipher = encrypt(plain, EEXEC_KEY);
        assert_eq!(decrypt(&cipher, EEXEC_KEY, 4), &plain[4..]);
    }

    fn synthetic_font() -> Vec<u8> {
        let charstring = |ops: &[u8]| {
            let mut v = vec![0u8; 4];
            v.extend_from_slice(ops);
            encrypt(&v, CHARSTRING_KEY)
        };
        let num = |v: i32| -> Vec<u8> {
            match v {
                -107..=107 => vec![(v + 139) as u8],
                108..=1131 => vec![((v - 108) / 256 + 247) as u8, ((v - 108) % 256) as u8],
                _ => unreachable!("test charstrings use small numbers"),
            }
        };
        let (hsbw, rmoveto, hlineto, closepath, endchar, ret) = (13, 21, 6, 9, 14, 11);
        let program = |parts: &[Vec<u8>]| charstring(&parts.concat());
        let square = program(&[
            num(0),
            num(500),
            vec![hsbw],
            num(100),
            num(100),
            vec![rmoveto],
            num(100),
            vec![hlineto, closepath, endchar],
        ]);
        let empty = program(&[num(0), num(500), vec![hsbw, endchar]]);
        let return_only = charstring(&[ret]);
        let mut private =
            b"\0\0\0\0dup /Private 8 dict dup begin /lenIV 4 def /Subrs 1 array\n".to_vec();
        private.extend_from_slice(format!("dup 0 {} RD ", return_only.len()).as_bytes());
        private.extend_from_slice(&return_only);
        private.extend_from_slice(b" NP\nND\n2 index /CharStrings 2 dict dup begin\n");
        private.extend_from_slice(format!("/.notdef {} RD ", empty.len()).as_bytes());
        private.extend_from_slice(&empty);
        private.extend_from_slice(format!(" ND\n/square {} -| ", square.len()).as_bytes());
        private.extend_from_slice(&square);
        private.extend_from_slice(b" |-\nend\nend\n");
        let mut font = b"%!PS-AdobeFont-1.0: Test\n/FontName /Test def\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\ndup 65 /square put\nreadonly def\ncurrentfile eexec\n".to_vec();
        font.extend_from_slice(&encrypt(&private, EEXEC_KEY));
        font
    }

    #[test]
    fn parses_synthetic_pfa_with_binary_section() {
        let font = Type1Font::parse(&synthetic_font()).unwrap();
        assert_eq!(font.font_name, "Test");
        assert_eq!(font.glyph_names, vec![".notdef", "square"]);
        assert_eq!(font.subrs.len(), 1);
        let BuiltinEncoding::Custom(enc) = &font.encoding else {
            panic!("expected custom encoding")
        };
        assert_eq!(enc[65].as_deref(), Some("square"));
        let outline = font.outline(1).unwrap();
        use fastex_display::PathCommand::*;
        assert_eq!(
            outline.commands,
            vec![MoveTo(100.0, 100.0), LineTo(200.0, 100.0), Close]
        );
    }
}
