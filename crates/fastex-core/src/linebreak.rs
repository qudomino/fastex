use crate::arith::{MAX_DIMEN, fract};
use crate::build::INF_PENALTY;
use crate::codes;
use crate::engine::{Engine, R};
use crate::lists::{EXACTLY, NULL_FONT};
use crate::node::*;
use crate::pack::{INF_BAD, badness, end_lr_type};
use crate::posthyph::Hyph;
use crate::state::{Glue, Loc, ParShape};
use std::rc::Rc;

pub const EJECT_PENALTY: i32 = -INF_PENALTY;
const AWFUL_BAD: i32 = 0o7777777777;
const MAX_HALFWORD: i32 = 0xFFFFFFF;

const VERY_LOOSE_FIT: u8 = 0;
const LOOSE_FIT: u8 = 1;
const DECENT_FIT: u8 = 2;
const TIGHT_FIT: u8 = 3;

const ACTIVE: u32 = 0;
const NO_PASSIVE: u32 = u32::MAX;
pub const NULL: usize = usize::MAX;
const TEMP_HEAD: usize = usize::MAX - 1;

#[derive(Clone, Copy, Default)]
struct ActiveNode {
    link: u32,
    delta: bool,
    hyphenated: bool,
    fitness: u8,
    line_number: i32,
    break_node: u32,
    total_demerits: i32,
    short: i32,
    glue: i32,
    w: [i32; 6],
}

#[derive(Clone, Copy)]
struct Passive {
    cur_break: usize,
    prev_break: u32,
    serial: i32,
}

#[derive(Clone, Copy, Default)]
struct Params {
    line_penalty: i32,
    hyphen_penalty: i32,
    ex_hyphen_penalty: i32,
    adj_demerits: i32,
    double_hyphen_demerits: i32,
    final_hyphen_demerits: i32,
    looseness: i32,
    last_line_fit: i32,
    uc_hyph: i32,
    tracing: bool,
}

#[derive(Default)]
pub struct Breaker {
    pub(crate) list: Vec<Node>,
    act: Vec<ActiveNode>,
    free: Vec<u32>,
    passive: Vec<Passive>,
    active_width: [i32; 6],
    cur_active_width: [i32; 6],
    background: [i32; 6],
    break_width: [i32; 6],
    disc_width: i32,
    minimal_demerits: [i32; 4],
    minimum_demerits: i32,
    best_place: [u32; 4],
    best_pl_line: [i32; 4],
    best_pl_short: [i32; 4],
    best_pl_glue: [i32; 4],
    pub(crate) cur_p: usize,
    prev_p: usize,
    printed_node: usize,
    pass_number: i32,
    threshold: i32,
    second_pass: bool,
    final_pass: bool,
    auto_breaking: bool,
    easy_line: i32,
    last_special_line: i32,
    first_width: i32,
    second_width: i32,
    first_indent: i32,
    second_indent: i32,
    par_shape: Option<ParShape>,
    do_last_line_fit: bool,
    fill_width: [i32; 3],
    no_shrink_error_yet: bool,
    p: Params,
    pub(crate) cur_lang: i32,
    pub(crate) l_hyf: i32,
    pub(crate) r_hyf: i32,
    pub(crate) hyph_index: u32,
    pub(crate) h: Hyph,
}

impl Breaker {
    pub(crate) fn p_uc_hyph(&self) -> i32 {
        self.p.uc_hyph
    }

    fn get_node(&mut self, n: ActiveNode) -> u32 {
        match self.free.pop() {
            Some(i) => {
                self.act[i as usize] = n;
                i
            }
            None => {
                self.act.push(n);
                (self.act.len() - 1) as u32
            }
        }
    }

    fn free_node(&mut self, i: u32) {
        self.free.push(i);
    }

    fn a(&self, i: u32) -> &ActiveNode {
        &self.act[i as usize]
    }

    fn am(&mut self, i: u32) -> &mut ActiveNode {
        &mut self.act[i as usize]
    }

    fn line_shape(&self, l: i32) -> (i32, i32) {
        if l > self.last_special_line {
            (self.second_width, self.second_indent)
        } else {
            match &self.par_shape {
                None => (self.first_width, self.first_indent),
                Some(s) => (s.0[2 * l as usize - 1], s.0[2 * l as usize - 2]),
            }
        }
    }
}

fn char_w(e: &Engine, f: u32, c: u32) -> i32 {
    e.fonts[f as usize].char_info(c).map_or(0, |i| i.width)
}

fn disc_part_width(e: &Engine, n: &Node) -> Option<i32> {
    match n {
        Node::Char { font, c } => Some(char_w(e, *font, *c)),
        Node::Ligature(l) => Some(char_w(e, l.font, l.c)),
        Node::Box(b) => Some(b.width),
        Node::Rule { width, .. } | Node::Kern { width, .. } => Some(*width),
        _ => None,
    }
}

fn adjust_lr_stack(lr: &mut Vec<u8>, subtype: u8) {
    if subtype % 2 == 1 {
        if lr.last() == Some(&end_lr_type(subtype)) {
            lr.pop();
        }
    } else {
        lr.push(end_lr_type(subtype));
    }
}

impl Engine {
    fn texxet_en(&self) -> bool {
        self.int_par(codes::ETEX_STATE_BASE + codes::TEXXET_CODE) > 0
    }

    pub fn line_break(&mut self, d: bool) -> R<()> {
        self.lists.pack_begin_line = self.lists.mode_line;
        let mut b = std::mem::take(&mut self.lists.breaker);
        let r = self.break_paragraph(&mut b, d);
        b.list.clear();
        b.par_shape = None;
        self.lists.breaker = b;
        r?;
        self.lists.pack_begin_line = 0;
        Ok(())
    }

