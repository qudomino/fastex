use crate::arith::{Arith, ext_xn_over_d};
use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::font::{FONT_MAX, FONT_MEM_SIZE, Font, Letterspace};
use crate::hash::h3;
use crate::node::{DiscNode, Node};
use crate::segments::Uses;
use crate::state::{FontCharCodeKind, FontDefaults, FontExpansionField, LEVEL_ONE, Loc, Meaning};
use crate::tfm::{CharTag, STOP_FLAG};
use std::rc::Rc;

pub const LEFT_SIDE: u8 = 0;
pub const RIGHT_SIDE: u8 = 1;
pub const NON_EXISTENT_PATH: &str = "///...";

const EXPANDED_FONT_KEY: u64 = 0x6578_7061_6e64_6564;
const COPIED_FONT_KEY: u64 = 0x636f_7069_6564_666e;

pub fn divide_scaled(s: i32, m: i32) -> Result<i32, &'static str> {
    let mut sign = 1;
    let (mut s, mut m) = (s as i64, m as i64);
    if s < 0 {
        sign = -sign;
        s = -s;
    }
    if m < 0 {
        sign = -sign;
        m = -m;
    }
    if m == 0 {
        return Err("divided by zero");
    }
    if m >= (i32::MAX / 10) as i64 {
        return Err("number too big");
    }
    let mut q = s / m;
    let mut r = s % m;
    for _ in 0..3 {
        q = 10 * q + (10 * r) / m;
        r = (10 * r) % m;
    }
    if 2 * r >= m {
        q += 1;
    }
    Ok(sign * q as i32)
}

pub fn fix_int(v: i32, min: i32, max: i32) -> i32 {
    v.clamp(min, max)
}

impl Engine {
    pub fn font_expansion(&self, f: usize, field: FontExpansionField) -> i32 {
        self.st.eqtb.font_expansion(f, field)
    }

    fn set_font_expansion(&mut self, f: usize, field: FontExpansionField, v: i32) {
        self.st.write(Loc::FontExpansion(f as u16, field), v, LEVEL_ONE);
    }

    pub fn font_char_code(&self, f: u32, kind: FontCharCodeKind, c: u32) -> i32 {
        let owner = self.font_expansion(f as usize, FontExpansionField::CodesOf) as usize;
        self.st.eqtb.font_char_code(owner, kind, c as u8)
    }

    fn set_font_char_code(&mut self, f: usize, kind: FontCharCodeKind, c: u32, v: i32) {
        let owner = self.font_expansion(f, FontExpansionField::CodesOf);
        self.st.write(Loc::FontCharCode(owner as u16, kind, c as u8), v, LEVEL_ONE);
    }

    pub fn ef_code(&self, f: u32, c: u32) -> i32 {
        self.font_char_code(f, FontCharCodeKind::Ef, c)
    }

    pub fn font_quad(&self, f: u32) -> i32 {
        self.font_dimen(f as usize, codes::QUAD_CODE as usize)
    }

    pub fn font_stretch_font(&self, f: u32) -> u32 {
        self.font_expansion(f as usize, FontExpansionField::Stretch) as u32
    }

    pub fn font_shrink_font(&self, f: u32) -> u32 {
        self.font_expansion(f as usize, FontExpansionField::Shrink) as u32
    }

    pub fn font_expand_ratio(&self, f: u32) -> i32 {
        self.font_expansion(f as usize, FontExpansionField::ExpandRatio)
    }

    pub fn font_base_of_expansion(&self, f: u32) -> u32 {
        self.font_expansion(f as usize, FontExpansionField::BaseFont) as u32
    }

    fn is_valid_char(&self, f: usize, c: u32) -> bool {
        self.fonts[f].char_exists(c)
    }

    pub fn assign_font_int(&mut self, n: u32, f: usize) -> R<()> {
        if n == codes::NO_LIG_CODE {
            self.set_no_ligatures(f);
            return Ok(());
        }
        self.scan_char_num()?;
        let p = self.cur_val as u32;
        self.scan_optional_equals()?;
        self.scan_int()?;
        let v = self.cur_val;
        let (kind, v) = match n {
            codes::LP_CODE_BASE => (FontCharCodeKind::Lp, fix_int(v, -1000, 1000)),
            codes::RP_CODE_BASE => (FontCharCodeKind::Rp, fix_int(v, -1000, 1000)),
            codes::EF_CODE_BASE => (FontCharCodeKind::Ef, fix_int(v, 0, 1000)),
            codes::KN_BS_CODE_BASE => (FontCharCodeKind::KnBs, fix_int(v, -1000, 1000)),
            codes::ST_BS_CODE_BASE => (FontCharCodeKind::StBs, fix_int(v, -1000, 1000)),
            codes::SH_BS_CODE_BASE => (FontCharCodeKind::ShBs, fix_int(v, -1000, 1000)),
            codes::KN_BC_CODE_BASE => (FontCharCodeKind::KnBc, fix_int(v, -1000, 1000)),
            codes::KN_AC_CODE_BASE => (FontCharCodeKind::KnAc, fix_int(v, -1000, 1000)),
            _ => {
                self.set_tag_code(f, p, v);
                return Ok(());
            }
        };
        self.set_font_char_code(f, kind, p, v);
        Ok(())
    }

