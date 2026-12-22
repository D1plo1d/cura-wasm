// SPDX-License-Identifier:BSL-1.0

// Boost.Polygon library detail/voronoi_structures.hpp header file

//          Copyright Andrii Sydorchuk 2010-2012.
// Distributed under the Boost Software License, Version 1.0.
//    (See accompanying file LICENSE_1_0.txt or copy at
//          http://www.boost.org/LICENSE_1_0.txt)

// See http://www.boost.org for updates, documentation, and revision history of C++ code..

// Ported from C++ boost 1.76.0 to Rust in 2020/2021 by Eadf (github.com/eadf)

//! Utilities for big integers. Supports next set of arithmetic operations: +, -, *.
//!
//! Rewritten for cura-wasm: the numbers live in the value itself, use the machine's own word, and
//! are converted to floating point with correct rounding, on every machine with the same result.

use crate::cast;
use num_traits::PrimInt as InputType;
use num_traits::{One, Zero};
use std::cmp::Ordering;
use std::fmt;
use std::ops;

#[cfg(test)]
mod extendedint_tests;

// WebAssembly multiplies only 32 bits by 32 bits in one step.
#[cfg(target_pointer_width = "64")]
mod word {
    pub type Limb = u64;
    pub type Wide = u128;
}
#[cfg(not(target_pointer_width = "64"))]
mod word {
    pub type Limb = u32;
    pub type Wide = u64;
}
use word::{Limb, Wide};

const BITS: usize = Limb::BITS as usize;
/// 2048 bits, as Boost has for 32 bit coordinates
const N: usize = 2048 / BITS;

/// Stack allocated big integer class.
/// Supports next set of arithmetic operations: +, -, *.
#[derive(Clone)]
pub struct ExtendedInt {
    /// The magnitude, lowest limb first. All limbs from `len` on are zero.
    limbs: [Limb; N],
    len: u32,
    neg: bool,
}

impl<I: InputType> From<I> for ExtendedInt {
    #[inline]
    ///```
    /// # use boostvoronoi::extended_scalar::extended_int::ExtendedInt;
    ///
    /// let aa = 41231332_f64;
    /// let a = ExtendedInt::from(aa as i32);
    /// approx::assert_ulps_eq!(a.d(), aa);
    /// ```
    fn from(that: I) -> Self {
        let that = cast::<I, i64>(that);
        let mut rv = Self::zero();
        let m = that.unsigned_abs();
        rv.neg = that < 0;
        rv.limbs[0] = m as Limb;
        rv.len = (m != 0) as u32;
        if BITS < 64 && m >> 32 != 0 {
            rv.limbs[1] = (m >> 32) as Limb;
            rv.len = 2;
        }
        rv
    }
}

impl One for ExtendedInt {
    #[inline]
    fn one() -> Self {
        Self::from(1_i32)
    }
}

impl Zero for ExtendedInt {
    #[inline]
    fn zero() -> Self {
        Self {
            limbs: [0; N],
            len: 0,
            neg: false,
        }
    }
    #[inline]
    fn is_zero(&self) -> bool {
        self.len == 0
    }
}

impl ExtendedInt {
    /// The `i`th 64 bits, whatever the size of the limbs
    #[inline(always)]
    fn word(&self, i: usize) -> u64 {
        if BITS == 64 {
            self.limbs[i] as u64
        } else {
            self.limbs[2 * i] as u64 | (self.limbs[2 * i + 1] as u64) << 32
        }
    }

    /// Return the mantissa and exponent components of this integer.
    /// `value` ≈ `mantissa` * 2^`exponent`
    #[inline]
    pub fn p(&self) -> (f64, i32) {
        if self.len == 0 {
            return (0.0, 0);
        }
        let top = (self.len as usize * BITS - 1) / 64;
        let mut m = self.word(top);
        let mut exponent = 0;
        if top > 0 {
            // The highest 64 bits, with the last of them set if any bit was cut off, so that the
            // conversion rounds correctly.
            let shift = m.leading_zeros();
            let next = self.word(top - 1);
            let mut rest = next;
            if shift > 0 {
                m = m << shift | next >> (64 - shift);
                rest = next << shift;
            }
            if rest != 0 || (0..top - 1).any(|i| self.word(i) != 0) {
                m |= 1;
            }
            exponent = 64 * top as i32 - shift as i32;
        }
        let m = m as f64;
        (if self.neg { -m } else { m }, exponent)
    }

    #[inline(always)]
    pub fn is_pos(&self) -> bool {
        self.len != 0 && !self.neg
    }

    #[inline(always)]
    pub fn is_neg(&self) -> bool {
        self.len != 0 && self.neg
    }

    #[inline(always)]
    pub fn is_zero(&self) -> bool {
        self.len == 0
    }

    #[inline(always)]
    /// converts to f64
    pub fn d(&self) -> f64 {
        let p = self.p();
        super::ldexp(p.0, p.1)
    }

    #[inline]
    fn magnitude(&self) -> &[Limb] {
        &self.limbs[..self.len as usize]
    }

