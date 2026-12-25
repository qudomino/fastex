use crate::arith::{self, INFINITY, MAX_DIMEN, UNITY};
use crate::cmd::Cmd;
use crate::codes::{self, DIMEN_VAL, GLUE_VAL, IDENT_VAL, INT_VAL, MU_VAL, TOK_VAL};
use crate::cs::Frozen;
use crate::engine::{Engine, R, ScannerStatus};
use crate::print::{REGISTER_FLAG, Selector};
use crate::segments::Uses;
use crate::state::{Glue, Meaning};
use crate::token::{TokList, Token};

pub const MAX_REG_NUM: i32 = 32767;

#[inline]
pub fn other_token(c: u8) -> Token {
    Token::char(Cmd::OTHER_CHAR, c as u32)
}

pub const SPACE_TOKEN: Token = Token::char(Cmd::SPACER, b' ' as u32);

#[inline]
fn is_char(t: Token, cmd: Cmd) -> bool {
    !t.is_cs() && t.cmd() == cmd
}

const LONGEST_KEYWORD: usize = 16;
const TOKEN_LIST_ROOM: usize = 128;

impl Engine {
    #[inline]
    pub fn set_cur_tok(&mut self) {
        self.cur_tok = match self.cur_cs {
            None => Token::char(self.cur_cmd, self.cur_chr),
            Some(cs) => Token::cs(cs),
        };
    }

    pub fn get_token(&mut self) -> R<()> {
        self.get_next()?;
        self.set_cur_tok();
        Ok(())
    }

    pub fn get_x_token(&mut self) -> R<()> {
        while !self.get_next_or_expand()? {}
        self.set_cur_tok();
        Ok(())
    }

