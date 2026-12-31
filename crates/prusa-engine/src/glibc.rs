//! Sines, tangents and their inverses as the GNU C library 2.39 works them out on a processor with fused multiply and add (any PC of
//! the last ten years), to the last bit. The original's G-code comes from those. The ones of WebAssembly's libraries differ in that
//! bit now and then, and then a line goes elsewhere.
//!
//! Translated from its source: Copyright (C) 2001-2024 Free Software Foundation, Inc. LGPL 2.1 or later; `tanf` and `asinf` also
//! Copyright (C) 1993 Sun Microsystems, Inc.

// Its numbers and its order of questions are kept as they are.
#![allow(clippy::excessive_precision, clippy::match_overlapping_arm)]

use std::ops::{Add, Div, Mul, Neg, Sub};

use crate::glibc_tables::{ARCS, ARC_SINES, ROOTS, SINES, TANGENTS};

/// `a * b + c` in one step
fn fused(a: f64, b: f64, c: f64) -> f64 {
    if cfg!(target_feature = "fma") {
        return a.mul_add(b, c);
    }
    // With numbers that have only a product and a sum each: Boldo and Melquiond, "Emulation of FMA and correctly rounded sums:
    // proved algorithms using rounding to odd"
    let p = a * b;
    let big = p.abs();
    let most = f64::from_bits((1023 + 900) << 52);
    let fine = big < most && big > 1.0 / most && c.abs() < most && a.abs() < most && b.abs() < most;
    if !fine {
        return if p == 0.0 && c != 0.0 && (a == 0.0 || b == 0.0) { p + c } else { a.mul_add(b, c) };
    }
    let (ga, gb) = (a * 134217729.0, b * 134217729.0);
    let ah = ga - (ga - a);
    let bh = gb - (gb - b);
    let (al, bl) = (a - ah, b - bh);
    let e = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
    let sum = |x: f64, y: f64| {
        let s = x + y;
        let t = s - x;
        (s, (x - (s - t)) + (y - t))
    };
    let (uh, ul) = sum(c, e);
    let (th, tl) = sum(p, uh);
    let (v, r) = sum(tl, ul);
    if r == 0.0 {
        return th + v;
    }
    let mut bits = v.to_bits();
    if bits & 1 == 0 {
        bits = if (r > 0.0) == (v > 0.0) { bits + 1 } else { bits - 1 };
    }
    th + f64::from_bits(bits)
}

/// A number that knows whether it is a product, for the sum that it may go into: compilers make one step of both.
#[derive(Clone, Copy)]
struct Num {
    v: f64,
    of: Option<(f64, f64)>,
}
fn num(v: f64) -> Num {
    Num { v, of: None }
}
impl Num {
    /// Something other than a sum uses it as well, and then it is not split up.
    fn plain(self) -> Num {
        num(self.v)
    }
    fn abs(self) -> Num {
        num(self.v.abs())
    }
}
impl Add for Num {
    type Output = Num;
    fn add(self, o: Num) -> Num {
        num(match (self.of, o.of) {
            (Some((a, b)), _) => fused(a, b, o.v),
            (_, Some((a, b))) => fused(a, b, self.v),
            _ => self.v + o.v,
        })
    }
}
impl Sub for Num {
    type Output = Num;
    fn sub(self, o: Num) -> Num {
        num(match (self.of, o.of) {
            (Some((a, b)), _) => fused(a, b, -o.v),
            (_, Some((a, b))) => fused(-a, b, self.v),
            _ => self.v - o.v,
        })
    }
}
impl Mul for Num {
    type Output = Num;
    fn mul(self, o: Num) -> Num {
        Num { v: self.v * o.v, of: Some((self.v, o.v)) }
    }
}
impl Div for Num {
    type Output = Num;
    fn div(self, o: Num) -> Num {
        num(self.v / o.v)
    }
}
impl Neg for Num {
    type Output = Num;
    fn neg(self) -> Num {
        Num { v: -self.v, of: self.of.map(|(a, b)| (-a, b)) }
    }
}
macro_rules! with_plain {
    ($($op:ident $f:ident $s:tt),*) => {$(
        impl $op<f64> for Num {
            type Output = Num;
            fn $f(self, o: f64) -> Num {
                self $s num(o)
            }
        }
        impl $op<Num> for f64 {
            type Output = Num;
            fn $f(self, o: Num) -> Num {
                num(self) $s o
            }
        }
    )*};
}
with_plain!(Add add +, Sub sub -, Mul mul *, Div div /);

const fn bits(b: u64) -> f64 {
    f64::from_bits(b)
}
fn at(table: &[u64], i: usize) -> f64 {
    f64::from_bits(table[i])
}
/// The upper half of a number, which has its exponent
fn high(x: f64) -> i32 {
    (x.to_bits() >> 32) as i32
}
fn low(x: f64) -> i32 {
    x.to_bits() as i32
}
/// `EMULV`: a product and what it leaves out
fn product(x: Num, y: Num) -> (Num, Num) {
    let z = num(x.v * y.v);
    (z, num(fused(x.v, y.v, -z.v)))
}
/// `EADD`
fn sum(x: Num, y: Num) -> (Num, Num) {
    let z = x + y;
    (z, if x.v.abs() > y.v.abs() { (x - z) + y } else { (y - z) + x })
}
/// `ESUB`
fn difference(x: Num, y: Num) -> (Num, Num) {
    let z = x - y;
    (z, if x.v.abs() > y.v.abs() { (x - z) - y } else { x - (y + z) })
}

