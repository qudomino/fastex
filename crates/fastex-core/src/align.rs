use crate::cmd::Cmd;
use crate::codes;
use crate::cs::Frozen;
use crate::engine::{Engine, R, ScannerStatus};
use crate::input::{InputLevel, TokLevel, TokenType};
use crate::lists::ADDITIONAL;
use crate::node::*;
use crate::state::{Glue, Loc, Meaning};
use crate::hash::{Domain, H128, Stream};
use crate::token::{Token, hash_tokens};
use std::rc::Rc;

const MAX_QUARTERWORD: usize = 255;
const SPANNED_TABSKIP: u8 = codes::TAB_SKIP_CODE as u8 + 1;
const INTERWOVEN: &str = "(interwoven alignment preambles are not allowed)";

#[derive(Clone)]
struct AlignRecord {
    u_part: Rc<[Token]>,
    v_part: Rc<[Token]>,
    width: i32,
    extra_info: u32,
    spans: Vec<(usize, i32)>,
}

impl AlignRecord {
    fn new(u_part: Rc<[Token]>, v_part: Rc<[Token]>) -> AlignRecord {
        AlignRecord { u_part, v_part, width: NULL_FLAG, extra_info: 0, spans: Vec::new() }
    }
}

#[derive(Clone)]
enum PreambleItem {
    Head,
    Glue(GlueNode),
    Record(AlignRecord),
}

#[derive(Default, Clone)]
struct AlignLevel {
    preamble: Vec<PreambleItem>,
    cur_align: Option<usize>,
    cur_span: Option<usize>,
    cur_loop: Option<usize>,
    align_state: i32,
    adjust: Vec<Node>,
    pre_adjust: Vec<Node>,
}

#[derive(Default, Clone)]
pub struct Alignments {
    cur: AlignLevel,
    stack: Vec<AlignLevel>,
    omit_template: Option<Rc<[Token]>>,
}

fn push_tokens(s: &mut Stream, t: &[Token]) {
    let h = hash_tokens(t);
    s.push(h.0);
    s.push(h.1);
}

fn push_index(s: &mut Stream, i: Option<usize>) {
    s.push(i.map_or(u64::MAX, |i| i as u64));
}

impl AlignLevel {
    fn hash_into(&self, s: &mut Stream) {
        s.push(self.preamble.len() as u64);
        for item in &self.preamble {
            match item {
                PreambleItem::Head => s.push(0),
                PreambleItem::Glue(g) => {
                    s.push(1);
                    let h = list_hash(&[Node::Glue(g.clone())]);
                    s.push(h.0);
                    s.push(h.1);
                }
                PreambleItem::Record(r) => {
                    s.push(2);
                    push_tokens(s, &r.u_part);
                    push_tokens(s, &r.v_part);
                    s.push(((r.width as u32 as u64) << 32) | r.extra_info as u64);
                    s.push(r.spans.len() as u64);
                    for &(n, w) in &r.spans {
                        s.push(((n as u64) << 32) | w as u32 as u64);
                    }
                }
            }
        }
        push_index(s, self.cur_align);
        push_index(s, self.cur_span);
        push_index(s, self.cur_loop);
        s.push(self.align_state as u32 as u64);
        for l in [&self.adjust, &self.pre_adjust] {
            let h = list_hash(l);
            s.push(h.0);
            s.push(h.1);
        }
    }
}

impl Alignments {
    pub fn hash(&self) -> H128 {
        let mut s = Stream::new(Domain::Node);
        s.push(self.stack.len() as u64);
        for l in self.stack.iter().chain(std::iter::once(&self.cur)) {
            l.hash_into(&mut s);
        }
        match &self.omit_template {
            None => s.push(0),
            Some(t) => push_tokens(&mut s, t),
        }
        s.finish()
    }

    fn record(&self, i: usize) -> &AlignRecord {
        match &self.cur.preamble[i] {
            PreambleItem::Record(r) => r,
            _ => unreachable!("alignment entries are positioned at alignrecords"),
        }
    }

    fn record_mut(&mut self, i: usize) -> &mut AlignRecord {
        match &mut self.cur.preamble[i] {
            PreambleItem::Record(r) => r,
            _ => unreachable!("alignment entries are positioned at alignrecords"),
        }
    }

