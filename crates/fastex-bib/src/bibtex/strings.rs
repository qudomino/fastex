use super::Step;
use super::report::Report;
use std::ops::Range;

const POOL_INCREMENT: usize = 65_000;

pub(super) type StrNumber = usize;

/// The strings of a run, kept end to end in one array. The strings made while
/// a style function executes form a stack at the end of it; popping one leaves
/// its bytes in place, so that it can be restored.
pub(super) struct StringPool {
    bytes: Vec<u8>,
    end: usize,
    starts: Vec<u32>,
    next: StrNumber,
    capacity: usize,
    max_strings: usize,
}

impl StringPool {
    pub(super) fn new(max_strings: usize) -> Self {
        Self { bytes: Vec::new(), end: 0, starts: vec![0, 0], next: 1, capacity: POOL_INCREMENT, max_strings }
    }

    pub(super) fn next(&self) -> StrNumber {
        self.next
    }

    pub(super) fn characters(&self) -> usize {
        self.starts[self.next] as usize
    }

    fn start(&self, s: StrNumber) -> usize {
        self.starts.get(s).map_or(self.end, |&p| p as usize)
    }

    pub(super) fn range(&self, s: StrNumber) -> Range<usize> {
        let start = self.start(s);
        start..self.start(s + 1).max(start)
    }

    pub(super) fn get(&self, s: StrNumber) -> &[u8] {
        &self.bytes[self.range(s)]
    }

    pub(super) fn length(&self, s: StrNumber) -> usize {
        self.range(s).len()
    }

    /// The byte at a position that may lie beyond the last string.
    pub(super) fn byte(&self, position: usize) -> u8 {
        self.bytes.get(position).copied().unwrap_or(0)
    }

    pub(super) fn make_room(&mut self, additional: usize, report: &mut Report) -> Step {
        report.check_memory(self.end + additional)?;
        while self.end + additional > self.capacity {
            report.reallocated("str_pool", 1, self.capacity, self.capacity + POOL_INCREMENT);
            self.capacity += POOL_INCREMENT;
        }
        let needed = self.end + additional;
        if self.bytes.len() < needed {
            self.bytes.resize(needed, 0);
        }
        Ok(())
    }

    pub(super) fn append(&mut self, text: &[u8]) {
        self.reserve(text.len());
        self.bytes[self.end..self.end + text.len()].copy_from_slice(text);
        self.end += text.len();
    }

    pub(super) fn append_copy(&mut self, from: Range<usize>) {
        let length = from.len();
        self.reserve(length);
        self.bytes.copy_within(from, self.end);
        self.end += length;
    }

    /// Inserts a copy of `from` before the `tail` bytes that follow the end.
    pub(super) fn append_copy_before_tail(&mut self, from: Range<usize>, tail: usize) {
        let length = from.len();
        self.reserve(length + tail);
        self.bytes.copy_within(self.end..self.end + tail, self.end + length);
        self.bytes.copy_within(from, self.end);
        self.end += length + tail;
    }

    fn reserve(&mut self, additional: usize) {
        if self.bytes.len() < self.end + additional {
            self.bytes.resize(self.end + additional, 0);
        }
    }

    pub(super) fn set_end(&mut self, end: usize) {
        self.end = end;
    }

    pub(super) fn set_start(&mut self, s: StrNumber, position: usize) {
        self.starts[s] = position as u32;
    }

    pub(super) fn make_string(&mut self, report: &mut Report) -> Step<StrNumber> {
        if self.next == self.max_strings {
            return Err(report.overflow("number of strings ", self.max_strings));
        }
        self.next += 1;
        if self.starts.len() <= self.next {
            self.starts.resize(self.next + 1, 0);
        }
        self.starts[self.next] = self.end as u32;
        Ok(self.next - 1)
    }

    pub(super) fn flush(&mut self) {
        self.next -= 1;
        self.end = self.starts[self.next] as usize;
    }

    pub(super) fn unflush(&mut self) {
        self.next += 1;
        self.end = self.starts[self.next] as usize;
    }
}

/// What a string in the hash table is used as; equal strings of different
/// kinds have different entries and share their text.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Ilk {
    Text,
    Integer,
    AuxCommand,
    AuxFile,
    BstCommand,
    BstFile,
    BibFile,
    FileExtension,
    FileArea,
    Cite,
    LowerCaseCite,
    Function,
    BibCommand,
    Macro,
    ControlSequence,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum FunctionClass {
    BuiltIn,
    Wizard,
    IntegerLiteral,
    StringLiteral,
    Field,
    IntegerEntryVariable,
    StringEntryVariable,
    IntegerGlobalVariable,
    StringGlobalVariable,
}

