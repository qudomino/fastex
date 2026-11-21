use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::metrics::{KERN_FLAG, LigKernStep, NON_CHAR, STOP_FLAG, TypesetMetrics};
use crate::node::*;
use std::rc::Rc;

#[derive(Clone, Copy, Debug)]
pub(crate) enum LigItem {
    Char(u32),
    Lig { c: u32, orig: Option<u32> },
}

impl LigItem {
    fn character(self) -> u32 {
        match self {
            LigItem::Char(c) | LigItem::Lig { c, .. } => c,
        }
    }
}

#[derive(Clone, Copy)]
enum Label {
    Wrapup,
    Move,
    Move1,
    Move2,
    Lookahead,
    Lig,
    Lig1,
    Lig2,
    DoLigKern,
    MoveLig,
}

struct MainLoop {
    f: u32,
    span: Span,
    cur_l: u32,
    cur_r: u32,
    cur_q: usize,
    lig_stack: Vec<LigItem>,
    bchar: u32,
    false_bchar: u32,
    main_i: u32,
    main_k: usize,
    main_j: LigKernStep,
    ligature_present: bool,
    lft_hit: bool,
    rt_hit: bool,
    ins_disc: bool,
}

pub enum AfterMainLoop {
    BigSwitch,
    Reswitch,
}

impl Engine {
    fn adjust_space_factor(&mut self) {
        let main_s = self.st.eqtb.sf.get(self.cur_chr);
        if main_s == 1000 {
            self.space_factor = 1000;
        } else if main_s < 1000 {
            if main_s > 0 {
                self.space_factor = main_s;
            }
        } else if self.space_factor < 1000 {
            self.space_factor = 1000;
        } else {
            self.space_factor = main_s;
        }
    }

    pub fn cur_font(&self) -> u32 {
        self.st.eqtb.cur_font.v as u32
    }

    pub fn char_warning(&mut self, f: u32, c: u32) {
        let lost = self.int_par(codes::TRACING_LOST_CHARS_CODE);
        if lost <= 0 {
            return;
        }
        let online = codes::TRACING_ONLINE_CODE as usize;
        let old_setting = self.st.eqtb.int_pars[online].v;
        if self.etex_ex && lost > 1 {
            self.st.eqtb.int_pars[online].v = 1;
        }
        if lost > 2 {
            self.print_err("Missing character: There is no ");
        } else {
            self.begin_diagnostic();
            self.print_nl("Missing character: There is no ");
        }
        self.print(c);
        if lost > 2 {
            self.print_raw(" (");
            self.print_hex(c as i32);
            self.print_raw(")");
        }
        self.print_raw(" in font ");
        let name = self.font_file_name(f);
        self.slow_print(&name);
        if lost < 3 {
            self.print_char(b'!' as u32);
        }
        self.st.eqtb.int_pars[online].v = old_setting;
        if lost > 2 {
            self.help(&[]);
            let _ = self.error();
        } else {
            self.end_diagnostic(false);
        }
    }

    pub fn new_character(&mut self, f: u32, c: u32, span: Span) -> Option<Node> {
        if self.font_char(f, c).is_some() {
            return Some(Node::Char { font: f, c, span });
        }
        self.char_warning(f, c);
        None
    }

    fn char_exists(&self, f: u32, c: u32) -> bool {
        self.font_char(f, c).is_some()
    }

    pub fn norm_min(h: i32) -> i32 {
        h.clamp(1, 63)
    }

    pub fn fix_language(&mut self) {
        let lang = self.int_par(codes::LANGUAGE_CODE);
        let l = if (1..=255).contains(&lang) { lang } else { 0 };
        if l != self.lists.clang {
            let lhm = Self::norm_min(self.int_par(codes::LEFT_HYPHEN_MIN_CODE));
            let rhm = Self::norm_min(self.int_par(codes::RIGHT_HYPHEN_MIN_CODE));
            self.cur_list.push(Node::Whatsit(Rc::new(Whatsit::Language { lang: l, lhm, rhm })));
            self.lists.clang = l;
        }
    }

