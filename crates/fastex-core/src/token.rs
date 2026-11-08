use crate::cmd::Cmd;
use crate::hash::{Domain, H128, Stream};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CsId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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

pub fn hash_tokens(toks: &[Token]) -> H128 {
    if cfg!(feature = "no-journal") {
        return H128::default();
    }
    let mut s = Stream::new(Domain::Tokens);
    for t in toks {
        s.push(t.0 as u64);
    }
    s.finish()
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
}

impl Macro {
    pub fn new(toks: Vec<Token>, body_start: usize, flags: MacroFlags) -> Macro {
        if cfg!(feature = "no-journal") {
            return Macro { toks: toks.into(), body_start: body_start as u32, flags, hash: H128::default() };
        }
        let mut s = Stream::new(Domain::Macro);
        s.push(flags.0 as u64);
        for t in &toks {
            s.push(t.0 as u64);
        }
        s.push(body_start as u64);
        Macro { toks: toks.into(), body_start: body_start as u32, flags, hash: s.finish() }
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
