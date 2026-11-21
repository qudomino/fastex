//! The encoding of a [`crate::format::Format`] saved to disk: every value of the
//! format in a fixed order, with each shared allocation written once and referred
//! to afterwards, so that a loaded format shares exactly what the built one did.
//! TeX observes sharing: e-TeX's `\tracingassigns` reports a reassignment when a
//! meaning or token list is the same reference as before.

use crate::hash::H128;
use rustc_hash::FxHashMap;
use std::any::Any;
use std::rc::Rc;

#[derive(Debug)]
pub enum LoadError {
    Truncated,
    Invalid(&'static str),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Truncated => f.write_str("the saved format ends early"),
            LoadError::Invalid(what) => write!(f, "the saved format holds an invalid {what}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// A value the format holds that has no encoding, so the format cannot be saved.
#[derive(Debug)]
pub struct Unsavable(pub &'static str);

impl std::fmt::Display for Unsavable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the format holds {}, which fastex cannot save to disk", self.0)
    }
}

impl std::error::Error for Unsavable {}

pub type Loaded<T> = Result<T, LoadError>;

#[derive(Default)]
pub struct Writer {
    pub bytes: Vec<u8>,
    shared: FxHashMap<usize, u32>,
    pub unsavable: Option<&'static str>,
}

pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    shared: Vec<Box<dyn Any>>,
}

pub trait Save {
    fn save(&self, w: &mut Writer);
}

pub trait Load: Sized {
    fn load(r: &mut Reader) -> Loaded<Self>;
}

impl Writer {
    pub fn put(&mut self, b: &[u8]) {
        self.bytes.extend_from_slice(b);
    }

    pub fn save<T: Save + ?Sized>(&mut self, v: &T) {
        v.save(self);
    }

    /// Records that the format holds something without an encoding; the first such
    /// value is reported, and the bytes are not used.
    pub fn refuse(&mut self, what: &'static str) {
        self.unsavable.get_or_insert(what);
    }

    /// Writes `rc` once: the first time in full, after that as a reference to it.
    pub fn shared<T: ?Sized>(&mut self, rc: &Rc<T>, body: impl FnOnce(&mut Writer)) {
        let address = Rc::as_ptr(rc) as *const u8 as usize;
        match self.shared.get(&address) {
            Some(&id) => {
                self.save(&true);
                self.save(&id);
            }
            None => {
                let id = self.shared.len() as u32;
                self.shared.insert(address, id);
                self.save(&false);
                body(self);
            }
        }
    }
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes, pos: 0, shared: Vec::new() }
    }

    pub fn take(&mut self, n: usize) -> Loaded<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.bytes.len()).ok_or(LoadError::Truncated)?;
        let b = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(b)
    }

    pub fn load<T: Load>(&mut self) -> Loaded<T> {
        T::load(self)
    }

    pub fn at_end(&self) -> bool {
        self.pos == self.bytes.len()
    }

    pub fn shared<T: ?Sized + 'static>(
        &mut self,
        body: impl FnOnce(&mut Reader<'a>) -> Loaded<Rc<T>>,
    ) -> Loaded<Rc<T>> {
        if self.load::<bool>()? {
            let id: u32 = self.load()?;
            let any = self.shared.get(id as usize).ok_or(LoadError::Invalid("shared reference"))?;
            return any.downcast_ref::<Rc<T>>().cloned().ok_or(LoadError::Invalid("shared reference"));
        }
        let id = self.shared.len();
        self.shared.push(Box::new(()));
        let rc = body(self)?;
        self.shared[id] = Box::new(rc.clone());
        Ok(rc)
    }
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Save for $t {
            fn save(&self, w: &mut Writer) {
                w.put(&self.to_le_bytes());
            }
        }
        impl Load for $t {
            fn load(r: &mut Reader) -> Loaded<$t> {
                let b = r.take(std::mem::size_of::<$t>())?;
                Ok(<$t>::from_le_bytes(b.try_into().expect("the size of the type")))
            }
        }
    )*};
}

numbers!(u8, u16, u32, u64, i8, i32, i64, f64);

impl Save for usize {
    fn save(&self, w: &mut Writer) {
        (*self as u64).save(w);
    }
}

impl Load for usize {
    fn load(r: &mut Reader) -> Loaded<usize> {
        usize::try_from(r.load::<u64>()?).map_err(|_| LoadError::Invalid("length"))
    }
}

impl Save for bool {
    fn save(&self, w: &mut Writer) {
        (*self as u8).save(w);
    }
}

impl Load for bool {
    fn load(r: &mut Reader) -> Loaded<bool> {
        match r.load::<u8>()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(LoadError::Invalid("flag")),
        }
    }
}

impl Save for crate::cmd::Cmd {
    fn save(&self, w: &mut Writer) {
        self.0.save(w);
    }
}

impl Load for crate::cmd::Cmd {
    fn load(r: &mut Reader) -> Loaded<crate::cmd::Cmd> {
        Ok(crate::cmd::Cmd(r.load()?))
    }
}

impl Save for H128 {
    fn save(&self, w: &mut Writer) {
        self.0.save(w);
        self.1.save(w);
    }
}

