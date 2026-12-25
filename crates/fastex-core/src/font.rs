use crate::arith::UNITY;
use crate::cmd::Cmd;
use crate::codes;
use crate::cs::{CsName, Frozen};
use crate::engine::{Engine, R};
use crate::hash::{H128, h2};
use crate::segments::Uses;
use crate::state::{FontDefaults, FontExpansionField, LEVEL_ONE, Loc, Meaning};
use crate::tfm::{self, Fault, Metrics, Request};
use crate::token::CsId;
use std::rc::Rc;

pub use crate::state::NULL_FONT_PARAMS;
pub use crate::tfm::{CharInfo, CharTag, ExtRecipe, LigKern, NON_CHAR};

pub const FONT_MEM_SIZE: usize = 8_000_000;
pub const FONT_MAX: usize = 9000;
pub const MAX_FONT_NAME: usize = 255;

#[derive(Clone)]
pub struct Font {
    pub name: String,
    pub area: String,
    pub size: i32,
    pub dsize: i32,
    pub check: [u8; 4],
    pub bc: u32,
    pub ec: u32,
    pub chars: Vec<CharInfo>,
    pub lig_kern: Vec<LigKern>,
    pub kerns: Vec<i32>,
    pub exten: Vec<ExtRecipe>,
    pub bchar_label: Option<usize>,
    pub bchar: u32,
    pub false_bchar: u32,
    pub mem_words: usize,
    pub loaded_params: usize,
    pub width_count: usize,
    pub italic_count: usize,
    pub param_font: usize,
    pub char_info_of: usize,
    pub letterspace: Option<Letterspace>,
}

/// What `\letterspacefont` derived a font from: pdfTeX draws each of its characters
/// with `base`'s glyph, moved right by `shift`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Letterspace {
    pub base: usize,
    pub shift: i32,
}

impl Font {
    pub fn null_font() -> Font {
        Font {
            name: "nullfont".into(),
            area: String::new(),
            size: 0,
            dsize: 0,
            check: [0; 4],
            bc: 1,
            ec: 0,
            chars: Vec::new(),
            lig_kern: Vec::new(),
            kerns: Vec::new(),
            exten: Vec::new(),
            bchar_label: None,
            bchar: NON_CHAR,
            false_bchar: NON_CHAR,
            mem_words: NULL_FONT_PARAMS,
            loaded_params: NULL_FONT_PARAMS,
            width_count: 0,
            italic_count: 0,
            param_font: 0,
            char_info_of: 0,
            letterspace: None,
        }
    }

    fn from_metrics(name: String, area: String, m: Metrics, f: usize) -> Font {
        Font {
            name,
            area,
            size: m.size,
            dsize: m.dsize,
            check: m.check,
            bc: m.bc,
            ec: m.ec,
            chars: m.chars,
            lig_kern: m.lig_kern,
            kerns: m.kerns,
            exten: m.exten,
            bchar_label: m.bchar_label,
            bchar: m.bchar,
            false_bchar: m.false_bchar,
            mem_words: m.words,
            loaded_params: m.params.len() - 1,
            width_count: m.width_count,
            italic_count: m.italic_count,
            param_font: f,
            char_info_of: f,
            letterspace: None,
        }
    }

    pub fn in_range(&self, c: u32) -> Option<&CharInfo> {
        if c < self.bc || c > self.ec {
            return None;
        }
        self.chars.get((c - self.bc) as usize)
    }

    pub fn char_info(&self, c: u32) -> Option<&CharInfo> {
        self.in_range(c).filter(|i| i.exists)
    }

    pub fn char_exists(&self, c: u32) -> bool {
        self.char_info(c).is_some()
    }

    pub fn char_metric(&self, c: u32, code: u32) -> i32 {
        match self.in_range(c) {
            None => 0,
            Some(i) => match code {
                codes::FONT_CHAR_WD_CODE => i.width,
                codes::FONT_CHAR_HT_CODE => i.height,
                codes::FONT_CHAR_DP_CODE => i.depth,
                _ => i.italic,
            },
        }
    }

    pub fn char_kern(&self, step: &LigKern) -> i32 {
        self.kerns[step.kern_index()]
    }
}

