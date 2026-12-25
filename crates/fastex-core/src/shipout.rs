use crate::arith::MAX_DIMEN;
use crate::codes;
use crate::dvi::*;
use crate::engine::{Engine, R};
use crate::lists::tex_round;
use crate::node::*;
use crate::pack::end_lr_type;
use crate::token::TokList;
use std::rc::Rc;

const BILLION: f64 = 1_000_000_000.0;
const REVERSED: u8 = 1;
const NEVER_MATCHING_ORDER: u8 = 4;

enum Item {
    Node(Node),
    Edge { dir: u8, width: i32, dist: i32 },
}

fn lr_dir(subtype: u8) -> u8 {
    subtype / codes::R_CODE as u8
}

fn rigid_glue(width: i32) -> crate::state::Glue {
    crate::state::Glue {
        width,
        stretch_order: NEVER_MATCHING_ORDER,
        shrink_order: NEVER_MATCHING_ORDER,
        ..crate::state::Glue::ZERO
    }
}

fn vet_glue(g: f64) -> f64 {
    g.clamp(-BILLION, BILLION)
}

struct GlueRounding {
    order: u8,
    sign: u8,
    set: f64,
    cur_g: i32,
    cur_glue: f64,
}

impl GlueRounding {
    fn new(b: &BoxNode) -> GlueRounding {
        GlueRounding { order: b.glue_order, sign: b.glue_sign, set: b.glue_set, cur_g: 0, cur_glue: 0.0 }
    }

    fn applies_to(&self, g: &crate::state::Glue) -> bool {
        (self.sign == STRETCHING && g.stretch_order == self.order)
            || (self.sign == SHRINKING && g.shrink_order == self.order)
    }

    fn effective_width(&mut self, g: &crate::state::Glue) -> i32 {
        let mut w = g.width - self.cur_g;
        if self.sign != NORMAL {
            if self.sign == STRETCHING {
                if g.stretch_order == self.order {
                    self.cur_glue += g.stretch as f64;
                    self.cur_g = tex_round(vet_glue(self.set * self.cur_glue));
                }
            } else if g.shrink_order == self.order {
                self.cur_glue -= g.shrink as f64;
                self.cur_g = tex_round(vet_glue(self.set * self.cur_glue));
            }
        }
        w += self.cur_g;
        w
    }
}

impl Engine {
    pub(crate) fn dvi_ship_out(&mut self, p: Rc<BoxNode>) -> R<()> {
        let tracing = self.int_par(codes::TRACING_OUTPUT_CODE) > 0;
        if tracing {
            self.print_nl("");
            self.print_ln();
            self.print_raw("Completed box being shipped out");
        }
        if self.out.term_offset > self.out.max_print_line - 9 {
            self.print_ln();
        } else if self.out.term_offset > 0 || self.out.file_offset > 0 {
            self.print_char(b' ' as u32);
        }
        self.print_char(b'[' as u32);
        let mut j = 9;
        while self.st.eqtb.count(j) == 0 && j > 0 {
            j -= 1;
        }
        for k in 0..=j {
            self.print_int(self.st.eqtb.count(k));
            if k < j {
                self.print_char(b'.' as u32);
            }
        }
        if tracing {
            self.print_char(b']' as u32);
            self.begin_diagnostic();
            self.show_list(&[Node::Box(p.clone())]);
            self.end_diagnostic(true);
        }
        self.ship_box_out(&p)?;
        if self.dvi.lr_problems > 0 {
            self.report_lr_problems();
            self.print_char(b')' as u32);
            self.print_ln();
        }
        if !self.dvi.lr.is_empty() || self.dvi.cur_dir != LEFT_TO_RIGHT {
            return Err(self.confusion("LR3"));
        }
        if !tracing {
            self.print_char(b']' as u32);
        }
        self.dead_cycles = 0;
        self.report_memory_usage();
        Ok(())
    }

    /// The `\tracingstats` report that ends a `\shipout`. fastex has no `mem` array
    /// whose usage it could count, so the counts are 0.
    pub(crate) fn report_memory_usage(&mut self) {
        if self.int_par(codes::TRACING_STATS_CODE) > 1 {
            self.print_nl("Memory usage before: 0&0; after: 0&0; still untouched: 0");
            self.print_ln();
        }
    }

