use crate::arith::MAX_DIMEN;
use crate::build::INF_PENALTY;
use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::group::SaveEntry;
use crate::lists::{ADDITIONAL, EXACTLY};
use crate::math::*;
use crate::node::*;
use crate::pack::end_lr_type;
use crate::provenance::MathClass;
use crate::state::{Glue, Loc};
use std::rc::Rc;

const LEFT_TO_RIGHT: u8 = 0;
const RIGHT_TO_LEFT: u8 = 1;

#[derive(Clone, Copy)]
enum WidthItem {
    Visible(i32),
    Kern(i32),
    Glue { spec: Glue, leaders: bool },
    Math { width: i32, subtype: u8 },
    Edge { width: i32, dir: u8 },
    Other,
}

fn lr_dir(subtype: u8) -> u8 {
    subtype / codes::R_CODE as u8
}

fn is_end_lr(subtype: u8) -> bool {
    subtype % 2 == 1
}

struct LrStack {
    stack: Vec<u8>,
    problems: i32,
    cur_dir: u8,
}

impl LrStack {
    fn top_matches(&self, subtype: u8) -> bool {
        self.stack.last() == Some(&end_lr_type(subtype))
    }

    fn just_reverse(&mut self, rest: Vec<WidthItem>) -> Vec<WidthItem> {
        let edge_dir = self.cur_dir;
        self.cur_dir = 1 - self.cur_dir;
        let (mut m, mut n) = (0, 0);
        let mut reversed: Vec<WidthItem> = Vec::with_capacity(rest.len() + 1);
        let mut rest = rest.into_iter();
        while let Some(mut item) = rest.next() {
            if let WidthItem::Math { width, subtype } = item {
                if is_end_lr(subtype) {
                    if !self.top_matches(subtype) {
                        item = WidthItem::Kern(width);
                        self.problems += 1;
                    } else {
                        self.stack.pop();
                        if n > 0 {
                            n -= 1;
                            item = WidthItem::Math { width, subtype: subtype - 1 };
                        } else if m > 0 {
                            m -= 1;
                            item = WidthItem::Kern(width);
                        } else {
                            reversed.reverse();
                            reversed.push(WidthItem::Edge { width, dir: edge_dir });
                            reversed.extend(rest);
                            return reversed;
                        }
                    }
                } else {
                    self.stack.push(end_lr_type(subtype));
                    if n > 0 || lr_dir(subtype) != self.cur_dir {
                        n += 1;
                        item = WidthItem::Math { width, subtype: subtype + 1 };
                    } else {
                        item = WidthItem::Kern(width);
                        m += 1;
                    }
                }
            }
            reversed.push(item);
        }
        reversed.reverse();
        reversed.push(WidthItem::Edge { width: 0, dir: edge_dir });
        reversed
    }
}

fn cancel_glue(code: u32, amount: i32, g: &Glue) -> Node {
    let spec = Glue {
        width: amount - g.width,
        stretch: -g.stretch,
        shrink: -g.shrink,
        stretch_order: g.stretch_order,
        shrink_order: g.shrink_order,
        ..Glue::ZERO
    };
    Node::Glue(GlueNode::skip_param(spec, code))
}

/// The class of an atom that a noad of kind `kind` stands for, or of a delimiter.
pub fn math_class(kind: u8) -> MathClass {
    match kind {
        BIN => MathClass::Operator,
        REL => MathClass::Relation,
        OPEN | LEFT => MathClass::Opening,
        CLOSE | RIGHT => MathClass::Closing,
        PUNCT => MathClass::Punctuation,
        _ => MathClass::Ordinary,
    }
}

/// The class of the atom that a character with the math code `code` makes.
pub fn class_of_math_code(code: i32) -> MathClass {
    if code >= codes::VAR_CODE as i32 { MathClass::Ordinary } else { math_class(ORD + (code / 0o10000) as u8) }
}

impl Engine {
    fn tail_noad_mut(&mut self) -> &mut Noad {
        match self.cur_list.last_mut() {
            Some(Node::Noad(n)) => Rc::make_mut(n),
            _ => unreachable!("the field being filled belongs to the noad at the tail of the list"),
        }
    }

    fn tail_append_noad(&mut self, n: Noad) {
        if self.prov.enabled {
            self.note_atom(n.kind);
        }
        self.cur_list.push(Node::Noad(Rc::new(n)));
    }

    fn cur_fam_in_range(&self) -> Option<u8> {
        let f = self.int_par(codes::CUR_FAM_CODE);
        (0..16).contains(&f).then_some(f as u8)
    }

    fn math_char_field(&mut self, c: i32) -> MathField {
        let fam = match self.cur_fam_in_range() {
            Some(f) if c >= codes::VAR_CODE as i32 => f,
            _ => ((c / 256) % 16) as u8,
        };
        MathField::Char { fam, c: (c % 256) as u8, span: self.source_span() }
    }

    pub(crate) fn push_math(&mut self, c: u32) -> R<()> {
        self.push_nest()?;
        self.mode = -(codes::MMODE as i32);
        self.lists.math.incompleat_noad = None;
        self.new_save_level(c)
    }

