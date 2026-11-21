pub const UNITY: i32 = 0x10000;
pub const TWO: i32 = 0x20000;
pub const INFINITY: i32 = 0x7fff_ffff;
pub const MAX_DIMEN: i32 = 0x3fff_ffff;

#[derive(Default)]
pub struct Arith {
    pub error: bool,
    pub remainder: i32,
}

impl Arith {
    pub fn mult_and_add(&mut self, mut n: i32, mut x: i32, y: i32, max_answer: i32) -> i32 {
        if n < 0 {
            x = -x;
            n = -n;
        }
        if n == 0 {
            return y;
        }
        if x <= (max_answer - y) / n && -x <= (max_answer + y) / n {
            n * x + y
        } else {
            self.error = true;
            0
        }
    }

    pub fn nx_plus_y(&mut self, n: i32, x: i32, y: i32) -> i32 {
        self.mult_and_add(n, x, y, MAX_DIMEN)
    }

    pub fn mult_integers(&mut self, n: i32, x: i32) -> i32 {
        self.mult_and_add(n, x, 0, INFINITY)
    }

    pub fn x_over_n(&mut self, mut x: i32, mut n: i32) -> i32 {
        let mut negative = false;
        if n == 0 {
            self.error = true;
            self.remainder = x;
            return 0;
        }
        if n < 0 {
            x = -x;
            n = -n;
            negative = true;
        }
        let r;
        if x >= 0 {
            r = x / n;
            self.remainder = x % n;
        } else {
            r = -((-x) / n);
            self.remainder = -((-x) % n);
        }
        if negative {
            self.remainder = -self.remainder;
        }
        r
    }

    /// pdftex.web's `round_xn_over_d`: `x * n / d` rounded to the nearest integer. On
    /// overflow it sets `error` and returns the undivided intermediate, as pdfTeX does.
    pub fn round_xn_over_d(&mut self, x: i32, n: i32, d: i32) -> i32 {
        let positive = x >= 0;
        let x = x.unsigned_abs() as i64;
        let (n, d) = (n as i64, d as i64);
        let t = (x % 0o100000) * n;
        let mut u = (x / 0o100000) * n + (t / 0o100000);
        let mut v = (u % d) * 0o100000 + (t % 0o100000);
        if u / d >= 0o100000 {
            self.error = true;
        } else {
            u = 0o100000 * (u / d) + (v / d);
        }
        v %= d;
        if 2 * v >= d {
            u += 1;
        }
        let u = u as i32;
        if positive { u } else { -u }
    }

    pub fn xn_over_d(&mut self, mut x: i32, n: i32, d: i32) -> i32 {
        let positive = x >= 0;
        if !positive {
            x = -x;
        }
        let (x, n, d) = (x as i64, n as i64, d as i64);
        let t = (x % 0o100000) * n;
        let mut u = (x / 0o100000) * n + (t / 0o100000);
        let v = (u % d) * 0o100000 + (t % 0o100000);
        if u / d >= 0o100000 {
            self.error = true;
        } else {
            u = 0o100000 * (u / d) + (v / d);
        }
        if positive {
            self.remainder = (v % d) as i32;
            u as i32
        } else {
            self.remainder = -((v % d) as i32);
            -(u as i32)
        }
    }
}

pub fn round_decimals(digits: &[u8]) -> i32 {
    let mut a: i32 = 0;
    for &d in digits.iter().rev() {
        a = (a + d as i32 * TWO) / 10;
    }
    (a + 1) / 2
}

pub fn add_or_sub(ar: &mut Arith, x: i32, mut y: i32, max_answer: i32, negative: bool) -> i32 {
    if negative {
        y = -y;
    }
    if x >= 0 {
        if y <= max_answer - x {
            return x + y;
        }
    } else if y >= -max_answer - x {
        return x + y;
    }
    ar.error = true;
    0
}

pub fn quotient(ar: &mut Arith, mut n: i32, mut d: i32) -> i32 {
    if d == 0 {
        ar.error = true;
        return 0;
    }
    let mut negative = false;
    if d < 0 {
        d = -d;
        negative = true;
    }
    if n < 0 {
        n = -n;
        negative = !negative;
    }
    let mut a = n / d;
    let n2 = n - a * d;
    let d2 = n2 - d;
    if d2 + n2 >= 0 {
        a += 1;
    }
    if negative { -a } else { a }
}

