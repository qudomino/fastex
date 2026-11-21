use crate::hash::{Domain, H128, Stream, variant_key};
use crate::token::CsId;
use rustc_hash::FxHashMap;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CsName {
    Active(u32),
    Single(u32),
    Multi(Box<str>),
    Frozen(Frozen, &'static str),
    FontId(u32, Box<str>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Frozen {
    Protection,
    Cr,
    EndGroup,
    Right,
    Fi,
    EndTemplate,
    EndV,
    Relax,
    EndWrite,
    DontExpand,
    Primitive,
    Special,
    NullFont,
    Undefined,
}

const FROZEN: &[(Frozen, &str)] = &[
    (Frozen::Protection, "inaccessible"),
    (Frozen::Cr, "cr"),
    (Frozen::EndGroup, "endgroup"),
    (Frozen::Right, "right"),
    (Frozen::Fi, "fi"),
    (Frozen::EndTemplate, "endtemplate"),
    (Frozen::EndV, "endtemplate"),
    (Frozen::Relax, "relax"),
    (Frozen::EndWrite, "endwrite"),
    (Frozen::DontExpand, "notexpanded:"),
    (Frozen::Primitive, "pdfprimitive"),
    (Frozen::Special, "special"),
    (Frozen::NullFont, "nullfont"),
    (Frozen::Undefined, "undefined"),
];

#[derive(Clone)]
pub struct Interner {
    names: Vec<CsName>,
    name_hashes: Vec<u64>,
    multi: FxHashMap<Box<str>, CsId>,
    active_low: Vec<CsId>,
    single_low: Vec<CsId>,
    active_high: FxHashMap<u32, CsId>,
    single_high: FxHashMap<u32, CsId>,
    font_ids: FxHashMap<u32, CsId>,
    frozen_base: u32,
    null_cs: CsId,
}

const LOW: u32 = 256;

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Interner {
    pub fn new() -> Interner {
        let mut i = Interner {
            names: Vec::new(),
            name_hashes: Vec::new(),
            multi: FxHashMap::default(),
            active_low: Vec::new(),
            single_low: Vec::new(),
            active_high: FxHashMap::default(),
            single_high: FxHashMap::default(),
            font_ids: FxHashMap::default(),
            frozen_base: 0,
            null_cs: CsId(0),
        };
        for c in 0..LOW {
            let id = i.push(CsName::Active(c));
            i.active_low.push(id);
        }
        for c in 0..LOW {
            let id = i.push(CsName::Single(c));
            i.single_low.push(id);
        }
        i.null_cs = i.multi("");
        i.frozen_base = i.names.len() as u32;
        for &(f, name) in FROZEN {
            i.push(CsName::Frozen(f, name));
        }
        i
    }

    fn push(&mut self, name: CsName) -> CsId {
        let id = CsId(self.names.len() as u32);
        self.name_hashes.push(name_hash(&name));
        self.names.push(name);
        id
    }

    #[inline]
    pub fn active(&mut self, c: u32) -> CsId {
        if c < LOW {
            return self.active_low[c as usize];
        }
        if let Some(&id) = self.active_high.get(&c) {
            return id;
        }
        let id = self.push(CsName::Active(c));
        self.active_high.insert(c, id);
        id
    }

    #[inline]
    pub fn single(&mut self, c: u32) -> CsId {
        if c < LOW {
            return self.single_low[c as usize];
        }
        if let Some(&id) = self.single_high.get(&c) {
            return id;
        }
        let id = self.push(CsName::Single(c));
        self.single_high.insert(c, id);
        id
    }

    #[inline]
    pub fn multi(&mut self, name: &str) -> CsId {
        if let Some(&id) = self.multi.get(name) {
            return id;
        }
        let id = self.push(CsName::Multi(name.into()));
        self.multi.insert(name.into(), id);
        id
    }

    pub fn from_chars(&mut self, chars: &[u32]) -> CsId {
        match chars {
            [] => self.null_cs,
            [c] => self.single(*c),
            _ => with_name(chars, |s| self.multi(s)),
        }
    }

    pub fn lookup_chars(&self, chars: &[u32]) -> Option<CsId> {
        match chars {
            [] => Some(self.null_cs),
            [c] if *c < LOW => Some(self.single_low[*c as usize]),
            [c] => self.single_high.get(c).copied(),
            _ => with_name(chars, |s| self.multi.get(s).copied()),
        }
    }

    pub fn font_id(&mut self, font: u32, text: &str) -> CsId {
        if let Some(&id) = self.font_ids.get(&font) {
            self.names[id.0 as usize] = CsName::FontId(font, text.into());
            return id;
        }
        let id = self.push(CsName::FontId(font, text.into()));
        self.font_ids.insert(font, id);
        id
    }

    pub fn null_cs(&self) -> CsId {
        self.null_cs
    }

    pub fn frozen(&self, f: Frozen) -> CsId {
        let k = FROZEN.iter().position(|&(g, _)| g == f).unwrap();
        CsId(self.frozen_base + k as u32)
    }

    pub fn is_frozen(&self, id: CsId) -> bool {
        (id.0 >= self.frozen_base && id.0 < self.frozen_base + FROZEN.len() as u32)
            || matches!(self.names[id.0 as usize], CsName::FontId(..))
    }

    pub fn name(&self, id: CsId) -> &CsName {
        &self.names[id.0 as usize]
    }

    pub fn name_hash(&self, id: CsId) -> u64 {
        self.name_hashes[id.0 as usize]
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn multiletter_count(&self) -> usize {
        self.multi.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

const LONGEST_NAME_ON_STACK: usize = 128;

/// Calls `f` with `chars` as a string, spelled as `char::from_u32` reads them, without
/// allocating when the name is short and ASCII.
fn with_name<T>(chars: &[u32], f: impl FnOnce(&str) -> T) -> T {
    if chars.len() <= LONGEST_NAME_ON_STACK && chars.iter().all(|&c| c < 0x80) {
        let mut bytes = [0u8; LONGEST_NAME_ON_STACK];
        for (b, &c) in bytes.iter_mut().zip(chars) {
            *b = c as u8;
        }
        f(std::str::from_utf8(&bytes[..chars.len()]).expect("ASCII is UTF-8"))
    } else {
        let s: String = chars.iter().map(|&c| char::from_u32(c).unwrap_or('\u{fffd}')).collect();
        f(&s)
    }
}

fn name_hash(name: &CsName) -> u64 {
    let mut s = Stream::new(Domain::CsName);
    s.push(variant_key(name));
    match name {
        CsName::Active(c) | CsName::Single(c) => s.push(*c as u64),
        CsName::Multi(n) => n.chars().for_each(|c| s.push(c as u64)),
        CsName::Frozen(f, _) => s.push(*f as u64),
        CsName::FontId(f, _) => s.push(*f as u64),
    }
    let H128(a, _) = s.finish();
    a
}

mod saved {
    use super::*;
    use crate::fmtfile::{Load, LoadError, Loaded, Reader, Save, Writer};

    impl Save for Interner {
        fn save(&self, w: &mut Writer) {
            self.names.len().save(w);
            for name in &self.names {
                match name {
                    CsName::Active(c) => (0u8, *c).save(w),
                    CsName::Single(c) => (1u8, *c).save(w),
                    CsName::Multi(s) => (2u8, s).save(w),
                    CsName::Frozen(f, _) => (3u8, FROZEN.iter().position(|&(g, _)| g == *f).unwrap()).save(w),
                    CsName::FontId(font, text) => (4u8, *font, text).save(w),
                }
            }
            w.save(&self.frozen_base);
            w.save(&self.null_cs);
        }
    }

    /// Rebuilds the maps from the names in the order they were made, so that every
    /// control sequence keeps its id.
    impl Load for Interner {
        fn load(r: &mut Reader) -> Loaded<Interner> {
            let mut i = Interner {
                names: Vec::new(),
                name_hashes: Vec::new(),
                multi: FxHashMap::default(),
                active_low: Vec::new(),
                single_low: Vec::new(),
                active_high: FxHashMap::default(),
                single_high: FxHashMap::default(),
                font_ids: FxHashMap::default(),
                frozen_base: 0,
                null_cs: CsId(0),
            };
            let n: usize = r.load()?;
            for _ in 0..n {
                let name = match r.load::<u8>()? {
                    0 => CsName::Active(r.load()?),
                    1 => CsName::Single(r.load()?),
                    2 => CsName::Multi(r.load()?),
                    3 => {
                        let k: usize = r.load()?;
                        let &(f, s) = FROZEN.get(k).ok_or(LoadError::Invalid("frozen control sequence"))?;
                        CsName::Frozen(f, s)
                    }
                    4 => CsName::FontId(r.load()?, r.load()?),
                    _ => return Err(LoadError::Invalid("control sequence name")),
                };
                let id = CsId(i.names.len() as u32);
                match &name {
                    CsName::Active(c) if *c < LOW => i.active_low.push(id),
                    CsName::Active(c) => drop(i.active_high.insert(*c, id)),
                    CsName::Single(c) if *c < LOW => i.single_low.push(id),
                    CsName::Single(c) => drop(i.single_high.insert(*c, id)),
                    CsName::Multi(s) => drop(i.multi.insert(s.clone(), id)),
                    CsName::Frozen(..) => {}
                    CsName::FontId(font, _) => drop(i.font_ids.insert(*font, id)),
                }
                i.push(name);
            }
            i.frozen_base = r.load()?;
            i.null_cs = r.load()?;
            if i.active_low.len() != LOW as usize || i.single_low.len() != LOW as usize {
                return Err(LoadError::Invalid("control sequence table"));
            }
            Ok(i)
        }
    }
}
