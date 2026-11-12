pub const DVI_BUF_SIZE: usize = 16384;
const HALF_BUF: usize = DVI_BUF_SIZE / 2;

pub const SET1: u8 = 128;
pub const SET_RULE: u8 = 132;
pub const PUT_RULE: u8 = 137;
pub const BOP: u8 = 139;
pub const EOP: u8 = 140;
pub const PUSH: u8 = 141;
pub const POP: u8 = 142;
pub const RIGHT1: u8 = 143;
pub const DOWN1: u8 = 157;
pub const FNT_NUM_0: u8 = 171;
pub const FNT1: u8 = 235;
pub const XXX1: u8 = 239;
pub const XXX4: u8 = 242;
pub const FNT_DEF1: u8 = 243;
pub const PRE: u8 = 247;
pub const POST: u8 = 248;
pub const POST_POST: u8 = 249;
pub const ID_BYTE: u8 = 2;

const Y_HERE: u8 = 1;
const Z_HERE: u8 = 2;
const YZ_OK: u8 = 3;
const Y_OK: u8 = 4;
const Z_OK: u8 = 5;
const D_FIXED: u8 = 6;
const NONE_SEEN: u8 = 0;
const Y_SEEN: u8 = 6;
const Z_SEEN: u8 = 12;

#[derive(Clone)]
struct Movement {
    width: i32,
    location: usize,
    info: u8,
}

pub const LEFT_TO_RIGHT: u8 = 0;
pub const RIGHT_TO_LEFT: u8 = 1;

#[derive(Clone)]
pub struct DviWriter {
    pub bytes: Vec<u8>,
    offset: usize,
    limit: usize,
    gone: usize,
    down: Vec<Movement>,
    right: Vec<Movement>,
    pub total_pages: i32,
    pub max_v: i32,
    pub max_h: i32,
    pub max_push: i32,
    pub last_bop: i32,
    pub cur_s: i32,
    pub doing_leaders: bool,
    pub dvi_h: i32,
    pub dvi_v: i32,
    pub cur_h: i32,
    pub cur_v: i32,
    pub dvi_f: u32,
    pub font_used: Vec<bool>,
    pub output_file_name: Option<String>,
    pub pages: Vec<std::ops::Range<usize>>,
    pub lr: Vec<u8>,
    pub lr_problems: i32,
    pub cur_dir: u8,
    pub relocatable: bool,
}

impl Default for DviWriter {
    fn default() -> Self {
        DviWriter {
            bytes: Vec::new(),
            offset: 0,
            limit: DVI_BUF_SIZE,
            gone: 0,
            down: Vec::new(),
            right: Vec::new(),
            total_pages: 0,
            max_v: 0,
            max_h: 0,
            max_push: 0,
            last_bop: -1,
            cur_s: -1,
            doing_leaders: false,
            dvi_h: 0,
            dvi_v: 0,
            cur_h: 0,
            cur_v: 0,
            dvi_f: 0,
            font_used: Vec::new(),
            output_file_name: None,
            pages: Vec::new(),
            lr: Vec::new(),
            lr_problems: 0,
            cur_dir: LEFT_TO_RIGHT,
            relocatable: false,
        }
    }
}

impl DviWriter {
    pub fn buffer_phase(&self) -> [usize; 3] {
        [self.ptr(), self.limit, self.bytes.len() - self.gone]
    }

