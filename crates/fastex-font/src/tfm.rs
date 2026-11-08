//! TeX font metric files.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum TfmError {
    #[error("TFM file is truncated: {0}")]
    Truncated(&'static str),
    #[error("TFM header is inconsistent: {0}")]
    Inconsistent(&'static str),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharMetrics {
    pub width: i32,
    pub height: i32,
    pub depth: i32,
}

/// Metrics of one TFM file; dimensions are fix_words relative to the design size.
#[derive(Clone, Debug)]
pub struct Tfm {
    pub checksum: u32,
    pub design_size: i32,
    pub first_char: u8,
    chars: Vec<Option<CharMetrics>>,
}

impl Tfm {
    pub fn parse(data: &[u8]) -> Result<Tfm, TfmError> {
        let half = |i: usize| -> Result<usize, TfmError> {
            data.get(2 * i..2 * i + 2)
                .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
                .ok_or(TfmError::Truncated("header"))
        };
        let word = |i: usize| -> Result<[u8; 4], TfmError> {
            data.get(4 * i..4 * i + 4)
                .map(|b| [b[0], b[1], b[2], b[3]])
                .ok_or(TfmError::Truncated("tables"))
        };
        let (lf, lh, bc, ec) = (half(0)?, half(1)?, half(2)?, half(3)?);
        let (nw, nh, nd) = (half(4)?, half(5)?, half(6)?);
        if lf * 4 > data.len() {
            return Err(TfmError::Truncated("file shorter than its declared length"));
        }
        if lh < 2 {
            return Err(TfmError::Inconsistent("header has fewer than two words"));
        }
        let char_count = (ec + 1).saturating_sub(bc);
        if bc > 255 || ec > 255 || (ec + 1 < bc) {
            return Err(TfmError::Inconsistent("character range"));
        }
        let header = 6;
        let char_info = header + lh;
        let widths = char_info + char_count;
        let heights = widths + nw;
        let depths = heights + nh;
        let checksum = u32::from_be_bytes(word(header)?);
        let design_size = i32::from_be_bytes(word(header + 1)?);
        let fix = |table: usize, len: usize, index: usize| -> Result<i32, TfmError> {
            if index >= len {
                return Err(TfmError::Inconsistent("char_info index out of range"));
            }
            Ok(i32::from_be_bytes(word(table + index)?))
        };
        let mut chars = Vec::with_capacity(char_count);
        for i in 0..char_count {
            let info = word(char_info + i)?;
            if info[0] == 0 {
                chars.push(None);
                continue;
            }
            chars.push(Some(CharMetrics {
                width: fix(widths, nw, info[0] as usize)?,
                height: fix(heights, nh, (info[1] >> 4) as usize)?,
                depth: fix(depths, nd, (info[1] & 15) as usize)?,
            }));
        }
        Ok(Tfm {
            checksum,
            design_size,
            first_char: bc as u8,
            chars,
        })
    }

    pub fn metrics(&self, code: u32) -> Option<CharMetrics> {
        let index = code.checked_sub(self.first_char as u32)? as usize;
        self.chars.get(index).copied().flatten()
    }

    pub fn has_char(&self, code: u32) -> bool {
        self.metrics(code).is_some()
    }

    /// Width of `code` at `size`, rounded exactly as TeX does.
    pub fn scaled_width(&self, code: u32, size: i32) -> Option<i32> {
        self.metrics(code).map(|m| scale_fix_word(m.width, size))
    }

    pub fn scaled_metrics(&self, code: u32, size: i32) -> Option<CharMetrics> {
        self.metrics(code).map(|m| CharMetrics {
            width: scale_fix_word(m.width, size),
            height: scale_fix_word(m.height, size),
            depth: scale_fix_word(m.depth, size),
        })
    }
}

/// Multiplies a fix_word by a scaled size using TeX's `store_scaled` algorithm
/// (tex.web §571–572), which pdfTeX also uses for virtual font packets.
pub fn scale_fix_word(fix_word: i32, size: i32) -> i32 {
    if size <= 0 {
        return ((fix_word as i64 * size as i64) >> 20) as i32;
    }
    let mut z = size;
    let mut alpha: i32 = 16;
    while z >= 0o40000000 {
        z /= 2;
        alpha += alpha;
    }
    let beta = 256 / alpha;
    if beta == 0 {
        return ((fix_word as i64 * size as i64) >> 20) as i32;
    }
    let alpha = alpha * z;
    let [a, b, c, d] = fix_word.to_be_bytes().map(i32::from);
    let sw = (((d * z) / 256 + c * z) / 256 + b * z) / beta;
    match a {
        0 => sw,
        255 => sw - alpha,
        _ => ((fix_word as i64 * size as i64) >> 20) as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_matches_known_cmr10_widths() {
        let ten_pt = 10 * 65536;
        assert_eq!(scale_fix_word(1 << 20, ten_pt), ten_pt);
        assert_eq!(scale_fix_word(1 << 19, ten_pt), ten_pt / 2);
        assert_eq!(scale_fix_word(-(1 << 20), ten_pt), -ten_pt);
    }

    #[test]
    fn scaling_large_sizes_halves_z() {
        let size = 200 * 65536;
        let fw = 0x0008_0001;
        let exact = ((fw as i64 * size as i64) >> 20) as i32;
        assert!((scale_fix_word(fw, size) - exact).abs() <= 1);
    }
}