    fn report_lr_problems(&mut self) {
        self.print_ln();
        self.print_nl("\\endL or \\endR problem (");
        self.print_int(self.dvi.lr_problems / 10000);
        self.print_raw(" missing, ");
        self.print_int(self.dvi.lr_problems % 10000);
        self.print_raw(" extra");
        self.dvi.lr_problems = 0;
    }

    fn ship_box_out(&mut self, p: &Rc<BoxNode>) -> R<()> {
        let h_offset = self.st.eqtb.dimen(codes::H_OFFSET_CODE);
        let v_offset = self.st.eqtb.dimen(codes::V_OFFSET_CODE);
        if p.height > MAX_DIMEN
            || p.depth > MAX_DIMEN
            || p.height + p.depth + v_offset > MAX_DIMEN
            || p.width + h_offset > MAX_DIMEN
        {
            self.print_err("Huge page cannot be shipped out");
            self.help(&[
                "The page just created is more than 18 feet tall or",
                "more than 18 feet wide, so I suspect something went wrong.",
            ]);
            self.error()?;
            if self.int_par(codes::TRACING_OUTPUT_CODE) <= 0 {
                self.begin_diagnostic();
                self.print_nl("The following box has been deleted:");
                self.show_list(&[Node::Box(p.clone())]);
                self.end_diagnostic(true);
            }
            return Ok(());
        }
        let d = &mut self.dvi;
        d.max_v = d.max_v.max(p.height + p.depth + v_offset);
        d.max_h = d.max_h.max(p.width + h_offset);
        d.dvi_h = 0;
        d.dvi_v = 0;
        d.cur_h = h_offset;
        d.dvi_f = crate::lists::NULL_FONT;
        self.pdf.dvi_page_height = match self.st.eqtb.dimen(codes::PDF_PAGE_HEIGHT_CODE) {
            0 => p.height + p.depth + 2 * v_offset + 2 * 4736286,
            h => h,
        };
        self.ensure_dvi_open();
        if self.dvi.total_pages == 0 {
            self.dvi.out(PRE);
            self.dvi.out(ID_BYTE);
            self.dvi.four(25400000);
            self.dvi.four(473628672);
            self.prepare_mag()?;
            self.dvi.four(self.int_par(codes::MAG_CODE));
            let comment = format!(
                " TeX output {}.{:02}.{:02}:{:02}{:02}",
                self.int_par(codes::YEAR_CODE),
                self.int_par(codes::MONTH_CODE).abs() % 100,
                self.int_par(codes::DAY_CODE).abs() % 100,
                (self.int_par(codes::TIME_CODE) / 60).abs() % 100,
                (self.int_par(codes::TIME_CODE) % 60).abs() % 100
            );
            self.dvi.out(comment.len() as u8);
            for b in comment.bytes() {
                self.dvi.out(b);
            }
        }
        let page_loc = self.dvi.pos();
        self.dvi.out(BOP);
        for k in 0..10 {
            let c = self.st.eqtb.count(k);
            self.dvi.four(c);
        }
        let last_bop = self.dvi.last_bop;
        self.dvi.four(last_bop);
        self.dvi.last_bop = page_loc as i32;
        let content_start = self.dvi.pos();
        self.spans.shipped.clear();
        self.dvi.cur_v = p.height + v_offset;
        match p.kind {
            BoxKind::V => self.vlist_out(p)?,
            BoxKind::H => self.hlist_out(p)?,
        }
        let content_end = self.dvi.pos();
        self.dvi.out(EOP);
        self.dvi.total_pages += 1;
        self.dvi.cur_s = -1;
        self.dvi.pages.push(page_loc..self.dvi.pos());
        self.display_page(content_start..content_end);
        Ok(())
    }

