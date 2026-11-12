use crate::cmd::Cmd;
use crate::codes;
use crate::engine::Engine;
use crate::node::*;
use crate::state::Glue;
use crate::token::TokList;
use std::rc::Rc;

pub const NULL_FONT: u32 = 0;

impl Engine {
    pub fn effective_tail(&self) -> Option<usize> {
        let n = self.cur_list.len();
        match self.cur_list.last() {
            None => None,
            Some(Node::Math { subtype, .. }) if *subtype as u32 == codes::END_M_CODE => n.checked_sub(2),
            Some(_) => Some(n - 1),
        }
    }

    pub fn cur_list_is_empty(&self) -> bool {
        self.effective_tail().is_none()
    }

    pub fn fetch_from_tail(&mut self, m: u32) {
        let Some(t) = self.effective_tail() else { return };
        let tx = &self.cur_list[t];
        if tx.is_char_node() {
            return;
        }
        match (m, tx) {
            (codes::INT_VAL, Node::Penalty(p)) => self.cur_val = *p,
            (codes::DIMEN_VAL, Node::Kern { width, .. }) => self.cur_val = *width,
            (codes::GLUE_VAL, Node::Glue(g)) => {
                self.cur_glue = g.spec;
                if g.subtype == MU_GLUE {
                    self.cur_val_level = codes::MU_VAL;
                }
            }
            (codes::LAST_NODE_TYPE_CODE, n) => {
                let t = n.node_type();
                self.cur_val = if t <= UNSET_NODE { t + 1 } else { UNSET_NODE + 2 };
            }
            _ => {}
        }
    }

    pub fn detach_effective_tail(&mut self) -> Option<Node> {
        let t = self.effective_tail()?;
        for (i, n) in self.cur_list[..t].iter().enumerate() {
            if let Node::Disc(d) = n
                && d.replace_count > 0
                && i + d.replace_count as usize >= t
            {
                return None;
            }
        }
        let begin_m = |n: &Node| matches!(n, Node::Math { subtype, .. } if *subtype as u32 == codes::BEGIN_M_CODE);
        let fm = t > 0 && begin_m(&self.cur_list[t - 1]);
        let has_end_m = t + 1 < self.cur_list.len();
        if fm && has_end_m {
            let tx = self.cur_list.remove(t);
            self.cur_list.truncate(t - 1);
            Some(tx)
        } else {
            Some(self.cur_list.remove(t))
        }
    }

    pub fn alter_box_dimen(&mut self, b: usize, which: u32, v: i32) {
        let Some(bx) = self.st.eqtb.boxes[b].v.clone() else { return };
        let mut nb = (*bx).clone();
        match which {
            codes::WIDTH_OFFSET => nb.width = v,
            codes::HEIGHT_OFFSET => nb.height = v,
            _ => nb.depth = v,
        }
        nb.rehash();
        let level = self.st.eqtb.boxes[b].level;
        self.st.write(crate::state::Loc::Box(b as u16), Some(Rc::new(nb)), level);
    }

    pub fn show_list(&mut self, list: &[Node]) {
        let depth = self.int_par(codes::SHOW_BOX_DEPTH_CODE);
        let mut breadth = self.int_par(codes::SHOW_BOX_BREADTH_CODE);
        if breadth <= 0 {
            breadth = 5;
        }
        self.show_node_list(list, depth, breadth);
        self.print_ln();
    }

    pub fn show_box(&mut self, b: &Rc<BoxNode>, depth: i32, breadth: i32) {
        self.show_node_list(&[Node::Box(b.clone())], depth, breadth);
    }

    pub fn print_font_identifier(&mut self, f: u32) {
        let base = self.font_base_of_expansion(f);
        let id = self.font_identifier_text(if base == NULL_FONT { f } else { base });
        let name = self.font_file_name(f);
        let (size, dsize) = self.font_sizes(f);
        self.print_esc(&id);
        if self.int_par(codes::PDF_TRACING_FONTS_CODE) > 0 {
            self.print_raw(" (");
            self.slow_print(&name);
            if size != dsize {
                self.print_raw("@");
                self.print_scaled(size);
                self.print_raw("pt");
            }
            self.print_raw(")");
        } else {
            let ratio = self.font_expand_ratio(f);
            if ratio != 0 {
                self.print_raw(" (");
                if ratio > 0 {
                    self.print_char(b'+' as u32);
                }
                self.print_int(ratio);
                self.print_raw(")");
            }
        }
    }

