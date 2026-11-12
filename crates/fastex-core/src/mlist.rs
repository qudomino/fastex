use crate::build::INF_PENALTY;
use crate::codes;
use crate::engine::{Engine, R};
use crate::font::{CharInfo, CharTag};
use crate::lists::{ADDITIONAL, EXACTLY};
use crate::math::*;
use crate::metrics::{KERN_FLAG, STOP_FLAG};
use crate::node::*;
use crate::state::Glue;
use std::rc::Rc;

const SS_GLUE: Glue =
    Glue { width: 0, stretch: 0x10000, shrink: 0x10000, stretch_order: 1, shrink_order: 1, ..Glue::ZERO };

const MATH_SPACING: &[u8; 64] = b"02340001\
22*40001\
33**3**3\
44*04004\
00*00000\
02340001\
11*11111\
12341011";

enum Item {
    Node(Node),
    Noad(Noad, Vec<Node>),
    Fraction(FractionNoad, Vec<Node>),
}

impl Item {
    fn from_node(n: Node) -> Item {
        match n {
            Node::Noad(n) => Item::Noad(Rc::unwrap_or_clone(n), Vec::new()),
            Node::Fraction(f) => Item::Fraction(Rc::unwrap_or_clone(f), Vec::new()),
            n => Item::Node(n),
        }
    }

    fn type_code(&self) -> i32 {
        match self {
            Item::Node(n) => n.node_type(),
            Item::Noad(n, _) => n.kind as i32,
            Item::Fraction(..) => FRACTION as i32,
        }
    }

    fn noad(&self) -> Option<&Noad> {
        match self {
            Item::Noad(n, _) => Some(n),
            _ => None,
        }
    }

    fn noad_mut(&mut self) -> &mut Noad {
        match self {
            Item::Noad(n, _) => n,
            _ => unreachable!("the item being translated is a noad"),
        }
    }

    fn hlist_mut(&mut self) -> &mut Vec<Node> {
        match self {
            Item::Noad(_, h) | Item::Fraction(_, h) => h,
            Item::Node(_) => unreachable!("only noads carry a translated hlist"),
        }
    }
}

enum Next {
    CheckDimensions,
    DoneWithNoad,
    DoneWithNode,
}

fn new_kern(w: i32) -> Node {
    Node::kern(w, NORMAL)
}

fn fraction_rule(t: i32) -> Node {
    Node::Rule { width: NULL_FLAG, height: t, depth: 0, span: Span::NONE }
}

fn vlist_box(width: i32, height: i32, depth: i32, list: Vec<Node>) -> BoxNode {
    BoxNode::new(BoxKind::V, width, height, depth, list)
}

impl Engine {
    pub(crate) fn set_cur_size_and_mu(&mut self) {
        let st = self.math.cur_style;
        self.math.cur_size = if st < SCRIPT_STYLE { TEXT_SIZE } else { 16 * ((st - TEXT_STYLE) / 2) as u32 };
        let q = self.math_quad(self.math.cur_size);
        self.math.cur_mu = self.ar.x_over_n(q, 18);
    }

    pub(crate) fn mathsy(&self, k: u32, size: u32) -> i32 {
        self.font_param(self.fam_fnt(2 + size) as usize, k)
    }

    pub(crate) fn math_quad(&self, size: u32) -> i32 {
        self.mathsy(6, size)
    }

    fn math_x_height(&self, size: u32) -> i32 {
        self.mathsy(5, size)
    }

    pub(crate) fn axis_height(&self, size: u32) -> i32 {
        self.mathsy(22, size)
    }

    fn mathex(&self, k: u32) -> i32 {
        self.font_param(self.fam_fnt(3 + self.math.cur_size) as usize, k)
    }

    fn default_rule_thickness(&self) -> i32 {
        self.mathex(8)
    }

    fn char_info_unchecked(&self, f: u32, c: u32) -> CharInfo {
        self.fonts[f as usize].in_range(c).copied().unwrap_or_default()
    }

    fn natural_box(&mut self, list: Vec<Node>) -> BoxNode {
        self.hpack(list, 0, ADDITIONAL)
    }

    fn natural_height_depth(&mut self, list: &[Node]) -> (i32, i32) {
        let z = self.natural_box(list.to_vec());
        (z.height, z.depth)
    }

    fn char_box(&self, f: u32, c: u32) -> BoxNode {
        let q = self.char_info_unchecked(f, c);
        BoxNode::new(
            BoxKind::H,
            q.width + q.italic,
            q.height,
            q.depth,
            vec![Node::Char { font: f, c, span: Span::NONE }],
        )
    }

    fn height_plus_depth(&self, f: u32, c: u32) -> i32 {
        let q = self.char_info_unchecked(f, c);
        q.height + q.depth
    }