    fn ensure_dvi_open(&mut self) {
        if self.dvi.output_file_name.is_some() {
            return;
        }
        if self.job_name.is_none() {
            self.open_log_file();
        }
        let job = self.job_name.clone().unwrap_or_else(|| "texput".into());
        let name = format!("{job}.dvi");
        self.create_empty_file(&name);
        self.dvi.output_file_name = Some(name);
    }

    /// Defines the font that pdfTeX gives this number.
    fn dvi_font_def(&mut self, number: usize) {
        let n = number - 1;
        if number <= 256 {
            self.dvi.out(FNT_DEF1);
            self.dvi.out(n as u8);
        } else {
            self.dvi.out(FNT_DEF1 + 1);
            self.dvi.out((n / 256) as u8);
            self.dvi.out((n % 256) as u8);
        }
        let font = &self.fonts[self.st.fonts_made.font_numbered(number)];
        let (check, size, dsize) = (font.check, font.size, font.dsize);
        let (area, name) = (font.area.clone(), font.name.clone());
        for b in check {
            self.dvi.out(b);
        }
        self.dvi.four(size);
        self.dvi.four(dsize);
        let area: Vec<u32> = area.chars().map(|c| c as u32).collect();
        let name: Vec<u32> = name.chars().map(|c| c as u32).collect();
        self.dvi.out(area.len() as u8);
        self.dvi.out(name.len() as u8);
        for c in area.into_iter().chain(name) {
            self.dvi.out(c as u8);
        }
    }

    fn change_font(&mut self, f: u32) {
        let number = self.font_number_in_pdftex(f);
        if self.dvi.font_used.len() <= number {
            self.dvi.font_used.resize(number + 1, false);
        }
        if !self.dvi.font_used[number] {
            self.dvi_font_def(number);
            self.dvi.font_used[number] = true;
        }
        let n = number - 1;
        if number <= 64 {
            self.dvi.out(n as u8 + FNT_NUM_0);
        } else if number <= 256 {
            self.dvi.out(FNT1);
            self.dvi.out(n as u8);
        } else {
            self.dvi.out(FNT1 + 1);
            self.dvi.out((n / 256) as u8);
            self.dvi.out((n % 256) as u8);
        }
        self.dvi.dvi_f = f;
    }

    fn out_char(&mut self, f: u32, c: u32) {
        self.dvi.synch_h();
        self.dvi.synch_v();
        if f != self.dvi.dvi_f {
            self.change_font(f);
        }
        let Some(info) = self.font_char(f, c) else { return };
        if c >= 128 {
            self.dvi.out(SET1);
        }
        self.dvi.out(c as u8);
        self.dvi.cur_h += info.width;
        self.dvi.dvi_h = self.dvi.cur_h;
    }

    fn enter_box(&mut self) -> usize {
        let d = &mut self.dvi;
        d.cur_s += 1;
        if d.cur_s > 0 {
            d.out(PUSH);
        }
        if d.cur_s > d.max_push {
            d.max_push = d.cur_s;
        }
        d.pos()
    }

    fn leave_box(&mut self, save_loc: usize) {
        let d = &mut self.dvi;
        d.prune_movements(save_loc);
        if d.cur_s > 0 {
            d.pop(save_loc);
        }
        d.cur_s -= 1;
    }

    fn out_box(&mut self, b: &Rc<BoxNode>) -> R<()> {
        match b.kind {
            BoxKind::V => self.vlist_out(b),
            BoxKind::H => self.hlist_out(b),
        }
    }

    fn out_leader_box(&mut self, b: &Rc<BoxNode>) -> R<()> {
        let outer = self.dvi.doing_leaders;
        self.dvi.doing_leaders = true;
        let r = self.out_box(b);
        self.dvi.doing_leaders = outer;
        r
    }

