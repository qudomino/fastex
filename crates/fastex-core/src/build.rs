use crate::cmd::Cmd;
use crate::codes;
use crate::cs::Frozen;
use crate::engine::{Engine, R};
use crate::hmode::AfterMainLoop;
use crate::input::{InputLevel, TokLevel, TokenType};
use crate::lists::ADDITIONAL;
use crate::node::*;
use crate::segments::Uses;
use crate::state::Glue;
use crate::token::{TokList, Token};
use std::rc::Rc;

pub const INF_PENALTY: i32 = 10000;

const FIL_GLUE: Glue = Glue { width: 0, stretch: 0x10000, shrink: 0, stretch_order: 1, shrink_order: 0, ..Glue::ZERO };
pub const FILL_GLUE: Glue =
    Glue { width: 0, stretch: 0x10000, shrink: 0, stretch_order: 2, shrink_order: 0, ..Glue::ZERO };
const SS_GLUE: Glue =
    Glue { width: 0, stretch: 0x10000, shrink: 0x10000, stretch_order: 1, shrink_order: 1, ..Glue::ZERO };
const FIL_NEG_GLUE: Glue =
    Glue { width: 0, stretch: -0x10000, shrink: 0, stretch_order: 1, shrink_order: 0, ..Glue::ZERO };