struct FileName {
    area: String,
    name: String,
}

fn quote_if_spaced(s: &str) -> String {
    if s.contains(' ') { format!("\"{s}\"") } else { s.to_string() }
}

fn split_file_name(s: &str) -> FileName {
    let chars: Vec<char> = s.chars().collect();
    let area_end = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
    let rest = &chars[area_end..];
    let name_end = rest.iter().rposition(|&c| c == '.').unwrap_or(rest.len());
    FileName {
        area: quote_if_spaced(&chars[..area_end].iter().collect::<String>()),
        name: quote_if_spaced(&rest[..name_end].iter().collect::<String>()),
    }
}

fn unquoted(s: &str) -> String {
    s.chars().filter(|&c| c != '"').collect()
}

/// A font as it is when it has been loaded.
pub(crate) struct LoadedFont {
    defaults: FontDefaults,
    content: H128,
    pub font: Font,
}

fn content_hash(data: &[u8], name: &str, area: &str, size: i32) -> H128 {
    let mut h = h2(size as u32 as u64, data.len() as u64);
    for chunk in data.chunks(8) {
        let mut w = [0u8; 8];
        w[..chunk.len()].copy_from_slice(chunk);
        h = h2(h.0 ^ u64::from_le_bytes(w), h.1);
    }
    for c in area.chars().chain(std::iter::once('/')).chain(name.chars()) {
        h = h2(h.0 ^ c as u64, h.1.rotate_left(5));
    }
    h
}

impl Engine {
    pub fn font_dimen(&self, f: usize, n: usize) -> i32 {
        self.st.eqtb.font_param(self.fonts[f].param_font, n)
    }

    pub fn font_param_count(&self, f: usize) -> usize {
        self.st.eqtb.font_param_count(self.fonts[f].param_font) as usize
    }

    pub fn set_font_dimen(&mut self, f: usize, n: usize, v: i32) {
        self.st.write(Loc::FontDimen(f as u16, n as u32), v, LEVEL_ONE);
    }

    pub fn hyphen_char(&self, f: usize) -> i32 {
        self.st.eqtb.hyphen_char(f)
    }

    pub fn skew_char(&self, f: usize) -> i32 {
        self.st.eqtb.skew_char(f)
    }

    pub fn set_hyphen_char(&mut self, f: usize, v: i32) {
        if v != self.hyphen_char(f) {
            self.list_stretched_fonts_before_change(f);
        }
        self.st.write(Loc::HyphenChar(f as u16), v, LEVEL_ONE);
    }

    pub fn set_skew_char(&mut self, f: usize, v: i32) {
        if v != self.skew_char(f) {
            self.list_stretched_fonts_before_change(f);
        }
        self.st.write(Loc::SkewChar(f as u16), v, LEVEL_ONE);
    }

    pub fn font_id_text(&self, f: usize) -> Rc<str> {
        self.st.eqtb.font_id_text(f)
    }

    pub fn font_id_text_of_cs(&self, cs: CsId) -> Option<Rc<str>> {
        match self.cs.name(cs) {
            CsName::FontId(f, _) if (*f as usize) < self.st.font_count() => Some(self.font_id_text(*f as usize)),
            CsName::Frozen(Frozen::NullFont, _) => Some(self.font_id_text(0)),
            _ => None,
        }
    }

    pub fn sync_fonts_with_state(&mut self) {
        self.fonts.truncate(self.st.font_count());
    }

    pub(crate) fn add_loaded_font(&mut self, f: usize, font: Font) {
        debug_assert_eq!(f, self.fonts.loaded().len());
        self.st.fonts_made.add(f, self.font_memory_used());
        self.fonts.load(font);
    }

    pub(crate) fn load_font(&mut self, loaded: &LoadedFont) {
        let f = self.st.load_font(loaded.defaults.clone(), loaded.content);
        self.add_loaded_font(f, loaded.font.clone());
    }

