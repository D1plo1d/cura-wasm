// SPDX-License-Identifier:BSL-1.0

//! Numbers of about 106 bits that know how wrong they may be. Added for cura-wasm.
//!
//! The formulas for circle events need exact integers only when almost everything cancels out.
//! Two floating point numbers are enough in nearly all cases, and many times faster. Each number
//! carries a bound of its error, which is zero as long as it is exact. Where the bound is too
//! large to answer a question, `doubt` remembers that, and the caller works it out again with
//! `ExtendedInt`.

use super::extended_exp_fpt::ExtendedExponentFpt;
use super::extended_int::ExtendedInt;
use crate::{InputType, cast};
use std::cell::Cell;
use std::fmt::Debug;
use std::ops::{Add, Mul, Neg, Sub};

/// What the exact formulas need of a number
pub(crate) trait Exact:
    Clone
    + Debug
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Neg<Output = Self>
    + for<'a> Add<&'a Self, Output = Self>
    + for<'a> Sub<&'a Self, Output = Self>
    + for<'a> Mul<&'a Self, Output = Self>
{
    fn of<I: InputType>(v: I) -> Self;
    fn zero() -> Self;
    fn one() -> Self;
    fn is_zero(&self) -> bool;
    fn is_neg(&self) -> bool;
    fn fpt(&self) -> ExtendedExponentFpt;
}

impl Exact for ExtendedInt {
    #[inline]
    fn of<I: InputType>(v: I) -> Self {
        Self::from(v)
    }
    #[inline]
    fn zero() -> Self {
        num_traits::Zero::zero()
    }
    #[inline]
    fn one() -> Self {
        num_traits::One::one()
    }
    #[inline]
    fn is_zero(&self) -> bool {
        ExtendedInt::is_zero(self)
    }
    #[inline]
    fn is_neg(&self) -> bool {
        ExtendedInt::is_neg(self)
    }
    #[inline]
    fn fpt(&self) -> ExtendedExponentFpt {
        self.into()
    }
}

thread_local! {
    static DOUBT: Cell<bool> = const { Cell::new(false) };
}
/// Whether a question had no certain answer since the last call
pub(crate) fn doubt() -> bool {
    DOUBT.replace(false)
}
#[cold]
fn doubtful() {
    DOUBT.set(true);
}

/// `hi + lo`, off by at most about `err`
#[derive(Clone, Copy, Debug)]
pub(crate) struct DoubleDouble {
    hi: f64,
    lo: f64,
    err: f64,
}

/// The sum, and what rounding lost of it
#[inline(always)]
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let t = s - a;
    (s, (a - (s - t)) + (b - t))
}
#[inline(always)]
fn fast_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    (s, b - (s - a))
}
#[inline(always)]
fn split(a: f64) -> (f64, f64) {
    let t = 134_217_729.0 * a;
    let h = t - (t - a);
    (h, a - h)
}
/// The product, and what rounding lost of it
#[inline(always)]
fn two_product(a: f64, b: f64) -> (f64, f64) {
    let p = a * b;
    let ((ah, al), (bh, bl)) = (split(a), split(b));
    (p, ((ah * bh - p) + ah * bl + al * bh) + al * bl)
}

const LOST: f64 = 1.0 / (1u128 << 101) as f64;
/// Half a unit in the last place of a result: the formulas count on this.
const ENOUGH: f64 = 1.0 / (1u64 << 53) as f64;

impl Exact for DoubleDouble {
    #[inline(always)]
    fn of<I: InputType>(v: I) -> Self {
        // Coordinates have at most 32 bits.
        Self {
            hi: cast::<I, i64>(v) as f64,
            lo: 0.0,
            err: 0.0,
        }
    }
    #[inline(always)]
    fn zero() -> Self {
        Self {
            hi: 0.0,
            lo: 0.0,
            err: 0.0,
        }
    }
    #[inline(always)]
    fn one() -> Self {
        Self {
            hi: 1.0,
            lo: 0.0,
            err: 0.0,
        }
    }
    #[inline(always)]
    fn is_zero(&self) -> bool {
        if self.err == 0.0 {
            return self.hi == 0.0;
        }
        if !(self.hi.abs() > 2.0 * self.err) {
            doubtful();
        }
        false
    }
    #[inline(always)]
    fn is_neg(&self) -> bool {
        !self.is_zero() && self.hi < 0.0
    }
    #[inline(always)]
    fn fpt(&self) -> ExtendedExponentFpt {
        // Also true for what is infinite or not a number
        if !(self.err <= self.hi.abs() * ENOUGH && self.hi.abs() < f64::MAX) {
            doubtful();
            return ExtendedExponentFpt::new(1.0, 0);
        }
        ExtendedExponentFpt::new(self.hi + self.lo, 0)
    }
}