    fn print_font_and_char(&mut self, font: u32, c: u32) {
        self.print_font_identifier(font);
        self.print_char(b' ' as u32);
        self.print(c);
    }

    pub(crate) fn print_mark(&mut self, t: &TokList) {
        self.print_char(b'{' as u32);
        self.show_token_list(&t.toks, None, self.out.max_print_line - 10);
        self.print_char(b'}' as u32);
    }

    pub(crate) fn print_rule_dimen(&mut self, d: i32) {
        if d == NULL_FLAG {
            self.print_char(b'*' as u32);
        } else {
            self.print_scaled(d);
        }
    }

    pub fn print_skip_param(&mut self, n: u32) {
        let name = match n {
            codes::LINE_SKIP_CODE => "lineskip",
            codes::BASELINE_SKIP_CODE => "baselineskip",
            codes::PAR_SKIP_CODE => "parskip",
            codes::ABOVE_DISPLAY_SKIP_CODE => "abovedisplayskip",
            codes::BELOW_DISPLAY_SKIP_CODE => "belowdisplayskip",
            codes::ABOVE_DISPLAY_SHORT_SKIP_CODE => "abovedisplayshortskip",
            codes::BELOW_DISPLAY_SHORT_SKIP_CODE => "belowdisplayshortskip",
            codes::LEFT_SKIP_CODE => "leftskip",
            codes::RIGHT_SKIP_CODE => "rightskip",
            codes::TOP_SKIP_CODE => "topskip",
            codes::SPLIT_TOP_SKIP_CODE => "splittopskip",
            codes::TAB_SKIP_CODE => "tabskip",
            codes::SPACE_SKIP_CODE => "spaceskip",
            codes::XSPACE_SKIP_CODE => "xspaceskip",
            codes::PAR_FILL_SKIP_CODE => "parfillskip",
            codes::THIN_MU_SKIP_CODE => "thinmuskip",
            codes::MED_MU_SKIP_CODE => "medmuskip",
            codes::THICK_MU_SKIP_CODE => "thickmuskip",
            _ => {
                self.print_raw("[unknown glue parameter!]");
                return;
            }
        };
        self.print_esc(name);
    }

    pub fn short_display(&mut self, list: &[Node]) {
        let mut i = 0;
        while i < list.len() {
            match &list[i] {
                Node::Char { font, c, .. } => self.short_display_char(*font, *c),
                Node::Box(_) | Node::Ins(_) | Node::Whatsit(_) | Node::Mark(_) | Node::Adjust(_) | Node::Unset(_) => {
                    self.print_raw("[]")
                }
                Node::Rule { .. } => self.print_char(b'|' as u32),
                Node::Glue(g) => {
                    if !g.is_zero_glue {
                        self.print_char(b' ' as u32);
                    }
                }
                Node::Math { subtype, .. } => {
                    if *subtype as u32 >= codes::L_CODE {
                        self.print_raw("[]");
                    } else {
                        self.print_char(b'$' as u32);
                    }
                }
                Node::Ligature(l) => {
                    for &c in &l.orig {
                        self.short_display_char(l.font, c);
                    }
                }
                Node::Disc(d) => {
                    self.short_display(&d.pre);
                    self.short_display(&d.post);
                    i += d.replace_count as usize;
                }
                Node::Kern { .. }
                | Node::MarginKern { .. }
                | Node::Penalty(_)
                | Node::Style(_)
                | Node::Choice(_)
                | Node::Noad(_)
                | Node::Fraction(_) => {}
            }
            i += 1;
        }
    }

    fn short_display_char(&mut self, font: u32, c: u32) {
        if font != self.lists.font_in_short_display {
            if font as usize >= self.fonts.len() {
                self.print_char(b'*' as u32);
            } else {
                self.print_font_identifier(font);
            }
            self.print_char(b' ' as u32);
            self.lists.font_in_short_display = font;
        }
        self.print(c);
    }