    fn unsupported_pdftex_feature(&mut self, code: u32, what: &str) -> R<()> {
        if self.int_par(code) <= 0 {
            return Ok(());
        }
        self.print_err("fastex does not implement ");
        self.print_raw(what);
        self.print_raw(" yet");
        self.help(&[
            "This paragraph is broken into lines as if the parameter were 0,",
            "which differs from pdfTeX only for fonts with expansion or protrusion set up.",
        ]);
        self.error()
    }

    fn finite_shrink(&mut self, b: &mut Breaker, g: Glue) -> R<Glue> {
        if b.no_shrink_error_yet {
            b.no_shrink_error_yet = false;
            if b.p.tracing {
                self.end_diagnostic(true);
            }
            self.print_err("Infinite glue shrinkage found in a paragraph");
            self.help(&[
                "The paragraph just ended includes some glue that has",
                "infinite shrinkability, e.g., `\\hskip 0pt minus 1fil'.",
                "Such glue doesn't belong there---it allows a paragraph",
                "of any length to fit on one line. But it's safe to proceed,",
                "since the offensive shrinkability has been made finite.",
            ]);
            self.error()?;
            if b.p.tracing {
                self.begin_diagnostic();
            }
        }
        Ok(Glue { shrink_order: NORMAL, ..g })
    }

    fn check_shrinkage_par(&mut self, b: &mut Breaker, code: u32) -> R<Glue> {
        let g = self.st.eqtb.glue(code);
        if g.shrink_order != NORMAL && g.shrink != 0 {
            let q = self.finite_shrink(b, g)?;
            let level = self.st.eqtb.glue_pars[code as usize].level;
            self.st.write(Loc::GluePar(code as u16), q, level);
            return Ok(q);
        }
        Ok(g)
    }

    fn break_paragraph(&mut self, b: &mut Breaker, d: bool) -> R<()> {
        self.unsupported_pdftex_feature(codes::PDF_ADJUST_SPACING_CODE, "font expansion (\\pdfadjustspacing>0)")?;
        self.unsupported_pdftex_feature(codes::PDF_PROTRUDE_CHARS_CODE, "character protrusion (\\pdfprotrudechars>0)")?;
        b.p = Params {
            line_penalty: self.int_par(codes::LINE_PENALTY_CODE),
            hyphen_penalty: self.int_par(codes::HYPHEN_PENALTY_CODE),
            ex_hyphen_penalty: self.int_par(codes::EX_HYPHEN_PENALTY_CODE),
            adj_demerits: self.int_par(codes::ADJ_DEMERITS_CODE),
            double_hyphen_demerits: self.int_par(codes::DOUBLE_HYPHEN_DEMERITS_CODE),
            final_hyphen_demerits: self.int_par(codes::FINAL_HYPHEN_DEMERITS_CODE),
            looseness: self.int_par(codes::LOOSENESS_CODE),
            last_line_fit: self.int_par(codes::LAST_LINE_FIT_CODE),
            uc_hyph: self.int_par(codes::UC_HYPH_CODE),
            tracing: self.int_par(codes::TRACING_PARAGRAPHS_CODE) > 0,
        };
        b.list = std::mem::take(&mut self.cur_list);
        match b.list.last_mut() {
            Some(last @ Node::Glue(_)) => *last = Node::Penalty(INF_PENALTY),
            _ => b.list.push(Node::Penalty(INF_PENALTY)),
        }
        let par_fill = self.st.eqtb.glue(codes::PAR_FILL_SKIP_CODE);
        b.list.push(Node::Glue(GlueNode::param(par_fill, codes::PAR_FILL_SKIP_CODE)));
        let pg = self.prev_graf;
        let init_cur_lang = pg % 0o200000;
        let init_l_hyf = pg / 0o20000000;
        let init_r_hyf = (pg / 0o200000) % 0o100;
        self.pop_nest();

        b.no_shrink_error_yet = true;
        let q = self.check_shrinkage_par(b, codes::LEFT_SKIP_CODE)?;
        let r = self.check_shrinkage_par(b, codes::RIGHT_SKIP_CODE)?;
        b.background = [q.width + r.width, 0, 0, 0, 0, 0];
        b.background[1 + q.stretch_order as usize] = q.stretch;
        b.background[1 + r.stretch_order as usize] += r.stretch;
        b.background[5] = q.shrink + r.shrink;
        b.do_last_line_fit = false;
        if b.p.last_line_fit > 0 {
            let Some(Node::Glue(lf)) = b.list.last() else { unreachable!("the paragraph ends with \\parfillskip") };
            let q = lf.spec;
            if q.stretch > 0
                && q.stretch_order > NORMAL
                && b.background[2] == 0
                && b.background[3] == 0
                && b.background[4] == 0
            {
                b.do_last_line_fit = true;
                b.fill_width = [0; 3];
                b.fill_width[q.stretch_order as usize - 1] = q.stretch;
            }
        }
        b.minimum_demerits = AWFUL_BAD;
        b.minimal_demerits = [AWFUL_BAD; 4];
        b.par_shape = self.st.eqtb.par_shape.v.clone();
        let hsize = self.st.eqtb.dimen(codes::HSIZE_CODE);
        match &b.par_shape {
            None => {
                let hang_indent = self.st.eqtb.dimen(codes::HANG_INDENT_CODE);
                if hang_indent == 0 {
                    b.last_special_line = 0;
                    b.second_width = hsize;
                    b.second_indent = 0;
                } else {
                    let hang_after = self.int_par(codes::HANG_AFTER_CODE);
                    b.last_special_line = hang_after.wrapping_abs();
                    let narrow = hsize - hang_indent.wrapping_abs();
                    let narrow_indent = hang_indent.max(0);
                    if hang_after < 0 {
                        (b.first_width, b.first_indent, b.second_width, b.second_indent) =
                            (narrow, narrow_indent, hsize, 0);
                    } else {
                        (b.first_width, b.first_indent, b.second_width, b.second_indent) =
                            (hsize, 0, narrow, narrow_indent);
                    }
                }
            }
            Some(s) => {
                let n = (s.0.len() / 2) as i32;
                b.last_special_line = n - 1;
                b.second_width = s.0[2 * n as usize - 1];
                b.second_indent = s.0[2 * n as usize - 2];
            }
        }
        b.easy_line = if b.p.looseness == 0 { b.last_special_line } else { MAX_HALFWORD };

        let (best_bet, best_line) = self.find_optimal_breakpoints(b, init_cur_lang, init_l_hyf, init_r_hyf)?;
        if b.do_last_line_fit {
            let bb = *b.a(best_bet);
            if bb.short == 0 {
                b.do_last_line_fit = false;
            } else if let Some(Node::Glue(lf)) = b.list.last_mut() {
                lf.spec.width += bb.short - bb.glue;
                lf.spec.stretch = 0;
                lf.is_zero_glue = false;
            }
        }
        self.post_line_break(b, best_bet, best_line, d)
    }

