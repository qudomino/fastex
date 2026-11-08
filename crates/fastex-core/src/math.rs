use crate::codes;
use crate::engine::Engine;
use crate::font::CharInfo;
use crate::hash::Stream;
use crate::node::{BoxNode, Node, Span, push_list};
use std::rc::Rc;

pub const DEFAULT_CODE: i32 = 0o10000000000;
pub const CRAMPED: u8 = 1;
pub const TOTAL_MATHSY_PARAMS: usize = 22;
pub const TOTAL_MATHEX_PARAMS: usize = 13;

pub const ORD: u8 = codes::ORD_NOAD as u8;
pub const OP: u8 = codes::OP_NOAD as u8;
pub const BIN: u8 = codes::BIN_NOAD as u8;
pub const REL: u8 = codes::REL_NOAD as u8;
pub const OPEN: u8 = codes::OPEN_NOAD as u8;
pub const CLOSE: u8 = codes::CLOSE_NOAD as u8;
pub const PUNCT: u8 = codes::PUNCT_NOAD as u8;
pub const INNER: u8 = codes::INNER_NOAD as u8;
pub const RADICAL: u8 = codes::RADICAL_NOAD as u8;
pub const FRACTION: u8 = codes::FRACTION_NOAD as u8;
pub const UNDER: u8 = codes::UNDER_NOAD as u8;
pub const OVER: u8 = codes::OVER_NOAD as u8;
pub const ACCENT: u8 = codes::ACCENT_NOAD as u8;
pub const VCENTER: u8 = codes::VCENTER_NOAD as u8;
pub const LEFT: u8 = codes::LEFT_NOAD as u8;
pub const RIGHT: u8 = codes::RIGHT_NOAD as u8;
pub const LIMITS: u8 = codes::LIMITS as u8;
pub const NO_LIMITS: u8 = codes::NO_LIMITS as u8;
pub const MIDDLE: u8 = codes::MIDDLE_NOAD as u8;

pub const DISPLAY_STYLE: u8 = codes::DISPLAY_STYLE as u8;
pub const TEXT_STYLE: u8 = codes::TEXT_STYLE as u8;
pub const SCRIPT_STYLE: u8 = codes::SCRIPT_STYLE as u8;
pub const TEXT_SIZE: u32 = codes::TEXT_SIZE;
pub const SCRIPT_SIZE: u32 = codes::SCRIPT_SIZE;
pub const SCRIPT_SCRIPT_SIZE: u32 = codes::SCRIPT_SCRIPT_SIZE;

pub fn cramped_style(s: u8) -> u8 {
    2 * (s / 2) + CRAMPED
}

pub fn sub_style(s: u8) -> u8 {
    2 * (s / 4) + SCRIPT_STYLE + CRAMPED
}

pub fn sup_style(s: u8) -> u8 {
    2 * (s / 4) + SCRIPT_STYLE + (s % 2)
}

pub fn num_style(s: u8) -> u8 {
    s + 2 - 2 * (s / 6)
}

pub fn denom_style(s: u8) -> u8 {
    2 * (s / 2) + CRAMPED + 2 - 2 * (s / 6)
}