    fn node_list_display(&mut self, list: &[Node], depth_threshold: i32, breadth_max: i32) {
        self.node_prefix.push('.');
        self.show_node_list(list, depth_threshold, breadth_max);
        self.node_prefix.pop();
    }

    pub fn show_node_list(&mut self, list: &[Node], depth_threshold: i32, breadth_max: i32) {
        if self.node_prefix.len() as i32 > depth_threshold {
            if !list.is_empty() {
                self.print_raw(" []");
            }
            return;
        }
        for (n, node) in list.iter().enumerate() {
            self.print_ln();
            let prefix = self.node_prefix.clone();
            self.print_raw(&prefix);
            if n as i32 >= breadth_max {
                self.print_raw("etc.");
                return;
            }
            self.display_node(node, depth_threshold, breadth_max);
        }
    }

    fn display_node(&mut self, node: &Node, dt: i32, bm: i32) {
        match node {
            Node::Char { font, c, .. } => self.print_font_and_char(*font, *c),
            Node::Box(b) => {
                self.print_esc(if b.kind == BoxKind::H { "h" } else { "v" });
                self.print_box_dimensions(b.height, b.depth, b.width);
                self.print_glue_set(b.glue_set, b.glue_sign, b.glue_order);
                if b.shift != 0 {
                    self.print_raw(", shifted ");
                    self.print_scaled(b.shift);
                }
                if self.etex_ex && b.kind == BoxKind::H && b.lr_mode == DLIST {
                    self.print_raw(", display");
                }
                self.node_list_display(&b.list, dt, bm);
            }
            Node::Unset(u) => {
                self.print_esc("unset");
                self.print_box_dimensions(u.height, u.depth, u.width);
                if u.span_count != 0 {
                    self.print_raw(" (");
                    self.print_int(u.span_count as i32 + 1);
                    self.print_raw(" columns)");
                }
                if u.glue_stretch != 0 {
                    self.print_raw(", stretch ");
                    self.print_glue(u.glue_stretch, u.glue_order, "");
                }
                if u.glue_shrink != 0 {
                    self.print_raw(", shrink ");
                    self.print_glue(u.glue_shrink, u.glue_sign, "");
                }
                self.node_list_display(&u.list, dt, bm);
            }
            Node::Rule { width, height, depth, .. } => {
                self.print_esc("rule(");
                self.print_rule_dimen(*height);
                self.print_char(b'+' as u32);
                self.print_rule_dimen(*depth);
                self.print_raw(")x");
                self.print_rule_dimen(*width);
            }
            Node::Ins(i) => {
                self.print_esc("insert");
                self.print_int(i.number as i32);
                self.print_raw(", natural size ");
                self.print_scaled(i.height);
                self.print_raw("; split(");
                self.print_spec(&i.split_top, "");
                self.print_char(b',' as u32);
                self.print_scaled(i.depth);
                self.print_raw("); float cost ");
                self.print_int(i.float_cost);
                self.node_list_display(&i.list, dt, bm);
            }
            Node::Whatsit(w) => self.display_whatsit(w),
            Node::Glue(g) => self.display_glue(g, dt, bm),
            Node::Kern { width, subtype } => {
                if *subtype != MU_GLUE {
                    self.print_esc("kern");
                    if *subtype != NORMAL {
                        self.print_char(b' ' as u32);
                    }
                    self.print_scaled(*width);
                    if *subtype == ACC_KERN {
                        self.print_raw(" (for accent)");
                    }
                    if *subtype == AUTO_KERN {
                        self.print_raw(" (for \\pdfprependkern/\\pdfappendkern)");
                    }
                } else {
                    self.print_esc("mkern");
                    self.print_scaled(*width);
                    self.print_raw("mu");
                }
            }
            Node::MarginKern { width, side, .. } => {
                self.print_esc("kern");
                self.print_scaled(*width);
                self.print_raw(if *side == crate::hz::LEFT_SIDE { " (left margin)" } else { " (right margin)" });
            }
            Node::Math { width, subtype } => {
                if *subtype > AFTER {
                    self.print_esc(if subtype % 2 == 1 { "end" } else { "begin" });
                    let s = *subtype as u32;
                    self.print_char(if s > codes::R_CODE {
                        b'R'
                    } else if s > codes::L_CODE {
                        b'L'
                    } else {
                        b'M'
                    } as u32);
                } else {
                    self.print_esc("math");
                    self.print_raw(if *subtype == BEFORE { "on" } else { "off" });
                    if *width != 0 {
                        self.print_raw(", surrounded ");
                        self.print_scaled(*width);
                    }
                }
            }
            Node::Ligature(l) => {
                self.print_font_and_char(l.font, l.c);
                self.print_raw(" (ligature ");
                if l.subtype > 1 {
                    self.print_char(b'|' as u32);
                }
                self.lists.font_in_short_display = l.font;
                for &c in &l.orig {
                    self.short_display_char(l.font, c);
                }
                if l.subtype % 2 == 1 {
                    self.print_char(b'|' as u32);
                }
                self.print_char(b')' as u32);
            }
            Node::Penalty(p) => {
                self.print_esc("penalty ");
                self.print_int(*p);
            }
            Node::Disc(d) => {
                self.print_esc("discretionary");
                if d.replace_count > 0 {
                    self.print_raw(" replacing ");
                    self.print_int(d.replace_count as i32);
                }
                self.node_list_display(&d.pre, dt, bm);
                self.node_prefix.push('|');
                self.show_node_list(&d.post, dt, bm);
                self.node_prefix.pop();
            }
            Node::Mark(m) => {
                self.print_esc("mark");
                if m.class != 0 {
                    self.print_char(b's' as u32);
                    self.print_int(m.class);
                }
                self.print_mark(&m.toks);
            }
            Node::Adjust(a) => {
                self.print_esc("vadjust");
                if a.pre {
                    self.print_raw(" pre ");
                }
                self.node_list_display(&a.list, dt, bm);
            }
            Node::Style(_) | Node::Choice(_) | Node::Noad(_) | Node::Fraction(_) => {
                self.display_math_node(node, dt, bm)
            }
        }
    }