    pub fn append_normal_space(&mut self) {
        let space_skip = self.st.eqtb.glue(codes::SPACE_SKIP_CODE);
        let g = if is_zero_glue_value(&space_skip) {
            let f = self.cur_font();
            GlueNode::new(self.font_space_glue(f))
        } else {
            GlueNode::param(space_skip, codes::SPACE_SKIP_CODE)
        };
        let mut g = g;
        if self.int_par(codes::PDF_ADJUST_INTERWORD_GLUE_CODE) > 0 {
            let prev = self.char_before_interword_glue();
            self.adjust_interword_glue(prev, &mut g);
        }
        self.cur_list.push(Node::Glue(g));
    }

    fn char_before_interword_glue(&self) -> Option<(u32, u32)> {
        let n = self.cur_list.len();
        match self.cur_list.last()? {
            Node::Char { font, c, .. } => Some((*font, *c)),
            Node::Ligature(l) => Some((l.font, l.c)),
            Node::Kern { subtype: AUTO_KERN, .. } if self.lists.auto_kern_tail && n >= 2 => match &self.cur_list[n - 2]
            {
                Node::Char { font, c, .. } => Some((*font, *c)),
                Node::Ligature(l) => Some((l.font, l.c)),
                _ => None,
            },
            _ => None,
        }
    }

    fn append_auto_kern(&mut self, s: &mut MainLoop, k: Node) {
        let rt = s.rt_hit;
        self.wrapup(s, rt);
        self.lists.auto_kern_tail = true;
        let n = self.cur_list.len();
        let null_disc = matches!(self.cur_list.last(), Some(Node::Disc(d)) if d.replace_count == 0 && d.pre.is_empty() && d.post.is_empty());
        if null_disc && n >= 2 {
            self.cur_list.insert(n - 1, k);
        } else {
            self.cur_list.push(k);
        }
    }

    pub fn app_space(&mut self) {
        let xspace_skip = self.st.eqtb.glue(codes::XSPACE_SKIP_CODE);
        let g = if self.space_factor >= 2000 && !is_zero_glue_value(&xspace_skip) {
            GlueNode::param(xspace_skip, codes::XSPACE_SKIP_CODE)
        } else {
            let space_skip = self.st.eqtb.glue(codes::SPACE_SKIP_CODE);
            let f = self.cur_font();
            let mut spec = if !is_zero_glue_value(&space_skip) { space_skip } else { self.font_space_glue(f) };
            if self.space_factor >= 2000 {
                spec.width += self.font_dimen_param(f, codes::EXTRA_SPACE_CODE);
            }
            spec.stretch = self.ar.xn_over_d(spec.stretch, self.space_factor, 1000);
            spec.shrink = self.ar.xn_over_d(spec.shrink, 1000, self.space_factor);
            GlueNode::new(spec)
        };
        self.cur_list.push(Node::Glue(g));
    }

    fn wrapup(&mut self, s: &mut MainLoop, rt: bool) {
        if s.cur_l >= NON_CHAR {
            return;
        }
        if self.cur_list.len() > s.cur_q
            && let Some(Node::Char { c, .. }) = self.cur_list.last()
            && *c as i32 == self.font_hyphen_char(s.f)
        {
            s.ins_disc = true;
        }
        if s.ligature_present {
            self.pack_lig(s, rt);
        }
        if s.ins_disc {
            s.ins_disc = false;
            if self.mode > 0 {
                self.cur_list.push(Node::Disc(Rc::new(DiscNode::default())));
            }
        }
    }

    fn pack_lig(&mut self, s: &mut MainLoop, rt: bool) {
        let kern = if self.int_par(codes::PDF_PREPEND_KERN_CODE) > 0 {
            self.get_auto_kern(s.f, NON_CHAR, s.cur_l)
        } else {
            None
        };
        let orig: Vec<u32> = self
            .cur_list
            .drain(s.cur_q..)
            .map(|n| match n {
                Node::Char { c, .. } => c,
                other => unreachable!("only characters are consumed into a ligature, not {other:?}"),
            })
            .collect();
        let mut subtype = 0;
        if s.lft_hit {
            subtype = 2;
            s.lft_hit = false;
        }
        if rt && s.lig_stack.is_empty() {
            subtype += 1;
            s.rt_hit = false;
        }
        self.cur_list.extend(kern);
        self.cur_list.push(Node::Ligature(Rc::new(LigatureNode {
            font: s.f,
            c: s.cur_l,
            subtype,
            orig,
            span: s.span,
        })));
        s.ligature_present = false;
    }

