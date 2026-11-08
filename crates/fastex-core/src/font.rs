use crate::cmd::Cmd;
use crate::codes;
use crate::cs::CsName;
use crate::engine::{Engine, R};
use crate::state::{Glue, Loc, Meaning};
use crate::token::CsId;

pub const NULL_FONT_PARAMS: usize = 7;

#[derive(Clone)]
pub struct Font {
    pub name: String,
    pub area: String,
    pub size: i32,
    pub dsize: i32,
    pub params: Vec<i32>,
    pub hyphen_char: i32,
    pub skew_char: i32,
    pub glue: Option<Glue>,
    pub id_cs: Option<CsId>,
    pub id_text: String,
    pub bc: u32,
    pub ec: u32,
    pub chars: Vec<Option<CharInfo>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CharInfo {
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub italic: i32,
}

impl Font {
    pub fn null_font() -> Font {
        Font {
            name: "nullfont".into(),
            area: String::new(),
            size: 0,
            dsize: 0,
            params: vec![0; NULL_FONT_PARAMS + 1],
            hyphen_char: b'-' as i32,
            skew_char: -1,
            glue: None,
            id_cs: None,
            id_text: "nullfont".into(),
            bc: 1,
            ec: 0,
            chars: Vec::new(),
        }
    }

    pub fn char_info(&self, c: u32) -> Option<&CharInfo> {
        if c < self.bc || c > self.ec {
            return None;
        }
        self.chars.get((c - self.bc) as usize)?.as_ref()
    }

    pub fn char_exists(&self, c: u32) -> bool {
        self.char_info(c).is_some()
    }

    pub fn char_metric(&self, c: u32, code: u32) -> i32 {
        match self.char_info(c) {
            None => 0,
            Some(i) => match code {
                codes::FONT_CHAR_WD_CODE => i.width,
                codes::FONT_CHAR_HT_CODE => i.height,
                codes::FONT_CHAR_DP_CODE => i.depth,
                _ => i.italic,
            },
        }
    }
}

impl Engine {
    pub fn new_font(&mut self, global: bool) -> R<()> {
        if self.job_name.is_none() {
            self.open_log_file();
        }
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
        let name = self.scan_file_name()?;
        self.name_in_progress = true;
        let s: i32 = if self.scan_keyword("at")? {
            self.scan_normal_dimen()?;
            let mut s = self.cur_val;
            if s <= 0 || s >= 0o1000000000 {
                self.print_err("Improper `at' size (");
                self.print_scaled(s);
                self.print_raw("pt), replaced by 10pt");
                self.help(&["I can only handle fonts at positive sizes that are", "less than 2048pt, so I've changed what you said to 10pt."]);
                self.error()?;
                s = 10 * crate::arith::UNITY;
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
        let existing = (1..self.fonts.len()).find(|&f| {
            let font = &self.fonts[f];
            font.name == name
                && (if s > 0 { s == font.size } else { font.size == crate::arith::Arith::default().xn_over_d(font.dsize, -s, 1000) })
        });
        let f = match existing {
            Some(f) => f,
            None => self.read_font_info(u, &name, s)?,
        };
        self.define(Loc::Meaning(u), Meaning::Simple(Cmd::SET_FONT, f as u32), global);
        let id = self.cs.font_id(f as u32, &t);
        self.st.write(Loc::Meaning(id), Meaning::Simple(Cmd::SET_FONT, f as u32), crate::state::LEVEL_ONE);
        self.fonts[f].id_cs = Some(id);
        self.fonts[f].id_text = t;
        Ok(())
    }

    fn get_r_token_for_font(&mut self) -> R<()> {
        loop {
            self.get_token()?;
            if self.cur_tok != crate::scan::SPACE_TOKEN {
                break;
            }
        }
        if self.cur_cs.is_none_or(|cs| self.cs.is_frozen(cs)) {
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
            self.cur_tok = crate::token::Token::cs(self.frozen(crate::cs::Frozen::Protection));
            self.ins_error()?;
            return self.get_r_token_for_font();
        }
        Ok(())
    }

    pub fn read_font_info(&mut self, u: CsId, name: &str, s: i32) -> R<usize> {
        let _ = (u, s);
        self.print_err("Font loading is not implemented yet: ");
        self.slow_print(name);
        self.help(&["fastex cannot read TFM files yet; the font is replaced by \\nullfont."]);
        self.error()?;
        Ok(0)
    }
}
