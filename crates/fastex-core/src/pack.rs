use crate::arith::MAX_DIMEN;
use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::group::SaveEntry;
use crate::lists::{ADDITIONAL, EXACTLY, NULL_FONT};
use crate::node::*;
use crate::state::{Glue, Loc};
use std::rc::Rc;

pub fn end_lr_type(subtype: u8) -> u8 {
    codes::L_CODE as u8 * (subtype / codes::L_CODE as u8) + codes::END_M_CODE as u8
}

pub const INF_BAD: i32 = 10000;
pub const DEFAULT_RULE: i32 = 26214;

pub fn badness(t: i32, s: i32) -> i32 {
    if t == 0 {
        return 0;
    }
    if s <= 0 {
        return INF_BAD;
    }
    let r = if t <= 7230584 {
        (t * 297) / s
    } else if s >= 1663497 {
        t / (s / 297)
    } else {
        t
    };
    if r > 1290 { INF_BAD } else { (r * r * r + 0o400000) / 0o1000000 }
}

#[derive(Default)]
struct GlueTotals {
    stretch: [i32; 4],
    shrink: [i32; 4],
}

impl GlueTotals {
    fn add(&mut self, g: &Glue) {
        self.stretch[g.stretch_order as usize] += g.stretch;
        self.shrink[g.shrink_order as usize] += g.shrink;
    }

    fn stretch_order(&self) -> u8 {
        (1..4).rev().find(|&o| self.stretch[o] != 0).unwrap_or(0) as u8
    }

    fn shrink_order(&self) -> u8 {
        (1..4).rev().find(|&o| self.shrink[o] != 0).unwrap_or(0) as u8
    }
}

enum Report {
    None,
    Pending,
}

impl Engine {
    fn char_height_depth_width(&self, font: u32, c: u32) -> (i32, i32, i32) {
        match self.font_char(font, c) {
            Some(i) => (i.height, i.depth, i.width),
            None => (0, 0, 0),
        }
    }

    pub fn char_width(&self, font: u32, c: u32) -> i32 {
        self.char_height_depth_width(font, c).2
    }