pub fn half(x: i32) -> i32 {
    if x % 2 != 0 { (x + 1) / 2 } else { x / 2 }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Delimiter {
    pub small_fam: u8,
    pub small_char: u8,
    pub large_fam: u8,
    pub large_char: u8,
}

impl Delimiter {
    pub fn from_code(v: i32) -> Delimiter {
        Delimiter {
            small_fam: ((v / 0o4000000) % 16) as u8,
            small_char: ((v / 0o10000) % 256) as u8,
            large_fam: ((v / 256) % 16) as u8,
            large_char: (v % 256) as u8,
        }
    }

    pub fn is_null(&self) -> bool {
        *self == Delimiter::default()
    }

    fn code(&self) -> i32 {
        let a = self.small_fam as i32 * 256 + self.small_char as i32;
        a * 0x1000 + self.large_fam as i32 * 256 + self.large_char as i32
    }
}

#[derive(Clone, Debug, Default)]
pub enum MathField {
    #[default]
    Empty,
    Char {
        fam: u8,
        c: u8,
        span: Span,
    },
    TextChar {
        fam: u8,
        c: u8,
        span: Span,
    },
    SubBox(Rc<BoxNode>),
    SubMlist(Vec<Node>),
}

impl MathField {
    pub fn is_empty(&self) -> bool {
        matches!(self, MathField::Empty)
    }

    pub fn is_math_char(&self) -> bool {
        matches!(self, MathField::Char { .. })
    }

    pub fn fam_and_char(&self) -> Option<(u8, u8)> {
        match self {
            MathField::Char { fam, c, .. } | MathField::TextChar { fam, c, .. } => Some((*fam, *c)),
            _ => None,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            MathField::Char { span, .. } | MathField::TextChar { span, .. } => *span,
            _ => Span::NONE,
        }
    }

    pub fn set_char(&mut self, new_c: u8) {
        if let MathField::Char { c, .. } | MathField::TextChar { c, .. } = self {
            *c = new_c;
        }
    }

    fn hash_into(&self, s: &mut Stream) {
        match self {
            MathField::Empty => s.push(0),
            MathField::Char { fam, c, .. } => s.push(1 << 16 | (*fam as u64) << 8 | *c as u64),
            MathField::TextChar { fam, c, .. } => s.push(4 << 16 | (*fam as u64) << 8 | *c as u64),
            MathField::SubBox(b) => {
                s.push(2 << 16);
                s.push(b.hash.0);
                s.push(b.hash.1);
            }
            MathField::SubMlist(l) => {
                s.push(3 << 16);
                push_list(s, l);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldSlot {
    Nucleus,
    Supscr,
    Subscr,
}

impl FieldSlot {
    pub fn code(self) -> i32 {
        match self {
            FieldSlot::Nucleus => 0,
            FieldSlot::Supscr => 1,
            FieldSlot::Subscr => 2,
        }
    }

    pub fn from_code(c: i32) -> FieldSlot {
        match c {
            0 => FieldSlot::Nucleus,
            1 => FieldSlot::Supscr,
            _ => FieldSlot::Subscr,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Noad {
    pub kind: u8,
    pub subtype: u8,
    pub nucleus: MathField,
    pub supscr: MathField,
    pub subscr: MathField,
    pub delimiter: Delimiter,
    pub accent: MathField,
}

impl Noad {
    pub fn new() -> Noad {
        Noad {
            kind: ORD,
            subtype: 0,
            nucleus: MathField::Empty,
            supscr: MathField::Empty,
            subscr: MathField::Empty,
            delimiter: Delimiter::default(),
            accent: MathField::Empty,
        }
    }

    pub fn field_mut(&mut self, slot: FieldSlot) -> &mut MathField {
        match slot {
            FieldSlot::Nucleus => &mut self.nucleus,
            FieldSlot::Supscr => &mut self.supscr,
            FieldSlot::Subscr => &mut self.subscr,
        }
    }

    pub fn field(&self, slot: FieldSlot) -> &MathField {
        match slot {
            FieldSlot::Nucleus => &self.nucleus,
            FieldSlot::Supscr => &self.supscr,
            FieldSlot::Subscr => &self.subscr,
        }
    }

    pub fn scripts_allowed(&self) -> bool {
        self.kind >= ORD && self.kind < LEFT
    }

    pub(crate) fn hash_into(&self, s: &mut Stream) {
        s.push((self.kind as u64) << 8 | self.subtype as u64);
        s.push(self.delimiter.code() as u64);
        self.nucleus.hash_into(s);
        self.supscr.hash_into(s);
        self.subscr.hash_into(s);
        self.accent.hash_into(s);
    }
}

impl Default for Noad {
    fn default() -> Noad {
        Noad::new()
    }
}

#[derive(Clone, Debug)]
pub struct FractionNoad {
    pub thickness: i32,
    pub numerator: MathField,
    pub denominator: MathField,
    pub left: Delimiter,
    pub right: Delimiter,
}

impl FractionNoad {
    pub(crate) fn hash_into(&self, s: &mut Stream) {
        s.push(self.thickness as u32 as u64);
        s.push((self.left.code() as u64) << 32 | self.right.code() as u64);
        self.numerator.hash_into(s);
        self.denominator.hash_into(s);
    }
}

#[derive(Clone, Debug, Default)]
pub struct ChoiceNode {
    pub display: Vec<Node>,
    pub text: Vec<Node>,
    pub script: Vec<Node>,
    pub script_script: Vec<Node>,
}

impl ChoiceNode {
    pub fn list_mut(&mut self, k: i32) -> &mut Vec<Node> {
        match k {
            0 => &mut self.display,
            1 => &mut self.text,
            2 => &mut self.script,
            _ => &mut self.script_script,
        }
    }

    pub(crate) fn hash_into(&self, s: &mut Stream) {
        for l in [&self.display, &self.text, &self.script, &self.script_script] {
            push_list(s, l);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelimPtr {
    pub index: usize,
    pub is_left: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MathAux {
    pub incompleat_noad: Option<Rc<FractionNoad>>,
    pub delim_ptr: Option<DelimPtr>,
    pub lr_box: Option<Rc<BoxNode>>,
}

impl MathAux {
    pub(crate) fn hash_into(&self, s: &mut Stream) {
        match &self.incompleat_noad {
            None => s.push(0),
            Some(f) => f.hash_into(s),
        }
        s.push(self.delim_ptr.map_or(0, |d| (d.index as u64) << 1 | d.is_left as u64 | 1 << 63));
        match &self.lr_box {
            None => s.push(0),
            Some(b) => {
                s.push(b.hash.0);
                s.push(b.hash.1);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MathState {
    pub cur_style: u8,
    pub cur_size: u32,
    pub cur_mu: i32,
    pub cur_f: u32,
    pub cur_c: u8,
    pub cur_i: CharInfo,
}

impl Engine {
    pub fn fam_fnt(&self, i: u32) -> u32 {
        self.st.eqtb.math_fonts[i as usize].v as u32
    }

    pub fn print_style(&mut self, c: u32) {
        match c / 2 {
            0 => self.print_esc("displaystyle"),
            1 => self.print_esc("textstyle"),
            2 => self.print_esc("scriptstyle"),
            3 => self.print_esc("scriptscriptstyle"),
            _ => self.print_raw("Unknown style!"),
        }
    }

    fn print_fam_and_char(&mut self, fam: u8, c: u8) {
        self.print_esc("fam");
        self.print_int(fam as i32);
        self.print_char(b' ' as u32);
        self.print(c as u32);
    }

    fn print_delimiter(&mut self, d: &Delimiter) {
        let a = d.code();
        if a < 0 {
            self.print_int(a);
        } else {
            self.print_hex(a);
        }
    }

    fn print_current_string(&mut self) {
        let prefix = self.node_prefix.clone();
        self.print_raw(&prefix);
    }

    fn print_subsidiary_data(&mut self, f: &MathField, c: char, dt: i32, bm: i32) {
        if self.node_prefix.len() as i32 >= dt {
            if !f.is_empty() {
                self.print_raw(" []");
            }
            return;
        }
        self.node_prefix.push(c);
        match f {
            MathField::Char { fam, c, .. } => {
                self.print_ln();
                self.print_current_string();
                self.print_fam_and_char(*fam, *c);
            }
            MathField::SubBox(b) => self.show_node_list(&[Node::Box(b.clone())], dt, bm),
            MathField::SubMlist(l) if l.is_empty() => {
                self.print_ln();
                self.print_current_string();
                self.print_raw("{}");
            }
            MathField::SubMlist(l) => self.show_node_list(l, dt, bm),
            MathField::Empty | MathField::TextChar { .. } => {}
        }
        self.node_prefix.pop();
    }

    pub(crate) fn display_math_node(&mut self, node: &Node, dt: i32, bm: i32) {
        match node {
            Node::Style(s) => self.print_style(*s as u32),
            Node::Choice(c) => {
                self.print_esc("mathchoice");
                for (ch, l) in [('D', &c.display), ('T', &c.text), ('S', &c.script), ('s', &c.script_script)] {
                    self.node_prefix.push(ch);
                    self.show_node_list(l, dt, bm);
                    self.node_prefix.pop();
                }
            }
            Node::Noad(n) => self.display_normal_noad(n, dt, bm),
            Node::Fraction(f) => self.display_fraction_noad(f, dt, bm),
            _ => unreachable!("display_math_node is called only on noads, style nodes and choice nodes"),
        }
    }

    fn display_normal_noad(&mut self, n: &Noad, dt: i32, bm: i32) {
        match n.kind {
            ORD => self.print_esc("mathord"),
            OP => self.print_esc("mathop"),
            BIN => self.print_esc("mathbin"),
            REL => self.print_esc("mathrel"),
            OPEN => self.print_esc("mathopen"),
            CLOSE => self.print_esc("mathclose"),
            PUNCT => self.print_esc("mathpunct"),
            INNER => self.print_esc("mathinner"),
            OVER => self.print_esc("overline"),
            UNDER => self.print_esc("underline"),
            VCENTER => self.print_esc("vcenter"),
            RADICAL => {
                self.print_esc("radical");
                self.print_delimiter(&n.delimiter);
            }
            ACCENT => {
                self.print_esc("accent");
                let (fam, c) = n.accent.fam_and_char().unwrap_or((0, 0));
                self.print_fam_and_char(fam, c);
            }
            LEFT => {
                self.print_esc("left");
                self.print_delimiter(&n.delimiter);
            }
            _ => {
                self.print_esc(if n.subtype == 0 { "right" } else { "middle" });
                self.print_delimiter(&n.delimiter);
            }
        }
        if n.kind < LEFT {
            if n.subtype != 0 {
                self.print_esc(if n.subtype == LIMITS { "limits" } else { "nolimits" });
            }
            self.print_subsidiary_data(&n.nucleus, '.', dt, bm);
        }
        self.print_subsidiary_data(&n.supscr, '^', dt, bm);
        self.print_subsidiary_data(&n.subscr, '_', dt, bm);
    }

    fn display_fraction_noad(&mut self, f: &FractionNoad, dt: i32, bm: i32) {
        self.print_esc("fraction, thickness ");
        if f.thickness == DEFAULT_CODE {
            self.print_raw("= default");
        } else {
            self.print_scaled(f.thickness);
        }
        if !f.left.is_null() {
            self.print_raw(", left-delimiter ");
            self.print_delimiter(&f.left);
        }
        if !f.right.is_null() {
            self.print_raw(", right-delimiter ");
            self.print_delimiter(&f.right);
        }
        self.print_subsidiary_data(&f.numerator, '\\', dt, bm);
        self.print_subsidiary_data(&f.denominator, '/', dt, bm);
    }
}