    pub fn fetch_font_int(&mut self, m: u32, f: usize) -> R<i32> {
        if m == codes::NO_LIG_CODE {
            return Ok(self.test_no_ligatures(f));
        }
        self.scan_char_num()?;
        let k = self.cur_val as u32;
        let kind = match m {
            codes::LP_CODE_BASE => FontCharCodeKind::Lp,
            codes::RP_CODE_BASE => FontCharCodeKind::Rp,
            codes::EF_CODE_BASE => FontCharCodeKind::Ef,
            codes::KN_BS_CODE_BASE => FontCharCodeKind::KnBs,
            codes::ST_BS_CODE_BASE => FontCharCodeKind::StBs,
            codes::SH_BS_CODE_BASE => FontCharCodeKind::ShBs,
            codes::KN_BC_CODE_BASE => FontCharCodeKind::KnBc,
            codes::KN_AC_CODE_BASE => FontCharCodeKind::KnAc,
            _ => return Ok(self.get_tag_code(f, k)),
        };
        Ok(self.font_char_code(f as u32, kind, k))
    }

    fn get_tag_code(&self, f: usize, c: u32) -> i32 {
        if !self.is_valid_char(f, c) {
            return -1;
        }
        match self.fonts[f].char_info(c).map(|i| i.tag) {
            Some(CharTag::Lig) => 1,
            Some(CharTag::List) => 2,
            Some(CharTag::Ext) => 4,
            _ => 0,
        }
    }

    fn test_no_ligatures(&self, f: usize) -> i32 {
        let font = &self.fonts[f];
        let lig = (font.bc..=font.ec).any(|c| font.char_info(c).is_some_and(|i| i.tag == CharTag::Lig));
        if lig { 0 } else { 1 }
    }

    fn remove_tag(&mut self, f: usize, c: u32) {
        let owner = self.fonts[f].char_info_of;
        self.st.write(Loc::FontCharCode(owner as u16, FontCharCodeKind::TagRemoved, c as u8), 1, LEVEL_ONE);
        for font in self.fonts.iter_mut().filter(|font| font.char_info_of == owner) {
            if font.loaded_tags.is_none() {
                font.loaded_tags = Some(font.chars.iter().map(|i| i.tag).collect());
            }
            if let Some(i) = font.chars.get_mut((c - font.bc) as usize) {
                i.tag = CharTag::None;
            }
        }
    }

    pub(crate) fn sync_removed_tags(&mut self) {
        for k in 0..self.fonts.len() {
            let Some(loaded) = self.fonts[k].loaded_tags.clone() else { continue };
            let owner = self.fonts[k].char_info_of;
            let bc = self.fonts[k].bc;
            for (i, tag) in loaded.iter().enumerate() {
                let removed =
                    self.st.eqtb.font_char_code(owner, FontCharCodeKind::TagRemoved, (bc as usize + i) as u8) != 0;
                self.fonts[k].chars[i].tag = if removed { CharTag::None } else { *tag };
            }
        }
    }

    fn set_tag_code(&mut self, f: usize, c: u32, i: i32) {
        if !self.is_valid_char(f, c) {
            return;
        }
        let mut fixed = fix_int(i, -7, 0).abs();
        let tag = self.fonts[f].char_info(c).map_or(CharTag::None, |i| i.tag);
        if fixed >= 4 {
            if tag == CharTag::Ext {
                self.remove_tag(f, c);
            }
            fixed -= 4;
        }
        if fixed >= 2 {
            if tag == CharTag::List {
                self.remove_tag(f, c);
            }
            fixed -= 2;
        }
        if fixed >= 1 && tag == CharTag::Lig {
            self.remove_tag(f, c);
        }
    }

    fn set_no_ligatures(&mut self, f: usize) {
        let (bc, ec) = (self.fonts[f].bc, self.fonts[f].ec);
        for c in bc..=ec {
            if self.fonts[f].char_info(c).is_some_and(|i| i.tag == CharTag::Lig) {
                self.remove_tag(f, c);
            }
        }
    }

    pub fn get_kern(&self, f: u32, lc: u32, rc: u32) -> i32 {
        let font = &self.fonts[f as usize];
        let Some(i) = font.in_range(lc) else { return 0 };
        if i.tag != CharTag::Lig {
            return 0;
        }
        let Some(mut k) = font.lig_kern_start(i) else { return 0 };
        loop {
            let j = font.lig_kern[k];
            if j.next as u32 == rc && j.skip <= STOP_FLAG && j.is_kern() {
                return font.char_kern(&j);
            }
            if j.skip == 0 {
                k += 1;
            } else {
                if j.skip >= STOP_FLAG {
                    return 0;
                }
                k += j.skip as usize + 1;
            }
        }
    }

    fn expand_font_name(&self, f: usize, e: i32) -> String {
        format!("{}{}{}", self.fonts[f].name, if e > 0 { "+" } else { "" }, e)
    }

    fn push_derived_font(&mut self, font: Font, defaults: FontDefaults, key: u64, f: usize, e: i32) -> R<usize> {
        if self.font_ptr() + 1 >= FONT_MAX {
            return Err(self.overflow("maximum internal font number (font_max)", FONT_MAX));
        }
        if font.mem_base + font.mem_words >= FONT_MEM_SIZE {
            return Err(self.overflow("number of words of font memory (font_mem_size)", FONT_MEM_SIZE));
        }
        let content = h3(key, f as u64, e as u32 as u64);
        self.segments.uses(Uses::OUTSIDE);
        let k = self.st.load_font(defaults, content);
        debug_assert_eq!(k, self.fonts.len());
        self.fonts.push(font);
        Ok(k)
    }