    fn find_optimal_breakpoints(
        &mut self,
        b: &mut Breaker,
        init_cur_lang: i32,
        init_l_hyf: i32,
        init_r_hyf: i32,
    ) -> R<(u32, i32)> {
        b.threshold = self.int_par(codes::PRETOLERANCE_CODE);
        if b.threshold >= 0 {
            if b.p.tracing {
                self.begin_diagnostic();
                self.print_nl("@firstpass");
            }
            b.second_pass = false;
            b.final_pass = false;
        } else {
            b.threshold = self.int_par(codes::TOLERANCE_CODE);
            b.second_pass = true;
            b.final_pass = self.st.eqtb.dimen(codes::EMERGENCY_STRETCH_CODE) <= 0;
            if b.p.tracing {
                self.begin_diagnostic();
            }
        }
        let prev_graf = self.prev_graf;
        loop {
            if b.threshold > INF_BAD {
                b.threshold = INF_BAD;
            }
            if b.second_pass {
                self.init_trie()?;
                b.cur_lang = init_cur_lang;
                b.l_hyf = init_l_hyf;
                b.r_hyf = init_r_hyf;
                b.hyph_index = self.hyphenation.hyph_index(b.cur_lang as u8);
            }
            b.act.clear();
            b.free.clear();
            b.act.push(ActiveNode {
                link: ACTIVE,
                hyphenated: true,
                line_number: MAX_HALFWORD,
                break_node: NO_PASSIVE,
                ..Default::default()
            });
            let q = b.get_node(ActiveNode {
                link: ACTIVE,
                fitness: DECENT_FIT,
                line_number: prev_graf + 1,
                break_node: NO_PASSIVE,
                ..Default::default()
            });
            b.am(ACTIVE).link = q;
            b.active_width = b.background;
            b.passive.clear();
            b.printed_node = TEMP_HEAD;
            b.pass_number = 0;
            self.lists.font_in_short_display = NULL_FONT;
            b.cur_p = 0;
            b.auto_breaking = true;
            b.prev_p = 0;
            while b.cur_p < b.list.len() && b.a(ACTIVE).link != ACTIVE {
                self.advance_breakpoint(b)?;
            }
            if b.cur_p >= b.list.len() {
                b.cur_p = NULL;
                self.try_break(b, EJECT_PENALTY, true)?;
                if b.a(ACTIVE).link != ACTIVE {
                    let mut r = b.a(ACTIVE).link;
                    let mut fewest_demerits = AWFUL_BAD;
                    let mut best_bet = r;
                    loop {
                        let n = b.a(r);
                        if !n.delta && n.total_demerits < fewest_demerits {
                            fewest_demerits = n.total_demerits;
                            best_bet = r;
                        }
                        r = n.link;
                        if r == ACTIVE {
                            break;
                        }
                    }
                    let mut best_line = b.a(best_bet).line_number;
                    let looseness = b.p.looseness;
                    if looseness == 0 {
                        return self.finish_passes(b, best_bet, best_line);
                    }
                    let mut r = b.a(ACTIVE).link;
                    let mut actual_looseness = 0;
                    loop {
                        let n = *b.a(r);
                        if !n.delta {
                            let line_diff = n.line_number - best_line;
                            if (line_diff < actual_looseness && looseness <= line_diff)
                                || (line_diff > actual_looseness && looseness >= line_diff)
                            {
                                best_bet = r;
                                actual_looseness = line_diff;
                                fewest_demerits = n.total_demerits;
                            } else if line_diff == actual_looseness && n.total_demerits < fewest_demerits {
                                best_bet = r;
                                fewest_demerits = n.total_demerits;
                            }
                        }
                        r = n.link;
                        if r == ACTIVE {
                            break;
                        }
                    }
                    best_line = b.a(best_bet).line_number;
                    if actual_looseness == looseness || b.final_pass {
                        return self.finish_passes(b, best_bet, best_line);
                    }
                }
            }
            if !b.second_pass {
                if b.p.tracing {
                    self.print_nl("@secondpass");
                }
                b.threshold = self.int_par(codes::TOLERANCE_CODE);
                b.second_pass = true;
                b.final_pass = self.st.eqtb.dimen(codes::EMERGENCY_STRETCH_CODE) <= 0;
            } else {
                if b.p.tracing {
                    self.print_nl("@emergencypass");
                }
                b.background[1] += self.st.eqtb.dimen(codes::EMERGENCY_STRETCH_CODE);
                b.final_pass = true;
            }
        }
    }

