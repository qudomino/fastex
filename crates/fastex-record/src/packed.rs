//! The encoding of entries. A block holds up to [`BLOCK`] entries as a byte string and a
//! list of places. An entry starts with a byte that holds its kind, its flag, and how its
//! places relate to those of the entries before it in the block; its numbers follow, seven
//! bits a byte. Only a place that differs from the last one is in the list, so that moving
//! a block's places leaves its bytes as they are.

use std::sync::Arc;

use crate::{Event, MathClass, MessageKind, OpenKind, Pos};

/// The most entries of a block. Reading one entry unpacks those before it in its block.
const BLOCK: usize = 256;

const DEFINE: u8 = 0;
const RESTORE: u8 = 1;
const CATCODES: u8 = 2;
const LINE: u8 = 3;
const CALL: u8 = 4;
const LOOKUP: u8 = 5;
const OPEN: u8 = 6;
const WRITE: u8 = 7;
const MESSAGE: u8 = 8;
const MATH: u8 = 9;
const COUNT: u8 = 10;
const GROUP: u8 = 11;
const PARAGRAPH: u8 = 12;
const MATERIAL: u8 = 13;
const ATOM: u8 = 14;
const OUTLINE: u8 = 15;
const DESTINATION: u8 = 16;
const LINE_BREAK: u8 = 17;
const LINE_END: u8 = 18;
const MATH_ARGUMENT: u8 = 19;
const SPAN: u8 = 20;
const ARGUMENT: u8 = 21;
const ROW: u8 = 22;
const NO_ALIGN: u8 = 23;
const WIDE_SPACE: u8 = 24;
const BEGINNING: u8 = 25;

const KIND: u8 = 0b1111;
/// Kinds from this one on are rare. The first byte holds this number and the next one the kind.
const RARE: u8 = 15;
const FLAG: u8 = 1 << 4;
const NEW_SITE: u8 = 1 << 5;
const NEW_END: u8 = 1 << 6;
const END_IS_SITE: u8 = 1 << 7;

const MESSAGE_KINDS: [MessageKind; 5] = [
    MessageKind::Error,
    MessageKind::Overfull,
    MessageKind::Underfull,
    MessageKind::Terminal,
    MessageKind::Unsupported,
];
const MATH_CLASSES: [MathClass; 6] = [
    MathClass::Ordinary,
    MathClass::Operator,
    MathClass::Relation,
    MathClass::Opening,
    MathClass::Closing,
    MathClass::Punctuation,
];
const OPEN_KINDS: [OpenKind; 4] = [OpenKind::Input, OpenKind::Read, OpenKind::Image, OpenKind::Lines];

#[derive(Clone)]
pub struct Block {
    first: u32,
    /// How many messages the record holds before the block.
    messages: u32,
    len: u16,
    message_count: u16,
    code: Arc<[u8]>,
    places: Arc<[Pos]>,
}

impl Block {
    pub fn first(&self) -> usize {
        self.first as usize
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn messages(&self) -> usize {
        self.messages as usize
    }

    pub fn message_count(&self) -> usize {
        self.message_count as usize
    }

    pub fn entries(&self) -> Entries<'_> {
        Entries::new(&self.code, &self.places, self.messages)
    }

    pub fn moved(&self, first: usize, messages: usize, by: &mut impl FnMut(Pos) -> Pos) -> Block {
        Block { first: first as u32, messages: messages as u32, places: moved(&self.places, by), ..self.clone() }
    }

    pub fn is_shared_with(&self, other: &Block) -> bool {
        Arc::ptr_eq(&self.code, &other.code) && Arc::ptr_eq(&self.places, &other.places)
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        size_of::<Block>() + self.code.len() + size_of_val(&*self.places)
    }
}

/// `places` passed through `by`: the same ones when none moves.
pub fn moved(places: &Arc<[Pos]>, by: &mut impl FnMut(Pos) -> Pos) -> Arc<[Pos]> {
    match places.iter().position(|&p| by(p) != p) {
        None => places.clone(),
        Some(_) => places.iter().map(|&p| by(p)).collect(),
    }
}

/// The block being filled.
#[derive(Clone, Default)]
pub struct Packer {
    first: usize,
    messages: usize,
    len: usize,
    message_count: usize,
    code: Vec<u8>,
    places: Vec<Pos>,
    site: Pos,
    end: Pos,
}

impl Packer {
    pub fn starting_at(first: usize, messages: usize) -> Packer {
        Packer { first, messages, ..Packer::default() }
    }

    pub fn first(&self) -> usize {
        self.first
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_full(&self) -> bool {
        self.len == BLOCK
    }

    pub fn messages_so_far(&self) -> usize {
        self.messages + self.message_count
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.code.capacity() + self.places.capacity() * size_of::<Pos>()
    }

    pub fn entries(&self) -> Entries<'_> {
        Entries::new(&self.code, &self.places, self.messages as u32)
    }

