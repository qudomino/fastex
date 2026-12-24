use crate::cmd::Cmd;
use crate::hash::H128;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use xxhash_rust::xxh3::xxh3_128_with_seed;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CsId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Token(pub u32);

const CS_FLAG: u32 = 1 << 31;
const CHR_BITS: u32 = 21;
const CHR_MASK: u32 = (1 << CHR_BITS) - 1;

impl Token {
    #[inline]
    pub const fn char(cmd: Cmd, chr: u32) -> Token {
        Token(((cmd.0 as u32) << CHR_BITS) | chr)
    }

    #[inline]
    pub const fn cs(id: CsId) -> Token {
        Token(CS_FLAG | id.0)
    }

    #[inline]
    pub const fn is_cs(self) -> bool {
        self.0 & CS_FLAG != 0
    }

    #[inline]
    pub const fn cs_id(self) -> CsId {
        CsId(self.0 & !CS_FLAG)
    }

    #[inline]
    pub const fn cmd(self) -> Cmd {
        Cmd((self.0 >> CHR_BITS) as u8)
    }

    #[inline]
    pub const fn chr(self) -> u32 {
        self.0 & CHR_MASK
    }

    #[inline]
    pub fn as_cs(self) -> Option<CsId> {
        if self.is_cs() { Some(self.cs_id()) } else { None }
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_cs() {
            write!(f, "cs{}", self.cs_id().0)
        } else {
            write!(f, "({},{:?})", self.cmd().0, char::from_u32(self.chr()).unwrap_or('?'))
        }
    }
}

#[derive(Clone)]
pub struct TokList {
    pub toks: Rc<[Token]>,
    pub hash: H128,
}

impl TokList {
    pub fn new(toks: Vec<Token>) -> TokList {
        let hash = hash_tokens(&toks);
        TokList { toks: toks.into(), hash }
    }

    pub fn empty() -> TokList {
        TokList::new(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.toks.is_empty()
    }
}

impl PartialEq for TokList {
    fn eq(&self, o: &TokList) -> bool {
        Rc::ptr_eq(&self.toks, &o.toks) || (self.hash == o.hash && self.toks == o.toks)
    }
}

pub fn token_bytes(toks: &[Token]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(toks.as_ptr().cast::<u8>(), std::mem::size_of_val(toks)) }
}

const TOKENS_SEED: u64 = 0x746f_6b65_6e73_0000;
const MACRO_SEED: u64 = 0x6d61_6372_6f00_0000;

fn split(h: u128) -> H128 {
    H128(h as u64, (h >> 64) as u64)
}