    fn current_font_defaults(&self, f: usize) -> FontDefaults {
        let count = self.font_param_count(f);
        FontDefaults {
            params: (0..=count).map(|n| if n == 0 { 0 } else { self.font_dimen(f, n) }).collect::<Vec<_>>().into(),
            hyphen_char: self.hyphen_char(f),
            skew_char: self.skew_char(f),
            id_text: self.font_id_text(f),
        }
    }

    fn auto_expand_font(&mut self, f: usize, e: i32) -> R<usize> {
        let mut font = self.fonts[f].clone();
        let nk = font.kerns.len();
        let words = font.width_count + font.italic_count + nk;
        font.mem_base = self.fmem_ptr();
        font.mem_words = words;
        font.loaded_params = self.font_param_count(f);
        font.name = self.expand_font_name(f, e);
        font.check = [0; 4];
        font.glue = None;
        font.id_cs = None;
        font.letterspace = None;
        for i in &mut font.chars {
            i.width = self.ar.round_xn_over_d(i.width, 1000 + e, 1000);
            i.italic = self.ar.round_xn_over_d(i.italic, 1000 + e, 1000);
        }
        for k in &mut font.kerns {
            *k = self.ar.round_xn_over_d(*k, 1000 + e, 1000);
        }
        let defaults = self.current_font_defaults(f);
        self.push_derived_font(font, defaults, EXPANDED_FONT_KEY, f, e)
    }

    fn copy_expand_params(&mut self, k: usize, f: usize, e: i32) {
        use FontExpansionField::*;
        self.set_font_expansion(k, ExpandRatio, e);
        let step = self.font_expansion(f, Step);
        self.set_font_expansion(k, Step, step);
        let auto = self.font_expansion(f, AutoExpand);
        self.set_font_expansion(k, AutoExpand, auto);
        self.set_font_expansion(k, BaseFont, f as i32);
        let codes = self.font_expansion(f, CodesOf);
        self.set_font_expansion(k, CodesOf, codes);
    }

    fn tfm_lookup(&self, s: &str, size: i32) -> usize {
        (1..self.fonts.len())
            .find(|&k| self.fonts[k].area != NON_EXISTENT_PATH && self.fonts[k].name == s && self.fonts[k].size == size)
            .unwrap_or(0)
    }

    fn load_expand_font(&mut self, f: usize, e: i32) -> R<usize> {
        let s = self.expand_font_name(f, e);
        let size = self.fonts[f].size;
        let mut k = self.tfm_lookup(&s, size);
        if k == 0 {
            k = if self.font_expansion(f, FontExpansionField::AutoExpand) != 0 {
                self.auto_expand_font(f, e)?
            } else {
                let null_cs = self.cs.null_cs();
                self.read_font_info(null_cs, &s, "", size)?
            };
        }
        if k != 0 {
            self.copy_expand_params(k, f, e);
        }
        Ok(k)
    }

    fn fix_expand_value(&mut self, f: usize, e: i32) -> i32 {
        if e == 0 {
            return 0;
        }
        let neg = e < 0;
        let mut e = e.abs();
        let max_expand = if neg {
            -self.font_expand_ratio(self.font_shrink_font(f as u32))
        } else {
            self.font_expand_ratio(self.font_stretch_font(f as u32))
        };
        if e > max_expand {
            e = max_expand;
        } else {
            let step = self.font_expansion(f, FontExpansionField::Step);
            if e % step > 0 {
                e = step * self.ar.round_xn_over_d(e, 1, step);
            }
        }
        if neg { -e } else { e }
    }

    fn get_expand_font(&mut self, f: usize, e: i32) -> R<usize> {
        use FontExpansionField::NextExpanded;
        let mut k = self.font_expansion(f, NextExpanded) as usize;
        while k != 0 {
            if self.font_expand_ratio(k as u32) == e {
                return Ok(k);
            }
            k = self.font_expansion(k, NextExpanded) as usize;
        }
        let k = self.load_expand_font(f, e)?;
        let next = self.font_expansion(f, NextExpanded);
        self.set_font_expansion(k, NextExpanded, next);
        self.set_font_expansion(f, NextExpanded, k as i32);
        Ok(k)
    }

    fn expand_font(&mut self, f: usize, e: i32) -> R<usize> {
        if e == 0 {
            return Ok(f);
        }
        let e = self.fix_expand_value(f, e);
        if e == 0 {
            return Ok(f);
        }
        if self.font_expansion(f, FontExpansionField::NextExpanded) == 0 {
            return Err(self.pdf_error("font expansion", "uninitialized pdf_font_elink"));
        }
        self.get_expand_font(f, e)
    }

    fn set_expand_params(
        &mut self,
        f: usize,
        auto: bool,
        stretch_limit: i32,
        shrink_limit: i32,
        step: i32,
        ratio: i32,
    ) -> R<()> {
        use FontExpansionField::*;
        self.set_font_expansion(f, Step, step);
        self.set_font_expansion(f, AutoExpand, auto as i32);
        if stretch_limit > 0 {
            let k = self.get_expand_font(f, stretch_limit)?;
            self.set_font_expansion(f, Stretch, k as i32);
        }
        if shrink_limit > 0 {
            let k = self.get_expand_font(f, -shrink_limit)?;
            self.set_font_expansion(f, Shrink, k as i32);
        }
        if ratio != 0 {
            self.set_font_expansion(f, ExpandRatio, ratio);
        }
        Ok(())
    }