    pub fn hlist_out(&mut self, this_box: &Rc<BoxNode>) -> R<()> {
        let mut glue = GlueRounding::new(this_box);
        let save_loc = self.enter_box();
        let base_line = self.dvi.cur_v;
        let mut items: Vec<Item> = this_box.list.iter().cloned().map(Item::Node).collect();
        self.dvi.lr.push(BEFORE);
        let mut box_lr = this_box.lr_mode;
        if box_lr == DLIST {
            if self.dvi.cur_dir == RIGHT_TO_LEFT {
                self.dvi.cur_dir = LEFT_TO_RIGHT;
                self.dvi.cur_h -= this_box.width;
            } else {
                box_lr = 0;
            }
        }
        if self.dvi.cur_dir == RIGHT_TO_LEFT && box_lr != REVERSED {
            let save_h = self.dvi.cur_h;
            self.dvi.cur_h = 0;
            let reversed = self.reverse(std::mem::take(&mut items), None, &mut glue)?;
            items.push(Item::Node(Node::kern(-self.dvi.cur_h, NORMAL)));
            items.extend(reversed);
            self.dvi.cur_h = save_h;
        }
        let mut left_edge = self.dvi.cur_h;
        let mut i = 0;
        while i < items.len() {
            let mut rule = None;
            match &items[i] {
                Item::Edge { dir, width, dist } => {
                    self.dvi.cur_h += width;
                    left_edge = self.dvi.cur_h + dist;
                    self.dvi.cur_dir = *dir;
                }
                Item::Node(p) => match p {
                    Node::Char { font, c, span } => {
                        self.note_shipped_span(*span);
                        self.out_char(*font, *c)
                    }
                    Node::Ligature(l) => {
                        self.note_shipped_span(l.span);
                        self.out_char(l.font, l.c)
                    }
                    Node::Box(b) => {
                        if b.list.is_empty() {
                            self.dvi.cur_h += b.width;
                        } else {
                            let (save_h, save_v) = (self.dvi.dvi_h, self.dvi.dvi_v);
                            self.dvi.cur_v = base_line + b.shift;
                            let edge = self.dvi.cur_h + b.width;
                            if self.dvi.cur_dir == RIGHT_TO_LEFT {
                                self.dvi.cur_h = edge;
                            }
                            self.out_box(b)?;
                            self.dvi.dvi_h = save_h;
                            self.dvi.dvi_v = save_v;
                            self.dvi.cur_h = edge;
                            self.dvi.cur_v = base_line;
                        }
                    }
                    Node::Rule { width, height, depth, span } => rule = Some((*height, *depth, *width, *span)),
                    Node::Whatsit(w) => self.out_what(w)?,
                    Node::Glue(g) => {
                        let rule_wd = glue.effective_width(&g.spec);
                        match (g.subtype >= A_LEADERS).then_some(g.leader.as_deref()).flatten() {
                            Some(Node::Rule { height, depth, span, .. }) => {
                                rule = Some((*height, *depth, rule_wd, *span))
                            }
                            Some(Node::Box(leader)) if leader.width > 0 && rule_wd > 0 => {
                                self.hlist_leaders(g.subtype, leader, rule_wd, left_edge, base_line)?;
                            }
                            _ => self.dvi.cur_h += rule_wd,
                        }
                    }
                    Node::Kern { width, .. } | Node::MarginKern { width, .. } => self.dvi.cur_h += width,
                    Node::Math { width, subtype } => {
                        let (width, subtype) = (*width, *subtype);
                        if subtype % 2 == 1 {
                            if self.dvi.lr.last() == Some(&end_lr_type(subtype)) {
                                self.dvi.lr.pop();
                            } else if subtype as u32 > codes::L_CODE {
                                self.dvi.lr_problems += 1;
                            }
                        } else {
                            self.dvi.lr.push(end_lr_type(subtype));
                            if lr_dir(subtype) != self.dvi.cur_dir {
                                self.reverse_segment(&mut items, i, width, left_edge, &mut glue)?;
                                continue;
                            }
                        }
                        self.dvi.cur_h += width;
                    }
                    _ => {}
                },
            }
            if let Some((mut rule_ht, mut rule_dp, rule_wd, span)) = rule {
                if rule_ht == NULL_FLAG {
                    rule_ht = this_box.height;
                }
                if rule_dp == NULL_FLAG {
                    rule_dp = this_box.depth;
                }
                rule_ht += rule_dp;
                if rule_ht > 0 && rule_wd > 0 {
                    self.note_shipped_span(span);
                    self.dvi.synch_h();
                    self.dvi.cur_v = base_line + rule_dp;
                    self.dvi.synch_v();
                    self.dvi.out(SET_RULE);
                    self.dvi.four(rule_ht);
                    self.dvi.four(rule_wd);
                    self.dvi.cur_v = base_line;
                    self.dvi.dvi_h += rule_wd;
                }
                self.dvi.cur_h += rule_wd;
            }
            i += 1;
        }
        while let Some(&top) = self.dvi.lr.last() {
            if top == BEFORE {
                break;
            }
            if top as u32 > codes::L_CODE {
                self.dvi.lr_problems += 10000;
            }
            self.dvi.lr.pop();
        }
        self.dvi.lr.pop();
        if box_lr == DLIST {
            self.dvi.cur_dir = RIGHT_TO_LEFT;
        }
        self.leave_box(save_loc);
        Ok(())
    }