    #[inline]
    fn add_magnitudes(a: &Self, b: &Self, neg: bool) -> Self {
        let (a, b) = if a.len >= b.len { (a, b) } else { (b, a) };
        let mut rv = Self {
            limbs: [0; N],
            len: a.len,
            neg,
        };
        let (short, long) = (b.len as usize, a.len as usize);
        let mut carry = false;
        for ((r, x), y) in rv
            .limbs
            .iter_mut()
            .zip(&a.limbs[..short])
            .zip(&b.limbs[..short])
        {
            let (s, c0) = x.overflowing_add(*y);
            let (s, c1) = s.overflowing_add(carry as Limb);
            carry = c0 | c1;
            *r = s;
        }
        for (r, x) in rv.limbs[short..].iter_mut().zip(&a.limbs[short..long]) {
            (*r, carry) = x.overflowing_add(carry as Limb);
        }
        if carry && long < N {
            rv.limbs[long] = 1;
            rv.len += 1;
        }
        rv
    }

    /// `|a| - |b|`, negated if `neg`
    #[inline]
    fn sub_magnitudes(a: &Self, b: &Self, neg: bool) -> Self {
        let order = a
            .len
            .cmp(&b.len)
            .then_with(|| a.magnitude().iter().rev().cmp(b.magnitude().iter().rev()));
        let (a, b, neg) = match order {
            Ordering::Equal => return Self::zero(),
            Ordering::Greater => (a, b, neg),
            Ordering::Less => (b, a, !neg),
        };
        let mut rv = Self {
            limbs: [0; N],
            len: a.len,
            neg,
        };
        let (short, long) = (b.len as usize, a.len as usize);
        let mut borrow = false;
        for ((r, x), y) in rv
            .limbs
            .iter_mut()
            .zip(&a.limbs[..short])
            .zip(&b.limbs[..short])
        {
            let (s, c0) = x.overflowing_sub(*y);
            let (s, c1) = s.overflowing_sub(borrow as Limb);
            borrow = c0 | c1;
            *r = s;
        }
        for (r, x) in rv.limbs[short..].iter_mut().zip(&a.limbs[short..long]) {
            (*r, borrow) = x.overflowing_sub(borrow as Limb);
        }
        while rv.len > 0 && rv.limbs[rv.len as usize - 1] == 0 {
            rv.len -= 1;
        }
        rv
    }

    #[inline]
    fn add_others(a: &Self, b: &Self, b_neg: bool) -> Self {
        if a.neg == b_neg {
            Self::add_magnitudes(a, b, a.neg)
        } else {
            Self::sub_magnitudes(a, b, a.neg)
        }
    }

    #[inline]
    fn mul_others(a: &Self, b: &Self) -> Self {
        let mut rv = Self::zero();
        if a.len == 0 || b.len == 0 {
            return rv;
        }
        let y = b.magnitude();
        for (i, x) in a.magnitude().iter().enumerate() {
            let mut carry: Limb = 0;
            let mut to = rv.limbs[i..].iter_mut();
            for (y, r) in y.iter().zip(&mut to) {
                let t = *x as Wide * *y as Wide + *r as Wide + carry as Wide;
                *r = t as Limb;
                carry = (t >> BITS) as Limb;
            }
            if let Some(r) = to.next() {
                *r = carry;
            }
        }
        let len = (a.len + b.len).min(N as u32);
        rv.len = len - (rv.limbs[len as usize - 1] == 0) as u32;
        rv.neg = a.neg != b.neg;
        rv
    }
}

impl Default for ExtendedInt {
    fn default() -> Self {
        Self::zero()
    }
}

macro_rules! operator {
    ($name:ident, $method:ident, $a:ident, $b:ident, $do:expr) => {
        impl ops::$name for ExtendedInt {
            type Output = Self;
            #[inline]
            fn $method(self, that: Self) -> Self {
                let ($a, $b) = (&self, &that);
                $do
            }
        }
        impl<'b> ops::$name<&'b ExtendedInt> for &ExtendedInt {
            type Output = ExtendedInt;
            #[inline]
            fn $method(self, that: &'b ExtendedInt) -> ExtendedInt {
                let ($a, $b) = (self, that);
                $do
            }
        }
        impl<'b> ops::$name<&'b ExtendedInt> for ExtendedInt {
            type Output = ExtendedInt;
            #[inline]
            fn $method(self, that: &'b ExtendedInt) -> ExtendedInt {
                let ($a, $b) = (&self, that);
                $do
            }
        }
    };
}
operator!(Add, add, a, b, ExtendedInt::add_others(a, b, b.neg));
operator!(Sub, sub, a, b, ExtendedInt::add_others(a, b, !b.neg));
operator!(Mul, mul, a, b, ExtendedInt::mul_others(a, b));

impl ops::Mul<i32> for ExtendedInt {
    type Output = ExtendedInt;
    #[inline]
    fn mul(self, that: i32) -> ExtendedInt {
        ExtendedInt::mul_others(&self, &ExtendedInt::from(that))
    }
}

impl ops::Neg for ExtendedInt {
    type Output = Self;
    #[inline]
    fn neg(mut self) -> Self {
        self.neg = !self.neg;
        self
    }
}

impl fmt::Debug for ExtendedInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.0}", self.d())
    }
}
