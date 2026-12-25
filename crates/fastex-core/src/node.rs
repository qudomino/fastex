use crate::hash::{Domain, H128, Stream};
pub use crate::spans::Span;
use crate::state::Glue;
use crate::token::TokList;
use std::rc::Rc;

pub type BoxRef = Option<Rc<BoxNode>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BoxKind {
    H,
    V,
}

pub const NULL_FLAG: i32 = -0x4000_0000;

pub const NORMAL: u8 = 0;
pub const STRETCHING: u8 = 1;
pub const SHRINKING: u8 = 2;

pub const EXPLICIT: u8 = 1;
pub const ACC_KERN: u8 = 2;
pub const AUTO_KERN: u8 = 3;

pub const COND_MATH_GLUE: u8 = 98;
pub const MU_GLUE: u8 = 99;
pub const A_LEADERS: u8 = 100;
pub const C_LEADERS: u8 = 101;
pub const X_LEADERS: u8 = 102;

pub const BEFORE: u8 = 0;
pub const AFTER: u8 = 1;

pub const HLIST_NODE: i32 = 0;
pub const VLIST_NODE: i32 = 1;
pub const RULE_NODE: i32 = 2;
pub const INS_NODE: i32 = 3;
pub const MARK_NODE: i32 = 4;
pub const ADJUST_NODE: i32 = 5;
pub const LIGATURE_NODE: i32 = 6;
pub const DISC_NODE: i32 = 7;
pub const WHATSIT_NODE: i32 = 8;
pub const MATH_NODE: i32 = 9;
pub const GLUE_NODE: i32 = 10;
pub const KERN_NODE: i32 = 11;
pub const PENALTY_NODE: i32 = 12;
pub const UNSET_NODE: i32 = 13;
pub const MARGIN_KERN_NODE: i32 = 40;

#[derive(Clone, Debug)]
pub enum Node {
    Char { font: u32, c: u32, span: Span },
    Box(Rc<BoxNode>),
    Rule { width: i32, height: i32, depth: i32, span: Span },
    Ins(Rc<InsNode>),
    Mark(Rc<MarkNode>),
    Adjust(Rc<AdjustNode>),
    Ligature(Rc<LigatureNode>),
    Disc(Rc<DiscNode>),
    Whatsit(Rc<Whatsit>),
    Math { width: i32, subtype: u8 },
    Glue(GlueNode),
    Kern { width: i32, subtype: u8 },
    MarginKern { width: i32, side: u8, font: u32, c: u32 },
    Penalty(i32),
    Unset(Rc<UnsetNode>),
    Style(u8),
    Choice(Rc<crate::math::ChoiceNode>),
    Noad(Rc<crate::math::Noad>),
    Fraction(Rc<crate::math::FractionNoad>),
}

#[derive(Clone, Debug)]
pub struct GlueNode {
    pub spec: Glue,
    pub subtype: u8,
    pub leader: Option<Rc<Node>>,
    pub is_zero_glue: bool,
}

impl GlueNode {
    pub fn new(spec: Glue) -> GlueNode {
        GlueNode { spec, subtype: NORMAL, leader: None, is_zero_glue: false }
    }

    pub fn param(spec: Glue, code: u32) -> GlueNode {
        GlueNode { spec, subtype: code as u8 + 1, leader: None, is_zero_glue: spec.is_zero_glue() }
    }

    pub fn skip_param(spec: Glue, code: u32) -> GlueNode {
        GlueNode { spec, subtype: code as u8 + 1, leader: None, is_zero_glue: false }
    }
}

/// Where the first character or rule in `list` comes from.
pub fn first_span(list: &[Node]) -> Option<Span> {
    let span = |node: &Node| match node {
        Node::Char { span, .. } | Node::Rule { span, .. } => Some(*span),
        Node::Ligature(ligature) => Some(ligature.span),
        Node::Box(inner) => first_span(&inner.list),
        _ => None,
    };
    list.iter().find_map(span)
}