    fn reverse_segment(
        &mut self,
        items: &mut Vec<Item>,
        i: usize,
        rule_wd: i32,
        left_edge: i32,
        glue: &mut GlueRounding,
    ) -> R<()> {
        let save_h = self.dvi.cur_h;
        let rest = items.split_off(i + 1);
        self.dvi.cur_dir = 1 - self.dvi.cur_dir;
        let dir = self.dvi.cur_dir;
        self.dvi.cur_h = self.dvi.cur_h - left_edge + rule_wd;
        let reversed = self.reverse(rest, Some(1 - dir), glue)?;
        items[i] = Item::Edge { dir, width: rule_wd, dist: self.dvi.cur_h };
        items.extend(reversed);
        self.dvi.cur_dir = 1 - dir;
        self.dvi.cur_h = save_h;
        Ok(())
    }

    fn reverse(&mut self, input: Vec<Item>, tail: Option<u8>, glue: &mut GlueRounding) -> R<Vec<Item>> {
        let mut input: std::collections::VecDeque<Item> = input.into();
        let mut out: Vec<Item> = Vec::new();
        let (mut m, mut n) = (0u32, 0u32);
        loop {
            while let Some(item) = input.pop_front() {
                let Item::Node(mut node) = item else { return Err(self.confusion("LR2")) };
                let rule_wd;
                match &mut node {
                    Node::Char { font, c, .. } => {
                        self.dvi.cur_h += self.char_width(*font, *c);
                        out.push(Item::Node(node));
                        continue;
                    }
                    Node::Ligature(l) => {
                        let (font, c, span) = (l.font, l.c, l.span);
                        self.dvi.cur_h += self.char_width(font, c);
                        out.push(Item::Node(Node::Char { font, c, span }));
                        continue;
                    }
                    Node::Box(b) => rule_wd = b.width,
                    Node::Rule { width, .. } | Node::Kern { width, .. } => rule_wd = *width,
                    Node::Glue(g) => {
                        rule_wd = glue.effective_width(&g.spec);
                        if glue.applies_to(&g.spec) {
                            if g.subtype < A_LEADERS {
                                node = Node::kern(rule_wd, NORMAL);
                            } else {
                                g.spec = rigid_glue(rule_wd);
                            }
                        }
                    }
                    Node::Math { width, subtype } => {
                        rule_wd = *width;
                        let s = *subtype;
                        if s % 2 == 1 {
                            if self.dvi.lr.last() != Some(&end_lr_type(s)) {
                                node = Node::kern(rule_wd, NORMAL);
                                self.dvi.lr_problems += 1;
                            } else {
                                self.dvi.lr.pop();
                                if n > 0 {
                                    n -= 1;
                                    *subtype = s - 1;
                                } else if m > 0 {
                                    m -= 1;
                                    node = Node::kern(rule_wd, NORMAL);
                                } else {
                                    let Some(dir) = tail else { return Err(self.confusion("LR2")) };
                                    let mut result: Vec<Item> = out.into_iter().rev().collect();
                                    let dist = -self.dvi.cur_h - rule_wd;
                                    result.push(Item::Edge { dir, width: rule_wd, dist });
                                    result.extend(input);
                                    return Ok(result);
                                }
                            }
                        } else {
                            self.dvi.lr.push(end_lr_type(s));
                            if n > 0 || lr_dir(s) != self.dvi.cur_dir {
                                n += 1;
                                *subtype = s + 1;
                            } else {
                                node = Node::kern(rule_wd, NORMAL);
                                m += 1;
                            }
                        }
                    }
                    _ => {
                        out.push(Item::Node(node));
                        continue;
                    }
                }
                self.dvi.cur_h += rule_wd;
                if matches!(node, Node::Kern { .. }) && (rule_wd == 0 || (tail.is_none() && out.is_empty())) {
                    continue;
                }
                out.push(Item::Node(node));
            }
            if tail.is_none() && m == 0 && n == 0 {
                break;
            }
            let Some(&top) = self.dvi.lr.last() else { return Err(self.confusion("LR2")) };
            input.push_back(Item::Node(Node::Math { width: 0, subtype: top }));
            self.dvi.lr_problems += 10000;
        }
        Ok(out.into_iter().rev().collect())
    }