    fn glue(&self, i: usize) -> &GlueNode {
        match &self.cur.preamble[i] {
            PreambleItem::Glue(g) => g,
            _ => unreachable!("alignrecords are separated by tabskip glue"),
        }
    }

    fn link(&self, i: usize) -> Option<usize> {
        (i + 1 < self.cur.preamble.len()).then_some(i + 1)
    }
}

fn tabskip_copy(g: &GlueNode) -> GlueNode {
    GlueNode { subtype: SPANNED_TABSKIP, leader: None, ..g.clone() }
}

fn glue_totals(list: &[Node]) -> ([i32; 4], [i32; 4]) {
    let (mut stretch, mut shrink) = ([0i32; 4], [0i32; 4]);
    for n in list {
        if let Node::Glue(g) = n {
            let s = &mut stretch[g.spec.stretch_order as usize];
            *s = s.wrapping_add(g.spec.stretch);
            let s = &mut shrink[g.spec.shrink_order as usize];
            *s = s.wrapping_add(g.spec.shrink);
        }
    }
    (stretch, shrink)
}

fn highest_order(totals: &[i32; 4]) -> u8 {
    (1..4).rev().find(|&o| totals[o] != 0).unwrap_or(0) as u8
}

fn unset_from_box(b: BoxNode, span_count: u16) -> UnsetNode {
    let (stretch, shrink) = glue_totals(&b.list);
    let so = highest_order(&stretch);
    let ho = highest_order(&shrink);
    UnsetNode {
        kind: b.kind,
        width: b.width,
        height: b.height,
        depth: b.depth,
        span_count,
        glue_stretch: stretch[so as usize],
        glue_shrink: shrink[ho as usize],
        glue_order: so,
        glue_sign: ho,
        list: b.take_list(),
    }
}

fn set_entry_glue(r: &UnsetNode, natural: i32, t: i32) -> (u8, u8, f64) {
    if t == natural {
        (NORMAL, NORMAL, 0.0)
    } else if t > natural {
        let set = if r.glue_stretch == 0 { 0.0 } else { (t - natural) as f64 / r.glue_stretch as f64 };
        (STRETCHING, r.glue_order, set)
    } else {
        let order = r.glue_sign;
        let set = if r.glue_shrink == 0 {
            0.0
        } else if order == NORMAL && natural - t > r.glue_shrink {
            1.0
        } else {
            (natural - t) as f64 / r.glue_shrink as f64
        };
        (SHRINKING, order, set)
    }
}

impl Engine {
    fn push_alignment(&mut self) {
        let saved = AlignLevel {
            preamble: std::mem::take(&mut self.lists.align.cur.preamble),
            cur_align: self.lists.align.cur.cur_align,
            cur_span: self.lists.align.cur.cur_span,
            cur_loop: self.lists.align.cur.cur_loop,
            align_state: self.align_state,
            adjust: std::mem::take(&mut self.lists.align.cur.adjust),
            pre_adjust: std::mem::take(&mut self.lists.align.cur.pre_adjust),
        };
        self.lists.align.stack.push(saved);
    }

    fn pop_alignment(&mut self) {
        let saved = self.lists.align.stack.pop().expect("pop_alignment matches a push_alignment");
        self.align_state = saved.align_state;
        self.lists.align.cur = saved;
    }

    fn get_x_or_protected(&mut self) -> R<()> {
        loop {
            self.get_token()?;
            if self.cur_cmd <= Cmd::MAX_COMMAND {
                return Ok(());
            }
            if self.cur_cmd >= Cmd::CALL
                && self.cur_cmd < Cmd::END_TEMPLATE
                && let Some(cs) = self.cur_cs
                && let Meaning::Macro(m) = self.meaning(cs)
                && m.flags.protected()
            {
                return Ok(());
            }
            self.expand()?;
        }
    }