    pub fn new_font(&mut self, global: bool) -> R<()> {
        if self.trial.is_some() {
            self.segments.uses(Uses::OUTSIDE);
        }
        if self.job_name.is_none() {
            self.segments.uses(Uses::OUTSIDE);
            self.open_log_file();
        }
        let (u, t) = self.begin_font_definition(global)?;
        let FileName { area, name } = split_file_name(&self.scan_file_name()?);
        self.name_in_progress = true;
        let s: i32 = if self.scan_keyword("at")? {
            self.scan_normal_dimen()?;
            let mut s = self.cur_val;
            if s <= 0 || s >= 0o1000000000 {
                self.print_err("Improper `at' size (");
                self.print_scaled(s);
                self.print_raw("pt), replaced by 10pt");
                self.help(&[
                    "I can only handle fonts at positive sizes that are",
                    "less than 2048pt, so I've changed what you said to 10pt.",
                ]);
                self.error()?;
                s = 10 * UNITY;
            }
            s
        } else if self.scan_keyword("scaled")? {
            self.scan_int()?;
            let mut s = -self.cur_val;
            if self.cur_val <= 0 || self.cur_val > 32768 {
                self.print_err("Illegal magnification has been changed to 1000");
                self.help(&["The magnification ratio must be between 1 and 32768."]);
                let v = self.cur_val;
                self.int_error(v)?;
                s = -1000;
            }
            s
        } else {
            -1000
        };
        self.name_in_progress = false;
        let f = match self.already_loaded(&name, &area, s) {
            Some(f) => f,
            None if self.trial.is_some() => self.st.eqtb.cur_font() as usize,
            None => self.read_font_info(u, &name, &area, s)?,
        };
        self.finish_font_definition(u, t, f, global);
        Ok(())
    }

    pub(crate) fn begin_font_definition(&mut self, global: bool) -> R<(CsId, String)> {
        self.get_r_token_for_font()?;
        let u = self.cur_cs.unwrap();
        let t = match self.cs.name(u).clone() {
            CsName::Multi(s) if s.is_empty() => "FONT".to_string(),
            CsName::Multi(s) => s.to_string(),
            CsName::Single(c) => char::from_u32(c).map(String::from).unwrap_or_default(),
            CsName::Active(c) => format!("FONT{}", char::from_u32(c).unwrap_or('?')),
            CsName::Frozen(_, s) => s.to_string(),
            CsName::FontId(_, s) => s.to_string(),
        };
        self.define(Loc::Meaning(u), Meaning::Simple(Cmd::SET_FONT, 0), global);
        self.scan_optional_equals()?;
        Ok((u, t))
    }

    pub(crate) fn finish_font_definition(&mut self, u: CsId, t: String, f: usize, global: bool) {
        self.define(Loc::Meaning(u), Meaning::Simple(Cmd::SET_FONT, f as u32), global);
        self.name_font(f, t);
    }

    pub(crate) fn name_font(&mut self, f: usize, text: String) {
        let id = self.font_id_from(f, &text);
        self.st.write(Loc::Meaning(id), Meaning::Simple(Cmd::SET_FONT, f as u32), LEVEL_ONE);
        self.st.write(Loc::FontIdText(f as u16), Rc::<str>::from(text), LEVEL_ONE);
    }

    /// The control sequence that `\the\font` gives for the font.
    pub(crate) fn font_id_cs(&mut self, f: usize) -> CsId {
        let text = self.font_id_text(f);
        self.font_id_from(f, &text)
    }

    fn font_id_from(&mut self, f: usize, text: &str) -> CsId {
        if f == 0 { self.frozen(Frozen::NullFont) } else { self.cs.font_id(f as u32, text) }
    }

    fn already_loaded(&mut self, name: &str, area: &str, s: i32) -> Option<usize> {
        for f in 1..self.fonts.loaded().len() {
            let (size, dsize) = (self.fonts[f].size, self.fonts[f].dsize);
            if self.fonts[f].name != name || self.fonts[f].area != area {
                continue;
            }
            if self.font_expansion(f, FontExpansionField::Step) != 0 {
                continue;
            }
            if s > 0 {
                if s == size {
                    return Some(f);
                }
            } else {
                self.ar.error = false;
                if size == self.ar.xn_over_d(dsize, -s, 1000) && !self.ar.error {
                    return Some(f);
                }
            }
        }
        None
    }