    fn hlist_leaders(
        &mut self,
        subtype: u8,
        leader: &Rc<BoxNode>,
        rule_wd: i32,
        left_edge: i32,
        base_line: i32,
    ) -> R<()> {
        let leader_wd = leader.width;
        let rule_wd = rule_wd + 10;
        let rtl = self.dvi.cur_dir == RIGHT_TO_LEFT;
        if rtl {
            self.dvi.cur_h -= 10;
        }
        let edge = self.dvi.cur_h + rule_wd;
        let mut lx = 0;
        if subtype == A_LEADERS {
            let save_h = self.dvi.cur_h;
            self.dvi.cur_h = left_edge + leader_wd * ((self.dvi.cur_h - left_edge) / leader_wd);
            if self.dvi.cur_h < save_h {
                self.dvi.cur_h += leader_wd;
            }
        } else {
            let lq = rule_wd / leader_wd;
            let lr = rule_wd % leader_wd;
            if subtype == C_LEADERS {
                self.dvi.cur_h += lr / 2;
            } else {
                lx = lr / (lq + 1);
                self.dvi.cur_h += (lr - (lq - 1) * lx) / 2;
            }
        }
        while self.dvi.cur_h + leader_wd <= edge {
            self.dvi.cur_v = base_line + leader.shift;
            self.dvi.synch_v();
            let save_v = self.dvi.dvi_v;
            self.dvi.synch_h();
            let save_h = self.dvi.dvi_h;
            if rtl {
                self.dvi.cur_h += leader_wd;
            }
            self.out_leader_box(leader)?;
            self.dvi.dvi_v = save_v;
            self.dvi.dvi_h = save_h;
            self.dvi.cur_v = base_line;
            self.dvi.cur_h = save_h + leader_wd + lx;
        }
        self.dvi.cur_h = if rtl { edge } else { edge - 10 };
        Ok(())
    }