    fn print_box_dimensions(&mut self, height: i32, depth: i32, width: i32) {
        self.print_raw("box(");
        self.print_scaled(height);
        self.print_char(b'+' as u32);
        self.print_scaled(depth);
        self.print_raw(")x");
        self.print_scaled(width);
    }

    fn print_glue_set(&mut self, g: f64, sign: u8, order: u8) {
        if g == 0.0 || sign == NORMAL {
            return;
        }
        self.print_raw(", glue set ");
        if sign == SHRINKING {
            self.print_raw("- ");
        }
        if g.abs() > 20000.0 {
            if g > 0.0 {
                self.print_char(b'>' as u32);
            } else {
                self.print_raw("< -");
            }
            self.print_glue(20000 * crate::arith::UNITY, order, "");
        } else {
            self.print_glue(tex_round(crate::arith::UNITY as f64 * g), order, "");
        }
    }

    fn display_glue(&mut self, g: &GlueNode, dt: i32, bm: i32) {
        if g.subtype >= A_LEADERS {
            self.print_esc("");
            if g.subtype == C_LEADERS {
                self.print_char(b'c' as u32);
            } else if g.subtype == X_LEADERS {
                self.print_char(b'x' as u32);
            }
            self.print_raw("leaders ");
            self.print_spec(&g.spec, "");
            if let Some(l) = &g.leader {
                let l = (**l).clone();
                self.node_list_display(&[l], dt, bm);
            }
            return;
        }
        self.print_esc("glue");
        if g.subtype != NORMAL {
            self.print_char(b'(' as u32);
            if g.subtype < COND_MATH_GLUE {
                self.print_skip_param(g.subtype as u32 - 1);
            } else if g.subtype == COND_MATH_GLUE {
                self.print_esc("nonscript");
            } else {
                self.print_esc("mskip");
            }
            self.print_char(b')' as u32);
        }
        if g.subtype != COND_MATH_GLUE {
            self.print_char(b' ' as u32);
            self.print_spec(&g.spec, if g.subtype < COND_MATH_GLUE { "" } else { "mu" });
        }
    }

