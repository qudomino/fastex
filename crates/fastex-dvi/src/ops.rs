//! DVI opcode decoding, shared by DVI files and virtual font packets.

use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum DviError {
    #[error("unexpected end of data at byte {0}")]
    Truncated(usize),
    #[error("undefined DVI opcode {opcode} at byte {pos}")]
    UndefinedOpcode { opcode: u8, pos: usize },
    #[error("file does not start with a DVI preamble (found byte {0:#04x})")]
    NoPreamble(u8),
    #[error("unsupported DVI id byte {0}; expected 2")]
    BadId(u8),
    #[error("opcode {opcode} at byte {pos} is not allowed {context}")]
    Misplaced {
        opcode: u8,
        pos: usize,
        context: &'static str,
    },
    #[error("pop at byte {0} without a matching push")]
    StackUnderflow(usize),
    #[error("malformed virtual font: {0}")]
    BadVirtualFont(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontDef {
    pub number: u32,
    pub checksum: u32,
    pub scale: i32,
    pub design_size: i32,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op<'a> {
    SetChar(u32),
    PutChar(u32),
    SetRule {
        height: i32,
        width: i32,
    },
    PutRule {
        height: i32,
        width: i32,
    },
    Nop,
    Bop {
        counts: [i32; 10],
        previous: i32,
    },
    Eop,
    Push,
    Pop,
    Right(i32),
    W(Option<i32>),
    X(Option<i32>),
    Down(i32),
    Y(Option<i32>),
    Z(Option<i32>),
    Font(u32),
    Special(&'a [u8]),
    FontDef(FontDef),
    Pre {
        num: u32,
        den: u32,
        mag: u32,
        comment: &'a [u8],
    },
    Post,
    PostPost,
}

pub struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, pos: 0 }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], DviError> {
        let slice = self
            .data
            .get(self.pos..self.pos + n)
            .ok_or(DviError::Truncated(self.pos))?;
        self.pos += n;
        Ok(slice)
    }

    pub fn unsigned(&mut self, n: usize) -> Result<u32, DviError> {
        Ok(self
            .bytes(n)?
            .iter()
            .fold(0u32, |acc, &b| (acc << 8) | b as u32))
    }

    pub fn signed(&mut self, n: usize) -> Result<i32, DviError> {
        let raw = self.unsigned(n)?;
        let shift = 32 - 8 * n as u32;
        Ok(((raw << shift) as i32) >> shift)
    }

    pub fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn font_def(&mut self, n: usize) -> Result<FontDef, DviError> {
        let number = self.unsigned(n)?;
        let checksum = self.unsigned(4)?;
        let scale = self.signed(4)?;
        let design_size = self.signed(4)?;
        let area = self.unsigned(1)? as usize;
        let len = self.unsigned(1)? as usize;
        let name = self.bytes(area + len)?;
        Ok(FontDef {
            number,
            checksum,
            scale,
            design_size,
            name: String::from_utf8_lossy(&name[area..]).into_owned(),
        })
    }

    pub fn next_op(&mut self) -> Result<Op<'a>, DviError> {
        let start = self.pos;
        let opcode = self.unsigned(1)? as u8;
        let op = match opcode {
            0..=127 => Op::SetChar(opcode as u32),
            128..=131 => Op::SetChar(self.unsigned((opcode - 127) as usize)?),
            132 => Op::SetRule {
                height: self.signed(4)?,
                width: self.signed(4)?,
            },
            133..=136 => Op::PutChar(self.unsigned((opcode - 132) as usize)?),
            137 => Op::PutRule {
                height: self.signed(4)?,
                width: self.signed(4)?,
            },
            138 => Op::Nop,
            139 => {
                let mut counts = [0; 10];
                for c in &mut counts {
                    *c = self.signed(4)?;
                }
                Op::Bop {
                    counts,
                    previous: self.signed(4)?,
                }
            }
            140 => Op::Eop,
            141 => Op::Push,
            142 => Op::Pop,
            143..=146 => Op::Right(self.signed((opcode - 142) as usize)?),
            147 => Op::W(None),
            148..=151 => Op::W(Some(self.signed((opcode - 147) as usize)?)),
            152 => Op::X(None),
            153..=156 => Op::X(Some(self.signed((opcode - 152) as usize)?)),
            157..=160 => Op::Down(self.signed((opcode - 156) as usize)?),
            161 => Op::Y(None),
            162..=165 => Op::Y(Some(self.signed((opcode - 161) as usize)?)),
            166 => Op::Z(None),
            167..=170 => Op::Z(Some(self.signed((opcode - 166) as usize)?)),
            171..=234 => Op::Font((opcode - 171) as u32),
            235..=238 => Op::Font(self.unsigned((opcode - 234) as usize)?),
            239..=242 => {
                let len = self.unsigned((opcode - 238) as usize)? as usize;
                Op::Special(self.bytes(len)?)
            }
            243..=246 => Op::FontDef(self.font_def((opcode - 242) as usize)?),
            247 => {
                let id = self.unsigned(1)? as u8;
                if id != 2 {
                    return Err(DviError::BadId(id));
                }
                let num = self.unsigned(4)?;
                let den = self.unsigned(4)?;
                let mag = self.unsigned(4)?;
                let len = self.unsigned(1)? as usize;
                Op::Pre {
                    num,
                    den,
                    mag,
                    comment: self.bytes(len)?,
                }
            }
            248 => {
                self.bytes(28)?;
                Op::Post
            }
            249 => {
                self.bytes(5)?;
                Op::PostPost
            }
            _ => return Err(DviError::UndefinedOpcode { opcode, pos: start }),
        };
        Ok(op)
    }
}