const HALF_PI: f64 = bits(0x3ff921fb54442d18);
/// What that leaves out
const HALF_PI_REST: f64 = bits(0x3c91a62633145c07);
const PI: f64 = bits(0x400921fb54442d18);
const PI_REST: f64 = bits(0x3ca1a62633145c07);
/// 1.5 * 2^52: adding it leaves whole numbers.
const TO_WHOLE: f64 = bits(0x4338000000000000);
const TWO_52: f64 = bits(0x4330000000000000);
/// 2 / pi
const PER_HALF_PI: f64 = bits(0x3fe45f306dc9c883);
/// Half of pi in parts: `mp1` and so on
const MP1: f64 = bits(0x3ff921fb58000000);
const MP2: f64 = bits(0xbe4dde973c000000);
const MP3: f64 = bits(0xbc8cb3b399d747f2);
const PP3: f64 = bits(0xbc8cb3b398000000);
const PP4: f64 = bits(0xbacd747f23e32ed7);

/// `__branred`: takes away as many quarters of a turn as there are from very large numbers.
fn quarters(x: f64) -> (Num, Num, i32) {
    const TO_VERP: [f64; 75] = [
        10680707.0, 7228996.0, 1387004.0, 2578385.0, 16069853.0, 12639074.0, 9804092.0, 4427841.0, 16666979.0,
        11263675.0, 12935607.0, 2387514.0, 4345298.0, 14681673.0, 3074569.0, 13734428.0, 16653803.0, 1880361.0,
        10960616.0, 8533493.0, 3062596.0, 8710556.0, 7349940.0, 6258241.0, 3772886.0, 3769171.0, 3798172.0, 8675211.0,
        12450088.0, 3874808.0, 9961438.0, 366607.0, 15675153.0, 9132554.0, 7151469.0, 3571407.0, 2607881.0, 12013382.0,
        4155038.0, 6285869.0, 7677882.0, 13102053.0, 15825725.0, 473591.0, 9065106.0, 15363067.0, 6271263.0, 9264392.0,
        5636912.0, 4652155.0, 7056368.0, 13614112.0, 10155062.0, 1944035.0, 9527646.0, 15080200.0, 6658437.0,
        6231200.0, 6832269.0, 16767104.0, 5075751.0, 3212806.0, 1398474.0, 7579849.0, 6349435.0, 12618859.0, 4703257.0,
        12806093.0, 14477321.0, 2786137.0, 12875403.0, 9837734.0, 14528324.0, 13719321.0, 343717.0,
    ];
    const SPLIT: f64 = 134217729.0;
    const BIG: f64 = TO_WHOLE;
    const BIG1: f64 = bits(0x4358000000000000);
    let x = x * bits(0x1a70000000000000);
    let t = x * SPLIT;
    let x1 = t - (t - x);
    let x2 = x - x1;
    let part = |x: f64| {
        let k = ((((high(x) >> 20) & 2047) - 450) / 24).max(0);
        let mut scale = bits(0x63f0000000000000 - ((k as u64 * 24) << 52));
        let mut r = [0.0; 6];
        for (i, r) in r.iter_mut().enumerate() {
            *r = x * TO_VERP[k as usize + i] * scale;
            scale *= bits(0x3e70000000000000);
        }
        let mut sum = 0.0;
        for r in &mut r[..3] {
            let s = (*r + BIG) - BIG;
            sum += s;
            *r -= s;
        }
        let mut t = 0.0;
        r.iter().rev().for_each(|r| t += r);
        let bb = (((((r[0] - t) + r[1]) + r[2]) + r[3]) + r[4]) + r[5];
        let s = (t + BIG) - BIG;
        sum += s;
        t -= s;
        let b = t + bb;
        let bb = (t - b) + bb;
        let s = (sum + BIG1) - BIG1;
        (b, bb, sum - s)
    };
    let (b1, bb1, sum1) = part(x1);
    let (b2, bb2, sum2) = part(x2);
    let mut sum = sum1 + sum2;
    let mut b = b1 + b2;
    let bb = if b1.abs() > b2.abs() { (b1 - b) + b2 } else { (b2 - b) + b1 };
    if b > 0.5 {
        b -= 1.0;
        sum += 1.0;
    } else if b < -0.5 {
        b += 1.0;
        sum -= 1.0;
    }
    let s = b + (bb + bb1 + bb2);
    let t = ((b - s) + bb) + (bb1 + bb2);
    let b = s * SPLIT;
    let t1 = b - (b - s);
    let t2 = s - t1;
    let b = s * HALF_PI;
    let mp2 = bits(0xbe4dde9740000000);
    let bb = (((t1 * MP1 - b) + t1 * mp2) + t2 * MP1) + (t2 * mp2 + s * HALF_PI_REST + t * HALF_PI);
    let s = b + bb;
    (num(s), num((b - s) + bb), sum as i32 & 3)
}

