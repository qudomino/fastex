use crate::cmd::Cmd;
use crate::codes::{DIMEN_PARS, GLUE_PARS, INT_PARS};
use crate::hash::{Domain, H128, Stream, h2, h3};
use crate::node::BoxRef;
use crate::reads::{self, NEVER_READ, ReadSet, ReadStamp, Reads};
use crate::stats::{Counter, bump};
use crate::stretched::{FIRST_STRETCHED, FontsMade, FontsUnmade, outlives_restore};
use crate::token::{CsId, IdentityNumbers, Macro, TokList};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

pub type Level = u16;
pub const LEVEL_ZERO: Level = 0;
pub const LEVEL_ONE: Level = 1;

pub const REGISTERS: usize = 32768;
pub const MATH_FONTS: usize = 48;
pub const ETEX_PENS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct SpecId(pub u32);

impl SpecId {
    pub const ANONYMOUS: SpecId = SpecId(0);
    pub const ZERO_GLUE: SpecId = SpecId(1);
    const FIRST_FRESH: u32 = 2;
}

/// A glue specification. `spec` stands for the identity of pdfTeX's glue-spec node:
/// copies share it, `SpecId::ZERO_GLUE` is the shared `zero_glue`, and
/// `SpecId::ANONYMOUS` marks a newly computed spec that has not been stored yet.
/// Equality and hashing look at the value only.
#[derive(Clone, Copy, Debug, Default)]
pub struct Glue {
    pub width: i32,
    pub stretch: i32,
    pub shrink: i32,
    pub stretch_order: u8,
    pub shrink_order: u8,
    pub spec: SpecId,
}

impl PartialEq for Glue {
    fn eq(&self, o: &Glue) -> bool {
        self.width == o.width
            && self.stretch == o.stretch
            && self.shrink == o.shrink
            && self.stretch_order == o.stretch_order
            && self.shrink_order == o.shrink_order
    }
}

impl Eq for Glue {}

impl Glue {
    pub const ZERO: Glue =
        Glue { width: 0, stretch: 0, shrink: 0, stretch_order: 0, shrink_order: 0, spec: SpecId::ANONYMOUS };
    pub const ZERO_GLUE: Glue = Glue { spec: SpecId::ZERO_GLUE, ..Glue::ZERO };

    pub fn hash64(&self) -> u64 {
        let a = (self.width as u32 as u64) | ((self.stretch as u32 as u64) << 32);
        let b = (self.shrink as u32 as u64) | ((self.stretch_order as u64) << 32) | ((self.shrink_order as u64) << 40);
        h2(a, b).0
    }

    pub fn is_zero_glue(&self) -> bool {
        self.spec == SpecId::ZERO_GLUE
    }

    pub fn anonymous(self) -> Glue {
        Glue { spec: SpecId::ANONYMOUS, ..self }
    }
}

/// A macro with its command code beside the pointer, so that dispatching on a meaning
/// does not read the macro.
#[derive(Clone)]
pub struct MacroRef {
    cmd: Cmd,
    /// One more than the epoch in which it was first stored, or 0 before that.
    born: u32,
    mac: Rc<Macro>,
}

impl MacroRef {
    pub fn rc(&self) -> &Rc<Macro> {
        &self.mac
    }

    /// The epoch in which it was first stored.
    pub fn epoch(&self) -> Option<u32> {
        self.born.checked_sub(1)
    }

    /// Whether the two are the very same macro, as far as a document can tell.
    pub fn is(&self, o: &MacroRef) -> bool {
        Rc::ptr_eq(&self.mac, &o.mac) || self.identity.number().is_some_and(|n| o.identity.number() == Some(n))
    }

    /// Whether the two have the same parameters and body, whichever assignments made them.
    pub fn same_text(&self, o: &MacroRef) -> bool {
        (self.flags, self.body_start, self.holds_line_number) == (o.flags, o.body_start, o.holds_line_number)
            && self.hash == o.hash
            && (!self.holds_line_number || self.toks == o.toks)
    }

    /// Whether the two have different texts that hold line numbers, whose use is counted.
    pub fn differs_by_line_number(&self, o: &MacroRef) -> bool {
        self.holds_line_number && o.holds_line_number && self.flags == o.flags && !self.same_text(o)
    }
}

impl std::ops::Deref for MacroRef {
    type Target = Macro;

    #[inline]
    fn deref(&self) -> &Macro {
        &self.mac
    }
}

#[derive(Clone)]
pub enum Meaning {
    Simple(Cmd, u32),
    Macro(MacroRef),
}

impl Meaning {
    pub const UNDEFINED: Meaning = Meaning::Simple(Cmd::UNDEFINED_CS, 0);

    pub fn new_macro(mac: Macro) -> Meaning {
        Meaning::Macro(MacroRef { cmd: mac.cmd(), born: 0, mac: Rc::new(mac) })
    }

    #[inline]
    pub fn cmd(&self) -> Cmd {
        match self {
            Meaning::Simple(c, _) => *c,
            Meaning::Macro(m) => m.cmd,
        }
    }

    #[inline]
    pub fn chr(&self) -> u32 {
        match self {
            Meaning::Simple(_, c) => *c,
            Meaning::Macro(_) => 0,
        }
    }

    pub fn same(&self, o: &Meaning) -> bool {
        match (self, o) {
            (Meaning::Simple(a, b), Meaning::Simple(c, d)) => a == c && b == d,
            (Meaning::Macro(a), Meaning::Macro(b)) => a.is(b),
            _ => false,
        }
    }

    pub fn hash64(&self) -> u64 {
        match self {
            Meaning::Simple(c, v) => ((c.0 as u64) << 32) | *v as u64,
            Meaning::Macro(m) if m.holds_line_number => LINE_NUMBER_MACRO ^ m.flags.0 as u64,
            Meaning::Macro(m) => macro_hash64(m),
        }
    }

    /// The hash of a body expanded from a line number, which [`Meaning::hash64`] leaves
    /// out and the line-number state takes in.
    pub fn line_number_hash64(&self) -> Option<u64> {
        match self {
            Meaning::Macro(m) if m.holds_line_number => Some(macro_hash64(m)),
            _ => None,
        }
    }
}

const LINE_NUMBER_MACRO: u64 = 0x6c69_6e65_6d61_6372 << 8;

fn macro_hash64(m: &Macro) -> u64 {
    m.hash.0 ^ m.hash.1.rotate_left(7)
}

#[derive(Clone, PartialEq)]
pub struct ParShape(pub Rc<[i32]>);

pub trait Val: Clone {
    fn hash64(&self) -> u64;
    fn holds_line_number(&self) -> bool {
        false
    }
    fn same(&self, o: &Self) -> bool;
    fn same_value(&self, o: &Self) -> bool {
        self.same(o)
    }
    /// Whether some location may already hold this very value, as opposed to one just made.
    fn may_be_assigned_already(&self) -> bool {
        true
    }
    /// Notes the epoch in which the value is stored, if it is the first time.
    #[inline(always)]
    fn stored_in(&mut self, _epoch: u32, _numbers: &mut IdentityNumbers) {}
    fn wrap(self) -> Value;
}

impl Val for i32 {
    fn hash64(&self) -> u64 {
        *self as u32 as u64
    }
    fn same(&self, o: &i32) -> bool {
        self == o
    }
    fn wrap(self) -> Value {
        Value::Int(self)
    }
}

impl Val for Glue {
    fn hash64(&self) -> u64 {
        Glue::hash64(self)
    }
    fn same(&self, o: &Glue) -> bool {
        self == o && self.spec == o.spec && self.spec != SpecId::ANONYMOUS
    }
    fn same_value(&self, o: &Glue) -> bool {
        self == o
    }
    fn wrap(self) -> Value {
        Value::Glue(self)
    }
}

impl Val for Meaning {
    fn hash64(&self) -> u64 {
        Meaning::hash64(self)
    }
    fn holds_line_number(&self) -> bool {
        self.line_number_hash64().is_some()
    }
    fn same(&self, o: &Meaning) -> bool {
        Meaning::same(self, o)
    }
    fn may_be_assigned_already(&self) -> bool {
        !matches!(self, Meaning::Macro(m) if Rc::strong_count(&m.mac) == 1)
    }
    #[inline(always)]
    fn stored_in(&mut self, epoch: u32, numbers: &mut IdentityNumbers) {
        if let Meaning::Macro(m) = self
            && m.born == 0
        {
            m.born = epoch + 1;
            m.identity.set(numbers.fresh());
        }
    }
    fn wrap(self) -> Value {
        Value::Meaning(self)
    }
}

impl Val for Option<TokList> {
    fn hash64(&self) -> u64 {
        match self {
            None => 0,
            Some(t) => t.hash.0 ^ t.hash.1.rotate_left(13),
        }
    }
    fn same(&self, o: &Self) -> bool {
        match (self, o) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(&a.toks, &b.toks),
            _ => false,
        }
    }
    fn wrap(self) -> Value {
        Value::Toks(self)
    }
}

impl Val for BoxRef {
    fn hash64(&self) -> u64 {
        match self {
            None => 0,
            Some(b) => b.hash.0 ^ b.hash.1.rotate_left(17),
        }
    }
    fn same(&self, o: &Self) -> bool {
        match (self, o) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
    fn wrap(self) -> Value {
        Value::Box(self)
    }
}

impl Val for Option<ParShape> {
    fn hash64(&self) -> u64 {
        match self {
            None => 0,
            Some(p) => {
                let mut s = crate::hash::Stream::new(crate::hash::Domain::ParShape);
                for &x in p.0.iter() {
                    s.push(x as u32 as u64);
                }
                s.finish().0
            }
        }
    }
    fn same(&self, o: &Self) -> bool {
        match (self, o) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(&a.0, &b.0),
            _ => false,
        }
    }
    fn wrap(self) -> Value {
        Value::Shape(self)
    }
}

impl Val for Rc<str> {
    fn hash64(&self) -> u64 {
        self.chars().fold(0x6a09_e667_f3bc_c908, |h, c| crate::hash::h2(h, c as u64).0)
    }
    fn same(&self, o: &Self) -> bool {
        self == o
    }
    fn wrap(self) -> Value {
        Value::Str(self)
    }
}

#[derive(Clone)]
pub enum Value {
    Int(i32),
    Glue(Glue),
    Meaning(Meaning),
    Toks(Option<TokList>),
    Box(BoxRef),
    Shape(Option<ParShape>),
    Str(Rc<str>),
}

impl Value {
    /// Whether the two are the very same value, which for shared ones is the same object
    /// in memory: TeX tells an assignment of the value already there from others so.
    pub fn same(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Int(a), Value::Int(b)) => a.same(b),
            (Value::Glue(a), Value::Glue(b)) => a == b && a.spec == b.spec,
            (Value::Meaning(a), Value::Meaning(b)) => a.same(b),
            (Value::Toks(a), Value::Toks(b)) => a.same(b),
            (Value::Box(a), Value::Box(b)) => a.same(b),
            (Value::Shape(a), Value::Shape(b)) => a.same(b),
            (Value::Str(a), Value::Str(b)) => a.same(b),
            _ => false,
        }
    }

    /// Whether nothing but an assignment's trace can tell the two apart, if they are no
    /// macros and no boxes.
    pub fn equal(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Glue(a), Value::Glue(b)) => a == b && a.is_zero_glue() == b.is_zero_glue(),
            (Value::Meaning(Meaning::Simple(a, x)), Value::Meaning(Meaning::Simple(b, y))) => (a, x) == (b, y),
            (Value::Toks(a), Value::Toks(b)) => a.as_ref().map(|t| t.hash) == b.as_ref().map(|t| t.hash),
            (Value::Shape(a), Value::Shape(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            _ => self.same(o),
        }
    }

    /// Whether it holds a line number and was first stored before `epoch`.
    pub fn holds_line_number_from_before(&self, epoch: u32) -> bool {
        matches!(self, Value::Meaning(Meaning::Macro(m)) if m.holds_line_number && m.epoch().is_none_or(|e| e < epoch))
    }

    pub fn hash64(&self) -> u64 {
        match self {
            Value::Int(v) => v.hash64(),
            Value::Glue(v) => Val::hash64(v),
            Value::Meaning(v) => Val::hash64(v),
            Value::Toks(v) => v.hash64(),
            Value::Box(v) => v.hash64(),
            Value::Shape(v) => v.hash64(),
            Value::Str(v) => v.hash64(),
        }
    }

    /// Like [`Value::hash64`], but with the line numbers that a meaning holds.
    pub fn exact_hash64(&self) -> u64 {
        match self {
            Value::Meaning(m) => m.line_number_hash64().unwrap_or_else(|| self.hash64()),
            _ => self.hash64(),
        }
    }
}