    fn get_r_token_for_font(&mut self) -> R<()> {
        loop {
            self.get_token()?;
            if self.cur_tok != crate::scan::SPACE_TOKEN {
                break;
            }
        }
        let protection = self.frozen(Frozen::Protection);
        if self.cur_cs.is_none_or(|cs| cs != protection && self.cs.is_frozen(cs)) {
            self.print_err("Missing control sequence inserted");
            self.help(&[
                "Please don't say `\\def cs{...}', say `\\def\\cs{...}'.",
                "I've inserted an inaccessible control sequence so that your",
                "definition will be completed without mixing me up too badly.",
                "You can recover graciously from this error, if you're",
                "careful; see exercise 27.2 in The TeXbook.",
            ]);
            if self.cur_cs.is_none() {
                self.back_input()?;
            }
            self.cur_tok = crate::token::Token::cs(protection);
            self.ins_error()?;
            return self.get_r_token_for_font();
        }
        self.note_name_site();
        Ok(())
    }

    pub fn print_file_name(&mut self, name: &str, area: &str) {
        let quote = name.contains(' ') || area.contains(' ');
        if quote {
            self.print_char(b'"' as u32);
        }
        for c in area.chars().chain(name.chars()).filter(|&c| c != '"') {
            self.print(c as u32);
        }
        if quote {
            self.print_char(b'"' as u32);
        }
    }

    fn start_font_error_message(&mut self, u: CsId, name: &str, area: &str, s: i32) {
        self.print_err("Font ");
        self.sprint_cs(u);
        self.print_char(b'=' as u32);
        self.print_file_name(name, area);
        if s >= 0 {
            self.print_raw(" at ");
            self.print_scaled(s);
            self.print_raw("pt");
        } else if s != -1000 {
            self.print_raw(" scaled ");
            self.print_int(-s);
        }
    }

    pub fn read_font_info(&mut self, u: CsId, name: &str, area: &str, s: i32) -> R<usize> {
        let name_too_long = name.chars().count() > MAX_FONT_NAME || area.chars().count() > MAX_FONT_NAME;
        let data = if name_too_long { None } else { self.open_tfm(&unquoted(&format!("{area}{name}"))) };
        let Some(data) = data else {
            self.start_font_error_message(u, name, area, s);
            self.print_raw(if name_too_long {
                " not loadable: Metric (TFM) file name too long"
            } else {
                " not loadable: Metric (TFM) file not found"
            });
            return self.font_not_loadable();
        };
        let room = if self.st.fonts_made.len() == FONT_MAX {
            i64::MIN
        } else {
            FONT_MEM_SIZE as i64 - self.font_memory_used() as i64
        };
        let loaded = tfm::load(&data, &Request { at: s, room }, &mut self.ar);
        if loaded.result.as_ref().err() == Some(&Fault::NoRoom) {
            self.start_font_error_message(u, name, area, s);
            self.print_raw(" not loaded: Not enough room left");
            self.help(&[
                "I'm afraid I won't be able to make use of this font,",
                "because my memory for character-size data is too small.",
                "If you're really stuck, ask a wizard to enlarge me.",
                "Or maybe try `I\\font<same font id>=<name of loaded font>'.",
            ]);
            self.error()?;
            return Ok(0);
        }
        if loaded.scaled_overflow {
            self.start_font_error_message(u, name, area, s);
            self.print_raw(" scaled to 2048pt or higher");
            self.help(&["I will ignore the scaling factor."]);
            self.error()?;
        }
        let Ok(m) = loaded.result else {
            self.start_font_error_message(u, name, area, s);
            self.print_raw(" not loadable: Bad metric (TFM) file");
            return self.font_not_loadable();
        };
        let content = content_hash(&data, name, area, m.size);
        let defaults = FontDefaults {
            params: m.params.clone().into(),
            hyphen_char: self.int_par(codes::DEFAULT_HYPHEN_CHAR_CODE),
            skew_char: self.int_par(codes::DEFAULT_SKEW_CHAR_CODE),
            id_text: "".into(),
        };
        let f = self.fonts.loaded().len();
        let font = Font::from_metrics(name.to_string(), area.to_string(), m, f);
        let loaded = Rc::new(LoadedFont { defaults, content, font });
        self.note_font_loaded(&loaded);
        self.load_font(&loaded);
        self.list_stretched_fonts_like(f);
        Ok(f)
    }