const SN3: f64 = -1.66666666666664880952546298448555E-01;
const SN5: f64 = 8.33333214285722277379541354343671E-03;
const CS2: f64 = 4.99999999999999999999950396842453E-01;
const CS4: f64 = -4.16666666666664434524222570944589E-02;
const CS6: f64 = 1.38888874007937613028114285595617E-03;
/// 1.5 * 2^45: adding it leaves steps of 1/128.
const TO_STEP: f64 = bits(0x42c8000000000000);

fn step(u: f64) -> [f64; 4] {
    let k = (low(u) << 2) as usize;
    std::array::from_fn(|i| at(&SINES, k + i))
}
fn do_cos(x: Num, dx: Num) -> Num {
    let dx = if x.v < 0.0 { -dx } else { dx };
    let u = (TO_STEP + x.abs()).v;
    let x = x.abs() - (u - TO_STEP) + dx;
    let xx = x * x;
    let s = x + x * xx * (SN3 + xx * SN5);
    let c = xx * (CS2 + xx * (CS4 + xx * CS6));
    let [sn, ssn, cs, ccs] = step(u);
    let cor = (ccs - s * ssn - cs * c) - sn * s;
    cs + cor
}
fn do_sin(old: Num, dx: Num) -> Num {
    let x = old;
    if x.v.abs() < 0.126 {
        const S1: f64 = bits(0xbfc5555555555555);
        const S2: f64 = bits(0x3f81111111110ece);
        const S3: f64 = bits(0xbf2a01a019db08b8);
        const S4: f64 = bits(0x3ec71de27b9a7ed9);
        const S5: f64 = bits(0xbe5addffc2fcdf59);
        let xx = x * x;
        let many = (((S5 * xx + S4) * xx + S3) * xx + S2) * xx + S1;
        let t = (many * x - 0.5 * dx) * xx + dx;
        return x + t;
    }
    let dx = if x.v <= 0.0 { -dx } else { dx };
    let u = (TO_STEP + x.abs()).v;
    let x = x.abs() - (u - TO_STEP);
    let xx = x * x;
    let s = x + (dx + x * xx * (SN3 + xx * SN5));
    let c = x * dx + xx * (CS2 + xx * (CS4 + xx * CS6));
    let [sn, ssn, cs, ccs] = step(u);
    let cor = (ssn + s * ccs - sn * c) + cs * s;
    num((sn + cor).v.copysign(old.v))
}
fn reduced(x: f64) -> (Num, Num, i32) {
    let x = num(x);
    let t = x * PER_HALF_PI + TO_WHOLE;
    let xn = t - TO_WHOLE;
    let y = (x - xn * MP1) - xn * bits(0xbe4dde973c000000);
    let t1 = xn * PP3;
    let t2 = y - t1;
    let db = (y - t2) - t1;
    let t1 = xn * PP4;
    let b = t2 - t1;
    (b, db + ((t2 - b) - t1), low(t.v) & 3)
}
fn sin_or_cos((a, da, n): (Num, Num, i32), more: i32) -> f64 {
    let n = n + more;
    let v = if n & 1 != 0 { do_cos(a, da) } else { do_sin(a, da) }.v;
    if n & 2 != 0 {
        -v
    } else {
        v
    }
}
pub fn sin(x: f64) -> f64 {
    match high(x) & 0x7fffffff {
        ..0x3e500000 => x,
        ..0x3feb6000 => do_sin(num(x), num(0.0)).v,
        ..0x400368fd => do_cos(num(HALF_PI - x.abs()), num(HALF_PI_REST)).v.copysign(x),
        ..0x419921fb => sin_or_cos(reduced(x), 0),
        ..0x7ff00000 => sin_or_cos(quarters(x), 0),
        _ => f64::NAN,
    }
}
pub fn cos(x: f64) -> f64 {
    match high(x) & 0x7fffffff {
        ..0x3e400000 => 1.0,
        ..0x3feb6000 => do_cos(num(x), num(0.0)).v,
        ..0x400368fd => {
            let y = HALF_PI - x.abs();
            let a = y + HALF_PI_REST;
            do_sin(num(a), num((y - a) + HALF_PI_REST)).v
        }
        ..0x419921fb => sin_or_cos(reduced(x), 1),
        ..0x7ff00000 => sin_or_cos(quarters(x), 1),
        _ => f64::NAN,
    }
}