    fn vf_expand_local_fonts(&mut self, f: usize) -> R<()> {
        let Some(lf) = self.fonts[f].letterspace.map(|l| l.base) else { return Ok(()) };
        let auto = self.font_expansion(f, FontExpansionField::AutoExpand) != 0;
        let stretch = self.font_expand_ratio(self.font_stretch_font(f as u32));
        let shrink = -self.font_expand_ratio(self.font_shrink_font(f as u32));
        let step = self.font_expansion(f, FontExpansionField::Step);
        let ratio = self.font_expand_ratio(f as u32);
        self.set_expand_params(lf, auto, stretch, shrink, step, ratio)?;
        self.vf_expand_local_fonts(lf)
    }

    pub fn read_expand_font(&mut self) -> R<()> {
        use FontExpansionField::*;
        self.scan_font_ident()?;
        let f = self.cur_val as usize;
        if f == 0 {
            return Err(self.pdf_error("font expansion", "invalid font identifier"));
        }
        if self.font_expansion(f, BaseFont) != 0 {
            return Err(self.pdf_error(
                "font expansion",
                "\\pdffontexpand cannot be used this way (the base font has been expanded)",
            ));
        }
        self.scan_optional_equals()?;
        self.scan_int()?;
        let mut stretch_limit = fix_int(self.cur_val, 0, 1000);
        self.scan_int()?;
        let mut shrink_limit = fix_int(self.cur_val, 0, 500);
        self.scan_int()?;
        let step = fix_int(self.cur_val, 0, 100);
        if step == 0 {
            return Err(self.pdf_error("font expansion", "invalid step"));
        }
        stretch_limit -= stretch_limit % step;
        if stretch_limit < 0 {
            stretch_limit = 0;
        }
        shrink_limit -= shrink_limit % step;
        if shrink_limit < 0 {
            shrink_limit = 0;
        }
        if stretch_limit == 0 && shrink_limit == 0 {
            return Err(self.pdf_error("font expansion", "invalid limit(s)"));
        }
        let mut auto = false;
        if self.scan_keyword("autoexpand")? {
            auto = true;
            self.get_x_token()?;
            if self.cur_cmd != Cmd::SPACER {
                self.back_input()?;
            }
        }
        if self.font_expand_ratio(f as u32) != 0 {
            return Err(self
                .pdf_error("font expansion", "this font has been expanded by another font so it cannot be used now"));
        }
        if self.font_expansion(f, Step) != 0 {
            if self.font_expansion(f, Step) != step {
                return Err(self.pdf_error("font expansion", "font has been expanded with different expansion step"));
            }
            let sf = self.font_stretch_font(f as u32);
            if (sf == 0 && stretch_limit != 0) || (sf != 0 && self.font_expand_ratio(sf) != stretch_limit) {
                return Err(self.pdf_error("font expansion", "font has been expanded with different stretch limit"));
            }
            let hf = self.font_shrink_font(f as u32);
            if (hf == 0 && shrink_limit != 0) || (hf != 0 && -self.font_expand_ratio(hf) != shrink_limit) {
                return Err(self.pdf_error("font expansion", "font has been expanded with different shrink limit"));
            }
            if (self.font_expansion(f, AutoExpand) != 0) != auto {
                return Err(
                    self.pdf_error("font expansion", "font has been expanded with different auto expansion value")
                );
            }
        } else {
            self.set_expand_params(f, auto, stretch_limit, shrink_limit, step, 0)?;
            if self.fonts[f].letterspace.is_some() {
                self.vf_expand_local_fonts(f)?;
            }
        }
        Ok(())
    }

    pub fn subst_font(&mut self, f: u32, c: u32, ex_ratio: i32) -> R<u32> {
        let ef = self.ef_code(f, c);
        if ef == 0 {
            return Ok(f);
        }
        let (stretch, shrink) = (self.font_stretch_font(f), self.font_shrink_font(f));
        let target = if stretch != 0 && ex_ratio > 0 {
            ext_xn_over_d(ex_ratio * ef, self.font_expand_ratio(stretch), 1_000_000)
        } else if shrink != 0 && ex_ratio < 0 {
            ext_xn_over_d(ex_ratio * ef, -self.font_expand_ratio(shrink), 1_000_000)
        } else {
            return Ok(f);
        };
        Ok(self.expand_font(f as usize, target)? as u32)
    }

    pub fn do_subst_font(&mut self, n: &mut Node, ex_ratio: i32) -> R<()> {
        match n {
            Node::Disc(d) => {
                if d.pre.iter().chain(d.post.iter()).any(|s| matches!(s, Node::Char { .. } | Node::Ligature(_))) {
                    let dm: &mut DiscNode = Rc::make_mut(d);
                    for s in dm.pre.iter_mut().chain(dm.post.iter_mut()) {
                        if matches!(s, Node::Char { .. } | Node::Ligature(_)) {
                            self.do_subst_font(s, ex_ratio)?;
                        }
                    }
                }
                Ok(())
            }
            Node::Char { font, c, .. } => {
                *font = self.subst_font(*font, *c, ex_ratio)?;
                Ok(())
            }
            Node::Ligature(l) => {
                let k = self.subst_font(l.font, l.c, ex_ratio)?;
                if k != l.font {
                    Rc::make_mut(l).font = k;
                }
                Ok(())
            }
            _ => Err(self.pdf_error("font expansion", "invalid node type")),
        }
    }

