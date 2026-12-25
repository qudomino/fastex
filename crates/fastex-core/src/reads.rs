use crate::codes::*;
use crate::state::{ALL_INT_PARS, ETEX_PENS, Loc, MATH_FONTS, REGISTERS, TOKS_PARS};
use std::cell::{Cell, RefCell};

const WORD: usize = 64;
const LOW_CHARS: usize = 256;
const CHAR_PAGES: usize = 0x110000 / LOW_CHARS;
const CHARS: usize = LOW_CHARS + CHAR_PAGES;
const FONTS: usize = 1 << 16;

const fn after(base: usize, len: usize) -> usize {
    (base + len).next_multiple_of(WORD)
}

const INT_PAR: usize = 0;
const DIMEN_PAR: usize = after(INT_PAR, ALL_INT_PARS as usize);
const GLUE_PAR: usize = after(DIMEN_PAR, DIMEN_PARS as usize);
const TOKS_PAR: usize = after(GLUE_PAR, GLUE_PARS as usize);
const SINGLE: usize = after(TOKS_PAR, TOKS_PARS);
const CUR_FONT: usize = SINGLE;
const PAR_SHAPE: usize = SINGLE + 1;
const ETEX_PEN: usize = SINGLE + 2;
const MATH_FONT: usize = after(SINGLE, 2 + ETEX_PENS);
const CAT: usize = after(MATH_FONT, MATH_FONTS);
const LC: usize = after(CAT, CHARS);
const UC: usize = after(LC, CHARS);
const SF: usize = after(UC, CHARS);
const MATH: usize = after(SF, CHARS);
const DEL: usize = after(MATH, CHARS);
const FONT: usize = after(DEL, CHARS);
const COUNT: usize = after(FONT, FONTS);
const DIMEN: usize = after(COUNT, REGISTERS);
const SKIP: usize = after(DIMEN, REGISTERS);
const MU_SKIP: usize = after(SKIP, REGISTERS);
const TOKS: usize = after(MU_SKIP, REGISTERS);
const BOX: usize = after(TOKS, REGISTERS);
const MEANING: usize = after(BOX, REGISTERS);

/// Integer parameters read by nearly every command, taken to be read by every segment
/// instead of being noted each time.
pub const fn always_read(code: u32) -> bool {
    matches!(code, GLOBAL_DEFS_CODE | TRACING_ONLINE_CODE..=TRACING_RESTORES_CODE | TRACING_ASSIGNS_CODE..=TRACING_NESTING_CODE)
}

fn char_index(c: u32) -> usize {
    let c = c as usize;
    if c < LOW_CHARS { c } else { LOW_CHARS + c / LOW_CHARS }
}

/// The number of `loc` in a set of locations. The cells of one font share a number, and
/// so do the codes of each 256 characters above 255.
pub fn index(loc: Loc) -> usize {
    match loc {
        Loc::Meaning(cs) => MEANING + cs.0 as usize,
        Loc::IntPar(i) => INT_PAR + i as usize,
        Loc::DimenPar(i) => DIMEN_PAR + i as usize,
        Loc::GluePar(i) => GLUE_PAR + i as usize,
        Loc::ToksPar(i) => TOKS_PAR + i as usize,
        Loc::Count(i) => COUNT + i as usize,
        Loc::Dimen(i) => DIMEN + i as usize,
        Loc::Skip(i) => SKIP + i as usize,
        Loc::MuSkip(i) => MU_SKIP + i as usize,
        Loc::Toks(i) => TOKS + i as usize,
        Loc::Box(i) => BOX + i as usize,
        Loc::Cat(c) => CAT + char_index(c),
        Loc::Lc(c) => LC + char_index(c),
        Loc::Uc(c) => UC + char_index(c),
        Loc::Sf(c) => SF + char_index(c),
        Loc::Math(c) => MATH + char_index(c),
        Loc::Del(c) => DEL + char_index(c),
        Loc::CurFont => CUR_FONT,
        Loc::MathFont(i) => MATH_FONT + i as usize,
        Loc::ParShape => PAR_SHAPE,
        Loc::EtexPen(i) => ETEX_PEN + i as usize,
        Loc::FontDimen(f, _)
        | Loc::FontParams(f)
        | Loc::HyphenChar(f)
        | Loc::SkewChar(f)
        | Loc::FontIdText(f)
        | Loc::FontExpansion(f, _)
        | Loc::FontCharCode(f, _, _) => FONT + f as usize,
    }
}