    pub(crate) fn var_delimiter(&mut self, d: &Delimiter, s: u32, v: i32) -> BoxNode {
        let mut f = 0u32;
        let mut c = 0u32;
        let mut w = 0;
        let mut q = CharInfo::default();
        let mut large_attempt = false;
        let (mut z, mut x) = (d.small_fam as u32, d.small_char as u32);
        'found: loop {
            if z != 0 || x != 0 {
                let mut zz = z + s + 16;
                loop {
                    zz -= 16;
                    let g = self.fam_fnt(zz);
                    if g != 0 {
                        let mut y = x;
                        let (bc, ec) = self.font_char_range(g);
                        if y >= bc && y <= ec {
                            loop {
                                q = self.char_info_unchecked(g, y);
                                if !q.exists {
                                    break;
                                }
                                if q.tag == CharTag::Ext {
                                    f = g;
                                    c = y;
                                    break 'found;
                                }
                                let u = q.height + q.depth;
                                if u > w {
                                    f = g;
                                    c = y;
                                    w = u;
                                    if u >= v {
                                        break 'found;
                                    }
                                }
                                if q.tag != CharTag::List {
                                    break;
                                }
                                y = q.remainder as u32;
                            }
                        }
                    }
                    if zz < 16 {
                        break;
                    }
                }
            }
            if large_attempt {
                break;
            }
            large_attempt = true;
            z = d.large_fam as u32;
            x = d.large_char as u32;
        }
        let mut b = if f != 0 {
            if q.tag == CharTag::Ext { self.extensible_box(f, &q, v) } else { self.char_box(f, c) }
        } else {
            let mut b = BoxNode::null_box();
            b.width = self.st.eqtb.dimen(codes::NULL_DELIMITER_SPACE_CODE);
            b
        };
        b.shift = half(b.height - b.depth) - self.axis_height(s);
        b.rehash();
        b
    }

    fn extensible_box(&self, f: u32, q: &CharInfo, v: i32) -> BoxNode {
        let r = self.fonts[f as usize].exten[q.remainder as usize];
        let rep = r.rep as u32;
        let u = self.height_plus_depth(f, rep);
        let ri = self.char_info_unchecked(f, rep);
        let width = ri.width + ri.italic;
        let mut w = 0;
        for piece in [r.bot, r.mid, r.top] {
            if piece != 0 {
                w += self.height_plus_depth(f, piece as u32);
            }
        }
        let mut n = 0;
        if u > 0 {
            while w < v {
                w += u;
                n += 1;
                if r.mid != 0 {
                    w += u;
                }
            }
        }
        let mut stack: Vec<BoxNode> = Vec::new();
        if r.bot != 0 {
            stack.push(self.char_box(f, r.bot as u32));
        }
        for _ in 0..n {
            stack.push(self.char_box(f, rep));
        }
        if r.mid != 0 {
            stack.push(self.char_box(f, r.mid as u32));
            for _ in 0..n {
                stack.push(self.char_box(f, rep));
            }
        }
        if r.top != 0 {
            stack.push(self.char_box(f, r.top as u32));
        }
        let height = stack.last().map_or(0, |p| p.height);
        let list: Vec<Node> = stack.into_iter().rev().map(|p| Node::Box(Rc::new(p))).collect();
        vlist_box(width, height, w - height, list)
    }

    fn rebox(&mut self, b: BoxNode, w: i32) -> BoxNode {
        if b.width != w && !b.list.is_empty() {
            let b = if b.kind == BoxKind::V { self.natural_box(vec![Node::Box(Rc::new(b))]) } else { b };
            let bw = b.width;
            let mut list = b.take_list();
            if let [Node::Char { font, c, .. }] = list[..] {
                let v = self.char_width(font, c);
                if v != bw {
                    list.push(new_kern(bw - v));
                }
            }
            list.insert(0, Node::Glue(GlueNode::new(SS_GLUE)));
            list.push(Node::Glue(GlueNode::new(SS_GLUE)));
            self.hpack(list, w, EXACTLY)
        } else {
            let mut b = b;
            b.width = w;
            b.rehash();
            b
        }
    }

    fn mu_split(&mut self, m: i32) -> (i32, i32) {
        let mut n = self.ar.x_over_n(m, 0o200000);
        let mut f = self.ar.remainder;
        if f < 0 {
            n -= 1;
            f += 0o200000;
        }
        (n, f)
    }

    fn mu_mult(&mut self, n: i32, f: i32, x: i32) -> i32 {
        let y = self.ar.xn_over_d(x, f, 0o200000);
        self.ar.nx_plus_y(n, x, y)
    }

    pub(crate) fn math_glue(&mut self, g: &Glue, m: i32) -> Glue {
        let (n, f) = self.mu_split(m);
        let width = self.mu_mult(n, f, g.width);
        let stretch = if g.stretch_order == NORMAL { self.mu_mult(n, f, g.stretch) } else { g.stretch };
        let shrink = if g.shrink_order == NORMAL { self.mu_mult(n, f, g.shrink) } else { g.shrink };
        Glue { width, stretch, shrink, stretch_order: g.stretch_order, shrink_order: g.shrink_order, ..Glue::ZERO }
    }

    fn math_kern(&mut self, width: &mut i32, subtype: &mut u8, m: i32) {
        if *subtype == MU_GLUE {
            let (n, f) = self.mu_split(m);
            *width = self.mu_mult(n, f, *width);
            *subtype = EXPLICIT;
        }
    }

    fn clean_box(&mut self, p: &MathField, s: u8) -> R<BoxNode> {
        let q: Vec<Node> = match p {
            MathField::Char { .. } | MathField::TextChar { .. } => {
                let mut n = Noad::new();
                n.nucleus = p.clone();
                self.clean_box_mlist(vec![Node::Noad(Rc::new(n))], s)?
            }
            MathField::SubBox(b) => vec![Node::Box(b.clone())],
            MathField::SubMlist(l) => self.clean_box_mlist(l.clone(), s)?,
            MathField::Empty => vec![Node::Box(Rc::new(BoxNode::null_box()))],
        };
        let mut x = match &q[..] {
            [Node::Box(b)] if b.shift == 0 => Rc::unwrap_or_clone(b.clone()),
            _ => self.natural_box(q),
        };
        if let [Node::Char { .. }, Node::Kern { .. }] = x.list[..] {
            let mut l = std::mem::take(&mut x.list);
            l.truncate(1);
            x.set_list(l);
        }
        Ok(x)
    }

    fn clean_box_mlist(&mut self, l: Vec<Node>, s: u8) -> R<Vec<Node>> {
        let save_style = self.math.cur_style;
        let h = self.mlist_to_hlist(l, s, false)?;
        self.math.cur_style = save_style;
        self.set_cur_size_and_mu();
        Ok(h)
    }

    fn fetch(&mut self, a: &mut MathField) -> R<()> {
        let (fam, c) = a.fam_and_char().expect("fetch unpacks a math character field");
        self.math.cur_c = c;
        self.math.cur_f = self.fam_fnt(fam as u32 + self.math.cur_size);
        let f = self.math.cur_f;
        if f == 0 {
            self.print_err("");
            self.print_size(self.math.cur_size);
            self.print_char(b' ' as u32);
            self.print_int(fam as i32);
            self.print_raw(" is undefined (character ");
            self.print(c as u32);
            self.print_char(b')' as u32);
            self.help(&[
                "Somewhere in the math formula just ended, you used the",
                "stated character from an undefined font family. For example,",
                "plain TeX doesn't allow \\it or \\sl in subscripts. Proceed,",
                "and I'll try to forget that I needed that character.",
            ]);
            self.error()?;
            self.math.cur_i = CharInfo::default();
            *a = MathField::Empty;
        } else {
            self.math.cur_i = self.fonts[f as usize].in_range(c as u32).copied().unwrap_or_default();
            if !self.math.cur_i.exists {
                self.char_warning(f, c as u32);
                *a = MathField::Empty;
                self.math.cur_i = CharInfo::default();
            }
        }
        Ok(())
    }

    fn lig_kern_program_start(&self, f: u32, i: &CharInfo) -> usize {
        self.fonts[f as usize].lig_kern_start(i).expect("a character with a lig tag has a lig/kern program")
    }

    pub fn mlist_to_hlist(&mut self, mlist: Vec<Node>, style: u8, penalties: bool) -> R<Vec<Node>> {
        let mut items: Vec<Item> = mlist.into_iter().map(Item::from_node).collect();
        self.math.cur_style = style;
        let mut r: Option<usize> = None;
        let mut r_type = OP;
        let mut max_h = 0;
        let mut max_d = 0;
        self.set_cur_size_and_mu();
        let mut q = 0;
        while q < items.len() {
            let next = self.first_pass(&mut items, q, r, r_type, &mut max_h, &mut max_d)?;
            if let Next::CheckDimensions = next {
                let (h, d) = self.natural_height_depth(items[q].hlist_mut());
                max_h = max_h.max(h);
                max_d = max_d.max(d);
            }
            if let Next::CheckDimensions | Next::DoneWithNoad = next {
                r = Some(q);
                r_type = items[q].type_code() as u8;
                if r_type == RIGHT {
                    r_type = LEFT;
                    self.math.cur_style = style;
                    self.set_cur_size_and_mu();
                }
            }
            q += 1;
        }
        if r_type == BIN {
            items[r.expect("a Bin noad was seen")].noad_mut().kind = ORD;
        }
        self.second_pass(items, style, penalties, max_h, max_d)
    }

    fn first_pass(
        &mut self,
        items: &mut Vec<Item>,
        q: usize,
        r: Option<usize>,
        r_type: u8,
        max_h: &mut i32,
        max_d: &mut i32,
    ) -> R<Next> {
        let mut delta = 0;
        match &mut items[q] {
            Item::Node(node) => {
                match node {
                    Node::Style(s) => {
                        self.math.cur_style = *s;
                        self.set_cur_size_and_mu();
                    }
                    Node::Choice(_) => self.choose_mlist(items, q),
                    Node::Ins(_)
                    | Node::Mark(_)
                    | Node::Adjust(_)
                    | Node::Whatsit(_)
                    | Node::Penalty(_)
                    | Node::Disc(_) => {}
                    Node::Rule { height, depth, .. } => {
                        *max_h = (*max_h).max(*height);
                        *max_d = (*max_d).max(*depth);
                    }
                    Node::Glue(g) => {
                        if g.subtype == MU_GLUE {
                            let mu = self.math.cur_mu;
                            let spec = g.spec;
                            let ng = self.math_glue(&spec, mu);
                            if let Item::Node(Node::Glue(g)) = &mut items[q] {
                                g.spec = ng;
                                g.subtype = NORMAL;
                                g.is_zero_glue = false;
                            }
                        } else if self.math.cur_size != TEXT_SIZE
                            && g.subtype == COND_MATH_GLUE
                            && let Some(Item::Node(Node::Glue(_) | Node::Kern { .. })) = items.get(q + 1)
                        {
                            items.remove(q + 1);
                        }
                    }
                    Node::Kern { width, subtype } => {
                        let (mut w, mut s) = (*width, *subtype);
                        let mu = self.math.cur_mu;
                        self.math_kern(&mut w, &mut s, mu);
                        if let Item::Node(Node::Kern { width, subtype }) = &mut items[q] {
                            *width = w;
                            *subtype = s;
                        }
                    }
                    _ => return Err(self.confusion("mlist1")),
                }
                return Ok(Next::DoneWithNode);
            }
            Item::Fraction(f, hlist) => {
                *hlist = self.make_fraction(f)?;
                return Ok(Next::CheckDimensions);
            }
            Item::Noad(n, _) => {
                if n.kind == BIN && matches!(r_type, BIN | OP | REL | OPEN | PUNCT | LEFT) {
                    n.kind = ORD;
                }
                match n.kind {
                    REL | CLOSE | PUNCT | RIGHT => {
                        let is_right = n.kind == RIGHT;
                        if r_type == BIN {
                            items[r.expect("a Bin noad was seen")].noad_mut().kind = ORD;
                        }
                        if is_right {
                            return Ok(Next::DoneWithNoad);
                        }
                    }
                    LEFT => return Ok(Next::DoneWithNoad),
                    OP => {
                        let (d, limits) = {
                            let Item::Noad(n, hlist) = &mut items[q] else { unreachable!() };
                            let d = self.make_op(n, hlist)?;
                            (d, n.subtype == LIMITS)
                        };
                        delta = d;
                        if limits {
                            return Ok(Next::CheckDimensions);
                        }
                    }
                    ORD => self.make_ord(items, q)?,
                    OPEN | INNER | BIN => {}
                    RADICAL => self.make_radical(n)?,
                    OVER => self.make_over(n)?,
                    UNDER => self.make_under(n)?,
                    ACCENT => self.make_math_accent(n)?,
                    VCENTER => self.make_vcenter(n)?,
                    _ => return Err(self.confusion("mlist1")),
                }
            }
        }
        let Item::Noad(n, hlist) = &mut items[q] else { unreachable!("only noads reach the nucleus translation") };
        let p: Vec<Node> = match &n.nucleus {
            MathField::Char { .. } | MathField::TextChar { .. } => {
                let text = matches!(n.nucleus, MathField::TextChar { .. });
                let span = n.nucleus.span();
                let mut nucleus = std::mem::take(&mut n.nucleus);
                self.fetch(&mut nucleus)?;
                n.nucleus = nucleus;
                if self.math.cur_i.exists {
                    delta = self.math.cur_i.italic;
                    let (f, c) = (self.math.cur_f, self.math.cur_c as u32);
                    let mut p: Vec<Node> = self.new_character(f, c, span).into_iter().collect();
                    if text && self.font_param(f as usize, codes::SPACE_CODE) != 0 {
                        delta = 0;
                    }
                    if n.subscr.is_empty() && delta != 0 {
                        p.push(new_kern(delta));
                        delta = 0;
                    }
                    p
                } else {
                    Vec::new()
                }
            }
            MathField::Empty => Vec::new(),
            MathField::SubBox(b) => vec![Node::Box(b.clone())],
            MathField::SubMlist(l) => {
                let l = l.clone();
                let save_style = self.math.cur_style;
                let h = self.mlist_to_hlist(l, save_style, false)?;
                self.math.cur_style = save_style;
                self.set_cur_size_and_mu();
                vec![Node::Box(Rc::new(self.natural_box(h)))]
            }
        };
        *hlist = p;
        if !n.subscr.is_empty() || !n.supscr.is_empty() {
            self.make_scripts(n, hlist, delta)?;
        }
        Ok(Next::CheckDimensions)
    }

    fn choose_mlist(&mut self, items: &mut Vec<Item>, q: usize) {
        let Item::Node(Node::Choice(c)) =
            std::mem::replace(&mut items[q], Item::Node(Node::Style(self.math.cur_style)))
        else {
            unreachable!("choose_mlist is called on a choice node")
        };
        let mut c = Rc::unwrap_or_clone(c);
        let p = std::mem::take(c.list_mut((self.math.cur_style / 2) as i32));
        items.splice(q + 1..q + 1, p.into_iter().map(Item::from_node));
    }

    fn make_over(&mut self, q: &mut Noad) -> R<()> {
        let x = self.clean_box(&q.nucleus, cramped_style(self.math.cur_style))?;
        let t = self.default_rule_thickness();
        let b = self.overbar(x, 3 * t, t)?;
        q.nucleus = MathField::SubBox(Rc::new(b));
        Ok(())
    }

    fn overbar(&mut self, b: BoxNode, k: i32, t: i32) -> R<BoxNode> {
        let list = vec![new_kern(t), fraction_rule(t), new_kern(k), Node::Box(Rc::new(b))];
        self.vpack(list, 0, ADDITIONAL)
    }

    fn make_under(&mut self, q: &mut Noad) -> R<()> {
        let x = self.clean_box(&q.nucleus, self.math.cur_style)?;
        let t = self.default_rule_thickness();
        let xh = x.height;
        let mut y = self.vpack(vec![Node::Box(Rc::new(x)), new_kern(3 * t), fraction_rule(t)], 0, ADDITIONAL)?;
        let delta = y.height + y.depth + t;
        y.height = xh;
        y.depth = delta - y.height;
        y.rehash();
        q.nucleus = MathField::SubBox(Rc::new(y));
        Ok(())
    }

    fn make_vcenter(&mut self, q: &mut Noad) -> R<()> {
        let MathField::SubBox(v) = &mut q.nucleus else { return Err(self.confusion("vcenter")) };
        if v.kind != BoxKind::V {
            return Err(self.confusion("vcenter"));
        }
        let delta = v.height + v.depth;
        let h = self.axis_height(self.math.cur_size) + half(delta);
        let v = Rc::make_mut(v);
        v.height = h;
        v.depth = delta - h;
        v.rehash();
        Ok(())
    }

    fn make_radical(&mut self, q: &mut Noad) -> R<()> {
        let x = self.clean_box(&q.nucleus, cramped_style(self.math.cur_style))?;
        let t = self.default_rule_thickness();
        let mut clr = if self.math.cur_style < TEXT_STYLE {
            t + self.math_x_height(self.math.cur_size).abs() / 4
        } else {
            t + t.abs() / 4
        };
        let mut y = self.var_delimiter(&q.delimiter, self.math.cur_size, x.height + x.depth + clr + t);
        let delta = y.depth - (x.height + x.depth + clr);
        if delta > 0 {
            clr += half(delta);
        }
        y.shift = -(x.height + clr);
        y.rehash();
        let yh = y.height;
        let bar = self.overbar(x, clr, yh)?;
        let b = self.natural_box(vec![Node::Box(Rc::new(y)), Node::Box(Rc::new(bar))]);
        q.nucleus = MathField::SubBox(Rc::new(b));
        Ok(())
    }

    fn make_math_accent(&mut self, q: &mut Noad) -> R<()> {
        let mut accent = std::mem::take(&mut q.accent);
        self.fetch(&mut accent)?;
        q.accent = accent;
        if !self.math.cur_i.exists {
            return Ok(());
        }
        let mut i = self.math.cur_i;
        let mut c = self.math.cur_c as u32;
        let f = self.math.cur_f;
        let mut s = 0;
        if q.nucleus.is_math_char() {
            let mut nucleus = std::mem::take(&mut q.nucleus);
            self.fetch(&mut nucleus)?;
            q.nucleus = nucleus;
            if self.math.cur_i.tag == CharTag::Lig {
                let cf = self.math.cur_f;
                let skew = self.skew_char(cf as usize);
                let mut a = self.lig_kern_program_start(cf, &self.math.cur_i.clone());
                loop {
                    let step = self.fonts[cf as usize].lig_kern[a];
                    if step.next as i32 == skew {
                        if step.op >= KERN_FLAG && step.skip <= STOP_FLAG {
                            s = self.fonts[cf as usize].char_kern(&step);
                        }
                        break;
                    }
                    if step.skip >= STOP_FLAG {
                        break;
                    }
                    a += step.skip as usize + 1;
                }
            }
        }
        let mut x = self.clean_box(&q.nucleus, cramped_style(self.math.cur_style))?;
        let w = x.width;
        let mut h = x.height;
        loop {
            if i.tag != CharTag::List {
                break;
            }
            let y = i.remainder as u32;
            i = self.char_info_unchecked(f, y);
            if !i.exists || i.width > w {
                break;
            }
            c = y;
        }
        let xh = self.font_param(f as usize, codes::X_HEIGHT_CODE);
        let mut delta = if h < xh { h } else { xh };
        if (!q.supscr.is_empty() || !q.subscr.is_empty()) && q.nucleus.is_math_char() {
            let mut inner = Noad::new();
            inner.nucleus = std::mem::take(&mut q.nucleus);
            inner.supscr = std::mem::take(&mut q.supscr);
            inner.subscr = std::mem::take(&mut q.subscr);
            q.nucleus = MathField::SubMlist(vec![Node::Noad(Rc::new(inner))]);
            x = self.clean_box(&q.nucleus, self.math.cur_style)?;
            delta = delta + x.height - h;
            h = x.height;
        }
        let mut y = self.char_box(f, c);
        y.shift = s + half(w - y.width);
        y.width = 0;
        y.rehash();
        let xw = x.width;
        let mut y = self.vpack(vec![Node::Box(Rc::new(y)), new_kern(-delta), Node::Box(Rc::new(x))], 0, ADDITIONAL)?;
        y.width = xw;
        if y.height < h {
            let mut l = std::mem::take(&mut y.list);
            l.insert(0, new_kern(h - y.height));
            y.set_list(l);
            y.height = h;
        }
        y.rehash();
        q.nucleus = MathField::SubBox(Rc::new(y));
        Ok(())
    }

    fn make_fraction(&mut self, q: &mut FractionNoad) -> R<Vec<Node>> {
        if q.thickness == DEFAULT_CODE {
            q.thickness = self.default_rule_thickness();
        }
        let style = self.math.cur_style;
        let mut x = self.clean_box(&q.numerator, num_style(style))?;
        let mut z = self.clean_box(&q.denominator, denom_style(style))?;
        if x.width < z.width {
            x = self.rebox(x, z.width);
        } else {
            z = self.rebox(z, x.width);
        }
        let size = self.math.cur_size;
        let (mut shift_up, mut shift_down);
        if style < TEXT_STYLE {
            shift_up = self.mathsy(8, size);
            shift_down = self.mathsy(11, size);
        } else {
            shift_down = self.mathsy(12, size);
            shift_up = if q.thickness != 0 { self.mathsy(9, size) } else { self.mathsy(10, size) };
        }
        let t = q.thickness;
        let axis = self.axis_height(size);
        let mut delta = 0;
        if t == 0 {
            let clr =
                if style < TEXT_STYLE { 7 * self.default_rule_thickness() } else { 3 * self.default_rule_thickness() };
            let d = half(clr - ((shift_up - x.depth) - (z.height - shift_down)));
            if d > 0 {
                shift_up += d;
                shift_down += d;
            }
        } else {
            let clr = if style < TEXT_STYLE { 3 * t } else { t };
            delta = half(t);
            let delta1 = clr - ((shift_up - x.depth) - (axis + delta));
            let delta2 = clr - ((axis - delta) - (z.height - shift_down));
            if delta1 > 0 {
                shift_up += delta1;
            }
            if delta2 > 0 {
                shift_down += delta2;
            }
        }
        let (xh, xd, xw, zh, zd) = (x.height, x.depth, x.width, z.height, z.depth);
        let list = if t == 0 {
            vec![Node::Box(Rc::new(x)), new_kern((shift_up - xd) - (zh - shift_down)), Node::Box(Rc::new(z))]
        } else {
            vec![
                Node::Box(Rc::new(x)),
                new_kern((shift_up - xd) - (axis + delta)),
                fraction_rule(t),
                new_kern((axis - delta) - (zh - shift_down)),
                Node::Box(Rc::new(z)),
            ]
        };
        let v = vlist_box(xw, shift_up + xh, zd + shift_down, list);
        let delta = if style < TEXT_STYLE { self.mathsy(20, size) } else { self.mathsy(21, size) };
        let left = self.var_delimiter(&q.left, size, delta);
        let right = self.var_delimiter(&q.right, size, delta);
        let b = self.natural_box(vec![Node::Box(Rc::new(left)), Node::Box(Rc::new(v)), Node::Box(Rc::new(right))]);
        Ok(vec![Node::Box(Rc::new(b))])
    }

    fn make_op(&mut self, q: &mut Noad, hlist: &mut Vec<Node>) -> R<i32> {
        let style = self.math.cur_style;
        if q.subtype == NORMAL && style < TEXT_STYLE {
            q.subtype = LIMITS;
        }
        let delta;
        if q.nucleus.is_math_char() {
            let mut nucleus = std::mem::take(&mut q.nucleus);
            self.fetch(&mut nucleus)?;
            q.nucleus = nucleus;
            if style < TEXT_STYLE && self.math.cur_i.tag == CharTag::List {
                let c = self.math.cur_i.remainder;
                let i = self.char_info_unchecked(self.math.cur_f, c as u32);
                if i.exists {
                    self.math.cur_c = c;
                    self.math.cur_i = i;
                    q.nucleus.set_char(c);
                }
            }
            delta = self.math.cur_i.italic;
            let mut x = self.clean_box(&q.nucleus, style)?;
            if !q.subscr.is_empty() && q.subtype != LIMITS {
                x.width -= delta;
            }
            x.shift = half(x.height - x.depth) - self.axis_height(self.math.cur_size);
            x.rehash();
            q.nucleus = MathField::SubBox(Rc::new(x));
        } else {
            delta = 0;
        }
        if q.subtype == LIMITS {
            let style = self.math.cur_style;
            let x = self.clean_box(&q.supscr, sup_style(style))?;
            let y = self.clean_box(&q.nucleus, style)?;
            let z = self.clean_box(&q.subscr, sub_style(style))?;
            let vw = y.width.max(x.width).max(z.width);
            let mut x = self.rebox(x, vw);
            let y = self.rebox(y, vw);
            let mut z = self.rebox(z, vw);
            x.shift = half(delta);
            z.shift = -x.shift;
            x.rehash();
            z.rehash();
            let mut height = y.height;
            let mut depth = y.depth;
            let mut list: Vec<Node> = Vec::new();
            let bos = |e: &Engine, k: u32| e.mathex(k);
            if q.supscr.is_empty() {
                list.push(Node::Box(Rc::new(y)));
            } else {
                let mut shift_up = bos(self, 11) - x.depth;
                if shift_up < bos(self, 9) {
                    shift_up = bos(self, 9);
                }
                height += bos(self, 13) + x.height + x.depth + shift_up;
                list.push(new_kern(bos(self, 13)));
                list.push(Node::Box(Rc::new(x)));
                list.push(new_kern(shift_up));
                list.push(Node::Box(Rc::new(y)));
            }
            if !q.subscr.is_empty() {
                let mut shift_down = bos(self, 12) - z.height;
                if shift_down < bos(self, 10) {
                    shift_down = bos(self, 10);
                }
                depth += bos(self, 13) + z.height + z.depth + shift_down;
                list.push(new_kern(shift_down));
                list.push(Node::Box(Rc::new(z)));
                list.push(new_kern(bos(self, 13)));
            }
            *hlist = vec![Node::Box(Rc::new(vlist_box(vw, height, depth, list)))];
        }
        Ok(delta)
    }

    fn make_ord(&mut self, items: &mut Vec<Item>, q: usize) -> R<()> {
        loop {
            let Some(n) = items[q].noad() else { return Ok(()) };
            if !n.subscr.is_empty() || !n.supscr.is_empty() {
                return Ok(());
            }
            let MathField::Char { fam, span, .. } = n.nucleus else { return Ok(()) };
            let next_char = match items.get(q + 1).and_then(Item::noad) {
                Some(p) if p.kind >= ORD && p.kind <= PUNCT => match p.nucleus {
                    MathField::Char { fam: pf, c, .. } if pf == fam => c,
                    _ => return Ok(()),
                },
                _ => return Ok(()),
            };
            let qn = items[q].noad_mut();
            let MathField::Char { c, .. } = qn.nucleus else { unreachable!() };
            qn.nucleus = MathField::TextChar { fam, c, span };
            let mut nucleus = std::mem::take(&mut qn.nucleus);
            self.fetch(&mut nucleus)?;
            items[q].noad_mut().nucleus = nucleus;
            if self.math.cur_i.tag != CharTag::Lig {
                return Ok(());
            }
            let cf = self.math.cur_f;
            let mut a = self.lig_kern_program_start(cf, &self.math.cur_i.clone());
            self.math.cur_c = next_char;
            loop {
                let step = self.fonts[cf as usize].lig_kern[a];
                if step.next == self.math.cur_c && step.skip <= STOP_FLAG {
                    if step.op >= KERN_FLAG {
                        let k = self.fonts[cf as usize].char_kern(&step);
                        items.insert(q + 1, Item::Node(new_kern(k)));
                        return Ok(());
                    }
                    match step.op {
                        1 | 5 => items[q].noad_mut().nucleus.set_char(step.remainder),
                        2 | 6 => items[q + 1].noad_mut().nucleus.set_char(step.remainder),
                        3 | 7 | 11 => {
                            let mut r = Noad::new();
                            r.nucleus = if step.op < 11 {
                                MathField::Char { fam, c: step.remainder, span }
                            } else {
                                MathField::TextChar { fam, c: step.remainder, span }
                            };
                            items.insert(q + 1, Item::Noad(r, Vec::new()));
                        }
                        _ => {
                            let Item::Noad(p, _) = items.remove(q + 1) else { unreachable!() };
                            let qn = items[q].noad_mut();
                            qn.nucleus.set_char(step.remainder);
                            qn.subscr = p.subscr;
                            qn.supscr = p.supscr;
                        }
                    }
                    if step.op > 3 {
                        return Ok(());
                    }
                    let qn = items[q].noad_mut();
                    if let MathField::TextChar { fam, c, span } = qn.nucleus {
                        qn.nucleus = MathField::Char { fam, c, span };
                    }
                    break;
                }
                if step.skip >= STOP_FLAG {
                    return Ok(());
                }
                a += step.skip as usize + 1;
            }
        }
    }

    fn make_scripts(&mut self, q: &mut Noad, hlist: &mut Vec<Node>, delta: i32) -> R<()> {
        let style = self.math.cur_style;
        let size = self.math.cur_size;
        let (mut shift_up, mut shift_down);
        if let Some(Node::Char { .. }) = hlist.first() {
            shift_up = 0;
            shift_down = 0;
        } else {
            let (h, d) = self.natural_height_depth(hlist);
            let t = if style < SCRIPT_STYLE { SCRIPT_SIZE } else { SCRIPT_SCRIPT_SIZE };
            shift_up = h - self.mathsy(18, t);
            shift_down = d + self.mathsy(19, t);
        }
        let script_space = self.st.eqtb.dimen(codes::SCRIPT_SPACE_CODE);
        let x = if q.supscr.is_empty() {
            let mut x = self.clean_box(&q.subscr, sub_style(style))?;
            x.width += script_space;
            let sub1 = self.mathsy(16, size);
            if shift_down < sub1 {
                shift_down = sub1;
            }
            let clr = x.height - (self.math_x_height(size).wrapping_mul(4)).abs() / 5;
            if shift_down < clr {
                shift_down = clr;
            }
            x.shift = shift_down;
            x.rehash();
            x
        } else {
            let mut x = self.clean_box(&q.supscr, sup_style(style))?;
            x.width += script_space;
            let mut clr = if style % 2 == 1 {
                self.mathsy(15, size)
            } else if style < TEXT_STYLE {
                self.mathsy(13, size)
            } else {
                self.mathsy(14, size)
            };
            if shift_up < clr {
                shift_up = clr;
            }
            clr = x.depth + self.math_x_height(size).abs() / 4;
            if shift_up < clr {
                shift_up = clr;
            }
            if q.subscr.is_empty() {
                x.shift = -shift_up;
                x.rehash();
                x
            } else {
                let mut y = self.clean_box(&q.subscr, sub_style(style))?;
                y.width += script_space;
                y.rehash();
                let sub2 = self.mathsy(17, size);
                if shift_down < sub2 {
                    shift_down = sub2;
                }
                let mut clr = 4 * self.default_rule_thickness() - ((shift_up - x.depth) - (y.height - shift_down));
                if clr > 0 {
                    shift_down += clr;
                    clr = (self.math_x_height(size).wrapping_mul(4)).abs() / 5 - (shift_up - x.depth);
                    if clr > 0 {
                        shift_up += clr;
                        shift_down -= clr;
                    }
                }
                x.shift = delta;
                x.rehash();
                let k = (shift_up - x.depth) - (y.height - shift_down);
                let mut b =
                    self.vpack(vec![Node::Box(Rc::new(x)), new_kern(k), Node::Box(Rc::new(y))], 0, ADDITIONAL)?;
                b.shift = shift_down;
                b.rehash();
                b
            }
        };
        hlist.push(Node::Box(Rc::new(x)));
        Ok(())
    }

    fn make_left_right(&mut self, q: &Noad, style: u8, max_d: i32, max_h: i32) -> (u8, BoxNode) {
        self.math.cur_style = style;
        self.set_cur_size_and_mu();
        let size = self.math.cur_size;
        let mut delta2 = max_d + self.axis_height(size);
        let mut delta1 = max_h + max_d - delta2;
        if delta2 > delta1 {
            delta1 = delta2;
        }
        let mut delta = (delta1 / 500).wrapping_mul(self.int_par(codes::DELIMITER_FACTOR_CODE));
        delta2 = delta1 + delta1 - self.st.eqtb.dimen(codes::DELIMITER_SHORTFALL_CODE);
        if delta < delta2 {
            delta = delta2;
        }
        let b = self.var_delimiter(&q.delimiter, size, delta);
        (q.kind - (LEFT - OPEN), b)
    }

    fn second_pass(&mut self, items: Vec<Item>, style: u8, penalties: bool, max_h: i32, max_d: i32) -> R<Vec<Node>> {
        let mut out: Vec<Node> = Vec::new();
        let mut r_type: u8 = 0;
        self.math.cur_style = style;
        self.set_cur_size_and_mu();
        let types: Vec<i32> = items.iter().map(Item::type_code).collect();
        for (q, item) in items.into_iter().enumerate() {
            let mut t = ORD;
            let mut pen = INF_PENALTY;
            let (kind, hlist) = match item {
                Item::Node(Node::Style(s)) => {
                    self.math.cur_style = s;
                    self.set_cur_size_and_mu();
                    continue;
                }
                Item::Node(
                    n @ (Node::Whatsit(_)
                    | Node::Penalty(_)
                    | Node::Rule { .. }
                    | Node::Disc(_)
                    | Node::Adjust(_)
                    | Node::Ins(_)
                    | Node::Mark(_)
                    | Node::Glue(_)
                    | Node::Kern { .. }),
                ) => {
                    out.push(n);
                    continue;
                }
                Item::Node(_) => return Err(self.confusion("mlist3")),
                Item::Fraction(_, h) => (FRACTION, h),
                Item::Noad(n, h) => {
                    let mut h = h;
                    match n.kind {
                        OP | OPEN | CLOSE | PUNCT | INNER => t = n.kind,
                        BIN => {
                            t = BIN;
                            pen = self.int_par(codes::BIN_OP_PENALTY_CODE);
                        }
                        REL => {
                            t = REL;
                            pen = self.int_par(codes::REL_PENALTY_CODE);
                        }
                        ORD | VCENTER | OVER | UNDER | RADICAL | ACCENT => {}
                        LEFT | RIGHT => {
                            let (lt, b) = self.make_left_right(&n, style, max_d, max_h);
                            t = lt;
                            h = vec![Node::Box(Rc::new(b))];
                        }
                        _ => return Err(self.confusion("mlist3")),
                    }
                    (n.kind, h)
                }
            };
            if r_type > 0 {
                let x = match MATH_SPACING[(r_type - ORD) as usize * 8 + (t - ORD) as usize] {
                    b'0' => 0,
                    b'1' => {
                        if self.math.cur_style < SCRIPT_STYLE {
                            codes::THIN_MU_SKIP_CODE
                        } else {
                            0
                        }
                    }
                    b'2' => codes::THIN_MU_SKIP_CODE,
                    b'3' => {
                        if self.math.cur_style < SCRIPT_STYLE {
                            codes::MED_MU_SKIP_CODE
                        } else {
                            0
                        }
                    }
                    b'4' => {
                        if self.math.cur_style < SCRIPT_STYLE {
                            codes::THICK_MU_SKIP_CODE
                        } else {
                            0
                        }
                    }
                    _ => return Err(self.confusion("mlist4")),
                };
                if x != 0 {
                    let g = self.st.eqtb.glue(x);
                    let mu = self.math.cur_mu;
                    let y = self.math_glue(&g, mu);
                    out.push(Node::Glue(GlueNode::skip_param(y, x)));
                }
            }
            out.extend(hlist);
            if penalties
                && let Some(&next) = types.get(q + 1)
                && pen < INF_PENALTY
                && next != PENALTY_NODE
                && next != REL as i32
            {
                out.push(Node::Penalty(pen));
            }
            if kind == RIGHT {
                t = OPEN;
            }
            r_type = t;
        }
        Ok(out)
    }
}