pub(super) type HashLocation = usize;

const HASH_BASE: usize = 1;
const EMPTY: u32 = 0;

#[derive(Clone, Copy)]
pub(super) struct Lookup {
    /// Where the string is; when it is absent, the end of the chain searched.
    pub(super) at: HashLocation,
    pub(super) found: bool,
}

pub(super) struct HashTable {
    next: Vec<u32>,
    text: Vec<u32>,
    ilk: Vec<u8>,
    class: Vec<u8>,
    info: Vec<i32>,
    lowest_used: usize,
    size: usize,
    prime: usize,
}

const FUNCTION_CLASSES: [FunctionClass; 9] = [
    FunctionClass::BuiltIn,
    FunctionClass::Wizard,
    FunctionClass::IntegerLiteral,
    FunctionClass::StringLiteral,
    FunctionClass::Field,
    FunctionClass::IntegerEntryVariable,
    FunctionClass::StringEntryVariable,
    FunctionClass::IntegerGlobalVariable,
    FunctionClass::StringGlobalVariable,
];

impl HashTable {
    pub(super) fn new(size: usize) -> Self {
        let slots = size + HASH_BASE;
        Self {
            next: vec![EMPTY; slots],
            text: vec![0; slots],
            ilk: vec![0; slots],
            class: vec![0; slots],
            info: vec![0; slots],
            lowest_used: slots,
            size,
            prime: smallest_prime_from(size / 20 * 17),
        }
    }

    pub(super) fn size(&self) -> usize {
        self.size
    }

    pub(super) fn prime(&self) -> usize {
        self.prime
    }

    pub(super) fn text(&self, at: HashLocation) -> StrNumber {
        self.text[at] as StrNumber
    }

    pub(super) fn info(&self, at: HashLocation) -> i32 {
        self.info[at]
    }

    pub(super) fn set_info(&mut self, at: HashLocation, info: i32) {
        self.info[at] = info;
    }

    pub(super) fn class(&self, at: HashLocation) -> FunctionClass {
        FUNCTION_CLASSES[self.class[at] as usize]
    }

    pub(super) fn set_class(&mut self, at: HashLocation, class: FunctionClass) {
        self.class[at] = class as u8;
    }

    fn code(&self, key: &[u8]) -> usize {
        let mut h = 0;
        for &c in key {
            h = h + h + c as usize;
            while h >= self.prime {
                h -= self.prime;
            }
        }
        h
    }

    fn search(&self, pool: &StringPool, key: &[u8], ilk: Ilk) -> (Lookup, StrNumber) {
        let mut p = self.code(key) + HASH_BASE;
        let mut same_text = 0;
        loop {
            let text = self.text(p);
            if text > 0 && pool.get(text) == key {
                if self.ilk[p] == ilk as u8 {
                    return (Lookup { at: p, found: true }, text);
                }
                same_text = text;
            }
            if self.next[p] == EMPTY {
                return (Lookup { at: p, found: false }, same_text);
            }
            p = self.next[p] as usize;
        }
    }

    pub(super) fn find(&self, pool: &StringPool, key: &[u8], ilk: Ilk) -> Lookup {
        self.search(pool, key, ilk).0
    }

    pub(super) fn find_or_insert(
        &mut self,
        pool: &mut StringPool,
        report: &mut Report,
        key: &[u8],
        ilk: Ilk,
    ) -> Step<Lookup> {
        let (Lookup { at: mut p, found }, same_text) = self.search(pool, key, ilk);
        if found {
            return Ok(Lookup { at: p, found });
        }
        if self.text[p] > 0 {
            loop {
                if self.lowest_used == HASH_BASE {
                    return Err(report.overflow("hash size ", self.size));
                }
                self.lowest_used -= 1;
                if self.text[self.lowest_used] == 0 {
                    break;
                }
            }
            self.next[p] = self.lowest_used as u32;
            p = self.lowest_used;
        }
        let text = if same_text > 0 {
            same_text
        } else {
            pool.make_room(key.len(), report)?;
            pool.append(key);
            pool.make_string(report)?
        };
        self.text[p] = text as u32;
        self.ilk[p] = ilk as u8;
        Ok(Lookup { at: p, found: false })
    }
}

fn smallest_prime_from(n: usize) -> usize {
    let is_prime = |n: usize| n >= 2 && (2..).take_while(|d| d * d <= n).all(|d| !n.is_multiple_of(d));
    (n..).find(|&n| is_prime(n)).unwrap_or(n)
}