    fn print_write_whatsit(&mut self, s: &str, stream: i32) {
        self.print_esc(s);
        if stream < 16 {
            self.print_int(stream);
        } else if stream == 16 {
            self.print_char(b'*' as u32);
        } else {
            self.print_char(b'-' as u32);
        }
    }

    fn display_whatsit(&mut self, w: &Whatsit) {
        match w {
            Whatsit::Open { stream, name } => {
                self.print_write_whatsit("openout", *stream);
                self.print_char(b'=' as u32);
                self.print_file_name(name, "");
            }
            Whatsit::Write { stream, toks } => {
                self.print_write_whatsit("write", *stream);
                self.print_mark(toks);
            }
            Whatsit::Close { stream } => self.print_write_whatsit("closeout", *stream),
            Whatsit::Special { toks } => {
                self.print_esc("special");
                self.print_mark(toks);
            }
            Whatsit::LateSpecial { toks } => {
                self.print_esc("special");
                self.print_raw(" shipout");
                self.print_mark(toks);
            }
            Whatsit::Language { lang, lhm, rhm } => {
                self.print_esc("setlanguage");
                self.print_int(*lang);
                self.print_raw(" (hyphenmin ");
                self.print_int(*lhm);
                self.print_char(b',' as u32);
                self.print_int(*rhm);
                self.print_char(b')' as u32);
            }
            Whatsit::Pdf(p) => self.display_pdf_whatsit(p),
        }
    }

