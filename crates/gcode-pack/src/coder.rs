//! An adaptive binary range coder, as in LZMA. Writing and reading go through the same code, so that they cannot
//! disagree: what is given is written or passed over, and what comes back is what was given or read.

use alloc::vec::Vec;

/// How likely the next bit is a zero: one guess that learns fast, and one that learns slowly
#[derive(Clone, Copy)]
pub struct Bit(u16, u16);
pub const NEW: Bit = Bit(1 << 15, 1 << 15);

impl Bit {
    fn zero(self) -> u32 {
        ((self.0 as u32 + self.1 as u32) >> 5).clamp(16, (1 << 12) - 16)
    }
    fn learn(&mut self, bit: bool) {
        if bit {
            self.0 -= self.0 >> 4;
            self.1 -= self.1 >> 7;
        } else {
            self.0 += (65535 - self.0) >> 4;
            self.1 += (65535 - self.1) >> 7;
        }
    }
}

pub trait Coder {
    fn bit(&mut self, p: &mut Bit, bit: bool) -> bool;
    /// Bits that are as likely zero as one
    fn raw(&mut self, bits: u32, v: u32) -> u32;
    /// Whether more was read than there is
    fn over(&self) -> bool {
        false
    }
}

const TOP: u32 = 1 << 24;

pub struct Writer {
    low: u64,
    range: u32,
    cache: u8,
    /// How many bytes wait for a carry
    held: usize,
    out: Vec<u8>,
}
impl Default for Writer {
    fn default() -> Writer {
        Writer { low: 0, range: u32::MAX, cache: 0, held: 1, out: Vec::new() }
    }
}
impl Writer {
    fn shift(&mut self) {
        if self.low < 0xFF00_0000 || self.low > 0xFFFF_FFFF {
            let carry = (self.low >> 32) as u8;
            self.out.push(self.cache.wrapping_add(carry));
            self.out.resize(self.out.len() + self.held - 1, 0xFFu8.wrapping_add(carry));
            self.held = 0;
            self.cache = (self.low >> 24) as u8;
        }
        self.held += 1;
        self.low = (self.low << 8) & 0xFFFF_FFFF;
    }
    pub fn finish(mut self) -> Vec<u8> {
        (0..5).for_each(|_| self.shift());
        // The first byte is always zero, and the reader takes missing ones for zeros.
        self.out.remove(0);
        while self.out.last() == Some(&0) {
            self.out.pop();
        }
        self.out
    }
}
impl Coder for Writer {
    fn bit(&mut self, p: &mut Bit, bit: bool) -> bool {
        let part = (self.range >> 12) * p.zero();
        if bit {
            self.low += part as u64;
            self.range -= part;
        } else {
            self.range = part;
        }
        p.learn(bit);
        while self.range < TOP {
            self.range <<= 8;
            self.shift();
        }
        bit
    }
    fn raw(&mut self, bits: u32, v: u32) -> u32 {
        for k in (0..bits).rev() {
            self.range >>= 1;
            if v >> k & 1 == 1 {
                self.low += self.range as u64;
            }
            if self.range < TOP {
                self.range <<= 8;
                self.shift();
            }
        }
        v
    }
}

pub struct Reader<'a> {
    code: u32,
    range: u32,
    data: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        let mut r = Reader { code: 0, range: u32::MAX, data, at: 0 };
        (0..4).for_each(|_| r.next());
        r
    }
    fn next(&mut self) {
        self.code = self.code << 8 | self.data.get(self.at).copied().unwrap_or(0) as u32;
        self.at += 1;
    }
}
impl Coder for Reader<'_> {
    fn bit(&mut self, p: &mut Bit, _: bool) -> bool {
        let part = (self.range >> 12) * p.zero();
        let bit = self.code >= part;
        if bit {
            self.code -= part;
            self.range -= part;
        } else {
            self.range = part;
        }
        p.learn(bit);
        while self.range < TOP {
            self.range <<= 8;
            self.next();
        }
        bit
    }
    fn raw(&mut self, bits: u32, _: u32) -> u32 {
        let mut v = 0;
        for _ in 0..bits {
            self.range >>= 1;
            let bit = self.code >= self.range;
            if bit {
                self.code -= self.range;
            }
            v = v << 1 | bit as u32;
            if self.range < TOP {
                self.range <<= 8;
                self.next();
            }
        }
        v
    }
    fn over(&self) -> bool {
        self.at > self.data.len() + 64
    }
}

/// Numbers below `SIZE`, a power of two, the likely ones in few bits
pub struct Tree<const SIZE: usize>([Bit; SIZE]);
impl<const SIZE: usize> Default for Tree<SIZE> {
    fn default() -> Self {
        Tree([NEW; SIZE])
    }
}
impl<const SIZE: usize> Tree<SIZE> {
    pub fn code(&mut self, c: &mut impl Coder, v: u32) -> u32 {
        let bits = SIZE.trailing_zeros();
        let mut at = 1;
        for k in (0..bits).rev() {
            at = at << 1 | c.bit(&mut self.0[at], v >> k & 1 == 1) as usize;
        }
        (at - SIZE) as u32
    }
}

/// Numbers of any size: how many bits they have, and those
#[derive(Default)]
pub struct Num {
    size: Tree<64>,
    high: [Tree<8>; 32],
}
impl Num {
    /// How many bits a number has
    pub fn bits(v: u64) -> usize {
        64 - v.leading_zeros() as usize
    }
    pub fn code(&mut self, c: &mut impl Coder, v: u64) -> u64 {
        let n = self.size.code(c, Num::bits(v).min(63) as u32);
        if n < 2 {
            return n as u64;
        }
        // The first of them is always set; the next three can be guessed.
        let rest = n - 1;
        let (some, plain) = (rest.min(3), rest.saturating_sub(3));
        let t = &mut self.high[(n as usize).min(31)];
        let mut out = 1u64;
        let mut at = 1;
        for k in (0..some).rev() {
            let b = c.bit(&mut t.0[at], v >> (plain + k) & 1 == 1);
            at = at << 1 | b as usize;
            out = out << 1 | b as u64;
        }
        let mut left = plain;
        while left > 0 {
            let some = left.min(16);
            left -= some;
            out = out << some | c.raw(some, (v >> left) as u32 & ((1 << some) - 1)) as u64;
        }
        out
    }
}