    pub fn movements(&self) -> impl Iterator<Item = (i32, usize, u8)> + '_ {
        self.down.iter().chain(&self.right).map(|m| (m.width, m.location, m.info))
    }

    pub fn movement_depths(&self) -> (usize, usize) {
        (self.down.len(), self.right.len())
    }

    #[inline]
    pub fn pos(&self) -> usize {
        self.bytes.len()
    }

    #[inline]
    fn ptr(&self) -> usize {
        self.bytes.len() - self.offset
    }

    #[inline]
    pub fn out(&mut self, b: u8) {
        self.bytes.push(b);
        if self.ptr() == self.limit && !self.relocatable {
            self.swap();
        }
    }

    fn swap(&mut self) {
        if self.limit == DVI_BUF_SIZE {
            self.limit = HALF_BUF;
            self.offset += DVI_BUF_SIZE;
        } else {
            self.limit = DVI_BUF_SIZE;
        }
        self.gone += HALF_BUF;
    }

    pub fn four(&mut self, x: i32) {
        for b in x.to_be_bytes() {
            self.out(b);
        }
    }

    pub fn pop(&mut self, l: usize) {
        if l == self.pos() && self.ptr() > 0 {
            self.bytes.pop();
        } else {
            self.out(POP);
        }
    }

    pub fn trailer_count(&self) -> usize {
        4 + (4 - self.ptr() % 4) % 4
    }

    pub fn movement(&mut self, w: i32, o: u8) {
        let location = self.pos();
        let stack = if o == DOWN1 { &mut self.down } else { &mut self.right };
        stack.push(Movement { width: w, location, info: YZ_OK });
        let top = stack.len() - 1;
        let mut mstate = NONE_SEEN;
        let mut found = None;
        for j in (0..top).rev() {
            let p = &stack[j];
            if p.width == w {
                match mstate + p.info {
                    s if s == NONE_SEEN + YZ_OK
                        || s == NONE_SEEN + Y_OK
                        || s == Z_SEEN + YZ_OK
                        || s == Z_SEEN + Y_OK =>
                    {
                        if p.location < self.gone {
                            break;
                        }
                        self.bytes[p.location] += 5;
                        stack[j].info = Y_HERE;
                        found = Some(j);
                        break;
                    }
                    s if s == NONE_SEEN + Z_OK || s == Y_SEEN + YZ_OK || s == Y_SEEN + Z_OK => {
                        if p.location < self.gone {
                            break;
                        }
                        self.bytes[p.location] += 10;
                        stack[j].info = Z_HERE;
                        found = Some(j);
                        break;
                    }
                    s if s == NONE_SEEN + Y_HERE
                        || s == NONE_SEEN + Z_HERE
                        || s == Y_SEEN + Z_HERE
                        || s == Z_SEEN + Y_HERE =>
                    {
                        found = Some(j);
                        break;
                    }
                    _ => {}
                }
            } else {
                match mstate + p.info {
                    s if s == NONE_SEEN + Y_HERE => mstate = Y_SEEN,
                    s if s == NONE_SEEN + Z_HERE => mstate = Z_SEEN,
                    s if s == Y_SEEN + Z_HERE || s == Z_SEEN + Y_HERE => break,
                    _ => {}
                }
            }
        }
        if let Some(j) = found {
            let info = stack[j].info;
            stack[top].info = info;
            let relax = |i: u8| match (info, i) {
                (Y_HERE, YZ_OK) => Z_OK,
                (Y_HERE, Y_OK) => D_FIXED,
                (Z_HERE, YZ_OK) => Y_OK,
                (Z_HERE, Z_OK) => D_FIXED,
                (_, i) => i,
            };
            for m in &mut stack[j + 1..top] {
                m.info = relax(m.info);
            }
            self.out(if info == Y_HERE { o + 4 } else { o + 9 });
            return;
        }
        let mut w = w;
        if w.unsigned_abs() >= 0o40000000 {
            self.out(o + 3);
            self.four(w);
            return;
        }
        if w.unsigned_abs() >= 0o100000 {
            self.out(o + 2);
            if w < 0 {
                w += 0o100000000;
            }
            self.out((w / 0o200000) as u8);
            w %= 0o200000;
            self.out((w / 0o400) as u8);
        } else if w.unsigned_abs() >= 0o200 {
            self.out(o + 1);
            if w < 0 {
                w += 0o200000;
            }
            self.out((w / 0o400) as u8);
        } else {
            self.out(o);
            if w < 0 {
                w += 0o400;
            }
        }
        self.out((w % 0o400) as u8);
    }

    pub fn prune_movements(&mut self, l: usize) {
        while self.down.last().is_some_and(|m| m.location >= l) {
            self.down.pop();
        }
        while self.right.last().is_some_and(|m| m.location >= l) {
            self.right.pop();
        }
    }

    pub fn synch_h(&mut self) {
        if self.cur_h != self.dvi_h {
            self.movement(self.cur_h - self.dvi_h, RIGHT1);
            self.dvi_h = self.cur_h;
        }
    }

    pub fn synch_v(&mut self) {
        if self.cur_v != self.dvi_v {
            self.movement(self.cur_v - self.dvi_v, DOWN1);
            self.dvi_v = self.cur_v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_downward_motions_become_y0() {
        let mut d = DviWriter::default();
        d.movement(1000, DOWN1);
        d.movement(1000, DOWN1);
        assert_eq!(d.bytes, vec![DOWN1 + 5 + 1, 0x03, 0xE8, 161]);
    }

    fn encoded_after(filler: usize, relocatable: bool) -> Vec<u8> {
        let mut d = DviWriter { relocatable, ..DviWriter::default() };
        for _ in 0..filler {
            d.out(0);
        }
        let start = d.pos();
        d.movement(1000, DOWN1);
        for _ in 0..9000 {
            d.out(0);
        }
        d.movement(1000, DOWN1);
        d.bytes[start..].to_vec()
    }

    #[test]
    fn relocatable_encoding_does_not_depend_on_where_it_starts() {
        let fillers = [0, 8000, 8191, 16383, 16384, 20000];
        let pdftex: Vec<Vec<u8>> = fillers.iter().map(|&f| encoded_after(f, false)).collect();
        assert!(pdftex.windows(2).any(|w| w[0] != w[1]), "pdfTeX's buffer halves change the encoding");
        let relocatable: Vec<Vec<u8>> = fillers.iter().map(|&f| encoded_after(f, true)).collect();
        assert!(relocatable.windows(2).all(|w| w[0] == w[1]));
    }

    #[test]
    fn the_trailer_pads_the_file_to_a_multiple_of_four_bytes() {
        for relocatable in [false, true] {
            for len in [1, 2, 3, 4, 8191, 16384, 16385, 40001] {
                let mut d = DviWriter { relocatable, ..DviWriter::default() };
                for _ in 0..len {
                    d.out(0);
                }
                let t = d.trailer_count();
                assert!((4..8).contains(&t) && (len + t).is_multiple_of(4), "{len} bytes, trailer {t}");
            }
        }
    }

    #[test]
    fn push_pop_pair_cancels() {
        let mut d = DviWriter::default();
        d.out(PUSH);
        let l = d.pos();
        d.pop(l);
        assert!(d.bytes.is_empty());
    }

    #[test]
    fn negative_movement_bytes_are_twos_complement() {
        let mut d = DviWriter::default();
        d.movement(-1, RIGHT1);
        d.movement(-200, DOWN1);
        assert_eq!(d.bytes, vec![RIGHT1, 0xFF, DOWN1 + 1, 0xFF, 0x38]);
    }
}