/// Whether lists that hash the same also come from the same places in the source, as
/// `same_place` compares spans, and so typeset to the same display items, apart from those
/// of the forms they refer to.
pub fn from_same_places(a: &[Node], b: &[Node], same_place: &impl Fn(Span, Span) -> bool) -> bool {
    let lists = |a: &[Node], b: &[Node]| from_same_places(a, b, same_place);
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| match (a, b) {
            (Node::Char { span: a, .. }, Node::Char { span: b, .. })
            | (Node::Rule { span: a, .. }, Node::Rule { span: b, .. }) => same_place(*a, *b),
            (Node::Ligature(a), Node::Ligature(b)) => Rc::ptr_eq(a, b) || same_place(a.span, b.span),
            (Node::Box(a), Node::Box(b)) => Rc::ptr_eq(a, b) || lists(&a.list, &b.list),
            (Node::Ins(a), Node::Ins(b)) => Rc::ptr_eq(a, b) || lists(&a.list, &b.list),
            (Node::Adjust(a), Node::Adjust(b)) => Rc::ptr_eq(a, b) || lists(&a.list, &b.list),
            (Node::Unset(a), Node::Unset(b)) => Rc::ptr_eq(a, b) || lists(&a.list, &b.list),
            (Node::Disc(a), Node::Disc(b)) => Rc::ptr_eq(a, b) || lists(&a.pre, &b.pre) && lists(&a.post, &b.post),
            (Node::Glue(a), Node::Glue(b)) => {
                a.is_zero_glue == b.is_zero_glue
                    && match (&a.leader, &b.leader) {
                        (None, None) => true,
                        (Some(a), Some(b)) => lists(std::slice::from_ref(&**a), std::slice::from_ref(&**b)),
                        _ => false,
                    }
            }
            (Node::Math { .. }, Node::Math { .. })
            | (Node::Kern { .. }, Node::Kern { .. })
            | (Node::MarginKern { .. }, Node::MarginKern { .. })
            | (Node::Penalty(_), Node::Penalty(_))
            | (Node::Mark(_), Node::Mark(_)) => true,
            (Node::Whatsit(a), Node::Whatsit(b)) => {
                Rc::ptr_eq(a, b)
                    || match (&**a, &**b) {
                        (Whatsit::Write { span: a, .. }, Whatsit::Write { span: b, .. }) => same_place(*a, *b),
                        _ => true,
                    }
            }
            _ => false,
        })
}

pub fn is_zero_glue_value(g: &Glue) -> bool {
    g.width == 0 && g.stretch == 0 && g.shrink == 0
}

#[derive(Clone, Debug)]
pub struct BoxNode {
    pub kind: BoxKind,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub shift: i32,
    pub glue_set: f64,
    pub glue_sign: u8,
    pub glue_order: u8,
    pub lr_mode: u8,
    pub list: Vec<Node>,
    list_hash: H128,
    pub hash: H128,
}

pub const DLIST: u8 = 2;

impl BoxNode {
    pub fn new(kind: BoxKind, width: i32, height: i32, depth: i32, list: Vec<Node>) -> BoxNode {
        let list_hash = list_hash(&list);
        let mut b = BoxNode {
            kind,
            width,
            height,
            depth,
            shift: 0,
            glue_set: 0.0,
            glue_sign: NORMAL,
            glue_order: NORMAL,
            lr_mode: 0,
            list,
            list_hash,
            hash: H128::default(),
        };
        b.rehash();
        b
    }

    pub fn null_box() -> BoxNode {
        BoxNode::new(BoxKind::H, 0, 0, 0, Vec::new())
    }

    pub fn rehash(&mut self) {
        if cfg!(feature = "no-journal") {
            return;
        }
        let mut s = Stream::new(Domain::Box);
        s.push(self.kind as u64);
        for x in [self.width, self.height, self.depth, self.shift] {
            s.push(x as u32 as u64);
        }
        s.push(self.glue_set.to_bits());
        s.push(((self.lr_mode as u64) << 16) | ((self.glue_sign as u64) << 8) | self.glue_order as u64);
        s.push(self.list_hash.0);
        s.push(self.list_hash.1);
        self.hash = s.finish();
    }

    pub fn set_list(&mut self, list: Vec<Node>) {
        self.list_hash = list_hash(&list);
        self.list = list;
        self.rehash();
    }

    pub fn take_list(self) -> Vec<Node> {
        self.list
    }

    pub fn node_type(&self) -> i32 {
        match self.kind {
            BoxKind::H => HLIST_NODE,
            BoxKind::V => VLIST_NODE,
        }
    }
}

#[derive(Clone, Debug)]
pub struct InsNode {
    pub number: u16,
    pub height: i32,
    pub depth: i32,
    pub split_top: Glue,
    pub float_cost: i32,
    pub list: Vec<Node>,
}

