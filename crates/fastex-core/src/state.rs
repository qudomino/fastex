use crate::cmd::Cmd;
use crate::codes::{DIMEN_PARS, GLUE_PARS, INT_PARS};
use crate::hash::{H128, h2, h3};
use crate::node::BoxRef;
use crate::token::{CsId, Macro, TokList};
use std::rc::Rc;

pub type Level = u16;
pub const LEVEL_ZERO: Level = 0;
pub const LEVEL_ONE: Level = 1;

pub const REGISTERS: usize = 32768;
pub const MATH_FONTS: usize = 48;
pub const ETEX_PENS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Glue {
    pub width: i32,
    pub stretch: i32,
    pub shrink: i32,
    pub stretch_order: u8,
    pub shrink_order: u8,
}

impl Glue {
    pub const ZERO: Glue = Glue { width: 0, stretch: 0, shrink: 0, stretch_order: 0, shrink_order: 0 };

    pub fn hash64(&self) -> u64 {
        let a = (self.width as u32 as u64) | ((self.stretch as u32 as u64) << 32);
        let b = (self.shrink as u32 as u64) | ((self.stretch_order as u64) << 32) | ((self.shrink_order as u64) << 40);
        h2(a, b).0
    }
}

#[derive(Clone)]
pub enum Meaning {
    Simple(Cmd, u32),
    Macro(Rc<Macro>),
}

impl Meaning {
    pub const UNDEFINED: Meaning = Meaning::Simple(Cmd::UNDEFINED_CS, 0);