pub fn hash_tokens(toks: &[Token]) -> H128 {
    if cfg!(feature = "no-journal") {
        return H128::default();
    }
    split(xxh3_128_with_seed(token_bytes(toks), TOKENS_SEED))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MacroFlags(pub u8);

impl MacroFlags {
    pub const LONG: u8 = 1;
    pub const OUTER: u8 = 2;
    pub const PROTECTED: u8 = 4;

    pub fn long(self) -> bool {
        self.0 & Self::LONG != 0
    }
    pub fn outer(self) -> bool {
        self.0 & Self::OUTER != 0
    }
    pub fn protected(self) -> bool {
        self.0 & Self::PROTECTED != 0
    }
}

pub struct Macro {
    pub toks: Rc<[Token]>,
    pub body_start: u32,
    pub flags: MacroFlags,
    pub hash: H128,
    /// Whether the body was expanded from a line number, as `\edef\x{\the\inputlineno}`
    /// makes it. Such a body counts as line-number state: it is hashed with the line
    /// numbers, and using it counts as reading a line number.
    pub holds_line_number: bool,
    pub identity: Identity,
}

/// Which macros count as the very same one, as opposed to equal ones: those with the same
/// number. A re-run gives a macro the number of the one it stands for in the recorded run.
/// A macro has none until it is first stored.
#[derive(Clone, Default)]
pub struct Identity(Cell<u64>);

impl Identity {
    pub fn number(&self) -> Option<u64> {
        Some(self.0.get()).filter(|&n| n != 0)
    }

    pub fn set(&self, number: u64) {
        self.0.set(number);
    }
}

/// Gives out numbers that no two macros of the process share, which it takes in blocks.
#[derive(Default)]
pub struct IdentityNumbers {
    next: u64,
    end: u64,
    /// The macros of the run given a number during a trial, each with the one it had.
    shared: Option<Vec<(Rc<Macro>, u64)>>,
}

impl Clone for IdentityNumbers {
    fn clone(&self) -> IdentityNumbers {
        IdentityNumbers::default()
    }
}

impl IdentityNumbers {
    pub const BLOCK: u64 = 1 << 20;

    pub fn for_trials() -> IdentityNumbers {
        IdentityNumbers { shared: Some(Vec::new()), ..IdentityNumbers::default() }
    }

    #[cold]
    pub fn note_shared(&mut self, mac: &Rc<Macro>) {
        if let Some(shared) = &mut self.shared {
            shared.push((mac.clone(), mac.identity.0.get()));
        }
    }

    pub fn put_shared_back(self) {
        for (mac, number) in self.shared.into_iter().flatten().rev() {
            mac.identity.set(number);
        }
    }

    #[inline]
    pub fn fresh(&mut self) -> u64 {
        if self.next == self.end {
            static BLOCKS: AtomicU64 = AtomicU64::new(0);
            self.next = BLOCKS.fetch_add(1, Ordering::Relaxed) * Self::BLOCK + 1;
            self.end = self.next + Self::BLOCK;
        }
        self.next += 1;
        self.next - 1
    }
}

impl Macro {
    pub fn new(toks: Vec<Token>, body_start: usize, flags: MacroFlags) -> Macro {
        let hash = if cfg!(feature = "no-journal") {
            H128::default()
        } else {
            let seed = MACRO_SEED ^ ((body_start as u64) << 8) ^ flags.0 as u64;
            split(xxh3_128_with_seed(token_bytes(&toks), seed))
        };
        Macro {
            toks: toks.into(),
            body_start: body_start as u32,
            flags,
            hash,
            holds_line_number: false,
            identity: Identity::default(),
        }
    }

    pub fn params(&self) -> &[Token] {
        &self.toks[..self.body_start as usize]
    }

    pub fn body(&self) -> &[Token] {
        &self.toks[self.body_start as usize..]
    }

    pub fn cmd(&self) -> Cmd {
        Cmd(Cmd::CALL.0 + (self.flags.0 & (MacroFlags::LONG | MacroFlags::OUTER)))
    }
}

mod saved {
    use super::*;
    use crate::fmtfile::{Load, Loaded, Reader, Save, Writer};

    impl Save for Token {
        fn save(&self, w: &mut Writer) {
            self.0.save(w);
        }
    }

    impl Load for Token {
        fn load(r: &mut Reader) -> Loaded<Token> {
            Ok(Token(r.load()?))
        }
    }

    impl Save for CsId {
        fn save(&self, w: &mut Writer) {
            self.0.save(w);
        }
    }

    impl Load for CsId {
        fn load(r: &mut Reader) -> Loaded<CsId> {
            Ok(CsId(r.load()?))
        }
    }

    impl Save for MacroFlags {
        fn save(&self, w: &mut Writer) {
            self.0.save(w);
        }
    }

    impl Load for MacroFlags {
        fn load(r: &mut Reader) -> Loaded<MacroFlags> {
            Ok(MacroFlags(r.load()?))
        }
    }

    impl Save for Identity {
        fn save(&self, _: &mut Writer) {}
    }

    impl Load for Identity {
        fn load(_: &mut Reader) -> Loaded<Identity> {
            Ok(Identity::default())
        }
    }

    crate::saved_fields!(Macro { toks, body_start, flags, hash, holds_line_number, identity });
    crate::saved_fields!(TokList { toks, hash });
}