impl Engine {
    pub fn build_lists(&mut self) -> R<bool> {
        let am = self.mode.unsigned_abs();
        let v = am == codes::VMODE;
        let h = am == codes::HMODE;
        let m = am == codes::MMODE;
        let cmd = self.cur_cmd;
        match cmd {
            Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN if h => self.run_main_loop_from_dispatch()?,
            Cmd::CHAR_NUM if h => {
                self.scan_char_num()?;
                self.cur_chr = self.cur_val as u32;
                self.run_main_loop_from_dispatch()?;
            }
            Cmd::NO_BOUNDARY if h => {
                self.get_x_token()?;
                if matches!(self.cur_cmd, Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN | Cmd::CHAR_NUM) {
                    self.lists.cancel_boundary = true;
                }
                self.lists.reswitch = true;
            }
            Cmd::SPACER if h => {
                if self.space_factor == 1000 || self.int_par(codes::PDF_ADJUST_INTERWORD_GLUE_CODE) > 0 {
                    self.append_normal_space();
                } else {
                    self.app_space();
                }
            }
            Cmd::EX_SPACE if h || m => self.append_normal_space(),
            Cmd::SPACER | Cmd::NO_BOUNDARY if m => {}
            Cmd::LETTER
            | Cmd::OTHER_CHAR
            | Cmd::CHAR_NUM
            | Cmd::CHAR_GIVEN
            | Cmd::MATH_SHIFT
            | Cmd::UN_HBOX
            | Cmd::VRULE
            | Cmd::ACCENT
            | Cmd::DISCRETIONARY
            | Cmd::HSKIP
            | Cmd::VALIGN
            | Cmd::EX_SPACE
            | Cmd::NO_BOUNDARY
                if v =>
            {
                self.back_input()?;
                self.new_graf(true)?;
            }
            Cmd::START_PAR if v => self.new_graf(self.cur_chr > 0)?,
            Cmd::START_PAR => {
                if self.cur_chr != 2 {
                    self.indent_in_hmode()?;
                }
            }
            Cmd::PAR_END if v => {
                self.normal_paragraph();
                if self.mode > 0 {
                    self.build_page()?;
                }
            }
            Cmd::PAR_END if h => {
                if self.align_state < 0 {
                    self.off_save()?;
                }
                self.end_graf()?;
                if self.mode == codes::VMODE as i32 {
                    self.build_page()?;
                }
            }
            Cmd::STOP | Cmd::VSKIP | Cmd::HRULE | Cmd::UN_VBOX | Cmd::HALIGN if h => self.head_for_vmode()?,
            Cmd::STOP if v => return self.its_all_over(),
            Cmd::HRULE if v => {
                let r = self.scan_rule_spec()?;
                self.note_material();
                self.cur_list.push(r);
                self.prev_depth = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
            }
            Cmd::VRULE if h || m => {
                let r = self.scan_rule_spec()?;
                self.cur_list.push(r);
                if h {
                    self.space_factor = 1000;
                }
            }
            Cmd::VSKIP if v => self.append_glue()?,
            Cmd::HSKIP if h || m => self.append_glue()?,
            Cmd::MSKIP if m => self.append_glue()?,
            Cmd::KERN => self.append_kern()?,
            Cmd::MKERN if m => self.append_kern()?,
            Cmd::MAKE_BOX => self.begin_box(0)?,
            Cmd::HMOVE if v => self.scan_moved_box()?,
            Cmd::VMOVE if h || m => self.scan_moved_box()?,
            Cmd::LEADER_SHIP => self.scan_box((codes::LEADER_FLAG - codes::A_LEADERS + self.cur_chr) as i32)?,
            Cmd::UN_VBOX if v => self.unpackage()?,
            Cmd::UN_HBOX if h || m => self.unpackage()?,
            Cmd::REMOVE_ITEM => self.delete_last()?,
            Cmd::ITAL_CORR if h => self.append_italic_correction(),
            Cmd::ITAL_CORR if m => self.cur_list.push(Node::kern(0, NORMAL)),
            Cmd::DISCRETIONARY if h || m => self.append_discretionary()?,
            Cmd::ACCENT if h => self.make_accent()?,
            Cmd::INSERT => self.begin_insert_or_adjust()?,
            Cmd::VADJUST if h || m => self.begin_insert_or_adjust()?,
            Cmd::MARK => self.make_mark()?,
            Cmd::BREAK_PENALTY => self.append_penalty()?,
            Cmd::CAR_RET | Cmd::TAB_MARK => self.align_error()?,
            Cmd::NO_ALIGN => self.no_align_error()?,
            Cmd::OMIT => self.omit_error()?,
            Cmd::END_CS_NAME => self.cs_error()?,
            Cmd::VALIGN if h && self.cur_chr > 0 => self.append_lr_node()?,
            Cmd::HALIGN if v => self.init_align()?,
            Cmd::VALIGN if h => self.init_align()?,
            Cmd::ENDV if v || h => self.do_endv()?,
            Cmd::VMOVE | Cmd::HMOVE | Cmd::LAST_ITEM | Cmd::VADJUST | Cmd::ITAL_CORR | Cmd::MAC_PARAM => {
                self.report_illegal_case()?
            }
            Cmd::EQ_NO if !m => self.report_illegal_case()?,
            Cmd::SUP_MARK
            | Cmd::SUB_MARK
            | Cmd::MATH_CHAR_NUM
            | Cmd::MATH_GIVEN
            | Cmd::MATH_COMP
            | Cmd::DELIM_NUM
            | Cmd::LEFT_RIGHT
            | Cmd::ABOVE
            | Cmd::RADICAL
            | Cmd::MATH_STYLE
            | Cmd::MATH_CHOICE
            | Cmd::VCENTER
            | Cmd::NON_SCRIPT
            | Cmd::MKERN
            | Cmd::LIMIT_SWITCH
            | Cmd::MSKIP
            | Cmd::MATH_ACCENT
                if !m =>
            {
                self.insert_dollar_sign()?
            }
            Cmd::ENDV | Cmd::PAR_END | Cmd::STOP | Cmd::VSKIP | Cmd::UN_VBOX | Cmd::VALIGN | Cmd::HRULE if m => {
                self.insert_dollar_sign()?
            }
            Cmd::MATH_SHIFT if h => self.init_math()?,
            _ if m => self.math_control()?,
            _ => self.not_yet("this command in the current mode")?,
        }
        Ok(false)
    }

    pub(crate) fn not_yet(&mut self, what: &str) -> R<()> {
        self.record_unsupported(format!("fastex does not implement {what} yet"));
        self.print_err("fastex does not implement ");
        self.print_raw(what);
        self.print_raw(" yet: ");
        self.print_cmd_chr(self.cur_cmd, self.cur_chr);
        self.help(&["fastex does not implement this command here yet, so it ignores it."]);
        self.error()
    }

    fn run_main_loop_from_dispatch(&mut self) -> R<()> {
        if let AfterMainLoop::Reswitch = self.main_loop()? {
            self.lists.reswitch = true;
        }
        Ok(())
    }