pub fn fract(ar: &mut Arith, x: i32, n: i32, d: i32, max_answer: i32) -> i32 {
    if d == 0 {
        ar.error = true;
        return 0;
    }
    let negative = (x < 0) ^ (n < 0) ^ (d < 0);
    let (x, n, d) = ((x as i64).abs() as i128, (n as i64).abs() as i128, (d as i64).abs() as i128);
    if x == 0 {
        return 0;
    }
    let q = (2 * x * n + d) / (2 * d);
    if q > max_answer as i128 {
        ar.error = true;
        return 0;
    }
    if negative { -(q as i32) } else { q as i32 }
}

const FRACTION_HALF: i32 = 0o1000000000;
const FRACTION_ONE: i32 = 0o2000000000;
const FRACTION_FOUR: i32 = 0o10000000000;
const EL_GORDO: i32 = 0o17777777777;

pub fn make_frac(ar: &mut Arith, mut p: i32, mut q: i32) -> i32 {
    let mut negative = p < 0;
    if negative {
        p = -p;
    }
    if q <= 0 {
        q = -q;
        negative = !negative;
    }
    let n = p / q;
    p %= q;
    if n >= 8 {
        ar.error = true;
        return if negative { -EL_GORDO } else { EL_GORDO };
    }
    let n = (n - 1) * FRACTION_ONE;
    let mut f = 1;
    loop {
        p = (p - q) + p;
        if p >= 0 {
            f = f + f + 1;
        } else {
            f += f;
            p += q;
        }
        if f >= FRACTION_ONE {
            break;
        }
    }
    if (p - q) + p >= 0 {
        f += 1;
    }
    if negative { -(f + n) } else { f + n }
}

pub fn take_frac(ar: &mut Arith, mut q: i32, mut f: i32) -> i32 {
    let mut negative = f < 0;
    if negative {
        f = -f;
    }
    if q < 0 {
        q = -q;
        negative = !negative;
    }
    let mut n;
    if f < FRACTION_ONE {
        n = 0;
    } else {
        n = f / FRACTION_ONE;
        f %= FRACTION_ONE;
        if q <= EL_GORDO / n {
            n *= q;
        } else {
            ar.error = true;
            n = EL_GORDO;
        }
    }
    f += FRACTION_ONE;
    let mut p = FRACTION_HALF;
    if q < FRACTION_FOUR {
        loop {
            p = if f % 2 == 1 { (p + q) / 2 } else { p / 2 };
            f /= 2;
            if f == 1 {
                break;
            }
        }
    } else {
        loop {
            p = if f % 2 == 1 { p + (q - p) / 2 } else { p / 2 };
            f /= 2;
            if f == 1 {
                break;
            }
        }
    }
    if (n - EL_GORDO) + p > 0 {
        ar.error = true;
        n = EL_GORDO - p;
    }
    if negative { -(n + p) } else { n + p }
}

const SPEC_LOG: [i32; 29] = [
    0, 93032640, 38612034, 17922280, 8662214, 4261238, 2113709, 1052693, 525315, 262400, 131136, 65552, 32772, 16385,
    8192, 4096, 2048, 1024, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1, 1,
];

pub fn m_log_positive(mut x: i32) -> i32 {
    let mut y: i32 = 1302456956 + 4 - 100;
    let mut z: i32 = 27595 + 6553600;
    while x < FRACTION_FOUR {
        x += x;
        y -= 93032639;
        z -= 48782;
    }
    y += z / UNITY;
    let mut k = 2usize;
    while x > FRACTION_FOUR + 4 {
        let mut z = ((x - 1) / (1 << k)) + 1;
        while x < FRACTION_FOUR + z {
            z = (z + 1) / 2;
            k += 1;
        }
        y += SPEC_LOG[k];
        x -= z;
    }
    y / 8
}