    pub fn hpack(&mut self, list: Vec<Node>, w: i32, m: i32) -> BoxNode {
        self.last_badness = 0;
        self.segments.packaged();
        let (mut h, mut d, mut x) = (0, 0, 0);
        let mut totals = GlueTotals::default();
        let collecting = self.lists.adjust.is_some() || self.lists.pre_adjust.is_some();
        let mut kept: Vec<Node> = if collecting { Vec::with_capacity(list.len()) } else { Vec::new() };
        let mut measure = |e: &mut Engine, p: &Node| match p {
            Node::Char { font, c, .. } => {
                let (ch, cd, cw) = e.char_height_depth_width(*font, *c);
                x += cw;
                h = h.max(ch);
                d = d.max(cd);
            }
            Node::Ligature(l) => {
                let (ch, cd, cw) = e.char_height_depth_width(l.font, l.c);
                x += cw;
                h = h.max(ch);
                d = d.max(cd);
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
                totals.add(&g.spec);
                if g.subtype >= A_LEADERS
                    && let Some(l) = &g.leader
                {
                    let (lh, ld) = leader_height_depth(l);
                    h = h.max(lh);
                    d = d.max(ld);
                }
            }
            Node::Kern { width, .. } | Node::Math { width, .. } | Node::MarginKern { width, .. } => x += width,
            n @ Node::Whatsit(_) => {
                if let Some((ww, wh, wd)) = crate::pdfwhatsit::whatsit_size(n) {
                    x += ww;
                    h = h.max(wh);
                    d = d.max(wd);
                }
            }
            _ => {}
        };
        let list = if collecting {
            for p in list {
                match p {
                    Node::Adjust(a) => {
                        let target = if a.pre { &mut self.lists.pre_adjust } else { &mut self.lists.adjust };
                        let target = target.as_mut().expect("hpack moves adjustments only while collecting them");
                        target.extend(a.list.iter().cloned());
                    }
                    Node::Ins(_) | Node::Mark(_) => {
                        self.lists
                            .adjust
                            .as_mut()
                            .expect("hpack moves insertions only while collecting adjustments")
                            .push(p);
                    }
                    p => {
                        measure(self, &p);
                        kept.push(p);
                    }
                }
            }
            kept
        } else {
            for p in &list {
                measure(self, p);
            }
            list
        };
        let w = if m == ADDITIONAL { x + w } else { w };
        let mut r = BoxNode::new(BoxKind::H, w, h, d, Vec::new());
        let mut list = list;
        let lr = self.hpack_lr_scan(&mut list);
        let x = w - x;
        let mut report = Report::None;
        if x == 0 {
        } else if x > 0 {
            let o = totals.stretch_order();
            r.glue_order = o;
            r.glue_sign = STRETCHING;
            if totals.stretch[o as usize] != 0 {
                r.glue_set = x as f64 / totals.stretch[o as usize] as f64;
            } else {
                r.glue_sign = NORMAL;
                r.glue_set = 0.0;
            }
            if o == NORMAL && !list.is_empty() {
                self.last_badness = badness(x, totals.stretch[0]);
                if self.last_badness > self.int_par(codes::HBADNESS_CODE) {
                    self.print_ln();
                    self.print_nl_capturing(if self.last_badness > 100 { "Underfull" } else { "Loose" });
                    self.print_raw(" \\hbox (badness ");
                    self.print_int(self.last_badness);
                    report = Report::Pending;
                }
            }
        } else {
            let o = totals.shrink_order();
            r.glue_order = o;
            r.glue_sign = SHRINKING;
            if totals.shrink[o as usize] != 0 {
                r.glue_set = (-x) as f64 / totals.shrink[o as usize] as f64;
            } else {
                r.glue_sign = NORMAL;
                r.glue_set = 0.0;
            }
            let hfuzz = self.st.eqtb.dimen(codes::HFUZZ_CODE);
            if totals.shrink[o as usize] < -x && o == NORMAL && !list.is_empty() {
                self.last_badness = 1_000_000;
                r.glue_set = 1.0;
                let excess = -x - totals.shrink[0];
                if excess > hfuzz || self.int_par(codes::HBADNESS_CODE) < 100 {
                    let overfull_rule = self.st.eqtb.dimen(codes::OVERFULL_RULE_CODE);
                    if overfull_rule > 0 && excess > hfuzz {
                        list.push(Node::Rule {
                            width: overfull_rule,
                            height: NULL_FLAG,
                            depth: NULL_FLAG,
                            span: Span::NONE,
                        });
                    }
                    self.print_ln();
                    self.print_nl_capturing("Overfull \\hbox (");
                    self.print_scaled(excess);
                    self.print_raw("pt too wide");
                    report = Report::Pending;
                }
            } else if o == NORMAL && !list.is_empty() {
                self.last_badness = badness(-x, totals.shrink[0]);
                if self.last_badness > self.int_par(codes::HBADNESS_CODE) {
                    self.print_ln();
                    self.print_nl_capturing("Tight \\hbox (badness ");
                    self.print_int(self.last_badness);
                    report = Report::Pending;
                }
            }
        }
        r.set_list(list);
        if let Report::Pending = report {
            self.finish_hbox_report(&r);
        }
        self.hpack_lr_finish(&mut r, lr);
        r
    }

    pub(crate) fn hpack_lr_scan(&mut self, list: &mut [Node]) -> Option<(Vec<u8>, i32)> {
        if self.int_par(codes::ETEX_STATE_BASE + codes::TEXXET_CODE) <= 0 {
            return None;
        }
        let mut lr = vec![BEFORE];
        let mut problems = 0;
        for n in list.iter_mut() {
            if let Node::Math { width, subtype } = *n {
                if subtype % 2 == 1 {
                    if lr.last() == Some(&end_lr_type(subtype)) {
                        lr.pop();
                    } else {
                        problems += 1;
                        *n = Node::Kern { width, subtype: EXPLICIT };
                    }
                } else {
                    lr.push(end_lr_type(subtype));
                }
            }
        }
        Some((lr, problems))
    }