    /// As [`Engine::get_x_token`], but stops before it reads on in a file when expansion
    /// has used up all that was to be read before. Returns whether there is a token.
    pub(crate) fn get_x_token_unless_quiescent(&mut self) -> R<bool> {
        while !self.quiescent_in_vertical_mode() {
            if self.get_next_or_expand()? {
                self.set_cur_tok();
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Gets the next token, or expands it if it can be expanded. Returns whether it cannot.
    #[inline(always)]
    fn get_next_or_expand(&mut self) -> R<bool> {
        self.get_next()?;
        if self.cur_cmd <= Cmd::MAX_COMMAND {
            return Ok(true);
        }
        if self.cur_cmd < Cmd::CALL {
            self.expand()?;
        } else if self.cur_cmd < Cmd::END_TEMPLATE {
            self.macro_call()?;
        } else {
            self.cur_cs = Some(self.frozen(Frozen::EndV));
            self.cur_cmd = Cmd::ENDV;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn x_token(&mut self) -> R<()> {
        while self.cur_cmd > Cmd::MAX_COMMAND {
            self.expand()?;
            self.get_next()?;
        }
        self.set_cur_tok();
        Ok(())
    }

    pub fn get_nonblank_noncall(&mut self) -> R<()> {
        loop {
            self.get_x_token()?;
            if self.cur_cmd != Cmd::SPACER {
                return Ok(());
            }
        }
    }

    pub fn get_nonblank_nonrelax_noncall(&mut self) -> R<()> {
        loop {
            self.get_x_token()?;
            if self.cur_cmd != Cmd::SPACER && self.cur_cmd != Cmd::RELAX {
                return Ok(());
            }
        }
    }

    pub fn scan_left_brace(&mut self) -> R<()> {
        self.get_nonblank_nonrelax_noncall()?;
        if self.cur_cmd != Cmd::LEFT_BRACE {
            self.print_err("Missing { inserted");
            self.help(&[
                "A left brace was mandatory here, so I've put one in.",
                "You might want to delete and/or insert some corrections",
                "so that I will find a matching right brace soon.",
                "(If you're confused by all this, try typing `I}' now.)",
            ]);
            self.back_error()?;
            self.cur_tok = Token::char(Cmd::LEFT_BRACE, b'{' as u32);
            self.cur_cmd = Cmd::LEFT_BRACE;
            self.cur_chr = b'{' as u32;
            self.align_state += 1;
        }
        Ok(())
    }

    pub fn scan_optional_equals(&mut self) -> R<()> {
        self.get_nonblank_noncall()?;
        if self.cur_tok != other_token(b'=') {
            self.back_input()?;
        }
        Ok(())
    }

    pub fn scan_keyword(&mut self, s: &str) -> R<bool> {
        let mut backup = [Token(0); LONGEST_KEYWORD];
        let save_cur_cs = self.cur_cs;
        let bytes = s.as_bytes();
        assert!(bytes.len() <= LONGEST_KEYWORD, "the keyword {s} is longer than {LONGEST_KEYWORD} characters");
        let mut k = 0;
        while k < bytes.len() {
            self.get_x_token()?;
            let want = bytes[k] as u32;
            if self.cur_cs.is_none() && (self.cur_chr == want || self.cur_chr == want - b'a' as u32 + b'A' as u32) {
                backup[k] = self.cur_tok;
                k += 1;
            } else if self.cur_cmd != Cmd::SPACER || k > 0 {
                self.back_input()?;
                if k > 0 {
                    self.back_list(backup[..k].to_vec())?;
                }
                self.cur_cs = save_cur_cs;
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn mu_error(&mut self) -> R<()> {
        self.print_err("Incompatible glue units");
        self.help(&["I'm going to assume that 1mu=1pt when they're mixed."]);
        self.error()
    }

    pub fn int_error(&mut self, n: i32) -> R<()> {
        self.print_raw(" (");
        self.print_int(n);
        self.print_char(b')' as u32);
        self.error()
    }

    fn scan_bounded(&mut self, max: i32, err: &str, help: &[&'static str]) -> R<()> {
        self.scan_int()?;
        if self.cur_val < 0 || self.cur_val > max {
            self.print_err(err);
            self.help(help);
            let v = self.cur_val;
            self.int_error(v)?;
            self.cur_val = 0;
        }
        Ok(())
    }

    pub fn scan_eight_bit_int(&mut self) -> R<()> {
        self.scan_bounded(
            255,
            "Bad register code",
            &["A register number must be between 0 and 255.", "I changed this one to zero."],
        )
    }

    pub fn scan_register_num(&mut self) -> R<()> {
        if !self.etex_ex {
            return self.scan_eight_bit_int();
        }
        self.scan_bounded(
            MAX_REG_NUM,
            "Bad register code",
            &["A register number must be between 0 and 32767.", "I changed this one to zero."],
        )
    }

    pub fn scan_char_num(&mut self) -> R<()> {
        self.scan_bounded(
            255,
            "Bad character code",
            &["A character number must be between 0 and 255.", "I changed this one to zero."],
        )
    }

    pub fn scan_four_bit_int(&mut self) -> R<()> {
        self.scan_bounded(
            15,
            "Bad number",
            &["Since I expected to read a number between 0 and 15,", "I changed this one to zero."],
        )
    }

    pub fn scan_fifteen_bit_int(&mut self) -> R<()> {
        self.scan_bounded(
            0o77777,
            "Bad mathchar",
            &["A mathchar number must be between 0 and 32767.", "I changed this one to zero."],
        )
    }

    pub fn scan_twenty_seven_bit_int(&mut self) -> R<()> {
        self.scan_bounded(
            0o777777777,
            "Bad delimiter code",
            &["A numeric delimiter code must be between 0 and 2^{27}-1.", "I changed this one to zero."],
        )
    }

    fn missing_number(&mut self) -> R<()> {
        self.print_err("Missing number, treated as zero");
        self.help(&[
            "A number should have been here; I inserted `0'.",
            "(If you can't figure out why I needed to see a number,",
            "look up `weird error' in the index to The TeXbook.)",
        ]);
        self.back_error()
    }

    fn scan_sign(&mut self) -> R<bool> {
        let mut negative = false;
        loop {
            self.get_nonblank_noncall()?;
            if self.cur_tok == other_token(b'-') {
                negative = !negative;
                self.cur_tok = other_token(b'+');
            }
            if self.cur_tok != other_token(b'+') {
                return Ok(negative);
            }
        }
    }

    fn reset_for_primitive(&mut self) -> R<()> {
        self.get_token()?;
        let name = self.cur_cs.map(|cs| self.cs_text(cs));
        match name.and_then(|n| self.prim_lookup.get(n.as_str()).copied()) {
            Some((cmd, chr)) => {
                self.cur_cmd = cmd;
                self.cur_chr = chr;
            }
            None => {
                self.cur_cmd = Cmd::RELAX;
                self.cur_chr = 0;
                let r = self.frozen(Frozen::Relax);
                self.cur_cs = Some(r);
                self.cur_tok = Token::cs(r);
            }
        }
        Ok(())
    }

    fn is_frozen_primitive_tok(&self) -> bool {
        self.cur_tok == Token::cs(self.frozen(Frozen::Primitive))
    }

    pub fn scan_int(&mut self) -> R<()> {
        self.radix = 0;
        let mut ok_so_far = true;
        let negative = self.scan_sign()?;
        loop {
            if self.cur_tok == other_token(b'`') {
                self.get_token()?;
                if !self.cur_tok.is_cs() {
                    self.cur_val = self.cur_chr as i32;
                    if self.cur_cmd <= Cmd::RIGHT_BRACE {
                        if self.cur_cmd == Cmd::RIGHT_BRACE {
                            self.align_state += 1;
                        } else {
                            self.align_state -= 1;
                        }
                    }
                } else {
                    self.cur_val = match self.cs.name(self.cur_tok.cs_id()) {
                        crate::cs::CsName::Active(c) | crate::cs::CsName::Single(c) => *c as i32,
                        _ => 256,
                    };
                }
                if self.cur_val > 255 {
                    self.print_err("Improper alphabetic constant");
                    self.help(&[
                        "A one-character control sequence belongs after a ` mark.",
                        "So I'm essentially inserting \\0 here.",
                    ]);
                    self.cur_val = b'0' as i32;
                    self.back_error()?;
                } else {
                    self.scan_optional_space()?;
                }
            } else if self.is_frozen_primitive_tok() {
                self.reset_for_primitive()?;
                continue;
            } else if self.cur_cmd >= Cmd::MIN_INTERNAL && self.cur_cmd <= Cmd::MAX_INTERNAL {
                self.scan_something_internal(INT_VAL, false)?;
            } else {
                self.radix = 10;
                let mut m = 214748364;
                if self.cur_tok == other_token(b'\'') {
                    self.radix = 8;
                    m = 0o2000000000;
                    self.get_x_token()?;
                } else if self.cur_tok == other_token(b'"') {
                    self.radix = 16;
                    m = 0o1000000000;
                    self.get_x_token()?;
                }
                let mut vacuous = true;
                self.cur_val = 0;
                loop {
                    let t = self.cur_tok;
                    let d = if is_char(t, Cmd::OTHER_CHAR)
                        && t.chr() >= b'0' as u32
                        && t.chr() <= b'9' as u32
                        && t.chr() < b'0' as u32 + self.radix as u32
                    {
                        t.chr() - b'0' as u32
                    } else if self.radix == 16
                        && (is_char(t, Cmd::LETTER) || is_char(t, Cmd::OTHER_CHAR))
                        && (b'A' as u32..=b'F' as u32).contains(&t.chr())
                    {
                        t.chr() - b'A' as u32 + 10
                    } else {
                        break;
                    } as i32;
                    vacuous = false;
                    if self.cur_val >= m && (self.cur_val > m || d > 7 || self.radix != 10) {
                        if ok_so_far {
                            self.print_err("Number too big");
                            self.help(&[
                                "I can only go up to 2147483647='17777777777=\"7FFFFFFF,",
                                "so I'm using that number instead of yours.",
                            ]);
                            self.error()?;
                            self.cur_val = INFINITY;
                            ok_so_far = false;
                        }
                    } else {
                        self.cur_val = self.cur_val * self.radix + d;
                    }
                    self.get_x_token()?;
                }
                if vacuous {
                    self.missing_number()?;
                } else if self.cur_cmd != Cmd::SPACER {
                    self.back_input()?;
                }
            }
            break;
        }
        if negative {
            self.cur_val = -self.cur_val;
        }
        Ok(())
    }

    pub fn scan_optional_space(&mut self) -> R<()> {
        self.get_x_token()?;
        if self.cur_cmd != Cmd::SPACER {
            self.back_input()?;
        }
        Ok(())
    }

    pub fn scan_normal_dimen(&mut self) -> R<()> {
        self.scan_dimen(false, false, false)
    }

    fn coerce_glue(&mut self) {
        if self.cur_val_level >= GLUE_VAL {
            self.cur_val = self.cur_glue.width;
        }
    }

    pub fn scan_dimen(&mut self, mu: bool, inf: bool, shortcut: bool) -> R<()> {
        let mut f: i32 = 0;
        self.ar.error = false;
        self.cur_order = 0;
        let mut negative = false;
        'attach_sign: {
            if !shortcut {
                negative = self.scan_sign()?;
                if self.cur_cmd >= Cmd::MIN_INTERNAL && self.cur_cmd <= Cmd::MAX_INTERNAL {
                    if mu {
                        self.scan_something_internal(MU_VAL, false)?;
                        self.coerce_glue();
                        if self.cur_val_level == MU_VAL {
                            break 'attach_sign;
                        }
                        if self.cur_val_level != INT_VAL {
                            self.mu_error()?;
                        }
                    } else {
                        self.scan_something_internal(DIMEN_VAL, false)?;
                        if self.cur_val_level == DIMEN_VAL {
                            break 'attach_sign;
                        }
                    }
                } else {
                    self.back_input()?;
                    if self.cur_tok == other_token(b',') {
                        self.cur_tok = other_token(b'.');
                    }
                    if self.cur_tok != other_token(b'.') {
                        self.scan_int()?;
                    } else {
                        self.radix = 10;
                        self.cur_val = 0;
                    }
                    if self.cur_tok == other_token(b',') {
                        self.cur_tok = other_token(b'.');
                    }
                    if self.radix == 10 && self.cur_tok == other_token(b'.') {
                        let mut digits: Vec<u8> = Vec::new();
                        self.get_token()?;
                        loop {
                            self.get_x_token()?;
                            let t = self.cur_tok;
                            if !is_char(t, Cmd::OTHER_CHAR) || !(b'0' as u32..=b'9' as u32).contains(&t.chr()) {
                                break;
                            }
                            if digits.len() < 17 {
                                digits.push((t.chr() - b'0' as u32) as u8);
                            }
                        }
                        f = arith::round_decimals(&digits);
                        if self.cur_cmd != Cmd::SPACER {
                            self.back_input()?;
                        }
                    }
                }
            }
            if self.cur_val < 0 {
                negative = !negative;
                self.cur_val = -self.cur_val;
            }
            'done: {
                'attach_fraction: {
                    if inf && self.scan_keyword("fil")? {
                        self.cur_order = 1;
                        while self.scan_keyword("l")? {
                            if self.cur_order == 3 {
                                self.print_err("Illegal unit of measure (");
                                self.print_raw("replaced by filll)");
                                self.help(&["I dddon't go any higher than filll."]);
                                self.error()?;
                            } else {
                                self.cur_order += 1;
                            }
                        }
                        break 'attach_fraction;
                    }
                    let save_cur_val = self.cur_val;
                    self.get_nonblank_noncall()?;
                    let v;
                    'not_found: {
                        if self.cur_cmd < Cmd::MIN_INTERNAL || self.cur_cmd > Cmd::MAX_INTERNAL {
                            self.back_input()?;
                        } else {
                            if mu {
                                self.scan_something_internal(MU_VAL, false)?;
                                self.coerce_glue();
                                if self.cur_val_level != MU_VAL {
                                    self.mu_error()?;
                                }
                            } else {
                                self.scan_something_internal(DIMEN_VAL, false)?;
                            }
                            v = self.cur_val;
                            let frac = self.ar.xn_over_d(v, f, 0o200000);
                            self.cur_val = self.ar.nx_plus_y(save_cur_val, v, frac);
                            break 'attach_sign;
                        }
                        if mu {
                            break 'not_found;
                        }
                        let font = self.st.eqtb.cur_font() as usize;
                        let unit = if self.scan_keyword("em")? {
                            Some(self.font_param(font, codes::QUAD_CODE))
                        } else if self.scan_keyword("ex")? {
                            Some(self.font_param(font, codes::X_HEIGHT_CODE))
                        } else if self.scan_keyword("px")? {
                            Some(self.st.eqtb.dimen(codes::PDF_PX_DIMEN_CODE))
                        } else {
                            None
                        };
                        if let Some(v) = unit {
                            self.scan_optional_space()?;
                            let frac = self.ar.xn_over_d(v, f, 0o200000);
                            self.cur_val = self.ar.nx_plus_y(save_cur_val, v, frac);
                            break 'attach_sign;
                        }
                    }
                    if mu {
                        if !self.scan_keyword("mu")? {
                            self.print_err("Illegal unit of measure (");
                            self.print_raw("mu inserted)");
                            self.help(&[
                                "The unit of measurement in math glue must be mu.",
                                "To recover gracefully from this error, it's best to",
                                "delete the erroneous units; e.g., type `2' to delete",
                                "two letters. (See Chapter 27 of The TeXbook.)",
                            ]);
                            self.error()?;
                        }
                        break 'attach_fraction;
                    }
                    if self.scan_keyword("true")? {
                        self.prepare_mag()?;
                        let mag = self.int_par(codes::MAG_CODE);
                        if mag != 1000 {
                            self.cur_val = self.ar.xn_over_d(self.cur_val, 1000, mag);
                            f = (1000 * f + 0o200000 * self.ar.remainder) / mag;
                            self.cur_val += f / 0o200000;
                            f %= 0o200000;
                        }
                    }
                    if self.scan_keyword("pt")? {
                        break 'attach_fraction;
                    }
                    let conv = if self.scan_keyword("in")? {
                        Some((7227, 100))
                    } else if self.scan_keyword("pc")? {
                        Some((12, 1))
                    } else if self.scan_keyword("cm")? {
                        Some((7227, 254))
                    } else if self.scan_keyword("mm")? {
                        Some((7227, 2540))
                    } else if self.scan_keyword("bp")? {
                        Some((7227, 7200))
                    } else if self.scan_keyword("dd")? {
                        Some((1238, 1157))
                    } else if self.scan_keyword("cc")? {
                        Some((14856, 1157))
                    } else if self.scan_keyword("nd")? {
                        Some((685, 642))
                    } else if self.scan_keyword("nc")? {
                        Some((1370, 107))
                    } else if self.scan_keyword("sp")? {
                        break 'done;
                    } else {
                        self.print_err("Illegal unit of measure (");
                        self.print_raw("pt inserted)");
                        self.help(&[
                            "Dimensions can be in units of em, ex, in, pt, pc,",
                            "cm, mm, dd, cc, nd, nc, bp, or sp; but yours is a new one!",
                            "I'll assume that you meant to say pt, for printer's points.",
                            "To recover gracefully from this error, it's best to",
                            "delete the erroneous units; e.g., type `2' to delete",
                            "two letters. (See Chapter 27 of The TeXbook.)",
                        ]);
                        self.error()?;
                        None
                    };
                    if let Some((num, denom)) = conv {
                        self.cur_val = self.ar.xn_over_d(self.cur_val, num, denom);
                        f = (num * f + 0o200000 * self.ar.remainder) / denom;
                        self.cur_val += f / 0o200000;
                        f %= 0o200000;
                    }
                }
                if self.cur_val >= 0o40000 {
                    self.ar.error = true;
                } else {
                    self.cur_val = self.cur_val * UNITY + f;
                }
            }
            self.scan_optional_space()?;
        }
        if self.ar.error || self.cur_val.unsigned_abs() >= 0o10000000000 {
            self.print_err("Dimension too large");
            self.help(&[
                "I can't work with sizes bigger than about 19 feet.",
                "Continue and I'll use the largest value I can.",
            ]);
            self.error()?;
            self.cur_val = MAX_DIMEN;
            self.ar.error = false;
        }
        if negative {
            self.cur_val = -self.cur_val;
        }
        Ok(())
    }

    pub fn prepare_mag(&mut self) -> R<()> {
        let mag = self.int_par(codes::MAG_CODE);
        if self.mag_set > 0 && mag != self.mag_set {
            self.print_err("Incompatible magnification (");
            self.print_int(mag);
            self.print_raw(");");
            self.print_nl(" the previous value will be retained");
            self.help(&[
                "I can handle only one magnification ratio per job. So I've",
                "reverted to the magnification you used earlier on this run.",
            ]);
            let ms = self.mag_set;
            self.int_error(ms)?;
            self.define(crate::state::Loc::IntPar(codes::MAG_CODE as u16), ms, true);
        }
        let mag = self.int_par(codes::MAG_CODE);
        if mag <= 0 || mag > 32768 {
            self.print_err("Illegal magnification has been changed to 1000");
            self.help(&["The magnification ratio must be between 1 and 32768."]);
            self.int_error(mag)?;
            self.define(crate::state::Loc::IntPar(codes::MAG_CODE as u16), 1000, true);
        }
        self.mag_set = self.int_par(codes::MAG_CODE);
        Ok(())
    }

    pub fn scan_glue(&mut self, level: u32) -> R<()> {
        let mu = level == MU_VAL;
        let negative = self.scan_sign()?;
        if self.cur_cmd >= Cmd::MIN_INTERNAL && self.cur_cmd <= Cmd::MAX_INTERNAL {
            self.scan_something_internal(level, negative)?;
            if self.cur_val_level >= GLUE_VAL {
                if self.cur_val_level != level {
                    self.mu_error()?;
                }
                return Ok(());
            }
            if self.cur_val_level == INT_VAL {
                self.scan_dimen(mu, false, true)?;
            } else if level == MU_VAL {
                self.mu_error()?;
            }
        } else {
            self.back_input()?;
            self.scan_dimen(mu, false, false)?;
            if negative {
                self.cur_val = -self.cur_val;
            }
        }
        let mut g = Glue { width: self.cur_val, ..Glue::ZERO };
        if self.scan_keyword("plus")? {
            self.scan_dimen(mu, true, false)?;
            g.stretch = self.cur_val;
            g.stretch_order = self.cur_order;
        }
        if self.scan_keyword("minus")? {
            self.scan_dimen(mu, true, false)?;
            g.shrink = self.cur_val;
            g.shrink_order = self.cur_order;
        }
        self.cur_glue = g;
        self.cur_val_level = level;
        Ok(())
    }

    pub fn font_param(&self, f: usize, n: u32) -> i32 {
        self.font_dimen(f, n as usize)
    }

    pub fn scan_font_ident(&mut self) -> R<()> {
        self.get_nonblank_noncall()?;
        let f = if self.cur_cmd == Cmd::DEF_FONT
            || self.cur_cmd == Cmd::LETTERSPACE_FONT
            || self.cur_cmd == Cmd::PDF_COPY_FONT
        {
            self.st.eqtb.cur_font()
        } else if self.cur_cmd == Cmd::SET_FONT {
            self.cur_chr as i32
        } else if self.cur_cmd == Cmd::DEF_FAMILY {
            let size = self.cur_chr - codes::MATH_FONT_BASE_REAL;
            self.scan_four_bit_int()?;
            self.st.eqtb.math_font(size + self.cur_val as u32)
        } else {
            self.print_err("Missing font identifier");
            self.help(&["I was looking for a control sequence whose", "current meaning has been defined by \\font."]);
            self.back_error()?;
            0
        };
        self.cur_val = f;
        Ok(())
    }

    pub fn scan_something_internal(&mut self, level: u32, negative: bool) -> R<()> {
        loop {
            let m = self.cur_chr;
            match self.cur_cmd {
                Cmd::DEF_CODE => {
                    self.scan_char_num()?;
                    let c = self.cur_val as u32;
                    let e = &self.st.eqtb;
                    self.cur_val = match m {
                        codes::CAT_CODE_BASE_REAL => e.cat(c),
                        codes::LC_CODE_BASE_REAL => e.lc(c),
                        codes::UC_CODE_BASE_REAL => e.uc(c),
                        codes::SF_CODE_BASE_REAL => e.sf(c),
                        codes::MATH_CODE_BASE_REAL => e.math(c),
                        _ => e.del(c),
                    };
                    self.cur_val_level = INT_VAL;
                }
                Cmd::TOKS_REGISTER
                | Cmd::ASSIGN_TOKS
                | Cmd::DEF_FAMILY
                | Cmd::SET_FONT
                | Cmd::DEF_FONT
                | Cmd::LETTERSPACE_FONT
                | Cmd::PDF_COPY_FONT => {
                    if level != TOK_VAL {
                        self.missing_number()?;
                        self.cur_val = 0;
                        self.cur_val_level = DIMEN_VAL;
                    } else if self.cur_cmd <= Cmd::ASSIGN_TOKS {
                        self.cur_toks = if self.cur_cmd == Cmd::TOKS_REGISTER {
                            self.scan_register_num()?;
                            self.st.eqtb.toks(self.cur_val).clone()
                        } else if m & REGISTER_FLAG != 0 {
                            self.st.eqtb.toks(m & !REGISTER_FLAG).clone()
                        } else {
                            self.st.eqtb.toks_par(m).clone()
                        };
                        self.cur_val_level = TOK_VAL;
                    } else {
                        self.back_input()?;
                        self.scan_font_ident()?;
                        self.cur_val_level = IDENT_VAL;
                    }
                }
                Cmd::ASSIGN_INT => {
                    self.cur_val = if m & REGISTER_FLAG != 0 {
                        self.st.eqtb.count(m & !REGISTER_FLAG)
                    } else {
                        self.st.eqtb.int(m)
                    };
                    self.cur_val_level = INT_VAL;
                }
                Cmd::ASSIGN_DIMEN => {
                    self.cur_val = if m & REGISTER_FLAG != 0 {
                        self.st.eqtb.dimen_register(m & !REGISTER_FLAG)
                    } else {
                        self.st.eqtb.dimen(m)
                    };
                    self.cur_val_level = DIMEN_VAL;
                }
                Cmd::ASSIGN_GLUE | Cmd::ASSIGN_MU_GLUE => {
                    let mu = self.cur_cmd == Cmd::ASSIGN_MU_GLUE;
                    self.cur_glue = if m & REGISTER_FLAG != 0 {
                        let i = (m & !REGISTER_FLAG) as usize;
                        if mu { self.st.eqtb.mu_skip(i) } else { self.st.eqtb.skip(i) }
                    } else {
                        self.st.eqtb.glue(m)
                    };
                    self.cur_val_level = if mu { MU_VAL } else { GLUE_VAL };
                }
                Cmd::SET_AUX => {
                    if self.mode.unsigned_abs() != m {
                        self.print_err("Improper ");
                        self.print_cmd_chr(Cmd::SET_AUX, m);
                        self.help(&[
                            "You can refer to \\spacefactor only in horizontal mode;",
                            "you can refer to \\prevdepth only in vertical mode; and",
                            "neither of these is meaningful inside \\write. So",
                            "I'm forgetting what you said and using zero instead.",
                        ]);
                        self.error()?;
                        self.cur_val = 0;
                        self.cur_val_level = if level != TOK_VAL { DIMEN_VAL } else { INT_VAL };
                    } else if m == codes::VMODE {
                        self.cur_val = self.prev_depth;
                        self.cur_val_level = DIMEN_VAL;
                    } else {
                        self.cur_val = self.space_factor;
                        self.cur_val_level = INT_VAL;
                    }
                }
                Cmd::SET_PREV_GRAF => {
                    self.cur_val = if self.mode == 0 { 0 } else { self.enclosing_prev_graf() };
                    self.cur_val_level = INT_VAL;
                }
                Cmd::SET_PAGE_INT => {
                    self.segments.uses(Uses::OUTSIDE);
                    self.cur_val = match m {
                        0 => self.dead_cycles,
                        2 => self.interaction as i32,
                        _ => self.insert_penalties,
                    };
                    self.cur_val_level = INT_VAL;
                }
                Cmd::SET_PAGE_DIMEN => {
                    self.segments.uses(Uses::OUTSIDE);
                    self.cur_val = if self.page_contents_empty() && !self.output_active {
                        if m == 0 { MAX_DIMEN } else { 0 }
                    } else {
                        self.page_so_far[m as usize]
                    };
                    self.cur_val_level = DIMEN_VAL;
                }
                Cmd::SET_SHAPE => {
                    if m > codes::PAR_SHAPE_LOC {
                        self.scan_int()?;
                        let i = (m - codes::INTER_LINE_PENALTIES_LOC) as usize;
                        let shape = self.st.eqtb.etex_penalties(i).clone();
                        self.cur_val = match shape {
                            None => 0,
                            _ if self.cur_val < 0 => 0,
                            Some(s) => {
                                let n = s.0[0];
                                let k = self.cur_val.min(n);
                                if k == 0 { n } else { s.0[k as usize] }
                            }
                        };
                    } else {
                        self.cur_val = self.st.eqtb.par_shape().as_ref().map_or(0, |s| (s.0.len() / 2) as i32);
                    }
                    self.cur_val_level = INT_VAL;
                }
                Cmd::SET_BOX_DIMEN => {
                    self.scan_register_num()?;
                    let b = self.st.eqtb.box_register(self.cur_val).clone();
                    self.cur_val = match b {
                        None => 0,
                        Some(b) => match m {
                            codes::WIDTH_OFFSET => b.width,
                            codes::HEIGHT_OFFSET => b.height,
                            _ => b.depth,
                        },
                    };
                    self.cur_val_level = DIMEN_VAL;
                }
                Cmd::CHAR_GIVEN | Cmd::MATH_GIVEN => {
                    self.cur_val = self.cur_chr as i32;
                    self.cur_val_level = INT_VAL;
                }
                Cmd::ASSIGN_FONT_DIMEN => {
                    let slot = self.find_font_dimen()?;
                    self.cur_val = slot.map_or(0, |(f, n)| self.font_dimen(f, n));
                    self.cur_val_level = DIMEN_VAL;
                }
                Cmd::ASSIGN_FONT_INT => {
                    self.scan_font_ident()?;
                    let f = self.cur_val as usize;
                    self.cur_val = match m {
                        0 => self.hyphen_char(f),
                        1 => self.skew_char(f),
                        _ => self.fetch_font_int(m, f)?,
                    };
                    self.cur_val_level = INT_VAL;
                }
                Cmd::REGISTER => {
                    self.scan_register_num()?;
                    let i = self.cur_val as usize;
                    self.cur_val_level = m;
                    match m {
                        INT_VAL => self.cur_val = self.st.eqtb.count(i),
                        DIMEN_VAL => self.cur_val = self.st.eqtb.dimen_register(i),
                        GLUE_VAL => self.cur_glue = self.st.eqtb.skip(i),
                        _ => self.cur_glue = self.st.eqtb.mu_skip(i),
                    }
                }
                Cmd::LAST_ITEM => {
                    if m >= codes::INPUT_LINE_NO_CODE {
                        if m >= codes::ETEX_GLUE {
                            if m < codes::ETEX_MU {
                                self.scan_mu_glue()?;
                                self.cur_val_level = GLUE_VAL;
                            } else if m < codes::ETEX_EXPR {
                                self.scan_normal_glue()?;
                                self.cur_val_level = MU_VAL;
                            } else {
                                self.cur_val_level = m - codes::ETEX_EXPR + INT_VAL;
                                self.scan_expr()?;
                            }
                            self.finish_internal(level, negative)?;
                            return Ok(());
                        } else if m >= codes::ETEX_DIM {
                            self.fetch_etex_dimen(m)?;
                            self.cur_val_level = DIMEN_VAL;
                        } else {
                            self.fetch_last_item_int(m)?;
                            self.cur_val_level = INT_VAL;
                        }
                    } else {
                        self.fetch_last_node(m);
                    }
                }
                Cmd::IGNORE_SPACES if self.cur_chr == 1 => {
                    self.reset_for_primitive()?;
                    continue;
                }
                _ => {
                    self.print_err("You can't use `");
                    self.print_cmd_chr(self.cur_cmd, self.cur_chr);
                    self.print_raw("' after ");
                    self.print_esc("the");
                    self.help(&["I'm forgetting what you said and using zero instead."]);
                    self.error()?;
                    self.cur_val = 0;
                    self.cur_val_level = if level != TOK_VAL { DIMEN_VAL } else { INT_VAL };
                }
            }
            break;
        }
        while self.cur_val_level > level {
            if self.cur_val_level == GLUE_VAL {
                self.cur_val = self.cur_glue.width;
            } else if self.cur_val_level == MU_VAL {
                self.mu_error()?;
            }
            self.cur_val_level -= 1;
        }
        if negative {
            if self.cur_val_level >= GLUE_VAL {
                let g = &mut self.cur_glue;
                g.width = -g.width;
                g.stretch = -g.stretch;
                g.shrink = -g.shrink;
                g.spec = crate::state::SpecId::ANONYMOUS;
            } else {
                self.cur_val = -self.cur_val;
            }
        }
        Ok(())
    }

    fn finish_internal(&mut self, level: u32, negative: bool) -> R<()> {
        while self.cur_val_level > level {
            if self.cur_val_level == GLUE_VAL {
                self.cur_val = self.cur_glue.width;
            } else if self.cur_val_level == MU_VAL {
                self.mu_error()?;
            }
            self.cur_val_level -= 1;
        }
        if negative {
            if self.cur_val_level >= GLUE_VAL {
                let g = &mut self.cur_glue;
                g.width = -g.width;
                g.stretch = -g.stretch;
                g.shrink = -g.shrink;
                g.spec = crate::state::SpecId::ANONYMOUS;
            } else {
                self.cur_val = -self.cur_val;
            }
        }
        Ok(())
    }

    fn fetch_etex_dimen(&mut self, m: u32) -> R<()> {
        match m {
            codes::FONT_CHAR_WD_CODE
            | codes::FONT_CHAR_HT_CODE
            | codes::FONT_CHAR_DP_CODE
            | codes::FONT_CHAR_IC_CODE => {
                self.scan_font_ident()?;
                let f = self.cur_val as usize;
                self.scan_char_num()?;
                let c = self.cur_val as u32;
                self.cur_val = self.fonts[f].char_metric(c, m);
            }
            codes::PAR_SHAPE_LENGTH_CODE | codes::PAR_SHAPE_INDENT_CODE | codes::PAR_SHAPE_DIMEN_CODE => {
                let mut q = (m - codes::PAR_SHAPE_LENGTH_CODE) as i32;
                self.scan_int()?;
                let shape = self.st.eqtb.par_shape().clone();
                self.cur_val = match shape {
                    None => 0,
                    _ if self.cur_val <= 0 => 0,
                    Some(s) => {
                        let mut v = self.cur_val;
                        if q == 2 {
                            q = v % 2;
                            v = (v + q) / 2;
                        }
                        let n = (s.0.len() / 2) as i32;
                        v = v.min(n);
                        s.0[(2 * v - q - 1) as usize]
                    }
                };
            }
            codes::GLUE_STRETCH_CODE | codes::GLUE_SHRINK_CODE => {
                self.scan_normal_glue()?;
                let g = self.cur_glue;
                self.cur_val = if m == codes::GLUE_STRETCH_CODE { g.stretch } else { g.shrink };
            }
            _ => self.cur_val = 0,
        }
        Ok(())
    }

    fn fetch_last_item_int(&mut self, m: u32) -> R<()> {
        self.cur_val = match m {
            codes::INPUT_LINE_NO_CODE => {
                self.number_of_this_line_read();
                self.input_line_numbers_scanned += 1;
                self.line
            }
            codes::BADNESS_CODE => {
                self.segments.badness_read();
                self.last_badness
            }
            codes::PDFTEX_VERSION_CODE => 140,
            codes::ELAPSED_TIME_CODE => {
                self.segments.uses(Uses::OUTSIDE);
                self.elapsed_time()
            }
            codes::RANDOM_SEED_CODE => {
                self.segments.uses(Uses::OUTSIDE);
                self.random_seed
            }
            codes::PDF_SHELL_ESCAPE_CODE => 2,
            codes::ETEX_VERSION_CODE => 2,
            codes::CURRENT_GROUP_LEVEL_CODE => self.cur_level as i32 - 1,
            codes::CURRENT_GROUP_TYPE_CODE => self.cur_group as i32,
            codes::CURRENT_IF_LEVEL_CODE => self.cond_stack.len() as i32,
            codes::CURRENT_IF_TYPE_CODE => {
                if self.cond_stack.is_empty() {
                    0
                } else if self.cur_if < codes::UNLESS_CODE as u8 {
                    self.cur_if as i32 + 1
                } else {
                    -(self.cur_if as i32 - codes::UNLESS_CODE as i32 + 1)
                }
            }
            codes::CURRENT_IF_BRANCH_CODE => {
                if self.if_limit == codes::OR_CODE as u8 || self.if_limit == codes::ELSE_CODE as u8 {
                    1
                } else if self.if_limit == codes::FI_CODE as u8 {
                    -1
                } else {
                    0
                }
            }
            codes::GLUE_STRETCH_ORDER_CODE | codes::GLUE_SHRINK_ORDER_CODE => {
                self.scan_normal_glue()?;
                let g = self.cur_glue;
                if m == codes::GLUE_STRETCH_ORDER_CODE { g.stretch_order as i32 } else { g.shrink_order as i32 }
            }
            _ => {
                let item = self.pdf_last_item(m).unwrap_or(0);
                let is_an_object = matches!(m, codes::PDF_LAST_OBJ_CODE | codes::PDF_LAST_LINK_CODE);
                if self.trial.is_some() || !is_an_object || !self.segments.have_made_object(item) {
                    self.segments.uses(Uses::OUTSIDE);
                }
                item
            }
        };
        Ok(())
    }

    fn fetch_last_node(&mut self, m: u32) {
        self.cur_val = 0;
        if m == GLUE_VAL {
            self.cur_glue = Glue::ZERO;
        }
        if m == codes::LAST_NODE_TYPE_CODE {
            self.cur_val_level = INT_VAL;
            if self.mode == 0 || self.cur_list_is_empty() {
                self.cur_val = -1;
            }
        } else {
            self.cur_val_level = m;
        }
        if self.mode != 0 && !self.cur_list_is_empty() {
            self.fetch_from_tail(m);
        } else if self.mode == codes::VMODE as i32 && self.cur_list_is_empty() {
            self.segments.uses(Uses::LAST_ITEM);
            match m {
                INT_VAL => self.cur_val = self.last_penalty,
                DIMEN_VAL => self.cur_val = self.last_kern,
                GLUE_VAL => {
                    if let Some(g) = self.last_glue {
                        self.cur_glue = g;
                    }
                }
                _ => self.cur_val = self.last_node_type,
            }
        }
    }

    pub fn scan_normal_glue(&mut self) -> R<()> {
        self.scan_glue(GLUE_VAL)
    }

    pub fn scan_mu_glue(&mut self) -> R<()> {
        self.scan_glue(MU_VAL)
    }

    pub fn scan_expr(&mut self) -> R<()> {
        self.with_stack_for_expansion(Self::scan_expr_on_this_stack)
    }

    fn scan_expr_on_this_stack(&mut self) -> R<()> {
        #[derive(Clone, Copy)]
        enum V {
            I(i32),
            G(Glue),
        }
        struct Frame {
            l: u32,
            r: u8,
            s: u8,
            e: V,
            t: V,
            n: i32,
        }
        const NONE: u8 = 0;
        const ADD: u8 = 1;
        const SUB: u8 = 2;
        const MULT: u8 = 3;
        const DIV: u8 = 4;
        const SCALE: u8 = 5;
        fn int(v: V) -> i32 {
            match v {
                V::I(x) => x,
                V::G(g) => g.width,
            }
        }
        fn glue(v: V) -> Glue {
            match v {
                V::G(g) => g,
                V::I(x) => Glue { width: x, ..Glue::ZERO },
            }
        }
        fn normalize(g: &mut Glue) {
            if g.stretch == 0 {
                g.stretch_order = 0;
            }
            if g.shrink == 0 {
                g.shrink_order = 0;
            }
        }
        let mut l = self.cur_val_level;
        let a = self.ar.error;
        let mut b = false;
        let mut stack: Vec<Frame> = Vec::new();
        self.expand_depth += 1;
        if self.expand_depth >= crate::engine::EXPAND_DEPTH {
            return Err(self.overflow("expansion depth", crate::engine::EXPAND_DEPTH));
        }
        let (mut r, mut e, mut s, mut t, mut n) = (NONE, V::I(0), NONE, V::I(0), 0i32);
        let zero = |l: u32| if l >= GLUE_VAL { V::G(Glue::ZERO) } else { V::I(0) };
        let mut restart = true;
        let mut f: V;
        loop {
            if restart {
                r = NONE;
                e = zero(l);
                s = NONE;
                t = zero(l);
                n = 0;
                restart = false;
            }
            let o_level = if s == NONE { l } else { INT_VAL };
            self.get_nonblank_noncall()?;
            if self.cur_tok == other_token(b'(') {
                stack.push(Frame { l, r, s, e, t, n });
                l = o_level;
                restart = true;
                continue;
            }
            self.back_input()?;
            match o_level {
                INT_VAL => {
                    self.scan_int()?;
                    f = V::I(self.cur_val);
                }
                DIMEN_VAL => {
                    self.scan_normal_dimen()?;
                    f = V::I(self.cur_val);
                }
                GLUE_VAL => {
                    self.scan_normal_glue()?;
                    f = V::G(self.cur_glue);
                }
                _ => {
                    self.scan_mu_glue()?;
                    f = V::G(self.cur_glue);
                }
            }
            loop {
                self.get_nonblank_noncall()?;
                let mut o = if self.cur_tok == other_token(b'+') {
                    ADD
                } else if self.cur_tok == other_token(b'-') {
                    SUB
                } else if self.cur_tok == other_token(b'*') {
                    MULT
                } else if self.cur_tok == other_token(b'/') {
                    DIV
                } else {
                    if stack.is_empty() {
                        if self.cur_cmd != Cmd::RELAX {
                            self.back_input()?;
                        }
                    } else if self.cur_tok != other_token(b')') {
                        self.print_err("Missing ) inserted for expression");
                        self.help(&["I was expecting to see `+', `-', `*', `/', or `)'. Didn't."]);
                        self.back_error()?;
                    }
                    NONE
                };
                self.ar.error = b;
                if l == INT_VAL || s > SUB {
                    let x = int(f);
                    if !(-INFINITY..=INFINITY).contains(&x) {
                        self.ar.error = true;
                        f = V::I(0);
                    }
                } else if l == DIMEN_VAL {
                    if int(f).unsigned_abs() > MAX_DIMEN as u32 {
                        self.ar.error = true;
                        f = V::I(0);
                    }
                } else {
                    let g = glue(f);
                    if g.width.unsigned_abs() > MAX_DIMEN as u32
                        || g.stretch.unsigned_abs() > MAX_DIMEN as u32
                        || g.shrink.unsigned_abs() > MAX_DIMEN as u32
                    {
                        self.ar.error = true;
                        f = V::G(Glue::ZERO);
                    }
                }
                match s {
                    NONE => {
                        t = if l >= GLUE_VAL && o != NONE {
                            let mut g = glue(f).anonymous();
                            normalize(&mut g);
                            V::G(g)
                        } else {
                            f
                        };
                    }
                    MULT => {
                        if o == DIV {
                            n = int(f);
                            o = SCALE;
                        } else if l == INT_VAL {
                            t = V::I(self.ar.mult_integers(int(t), int(f)));
                        } else if l == DIMEN_VAL {
                            t = V::I(self.ar.nx_plus_y(int(t), int(f), 0));
                        } else {
                            let mut g = glue(t);
                            let k = int(f);
                            g.width = self.ar.nx_plus_y(g.width, k, 0);
                            g.stretch = self.ar.nx_plus_y(g.stretch, k, 0);
                            g.shrink = self.ar.nx_plus_y(g.shrink, k, 0);
                            t = V::G(g);
                        }
                    }
                    DIV => {
                        let k = int(f);
                        if l < GLUE_VAL {
                            t = V::I(arith::quotient(&mut self.ar, int(t), k));
                        } else {
                            let mut g = glue(t);
                            g.width = arith::quotient(&mut self.ar, g.width, k);
                            g.stretch = arith::quotient(&mut self.ar, g.stretch, k);
                            g.shrink = arith::quotient(&mut self.ar, g.shrink, k);
                            t = V::G(g);
                        }
                    }
                    _ => {
                        let k = int(f);
                        if l == INT_VAL {
                            t = V::I(arith::fract(&mut self.ar, int(t), n, k, INFINITY));
                        } else if l == DIMEN_VAL {
                            t = V::I(arith::fract(&mut self.ar, int(t), n, k, MAX_DIMEN));
                        } else {
                            let mut g = glue(t);
                            g.width = arith::fract(&mut self.ar, g.width, n, k, MAX_DIMEN);
                            g.stretch = arith::fract(&mut self.ar, g.stretch, n, k, MAX_DIMEN);
                            g.shrink = arith::fract(&mut self.ar, g.shrink, n, k, MAX_DIMEN);
                            t = V::G(g);
                        }
                    }
                }
                if o > SUB {
                    s = o;
                } else {
                    s = NONE;
                    if r == NONE {
                        e = t;
                    } else if l == INT_VAL {
                        e = V::I(arith::add_or_sub(&mut self.ar, int(e), int(t), INFINITY, r == SUB));
                    } else if l == DIMEN_VAL {
                        e = V::I(arith::add_or_sub(&mut self.ar, int(e), int(t), MAX_DIMEN, r == SUB));
                    } else {
                        let mut ge = glue(e);
                        let gt = glue(t);
                        let sub = r == SUB;
                        ge.width = arith::add_or_sub(&mut self.ar, ge.width, gt.width, MAX_DIMEN, sub);
                        if ge.stretch_order == gt.stretch_order {
                            ge.stretch = arith::add_or_sub(&mut self.ar, ge.stretch, gt.stretch, MAX_DIMEN, sub);
                        } else if ge.stretch_order < gt.stretch_order && gt.stretch != 0 {
                            ge.stretch = gt.stretch;
                            ge.stretch_order = gt.stretch_order;
                        }
                        if ge.shrink_order == gt.shrink_order {
                            ge.shrink = arith::add_or_sub(&mut self.ar, ge.shrink, gt.shrink, MAX_DIMEN, sub);
                        } else if ge.shrink_order < gt.shrink_order && gt.shrink != 0 {
                            ge.shrink = gt.shrink;
                            ge.shrink_order = gt.shrink_order;
                        }
                        normalize(&mut ge);
                        e = V::G(ge);
                    }
                    r = o;
                }
                b = self.ar.error;
                if o != NONE {
                    break;
                }
                match stack.pop() {
                    None => {
                        self.expand_depth -= 1;
                        if b {
                            self.print_err("Arithmetic overflow");
                            self.help(&["I can't evaluate this expression,", "since the result is out of range."]);
                            self.error()?;
                            e = if l >= GLUE_VAL { V::G(Glue::ZERO_GLUE) } else { V::I(0) };
                        }
                        self.ar.error = a;
                        match e {
                            V::I(x) => self.cur_val = x,
                            V::G(g) => self.cur_glue = g,
                        }
                        if l >= GLUE_VAL {
                            self.cur_glue = glue(e);
                        } else {
                            self.cur_val = int(e);
                        }
                        self.cur_val_level = l;
                        return Ok(());
                    }
                    Some(fr) => {
                        f = e;
                        e = fr.e;
                        t = fr.t;
                        n = fr.n;
                        s = fr.s;
                        r = fr.r;
                        l = fr.l;
                    }
                }
            }
        }
    }

    pub fn str_toks(chars: &[u32]) -> Vec<Token> {
        chars.iter().map(|&c| if c == b' ' as u32 { SPACE_TOKEN } else { Token::char(Cmd::OTHER_CHAR, c) }).collect()
    }

    pub fn begin_new_string(&mut self) -> (Selector, usize) {
        let old = self.out.selector;
        self.out.selector = Selector::NEW_STRING;
        (old, self.out.string.len())
    }

    pub fn end_new_string(&mut self, (old, base): (Selector, usize)) -> Vec<u32> {
        self.out.selector = old;
        self.out.string.split_off(base)
    }

    pub fn the_toks(&mut self) -> R<Vec<Token>> {
        if self.cur_chr & 1 == 1 {
            let c = self.cur_chr;
            let toks = self.scan_general_text()?;
            if c == 1 {
                return Ok(toks);
            }
            let ns = self.begin_new_string();
            self.token_show(&toks);
            let s = self.end_new_string(ns);
            return Ok(Self::str_toks(&s));
        }
        self.get_x_token()?;
        self.scan_something_internal(TOK_VAL, false)?;
        if self.cur_val_level >= IDENT_VAL {
            if self.cur_val_level == IDENT_VAL {
                let cs = self.font_id_cs(self.cur_val as usize);
                return Ok(vec![Token::cs(cs)]);
            }
            return Ok(self.cur_toks.take().map(|t| t.toks.to_vec()).unwrap_or_default());
        }
        let ns = self.begin_new_string();
        match self.cur_val_level {
            INT_VAL => self.print_int(self.cur_val),
            DIMEN_VAL => {
                self.print_scaled(self.cur_val);
                self.print_raw("pt");
            }
            GLUE_VAL => {
                let g = self.cur_glue;
                self.print_spec(&g, "pt");
            }
            _ => {
                let g = self.cur_glue;
                self.print_spec(&g, "mu");
            }
        }
        let s = self.end_new_string(ns);
        Ok(Self::str_toks(&s))
    }

    pub fn ins_the_toks(&mut self) -> R<()> {
        let toks = self.the_toks()?;
        self.ins_list(toks)
    }

    pub fn scan_general_text(&mut self) -> R<Vec<Token>> {
        let s = self.scanner_status;
        let w = self.warning_index;
        let saved_def = std::mem::replace(&mut self.def_buf, Vec::with_capacity(TOKEN_LIST_ROOM));
        self.scanner_status = ScannerStatus::Absorbing;
        self.warning_index = self.cur_cs;
        self.scan_left_brace()?;
        let mut unbalance = 1;
        loop {
            self.get_token()?;
            if is_char(self.cur_tok, Cmd::LEFT_BRACE) {
                unbalance += 1;
            } else if is_char(self.cur_tok, Cmd::RIGHT_BRACE) {
                unbalance -= 1;
                if unbalance == 0 {
                    break;
                }
            }
            self.def_buf.push(self.cur_tok);
        }
        let toks = std::mem::replace(&mut self.def_buf, saved_def);
        self.scanner_status = s;
        self.warning_index = w;
        Ok(toks)
    }

    fn expand_for_toks(&mut self) -> R<()> {
        loop {
            self.get_next()?;
            if self.cur_cmd >= Cmd::CALL
                && let Some(cs) = self.cur_cs
                && let Meaning::Macro(m) = self.st.eqtb.meaning(cs)
                && m.flags.protected()
            {
                self.cur_cmd = Cmd::RELAX;
                self.cur_chr = codes::NO_EXPAND_FLAG;
            }
            if self.cur_cmd <= Cmd::MAX_COMMAND {
                break;
            }
            if self.cur_cmd != Cmd::THE {
                self.expand()?;
            } else {
                let toks = self.the_toks()?;
                self.def_buf.extend_from_slice(&toks);
            }
        }
        self.x_token()
    }

    pub fn scan_toks(&mut self, macro_def: bool, xpand: bool) -> R<(Vec<Token>, usize)> {
        self.scanner_status = if macro_def { ScannerStatus::Defining } else { ScannerStatus::Absorbing };
        self.warning_index = self.cur_cs;
        self.def_buf.clear();
        self.def_buf.reserve(TOKEN_LIST_ROOM);
        let mut hash_brace: Option<Token> = None;
        let mut t = b'0' as u32;
        let mut body_start = 0;
        'found: {
            if macro_def {
                'done: {
                    loop {
                        self.get_token()?;
                        if is_char(self.cur_tok, Cmd::LEFT_BRACE) || is_char(self.cur_tok, Cmd::RIGHT_BRACE) {
                            break;
                        }
                        if self.cur_cmd == Cmd::MAC_PARAM {
                            let s = Token::char(Cmd::MATCH, self.cur_chr);
                            self.get_token()?;
                            if is_char(self.cur_tok, Cmd::LEFT_BRACE) {
                                hash_brace = Some(self.cur_tok);
                                self.def_buf.push(self.cur_tok);
                                self.def_buf.push(Token::char(Cmd::END_MATCH, 0));
                                body_start = self.def_buf.len();
                                break 'done;
                            }
                            if t == b'9' as u32 {
                                self.print_err("You already have nine parameters");
                                self.help(&[
                                    "I'm going to ignore the # sign you just used,",
                                    "as well as the token that followed it.",
                                ]);
                                self.error()?;
                                continue;
                            }
                            t += 1;
                            if self.cur_tok != Token::char(Cmd::OTHER_CHAR, t) {
                                self.print_err("Parameters must be numbered consecutively");
                                self.help(&[
                                    "I've inserted the digit you should have used after the #.",
                                    "Type `1' to delete what you did use.",
                                ]);
                                self.back_error()?;
                            }
                            self.cur_tok = s;
                        }
                        self.def_buf.push(self.cur_tok);
                    }
                    self.def_buf.push(Token::char(Cmd::END_MATCH, 0));
                    body_start = self.def_buf.len();
                    if self.cur_cmd == Cmd::RIGHT_BRACE {
                        self.print_err("Missing { inserted");
                        self.align_state += 1;
                        self.help(&[
                            "Where was the left brace? You said something like `\\def\\a}',",
                            "which I'm going to interpret as `\\def\\a{}'.",
                        ]);
                        self.error()?;
                        break 'found;
                    }
                }
            } else {
                self.scan_left_brace()?;
            }
            let mut unbalance = 1;
            loop {
                if xpand {
                    self.expand_for_toks()?;
                } else {
                    self.get_token()?;
                }
                if is_char(self.cur_tok, Cmd::LEFT_BRACE) {
                    unbalance += 1;
                } else if is_char(self.cur_tok, Cmd::RIGHT_BRACE) {
                    unbalance -= 1;
                    if unbalance == 0 {
                        break 'found;
                    }
                } else if self.cur_cmd == Cmd::MAC_PARAM && macro_def {
                    let s = self.cur_tok;
                    if xpand {
                        self.get_x_token()?;
                    } else {
                        self.get_token()?;
                    }
                    if self.cur_cmd != Cmd::MAC_PARAM {
                        let ct = self.cur_tok;
                        if !is_char(ct, Cmd::OTHER_CHAR) || ct.chr() <= b'0' as u32 || ct.chr() > t {
                            self.print_err("Illegal parameter number in definition of ");
                            if let Some(w) = self.warning_index {
                                self.sprint_cs(w);
                            }
                            self.help(&[
                                "You meant to type ## instead of #, right?",
                                "Or maybe a } was forgotten somewhere earlier, and things",
                                "are all screwed up? I'm going to assume that you meant ##.",
                            ]);
                            self.back_error()?;
                            self.cur_tok = s;
                        } else {
                            self.cur_tok = Token::char(Cmd::OUT_PARAM, self.cur_chr - b'0' as u32);
                        }
                    }
                }
                self.def_buf.push(self.cur_tok);
            }
        }
        self.scanner_status = ScannerStatus::Normal;
        if let Some(h) = hash_brace {
            self.def_buf.push(h);
        }
        Ok((std::mem::take(&mut self.def_buf), body_start))
    }

    pub fn conv_toks(&mut self) -> R<()> {
        let c = self.cur_chr;
        if matches!(
            c,
            codes::UNIFORM_DEVIATE_CODE
                | codes::NORMAL_DEVIATE_CODE
                | codes::PDF_MATCH_CODE
                | codes::PDF_LAST_MATCH_CODE
                | codes::PDF_FILE_MOD_DATE_CODE
        ) {
            self.segments.uses(Uses::OUTSIDE);
        }
        if matches!(c, codes::PDF_MDFIVE_SUM_CODE | codes::PDF_FILE_SIZE_CODE | codes::PDF_FILE_DUMP_CODE) {
            self.uses_text_of_files();
        }
        if let Some(text) = self.pdf_convert(c)? {
            self.segments.uses(Uses::OUTSIDE);
            return self.ins_list(Self::str_toks(&text));
        }
        match c {
            codes::NUMBER_CODE | codes::ROMAN_NUMERAL_CODE | codes::UNIFORM_DEVIATE_CODE => self.scan_int()?,
            codes::STRING_CODE | codes::MEANING_CODE => {
                let s = self.scanner_status;
                self.scanner_status = ScannerStatus::Normal;
                self.get_token()?;
                self.scanner_status = s;
            }
            codes::FONT_NAME_CODE | codes::PDF_FONT_SIZE_CODE => self.scan_font_ident()?,
            codes::EXPANDED_CODE => {
                let s = self.scanner_status;
                let w = self.warning_index;
                let saved = std::mem::take(&mut self.def_buf);
                let (toks, _) = self.scan_pdf_ext_toks()?;
                self.def_buf = saved;
                self.warning_index = w;
                self.scanner_status = s;
                return self.ins_list(toks);
            }
            codes::PDF_STRCMP_CODE => {
                let s = self.scanner_status;
                let w = self.warning_index;
                let saved = std::mem::take(&mut self.def_buf);
                let a = self.scan_pdf_ext_string()?;
                let b = self.scan_pdf_ext_string()?;
                self.def_buf = saved;
                self.warning_index = w;
                self.scanner_status = s;
                self.cur_val = match a.cmp(&b) {
                    std::cmp::Ordering::Less => -1,
                    std::cmp::Ordering::Equal => 0,
                    std::cmp::Ordering::Greater => 1,
                };
            }
            codes::PDF_MATCH_CODE => {
                let s = self.scanner_status;
                let w = self.warning_index;
                let saved = std::mem::take(&mut self.def_buf);
                let icase = self.scan_keyword("icase")?;
                let mut subcount = -1;
                if self.scan_keyword("subcount")? {
                    self.scan_int()?;
                    subcount = self.cur_val;
                }
                let pattern = self.scan_pdf_ext_string()?;
                let subject = self.scan_pdf_ext_string()?;
                self.def_buf = saved;
                self.warning_index = w;
                self.scanner_status = s;
                let (result, warning) =
                    crate::pdfstr::match_strings(&mut self.last_match, &pattern, &subject, subcount, icase);
                if let Some(warning) = warning {
                    self.pdftex_warn(&warning);
                }
                return self.ins_list(Self::str_toks(&result.bytes().map(u32::from).collect::<Vec<_>>()));
            }
            codes::PDF_LAST_MATCH_CODE => {
                self.scan_int()?;
                if self.cur_val < 0 {
                    self.print_err("Bad match number");
                    self.help(&["Since I expected zero or a positive number,", "I changed this one to zero."]);
                    let v = self.cur_val;
                    self.int_error(v)?;
                    self.cur_val = 0;
                }
                let out = crate::pdfstr::get_match(&self.last_match, self.cur_val);
                return self.ins_list(Self::str_toks(&out));
            }
            codes::PDF_CREATION_DATE_CODE => {
                let d = Self::str_toks(&self.creation_date().chars().map(|c| c as u32).collect::<Vec<_>>());
                return self.ins_list(d);
            }
            codes::PDF_ESCAPE_STRING_CODE
            | codes::PDF_ESCAPE_NAME_CODE
            | codes::PDF_ESCAPE_HEX_CODE
            | codes::PDF_UNESCAPE_HEX_CODE
            | codes::PDF_MDFIVE_SUM_CODE
            | codes::PDF_FILE_SIZE_CODE
            | codes::PDF_FILE_MOD_DATE_CODE => {
                let s = self.scanner_status;
                let w = self.warning_index;
                let saved = std::mem::take(&mut self.def_buf);
                let file = c == codes::PDF_MDFIVE_SUM_CODE && self.scan_keyword("file")?;
                let arg = self.scan_pdf_ext_string()?;
                self.def_buf = saved;
                self.warning_index = w;
                self.scanner_status = s;
                let out = crate::pdfstr::convert(c, &arg, file, &self.fs);
                return self.ins_list(Self::str_toks(&out));
            }
            codes::JOB_NAME_CODE => {
                if self.job_name.is_none() {
                    self.open_log_file();
                }
            }
            codes::LEFT_MARGIN_KERN_CODE | codes::RIGHT_MARGIN_KERN_CODE => {
                self.scan_register_num()?;
                let b = self.st.eqtb.box_register(self.cur_val).clone();
                let Some(b) = b.filter(|b| b.kind == crate::node::BoxKind::H) else {
                    return Err(self.pdf_error("marginkern", "a non-empty hbox expected"));
                };
                let kern = crate::hz::margin_kern_of(&b.list, c == codes::LEFT_MARGIN_KERN_CODE);
                let ns = self.begin_new_string();
                match kern {
                    Some(w) => self.print_scaled(w),
                    None => self.print_char(b'0' as u32),
                }
                self.print_raw("pt");
                let s = self.end_new_string(ns);
                return self.ins_list(Self::str_toks(&s));
            }
            codes::PDF_FILE_DUMP_CODE => {
                let s = self.scanner_status;
                let w = self.warning_index;
                let saved = std::mem::take(&mut self.def_buf);
                let offset =
                    self.scan_dump_bound("offset", "Bad file offset", "A file offset must be between 0 and 2^{31}-1,")?;
                let length =
                    self.scan_dump_bound("length", "Bad dump length", "A dump length must be between 0 and 2^{31}-1,")?;
                let arg = self.scan_pdf_ext_string()?;
                self.def_buf = saved;
                self.warning_index = w;
                self.scanner_status = s;
                let name: String = arg.iter().filter_map(|&c| char::from_u32(c)).collect();
                let data = if length == 0 {
                    None
                } else {
                    self.fs.find(&name).and_then(|f| self.fs.read(&f)).map(|text| text.bytes())
                };
                let data = data.unwrap_or_else(|| std::rc::Rc::from(&[][..]));
                let start = (offset as usize).min(data.len());
                let end = start.saturating_add(length as usize).min(data.len());
                let bytes = &data[start..end];
                let hex: Vec<u32> = bytes.iter().flat_map(|b| format!("{b:02X}").into_bytes()).map(u32::from).collect();
                return self.ins_list(Self::str_toks(&hex));
            }
            _ => {}
        }
        let ns = self.begin_new_string();
        match c {
            codes::NUMBER_CODE => self.print_int(self.cur_val),
            codes::ROMAN_NUMERAL_CODE => self.print_roman_int(self.cur_val),
            codes::STRING_CODE => match self.cur_cs {
                Some(cs) => self.sprint_cs(cs),
                None => self.print_char(self.cur_chr),
            },
            codes::MEANING_CODE => {
                let m = self.meaning_of_cur();
                self.print_meaning_of(&m);
            }
            codes::FONT_NAME_CODE => {
                let f = self.cur_val as u32;
                let name = self.fonts[f as usize].name.clone();
                for ch in name.chars() {
                    self.print(ch as u32);
                }
                let (size, dsize) = (self.fonts[f as usize].size, self.fonts[f as usize].dsize);
                if size != dsize {
                    self.print_raw(" at ");
                    self.print_scaled(size);
                    self.print_raw("pt");
                }
            }
            codes::ETEX_REVISION_CODE => self.print_raw(".6"),
            codes::PDFTEX_REVISION_CODE => self.print_raw("27"),
            codes::PDFTEX_BANNER_CODE => {
                let b = self.banner();
                self.print_raw(&b);
            }
            codes::PDF_FONT_SIZE_CODE => {
                let s = self.fonts[self.cur_val as usize].size;
                self.print_scaled(s);
                self.print_raw("pt");
            }
            codes::PDF_STRCMP_CODE => self.print_int(self.cur_val),
            codes::UNIFORM_DEVIATE_CODE => {
                let v = self.unif_rand(self.cur_val);
                self.print_int(v);
            }
            codes::NORMAL_DEVIATE_CODE => {
                let v = self.norm_rand();
                self.print_int(v);
            }
            codes::JOB_NAME_CODE => {
                let j = self.job_name.clone().unwrap_or_default();
                for ch in j.chars() {
                    self.print(ch as u32);
                }
            }
            _ => {}
        }
        let s = self.end_new_string(ns);
        self.ins_list(Self::str_toks(&s))
    }

    fn scan_dump_bound(&mut self, keyword: &str, err: &str, help: &'static str) -> R<i32> {
        self.cur_val = 0;
        if self.scan_keyword(keyword)? {
            self.scan_int()?;
            if self.cur_val < 0 {
                self.print_err(err);
                self.help(&[help, "I changed this one to zero."]);
                let v = self.cur_val;
                self.int_error(v)?;
                self.cur_val = 0;
            }
        }
        Ok(self.cur_val)
    }

    pub fn scan_pdf_ext_toks(&mut self) -> R<(Vec<Token>, usize)> {
        self.scan_toks(false, true)
    }

    pub fn scan_pdf_ext_string(&mut self) -> R<Vec<u32>> {
        let (toks, _) = self.scan_pdf_ext_toks()?;
        let ns = self.begin_new_string();
        self.token_show(&toks);
        Ok(self.end_new_string(ns))
    }

    pub fn read_toks(&mut self, n: i32, r: crate::token::CsId, j: u32) -> R<TokList> {
        use crate::input::{FileName, LineState, Source};
        self.scanner_status = ScannerStatus::Defining;
        self.warning_index = Some(r);
        self.def_buf.clear();
        self.def_buf.push(Token::char(Cmd::END_MATCH, 0));
        let m = if !(0..=15).contains(&n) { 16 } else { n as usize };
        let s = self.align_state;
        self.align_state = 1_000_000;
        loop {
            self.uses_text_of_files();
            self.uses_read_stream(m, true);
            self.note_text_of_read_stream(m);
            self.note_first_read(m);
            self.begin_file_reading(FileName::Read(m as u8 + 1), Source::None)?;
            let mut line = Vec::new();
            match &mut self.read_files[m] {
                None => {
                    if self.interaction > crate::engine::Interaction::Nonstop {
                        if n < 0 {
                            return Err(self.prompt_input(""));
                        }
                        self.print_ln();
                        self.sprint_cs(r);
                        return Err(self.prompt_input("="));
                    }
                    if let crate::input::InputLevel::File(f) = &mut self.cur {
                        f.limit = -1;
                    }
                    return Err(self.fatal_error("*** (cannot \\read from terminal in nonstop modes)"));
                }
                Some(rf) => {
                    let got = rf.place.next_line(&mut line);
                    if !got {
                        self.read_files[m] = None;
                        if self.align_state != 1_000_000 {
                            self.runaway();
                            self.print_err("File ended within ");
                            self.print_esc("read");
                            self.help(&["This \\read has unbalanced braces."]);
                            self.align_state = 1_000_000;
                            self.error()?;
                        }
                    }
                }
            }
            let elc = self.int_par(codes::END_LINE_CHAR_CODE);
            let inactive = !(0..=255).contains(&elc);
            if let crate::input::InputLevel::File(f) = &mut self.cur {
                f.buf = line;
                Self::firm_up_line(f, elc, inactive);
                f.state = LineState::NewLine;
            }
            if j == 1 {
                if let crate::input::InputLevel::File(f) = &mut self.cur {
                    while (f.loc as isize) <= f.limit {
                        let c = f.buf[f.loc];
                        f.loc += 1;
                        self.def_buf.push(if c == b' ' as u32 { SPACE_TOKEN } else { Token::char(Cmd::OTHER_CHAR, c) });
                    }
                }
            } else {
                loop {
                    self.get_token()?;
                    if self.cur_tok == Token(0) {
                        break;
                    }
                    if self.align_state < 1_000_000 {
                        loop {
                            self.get_token()?;
                            if self.cur_tok == Token(0) {
                                break;
                            }
                        }
                        self.align_state = 1_000_000;
                        break;
                    }
                    self.def_buf.push(self.cur_tok);
                }
            }
            self.end_file_reading();
            if self.align_state == 1_000_000 {
                break;
            }
        }
        self.scanner_status = ScannerStatus::Normal;
        self.align_state = s;
        Ok(TokList::new(std::mem::take(&mut self.def_buf)))
    }
}