    pub fn main_loop(&mut self) -> R<AfterMainLoop> {
        let flags = self.lists.main_loop_flags;
        let mut s = MainLoop {
            f: 0,
            span: self.source_span(),
            cur_l: 0,
            cur_r: NON_CHAR,
            cur_q: 0,
            lig_stack: std::mem::take(&mut self.lig_buf),
            bchar: NON_CHAR,
            false_bchar: NON_CHAR,
            main_i: 0,
            main_k: 0,
            main_j: LigKernStep { skip: 0, next: 0, op: 0, rem: 0 },
            ligature_present: flags[0],
            lft_hit: flags[1],
            rt_hit: flags[2],
            ins_disc: flags[3],
        };
        let r = self.run_main_loop(&mut s);
        self.lig_buf = s.lig_stack;
        self.lists.main_loop_flags = [s.ligature_present, s.lft_hit, s.rt_hit, s.ins_disc];
        r
    }

    fn run_main_loop(&mut self, s: &mut MainLoop) -> R<AfterMainLoop> {
        self.adjust_space_factor();
        let f = self.cur_font();
        let font = self.font_metrics(f);
        let (bchar, false_bchar, bchar_label) = (font.bchar(), font.false_bchar(), font.bchar_label());
        if self.mode > 0 && self.int_par(codes::LANGUAGE_CODE) != self.lists.clang {
            self.fix_language();
        }
        s.f = f;
        s.cur_l = self.cur_chr;
        s.cur_q = self.cur_list.len();
        s.lig_stack.clear();
        s.lig_stack.push(LigItem::Char(self.cur_chr));
        s.bchar = bchar;
        s.false_bchar = false_bchar;
        s.main_i = self.cur_chr;
        self.lists.auto_kern_tail = false;
        if let Some(k) = self.get_auto_kern(f, NON_CHAR, s.cur_l) {
            self.append_auto_kern(s, k);
            return self.run_main_loop_from(s, Label::Move);
        }
        let start = if self.lists.cancel_boundary {
            self.lists.cancel_boundary = false;
            None
        } else {
            bchar_label
        };
        let label = match start {
            None => Label::Move2,
            Some(k) => {
                s.cur_r = s.cur_l;
                s.cur_l = NON_CHAR;
                s.main_k = k;
                Label::Lig1
            }
        };
        self.run_main_loop_from(s, label)
    }

