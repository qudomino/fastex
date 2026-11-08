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
