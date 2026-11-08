use crate::engine::{Engine, R};
use crate::hash::{H128, h2};
use std::collections::BTreeMap;
use std::rc::Rc;

const NOTDEF: &str = ".notdef";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlyphUnicode {
    Code(u32),
    Sequence(String),
    Undefined,
}

impl GlyphUnicode {
    fn hash64(&self) -> u64 {
        match self {
            GlyphUnicode::Code(c) => 1 << 40 | *c as u64,
            GlyphUnicode::Sequence(s) => s.bytes().fold(2 << 40, |h, b| h2(h, b as u64).0),
            GlyphUnicode::Undefined => 3 << 40,
        }
    }
}

#[derive(Clone, Default)]
pub struct GlyphUnicodeMap {
    map: Rc<BTreeMap<String, GlyphUnicode>>,
    hash: H128,
}

fn entry_term(glyph: &str, entry: &GlyphUnicode) -> H128 {
    let key = glyph.bytes().fold(0x676c_7970_6875_6e69, |h, b| h2(h, b as u64).0);
    h2(key, entry.hash64())
}

impl GlyphUnicodeMap {
    pub fn get(&self, glyph: &str) -> Option<&GlyphUnicode> {
        self.map.get(glyph)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &GlyphUnicode)> {
        self.map.iter()
    }

    pub fn hash(&self) -> H128 {
        self.hash
    }

    pub fn insert(&mut self, glyph: String, entry: GlyphUnicode) {
        self.hash ^= entry_term(&glyph, &entry);
        if let Some(old) = Rc::make_mut(&mut self.map).insert(glyph.clone(), entry) {
            self.hash ^= entry_term(&glyph, &old);
        }
    }
}

impl Engine {
    pub fn pdftex_warn(&mut self, message: &str) {
        self.print_ln();
        self.print_ln();
        let program = self.fs.kpse.as_ref().map_or("pdftex", |k| k.progname()).to_string();
        self.print_raw(&format!("pdfTeX warning: {program}: "));
        self.print_raw(message);
        self.print_ln();
    }

    pub fn glyph_to_unicode(&mut self) -> R<()> {
        let glyph = latin1(&self.scan_pdf_ext_string()?);
        let unistr = latin1(&self.scan_pdf_ext_string()?);
        let value = unistr.trim_start_matches(' ');
        let trimmed = value.trim_end_matches(' ');
        let has_space = trimmed.contains(' ');
        let valid = !trimmed.is_empty() && trimmed.chars().all(|c| c == ' ' || c.is_ascii_hexdigit());
        if !valid || glyph.is_empty() || glyph == NOTDEF {
            self.pdftex_warn(&format!("ToUnicode: invalid parameter(s): `{glyph}' => `{value}'"));
            return Ok(());
        }
        let entry = if has_space {
            GlyphUnicode::Sequence(value.chars().filter(|&c| c != ' ').collect())
        } else {
            let code = u64::from_str_radix(trimmed, 16).unwrap_or(u64::MAX);
            if code > 0x10FFFF {
                self.pdftex_warn(&format!("ToUnicode: value out of range [0,10FFFF]: {code:X}"));
                GlyphUnicode::Undefined
            } else {
                GlyphUnicode::Code(code as u32)
            }
        };
        self.glyph_unicode.insert(glyph, entry);
        Ok(())
    }
}

fn latin1(chars: &[u32]) -> String {
    chars.iter().filter_map(|&c| char::from_u32(c)).collect()
}