    fn finish_passes(&mut self, b: &mut Breaker, best_bet: u32, best_line: i32) -> R<(u32, i32)> {
        if b.p.tracing {
            self.end_diagnostic(true);
            self.normalize_selector();
        }
        Ok((best_bet, best_line))
    }

    fn kern_break(&mut self, b: &mut Breaker, width: i32) -> R<()> {
        let next_is_glue = matches!(b.list.get(b.cur_p + 1), Some(Node::Glue(_)));
        if next_is_glue && b.auto_breaking {
            self.try_break(b, 0, false)?;
        }
        b.active_width[0] += width;
        Ok(())
    }

    fn advance_breakpoint(&mut self, b: &mut Breaker) -> R<()> {
        if b.list[b.cur_p].is_char_node() {
            b.prev_p = b.cur_p;
            let mut cp = b.cur_p;
            while let Node::Char { font, c } = b.list[cp] {
                b.active_width[0] += char_w(self, font, c);
                cp += 1;
            }
            b.cur_p = cp;
        }
        let cp = b.cur_p;
        match &b.list[cp] {
            Node::Box(bx) => b.active_width[0] += bx.width,
            Node::Rule { width, .. } => b.active_width[0] += *width,
            Node::Whatsit(w) => {
                if let Whatsit::Language { lang, lhm, rhm } = **w {
                    b.cur_lang = lang;
                    b.l_hyf = lhm;
                    b.r_hyf = rhm;
                }
                if let Whatsit::Pdf(p) = &**w
                    && let Some((ww, _, _)) = p.size()
                {
                    b.active_width[0] += ww;
                }
            }
            Node::Glue(g) => {
                let spec = g.spec;
                if b.auto_breaking {
                    let legal = match &b.list[b.prev_p] {
                        Node::Kern { subtype, .. } => *subtype != EXPLICIT,
                        p => p.is_char_node() || p.node_type() < MATH_NODE,
                    };
                    if legal {
                        self.try_break(b, 0, false)?;
                    }
                }
                let mut q = spec;
                if q.shrink_order != NORMAL && q.shrink != 0 {
                    q = self.finite_shrink(b, q)?;
                    if let Node::Glue(g) = &mut b.list[cp] {
                        g.spec = q;
                        g.is_zero_glue = false;
                    }
                }
                b.active_width[0] += q.width;
                b.active_width[1 + q.stretch_order as usize] += q.stretch;
                b.active_width[5] += q.shrink;
                if b.second_pass && b.auto_breaking {
                    self.try_to_hyphenate(b)?;
                }
            }
            Node::Kern { width, subtype } => {
                let width = *width;
                if *subtype == EXPLICIT {
                    self.kern_break(b, width)?;
                } else {
                    b.active_width[0] += width;
                }
            }
            Node::Ligature(l) => b.active_width[0] += char_w(self, l.font, l.c),
            Node::Disc(d) => {
                let d = d.clone();
                b.disc_width = 0;
                if d.pre.is_empty() {
                    self.try_break(b, b.p.ex_hyphen_penalty, true)?;
                } else {
                    for s in &d.pre {
                        match disc_part_width(self, s) {
                            Some(w) => b.disc_width += w,
                            None => return Err(self.confusion("disc3")),
                        }
                    }
                    b.active_width[0] += b.disc_width;
                    self.try_break(b, b.p.hyphen_penalty, true)?;
                    b.active_width[0] -= b.disc_width;
                }
                let mut s = cp + 1;
                for _ in 0..d.replace_count {
                    match disc_part_width(self, &b.list[s]) {
                        Some(w) => b.active_width[0] += w,
                        None => return Err(self.confusion("disc4")),
                    }
                    s += 1;
                }
                b.prev_p = cp;
                b.cur_p = s;
                return Ok(());
            }
            Node::Math { width, subtype } => {
                let width = *width;
                if (*subtype as u32) < codes::L_CODE {
                    b.auto_breaking = subtype % 2 == 1;
                }
                self.kern_break(b, width)?;
            }
            Node::Penalty(p) => {
                let p = *p;
                self.try_break(b, p, false)?;
            }
            Node::Mark(_) | Node::Ins(_) | Node::Adjust(_) => {}
            _ => return Err(self.confusion("paragraph")),
        }
        b.prev_p = b.cur_p;
        b.cur_p += 1;
        Ok(())
    }

    fn compute_break_width(&mut self, b: &mut Breaker, break_type: bool) -> R<()> {
        b.break_width = b.background;
        let mut s = b.cur_p;
        if break_type && b.cur_p != NULL {
            let Node::Disc(d) = &b.list[b.cur_p] else {
                unreachable!("a hyphenated break inside the paragraph is a discretionary")
            };
            let d = d.clone();
            let mut v = b.cur_p;
            for _ in 0..d.replace_count {
                v += 1;
                match disc_part_width(self, &b.list[v]) {
                    Some(w) => b.break_width[0] -= w,
                    None => return Err(self.confusion("disc1")),
                }
            }
            for n in &d.post {
                match disc_part_width(self, n) {
                    Some(w) => b.break_width[0] += w,
                    None => return Err(self.confusion("disc2")),
                }
            }
            b.break_width[0] += b.disc_width;
            s = if d.post.is_empty() { v + 1 } else { NULL };
        }
        while s < b.list.len() {
            match &b.list[s] {
                Node::Glue(g) => {
                    let v = g.spec;
                    b.break_width[0] -= v.width;
                    b.break_width[1 + v.stretch_order as usize] -= v.stretch;
                    b.break_width[5] -= v.shrink;
                }
                Node::Penalty(_) => {}
                Node::Math { width, .. } => b.break_width[0] -= *width,
                Node::Kern { width, subtype } if *subtype == EXPLICIT => b.break_width[0] -= *width,
                _ => break,
            }
            s += 1;
        }
        Ok(())
    }