    pub fn privileged(&mut self) -> R<bool> {
        if self.mode > 0 {
            Ok(true)
        } else {
            self.report_illegal_case()?;
            Ok(false)
        }
    }

    pub fn insert_dollar_sign(&mut self) -> R<()> {
        self.back_input()?;
        self.cur_tok = Token::char(Cmd::MATH_SHIFT, b'$' as u32);
        self.print_err("Missing $ inserted");
        self.help(&[
            "I've inserted a begin-math/end-math symbol since I think",
            "you left one out. Proceed, with fingers crossed.",
        ]);
        self.ins_error()
    }

    fn scan_moved_box(&mut self) -> R<()> {
        let t = self.cur_chr;
        self.scan_normal_dimen()?;
        let ctx = if t == 0 { self.cur_val } else { -self.cur_val };
        self.scan_box(ctx)
    }

    pub fn append_glue(&mut self) -> R<()> {
        let s = self.cur_chr;
        let macros = if self.prov.enabled { self.math_calls_read() } else { Vec::new() };
        let mut node = match s {
            codes::FIL_CODE => GlueNode::new(FIL_GLUE),
            codes::FILL_CODE => GlueNode::new(FILL_GLUE),
            codes::SS_CODE => GlueNode::new(SS_GLUE),
            codes::FIL_NEG_CODE => GlueNode::new(FIL_NEG_GLUE),
            _ => {
                self.scan_glue(if s == codes::SKIP_CODE { codes::GLUE_VAL } else { codes::MU_VAL })?;
                let g = self.st.identify_glue(self.cur_glue);
                GlueNode { is_zero_glue: g.is_zero_glue(), ..GlueNode::new(g) }
            }
        };
        if s > codes::SKIP_CODE {
            node.subtype = MU_GLUE;
        }
        if !macros.is_empty() {
            self.note_math_space(&macros, node.spec.width, node.subtype == MU_GLUE);
        }
        self.cur_list.push(Node::Glue(node));
        Ok(())
    }

    pub fn append_kern(&mut self) -> R<()> {
        let s = self.cur_chr as u8;
        self.scan_dimen(s == MU_GLUE, false, false)?;
        self.cur_list.push(Node::kern(self.cur_val, s));
        Ok(())
    }

    pub fn box_end_group(&mut self) -> R<()> {
        match self.cur_group {
            codes::HBOX_GROUP => self.package(0),
            codes::ADJUSTED_HBOX_GROUP => {
                self.lists.adjust = Some(Vec::new());
                self.lists.pre_adjust = Some(Vec::new());
                self.package(0)
            }
            codes::VBOX_GROUP => {
                self.end_graf()?;
                self.package(0)
            }
            codes::VTOP_GROUP => {
                self.end_graf()?;
                self.package(codes::VTOP_CODE)
            }
            codes::INSERT_GROUP => self.finish_insert_or_adjust(),
            codes::DISC_GROUP => self.build_discretionary(),
            codes::ALIGN_GROUP => {
                self.back_input()?;
                self.cur_tok = Token::cs(self.frozen(Frozen::Cr));
                self.print_err("Missing ");
                self.print_esc("cr");
                self.print_raw(" inserted");
                self.help(&["I'm guessing that you meant to end an alignment here."]);
                self.ins_error()
            }
            codes::OUTPUT_GROUP => self.resume_page_builder(),
            codes::VCENTER_GROUP => self.finish_vcenter(),
            codes::MATH_CHOICE_GROUP => self.build_choices(),
            codes::MATH_GROUP => self.finish_math_group(),
            codes::NO_ALIGN_GROUP => self.end_no_align_group(),
            _ => Err(self.confusion("rightbrace")),
        }
    }