impl DoubleDouble {
    #[inline(always)]
    fn plus(&self, that: &Self) -> Self {
        let (sh, sl) = two_sum(self.hi, that.hi);
        let (th, tl) = two_sum(self.lo, that.lo);
        let (c, lost0) = two_sum(sl, th);
        let (vh, vl) = fast_two_sum(sh, c);
        let (w, lost1) = two_sum(tl, vl);
        let (hi, lo) = fast_two_sum(vh, w);
        Self {
            hi,
            lo,
            err: self.err + that.err + (lost0.abs() + lost1.abs()),
        }
    }
    #[inline(always)]
    fn minus(&self, that: &Self) -> Self {
        self.plus(&Self {
            hi: -that.hi,
            lo: -that.lo,
            err: that.err,
        })
    }
    #[inline(always)]
    fn times(&self, that: &Self) -> Self {
        let (p, e) = two_product(self.hi, that.hi);
        let rest = self.hi * that.lo + self.lo * that.hi;
        if rest == 0.0 && self.err + that.err == 0.0 && self.lo * that.lo == 0.0 {
            return Self {
                hi: p,
                lo: e,
                err: 0.0,
            };
        }
        let (hi, lo) = fast_two_sum(p, e + (rest + self.lo * that.lo));
        let err = self.hi.abs() * that.err + that.hi.abs() * self.err + self.err * that.err;
        Self {
            hi,
            lo,
            err: err * 1.000001 + hi.abs() * LOST,
        }
    }
}

macro_rules! operator {
    ($name:ident, $method:ident, $do:ident) => {
        impl $name for DoubleDouble {
            type Output = Self;
            #[inline(always)]
            fn $method(self, that: Self) -> Self {
                self.$do(&that)
            }
        }
        impl<'b> $name<&'b DoubleDouble> for &DoubleDouble {
            type Output = DoubleDouble;
            #[inline(always)]
            fn $method(self, that: &'b DoubleDouble) -> DoubleDouble {
                self.$do(that)
            }
        }
        impl<'b> $name<&'b DoubleDouble> for DoubleDouble {
            type Output = DoubleDouble;
            #[inline(always)]
            fn $method(self, that: &'b DoubleDouble) -> DoubleDouble {
                self.$do(that)
            }
        }
    };
}
operator!(Add, add, plus);
operator!(Sub, sub, minus);
operator!(Mul, mul, times);
impl Neg for DoubleDouble {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self {
            hi: -self.hi,
            lo: -self.lo,
            err: self.err,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever is not in doubt has to agree with the exact integers.
    #[test]
    fn agrees_with_integers() {
        let mut seed = 1u64;
        let mut next = |bits: u32| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed as i64) >> (64 - bits)
        };
        let (mut sure, mut unsure) = (0, 0);
        for round in 0..200_000 {
            let bits = 3 + round % 29;
            let v: Vec<i64> = (0..6).map(|_| next(bits)).collect();
            fn work<E: Exact>(v: &[i64]) -> E {
                let n: Vec<E> = v.iter().map(|v| E::of(*v)).collect();
                // Nearly cancels when two of the numbers are close to each other
                let a = n[0].clone() * &n[1] * &n[2] - n[3].clone() * &n[4] * &n[5];
                let b = n[0].clone() * &n[4] - n[1].clone() * &n[3];
                a.clone() * &a * &b - b.clone() * &b * &a
            }
            let (x, y) = (work::<DoubleDouble>(&v), work::<ExtendedInt>(&v));
            let (zero, neg, f) = (x.is_zero(), Exact::is_neg(&x), x.fpt());
            if doubt() {
                unsure += 1;
                continue;
            }
            sure += 1;
            assert_eq!((zero, neg), (Exact::is_zero(&y), Exact::is_neg(&y)));
            assert!((f.d() - y.d()).abs() <= y.d().abs() * 4.0 * f64::EPSILON, "{v:?}");
        }
        assert!(sure > 100 * unsure, "{sure} {unsure}");
    }
}