pub fn tan(x: f64) -> f64 {
    let many = |xx: Num| {
        let t = bits(0x3f9664ed49cfc666) + xx * bits(0x3f82385a3cf2e4ea);
        let t = bits(0x3faba1ba1cdb8745) + xx * t;
        let t = bits(0x3fc11111111107c6) + xx * t;
        bits(0x3fd5555555555555) + xx * t
    };
    let from_table = |w: Num, more: Option<Num>| {
        let i = (bits(0xc02f000000000000) + 256.0 * w).v as i32 as usize * 3;
        let z = w - at(&TANGENTS, i);
        let z = more.map_or(z, |m| z + m);
        let z2 = z * z;
        let pz = z + z * z2 * (bits(0x3fd5555555554dbd) + z2 * bits(0x3fc11112e0a6b45f));
        (pz, num(at(&TANGENTS, i + 1)), num(at(&TANGENTS, i + 2)))
    };
    if high(x) & 0x7ff00000 == 0x7ff00000 {
        return f64::NAN;
    }
    let w = x.abs();
    if w <= bits(0x3e4b096c00000000) {
        return x;
    }
    const FEW: f64 = bits(0x3faf212d00000000);
    if w <= FEW {
        let x = num(x);
        let x2 = x * x;
        return (x + many(x2) * (x * x2)).v;
    }
    if w <= bits(0x3fe92f1a00000000) {
        let (pz, fi, gi) = from_table(num(w), None);
        let y = fi + pz * (gi + fi) / (gi - pz);
        return if x < 0.0 { -y.v } else { y.v };
    }
    let (a, da, n);
    if w <= bits(0x4197d78400000000) {
        let x = num(x);
        let t = x * PER_HALF_PI + TO_WHOLE;
        let xn = t - TO_WHOLE;
        n = low(t.v) & 1;
        let t1 = (x - xn * MP1) - xn * MP2;
        if w <= 25.0 {
            let d = xn * MP3;
            a = t1 - d;
            da = (t1 - a) - d;
        } else {
            let d = xn * PP3;
            let t = t1 - d;
            let d = (t1 - t) - d;
            let t1 = xn * PP4;
            let b = t - t1;
            (a, da) = sum(b, ((t - b) - t1) + d);
        }
    } else {
        let (b, db, k) = quarters(x);
        n = k & 1;
        (a, da) = sum(b, db);
    }
    let (ya, yya, sign) = if a.v < 0.0 { (-a, -da, -1.0) } else { (a, da, 1.0) };
    if ya.v <= FEW {
        let a2 = a * a;
        let t2 = da + a * a2 * many(a2);
        if n == 0 {
            return (a + t2).v;
        }
        // `DIV2`: 1 / (a + t2)
        let (b, db) = sum(a, t2);
        let c = 1.0 / b;
        let (u, uu) = product(c, b);
        let cc = ((((1.0 - u) - uu) + 0.0) - c * db) / b;
        let z = c + cc;
        return -(z + ((c - z) + cc)).v;
    }
    let (pz, fi, gi) = from_table(ya, Some(yya));
    if n != 0 {
        -sign * (gi - pz * (fi + gi) / (fi + pz)).v
    } else {
        sign * (fi + pz * (gi + fi) / (gi - pz)).v
    }
}

/// `d3` to `d13` of atan
const ARC: [f64; 6] = [
    bits(0xbfd5555555555555),
    bits(0x3fc99999999997fd),
    bits(0xbfc24924923f7603),
    bits(0x3fbc71c6e5129a3b),
    bits(0xbfb7458022b13c25),
    bits(0x3fb375f08b31cbce),
];
/// `c[0] + v * (c[1] + v * ..)`
fn many(v: Num, c: &[f64]) -> Num {
    let last = num(*c.last().unwrap_or(&0.0));
    c.iter().rev().skip(1).fold(last, |r, c| *c + v * r)
}
fn arc(u: Num) -> [f64; 7] {
    let i = ((TWO_52 + 256.0 * u) - TWO_52).v as usize - 16;
    std::array::from_fn(|k| at(&ARCS, i * 7 + k))
}
pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let u = num(x.abs());
    let (sixteenth, sixteen) = (0.0625, 16.0);
    if u.v < 1.0 {
        if u.v < bits(0x3e4bb67a00000000) {
            return x;
        }
        if u.v < sixteenth {
            let x = num(x);
            let v = x * x;
            return (x + many(v, &ARC) * (x * v)).v;
        }
        let c = arc(u);
        let z = u - c[0];
        return (c[1] + many(z, &c[2..]) * z).v.copysign(x);
    }
    let w = 1.0 / u;
    if u.v < sixteen {
        let (t1, t2) = product(w, u);
        let ww = w * ((1.0 - t1) - t2);
        let c = arc(w);
        let z = (w - c[0]) + ww;
        let yy = HALF_PI_REST - z * many(z, &c[2..]);
        return ((HALF_PI - c[1]) + yy).v.copysign(x);
    }
    if u.v < bits(0x43349ff200000000) {
        let v = w * w;
        let (t1, t2) = product(w, u);
        let yy = many(v, &ARC) * (w * v);
        let ww = w * ((1.0 - t1) - t2);
        let (t3, cor) = difference(num(HALF_PI), w);
        return (t3 + (((HALF_PI_REST + cor) - ww) - yy)).v.copysign(x);
    }
    HALF_PI.copysign(x)
}

