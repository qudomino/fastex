use crate::codes;
use crate::engine::{Engine, R};
use crate::font::Font;
use crate::linebreak::Breaker;
use crate::metrics::{KERN_FLAG, NON_CHAR, STOP_FLAG};
use crate::node::*;
use crate::trie::MAX_WORD;
use std::rc::Rc;

pub struct Hyph {
    hc: [u8; MAX_WORD + 3],
    hu: [u32; MAX_WORD + 3],
    hyf: [u8; MAX_WORD + 2],
    hn: usize,
    hf: u32,
    span: Span,
    init_list: Vec<u32>,
    init_lig: bool,
    init_lft: bool,
    hold: Vec<Node>,
    hyphen_passed: usize,
    cur_l: u32,
    cur_r: u32,
    cur_q: usize,
    lig_stack: Vec<(u32, Option<u32>)>,
    ligature_present: bool,
    lft_hit: bool,
    rt_hit: bool,
}

impl Default for Hyph {
    fn default() -> Hyph {
        Hyph {
            hc: [0; MAX_WORD + 3],
            hu: [0; MAX_WORD + 3],
            hyf: [0; MAX_WORD + 2],
            hn: 0,
            hf: 0,
            span: Span::NONE,
            init_list: Vec::new(),
            init_lig: false,
            init_lft: false,
            hold: Vec::new(),
            hyphen_passed: 0,
            cur_l: 0,
            cur_r: 0,
            cur_q: 0,
            lig_stack: Vec::new(),
            ligature_present: false,
            lft_hit: false,
            rt_hit: false,
        }
    }
}

fn odd(x: u8) -> bool {
    x % 2 == 1
}

impl Hyph {
    fn set_cur_r(&mut self, j: usize, n: usize, bchar: u32, hchar: u32) -> u32 {
        self.cur_r = if j < n { self.hu[j + 1] } else { bchar };
        if odd(self.hyf[j]) { hchar } else { NON_CHAR }
    }

    fn wrap_lig(&mut self, rt: bool) {
        if !self.ligature_present {
            return;
        }
        let orig: Vec<u32> = self
            .hold
            .drain(self.cur_q..)
            .map(|n| match n {
                Node::Char { c, .. } => c,
                other => {
                    unreachable!("only characters follow the ligature cursor during reconstitution, not {other:?}")
                }
            })
            .collect();
        let mut subtype = 0;
        if self.lft_hit {
            subtype = 2;
            self.lft_hit = false;
        }
        if rt && self.lig_stack.is_empty() {
            subtype += 1;
            self.rt_hit = false;
        }
        self.hold.push(Node::Ligature(Rc::new(LigatureNode {
            font: self.hf,
            c: self.cur_l,
            subtype,
            orig,
            span: self.span,
        })));
        self.ligature_present = false;
    }

    fn pop_lig_stack(&mut self, j: &mut usize, n: usize, bchar: u32, hchar: u32, cur_rh: &mut u32) {
        let (_, ptr) = self.lig_stack.pop().expect("a ligature item is waiting");
        if let Some(c) = ptr {
            self.hold.push(Node::Char { font: self.hf, c, span: self.span });
            *j += 1;
        }
        match self.lig_stack.last() {
            None => *cur_rh = self.set_cur_r(*j, n, bchar, hchar),
            Some(&(c, _)) => self.cur_r = c,
        }
    }

