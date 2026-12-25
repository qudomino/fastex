use crate::arith::{Arith, UNITY};

pub const NON_CHAR: u32 = 256;
pub const STOP_FLAG: u8 = 128;
pub const KERN_FLAG: u8 = 128;
pub const MIN_PARAMS: usize = 7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CharTag {
    #[default]
    None,
    Lig,
    List,
    Ext,
}

impl CharTag {
    fn from_bits(b: u8) -> CharTag {
        match b & 3 {
            0 => CharTag::None,
            1 => CharTag::Lig,
            2 => CharTag::List,
            _ => CharTag::Ext,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CharInfo {
    pub exists: bool,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub italic: i32,
    pub loaded_tag: CharTag,
    pub remainder: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LigKern {
    pub skip: u8,
    pub next: u8,
    pub op: u8,
    pub remainder: u8,
}

impl LigKern {
    pub fn is_kern(&self) -> bool {
        self.op >= KERN_FLAG
    }

    pub fn kern_index(&self) -> usize {
        256 * (self.op as usize - KERN_FLAG as usize) + self.remainder as usize
    }

    pub fn restart_index(&self) -> usize {
        256 * self.op as usize + self.remainder as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtRecipe {
    pub top: u8,
    pub mid: u8,
    pub bot: u8,
    pub rep: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub check: [u8; 4],
    pub dsize: i32,
    pub size: i32,
    pub bc: u32,
    pub ec: u32,
    pub chars: Vec<CharInfo>,
    pub lig_kern: Vec<LigKern>,
    pub kerns: Vec<i32>,
    pub exten: Vec<ExtRecipe>,
    pub params: Vec<i32>,
    pub bchar_label: Option<usize>,
    pub bchar: u32,
    pub false_bchar: u32,
    pub words: usize,
    pub width_count: usize,
    pub italic_count: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    Malformed,
    NoRoom,
}

pub struct Loaded {
    pub scaled_overflow: bool,
    pub result: Result<Metrics, Fault>,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn fbyte(&self) -> i32 {
        self.data.get(self.pos).map_or(-1, |&b| b as i32)
    }

    fn fget(&mut self) {
        self.pos += 1;
    }

    fn eight_bits(&self) -> i32 {
        self.fbyte() & 0xff
    }

    fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn sixteen(&mut self) -> Option<i32> {
        let hi = self.fbyte();
        if hi > 127 {
            return None;
        }
        self.fget();
        Some(hi * 256 + self.fbyte())
    }

    fn next_sixteen(&mut self) -> Option<i32> {
        self.fget();
        self.sixteen()
    }

    fn four(&mut self) -> [i32; 4] {
        let mut q = [0; 4];
        for b in &mut q {
            self.fget();
            *b = self.eight_bits();
        }
        q
    }
}

struct Scaler {
    z: i32,
    alpha: i32,
    beta: i32,
}

impl Scaler {
    fn new(mut z: i32) -> Scaler {
        let mut alpha = 16;
        while z >= 0o40000000 {
            z /= 2;
            alpha += alpha;
        }
        let beta = 256 / alpha;
        Scaler { z, alpha: alpha * z, beta }
    }

    fn store(&self, r: &mut Reader) -> Option<i32> {
        let [a, b, c, d] = r.four();
        let z = self.z;
        let sw = ((((d * z) / 0o400) + (c * z)) / 0o400 + (b * z)) / self.beta;
        match a {
            0 => Some(sw),
            255 => Some(sw - self.alpha),
            _ => None,
        }
    }
}

pub struct Request {
    pub at: i32,
    pub room: i64,
}

pub fn load(data: &[u8], req: &Request, ar: &mut Arith) -> Loaded {
    let mut scaled_overflow = false;
    let result = parse(data, req, ar, &mut scaled_overflow);
    Loaded { scaled_overflow, result }
}

fn parse(data: &[u8], req: &Request, ar: &mut Arith, scaled_overflow: &mut bool) -> Result<Metrics, Fault> {
    use Fault::Malformed;
    let r = &mut Reader { data, pos: 0 };
    let lf = r.sixteen().ok_or(Malformed)?;
    let mut lh = r.next_sixteen().ok_or(Malformed)?;
    let mut bc = r.next_sixteen().ok_or(Malformed)?;
    let mut ec = r.next_sixteen().ok_or(Malformed)?;
    if bc > ec + 1 || ec > 255 {
        return Err(Malformed);
    }
    if bc > 255 {
        bc = 1;
        ec = 0;
    }
    let mut sizes = [0i32; 8];
    for s in &mut sizes {
        *s = r.next_sixteen().ok_or(Malformed)?;
    }
    let [nw, nh, nd, ni, nl, nk, ne, np] = sizes;
    if lf != 6 + lh + (ec - bc + 1) + nw + nh + nd + ni + nl + nk + ne + np {
        return Err(Malformed);
    }
    if nw == 0 || nh == 0 || nd == 0 || ni == 0 {
        return Err(Malformed);
    }
    let mut words = lf as i64 - 6 - lh as i64;
    if np < MIN_PARAMS as i32 {
        words += MIN_PARAMS as i64 - np as i64;
    }
    if words > req.room {
        return Err(Fault::NoRoom);
    }

    if lh < 2 {
        return Err(Malformed);
    }
    let [c0, c1, c2, c3] = r.four();
    let check = [c0 as u8, c1 as u8, c2 as u8, c3 as u8];
    let mut z = r.next_sixteen().ok_or(Malformed)?;
    r.fget();
    z = z * 0o400 + r.fbyte();
    r.fget();
    z = z * 0o20 + r.fbyte() / 0o20;
    if z < UNITY {
        return Err(Malformed);
    }
    while lh > 2 {
        r.fget();
        r.fget();
        r.fget();
        r.fget();
        lh -= 1;
    }
    let dsize = z;
    if req.at != -1000 {
        if req.at >= 0 {
            z = req.at;
        } else {
            let saved = ar.error;
            let sw = z;
            ar.error = false;
            z = ar.xn_over_d(z, -req.at, 1000);
            if ar.error || z >= 0o1000000000 {
                *scaled_overflow = true;
                z = sw;
            }
            ar.error = saved;
        }
    }
    let size = z;

    let (bc_u, ec_u) = (bc as usize, ec as usize);
    let n_chars = (ec - bc + 1) as usize;
    let mut raw = Vec::with_capacity(n_chars);
    for k in 0..n_chars {
        let [a, b, c, d] = r.four();
        if a >= nw || b / 0o20 >= nh || b % 0o20 >= nd || c / 4 >= ni {
            return Err(Malformed);
        }
        match c % 4 {
            1 if d >= nl => return Err(Malformed),
            3 if d >= ne => return Err(Malformed),
            2 => {
                let current = (k + bc_u) as i32;
                let mut d = d;
                if d < bc || d > ec {
                    return Err(Malformed);
                }
                while d < current {
                    let q: &[i32; 4] = &raw[(d - bc) as usize];
                    if q[2] % 4 != 2 {
                        break;
                    }
                    d = q[3];
                }
                if d == current {
                    return Err(Malformed);
                }
            }
            _ => {}
        }
        raw.push([a, b, c, d]);
    }
    let exists = |c: i32| -> Result<(), Fault> {
        if c < bc || c > ec || raw[(c - bc) as usize][0] == 0 { Err(Malformed) } else { Ok(()) }
    };

    let sc = Scaler::new(z);
    let table =
        |n: i32, r: &mut Reader| -> Result<Vec<i32>, Fault> { (0..n).map(|_| sc.store(r).ok_or(Malformed)).collect() };
    let widths = table(nw, r)?;
    let heights = table(nh, r)?;
    let depths = table(nd, r)?;
    let italics = table(ni, r)?;
    if widths[0] != 0 || heights[0] != 0 || depths[0] != 0 || italics[0] != 0 {
        return Err(Malformed);
    }

    let mut bch_label = 0o77777;
    let mut bchar = NON_CHAR as i32;
    let mut lig_kern = Vec::with_capacity(nl as usize);
    if nl > 0 {
        let mut last = [0; 4];
        for k in 0..nl {
            let q = r.four();
            let [a, b, c, d] = q;
            if a > 128 {
                if 256 * c + d >= nl {
                    return Err(Malformed);
                }
                if a == 255 && k == 0 {
                    bchar = b;
                }
            } else {
                if b != bchar {
                    exists(b)?;
                }
                if c < 128 {
                    exists(d)?;
                } else if 256 * (c - 128) + d >= nk {
                    return Err(Malformed);
                }
                if a < 128 && k + a + 1 >= nl {
                    return Err(Malformed);
                }
            }
            lig_kern.push(LigKern { skip: a as u8, next: b as u8, op: c as u8, remainder: d as u8 });
            last = q;
        }
        if last[0] == 255 {
            bch_label = 256 * last[2] + last[3];
        }
    }
    let kerns = table(nk, r)?;

    let mut exten = Vec::with_capacity(ne as usize);
    for _ in 0..ne {
        let [a, b, c, d] = r.four();
        for piece in [a, b, c] {
            if piece != 0 {
                exists(piece)?;
            }
        }
        exists(d)?;
        exten.push(ExtRecipe { top: a as u8, mid: b as u8, bot: c as u8, rep: d as u8 });
    }

    let mut params = vec![0; (np as usize).max(MIN_PARAMS) + 1];
    for k in 1..=np as usize {
        if k == 1 {
            r.fget();
            let mut sw = r.fbyte();
            if sw > 127 {
                sw -= 256;
            }
            r.fget();
            sw = sw * 0o400 + r.fbyte();
            r.fget();
            sw = sw * 0o400 + r.fbyte();
            r.fget();
            params[1] = sw * 0o20 + r.fbyte() / 0o20;
        } else {
            params[k] = sc.store(r).ok_or(Malformed)?;
        }
    }
    if r.eof() {
        return Err(Malformed);
    }

    let chars = raw
        .iter()
        .map(|&[a, b, c, d]| CharInfo {
            exists: a > 0,
            width: widths[a as usize],
            height: heights[(b / 16) as usize],
            depth: depths[(b % 16) as usize],
            italic: italics[(c / 4) as usize],
            loaded_tag: CharTag::from_bits(c as u8),
            remainder: d as u8,
        })
        .collect::<Vec<_>>();
    let bchar_label = (bch_label < nl).then_some(bch_label as usize);
    let bchar = bchar as u32;
    let mut false_bchar = bchar;
    if (bc_u..=ec_u).contains(&(bchar as usize)) && chars[bchar as usize - bc_u].exists {
        false_bchar = NON_CHAR;
    }
    Ok(Metrics {
        check,
        dsize,
        size,
        bc: bc as u32,
        ec: ec as u32,
        chars,
        lig_kern,
        kerns,
        exten,
        params,
        bchar_label,
        bchar,
        false_bchar,
        words: words as usize,
        width_count: nw as usize,
        italic_count: ni as usize,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn word(v: &mut Vec<u8>, w: [u8; 4]) {
        v.extend_from_slice(&w);
    }

    pub(crate) fn minimal(np: u16) -> Vec<u8> {
        let (lh, bc, ec, nw, nh, nd, ni, nl, nk, ne) = (2u16, 65u16, 65u16, 2u16, 1u16, 1u16, 1u16, 0u16, 0u16, 0u16);
        let lf = 6 + lh + (ec - bc + 1) + nw + nh + nd + ni + nl + nk + ne + np;
        let mut v = Vec::new();
        for x in [lf, lh, bc, ec, nw, nh, nd, ni, nl, nk, ne, np] {
            v.extend_from_slice(&x.to_be_bytes());
        }
        word(&mut v, [1, 2, 3, 4]);
        word(&mut v, [0, 0xa0, 0, 0]);
        word(&mut v, [1, 0, 0, 0]);
        word(&mut v, [0, 0, 0, 0]);
        word(&mut v, [0, 0x08, 0, 0]);
        word(&mut v, [0, 0, 0, 0]);
        word(&mut v, [0, 0, 0, 0]);
        word(&mut v, [0, 0, 0, 0]);
        for _ in 0..np {
            word(&mut v, [0, 0x10, 0, 0]);
        }
        v
    }

    fn req(at: i32) -> Request {
        Request { at, room: i64::MAX }
    }

    #[test]
    fn minimal_font_scales_to_design_size() {
        let m = load(&minimal(2), &req(-1000), &mut Arith::default()).result.unwrap();
        assert_eq!(m.dsize, 10 * UNITY);
        assert_eq!(m.size, 10 * UNITY);
        assert_eq!(m.chars[0].width, 5 * UNITY);
        assert_eq!(m.params.len(), MIN_PARAMS + 1);
        assert_eq!(m.params[1], UNITY);
        assert_eq!(m.params[2], 10 * UNITY);
        assert_eq!(m.words, 8 + 5);
    }

    #[test]
    fn truncated_file_is_malformed() {
        let mut d = minimal(2);
        d.pop();
        assert_eq!(load(&d, &req(-1000), &mut Arith::default()).result.unwrap_err(), Fault::Malformed);
    }

    #[test]
    fn room_is_checked_before_header() {
        let d = minimal(2);
        let r = Request { at: -1000, room: 3 };
        assert_eq!(load(&d, &r, &mut Arith::default()).result.unwrap_err(), Fault::NoRoom);
    }
}

mod saved {
    use super::*;
    use crate::fmtfile::{Load, LoadError, Loaded, Reader, Save, Writer};

    impl Save for CharTag {
        fn save(&self, w: &mut Writer) {
            (*self as u8).save(w);
        }
    }

    impl Load for CharTag {
        fn load(r: &mut Reader) -> Loaded<CharTag> {
            let b: u8 = r.load()?;
            if b > 3 {
                return Err(LoadError::Invalid("character tag"));
            }
            Ok(CharTag::from_bits(b))
        }
    }

    crate::saved_fields!(CharInfo { exists, width, height, depth, italic, loaded_tag, remainder });
    crate::saved_fields!(LigKern { skip, next, op, remainder });
    crate::saved_fields!(ExtRecipe { top, mid, bot, rep });
}