const NEVER_WRITTEN: u32 = 0;

#[derive(Clone)]
pub struct Cell<T> {
    pub v: T,
    pub level: Level,
    read: ReadStamp,
    epoch: u32,
}

impl<T> Cell<T> {
    const fn new(v: T, level: Level) -> Cell<T> {
        Cell { v, level, read: ReadStamp::new(NEVER_READ), epoch: NEVER_WRITTEN }
    }
}

const PAGE: usize = 256;
const PAGES: usize = 0x110000 / PAGE;

#[derive(Clone)]
pub struct CharTable<T> {
    pages: Vec<Option<Box<[Cell<T>]>>>,
    default: fn(u32) -> T,
}

impl<T: Clone> CharTable<T> {
    fn new(default: fn(u32) -> T) -> CharTable<T> {
        let mut pages = Vec::with_capacity(PAGES);
        pages.resize_with(PAGES, || None);
        let mut t = CharTable { pages, default };
        t.page_mut(0);
        t
    }

    fn page_mut(&mut self, p: usize) -> &mut [Cell<T>] {
        let default = self.default;
        self.pages[p].get_or_insert_with(|| {
            (0..PAGE as u32).map(|i| Cell::new(default((p * PAGE) as u32 + i), LEVEL_ONE)).collect()
        })
    }

    fn peek_cell(&self, c: u32) -> Option<&Cell<T>> {
        self.pages[(c as usize) / PAGE].as_ref().map(|p| &p[(c as usize) % PAGE])
    }