    fn go_into_ordinary_math(&mut self) -> R<()> {
        self.push_math(codes::MATH_SHIFT_GROUP)?;
        self.define(Loc::IntPar(codes::CUR_FAM_CODE as u16), -1, false);
        self.begin_every(codes::EVERY_MATH_LOC, codes::EVERY_MATH_TEXT)
    }

    pub fn init_math(&mut self) -> R<()> {
        if self.prov.enabled {
            self.note_formula_begin();
        }
        self.get_token()?;
        if self.cur_cmd == Cmd::MATH_SHIFT && self.mode > 0 {
            self.go_into_display_math()
        } else {
            self.back_input()?;
            self.go_into_ordinary_math()
        }
    }

    fn text_direction_before_display(&self) -> i32 {
        match self.lists.lr_save.last() {
            None => 0,
            Some(&t) if t as u32 >= codes::R_CODE => -1,
            Some(_) => 1,
        }
    }

    fn go_into_display_math(&mut self) -> R<()> {
        let mut j = None;
        let mut w = -MAX_DIMEN;
        let x;
        if self.cur_list.is_empty() {
            self.pop_nest();
            x = self.text_direction_before_display();
        } else {
            self.line_break(true)?;
            let just_box = self.lists.just_box.clone().expect("line_break leaves its last line in just_box");
            if self.etex_ex {
                j = Some(Rc::new(self.display_prototype_box(&just_box)));
            }
            x = self.text_direction_before_display();
            w = self.pre_display_width(&just_box, x);
        }
        let (l, s) = self.display_line_size();
        self.push_math(codes::MATH_SHIFT_GROUP)?;
        self.mode = codes::MMODE as i32;
        self.define(Loc::IntPar(codes::CUR_FAM_CODE as u16), -1, false);
        self.define(Loc::DimenPar(codes::PRE_DISPLAY_SIZE_CODE as u16), w, false);
        self.lists.math.lr_box = j;
        if self.etex_ex {
            self.define(Loc::IntPar(codes::PRE_DISPLAY_DIRECTION_CODE as u16), x, false);
        }
        self.define(Loc::DimenPar(codes::DISPLAY_WIDTH_CODE as u16), l, false);
        self.define(Loc::DimenPar(codes::DISPLAY_INDENT_CODE as u16), s, false);
        self.begin_every(codes::EVERY_DISPLAY_LOC, codes::EVERY_DISPLAY_TEXT)?;
        if self.nest_ptr() == 1 {
            self.build_page()?;
        }
        Ok(())
    }

    fn display_prototype_box(&self, just_box: &BoxNode) -> BoxNode {
        let skip = |e: &Engine, code: u32| {
            let g = e.st.eqtb.glue(code);
            if is_zero_glue_value(&g) { Node::kern(0, NORMAL) } else { Node::Glue(GlueNode::param(g, code)) }
        };
        let left = skip(self, codes::LEFT_SKIP_CODE);
        let right = skip(self, codes::RIGHT_SKIP_CODE);
        let mut j = BoxNode::new(BoxKind::H, just_box.width, 0, 0, vec![left, right]);
        j.shift = just_box.shift;
        j.glue_order = just_box.glue_order;
        j.glue_sign = just_box.glue_sign;
        j.glue_set = just_box.glue_set;
        j.rehash();
        j
    }

    fn width_item(&self, n: &Node) -> WidthItem {
        match n {
            Node::Char { font, c, .. } => WidthItem::Visible(self.char_width(*font, *c)),
            Node::Ligature(l) => WidthItem::Visible(self.char_width(l.font, l.c)),
            Node::Box(b) => WidthItem::Visible(b.width),
            Node::Rule { width, .. } => WidthItem::Visible(*width),
            Node::Kern { width, .. } | Node::MarginKern { width, .. } => WidthItem::Kern(*width),
            Node::Math { width, subtype } => WidthItem::Math { width: *width, subtype: *subtype },
            Node::Glue(g) => WidthItem::Glue { spec: g.spec, leaders: g.subtype >= A_LEADERS },
            n @ Node::Whatsit(_) => match crate::pdfwhatsit::whatsit_size(n) {
                Some((w, _, _)) => WidthItem::Kern(w),
                None => WidthItem::Other,
            },
            _ => WidthItem::Other,
        }
    }