    pub fn char_stretch(&self, f: u32, c: u32) -> i32 {
        let k = self.font_stretch_font(f);
        let ef = self.ef_code(f, c);
        if k == 0 || ef <= 0 {
            return 0;
        }
        let dw = self.char_width(k, c) - self.char_width(f, c);
        if dw > 0 { Arith::default().round_xn_over_d(dw, ef, 1000) } else { 0 }
    }

    pub fn char_shrink(&self, f: u32, c: u32) -> i32 {
        let k = self.font_shrink_font(f);
        let ef = self.ef_code(f, c);
        if k == 0 || ef <= 0 {
            return 0;
        }
        let dw = self.char_width(f, c) - self.char_width(k, c);
        if dw > 0 { Arith::default().round_xn_over_d(dw, ef, 1000) } else { 0 }
    }

    pub fn kern_stretch(&self, l: (u32, u32), width: i32, r: (u32, u32)) -> i32 {
        let (lf, lc) = l;
        let (rf, rc) = r;
        if lf != rf || self.font_stretch_font(lf) == 0 {
            return 0;
        }
        let d = self.get_kern(self.font_stretch_font(lf), lc, rc);
        Arith::default().round_xn_over_d(d - width, self.ef_code(lf, lc), 1000)
    }

    pub fn kern_shrink(&self, l: (u32, u32), width: i32, r: (u32, u32)) -> i32 {
        let (lf, lc) = l;
        let (rf, rc) = r;
        if lf != rf || self.font_shrink_font(lf) == 0 {
            return 0;
        }
        let d = self.get_kern(self.font_shrink_font(lf), lc, rc);
        Arith::default().round_xn_over_d(width - d, self.ef_code(lf, lc), 1000)
    }

    pub fn char_pw(&mut self, ch: Option<(u32, u32)>, side: u8) -> i32 {
        let Some((f, c)) = ch else { return 0 };
        let code =
            self.font_char_code(f, if side == LEFT_SIDE { FontCharCodeKind::Lp } else { FontCharCodeKind::Rp }, c);
        if code == 0 {
            return 0;
        }
        let q = self.font_quad(f);
        self.ar.round_xn_over_d(q, code, 1000)
    }

    pub fn get_auto_kern(&mut self, f: u32, l: u32, r: u32) -> Option<Node> {
        let append = self.int_par(codes::PDF_APPEND_KERN_CODE);
        let prepend = self.int_par(codes::PDF_PREPEND_KERN_CODE);
        if append <= 0 && prepend <= 0 {
            return None;
        }
        let mut w = 0;
        if append > 0 && l < crate::tfm::NON_CHAR {
            let k = self.font_char_code(f, FontCharCodeKind::KnAc, l);
            if k != 0 {
                let q = self.font_quad(f);
                w = self.ar.round_xn_over_d(q, k, 1000);
            }
        }
        if prepend > 0 && r < crate::tfm::NON_CHAR {
            let k = self.font_char_code(f, FontCharCodeKind::KnBc, r);
            if k != 0 {
                let q = self.font_quad(f);
                w += self.ar.round_xn_over_d(q, k, 1000);
            }
        }
        (w != 0).then_some(Node::Kern { width: w, subtype: crate::node::AUTO_KERN })
    }

    pub fn adjust_interword_glue(&mut self, prev: Option<(u32, u32)>, g: &mut crate::node::GlueNode) {
        let Some((f, c)) = prev else { return };
        let kn = self.font_char_code(f, FontCharCodeKind::KnBs, c);
        let st = self.font_char_code(f, FontCharCodeKind::StBs, c);
        let sh = self.font_char_code(f, FontCharCodeKind::ShBs, c);
        if kn != 0 || st != 0 || sh != 0 {
            let q = self.font_quad(f);
            g.spec.width += self.ar.round_xn_over_d(q, kn, 1000);
            g.spec.stretch += self.ar.round_xn_over_d(q, st, 1000);
            g.spec.shrink += self.ar.round_xn_over_d(q, sh, 1000);
            g.is_zero_glue = false;
        }
    }

    pub fn new_letterspaced_font(&mut self, global: bool) -> R<()> {
        let (u, t) = self.begin_font_definition(global)?;
        self.scan_font_ident()?;
        let k = self.cur_val as usize;
        self.scan_int()?;
        let e = fix_int(self.cur_val, -1000, 1000);
        let f = self.letter_space_font(u, k, e)?;
        self.finish_derived_font_definition(u, t, f);
        Ok(())
    }

    fn finish_derived_font_definition(&mut self, u: crate::token::CsId, t: String, f: usize) {
        let level = self.st.eqtb.meaning_level(u);
        self.st.write(Loc::Meaning(u), Meaning::Simple(Cmd::SET_FONT, f as u32), level);
        if self.prov.enabled {
            self.note_assignment(Loc::Meaning(u), level);
        }
        let id = if f == 0 { self.frozen(crate::cs::Frozen::NullFont) } else { self.cs.font_id(f as u32, &t) };
        self.st.write(Loc::Meaning(id), Meaning::Simple(Cmd::SET_FONT, f as u32), LEVEL_ONE);
        if f != 0 {
            self.fonts[f].id_cs = Some(id);
        }
        self.st.write(Loc::FontIdText(f as u16), Rc::<str>::from(t), LEVEL_ONE);
    }