    pub fn init_align(&mut self) -> R<()> {
        let save_cs_ptr = self.cur_cs;
        self.push_alignment();
        self.align_state = -1_000_000;
        if self.mode == codes::MMODE as i32 && (!self.cur_list.is_empty() || self.lists.math.incompleat_noad.is_some())
        {
            self.print_err("Improper ");
            self.print_esc("halign");
            self.print_raw(" inside $$'s");
            self.help(&[
                "Displays can use special alignments (like \\eqalignno)",
                "only if nothing but the alignment itself is between $$'s.",
                "So I've deleted the formulas that preceded this alignment.",
            ]);
            self.error()?;
            self.flush_math();
        }
        self.push_nest()?;
        if self.mode == codes::MMODE as i32 {
            self.mode = -(codes::VMODE as i32);
            self.prev_depth = self.lists.nest[self.lists.nest.len() - 2].prev_depth;
        } else if self.mode > 0 {
            self.mode = -self.mode;
        }
        self.scan_spec(codes::ALIGN_GROUP, None)?;
        self.lists.align.cur.preamble = vec![PreambleItem::Head];
        self.lists.align.cur.cur_align = Some(0);
        self.lists.align.cur.cur_loop = None;
        self.scanner_status = ScannerStatus::Aligning;
        self.warning_index = save_cs_ptr;
        self.align_state = -1_000_000;
        loop {
            let g = GlueNode::param(self.st.eqtb.glue(codes::TAB_SKIP_CODE), codes::TAB_SKIP_CODE);
            self.append_to_preamble(PreambleItem::Glue(g));
            if self.cur_cmd == Cmd::CAR_RET {
                break;
            }
            let u_part = self.scan_u_template()?;
            self.append_to_preamble(PreambleItem::Record(AlignRecord::new(u_part, Rc::from([]))));
            let v_part = self.scan_v_template()?;
            let i = self.lists.align.cur.preamble.len() - 1;
            self.lists.align.record_mut(i).v_part = v_part;
        }
        self.scanner_status = ScannerStatus::Normal;
        self.new_save_level(codes::ALIGN_GROUP)?;
        self.begin_every(codes::EVERY_CR_LOC, codes::EVERY_CR_TEXT)?;
        self.align_peek()
    }

    fn append_to_preamble(&mut self, item: PreambleItem) {
        let cur = &mut self.lists.align.cur;
        cur.preamble.push(item);
        cur.cur_align = Some(cur.preamble.len() - 1);
    }

    fn get_preamble_token(&mut self) -> R<()> {
        loop {
            self.get_token()?;
            while self.cur_chr == codes::SPAN_CODE && self.cur_cmd == Cmd::TAB_MARK {
                self.get_token()?;
                if self.cur_cmd > Cmd::MAX_COMMAND {
                    self.expand()?;
                    self.get_token()?;
                }
            }
            if self.cur_cmd == Cmd::ENDV {
                return Err(self.fatal_error(INTERWOVEN));
            }
            if self.cur_cmd == Cmd::ASSIGN_GLUE && self.cur_chr == codes::TAB_SKIP_CODE {
                self.scan_optional_equals()?;
                self.scan_glue(codes::GLUE_VAL)?;
                let global = self.int_par(codes::GLOBAL_DEFS_CODE) > 0;
                let loc = Loc::GluePar(codes::TAB_SKIP_CODE as u16);
                if self.cur_glue_shared {
                    self.define(loc, self.cur_glue, global);
                } else {
                    self.define_fresh(loc, self.cur_glue, global);
                }
                continue;
            }
            return Ok(());
        }
    }

    fn is_template_delimiter(&self) -> bool {
        self.cur_cmd <= Cmd::CAR_RET && self.cur_cmd >= Cmd::TAB_MARK && self.align_state == -1_000_000
    }

    fn scan_u_template(&mut self) -> R<Rc<[Token]>> {
        self.hold_buf.clear();
        loop {
            self.get_preamble_token()?;
            if self.cur_cmd == Cmd::MAC_PARAM {
                break;
            }
            if self.is_template_delimiter() {
                let cur = &mut self.lists.align.cur;
                if self.hold_buf.is_empty() && cur.cur_loop.is_none() && self.cur_cmd == Cmd::TAB_MARK {
                    cur.cur_loop = cur.cur_align;
                } else {
                    self.print_err("Missing # inserted in alignment preamble");
                    self.help(&[
                        "There should be exactly one # between &'s, when an",
                        "\\halign or \\valign is being set up. In this case you had",
                        "none, so I've put one in; maybe that will work.",
                    ]);
                    self.back_error()?;
                    break;
                }
            } else if self.cur_cmd != Cmd::SPACER || !self.hold_buf.is_empty() {
                self.hold_buf.push(self.cur_tok);
            }
        }
        Ok(Rc::from(self.hold_buf.as_slice()))
    }