    /// Turns the entries so far into a block, if there are any, and begins the next one.
    pub fn seal(&mut self) -> Option<Block> {
        if self.len == 0 {
            return None;
        }
        let block = Block {
            first: self.first as u32,
            messages: self.messages as u32,
            len: self.len as u16,
            message_count: self.message_count as u16,
            code: Arc::from(&self.code[..]),
            places: Arc::from(&self.places[..]),
        };
        self.first += self.len;
        self.messages += self.message_count;
        (self.len, self.message_count) = (0, 0);
        self.code.clear();
        self.places.clear();
        (self.site, self.end) = (Pos::default(), Pos::default());
        Some(block)
    }

    fn site(&mut self, site: Pos) -> u8 {
        if site == self.site {
            return 0;
        }
        self.places.push(site);
        self.site = site;
        NEW_SITE
    }

    fn end(&mut self, end: Pos) -> u8 {
        if end == self.end {
            return 0;
        }
        self.end = end;
        if end == self.site {
            return END_IS_SITE;
        }
        self.places.push(end);
        NEW_END
    }

    fn head(&mut self, kind: u8, flag: bool, places: u8) {
        self.code.push(kind.min(RARE) | if flag { FLAG } else { 0 } | places);
        if kind >= RARE {
            self.code.push(kind);
        }
    }

    fn number(&mut self, mut n: u32) {
        while n >= 0x80 {
            self.code.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.code.push(n as u8);
    }

    fn signed(&mut self, n: i32) {
        self.number(((n << 1) ^ (n >> 31)) as u32);
    }

    fn hash(&mut self, hash: u64) {
        self.code.extend_from_slice(&hash.to_le_bytes());
    }

    pub fn push(&mut self, event: Event) {
        match event {
            Event::Define { name, site, level, meaning, implicit } => {
                let places = self.site(site);
                self.head(DEFINE, implicit, places);
                self.number(name);
                self.number(level.into());
                self.number(meaning);
            }
            Event::Restore { name, retained } => {
                self.head(RESTORE, retained, 0);
                self.number(name);
            }
            Event::Catcodes { at, table } => {
                let places = self.end(at);
                self.head(CATCODES, false, places);
                self.number(table);
            }
            Event::Line { file, line, paragraph } => {
                let places = self.site(Pos { file, line, column: 0 });
                self.head(LINE, paragraph, places);
            }
            Event::Call { name, site, math } => {
                let places = self.site(site);
                self.head(CALL, math, places);
                self.number(name);
            }
            Event::Lookup { name, site, end, defined } => {
                let places = self.site(site) | self.end(end);
                self.head(LOOKUP, defined, places);
                self.number(name);
            }
            Event::Open { path, kind, site, end } => {
                let places = self.site(site) | self.end(end);
                self.head(OPEN, false, places);
                self.code.push(kind as u8);
                self.number(path);
            }
            Event::Write { file, hash, site } => {
                let places = self.site(site);
                self.head(WRITE, false, places);
                self.hash(hash);
                self.number(file);
            }
            Event::Message { kind, text, site, end, stack } => {
                debug_assert_eq!(stack as usize, self.messages_so_far(), "stacks are numbered as the messages are");
                let places = self.site(site) | self.end(end);
                self.head(MESSAGE, false, places);
                self.code.push(kind as u8);
                self.number(text);
                self.message_count += 1;
            }
            Event::Math { at, entering, display } => {
                let places = self.end(at);
                self.head(MATH, entering, places);
                self.code.push(display as u8);
            }
            Event::Count { register, value, level, site, end } => {
                let places = self.site(site) | self.end(end);
                self.head(COUNT, false, places);
                self.number(register.into());
                self.signed(value);
                self.number(level.into());
            }
            Event::Group { open, level, site, at } => {
                let places = self.site(site) | self.end(at);
                self.head(GROUP, open, places);
                self.number(level.into());
            }
            Event::Outline { count, title, target, site } => {
                let places = self.site(site);
                self.head(OUTLINE, target.is_some(), places);
                self.signed(count);
                self.number(title);
                target.into_iter().for_each(|target| self.hash(target));
            }
            Event::Destination { target, site } => {
                let places = self.site(site);
                self.head(DESTINATION, false, places);
                self.hash(target);
            }
            Event::Material { site } => {
                let places = self.site(site);
                self.head(MATERIAL, false, places);
            }
            Event::Beginning { site } => {
                let places = self.site(site);
                self.head(BEGINNING, false, places);
            }
            Event::Paragraph { open, direct, at } => {
                let places = self.end(at);
                self.head(PARAGRAPH, open, places);
                self.code.push(direct as u8);
            }
            Event::LineBreak => self.head(LINE_BREAK, false, 0),
            Event::Atom { name, class } => {
                self.head(ATOM, false, 0);
                self.code.push(class as u8);
                self.number(name);
            }
            Event::WideSpace { name } => {
                self.head(WIDE_SPACE, false, 0);
                self.number(name);
            }
            Event::MathArgument => self.head(MATH_ARGUMENT, false, 0),
            Event::Row { name } => {
                self.head(ROW, false, 0);
                self.number(name);
            }
            Event::NoAlign { name } => {
                self.head(NO_ALIGN, false, 0);
                self.number(name);
            }
            Event::Span { site } => {
                let places = self.site(site);
                self.head(SPAN, false, places);
            }
            Event::Argument { at } => {
                let places = self.end(at);
                self.head(ARGUMENT, false, places);
            }
            Event::LineEnd { value } => {
                self.head(LINE_END, false, 0);
                self.signed(value);
            }
        }
        self.len += 1;
    }
}

/// Unpacks the entries of a block in order.
pub struct Entries<'a> {
    code: std::slice::Iter<'a, u8>,
    places: std::slice::Iter<'a, Pos>,
    site: Pos,
    end: Pos,
    stack: u32,
}

