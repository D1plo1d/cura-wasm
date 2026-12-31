//! Numbers and words in G-code, as PrusaSlicer reads and writes them

/// `GCodeFormatter::emit_axis`: a letter and a number with at most so many digits after the point, after a space
pub fn axis(out: &mut String, letter: char, v: f64, digits: u32) {
    out.push(' ');
    out.push(letter);
    let whole = (v * 10i64.pow(digits) as f64).round();
    let whole = if whole.is_nan() || whole.abs() >= 9.3e18 { i64::MIN } else { whole as i64 };
    let all = whole.unsigned_abs();
    let part = 10u64.pow(digits);
    let (mut a, mut b) = (all / part, all % part);
    // Numbers between -1 and 1 begin with the point, and nothing at all is a zero.
    let start = out.len();
    if whole < 0 {
        out.push('-');
    }
    if a > 0 {
        let from = out.len();
        while a > 0 {
            out.insert(from, (b'0' + (a % 10) as u8) as char);
            a /= 10;
        }
    }
    if b > 0 {
        let mut left = digits as usize;
        while b.is_multiple_of(10) {
            b /= 10;
            left -= 1;
        }
        out.push('.');
        let s = b.to_string();
        (s.len()..left).for_each(|_| out.push('0'));
        out.push_str(&s);
    }
    if out.len() == start || out.ends_with('-') {
        out.push('0');
    }
}
/// How many digits after the point are written for places and speeds, and for how much filament goes in
pub const PLACE: u32 = 3;
pub const FILAMENT: u32 = 5;
/// `GCodeFormatter::quantize`
pub fn rounded(v: f64) -> f64 {
    (v * 1000.0).round() * (1.0 / 1000.0)
}

/// What `<<` makes of a number: `%g`, six digits at most
pub fn general(v: f64) -> String {
    general_to(v, 6)
}
/// `%.*g`
pub fn general_to(v: f64, most: i32) -> String {
    if v == 0.0 || !v.is_finite() {
        return format!("{v}").replace("NaN", "nan");
    }
    let s = format!("{v:.*e}", most as usize - 1);
    let (digits, power) = s.split_once('e').unwrap_or((&s, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    let trim = |s: &str| {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    if (-4..most).contains(&power) {
        trim(&format!("{v:.*}", (most - 1 - power) as usize))
    } else {
        format!("{}e{}{:02}", trim(digits), if power < 0 { '-' } else { '+' }, power.abs())
    }
}

/// How long the number is that some text begins with, for `fast_float::from_chars`. 0 for none
fn number(s: &[u8]) -> usize {
    let digits = |from: usize| s[from.min(s.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    let mut at = (s.first() == Some(&b'-')) as usize;
    let before = digits(at);
    at += before;
    let mut after = 0;
    if s.get(at) == Some(&b'.') {
        after = digits(at + 1);
        at += 1 + after;
    }
    if before + after == 0 {
        return 0;
    }
    if matches!(s.get(at), Some(b'e' | b'E')) {
        let sign = matches!(s.get(at + 1), Some(b'+' | b'-')) as usize;
        let power = digits(at + 1 + sign);
        if power > 0 {
            at += 1 + sign + power;
        }
    }
    at
}
/// The number that some text begins with, and how long it is
pub fn real<T: std::str::FromStr>(s: &[u8]) -> Option<(T, usize)> {
    let n = number(s);
    let v = std::str::from_utf8(&s[..n]).ok()?.parse().ok()?;
    (n > 0).then_some((v, n))
}
pub enum Whole {
    /// Nothing that is a number
    None,
    /// One that does not fit
    Large,
    Is(i64),
}
/// `std::from_chars` for whole numbers up to `most`
pub fn whole(s: &[u8], least: i64, most: i64) -> Whole {
    let minus = least < 0 && s.first() == Some(&b'-');
    let digits = s[minus as usize..].iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return Whole::None;
    }
    let s = &s[..minus as usize + digits];
    match std::str::from_utf8(s).ok().and_then(|s| s.parse::<i64>().ok()) {
        Some(v) if (least..=most).contains(&v) => Whole::Is(v),
        _ => Whole::Large,
    }
}
pub fn find(s: &[u8], what: &str) -> Option<usize> {
    s.windows(what.len()).position(|w| w == what.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers() {
        let at = |v: f64, d: u32| {
            let mut s = String::new();
            axis(&mut s, 'X', v, d);
            s
        };
        assert_eq!(at(0.0, 3), " X0");
        assert_eq!(at(-0.0001, 3), " X0");
        assert_eq!(at(0.5, 3), " X.5");
        assert_eq!(at(-0.025, 3), " X-.025");
        assert_eq!(at(120.0, 3), " X120");
        assert_eq!(at(-12.3456, 3), " X-12.346");
        assert_eq!(at(0.00001, 5), " X.00001");
        assert_eq!(general(127.5), "127.5");
        assert_eq!(general(255.0 * 98.0 / 100.0), "249.9");
        assert_eq!(general(1234567.0), "1.23457e+06");
        assert_eq!(real::<f32>(b"1.5 Y2").map(|r| r.0), Some(1.5));
        assert_eq!(real::<f32>(b"-.5e").map(|r| (r.0, r.1)), Some((-0.5, 3)));
        assert!(real::<f32>(b"X").is_none());
    }
}