    #[inline]
    pub fn cmd(&self) -> Cmd {
        match self {
            Meaning::Simple(c, _) => *c,
            Meaning::Macro(m) => m.cmd(),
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
            (Meaning::Macro(a), Meaning::Macro(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn hash64(&self) -> u64 {
        match self {
            Meaning::Simple(c, v) => ((c.0 as u64) << 32) | *v as u64,
            Meaning::Macro(m) => m.hash.0 ^ m.hash.1.rotate_left(7),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct ParShape(pub Rc<[i32]>);

pub trait Val: Clone {
    fn hash64(&self) -> u64;
    fn same(&self, o: &Self) -> bool;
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
                let mut s = crate::hash::Stream::new(0x7368);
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

#[derive(Clone)]
pub enum Value {
    Int(i32),
    Glue(Glue),
    Meaning(Meaning),
    Toks(Option<TokList>),
    Box(BoxRef),
    Shape(Option<ParShape>),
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
}

impl Loc {
    #[inline]
    pub fn key(self) -> u64 {
        let (tag, i): (u64, u64) = match self {
            Loc::Meaning(c) => (1, c.0 as u64),
            Loc::IntPar(i) => (2, i as u64),
            Loc::DimenPar(i) => (3, i as u64),
            Loc::GluePar(i) => (4, i as u64),
            Loc::ToksPar(i) => (5, i as u64),
            Loc::Count(i) => (6, i as u64),
            Loc::Dimen(i) => (7, i as u64),
            Loc::Skip(i) => (8, i as u64),
            Loc::MuSkip(i) => (9, i as u64),
            Loc::Toks(i) => (10, i as u64),
            Loc::Box(i) => (11, i as u64),
            Loc::Cat(c) => (12, c as u64),
            Loc::Lc(c) => (13, c as u64),
            Loc::Uc(c) => (14, c as u64),
            Loc::Sf(c) => (15, c as u64),
            Loc::Math(c) => (16, c as u64),
            Loc::Del(c) => (17, c as u64),
            Loc::CurFont => (18, 0),
            Loc::MathFont(i) => (19, i as u64),
            Loc::ParShape => (20, 0),
            Loc::EtexPen(i) => (21, i as u64),
        };
        (tag << 32) | i
    }
}

pub const TOKS_PARS: usize = 16;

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
}

fn is_ascii_letter(c: u32) -> bool {
    (b'A' as u32..=b'Z' as u32).contains(&c) || (b'a' as u32..=b'z' as u32).contains(&c)
}

fn default_cat(c: u32) -> i32 {
    match c {
        13 => 5,
        32 => 10,
        92 => 0,
        37 => 14,
        127 => 15,
        0 => 9,
        c if is_ascii_letter(c) => 11,
        _ => 12,
    }
}

fn default_lc(c: u32) -> i32 {
    if is_ascii_letter(c) { (c | 0x20) as i32 } else { 0 }
}

fn default_uc(c: u32) -> i32 {
    if is_ascii_letter(c) { (c & !0x20) as i32 } else { 0 }
}

fn default_sf(c: u32) -> i32 {
    if (b'A' as u32..=b'Z' as u32).contains(&c) { 999 } else { 1000 }
}

fn default_math(c: u32) -> i32 {
    if c > 255 {
        c as i32
    } else if (b'0' as u32..=b'9' as u32).contains(&c) {
        (c + 0x7000) as i32
    } else if is_ascii_letter(c) {
        (c + 0x7100) as i32
    } else {
        c as i32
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
            int_pars: (0..INT_PARS).map(|i| Cell::new(default_int_par(i), LEVEL_ONE)).collect(),
            dimen_pars: cells(DIMEN_PARS as usize, 0),
            glue_pars: (0..GLUE_PARS).map(|_| Cell::new(Glue::ZERO, LEVEL_ONE)).collect(),
            toks_pars: (0..TOKS_PARS).map(|_| Cell::new(None, LEVEL_ZERO)).collect(),
            counts: cells(REGISTERS, 0),
            dimens: cells(REGISTERS, 0),
            skips: (0..REGISTERS).map(|_| Cell::new(Glue::ZERO, LEVEL_ONE)).collect(),
            muskips: (0..REGISTERS).map(|_| Cell::new(Glue::ZERO, LEVEL_ONE)).collect(),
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
            _ => unreachable!("{loc:?} does not hold an integer"),
        }
    }
    fn default_of(e: &Eqtb, loc: Loc) -> (i32, Level) {
        let v = match loc {
            Loc::IntPar(i) => default_int_par(i as u32),
            Loc::Cat(c) => e.cat.default_for(c),
            Loc::Lc(c) => e.lc.default_for(c),
            Loc::Uc(c) => e.uc.default_for(c),
            Loc::Sf(c) => e.sf.default_for(c),
            Loc::Math(c) => e.math.default_for(c),
            Loc::Del(c) => e.del.default_for(c),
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
    fn default_of(_: &Eqtb, _: Loc) -> (Glue, Level) {
        (Glue::ZERO, LEVEL_ONE)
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
    fn default_of(_: &Eqtb, _: Loc) -> (Option<ParShape>, Level) {
        (None, LEVEL_ONE)
    }
}

struct JournalEntry {
    loc: Loc,
    old: Value,
    level: Level,
}

pub struct Checkpoint {
    journal_len: usize,
    hash: H128,
}

pub struct State {
    pub eqtb: Eqtb,
    journal: Vec<JournalEntry>,
    epoch: u32,
    hash: H128,
    pub journaling: bool,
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

impl State {
    pub fn new() -> State {
        State { eqtb: Eqtb::new(), journal: Vec::new(), epoch: 1, hash: H128::default(), journaling: true }
    }

    pub fn hash(&self) -> H128 {
        self.hash
    }

    #[inline]
    pub fn get_level<T: Clone>(&mut self, loc: Loc) -> Level
    where
        Slots: Slot<T>,
    {
        <Slots as Slot<T>>::cell(&mut self.eqtb, loc).level
    }

    #[inline]
    pub fn write<T: Val>(&mut self, loc: Loc, v: T, level: Level)
    where
        Slots: Slot<T>,
    {
        if !self.journaling {
            let c = <Slots as Slot<T>>::cell(&mut self.eqtb, loc);
            c.v = v;
            c.level = level;
            return;
        }
        let (dv, dl) = <Slots as Slot<T>>::default_of(&self.eqtb, loc);
        let epoch = self.epoch;
        let c = <Slots as Slot<T>>::cell(&mut self.eqtb, loc);
        let old_t = if c.v.same(&dv) && c.level == dl { H128::default() } else { term(loc, c.v.hash64(), c.level) };
        let new_t = if v.same(&dv) && level == dl { H128::default() } else { term(loc, v.hash64(), level) };
        let old = std::mem::replace(&mut c.v, v);
        let old_level = std::mem::replace(&mut c.level, level);
        let first = c.epoch != epoch;
        c.epoch = epoch;
        self.hash ^= old_t ^ new_t;
        if first {
            self.journal.push(JournalEntry { loc, old: old.wrap(), level: old_level });
        }
    }

    pub fn checkpoint(&mut self) -> Checkpoint {
        self.epoch += 1;
        Checkpoint { journal_len: self.journal.len(), hash: self.hash }
    }

    pub fn restore(&mut self, cp: &Checkpoint) {
        while self.journal.len() > cp.journal_len {
            let JournalEntry { loc, old, level } = self.journal.pop().unwrap();
            self.put(loc, old, level);
        }
        self.epoch += 1;
        self.hash = cp.hash;
    }

    pub fn journal_len(&self) -> usize {
        self.journal.len()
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
        }
    }

    pub fn read_value(&mut self, loc: Loc) -> (Value, Level) {
        match loc {
            Loc::Meaning(cs) => {
                (Value::Meaning(self.eqtb.meaning(cs).clone()), self.eqtb.meaning_level(cs))
            }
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
            _ => {
                let c = <Slots as Slot<i32>>::cell(&mut self.eqtb, loc);
                (Value::Int(c.v), c.level)
            }
        }
    }
}

#[cfg(test)]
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
}
