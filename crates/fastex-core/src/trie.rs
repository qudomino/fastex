use crate::hash::{Domain, H128, Stream, h3};
use rustc_hash::FxHashMap;
use std::rc::Rc;

pub const TRIE_SIZE: usize = 1_100_000;
pub const TRIE_OP_SIZE: usize = 35111;
pub const MAX_TRIE_OP: usize = 65535;
pub const HYPH_SIZE: usize = 8191;
pub const HYPH_PRIME: usize = 607;
pub const MAX_WORD: usize = 63;

const ALPHABET: usize = 256;
const OP_HASH_LEN: usize = 2 * TRIE_OP_SIZE + 1;

#[derive(Debug, PartialEq, Eq)]
pub struct Overflow {
    pub what: &'static str,
    pub size: usize,
}

#[derive(Clone)]
struct JVec<T: Clone> {
    v: Vec<T>,
    undo: Vec<(u32, T)>,
    base: usize,
}

type Mark = (usize, usize);

impl<T: Clone> JVec<T> {
    fn new(v: Vec<T>) -> JVec<T> {
        let base = v.len();
        JVec { v, undo: Vec::new(), base }
    }

    #[inline]
    fn get(&self, i: usize) -> T {
        self.v[i].clone()
    }

    #[inline]
    fn set(&mut self, i: usize, x: T) {
        if i < self.base {
            let old = std::mem::replace(&mut self.v[i], x);
            self.undo.push((i as u32, old));
        } else {
            self.v[i] = x;
        }
    }

    fn push(&mut self, x: T) {
        self.v.push(x);
    }

    fn len(&self) -> usize {
        self.v.len()
    }

    fn mark(&mut self) -> Mark {
        self.base = self.v.len();
        (self.v.len(), self.undo.len())
    }