    pub fn new_graf(&mut self, indented: bool) -> R<()> {
        if self.prov.enabled {
            self.note_paragraph(true);
        }
        self.note_material();
        self.prev_graf = 0;
        self.prev_graf_set();
        if self.mode == codes::VMODE as i32 || !self.cur_list.is_empty() {
            let g = self.st.eqtb.glue(codes::PAR_SKIP_CODE);
            self.cur_list.push(Node::Glue(GlueNode::param(g, codes::PAR_SKIP_CODE)));
        }
        self.push_nest()?;
        self.mode = codes::HMODE as i32;
        self.space_factor = 1000;
        let lang = self.int_par(codes::LANGUAGE_CODE);
        let cur_lang = if (1..=255).contains(&lang) { lang } else { 0 };
        self.lists.clang = cur_lang;
        self.prev_graf = (Self::norm_min(self.int_par(codes::LEFT_HYPHEN_MIN_CODE)) * 0o100
            + Self::norm_min(self.int_par(codes::RIGHT_HYPHEN_MIN_CODE)))
            * 0o200000
            + cur_lang;
        if indented {
            let mut b = BoxNode::null_box();
            b.width = self.st.eqtb.dimen(codes::PAR_INDENT_CODE);
            b.rehash();
            self.cur_list.push(Node::Box(Rc::new(b)));
        }
        self.begin_every(codes::EVERY_PAR_LOC, codes::EVERY_PAR_TEXT)?;
        if self.nest_ptr() == 1 {
            self.build_page()?;
        }
        Ok(())
    }

    fn indent_in_hmode(&mut self) -> R<()> {
        if self.cur_chr > 0 {
            let mut b = BoxNode::null_box();
            b.width = self.st.eqtb.dimen(codes::PAR_INDENT_CODE);
            b.rehash();
            if self.mode.unsigned_abs() == codes::HMODE {
                self.space_factor = 1000;
                self.cur_list.push(Node::Box(Rc::new(b)));
            } else {
                let n = crate::math::Noad {
                    nucleus: crate::math::MathField::SubBox(Rc::new(b)),
                    ..crate::math::Noad::new()
                };
                self.cur_list.push(Node::Noad(Rc::new(n)));
            }
        }
        Ok(())
    }

    fn head_for_vmode(&mut self) -> R<()> {
        if self.mode < 0 {
            if self.cur_cmd != Cmd::HRULE {
                self.off_save()
            } else {
                self.print_err("You can't use `");
                self.print_esc("hrule");
                self.print_raw("' here except with leaders");
                self.help(&[
                    "To put a horizontal rule in an hbox or an alignment,",
                    "you should use \\leaders or \\hrulefill (see The TeXbook).",
                ]);
                self.error()
            }
        } else {
            self.back_input()?;
            self.cur_tok = Token::cs(self.par_loc);
            self.back_input()?;
            if let InputLevel::Backed { tok, .. } = self.cur {
                self.cur = InputLevel::Tokens(TokLevel {
                    toks: Rc::from([tok]),
                    loc: 0,
                    kind: TokenType::INSERTED,
                    name: None,
                    param_start: self.param_stack.len(),
                });
            }
            Ok(())
        }
    }

    pub fn end_graf(&mut self) -> R<()> {
        if self.mode == codes::HMODE as i32 {
            if self.cur_list.is_empty() {
                self.pop_nest();
            } else {
                self.line_break(false)?;
            }
            self.lists.lr_save.clear();
            self.normal_paragraph();
            self.error_count = 0;
            if self.prov.enabled {
                self.note_paragraph(false);
            }
        }
        Ok(())
    }

    fn unpackage(&mut self) -> R<()> {
        let start = self.cur_list.len();
        self.unpackage_items()?;
        let mut i = start;
        while i < self.cur_list.len() {
            if matches!(self.cur_list[i], Node::MarginKern { .. }) {
                self.cur_list.remove(i);
            }
            i += 1;
        }
        Ok(())
    }

    fn unpackage_items(&mut self) -> R<()> {
        if self.cur_chr > codes::COPY_CODE {
            self.segments.uses(Uses::OUTSIDE);
            let d = if self.cur_chr == codes::LAST_BOX_CODE {
                std::mem::take(&mut self.lists.page_discards)
            } else {
                std::mem::take(&mut self.lists.split_discards)
            };
            self.cur_list.extend(d);
            return Ok(());
        }
        let c = self.cur_chr;
        self.scan_register_num()?;
        let n = self.cur_val;
        let Some(p) = self.st.eqtb.box_register(n).clone() else { return Ok(()) };
        let am = self.mode.unsigned_abs();
        if am == codes::MMODE
            || (am == codes::VMODE && p.kind != BoxKind::V)
            || (am == codes::HMODE && p.kind != BoxKind::H)
        {
            self.print_err("Incompatible list can't be unboxed");
            self.help(&[
                "Sorry, Pandora. (You sneaky devil.)",
                "I refuse to unbox an \\hbox in vertical mode or vice versa.",
                "And I can't open any boxes in math mode.",
            ]);
            return self.error();
        }
        if !p.list.is_empty() {
            self.note_material();
        }
        if c == codes::COPY_CODE {
            self.cur_list.extend(p.list.iter().cloned());
        } else {
            self.change_box(n, None);
            match Rc::try_unwrap(p) {
                Ok(b) => self.cur_list.extend(b.take_list()),
                Err(p) => self.cur_list.extend(p.list.iter().cloned()),
            }
        }
        Ok(())
    }