    fn pre_display_width(&self, just_box: &BoxNode, x: i32) -> i32 {
        let texxet = self.int_par(codes::ETEX_STATE_BASE + codes::TEXXET_CODE) > 0;
        let mut lr = LrStack { stack: Vec::new(), problems: 0, cur_dir: LEFT_TO_RIGHT };
        let mut v = just_box.shift;
        let mut items: Vec<WidthItem> = just_box.list.iter().map(|n| self.width_item(n)).collect();
        if x < 0 {
            v = -v - just_box.width;
            items.insert(0, WidthItem::Math { width: 0, subtype: codes::BEGIN_L_CODE as u8 });
            items.push(WidthItem::Math { width: 0, subtype: codes::END_L_CODE as u8 });
            lr.cur_dir = RIGHT_TO_LEFT;
        }
        v += 2 * self.font_param(self.cur_font() as usize, codes::QUAD_CODE);
        if texxet {
            lr.stack.push(BEFORE);
        }
        let mut w = -MAX_DIMEN;
        let mut i = 0;
        'done: while i < items.len() {
            let mut next = i + 1;
            let (d, visible) = match items[i] {
                WidthItem::Visible(d) => (d, true),
                WidthItem::Kern(d) => (d, false),
                WidthItem::Math { width, subtype } => {
                    if texxet {
                        if is_end_lr(subtype) {
                            if lr.top_matches(subtype) {
                                lr.stack.pop();
                            } else if subtype as u32 > codes::L_CODE {
                                w = MAX_DIMEN;
                                break 'done;
                            }
                        } else {
                            lr.stack.push(end_lr_type(subtype));
                            if lr_dir(subtype) != lr.cur_dir {
                                let rest = items.split_off(i + 1);
                                items = lr.just_reverse(rest);
                                next = 0;
                            }
                        }
                    } else if subtype as u32 >= codes::L_CODE {
                        w = MAX_DIMEN;
                        break 'done;
                    }
                    (width, false)
                }
                WidthItem::Edge { width, dir } => {
                    lr.cur_dir = dir;
                    (width, false)
                }
                WidthItem::Glue { spec, leaders } => {
                    let stretches = just_box.glue_sign == STRETCHING
                        && just_box.glue_order == spec.stretch_order
                        && spec.stretch != 0;
                    let shrinks =
                        just_box.glue_sign == SHRINKING && just_box.glue_order == spec.shrink_order && spec.shrink != 0;
                    if stretches || shrinks {
                        v = MAX_DIMEN;
                    }
                    (spec.width, leaders)
                }
                WidthItem::Other => (0, false),
            };
            if visible {
                if v < MAX_DIMEN {
                    v += d;
                    w = v;
                } else {
                    w = MAX_DIMEN;
                    break 'done;
                }
            } else if v < MAX_DIMEN {
                v += d;
            }
            i = next;
        }
        if texxet && lr.problems != 0 {
            w = MAX_DIMEN;
        }
        w
    }

    fn display_line_size(&mut self) -> (i32, i32) {
        self.prev_graf_read();
        let hsize = self.st.eqtb.dimen(codes::HSIZE_CODE);
        let prev_graf = self.prev_graf;
        match self.st.eqtb.par_shape() {
            None => {
                let hang_indent = self.st.eqtb.dimen(codes::HANG_INDENT_CODE);
                let hang_after = self.int_par(codes::HANG_AFTER_CODE);
                if hang_indent != 0 && ((hang_after >= 0 && prev_graf + 2 > hang_after) || prev_graf + 1 < -hang_after)
                {
                    (hsize - hang_indent.abs(), hang_indent.max(0))
                } else {
                    (hsize, 0)
                }
            }
            Some(shape) => {
                let n = (shape.0.len() / 2) as i32;
                let k = if prev_graf + 2 >= n { n } else { prev_graf + 2 } as usize;
                (shape.0[2 * k - 1], shape.0[2 * k - 2])
            }
        }
    }

    pub(crate) fn math_control(&mut self) -> R<()> {
        match self.cur_cmd {
            Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN => {
                let c = self.st.eqtb.math(self.cur_chr);
                self.set_math_char(c)
            }
            Cmd::CHAR_NUM => {
                self.scan_char_num()?;
                self.cur_chr = self.cur_val as u32;
                let c = self.st.eqtb.math(self.cur_chr);
                self.set_math_char(c)
            }
            Cmd::MATH_CHAR_NUM => {
                self.scan_fifteen_bit_int()?;
                self.set_math_char(self.cur_val)
            }
            Cmd::MATH_GIVEN => self.set_math_char(self.cur_chr as i32),
            Cmd::DELIM_NUM => {
                self.scan_twenty_seven_bit_int()?;
                self.set_math_char(self.cur_val / 0o10000)
            }
            Cmd::MATH_COMP => {
                self.tail_append_noad(Noad { kind: self.cur_chr as u8, ..Noad::new() });
                self.scan_math(FieldSlot::Nucleus)
            }
            Cmd::LIMIT_SWITCH => self.math_limit_switch(),
            Cmd::RADICAL => self.math_radical(),
            Cmd::ACCENT | Cmd::MATH_ACCENT => self.math_ac(),
            Cmd::VCENTER => {
                self.scan_spec(codes::VCENTER_GROUP, None)?;
                self.normal_paragraph();
                self.push_nest()?;
                self.mode = -(codes::VMODE as i32);
                self.prev_depth = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
                self.begin_every(codes::EVERY_VBOX_LOC, codes::EVERY_VBOX_TEXT)
            }
            Cmd::MATH_STYLE => {
                self.cur_list.push(Node::Style(self.cur_chr as u8));
                Ok(())
            }
            Cmd::NON_SCRIPT => {
                let g = GlueNode { subtype: COND_MATH_GLUE, is_zero_glue: true, ..GlueNode::new(Glue::ZERO) };
                self.cur_list.push(Node::Glue(g));
                Ok(())
            }
            Cmd::MATH_CHOICE => self.append_choices(),
            Cmd::SUB_MARK | Cmd::SUP_MARK => self.sub_sup(),
            Cmd::ABOVE => self.math_fraction(),
            Cmd::LEFT_RIGHT => self.math_left_right(),
            Cmd::MATH_SHIFT => {
                if self.cur_group == codes::MATH_SHIFT_GROUP {
                    self.after_math()
                } else {
                    self.off_save()
                }
            }
            Cmd::EQ_NO => {
                if self.mode < 0 {
                    return self.report_illegal_case();
                }
                if self.cur_group == codes::MATH_SHIFT_GROUP {
                    self.save.push(SaveEntry::Int(self.cur_chr as i32));
                    self.go_into_ordinary_math()
                } else {
                    self.off_save()
                }
            }
            Cmd::HALIGN => {
                if self.mode < 0 {
                    return self.report_illegal_case();
                }
                if self.cur_group == codes::MATH_SHIFT_GROUP { self.init_align() } else { self.off_save() }
            }
            _ => self.not_yet("this command in math mode"),
        }
    }

    pub(crate) fn math_left_brace(&mut self) -> R<()> {
        self.tail_append_noad(Noad::new());
        self.back_input()?;
        self.scan_math(FieldSlot::Nucleus)
    }

    fn treat_cur_chr_as_active(&mut self) -> R<()> {
        let cs = self.cs.active(self.cur_chr);
        self.cur_cs = Some(cs);
        let m = self.meaning(cs).clone();
        self.cur_cmd = m.cmd();
        self.cur_chr = m.chr();
        self.x_token()?;
        self.back_input()
    }

    fn scan_math(&mut self, slot: FieldSlot) -> R<()> {
        let c = 'restart: loop {
            self.get_nonblank_nonrelax_noncall()?;
            loop {
                match self.cur_cmd {
                    Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN => {
                        let c = self.st.eqtb.math(self.cur_chr);
                        if c == 0o100000 {
                            self.treat_cur_chr_as_active()?;
                            continue 'restart;
                        }
                        break 'restart c;
                    }
                    Cmd::CHAR_NUM => {
                        self.scan_char_num()?;
                        self.cur_chr = self.cur_val as u32;
                        self.cur_cmd = Cmd::CHAR_GIVEN;
                    }
                    Cmd::MATH_CHAR_NUM => {
                        self.scan_fifteen_bit_int()?;
                        break 'restart self.cur_val;
                    }
                    Cmd::MATH_GIVEN => break 'restart self.cur_chr as i32,
                    Cmd::DELIM_NUM => {
                        self.scan_twenty_seven_bit_int()?;
                        break 'restart self.cur_val / 0o10000;
                    }
                    _ => {
                        self.back_input()?;
                        self.scan_left_brace()?;
                        self.save.push(SaveEntry::Int(slot.code()));
                        return self.push_math(codes::MATH_GROUP);
                    }
                }
            }
        };
        let f = self.math_char_field(c);
        *self.tail_noad_mut().field_mut(slot) = f;
        Ok(())
    }

    fn set_math_char(&mut self, c: i32) -> R<()> {
        if c >= 0o100000 {
            return self.treat_cur_chr_as_active();
        }
        let mut p = Noad::new();
        let span = self.source_span();
        p.nucleus = MathField::Char { fam: ((c / 256) % 16) as u8, c: (c % 256) as u8, span };
        if c >= codes::VAR_CODE as i32 {
            if let Some(f) = self.cur_fam_in_range() {
                p.nucleus = MathField::Char { fam: f, c: (c % 256) as u8, span };
            }
            p.kind = ORD;
        } else {
            p.kind = ORD + (c / 0o10000) as u8;
        }
        self.tail_append_noad(p);
        Ok(())
    }

    fn math_limit_switch(&mut self) -> R<()> {
        if let Some(Node::Noad(n)) = self.cur_list.last_mut()
            && n.kind == OP
        {
            Rc::make_mut(n).subtype = self.cur_chr as u8;
            return Ok(());
        }
        self.print_err("Limit controls must follow a math operator");
        self.help(&["I'm ignoring this misplaced \\limits or \\nolimits command."]);
        self.error()
    }

    fn scan_delimiter(&mut self, radical: bool) -> R<Delimiter> {
        if radical {
            self.scan_twenty_seven_bit_int()?;
        } else {
            self.get_nonblank_nonrelax_noncall()?;
            match self.cur_cmd {
                Cmd::LETTER | Cmd::OTHER_CHAR => self.cur_val = self.st.eqtb.del(self.cur_chr),
                Cmd::DELIM_NUM => self.scan_twenty_seven_bit_int()?,
                _ => self.cur_val = -1,
            }
        }
        if self.cur_val < 0 {
            self.print_err("Missing delimiter (. inserted)");
            self.help(&[
                "I was expecting to see something like `(' or `\\{' or",
                "`\\}' here. If you typed, e.g., `{' instead of `\\{', you",
                "should probably delete the `{' by typing `1' now, so that",
                "braces don't get unbalanced. Otherwise just proceed.",
                "Acceptable delimiters are characters whose \\delcode is",
                "nonnegative, or you can use `\\delimiter <delimiter code>'.",
            ]);
            self.back_error()?;
            self.cur_val = 0;
        }
        Ok(Delimiter::from_code(self.cur_val))
    }

    fn math_radical(&mut self) -> R<()> {
        self.tail_append_noad(Noad { kind: RADICAL, ..Noad::new() });
        let d = self.scan_delimiter(true)?;
        self.tail_noad_mut().delimiter = d;
        self.scan_math(FieldSlot::Nucleus)
    }

    fn math_ac(&mut self) -> R<()> {
        if self.cur_cmd == Cmd::ACCENT {
            self.print_err("Please use ");
            self.print_esc("mathaccent");
            self.print_raw(" for accents in math mode");
            self.help(&[
                "I'm changing \\accent to \\mathaccent here; wish me luck.",
                "(Accents are not the same in formulas as they are in text.)",
            ]);
            self.error()?;
        }
        self.tail_append_noad(Noad {
            kind: ACCENT,
            accent: MathField::Char { fam: 0, c: 0, span: Span::NONE },
            ..Noad::new()
        });
        self.scan_fifteen_bit_int()?;
        let a = self.math_char_field(self.cur_val);
        self.tail_noad_mut().accent = a;
        self.scan_math(FieldSlot::Nucleus)
    }

    fn append_choices(&mut self) -> R<()> {
        self.cur_list.push(Node::Choice(Rc::new(ChoiceNode::default())));
        self.save.push(SaveEntry::Int(0));
        self.push_math(codes::MATH_CHOICE_GROUP)?;
        self.scan_left_brace()
    }

    pub(crate) fn build_choices(&mut self) -> R<()> {
        self.unsave()?;
        let p = self.fin_mlist(None)?;
        let k = self.pop_saved_int();
        match self.cur_list.last_mut() {
            Some(Node::Choice(c)) => *Rc::make_mut(c).list_mut(k) = p,
            _ => return Err(self.confusion("choices")),
        }
        if k == 3 {
            return Ok(());
        }
        self.save.push(SaveEntry::Int(k + 1));
        self.push_math(codes::MATH_CHOICE_GROUP)?;
        self.scan_left_brace()
    }

    fn sub_sup(&mut self) -> R<()> {
        let slot = if self.cur_cmd == Cmd::SUP_MARK { FieldSlot::Supscr } else { FieldSlot::Subscr };
        let t = match self.cur_list.last() {
            Some(Node::Noad(n)) if n.scripts_allowed() => Some(n.field(slot).is_empty()),
            _ => None,
        };
        if t != Some(true) {
            self.tail_append_noad(Noad::new());
            if t == Some(false) {
                if self.cur_cmd == Cmd::SUP_MARK {
                    self.print_err("Double superscript");
                    self.help(&["I treat `x^1^2' essentially like `x^1{}^2'."]);
                } else {
                    self.print_err("Double subscript");
                    self.help(&["I treat `x_1_2' essentially like `x_1{}_2'."]);
                }
                self.error()?;
            }
        }
        self.scan_math(slot)
    }

    fn math_fraction(&mut self) -> R<()> {
        let c = self.cur_chr;
        if self.lists.math.incompleat_noad.is_some() {
            if c >= codes::DELIMITED_CODE {
                self.scan_delimiter(false)?;
                self.scan_delimiter(false)?;
            }
            if c % codes::DELIMITED_CODE == codes::ABOVE_CODE {
                self.scan_normal_dimen()?;
            }
            self.print_err("Ambiguous; you need another { and }");
            self.help(&[
                "I'm ignoring this fraction specification, since I don't",
                "know whether a construction like `x \\over y \\over z'",
                "means `{x \\over y} \\over z' or `x \\over {y \\over z}'.",
            ]);
            return self.error();
        }
        let numerator = MathField::SubMlist(std::mem::take(&mut self.cur_list));
        let mut f = FractionNoad {
            thickness: 0,
            numerator,
            denominator: MathField::Empty,
            left: Delimiter::default(),
            right: Delimiter::default(),
        };
        if c >= codes::DELIMITED_CODE {
            f.left = self.scan_delimiter(false)?;
            f.right = self.scan_delimiter(false)?;
        }
        match c % codes::DELIMITED_CODE {
            codes::ABOVE_CODE => {
                self.scan_normal_dimen()?;
                f.thickness = self.cur_val;
            }
            codes::OVER_CODE => f.thickness = DEFAULT_CODE,
            _ => f.thickness = 0,
        }
        self.lists.math.incompleat_noad = Some(Rc::new(f));
        Ok(())
    }

    pub(crate) fn fin_mlist(&mut self, p: Option<Noad>) -> R<Vec<Node>> {
        let q = match self.lists.math.incompleat_noad.take() {
            Some(inc) => {
                let mut f = Rc::unwrap_or_clone(inc);
                f.denominator = MathField::SubMlist(std::mem::take(&mut self.cur_list));
                match p {
                    None => vec![Node::Fraction(Rc::new(f))],
                    Some(p) => {
                        let MathField::SubMlist(num) = &mut f.numerator else { return Err(self.confusion("right")) };
                        let starts_with_left = matches!(num.first(), Some(Node::Noad(n)) if n.kind == LEFT);
                        let Some(d) = self.lists.math.delim_ptr.filter(|_| starts_with_left) else {
                            return Err(self.confusion("right"));
                        };
                        let rest = num.split_off(d.index + 1);
                        let mut q = std::mem::replace(num, rest);
                        q.push(Node::Fraction(Rc::new(f)));
                        q.push(Node::Noad(Rc::new(p)));
                        q
                    }
                }
            }
            None => {
                let mut l = std::mem::take(&mut self.cur_list);
                if let Some(p) = p {
                    l.push(Node::Noad(Rc::new(p)));
                }
                l
            }
        };
        self.pop_nest();
        Ok(q)
    }

    pub(crate) fn finish_math_group(&mut self) -> R<()> {
        self.unsave()?;
        let slot = FieldSlot::from_code(self.pop_saved_int());
        let p = self.fin_mlist(None)?;
        let simplified = match &p[..] {
            [Node::Noad(n)] if n.kind == ORD && n.subscr.is_empty() && n.supscr.is_empty() => Some(n.nucleus.clone()),
            _ => None,
        };
        let replaces_tail = matches!(&p[..], [Node::Noad(n)] if n.kind == ACCENT)
            && slot == FieldSlot::Nucleus
            && matches!(self.cur_list.last(), Some(Node::Noad(t)) if t.kind == ORD);
        if replaces_tail {
            let accent = p.into_iter().next().expect("the group holds one accent noad");
            *self.cur_list.last_mut().expect("the tail is an Ord noad") = accent;
            return Ok(());
        }
        let field = simplified.unwrap_or(MathField::SubMlist(p));
        *self.tail_noad_mut().field_mut(slot) = field;
        Ok(())
    }

    pub(crate) fn finish_vcenter(&mut self) -> R<()> {
        self.end_graf()?;
        self.unsave()?;
        let dim = self.pop_saved_int();
        let spec = self.pop_saved_int();
        let list = std::mem::take(&mut self.cur_list);
        let p = self.vpack(list, dim, spec)?;
        self.pop_nest();
        self.tail_append_noad(Noad { kind: VCENTER, nucleus: MathField::SubBox(Rc::new(p)), ..Noad::new() });
        Ok(())
    }

    fn math_left_right(&mut self) -> R<()> {
        let t = self.cur_chr as u8;
        if t != LEFT && self.cur_group != codes::MATH_LEFT_GROUP {
            if self.cur_group == codes::MATH_SHIFT_GROUP {
                self.scan_delimiter(false)?;
                self.print_err("Extra ");
                if t == MIDDLE {
                    self.print_esc("middle");
                    self.help(&["I'm ignoring a \\middle that had no matching \\left."]);
                } else {
                    self.print_esc("right");
                    self.help(&["I'm ignoring a \\right that had no matching \\left."]);
                }
                return self.error();
            }
            return self.off_save();
        }
        if self.prov.enabled {
            self.note_atom(t);
        }
        let mut p = Noad { kind: t, ..Noad::new() };
        p.delimiter = self.scan_delimiter(false)?;
        if t == MIDDLE {
            p.kind = RIGHT;
            p.subtype = MIDDLE;
        }
        let q = if t == LEFT {
            vec![Node::Noad(Rc::new(p))]
        } else {
            let q = self.fin_mlist(Some(p))?;
            self.unsave()?;
            q
        };
        if t != RIGHT {
            self.push_math(codes::MATH_LEFT_GROUP)?;
            let index = q.len() - 1;
            self.cur_list = q;
            self.lists.math.delim_ptr = Some(DelimPtr { index, is_left: t == LEFT });
        } else {
            self.tail_append_noad(Noad { kind: INNER, nucleus: MathField::SubMlist(q), ..Noad::new() });
        }
        Ok(())
    }

    pub(crate) fn flush_math(&mut self) {
        self.cur_list.clear();
        self.lists.math.incompleat_noad = None;
    }

    fn check_math_fonts(&mut self) -> R<bool> {
        let too_few = |e: &Engine, fam: u32, need: usize| {
            [TEXT_SIZE, SCRIPT_SIZE, SCRIPT_SCRIPT_SIZE]
                .iter()
                .any(|&s| e.font_param_count(e.fam_fnt(fam + s) as usize) < need)
        };
        if too_few(self, 2, TOTAL_MATHSY_PARAMS) {
            self.print_err("Math formula deleted: Insufficient symbol fonts");
            self.help(&[
                "Sorry, but I can't typeset math unless \\textfont 2",
                "and \\scriptfont 2 and \\scriptscriptfont 2 have all",
                "the \\fontdimen values needed in math symbol fonts.",
            ]);
            self.error()?;
            self.flush_math();
            return Ok(true);
        }
        if too_few(self, 3, TOTAL_MATHEX_PARAMS) {
            self.print_err("Math formula deleted: Insufficient extension fonts");
            self.help(&[
                "Sorry, but I can't typeset math unless \\textfont 3",
                "and \\scriptfont 3 and \\scriptscriptfont 3 have all",
                "the \\fontdimen values needed in math extension fonts.",
            ]);
            self.error()?;
            self.flush_math();
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn check_that_another_dollar_follows(&mut self) -> R<()> {
        self.get_x_token()?;
        if self.cur_cmd != Cmd::MATH_SHIFT {
            self.print_err("Display math should end with $$");
            self.help(&[
                "The `$' that I just saw supposedly matches a previous `$$'.",
                "So I shall assume that you typed `$$' both times.",
            ]);
            self.back_error()?;
        }
        Ok(())
    }

    fn retrieve_prototype_box(&self) -> Option<Rc<BoxNode>> {
        if self.mode == codes::MMODE as i32 { self.lists.math.lr_box.clone() } else { None }
    }

    fn after_math(&mut self) -> R<()> {
        if self.prov.enabled {
            self.note_formula_end();
        }
        let mut j = self.retrieve_prototype_box();
        let mut danger = self.check_math_fonts()?;
        let mut m = self.mode;
        let mut l = false;
        let mut p = self.fin_mlist(None)?;
        let a = if self.mode == -m {
            self.check_that_another_dollar_follows()?;
            let h = self.mlist_to_hlist(p, TEXT_STYLE, false)?;
            let mut a = self.hpack(h, 0, ADDITIONAL);
            a.lr_mode = DLIST;
            a.rehash();
            self.unsave()?;
            if self.pop_saved_int() == 1 {
                l = true;
            }
            j = self.retrieve_prototype_box();
            danger = self.check_math_fonts()?;
            m = self.mode;
            p = self.fin_mlist(None)?;
            Some(a)
        } else {
            None
        };
        if m < 0 {
            let surround = self.st.eqtb.dimen(codes::MATH_SURROUND_CODE);
            self.cur_list.push(Node::Math { width: surround, subtype: BEFORE });
            let h = self.mlist_to_hlist(p, TEXT_STYLE, self.mode > 0)?;
            self.cur_list.extend(h);
            self.cur_list.push(Node::Math { width: surround, subtype: AFTER });
            self.space_factor = 1000;
            self.unsave()
        } else {
            if a.is_none() {
                self.check_that_another_dollar_follows()?;
            }
            self.finish_displayed_math(p, a, j, l, danger)
        }
    }

    fn finish_displayed_math(
        &mut self,
        p: Vec<Node>,
        a: Option<BoxNode>,
        j: Option<Rc<BoxNode>>,
        l: bool,
        danger: bool,
    ) -> R<()> {
        let h = self.mlist_to_hlist(p, DISPLAY_STYLE, false)?;
        self.lists.adjust = Some(Vec::new());
        self.lists.pre_adjust = Some(Vec::new());
        let mut b = self.hpack(h, 0, ADDITIONAL);
        let t = self.lists.adjust.take().unwrap_or_default();
        let pre_t = self.lists.pre_adjust.take().unwrap_or_default();
        let mut total_shrink = [0i32; 4];
        for n in &b.list {
            if let Node::Glue(g) = n {
                total_shrink[g.spec.shrink_order as usize] += g.spec.shrink;
            }
        }
        let mut w = b.width;
        let z = self.st.eqtb.dimen(codes::DISPLAY_WIDTH_CODE);
        let mut s = self.st.eqtb.dimen(codes::DISPLAY_INDENT_CODE);
        if self.int_par(codes::PRE_DISPLAY_DIRECTION_CODE) < 0 {
            s = -s - z;
        }
        let (mut e, q) = match &a {
            Some(a) if !danger => (a.width, a.width + self.math_quad(TEXT_SIZE)),
            _ => (0, 0),
        };
        if w + q > z {
            if e != 0
                && (w - total_shrink[0] + q <= z
                    || total_shrink[1] != 0
                    || total_shrink[2] != 0
                    || total_shrink[3] != 0)
            {
                let list = b.take_list();
                b = self.hpack(list, z - q, EXACTLY);
            } else {
                e = 0;
                if w > z {
                    let list = b.take_list();
                    b = self.hpack(list, z, EXACTLY);
                }
            }
            w = b.width;
        }
        b.lr_mode = DLIST;
        b.rehash();
        let mut d = half(z - w);
        if e > 0 && d < 2 * e {
            d = half(z - w - e);
            if let Some(Node::Glue(_)) = b.list.first() {
                d = 0;
            }
        }
        self.cur_list.push(Node::Penalty(self.int_par(codes::PRE_DISPLAY_PENALTY_CODE)));
        let (g1, mut g2) = if d + s <= self.st.eqtb.dimen(codes::PRE_DISPLAY_SIZE_CODE) || l {
            (codes::ABOVE_DISPLAY_SKIP_CODE, codes::BELOW_DISPLAY_SKIP_CODE)
        } else {
            (codes::ABOVE_DISPLAY_SHORT_SKIP_CODE, codes::BELOW_DISPLAY_SHORT_SKIP_CODE)
        };
        let mut a = a;
        if l && e == 0 {
            let eq = a.take().expect("\\leqno leaves an equation number");
            self.app_display(j.as_deref(), eq, 0)?;
            self.cur_list.push(Node::Penalty(INF_PENALTY));
        } else {
            let g = self.st.eqtb.glue(g1);
            self.cur_list.push(Node::Glue(GlueNode::param(g, g1)));
        }
        let mut deferred_number = None;
        if e != 0 {
            let eq = a.take().expect("a nonzero number width comes from an equation number");
            let r = Node::kern(z - w - e - d, NORMAL);
            let list = if l {
                d = 0;
                vec![Node::Box(Rc::new(eq)), r, Node::Box(Rc::new(b))]
            } else {
                vec![Node::Box(Rc::new(b)), r, Node::Box(Rc::new(eq))]
            };
            b = self.hpack(list, 0, ADDITIONAL);
        } else if !l {
            deferred_number = a.take();
        }
        self.app_display(j.as_deref(), b, d)?;
        if let Some(eq) = deferred_number {
            self.cur_list.push(Node::Penalty(INF_PENALTY));
            let shift = z - eq.width;
            self.app_display(j.as_deref(), eq, shift)?;
            g2 = 0;
        }
        self.cur_list.extend(t);
        self.cur_list.extend(pre_t);
        self.cur_list.push(Node::Penalty(self.int_par(codes::POST_DISPLAY_PENALTY_CODE)));
        if g2 > 0 {
            let g = self.st.eqtb.glue(g2);
            self.cur_list.push(Node::Glue(GlueNode::param(g, g2)));
        }
        self.resume_after_display()
    }

    pub(crate) fn resume_after_display(&mut self) -> R<()> {
        if self.cur_group != codes::MATH_SHIFT_GROUP {
            return Err(self.confusion("display"));
        }
        self.unsave()?;
        self.prev_graf_read();
        self.prev_graf += 3;
        self.prev_graf_set();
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
        self.get_x_token()?;
        if self.cur_cmd != Cmd::SPACER {
            self.back_input()?;
        }
        if self.nest_ptr() == 1 {
            self.build_page()?;
        }
        Ok(())
    }

    fn app_display(&mut self, j: Option<&BoxNode>, b: BoxNode, d: i32) -> R<()> {
        let mut s = self.st.eqtb.dimen(codes::DISPLAY_INDENT_CODE);
        let x = self.int_par(codes::PRE_DISPLAY_DIRECTION_CODE);
        let b = if x == 0 {
            let mut b = b;
            b.shift = s + d;
            b.rehash();
            b
        } else {
            let z = self.st.eqtb.dimen(codes::DISPLAY_WIDTH_CODE);
            let p = b;
            let (mut d, mut e) = if x > 0 { (d, z - d - p.width) } else { (z - d - p.width, d) };
            let mut proto = None;
            if let Some(j) = j {
                let mut c = j.clone();
                c.height = p.height;
                c.depth = p.depth;
                s -= c.shift;
                d += s;
                e = e + c.width - z - s;
                proto = Some(c);
            }
            let inner: Vec<Node> = if p.lr_mode == DLIST {
                vec![Node::Box(Rc::new(p))]
            } else {
                let r = p.take_list();
                if r.is_empty() {
                    return Err(self.confusion("LR4"));
                }
                if x > 0 { r } else { r.into_iter().rev().collect() }
            };
            let (r, t) = match &proto {
                None => (Node::kern(0, NORMAL), Node::kern(0, NORMAL)),
                Some(c) => (c.list[0].clone(), c.list[1].clone()),
            };
            let mut list: Vec<Node> = Vec::with_capacity(inner.len() + 6);
            let begin_m = Node::Math { width: 0, subtype: codes::BEGIN_M_CODE as u8 };
            let end_m = Node::Math { width: 0, subtype: codes::END_M_CODE as u8 };
            let tail: Vec<Node> = match t {
                Node::Glue(g) => vec![cancel_glue(codes::RIGHT_SKIP_CODE, e, &g.spec), end_m, Node::Glue(g)],
                Node::Kern { subtype, .. } => vec![Node::Kern { width: e, subtype }, end_m],
                other => vec![other, end_m],
            };
            let r_is_glue = matches!(r, Node::Glue(_));
            match r {
                Node::Glue(g) => {
                    let cancel = cancel_glue(codes::LEFT_SKIP_CODE, d, &g.spec);
                    list.push(Node::Glue(g));
                    list.push(begin_m);
                    list.push(cancel);
                }
                Node::Kern { subtype, .. } => {
                    list.push(begin_m);
                    list.push(Node::Kern { width: d, subtype });
                }
                other => {
                    list.push(begin_m);
                    list.push(other);
                }
            }
            list.extend(inner);
            list.extend(tail);
            match proto {
                None if !r_is_glue => {
                    let mut b = self.hpack(list, 0, ADDITIONAL);
                    b.shift = s;
                    b.rehash();
                    b
                }
                None => unreachable!("without a prototype box both display edges are kerns"),
                Some(mut c) => {
                    c.set_list(list);
                    c
                }
            }
        };
        self.append_to_vlist(Rc::new(b));
        Ok(())
    }
}