    fn rollback(&mut self, (len, undo_len): Mark) {
        while self.undo.len() > undo_len {
            let (i, old) = self.undo.pop().unwrap();
            self.v[i as usize] = old;
        }
        self.v.truncate(len);
        self.base = len;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct TrieOp {
    distance: u8,
    num: u8,
    next: u16,
    lang: u8,
    val: u16,
}

#[derive(Clone)]
struct Exception {
    word: Rc<[u8]>,
    positions: Rc<[u8]>,
}

pub struct PackedTrie {
    link: Vec<u32>,
    chr: Vec<u8>,
    op: Vec<u16>,
    hyf_distance: Vec<u8>,
    hyf_num: Vec<u8>,
    hyf_next: Vec<u16>,
    op_start: [u32; ALPHABET],
    hyph_start: u32,
    pub trie_max: usize,
    pub op_count: usize,
}

#[derive(Clone)]
pub struct Hyphenation {
    trie_c: JVec<u8>,
    trie_o: JVec<u16>,
    trie_l: JVec<u32>,
    trie_r: JVec<u32>,
    op_hash: JVec<u16>,
    trie_used: JVec<u16>,
    ops: JVec<TrieOp>,
    hyph: JVec<Option<Exception>>,
    hyph_link: JVec<u16>,
    hyph_count: usize,
    hyph_next: usize,
    packed: Option<Rc<PackedTrie>>,
    hash: H128,
}

pub struct HyphCheckpoint {
    marks: [Mark; 9],
    hyph_count: usize,
    hyph_next: usize,
    packed: bool,
    hash: H128,
}

impl Default for Hyphenation {
    fn default() -> Self {
        Self::new()
    }
}

impl Hyphenation {
    pub fn new() -> Hyphenation {
        Hyphenation {
            trie_c: JVec::new(vec![0]),
            trie_o: JVec::new(vec![0]),
            trie_l: JVec::new(vec![0]),
            trie_r: JVec::new(vec![0]),
            op_hash: JVec::new(vec![0; OP_HASH_LEN]),
            trie_used: JVec::new(vec![0; ALPHABET]),
            ops: JVec::new(vec![TrieOp::default()]),
            hyph: JVec::new(vec![None; HYPH_SIZE + 1]),
            hyph_link: JVec::new(vec![0; HYPH_SIZE + 1]),
            hyph_count: 0,
            hyph_next: if HYPH_PRIME + 1 > HYPH_SIZE { HYPH_PRIME } else { HYPH_PRIME + 1 },
            packed: None,
            hash: H128::default(),
        }
    }

    pub fn trie_not_ready(&self) -> bool {
        self.packed.is_none()
    }

    pub fn packed(&self) -> Option<&PackedTrie> {
        self.packed.as_deref()
    }

    /// A running hash of every pattern, saved hyph-code set, exception and packing, in the order they happened.
    pub fn hash(&self) -> H128 {
        self.hash
    }

    pub fn exception_count(&self) -> usize {
        self.hyph_count
    }

    /// What `\dump` reports about the packed trie: its length, its number of
    /// hyphenation ops, and the ops of each language that has any, highest first.
    pub fn packed_statistics(&self) -> (usize, usize, Vec<(usize, u16)>) {
        let packed = self.packed.as_ref().expect("the trie is packed before its statistics are read");
        let per_language = (0..ALPHABET).rev().map(|l| (l, self.trie_used.get(l))).filter(|&(_, n)| n > 0).collect();
        (packed.trie_max, packed.op_count, per_language)
    }

    pub fn pattern_nodes(&self) -> usize {
        self.trie_c.len() - 1
    }

    fn absorb(&mut self, s: Stream) {
        let e = s.finish();
        self.hash = h3(self.hash.0, self.hash.1, e.0 ^ e.1.rotate_left(23));
    }

    fn event(tag: u64) -> Stream {
        let mut s = Stream::new(Domain::Tokens);
        s.push(0x6879_7068_0000_0000 | tag);
        s
    }

    /// Records the current table lengths; later writes to older cells are journalled so `restore` can undo them.
    pub fn checkpoint(&mut self) -> HyphCheckpoint {
        HyphCheckpoint {
            marks: [
                self.trie_c.mark(),
                self.trie_o.mark(),
                self.trie_l.mark(),
                self.trie_r.mark(),
                self.op_hash.mark(),
                self.trie_used.mark(),
                self.ops.mark(),
                self.hyph.mark(),
                self.hyph_link.mark(),
            ],
            hyph_count: self.hyph_count,
            hyph_next: self.hyph_next,
            packed: self.packed.is_some(),
            hash: self.hash,
        }
    }

    /// Returns the tables, the packed trie's presence and the hash to what they were at `cp`.
    pub fn restore(&mut self, cp: &HyphCheckpoint) {
        let m = &cp.marks;
        self.trie_c.rollback(m[0]);
        self.trie_o.rollback(m[1]);
        self.trie_l.rollback(m[2]);
        self.trie_r.rollback(m[3]);
        self.op_hash.rollback(m[4]);
        self.trie_used.rollback(m[5]);
        self.ops.rollback(m[6]);
        self.hyph.rollback(m[7]);
        self.hyph_link.rollback(m[8]);
        self.hyph_count = cp.hyph_count;
        self.hyph_next = cp.hyph_next;
        if !cp.packed {
            self.packed = None;
        }
        self.hash = cp.hash;
    }

    fn new_trie_op(&mut self, d: usize, n: usize, v: u16, lang: u8) -> Result<u16, Overflow> {
        let sum = n as i64 + 313 * d as i64 + 361 * v as i64 + 1009 * lang as i64;
        let mut h = sum.abs() % (2 * TRIE_OP_SIZE as i64) - TRIE_OP_SIZE as i64;
        loop {
            let slot = (h + TRIE_OP_SIZE as i64) as usize;
            let l = self.op_hash.get(slot) as usize;
            if l == 0 {
                if self.ops.len() - 1 == TRIE_OP_SIZE {
                    return Err(Overflow { what: "pattern memory ops", size: TRIE_OP_SIZE });
                }
                let u = self.trie_used.get(lang as usize) as usize;
                if u == MAX_TRIE_OP {
                    return Err(Overflow { what: "pattern memory ops per language", size: MAX_TRIE_OP });
                }
                let u = (u + 1) as u16;
                self.trie_used.set(lang as usize, u);
                self.ops.push(TrieOp { distance: d as u8, num: n as u8, next: v, lang, val: u });
                self.op_hash.set(slot, (self.ops.len() - 1) as u16);
                return Ok(u);
            }
            let op = self.ops.get(l);
            if op.distance as usize == d && op.num as usize == n && op.next == v && op.lang == lang {
                return Ok(op.val);
            }
            if h > -(TRIE_OP_SIZE as i64) {
                h -= 1;
            } else {
                h = TRIE_OP_SIZE as i64;
            }
        }
    }

    fn new_trie_node(&mut self, q: usize, p: u32, first_child: bool, c: u8) -> Result<u32, Overflow> {
        if self.trie_c.len() - 1 == TRIE_SIZE {
            return Err(Overflow { what: "pattern memory", size: TRIE_SIZE });
        }
        self.trie_c.push(c);
        self.trie_o.push(0);
        self.trie_l.push(0);
        self.trie_r.push(p);
        let p = (self.trie_c.len() - 1) as u32;
        if first_child {
            self.trie_l.set(q, p);
        } else {
            self.trie_r.set(q, p);
        }
        Ok(p)
    }

    /// Adds one pattern to the linked trie (part 43, `new_patterns`). `letters` are lc-mapped codes with 0 for `.`;
    /// `digits` holds the k+1 hyphen levels. Returns whether the pattern was already present ("Duplicate pattern").
    pub fn insert_pattern(&mut self, lang: u8, letters: &[u8], digits: &[u8]) -> Result<bool, Overflow> {
        let k = letters.len();
        assert!(
            digits.len() == k + 1,
            "a pattern of {k} letters carries {} hyphen levels, not {}",
            k + 1,
            digits.len()
        );
        let mut hyf = digits.to_vec();
        if letters[0] == 0 {
            hyf[0] = 0;
        }
        if letters[k - 1] == 0 {
            hyf[k] = 0;
        }
        let mut s = Self::event(1);
        s.push(lang as u64);
        for (&c, &d) in letters.iter().zip(&hyf) {
            s.push(((c as u64) << 8) | d as u64);
        }
        s.push(hyf[k] as u64);
        self.absorb(s);
        let mut v = 0u16;
        for l in (0..=k).rev() {
            if hyf[l] != 0 {
                v = self.new_trie_op(k - l, hyf[l] as usize, v, lang)?;
            }
        }
        let mut q = 0usize;
        for c in std::iter::once(lang).chain(letters.iter().copied()) {
            let mut p = self.trie_l.get(q);
            let mut first_child = true;
            while p > 0 && c > self.trie_c.get(p as usize) {
                q = p as usize;
                p = self.trie_r.get(q);
                first_child = false;
            }
            if p == 0 || c < self.trie_c.get(p as usize) {
                p = self.new_trie_node(q, p, first_child, c)?;
            }
            q = p as usize;
        }
        let duplicate = self.trie_o.get(q) != 0;
        self.trie_o.set(q, v);
        Ok(duplicate)
    }

    /// e-TeX's \savinghyphcodes: stores the current `lc_code` table as the hyphenation codes of `lang`.
    pub fn store_hyph_codes(&mut self, lang: u8, lc_code: impl Fn(u8) -> u8) -> Result<(), Overflow> {
        let mut s = Self::event(2);
        s.push(lang as u64);
        let mut p = 0u32;
        let mut q;
        loop {
            q = p as usize;
            p = self.trie_r.get(q);
            if p == 0 || lang <= self.trie_c.get(p as usize) {
                break;
            }
        }
        if p == 0 || lang < self.trie_c.get(p as usize) {
            p = self.new_trie_node(q, p, false, lang)?;
        }
        q = p as usize;
        p = self.trie_l.get(q);
        let mut first_child = true;
        for c in 0..=255u8 {
            let code = lc_code(c);
            if code > 0 || (c == 255 && first_child) {
                s.push(((c as u64) << 8) | code as u64);
                if p == 0 {
                    p = self.new_trie_node(q, p, first_child, c)?;
                } else {
                    self.trie_c.set(p as usize, c);
                }
                self.trie_o.set(p as usize, code as u16);
                q = p as usize;
                p = self.trie_r.get(q);
                first_child = false;
            }
        }
        if first_child {
            self.trie_l.set(q, 0);
        } else {
            self.trie_r.set(q, 0);
        }
        self.absorb(s);
        Ok(())
    }

    /// e-TeX's `set_hyph_index`: where the saved hyph codes of `lang` live in the packed trie, or 0 to use `\lccode`.
    pub fn hyph_index(&self, lang: u8) -> u32 {
        match &self.packed {
            None => 0,
            Some(t) => {
                let z = t.hyph_start as usize + lang as usize;
                if t.chr[z] != lang { 0 } else { t.link[z] }
            }
        }
    }

    /// e-TeX's `set_lc_code`: the code that character `c` contributes to a word, 0 for a nonletter.
    pub fn hyph_code(&self, hyph_index: u32, c: u8, lc_code: impl Fn(u8) -> u8) -> u8 {
        if hyph_index == 0 {
            return lc_code(c);
        }
        let t = self.packed.as_deref().expect("a nonzero hyph_index points into the packed trie");
        let z = hyph_index as usize + c as usize;
        if t.chr[z] != c { 0 } else { t.op[z] as u8 }
    }

    fn word_hash(word: &[u8]) -> usize {
        word.iter().fold(0usize, |h, &c| (h + h + c as usize) % HYPH_PRIME)
    }

    /// Adds a `\hyphenation` word (lc-mapped codes) with hyphens after the given letter counts, replacing an equal word.
    pub fn insert_exception(&mut self, lang: u8, letters: &[u8], positions: &[u8]) -> Result<(), Overflow> {
        let word: Rc<[u8]> = letters.iter().copied().chain(std::iter::once(lang)).collect();
        let mut s = Self::event(3);
        for &c in word.iter() {
            s.push(c as u64);
        }
        s.push(u64::MAX);
        for &p in positions {
            s.push(p as u64);
        }
        self.absorb(s);
        let entry = Exception { word: word.clone(), positions: positions.into() };
        let mut h = Self::word_hash(&word);
        if self.hyph_next <= HYPH_PRIME {
            while self.hyph_next > 0 && self.hyph.get(self.hyph_next - 1).is_some() {
                self.hyph_next -= 1;
            }
        }
        if self.hyph_count == HYPH_SIZE || self.hyph_next == 0 {
            return Err(Overflow { what: "exception dictionary", size: HYPH_SIZE });
        }
        self.hyph_count += 1;
        while let Some(existing) = &self.hyph.v[h] {
            if existing.word == word {
                self.hyph_count -= 1;
                break;
            }
            if self.hyph_link.get(h) == 0 {
                self.hyph_link.set(h, self.hyph_next as u16);
                if self.hyph_next >= HYPH_SIZE {
                    self.hyph_next = HYPH_PRIME;
                }
                if self.hyph_next > HYPH_PRIME {
                    self.hyph_next += 1;
                }
            }
            h = self.hyph_link.get(h) as usize - 1;
        }
        self.hyph.set(h, Some(entry));
        Ok(())
    }

    fn find_exception(&self, letters: &[u8], lang: u8) -> Option<&[u8]> {
        let word = || letters.iter().copied().chain(std::iter::once(lang));
        let mut h = word().fold(0usize, |h, c| (h + h + c as usize) % HYPH_PRIME);
        loop {
            let e = self.hyph.v[h].as_ref()?;
            if e.word.len() == letters.len() + 1 && e.word.iter().copied().eq(word()) {
                return Some(&e.positions);
            }
            match self.hyph_link.v[h] {
                0 => return None,
                next => h = next as usize - 1,
            }
        }
    }

    /// Packs the linked trie (pdfTeX's `init_trie`). TeX does this when the first paragraph reaches its hyphenation
    /// pass; from then on `\patterns` is "Too late". The linked trie is left intact so a restore can unpack.
    pub fn init_trie(&mut self) -> Result<(), Overflow> {
        if self.packed.is_some() {
            return Ok(());
        }
        let packed = Packer::new(self).pack()?;
        self.packed = Some(Rc::new(packed));
        self.absorb(Self::event(4));
        Ok(())
    }

    /// Liang's algorithm with exception lookup (part 42) on `word` = hc[1..hn], already mapped through
    /// `hyph_code`, at most 63 codes. `l_hyf`/`r_hyf` are `norm_min` of \lefthyphenmin/\righthyphenmin.
    /// Returns every j with odd hyf[j], i.e. a hyphen may go between hc[j] and hc[j+1]; empty when hn < l_hyf+r_hyf.
    /// Requires `init_trie` to have run.
    pub fn hyphenate(&self, word: &[u8], lang: u8, l_hyf: usize, r_hyf: usize) -> Vec<usize> {
        let hn = word.len();
        if l_hyf == 0 || r_hyf == 0 || hn < l_hyf + r_hyf {
            return Vec::new();
        }
        let mut hyf = [0u8; MAX_WORD + 2];
        self.hyphenate_into(word, lang, l_hyf, r_hyf, &mut hyf);
        (l_hyf..=hn - r_hyf).filter(|&j| hyf[j] % 2 == 1).collect()
    }

    /// The `hyf` table of part 42 for `word` = hc[1..hn]: hyf[j] is odd where a hyphen may follow hc[j], and zero
    /// within `l_hyf` letters of the start and `r_hyf` of the end. Requires hn >= l_hyf + r_hyf >= 2 and `init_trie`.
    pub fn hyphenate_into(&self, word: &[u8], lang: u8, l_hyf: usize, r_hyf: usize, hyf: &mut [u8; MAX_WORD + 2]) {
        let t = self.packed.as_deref().expect("init_trie packs the trie before the first word is hyphenated");
        let hn = word.len();
        assert!(hn <= MAX_WORD, "TeX never collects more than {MAX_WORD} letters for hyphenation, got {hn}");
        hyf[..=hn].fill(0);
        if let Some(positions) = self.find_exception(word, lang) {
            for &k in positions {
                hyf[k as usize] = 1;
            }
        } else {
            let lang = lang as usize;
            if t.chr[lang + 1] as usize != lang {
                return;
            }
            let mut hc = [0u16; MAX_WORD + 3];
            for (i, &c) in word.iter().enumerate() {
                hc[i + 1] = c as u16;
            }
            hc[hn + 2] = 256;
            let root = t.link[lang + 1] as usize;
            for j in 0..=(hn + 1 - r_hyf) {
                let mut z = root + hc[j] as usize;
                let mut l = j;
                while hc[l] == t.chr[z] as u16 {
                    if t.op[z] != 0 {
                        let mut v = t.op[z] as usize;
                        loop {
                            v += t.op_start[lang] as usize;
                            let i = l - t.hyf_distance[v] as usize;
                            if t.hyf_num[v] > hyf[i] {
                                hyf[i] = t.hyf_num[v];
                            }
                            v = t.hyf_next[v] as usize;
                            if v == 0 {
                                break;
                            }
                        }
                    }
                    l += 1;
                    z = t.link[z] as usize + hc[l] as usize;
                }
            }
        }
        hyf[..l_hyf].fill(0);
        for j in 0..r_hyf {
            hyf[hn - j] = 0;
        }
    }
}

struct Packer<'a> {
    src: &'a Hyphenation,
    l: Vec<u32>,
    r: Vec<u32>,
    trie_ref: Vec<u32>,
    taken: Vec<bool>,
    trie_min: [u32; ALPHABET],
    link: Vec<u32>,
    back: Vec<u32>,
    chr: Vec<u8>,
    op: Vec<u16>,
    trie_max: usize,
}

impl<'a> Packer<'a> {
    fn new(src: &'a Hyphenation) -> Packer<'a> {
        let nodes = src.trie_c.len();
        Packer {
            src,
            l: src.trie_l.v.clone(),
            r: src.trie_r.v.clone(),
            trie_ref: vec![0; nodes],
            taken: vec![false; 1],
            trie_min: std::array::from_fn(|c| c as u32 + 1),
            link: vec![1],
            back: vec![0],
            chr: Vec::new(),
            op: Vec::new(),
            trie_max: 0,
        }
    }

    fn c(&self, p: u32) -> usize {
        self.src.trie_c.v[p as usize] as usize
    }

    fn compress(&mut self, p: u32, seen: &mut FxHashMap<(u8, u16, u32, u32), u32>) -> u32 {
        if p == 0 {
            return 0;
        }
        let i = p as usize;
        self.l[i] = self.compress(self.l[i], seen);
        self.r[i] = self.compress(self.r[i], seen);
        let key = (self.src.trie_c.v[i], self.src.trie_o.v[i], self.l[i], self.r[i]);
        *seen.entry(key).or_insert(p)
    }

    fn ensure_trie_max(&mut self, h: usize) -> Result<(), Overflow> {
        if self.trie_max < h + ALPHABET {
            if TRIE_SIZE <= h + ALPHABET {
                return Err(Overflow { what: "pattern memory", size: TRIE_SIZE });
            }
            let new_max = h + ALPHABET;
            self.link.resize(new_max + 1, 0);
            self.back.resize(new_max + 1, 0);
            self.taken.resize(new_max + 1, false);
            for m in self.trie_max + 1..=new_max {
                self.taken[m] = false;
                self.link[m] = (m + 1) as u32;
                self.back[m] = (m - 1) as u32;
            }
            self.trie_max = new_max;
        }
        Ok(())
    }

    fn first_fit(&mut self, p: u32) -> Result<(), Overflow> {
        let c = self.c(p);
        let mut z = self.trie_min[c] as usize;
        let h = loop {
            let h = z - c;
            self.ensure_trie_max(h)?;
            if !self.taken[h] {
                let mut q = self.r[p as usize];
                let mut fits = true;
                while q > 0 {
                    if self.link[h + self.c(q)] == 0 {
                        fits = false;
                        break;
                    }
                    q = self.r[q as usize];
                }
                if fits {
                    break h;
                }
            }
            z = self.link[z] as usize;
        };
        self.taken[h] = true;
        self.trie_ref[p as usize] = h as u32;
        let mut q = p;
        loop {
            let z = h + self.c(q);
            let mut l = self.back[z] as usize;
            let r = self.link[z];
            self.back[r as usize] = l as u32;
            self.link[l] = r;
            self.link[z] = 0;
            if l < ALPHABET {
                let ll = z.min(ALPHABET);
                while l < ll {
                    self.trie_min[l] = r;
                    l += 1;
                }
            }
            q = self.r[q as usize];
            if q == 0 {
                return Ok(());
            }
        }
    }

    fn trie_pack(&mut self, mut p: u32) -> Result<(), Overflow> {
        loop {
            let q = self.l[p as usize];
            if q > 0 && self.trie_ref[q as usize] == 0 {
                self.first_fit(q)?;
                self.trie_pack(q)?;
            }
            p = self.r[p as usize];
            if p == 0 {
                return Ok(());
            }
        }
    }

    fn trie_fix(&mut self, mut p: u32) {
        let z = self.trie_ref[p as usize] as usize;
        loop {
            let q = self.l[p as usize];
            let c = self.c(p);
            self.link[z + c] = self.trie_ref[q as usize];
            self.chr[z + c] = c as u8;
            self.op[z + c] = self.src.trie_o.v[p as usize];
            if q > 0 {
                self.trie_fix(q);
            }
            p = self.r[p as usize];
            if p == 0 {
                return;
            }
        }
    }

    fn sorted_ops(&self) -> (Vec<u8>, Vec<u8>, Vec<u16>, [u32; ALPHABET]) {
        let mut op_start = [0u32; ALPHABET];
        for j in 1..ALPHABET {
            op_start[j] = op_start[j - 1] + self.src.trie_used.v[j - 1] as u32;
        }
        let n = self.src.ops.len();
        let (mut distance, mut num, mut next) = (vec![0u8; n], vec![0u8; n], vec![0u16; n]);
        for op in &self.src.ops.v[1..] {
            let dest = (op_start[op.lang as usize] + op.val as u32) as usize;
            distance[dest] = op.distance;
            num[dest] = op.num;
            next[dest] = op.next;
        }
        (distance, num, next, op_start)
    }

    fn pack(mut self) -> Result<PackedTrie, Overflow> {
        let (hyf_distance, hyf_num, hyf_next, op_start) = self.sorted_ops();
        let mut seen = FxHashMap::default();
        let hyph_root = self.compress(self.r[0], &mut seen);
        self.r[0] = hyph_root;
        let trie_root = self.compress(self.l[0], &mut seen);
        self.l[0] = trie_root;
        let mut hyph_start = 0;
        if trie_root != 0 {
            self.first_fit(trie_root)?;
            self.trie_pack(trie_root)?;
        }
        if hyph_root != 0 {
            if trie_root == 0 {
                self.trie_min = std::array::from_fn(|c| c as u32 + 2);
            }
            self.first_fit(hyph_root)?;
            self.trie_pack(hyph_root)?;
            hyph_start = self.trie_ref[hyph_root as usize];
        }
        if self.trie_max == 0 {
            self.trie_max = ALPHABET;
            self.link = vec![0; ALPHABET + 1];
            self.chr = vec![0; ALPHABET + 1];
            self.op = vec![0; ALPHABET + 1];
        } else {
            self.chr = vec![0; self.trie_max + 1];
            self.op = vec![0; self.trie_max + 1];
            if hyph_root > 0 {
                self.trie_fix(hyph_root);
            }
            if trie_root > 0 {
                self.trie_fix(trie_root);
            }
            let mut r = 0usize;
            loop {
                let s = self.link[r] as usize;
                self.link[r] = 0;
                self.op[r] = 0;
                self.chr[r] = 0;
                r = s;
                if r > self.trie_max {
                    break;
                }
            }
            self.link.truncate(self.trie_max + 1);
        }
        self.chr[0] = b'?';
        Ok(PackedTrie {
            link: self.link,
            chr: self.chr,
            op: self.op,
            hyf_distance,
            hyf_num,
            hyf_next,
            op_start,
            hyph_start,
            trie_max: self.trie_max,
            op_count: self.src.ops.len() - 1,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(h: &mut Hyphenation, lang: u8, text: &str) -> bool {
        let mut letters = Vec::new();
        let mut digits = vec![0u8];
        for b in text.bytes() {
            if b.is_ascii_digit() {
                *digits.last_mut().unwrap() = b - b'0';
            } else {
                letters.push(if b == b'.' { 0 } else { b });
                digits.push(0);
            }
        }
        h.insert_pattern(lang, &letters, &digits).unwrap()
    }

    fn show(word: &str, at: &[usize]) -> String {
        let mut s = String::new();
        for (i, ch) in word.chars().enumerate() {
            s.push(ch);
            if at.contains(&(i + 1)) {
                s.push('-');
            }
        }
        s
    }

    fn tex_book_patterns() -> Hyphenation {
        let mut h = Hyphenation::new();
        for p in ["hy3ph", "he2n", "hen5at", "hena4", "1na", "n2at", "1tio", "2io", "o2n"] {
            assert!(!pattern(&mut h, 0, p));
        }
        h
    }

    #[test]
    fn liang_example_from_the_texbook() {
        let mut h = tex_book_patterns();
        h.init_trie().unwrap();
        let at = h.hyphenate(b"hyphenation", 0, 2, 3);
        assert_eq!(show("hyphenation", &at), "hy-phen-ation");
    }

    #[test]
    fn duplicate_pattern_is_reported_and_replaced() {
        let mut h = Hyphenation::new();
        assert!(!pattern(&mut h, 0, "a1b"));
        assert!(pattern(&mut h, 0, "a2b"));
        h.init_trie().unwrap();
        assert!(h.hyphenate(b"xxabxx", 0, 1, 1).is_empty());
    }

    #[test]
    fn languages_are_separate() {
        let mut h = Hyphenation::new();
        pattern(&mut h, 3, "a1b");
        h.init_trie().unwrap();
        assert_eq!(h.hyphenate(b"xxabxx", 3, 1, 1), vec![3]);
        assert!(h.hyphenate(b"xxabxx", 0, 1, 1).is_empty());
        assert!(h.hyphenate(b"xxabxx", 4, 1, 1).is_empty());
    }

    #[test]
    fn exceptions_override_patterns_and_replace_each_other() {
        let mut h = tex_book_patterns();
        h.insert_exception(0, b"hyphenation", &[4]).unwrap();
        h.insert_exception(0, b"hyphenation", &[2, 6]).unwrap();
        h.insert_exception(1, b"hyphenation", &[3]).unwrap();
        assert_eq!(h.exception_count(), 2);
        h.init_trie().unwrap();
        assert_eq!(h.hyphenate(b"hyphenation", 0, 2, 3), vec![2, 6]);
        assert_eq!(h.hyphenate(b"hyphenation", 1, 2, 3), vec![3]);
    }

    #[test]
    fn exception_chains_survive_many_colliding_words() {
        let mut h = Hyphenation::new();
        let words: Vec<Vec<u8>> = (0..3000u32)
            .map(|i| {
                format!("w{:x}q", i * 7919)
                    .bytes()
                    .map(|b| if b.is_ascii_digit() { b'a' + (b - b'0') } else { b })
                    .collect()
            })
            .collect();
        for (i, w) in words.iter().enumerate() {
            h.insert_exception(0, w, &[(i % (w.len() - 1)) as u8 + 1]).unwrap();
        }
        h.init_trie().unwrap();
        for (i, w) in words.iter().enumerate() {
            let pos = (i % (w.len() - 1)) + 1;
            assert_eq!(h.hyphenate(w, 0, 1, 1), vec![pos], "word {}", String::from_utf8_lossy(w));
        }
    }

    #[test]
    fn hyph_codes_live_beside_patterns() {
        let mut h = Hyphenation::new();
        pattern(&mut h, 2, "a1b");
        h.store_hyph_codes(2, |c| {
            if c.is_ascii_lowercase() {
                c
            } else if c.is_ascii_uppercase() {
                c + 32
            } else {
                0
            }
        })
        .unwrap();
        h.init_trie().unwrap();
        let idx = h.hyph_index(2);
        assert_ne!(idx, 0);
        assert_eq!(h.hyph_index(0), 0);
        assert_eq!(h.hyph_code(idx, b'Q', |_| 0), b'q');
        assert_eq!(h.hyph_code(idx, b'1', |_| 7), 0);
        assert_eq!(h.hyph_code(0, b'1', |_| 7), 7);
    }

    #[test]
    fn empty_tables_pack_into_256_cells() {
        let mut h = Hyphenation::new();
        h.init_trie().unwrap();
        assert_eq!(h.packed().unwrap().trie_max, 256);
        assert!(h.hyphenate(b"anything", 0, 2, 3).is_empty());
    }

    #[test]
    fn restore_rewinds_patterns_exceptions_packing_and_hash() {
        let mut h = Hyphenation::new();
        pattern(&mut h, 0, "a1b");
        h.insert_exception(0, b"abcd", &[1]).unwrap();
        let cp = h.checkpoint();
        let hash0 = h.hash();
        let nodes0 = h.pattern_nodes();
        pattern(&mut h, 0, "c1d");
        pattern(&mut h, 0, "a3b");
        h.insert_exception(0, b"abcd", &[2]).unwrap();
        h.insert_exception(0, b"xyzw", &[2]).unwrap();
        h.init_trie().unwrap();
        assert_eq!(h.hyphenate(b"xxcdxx", 0, 1, 1), vec![3]);
        h.restore(&cp);
        assert!(h.trie_not_ready());
        assert_eq!(h.hash(), hash0);
        assert_eq!(h.pattern_nodes(), nodes0);
        assert_eq!(h.exception_count(), 1);
        let mut fresh = Hyphenation::new();
        pattern(&mut fresh, 0, "a1b");
        fresh.insert_exception(0, b"abcd", &[1]).unwrap();
        assert_eq!(fresh.hash(), h.hash());
        h.init_trie().unwrap();
        fresh.init_trie().unwrap();
        for w in [&b"xxabxx"[..], b"xxcdxx", b"abcd", b"xyzw"] {
            assert_eq!(h.hyphenate(w, 0, 1, 1), fresh.hyphenate(w, 0, 1, 1));
        }
        assert_eq!(h.packed().unwrap().trie_max, fresh.packed().unwrap().trie_max);
    }

    #[test]
    fn restore_after_packing_keeps_the_trie() {
        let mut h = tex_book_patterns();
        h.init_trie().unwrap();
        let cp = h.checkpoint();
        h.insert_exception(0, b"hyphenation", &[5]).unwrap();
        assert_eq!(h.hyphenate(b"hyphenation", 0, 2, 3), vec![5]);
        h.restore(&cp);
        assert!(!h.trie_not_ready());
        assert_eq!(show("hyphenation", &h.hyphenate(b"hyphenation", 0, 2, 3)), "hy-phen-ation");
    }
}

mod saved {
    use super::*;
    use crate::fmtfile::{Load, Loaded, Reader, Save, Writer};

    impl<T: Clone + Save> Save for JVec<T> {
        fn save(&self, w: &mut Writer) {
            w.save(&self.v);
            w.save(&self.undo);
            w.save(&self.base);
        }
    }

    impl<T: Clone + Load> Load for JVec<T> {
        fn load(r: &mut Reader) -> Loaded<JVec<T>> {
            Ok(JVec { v: r.load()?, undo: r.load()?, base: r.load()? })
        }
    }

    crate::saved_fields!(TrieOp { distance, num, next, lang, val });
    crate::saved_fields!(Exception { word, positions });
    crate::saved_fields!(PackedTrie {
        link,
        chr,
        op,
        hyf_distance,
        hyf_num,
        hyf_next,
        op_start,
        hyph_start,
        trie_max,
        op_count
    });

    impl Save for Rc<PackedTrie> {
        fn save(&self, w: &mut Writer) {
            w.shared(self, |w| (**self).save(w));
        }
    }

    impl Load for Rc<PackedTrie> {
        fn load(r: &mut Reader) -> Loaded<Rc<PackedTrie>> {
            r.shared(|r| Ok(Rc::new(r.load::<PackedTrie>()?)))
        }
    }

    crate::saved_fields!(Hyphenation {
        trie_c,
        trie_o,
        trie_l,
        trie_r,
        op_hash,
        trie_used,
        ops,
        hyph,
        hyph_link,
        hyph_count,
        hyph_next,
        packed,
        hash
    });
}