    fn scan_v_template(&mut self) -> R<Rc<[Token]>> {
        self.hold_buf.clear();
        loop {
            self.get_preamble_token()?;
            if self.is_template_delimiter() {
                break;
            }
            if self.cur_cmd == Cmd::MAC_PARAM {
                self.print_err("Only one # is allowed per tab");
                self.help(&[
                    "There should be exactly one # between &'s, when an",
                    "\\halign or \\valign is being set up. In this case you had",
                    "more than one, so I'm ignoring all but the first.",
                ]);
                self.error()?;
                continue;
            }
            self.hold_buf.push(self.cur_tok);
        }
        self.hold_buf.push(Token::cs(self.frozen(Frozen::EndTemplate)));
        Ok(Rc::from(self.hold_buf.as_slice()))
    }

    fn align_peek(&mut self) -> R<()> {
        loop {
            self.align_state = 1_000_000;
            loop {
                self.get_x_or_protected()?;
                if self.cur_cmd != Cmd::SPACER {
                    break;
                }
            }
            if self.cur_cmd == Cmd::NO_ALIGN {
                self.scan_left_brace()?;
                self.new_save_level(codes::NO_ALIGN_GROUP)?;
                if self.mode == -(codes::VMODE as i32) {
                    self.normal_paragraph();
                }
                return Ok(());
            }
            if self.cur_cmd == Cmd::RIGHT_BRACE {
                return self.fin_align();
            }
            if self.cur_cmd == Cmd::CAR_RET && self.cur_chr == codes::CR_CR_CODE {
                continue;
            }
            self.init_row()?;
            return self.init_col();
        }
    }

    fn init_row(&mut self) -> R<()> {
        self.push_nest()?;
        self.mode = (-(codes::HMODE as i32) - codes::VMODE as i32) - self.mode;
        if self.mode == -(codes::HMODE as i32) {
            self.space_factor = 0;
        } else {
            self.prev_depth = 0;
        }
        let first = tabskip_copy(self.lists.align.glue(1));
        self.cur_list.push(Node::Glue(first));
        let al = &mut self.lists.align;
        al.cur.cur_align = al.link(1);
        al.cur.adjust.clear();
        al.cur.pre_adjust.clear();
        self.init_span(self.lists.align.cur.cur_align)
    }

    fn init_span(&mut self, p: Option<usize>) -> R<()> {
        self.push_nest()?;
        if self.mode == -(codes::HMODE as i32) {
            self.space_factor = 1000;
        } else {
            self.prev_depth = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
            self.normal_paragraph();
        }
        self.lists.align.cur.cur_span = p;
        Ok(())
    }

    fn init_col(&mut self) -> R<()> {
        let ca = self.lists.align.cur.cur_align.expect("a column starts at an alignrecord");
        self.lists.align.record_mut(ca).extra_info = self.cur_cmd.0 as u32;
        if self.cur_cmd == Cmd::OMIT {
            self.align_state = 0;
            Ok(())
        } else {
            self.back_input()?;
            let u = self.lists.align.record(ca).u_part.clone();
            self.begin_token_list(u, TokenType::U_TEMPLATE)
        }
    }

    pub fn insert_v_template(&mut self) -> R<()> {
        let ca = match self.lists.align.cur.cur_align {
            Some(ca) if self.scanner_status != ScannerStatus::Aligning => ca,
            _ => return Err(self.fatal_error(INTERWOVEN)),
        };
        let rec = self.lists.align.record_mut(ca);
        let template_cmd = rec.extra_info;
        rec.extra_info = self.cur_chr;
        let template = if template_cmd == Cmd::OMIT.0 as u32 {
            self.omit_template()
        } else {
            self.lists.align.record(ca).v_part.clone()
        };
        self.begin_token_list(template, TokenType::V_TEMPLATE)?;
        self.align_state = 1_000_000;
        Ok(())
    }

    fn omit_template(&mut self) -> Rc<[Token]> {
        if let Some(t) = &self.lists.align.omit_template {
            return t.clone();
        }
        let t: Rc<[Token]> = Rc::from([Token::cs(self.frozen(Frozen::EndTemplate))]);
        self.lists.align.omit_template = Some(t.clone());
        t
    }