#[derive(Clone, Debug)]
pub struct PageRange {
    pub counts: [i32; 10],
    pub start: usize,
    pub end: usize,
}

/// A DVI file split into pages, found by a forward scan so that files without a
/// postamble (from an interrupted run) still yield their complete pages.
#[derive(Clone, Debug)]
pub struct Dvi<'a> {
    pub data: &'a [u8],
    pub num: u32,
    pub den: u32,
    pub mag: u32,
    pub comment: String,
    pub pages: Vec<PageRange>,
    pub font_defs: Vec<FontDef>,
}

impl<'a> Dvi<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Dvi<'a>, DviError> {
        let first = *data.first().ok_or(DviError::Truncated(0))?;
        if first != 247 {
            return Err(DviError::NoPreamble(first));
        }
        let mut reader = Reader::new(data);
        let Op::Pre {
            num,
            den,
            mag,
            comment,
        } = reader.next_op()?
        else {
            unreachable!()
        };
        let mut dvi = Dvi {
            data,
            num,
            den,
            mag,
            comment: String::from_utf8_lossy(comment).into_owned(),
            pages: Vec::new(),
            font_defs: Vec::new(),
        };
        let mut open_page: Option<(usize, [i32; 10])> = None;
        while !reader.at_end() {
            let at = reader.pos;
            let op = match reader.next_op() {
                Ok(op) => op,
                Err(DviError::Truncated(_)) if open_page.is_none() => break,
                Err(DviError::Truncated(_)) => break,
                Err(e) => return Err(e),
            };
            match op {
                Op::Bop { counts, .. } => {
                    if open_page.is_some() {
                        return Err(DviError::Misplaced {
                            opcode: 139,
                            pos: at,
                            context: "inside a page",
                        });
                    }
                    open_page = Some((reader.pos, counts));
                }
                Op::Eop => {
                    let (start, counts) = open_page.take().ok_or(DviError::Misplaced {
                        opcode: 140,
                        pos: at,
                        context: "outside a page",
                    })?;
                    dvi.pages.push(PageRange {
                        counts,
                        start,
                        end: at,
                    });
                }
                Op::FontDef(def) => {
                    if !dvi.font_defs.iter().any(|d| d.number == def.number) {
                        dvi.font_defs.push(def);
                    }
                }
                Op::Post => break,
                Op::Pre { .. } => {
                    return Err(DviError::Misplaced {
                        opcode: 247,
                        pos: at,
                        context: "after the preamble",
                    });
                }
                _ => {}
            }
        }
        Ok(dvi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_signed_widths() {
        let data = [143, 0xFF, 144, 0x80, 0x00, 146, 0, 0, 1, 0, 157, 5];
        let mut r = Reader::new(&data);
        assert_eq!(r.next_op().unwrap(), Op::Right(-1));
        assert_eq!(r.next_op().unwrap(), Op::Right(-32768));
        assert_eq!(r.next_op().unwrap(), Op::Right(256));
        assert_eq!(r.next_op().unwrap(), Op::Down(5));
    }

    #[test]
    fn rejects_undefined_opcodes() {
        let mut r = Reader::new(&[250]);
        assert_eq!(
            r.next_op(),
            Err(DviError::UndefinedOpcode {
                opcode: 250,
                pos: 0
            })
        );
    }
}