    fn letter_space_font(&mut self, u: crate::token::CsId, f: usize, e: i32) -> R<usize> {
        let (name, size) = (self.fonts[f].name.clone(), self.fonts[f].size);
        let k = self.read_font_info(u, &name, "", size)?;
        if self.scan_keyword("nolig")? {
            self.set_no_ligatures(k);
        }
        if self.font_quad(k as u32) == 0 && self.font_quad(f as u32) > 0 {
            let q = self.font_quad(f as u32);
            self.set_font_dimen(k, codes::QUAD_CODE as usize, q);
        }
        if self.font_quad(k as u32) == 0 {
            self.pdf_warning("\\letterspacefont", "font has zero em size (\\fontdimen6)", true, true);
        }
        let q = self.font_quad(k as u32);
        let delta = self.ar.round_xn_over_d(q, e, 1000);
        if k != 0 {
            let base_quad = self.font_quad(f as u32);
            let half = self.ar.round_xn_over_d(base_quad, e, 2000);
            let shift = letterspace_packet_move(half, self.fonts[f].size);
            let font = &mut self.fonts[k];
            for i in &mut font.chars {
                i.width += delta;
            }
            font.name = format!("{}{}{}ls", font.name, if e > 0 { "+" } else { "" }, e);
            font.letterspace = Some(Letterspace { base: f, shift });
        }
        Ok(k)
    }

    pub fn make_font_copy(&mut self, global: bool) -> R<()> {
        let (u, t) = self.begin_font_definition(global)?;
        self.scan_font_ident()?;
        let k = self.cur_val as usize;
        let f = self.copy_font_info(k)?;
        self.finish_derived_font_definition(u, t, f);
        Ok(())
    }

    fn copy_font_info(&mut self, f: usize) -> R<usize> {
        if self.font_expand_ratio(f as u32) != 0 || self.font_expansion(f, FontExpansionField::Step) != 0 {
            return Err(self.pdf_error("\\pdfcopyfont", "cannot copy an expanded font"));
        }
        if self.fonts[f].letterspace.is_some() {
            return Err(self.pdf_error("\\pdfcopyfont", "cannot copy a letterspaced font"));
        }
        let mut font = self.fonts[f].clone();
        let count = self.font_param_count(f);
        font.mem_base = self.fmem_ptr();
        font.mem_words = self.fonts[f].mem_words + (count - self.fonts[f].loaded_params) + self.fonts[f].bc as usize;
        font.loaded_params = count;
        font.area = NON_EXISTENT_PATH.to_string();
        font.check = [0; 4];
        font.id_cs = None;
        font.loaded_tags = None;
        let k = self.font_ptr() + 1;
        font.param_font = k;
        font.char_info_of = k;
        let defaults = self.current_font_defaults(f);
        self.push_derived_font(font, defaults, COPIED_FONT_KEY, f, 0)
    }
}

/// The movement `right` makes in the virtual font pdfTeX's `letter_space_font`
/// builds: `w` written as a fix_word relative to `size`, then read back by
/// `store_scaled_f`.
fn letterspace_packet_move(w: i32, size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    let mut z = size as i64;
    let mut alpha = 16i64;
    while z >= 0o40000000 {
        z /= 2;
        alpha += alpha;
    }
    let beta = 256 / alpha;
    let alpha = alpha * z;
    let (b0, w) = if w >= 0 { (0u8, w as i64) } else { (255u8, alpha + w as i64) };
    let mut r = w * beta;
    let b1 = r / z;
    r %= z;
    let b2 = if r == 0 {
        0
    } else {
        r *= 256;
        let b = r / z;
        r %= z;
        b
    };
    let b3 = if r == 0 { 0 } else { r * 256 / z };
    fastex_font::scale_fix_word(i32::from_be_bytes([b0, b1 as u8, b2 as u8, b3 as u8]), size)
}

