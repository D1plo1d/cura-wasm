//! `PressureEqualizer`: where the flow of plastic changes a lot from one line to the next, the lines around are slowed down, in
//! pieces if they are long, so that it changes slowly.

use crate::text::{axis, find, real, whole, Whole, FILAMENT, PLACE};
use std::f64::consts::PI;
use std::ops::Range;

const ROLES: usize = 15;
const PERIMETER: u8 = 1;
const OUTER: u8 = 2;
const IRONING: u8 = 7;
const BRIDGE: u8 = 8;

const ROLE: &str = ";_EXTRUSION_ROLE:";
const END: &str = ";_EXTRUDE_END";
const SPEED: &str = ";_EXTRUDE_SET_SPEED";

/// Longer lines are split.
const LONGEST: f32 = 5.0;
/// How many lines back it looks
const BACK: usize = 128;
/// Ways without plastic up to this long do not count.
const GAP: f64 = 3.0;
/// Smaller changes of speed are left out.
const LEAST: f32 = 0.20 * 60.0;

/// Text that the original cannot read, so that it gives up on the whole print
#[derive(Debug, PartialEq)]
pub struct Unreadable;

struct Line {
    raw: Range<usize>,
    changed: bool,
    from: [f32; 5],
    to: [f32; 5],
    given: [bool; 5],
    role: u8,
    wall: Option<u16>,
    /// How much plastic flows, and what it is slowed down to at its beginning and end
    rate: f32,
    start: f32,
    end: f32,
    rise: f32,
    fall: f32,
    can: bool,
    /// How long it is, and whether plastic comes out
    length: f32,
    prints: bool,
}
fn between(a: &[f32; 5], b: &[f32; 5], n: usize) -> f32 {
    let d = |k: usize| b[k] - a[k];
    let flat = d(0) * d(0) + d(1) * d(1);
    (if n == 3 { flat + d(2) * d(2) } else { flat }).sqrt()
}

/// What comes out, with where the last piece of it begins
#[derive(Default)]
struct Out {
    text: Vec<u8>,
    last: usize,
}
impl Out {
    fn push(&mut self, s: &[u8], end: bool) {
        if !s.is_empty() {
            self.last = self.text.len();
            self.text.extend_from_slice(s);
        }
        if end {
            self.text.push(b'\n');
        }
    }
}

pub struct Pressure {
    /// How fast the flow may rise and fall, for each kind of line
    rise: [f32; ROLES],
    fall: [f32; ROLES],
    /// The area of the cut through each filament
    areas: Vec<f32>,
    relative: bool,
    at: [f32; 5],
    nozzle: usize,
    role: u8,
    wall: Option<u16>,
    open: bool,
    text: Vec<u8>,
    lines: Vec<Line>,
}