    fn update_printed_node(&mut self, b: &mut Breaker) {
        if b.cur_p == b.printed_node
            && b.cur_p != NULL
            && let Node::Disc(d) = &b.list[b.cur_p]
        {
            b.printed_node += d.replace_count as usize;
        }
    }

    fn try_break(&mut self, b: &mut Breaker, mut pi: i32, break_type: bool) -> R<()> {
        if pi.wrapping_abs() >= INF_PENALTY {
            if pi > 0 {
                self.update_printed_node(b);
                return Ok(());
            }
            pi = EJECT_PENALTY;
        }
        let mut no_break_yet = true;
        let mut prev_r = ACTIVE;
        let mut prev_prev_r = ACTIVE;
        let mut old_l = 0;
        let mut line_width = 0;
        b.cur_active_width = b.active_width;
        loop {
            let r = b.a(prev_r).link;
            if b.a(r).delta {
                let w = b.a(r).w;
                for k in 0..6 {
                    b.cur_active_width[k] += w[k];
                }
                prev_prev_r = prev_r;
                prev_r = r;
                continue;
            }
            let l = b.a(r).line_number;
            if l > old_l {
                if b.minimum_demerits < AWFUL_BAD && (old_l != b.easy_line || r == ACTIVE) {
                    if no_break_yet {
                        no_break_yet = false;
                        self.compute_break_width(b, break_type)?;
                    }
                    if b.a(prev_r).delta {
                        let (caw, bw) = (b.cur_active_width, b.break_width);
                        let p = b.am(prev_r);
                        for k in 0..6 {
                            p.w[k] = p.w[k] - caw[k] + bw[k];
                        }
                    } else if prev_r == ACTIVE {
                        b.active_width = b.break_width;
                    } else {
                        let mut w = [0; 6];
                        for (k, x) in w.iter_mut().enumerate() {
                            *x = b.break_width[k] - b.cur_active_width[k];
                        }
                        let q = b.get_node(ActiveNode { link: r, delta: true, w, ..Default::default() });
                        b.am(prev_r).link = q;
                        prev_prev_r = prev_r;
                        prev_r = q;
                    }
                    let adj = b.p.adj_demerits.wrapping_abs();
                    if adj >= AWFUL_BAD - b.minimum_demerits {
                        b.minimum_demerits = AWFUL_BAD - 1;
                    } else {
                        b.minimum_demerits += adj;
                    }
                    for fit_class in VERY_LOOSE_FIT..=TIGHT_FIT {
                        let fc = fit_class as usize;
                        if b.minimal_demerits[fc] <= b.minimum_demerits {
                            b.pass_number += 1;
                            b.passive.push(Passive {
                                cur_break: b.cur_p,
                                prev_break: b.best_place[fc],
                                serial: b.pass_number,
                            });
                            let passive = (b.passive.len() - 1) as u32;
                            let (short, glue) =
                                if b.do_last_line_fit { (b.best_pl_short[fc], b.best_pl_glue[fc]) } else { (0, 0) };
                            let q = b.get_node(ActiveNode {
                                link: r,
                                delta: false,
                                hyphenated: break_type,
                                fitness: fit_class,
                                line_number: b.best_pl_line[fc] + 1,
                                break_node: passive,
                                total_demerits: b.minimal_demerits[fc],
                                short,
                                glue,
                                w: [0; 6],
                            });
                            b.am(prev_r).link = q;
                            prev_r = q;
                            if b.p.tracing {
                                self.print_new_break_node(b, q, fit_class, break_type);
                            }
                        }
                        b.minimal_demerits[fc] = AWFUL_BAD;
                    }
                    b.minimum_demerits = AWFUL_BAD;
                    if r != ACTIVE {
                        let mut w = [0; 6];
                        for (k, x) in w.iter_mut().enumerate() {
                            *x = b.cur_active_width[k] - b.break_width[k];
                        }
                        let q = b.get_node(ActiveNode { link: r, delta: true, w, ..Default::default() });
                        b.am(prev_r).link = q;
                        prev_prev_r = prev_r;
                        prev_r = q;
                    }
                }
                if r == ACTIVE {
                    self.update_printed_node(b);
                    return Ok(());
                }
                if l > b.easy_line {
                    line_width = b.second_width;
                    old_l = MAX_HALFWORD - 1;
                } else {
                    old_l = l;
                    line_width = b.line_shape(l).0;
                }
            }
            let rn = *b.a(r);
            let caw = b.cur_active_width;
            let mut artificial_demerits = false;
            let mut shortfall = line_width - caw[0];
            let mut g = 0;
            let bad;
            let fit_class;
            'found: {
                if shortfall > 0 {
                    if caw[2] != 0 || caw[3] != 0 || caw[4] != 0 {
                        if b.do_last_line_fit {
                            if b.cur_p == NULL {
                                'not_found: {
                                    if rn.short == 0 || rn.glue <= 0 {
                                        break 'not_found;
                                    }
                                    if caw[2] != b.fill_width[0]
                                        || caw[3] != b.fill_width[1]
                                        || caw[4] != b.fill_width[2]
                                    {
                                        break 'not_found;
                                    }
                                    g = if rn.short > 0 { caw[1] } else { caw[5] };
                                    if g <= 0 {
                                        break 'not_found;
                                    }
                                    self.ar.error = false;
                                    g = fract(&mut self.ar, g, rn.short, rn.glue, MAX_DIMEN);
                                    if b.p.last_line_fit < 1000 {
                                        g = fract(&mut self.ar, g, b.p.last_line_fit, 1000, MAX_DIMEN);
                                    }
                                    if self.ar.error {
                                        g = if rn.short > 0 { MAX_DIMEN } else { -MAX_DIMEN };
                                    }
                                    if g > 0 {
                                        if g > shortfall {
                                            g = shortfall;
                                        }
                                        if g > 7230584 && caw[1] < 1663497 {
                                            bad = INF_BAD;
                                            fit_class = VERY_LOOSE_FIT;
                                            break 'found;
                                        }
                                        bad = badness(g, caw[1]);
                                        fit_class = stretch_fitness(bad);
                                        break 'found;
                                    } else if g < 0 {
                                        if -g > caw[5] {
                                            g = -caw[5];
                                        }
                                        bad = badness(-g, caw[5]);
                                        fit_class = if bad > 12 { TIGHT_FIT } else { DECENT_FIT };
                                        break 'found;
                                    }
                                }
                            }
                            shortfall = 0;
                        }
                        bad = 0;
                        fit_class = DECENT_FIT;
                    } else if shortfall > 7230584 && caw[1] < 1663497 {
                        bad = INF_BAD;
                        fit_class = VERY_LOOSE_FIT;
                    } else {
                        bad = badness(shortfall, caw[1]);
                        fit_class = stretch_fitness(bad);
                    }
                } else {
                    bad = if -shortfall > caw[5] { INF_BAD + 1 } else { badness(-shortfall, caw[5]) };
                    fit_class = if bad > 12 { TIGHT_FIT } else { DECENT_FIT };
                }
                if b.do_last_line_fit {
                    if b.cur_p == NULL {
                        shortfall = 0;
                    }
                    g = if shortfall > 0 {
                        caw[1]
                    } else if shortfall < 0 {
                        caw[5]
                    } else {
                        0
                    };
                }
            }
            let node_r_stays_active;
            let mut deactivate = false;
            if bad > INF_BAD || pi == EJECT_PENALTY {
                if b.final_pass && b.minimum_demerits == AWFUL_BAD && rn.link == ACTIVE && prev_r == ACTIVE {
                    artificial_demerits = true;
                } else if bad > b.threshold {
                    deactivate = true;
                }
                node_r_stays_active = false;
            } else {
                prev_r = r;
                if bad > b.threshold {
                    continue;
                }
                node_r_stays_active = true;
            }
            if !deactivate {
                let mut d = if artificial_demerits {
                    0
                } else {
                    let mut d = b.p.line_penalty.wrapping_add(bad);
                    d = if d.wrapping_abs() >= 10000 { 100000000 } else { d.wrapping_mul(d) };
                    if pi != 0 {
                        if pi > 0 {
                            d = d.wrapping_add(pi.wrapping_mul(pi));
                        } else if pi > EJECT_PENALTY {
                            d = d.wrapping_sub(pi.wrapping_mul(pi));
                        }
                    }
                    if break_type && rn.hyphenated {
                        d = d.wrapping_add(if b.cur_p != NULL {
                            b.p.double_hyphen_demerits
                        } else {
                            b.p.final_hyphen_demerits
                        });
                    }
                    if (fit_class as i32 - rn.fitness as i32).abs() > 1 {
                        d = d.wrapping_add(b.p.adj_demerits);
                    }
                    d
                };
                if b.p.tracing {
                    self.print_feasible_break(b, rn, bad, pi, d, artificial_demerits);
                }
                d = d.wrapping_add(rn.total_demerits);
                let fc = fit_class as usize;
                if d <= b.minimal_demerits[fc] {
                    b.minimal_demerits[fc] = d;
                    b.best_place[fc] = rn.break_node;
                    b.best_pl_line[fc] = l;
                    if b.do_last_line_fit {
                        b.best_pl_short[fc] = shortfall;
                        b.best_pl_glue[fc] = g;
                    }
                    if d < b.minimum_demerits {
                        b.minimum_demerits = d;
                    }
                }
                if node_r_stays_active {
                    continue;
                }
            }
            b.am(prev_r).link = rn.link;
            b.free_node(r);
            if prev_r == ACTIVE {
                let r = b.a(ACTIVE).link;
                if b.a(r).delta {
                    let w = b.a(r).w;
                    for k in 0..6 {
                        b.active_width[k] += w[k];
                    }
                    b.cur_active_width = b.active_width;
                    b.am(ACTIVE).link = b.a(r).link;
                    b.free_node(r);
                }
            } else if b.a(prev_r).delta {
                let r = b.a(prev_r).link;
                if r == ACTIVE {
                    let w = b.a(prev_r).w;
                    for k in 0..6 {
                        b.cur_active_width[k] -= w[k];
                    }
                    b.am(prev_prev_r).link = ACTIVE;
                    b.free_node(prev_r);
                    prev_r = prev_prev_r;
                } else if b.a(r).delta {
                    let ActiveNode { w, link, .. } = *b.a(r);
                    for k in 0..6 {
                        b.cur_active_width[k] += w[k];
                    }
                    let p = b.am(prev_r);
                    for k in 0..6 {
                        p.w[k] += w[k];
                    }
                    p.link = link;
                    b.free_node(r);
                }
            }
        }
    }

    fn print_new_break_node(&mut self, b: &Breaker, q: u32, fit_class: u8, break_type: bool) {
        let n = *b.a(q);
        let passive = b.passive[n.break_node as usize];
        self.print_nl("@@");
        self.print_int(passive.serial);
        self.print_raw(": line ");
        self.print_int(n.line_number - 1);
        self.print_char(b'.' as u32);
        self.print_int(fit_class as i32);
        if break_type {
            self.print_char(b'-' as u32);
        }
        self.print_raw(" t=");
        self.print_int(n.total_demerits);
        if b.do_last_line_fit {
            self.print_raw(" s=");
            self.print_scaled(n.short);
            self.print_raw(if b.cur_p == NULL { " a=" } else { " g=" });
            self.print_scaled(n.glue);
        }
        self.print_raw(" -> @@");
        if passive.prev_break == NO_PASSIVE {
            self.print_char(b'0' as u32);
        } else {
            self.print_int(b.passive[passive.prev_break as usize].serial);
        }
    }

    fn print_feasible_break(&mut self, b: &mut Breaker, r: ActiveNode, bad: i32, pi: i32, d: i32, artificial: bool) {
        if b.printed_node != b.cur_p {
            let from = if b.printed_node == TEMP_HEAD { 0 } else { b.printed_node + 1 };
            self.print_nl("");
            if b.cur_p == NULL {
                let from = from.min(b.list.len());
                self.short_display(&b.list[from..]);
            } else {
                self.print_nl("");
                if from <= b.cur_p {
                    self.short_display(&b.list[from..=b.cur_p]);
                }
            }
            b.printed_node = b.cur_p;
        }
        self.print_nl("@");
        if b.cur_p == NULL {
            self.print_esc("par");
        } else {
            match &b.list[b.cur_p] {
                Node::Glue(_) => {}
                Node::Penalty(_) => self.print_esc("penalty"),
                Node::Disc(_) => self.print_esc("discretionary"),
                Node::Kern { .. } => self.print_esc("kern"),
                _ => self.print_esc("math"),
            }
        }
        self.print_raw(" via @@");
        if r.break_node == NO_PASSIVE {
            self.print_char(b'0' as u32);
        } else {
            self.print_int(b.passive[r.break_node as usize].serial);
        }
        self.print_raw(" b=");
        if bad > INF_BAD {
            self.print_char(b'*' as u32);
        } else {
            self.print_int(bad);
        }
        self.print_raw(" p=");
        self.print_int(pi);
        self.print_raw(" d=");
        if artificial {
            self.print_char(b'*' as u32);
        } else {
            self.print_int(d);
        }
    }

    fn post_line_break(&mut self, b: &mut Breaker, best_bet: u32, best_line: i32, d: bool) -> R<()> {
        let mut lr_ptr = std::mem::take(&mut self.lists.lr_save);
        let mut breaks: Vec<usize> = Vec::new();
        let mut q = b.a(best_bet).break_node;
        while q != NO_PASSIVE {
            let p = b.passive[q as usize];
            breaks.push(p.cur_break);
            q = p.prev_break;
        }
        breaks.reverse();
        let prev_graf = self.prev_graf;
        let mut cur_line = prev_graf + 1;
        let texxet = self.texxet_en();
        let inter_pens = self.st.eqtb.etex_pens[0].v.clone();
        let club_pens = self.st.eqtb.etex_pens[1].v.clone();
        let widow_pens = self.st.eqtb.etex_pens[if d { 3 } else { 2 }].v.clone();
        let inter_line_penalty = self.int_par(codes::INTER_LINE_PENALTY_CODE);
        let club_penalty = self.int_par(codes::CLUB_PENALTY_CODE);
        let widow_penalty = self.int_par(if d { codes::DISPLAY_WIDOW_PENALTY_CODE } else { codes::WIDOW_PENALTY_CODE });
        let broken_penalty = self.int_par(codes::BROKEN_PENALTY_CODE);
        let list = std::mem::take(&mut b.list);
        let total = list.len();
        let mut rest = list.into_iter();
        let mut pos = 0usize;
        let mut carry: Vec<Node> = Vec::new();
        for (k, &brk) in breaks.iter().enumerate() {
            let end = if brk == NULL { total } else { brk };
            let mut line: Vec<Node> = Vec::with_capacity(end - pos + carry.len() + 4);
            let left_skip = self.st.eqtb.glue(codes::LEFT_SKIP_CODE);
            if !is_zero_glue_value(&left_skip) {
                line.push(Node::Glue(GlueNode::param(left_skip, codes::LEFT_SKIP_CODE)));
            }
            if texxet {
                for &e in lr_ptr.iter() {
                    line.push(Node::Math { width: 0, subtype: e - 1 });
                }
                for n in carry.iter().chain(rest.as_slice()[..end - pos].iter()) {
                    if let Node::Math { subtype, .. } = n {
                        adjust_lr_stack(&mut lr_ptr, *subtype);
                    }
                }
            }
            line.append(&mut carry);
            let mut disc_break = false;
            let mut post_disc_break = false;
            let mut glue_break = false;
            while pos < end {
                line.push(rest.next().expect("the remaining paragraph reaches every chosen break"));
                pos += 1;
            }
            if brk != NULL {
                let q = rest.next().expect("the chosen break lies in the paragraph");
                pos += 1;
                match q {
                    Node::Glue(_) => {
                        let right_skip = self.st.eqtb.glue(codes::RIGHT_SKIP_CODE);
                        line.push(Node::Glue(GlueNode::param(right_skip, codes::RIGHT_SKIP_CODE)));
                        glue_break = true;
                    }
                    Node::Disc(dn) => {
                        let dn = Rc::try_unwrap(dn).unwrap_or_else(|rc| (*rc).clone());
                        for _ in 0..dn.replace_count {
                            rest.next();
                            pos += 1;
                        }
                        if !dn.post.is_empty() {
                            carry = dn.post;
                            post_disc_break = true;
                        }
                        line.push(Node::Disc(Rc::new(DiscNode::default())));
                        line.extend(dn.pre);
                        disc_break = true;
                    }
                    Node::Kern { subtype, .. } => line.push(Node::Kern { width: 0, subtype }),
                    Node::Math { subtype, .. } => {
                        line.push(Node::Math { width: 0, subtype });
                        if texxet {
                            adjust_lr_stack(&mut lr_ptr, subtype);
                        }
                    }
                    other => line.push(other),
                }
            }
            if !glue_break {
                let right_skip = self.st.eqtb.glue(codes::RIGHT_SKIP_CODE);
                line.push(Node::Glue(GlueNode::param(right_skip, codes::RIGHT_SKIP_CODE)));
            }
            if texxet && !lr_ptr.is_empty() {
                let right = line.pop().expect("the line ends with \\rightskip");
                for &e in lr_ptr.iter().rev() {
                    line.push(Node::Math { width: 0, subtype: e });
                }
                line.push(right);
            }
            let (cur_width, cur_indent) = b.line_shape(cur_line);
            self.lists.adjust = Some(Vec::new());
            self.lists.pre_adjust = Some(Vec::new());
            let mut just_box = self.hpack(line, cur_width, EXACTLY);
            just_box.shift = cur_indent;
            let ignored = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
            let each_height = self.st.eqtb.dimen(codes::PDF_EACH_LINE_HEIGHT_CODE);
            let each_depth = self.st.eqtb.dimen(codes::PDF_EACH_LINE_DEPTH_CODE);
            let first_height = self.st.eqtb.dimen(codes::PDF_FIRST_LINE_HEIGHT_CODE);
            let last_depth = self.st.eqtb.dimen(codes::PDF_LAST_LINE_DEPTH_CODE);
            if each_height != ignored {
                just_box.height = each_height;
            }
            if each_depth != ignored {
                just_box.depth = each_depth;
            }
            if first_height != ignored && cur_line == prev_graf + 1 {
                just_box.height = first_height;
            }
            if last_depth != ignored && cur_line + 1 == best_line {
                just_box.depth = last_depth;
            }
            just_box.rehash();
            let just_box = Rc::new(just_box);
            if let Some(pre) = self.lists.pre_adjust.take() {
                self.cur_list.extend(pre);
            }
            self.append_to_vlist(just_box.clone());
            if let Some(adj) = self.lists.adjust.take() {
                self.cur_list.extend(adj);
            }
            self.lists.just_box = Some(just_box);
            if cur_line + 1 != best_line {
                let pick = |pens: &Option<ParShape>, r: i32| {
                    pens.as_ref().map(|q| {
                        let r = r.min(q.0[0]);
                        q.0[r as usize]
                    })
                };
                let mut pen = pick(&inter_pens, cur_line).unwrap_or(inter_line_penalty);
                pen += match pick(&club_pens, cur_line - prev_graf) {
                    Some(p) => p,
                    None if cur_line == prev_graf + 1 => club_penalty,
                    None => 0,
                };
                pen += match pick(&widow_pens, best_line - cur_line - 1) {
                    Some(p) => p,
                    None if cur_line + 2 == best_line => widow_penalty,
                    None => 0,
                };
                if disc_break {
                    pen += broken_penalty;
                }
                if pen != 0 {
                    self.cur_list.push(Node::Penalty(pen));
                }
            }
            cur_line += 1;
            if let Some(&next) = breaks.get(k + 1)
                && !post_disc_break
            {
                while pos != next {
                    let Some(q) = rest.as_slice().first() else { break };
                    match q {
                        Node::Kern { subtype, .. } if *subtype != EXPLICIT => break,
                        q if q.is_char_node() || q.node_type() < MATH_NODE => break,
                        Node::Math { subtype, .. } => {
                            if texxet {
                                adjust_lr_stack(&mut lr_ptr, *subtype);
                            }
                        }
                        _ => {}
                    }
                    rest.next();
                    pos += 1;
                }
            }
        }
        if cur_line != best_line || rest.len() != 0 || !carry.is_empty() {
            return Err(self.confusion("line breaking"));
        }
        self.prev_graf = best_line - 1;
        self.lists.lr_save = lr_ptr;
        Ok(())
    }
}

