use crate::cmd::Cmd;
use crate::codes::{DIMEN_PARS, GLUE_PARS, INT_PARS};
use crate::hash::{H128, h2, h3};
use crate::node::BoxRef;
use crate::stats::{Counter, bump};
use crate::token::{CsId, Macro, TokList};
use rustc_hash::FxHasher;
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
    mac: Rc<Macro>,
}

impl MacroRef {
    pub fn rc(&self) -> &Rc<Macro> {
        &self.mac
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
        Meaning::Macro(MacroRef { cmd: mac.cmd(), mac: Rc::new(mac) })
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
            (Meaning::Macro(a), Meaning::Macro(b)) => Rc::ptr_eq(&a.mac, &b.mac),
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
}

#[derive(Clone)]
pub struct Cell<T> {
    pub v: T,
    pub level: Level,
    epoch: u32,
}

impl<T> Cell<T> {
    const fn new(v: T, level: Level) -> Cell<T> {
        Cell { v, level, epoch: 0 }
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

    #[inline]
    pub fn get(&self, c: u32) -> T {
        match &self.pages[(c as usize) / PAGE] {
            Some(p) => p[(c as usize) % PAGE].v.clone(),
            None => (self.default)(c),
        }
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

const FONT_EXPANSION_FIELDS: usize = 8;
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

#[derive(Clone)]
pub struct Eqtb {
    pub meanings: Vec<Cell<Meaning>>,
    pub int_pars: Vec<Cell<i32>>,
    pub dimen_pars: Vec<Cell<i32>>,
    pub glue_pars: Vec<Cell<Glue>>,
    pub toks_pars: Vec<Cell<Option<TokList>>>,
    pub counts: Vec<Cell<i32>>,
    pub dimens: Vec<Cell<i32>>,
    pub skips: Vec<Cell<Glue>>,
    pub muskips: Vec<Cell<Glue>>,
    pub toks: Vec<Cell<Option<TokList>>>,
    pub boxes: Vec<Cell<BoxRef>>,
    pub cat: CharTable<i32>,
    pub lc: CharTable<i32>,
    pub uc: CharTable<i32>,
    pub sf: CharTable<i32>,
    pub math: CharTable<i32>,
    pub del: CharTable<i32>,
    pub cur_font: Cell<i32>,
    pub math_fonts: Vec<Cell<i32>>,
    pub par_shape: Cell<Option<ParShape>>,
    pub etex_pens: Vec<Cell<Option<ParShape>>>,
    pub fonts: Vec<FontCells>,
}

#[derive(Clone)]
pub struct FontCells {
    pub params: Vec<Cell<i32>>,
    pub param_count: Cell<i32>,
    pub hyphen_char: Cell<i32>,
    pub skew_char: Cell<i32>,
    pub id_text: Cell<Rc<str>>,
    expansion: [Cell<i32>; FONT_EXPANSION_FIELDS],
    char_codes: Vec<Cell<i32>>,
    loaded: FontDefaults,
}

#[derive(Clone)]
pub struct FontDefaults {
    pub params: Rc<[i32]>,
    pub hyphen_char: i32,
    pub skew_char: i32,
    pub id_text: Rc<str>,
}

impl FontCells {
    pub fn new(loaded: FontDefaults) -> FontCells {
        FontCells {
            params: loaded.params.iter().map(|&v| Cell::new(v, LEVEL_ONE)).collect(),
            param_count: Cell::new(loaded.params.len() as i32 - 1, LEVEL_ONE),
            hyphen_char: Cell::new(loaded.hyphen_char, LEVEL_ONE),
            skew_char: Cell::new(loaded.skew_char, LEVEL_ONE),
            id_text: Cell::new(loaded.id_text.clone(), LEVEL_ONE),
            expansion: std::array::from_fn(|_| Cell::new(0, LEVEL_ONE)),
            char_codes: Vec::new(),
            loaded,
        }
    }

    pub fn expansion(&self, field: FontExpansionField) -> i32 {
        self.expansion[field as usize].v
    }

    pub fn char_code(&self, kind: FontCharCodeKind, c: u8) -> i32 {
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

    pub fn param(&self, n: usize) -> i32 {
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
            fonts: vec![FontCells::new(null_font_defaults())],
        }
    }

    pub fn ensure_cs(&mut self, cs: CsId) {
        let n = cs.0 as usize + 1;
        if self.meanings.len() < n {
            self.meanings.resize_with(n, || Cell::new(Meaning::UNDEFINED, LEVEL_ZERO));
        }
    }

    #[inline]
    pub fn meaning(&self, cs: CsId) -> &Meaning {
        match self.meanings.get(cs.0 as usize) {
            Some(c) => &c.v,
            None => &Meaning::UNDEFINED,
        }
    }

    #[inline]
    pub fn meaning_level(&self, cs: CsId) -> Level {
        self.meanings.get(cs.0 as usize).map_or(LEVEL_ZERO, |c| c.level)
    }

    #[inline]
    pub fn int(&self, code: u32) -> i32 {
        self.int_pars[code as usize].v
    }

    #[inline]
    pub fn dimen(&self, code: u32) -> i32 {
        self.dimen_pars[code as usize].v
    }

    #[inline]
    pub fn glue(&self, code: u32) -> Glue {
        self.glue_pars[code as usize].v
    }

    #[inline]
    pub fn cat(&self, c: u32) -> i32 {
        self.cat.get(c)
    }
}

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
            Loc::FontDimen(f, n) => e.fonts[f as usize].param_cell(n as usize),
            Loc::FontParams(f) => &mut e.fonts[f as usize].param_count,
            Loc::HyphenChar(f) => &mut e.fonts[f as usize].hyphen_char,
            Loc::SkewChar(f) => &mut e.fonts[f as usize].skew_char,
            Loc::FontExpansion(f, field) => &mut e.fonts[f as usize].expansion[field as usize],
            Loc::FontCharCode(f, kind, c) => e.fonts[f as usize].char_code_cell(kind, c),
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
            Loc::FontDimen(f, n) => e.fonts[f as usize].params.get(n as usize),
            Loc::FontParams(f) => Some(&e.fonts[f as usize].param_count),
            Loc::HyphenChar(f) => Some(&e.fonts[f as usize].hyphen_char),
            Loc::SkewChar(f) => Some(&e.fonts[f as usize].skew_char),
            Loc::FontExpansion(f, field) => Some(&e.fonts[f as usize].expansion[field as usize]),
            Loc::FontCharCode(f, kind, c) => e.fonts[f as usize].char_codes.get(kind as usize * 256 + c as usize),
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
            Loc::FontDimen(f, n) => e.fonts[f as usize].default_param(n as usize),
            Loc::FontParams(f) => e.fonts[f as usize].loaded.params.len() as i32 - 1,
            Loc::HyphenChar(f) => e.fonts[f as usize].loaded.hyphen_char,
            Loc::SkewChar(f) => e.fonts[f as usize].loaded.skew_char,
            Loc::FontExpansion(f, FontExpansionField::CodesOf) => f as i32,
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
            Loc::FontIdText(f) => &mut e.fonts[f as usize].id_text,
            _ => unreachable!("{loc:?} does not hold a string"),
        }
    }
    fn peek(e: &Eqtb, loc: Loc) -> Option<&Cell<Rc<str>>> {
        match loc {
            Loc::FontIdText(f) => Some(&e.fonts[f as usize].id_text),
            _ => unreachable!("{loc:?} does not hold a string"),
        }
    }
    fn default_of(e: &Eqtb, loc: Loc) -> (Rc<str>, Level) {
        match loc {
            Loc::FontIdText(f) => (e.fonts[f as usize].loaded.id_text.clone(), LEVEL_ONE),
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
}

#[derive(Clone, Copy)]
pub struct Checkpoint {
    journal_len: usize,
    fonts: usize,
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
    kept_fonts: usize,
    segment: Option<Segment>,
}

impl Left {
    fn is_kept(kept_fonts: usize, e: &JournalEntry) -> bool {
        e.loc.font().is_none_or(|f| f < kept_fonts)
    }
}

#[derive(Clone)]
pub struct State {
    pub eqtb: Eqtb,
    journal: Vec<JournalEntry>,
    epoch: u32,
    segment: Option<Segment>,
    font_contents: Vec<H128>,
    next_spec: u32,
    pub journaling: bool,
    line_number_meanings: rustc_hash::FxHashSet<CsId>,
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
        let fonts = self.fonts.iter().enumerate().flat_map(|(f, cells)| {
            let f = f as u16;
            (0..cells.params.len() as u32)
                .map(move |n| Loc::FontDimen(f, n))
                .chain([Loc::FontParams(f), Loc::HyphenChar(f), Loc::SkewChar(f), Loc::FontIdText(f)])
                .chain(FONT_EXPANSION_FIELD_ORDER.iter().map(move |&field| Loc::FontExpansion(f, field)))
                .chain(
                    (0..cells.char_codes.len())
                        .map(move |i| Loc::FontCharCode(f, FONT_CHAR_CODE_KIND_ORDER[i / 256], (i % 256) as u8)),
                )
        });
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

    pub fn location_term(&self, loc: Loc) -> H128 {
        current_term(self, loc)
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
            next_spec: SpecId::FIRST_FRESH,
            journaling: true,
            line_number_meanings: rustc_hash::FxHashSet::default(),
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
        for e in &self.journal[seg.journal_start..] {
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
    pub fn write<T: Val>(&mut self, loc: Loc, v: T, level: Level)
    where
        Slots: Slot<T>,
    {
        bump(Counter::Assignment);
        let epoch = self.epoch;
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
            self.journal.push(JournalEntry { loc, old: old.wrap(), level: old_level });
        }
    }

    pub fn checkpoint(&mut self) -> Checkpoint {
        let hash = self.hash();
        let (journal_len, fonts) = (self.journal.len(), self.eqtb.fonts.len());
        self.segment = Some(Segment { base_hash: hash, journal_start: journal_len, fonts_start: fonts });
        self.epoch += 1;
        Checkpoint { journal_len, fonts, hash }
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
            let JournalEntry { loc, old, level } = self.journal.pop().unwrap();
            if loc.font().is_none_or(|f| f < cp.fonts) {
                self.put(loc, old, level);
            }
        }
        self.eqtb.fonts.truncate(cp.fonts);
        self.font_contents.truncate(cp.fonts);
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
            values.push(self.read_value(e.loc));
            self.put(e.loc, e.old.clone(), e.level);
        }
        let fonts = self.eqtb.fonts.split_off(cp.fonts);
        let font_contents = self.font_contents.split_off(cp.fonts);
        self.epoch += 1;
        let segment =
            self.segment.replace(Segment { base_hash: cp.hash, journal_start: cp.journal_len, fonts_start: cp.fonts });
        Left { entries, values, fonts, font_contents, kept_fonts: cp.fonts, segment }
    }

    /// Returns from the state [`State::leave`] went to, which must have been restored,
    /// to the one it was called in.
    pub fn come_back(&mut self, left: Left) {
        let kept = left.entries.iter().filter(|e| Left::is_kept(left.kept_fonts, e));
        for (e, (value, level)) in kept.zip(left.values.into_iter().rev()) {
            self.put(e.loc, value, level);
        }
        self.journal.extend(left.entries);
        self.eqtb.fonts.extend(left.fonts);
        self.font_contents.extend(left.font_contents);
        self.epoch += 1;
        self.segment = left.segment;
    }

    pub fn font_count(&self) -> usize {
        self.eqtb.fonts.len()
    }

    pub fn load_font(&mut self, loaded: FontDefaults, content: H128) -> usize {
        let f = self.eqtb.fonts.len();
        let mut cells = FontCells::new(loaded);
        cells.expansion[FontExpansionField::CodesOf as usize].v = f as i32;
        self.eqtb.fonts.push(cells);
        self.font_contents.push(content);
        f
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

    pub fn put(&mut self, loc: Loc, v: Value, level: Level) {
        fn set<T>(c: &mut Cell<T>, v: T, level: Level) {
            c.v = v;
            c.level = level;
        }
        match v {
            Value::Int(x) => set(<Slots as Slot<i32>>::cell(&mut self.eqtb, loc), x, level),
            Value::Glue(x) => set(<Slots as Slot<Glue>>::cell(&mut self.eqtb, loc), x, level),
            Value::Meaning(x) => set(<Slots as Slot<Meaning>>::cell(&mut self.eqtb, loc), x, level),
            Value::Toks(x) => set(<Slots as Slot<Option<TokList>>>::cell(&mut self.eqtb, loc), x, level),
            Value::Box(x) => set(<Slots as Slot<BoxRef>>::cell(&mut self.eqtb, loc), x, level),
            Value::Shape(x) => set(<Slots as Slot<Option<ParShape>>>::cell(&mut self.eqtb, loc), x, level),
            Value::Str(x) => set(<Slots as Slot<Rc<str>>>::cell(&mut self.eqtb, loc), x, level),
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

    pub fn read_value(&mut self, loc: Loc) -> (Value, Level) {
        match loc {
            Loc::Meaning(cs) => (Value::Meaning(self.eqtb.meaning(cs).clone()), self.eqtb.meaning_level(cs)),
            Loc::GluePar(_) | Loc::Skip(_) | Loc::MuSkip(_) => {
                let c = <Slots as Slot<Glue>>::cell(&mut self.eqtb, loc);
                (Value::Glue(c.v), c.level)
            }
            Loc::ToksPar(_) | Loc::Toks(_) => {
                let c = <Slots as Slot<Option<TokList>>>::cell(&mut self.eqtb, loc);
                (Value::Toks(c.v.clone()), c.level)
            }
            Loc::Box(_) => {
                let c = <Slots as Slot<BoxRef>>::cell(&mut self.eqtb, loc);
                (Value::Box(c.v.clone()), c.level)
            }
            Loc::ParShape | Loc::EtexPen(_) => {
                let c = <Slots as Slot<Option<ParShape>>>::cell(&mut self.eqtb, loc);
                (Value::Shape(c.v.clone()), c.level)
            }
            Loc::FontIdText(_) => {
                let c = <Slots as Slot<Rc<str>>>::cell(&mut self.eqtb, loc);
                (Value::Str(c.v.clone()), c.level)
            }
            _ => {
                let c = <Slots as Slot<i32>>::cell(&mut self.eqtb, loc);
                (Value::Int(c.v), c.level)
            }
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
            Ok(MacroRef { cmd: mac.cmd(), mac })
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
            Ok(Cell { v: r.load()?, level: r.load()?, epoch: r.load()? })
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
        loaded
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
                next_spec: r.load()?,
                journaling: r.load()?,
                line_number_meanings: r.load::<Vec<CsId>>()?.into_iter().collect(),
            })
        }
    }
}