/// The locations read since the last [`Reads::take`], in the order of their first reads.
/// Each cell of the table of equivalents carries the stamp of the segment that last
/// logged it, so that a read costs one comparison and only the first in a segment more.
#[derive(Clone)]
pub struct Reads {
    stamp: u16,
    log: RefCell<Vec<Loc>>,
}

pub const NEVER_READ: u16 = 0;

#[derive(Clone, Default)]
pub struct ReadStamp(Cell<u16>);

impl ReadStamp {
    pub const fn new(stamp: u16) -> ReadStamp {
        ReadStamp(Cell::new(stamp))
    }

    #[inline(always)]
    pub fn get(&self) -> u16 {
        self.0.get()
    }

    #[inline(always)]
    pub fn set(&self, stamp: u16) {
        self.0.set(stamp);
    }
}

impl Default for Reads {
    fn default() -> Reads {
        Reads { stamp: NEVER_READ + 1, log: RefCell::default() }
    }
}

impl Reads {
    #[inline(always)]
    pub fn stamp(&self) -> u16 {
        self.stamp
    }

    #[inline(always)]
    pub fn note(&self, read: &ReadStamp, loc: Loc) {
        if read.get() != self.stamp {
            self.note_first(read, loc);
        }
    }

    #[cold]
    #[inline(never)]
    fn note_first(&self, read: &ReadStamp, loc: Loc) {
        read.set(self.stamp);
        self.log(loc);
    }

    /// Logs a read of a location that has no cell to carry a stamp.
    #[cold]
    #[inline(never)]
    pub fn log(&self, loc: Loc) {
        self.log.borrow_mut().push(loc);
    }

    pub fn logged(&self) -> usize {
        self.log.borrow().len()
    }

    pub fn last(&self) -> Option<Loc> {
        self.log.borrow().last().copied()
    }

    pub fn split_off(&mut self, mark: usize) -> Vec<Loc> {
        self.log.get_mut().split_off(mark)
    }

    pub fn resume(&mut self, log: Vec<Loc>) {
        *self.log.get_mut() = log;
    }

    /// The locations logged since the last call. Returns whether the stamps have run out,
    /// in which case the caller must reset every cell's to [`NEVER_READ`].
    pub fn take(&mut self) -> (ReadSet, bool) {
        let indices: Box<[u32]> = self.log.get_mut().iter().map(|&loc| index(loc) as u32).collect();
        self.log.get_mut().clear();
        let exhausted = self.stamp == u16::MAX;
        self.stamp = if exhausted { NEVER_READ + 1 } else { self.stamp + 1 };
        (ReadSet { indices }, exhausted)
    }
}

/// The locations a segment read before writing them, by [`index`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadSet {
    indices: Box<[u32]>,
}

impl ReadSet {
    pub fn of(locations: &[Loc]) -> ReadSet {
        let mut indices: Vec<u32> = locations.iter().map(|&loc| index(loc) as u32).collect();
        indices.sort_unstable();
        indices.dedup();
        ReadSet { indices: indices.into() }
    }

    pub fn reads(&self, loc: Loc) -> bool {
        let wanted = index(loc) as u32;
        matches!(loc, Loc::IntPar(code) if always_read(code as u32)) || self.indices.contains(&wanted)
    }

    pub fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        self.indices.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(&*self.indices)
    }
}