    pub fn vlist_out(&mut self, this_box: &Rc<BoxNode>) -> R<()> {
        let mut glue = GlueRounding::new(this_box);
        let save_loc = self.enter_box();
        let left_edge = self.dvi.cur_h;
        self.dvi.cur_v -= this_box.height;
        let top_edge = self.dvi.cur_v;
        for p in &this_box.list {
            let mut rule = None;
            match p {
                Node::Char { .. } => return Err(self.confusion("vlistout")),
                Node::Box(b) => {
                    if b.list.is_empty() {
                        self.dvi.cur_v += b.height + b.depth;
                    } else {
                        self.dvi.cur_v += b.height;
                        self.dvi.synch_v();
                        let (save_h, save_v) = (self.dvi.dvi_h, self.dvi.dvi_v);
                        self.dvi.cur_h =
                            if self.dvi.cur_dir == RIGHT_TO_LEFT { left_edge - b.shift } else { left_edge + b.shift };
                        self.out_box(b)?;
                        self.dvi.dvi_h = save_h;
                        self.dvi.dvi_v = save_v;
                        self.dvi.cur_v = save_v + b.depth;
                        self.dvi.cur_h = left_edge;
                    }
                }
                Node::Rule { width, height, depth, span } => rule = Some((*height, *depth, *width, *span)),
                Node::Whatsit(w) => self.out_what(w)?,
                Node::Glue(g) => {
                    let rule_ht = glue.effective_width(&g.spec);
                    match (g.subtype >= A_LEADERS).then_some(g.leader.as_deref()).flatten() {
                        Some(Node::Rule { width, span, .. }) => rule = Some((rule_ht, 0, *width, *span)),
                        Some(Node::Box(leader)) if leader.height + leader.depth > 0 && rule_ht > 0 => {
                            self.vlist_leaders(g.subtype, leader, rule_ht, left_edge, top_edge)?;
                        }
                        _ => self.dvi.cur_v += rule_ht,
                    }
                }
                Node::Kern { width, .. } => self.dvi.cur_v += width,
                _ => {}
            }
            if let Some((rule_ht, rule_dp, mut rule_wd, span)) = rule {
                if rule_wd == NULL_FLAG {
                    rule_wd = this_box.width;
                }
                let rule_ht = rule_ht + rule_dp;
                self.dvi.cur_v += rule_ht;
                if rule_ht > 0 && rule_wd > 0 {
                    self.note_shipped_span(span);
                    if self.dvi.cur_dir == RIGHT_TO_LEFT {
                        self.dvi.cur_h -= rule_wd;
                    }
                    self.dvi.synch_h();
                    self.dvi.synch_v();
                    self.dvi.out(PUT_RULE);
                    self.dvi.four(rule_ht);
                    self.dvi.four(rule_wd);
                    self.dvi.cur_h = left_edge;
                }
            }
        }
        self.leave_box(save_loc);
        Ok(())
    }

    fn vlist_leaders(
        &mut self,
        subtype: u8,
        leader: &Rc<BoxNode>,
        rule_ht: i32,
        left_edge: i32,
        top_edge: i32,
    ) -> R<()> {
        let leader_ht = leader.height + leader.depth;
        let rule_ht = rule_ht + 10;
        let edge = self.dvi.cur_v + rule_ht;
        let mut lx = 0;
        if subtype == A_LEADERS {
            let save_v = self.dvi.cur_v;
            self.dvi.cur_v = top_edge + leader_ht * ((self.dvi.cur_v - top_edge) / leader_ht);
            if self.dvi.cur_v < save_v {
                self.dvi.cur_v += leader_ht;
            }
        } else {
            let lq = rule_ht / leader_ht;
            let lr = rule_ht % leader_ht;
            if subtype == C_LEADERS {
                self.dvi.cur_v += lr / 2;
            } else {
                lx = lr / (lq + 1);
                self.dvi.cur_v += (lr - (lq - 1) * lx) / 2;
            }
        }
        while self.dvi.cur_v + leader_ht <= edge {
            self.dvi.cur_h =
                if self.dvi.cur_dir == RIGHT_TO_LEFT { left_edge - leader.shift } else { left_edge + leader.shift };
            self.dvi.synch_h();
            let save_h = self.dvi.dvi_h;
            self.dvi.cur_v += leader.height;
            self.dvi.synch_v();
            let save_v = self.dvi.dvi_v;
            self.out_leader_box(leader)?;
            self.dvi.dvi_v = save_v;
            self.dvi.dvi_h = save_h;
            self.dvi.cur_h = left_edge;
            self.dvi.cur_v = save_v - leader.height + leader_ht + lx;
        }
        self.dvi.cur_v = edge - 10;
        Ok(())
    }