    fn delete_last(&mut self) -> R<()> {
        if self.mode == codes::VMODE as i32 && self.cur_list.is_empty() {
            if self.cur_chr != GLUE_NODE as u32 || self.last_glue.is_some() {
                self.you_cant();
                let last: &'static str = if self.cur_chr == KERN_NODE as u32 {
                    "Try `I\\kern-\\lastkern' instead."
                } else if self.cur_chr != GLUE_NODE as u32 {
                    "Perhaps you can make the output routine do it."
                } else {
                    "Try `I\\vskip-\\lastskip' instead."
                };
                self.help(&["Sorry...I usually can't take things from the current page.", last]);
                self.error()?;
            }
            return Ok(());
        }
        let matches = self
            .effective_tail()
            .is_some_and(|t| !self.cur_list[t].is_char_node() && self.cur_list[t].node_type() == self.cur_chr as i32);
        if matches {
            if self.lists.nest.is_empty() {
                self.segments.removes_from_list(self.cur_list.len());
            }
            self.detach_effective_tail();
        }
        Ok(())
    }

    fn append_italic_correction(&mut self) {
        let (f, c) = match self.cur_list.last() {
            Some(Node::Char { font, c, .. }) => (*font, *c),
            Some(Node::Ligature(l)) => (l.font, l.c),
            _ => return,
        };
        let italic = self.font_char(f, c).map_or(0, |i| i.italic);
        self.cur_list.push(Node::kern(italic, EXPLICIT));
    }

    fn append_discretionary(&mut self) -> R<()> {
        let mut disc = DiscNode::default();
        if self.cur_chr == 1 {
            let f = self.cur_font();
            let c = self.font_hyphen_char(f);
            if (0..256).contains(&c)
                && let Some(n) = {
                    let span = self.source_span();
                    self.new_character(f, c as u32, span)
                }
            {
                disc.pre.push(n);
            }
            self.cur_list.push(Node::Disc(Rc::new(disc)));
        } else {
            self.cur_list.push(Node::Disc(Rc::new(disc)));
            self.save.push(crate::group::SaveEntry::Int(0));
            self.new_save_level(codes::DISC_GROUP)?;
            self.scan_left_brace()?;
            self.push_nest()?;
            self.mode = -(codes::HMODE as i32);
            self.space_factor = 1000;
        }
        Ok(())
    }

    fn build_discretionary(&mut self) -> R<()> {
        self.unsave()?;
        let mut n = 0usize;
        while n < self.cur_list.len() {
            let p = &self.cur_list[n];
            if !p.is_char_node()
                && p.node_type() > RULE_NODE
                && p.node_type() != KERN_NODE
                && p.node_type() != LIGATURE_NODE
            {
                self.print_err("Improper discretionary list");
                self.help(&["Discretionary lists must contain only boxes and kerns."]);
                self.error()?;
                self.begin_diagnostic();
                self.print_nl("The following discretionary sublist has been deleted:");
                let rest = self.cur_list.split_off(n);
                self.show_list(&rest);
                self.end_diagnostic(true);
                break;
            }
            n += 1;
        }
        let p = self.pop_nest();
        let which = self.pop_saved_int();
        let Some(Node::Disc(d)) = self.cur_list.last_mut() else {
            return Err(self.confusion("discretionary"));
        };
        match which {
            0 => Rc::make_mut(d).pre = p,
            1 => Rc::make_mut(d).post = p,
            _ => {
                let mut p = p;
                if n > 0 && self.mode.unsigned_abs() == codes::MMODE {
                    self.print_err("Illegal math ");
                    self.print_esc("discretionary");
                    self.help(&[
                        "Sorry: The third part of a discretionary break must be",
                        "empty, in math formulas. I had to delete your third part.",
                    ]);
                    p.clear();
                    n = 0;
                    self.error()?;
                }
                if n <= 255 {
                    if let Some(Node::Disc(d)) = self.cur_list.last_mut() {
                        Rc::make_mut(d).replace_count = n as u16;
                    }
                } else {
                    self.print_err("Discretionary list is too long");
                    self.help(&[
                        "Wow---I never thought anybody would tweak me here.",
                        "You can't seriously need such a huge discretionary list?",
                    ]);
                    self.error()?;
                }
                self.cur_list.extend(p);
                return Ok(());
            }
        }
        self.save.push(crate::group::SaveEntry::Int(which + 1));
        self.new_save_level(codes::DISC_GROUP)?;
        self.scan_left_brace()?;
        self.push_nest()?;
        self.mode = -(codes::HMODE as i32);
        self.space_factor = 1000;
        Ok(())
    }

    pub(crate) fn do_assignments(&mut self) -> R<()> {
        loop {
            self.get_nonblank_nonrelax_noncall()?;
            if self.cur_cmd <= Cmd::MAX_NON_PREFIXED_COMMAND {
                return Ok(());
            }
            self.lists.set_box_forbidden = true;
            let r = self.prefixed_command();
            self.lists.set_box_forbidden = false;
            r?;
        }
    }

    fn make_accent(&mut self) -> R<()> {
        self.scan_char_num()?;
        let f = self.cur_font();
        let span = self.source_span();
        let Some(p) = self.new_character(f, self.cur_val as u32, span) else { return Ok(()) };
        let x = self.font_dimen_param(f, codes::X_HEIGHT_CODE);
        let s = self.font_dimen_param(f, codes::SLANT_CODE) as f64 / 65536.0;
        let Node::Char { c: accent_char, .. } = p else { unreachable!("new_character makes a character node") };
        let a = self.char_width(f, accent_char);
        self.do_assignments()?;
        let f = self.cur_font();
        let q = if matches!(self.cur_cmd, Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN) {
            let span = self.source_span();
            self.new_character(f, self.cur_chr, span)
        } else if self.cur_cmd == Cmd::CHAR_NUM {
            let span = self.source_span();
            self.scan_char_num()?;
            self.new_character(f, self.cur_val as u32, span)
        } else {
            self.back_input()?;
            None
        };
        let p = match q {
            None => p,
            Some(q) => {
                let t = self.font_dimen_param(f, codes::SLANT_CODE) as f64 / 65536.0;
                let Node::Char { c: qc, .. } = q else { unreachable!("new_character makes a character node") };
                let info = self.font_char(f, qc).unwrap_or_default();
                let (w, h) = (info.width, info.height);
                let p = if h != x {
                    let mut b = self.hpack(vec![p], 0, ADDITIONAL);
                    b.shift = x - h;
                    b.rehash();
                    Node::Box(Rc::new(b))
                } else {
                    p
                };
                let delta = crate::lists::tex_round((w - a) as f64 / 2.0 + h as f64 * t - x as f64 * s);
                self.cur_list.push(Node::kern(delta, ACC_KERN));
                self.cur_list.push(p);
                self.cur_list.push(Node::kern(-a - delta, ACC_KERN));
                q
            }
        };
        self.cur_list.push(p);
        self.space_factor = 1000;
        Ok(())
    }

    fn begin_insert_or_adjust(&mut self) -> R<()> {
        if self.cur_cmd == Cmd::VADJUST {
            self.cur_val = 255;
        } else {
            self.scan_eight_bit_int()?;
            if self.cur_val == 255 {
                self.print_err("You can't ");
                self.print_esc("insert");
                self.print_int(255);
                self.help(&["I'm changing to \\insert0; box 255 is special."]);
                self.error()?;
                self.cur_val = 0;
            }
        }
        let number = self.cur_val;
        let pre = self.cur_cmd == Cmd::VADJUST && self.scan_keyword("pre")?;
        self.save.push(crate::group::SaveEntry::Int(number));
        self.save.push(crate::group::SaveEntry::Int(pre as i32));
        self.new_save_level(codes::INSERT_GROUP)?;
        self.scan_left_brace()?;
        self.normal_paragraph();
        self.push_nest()?;
        self.mode = -(codes::VMODE as i32);
        self.prev_depth = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
        Ok(())
    }

    fn finish_insert_or_adjust(&mut self) -> R<()> {
        self.end_graf()?;
        let q = self.st.eqtb.glue(codes::SPLIT_TOP_SKIP_CODE);
        let d = self.st.eqtb.dimen(codes::SPLIT_MAX_DEPTH_CODE);
        let f = self.int_par(codes::FLOATING_PENALTY_CODE);
        self.unsave()?;
        let pre = self.pop_saved_int();
        let number = self.pop_saved_int();
        let list = std::mem::take(&mut self.cur_list);
        let p = self.vpack(list, 0, ADDITIONAL)?;
        self.pop_nest();
        let node = if number < 255 {
            Node::Ins(Rc::new(InsNode {
                number: number as u16,
                height: p.height + p.depth,
                depth: d,
                split_top: q,
                float_cost: f,
                list: p.take_list(),
            }))
        } else {
            Node::Adjust(Rc::new(AdjustNode { pre: pre != 0, list: p.take_list() }))
        };
        self.cur_list.push(node);
        if self.nest_ptr() == 0 {
            self.build_page()?;
        }
        Ok(())
    }

    fn make_mark(&mut self) -> R<()> {
        let class = if self.cur_chr == 0 {
            0
        } else {
            self.scan_register_num()?;
            self.cur_val
        };
        let (toks, _) = self.scan_toks(false, true)?;
        self.cur_list.push(Node::Mark(Rc::new(MarkNode { class, toks: TokList::new(toks) })));
        Ok(())
    }

    fn append_penalty(&mut self) -> R<()> {
        self.scan_int()?;
        self.cur_list.push(Node::Penalty(self.cur_val));
        if self.prov.enabled {
            self.note_penalty(self.cur_val);
        }
        if self.mode == codes::VMODE as i32 {
            self.build_page()?;
        }
        Ok(())
    }

    fn append_lr_node(&mut self) -> R<()> {
        if self.int_par(codes::ETEX_STATE_BASE + codes::TEXXET_CODE) > 0 {
            self.cur_list.push(Node::Math { width: 0, subtype: self.cur_chr as u8 });
            Ok(())
        } else {
            self.print_err("Improper ");
            self.print_cmd_chr(self.cur_cmd, self.cur_chr);
            self.help(&["Sorry, this optional e-TeX feature has been disabled."]);
            self.error()
        }
    }

    fn align_error(&mut self) -> R<()> {
        if self.align_state.abs() > 2 {
            self.print_err("Misplaced ");
            self.print_cmd_chr(self.cur_cmd, self.cur_chr);
            if self.cur_tok == Token::char(Cmd::TAB_MARK, b'&' as u32) {
                self.help(&[
                    "I can't figure out why you would want to use a tab mark",
                    "here. If you just want an ampersand, the remedy is",
                    "simple: Just type `I\\&' now. But if some right brace",
                    "up above has ended a previous alignment prematurely,",
                    "you're probably due for more error messages, and you",
                    "might try typing `S' now just to see what is salvageable.",
                ]);
            } else {
                self.help(&[
                    "I can't figure out why you would want to use a tab mark",
                    "or \\cr or \\span just now. If something like a right brace",
                    "up above has ended a previous alignment prematurely,",
                    "you're probably due for more error messages, and you",
                    "might try typing `S' now just to see what is salvageable.",
                ]);
            }
            return self.error();
        }
        self.back_input()?;
        if self.align_state < 0 {
            self.print_err("Missing { inserted");
            self.align_state += 1;
            self.cur_tok = Token::char(Cmd::LEFT_BRACE, b'{' as u32);
        } else {
            self.print_err("Missing } inserted");
            self.align_state -= 1;
            self.cur_tok = Token::char(Cmd::RIGHT_BRACE, b'}' as u32);
        }
        self.help(&[
            "I've put in what seems to be necessary to fix",
            "the current column of the current alignment.",
            "Try to go on, since this might almost work.",
        ]);
        self.ins_error()
    }

    fn no_align_error(&mut self) -> R<()> {
        self.print_err("Misplaced ");
        self.print_esc("noalign");
        self.help(&[
            "I expect to see \\noalign only after the \\cr of",
            "an alignment. Proceed, and I'll ignore this case.",
        ]);
        self.error()
    }

    fn omit_error(&mut self) -> R<()> {
        self.print_err("Misplaced ");
        self.print_esc("omit");
        self.help(&[
            "I expect to see \\omit only after tab marks or the \\cr of",
            "an alignment. Proceed, and I'll ignore this case.",
        ]);
        self.error()
    }

    fn cs_error(&mut self) -> R<()> {
        self.print_err("Extra ");
        self.print_esc("endcsname");
        self.help(&["I'm ignoring this, since I wasn't doing a \\csname."]);
        self.error()
    }

    fn push_whatsit(&mut self, w: Whatsit) {
        self.cur_list.push(Node::Whatsit(Rc::new(w)));
    }

    fn set_tail_whatsit(&mut self, w: Whatsit) {
        if let Some(Node::Whatsit(t)) = self.cur_list.last_mut() {
            *t = Rc::new(w);
        }
    }

    fn scan_write_stream_number(&mut self) -> R<i32> {
        self.scan_int()?;
        Ok(if self.cur_val < 0 {
            17
        } else if self.cur_val > 15 && self.cur_val != 18 {
            16
        } else {
            self.cur_val
        })
    }

    pub fn deferred_extension(&mut self) -> R<()> {
        match self.cur_chr {
            codes::OPEN_NODE => {
                self.push_whatsit(Whatsit::Open { stream: 0, name: Rc::from("") });
                self.scan_four_bit_int()?;
                let stream = self.cur_val;
                self.scan_optional_equals()?;
                let name = self.scan_file_name()?;
                self.set_tail_whatsit(Whatsit::Open { stream, name: Rc::from(name.as_str()) });
            }
            codes::WRITE_NODE => {
                let k = self.cur_cs;
                let span = if self.prov.enabled {
                    self.spans.intern(self.prov_site(), crate::spans::Side::End)
                } else {
                    crate::spans::Span::NONE
                };
                self.push_whatsit(Whatsit::Write { stream: 0, toks: TokList::empty(), span });
                let stream = self.scan_write_stream_number()?;
                self.cur_cs = k;
                let (toks, _) = self.scan_toks(false, false)?;
                self.note_write_in_trial(stream, &toks);
                self.set_tail_whatsit(Whatsit::Write { stream, toks: TokList::new(toks), span });
            }
            codes::CLOSE_NODE => {
                self.push_whatsit(Whatsit::Close { stream: 0 });
                let stream = self.scan_write_stream_number()?;
                self.set_tail_whatsit(Whatsit::Close { stream });
            }
            _ => {
                if self.scan_keyword("shipout")? {
                    self.push_whatsit(Whatsit::LateSpecial { toks: TokList::empty() });
                    let (toks, _) = self.scan_toks(false, false)?;
                    self.set_tail_whatsit(Whatsit::LateSpecial { toks: TokList::new(toks) });
                } else {
                    self.push_whatsit(Whatsit::Special { toks: TokList::empty() });
                    let (toks, _) = self.scan_toks(false, true)?;
                    self.set_tail_whatsit(Whatsit::Special { toks: TokList::new(toks) });
                }
            }
        }
        Ok(())
    }

    pub fn set_language(&mut self) -> R<()> {
        if self.mode.unsigned_abs() != codes::HMODE {
            return self.report_illegal_case();
        }
        self.push_whatsit(Whatsit::Language { lang: 0, lhm: 0, rhm: 0 });
        self.scan_int()?;
        let lang = if (1..=255).contains(&self.cur_val) { self.cur_val } else { 0 };
        self.lists.clang = lang;
        let lhm = Self::norm_min(self.int_par(codes::LEFT_HYPHEN_MIN_CODE));
        let rhm = Self::norm_min(self.int_par(codes::RIGHT_HYPHEN_MIN_CODE));
        self.set_tail_whatsit(Whatsit::Language { lang, lhm, rhm });
        Ok(())
    }
}