    fn open_tfm(&self, name: &str) -> Option<Rc<[u8]>> {
        let found = self.fs.find_tfm(name)?;
        self.fs.read(&found).map(|text| text.bytes())
    }

    fn font_not_loadable(&mut self) -> R<usize> {
        self.help(&[
            "I wasn't able to read the size data for this font,",
            "so I will ignore the font specification.",
            "[Wizards can fix TFM files using TFtoPL/PLtoTF.]",
            "You might try inserting a different font spec;",
            "e.g., type `I\\font<same font id>=<substitute font name>'.",
        ]);
        self.error()?;
        Ok(0)
    }

    pub fn find_font_dimen(&mut self) -> R<Option<(usize, usize)>> {
        self.scan_int()?;
        let n = self.cur_val;
        self.scan_font_ident()?;
        let f = self.cur_val as usize;
        let mut slot = None;
        if n > 0 {
            let n = n as usize;
            let count = self.font_param_count(f);
            if n <= count {
                slot = Some((f, n));
            } else if self.is_font_made_last(f) {
                if self.font_memory_used() + (n - count) > FONT_MEM_SIZE {
                    return Err(self.overflow("font memory", FONT_MEM_SIZE));
                }
                self.st.write(Loc::FontParams(f as u16), n as i32, LEVEL_ONE);
                slot = Some((f, n));
            }
        }
        if slot.is_none() {
            self.print_err("Font ");
            let id = self.font_id_text(f);
            self.print_esc(&id);
            self.print_raw(" has only ");
            self.print_int(self.font_param_count(f) as i32);
            self.print_raw(" fontdimen parameters");
            self.help(&[
                "To increase the number of font parameters, you must",
                "use \\fontdimen immediately after the \\font is loaded.",
            ]);
            self.error()?;
        }
        Ok(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_split_like_web2c_end_name() {
        let n = split_file_name("fonts/cmr10.tfm");
        assert_eq!((n.area.as_str(), n.name.as_str()), ("fonts/", "cmr10"));
        let n = split_file_name("a.b/c");
        assert_eq!((n.area.as_str(), n.name.as_str()), ("a.b/", "c"));
        let n = split_file_name("my font");
        assert_eq!(n.name, "\"my font\"");
    }

    #[test]
    fn engine_restore_unloads_fonts_and_their_cells() {
        let mut fs = crate::input::FileSystem::without_search_paths("/nonexistent");
        fs.add_overlay("tiny.tfm".into(), tfm::tests::minimal(2).into());
        let mut e = Engine::new(fs);
        let u = e.cs.multi("tiny");
        let before = e.st.checkpoint();
        let h0 = e.st.hash();
        assert_eq!(e.read_font_info(u, "tiny", "", -1000), Ok(1));
        let loaded = e.st.hash();
        e.set_font_dimen(1, 2, 5);
        e.set_hyphen_char(1, 0);
        assert_eq!(e.read_font_info(u, "tiny", "", 2 * UNITY), Ok(2));
        assert_eq!(e.fonts[2].size, 2 * UNITY);
        e.st.restore(&before);
        e.sync_fonts_with_state();
        assert_eq!(e.fonts.loaded().len(), 1);
        assert_eq!(e.st.hash(), h0);
        assert_eq!(e.read_font_info(u, "tiny", "", -1000), Ok(1));
        assert_eq!(e.st.hash(), loaded);
        assert_eq!(e.font_dimen(1, 2), 10 * UNITY);
        assert_eq!(e.font_param_count(1), NULL_FONT_PARAMS);
    }
}

mod saved {
    use super::*;
    crate::saved_fields!(Font {
        name,
        area,
        size,
        dsize,
        check,
        bc,
        ec,
        chars,
        lig_kern,
        kerns,
        exten,
        bchar_label,
        bchar,
        false_bchar,
        mem_words,
        loaded_params,
        width_count,
        italic_count,
        param_font,
        char_info_of,
        letterspace
    });
    crate::saved_fields!(Letterspace { base, shift });
}