    fn fin_col(&mut self) -> R<bool> {
        let Some(ca) = self.lists.align.cur.cur_align else { return Err(self.confusion("endv")) };
        let Some(q) = self.lists.align.link(ca) else { return Err(self.confusion("endv")) };
        if self.align_state < 500_000 {
            return Err(self.fatal_error(INTERWOVEN));
        }
        let mut p = self.lists.align.link(q);
        if p.is_none() && self.lists.align.record(ca).extra_info < codes::CR_CODE {
            if let Some(cl) = self.lists.align.cur.cur_loop {
                p = Some(self.lengthen_preamble(cl));
            } else {
                self.print_err("Extra alignment tab has been changed to ");
                self.print_esc("cr");
                self.help(&[
                    "You have given more \\span or & marks than there were",
                    "in the preamble to the \\halign or \\valign now in progress.",
                    "So I'll assume that you meant to type \\cr instead.",
                ]);
                self.lists.align.record_mut(ca).extra_info = codes::CR_CODE;
                self.error()?;
            }
        }
        let extra = self.lists.align.record(ca).extra_info;
        if extra != codes::SPAN_CODE {
            self.unsave()?;
            self.new_save_level(codes::ALIGN_GROUP)?;
            self.package_unset_entry(ca)?;
            let g = tabskip_copy(self.lists.align.glue(q));
            self.cur_list.push(Node::Glue(g));
            if extra >= codes::CR_CODE {
                return Ok(true);
            }
            self.init_span(p)?;
        }
        self.align_state = 1_000_000;
        loop {
            self.get_x_or_protected()?;
            if self.cur_cmd != Cmd::SPACER {
                break;
            }
        }
        self.lists.align.cur.cur_align = p;
        self.init_col()?;
        Ok(false)
    }

    fn lengthen_preamble(&mut self, cur_loop: usize) -> usize {
        let al = &mut self.lists.align;
        let src = al.record(cur_loop + 1);
        let rec = AlignRecord::new(src.u_part.clone(), src.v_part.clone());
        al.cur.preamble.push(PreambleItem::Record(rec));
        let p = al.cur.preamble.len() - 1;
        let next_loop = cur_loop + 2;
        let g = tabskip_copy(al.glue(next_loop));
        al.cur.preamble.push(PreambleItem::Glue(g));
        al.cur.cur_loop = Some(next_loop);
        p
    }

    fn package_unset_entry(&mut self, ca: usize) -> R<()> {
        let list = std::mem::take(&mut self.cur_list);
        let (u, w) = if self.mode == -(codes::HMODE as i32) {
            self.lists.adjust = Some(std::mem::take(&mut self.lists.align.cur.adjust));
            self.lists.pre_adjust = Some(std::mem::take(&mut self.lists.align.cur.pre_adjust));
            let u = self.hpack(list, 0, ADDITIONAL);
            self.lists.align.cur.adjust = self.lists.adjust.take().unwrap_or_default();
            self.lists.align.cur.pre_adjust = self.lists.pre_adjust.take().unwrap_or_default();
            let w = u.width;
            (u, w)
        } else {
            let u = self.vpackage(list, 0, ADDITIONAL, 0)?;
            let w = u.height;
            (u, w)
        };
        let cs = self.lists.align.cur.cur_span.expect("an entry spans from an alignrecord");
        let mut n = 0;
        if cs != ca {
            n = (ca - cs) / 2;
            if n > MAX_QUARTERWORD {
                return Err(self.confusion("256 spans"));
            }
            let spans = &mut self.lists.align.record_mut(cs).spans;
            match spans.binary_search_by_key(&n, |&(k, _)| k) {
                Ok(i) => spans[i].1 = spans[i].1.max(w),
                Err(i) => spans.insert(i, (n, w)),
            }
        } else {
            let rec = self.lists.align.record_mut(ca);
            if w > rec.width {
                rec.width = w;
            }
        }
        let unset = unset_from_box(u, n as u16);
        self.pop_nest();
        self.cur_list.push(Node::Unset(Rc::new(unset)));
        Ok(())
    }

    fn fin_row(&mut self) -> R<()> {
        let list = std::mem::take(&mut self.cur_list);
        if self.mode == -(codes::HMODE as i32) {
            let b = self.hpack(list, 0, ADDITIONAL);
            self.pop_nest();
            let pre = std::mem::take(&mut self.lists.align.cur.pre_adjust);
            self.cur_list.extend(pre);
            let row = unset_row(b);
            self.append_unset_to_vlist(row);
            let adjust = std::mem::take(&mut self.lists.align.cur.adjust);
            self.cur_list.extend(adjust);
        } else {
            let b = self.vpack(list, 0, ADDITIONAL)?;
            self.pop_nest();
            self.cur_list.push(Node::Unset(Rc::new(unset_row(b))));
            self.space_factor = 1000;
        }
        self.begin_every(codes::EVERY_CR_LOC, codes::EVERY_CR_TEXT)?;
        self.align_peek()
    }