fn char_of(n: &Node) -> Option<(u32, u32)> {
    match n {
        Node::Char { font, c, .. } => Some((*font, *c)),
        Node::Ligature(l) => Some((l.font, l.c)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct PrevChar {
    at: usize,
    ch: (u32, u32),
}

impl PrevChar {
    fn adjacent_to(prev: Option<PrevChar>, at: usize) -> Option<(u32, u32)> {
        prev.filter(|p| p.at + 1 == at).map(|p| p.ch)
    }
}

impl Engine {
    pub fn hpack_expanding(&mut self, list: Vec<Node>, w: i32) -> R<crate::node::BoxNode> {
        use crate::node::*;
        self.last_badness = 0;
        self.segments.packaged();
        let collecting = self.lists.adjust.is_some() || self.lists.pre_adjust.is_some();
        let mut kept: Vec<Node> = Vec::with_capacity(list.len());
        let (mut font_stretch, mut font_shrink) = (0i32, 0i32);
        let (mut h, mut d, mut x) = (0, 0, 0);
        let mut stretch = [0i32; 4];
        let mut shrink = [0i32; 4];
        let mut prev: Option<PrevChar> = None;
        let next_chars: Vec<Option<(u32, u32)>> =
            list.iter().skip(1).map(char_of).chain(std::iter::once(None)).collect();
        for (i, p) in list.into_iter().enumerate() {
            match p {
                Node::Adjust(a) if collecting => {
                    let target = if a.pre { &mut self.lists.pre_adjust } else { &mut self.lists.adjust };
                    target
                        .as_mut()
                        .expect("hpack moves adjustments only while collecting them")
                        .extend(a.list.iter().cloned());
                    continue;
                }
                Node::Ins(_) | Node::Mark(_) if collecting => {
                    self.lists
                        .adjust
                        .as_mut()
                        .expect("hpack moves insertions only while collecting adjustments")
                        .push(p);
                    continue;
                }
                _ => {}
            }
            match &p {
                Node::Char { .. } | Node::Ligature(_) => {
                    let (f, c) = char_of(&p).expect("a character or ligature");
                    prev = Some(PrevChar { at: kept.len(), ch: (f, c) });
                    font_stretch += self.char_stretch(f, c);
                    font_shrink += self.char_shrink(f, c);
                    if let Some(info) = self.font_char(f, c) {
                        x += info.width;
                        h = h.max(info.height);
                        d = d.max(info.depth);
                    }
                }
                Node::Kern { width, subtype } => {
                    if *subtype == NORMAL
                        && let (Some(l), Some(r)) = (PrevChar::adjacent_to(prev, kept.len()), next_chars[i])
                    {
                        font_stretch += self.kern_stretch(l, *width, r);
                        font_shrink += self.kern_shrink(l, *width, r);
                    }
                    x += width;
                }
                Node::MarginKern { width, side, font, c } => {
                    let f = *font;
                    let k = self.subst_font(f, *c, 1000)?;
                    if k != f {
                        font_stretch -= width + self.char_pw(Some((k, *c)), *side);
                    }
                    let k = self.subst_font(f, *c, -1000)?;
                    if k != f {
                        font_shrink -= width + self.char_pw(Some((k, *c)), *side);
                    }
                    x += width;
                }
                Node::Box(b) => {
                    x += b.width;
                    h = h.max(b.height - b.shift);
                    d = d.max(b.depth + b.shift);
                }
                Node::Unset(u) => {
                    x += u.width;
                    h = h.max(u.height);
                    d = d.max(u.depth);
                }
                Node::Rule { width, height, depth, .. } => {
                    x += width;
                    h = h.max(*height);
                    d = d.max(*depth);
                }
                Node::Glue(g) => {
                    x += g.spec.width;
                    stretch[g.spec.stretch_order as usize] += g.spec.stretch;
                    shrink[g.spec.shrink_order as usize] += g.spec.shrink;
                    if g.subtype >= A_LEADERS
                        && let Some(l) = &g.leader
                    {
                        let (lh, ld) = match &**l {
                            Node::Box(b) => (b.height, b.depth),
                            Node::Rule { height, depth, .. } => (*height, *depth),
                            _ => (0, 0),
                        };
                        h = h.max(lh);
                        d = d.max(ld);
                    }
                }
                Node::Math { width, .. } => x += width,
                n @ Node::Whatsit(_) => {
                    if let Some((ww, wh, wd)) = crate::pdfwhatsit::whatsit_size(n) {
                        x += ww;
                        h = h.max(wh);
                        d = d.max(wd);
                    }
                }
                _ => {}
            }
            kept.push(p);
        }
        let excess = w - x;
        let order = |t: &[i32; 4]| (1..4).rev().find(|&o| t[o] != 0).unwrap_or(0);
        let ratio = if excess > 0 && order(&stretch) == 0 && font_stretch > 0 {
            Some(divide_scaled(excess, font_stretch))
        } else if excess < 0 && order(&shrink) == 0 && font_shrink > 0 {
            Some(divide_scaled(excess, font_shrink))
        } else {
            None
        };
        let Some(ratio) = ratio else { return Ok(self.hpack(kept, w, crate::lists::EXACTLY)) };
        let ratio = match ratio {
            Ok(r) => r,
            Err(msg) => return Err(self.pdf_error("arithmetic", msg)),
        };
        let lr = self.hpack_lr_scan(&mut kept);
        let mut r = BoxNode::new(BoxKind::H, w, h, d, Vec::new());
        r.set_list(kept);
        self.hpack_lr_finish(&mut r, lr);
        if ratio == 0 {
            return Ok(r);
        }
        let ratio = fix_int(ratio, -1000, 1000);
        let mut list = std::mem::take(&mut r.list);
        self.substitute_expanded_fonts(&mut list, ratio)?;
        Ok(self.hpack(list, w, crate::lists::EXACTLY))
    }

    fn substitute_expanded_fonts(&mut self, list: &mut [Node], ratio: i32) -> R<()> {
        use crate::node::NORMAL;
        let mut prev: Option<PrevChar> = None;
        for i in 0..list.len() {
            let next = list.get(i + 1).and_then(char_of);
            match &mut list[i] {
                n @ (Node::Char { .. } | Node::Ligature(_)) => {
                    self.do_subst_font(n, ratio)?;
                    prev = Some(PrevChar { at: i, ch: char_of(n).expect("a character or ligature") });
                }
                Node::MarginKern { width, side, font, c } => {
                    *font = self.subst_font(*font, *c, ratio)?;
                    *width = -self.char_pw(Some((*font, *c)), *side);
                }
                Node::Kern { width, subtype } if *subtype == NORMAL => {
                    if let (Some(l), Some(r)) = (PrevChar::adjacent_to(prev, i), next) {
                        let k =
                            if ratio > 0 { self.kern_stretch(l, *width, r) } else { self.kern_shrink(l, *width, r) };
                        if k != 0 {
                            *width = self.get_kern(l.0, l.1, r.1);
                        }
                    }
                }
                n @ Node::Disc(_) => self.do_subst_font(n, ratio)?,
                _ => {}
            }
        }
        Ok(())
    }
}

pub const MAX_HLIST_STACK: usize = 512;

fn whatsit_is_skipable_at_margins(w: &crate::node::Whatsit) -> bool {
    use crate::node::Whatsit;
    match w {
        Whatsit::Open { .. }
        | Whatsit::Write { .. }
        | Whatsit::Close { .. }
        | Whatsit::Special { .. }
        | Whatsit::LateSpecial { .. }
        | Whatsit::Language { .. } => true,
        Whatsit::Pdf(p) => {
            !matches!(p, crate::pdfwhatsit::PdfNode::RefXImage { .. } | crate::pdfwhatsit::PdfNode::RefXForm { .. })
        }
    }
}

fn is_empty_hbox(n: &Node) -> bool {
    matches!(n, Node::Box(b) if b.kind == crate::node::BoxKind::H && b.width == 0 && b.height == 0 && b.depth == 0 && b.list.is_empty())
}

fn hlist_with_content(n: &Node) -> Option<&[Node]> {
    match n {
        Node::Box(b) if b.kind == crate::node::BoxKind::H && !b.list.is_empty() => Some(&b.list),
        _ => None,
    }
}

pub fn cp_skipable(n: &Node) -> bool {
    use crate::node::{AUTO_KERN, NORMAL};
    match n {
        Node::Ins(_) | Node::Mark(_) | Node::Adjust(_) | Node::Penalty(_) => true,
        Node::Whatsit(w) => whatsit_is_skipable_at_margins(w),
        Node::Disc(d) => d.pre.is_empty() && d.post.is_empty() && d.replace_count == 0,
        Node::Math { width, .. } => *width == 0,
        Node::Kern { width, subtype } => *width == 0 || *subtype == NORMAL || *subtype == AUTO_KERN,
        Node::Glue(g) => g.is_zero_glue,
        n => is_empty_hbox(n),
    }
}

pub fn protrusion_char(n: Option<&Node>) -> Option<(u32, u32)> {
    n.and_then(char_of)
}

pub struct HlistStackOverflow;

pub fn find_protchar_left(top: &[Node], start: usize, d: bool) -> Result<&Node, HlistStackOverflow> {
    let mut cur = top;
    let mut l = start;
    if l + 1 < cur.len() && is_empty_hbox(&cur[l]) {
        l += 1;
    } else if d {
        while l + 1 < cur.len() && !(cur[l].is_char_node() || cur[l].node_type() < crate::node::MATH_NODE) {
            l += 1;
        }
    }
    let mut stack: Vec<(&[Node], usize)> = Vec::new();
    let mut run = true;
    loop {
        let t = (cur.as_ptr(), l);
        while run && let Some(inner) = hlist_with_content(&cur[l]) {
            if stack.len() > MAX_HLIST_STACK {
                return Err(HlistStackOverflow);
            }
            stack.push((cur, l));
            cur = inner;
            l = 0;
        }
        while run && cp_skipable(&cur[l]) {
            while l + 1 == cur.len()
                && let Some((c, i)) = stack.pop()
            {
                cur = c;
                l = i;
            }
            if l + 1 < cur.len() {
                l += 1;
            } else if stack.is_empty() {
                run = false;
            }
        }
        if t == (cur.as_ptr(), l) {
            return Ok(&cur[l]);
        }
    }
}

pub fn find_protchar_right(
    top: &[Node],
    start: usize,
    end: Option<usize>,
) -> Result<Option<&Node>, HlistStackOverflow> {
    let Some(mut r) = end else { return Ok(None) };
    if start > r || r >= top.len() {
        return Ok(None);
    }
    let mut cur = top;
    let mut l = start;
    let mut stack: Vec<(&[Node], usize, usize)> = Vec::new();
    let mut run = true;
    loop {
        let t = (cur.as_ptr(), r);
        while run && let Some(inner) = hlist_with_content(&cur[r]) {
            if stack.len() * 2 >= MAX_HLIST_STACK {
                return Err(HlistStackOverflow);
            }
            stack.push((cur, l, r));
            cur = inner;
            l = 0;
            r = inner.len() - 1;
        }
        while run && cp_skipable(&cur[r]) {
            while r == l
                && let Some((c, sl, sr)) = stack.pop()
            {
                cur = c;
                l = sl;
                r = sr;
            }
            if r != l {
                r -= 1;
            } else if stack.is_empty() {
                run = false;
            }
        }
        if t == (cur.as_ptr(), r) {
            return Ok(Some(&cur[r]));
        }
    }
}

pub fn margin_kern_of(list: &[Node], left: bool) -> Option<i32> {
    let (side, skip) = if left {
        (LEFT_SIDE, codes::LEFT_SKIP_CODE as u8 + 1)
    } else {
        (RIGHT_SIDE, codes::RIGHT_SKIP_CODE as u8 + 1)
    };
    let passes = |n: &&Node| cp_skipable(n) || matches!(n, Node::Glue(g) if g.subtype == skip);
    let found = if left { list.iter().find(|n| !passes(n)) } else { list.iter().rev().find(|n| !passes(n)) };
    match found {
        Some(Node::MarginKern { width, side: s, .. }) if *s == side => Some(*width),
        _ => None,
    }
}
