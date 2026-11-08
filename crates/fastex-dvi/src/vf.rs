//! Virtual font files.

use std::collections::HashMap;

use crate::ops::{DviError, FontDef, Reader};

#[derive(Clone, Debug)]
pub struct VfChar {
    pub tfm_width: i32,
    pub packet: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct VirtualFont {
    pub checksum: u32,
    pub design_size: i32,
    /// Local fonts in definition order; the first is current when a packet starts.
    pub fonts: Vec<FontDef>,
    pub chars: HashMap<u32, VfChar>,
}

fn bad(message: impl Into<String>) -> DviError {
    DviError::BadVirtualFont(message.into())
}

impl VirtualFont {
    pub fn parse(data: &[u8]) -> Result<VirtualFont, DviError> {
        let mut r = Reader::new(data);
        if r.unsigned(1)? != 247 || r.unsigned(1)? != 202 {
            return Err(bad("missing VF preamble (bytes 247 202)"));
        }
        let comment_len = r.unsigned(1)? as usize;
        r.pos += comment_len;
        let checksum = r.unsigned(4)?;
        let design_size = r.signed(4)?;
        let mut vf = VirtualFont {
            checksum,
            design_size,
            fonts: Vec::new(),
            chars: HashMap::new(),
        };
        loop {
            let opcode = r.unsigned(1)?;
            match opcode {
                0..=241 => {
                    let len = opcode as usize;
                    let code = r.unsigned(1)?;
                    let tfm_width = r.signed(3)?;
                    let packet = data
                        .get(r.pos..r.pos + len)
                        .ok_or(DviError::Truncated(r.pos))?
                        .to_vec();
                    r.pos += len;
                    vf.chars.insert(code, VfChar { tfm_width, packet });
                }
                242 => {
                    let len = r.unsigned(4)? as usize;
                    let code = r.unsigned(4)?;
                    let tfm_width = r.signed(4)?;
                    let packet = data
                        .get(r.pos..r.pos + len)
                        .ok_or(DviError::Truncated(r.pos))?
                        .to_vec();
                    r.pos += len;
                    vf.chars.insert(code, VfChar { tfm_width, packet });
                }
                243..=246 => {
                    r.pos -= 1;
                    match r.next_op()? {
                        crate::ops::Op::FontDef(def) => vf.fonts.push(def),
                        _ => unreachable!(),
                    }
                }
                248 => break,
                other => {
                    return Err(bad(format!(
                        "unexpected byte {other} between character packets"
                    )));
                }
            }
        }
        Ok(vf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_vf() {
        let mut data = vec![247, 202, 0];
        data.extend_from_slice(&0x1234u32.to_be_bytes());
        data.extend_from_slice(&(10i32 << 20).to_be_bytes());
        data.extend_from_slice(&[243, 0]);
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&(1i32 << 20).to_be_bytes());
        data.extend_from_slice(&(10i32 << 20).to_be_bytes());
        data.extend_from_slice(&[0, 5]);
        data.extend_from_slice(b"cmr10");
        data.extend_from_slice(&[2, 65, 0x08, 0x00, 0x00, 128, 66]);
        data.push(248);
        let vf = VirtualFont::parse(&data).unwrap();
        assert_eq!(vf.checksum, 0x1234);
        assert_eq!(vf.fonts[0].name, "cmr10");
        assert_eq!(vf.chars[&65].tfm_width, 0x080000);
        assert_eq!(vf.chars[&65].packet, vec![128, 66]);
    }
}