    pub fn show_save_groups(&mut self) {
        let mut modes: Vec<i32> = self.lists.nest.iter().map(|l| l.mode).collect();
        modes.push(self.mode);
        let mut left_delims: Vec<bool> =
            self.lists.nest.iter().map(|l| l.math.delim_ptr.is_none_or(|d| d.is_left)).collect();
        left_delims.push(self.lists.math.delim_ptr.is_none_or(|d| d.is_left));
        let mut p = modes.len() - 1;
        let (saved_level, saved_group, saved_boundary) = (self.cur_level, self.cur_group, self.cur_boundary);
        self.cur_level -= 1;
        let mut a: i32 = 1;
        self.print_nl("");
        self.print_ln();
        loop {
            self.print_nl("### ");
            self.print_group(true);
            if self.cur_group == codes::BOTTOM_LEVEL {
                break;
            }
            let mut m;
            loop {
                m = modes.get(p).copied().unwrap_or(codes::VMODE as i32);
                if p > 0 {
                    p -= 1;
                } else {
                    m = codes::VMODE as i32;
                }
                if m != codes::HMODE as i32 {
                    break;
                }
            }
            self.print_raw(" (");
            let b = self.cur_boundary;
            let saved = |e: &Engine, k: usize| -> i32 {
                match e.save.get(b - 1 - k) {
                    crate::group::SaveEntry::Int(v) => *v,
                    _ => 0,
                }
            };
            enum Next {
                BoxContext(&'static str),
                Packaging(&'static str),
                Brace,
                Close,
            }
            let next = match self.cur_group {
                codes::SIMPLE_GROUP => {
                    p += 1;
                    Next::Brace
                }
                codes::HBOX_GROUP | codes::ADJUSTED_HBOX_GROUP => Next::BoxContext("hbox"),
                codes::VBOX_GROUP => Next::BoxContext("vbox"),
                codes::VTOP_GROUP => Next::BoxContext("vtop"),
                codes::ALIGN_GROUP => {
                    if a == 0 {
                        a = 1;
                        Next::Packaging(if m == -(codes::VMODE as i32) { "halign" } else { "valign" })
                    } else {
                        if a == 1 {
                            self.print_raw("align entry");
                        } else {
                            self.print_esc("cr");
                        }
                        if p as i32 >= a {
                            p = (p as i32 - a) as usize;
                        }
                        a = 0;
                        Next::Close
                    }
                }
                codes::NO_ALIGN_GROUP => {
                    p += 1;
                    a = -1;
                    self.print_esc("noalign");
                    Next::Brace
                }
                codes::OUTPUT_GROUP => {
                    self.print_esc("output");
                    Next::Close
                }
                codes::MATH_GROUP => Next::Brace,
                codes::DISC_GROUP | codes::MATH_CHOICE_GROUP => {
                    self.print_esc(if self.cur_group == codes::DISC_GROUP { "discretionary" } else { "mathchoice" });
                    let done = saved(self, 1);
                    for i in 1..=3 {
                        if i <= done {
                            self.print_raw("{}");
                        }
                    }
                    Next::Brace
                }
                codes::INSERT_GROUP => {
                    let n = saved(self, 1);
                    if n == 255 {
                        self.print_esc("vadjust");
                    } else {
                        self.print_esc("insert");
                        self.print_int(n);
                    }
                    Next::Brace
                }
                codes::VCENTER_GROUP => Next::Packaging("vcenter"),
                codes::SEMI_SIMPLE_GROUP => {
                    p += 1;
                    self.print_esc("begingroup");
                    Next::Close
                }
                codes::MATH_SHIFT_GROUP => {
                    if m == codes::MMODE as i32 {
                        self.print_char(b'$' as u32);
                        self.print_char(b'$' as u32);
                    } else if modes.get(p).copied().unwrap_or(codes::VMODE as i32) == codes::MMODE as i32 {
                        let c = saved(self, 1) as u32;
                        self.print_cmd_chr(Cmd::EQ_NO, c);
                    } else {
                        self.print_char(b'$' as u32);
                    }
                    Next::Close
                }
                _ => {
                    self.print_esc(if left_delims.get(p + 1).copied().unwrap_or(true) { "left" } else { "middle" });
                    Next::Close
                }
            };
            let mut next = next;
            if let Next::BoxContext(s) = next {
                let i = saved(self, 3);
                if i != 0 {
                    if i < codes::BOX_FLAG as i32 {
                        let j = if modes.get(p).copied().unwrap_or(codes::VMODE as i32).unsigned_abs() == codes::VMODE {
                            Cmd::HMOVE
                        } else {
                            Cmd::VMOVE
                        };
                        self.print_cmd_chr(j, if i > 0 { 0 } else { 1 });
                        self.print_scaled(i.abs());
                        self.print_raw("pt");
                    } else if i < codes::SHIP_OUT_FLAG as i32 {
                        let mut i = i;
                        if i >= codes::GLOBAL_BOX_FLAG as i32 {
                            self.print_esc("global");
                            i -= (codes::GLOBAL_BOX_FLAG - codes::BOX_FLAG) as i32;
                        }
                        self.print_esc("setbox");
                        self.print_int(i - codes::BOX_FLAG as i32);
                        self.print_char(b'=' as u32);
                    } else {
                        self.print_cmd_chr(
                            Cmd::LEADER_SHIP,
                            (i - (codes::LEADER_FLAG - codes::A_LEADERS) as i32) as u32,
                        );
                    }
                }
                next = Next::Packaging(s);
            }
            if let Next::Packaging(s) = next {
                self.print_esc(s);
                let dim = saved(self, 1);
                if dim != 0 {
                    self.print_char(b' ' as u32);
                    self.print_raw(if saved(self, 2) == EXACTLY { "to" } else { "spread" });
                    self.print_scaled(dim);
                    self.print_raw("pt");
                }
                next = Next::Brace;
            }
            if let Next::Brace = next {
                self.print_char(b'{' as u32);
            }
            self.print_char(b')' as u32);
            self.cur_level -= 1;
            match self.save.get(b - 1) {
                crate::group::SaveEntry::Boundary { group, boundary, .. } => {
                    self.cur_group = *group as u32;
                    self.cur_boundary = *boundary;
                }
                _ => unreachable!("cur_boundary indexes a group boundary"),
            }
        }
        self.cur_level = saved_level;
        self.cur_group = saved_group;
        self.cur_boundary = saved_boundary;
    }
}

pub const EXACTLY: i32 = 0;
pub const ADDITIONAL: i32 = 1;

pub fn tex_round(r: f64) -> i32 {
    if r > 2147483647.0 {
        2147483647
    } else if r < -2147483647.0 {
        -2147483647
    } else if r >= 0.0 {
        (r + 0.5) as i32
    } else {
        (r - 0.5) as i32
    }
}

pub fn glue_is_zero(g: &Glue) -> bool {
    g.width == 0 && g.stretch == 0 && g.shrink == 0
}