fn blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}
fn ends(c: u8) -> bool {
    matches!(c, 0 | b'\r' | b'\n' | b';')
}
/// The text from some place on. Where it ends there is a zero, as in C.
#[derive(Clone, Copy)]
struct Read<'a> {
    s: &'a [u8],
    at: usize,
}
impl Read<'_> {
    fn now(&self) -> u8 {
        self.s.get(self.at).copied().unwrap_or(0)
    }
    fn next(&mut self) -> u8 {
        self.at += 1;
        self.s.get(self.at - 1).copied().unwrap_or(0).to_ascii_uppercase()
    }
    fn skip(&mut self) {
        while blank(self.now()) {
            self.at += 1;
        }
    }
    /// A number after which the word ends. `end`: where the line does
    fn real(&mut self, end: usize) -> Result<f32, Unreadable> {
        let (v, n) = real(&self.s[self.at.min(end)..end]).ok_or(Unreadable)?;
        let after = Read { at: self.at + n, ..*self };
        if !blank(after.now()) && !ends(after.now()) {
            return Err(Unreadable);
        }
        *self = after;
        Ok(v)
    }
    /// `strtol`, after which the word has to end. Where there is no number it is 0.
    fn whole(&mut self) -> Option<i32> {
        let space = self.s[self.at.min(self.s.len())..].iter().take_while(|c| matches!(c, b' ' | 9..=13)).count();
        let mut at = self.at + space;
        let minus = self.s.get(at) == Some(&b'-');
        at += matches!(self.s.get(at), Some(b'-' | b'+')) as usize;
        let digits = self.s[at.min(self.s.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        let mut v = 0i64;
        if digits > 0 {
            for d in &self.s[at..at + digits] {
                let d = (d - b'0') as i64;
                v = v.saturating_mul(10);
                v = if minus { v.saturating_sub(d) } else { v.saturating_add(d) };
            }
            at += digits;
        } else {
            at = self.at;
        }
        let after = Read { at, ..*self };
        if !blank(after.now()) && !ends(after.now()) {
            return None;
        }
        self.at = at;
        Some(v as i32)
    }
}

impl Pressure {
    /// `rise` and `fall`: how much the flow may change, in mm³/s². `filaments`: how thick each is
    pub fn new(rise: f64, fall: f64, filaments: &[f64], relative: bool) -> Pressure {
        let slopes = |v: f64| {
            let mut all = [v as f32 * 60.0 * 60.0; ROLES];
            all[IRONING as usize] = 0.0;
            all
        };
        Pressure {
            rise: slopes(rise),
            fall: slopes(fall),
            areas: filaments.iter().map(|r| (0.25 * PI * r * r) as f32).collect(),
            relative,
            at: [0.0; 5],
            nozzle: 0,
            role: 0,
            wall: None,
            open: false,
            text: vec![],
            lines: vec![],
        }
    }
    /// Takes a layer, if there is another one, and gives what was there before it, if it is wanted.
    pub fn layer(&mut self, text: Option<&[u8]>, give: bool) -> Result<Vec<u8>, Unreadable> {
        let (count, length) = (self.lines.len(), self.text.len());
        if let Some(text) = text {
            self.read(text)?;
            self.equalize();
        }
        if !give {
            return Ok(vec![]);
        }
        let mut out = Out::default();
        for k in 0..count {
            self.write(k, &mut out)?;
        }
        self.lines.drain(..count);
        self.text.drain(..length);
        self.lines.iter_mut().for_each(|l| l.raw = l.raw.start - length..l.raw.end - length);
        Ok(out.text)
    }

    fn read(&mut self, text: &[u8]) -> Result<(), Unreadable> {
        let text = &text[..text.iter().position(|c| *c == 0).unwrap_or(text.len())];
        let base = self.text.len();
        self.text.extend_from_slice(text);
        let mut next = 0;
        while next < text.len() {
            let start = next;
            let end = text[start..].iter().position(|c| *c == b'\n').map_or(text.len(), |n| start + n);
            next = end + 1;
            if let Some(role) = text[start..end].strip_prefix(ROLE.as_bytes()) {
                self.role = match whole(role, 0, ROLES as i64 - 1) {
                    Whole::Is(n) => n as u8,
                    _ => 0,
                };
                self.wall = None;
                continue;
            }
            let mut line = Line {
                raw: base + start..base + end,
                changed: false,
                from: self.at,
                to: self.at,
                given: [false; 5],
                role: self.role,
                wall: self.wall,
                rate: 0.0,
                start: 0.0,
                end: 0.0,
                rise: 0.0,
                fall: 0.0,
                can: false,
                length: 0.0,
                prints: false,
            };
            self.line(text, start, end, &mut line)?;
            line.to = self.at;
            line.length = between(&line.from, &line.to, 3);
            let moves = |k: usize| (line.to[k] - line.from[k]).abs() > 0.0;
            line.prints = (moves(0) || moves(1)) && line.to[3] > line.from[3];
            self.lines.push(line);
        }
        Ok(())
    }
    fn line(&mut self, text: &[u8], start: usize, end: usize, line: &mut Line) -> Result<(), Unreadable> {
        let s = &text[start..end];
        let remark = &s[s.iter().position(|c| *c == b';').unwrap_or(s.len())..];
        if find(remark, SPEED).is_some() {
            self.open = true;
        } else if find(remark, END).is_some() {
            self.open = false;
        }
        let mut r = Read { s: text, at: start };
        match r.next() {
            b'G' => {
                let Some(code) = r.whole() else { return Ok(()) };
                r.skip();
                match code {
                    0 | 1 => self.go(r, end, remark, line)?,
                    92 => {
                        while !ends(r.now()) {
                            let k = match r.next() {
                                c @ b'X'..=b'Z' => (c - b'X') as usize,
                                b'E' => 3,
                                _ => 5,
                            };
                            if k < 5 {
                                let none = blank(r.now()) || ends(r.now());
                                self.at[k] = if none { 0.0 } else { r.real(end)? };
                            }
                            r.skip();
                        }
                    }
                    _ => {}
                }
            }
            b'T' => {
                if let Some(n) = r.whole() {
                    self.nozzle = n as usize;
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn go(&mut self, mut r: Read, end: usize, remark: &[u8], line: &mut Line) -> Result<(), Unreadable> {
        line.can = self.open;
        let mut new = self.at;
        while !ends(r.now()) {
            let k = match r.next() {
                c @ b'X'..=b'Z' => (c - b'X') as usize,
                b'E' => 3,
                b'F' => 4,
                _ => continue,
            };
            line.given[k] = true;
            new[k] = r.real(end)?;
            if k == 3 && self.relative {
                new[k] += self.at[k];
            }
            r.skip();
        }
        const INSIDE: &str = ";_INTERNAL_PERIMETER";
        match self.role {
            OUTER => self.wall = Some(0),
            PERIMETER => {
                if let Some(at) = remark.windows(INSIDE.len()).rposition(|w| w == INSIDE.as_bytes()) {
                    if let Whole::Is(n) = whole(&remark[at + INSIDE.len()..], 0, 65535) {
                        self.wall = Some(n as u16);
                    }
                }
            }
            _ => self.wall = None,
        }
        line.wall = self.wall;
        let d: [f32; 4] = std::array::from_fn(|k| new[k] - self.at[k]);
        let changed = |k: usize| new[k] != self.at[k];
        if changed(3) && d[3] >= 0.0 && (0..3).any(changed) {
            let length2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            let area = self.areas.get(self.nozzle).or(self.areas.first()).copied().unwrap_or(0.0);
            line.rate = area * new[4] * ((d[3] * d[3]) / length2).sqrt();
            line.start = line.rate;
            line.end = line.rate;
        }
        self.at = new;
        Ok(())
    }

    /// Goes along all that is printed without long gaps, and slows down what has to be.
    fn equalize(&mut self) {
        let n = self.lines.len();
        let mut end = 0;
        while end < n {
            let begin = (end..n).find(|k| self.lines[*k].prints).unwrap_or(n);
            end = begin;
            while end < n {
                end = (end + 1..n).find(|k| !self.lines[*k].prints).unwrap_or(n) - 1;
                match self.beyond(end) {
                    Some(k) => end = k,
                    None => break,
                }
            }
            for k in begin..end {
                self.adjust(begin.max(k.saturating_sub(BACK)), k);
            }
            end += 1;
        }
    }
    /// The next line that prints, if there is only a small gap before it
    fn beyond(&self, last: usize) -> Option<usize> {
        let mut way = 0f64;
        for (k, l) in self.lines.iter().enumerate().skip(last + 1) {
            if l.prints {
                return Some(k);
            }
            way += between(&l.from, &l.to, 2) as f64;
            if way > GAP {
                return None;
            }
        }
        None
    }
    fn adjust(&mut self, first: usize, last: usize) {
        if last < first + 2 || !self.lines[last].prints {
            return;
        }
        let lines = &mut self.lines;
        const NONE: f32 = f32::MAX;
        let mut rates = [NONE; ROLES];
        // Those of `rates` that are not `NONE`
        let mut known = 0u32;
        let set = |rates: &mut [f32; ROLES], known: &mut u32, k: usize, v: f32| {
            rates[k] = v;
            *known = if v == NONE { *known & !(1 << k) } else { *known | 1 << k };
        };
        let reach = |l: &Line, rate: f32, slope: f32| (rate * rate + 2.0 * l.rate * l.length * slope / l.to[4]).sqrt();
        set(&mut rates, &mut known, lines[last].role as usize, lines[last].start);
        let mut at = last;
        while at != first {
            let Some(before) = (first..at).rev().find(|k| lines[*k].prints) else { break };
            // Not in front of ironing
            if lines[at].role == IRONING {
                at = before;
                continue;
            }
            let after = lines[at].start;
            at = before;
            let l = &mut lines[at];
            let own = l.role as usize;
            let fixed = !l.can || l.role == BRIDGE || l.role == IRONING;
            let mut left = known & !1;
            while left != 0 {
                let k = left.trailing_zeros() as usize;
                left &= left - 1;
                let slope = self.fall[k];
                if slope == 0.0 {
                    continue;
                }
                let mut rate = rates[k];
                if k == own && after < rate {
                    rate = after;
                }
                if fixed {
                    rate = l.end;
                } else if l.end > rate {
                    l.end = rate;
                    l.fall = slope;
                    l.changed = true;
                } else if k == own {
                    rate = l.end;
                }
                if l.can {
                    let start = reach(l, rate, slope);
                    if start < l.start {
                        l.start = start;
                        l.fall = slope;
                        l.changed = true;
                    }
                }
                if l.role != IRONING {
                    set(&mut rates, &mut known, k, l.start);
                }
            }
        }
        rates = [NONE; ROLES];
        known = 0;
        set(&mut rates, &mut known, lines[at].role as usize, lines[at].end);
        while at != last {
            let Some(next) = (at + 1..=last).find(|k| lines[*k].prints) else { break };
            if lines[at].role == IRONING {
                at = next;
                continue;
            }
            let before = lines[at].end;
            at = next;
            let l = &mut lines[at];
            let own = l.role as usize;
            let fixed = !l.can || l.role == BRIDGE || l.role == IRONING;
            let mut left = known & !1;
            while left != 0 {
                let k = left.trailing_zeros() as usize;
                left &= left - 1;
                let slope = self.rise[k];
                if slope == 0.0 {
                    continue;
                }
                let mut rate = rates[k];
                if fixed {
                    rate = l.start;
                } else if k == own && before < rate {
                    rate = before;
                }
                if l.start > rate {
                    l.start = rate;
                    l.rise = slope;
                    l.changed = true;
                } else if k == own {
                    rate = l.start;
                }
                if l.can {
                    let end = reach(l, rate, slope);
                    if end < l.end {
                        l.end = end;
                        l.rise = slope;
                        l.changed = true;
                    }
                }
                if l.role != IRONING {
                    set(&mut rates, &mut known, k, l.end);
                }
            }
        }
    }

    fn write(&self, k: usize, out: &mut Out) -> Result<(), Unreadable> {
        let l = &self.lines[k];
        let raw = &self.text[l.raw.clone()];
        if !l.changed {
            out.push(raw, true);
            return Ok(());
        }
        let mut remark = raw.iter().position(|c| *c == b';').map_or(&[][..], |n| &raw[n..]);
        let mut piece = |from: &[f32; 5], to: &[f32; 5], given: &[bool; 5], speed: f32, out: &mut Out| {
            let done = self.piece(k, l, from, to, given, speed, remark, out);
            remark = &[];
            done
        };
        let (from, to) = (l.from, l.to);
        let (start, end) = (l.start * to[4] / l.rate, l.end * to[4] / l.rate);
        let middle = 0.5 * (start + end);
        if (middle - to[4]).abs() <= LEAST {
            return piece(&from, &to, &l.given, to[4], out);
        }
        let mut count = (l.length / LONGEST).ceil() as usize;
        if count == 1 {
            let v = 0.5 * (l.start + l.end) / l.rate;
            return piece(&from, &to, &l.given, to[4] * if 0.05 < v { v } else { 0.05 }, out);
        }
        let faster = l.start < l.end;
        let slope = if faster { l.rise } else { l.fall };
        let time = l.length / middle;
        let changing = 0.5 * (l.start + l.end) / slope;
        // How much of it changes its speed, and how much does not
        let (mut change, mut steady) = (l.length, 0f32);
        if changing < time {
            change = changing * middle;
            steady = l.length - change;
            if steady < 0.5 * LONGEST {
                change = l.length;
                steady = 0.0;
            } else {
                count = (change / LONGEST).ceil() as usize;
            }
        }
        let upto = |a: &[f32; 5], b: &[f32; 5], t: f32| -> [f32; 5] {
            std::array::from_fn(|k| if k < 4 { a[k] + (b[k] - a[k]) * t } else { b[4] })
        };
        // A coordinate is written if it was, or if it changes.
        let given = |a: &[f32; 5], b: &[f32; 5]| -> [bool; 5] {
            std::array::from_fn(|k| if k < 4 { l.given[k] || b[k] != a[k] } else { l.given[k] })
        };
        let (mut a, mut b) = (from, to);
        (a[4], b[4]) = (start, end);
        let last = b;
        // Where the piece before ended
        let mut now = a;
        if steady > 0.0 {
            if faster {
                b = upto(&a, &b, change / l.length);
            } else {
                let p = upto(&a, &b, steady / l.length);
                piece(&a, &p, &given(&a, &p), a[4], out)?;
                let speed = a[4];
                a = p;
                a[4] = speed;
                now = a;
            }
        }
        for i in 1..count {
            let p = upto(&a, &b, i as f32 / count as f32);
            let speed = a[4] + (b[4] - a[4]) * (i as f32 - 0.5) / count as f32;
            piece(&now, &p, &given(&now, &p), speed, out)?;
            now = p;
        }
        // The steady end is one with the last piece.
        let p = if steady > 0.0 && faster { last } else { b };
        piece(&now, &p, &given(&now, &p), b[4], out)
    }
    #[allow(clippy::too_many_arguments)]
    fn piece(
        &self,
        k: usize,
        l: &Line,
        from: &[f32; 5],
        to: &[f32; 5],
        given: &[bool; 5],
        speed: f32,
        remark: &[u8],
        out: &mut Out,
    ) -> Result<(), Unreadable> {
        let speed = if 60.0 < speed { speed } else { 60.0 };
        if k > 0 && !out.text.is_empty() && only_speed(&out.text[out.last..])? {
            // Nothing followed on it.
            out.text.truncate(out.last);
        } else {
            out.push(END.as_bytes(), true);
        }
        let mut s = String::from("G1");
        axis(&mut s, 'F', speed as f64, PLACE);
        s += SPEED;
        if l.role == OUTER {
            s += ";_EXTERNAL_PERIMETER";
        } else if let Some(n) = l.wall.filter(|_| l.role == PERIMETER) {
            s += &format!(";_INTERNAL_PERIMETER{n}");
        }
        s.push('\n');
        out.push(s.as_bytes(), false);
        s.clear();
        s += "G1";
        for k in (0..3).filter(|k| given[*k]) {
            axis(&mut s, ['X', 'Y', 'Z'][k], to[k] as f64, PLACE);
        }
        axis(&mut s, 'E', if self.relative { to[3] - from[3] } else { to[3] } as f64, FILAMENT);
        let mut s = s.into_bytes();
        s.extend_from_slice(remark);
        s.push(b'\n');
        out.push(&s, false);
        Ok(())
    }
}
/// Whether the last piece of what came out only sets a speed. Of a line with three letters, the original wants to read a number.
fn only_speed(s: &[u8]) -> Result<bool, Unreadable> {
    let mut r = Read { s, at: 3 };
    if !ends(r.now()) && r.next() != b'F' {
        return Ok(false);
    }
    r.real(s.len())?;
    r.skip();
    r.at += SPEED.len();
    Ok(r.at <= s.len() && ends(r.now()))
}