    fn reconstitute(&mut self, font: &Font, mut j: usize, n: usize, mut bchar: u32, mut hchar: u32) -> usize {
        self.hyphen_passed = 0;
        self.hold.clear();
        let hf = self.hf;
        let mut w = 0;
        self.cur_l = self.hu[j];
        self.cur_q = 0;
        if j == 0 {
            self.ligature_present = self.init_lig;
            if self.ligature_present {
                self.lft_hit = self.init_lft;
            }
            for &c in &self.init_list {
                self.hold.push(Node::Char { font: hf, c, span: self.span });
            }
        } else if self.cur_l < NON_CHAR {
            self.hold.push(Node::Char { font: hf, c: self.cur_l, span: self.span });
        }
        self.lig_stack.clear();
        let mut cur_rh = self.set_cur_r(j, n, bchar, hchar);
        'cont: loop {
            'done: {
                let start = if self.cur_l == NON_CHAR {
                    font.bchar_label
                } else {
                    font.in_range(self.cur_l).and_then(|i| font.lig_kern_start(i))
                };
                let Some(mut k) = start else { break 'done };
                let test_char = if cur_rh < NON_CHAR { cur_rh } else { self.cur_r };
                loop {
                    let q = font.lig_kern[k];
                    if q.next as u32 == test_char && q.skip <= STOP_FLAG {
                        if cur_rh < NON_CHAR {
                            self.hyphen_passed = j;
                            hchar = NON_CHAR;
                            cur_rh = NON_CHAR;
                            continue 'cont;
                        }
                        if hchar < NON_CHAR && odd(self.hyf[j]) {
                            self.hyphen_passed = j;
                            hchar = NON_CHAR;
                        }
                        if q.op < KERN_FLAG {
                            if self.cur_l == NON_CHAR {
                                self.lft_hit = true;
                            }
                            if j == n && self.lig_stack.is_empty() {
                                self.rt_hit = true;
                            }
                            let rem = q.remainder as u32;
                            match q.op {
                                1 | 5 => {
                                    self.cur_l = rem;
                                    self.ligature_present = true;
                                }
                                2 | 6 => {
                                    self.cur_r = rem;
                                    match self.lig_stack.last_mut() {
                                        Some(top) => top.0 = rem,
                                        None => {
                                            let ptr = if j == n {
                                                bchar = NON_CHAR;
                                                None
                                            } else {
                                                Some(self.hu[j + 1])
                                            };
                                            self.lig_stack.push((rem, ptr));
                                        }
                                    }
                                }
                                3 => {
                                    self.cur_r = rem;
                                    self.lig_stack.push((rem, None));
                                }
                                7 | 11 => {
                                    self.wrap_lig(false);
                                    self.cur_q = self.hold.len();
                                    self.cur_l = rem;
                                    self.ligature_present = true;
                                }
                                _ => {
                                    self.cur_l = rem;
                                    self.ligature_present = true;
                                    if !self.lig_stack.is_empty() {
                                        self.pop_lig_stack(&mut j, n, bchar, hchar, &mut cur_rh);
                                    } else if j == n {
                                        break 'done;
                                    } else {
                                        self.hold.push(Node::Char { font: hf, c: self.cur_r, span: self.span });
                                        j += 1;
                                        cur_rh = self.set_cur_r(j, n, bchar, hchar);
                                    }
                                }
                            }
                            if q.op > 4 && q.op != 7 {
                                break 'done;
                            }
                            continue 'cont;
                        }
                        w = font.char_kern(&q);
                        break 'done;
                    }
                    if q.skip >= STOP_FLAG {
                        if cur_rh == NON_CHAR {
                            break 'done;
                        }
                        cur_rh = NON_CHAR;
                        continue 'cont;
                    }
                    k += q.skip as usize + 1;
                }
            }
            let rt = self.rt_hit;
            self.wrap_lig(rt);
            if w != 0 {
                self.hold.push(Node::kern(w, NORMAL));
                w = 0;
            }
            if let Some(&(c, _)) = self.lig_stack.last() {
                self.cur_q = self.hold.len();
                self.cur_l = c;
                self.ligature_present = true;
                self.pop_lig_stack(&mut j, n, bchar, hchar, &mut cur_rh);
                continue 'cont;
            }
            return j;
        }
    }
}

