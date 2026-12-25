//! Unpacks LZMA without anything around it, straight to where it is wanted: that needs 14 kB on top of what comes out.
//! After the description in the LZMA SDK, `lzma-specification.txt`.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

const HALF: u16 = 1 << 10;

struct Range<'a> {
    code: u32,
    range: u32,
    data: &'a [u8],
    at: usize,
}
impl Range<'_> {
    fn next(&mut self) {
        self.code = self.code << 8 | self.data.get(self.at).copied().unwrap_or(0) as u32;
        self.at += 1;
    }
    fn even(&mut self) {
        if self.range < 1 << 24 {
            self.range <<= 8;
            self.next();
        }
    }
    fn bit(&mut self, p: &mut u16) -> usize {
        let bound = (self.range >> 11) * *p as u32;
        let bit = self.code >= bound;
        if bit {
            self.code -= bound;
            self.range -= bound;
            *p -= *p >> 5;
        } else {
            self.range = bound;
            *p += ((1 << 11) - *p) >> 5;
        }
        self.even();
        bit as usize
    }
    fn tree(&mut self, p: &mut [u16], bits: u32) -> usize {
        let mut m = 1;
        for _ in 0..bits {
            m = m << 1 | self.bit(&mut p[m]);
        }
        m - (1 << bits)
    }
    /// The lowest bit comes first.
    fn back(&mut self, p: &mut [u16], bits: u32) -> usize {
        let (mut m, mut v) = (1, 0);
        for k in 0..bits {
            let b = self.bit(&mut p[m]);
            m = m << 1 | b;
            v |= b << k;
        }
        v
    }
    fn plain(&mut self, bits: u32) -> usize {
        let mut v = 0;
        for _ in 0..bits {
            self.range >>= 1;
            let bit = self.code >= self.range;
            if bit {
                self.code -= self.range;
            }
            v = v << 1 | bit as usize;
            self.even();
        }
        v
    }
}

struct Lengths {
    choice: [u16; 2],
    low: [[u16; 8]; 16],
    mid: [[u16; 8]; 16],
    high: [u16; 256],
}
impl Lengths {
    const NEW: Lengths = Lengths { choice: [HALF; 2], low: [[HALF; 8]; 16], mid: [[HALF; 8]; 16], high: [HALF; 256] };
    fn get(&mut self, r: &mut Range, place: usize) -> usize {
        if r.bit(&mut self.choice[0]) == 0 {
            r.tree(&mut self.low[place], 3)
        } else if r.bit(&mut self.choice[1]) == 0 {
            8 + r.tree(&mut self.mid[place], 3)
        } else {
            16 + r.tree(&mut self.high, 8)
        }
    }
}

struct Odds {
    matched: [[u16; 16]; 12],
    rep: [u16; 12],
    rep0: [u16; 12],
    rep1: [u16; 12],
    rep2: [u16; 12],
    rep0_long: [[u16; 16]; 12],
    slot: [[u16; 64]; 4],
    far: [u16; 115],
    align: [u16; 16],
    len: Lengths,
    rep_len: Lengths,
}

/// `size`: how much comes out. Nothing if the data is broken in a way that shows.
pub fn unpack(data: &[u8], properties: u8, size: usize) -> Option<Vec<u8>> {
    let p = properties as usize;
    let (lc, lp, pb) = (p % 9, p / 9 % 5, p / 45);
    if pb > 4 || lc + lp > 4 || data.first() != Some(&0) {
        return None;
    }
    let mut r = Range { code: 0, range: !0, data, at: 1 };
    (0..4).for_each(|_| r.next());
    let mut letters = vec![HALF; 0x300 << (lc + lp)];
    let mut o = Box::new(Odds {
        matched: [[HALF; 16]; 12],
        rep: [HALF; 12],
        rep0: [HALF; 12],
        rep1: [HALF; 12],
        rep2: [HALF; 12],
        rep0_long: [[HALF; 16]; 12],
        slot: [[HALF; 64]; 4],
        far: [HALF; 115],
        align: [HALF; 16],
        len: Lengths::NEW,
        rep_len: Lengths::NEW,
    });
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(size).ok()?;
    let mut state = 0;
    // How far back the last four matches were, less one
    let mut reps = [0usize; 4];
    while out.len() < size {
        if r.at > data.len() + 4 {
            return None;
        }
        let place = out.len() & ((1 << pb) - 1);
        if r.bit(&mut o.matched[state][place]) == 0 {
            let before = out.last().copied().unwrap_or(0) as usize;
            let which = (out.len() & ((1 << lp) - 1)) << lc | before >> (8 - lc);
            let odds = letters.get_mut(0x300 * which..)?;
            let mut m = 1;
            if state >= 7 {
                let mut like = out[out.len() - reps[0] - 1] as usize;
                while m < 0x100 {
                    let guess = like >> 7 & 1;
                    like <<= 1;
                    let bit = r.bit(&mut odds[(1 + guess) << 8 | m]);
                    m = m << 1 | bit;
                    if bit != guess {
                        break;
                    }
                }
            }
            while m < 0x100 {
                m = m << 1 | r.bit(&mut odds[m]);
            }
            out.push(m as u8);
            state = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 4, 5][state];
            continue;
        }
        let len = if r.bit(&mut o.rep[state]) == 1 {
            if out.is_empty() {
                return None;
            }
            if r.bit(&mut o.rep0[state]) == 0 {
                if r.bit(&mut o.rep0_long[state][place]) == 0 {
                    state = if state < 7 { 9 } else { 11 };
                    out.push(out[out.len() - reps[0] - 1]);
                    continue;
                }
            } else {
                let k = if r.bit(&mut o.rep1[state]) == 0 { 1 } else { 2 + r.bit(&mut o.rep2[state]) };
                reps[..=k].rotate_right(1);
            }
            state = if state < 7 { 8 } else { 11 };
            o.rep_len.get(&mut r, place)
        } else {
            reps.rotate_right(1);
            state = if state < 7 { 7 } else { 10 };
            let len = o.len.get(&mut r, place);
            let slot = r.tree(&mut o.slot[len.min(3)], 6);
            reps[0] = if slot < 4 {
                slot
            } else {
                let bits = (slot as u32 >> 1) - 1;
                let far = (2 | slot & 1) << bits;
                if slot < 14 {
                    far + r.back(&mut o.far[far - slot..], bits)
                } else {
                    // The largest one there is marks the end on a computer with 32 bits too.
                    let plain = r.plain(bits - 4) << 4;
                    far.checked_add(plain)? + r.back(&mut o.align, 4)
                }
            };
            len
        } + 2;
        if reps[0] >= out.len() || len > size - out.len() {
            return None;
        }
        let from = out.len() - reps[0] - 1;
        for k in from..from + len {
            out.push(out[k]);
        }
    }
    Some(out)
}