    fn append_unset_to_vlist(&mut self, row: UnsetNode) {
        if self.prev_depth > self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE) {
            let baseline = self.st.eqtb.glue(codes::BASELINE_SKIP_CODE);
            let d = baseline.width - self.prev_depth - row.height;
            let g = if d < self.st.eqtb.dimen(codes::LINE_SKIP_LIMIT_CODE) {
                GlueNode::param(self.st.eqtb.glue(codes::LINE_SKIP_CODE), codes::LINE_SKIP_CODE)
            } else {
                GlueNode::skip_param(Glue { width: d, ..baseline }, codes::BASELINE_SKIP_CODE)
            };
            self.cur_list.push(Node::Glue(g));
        }
        self.prev_depth = row.depth;
        self.cur_list.push(Node::Unset(Rc::new(row)));
    }

    fn fin_align(&mut self) -> R<()> {
        if self.cur_group != codes::ALIGN_GROUP {
            return Err(self.confusion("align1"));
        }
        self.unsave()?;
        if self.cur_group != codes::ALIGN_GROUP {
            return Err(self.confusion("align0"));
        }
        self.unsave()?;
        let in_display = self.lists.nest.last().is_some_and(|l| l.mode == codes::MMODE as i32);
        let o = if in_display { self.st.eqtb.dimen(codes::DISPLAY_INDENT_CODE) } else { 0 };
        let halign = self.mode == -(codes::VMODE as i32);
        let proto_list = self.column_widths_as_unset_boxes(halign);
        let dim = self.pop_saved_int();
        let spec = self.pop_saved_int();
        self.lists.pack_begin_line = -self.lists.mode_line;
        let proto = if halign {
            let rule_save = self.st.eqtb.dimen(codes::OVERFULL_RULE_CODE);
            self.st.eqtb.dimen_pars[codes::OVERFULL_RULE_CODE as usize].v = 0;
            let p = self.hpack(proto_list, dim, spec);
            self.st.eqtb.dimen_pars[codes::OVERFULL_RULE_CODE as usize].v = rule_save;
            p
        } else {
            let swapped = proto_list.into_iter().map(swap_unset_width_and_height).collect();
            let mut p = self.vpack(swapped, dim, spec)?;
            let restored = std::mem::take(&mut p.list).into_iter().map(swap_unset_width_and_height).collect();
            p.list = restored;
            p
        };
        self.lists.pack_begin_line = 0;
        let rows = std::mem::take(&mut self.cur_list);
        let mut set = Vec::with_capacity(rows.len());
        for node in rows {
            set.push(match node {
                Node::Unset(row) => Node::Box(Rc::new(set_row(&proto, &row, halign, o, in_display))),
                Node::Rule { mut width, mut height, mut depth } => {
                    if width == NULL_FLAG {
                        width = proto.width;
                    }
                    if height == NULL_FLAG {
                        height = proto.height;
                    }
                    if depth == NULL_FLAG {
                        depth = proto.depth;
                    }
                    let rule = Node::Rule { width, height, depth };
                    if o != 0 {
                        let mut b = self.hpack(vec![rule], 0, ADDITIONAL);
                        b.shift = o;
                        b.rehash();
                        Node::Box(Rc::new(b))
                    } else {
                        rule
                    }
                }
                other => other,
            });
        }
        self.cur_list = set;
        self.pop_alignment();
        let (prev_depth, space_factor) = (self.prev_depth, self.space_factor);
        let clang = self.lists.clang;
        let list = self.pop_nest();
        if self.mode == codes::MMODE as i32 {
            return self.finish_display_alignment(list, prev_depth);
        }
        self.prev_depth = prev_depth;
        self.space_factor = space_factor;
        self.lists.clang = clang;
        self.cur_list.extend(list);
        if self.mode == codes::VMODE as i32 {
            self.build_page()?;
        }
        Ok(())
    }

    fn finish_display_alignment(&mut self, list: Vec<Node>, prev_depth: i32) -> R<()> {
        self.do_assignments()?;
        if self.cur_cmd != Cmd::MATH_SHIFT {
            self.print_err("Missing $$ inserted");
            self.help(&[
                "Displays can use special alignments (like \\eqalignno)",
                "only if nothing but the alignment itself is between $$'s.",
            ]);
            self.back_error()?;
        } else {
            self.check_that_another_dollar_follows()?;
        }
        self.lists.math.lr_box = None;
        self.pop_nest();
        self.cur_list.push(Node::Penalty(self.int_par(codes::PRE_DISPLAY_PENALTY_CODE)));
        let above = self.st.eqtb.glue(codes::ABOVE_DISPLAY_SKIP_CODE);
        self.cur_list.push(Node::Glue(GlueNode::param(above, codes::ABOVE_DISPLAY_SKIP_CODE)));
        self.cur_list.extend(list);
        self.cur_list.push(Node::Penalty(self.int_par(codes::POST_DISPLAY_PENALTY_CODE)));
        let below = self.st.eqtb.glue(codes::BELOW_DISPLAY_SKIP_CODE);
        self.cur_list.push(Node::Glue(GlueNode::param(below, codes::BELOW_DISPLAY_SKIP_CODE)));
        self.prev_depth = prev_depth;
        self.resume_after_display()
    }

    fn column_widths_as_unset_boxes(&mut self, halign: bool) -> Vec<Node> {
        let mut items = std::mem::take(&mut self.lists.align.cur.preamble);
        let mut q = 2;
        while q < items.len() {
            let p = q + 2;
            let PreambleItem::Record(rec) = &mut items[q] else { unreachable!("alignrecords sit at even positions") };
            let nullified = rec.width == NULL_FLAG;
            if nullified {
                rec.width = 0;
            }
            let width = rec.width;
            let spans = std::mem::take(&mut rec.spans);
            if nullified && let PreambleItem::Glue(g) = &mut items[q + 1] {
                g.spec = Glue::ZERO;
                g.is_zero_glue = true;
            }
            if !spans.is_empty() {
                let PreambleItem::Glue(g) = &items[q + 1] else {
                    unreachable!("tabskip glue follows each alignrecord")
                };
                let t = width + g.spec.width;
                let PreambleItem::Record(next) = &mut items[p] else {
                    unreachable!("a spanned entry reaches a later alignrecord")
                };
                for (n, w) in spans {
                    let w = w - t;
                    if n == 1 {
                        next.width = next.width.max(w);
                        continue;
                    }
                    match next.spans.binary_search_by_key(&(n - 1), |&(k, _)| k) {
                        Ok(i) => next.spans[i].1 = next.spans[i].1.max(w),
                        Err(i) => next.spans.insert(i, (n - 1, w)),
                    }
                }
            }
            q = p;
        }
        let kind = if halign { BoxKind::H } else { BoxKind::V };
        items
            .into_iter()
            .skip(1)
            .map(|item| match item {
                PreambleItem::Glue(g) => Node::Glue(g),
                PreambleItem::Record(r) => Node::Unset(Rc::new(UnsetNode {
                    kind,
                    width: r.width,
                    height: 0,
                    depth: 0,
                    span_count: 0,
                    glue_stretch: 0,
                    glue_shrink: 0,
                    glue_order: NORMAL,
                    glue_sign: NORMAL,
                    list: Vec::new(),
                })),
                PreambleItem::Head => unreachable!("the preamble list starts after align_head"),
            })
            .collect()
    }

    pub fn do_endv(&mut self) -> R<()> {
        if self.int_par(crate::state::PARTOKEN_CONTEXT_CODE) > 1 && self.mode == codes::HMODE as i32 {
            return self.insert_par_token_before_cur();
        }
        let levels = std::iter::once(&self.cur).chain(self.input_stack.iter().rev());
        let mut in_v_template = false;
        for level in levels {
            match level {
                InputLevel::Tokens(t) if t.kind == TokenType::V_TEMPLATE => {
                    in_v_template = t.loc >= t.toks.len();
                    break;
                }
                InputLevel::Tokens(t) if t.loc >= t.toks.len() => {}
                InputLevel::Backed { read: true, .. } => {}
                _ => break,
            }
        }
        if !in_v_template {
            return Err(self.fatal_error(INTERWOVEN));
        }
        if self.cur_group == codes::ALIGN_GROUP {
            self.end_graf()?;
            if self.fin_col()? {
                self.fin_row()?;
            }
            Ok(())
        } else {
            self.off_save()
        }
    }

    pub fn end_no_align_group(&mut self) -> R<()> {
        if self.int_par(crate::state::PARTOKEN_CONTEXT_CODE) > 1 && self.mode == codes::HMODE as i32 {
            return self.insert_par_token_before_cur();
        }
        self.end_graf()?;
        self.unsave()?;
        self.align_peek()
    }

    fn insert_par_token_before_cur(&mut self) -> R<()> {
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

fn unset_row(b: BoxNode) -> UnsetNode {
    UnsetNode {
        kind: b.kind,
        width: b.width,
        height: b.height,
        depth: b.depth,
        span_count: 0,
        glue_stretch: 0,
        glue_shrink: 0,
        glue_order: b.glue_order,
        glue_sign: b.glue_sign,
        list: b.take_list(),
    }
}

fn swap_unset_width_and_height(n: Node) -> Node {
    match n {
        Node::Unset(u) => {
            let mut u = Rc::unwrap_or_clone(u);
            std::mem::swap(&mut u.width, &mut u.height);
            Node::Unset(Rc::new(u))
        }
        other => other,
    }
}

fn proto_width(n: &Node) -> i32 {
    match n {
        Node::Unset(u) => u.width,
        _ => unreachable!("the prototype row alternates tabskip glue and unset boxes"),
    }
}

fn set_row(proto: &BoxNode, row: &UnsetNode, halign: bool, o: i32, in_display: bool) -> BoxNode {
    let mut list = Vec::with_capacity(row.list.len());
    let mut s = 1;
    let mut nodes = row.list.iter();
    if let Some(first) = nodes.next() {
        list.push(first.clone());
    }
    while let Some(entry) = nodes.next() {
        let Node::Unset(r) = entry else { unreachable!("an unset row alternates tabskip glue and unset entries") };
        let mut t = proto_width(&proto.list[s]);
        let w = t;
        let mut spanned = Vec::new();
        for _ in 0..r.span_count {
            s += 1;
            let Node::Glue(v) = &proto.list[s] else { unreachable!("tabskip glue separates prototype columns") };
            spanned.push(Node::Glue(tabskip_copy(v)));
            t += v.spec.width;
            if proto.glue_sign == STRETCHING {
                if v.spec.stretch_order == proto.glue_order {
                    t += crate::lists::tex_round(proto.glue_set * v.spec.stretch as f64);
                }
            } else if proto.glue_sign == SHRINKING && v.spec.shrink_order == proto.glue_order {
                t -= crate::lists::tex_round(proto.glue_set * v.spec.shrink as f64);
            }
            s += 1;
            let col = proto_width(&proto.list[s]);
            let mut empty = BoxNode::null_box();
            if halign {
                empty.width = col;
            } else {
                empty.kind = BoxKind::V;
                empty.height = col;
            }
            empty.rehash();
            spanned.push(Node::Box(Rc::new(empty)));
            t += col;
        }
        let entry_box = if halign {
            let (sign, order, set) = set_entry_glue(r, r.width, t);
            let mut b = BoxNode::new(BoxKind::H, w, row.height, row.depth, r.list.clone());
            b.glue_sign = sign;
            b.glue_order = order;
            b.glue_set = set;
            b
        } else {
            let (sign, order, set) = set_entry_glue(r, r.height, t);
            let mut b = BoxNode::new(BoxKind::V, row.width, w, r.depth, r.list.clone());
            b.glue_sign = sign;
            b.glue_order = order;
            b.glue_set = set;
            b
        };
        let mut entry_box = entry_box;
        entry_box.rehash();
        list.push(Node::Box(Rc::new(entry_box)));
        list.extend(spanned);
        if let Some(g) = nodes.next() {
            list.push(g.clone());
        }
        s += 2;
    }
    let (width, height) = if halign { (proto.width, row.height) } else { (row.width, proto.height) };
    let kind = if halign { BoxKind::H } else { BoxKind::V };
    let mut b = BoxNode::new(kind, width, height, row.depth, list);
    b.glue_order = proto.glue_order;
    b.glue_sign = proto.glue_sign;
    b.glue_set = proto.glue_set;
    b.shift = o;
    if halign && in_display {
        b.lr_mode = DLIST;
    }
    b.rehash();
    b
}