    fn allocated(&self) -> impl Iterator<Item = u32> + '_ {
        self.pages
            .iter()
            .enumerate()
            .filter(|(_, page)| page.is_some())
            .flat_map(|(p, _)| (0..PAGE).map(move |i| (p * PAGE + i) as u32))
    }

    #[inline]
    fn cell_mut(&mut self, c: u32) -> &mut Cell<T> {
        &mut self.page_mut((c as usize) / PAGE)[(c as usize) % PAGE]
    }

    pub fn default_for(&self, c: u32) -> T {
        (self.default)(c)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Loc {
    Meaning(CsId),
    IntPar(u16),
    DimenPar(u16),
    GluePar(u16),
    ToksPar(u16),
    Count(u16),
    Dimen(u16),
    Skip(u16),
    MuSkip(u16),
    Toks(u16),
    Box(u16),
    Cat(u32),
    Lc(u32),
    Uc(u32),
    Sf(u32),
    Math(u32),
    Del(u32),
    CurFont,
    MathFont(u16),
    ParShape,
    EtexPen(u16),
    FontDimen(u16, u32),
    FontParams(u16),
    HyphenChar(u16),
    SkewChar(u16),
    FontIdText(u16),
    FontExpansion(u16, FontExpansionField),
    FontCharCode(u16, FontCharCodeKind, u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FontExpansionField {
    Step,
    Stretch,
    Shrink,
    ExpandRatio,
    AutoExpand,
    BaseFont,
    NextExpanded,
    CodesOf,
    /// Whether pdfTeX's list of the fonts expanded from this one is kept, as
    /// `NextExpanded`. See [`crate::stretched`].
    Listed,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FontCharCodeKind {
    Lp,
    Rp,
    Ef,
    KnBs,
    StBs,
    ShBs,
    KnBc,
    KnAc,
    TagRemoved,
}

const FONT_EXPANSION_FIELDS: usize = 9;
const FONT_CHAR_CODE_KINDS: usize = 9;

impl FontCharCodeKind {
    pub fn default_value(self) -> i32 {
        if self == FontCharCodeKind::Ef { 1000 } else { 0 }
    }
}

impl Loc {
    #[inline]
    pub fn key(self) -> u64 {
        let mut h = FxHasher::default();
        self.hash(&mut h);
        h.finish()
    }
}

pub const TOKS_PARS: usize = 16;

pub const TRACING_STACK_LEVELS_CODE: u32 = INT_PARS;
pub const PARTOKEN_CONTEXT_CODE: u32 = INT_PARS + 1;
pub const SHOW_STREAM_CODE: u32 = INT_PARS + 2;
pub const SYNCTEX_CODE: u32 = INT_PARS + 3;
pub const ALL_INT_PARS: u32 = INT_PARS + 4;

/// TeX's table of equivalents. Everything outside this module reads it through methods
/// that note the location in `reads`, so that no read can go unrecorded.
#[derive(Clone)]
pub struct Eqtb {
    reads: Reads,
    meanings: Vec<Cell<Meaning>>,
    int_pars: Vec<Cell<i32>>,
    dimen_pars: Vec<Cell<i32>>,
    glue_pars: Vec<Cell<Glue>>,
    toks_pars: Vec<Cell<Option<TokList>>>,
    counts: Vec<Cell<i32>>,
    dimens: Vec<Cell<i32>>,
    skips: Vec<Cell<Glue>>,
    muskips: Vec<Cell<Glue>>,
    toks: Vec<Cell<Option<TokList>>>,
    boxes: Vec<Cell<BoxRef>>,
    cat: CharTable<i32>,
    lc: CharTable<i32>,
    uc: CharTable<i32>,
    sf: CharTable<i32>,
    math: CharTable<i32>,
    del: CharTable<i32>,
    cur_font: Cell<i32>,
    math_fonts: Vec<Cell<i32>>,
    par_shape: Cell<Option<ParShape>>,
    etex_pens: Vec<Cell<Option<ParShape>>>,
    fonts: Vec<FontCells>,
    /// Those that have been stretched from others, by number from [`FIRST_STRETCHED`].
    stretched: Vec<FontCells>,
}

#[derive(Clone)]
pub struct FontCells {
    params: Vec<Cell<i32>>,
    param_count: Cell<i32>,
    hyphen_char: Cell<i32>,
    skew_char: Cell<i32>,
    id_text: Cell<Rc<str>>,
    expansion: [Cell<i32>; FONT_EXPANSION_FIELDS],
    char_codes: Vec<Cell<i32>>,
    loaded: FontDefaults,
    expansion_when_made: [i32; FONT_EXPANSION_FIELDS],
    /// The stamp of the last segment that read any of these cells.
    read: ReadStamp,
}

#[derive(Clone)]
pub struct FontDefaults {
    pub params: Rc<[i32]>,
    pub hyphen_char: i32,
    pub skew_char: i32,
    pub id_text: Rc<str>,
}

impl FontDefaults {
    pub(crate) fn hash_with(&self, content: H128) -> H128 {
        let mut h = Stream::new(Domain::Font);
        h.push(content.0);
        h.push(content.1);
        h.push(self.params.len() as u64);
        self.params.iter().for_each(|&p| h.push(p as u64));
        h.push(self.hyphen_char as u64);
        h.push(self.skew_char as u64);
        self.id_text.chars().for_each(|c| h.push(c as u64));
        h.finish()
    }
}

impl FontCells {
    pub fn new(loaded: FontDefaults, expansion: &[(FontExpansionField, i32)]) -> FontCells {
        let mut expansion_when_made = [0; FONT_EXPANSION_FIELDS];
        for &(field, v) in expansion {
            expansion_when_made[field as usize] = v;
        }
        FontCells {
            params: loaded.params.iter().map(|&v| Cell::new(v, LEVEL_ONE)).collect(),
            param_count: Cell::new(loaded.params.len() as i32 - 1, LEVEL_ONE),
            hyphen_char: Cell::new(loaded.hyphen_char, LEVEL_ONE),
            skew_char: Cell::new(loaded.skew_char, LEVEL_ONE),
            id_text: Cell::new(loaded.id_text.clone(), LEVEL_ONE),
            expansion: expansion_when_made.map(|v| Cell::new(v, LEVEL_ONE)),
            char_codes: Vec::new(),
            loaded,
            expansion_when_made,
            read: ReadStamp::default(),
        }
    }

    fn expansion(&self, field: FontExpansionField) -> i32 {
        self.expansion[field as usize].v
    }

    fn char_code(&self, kind: FontCharCodeKind, c: u8) -> i32 {
        self.char_codes.get(kind as usize * 256 + c as usize).map_or(kind.default_value(), |cell| cell.v)
    }

    fn char_code_cell(&mut self, kind: FontCharCodeKind, c: u8) -> &mut Cell<i32> {
        if self.char_codes.is_empty() {
            self.char_codes = (0..FONT_CHAR_CODE_KINDS * 256)
                .map(|i| Cell::new(FONT_CHAR_CODE_KIND_ORDER[i / 256].default_value(), LEVEL_ONE))
                .collect();
        }
        &mut self.char_codes[kind as usize * 256 + c as usize]
    }

    fn param(&self, n: usize) -> i32 {
        if n as i32 <= self.param_count.v { self.params.get(n).map_or(0, |c| c.v) } else { 0 }
    }

    fn param_cell(&mut self, n: usize) -> &mut Cell<i32> {
        if self.params.len() <= n {
            self.params.resize_with(n + 1, || Cell::new(0, LEVEL_ONE));
        }
        &mut self.params[n]
    }

    fn default_param(&self, n: usize) -> i32 {
        self.loaded.params.get(n).copied().unwrap_or(0)
    }
}

const FONT_EXPANSION_FIELD_ORDER: [FontExpansionField; FONT_EXPANSION_FIELDS] = [
    FontExpansionField::Step,
    FontExpansionField::Stretch,
    FontExpansionField::Shrink,
    FontExpansionField::ExpandRatio,
    FontExpansionField::AutoExpand,
    FontExpansionField::BaseFont,
    FontExpansionField::NextExpanded,
    FontExpansionField::CodesOf,
    FontExpansionField::Listed,
];

const FONT_CHAR_CODE_KIND_ORDER: [FontCharCodeKind; FONT_CHAR_CODE_KINDS] = [
    FontCharCodeKind::Lp,
    FontCharCodeKind::Rp,
    FontCharCodeKind::Ef,
    FontCharCodeKind::KnBs,
    FontCharCodeKind::StBs,
    FontCharCodeKind::ShBs,
    FontCharCodeKind::KnBc,
    FontCharCodeKind::KnAc,
    FontCharCodeKind::TagRemoved,
];

pub const NULL_FONT_PARAMS: usize = 7;

pub fn null_font_defaults() -> FontDefaults {
    FontDefaults {
        params: vec![0; NULL_FONT_PARAMS + 1].into(),
        hyphen_char: b'-' as i32,
        skew_char: -1,
        id_text: "nullfont".into(),
    }
}

fn ascii(c: u32) -> Option<u8> {
    u8::try_from(c).ok().filter(u8::is_ascii)
}

fn default_cat(c: u32) -> i32 {
    use crate::codes::{CARRIAGE_RETURN, INVALID_CODE, NULL_CODE};
    let cmd = match c {
        CARRIAGE_RETURN => Cmd::CAR_RET,
        NULL_CODE => Cmd::IGNORE,
        INVALID_CODE => Cmd::INVALID_CHAR,
        _ => match ascii(c) {
            Some(b' ') => Cmd::SPACER,
            Some(b'\\') => Cmd::ESCAPE,
            Some(b'%') => Cmd::COMMENT,
            Some(a) if a.is_ascii_alphabetic() => Cmd::LETTER,
            _ => Cmd::OTHER_CHAR,
        },
    };
    cmd.0 as i32
}

fn default_lc(c: u32) -> i32 {
    ascii(c).filter(u8::is_ascii_alphabetic).map_or(0, |a| a.to_ascii_lowercase() as i32)
}

fn default_uc(c: u32) -> i32 {
    ascii(c).filter(u8::is_ascii_alphabetic).map_or(0, |a| a.to_ascii_uppercase() as i32)
}

pub const SF_NORMAL: i32 = 1000;
pub const SF_UPPERCASE: i32 = 999;

fn default_sf(c: u32) -> i32 {
    if ascii(c).is_some_and(|a| a.is_ascii_uppercase()) { SF_UPPERCASE } else { SF_NORMAL }
}

pub const MATH_FAMILY_UNIT: i32 = 0x100;
const LETTER_FAMILY: i32 = 1;

fn default_math(c: u32) -> i32 {
    use crate::codes::VAR_CODE;
    match ascii(c) {
        Some(a) if a.is_ascii_digit() => VAR_CODE as i32 + c as i32,
        Some(a) if a.is_ascii_alphabetic() => VAR_CODE as i32 + LETTER_FAMILY * MATH_FAMILY_UNIT + c as i32,
        _ => c as i32,
    }
}

fn default_int_par(code: u32) -> i32 {
    use crate::codes::*;
    match code {
        MAG_CODE => 1000,
        TOLERANCE_CODE => 10000,
        HANG_AFTER_CODE => 1,
        MAX_DEAD_CYCLES_CODE => 25,
        ESCAPE_CHAR_CODE => b'\\' as i32,
        END_LINE_CHAR_CODE => 13,
        PDF_COMPRESS_LEVEL_CODE => 9,
        PDF_DECIMAL_DIGITS_CODE => 3,
        PDF_IMAGE_RESOLUTION_CODE => 72,
        PDF_MAJOR_VERSION_CODE => 1,
        PDF_MINOR_VERSION_CODE => 4,
        PDF_GAMMA_CODE => 1000,
        PDF_IMAGE_GAMMA_CODE => 2200,
        PDF_IMAGE_HICOLOR_CODE => 1,
        SHOW_STREAM_CODE => -1,
        _ => 0,
    }
}

const ONE_BP: i32 = 65782;
const ONE_HUNDRED_INCH: i32 = 473628672;

fn default_dimen_par(code: u32) -> i32 {
    use crate::codes::*;
    match code {
        PDF_H_ORIGIN_CODE | PDF_V_ORIGIN_CODE => (ONE_HUNDRED_INCH + 50) / 100,
        PDF_PX_DIMEN_CODE => ONE_BP,
        PDF_FIRST_LINE_HEIGHT_CODE
        | PDF_LAST_LINE_DEPTH_CODE
        | PDF_EACH_LINE_HEIGHT_CODE
        | PDF_EACH_LINE_DEPTH_CODE
        | PDF_IGNORED_DIMEN_CODE => IGNORE_DEPTH,
        _ => 0,
    }
}

fn default_del(c: u32) -> i32 {
    if c == b'.' as u32 { 0 } else { -1 }
}

impl Eqtb {
    fn new() -> Eqtb {
        let cells = |n: usize, v: i32| (0..n).map(|_| Cell::new(v, LEVEL_ONE)).collect::<Vec<_>>();
        Eqtb {
            reads: Reads::default(),
            meanings: Vec::new(),
            int_pars: (0..ALL_INT_PARS).map(|i| Cell::new(default_int_par(i), LEVEL_ONE)).collect(),
            dimen_pars: (0..DIMEN_PARS).map(|i| Cell::new(default_dimen_par(i), LEVEL_ONE)).collect(),
            glue_pars: (0..GLUE_PARS).map(|_| Cell::new(Glue::ZERO_GLUE, LEVEL_ONE)).collect(),
            toks_pars: (0..TOKS_PARS).map(|_| Cell::new(None, LEVEL_ZERO)).collect(),
            counts: cells(REGISTERS, 0),
            dimens: cells(REGISTERS, 0),
            skips: (0..REGISTERS).map(|_| Cell::new(Glue::ZERO_GLUE, LEVEL_ONE)).collect(),
            muskips: (0..REGISTERS).map(|_| Cell::new(Glue::ZERO_GLUE, LEVEL_ONE)).collect(),
            toks: (0..REGISTERS).map(|_| Cell::new(None, LEVEL_ZERO)).collect(),
            boxes: (0..REGISTERS).map(|_| Cell::new(None, LEVEL_ONE)).collect(),
            cat: CharTable::new(default_cat),
            lc: CharTable::new(default_lc),
            uc: CharTable::new(default_uc),
            sf: CharTable::new(default_sf),
            math: CharTable::new(default_math),
            del: CharTable::new(default_del),
            cur_font: Cell::new(0, LEVEL_ONE),
            math_fonts: cells(MATH_FONTS, 0),
            par_shape: Cell::new(None, LEVEL_ONE),
            etex_pens: (0..ETEX_PENS).map(|_| Cell::new(None, LEVEL_ONE)).collect(),
            fonts: vec![FontCells::new(null_font_defaults(), &[])],
            stretched: Vec::new(),
        }
    }

    pub fn ensure_cs(&mut self, cs: CsId) {
        let n = cs.0 as usize + 1;
        if self.meanings.len() < n {
            self.meanings.resize_with(n, || Cell::new(Meaning::UNDEFINED, LEVEL_ZERO));
        }
    }

    #[inline(always)]
    fn noted<'a, T>(&self, c: &'a Cell<T>, loc: Loc) -> &'a Cell<T> {
        self.reads.note(&c.read, loc);
        c
    }

    #[inline(always)]
    fn char_code(&self, table: &CharTable<i32>, loc: Loc, c: u32) -> i32 {
        match table.peek_cell(c) {
            Some(cell) => self.noted(cell, loc).v,
            None => {
                self.reads.log(loc);
                table.default_for(c)
            }
        }
    }

    #[inline(always)]
    pub fn meaning(&self, cs: CsId) -> &Meaning {
        match self.meanings.get(cs.0 as usize) {
            Some(c) => &self.noted(c, Loc::Meaning(cs)).v,
            None => {
                self.reads.log(Loc::Meaning(cs));
                &Meaning::UNDEFINED
            }
        }
    }

    #[inline]
    pub fn meaning_level(&self, cs: CsId) -> Level {
        self.meaning(cs);
        self.meanings.get(cs.0 as usize).map_or(LEVEL_ZERO, |c| c.level)
    }

    #[inline]
    pub fn int(&self, code: impl Number) -> i32 {
        self.int_cell(code.at()).v
    }

    #[inline]
    pub fn int_level(&self, code: u32) -> Level {
        self.int_cell(code as usize).level
    }

    #[inline(always)]
    fn int_cell(&self, code: usize) -> &Cell<i32> {
        let c = &self.int_pars[code];
        if reads::always_read(code as u32) { c } else { self.noted(c, Loc::IntPar(code as u16)) }
    }

    #[inline]
    pub fn dimen(&self, code: impl Number) -> i32 {
        self.noted(&self.dimen_pars[code.at()], Loc::DimenPar(code.at() as u16)).v
    }

    #[inline]
    pub fn dimen_level(&self, code: u32) -> Level {
        self.noted(&self.dimen_pars[code as usize], Loc::DimenPar(code as usize as u16)).level
    }

    #[inline]
    pub fn glue(&self, code: impl Number) -> Glue {
        self.noted(&self.glue_pars[code.at()], Loc::GluePar(code.at() as u16)).v
    }

    #[inline]
    pub fn glue_level(&self, code: u32) -> Level {
        self.noted(&self.glue_pars[code as usize], Loc::GluePar(code as usize as u16)).level
    }

    #[inline]
    pub fn toks_par(&self, code: impl Number) -> &Option<TokList> {
        &self.noted(&self.toks_pars[code.at()], Loc::ToksPar(code.at() as u16)).v
    }

    #[inline]
    pub fn count(&self, n: impl Number) -> i32 {
        self.noted(&self.counts[n.at()], Loc::Count(n.at() as u16)).v
    }

    #[inline]
    pub fn dimen_register(&self, n: impl Number) -> i32 {
        self.noted(&self.dimens[n.at()], Loc::Dimen(n.at() as u16)).v
    }

    #[inline]
    pub fn skip(&self, n: impl Number) -> Glue {
        self.noted(&self.skips[n.at()], Loc::Skip(n.at() as u16)).v
    }

    #[inline]
    pub fn mu_skip(&self, n: impl Number) -> Glue {
        self.noted(&self.muskips[n.at()], Loc::MuSkip(n.at() as u16)).v
    }

    #[inline]
    pub fn toks(&self, n: impl Number) -> &Option<TokList> {
        &self.noted(&self.toks[n.at()], Loc::Toks(n.at() as u16)).v
    }

    #[inline]
    pub fn box_register(&self, n: impl Number) -> &BoxRef {
        &self.noted(&self.boxes[n.at()], Loc::Box(n.at() as u16)).v
    }

    #[inline]
    pub fn box_register_level(&self, n: impl Number) -> Level {
        self.noted(&self.boxes[n.at()], Loc::Box(n.at() as u16)).level
    }

    #[inline]
    pub fn cat(&self, c: u32) -> i32 {
        self.char_code(&self.cat, Loc::Cat(c), c)
    }

    #[inline]
    pub fn lc(&self, c: u32) -> i32 {
        self.char_code(&self.lc, Loc::Lc(c), c)
    }

    pub fn uc(&self, c: u32) -> i32 {
        self.char_code(&self.uc, Loc::Uc(c), c)
    }

    #[inline]
    pub fn sf(&self, c: u32) -> i32 {
        self.char_code(&self.sf, Loc::Sf(c), c)
    }

    pub fn math(&self, c: u32) -> i32 {
        self.char_code(&self.math, Loc::Math(c), c)
    }

    /// The math code and the delimiter code of `c`, for a host that asks between runs: this
    /// is not noted as something the run read.
    pub fn math_codes_unnoted(&self, c: u32) -> (i32, i32) {
        let value = |table: &CharTable<i32>| table.peek_cell(c).map_or_else(|| table.default_for(c), |cell| cell.v);
        (value(&self.math), value(&self.del))
    }

    pub fn del(&self, c: u32) -> i32 {
        self.char_code(&self.del, Loc::Del(c), c)
    }

    #[inline]
    pub fn cur_font(&self) -> i32 {
        self.noted(&self.cur_font, Loc::CurFont).v
    }

    #[inline]
    pub fn math_font(&self, i: impl Number) -> i32 {
        self.noted(&self.math_fonts[i.at()], Loc::MathFont(i.at() as u16)).v
    }

    pub fn par_shape(&self) -> &Option<ParShape> {
        &self.noted(&self.par_shape, Loc::ParShape).v
    }

    pub fn etex_penalties(&self, i: impl Number) -> &Option<ParShape> {
        &self.noted(&self.etex_pens[i.at()], Loc::EtexPen(i.at() as u16)).v
    }

    #[inline]
    fn font(&self, f: usize) -> &FontCells {
        match self.fonts.get(f) {
            Some(font) => {
                self.reads.note(&font.read, Loc::FontParams(f as u16));
                font
            }
            None => self.stretched_font(f),
        }
    }

    /// What such a font holds depends on whether pdfTeX's list of them is kept, which the
    /// font that it was stretched from says, and changes only if so.
    fn stretched_font(&self, f: usize) -> &FontCells {
        let font = &self.stretched[f - FIRST_STRETCHED];
        let stretched_from = font.expansion_when_made[FontExpansionField::BaseFont as usize] as usize;
        if self.font(stretched_from).expansion(FontExpansionField::Listed) != 0 {
            self.reads.note(&font.read, Loc::FontParams(f as u16));
        }
        font
    }

    fn cells_of_font(&self, f: usize) -> &FontCells {
        self.fonts.get(f).unwrap_or_else(|| &self.stretched[f - FIRST_STRETCHED])
    }

    fn cells_of_font_mut(&mut self, f: usize) -> &mut FontCells {
        match self.fonts.get_mut(f) {
            Some(font) => font,
            None => &mut self.stretched[f - FIRST_STRETCHED],
        }
    }

    fn has_font(&self, f: usize) -> bool {
        f < self.fonts.len() || (FIRST_STRETCHED..FIRST_STRETCHED + self.stretched.len()).contains(&f)
    }

    #[inline]
    pub fn font_param(&self, f: usize, n: usize) -> i32 {
        self.font(f).param(n)
    }

    pub fn font_param_count(&self, f: usize) -> i32 {
        self.font(f).param_count.v
    }

    #[inline]
    pub fn hyphen_char(&self, f: usize) -> i32 {
        self.font(f).hyphen_char.v
    }

    pub fn skew_char(&self, f: usize) -> i32 {
        self.font(f).skew_char.v
    }

    pub fn font_id_text(&self, f: usize) -> Rc<str> {
        self.font(f).id_text.v.clone()
    }

    #[inline]
    pub fn font_expansion(&self, f: usize, field: FontExpansionField) -> i32 {
        self.font(f).expansion(field)
    }

    #[inline]
    pub fn font_char_code(&self, f: usize, kind: FontCharCodeKind, c: u8) -> i32 {
        self.font(f).char_code(kind, c)
    }

    /// Sets an integer parameter for a few steps of the engine's own, after which the
    /// caller puts back the value this returns: neither the journal nor the save stack
    /// hears of it.
    pub fn swap_int(&mut self, code: u32, v: i32) -> i32 {
        std::mem::replace(&mut self.int_pars[code as usize].v, v)
    }

    /// As [`Eqtb::swap_int`], for a dimension parameter.
    pub fn swap_dimen(&mut self, code: u32, v: i32) -> i32 {
        std::mem::replace(&mut self.dimen_pars[code as usize].v, v)
    }
}

/// What the engine numbers registers and parameters with.
pub trait Number: Copy {
    fn at(self) -> usize;
}

macro_rules! numbers {
    ($($t:ty),*) => {
        $(impl Number for $t {
            #[inline(always)]
            fn at(self) -> usize {
                self as usize
            }
        })*
    };
}

numbers!(u16, i32, u32, usize);

pub trait Slot<T> {
    fn cell(eqtb: &mut Eqtb, loc: Loc) -> &mut Cell<T>;
    fn peek(eqtb: &Eqtb, loc: Loc) -> Option<&Cell<T>>;
    fn default_of(eqtb: &Eqtb, loc: Loc) -> (T, Level);
}

pub struct Slots;

impl Slot<i32> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<i32> {
        match loc {
            Loc::IntPar(i) => &mut e.int_pars[i as usize],
            Loc::DimenPar(i) => &mut e.dimen_pars[i as usize],
            Loc::Count(i) => &mut e.counts[i as usize],
            Loc::Dimen(i) => &mut e.dimens[i as usize],
            Loc::Cat(c) => e.cat.cell_mut(c),
            Loc::Lc(c) => e.lc.cell_mut(c),
            Loc::Uc(c) => e.uc.cell_mut(c),
            Loc::Sf(c) => e.sf.cell_mut(c),
            Loc::Math(c) => e.math.cell_mut(c),
            Loc::Del(c) => e.del.cell_mut(c),
            Loc::CurFont => &mut e.cur_font,
            Loc::MathFont(i) => &mut e.math_fonts[i as usize],
            Loc::FontDimen(f, n) => e.cells_of_font_mut(f as usize).param_cell(n as usize),
            Loc::FontParams(f) => &mut e.cells_of_font_mut(f as usize).param_count,
            Loc::HyphenChar(f) => &mut e.cells_of_font_mut(f as usize).hyphen_char,
            Loc::SkewChar(f) => &mut e.cells_of_font_mut(f as usize).skew_char,
            Loc::FontExpansion(f, field) => &mut e.cells_of_font_mut(f as usize).expansion[field as usize],
            Loc::FontCharCode(f, kind, c) => e.cells_of_font_mut(f as usize).char_code_cell(kind, c),
            _ => unreachable!("{loc:?} does not hold an integer"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<i32>> {
        match loc {
            Loc::IntPar(i) => e.int_pars.get(i as usize),
            Loc::DimenPar(i) => e.dimen_pars.get(i as usize),
            Loc::Count(i) => e.counts.get(i as usize),
            Loc::Dimen(i) => e.dimens.get(i as usize),
            Loc::Cat(c) => e.cat.peek_cell(c),
            Loc::Lc(c) => e.lc.peek_cell(c),
            Loc::Uc(c) => e.uc.peek_cell(c),
            Loc::Sf(c) => e.sf.peek_cell(c),
            Loc::Math(c) => e.math.peek_cell(c),
            Loc::Del(c) => e.del.peek_cell(c),
            Loc::CurFont => Some(&e.cur_font),
            Loc::MathFont(i) => e.math_fonts.get(i as usize),
            Loc::FontDimen(f, n) => e.cells_of_font(f as usize).params.get(n as usize),
            Loc::FontParams(f) => Some(&e.cells_of_font(f as usize).param_count),
            Loc::HyphenChar(f) => Some(&e.cells_of_font(f as usize).hyphen_char),
            Loc::SkewChar(f) => Some(&e.cells_of_font(f as usize).skew_char),
            Loc::FontExpansion(f, field) => Some(&e.cells_of_font(f as usize).expansion[field as usize]),
            Loc::FontCharCode(f, kind, c) => {
                e.cells_of_font(f as usize).char_codes.get(kind as usize * 256 + c as usize)
            }
            _ => unreachable!("{loc:?} does not hold an integer"),
        }
    }
    fn default_of(e: &Eqtb, loc: Loc) -> (i32, Level) {
        let v = match loc {
            Loc::IntPar(i) => default_int_par(i as u32),
            Loc::DimenPar(i) => default_dimen_par(i as u32),
            Loc::Cat(c) => e.cat.default_for(c),
            Loc::Lc(c) => e.lc.default_for(c),
            Loc::Uc(c) => e.uc.default_for(c),
            Loc::Sf(c) => e.sf.default_for(c),
            Loc::Math(c) => e.math.default_for(c),
            Loc::Del(c) => e.del.default_for(c),
            Loc::FontDimen(f, n) => e.cells_of_font(f as usize).default_param(n as usize),
            Loc::FontParams(f) => e.cells_of_font(f as usize).loaded.params.len() as i32 - 1,
            Loc::HyphenChar(f) => e.cells_of_font(f as usize).loaded.hyphen_char,
            Loc::SkewChar(f) => e.cells_of_font(f as usize).loaded.skew_char,
            Loc::FontExpansion(f, field) => e.cells_of_font(f as usize).expansion_when_made[field as usize],
            Loc::FontCharCode(_, kind, _) => kind.default_value(),
            _ => 0,
        };
        (v, LEVEL_ONE)
    }
}

impl Slot<Glue> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<Glue> {
        match loc {
            Loc::GluePar(i) => &mut e.glue_pars[i as usize],
            Loc::Skip(i) => &mut e.skips[i as usize],
            Loc::MuSkip(i) => &mut e.muskips[i as usize],
            _ => unreachable!("{loc:?} does not hold glue"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<Glue>> {
        match loc {
            Loc::GluePar(i) => e.glue_pars.get(i as usize),
            Loc::Skip(i) => e.skips.get(i as usize),
            Loc::MuSkip(i) => e.muskips.get(i as usize),
            _ => unreachable!("{loc:?} does not hold glue"),
        }
    }
    fn default_of(_: &Eqtb, _: Loc) -> (Glue, Level) {
        (Glue::ZERO_GLUE, LEVEL_ONE)
    }
}

impl Slot<Meaning> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<Meaning> {
        match loc {
            Loc::Meaning(cs) => {
                e.ensure_cs(cs);
                &mut e.meanings[cs.0 as usize]
            }
            _ => unreachable!("{loc:?} does not hold a meaning"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<Meaning>> {
        match loc {
            Loc::Meaning(cs) => e.meanings.get(cs.0 as usize),
            _ => unreachable!("{loc:?} does not hold a meaning"),
        }
    }
    fn default_of(_: &Eqtb, _: Loc) -> (Meaning, Level) {
        (Meaning::UNDEFINED, LEVEL_ZERO)
    }
}

impl Slot<Option<TokList>> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<Option<TokList>> {
        match loc {
            Loc::ToksPar(i) => &mut e.toks_pars[i as usize],
            Loc::Toks(i) => &mut e.toks[i as usize],
            _ => unreachable!("{loc:?} does not hold a token list"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<Option<TokList>>> {
        match loc {
            Loc::ToksPar(i) => e.toks_pars.get(i as usize),
            Loc::Toks(i) => e.toks.get(i as usize),
            _ => unreachable!("{loc:?} does not hold a token list"),
        }
    }
    fn default_of(_: &Eqtb, _: Loc) -> (Option<TokList>, Level) {
        (None, LEVEL_ZERO)
    }
}

impl Slot<BoxRef> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<BoxRef> {
        match loc {
            Loc::Box(i) => &mut e.boxes[i as usize],
            _ => unreachable!("{loc:?} does not hold a box"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<BoxRef>> {
        match loc {
            Loc::Box(i) => e.boxes.get(i as usize),
            _ => unreachable!("{loc:?} does not hold a box"),
        }
    }
    fn default_of(_: &Eqtb, _: Loc) -> (BoxRef, Level) {
        (None, LEVEL_ONE)
    }
}

impl Slot<Option<ParShape>> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<Option<ParShape>> {
        match loc {
            Loc::ParShape => &mut e.par_shape,
            Loc::EtexPen(i) => &mut e.etex_pens[i as usize],
            _ => unreachable!("{loc:?} does not hold a shape"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<Option<ParShape>>> {
        match loc {
            Loc::ParShape => Some(&e.par_shape),
            Loc::EtexPen(i) => e.etex_pens.get(i as usize),
            _ => unreachable!("{loc:?} does not hold a shape"),
        }
    }
    fn default_of(_: &Eqtb, _: Loc) -> (Option<ParShape>, Level) {
        (None, LEVEL_ONE)
    }
}

impl Slot<Rc<str>> for Slots {
    fn cell(e: &mut Eqtb, loc: Loc) -> &mut Cell<Rc<str>> {
        match loc {
            Loc::FontIdText(f) => &mut e.cells_of_font_mut(f as usize).id_text,
            _ => unreachable!("{loc:?} does not hold a string"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<Rc<str>>> {
        match loc {
            Loc::FontIdText(f) => Some(&e.cells_of_font(f as usize).id_text),
            _ => unreachable!("{loc:?} does not hold a string"),
        }
    }
    fn default_of(e: &Eqtb, loc: Loc) -> (Rc<str>, Level) {
        match loc {
            Loc::FontIdText(f) => (e.cells_of_font(f as usize).loaded.id_text.clone(), LEVEL_ONE),
            _ => unreachable!("{loc:?} does not hold a string"),
        }
    }
}

impl Loc {
    fn font(self) -> Option<usize> {
        match self {
            Loc::FontDimen(f, _)
            | Loc::FontParams(f)
            | Loc::HyphenChar(f)
            | Loc::SkewChar(f)
            | Loc::FontIdText(f)
            | Loc::FontExpansion(f, _)
            | Loc::FontCharCode(f, _, _) => Some(f as usize),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct JournalEntry {
    pub loc: Loc,
    pub old: Value,
    pub level: Level,
    /// Whether the segment had read the location when it first wrote it.
    read_before: bool,
    /// Whether the end of a group has put `old` back, so that the segment leaves the
    /// location as it found it.
    undone: bool,
}

/// The journal entry of the write that a group is about to undo when it ends, if the
/// value saved is the one the segment started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedBase(u32);

impl SavedBase {
    pub const NONE: SavedBase = SavedBase(u32::MAX);
}

/// What a segment, the run between two marks, read before writing and what it wrote.
#[derive(Clone)]
pub struct SegmentRecord {
    pub reads: ReadSet,
    pub writes: Box<[Written]>,
    /// The stretched fonts it asked for, in order.
    pub stretched: Box<[u16]>,
}

/// A location a segment wrote, with the value and level it left there.
#[derive(Clone)]
pub struct Written {
    pub loc: Loc,
    pub value: Value,
    pub level: Level,
}

#[derive(Clone, Copy)]
pub struct Checkpoint {
    journal_len: usize,
    fonts: usize,
    fonts_made: usize,
    hash: H128,
}

impl Checkpoint {
    pub fn journal_len(&self) -> usize {
        self.journal_len
    }

    pub fn hash(&self) -> H128 {
        self.hash
    }
}

/// What [`State::leave`] undid, to be done again.
pub struct Left {
    entries: Vec<JournalEntry>,
    /// The values the entries' locations had, for fonts that were there already.
    values: Vec<(Value, Level)>,
    fonts: Vec<FontCells>,
    font_contents: Vec<H128>,
    fonts_made: FontsUnmade,
    kept_fonts: usize,
    segment: Option<Segment>,
}

/// The record of the segment in progress, set aside by [`State::set_record_aside`].
pub struct RecordAside {
    segment: Option<Segment>,
    open_since_start: Level,
    reads: Vec<Loc>,
    stretched: Vec<u16>,
    next_spec: u32,
    identity_numbers: IdentityNumbers,
}

impl Left {
    fn is_kept(kept_fonts: usize, e: &JournalEntry) -> bool {
        !e.undone && e.loc.font().is_none_or(|f| outlives_restore(f, kept_fonts))
    }
}

#[derive(Clone)]
pub struct State {
    pub eqtb: Eqtb,
    journal: Vec<JournalEntry>,
    epoch: u32,
    segment: Option<Segment>,
    font_contents: Vec<H128>,
    pub(crate) fonts_made: FontsMade,
    /// The numbers of the stretched fonts, by a hash of what each is made from.
    stretched_from: FxHashMap<H128, u16>,
    next_spec: u32,
    identity_numbers: IdentityNumbers,
    pub journaling: bool,
    line_number_meanings: FxHashSet<CsId>,
    /// The deepest group level that has been open ever since the segment began.
    open_since_start: Level,
}

#[derive(Clone, Copy)]
struct Segment {
    base_hash: H128,
    journal_start: usize,
    fonts_start: usize,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn term(loc: Loc, vh: u64, level: Level) -> H128 {
    h3(loc.key(), vh, level as u64)
}

fn term_unless_default<T: Val>(eqtb: &Eqtb, loc: Loc, v: &T, level: Level) -> H128
where
    Slots: Slot<T>,
{
    let (dv, dl) = <Slots as Slot<T>>::default_of(eqtb, loc);
    if v.same_value(&dv) && level == dl { H128::default() } else { term(loc, v.hash64(), level) }
}

fn cell_term<T: Val>(eqtb: &Eqtb, loc: Loc) -> H128
where
    Slots: Slot<T>,
{
    match <Slots as Slot<T>>::peek(eqtb, loc) {
        Some(c) => term_unless_default(eqtb, loc, &c.v, c.level),
        None => H128::default(),
    }
}

fn current_term(eqtb: &Eqtb, loc: Loc) -> H128 {
    match loc {
        Loc::Meaning(_) => cell_term::<Meaning>(eqtb, loc),
        Loc::GluePar(_) | Loc::Skip(_) | Loc::MuSkip(_) => cell_term::<Glue>(eqtb, loc),
        Loc::ToksPar(_) | Loc::Toks(_) => cell_term::<Option<TokList>>(eqtb, loc),
        Loc::Box(_) => cell_term::<BoxRef>(eqtb, loc),
        Loc::ParShape | Loc::EtexPen(_) => cell_term::<Option<ParShape>>(eqtb, loc),
        Loc::FontIdText(_) => cell_term::<Rc<str>>(eqtb, loc),
        _ => cell_term::<i32>(eqtb, loc),
    }
}

fn value_term(eqtb: &Eqtb, loc: Loc, v: &Value, level: Level) -> H128 {
    match v {
        Value::Int(x) => term_unless_default(eqtb, loc, x, level),
        Value::Glue(x) => term_unless_default(eqtb, loc, x, level),
        Value::Meaning(x) => term_unless_default(eqtb, loc, x, level),
        Value::Toks(x) => term_unless_default(eqtb, loc, x, level),
        Value::Box(x) => term_unless_default(eqtb, loc, x, level),
        Value::Shape(x) => term_unless_default(eqtb, loc, x, level),
        Value::Str(x) => term_unless_default(eqtb, loc, x, level),
    }
}

const FONT_LOAD_KEY: u64 = 0x666f_6e74_6c6f_6164;

fn font_load_term(f: usize, content: H128) -> H128 {
    h3(FONT_LOAD_KEY ^ content.0, f as u64, content.1)
}

impl Eqtb {
    pub fn locations(&self) -> impl Iterator<Item = Loc> + '_ {
        let registers = (0..REGISTERS as u16)
            .flat_map(|i| [Loc::Count(i), Loc::Dimen(i), Loc::Skip(i), Loc::MuSkip(i), Loc::Toks(i), Loc::Box(i)]);
        let stretched = FIRST_STRETCHED..FIRST_STRETCHED + self.stretched.len();
        let fonts = (0..self.fonts.len()).chain(stretched).flat_map(|f| self.font_locations(f));
        (0..self.meanings.len() as u32)
            .map(|i| Loc::Meaning(CsId(i)))
            .chain((0..self.int_pars.len() as u16).map(Loc::IntPar))
            .chain((0..self.dimen_pars.len() as u16).map(Loc::DimenPar))
            .chain((0..self.glue_pars.len() as u16).map(Loc::GluePar))
            .chain((0..self.toks_pars.len() as u16).map(Loc::ToksPar))
            .chain(registers)
            .chain(self.cat.allocated().map(Loc::Cat))
            .chain(self.lc.allocated().map(Loc::Lc))
            .chain(self.uc.allocated().map(Loc::Uc))
            .chain(self.sf.allocated().map(Loc::Sf))
            .chain(self.math.allocated().map(Loc::Math))
            .chain(self.del.allocated().map(Loc::Del))
            .chain([Loc::CurFont, Loc::ParShape])
            .chain((0..MATH_FONTS as u16).map(Loc::MathFont))
            .chain((0..ETEX_PENS as u16).map(Loc::EtexPen))
            .chain(fonts)
    }

    fn font_locations(&self, font: usize) -> impl Iterator<Item = Loc> + '_ {
        let (f, cells) = (font as u16, self.cells_of_font(font));
        (0..cells.params.len() as u32)
            .map(move |n| Loc::FontDimen(f, n))
            .chain([Loc::FontParams(f), Loc::HyphenChar(f), Loc::SkewChar(f), Loc::FontIdText(f)])
            .chain(FONT_EXPANSION_FIELD_ORDER.iter().map(move |&field| Loc::FontExpansion(f, field)))
            .chain(
                (0..cells.char_codes.len())
                    .map(move |i| Loc::FontCharCode(f, FONT_CHAR_CODE_KIND_ORDER[i / 256], (i % 256) as u8)),
            )
    }

    pub fn location_term(&self, loc: Loc) -> H128 {
        current_term(self, loc)
    }
}

struct Unwritten {
    level: Level,
    read: u16,
}

impl Unwritten {
    fn put<T>(&self, c: &mut Cell<T>, v: T) {
        *c = Cell { read: ReadStamp::new(self.read), ..Cell::new(v, self.level) };
    }
}

impl State {
    pub fn new() -> State {
        State {
            eqtb: Eqtb::new(),
            journal: Vec::new(),
            epoch: 0,
            segment: None,
            font_contents: vec![H128::default()],
            fonts_made: FontsMade::default(),
            stretched_from: FxHashMap::default(),
            next_spec: SpecId::FIRST_FRESH,
            identity_numbers: IdentityNumbers::default(),
            journaling: true,
            line_number_meanings: FxHashSet::default(),
            open_since_start: LEVEL_ONE,
        }
    }

    /// The control sequences whose meanings are bodies expanded from a line number,
    /// hashed as line-number state.
    pub fn line_number_meanings_hash(&self) -> H128 {
        let mut h = H128::default();
        for &cs in &self.line_number_meanings {
            let Some(c) = self.eqtb.meanings.get(cs.0 as usize) else { continue };
            if let Some(v) = c.v.line_number_hash64() {
                h ^= term(Loc::Meaning(cs), v, c.level);
            }
        }
        h
    }

    pub fn full_hash(&self) -> H128 {
        let cells = self.eqtb.locations().fold(H128::default(), |h, loc| h ^ current_term(&self.eqtb, loc));
        let fonts = self.font_contents.iter().enumerate().skip(1);
        fonts.fold(cells, |h, (f, &content)| h ^ font_load_term(f, content))
    }

    fn segment_delta(&self, seg: &Segment) -> H128 {
        let mut h = H128::default();
        for e in self.journal[seg.journal_start..].iter().filter(|e| !e.undone) {
            h ^= value_term(&self.eqtb, e.loc, &e.old, e.level) ^ current_term(&self.eqtb, e.loc);
        }
        for (f, &content) in self.font_contents.iter().enumerate().skip(seg.fonts_start.max(1)) {
            h ^= font_load_term(f, content);
        }
        h
    }

    pub fn hash(&self) -> H128 {
        match &self.segment {
            Some(seg) if self.journaling && !cfg!(feature = "no-journal") => seg.base_hash ^ self.segment_delta(seg),
            _ => self.full_hash(),
        }
    }

    pub fn identify_glue(&mut self, g: Glue) -> Glue {
        if g.spec != SpecId::ANONYMOUS {
            return g;
        }
        let spec = SpecId(self.next_spec);
        self.next_spec += 1;
        Glue { spec, ..g }
    }

    #[inline]
    pub fn write<T: Val>(&mut self, loc: Loc, mut v: T, level: Level)
    where
        Slots: Slot<T>,
    {
        bump(Counter::Assignment);
        let (epoch, stamp) = (self.epoch, self.eqtb.reads.stamp());
        v.stored_in(epoch, &mut self.identity_numbers);
        let journaling = !cfg!(feature = "no-journal") && self.journaling;
        if v.holds_line_number()
            && let Loc::Meaning(cs) = loc
        {
            self.line_number_meanings.insert(cs);
        }
        let c = <Slots as Slot<T>>::cell(&mut self.eqtb, loc);
        let old = std::mem::replace(&mut c.v, v);
        let old_level = std::mem::replace(&mut c.level, level);
        if c.epoch != epoch && journaling {
            c.epoch = epoch;
            bump(Counter::JournalPush);
            let read_before = c.read.get() == stamp || loc.font().is_some();
            c.read.set(stamp);
            self.journal.push(JournalEntry { loc, old: old.wrap(), level: old_level, read_before, undone: false });
        }
    }

    /// The journal entry the next write of `loc` will make, if it is the segment's first.
    pub fn base_to_save<T: Val>(&mut self, loc: Loc) -> SavedBase
    where
        Slots: Slot<T>,
    {
        let journaling = !cfg!(feature = "no-journal") && self.journaling;
        let first = <Slots as Slot<T>>::cell(&mut self.eqtb, loc).epoch != self.epoch;
        if first && journaling { SavedBase(self.journal.len() as u32) } else { SavedBase::NONE }
    }

    /// Puts back a value saved when a group first changed `loc`. When that was the value
    /// the segment started with, the location counts as never written, and what was read
    /// of the group's own value as never read.
    pub fn restore_saved(&mut self, loc: Loc, old: Value, level: Level, base: SavedBase) {
        let start = self.segment.map_or(usize::MAX, |s| s.journal_start);
        let at = base.0 as usize;
        if base == SavedBase::NONE || at < start {
            self.write_value(loc, old, level);
            return;
        }
        let e = &mut self.journal[at];
        debug_assert!(e.loc == loc && !e.undone);
        e.undone = true;
        e.old = Value::Int(0);
        let read = if e.read_before { self.eqtb.reads.stamp() } else { NEVER_READ };
        self.put(loc, old, level, read);
        while self.journal.len() > start && self.journal.last().is_some_and(|e| e.undone) {
            self.journal.pop();
        }
    }

    #[inline]
    pub fn note_read(&self, loc: Loc) {
        self.eqtb.note(loc);
    }

    /// Whether the group at `level` was open when the segment began. What its save stack
    /// entries hold then depends on the state before the segment.
    #[inline]
    pub fn group_outlasts_segment_start(&self, level: Level) -> bool {
        level > LEVEL_ONE && level <= self.open_since_start
    }

    pub fn level_open_since_start(&self) -> Level {
        self.open_since_start
    }

    #[inline]
    pub fn group_ended(&mut self, now: Level) {
        self.open_since_start = self.open_since_start.min(now);
    }

    /// Ends the open segment's record: the locations it read before writing them, with
    /// those of `saved`, whose starting values groups still open have on the save stack,
    /// and the locations it wrote. The next segment begins at group level `level`.
    pub fn take_record(&mut self, saved: impl Iterator<Item = (Loc, SavedBase)>, level: Level) -> SegmentRecord {
        let start = self.segment.map_or(self.journal.len(), |s| s.journal_start);
        for (loc, base) in saved {
            if base != SavedBase::NONE && base.0 as usize >= start {
                self.eqtb.reads.log(loc);
            }
        }
        let live = self.journal[start..].iter().filter(|e| !e.undone);
        let writes = live
            .map(|e| {
                let (value, level) = self.eqtb.value(e.loc);
                Written { loc: e.loc, value, level }
            })
            .collect();
        self.open_since_start = level;
        let reads = self.eqtb.take_reads();
        let stretched = self.fonts_made.take_asked_in_segment().into();
        self.start_segment();
        SegmentRecord { reads, writes, stretched }
    }

    fn start_segment(&mut self) -> Segment {
        self.start_segment_with(self.hash())
    }

    /// Begins with the hash of `cp`, a checkpoint of another state with the same values.
    /// Without it, the first checkpoint computes the hash from every location.
    pub fn start_with_hash_of(&mut self, cp: &Checkpoint) {
        debug_assert_eq!(self.hash(), cp.hash, "the two states have the same values");
        self.start_segment_with(cp.hash);
    }

    fn start_segment_with(&mut self, base_hash: H128) -> Segment {
        let segment = Segment { base_hash, journal_start: self.journal.len(), fonts_start: self.eqtb.fonts.len() };
        self.segment = Some(segment);
        self.epoch += 1;
        segment
    }

    pub fn written_in_segment(&self, loc: Loc) -> bool {
        fn epoch<T: Val>(eqtb: &Eqtb, loc: Loc) -> Option<u32>
        where
            Slots: Slot<T>,
        {
            <Slots as Slot<T>>::peek(eqtb, loc).map(|c| c.epoch)
        }
        let written = match loc {
            Loc::GluePar(_) | Loc::Skip(_) => epoch::<Glue>(&self.eqtb, loc),
            Loc::Box(_) => epoch::<BoxRef>(&self.eqtb, loc),
            _ => epoch::<i32>(&self.eqtb, loc),
        };
        written == Some(self.epoch) && self.epoch != NEVER_WRITTEN
    }

    /// The locations written since the segment began and not put back, with what they held
    /// then.
    pub fn changed_in_segment(&self) -> impl Iterator<Item = (Loc, &Value, Level)> {
        let start = self.segment.map_or(self.journal.len(), |s| s.journal_start);
        self.journal[start..].iter().filter(|e| !e.undone).map(|e| (e.loc, &e.old, e.level))
    }

    /// The locations changed since the journal was `mark` entries long, with what they
    /// held then.
    pub fn changed_since(&self, mark: usize) -> impl Iterator<Item = (Loc, (Value, Level))> {
        self.journal[mark..].iter().rev().filter(|e| !e.undone).map(|e| (e.loc, (e.old.clone(), e.level)))
    }

    /// The meanings `cs` had when the journal was as long as each of `marks` says.
    pub fn meanings_at(&self, cs: CsId, marks: &[usize]) -> Vec<Meaning> {
        let mut order: Vec<usize> = (0..marks.len()).collect();
        order.sort_unstable_by_key(|&i| std::cmp::Reverse(marks[i]));
        let mut meanings = vec![Meaning::UNDEFINED; marks.len()];
        let (mut meaning, _) = self.eqtb.value(Loc::Meaning(cs));
        let mut end = self.journal.len();
        for i in order {
            for e in self.journal[marks[i]..end].iter().rev() {
                if e.loc == Loc::Meaning(cs) && !e.undone {
                    meaning = e.old.clone();
                }
            }
            end = marks[i];
            if let Value::Meaning(m) = &meaning {
                meanings[i] = m.clone();
            }
        }
        meanings
    }

    /// Takes the locations read so far in the segment in progress, each with the hash of
    /// the value it held when the journal was `mark` entries long, and its level. Leaves
    /// out fonts loaded after the first `fonts`.
    pub fn take_values_read(&mut self, mark: usize, fonts: usize) -> Vec<(Loc, u64, Level)> {
        let mut read: FxHashSet<Loc> = FxHashSet::default();
        for loc in self.eqtb.reads.split_off(0) {
            match loc.font() {
                None => _ = read.insert(loc),
                Some(f) if f < fonts => read.extend(self.eqtb.font_locations(f)),
                Some(_) => {}
            }
        }
        read.extend((0..ALL_INT_PARS as u16).filter(|&i| reads::always_read(i as u32)).map(Loc::IntPar));
        let replaced: FxHashMap<Loc, (Value, Level)> = self.changed_since(mark).collect();
        let before = |loc: Loc| replaced.get(&loc).cloned().unwrap_or_else(|| self.eqtb.value(loc));
        let hashed = |loc: Loc| {
            let (value, level) = before(loc);
            (loc, value.exact_hash64(), level)
        };
        read.into_iter().map(hashed).collect()
    }

    /// Whether every location holds the value and level that [`State::take_values_read`]
    /// gave for it.
    pub fn holds_values(&self, values: &[(Loc, u64, Level)]) -> bool {
        values.iter().all(|&(loc, hash, level)| {
            self.held(loc).is_some_and(|(now, level_now)| level_now == level && now.exact_hash64() == hash)
        })
    }

    /// Whether `loc` holds this very value at this level, asked without reading it.
    pub fn holds(&self, loc: Loc, value: &Value, level: Level) -> bool {
        self.held(loc).is_some_and(|(now, level_now)| level_now == level && now.same(value))
    }

    /// What the hash of the state changes by if `loc` holds `value` at `level` instead of
    /// what it holds now.
    pub fn hash_change(&self, loc: Loc, value: &Value, level: Level) -> H128 {
        current_term(&self.eqtb, loc) ^ value_term(&self.eqtb, loc, value, level)
    }

    /// What `loc` holds, asked without reading it, or `None` for a font not loaded.
    pub fn held(&self, loc: Loc) -> Option<(Value, Level)> {
        loc.font().is_none_or(|f| self.eqtb.has_font(f)).then(|| self.eqtb.value(loc))
    }

    /// The number of the current epoch. It never goes back.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn reads_so_far(&self) -> usize {
        self.eqtb.reads.logged()
    }

    /// Takes back the reads logged since `reads_so_far` returned `mark`.
    pub fn forget_reads_since(&mut self, mark: usize) {
        self.take_reads_since(mark);
    }

    /// Takes the reads logged since `reads_so_far` returned `mark` out of the segment's
    /// record.
    pub fn take_reads_since(&mut self, mark: usize) -> Vec<Loc> {
        let taken = self.eqtb.reads.split_off(mark);
        for &loc in &taken {
            self.eqtb.set_stamp(loc, NEVER_READ);
        }
        taken
    }

    /// Takes back the last read logged if it is one of `loc` made since `reads_so_far`
    /// returned `mark`: fetching a token looks up its meaning, which naming it as the
    /// target of an assignment does not use.
    pub fn forget_last_read(&mut self, loc: Loc, mark: usize) {
        let logged = self.eqtb.reads.logged();
        if logged > mark && self.eqtb.reads.last() == Some(loc) {
            self.forget_reads_since(logged - 1);
        }
    }

    pub fn font_contents(&self) -> &[H128] {
        &self.font_contents
    }

    /// Forgets the reads noted so far, as when a run restarts from a checkpoint at group
    /// level `level`.
    pub fn discard_record(&mut self, level: Level) {
        self.eqtb.take_reads();
        self.fonts_made.take_asked_in_segment();
        self.open_since_start = level;
        self.start_segment();
    }

    pub fn checkpoint(&mut self) -> Checkpoint {
        let Segment { base_hash, journal_start, fonts_start } = self.start_segment();
        Checkpoint {
            journal_len: journal_start,
            fonts: fonts_start,
            fonts_made: self.fonts_made.len(),
            hash: base_hash,
        }
    }

    pub fn restore(&mut self, cp: &Checkpoint) {
        assert!(
            !cfg!(feature = "no-journal") && self.journaling,
            "restoring a checkpoint needs the undo journal, which is off (runtime switch or the no-journal feature)"
        );
        assert!(
            cp.journal_len <= self.journal.len(),
            "this checkpoint lies after the journal's end: restoring an earlier checkpoint invalidated it"
        );
        while self.journal.len() > cp.journal_len {
            let JournalEntry { loc, old, level, undone, .. } = self.journal.pop().unwrap();
            if !undone && loc.font().is_none_or(|f| outlives_restore(f, cp.fonts)) {
                self.put(loc, old, level, NEVER_READ);
            }
        }
        self.eqtb.fonts.truncate(cp.fonts);
        self.font_contents.truncate(cp.fonts);
        self.fonts_made.truncate(cp.fonts_made);
        self.epoch += 1;
        self.segment = Some(Segment { base_hash: cp.hash, journal_start: cp.journal_len, fonts_start: cp.fonts });
    }

    /// Goes to the state of `cp` like a restore, but keeps what that undoes for
    /// [`State::come_back`].
    pub fn leave(&mut self, cp: &Checkpoint) -> Left {
        assert!(cp.journal_len <= self.journal.len(), "only a checkpoint before the present state can be visited");
        let entries = self.journal.split_off(cp.journal_len);
        let mut values = Vec::with_capacity(entries.len());
        for e in entries.iter().rev().filter(|e| Left::is_kept(cp.fonts, e)) {
            values.push(self.eqtb.value(e.loc));
            self.put(e.loc, e.old.clone(), e.level, NEVER_READ);
        }
        let fonts = self.eqtb.fonts.split_off(cp.fonts);
        let font_contents = self.font_contents.split_off(cp.fonts);
        let fonts_made = self.fonts_made.split_off(cp.fonts_made);
        self.epoch += 1;
        let segment =
            self.segment.replace(Segment { base_hash: cp.hash, journal_start: cp.journal_len, fonts_start: cp.fonts });
        Left { entries, values, fonts, font_contents, fonts_made, kept_fonts: cp.fonts, segment }
    }

    /// Returns from the state [`State::leave`] went to, which must have been restored,
    /// to the one it was called in.
    pub fn come_back(&mut self, left: Left) {
        let kept = left.entries.iter().filter(|e| Left::is_kept(left.kept_fonts, e));
        for (e, (value, level)) in kept.zip(left.values.into_iter().rev()) {
            self.put(e.loc, value, level, NEVER_READ);
        }
        self.journal.extend(left.entries);
        self.eqtb.fonts.extend(left.fonts);
        self.font_contents.extend(left.font_contents);
        self.fonts_made.make_again(left.fonts_made);
        self.epoch += 1;
        self.segment = left.segment;
    }

    /// Takes out the record of the segment in progress, so that nothing done before
    /// [`State::take_record_back`] counts as done in it.
    pub fn set_record_aside(&mut self) -> RecordAside {
        let aside = RecordAside {
            segment: self.segment,
            open_since_start: self.open_since_start,
            reads: self.eqtb.reads.split_off(0),
            stretched: self.fonts_made.take_asked_in_segment(),
            next_spec: self.next_spec,
            identity_numbers: std::mem::take(&mut self.identity_numbers),
        };
        self.eqtb.take_reads();
        self.start_segment();
        aside
    }

    /// Goes on with the segment whose record `aside` is, in the state it was taken out in.
    pub fn take_record_back(&mut self, aside: RecordAside) {
        self.eqtb.take_reads();
        self.epoch += 1;
        self.segment = aside.segment;
        self.open_since_start = aside.open_since_start;
        self.next_spec = aside.next_spec;
        self.identity_numbers = aside.identity_numbers;
        let stamp = self.eqtb.reads.stamp();
        for &loc in &aside.reads {
            self.eqtb.set_stamp(loc, stamp);
        }
        self.eqtb.reads.resume(aside.reads);
        self.fonts_made.take_back_asked(aside.stretched);
        let start = self.segment.map_or(self.journal.len(), |s| s.journal_start);
        for e in self.journal[start..].iter().filter(|e| !e.undone) {
            self.eqtb.set_written(e, self.epoch, stamp);
        }
    }

    pub fn font_count(&self) -> usize {
        self.eqtb.fonts.len()
    }

    /// Adds a font that begins with the values in `loaded`. `content` is a hash of
    /// everything else that tells it from other fonts.
    pub fn load_font(&mut self, loaded: FontDefaults, content: H128) -> usize {
        let f = self.eqtb.fonts.len();
        let content = loaded.hash_with(content);
        self.eqtb.fonts.push(FontCells::new(loaded, &[(FontExpansionField::CodesOf, f as i32)]));
        self.font_contents.push(content);
        f
    }

    pub(crate) fn stretched_font(&self, made_from: H128) -> Option<usize> {
        self.stretched_from.get(&made_from).map(|&k| k as usize)
    }

    pub(crate) fn truncate_stretched_fonts(&mut self, len: usize) {
        self.eqtb.stretched.truncate(len);
        self.stretched_from.retain(|_, k| (*k as usize) < FIRST_STRETCHED + len);
    }

    pub(crate) fn add_stretched_font(
        &mut self,
        made_from: H128,
        copied: FontDefaults,
        expansion: &[(FontExpansionField, i32)],
    ) -> usize {
        let k = FIRST_STRETCHED + self.eqtb.stretched.len();
        self.stretched_from
            .insert(made_from, u16::try_from(k).expect("a run is given room for the fonts it stretches"));
        self.eqtb.stretched.push(FontCells::new(copied, expansion));
        k
    }

    /// Notes that the font just loaded was changed into another one, told by `change`.
    pub fn change_font_content(&mut self, f: usize, change: H128) {
        let H128(a, b) = self.font_contents[f];
        self.font_contents[f] = h3(a ^ change.0, b, change.1);
    }

    /// Drops the undo journal and the segment it belongs to, as a format does: an engine
    /// started from it never restores past its start.
    pub fn forget_journal(&mut self) {
        self.journal = Vec::new();
        self.segment = None;
    }

    pub fn journal_len(&self) -> usize {
        self.journal.len()
    }

    pub fn journal(&self) -> &[JournalEntry] {
        &self.journal
    }

    pub fn journal_capacity_bytes(&self) -> usize {
        self.journal.capacity() * std::mem::size_of::<JournalEntry>()
    }

    /// Puts back a value as if `loc` had not been written since, with the stamp `read`.
    fn put(&mut self, loc: Loc, v: Value, level: Level, read: u16) {
        let set = Unwritten { level, read };
        match v {
            Value::Int(x) => set.put(<Slots as Slot<i32>>::cell(&mut self.eqtb, loc), x),
            Value::Glue(x) => set.put(<Slots as Slot<Glue>>::cell(&mut self.eqtb, loc), x),
            Value::Meaning(x) => set.put(<Slots as Slot<Meaning>>::cell(&mut self.eqtb, loc), x),
            Value::Toks(x) => set.put(<Slots as Slot<Option<TokList>>>::cell(&mut self.eqtb, loc), x),
            Value::Box(x) => set.put(<Slots as Slot<BoxRef>>::cell(&mut self.eqtb, loc), x),
            Value::Shape(x) => set.put(<Slots as Slot<Option<ParShape>>>::cell(&mut self.eqtb, loc), x),
            Value::Str(x) => set.put(<Slots as Slot<Rc<str>>>::cell(&mut self.eqtb, loc), x),
        }
    }

    pub fn write_value(&mut self, loc: Loc, v: Value, level: Level) {
        match v {
            Value::Int(x) => self.write(loc, x, level),
            Value::Glue(x) => self.write(loc, x, level),
            Value::Meaning(x) => self.write(loc, x, level),
            Value::Toks(x) => self.write(loc, x, level),
            Value::Box(x) => self.write(loc, x, level),
            Value::Shape(x) => self.write(loc, x, level),
            Value::Str(x) => self.write(loc, x, level),
        }
    }

    pub fn read_value(&self, loc: Loc) -> (Value, Level) {
        self.note_read(loc);
        self.eqtb.value(loc)
    }

    /// The value and level a group saves before it changes `loc`, which is no read: the
    /// end of the group puts them back.
    pub fn value_to_save(&self, loc: Loc) -> (Value, Level) {
        self.eqtb.value(loc)
    }

    pub fn level_when_group_ends(&self, loc: Loc) -> Level {
        self.eqtb.value(loc).1
    }

    /// Whether assigning `v` to `loc` would leave its value the same, and the level there.
    pub fn compare_with<T: Val>(&self, loc: Loc, v: &T) -> (bool, Level)
    where
        Slots: Slot<T>,
    {
        match <Slots as Slot<T>>::peek(&self.eqtb, loc) {
            Some(c) => (c.v.same(v), c.level),
            None => {
                let (default, level) = <Slots as Slot<T>>::default_of(&self.eqtb, loc);
                (default.same(v), level)
            }
        }
    }
}

impl Eqtb {
    fn take_reads(&mut self) -> ReadSet {
        let (reads, stamps_exhausted) = self.reads.take();
        if stamps_exhausted {
            self.reset_stamps();
        }
        reads
    }

    fn reset_stamps(&mut self) {
        fn reset<'a, T: 'a>(cells: impl IntoIterator<Item = &'a mut Cell<T>>) {
            cells.into_iter().for_each(|c| c.read.set(NEVER_READ));
        }
        reset(&mut self.meanings);
        reset(&mut self.toks_pars);
        reset(&mut self.toks);
        reset(&mut self.boxes);
        reset(&mut self.etex_pens);
        reset([&mut self.par_shape]);
        for cells in [&mut self.glue_pars, &mut self.skips, &mut self.muskips] {
            reset(cells);
        }
        for cells in
            [&mut self.int_pars, &mut self.dimen_pars, &mut self.counts, &mut self.dimens, &mut self.math_fonts]
        {
            reset(cells);
        }
        reset([&mut self.cur_font]);
        for table in [&mut self.cat, &mut self.lc, &mut self.uc, &mut self.sf, &mut self.math, &mut self.del] {
            table.pages.iter_mut().flatten().for_each(|page| reset(page.iter_mut()));
        }
        self.fonts.iter().chain(&self.stretched).for_each(|f| f.read.set(NEVER_READ));
    }

    fn stamp(&self, loc: Loc) -> Option<&ReadStamp> {
        fn at<'a, T: Val + 'a>(eqtb: &'a Eqtb, loc: Loc) -> Option<&'a ReadStamp>
        where
            Slots: Slot<T>,
        {
            <Slots as Slot<T>>::peek(eqtb, loc).map(|c| &c.read)
        }
        match loc {
            Loc::Meaning(_) => at::<Meaning>(self, loc),
            Loc::GluePar(_) | Loc::Skip(_) | Loc::MuSkip(_) => at::<Glue>(self, loc),
            Loc::ToksPar(_) | Loc::Toks(_) => at::<Option<TokList>>(self, loc),
            Loc::Box(_) => at::<BoxRef>(self, loc),
            Loc::ParShape | Loc::EtexPen(_) => at::<Option<ParShape>>(self, loc),
            _ => match loc.font() {
                Some(f) => Some(&self.cells_of_font(f).read),
                None => at::<i32>(self, loc),
            },
        }
    }

    fn note(&self, loc: Loc) {
        match self.stamp(loc) {
            Some(read) => self.reads.note(read, loc),
            None => self.reads.log(loc),
        }
    }

    fn set_stamp(&self, loc: Loc, stamp: u16) {
        if let Some(read) = self.stamp(loc) {
            read.set(stamp);
        }
    }

    /// Marks the location of the journal entry `e` as written in `epoch`.
    fn set_written(&mut self, e: &JournalEntry, epoch: u32, stamp: u16) {
        fn set<T: Val>(eqtb: &mut Eqtb, loc: Loc, epoch: u32, stamp: u16)
        where
            Slots: Slot<T>,
        {
            let c = <Slots as Slot<T>>::cell(eqtb, loc);
            c.epoch = epoch;
            c.read.set(stamp);
        }
        match e.old {
            Value::Int(_) => set::<i32>(self, e.loc, epoch, stamp),
            Value::Glue(_) => set::<Glue>(self, e.loc, epoch, stamp),
            Value::Meaning(_) => set::<Meaning>(self, e.loc, epoch, stamp),
            Value::Toks(_) => set::<Option<TokList>>(self, e.loc, epoch, stamp),
            Value::Box(_) => set::<BoxRef>(self, e.loc, epoch, stamp),
            Value::Shape(_) => set::<Option<ParShape>>(self, e.loc, epoch, stamp),
            Value::Str(_) => set::<Rc<str>>(self, e.loc, epoch, stamp),
        }
    }

    /// The value and level at `loc`, without noting that it was read.
    fn value(&self, loc: Loc) -> (Value, Level) {
        fn at<T: Val>(eqtb: &Eqtb, loc: Loc) -> (Value, Level)
        where
            Slots: Slot<T>,
        {
            match <Slots as Slot<T>>::peek(eqtb, loc) {
                Some(c) => (c.v.clone().wrap(), c.level),
                None => {
                    let (v, level) = <Slots as Slot<T>>::default_of(eqtb, loc);
                    (v.wrap(), level)
                }
            }
        }
        match loc {
            Loc::Meaning(_) => at::<Meaning>(self, loc),
            Loc::GluePar(_) | Loc::Skip(_) | Loc::MuSkip(_) => at::<Glue>(self, loc),
            Loc::ToksPar(_) | Loc::Toks(_) => at::<Option<TokList>>(self, loc),
            Loc::Box(_) => at::<BoxRef>(self, loc),
            Loc::ParShape | Loc::EtexPen(_) => at::<Option<ParShape>>(self, loc),
            Loc::FontIdText(_) => at::<Rc<str>>(self, loc),
            _ => at::<i32>(self, loc),
        }
    }
}

#[cfg(all(test, not(feature = "no-journal")))]
mod tests {
    use super::*;

    #[test]
    fn hash_returns_to_baseline_after_undo() {
        let mut s = State::new();
        let h0 = s.hash();
        let cp = s.checkpoint();
        s.write(Loc::Count(3), 7, LEVEL_ONE);
        s.write(Loc::Count(3), 9, LEVEL_ONE);
        s.write(Loc::Cat(0x4e00), 11, LEVEL_ONE);
        assert_ne!(s.hash(), h0);
        assert_eq!(s.journal_len(), 2);
        s.restore(&cp);
        assert_eq!(s.hash(), h0);
        assert_eq!(s.eqtb.counts[3].v, 0);
        assert_eq!(s.eqtb.cat(0x4e00), 12);
    }

    #[test]
    fn same_state_by_different_paths_hashes_equal() {
        let mut a = State::new();
        let mut b = State::new();
        a.write(Loc::Count(1), 5, LEVEL_ONE);
        a.write(Loc::Count(2), 6, LEVEL_ONE);
        b.write(Loc::Count(2), 1, LEVEL_ONE);
        b.write(Loc::Count(2), 6, LEVEL_ONE);
        b.write(Loc::Count(1), 5, LEVEL_ONE);
        assert_eq!(a.hash(), b.hash());
        b.write(Loc::Count(1), 0, LEVEL_ONE);
        a.write(Loc::Count(1), 0, LEVEL_ONE);
        assert_eq!(a.hash(), b.hash());
    }

    fn cmr_like() -> FontDefaults {
        FontDefaults {
            params: vec![0, 0, 20, 10, 5, 30, 60, 5].into(),
            hyphen_char: 45,
            skew_char: -1,
            id_text: "".into(),
        }
    }

    #[test]
    fn restore_unloads_fonts_and_undoes_font_cells() {
        let mut s = State::new();
        let h0 = s.hash();
        let before_load = s.checkpoint();
        let f = s.load_font(cmr_like(), H128(1, 2));
        assert_eq!(f, 1);
        let loaded = s.hash();
        assert_ne!(loaded, h0);
        s.write(Loc::FontDimen(1, 2), 99, LEVEL_ONE);
        s.write(Loc::FontParams(1), 9, LEVEL_ONE);
        s.write(Loc::FontDimen(1, 8), 0, LEVEL_ONE);
        s.write(Loc::FontDimen(1, 9), 5, LEVEL_ONE);
        s.write(Loc::HyphenChar(0), 7, LEVEL_ONE);
        s.write(Loc::FontIdText(1), Rc::from("x"), LEVEL_ONE);
        let after_writes = s.checkpoint();
        let written = s.hash();
        s.write(Loc::FontDimen(1, 2), 100, LEVEL_ONE);
        s.load_font(cmr_like(), H128(3, 4));
        s.write(Loc::SkewChar(2), 3, LEVEL_ONE);
        s.restore(&after_writes);
        assert_eq!(s.font_count(), 2);
        assert_eq!(s.hash(), written);
        assert_eq!(s.eqtb.fonts[1].param(2), 99);
        assert_eq!(s.eqtb.fonts[1].param(9), 5);
        s.restore(&before_load);
        assert_eq!(s.font_count(), 1);
        assert_eq!(s.hash(), h0);
        assert_eq!(s.eqtb.fonts[0].hyphen_char.v, 45);
        s.load_font(cmr_like(), H128(1, 2));
        assert_eq!(s.hash(), loaded);
        assert_eq!(s.eqtb.fonts[1].param(9), 0);
        assert_eq!(s.eqtb.fonts[1].param(2), 20);
    }

    #[test]
    fn font_cells_returned_to_their_loaded_values_hash_as_loaded() {
        let mut s = State::new();
        s.load_font(cmr_like(), H128(5, 6));
        let loaded = s.hash();
        s.write(Loc::FontDimen(1, 6), 1, LEVEL_ONE);
        s.write(Loc::FontIdText(1), Rc::from("y"), LEVEL_ONE);
        assert_ne!(s.hash(), loaded);
        s.write(Loc::FontDimen(1, 6), 60, LEVEL_ONE);
        s.write(Loc::FontIdText(1), Rc::from(""), LEVEL_ONE);
        assert_eq!(s.hash(), loaded);
    }
}

mod saved {
    use super::*;
    use crate::fmtfile::{Load, LoadError, Loaded, Reader, Save, Writer};

    impl Save for ReadStamp {
        fn save(&self, _: &mut Writer) {}
    }

    impl Load for ReadStamp {
        fn load(_: &mut Reader) -> Loaded<ReadStamp> {
            Ok(ReadStamp::default())
        }
    }

    impl Save for SpecId {
        fn save(&self, w: &mut Writer) {
            self.0.save(w);
        }
    }

    impl Load for SpecId {
        fn load(r: &mut Reader) -> Loaded<SpecId> {
            Ok(SpecId(r.load()?))
        }
    }

    crate::saved_fields!(Glue { width, stretch, shrink, stretch_order, shrink_order, spec });

    impl Save for MacroRef {
        fn save(&self, w: &mut Writer) {
            w.shared(&self.mac, |w| (*self.mac).save(w));
        }
    }

    impl Load for MacroRef {
        fn load(r: &mut Reader) -> Loaded<MacroRef> {
            let mac: Rc<Macro> = r.shared(|r| Ok(Rc::new(r.load::<Macro>()?)))?;
            Ok(MacroRef { cmd: mac.cmd(), born: 1, mac })
        }
    }

    impl Save for Meaning {
        fn save(&self, w: &mut Writer) {
            match self {
                Meaning::Simple(c, v) => {
                    false.save(w);
                    c.save(w);
                    v.save(w);
                }
                Meaning::Macro(m) => {
                    true.save(w);
                    m.save(w);
                }
            }
        }
    }

    impl Load for Meaning {
        fn load(r: &mut Reader) -> Loaded<Meaning> {
            Ok(if r.load::<bool>()? { Meaning::Macro(r.load()?) } else { Meaning::Simple(r.load()?, r.load()?) })
        }
    }

    impl Save for ParShape {
        fn save(&self, w: &mut Writer) {
            self.0.save(w);
        }
    }

    impl Load for ParShape {
        fn load(r: &mut Reader) -> Loaded<ParShape> {
            Ok(ParShape(r.load()?))
        }
    }

    impl<T: Save> Save for Cell<T> {
        fn save(&self, w: &mut Writer) {
            self.v.save(w);
            self.level.save(w);
            self.epoch.save(w);
        }
    }

    impl<T: Load> Load for Cell<T> {
        fn load(r: &mut Reader) -> Loaded<Cell<T>> {
            Ok(Cell { v: r.load()?, level: r.load()?, read: ReadStamp::default(), epoch: r.load()? })
        }
    }

    impl<T: Save> Save for CharTable<T> {
        fn save(&self, w: &mut Writer) {
            let pages: Vec<(usize, &[Cell<T>])> =
                self.pages.iter().enumerate().filter_map(|(i, p)| Some((i, &p.as_ref()?[..]))).collect();
            pages.len().save(w);
            for (i, cells) in pages {
                i.save(w);
                cells.save(w);
            }
        }
    }

    impl<T: Load + Clone> CharTable<T> {
        /// Replaces the pages of a fresh table, which knows its defaults, with saved ones.
        fn load_pages(&mut self, r: &mut Reader) -> Loaded<()> {
            self.pages.iter_mut().for_each(|p| *p = None);
            let n: usize = r.load()?;
            for _ in 0..n {
                let i: usize = r.load()?;
                let cells: Box<[Cell<T>]> = r.load()?;
                if cells.len() != PAGE {
                    return Err(LoadError::Invalid("character table page"));
                }
                *self.pages.get_mut(i).ok_or(LoadError::Invalid("character table page"))? = Some(cells);
            }
            Ok(())
        }
    }

    crate::saved_fields!(FontDefaults { params, hyphen_char, skew_char, id_text });
    crate::saved_fields!(FontCells {
        params,
        param_count,
        hyphen_char,
        skew_char,
        id_text,
        expansion,
        char_codes,
        loaded,
        expansion_when_made,
        read
    });

    impl Save for Eqtb {
        fn save(&self, w: &mut Writer) {
            w.save(&self.meanings);
            w.save(&self.int_pars);
            w.save(&self.dimen_pars);
            w.save(&self.glue_pars);
            w.save(&self.toks_pars);
            w.save(&self.counts);
            w.save(&self.dimens);
            w.save(&self.skips);
            w.save(&self.muskips);
            w.save(&self.toks);
            w.save(&self.boxes);
            for t in [&self.cat, &self.lc, &self.uc, &self.sf, &self.math, &self.del] {
                w.save(t);
            }
            w.save(&self.cur_font);
            w.save(&self.math_fonts);
            w.save(&self.par_shape);
            w.save(&self.etex_pens);
            w.save(&self.fonts);
            w.save(&self.stretched);
        }
    }

    impl Load for Eqtb {
        fn load(r: &mut Reader) -> Loaded<Eqtb> {
            let mut e = Eqtb::new();
            e.meanings = r.load()?;
            e.int_pars = r.load()?;
            e.dimen_pars = r.load()?;
            e.glue_pars = r.load()?;
            e.toks_pars = r.load()?;
            e.counts = r.load()?;
            e.dimens = r.load()?;
            e.skips = r.load()?;
            e.muskips = r.load()?;
            e.toks = r.load()?;
            e.boxes = r.load()?;
            for t in [&mut e.cat, &mut e.lc, &mut e.uc, &mut e.sf, &mut e.math, &mut e.del] {
                t.load_pages(r)?;
            }
            e.cur_font = r.load()?;
            e.math_fonts = r.load()?;
            e.par_shape = r.load()?;
            e.etex_pens = r.load()?;
            e.fonts = r.load()?;
            e.stretched = r.load()?;
            Ok(e)
        }
    }

    impl Save for State {
        fn save(&self, w: &mut Writer) {
            if !self.journal.is_empty() || self.segment.is_some() {
                w.refuse("an undo journal");
            }
            w.save(&self.eqtb);
            w.save(&self.epoch);
            w.save(&self.font_contents);
            w.save(&self.fonts_made);
            let mut stretched_from: Vec<(H128, u16)> = self.stretched_from.iter().map(|(&h, &k)| (h, k)).collect();
            stretched_from.sort_unstable_by_key(|&(_, k)| k);
            w.save(&stretched_from);
            w.save(&self.next_spec);
            w.save(&self.journaling);
            let mut line_number_meanings: Vec<CsId> = self.line_number_meanings.iter().copied().collect();
            line_number_meanings.sort_unstable_by_key(|cs| cs.0);
            w.save(&line_number_meanings);
        }
    }

    impl Load for State {
        fn load(r: &mut Reader) -> Loaded<State> {
            Ok(State {
                eqtb: r.load()?,
                journal: Vec::new(),
                epoch: r.load()?,
                segment: None,
                font_contents: r.load()?,
                fonts_made: r.load()?,
                stretched_from: r.load::<Vec<(H128, u16)>>()?.into_iter().collect(),
                next_spec: r.load()?,
                identity_numbers: IdentityNumbers::default(),
                journaling: r.load()?,
                line_number_meanings: r.load::<Vec<CsId>>()?.into_iter().collect(),
                open_since_start: LEVEL_ONE,
            })
        }
    }
}
