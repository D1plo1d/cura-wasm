//! Numbers as Cura writes them.

use alloc::format;
use alloc::vec::Vec;

/// `writeDoubleToStream`: as `printf` rounds it, without zeros at the end
pub fn number(out: &mut Vec<u8>, value: f64, decimals: u32) {
    let scale = 10u64.pow(decimals) as f64;
    let scaled = value.abs() * scale;
    if scaled < 1e15 {
        let whole = scaled as u64;
        let part = scaled - whole as f64;
        if !(0.499..=0.501).contains(&part) {
            if value.is_sign_negative() {
                out.push(b'-');
            }
            return decimal(out, whole + (part > 0.5) as u64, decimals);
        }
    }
    // Too close to call: this looks at all digits.
    let s = format!("{value:.*}", decimals as usize);
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
    out.extend_from_slice(s.as_bytes());
}

pub fn decimal(out: &mut Vec<u8>, n: u64, decimals: u32) {
    let scale = 10u64.pow(decimals);
    let mut buf = [0u8; 28];
    let mut i = buf.len();
    let (mut whole, mut frac) = (n / scale, n % scale);
    if frac != 0 {
        let mut d = decimals;
        while frac % 10 == 0 {
            frac /= 10;
            d -= 1;
        }
        for _ in 0..d {
            i -= 1;
            buf[i] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        i -= 1;
        buf[i] = b'.';
    }
    loop {
        i -= 1;
        buf[i] = b'0' + (whole % 10) as u8;
        whole /= 10;
        if whole == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

/// `writeInt2mm`
pub fn microns(out: &mut Vec<u8>, v: i64) {
    if v == 0 {
        // Two of the three digits are left, as in the original.
        return out.extend_from_slice(b"0.00");
    }
    if v < 0 {
        out.push(b'-');
    }
    let from = out.len();
    decimal(out, v.unsigned_abs(), 3);
    if (-999..=-100).contains(&v) {
        // The original takes the sign for a digit here, and leaves the zero out.
        out.remove(from);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn numbers() {
        let s = |v, d| {
            let mut o = vec![];
            number(&mut o, v, d);
            String::from_utf8(o).unwrap()
        };
        assert_eq!(s(1.5, 3), "1.5");
        assert_eq!(s(-0.05, 3), "-0.05");
        assert_eq!(s(200.0, 3), "200");
        assert_eq!(s(12.34567, 5), "12.34567");
        assert_eq!(s(0.0004, 3), "0");
    }
}
