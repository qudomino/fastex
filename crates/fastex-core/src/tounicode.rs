use crate::engine::{Engine, R};

const NOTDEF: &str = ".notdef";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlyphUnicode {
    Code(u32),
    Sequence(String),
    Undefined,
}

impl Engine {
    pub fn pdftex_warn(&mut self, message: &str) {
        self.print_ln();
        self.print_ln();
        self.print_raw("pdfTeX warning: pdftex: ");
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