    fn run_main_loop_from(&mut self, s: &mut MainLoop, mut label: Label) -> R<AfterMainLoop> {
        let f = s.f;
        loop {
            label = match label {
                Label::Wrapup => {
                    let rt = s.rt_hit;
                    self.wrapup(s, rt);
                    Label::Move
                }
                Label::Move => {
                    let Some(&top) = s.lig_stack.last() else { return Ok(AfterMainLoop::Reswitch) };
                    s.cur_q = self.cur_list.len();
                    s.cur_l = top.character();
                    Label::Move1
                }
                Label::Move1 => match s.lig_stack.last() {
                    Some(LigItem::Char(_)) => Label::Move2,
                    _ => Label::MoveLig,
                },
                Label::Move2 => {
                    let (bc, ec) = self.font_char_range(f);
                    if self.cur_chr < bc || self.cur_chr > ec || !self.char_exists(f, s.cur_l) {
                        self.char_warning(f, self.cur_chr);
                        return Ok(AfterMainLoop::BigSwitch);
                    }
                    s.main_i = s.cur_l;
                    let Some(LigItem::Char(c)) = s.lig_stack.pop() else {
                        unreachable!("a character is waiting on the ligature stack")
                    };
                    self.cur_list.push(Node::Char { font: f, c, span: s.span });
                    Label::Lookahead
                }
                Label::Lookahead => {
                    self.get_next()?;
                    let mut is_char = matches!(self.cur_cmd, Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN);
                    if !is_char {
                        self.x_token()?;
                        is_char = matches!(self.cur_cmd, Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN);
                        if !is_char && self.cur_cmd == Cmd::CHAR_NUM {
                            self.scan_char_num()?;
                            self.cur_chr = self.cur_val as u32;
                            is_char = true;
                        }
                    }
                    if is_char {
                        self.adjust_space_factor();
                        s.lig_stack.clear();
                        s.lig_stack.push(LigItem::Char(self.cur_chr));
                        s.cur_r = self.cur_chr;
                        if s.cur_r == s.false_bchar {
                            s.cur_r = NON_CHAR;
                        }
                    } else {
                        if self.cur_cmd == Cmd::NO_BOUNDARY {
                            s.bchar = NON_CHAR;
                        }
                        s.cur_r = s.bchar;
                        s.lig_stack.clear();
                    }
                    Label::Lig
                }
                Label::Lig => {
                    if let Some(k) = self.get_auto_kern(f, s.cur_l, s.cur_r) {
                        self.append_auto_kern(s, k);
                        label = Label::Move;
                        continue;
                    }
                    let start = TypesetMetrics::lig_kern_start(self.font_metrics(f), s.main_i);
                    match start {
                        Some(k) if s.cur_r != NON_CHAR => {
                            s.main_k = k;
                            Label::Lig1
                        }
                        _ => Label::Wrapup,
                    }
                }
                Label::Lig1 => {
                    s.main_j = self.font_metrics(f).lig_kern_step(s.main_k);
                    Label::Lig2
                }
                Label::Lig2 => {
                    let j = s.main_j;
                    if j.next as u32 == s.cur_r && j.skip <= STOP_FLAG {
                        Label::DoLigKern
                    } else if j.skip == 0 {
                        s.main_k += 1;
                        Label::Lig1
                    } else if j.skip >= STOP_FLAG {
                        Label::Wrapup
                    } else {
                        s.main_k += j.skip as usize + 1;
                        Label::Lig1
                    }
                }
                Label::DoLigKern => self.do_lig_kern(s),
                Label::MoveLig => {
                    let Some(LigItem::Lig { orig, .. }) = s.lig_stack.pop() else {
                        unreachable!("a pseudo-ligature is waiting on the ligature stack")
                    };
                    if let Some(c) = orig {
                        self.cur_list.push(Node::Char { font: f, c, span: s.span });
                    }
                    s.main_i = s.cur_l;
                    s.ligature_present = true;
                    match s.lig_stack.last() {
                        None if orig.is_some() => Label::Lookahead,
                        None => {
                            s.cur_r = s.bchar;
                            Label::Lig
                        }
                        Some(top) => {
                            s.cur_r = top.character();
                            Label::Lig
                        }
                    }
                }
            };
        }
    }

    fn do_lig_kern(&mut self, s: &mut MainLoop) -> Label {
        let j = s.main_j;
        if j.op >= KERN_FLAG {
            let rt = s.rt_hit;
            self.wrapup(s, rt);
            let k = self.font_metrics(s.f).lig_kern_kern(j);
            self.cur_list.push(Node::kern(k, NORMAL));
            return Label::Move;
        }
        if s.cur_l == NON_CHAR {
            s.lft_hit = true;
        } else if s.lig_stack.is_empty() {
            s.rt_hit = true;
        }
        let rem = j.rem as u32;
        match j.op {
            1 | 5 => {
                s.cur_l = rem;
                s.main_i = rem;
                s.ligature_present = true;
            }
            2 | 6 => {
                s.cur_r = rem;
                match s.lig_stack.last_mut() {
                    None => {
                        s.lig_stack.push(LigItem::Lig { c: rem, orig: None });
                        s.bchar = NON_CHAR;
                    }
                    Some(top @ LigItem::Char(_)) => {
                        let c = top.character();
                        *top = LigItem::Lig { c: rem, orig: Some(c) };
                    }
                    Some(LigItem::Lig { c, .. }) => *c = rem,
                }
            }
            3 => {
                s.cur_r = rem;
                s.lig_stack.push(LigItem::Lig { c: rem, orig: None });
            }
            7 | 11 => {
                self.wrapup(s, false);
                s.cur_q = self.cur_list.len();
                s.cur_l = rem;
                s.main_i = rem;
                s.ligature_present = true;
            }
            _ => {
                s.cur_l = rem;
                s.ligature_present = true;
                return if s.lig_stack.is_empty() { Label::Wrapup } else { Label::Move1 };
            }
        }
        if j.op > 4 && j.op != 7 {
            return Label::Wrapup;
        }
        if s.cur_l < NON_CHAR {
            return Label::Lig;
        }
        s.main_k = self.font_metrics(s.f).bchar_label().expect("the left boundary has a ligature program");
        Label::Lig1
    }
}
