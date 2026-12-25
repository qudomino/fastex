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

const GOLDEN_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;
const XXH_PRIME64_2: u64 = 0xc2b2_ae3d_27d4_eb4f;
const XXH_PRIME64_3: u64 = 0x1656_67b1_9e37_79f9;

#[derive(Clone, Copy)]
pub enum Domain {
    Tokens,
    Macro,
    CsName,
    Box,
    Node,
    ParShape,
    Pdf,
    Font,
}

pub fn variant_key<T>(v: &T) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    std::hash::Hash::hash(&std::mem::discriminant(v), &mut h);
    std::hash::Hasher::finish(&h)
}

#[inline]
pub fn fmix64(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

#[inline]
pub fn h2(a: u64, b: u64) -> H128 {
    H128(
        fmix64(a ^ fmix64(b ^ GOLDEN_GAMMA)),
        fmix64(a.wrapping_add(XXH_PRIME64_2) ^ fmix64(b.rotate_left(29) ^ XXH_PRIME64_3)),
    )
}

#[inline]
pub fn h3(a: u64, b: u64, c: u64) -> H128 {
    h2(a, fmix64(b ^ c.wrapping_mul(XXH_PRIME64_2)))
}

#[derive(Clone, Copy)]
pub struct Stream {
    a: u64,
    b: u64,
    n: u64,
}

impl Stream {
    #[inline]
    pub fn new(domain: Domain) -> Stream {
        let seed = fmix64(domain as u64 + 1);
        Stream { a: seed ^ GOLDEN_GAMMA, b: seed.wrapping_mul(XXH_PRIME64_3) ^ XXH_PRIME64_2, n: 0 }
    }

    #[inline]
    pub fn push(&mut self, x: u64) {
        self.a = (self.a ^ x).wrapping_mul(XXH_PRIME64_2).rotate_left(31);
        self.b = (self.b.wrapping_add(x)).wrapping_mul(GOLDEN_GAMMA).rotate_left(27);
        self.n += 1;
    }

    #[inline]
    pub fn finish(self) -> H128 {
        H128(fmix64(self.a ^ self.n), fmix64(self.b ^ self.n.wrapping_mul(XXH_PRIME64_3)))
    }
}