    pub(crate) fn hpack_lr_finish(&mut self, r: &mut BoxNode, lr: Option<(Vec<u8>, i32)>) {
        let Some((mut lr, mut problems)) = lr else { return };
        if lr.last() != Some(&BEFORE) {
            let mut list = std::mem::take(&mut r.list);
            while let Some(&top) = lr.last()
                && top != BEFORE
            {
                list.push(Node::Math { width: 0, subtype: top });
                problems += 10000;
                lr.pop();
            }
            r.set_list(list);
        }
        if problems > 0 {
            self.print_ln();
            self.print_nl("\\endL or \\endR problem (");
            self.print_int(problems / 10000);
            self.print_raw(" missing, ");
            self.print_int(problems % 10000);
            self.print_raw(" extra");
            self.finish_hbox_report(r);
        }
    }

    fn finish_hbox_report(&mut self, r: &BoxNode) {
        if self.output_active {
            self.print_raw(") has occurred while \\output is active");
        } else {
            let pbl = self.lists.pack_begin_line;
            if pbl != 0 {
                self.print_raw(if pbl > 0 { ") in paragraph at lines " } else { ") in alignment at lines " });
                self.print_line_number(pbl.abs(), self.lists.pack_begin_file);
                self.print_raw("--");
            } else {
                self.print_raw(") detected at line ");
            }
            self.print_line_number(self.line, self.line_file);
        }
        self.note_box_warning(&r.list);
        self.print_ln();
        self.lists.font_in_short_display = NULL_FONT;
        self.short_display(&r.list);
        self.print_ln();
        self.begin_diagnostic();
        self.show_list(&[Node::Box(Rc::new(r.clone()))]);
        self.end_diagnostic(true);
    }

    pub fn vpack(&mut self, list: Vec<Node>, h: i32, m: i32) -> R<BoxNode> {
        self.vpackage(list, h, m, MAX_DIMEN)
    }

    pub fn vpackage(&mut self, list: Vec<Node>, h: i32, m: i32, l: i32) -> R<BoxNode> {
        self.last_badness = 0;
        self.segments.packaged();
        let (mut w, mut d, mut x) = (0, 0, 0);
        let mut totals = GlueTotals::default();
        for p in &list {
            match p {
                Node::Char { .. } => return Err(self.confusion("vpack")),
                Node::Box(b) => {
                    x += d + b.height;
                    d = b.depth;
                    w = w.max(b.width + b.shift);
                }
                Node::Unset(u) => {
                    x += d + u.height;
                    d = u.depth;
                    w = w.max(u.width);
                }
                Node::Rule { width, height, depth, .. } => {
                    x += d + height;
                    d = *depth;
                    w = w.max(*width);
                }
                Node::Glue(g) => {
                    x += d;
                    d = 0;
                    x += g.spec.width;
                    totals.add(&g.spec);
                    if g.subtype >= A_LEADERS
                        && let Some(lp) = &g.leader
                    {
                        w = w.max(leader_width(lp));
                    }
                }
                Node::Kern { width, .. } => {
                    x += d + width;
                    d = 0;
                }
                n @ Node::Whatsit(_) => {
                    if let Some((ww, wh, wd)) = crate::pdfwhatsit::whatsit_size(n) {
                        x += d + wh;
                        d = wd;
                        w = w.max(ww);
                    }
                }
                _ => {}
            }
        }
        let depth = if d > l {
            x += d - l;
            l
        } else {
            d
        };
        let h = if m == ADDITIONAL { x + h } else { h };
        let mut r = BoxNode::new(BoxKind::V, w, h, depth, Vec::new());
        let empty = list.is_empty();
        r.set_list(list);
        let x = h - x;
        let mut report = false;
        if x == 0 {
        } else if x > 0 {
            let o = totals.stretch_order();
            r.glue_order = o;
            r.glue_sign = STRETCHING;
            if totals.stretch[o as usize] != 0 {
                r.glue_set = x as f64 / totals.stretch[o as usize] as f64;
            } else {
                r.glue_sign = NORMAL;
                r.glue_set = 0.0;
            }
            if o == NORMAL && !empty {
                self.last_badness = badness(x, totals.stretch[0]);
                if self.last_badness > self.int_par(codes::VBADNESS_CODE) {
                    self.print_ln();
                    self.print_nl_capturing(if self.last_badness > 100 { "Underfull" } else { "Loose" });
                    self.print_raw(" \\vbox (badness ");
                    self.print_int(self.last_badness);
                    report = true;
                }
            }
        } else {
            let o = totals.shrink_order();
            r.glue_order = o;
            r.glue_sign = SHRINKING;
            if totals.shrink[o as usize] != 0 {
                r.glue_set = (-x) as f64 / totals.shrink[o as usize] as f64;
            } else {
                r.glue_sign = NORMAL;
                r.glue_set = 0.0;
            }
            if totals.shrink[o as usize] < -x && o == NORMAL && !empty {
                self.last_badness = 1_000_000;
                r.glue_set = 1.0;
                let excess = -x - totals.shrink[0];
                if excess > self.st.eqtb.dimen(codes::VFUZZ_CODE) || self.int_par(codes::VBADNESS_CODE) < 100 {
                    self.print_ln();
                    self.print_nl_capturing("Overfull \\vbox (");
                    self.print_scaled(excess);
                    self.print_raw("pt too high");
                    report = true;
                }
            } else if o == NORMAL && !empty {
                self.last_badness = badness(-x, totals.shrink[0]);
                if self.last_badness > self.int_par(codes::VBADNESS_CODE) {
                    self.print_ln();
                    self.print_nl_capturing("Tight \\vbox (badness ");
                    self.print_int(self.last_badness);
                    report = true;
                }
            }
        }
        r.rehash();
        if report {
            if self.output_active {
                self.print_raw(") has occurred while \\output is active");
            } else {
                if self.lists.pack_begin_line != 0 {
                    self.print_raw(") in alignment at lines ");
                    self.print_line_number(self.lists.pack_begin_line.abs(), self.lists.pack_begin_file);
                    self.print_raw("--");
                } else {
                    self.print_raw(") detected at line ");
                }
                self.print_line_number(self.line, self.line_file);
                self.note_box_warning(&r.list);
                self.print_ln();
            }
            self.begin_diagnostic();
            self.show_list(&[Node::Box(Rc::new(r.clone()))]);
            self.end_diagnostic(true);
        }
        Ok(r)
    }

