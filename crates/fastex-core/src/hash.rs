use std::ops::{BitXor, BitXorAssign};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct H128(pub u64, pub u64);

impl BitXor for H128 {
    type Output = H128;
    #[inline]
    fn bitxor(self, o: H128) -> H128 {
        H128(self.0 ^ o.0, self.1 ^ o.1)
    }
}

impl BitXorAssign for H128 {
    #[inline]
    fn bitxor_assign(&mut self, o: H128) {
        self.0 ^= o.0;
        self.1 ^= o.1;
    }
}

const K0: u64 = 0x9e37_79b9_7f4a_7c15;
const K1: u64 = 0xc2b2_ae3d_27d4_eb4f;
const K2: u64 = 0x1656_67b1_9e37_79f9;

#[inline]
pub fn mix(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

#[inline]
pub fn h2(a: u64, b: u64) -> H128 {
    H128(mix(a ^ mix(b ^ K0)), mix(a.wrapping_add(K1) ^ mix(b.rotate_left(29) ^ K2)))
}

#[inline]
pub fn h3(a: u64, b: u64, c: u64) -> H128 {
    h2(a, mix(b ^ c.wrapping_mul(K1)))
}

#[derive(Clone, Copy)]
pub struct Stream {
    a: u64,
    b: u64,
    n: u64,
}

impl Stream {
    #[inline]
    pub fn new(seed: u64) -> Stream {
        Stream { a: seed ^ K0, b: seed.wrapping_mul(K2) ^ K1, n: 0 }
    }

    #[inline]
    pub fn push(&mut self, x: u64) {
        self.a = (self.a ^ x).wrapping_mul(K1).rotate_left(31);
        self.b = (self.b.wrapping_add(x)).wrapping_mul(K0).rotate_left(27);
        self.n += 1;
    }

    #[inline]
    pub fn finish(self) -> H128 {
        H128(mix(self.a ^ self.n), mix(self.b ^ self.n.wrapping_mul(K2)))
    }
}