pub fn atan2(y: f64, x: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    let right = x.is_sign_positive();
    if y == 0.0 {
        return if right { y } else { PI.copysign(y) };
    }
    if x == 0.0 {
        return HALF_PI.copysign(y);
    }
    if x.is_infinite() || y.is_infinite() {
        let r = match (x.is_infinite(), y.is_infinite(), right) {
            (true, true, true) => bits(0x3fe921fb54442d18),
            (true, true, false) => bits(0x4002d97c7f3321d2),
            (true, false, true) => 0.0,
            (true, false, false) => PI,
            _ => HALF_PI,
        };
        return r.copysign(y);
    }
    let (mut ax, mut ay) = (x.abs(), y.abs());
    // Which exponent is how much larger
    const FAR: i32 = 59768832;
    let de = (high(y) & 0x7ff00000) - (high(x) & 0x7ff00000);
    if de >= FAR {
        return HALF_PI.copysign(y);
    }
    if de <= -FAR {
        return if x > 0.0 { ay / ax } else { PI }.copysign(y);
    }
    let (up, down) = (bits(0x5f30000000000000), bits(0x20b0000000000000));
    if ax < down || ay < down {
        ax *= up;
        ay *= up;
    }
    if ax > up || ay > up {
        ax *= down;
        ay *= down;
    }
    let flat = ay < ax;
    let (ax, ay) = (num(ax), num(ay));
    let (over, under) = if flat { (ay, ax) } else { (ax, ay) };
    let u = over / under;
    let (v, vv) = product(under, u);
    let du = ((over - v) - vv) / under;
    let small = u.v < 0.0625;
    let z = if x > 0.0 && flat {
        if small {
            let v = u * u;
            u + (du + u * v * many(v, &ARC))
        } else {
            let c = arc(u);
            let (v, dv) = sum(u - c[0], du);
            let t2 = c[2];
            c[1] + (v * t2 + (dv * t2 + v * v * many(v, &c[3..])))
        }
    } else {
        // From a quarter or half of a turn, up or down
        let (whole, rest) = if x > 0.0 || ax.v < ay.v { (HALF_PI, HALF_PI_REST) } else { (PI, PI_REST) };
        let more = x <= 0.0 && ax.v < ay.v;
        if small {
            let v = u * u;
            let zz = (u * v * many(v, &ARC)).plain();
            if more {
                let (t2, cor) = sum(num(whole), u);
                t2 + (((rest + cor) + du) + zz)
            } else {
                let (t2, cor) = difference(num(whole), u);
                t2 + (((rest + cor) - du) - zz)
            }
        } else {
            let c = arc(u);
            let v = (u - c[0]) + du;
            let zz = v * many(v, &c[2..]);
            if more {
                num(whole + c[1]) + (rest + zz)
            } else {
                num(whole - c[1]) + (rest - zz)
            }
        }
    };
    z.v.copysign(y)
}