#[derive(Clone)]
pub struct MarkNode {
    pub class: i32,
    pub toks: TokList,
}

#[derive(Clone, Debug)]
pub struct AdjustNode {
    pub pre: bool,
    pub list: Vec<Node>,
}

#[derive(Clone, Debug)]
pub struct LigatureNode {
    pub font: u32,
    pub c: u32,
    pub subtype: u8,
    pub orig: Vec<u32>,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct DiscNode {
    pub pre: Vec<Node>,
    pub post: Vec<Node>,
    pub replace_count: u16,
}

#[derive(Clone)]
pub enum Whatsit {
    Open {
        stream: i32,
        name: Rc<str>,
    },
    /// `span` is where the `\write` was given, which is not part of its hash.
    Write {
        stream: i32,
        toks: TokList,
        span: crate::spans::Span,
    },
    Close {
        stream: i32,
    },
    Special {
        toks: TokList,
    },
    LateSpecial {
        toks: TokList,
    },
    Language {
        lang: i32,
        lhm: i32,
        rhm: i32,
    },
    Pdf(crate::pdfwhatsit::PdfNode),
}

impl std::fmt::Debug for MarkNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mark(class {}, {} tokens)", self.class, self.toks.toks.len())
    }
}

impl std::fmt::Debug for Whatsit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Whatsit::Open { stream, name } => write!(f, "Open({stream}, {name})"),
            Whatsit::Write { stream, toks, .. } => write!(f, "Write({stream}, {} tokens)", toks.toks.len()),
            Whatsit::Close { stream } => write!(f, "Close({stream})"),
            Whatsit::Special { toks } => write!(f, "Special({} tokens)", toks.toks.len()),
            Whatsit::LateSpecial { toks } => write!(f, "LateSpecial({} tokens)", toks.toks.len()),
            Whatsit::Language { lang, lhm, rhm } => write!(f, "Language({lang}, {lhm}, {rhm})"),
            Whatsit::Pdf(p) => write!(f, "{p:?}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct UnsetNode {
    pub kind: BoxKind,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub span_count: u16,
    pub glue_stretch: i32,
    pub glue_shrink: i32,
    pub glue_order: u8,
    pub glue_sign: u8,
    pub list: Vec<Node>,
}

impl Node {
    pub fn node_type(&self) -> i32 {
        match self {
            Node::Char { .. } => -1,
            Node::Box(b) => b.node_type(),
            Node::Rule { .. } => RULE_NODE,
            Node::Ins(_) => INS_NODE,
            Node::Mark(_) => MARK_NODE,
            Node::Adjust(_) => ADJUST_NODE,
            Node::Ligature(_) => LIGATURE_NODE,
            Node::Disc(_) => DISC_NODE,
            Node::Whatsit(_) => WHATSIT_NODE,
            Node::Math { .. } => MATH_NODE,
            Node::Glue(_) => GLUE_NODE,
            Node::Kern { .. } => KERN_NODE,
            Node::MarginKern { .. } => MARGIN_KERN_NODE,
            Node::Penalty(_) => PENALTY_NODE,
            Node::Unset(_) => UNSET_NODE,
            Node::Style(_) => crate::codes::STYLE_NODE as i32,
            Node::Choice(_) => crate::codes::CHOICE_NODE as i32,
            Node::Noad(n) => n.kind as i32,
            Node::Fraction(_) => crate::codes::FRACTION_NOAD as i32,
        }
    }

    pub fn is_char_node(&self) -> bool {
        matches!(self, Node::Char { .. })
    }

    pub fn kern(width: i32, subtype: u8) -> Node {
        Node::Kern { width, subtype }
    }
}

pub fn list_hash(list: &[Node]) -> H128 {
    if cfg!(feature = "no-journal") {
        return H128::default();
    }
    let mut s = Stream::new(Domain::Node);
    for n in list {
        node_hash(n, &mut s);
    }
    s.finish()
}

fn push_glue(s: &mut Stream, g: &Glue) {
    s.push(g.hash64());
}

fn push_toks(s: &mut Stream, t: &TokList) {
    s.push(t.hash.0);
    s.push(t.hash.1);
}

pub(crate) fn push_list(s: &mut Stream, list: &[Node]) {
    let h = list_hash(list);
    s.push(h.0);
    s.push(h.1);
}

