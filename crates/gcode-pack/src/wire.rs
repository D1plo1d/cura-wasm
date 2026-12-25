//! The little of Protocol Buffers that this needs

use core::ops::Range;

#[cfg(feature = "write")]
pub fn fold(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}
pub fn unfold(v: u64) -> i64 {
    (v >> 1) as i64 ^ -((v & 1) as i64)
}

/// A place in some bytes, and where they end
#[derive(Clone, Copy, Debug, Default)]
pub struct Span(pub usize, pub usize);

impl Span {
    pub fn is_empty(&self) -> bool {
        self.0 >= self.1
    }
    pub fn number(&mut self, data: &[u8]) -> Option<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let b = *data.get(self.0..self.1)?.first()?;
            self.0 += 1;
            v |= ((b & 127) as u64) << shift;
            if b < 128 {
                return Some(v);
            }
        }
        None
    }
    fn some(&mut self, n: usize) -> Option<Range<usize>> {
        let r = self.0..self.0.checked_add(n).filter(|e| *e <= self.1)?;
        self.0 = r.end;
        Some(r)
    }
    pub fn double(&mut self, data: &[u8]) -> Option<f64> {
        Some(f64::from_bits(u64::from_le_bytes(data.get(self.some(8)?)?.try_into().ok()?)))
    }
}

/// What a field holds: a number, or where its bytes are
pub enum Value {
    Number(u64),
    Bytes(Span),
}
impl Value {
    pub fn number(self) -> Option<u64> {
        if let Value::Number(v) = self {
            Some(v)
        } else {
            None
        }
    }
    pub fn bytes(self) -> Option<Span> {
        if let Value::Bytes(v) = self {
            Some(v)
        } else {
            None
        }
    }
}

/// Goes through the fields of a message. `f` passes over those it does not know.
pub fn fields(data: &[u8], mut at: Span, mut f: impl FnMut(u32, Value) -> Option<()>) -> Option<()> {
    while !at.is_empty() {
        let tag = at.number(data)?;
        let v = match tag & 7 {
            0 => Value::Number(at.number(data)?),
            1 => Value::Number(u64::from_le_bytes(data.get(at.some(8)?)?.try_into().ok()?)),
            2 => {
                let n = at.number(data)?.try_into().ok()?;
                let r = at.some(n)?;
                Value::Bytes(Span(r.start, r.end))
            }
            5 => Value::Number(u32::from_le_bytes(data.get(at.some(4)?)?.try_into().ok()?) as u64),
            _ => return None,
        };
        f((tag >> 3) as u32, v)?;
    }
    Some(())
}

pub fn long(mut v: u64) -> usize {
    let mut n = 1;
    while v > 127 {
        v >>= 7;
        n += 1;
    }
    n
}

#[cfg(feature = "write")]
pub mod out {
    use alloc::vec::Vec;

    pub fn number(o: &mut Vec<u8>, mut v: u64) {
        while v > 127 {
            o.push(v as u8 | 128);
            v >>= 7;
        }
        o.push(v as u8);
    }
    /// What is zero is not written.
    pub fn field(o: &mut Vec<u8>, tag: u32, v: u64) {
        if v != 0 {
            number(o, (tag << 3) as u64);
            number(o, v);
        }
    }
    pub fn fixed(o: &mut Vec<u8>, tag: u32, v: u32) {
        number(o, (tag << 3 | 5) as u64);
        o.extend_from_slice(&v.to_le_bytes());
    }
    pub fn double(o: &mut Vec<u8>, tag: u32, v: f64) {
        if v.to_bits() != 0 {
            number(o, (tag << 3 | 1) as u64);
            o.extend_from_slice(&v.to_le_bytes());
        }
    }
    /// Text, a message or a column. Also there if it is empty
    pub fn bytes(o: &mut Vec<u8>, tag: u32, v: &[u8]) {
        number(o, (tag << 3 | 2) as u64);
        number(o, v.len() as u64);
        o.extend_from_slice(v);
    }
    pub fn column(o: &mut Vec<u8>, tag: u32, v: &[u8]) {
        if !v.is_empty() {
            bytes(o, tag, v);
        }
    }
}