/// `f1` to `f6` of asin
const SMALL_ARC: [f64; 6] = [
    1.66666666666664110590506577996662E-01,
    7.50000000026122686814431784722623E-02,
    4.46428561421059750978517350006940E-02,
    3.03821268582119319911193410625235E-02,
    2.23551211026525610742786300334557E-02,
    1.81382903404565056280372531963613E-02,
];
/// The table's part of asin and acos: what is in it, and how much is to be added
fn arc_sine(x: f64, k: i32) -> (f64, Num) {
    let bits = k & 0x000fe000;
    // Where it begins, and how many numbers it has for the sum
    let (n, count) = match k {
        ..0x3fd00000 => (11 * ((k & 0x000fffff) >> 15), 5),
        ..0x3fe00000 => (11 * ((k & 0x000fffff) >> 14) + 352, 5),
        ..0x3fe80000 => (1056 + (bits >> 11) * 3, 6),
        ..0x3fed8000 => (992 + (bits >> 13) * 13, 7),
        ..0x3fee8000 => (884 + (bits >> 13) * 14, 8),
        _ => (768 + (bits >> 13) * 15, 9),
    };
    let n = n as usize;
    let c: [f64; 13] = std::array::from_fn(|k| ARC_SINES.get(n + k).map_or(0.0, |b| f64::from_bits(*b)));
    let xx = num(x.abs()) - c[0];
    let t = c[1] * xx;
    let p = xx * xx * many(xx, &c[2..2 + count]) + c[2 + count];
    (c[3 + count], t + p)
}
/// For numbers near 1: half of what is missing, its root, the rest of that, and the sum
fn near_one(x: f64) -> (Num, Num, Num) {
    let z = num(0.5 * (1.0 - x.abs()));
    let k = high(z.v);
    let two = f64::from_bits(((1023 + 511 - (k >> 21)) as u64) << 52);
    let t = at(&ROOTS, ((k & 0x001fffff) >> 14) as usize) * num(two);
    let r = 1.0 - t * t * z;
    let t = t * many(
        r,
        &[
            9.99999999859990725855365213134618E-01,
            4.99999999495955425917856814202739E-01,
            3.75017500867345182581453026130850E-01,
            3.12523626554518656309172508769531E-01,
        ],
    );
    let c = t * z;
    let t = c * (1.5 - 0.5 * t * c);
    (z, c, t)
}
fn powers(z: Num) -> Num {
    SMALL_ARC.iter().rev().skip(1).fold(num(SMALL_ARC[5]), |r, c| r * z + *c)
}
pub fn asin(x: f64) -> f64 {
    let k = high(x) & 0x7fffffff;
    let r = match k {
        ..0x3e500000 => return x,
        ..0x3fc00000 => {
            let x = num(x);
            let x2 = x * x;
            return (x + powers(x2) * (x2 * x)).v;
        }
        ..0x3fef0000 => {
            let (whole, t) = arc_sine(x, k);
            (whole + t).v
        }
        ..0x3ff00000 => {
            let (z, c, t) = near_one(x);
            let y = (c + 16777216.0) - 16777216.0;
            let cc = (z - y * y) / (t + y);
            let p = powers(z) * z;
            let cor = (HALF_PI_REST - 2.0 * cc) - 2.0 * (y + cc) * p;
            ((HALF_PI - 2.0 * y) + cor).v
        }
        0x3ff00000 if low(x) == 0 => HALF_PI,
        _ => return f64::NAN,
    };
    if x > 0.0 {
        r
    } else {
        -r
    }
}
pub fn acos(x: f64) -> f64 {
    let k = high(x) & 0x7fffffff;
    let right = x > 0.0;
    match k {
        ..0x3c880000 => HALF_PI,
        ..0x3fc00000 => {
            let x = num(x);
            let x2 = x * x;
            let t = powers(x2) * (x2 * x);
            let r = HALF_PI - x;
            (r + ((((HALF_PI - r) - x) + HALF_PI_REST) - t)).v
        }
        ..0x3fef0000 => {
            let (whole, t) = arc_sine(x, k);
            if right {
                (num(HALF_PI - whole) + (HALF_PI_REST - t)).v
            } else {
                (num(HALF_PI + whole) + (HALF_PI_REST + t)).v
            }
        }
        ..0x3ff00000 => {
            let (z, c, t) = near_one(x);
            let y = (134217728.0 * c + c) - 134217728.0 * c;
            let cc = (z - y * y) / (t + y);
            let p = ((y + cc) * (powers(z) * z)).plain();
            let r = if right { y + (cc + p) } else { (HALF_PI - y) + ((HALF_PI_REST - cc) - p) };
            r.v + r.v
        }
        0x3ff00000 if low(x) == 0 => {
            if right {
                0.0
            } else {
                PI
            }
        }
        _ => f64::NAN,
    }
}