pub fn ab_vs_cd(mut a: i32, mut b: i32, mut c: i32, mut d: i32) -> i32 {
    if a < 0 {
        a = -a;
        b = -b;
    }
    if c < 0 {
        c = -c;
        d = -d;
    }
    if d <= 0 {
        if b >= 0 {
            return if (a == 0 || b == 0) && (c == 0 || d == 0) { 0 } else { 1 };
        }
        if d == 0 {
            return if a == 0 { 0 } else { -1 };
        }
        std::mem::swap(&mut a, &mut c);
        let q = -b;
        b = -d;
        d = q;
    } else if b <= 0 {
        if b < 0 && a > 0 {
            return -1;
        }
        return if c == 0 { 0 } else { -1 };
    }
    loop {
        let q = a / d;
        let r = c / b;
        if q != r {
            return if q > r { 1 } else { -1 };
        }
        let q = a % d;
        let r = c % b;
        if r == 0 {
            return if q == 0 { 0 } else { 1 };
        }
        if q == 0 {
            return -1;
        }
        a = b;
        b = q;
        c = d;
        d = r;
    }
}

#[derive(Clone)]
pub struct Randoms {
    randoms: [i32; 55],
    j: usize,
}

impl Randoms {
    pub fn state(&self) -> (&[i32; 55], usize) {
        (&self.randoms, self.j)
    }

    pub fn new(seed: i32) -> Randoms {
        let mut r = Randoms { randoms: [0; 55], j: 0 };
        r.init(seed);
        r
    }

    pub fn init(&mut self, seed: i32) {
        let mut j = seed.wrapping_abs();
        while j >= FRACTION_ONE {
            j /= 2;
        }
        let mut k = 1;
        for i in 0..55 {
            let jj = k;
            k = j - k;
            j = jj;
            if k < 0 {
                k += FRACTION_ONE;
            }
            self.randoms[(i * 21) % 55] = j;
        }
        self.refill();
        self.refill();
        self.refill();
    }

    fn refill(&mut self) {
        for k in 0..24 {
            let mut x = self.randoms[k] - self.randoms[k + 31];
            if x < 0 {
                x += FRACTION_ONE;
            }
            self.randoms[k] = x;
        }
        for k in 24..55 {
            let mut x = self.randoms[k] - self.randoms[k - 24];
            if x < 0 {
                x += FRACTION_ONE;
            }
            self.randoms[k] = x;
        }
        self.j = 54;
    }

    fn next(&mut self) -> i32 {
        if self.j == 0 {
            self.refill();
        } else {
            self.j -= 1;
        }
        self.randoms[self.j]
    }

    pub fn unif_rand(&mut self, ar: &mut Arith, x: i32) -> i32 {
        let r = self.next();
        let y = take_frac(ar, x.wrapping_abs(), r);
        if y == x.wrapping_abs() {
            0
        } else if x > 0 {
            y
        } else {
            -y
        }
    }

    pub fn norm_rand(&mut self, ar: &mut Arith) -> i32 {
        loop {
            let (x, u) = loop {
                let r = self.next();
                let x = take_frac(ar, 112429, r - FRACTION_HALF);
                let u = self.next();
                if x.abs() < u {
                    break (x, u);
                }
            };
            let x = make_frac(ar, x, u);
            let l = 139548960 - m_log_positive(u);
            if ab_vs_cd(1024, l, x, x) >= 0 {
                return x;
            }
        }
    }
}

/// `ext_xn_over_d` from pdfTeX's utils.c: `x * n / d` rounded, computed in floating
/// point.
pub fn ext_xn_over_d(x: i32, n: i32, d: i32) -> i32 {
    let r = (x as f64) * (n as f64) / (d as f64);
    let r = if r > f64::EPSILON { r + 0.5 } else { r - 0.5 };
    r as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xn_over_d_matches_tex_for_inches() {
        let mut a = Arith::default();
        assert_eq!(a.xn_over_d(1, 7227, 100), 72);
        assert_eq!(a.remainder, 27);
        assert!(!a.error);
    }

    #[test]
    fn round_decimals_of_point_five() {
        assert_eq!(round_decimals(&[5]), 0x8000);
        assert_eq!(round_decimals(&[1, 4, 1, 5, 9]), 9279);
    }

    #[test]
    fn quotient_rounds_half_up() {
        let mut a = Arith::default();
        assert_eq!(quotient(&mut a, 7, 2), 4);
        assert_eq!(quotient(&mut a, -7, 2), -4);
        assert_eq!(quotient(&mut a, 6, 4), 2);
    }
}