fn stretch_fitness(b: i32) -> u8 {
    if b > 12 { if b > 99 { VERY_LOOSE_FIT } else { LOOSE_FIT } } else { DECENT_FIT }
}

#[cfg(test)]
mod tests {
    use crate::engine::{Engine, Interaction};
    use crate::input::FileSystem;

    fn log_of(source: &str) -> String {
        let mut fs = FileSystem::without_search_paths(std::env::temp_dir());
        let preamble = "\\catcode`\\{=1 \\catcode`\\}=2 \\hsize=100pt ";
        fs.overlay.insert("lbtest.tex".into(), format!("{preamble}{source}\n\\end\n").into_bytes().into());
        let mut e = Engine::new(fs);
        e.interaction = Interaction::Batch;
        e.run("lbtest").ok();
        String::from_utf8_lossy(&e.out.log).into_owned()
    }

    #[test]
    fn font_expansion_and_protrusion_are_reported_as_unimplemented() {
        let log = log_of("\\setbox0\\vbox{\\pdfadjustspacing=2 \\pdfprotrudechars=2 \\vrule\\par}");
        assert!(log.contains("! fastex does not implement font expansion (\\pdfadjustspacing>0) yet."), "{log}");
        assert!(log.contains("! fastex does not implement character protrusion (\\pdfprotrudechars>0) yet."), "{log}");
        let quiet = log_of("\\setbox0\\vbox{\\vrule\\par}");
        assert!(!quiet.contains("does not implement"), "{quiet}");
    }
}
