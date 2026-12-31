//! G-code packed as binary, as `LibBGCode` does it, and what is left of its text when it is unpacked again

use crate::deflate::deflate;
use crate::par;

/// What it says about a print next to its G-code
#[derive(Default)]
pub struct About {
    pub file: Vec<(String, String)>,
    pub printer: Vec<(String, String)>,
    pub print: Vec<(String, String)>,
    pub settings: Vec<(String, String)>,
}

mod kind {
    pub const FILE: u16 = 0;
    pub const GCODE: u16 = 1;
    pub const SETTINGS: u16 = 2;
    pub const PRINTER: u16 = 3;
    pub const PRINT: u16 = 4;
}
const PLAIN: u16 = 0;
const DEFLATE: u16 = 1;
const HEATSHRINK: u16 = 3;
/// No block has more G-code than that.
const MOST: usize = 65536;

const SUMS: [u32; 256] = {
    let mut out = [0; 256];
    let mut k = 0;
    while k < 256 {
        let mut v = k as u32;
        let mut n = 0;
        while n < 8 {
            v = if v & 1 != 0 { v >> 1 ^ 0xEDB8_8320 } else { v >> 1 };
            n += 1;
        }
        out[k] = v;
        k += 1;
    }
    out
};
/// CRC32
pub fn checksum(parts: &[&[u8]]) -> u32 {
    !parts.iter().flat_map(|p| p.iter()).fold(u32::MAX, |v, c| v >> 8 ^ SUMS[(v as u8 ^ c) as usize])
}
/// `length`: how long the data is before it is packed
fn block(kind: u16, how: u16, length: usize, encoding: u16, data: &[u8], out: &mut Vec<u8>) {
    let mut head = vec![];
    head.extend(kind.to_le_bytes());
    head.extend(how.to_le_bytes());
    head.extend((length as u32).to_le_bytes());
    if how != PLAIN {
        head.extend((data.len() as u32).to_le_bytes());
    }
    head.extend(encoding.to_le_bytes());
    out.extend_from_slice(&head);
    out.extend_from_slice(data);
    out.extend(checksum(&[&head, data]).to_le_bytes());
}
fn lines(l: &[(String, String)]) -> Vec<u8> {
    l.iter().map(|(k, v)| format!("{k}={v}\n")).collect::<String>().into_bytes()
}
fn about(kind: u16, how: u16, l: &[(String, String)], out: &mut Vec<u8>) {
    let s = lines(l);
    if how == PLAIN {
        block(kind, how, s.len(), 0, &s, out);
    } else {
        block(kind, how, s.len(), 0, &deflate(&s), out);
    }
}

/// `heatshrink` with a window of 12 bits, and 4 bits for how much is the same
fn heatshrink(s: &[u8]) -> Vec<u8> {
    const WINDOW: usize = 1 << 12;
    const AHEAD: usize = 1 << 4;
    struct To {
        out: Vec<u8>,
        now: u32,
        count: u32,
    }
    impl To {
        fn put(&mut self, v: usize, n: u32) {
            self.now = self.now << n | v as u32;
            self.count += n;
            while self.count >= 8 {
                self.count -= 8;
                self.out.push((self.now >> self.count) as u8);
            }
            self.now &= 0xff;
        }
    }
    let mut to = To { out: Vec::with_capacity(s.len()), now: 0, count: 0 };
    // What was there before, and then what comes in
    let mut buffer = [0u8; 2 * WINDOW];
    let mut index = [-1i16; 2 * WINDOW];
    let (mut size, mut rest) = (0, s);
    loop {
        let n = rest.len().min(WINDOW - size);
        buffer[WINDOW + size..WINDOW + size + n].copy_from_slice(&rest[..n]);
        rest = &rest[n..];
        size += n;
        let last = size < WINDOW || n == 0;
        // Where the same byte was before
        let mut seen = [-1i16; 256];
        for (k, c) in buffer[..WINDOW + size].iter().enumerate() {
            index[k] = std::mem::replace(&mut seen[*c as usize], k as i16);
        }
        let mut at = 0;
        while at + if last { 1 } else { AHEAD } <= size {
            let end = WINDOW + at;
            let most = AHEAD.min(size - at);
            let here = &buffer[end..end + most];
            let (mut best, mut found) = (0, 0);
            let mut k = index[end];
            while k as i32 >= at as i32 {
                let from = k as usize;
                if best >= most || buffer[from + best] == here[best] {
                    let n = 1 + here[1..].iter().zip(&buffer[from + 1..]).take_while(|(a, b)| a == b).count();
                    if n > best {
                        (best, found) = (n, from);
                        if n == most {
                            break;
                        }
                    }
                }
                k = index[from];
            }
            if best > (1 + 12 + 4) / 8 {
                to.put(0, 1);
                to.put(end - found - 1, 12);
                to.put(best - 1, 4);
                at += best;
            } else {
                to.put(1, 1);
                to.put(here[0] as usize, 8);
                at += 1;
            }
        }
        if last {
            break;
        }
        buffer.copy_within(at..WINDOW + size, 0);
        size -= at;
    }
    if to.count > 0 {
        to.put(0, 8 - to.count);
    }
    to.out
}