impl Engine {
    pub(crate) fn try_to_hyphenate(&mut self, b: &mut Breaker) -> R<()> {
        let mut prev_s = b.cur_p;
        let mut s = prev_s + 1;
        if s >= b.list.len() {
            return Ok(());
        }
        let hf;
        loop {
            let (c, f) = match &b.list[s] {
                Node::Char { font, c, .. } => (*c, *font),
                Node::Ligature(l) if !l.orig.is_empty() => (l.orig[0], l.font),
                Node::Ligature(_) => {
                    prev_s = s;
                    s += 1;
                    continue;
                }
                Node::Kern { subtype, .. } if *subtype == NORMAL => {
                    prev_s = s;
                    s += 1;
                    continue;
                }
                Node::Math { subtype, .. } if *subtype as u32 >= codes::L_CODE => {
                    prev_s = s;
                    s += 1;
                    continue;
                }
                Node::Whatsit(w) => {
                    if let Whatsit::Language { lang, lhm, rhm } = **w {
                        b.cur_lang = lang;
                        b.l_hyf = lhm;
                        b.r_hyf = rhm;
                        b.hyph_index = self.hyphenation.hyph_index(lang as u8);
                    }
                    prev_s = s;
                    s += 1;
                    continue;
                }
                _ => return Ok(()),
            };
            let hc0 = self.set_lc_code(b.hyph_index, c);
            if hc0 != 0 {
                if hc0 as u32 == c || b.p_uc_hyph() > 0 {
                    hf = f;
                    break;
                }
                return Ok(());
            }
            prev_s = s;
            s += 1;
        }
        let hyf_char = self.font_hyphen_char(hf);
        if !(0..=255).contains(&hyf_char) {
            return Ok(());
        }
        let ha = prev_s;
        if b.l_hyf + b.r_hyf > 63 {
            return Ok(());
        }
        let font_bchar = self.fonts[hf as usize].bchar;
        let mut hn = 0usize;
        let mut hb = 0usize;
        let mut hyf_bchar = NON_CHAR;
        'done3: loop {
            match &b.list[s] {
                Node::Char { font, c, .. } => {
                    if *font != hf {
                        break;
                    }
                    let c = *c;
                    hyf_bchar = c;
                    let hc0 = self.set_lc_code(b.hyph_index, c);
                    if hc0 == 0 || hn == 63 {
                        break;
                    }
                    hb = s;
                    hn += 1;
                    b.h.hu[hn] = c;
                    b.h.hc[hn] = hc0;
                    hyf_bchar = NON_CHAR;
                }
                Node::Ligature(l) => {
                    if l.font != hf {
                        break;
                    }
                    let mut j = hn;
                    if let Some(&c) = l.orig.first() {
                        hyf_bchar = c;
                    }
                    for &c in &l.orig {
                        let hc0 = self.set_lc_code(b.hyph_index, c);
                        if hc0 == 0 || j == 63 {
                            break 'done3;
                        }
                        j += 1;
                        b.h.hu[j] = c;
                        b.h.hc[j] = hc0;
                    }
                    hb = s;
                    hn = j;
                    hyf_bchar = if l.subtype % 2 == 1 { font_bchar } else { NON_CHAR };
                }
                Node::Kern { subtype, .. } if *subtype == NORMAL => {
                    hb = s;
                    hyf_bchar = font_bchar;
                }
                _ => break,
            }
            s += 1;
        }
        if (hn as i32) < b.l_hyf + b.r_hyf {
            return Ok(());
        }
        loop {
            match &b.list[s] {
                n if n.is_char_node() => {}
                Node::Ligature(_) => {}
                Node::Kern { subtype, .. } => {
                    if *subtype != NORMAL {
                        break;
                    }
                }
                Node::Whatsit(_)
                | Node::Glue(_)
                | Node::Penalty(_)
                | Node::Ins(_)
                | Node::Adjust(_)
                | Node::Mark(_) => break,
                Node::Math { subtype, .. } => {
                    if *subtype as u32 >= codes::L_CODE {
                        break;
                    }
                    return Ok(());
                }
                _ => return Ok(()),
            }
            s += 1;
        }
        b.h.hn = hn;
        b.h.hf = hf;
        self.hyphenate(b, ha, hb, hyf_char as u32, hyf_bchar)
    }

    fn hyphenate(&mut self, b: &mut Breaker, ha: usize, hb: usize, hyf_char: u32, hyf_bchar: u32) -> R<()> {
        let hn = b.h.hn;
        let (l_hyf, r_hyf) = (b.l_hyf as usize, b.r_hyf as usize);
        self.hyphenation.hyphenate_into(&b.h.hc[1..=hn], b.cur_lang as u8, l_hyf, r_hyf, &mut b.h.hyf);
        if !(l_hyf..=hn - r_hyf).any(|j| odd(b.h.hyf[j])) {
            return Ok(());
        }
        let hf = b.h.hf;
        let bchar = hyf_bchar;
        let h = &mut b.h;
        h.init_list.clear();
        let found2 = |h: &mut Hyph| {
            h.hu[0] = 256;
            h.init_lig = false;
            h.init_list.clear();
            (ha + 1, 0usize)
        };
        let (first, mut j) = match &b.list[ha] {
            Node::Char { font, c, .. } => {
                if *font != hf {
                    found2(h)
                } else {
                    h.init_list.push(*c);
                    h.init_lig = false;
                    h.hu[0] = *c;
                    (ha, 0)
                }
            }
            Node::Ligature(l) => {
                if l.font != hf {
                    found2(h)
                } else {
                    h.init_list.extend_from_slice(&l.orig);
                    h.init_lig = true;
                    h.init_lft = l.subtype > 1;
                    h.hu[0] = l.c;
                    if h.init_list.is_empty() && h.init_lft {
                        h.hu[0] = 256;
                        h.init_lig = false;
                    }
                    (ha, 0)
                }
            }
            _ => match &b.list[ha + 1] {
                Node::Ligature(l) if l.subtype > 1 => found2(h),
                _ => (ha + 1, 1),
            },
        };
        [h.ligature_present, h.lft_hit, h.rt_hit] =
            [self.lists.main_loop_flags[0], self.lists.main_loop_flags[1], self.lists.main_loop_flags[2]];
        let font_bchar = self.fonts[hf as usize].bchar;
        let has_bchar_label = self.fonts[hf as usize].bchar_label.is_some();
        b.h.span = b.list[first..=hb]
            .iter()
            .find_map(|n| match n {
                Node::Char { span, .. } => Some(*span),
                Node::Ligature(l) => Some(l.span),
                _ => None,
            })
            .unwrap_or(Span::NONE);
        let mut out: Vec<Node> = Vec::with_capacity(hb + 1 - first + 4);
        loop {
            let mut l = j;
            let font = &self.fonts[hf as usize];
            j = b.h.reconstitute(font, j, hn, bchar, hyf_char) + 1;
            if b.h.hyphen_passed == 0 {
                out.append(&mut b.h.hold);
                if odd(b.h.hyf[j - 1]) {
                    l = j;
                    b.h.hyphen_passed = j - 1;
                    b.h.hold.clear();
                }
            }
            if b.h.hyphen_passed > 0 {
                loop {
                    let mut major = std::mem::take(&mut b.h.hold);
                    let mut r_count = major.len();
                    let mut i = b.h.hyphen_passed;
                    b.h.hyf[i] = 0;
                    let mut pre: Vec<Node> = Vec::new();
                    let hyf_node = self.new_character(hf, hyf_char, Span::NONE).is_some();
                    let mut c = 0;
                    if hyf_node {
                        i += 1;
                        c = b.h.hu[i];
                        b.h.hu[i] = hyf_char;
                    }
                    let font = &self.fonts[hf as usize];
                    while l <= i {
                        l = b.h.reconstitute(font, l, i, font_bchar, NON_CHAR) + 1;
                        pre.append(&mut b.h.hold);
                    }
                    if hyf_node {
                        b.h.hu[i] = c;
                        l = i;
                    }
                    let mut post: Vec<Node> = Vec::new();
                    let mut c_loc = 0;
                    if has_bchar_label {
                        l -= 1;
                        c = b.h.hu[l];
                        c_loc = l;
                        b.h.hu[l] = 256;
                    }
                    while l < j {
                        loop {
                            l = b.h.reconstitute(font, l, hn, bchar, NON_CHAR) + 1;
                            if c_loc > 0 {
                                b.h.hu[c_loc] = c;
                                c_loc = 0;
                            }
                            post.append(&mut b.h.hold);
                            if l >= j {
                                break;
                            }
                        }
                        while l > j {
                            j = b.h.reconstitute(font, j, hn, bchar, NON_CHAR) + 1;
                            r_count += b.h.hold.len();
                            major.append(&mut b.h.hold);
                        }
                    }
                    if r_count <= 127 {
                        out.push(Node::Disc(Rc::new(DiscNode { pre, post, replace_count: r_count as u16 })));
                    }
                    out.append(&mut major);
                    b.h.hyphen_passed = j - 1;
                    b.h.hold.clear();
                    if !odd(b.h.hyf[j - 1]) {
                        break;
                    }
                }
            }
            if j > hn {
                break;
            }
        }
        self.lists.main_loop_flags[0] = b.h.ligature_present;
        self.lists.main_loop_flags[1] = b.h.lft_hit;
        self.lists.main_loop_flags[2] = b.h.rt_hit;
        b.list.splice(first..=hb, out);
        Ok(())
    }
}