fn node_hash(n: &Node, s: &mut Stream) {
    s.push(n.node_type() as u32 as u64);
    match n {
        Node::Char { font, c, .. } => s.push(((*font as u64) << 32) | *c as u64),
        Node::Box(b) => {
            s.push(b.hash.0);
            s.push(b.hash.1);
        }
        Node::Rule { width, height, depth, .. } => {
            for x in [width, height, depth] {
                s.push(*x as u32 as u64);
            }
        }
        Node::Ins(i) => {
            s.push(((i.number as u64) << 32) | i.float_cost as u32 as u64);
            s.push(((i.height as u32 as u64) << 32) | i.depth as u32 as u64);
            push_glue(s, &i.split_top);
            push_list(s, &i.list);
        }
        Node::Mark(m) => {
            s.push(m.class as u32 as u64);
            push_toks(s, &m.toks);
        }
        Node::Adjust(a) => {
            s.push(a.pre as u64);
            push_list(s, &a.list);
        }
        Node::Ligature(l) => {
            s.push(((l.font as u64) << 40) | ((l.subtype as u64) << 32) | l.c as u64);
            for &c in &l.orig {
                s.push(c as u64);
            }
        }
        Node::Disc(d) => {
            s.push(d.replace_count as u64);
            push_list(s, &d.pre);
            push_list(s, &d.post);
        }
        Node::Whatsit(w) => match &**w {
            Whatsit::Open { stream, name } => {
                s.push(*stream as u32 as u64);
                for b in name.bytes() {
                    s.push(b as u64);
                }
            }
            Whatsit::Write { stream, toks, .. } => {
                s.push(1 << 32 | *stream as u32 as u64);
                push_toks(s, toks);
            }
            Whatsit::Close { stream } => s.push(2 << 32 | *stream as u32 as u64),
            Whatsit::Special { toks } => {
                s.push(3 << 32);
                push_toks(s, toks);
            }
            Whatsit::LateSpecial { toks } => {
                s.push(4 << 32);
                push_toks(s, toks);
            }
            Whatsit::Language { lang, lhm, rhm } => {
                s.push(5 << 32 | *lang as u32 as u64);
                s.push(((*lhm as u32 as u64) << 32) | *rhm as u32 as u64);
            }
            Whatsit::Pdf(p) => p.hash_into(s),
        },
        Node::Math { width, subtype } => s.push(((*subtype as u64) << 32) | *width as u32 as u64),
        Node::Glue(g) => {
            push_glue(s, &g.spec);
            s.push(((g.subtype as u64) << 1) | g.is_zero_glue as u64);
            if let Some(l) = &g.leader {
                node_hash(l, s);
            }
        }
        Node::Kern { width, subtype } => s.push(((*subtype as u64) << 32) | *width as u32 as u64),
        Node::MarginKern { width, side, font, c } => {
            s.push(((*side as u64) << 32) | *width as u32 as u64);
            s.push(((*font as u64) << 32) | *c as u64);
        }
        Node::Penalty(p) => s.push(*p as u32 as u64),
        Node::Unset(u) => {
            s.push(u.kind as u64);
            for x in [u.width, u.height, u.depth, u.glue_stretch, u.glue_shrink] {
                s.push(x as u32 as u64);
            }
            s.push(((u.span_count as u64) << 16) | ((u.glue_order as u64) << 8) | u.glue_sign as u64);
            push_list(s, &u.list);
        }
        Node::Style(st) => s.push(*st as u64),
        Node::Choice(c) => c.hash_into(s),
        Node::Noad(n) => n.hash_into(s),
        Node::Fraction(f) => f.hash_into(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_with_equal_content_hash_equal() {
        let inner = || Node::Box(Rc::new(BoxNode::new(BoxKind::H, 5, 2, 1, vec![Node::Penalty(3)])));
        let a = BoxNode::new(BoxKind::V, 10, 20, 0, vec![inner(), Node::kern(4, EXPLICIT)]);
        let b = BoxNode::new(BoxKind::V, 10, 20, 0, vec![inner(), Node::kern(4, EXPLICIT)]);
        assert_eq!(a.hash, b.hash);
        let c = BoxNode::new(BoxKind::V, 10, 20, 0, vec![inner(), Node::kern(4, NORMAL)]);
        assert_ne!(a.hash, c.hash);
    }

    #[test]
    fn shifting_a_box_changes_its_hash_without_rehashing_the_list() {
        let mut a = BoxNode::new(BoxKind::H, 1, 1, 1, vec![Node::Penalty(0)]);
        let before = a.hash;
        a.shift = 7;
        a.rehash();
        assert_ne!(before, a.hash);
        a.shift = 0;
        a.rehash();
        assert_eq!(before, a.hash);
    }
}

mod saved {
    use super::*;
    use crate::fmtfile::{Load, LoadError, Loaded, Reader, Save, Writer};

    impl Save for Span {
        fn save(&self, w: &mut Writer) {
            self.0.save(w);
        }
    }

    impl Load for Span {
        fn load(r: &mut Reader) -> Loaded<Span> {
            Ok(Span(r.load()?))
        }
    }

    impl Save for BoxKind {
        fn save(&self, w: &mut Writer) {
            (*self == BoxKind::V).save(w);
        }
    }

    impl Load for BoxKind {
        fn load(r: &mut Reader) -> Loaded<BoxKind> {
            Ok(if r.load::<bool>()? { BoxKind::V } else { BoxKind::H })
        }
    }

    crate::saved_fields!(BoxNode {
        kind,
        width,
        height,
        depth,
        shift,
        glue_set,
        glue_sign,
        glue_order,
        lr_mode,
        list,
        list_hash,
        hash
    });

    impl Save for Rc<BoxNode> {
        fn save(&self, w: &mut Writer) {
            w.shared(self, |w| (**self).save(w));
        }
    }

    impl Load for Rc<BoxNode> {
        fn load(r: &mut Reader) -> Loaded<Rc<BoxNode>> {
            r.shared(|r| Ok(Rc::new(r.load::<BoxNode>()?)))
        }
    }

    crate::saved_fields!(LigatureNode { font, c, subtype, orig, span });

    impl Save for Rc<LigatureNode> {
        fn save(&self, w: &mut Writer) {
            w.shared(self, |w| (**self).save(w));
        }
    }

    impl Load for Rc<LigatureNode> {
        fn load(r: &mut Reader) -> Loaded<Rc<LigatureNode>> {
            r.shared(|r| Ok(Rc::new(r.load::<LigatureNode>()?)))
        }
    }

    impl Save for Node {
        fn save(&self, w: &mut Writer) {
            match self {
                Node::Char { font, c, span } => {
                    0u8.save(w);
                    (font, c, span).save(w);
                }
                Node::Box(b) => {
                    1u8.save(w);
                    b.save(w);
                }
                Node::Rule { width, height, depth, span } => {
                    2u8.save(w);
                    (width, height, depth, span).save(w);
                }
                Node::Math { width, subtype } => {
                    3u8.save(w);
                    (width, subtype).save(w);
                }
                Node::Glue(GlueNode { spec, subtype, leader: None, is_zero_glue }) => {
                    4u8.save(w);
                    (spec, subtype, is_zero_glue).save(w);
                }
                Node::Kern { width, subtype } => {
                    5u8.save(w);
                    (width, subtype).save(w);
                }
                Node::Penalty(p) => {
                    6u8.save(w);
                    p.save(w);
                }
                Node::Ligature(l) => {
                    7u8.save(w);
                    l.save(w);
                }
                _ => {
                    w.refuse("a box holding a node other than a character, box, rule, glue, kern, penalty or ligature")
                }
            }
        }
    }

    impl Load for Node {
        fn load(r: &mut Reader) -> Loaded<Node> {
            Ok(match r.load::<u8>()? {
                0 => Node::Char { font: r.load()?, c: r.load()?, span: r.load()? },
                1 => Node::Box(r.load()?),
                2 => Node::Rule { width: r.load()?, height: r.load()?, depth: r.load()?, span: r.load()? },
                3 => Node::Math { width: r.load()?, subtype: r.load()? },
                4 => {
                    Node::Glue(GlueNode { spec: r.load()?, subtype: r.load()?, leader: None, is_zero_glue: r.load()? })
                }
                5 => Node::Kern { width: r.load()?, subtype: r.load()? },
                6 => Node::Penalty(r.load()?),
                7 => Node::Ligature(r.load()?),
                _ => return Err(LoadError::Invalid("node")),
            })
        }
    }
}