mod say {
    pub const PACK: u8 = 251;
    pub const PLAIN: u8 = 250;
    pub const RESET: u8 = 249;
    pub const NO_SPACES: u8 = 247;
    pub const SPACES: u8 = 246;
}
/// Four bits for each of these. With no spaces the one for them stands for `E`.
const SHORT: &[u8; 15] = b"0123456789.E\nGX";
fn blank(c: &u8) -> bool {
    *c == b' ' || *c == b'\t'
}
fn trim(s: &[u8]) -> &[u8] {
    let from = s.iter().position(|c| !blank(c)).unwrap_or(s.len());
    let to = s.iter().rposition(|c| !blank(c)).map_or(from, |k| k + 1);
    &s[from..to]
}
/// `compact_gcode_line_if_it_contains_g_command`: moves need no spaces
fn compact(line: &[u8]) -> Vec<u8> {
    let first = line.iter().position(|c| *c == b'G');
    let digits = line.iter().skip(1).take_while(|c| c.is_ascii_digit());
    let number = digits.clone().try_fold(0i32, |n, c| n.checked_mul(10)?.checked_add((c - b'0') as i32));
    if first != Some(0) || digits.count() == 0 || number.is_none_or(|n| n > 3) {
        return line.to_vec();
    }
    let up = |c: &u8| match c {
        b'e' | b'x' | b'g' => c.to_ascii_uppercase(),
        _ => *c,
    };
    let mut out: Vec<u8> = line.iter().filter(|c| **c != b' ').map(up).collect();
    if out.contains(&b'*') {
        out.retain(|c| *c != b'*');
        let sum = out.iter().fold(0, |s, c| s ^ c);
        out.extend(format!("*{sum}").bytes());
    }
    out.push(b'\n');
    out
}
/// `MeatPack` with remarks. Nothing if there is a byte that it cannot have
fn meatpack(text: &[u8]) -> Option<Vec<u8>> {
    let mut codes = [15u8; 256];
    SHORT.iter().enumerate().for_each(|(k, c)| codes[*c as usize] = k as u8);
    let mut out = Vec::with_capacity(text.len() / 2 + 64);
    let command = |c: u8, out: &mut Vec<u8>| out.extend([0xff, 0xff, c]);
    command(say::PACK, &mut out);
    command(say::NO_SPACES, &mut out);
    let mut packs = true;
    for line in text.split_inclusive(|c| *c == b'\n') {
        let own = &line[line.iter().position(|c| !blank(c)).unwrap_or(line.len())..];
        match own.first() {
            Some(b';') => {
                if line.contains(&0xff) {
                    return None;
                }
                if packs {
                    command(say::PLAIN, &mut out);
                    packs = false;
                }
                out.extend_from_slice(line);
                continue;
            }
            None | Some(b'\n' | b'\r') => continue,
            _ if line.len() < 2 => continue,
            _ => {}
        }
        let code = trim(line.split(|c| *c == b';').next().unwrap_or(line));
        if code.is_empty() {
            continue;
        }
        let mut code = compact(code);
        if code.last() != Some(&b'\n') {
            code.push(b'\n');
        }
        if code.contains(&0xff) {
            return None;
        }
        if !packs {
            command(say::PACK, &mut out);
            packs = true;
        }
        for two in code.chunks(2) {
            let (a, b) = (two[0], *two.get(1).unwrap_or(&b'\n'));
            let (x, y) = (codes[a as usize], codes[b as usize]);
            out.push(y << 4 | x);
            if x == 15 {
                out.push(a);
            }
            if y == 15 {
                out.push(b);
            }
        }
    }
    Some(out)
}
/// `unbinarize`
fn unpack(s: &[u8]) -> Vec<u8> {
    let (mut packs, mut no_spaces, mut spaced) = (false, false, false);
    let mut signals = 0;
    // How many whole characters come next, and what comes after the first of them
    let (mut whole, mut held) = (0, 0u8);
    let mut out: Vec<u8> = Vec::with_capacity(2 * s.len());
    let mut put = |c: u8| {
        let starts = out.last().is_none_or(|l| *l == b'\n');
        if c == b'G' && starts {
            spaced = true;
        } else {
            if c == b'\n' || c == b' ' {
                spaced = false;
            }
            if spaced && b"XYZEFIJRSGPWHCA".contains(&c) {
                out.push(b' ');
            }
        }
        if c != b'\n' || out.last().is_none_or(|l| *l != b'\n') {
            out.push(c);
        }
    };
    let mut take = |c: u8, packs: bool, no_spaces: bool| {
        if !packs {
            return put(c);
        }
        if whole > 0 {
            put(c);
            if held > 0 {
                put(held);
                held = 0;
            }
            whole -= 1;
            return;
        }
        let one = |k: u8| match SHORT.get(k as usize) {
            Some(b'E') if !no_spaces => b' ',
            Some(c) => *c,
            None => 0,
        };
        let (a, b) = (c & 15, c >> 4);
        if a == 15 {
            whole = 1;
            if b == 15 {
                whole = 2;
            } else {
                held = one(b);
            }
        } else {
            put(one(a));
            if one(a) != b'\n' {
                if b == 15 {
                    whole = 1;
                } else {
                    put(one(b));
                }
            }
        }
    };
    for &c in s {
        if c == 0xff {
            signals += 1;
        } else if signals >= 2 {
            signals = 0;
            match c {
                say::PACK => packs = true,
                say::PLAIN | say::RESET => packs = false,
                say::NO_SPACES => no_spaces = true,
                say::SPACES => no_spaces = false,
                _ => {}
            }
        } else {
            if signals == 1 {
                take(0xff, packs, no_spaces);
                signals = 0;
            }
            take(c, packs, no_spaces);
        }
    }
    out
}

