//! Glyph names to Unicode text, following the Adobe Glyph List specification, with
//! lcdf-typetools' TeX extensions (`texglyphlist.txt`) taking precedence. Both lists
//! are read from TeX Live. Ligatures come out as their letters (`ffi`, not U+FB03)
//! and small capitals and old-style figures as the plain characters, so the text is
//! what a reader would type: fit for copying, searching and `/ToUnicode` maps.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use fastex_display::runs::GlyphText;
use fastex_display::{FaceId, GlyphId};

use crate::FontStore;
use crate::kpse::Format;

const LIST_FILES: [&str; 2] = ["texglyphlist.txt", "glyphlist.txt"];

#[derive(Debug, Default)]
pub struct GlyphList {
    names: HashMap<String, String>,
}

fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

fn parse_scalars(field: &str) -> Option<String> {
    field
        .split_whitespace()
        .map(|hex| u32::from_str_radix(hex, 16).ok().and_then(char::from_u32))
        .collect()
}

fn plain_form(c: char) -> Cow<'static, str> {
    Cow::Borrowed(match c {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{FB05}' => "ſt",
        '\u{FB06}' => "st",
        '\u{2206}' => "Δ",
        '\u{2126}' => "Ω",
        '\u{00B5}' => "μ",
        _ => return Cow::Owned(c.to_string()),
    })
}

fn plain_text(text: &str) -> String {
    text.chars().map(plain_form).collect()
}

fn hex_scalars(digits: &str, group: usize) -> Option<String> {
    if digits.is_empty() || digits.len() % group != 0 || !digits.is_ascii() {
        return None;
    }
    (0..digits.len())
        .step_by(group)
        .map(|i| {
            let value = u32::from_str_radix(&digits[i..i + group], 16).ok()?;
            char::from_u32(value)
        })
        .collect()
}

impl GlyphList {
    /// Adds the entries of a glyph list file (`name;XXXX[ XXXX...][,alternative...]`).
    /// Names already present keep their first mapping. Of several alternatives, the
    /// first that avoids the private use area wins.
    pub fn add(&mut self, text: &str) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((name, values)) = line.split_once(';') else {
                continue;
            };
            let alternatives: Vec<String> = values.split(',').filter_map(parse_scalars).collect();
            let chosen = alternatives
                .iter()
                .find(|a| !a.chars().any(is_private_use))
                .or(alternatives.first());
            if let Some(chosen) = chosen {
                self.names
                    .entry(name.to_string())
                    .or_insert_with(|| chosen.clone());
            }
        }
    }

    /// The lists TeX Live ships, loaded once per process.
    pub fn tex_live() -> &'static GlyphList {
        static LIST: OnceLock<GlyphList> = OnceLock::new();
        LIST.get_or_init(|| {
            let kpse = crate::kpse::pdftex();
            let mut list = GlyphList::default();
            for file in LIST_FILES {
                match kpse.find(file, Format::Map).map(std::fs::read_to_string) {
                    Some(Ok(text)) => list.add(&text),
                    Some(Err(error)) => {
                        eprintln!(
                            "fastex: cannot read {file} ({error}); glyphs it names have no text"
                        )
                    }
                    None => eprintln!(
                        "fastex: kpathsea cannot find {file} on the font map path; glyphs it names have no text"
                    ),
                }
            }
            list
        })
    }

    fn lookup(&self, name: &str) -> Option<&str> {
        self.names.get(name).map(String::as_str)
    }

    fn component(&self, name: &str) -> Option<String> {
        if name == "suppress" {
            return Some("\u{338}".to_string());
        }
        if let Some(text) = self.lookup(name)
            && !text.chars().any(is_private_use)
        {
            return Some(plain_text(text));
        }
        if let Some(digits) = name.strip_prefix("uni")
            && let Some(text) = hex_scalars(digits, 4)
        {
            return Some(plain_text(&text));
        }
        if let Some(digits) = name.strip_prefix('u')
            && (4..=6).contains(&digits.len())
            && let Some(text) = hex_scalars(digits, digits.len())
        {
            return Some(plain_text(&text));
        }
        for suffix in [
            "small", "oldstyle", "superior", "inferior", "display", "text", "bigg", "Bigg", "big",
            "Big", "wide", "wider", "widest",
        ] {
            if let Some(base) = name.strip_suffix(suffix)
                && !base.is_empty()
                && let Some(text) = self.component(base)
            {
                return Some(if suffix == "small" {
                    text.to_lowercase()
                } else {
                    text
                });
            }
        }
        self.lookup(name)
            .filter(|t| !t.chars().all(is_private_use))
            .map(plain_text)
    }

    /// The text a glyph name stands for; `None` for `.notdef` and unknown names.
    pub fn text(&self, name: &str) -> Option<String> {
        let base = match name.split_once('.') {
            Some(("", _)) => return None,
            Some((base, suffix)) => {
                if suffix == "sc" || suffix.starts_with("sc.") {
                    return self.text(base).map(|t| t.to_lowercase());
                }
                base
            }
            None => name,
        };
        if base.contains('_') {
            let parts: Vec<String> = base
                .split('_')
                .map(|part| self.component(part).unwrap_or_default())
                .collect();
            let joined = parts.concat();
            return (!joined.is_empty()).then_some(joined);
        }
        self.component(base)
    }
}

impl GlyphText for FontStore {
    fn glyph_text(&self, face: FaceId, glyph: GlyphId) -> Option<Cow<'static, str>> {
        let name = self
            .face_info(face)?
            .font
            .glyph_names
            .get(glyph.0 as usize)?;
        GlyphList::tex_live().text(name).map(Cow::Owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> GlyphList {
        let mut list = GlyphList::default();
        list.add("# TeX\nDelta;2206,0394\nFFsmall;F766 F766,0066 0066\nff;FB00\n");
        list.add(
            "A;0041\nAsmall;F761\nDelta;2206\na;0061\nf;0066\ni;0069\nfi;FB01\nffi;FB03\none;0031\noneoldstyle;F731\neacute;00E9\nOmega;2126\nquoteright;2019\n",
        );
        list
    }

    #[test]
    fn spells_out_ligatures() {
        let list = list();
        assert_eq!(list.text("fi").as_deref(), Some("fi"));
        assert_eq!(list.text("ffi").as_deref(), Some("ffi"));
        assert_eq!(list.text("ff").as_deref(), Some("ff"));
        assert_eq!(list.text("f_f_i").as_deref(), Some("ffi"));
        assert_eq!(list.text("FFsmall").as_deref(), Some("ff"));
    }

    #[test]
    fn plain_characters_for_variants() {
        let list = list();
        assert_eq!(list.text("Asmall").as_deref(), Some("a"));
        assert_eq!(list.text("oneoldstyle").as_deref(), Some("1"));
        assert_eq!(list.text("eacute.sc").as_deref(), Some("é"));
        assert_eq!(list.text("Delta").as_deref(), Some("Δ"));
        assert_eq!(list.text("Omega").as_deref(), Some("Ω"));
    }

    #[test]
    fn unicode_names() {
        let list = list();
        assert_eq!(list.text("uni00E9").as_deref(), Some("é"));
        assert_eq!(list.text("uni00660069").as_deref(), Some("fi"));
        assert_eq!(list.text("u1D49C").as_deref(), Some("\u{1D49C}"));
        assert_eq!(list.text("uniD800"), None);
        assert_eq!(list.text(".notdef"), None);
        assert_eq!(list.text("nosuchglyph"), None);
    }
}