pub fn hypot(x: f64, y: f64) -> f64 {
    if x.is_infinite() || y.is_infinite() {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    let kernel = |ax: f64, ay: f64| {
        let h = (ax * ax + ay * ay).sqrt();
        let (t1, t2);
        if h <= 2.0 * ay {
            let delta = h - ay;
            t1 = ax * (2.0 * delta - ax);
            t2 = (delta - 2.0 * (ax - ay)) * delta;
        } else {
            let delta = h - ax;
            t1 = 2.0 * delta * (ax - 2.0 * ay);
            t2 = (4.0 * delta - ay) * ay + delta * delta;
        }
        h - (t1 + t2) / (2.0 * h)
    };
    let (x, y) = (x.abs(), y.abs());
    let (ax, ay) = if x < y { (y, x) } else { (x, y) };
    let power = |n: i64| f64::from_bits(((1023 + n) as u64) << 52);
    let (scale, little) = (power(-600), power(-54));
    if ax > power(511) {
        return if ay <= ax * little { ax + ay } else { kernel(ax * scale, ay * scale) / scale };
    }
    if ay < power(-459) {
        return if ax >= ay / little { ax + ay } else { kernel(ax / scale, ay / scale) * scale };
    }
    if ay <= ax * little {
        return ax + ay;
    }
    kernel(ax, ay)
}

/// What the sine and cosine of short numbers are made of
struct Short {
    cos: [f64; 5],
    sin: [f64; 3],
}
static SHORT: Short = Short {
    cos: [1.0, bits(0xbfdffffffd0c621c), bits(0x3fa55553e1068f19), bits(0xbf56c087e89a359d), bits(0x3ef99343027bf8c3)],
    sin: [bits(0xbfc555545995a603), bits(0x3f81107605230bc4), bits(0xbf2994eb3774cf24)],
};
/// 1 and -1, for the quarters of a turn
const SIGNS: [f64; 4] = [1.0, -1.0, -1.0, 1.0];
/// The top bits of the exponent
fn top(x: f32) -> u32 {
    (x.to_bits() >> 20) & 0x7ff
}
/// Quarters of a turn away, and how many there were. `steps`: whether the C library was compiled for fused ones here
fn short_rest(y: f32, steps: bool) -> (Num, i32) {
    if y.abs() < 120.0 {
        let x = num(y as f64);
        let r = x * bits(0x41645f306dc9c883);
        let n = (r.v as i32 + 0x800000) >> 24;
        let away = num(n as f64) * HALF_PI;
        return (x - if steps { away } else { away.plain() }, n);
    }
    const PER_QUARTER: [u32; 24] = [
        0xa2, 0xa2f9, 0xa2f983, 0xa2f9836e, 0xf9836e4e, 0x836e4e44, 0x6e4e4415, 0x4e441529, 0x441529fc, 0x1529fc27,
        0x29fc2757, 0xfc2757d1, 0x2757d1f5, 0x57d1f534, 0xd1f534dd, 0xf534ddc0, 0x34ddc0db, 0xddc0db62, 0xc0db6295,
        0xdb629599, 0x6295993c, 0x95993c43, 0x993c4390, 0x3c439041,
    ];
    let xi = y.to_bits();
    let a = (xi >> 26 & 15) as usize;
    let xi = ((xi & 0xffffff) | 0x800000) << (xi >> 23 & 7);
    let part = |k: usize| xi as u64 * PER_QUARTER[a + k] as u64;
    let first = xi.wrapping_mul(PER_QUARTER[a]) as u64;
    let rest = ((part(8) >> 32) | (first << 32)).wrapping_add(part(4));
    let n = rest.wrapping_add(1 << 61) >> 62;
    let rest = rest.wrapping_sub(n << 62);
    (rest as i64 as f64 * num(bits(0x3c1921fb54442d18)), n as i32)
}
/// `sinf_poly`: with `turned` the cosine, and `other` for the half of the turn where that has the other sign
fn short_sum(x: Num, x2: Num, turned: bool, other: bool) -> f32 {
    if !turned {
        let s = &SHORT.sin;
        let x3 = x * x2;
        let s1 = s[1] + x2 * s[2];
        let x7 = x3 * x2;
        return ((x + x3 * s[0]) + x7 * s1).v as f32;
    }
    let c = SHORT.cos.map(|c| if other { -c } else { c });
    let x4 = x2 * x2;
    let c2 = c[3] + x2 * c[4];
    let c1 = c[0] + x2 * c[1];
    let x6 = x4 * x2;
    ((c1 + x4 * c[2]) + x6 * c2).v as f32
}
fn short(y: f32, turned: bool) -> f32 {
    if !y.is_finite() {
        return f32::NAN;
    }
    // A quarter of pi, by its exponent
    if top(y) < 0x3f4 {
        if top(y) < 0x398 {
            return if turned { 1.0 } else { y };
        }
        let x = num(y as f64);
        return short_sum(x, x * x, turned, false);
    }
    let (x, n) = short_rest(y, true);
    // Numbers beyond 120 lose their sign on the way.
    let sign = if y.abs() < 120.0 { 0 } else { (y.to_bits() >> 31) as i32 };
    let s = SIGNS[((n + sign) & 3) as usize];
    short_sum(x * s, x * x, (n & 1 != 0) != turned, (n + sign) & 2 != 0)
}
pub fn sinf(x: f32) -> f32 {
    short(x, false)
}
pub fn cosf(x: f32) -> f32 {
    short(x, true)
}

/// `__kernel_tanf`: with `turned` minus one by it
fn tan_sum(x: f32, y: f32, turned: bool) -> f32 {
    const T: [f32; 13] = [
        3.3333334327e-01,
        1.3333334029e-01,
        5.3968254477e-02,
        2.1869488060e-02,
        8.8632395491e-03,
        3.5920790397e-03,
        1.4562094584e-03,
        5.8804126456e-04,
        2.4646313977e-04,
        7.8179444245e-05,
        7.1407252108e-05,
        -1.8558637748e-05,
        2.5907305826e-05,
    ];
    let (mut x, mut y) = (x, y);
    let hx = x.to_bits() as i32;
    let ix = hx & 0x7fffffff;
    let iy = if turned { -1.0 } else { 1.0 };
    if ix < 0x39000000 {
        return if turned { -1.0 / x } else { x };
    }
    let sign = (1 - (hx >> 30 & 2)) as f32;
    let large = ix >= 0x3f2ca140;
    if large {
        if hx < 0 {
            (x, y) = (-x, -y);
        }
        let z = 7.8539812565e-01 - x;
        let w = 3.7748947079e-08 - y;
        x = z + w;
        y = 0.0;
        if x.abs() < 1.0 / 8192.0 {
            return sign * iy * (1.0 - 2.0 * iy * x);
        }
    }
    let z = x * x;
    let w = z * z;
    let r = T[1] + w * (T[3] + w * (T[5] + w * (T[7] + w * (T[9] + w * T[11]))));
    let v = z * (T[2] + w * (T[4] + w * (T[6] + w * (T[8] + w * (T[10] + w * T[12])))));
    let s = z * x;
    let r = y + z * (s * (r + v) + y);
    let r = r + T[0] * s;
    let w = x + r;
    if large {
        return sign * (iy - 2.0 * (x - (w * w / (w + iy) - r)));
    }
    if !turned {
        return w;
    }
    let cut = |v: f32| f32::from_bits(v.to_bits() & 0xfffff000);
    let z = cut(w);
    let v = r - (z - x);
    let a = -1.0 / w;
    let t = cut(a);
    let s = 1.0 + t * z;
    t + a * (s + t * v)
}
pub fn tanf(x: f32) -> f32 {
    if !x.is_finite() {
        return f32::NAN;
    }
    if x.to_bits() & 0x7fffffff <= 0x3f490fda {
        return tan_sum(x, 0.0, false);
    }
    let (r, n) = short_rest(x, false);
    // The original's way for large numbers does not know of the sign.
    let r = if x.abs() >= 120.0 && x < 0.0 { -r.v } else { r.v };
    let y = r as f32;
    tan_sum(y, (r - y as f64) as f32, n & 1 != 0)
}

pub fn asinf(x: f32) -> f32 {
    const HIGH: f32 = 1.570_796_4;
    const LOW: f32 = -4.371_139e-8;
    let hx = x.to_bits() as i32;
    let ix = hx & 0x7fffffff;
    let sum = |t: f32| {
        t * (1.666675248e-1 + t * (7.495297643e-2 + t * (4.547037598e-2 + t * (2.417951451e-2 + t * 4.216630880e-2))))
    };
    match ix {
        0x3f800000 => return x * HIGH + x * LOW,
        0x3f800001.. => return f32::NAN,
        ..0x32000000 => return x,
        ..0x3f000000 => return x + x * sum(x * x),
        _ => {}
    }
    let w = 1.0 - x.abs();
    let t = w * 0.5;
    let p = sum(t);
    let s = t.sqrt();
    let r = if ix >= 0x3F79999A {
        HIGH - (2.0 * (s + s * p) - LOW)
    } else {
        let w = f32::from_bits(s.to_bits() & 0xfffff000);
        let c = (t - w * w) / (s + w);
        let quarter = std::f32::consts::FRAC_PI_4;
        let p = 2.0 * s * p - (LOW - 2.0 * c);
        let q = quarter - 2.0 * w;
        quarter - (p - q)
    };
    if hx > 0 {
        r
    } else {
        -r
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    mod c {
        extern "C" {
            pub fn sin(x: f64) -> f64;
            pub fn cos(x: f64) -> f64;
            pub fn tan(x: f64) -> f64;
            pub fn asin(x: f64) -> f64;
            pub fn acos(x: f64) -> f64;
            pub fn atan(x: f64) -> f64;
            pub fn atan2(y: f64, x: f64) -> f64;
            pub fn hypot(x: f64, y: f64) -> f64;
            pub fn sinf(x: f32) -> f32;
            pub fn cosf(x: f32) -> f32;
            pub fn tanf(x: f32) -> f32;
            pub fn asinf(x: f32) -> f32;
        }
    }
    struct Any(u64);
    impl Any {
        fn unit(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        /// Near zero, in the usual range, whole numbers and large ones
        fn one(&mut self, wide: f64) -> f64 {
            let u = self.unit() * 2.0 - 1.0;
            match (self.unit() * 8.0) as i32 {
                0 => u * 2f64.powi(-((self.unit() * 40.0) as i32)),
                1 => (u * wide).round(),
                2 => (u * 1000.0).round() / 1000.0 * wide,
                3 => (u * wide) as f32 as f64,
                4 => u * 2f64.powi((self.unit() * 40.0) as i32),
                _ => u * wide,
            }
        }
    }
    /// Against the C library of this PC. `MANY` says how many millions of numbers.
    #[test]
    fn as_in_c() {
        let many = std::env::var("MANY").ok().and_then(|m| m.parse().ok()).unwrap_or(1) * 1_000_000;
        let mut any = Any(88172645463325252);
        let mut wrong = String::new();
        macro_rules! hold {
            ($($t:ty, $wide:expr, $name:ident($($x:ident),*));* $(;)?) => {$({
                let mut bad = 0;
                for _ in 0..many {
                    $(let $x = any.one($wide) as $t;)*
                    // SAFETY: plain numbers in and out
                    let (a, b) = (super::$name($($x),*), unsafe { c::$name($($x),*) });
                    if a.to_bits() != b.to_bits() && !(a.is_nan() && b.is_nan()) {
                        bad += 1;
                        if bad == 1 {
                            wrong += &format!("{} of {:?}: {a:e}, not {b:e}\n", stringify!($name), [$($x),*]);
                        }
                    }
                }
                if bad > 0 {
                    wrong += &format!("{}: {bad} of {many}\n", stringify!($name));
                }
            })*};
        }
        hold!(
            f64, 7.0, sin(x); f64, 7.0, cos(x); f64, 7.0, tan(x); f64, 1e9, sin(x); f64, 1e9, cos(x); f64, 1e9, tan(x);
            f64, 5.0, atan(x); f64, 1.0, asin(x); f64, 1.0, acos(x); f64, 200.0, atan2(y, x); f64, 200.0, hypot(x, y);
            f32, 7.0, sinf(x); f32, 7.0, cosf(x); f32, 7.0, tanf(x); f32, 1.0, asinf(x);
        );
        assert!(wrong.is_empty(), "{wrong}");
    }
}