/// The file, and what a print queue feeds to a printer: that file as text
pub fn write(about_it: &About, text: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    // Whole lines, as many as there is room for
    let mut parts = vec![];
    let mut from = 0;
    let mut at = 0;
    for l in text.split_inclusive(|c| *c == b'\n') {
        if l.last() != Some(&b'\n') || l.len() > MOST {
            return None;
        }
        if at + l.len() - from > MOST {
            parts.push(&text[from..at]);
            from = at;
        }
        at += l.len();
    }
    if from < at {
        parts.push(&text[from..at]);
    }
    let made = par::map(parts.len(), |k| {
        let packed = meatpack(parts[k])?;
        let mut out = vec![];
        block(kind::GCODE, HEATSHRINK, packed.len(), 2, &heatshrink(&packed), &mut out);
        let plain = unpack(&packed);
        // `remove_empty_lines`
        let mut lines = Vec::with_capacity(plain.len());
        for l in plain.split_inclusive(|c| *c == b'\n') {
            let l = l.strip_suffix(b"\n").unwrap_or(l);
            let own = trim(l);
            if !own.strip_prefix(b";").map_or(own, trim).is_empty() {
                lines.extend_from_slice(l);
                lines.push(b'\n');
            }
        }
        Some((out, lines))
    });
    let a = about_it;
    let mut file = b"GCDE".to_vec();
    file.extend(1u32.to_le_bytes());
    file.extend(1u16.to_le_bytes());
    about(kind::FILE, PLAIN, &a.file, &mut file);
    about(kind::PRINTER, PLAIN, &a.printer, &mut file);
    about(kind::PRINT, DEFLATE, &a.print, &mut file);
    about(kind::SETTINGS, DEFLATE, &a.settings, &mut file);
    let of = |key: &str| a.file.iter().find(|l| l.0 == key).map(|l| &l.1[..]);
    let mut by = of("Producer").unwrap_or("Unknown").to_string();
    if let Some(on) = of("Produced on") {
        by += &format!(" on {on}");
    }
    let mut plain = format!("; generated by {by}\n\n\n").into_bytes();
    // They are read line by line, up to the first `=`.
    let tell = |l: &[(String, String)], to: &mut Vec<u8>| {
        let all = String::from_utf8_lossy(&lines(l)).into_owned();
        for (key, v) in all.split_terminator('\n').filter_map(|l| l.split_once('=')) {
            to.extend(format!("; {key} = {v}\n").bytes());
        }
    };
    tell(&a.printer, &mut plain);
    plain.push(b'\n');
    for one in made {
        let (packed, lines) = one?;
        file.extend(packed);
        plain.extend(lines);
    }
    plain.push(b'\n');
    tell(&a.print, &mut plain);
    plain.extend_from_slice(b"\n; prusaslicer_config = begin\n");
    tell(&a.settings, &mut plain);
    plain.extend_from_slice(b"; prusaslicer_config = end\n\n");
    Some((file, plain))
}