    pub fn append_to_vlist(&mut self, b: Rc<BoxNode>) {
        if self.prev_depth > self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE) {
            let baseline = self.st.eqtb.glue(codes::BASELINE_SKIP_CODE);
            let d = baseline.width - self.prev_depth - b.height;
            let g = if d < self.st.eqtb.dimen(codes::LINE_SKIP_LIMIT_CODE) {
                GlueNode::param(self.st.eqtb.glue(codes::LINE_SKIP_CODE), codes::LINE_SKIP_CODE)
            } else {
                GlueNode::skip_param(Glue { width: d, ..baseline }, codes::BASELINE_SKIP_CODE)
            };
            self.cur_list.push(Node::Glue(g));
        }
        self.prev_depth = b.depth;
        self.cur_list.push(Node::Box(b));
    }

    pub fn normal_paragraph(&mut self) {
        if self.int_par(codes::LOOSENESS_CODE) != 0 {
            self.define(Loc::IntPar(codes::LOOSENESS_CODE as u16), 0, false);
        }
        if self.st.eqtb.dimen(codes::HANG_INDENT_CODE) != 0 {
            self.define(Loc::DimenPar(codes::HANG_INDENT_CODE as u16), 0, false);
        }
        if self.int_par(codes::HANG_AFTER_CODE) != 1 {
            self.define(Loc::IntPar(codes::HANG_AFTER_CODE as u16), 1, false);
        }
        if self.st.eqtb.par_shape().is_some() {
            self.define(Loc::ParShape, None::<crate::state::ParShape>, false);
        }
        if self.st.eqtb.etex_penalties(0).is_some() {
            self.define(Loc::EtexPen(0), None::<crate::state::ParShape>, false);
        }
    }

    pub fn scan_spec(&mut self, c: u32, context: Option<i32>) -> R<()> {
        let spec_code = if self.scan_keyword("to")? {
            self.scan_normal_dimen()?;
            EXACTLY
        } else if self.scan_keyword("spread")? {
            self.scan_normal_dimen()?;
            ADDITIONAL
        } else {
            self.cur_val = 0;
            ADDITIONAL
        };
        if let Some(ctx) = context {
            self.save.push(SaveEntry::Int(ctx));
        }
        self.save.push(SaveEntry::Int(spec_code));
        self.save.push(SaveEntry::Int(self.cur_val));
        self.new_save_level(c)?;
        self.scan_left_brace()
    }

    pub fn pop_saved_int(&mut self) -> i32 {
        match self.save.pop() {
            Some(SaveEntry::Int(v)) => v,
            _ => unreachable!("box and group codes are saved as integers just below the group boundary"),
        }
    }

    pub fn scan_rule_spec(&mut self) -> R<Node> {
        let (mut width, mut height, mut depth) = (NULL_FLAG, NULL_FLAG, NULL_FLAG);
        let span = self.source_span();
        if self.cur_cmd == Cmd::VRULE {
            width = DEFAULT_RULE;
        } else {
            height = DEFAULT_RULE;
            depth = 0;
        }
        loop {
            if self.scan_keyword("width")? {
                self.scan_normal_dimen()?;
                width = self.cur_val;
            } else if self.scan_keyword("height")? {
                self.scan_normal_dimen()?;
                height = self.cur_val;
            } else if self.scan_keyword("depth")? {
                self.scan_normal_dimen()?;
                depth = self.cur_val;
            } else {
                return Ok(Node::Rule { width, height, depth, span });
            }
        }
    }

    pub fn box_end(&mut self, box_context: i32, cur_box: Option<Node>) -> R<()> {
        if box_context < codes::BOX_FLAG as i32 {
            let Some(Node::Box(mut b)) = cur_box else { return Ok(()) };
            if b.shift != box_context {
                let bm = Rc::make_mut(&mut b);
                bm.shift = box_context;
                bm.rehash();
            }
            if self.mode.unsigned_abs() == codes::VMODE {
                self.note_material();
                if let Some(pre) = self.lists.pre_adjust.take() {
                    self.cur_list.extend(pre);
                }
                self.append_to_vlist(b);
                if let Some(adj) = self.lists.adjust.take() {
                    self.cur_list.extend(adj);
                }
                if self.mode > 0 {
                    self.build_page()?;
                }
            } else if self.mode.unsigned_abs() == codes::HMODE {
                self.space_factor = 1000;
                self.cur_list.push(Node::Box(b));
            } else {
                let n = crate::math::Noad { nucleus: crate::math::MathField::SubBox(b), ..crate::math::Noad::new() };
                if self.prov.enabled {
                    self.note_atom(n.kind);
                }
                self.cur_list.push(Node::Noad(Rc::new(n)));
            }
        } else if box_context < codes::SHIP_OUT_FLAG as i32 {
            let (n, global) = if box_context < codes::GLOBAL_BOX_FLAG as i32 {
                (box_context - codes::BOX_FLAG as i32, false)
            } else {
                (box_context - codes::GLOBAL_BOX_FLAG as i32, true)
            };
            let b = match cur_box {
                Some(Node::Box(b)) => Some(b),
                _ => None,
            };
            self.define(Loc::Box(n as u16), b, global);
        } else if let Some(cur_box) = cur_box {
            if box_context > codes::SHIP_OUT_FLAG as i32 {
                self.get_nonblank_nonrelax_noncall()?;
                let vertical = self.mode.unsigned_abs() == codes::VMODE;
                if (self.cur_cmd == Cmd::HSKIP && !vertical) || (self.cur_cmd == Cmd::VSKIP && vertical) {
                    self.append_glue()?;
                    self.note_material();
                    if let Some(Node::Glue(g)) = self.cur_list.last_mut() {
                        g.subtype = (box_context - (codes::LEADER_FLAG - codes::A_LEADERS) as i32) as u8;
                        g.leader = Some(Rc::new(cur_box));
                    }
                } else {
                    self.print_err("Leaders not followed by proper glue");
                    self.help(&[
                        "You should say `\\leaders <box or rule><hskip or vskip>'.",
                        "I found the <box or rule>, but there's no suitable",
                        "<hskip or vskip>, so I'm ignoring these leaders.",
                    ]);
                    self.back_error()?;
                }
            } else if let Node::Box(b) = cur_box {
                self.ship_out(b)?;
            }
        }
        Ok(())
    }

    fn fetch_box(&self, n: i32) -> BoxRef {
        self.st.eqtb.box_register(n).clone()
    }

    pub fn change_box(&mut self, n: i32, b: BoxRef) {
        let level = self.st.eqtb.box_register_level(n);
        self.st.write(Loc::Box(n as u16), b, level);
    }

    pub fn begin_box(&mut self, box_context: i32) -> R<()> {
        let cur_box: Option<Node> = match self.cur_chr {
            codes::BOX_CODE => {
                self.scan_register_num()?;
                let n = self.cur_val;
                let b = self.fetch_box(n);
                self.change_box(n, None);
                b.map(Node::Box)
            }
            codes::COPY_CODE => {
                self.scan_register_num()?;
                self.fetch_box(self.cur_val).map(|b| Node::Box(Rc::new((*b).clone())))
            }
            codes::LAST_BOX_CODE => {
                if self.mode.unsigned_abs() == codes::MMODE {
                    self.you_cant();
                    self.help(&["Sorry; this \\lastbox will be void."]);
                    self.error()?;
                    None
                } else if self.mode == codes::VMODE as i32 && self.cur_list.is_empty() {
                    self.you_cant();
                    self.help(&[
                        "Sorry...I usually can't take things from the current page.",
                        "This \\lastbox will therefore be void.",
                    ]);
                    self.error()?;
                    None
                } else {
                    let is_box = self.effective_tail().is_some_and(|t| matches!(self.cur_list[t], Node::Box(_)));
                    if is_box {
                        match self.detach_effective_tail() {
                            Some(Node::Box(mut b)) => {
                                if b.shift != 0 {
                                    let bm = Rc::make_mut(&mut b);
                                    bm.shift = 0;
                                    bm.rehash();
                                }
                                Some(Node::Box(b))
                            }
                            Some(other) => unreachable!("the effective tail was a box, not {other:?}"),
                            None => None,
                        }
                    } else {
                        None
                    }
                }
            }
            codes::VSPLIT_CODE => {
                self.scan_register_num()?;
                let n = self.cur_val as usize;
                if !self.scan_keyword("to")? {
                    self.print_err("Missing `to' inserted");
                    self.help(&[
                        "I'm working on `\\vsplit<box number> to <dimen>';",
                        "will look for the <dimen> next.",
                    ]);
                    self.error()?;
                }
                self.scan_normal_dimen()?;
                self.vsplit(n, self.cur_val)?.map(Node::Box)
            }
            _ => {
                let mut k = self.cur_chr - codes::VTOP_CODE;
                if k == codes::HMODE {
                    if box_context < codes::BOX_FLAG as i32 && self.mode.unsigned_abs() == codes::VMODE {
                        self.scan_spec(codes::ADJUSTED_HBOX_GROUP, Some(box_context))?;
                    } else {
                        self.scan_spec(codes::HBOX_GROUP, Some(box_context))?;
                    }
                } else {
                    if k == codes::VMODE {
                        self.scan_spec(codes::VBOX_GROUP, Some(box_context))?;
                    } else {
                        self.scan_spec(codes::VTOP_GROUP, Some(box_context))?;
                        k = codes::VMODE;
                    }
                    self.normal_paragraph();
                }
                self.push_nest()?;
                self.mode = -(k as i32);
                if k == codes::VMODE {
                    self.prev_depth = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
                    self.begin_every(codes::EVERY_VBOX_LOC, codes::EVERY_VBOX_TEXT)?;
                } else {
                    self.space_factor = 1000;
                    self.begin_every(codes::EVERY_HBOX_LOC, codes::EVERY_HBOX_TEXT)?;
                }
                return Ok(());
            }
        };
        self.box_end(box_context, cur_box)
    }

    pub fn begin_every(&mut self, loc: u32, kind: u32) -> R<()> {
        if let Some(t) = self.st.eqtb.toks_par(loc).clone() {
            self.begin_toks_param(&t, crate::input::TokenType(kind as u8))?;
        }
        Ok(())
    }

    pub fn scan_box(&mut self, box_context: i32) -> R<()> {
        self.get_nonblank_nonrelax_noncall()?;
        if self.cur_cmd == Cmd::MAKE_BOX {
            self.begin_box(box_context)
        } else if box_context >= codes::LEADER_FLAG as i32 && (self.cur_cmd == Cmd::HRULE || self.cur_cmd == Cmd::VRULE)
        {
            let r = self.scan_rule_spec()?;
            self.box_end(box_context, Some(r))
        } else {
            self.print_err("A <box> was supposed to be here");
            self.help(&[
                "I was expecting to see \\hbox or \\vbox or \\copy or \\box or",
                "something like that. So you might find something missing in",
                "your output. But keep trying; you can fix this later.",
            ]);
            self.back_error()
        }
    }

    pub fn package(&mut self, c: u32) -> R<()> {
        let d = self.st.eqtb.dimen(codes::BOX_MAX_DEPTH_CODE);
        self.unsave()?;
        let dim = self.pop_saved_int();
        let spec = self.pop_saved_int();
        let context = self.pop_saved_int();
        let list = std::mem::take(&mut self.cur_list);
        let b = if self.mode == -(codes::HMODE as i32) {
            self.hpack(list, dim, spec)
        } else {
            let mut b = self.vpackage(list, dim, spec, d)?;
            if c == codes::VTOP_CODE {
                let h = match b.list.first() {
                    Some(Node::Box(f)) => f.height,
                    Some(Node::Rule { height, .. }) => *height,
                    _ => 0,
                };
                b.depth = b.depth - h + b.height;
                b.height = h;
                b.rehash();
            }
            b
        };
        self.pop_nest();
        self.box_end(context, Some(Node::Box(Rc::new(b))))
    }

    pub fn set_box(&mut self, global: bool) -> R<()> {
        self.scan_register_num()?;
        let n = if global { codes::GLOBAL_BOX_FLAG as i32 } else { codes::BOX_FLAG as i32 } + self.cur_val;
        self.scan_optional_equals()?;
        if !self.lists.set_box_forbidden {
            self.scan_box(n)
        } else {
            self.print_err("Improper ");
            self.print_esc("setbox");
            self.help(&[
                "Sorry, \\setbox is not allowed after \\halign in a display,",
                "or between \\accent and an accented character.",
            ]);
            self.error()
        }
    }
}