impl Load for H128 {
    fn load(r: &mut Reader) -> Loaded<H128> {
        Ok(H128(r.load()?, r.load()?))
    }
}

impl Save for str {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        w.put(self.as_bytes());
    }
}

fn load_str<'a>(r: &mut Reader<'a>) -> Loaded<&'a str> {
    let n: usize = r.load()?;
    std::str::from_utf8(r.take(n)?).map_err(|_| LoadError::Invalid("string"))
}

impl Save for String {
    fn save(&self, w: &mut Writer) {
        self.as_str().save(w);
    }
}

impl Load for String {
    fn load(r: &mut Reader) -> Loaded<String> {
        Ok(load_str(r)?.to_string())
    }
}

impl Save for Box<str> {
    fn save(&self, w: &mut Writer) {
        (**self).save(w);
    }
}

impl Load for Box<str> {
    fn load(r: &mut Reader) -> Loaded<Box<str>> {
        Ok(load_str(r)?.into())
    }
}

impl Save for Rc<str> {
    fn save(&self, w: &mut Writer) {
        w.shared(self, |w| (**self).save(w));
    }
}

impl Load for Rc<str> {
    fn load(r: &mut Reader) -> Loaded<Rc<str>> {
        r.shared(|r| Ok(Rc::from(load_str(r)?)))
    }
}

impl<T: Save> Save for [T] {
    fn save(&self, w: &mut Writer) {
        self.len().save(w);
        for x in self {
            x.save(w);
        }
    }
}

fn load_vec<T: Load>(r: &mut Reader) -> Loaded<Vec<T>> {
    let n: usize = r.load()?;
    let mut v = Vec::with_capacity(n.min(r.bytes.len()));
    for _ in 0..n {
        v.push(r.load()?);
    }
    Ok(v)
}

impl<T: Save> Save for Vec<T> {
    fn save(&self, w: &mut Writer) {
        self.as_slice().save(w);
    }
}

impl<T: Load> Load for Vec<T> {
    fn load(r: &mut Reader) -> Loaded<Vec<T>> {
        load_vec(r)
    }
}

impl<T: Save> Save for Box<[T]> {
    fn save(&self, w: &mut Writer) {
        (**self).save(w);
    }
}

impl<T: Load> Load for Box<[T]> {
    fn load(r: &mut Reader) -> Loaded<Box<[T]>> {
        Ok(load_vec(r)?.into())
    }
}

impl<T: Save + 'static> Save for Rc<[T]> {
    fn save(&self, w: &mut Writer) {
        w.shared(self, |w| (**self).save(w));
    }
}

impl<T: Load + 'static> Load for Rc<[T]> {
    fn load(r: &mut Reader) -> Loaded<Rc<[T]>> {
        r.shared(|r| Ok(load_vec(r)?.into()))
    }
}

impl<T: Save> Save for Option<T> {
    fn save(&self, w: &mut Writer) {
        match self {
            None => false.save(w),
            Some(x) => {
                true.save(w);
                x.save(w);
            }
        }
    }
}

impl<T: Load> Load for Option<T> {
    fn load(r: &mut Reader) -> Loaded<Option<T>> {
        Ok(if r.load::<bool>()? { Some(r.load()?) } else { None })
    }
}

impl<T: Save, const N: usize> Save for [T; N] {
    fn save(&self, w: &mut Writer) {
        for x in self {
            x.save(w);
        }
    }
}

impl<T: Load, const N: usize> Load for [T; N] {
    fn load(r: &mut Reader) -> Loaded<[T; N]> {
        let v = (0..N).map(|_| r.load()).collect::<Loaded<Vec<T>>>()?;
        Ok(v.try_into().unwrap_or_else(|_| unreachable!("N elements were read")))
    }
}

impl<T: Save + ?Sized> Save for &T {
    fn save(&self, w: &mut Writer) {
        (**self).save(w);
    }
}

macro_rules! tuples {
    ($(($($n:tt $t:ident),*)),*) => {$(
        impl<$($t: Save),*> Save for ($($t,)*) {
            fn save(&self, w: &mut Writer) {
                $( self.$n.save(w); )*
            }
        }
    )*};
}

tuples!((0 A, 1 B, 2 C), (0 A, 1 B, 2 C, 3 D));

impl<A: Save, B: Save> Save for (A, B) {
    fn save(&self, w: &mut Writer) {
        self.0.save(w);
        self.1.save(w);
    }
}

impl<A: Load, B: Load> Load for (A, B) {
    fn load(r: &mut Reader) -> Loaded<(A, B)> {
        Ok((r.load()?, r.load()?))
    }
}

/// `Save` and `Load` for a struct whose fields all have them, written in the order given.
#[macro_export]
macro_rules! saved_fields {
    ($t:ty { $($f:ident),* $(,)? }) => {
        impl $crate::fmtfile::Save for $t {
            fn save(&self, w: &mut $crate::fmtfile::Writer) {
                $( w.save(&self.$f); )*
            }
        }
        impl $crate::fmtfile::Load for $t {
            fn load(r: &mut $crate::fmtfile::Reader) -> $crate::fmtfile::Loaded<$t> {
                Ok(Self { $( $f: r.load()? ),* })
            }
        }
    };
}