impl<'a> Entries<'a> {
    fn new(code: &'a [u8], places: &'a [Pos], stack: u32) -> Entries<'a> {
        Entries { code: code.iter(), places: places.iter(), site: Pos::default(), end: Pos::default(), stack }
    }

    #[inline]
    fn byte(&mut self) -> u8 {
        *self.code.next().expect("a block ends with a whole entry")
    }

    #[inline]
    fn number(&mut self) -> u32 {
        let mut n = 0;
        let mut shift = 0;
        loop {
            let byte = self.byte();
            n |= u32::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return n;
            }
            shift += 7;
        }
    }

    #[inline]
    fn signed(&mut self) -> i32 {
        let n = self.number();
        (n >> 1) as i32 ^ -((n & 1) as i32)
    }

    #[inline]
    fn hash(&mut self) -> u64 {
        u64::from_le_bytes(std::array::from_fn(|_| self.byte()))
    }

    #[inline]
    fn place(&mut self) -> Pos {
        *self.places.next().expect("a block lists every new place")
    }
}

impl Iterator for Entries<'_> {
    type Item = Event;

    #[inline]
    fn next(&mut self) -> Option<Event> {
        let head = *self.code.next()?;
        let flag = head & FLAG != 0;
        if head & NEW_SITE != 0 {
            self.site = self.place();
        }
        if head & NEW_END != 0 {
            self.end = self.place();
        } else if head & END_IS_SITE != 0 {
            self.end = self.site;
        }
        let (site, end) = (self.site, self.end);
        let kind = match head & KIND {
            RARE => self.byte(),
            kind => kind,
        };
        Some(match kind {
            DEFINE => {
                let (name, level, meaning) = (self.number(), self.number() as u16, self.number());
                Event::Define { name, site, level, meaning, implicit: flag }
            }
            RESTORE => Event::Restore { name: self.number(), retained: flag },
            CATCODES => Event::Catcodes { at: end, table: self.number() },
            LINE => Event::Line { file: site.file, line: site.line, paragraph: flag },
            CALL => Event::Call { name: self.number(), site, math: flag },
            LOOKUP => Event::Lookup { name: self.number(), site, end, defined: flag },
            OPEN => {
                let kind = OPEN_KINDS[self.byte() as usize];
                Event::Open { path: self.number(), kind, site, end }
            }
            WRITE => {
                let hash = self.hash();
                Event::Write { file: self.number(), hash, site }
            }
            MESSAGE => {
                let kind = MESSAGE_KINDS[self.byte() as usize];
                self.stack += 1;
                Event::Message { kind, text: self.number(), site, end, stack: self.stack - 1 }
            }
            MATH => Event::Math { at: end, entering: flag, display: self.byte() != 0 },
            COUNT => {
                let (register, value) = (self.number() as u16, self.signed());
                Event::Count { register, value, level: self.number() as u16, site, end }
            }
            GROUP => Event::Group { open: flag, level: self.number() as u16, site, at: end },
            PARAGRAPH => Event::Paragraph { open: flag, direct: self.byte() != 0, at: end },
            MATERIAL => Event::Material { site },
            BEGINNING => Event::Beginning { site },
            DESTINATION => Event::Destination { target: self.hash(), site },
            LINE_BREAK => Event::LineBreak,
            ATOM => {
                let class = MATH_CLASSES[self.byte() as usize];
                Event::Atom { name: self.number(), class }
            }
            WIDE_SPACE => Event::WideSpace { name: self.number() },
            MATH_ARGUMENT => Event::MathArgument,
            ROW => Event::Row { name: self.number() },
            NO_ALIGN => Event::NoAlign { name: self.number() },
            SPAN => Event::Span { site },
            ARGUMENT => Event::Argument { at: end },
            LINE_END => Event::LineEnd { value: self.signed() },
            OUTLINE => {
                let (count, title) = (self.signed(), self.number());
                Event::Outline { count, title, target: flag.then(|| self.hash()), site }
            }
            kind => unreachable!("no entry has the kind {kind}"),
        })
    }
}