fn leader_height_depth(l: &Node) -> (i32, i32) {
    match l {
        Node::Box(b) => (b.height, b.depth),
        Node::Rule { height, depth, .. } => (*height, *depth),
        _ => (0, 0),
    }
}

fn leader_width(l: &Node) -> i32 {
    match l {
        Node::Box(b) => b.width,
        Node::Rule { width, .. } => *width,
        _ => 0,
    }
}

impl Engine {
    fn print_nl_capturing(&mut self, s: &str) {
        self.print_nl("");
        self.begin_message_capture();
        self.print_raw(s);
    }

    /// Records the box warning just printed, at the source of the box's first and
    /// last characters when they have one, or else at the lines it names.
    fn note_box_warning(&mut self, list: &[Node]) {
        if !self.prov.enabled {
            return;
        }
        let Some((log, start)) = self.prov.message_start else { return };
        let Some(text) = self.captured_message() else { return };
        let kind = if text.starts_with("Overfull") {
            crate::provenance::MessageKind::Overfull
        } else {
            crate::provenance::MessageKind::Underfull
        };
        let spans = list.iter().filter_map(|n| match n {
            Node::Char { span, .. } => self.spans.get(*span),
            _ => None,
        });
        let (first, last) = spans.fold((None, None), |(first, _), p| (first.or(Some(p)), Some(p)));
        let (site, end) = match (first, last) {
            (Some(first), Some(last)) => (first, crate::spans::SourcePos { column: last.column + 1, ..last }),
            _ => {
                let here = self.read_position();
                let begin = self.lists.pack_begin_line.unsigned_abs();
                let first_line = if begin == 0 { here.line } else { begin };
                (crate::spans::SourcePos { line: first_line, column: 0, ..here }, here)
            }
        };
        self.note_message(kind, text, site, end);
        let entry = self.prov.mark().0 - 1;
        for number in self.out.printed_lines.iter_mut().rev() {
            let printed = if log { &number.log } else { &number.term };
            if printed.start < start {
                break;
            }
            number.message = Some((entry, printed.start - start..printed.end - start));
        }
    }
}