    fn out_what(&mut self, w: &Whatsit) -> R<()> {
        match w {
            Whatsit::Open { stream, name } => {
                if !self.dvi.doing_leaders {
                    let j = *stream as usize;
                    self.close_write(j);
                    if j < 16 {
                        self.open_write(j, name);
                    }
                }
            }
            Whatsit::Write { stream, toks, span } => {
                if !self.dvi.doing_leaders {
                    let site = self.spans.get(*span).unwrap_or_default();
                    self.write_out(*stream, toks, site)?;
                }
            }
            Whatsit::Close { stream } => {
                if !self.dvi.doing_leaders {
                    self.close_write(*stream as usize);
                }
            }
            Whatsit::Special { toks } => self.special_out(toks, false)?,
            Whatsit::LateSpecial { toks } => self.special_out(toks, true)?,
            Whatsit::Language { .. } => {}
            Whatsit::Pdf(crate::pdfwhatsit::PdfNode::SavePos) => {
                let (h, v, ph) = (self.dvi.cur_h, self.dvi.cur_v, self.pdf.dvi_page_height);
                self.dvi_save_pos(h, v, ph);
            }
            Whatsit::Pdf(_) => return Err(self.pdf_error("ext4", "pdf node ended up in DVI mode")),
        }
        Ok(())
    }

    fn special_out(&mut self, toks: &TokList, late: bool) -> R<()> {
        self.note_shipped_span(Span::NONE);
        self.dvi.synch_h();
        self.dvi.synch_v();
        let expanded;
        let toks = if late {
            expanded = self.expand_write_tokens(toks)?;
            &expanded[..]
        } else {
            &toks.toks[..]
        };
        let ns = self.begin_new_string();
        self.token_show(toks);
        let s = self.end_new_string(ns);
        if s.len() < 256 {
            self.dvi.out(XXX1);
            self.dvi.out(s.len() as u8);
        } else {
            self.dvi.out(XXX4);
            self.dvi.four(s.len() as i32);
        }
        for c in s {
            self.dvi.out(c as u8);
        }
        Ok(())
    }

    pub fn finish_dvi_file(&mut self) {
        while self.dvi.cur_s > -1 {
            if self.dvi.cur_s > 0 {
                self.dvi.out(POP);
            } else {
                self.dvi.out(EOP);
                self.dvi.total_pages += 1;
            }
            self.dvi.cur_s -= 1;
        }
        if self.dvi.total_pages == 0 {
            self.print_nl("No pages of output.");
            return;
        }
        if self.dvi.cur_s == -2 {
            return;
        }
        self.dvi.out(POST);
        let last_bop = self.dvi.last_bop;
        self.dvi.four(last_bop);
        self.dvi.last_bop = self.dvi.pos() as i32 - 5;
        self.dvi.four(25400000);
        self.dvi.four(473628672);
        let _ = self.prepare_mag();
        self.dvi.four(self.int_par(codes::MAG_CODE));
        let (max_v, max_h, max_push, total) = (self.dvi.max_v, self.dvi.max_h, self.dvi.max_push, self.dvi.total_pages);
        self.dvi.four(max_v);
        self.dvi.four(max_h);
        self.dvi.out((max_push / 256) as u8);
        self.dvi.out((max_push % 256) as u8);
        self.dvi.out(((total / 256) % 256) as u8);
        self.dvi.out((total % 256) as u8);
        for number in (0..self.dvi.font_used.len()).rev() {
            if self.dvi.font_used[number] {
                self.dvi_font_def(number);
            }
        }
        self.dvi.out(POST_POST);
        let last_bop = self.dvi.last_bop;
        self.dvi.four(last_bop);
        self.dvi.out(ID_BYTE);
        for _ in 0..self.dvi.trailer_count() {
            self.dvi.out(223);
        }
        let name = self.dvi.output_file_name.clone().unwrap_or_default();
        self.print_nl("Output written on ");
        self.print_file_name(&name, "");
        self.print_raw(" (");
        self.print_int(total);
        self.print_raw(if total != 1 { " pages" } else { " page" });
        self.print_raw(", ");
        let (log, term) = (self.out.log.len(), self.out.term.len());
        self.print_int(self.dvi.pos() as i32);
        let (log, term) = (log..self.out.log.len(), term..self.out.term.len());
        self.dvi_size_printed = Some(crate::incremental::PrintedNumber { value: self.dvi.pos(), log, term });
        self.print_raw(" bytes).");
        let data: Rc<[u8]> = Rc::from(&self.dvi.bytes[..]);
        self.written.push((name, data.clone()));
        self.dvi_file = Some(data);
    }
}
