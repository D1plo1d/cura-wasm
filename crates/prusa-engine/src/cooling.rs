//! `CoolingBuffer`: slows a layer down so that it can cool, and sets the fan. Works on its G-code, in which the generator has left
//! remarks for this.

use crate::geo::whole32;
use crate::math::{asin, atan2, cosf, sinf};
use crate::text::{axis, find, general, real, whole, Whole, FILAMENT, PLACE};
use boostvoronoi::utils::sort::sort;
use std::f64::consts::PI;

/// What the settings say for one nozzle
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Nozzle {
    pub least_speed: f32,
    /// Layers that take less time than this are slowed down
    pub slow_below: f32,
    pub fan_below: f32,
    /// How far in front of outer walls it is not slowed down, for `Logic::Steady`
    pub transition: f64,
    pub cools: i32,
    pub logic: Logic,
    pub least_fan: i32,
    pub most_fan: i32,
    pub bridge_fan: i32,
    pub full_from: i32,
    pub off_until: i32,
    pub always: i32,
}
#[derive(Clone, Copy, PartialEq)]
#[repr(i32)]
#[allow(dead_code)]
pub enum Logic {
    Uniform,
    Steady,
    Proportional,
}
#[derive(Clone, Copy, PartialEq)]
#[repr(i32)]
#[allow(dead_code)]
pub enum Fan {
    Usual,
    Teacup,
    MakerWare,
    Mach3,
}
/// What stays from one layer to the next
#[derive(Clone, Copy)]
#[repr(C)]
pub struct State {
    pub at: [f32; 5],
    pub fan: i32,
    pub nozzle: u32,
}
pub struct How<'a> {
    /// For each number that a nozzle can have
    pub nozzles: &'a [Nozzle],
    /// Those that print
    pub used: &'a [u32],
    pub change: &'a str,
    /// The letter for filament
    pub filament: u8,
    pub relative: bool,
    pub remarks: bool,
    pub fan: Fan,
}

const TOOL: u32 = 1;
const END: u32 = 1 << 1;
const BRIDGE: u32 = 1 << 2;
const BRIDGE_END: u32 = 1 << 3;
const G0: u32 = 1 << 4;
const G1: u32 = 1 << 5;
const ARC: u32 = 1 << 6;
const ADJUSTABLE: u32 = 1 << 7;
const OUTER: u32 = 1 << 8;
const LEFT: u32 = 1 << 9;
const ARC_CENTER: u32 = 1 << 10;
const ARC_RADIUS: u32 = 1 << 11;
const HAS_F: u32 = 1 << 12;
const WIPE: u32 = 1 << 13;
const G4: u32 = 1 << 14;
const G92: u32 = 1 << 15;
/// Would be `ADJUSTABLE`, but there is nothing in it
const EMPTY: u32 = 1 << 16;
const SET_FAN: u32 = 1 << 17;
const RESET_FAN: u32 = 1 << 18;
const INNER: u32 = 1 << 19;
const FIRST_INNER: u32 = 1 << 20;
const CHANGE_TIME: u32 = 1 << 21;
const CHANGE_END: u32 = 1 << 22;

struct Move {
    from: [f32; 4],
    to: [f32; 4],
    length: f32,
    start: usize,
    end: usize,
    kind: u32,
    center: [f32; 2],
}
#[derive(Default)]
struct Line {
    kind: u32,
    start: usize,
    end: usize,
    /// How long it is, how much of it can be slowed down and how much not, and the times for these
    length: f32,
    fixed_length: f32,
    speed: f32,
    speed_before: f32,
    time: f32,
    fixed_time: f32,
    most_time: f32,
    fan: i32,
    slowed: bool,
    wall: u16,
    moves: Vec<Move>,
}
impl Line {
    fn can(&self) -> bool {
        self.kind & ADJUSTABLE != 0 && self.length > 0.0 && self.time < self.most_time
    }
    /// The same, but outer walls and the ones next to them only if `walls`
    fn can_with(&self, walls: bool) -> bool {
        self.kind & ADJUSTABLE != 0
            && !(self.length <= 0.0 || self.time >= self.most_time)
            && (walls || self.kind & (OUTER | FIRST_INNER) == 0)
    }
    fn all_time(&self) -> f32 {
        self.time + self.fixed_time
    }
    fn all_length(&self) -> f32 {
        self.length + self.fixed_length
    }
    fn longest(&self) -> f32 {
        self.most_time + self.fixed_time
    }
}
/// `std::max` and `std::min`
fn max(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}
fn min(a: f32, b: f32) -> f32 {
    if b < a {
        b
    } else {
        a
    }
}
const SMALL: f64 = 1e-4;

/// What one nozzle does in a layer
struct Part {
    how: Nozzle,
    lines: Vec<Line>,
    /// How many can be slowed down: these come first once they are sorted
    count: usize,
    most: f32,
    from: usize,
    to: usize,
}
impl Part {
    fn sum(&self, f: impl Fn(&Line) -> f32) -> f32 {
        self.lines.iter().fold(0.0, |sum, l| sum + f(l))
    }
    fn time(&self) -> f32 {
        self.sum(Line::all_time)
    }
    fn longest(&self, walls: bool) -> f32 {
        let mut sum = 0.0;
        for l in &self.lines {
            if !l.can_with(walls) {
                sum += l.all_time();
            } else if l.longest() == f32::MAX {
                return f32::MAX;
            } else {
                sum += l.longest();
            }
        }
        sum
    }
    fn fixed(&self, walls: bool) -> f32 {
        self.sum(|l| if l.can_with(walls) { l.fixed_time } else { l.all_time() })
    }
    /// Slows down to what `time` says, given a line, and gives the time that it takes then
    fn slow(&mut self, walls: bool, time: impl Fn(&Line) -> f32) -> f32 {
        for l in self.lines.iter_mut().filter(|l| l.can_with(walls)) {
            l.slowed = true;
            l.time = time(l);
            l.speed = l.length / l.time;
        }
        self.time()
    }
    fn slowest(&mut self, walls: bool) -> f32 {
        self.slow(walls, |l| l.most_time)
    }
    fn by(&mut self, factor: f32, walls: bool) -> f32 {
        self.slow(walls, |l| min(l.most_time, l.time * factor))
    }
    /// Those that can be slowed down first, the fastest first
    fn sort(&mut self) {
        let keys: Vec<(bool, f32)> = self.lines.iter().map(|l| (l.can(), l.speed)).collect();
        let mut order: Vec<u32> = (0..keys.len() as u32).collect();
        sort(&mut order, |a, b| {
            let (a, b) = (keys[*a as usize], keys[*b as usize]);
            if a.0 == b.0 {
                a.1 > b.1
            } else {
                a.0
            }
        });
        self.lines = order.iter().map(|k| std::mem::take(&mut self.lines[*k as usize])).collect();
        self.count = self.lines.iter().take_while(|l| l.can()).count();
    }
    fn faster(&self, speed: f32, walls: bool) -> impl Iterator<Item = &Line> {
        self.lines[..self.count].iter().filter(move |l| l.can_with(walls) && l.speed > speed)
    }
    fn stretch(&self, speed: f32, walls: bool) -> f32 {
        self.faster(speed, walls).fold(0.0, |sum, l| sum + l.time * (l.speed / speed - 1.0))
    }
    fn down_to(&mut self, speed: f32, walls: bool) {
        for l in self.lines[..self.count].iter_mut().filter(|l| l.can_with(walls) && l.speed > speed) {
            l.time *= max(1.0, l.speed / speed);
            l.speed = speed;
            l.slowed = true;
        }
    }
    /// The last so many millimetres of what is no outer wall stay as fast as they are
    fn keep(&mut self, length: f32) {
        let mut done = 0.0;
        for l in self.lines.iter_mut().rev() {
            if length <= 0.0 || done >= length {
                break;
            }
            if !l.can_with(false) {
                continue;
            }
            let left = length - done;
            if l.length <= left {
                done += l.length;
                l.fixed_length += l.length;
                l.length = 0.0;
                l.time = 0.0;
                l.fixed_time = l.fixed_length / l.speed;
                l.most_time = 0.0;
            } else {
                l.fixed_length += left;
                l.length -= left;
                l.time = l.length / l.speed;
                l.fixed_time = l.fixed_length / l.speed;
                if l.most_time != f32::MAX {
                    l.most_time = max(l.time, l.length / self.how.least_speed);
                }
                break;
            }
        }
    }
}

fn blank(s: u8) -> bool {
    s == b' ' || s == b'\t'
}
fn stripped(s: &[u8]) -> &[u8] {
    &s[s.iter().take_while(|c| blank(**c)).count()..]
}
/// The nozzle that a line changes to, if it does
fn nozzle(line: &[u8], change: &str) -> Option<u32> {
    match whole(stripped(line).strip_prefix(change.as_bytes())?, 0, u32::MAX as i64) {
        Whole::None => None,
        Whole::Large => Some(0),
        Whole::Is(n) => Some(n as u32),
    }
}

/// How far around its center an arc goes, and how far it is from it
fn turn(from: [f64; 2], to: [f64; 2], center: [f64; 2], left: bool) -> (f64, f64) {
    let (a, b) = ([from[0] - center[0], from[1] - center[1]], [to[0] - center[0], to[1] - center[1]]);
    let mut angle = atan2(a[0] * b[1] - a[1] * b[0], a[0] * b[0] + a[1] * b[1]);
    if !left {
        angle *= -1.0;
    }
    if angle < 0.0 {
        angle += 2.0 * PI;
    }
    (angle, (a[0] * a[0] + a[1] * a[1]).sqrt())
}
/// The same with single precision, except for the arctangent
fn turn32(from: [f32; 2], to: [f32; 2], center: [f32; 2], left: bool) -> (f32, f32) {
    let (a, b) = ([from[0] - center[0], from[1] - center[1]], [to[0] - center[0], to[1] - center[1]]);
    let mut angle = atan2((a[0] * b[1] - a[1] * b[0]) as f64, (a[0] * b[0] + a[1] * b[1]) as f64) as f32;
    if !left {
        angle *= -1.0;
    }
    if angle < 0.0 {
        angle += (2.0 * PI) as f32;
    }
    (angle, (a[0] * a[0] + a[1] * a[1]).sqrt())
}
fn arc_of_radius(from: [f64; 2], to: [f64; 2], r: f64) -> f64 {
    let (x, y) = (to[0] - from[0], to[1] - from[1]);
    let a = 0.5 * (x * x + y * y).sqrt() / r;
    let angle = if r > 0.0 {
        if a > 1.0 {
            PI
        } else {
            2.0 * asin(a)
        }
    } else if a < -1.0 {
        PI
    } else {
        2.0 * PI + 2.0 * asin(a)
    };
    angle * r.abs()
}

/// `parse_layer_gcode`: which lines can be slowed down, for each nozzle that is used
fn parse(text: &[u8], how: &How, state: &mut State) -> Vec<Part> {
    let part = |id: &u32| Part { how: how.nozzles[*id as usize], lines: vec![], count: 0, most: 0.0, from: 0, to: 0 };
    let mut parts: Vec<Part> = how.used.iter().map(part).collect();
    let mut places = vec![0; how.nozzles.len()];
    how.used.iter().enumerate().for_each(|(i, id)| places[*id as usize] = i);
    let mut current = state.nozzle;
    let mut now = &mut parts[places[current as usize]];
    // The line that sets the speed for those that follow
    let mut setter: Option<usize> = None;
    let mut next = 0;
    while next < text.len() {
        let start = next;
        let stop = text[start..].iter().position(|c| *c == b'\n').map_or(text.len(), |n| start + n);
        next = (stop + 1).min(text.len());
        let s = &text[start..stop];
        let mut line = Line { start, end: next, ..Line::default() };
        line.kind = match s {
            [b'G', b'0', b' ', ..] => G0,
            [b'G', b'1', b' ', ..] => G1,
            [b'G', b'2', b' ', ..] => ARC,
            [b'G', b'3', b' ', ..] => ARC | LEFT,
            [b'G', b'9', b'2', b' ', ..] => G92,
            _ => 0,
        };
        let has = |what: &str| find(s, what).is_some();
        if line.kind != 0 {
            let mut new = [0f32; 9];
            new[..5].copy_from_slice(&state.at);
            let mut c = 3;
            loop {
                c += s[c.min(s.len())..].iter().take_while(|c| blank(**c)).count();
                if c >= s.len() || s[c] == b';' {
                    break;
                }
                let axis = match s[c] {
                    l @ b'X'..=b'Z' => (l - b'X') as usize,
                    l if l == how.filament => 3,
                    b'F' => 4,
                    l @ b'I'..=b'K' => 5 + (l - b'I') as usize,
                    b'R' => 8,
                    _ => 9,
                };
                if axis < 9 {
                    c += 1;
                    if let Some((v, _)) = real(&s[c..]) {
                        new[axis] = v;
                    }
                    match axis {
                        4 => {
                            new[4] /= 60.0;
                            if line.kind & G92 == 0 {
                                line.kind |= HAS_F;
                            }
                        }
                        5 | 6 => line.kind |= ARC_CENTER,
                        8 => line.kind |= ARC_RADIUS,
                        _ => {}
                    }
                }
                c += s[c..].iter().take_while(|c| !blank(**c)).count();
            }
            // All remarks begin with a semicolon.
            let remark = &s[s.iter().position(|c| *c == b';').unwrap_or(s.len())..];
            let has = |what: &str| find(remark, what).is_some();
            let wipe = has(";_WIPE");
            const INSIDE: &str = ";_INTERNAL_PERIMETER";
            if has(";_EXTERNAL_PERIMETER") {
                line.kind |= OUTER;
            } else if let Some(at) = remark.windows(INSIDE.len()).rposition(|w| w == INSIDE.as_bytes()) {
                if let Whole::Is(n) = whole(&remark[at + INSIDE.len()..], 0, u16::MAX as i64) {
                    line.kind |= if n == 1 { FIRST_INNER } else { INNER };
                    line.wall = n as u16;
                }
            }
            if wipe {
                line.kind |= WIPE;
            }
            if !wipe && has(";_EXTRUDE_SET_SPEED") {
                line.kind |= ADJUSTABLE;
                setter = Some(now.lines.len());
            }
            if line.kind & G92 == 0 {
                if how.relative {
                    state.at[3] = 0.0;
                }
                let at = &state.at;
                let dif = [new[0] - at[0], new[1] - at[1], new[2] - at[2], new[3] - at[3]];
                let two = |a: f32, b: f32| [a as f64, b as f64];
                let flat = if line.kind & ARC == 0 {
                    dif[0] * dif[0] + dif[1] * dif[1]
                } else {
                    let (from, to) = (two(at[0], at[1]), two(new[0], new[1]));
                    let length = if line.kind & ARC_CENTER != 0 {
                        let (angle, r) = turn(from, to, two(at[0] + new[5], at[1] + new[6]), line.kind & LEFT != 0);
                        angle * r
                    } else if line.kind & ARC_RADIUS != 0 {
                        arc_of_radius(from, to, new[8] as f64)
                    } else {
                        0.0
                    };
                    (length * length) as f32
                };
                let can = setter.is_some();
                let far = flat + dif[2] * dif[2];
                let length = if far > 0.0 { far.sqrt() } else { dif[3].abs() };
                if length > 0.0 {
                    *(if can { &mut line.length } else { &mut line.fixed_length }) = length;
                }
                line.speed = new[4];
                line.speed_before = new[4];
                if line.all_length() > 0.0 {
                    *(if can { &mut line.time } else { &mut line.fixed_time }) = line.all_length() / line.speed;
                }
                let least = now.how.least_speed;
                if can {
                    line.most_time =
                        if least == 0.0 { f32::MAX } else { max(line.all_time(), line.all_length() / least) };
                }
                if line.kind & (G1 | ARC) != 0 {
                    if let Some(first) = setter.and_then(|k| now.lines.get_mut(k)) {
                        first.length += line.length;
                        first.time += line.time;
                        if first.most_time != f32::MAX {
                            if line.most_time == f32::MAX {
                                first.most_time = f32::MAX;
                            } else {
                                first.most_time += line.most_time;
                            }
                        }
                        let center = if line.kind & ARC_CENTER != 0 { [new[5], new[6]] } else { [0.0; 2] };
                        let (from, to) = ([at[0], at[1], at[2], at[3]], [new[0], new[1], new[2], new[3]]);
                        first.moves.push(Move {
                            from,
                            to,
                            length: line.all_length(),
                            start,
                            end: next,
                            kind: line.kind,
                            center,
                        });
                        line.kind = 0;
                    }
                }
            }
            state.at.copy_from_slice(&new[..5]);
            if how.relative {
                state.at[3] = 0.0;
            }
        } else if s.starts_with(b";_EXTRUDE_END") {
            line.kind = END;
            if let Some(first) = setter.take().and_then(|k| now.lines.get_mut(k)) {
                if first.all_time() <= 0.0 {
                    first.kind = first.kind & !ADJUSTABLE | EMPTY;
                }
            }
        } else if stripped(s).starts_with(how.change.as_bytes()) {
            // Numbers from the user's own G-code that no nozzle has are left alone.
            if let Some(n) = nozzle(s, how.change).filter(|n| (*n as usize) < places.len() && *n != current) {
                line.kind = TOOL;
                current = n;
                now = &mut parts[places[n as usize]];
            }
        } else if s.starts_with(b";_BRIDGE_FAN_START") {
            line.kind = BRIDGE;
        } else if s.starts_with(b";_BRIDGE_FAN_END") {
            line.kind = BRIDGE_END;
        } else if let Some(time) = s.strip_prefix(b";_TOOLCHANGE_TIME") {
            line.kind = CHANGE_TIME;
            line.fixed_time = real(time).map_or(0.0, |r| r.0);
        } else if s.starts_with(b"G4 ") {
            line.kind = G4;
            // The original takes every time for milliseconds, and sees only those after an S.
            let time: Option<(f32, usize)> = s[3..].iter().position(|c| *c == b'S').and_then(|k| real(&s[4 + k..]));
            line.fixed_time = time.map_or(0.0, |t| t.0) * 0.001;
        } else if has(";_SET_FAN_SPEED") {
            line.kind = SET_FAN;
            let digits = &s[s.iter().rposition(|c| *c == b'D').map_or(0, |k| k + 1)..];
            line.fan = digits.iter().fold(0i32, |n, c| n.wrapping_mul(10).wrapping_add(*c as i8 as i32 - 48));
        } else if has(";_RESET_FAN_SPEED") {
            line.kind = RESET_FAN;
        } else if s.starts_with(b";_TOOLCHANGE_END") {
            line.kind = CHANGE_END;
        }
        if line.kind != 0 {
            now.lines.push(line);
        }
    }
    parts
}

/// `extruder_range_slow_down_proportional`: all by the same factor. `before`: the time for the other nozzles, `time`: for all,
/// `aim`: how long it should take
fn in_proportion(parts: &mut [Part], which: &[usize], before: f32, time: f32, aim: f32) {
    let sum = |parts: &[Part], f: &dyn Fn(&Part) -> f32| which.iter().fold(before, |sum, k| sum + f(&parts[*k]));
    let walls = sum(parts, &|p| p.longest(false)) <= aim || sum(parts, &|p| p.longest(false)).is_nan();
    if walls {
        which.iter().for_each(|k| {
            parts[*k].slowest(false);
        });
    }
    let fixed = sum(parts, &|p| p.fixed(walls));
    let mut now = time;
    for _ in 0..5 {
        let factor = (aim - fixed) / (now - fixed);
        now = which.iter().fold(before, |sum, k| sum + parts[*k].by(factor, walls));
        if now > 0.95 * aim {
            break;
        }
    }
}

/// `new_feedrate_to_reach_time_stretch`: the speed that makes everything faster than `least` take so much longer
fn speed_for(parts: &[Part], which: &[usize], mut least: f32, stretch: f32, walls: bool) -> f32 {
    let mut new = least;
    for _ in 0..20 {
        let (mut way, mut time) = (0f32, stretch);
        let all = |speed: f32| which.iter().flat_map(move |k| parts[*k].faster(speed, walls));
        for l in all(least) {
            way += l.time * l.speed;
            time += l.time;
        }
        if way <= 0.0 || time as f64 <= SMALL {
            return least;
        }
        new = way / time;
        if (new as f64) < least as f64 + SMALL || !all(least).any(|l| l.speed < new) {
            break;
        }
        // Some are slower than that already, so they do not count.
        least = new;
    }
    new
}

/// `extruder_range_slow_down_non_proportional`: the fastest first, until all are as slow. Gives the time that is still missing.
fn fastest_first(parts: &mut [Part], which: &[usize], mut stretch: f32, walls: bool) -> f32 {
    let mut order: Vec<u32> = which.iter().map(|k| *k as u32).collect();
    let mut speed = 0f32;
    for k in which {
        let p = &mut parts[*k];
        (p.from, p.to) = (0, 0);
        if p.lines[0].speed > speed {
            speed = p.lines[0].speed;
        }
    }
    sort(&mut order, |a, b| parts[*a as usize].how.least_speed > parts[*b as usize].how.least_speed);
    let order: Vec<usize> = order.into_iter().map(|k| k as usize).collect();
    loop {
        let mut next = 0f32;
        for k in &order {
            let p = &mut parts[*k];
            p.to = p.from;
            while p.to < p.count && p.lines[p.to].speed as f64 > speed as f64 - SMALL {
                p.to += 1;
            }
            if p.to < p.count && p.lines[p.to].speed > next {
                next = p.lines[p.to].speed;
            }
        }
        let mut at = 0;
        while at < order.len() {
            let rest = &order[at..];
            let least = parts[rest[0]].how.least_speed;
            if least == 0.0 {
                let time = rest
                    .iter()
                    .fold(0f32, |sum, k| sum + parts[*k].sum(|l| if l.can_with(walls) { l.time } else { 0.0 }));
                let factor = (time + stretch) / time;
                rest.iter().for_each(|k| {
                    parts[*k].by(factor, walls);
                });
                return 0.0;
            }
            let mut limit = max(next, least);
            let most = rest.iter().fold(0f32, |sum, k| sum + parts[*k].stretch(limit, walls));
            let done = most >= stretch;
            if done {
                limit = speed_for(parts, rest, limit, stretch, walls);
            } else {
                stretch -= most;
            }
            rest.iter().for_each(|k| parts[*k].down_to(limit, walls));
            if done {
                return 0.0;
            }
            // Those with nearly the same limit are done with it.
            at += 1;
            while at < order.len() && parts[order[at]].how.least_speed as f64 > least as f64 - SMALL {
                at += 1;
            }
        }
        if next == 0.0 {
            return stretch;
        }
        for k in &order {
            parts[*k].from = parts[*k].to;
        }
        speed = next;
    }
}

/// `calculate_layer_slowdown`: slows down what has to be, and gives the time for the layer
fn slow_down(parts: &mut [Part], transition: f64) -> f32 {
    let mut before = 0f32;
    let mut order: Vec<u32> = vec![];
    for (k, p) in parts.iter_mut().enumerate() {
        if p.how.logic == Logic::Steady && transition >= 0.0 {
            p.keep(transition as f32);
        }
        p.most = p.longest(true);
        if p.how.cools != 0 && !p.lines.is_empty() {
            order.push(k as u32);
            if p.how.logic != Logic::Proportional {
                p.sort();
            }
        } else {
            before += p.time();
        }
    }
    sort(&mut order, |a, b| parts[*a as usize].how.slow_below < parts[*b as usize].how.slow_below);
    let order: Vec<usize> = order.into_iter().map(|k| k as usize).collect();
    for k in 0..order.len() {
        let (which, how) = (&order[k..], parts[order[k]].how);
        let time = which.iter().fold(before, |sum, k| sum + parts[*k].time());
        let aim = how.slow_below * 1.001;
        if time <= aim || time.is_nan() {
            let most = which.iter().fold(before, |sum, k| sum + parts[*k].most);
            if most > aim {
                match how.logic {
                    Logic::Proportional => in_proportion(parts, which, before, time, aim),
                    Logic::Steady => {
                        let left = fastest_first(parts, which, aim - time, false);
                        if left > 0.0 {
                            fastest_first(parts, which, left, true);
                        }
                    }
                    Logic::Uniform => {
                        fastest_first(parts, which, aim - time, true);
                    }
                }
            } else {
                which.iter().for_each(|k| {
                    parts[*k].slowest(true);
                });
            }
        }
        before += parts[order[k]].time();
    }
    before
}

fn clamp(v: i32, a: i32, b: i32) -> i32 {
    if v < a {
        a
    } else if b < v {
        b
    } else {
        v
    }
}
/// `GCodeWriter::set_fan`
pub fn set_fan(fan: Fan, remarks: bool, speed: u32, out: &mut String) {
    if speed == 0 {
        out.push_str(match fan {
            Fan::Teacup => "M106 S0",
            Fan::MakerWare => "M127",
            _ => "M107",
        });
    } else {
        let part = general(255.0 * speed as f64 / 100.0);
        match fan {
            Fan::MakerWare => out.push_str("M126"),
            Fan::Mach3 => *out += &format!("M106 P{part}"),
            _ => *out += &format!("M106 S{part}"),
        }
    }
    if remarks {
        out.push_str(if speed == 0 { " ; disable fan" } else { " ; enable fan" });
    }
    out.push('\n');
}

struct Fans {
    bridge: bool,
    bridge_speed: i32,
}
impl Fans {
    /// Sets the fan for the nozzle that is in use. `wish`: how fast it should be, or -1
    fn set(&mut self, how: &How, state: &mut State, layer: i32, time: f32, wish: i32, out: &mut Vec<u8>) {
        let n = how.nozzles.get(state.nozzle as usize).unwrap_or(&how.nozzles[0]);
        let mut speed = if n.always != 0 { n.least_fan } else { 0 };
        let (mut least, mut most) = (speed, 100);
        let off = if n.off_until <= 0 && n.full_from > 0 { 1 } else { n.off_until };
        if layer >= off {
            if n.cools != 0 {
                if time < n.slow_below {
                    speed = n.most_fan;
                    least = speed;
                } else if time < n.fan_below {
                    let t = ((time - n.slow_below) / (n.fan_below - n.slow_below)) as f64;
                    speed = ((t * n.least_fan as f64 + (1.0 - t) * n.most_fan as f64).floor() + 0.5) as i32;
                    least = speed;
                }
            }
            self.bridge_speed = n.bridge_fan;
            if layer.wrapping_add(1) < n.full_from {
                let factor = (layer.wrapping_add(1) - off) as f32 / (n.full_from - off) as f32;
                let part = |v: i32| clamp((v as f32 * factor + 0.5) as i32, 0, 100);
                speed = part(speed);
                self.bridge_speed = part(self.bridge_speed);
                most = speed;
            }
            self.bridge = self.bridge_speed > speed;
        } else {
            (self.bridge, self.bridge_speed, speed, most) = (false, 0, 0, 0);
        }
        least = least.min(most);
        if wish >= 0 {
            speed = clamp(wish, least, most);
        }
        if speed != state.fan {
            state.fan = speed;
            fan(how, speed, out);
        }
    }
}
fn fan(how: &How, speed: i32, out: &mut Vec<u8>) {
    let mut s = String::new();
    set_fan(how.fan, how.remarks, speed as u32, &mut s);
    out.extend_from_slice(s.as_bytes());
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    (1.0 - t) * a + t * b
}
/// `emit_extrusion` and `emit_arc`
fn draw(from: &[f32; 4], to: &[f32; 4], arc: Option<([f32; 2], bool)>, relative: bool, out: &mut Vec<u8>) {
    let mut s = String::from(match arc {
        None => "G1",
        Some((_, true)) => "G3",
        Some(_) => "G2",
    });
    for k in 0..3 {
        if from[k] != to[k] {
            axis(&mut s, ['X', 'Y', 'Z'][k], to[k] as f64, PLACE);
        }
    }
    if let Some((c, _)) = arc {
        axis(&mut s, 'I', c[0] as f64, PLACE);
        axis(&mut s, 'J', c[1] as f64, PLACE);
    }
    if from[3] != to[3] {
        axis(&mut s, 'E', if relative { to[3] - from[3] } else { to[3] } as f64, FILAMENT);
    }
    s.push('\n');
    out.extend_from_slice(s.as_bytes());
}
fn speed(v: f32, out: &mut Vec<u8>) {
    let mut s = String::from("G1");
    axis(&mut s, 'F', (60.0 * v as f64 + 0.5).floor(), PLACE);
    s.push('\n');
    out.extend_from_slice(s.as_bytes());
}
/// The moves of a line of which the last part is not slowed down
fn split(text: &[u8], line: &Line, relative: bool, out: &mut Vec<u8>) {
    let all = line.moves.iter().fold(0f32, |sum, m| sum + m.length) - line.fixed_length;
    let mut done = 0f32;
    let mut rest = line.moves.iter().peekable();
    let copy = |m: &Move, out: &mut Vec<u8>| out.extend_from_slice(&text[m.start..m.end]);
    while let Some(m) = rest.next_if(|m| done + m.length <= all) {
        copy(m, out);
        done += m.length;
    }
    if let Some(m) = rest.next() {
        let at = all - done;
        const NEAR: f32 = (10.0 * 0.001) as f32;
        if at >= m.length - NEAR {
            copy(m, out);
            if rest.peek().is_some() {
                speed(line.speed_before, out);
            }
        } else if at <= NEAR {
            speed(line.speed_before, out);
            copy(m, out);
        } else if m.kind & ARC == 0 {
            let t = (at / m.length).clamp(0.0, 1.0);
            let middle = std::array::from_fn(|k| mix(m.from[k], m.to[k], t));
            draw(&m.from, &middle, None, relative, out);
            speed(line.speed_before, out);
            draw(&middle, &m.to, None, relative, out);
        } else {
            let left = m.kind & LEFT != 0;
            let center = [m.from[0] + m.center[0], m.from[1] + m.center[1]];
            let (angle, r) = turn32([m.from[0], m.from[1]], [m.to[0], m.to[1]], center, left);
            let t = (at / (angle * r)).clamp(0.0, 1.0);
            let a = if left { t * angle } else { -(t * angle) };
            let (sin, cos) = (sinf(a), cosf(a));
            let v = [m.from[0] - center[0], m.from[1] - center[1]];
            let middle = [center[0] + (cos * v[0] + -sin * v[1]), center[1] + (sin * v[0] + cos * v[1])];
            let middle4 = [middle[0], middle[1], mix(m.from[2], m.to[2], t), mix(m.from[3], m.to[3], t)];
            draw(&m.from, &middle4, Some((m.center, left)), relative, out);
            speed(line.speed_before, out);
            draw(&middle4, &m.to, Some(([center[0] - middle[0], center[1] - middle[1]], left)), relative, out);
        }
    }
    rest.for_each(|m| copy(m, out));
}
fn without(s: &[u8], what: &str) -> Vec<u8> {
    let (mut out, mut rest) = (Vec::with_capacity(s.len()), s);
    while let Some(k) = find(rest, what) {
        out.extend_from_slice(&rest[..k]);
        rest = &rest[k + what.len()..];
    }
    out.extend_from_slice(rest);
    out
}

/// `apply_layer_cooldown`: the G-code with its new speeds, and commands for the fan
fn apply(text: &[u8], parts: &[Part], how: &How, state: &mut State, layer: i32, time: f32) -> Vec<u8> {
    let mut lines: Vec<&Line> = parts.iter().flat_map(|p| &p.lines).collect();
    lines.sort_by_key(|l| l.start);
    let mut out = Vec::with_capacity(text.len() * 2);
    let mut fans = Fans { bridge: false, bridge_speed: 0 };
    fans.set(how, state, layer, time, -1, &mut out);
    let mut pos = 0;
    let mut current = 0i32;
    let mut waiting: Option<&Line> = None;
    for l in lines {
        let s = &text[l.start..l.end];
        if l.start > pos {
            let fits = |w: &&Line| w.moves[0].start == pos && w.moves[w.moves.len() - 1].end == l.start;
            match waiting.filter(fits) {
                Some(w) => {
                    split(text, w, how.relative, &mut out);
                    waiting = None;
                }
                None => out.extend_from_slice(&text[pos..l.start]),
            }
        }
        pos = l.end;
        let k = l.kind;
        if k & TOOL != 0 {
            if let Some(n) = nozzle(s, how.change).filter(|n| *n != state.nozzle) {
                state.nozzle = n;
                fans.set(how, state, layer, time, -1, &mut out);
            }
            out.extend_from_slice(s);
        } else if k & SET_FAN != 0 {
            fans.set(how, state, layer, time, l.fan, &mut out);
        } else if k & RESET_FAN != 0 {
            fans.set(how, state, layer, time, -1, &mut out);
        } else if k & BRIDGE != 0 {
            if fans.bridge {
                fan(how, fans.bridge_speed, &mut out);
            }
        } else if k & BRIDGE_END != 0 {
            if fans.bridge {
                fan(how, state.fan, &mut out);
            }
        } else if k & CHANGE_END != 0 {
            // The user's own G-code may have changed the fan.
            state.fan = -1;
            fans.set(how, state, layer, time, -1, &mut out);
        } else if k & (END | CHANGE_TIME) != 0 {
            // Only the remark, which goes
        } else if k & (ADJUSTABLE | EMPTY | OUTER | FIRST_INNER | WIPE | HAS_F) != 0 {
            let mut end = s.iter().position(|c| *c == b';').map_or(l.end, |n| l.start + n);
            // If this line has no speed, the original finds the next one that has.
            let f = find(&text[(l.start + 2).min(text.len())..], " F").map_or(text.len(), |n| l.start + n + 4);
            let new = if l.slowed {
                whole32((60.0 * l.speed as f64 + 0.5).floor())
            } else {
                match whole(&text[f..], i32::MIN as i64, i32::MAX as i64) {
                    Whole::Is(n) => n as i32,
                    _ => current,
                }
            };
            let mut remove = false;
            if new == current {
                if k & (ADJUSTABLE | EMPTY | OUTER | FIRST_INNER | WIPE) != 0 || l.all_length() == 0.0 {
                    end = l.end;
                } else {
                    remove = true;
                }
            } else if !l.slowed {
                out.extend_from_slice(&text[l.start..end]);
                current = new;
            }
            if remove || (l.slowed && new != current) {
                if remove {
                    let mut back = f - 2;
                    while back > l.start && blank(text[back]) {
                        back -= 1;
                    }
                    out.extend_from_slice(&text[l.start..=back]);
                } else {
                    out.extend_from_slice(&text[l.start..f]);
                    current = new;
                    out.extend_from_slice(new.to_string().as_bytes());
                }
                let mut f = f;
                while f != end && f < text.len() && !matches!(text[f], b' ' | b';' | b'\n') {
                    f += 1;
                }
                if remove && (f == end || text.get(f) == Some(&b'\n')) && (out == b"G1" || out.ends_with(b"\nG1")) {
                    out.truncate(out.len() - 2);
                    end = l.end;
                } else if f < end {
                    out.extend_from_slice(&text[f..end]);
                }
            }
            if end < l.end {
                let rest = &text[end..l.end];
                if k & (ADJUSTABLE | EMPTY | OUTER | INNER | FIRST_INNER | WIPE) != 0 {
                    let mut rest = without(rest, ";_EXTRUDE_SET_SPEED");
                    if k & OUTER != 0 {
                        rest = without(&rest, ";_EXTERNAL_PERIMETER");
                    } else if k & (INNER | FIRST_INNER) != 0 {
                        rest = without(&rest, &format!(";_INTERNAL_PERIMETER{}", l.wall));
                    }
                    if k & WIPE != 0 {
                        rest = without(&rest, ";_WIPE");
                    }
                    out.extend_from_slice(&rest);
                } else {
                    out.extend_from_slice(rest);
                }
            }
            if l.slowed && !l.moves.is_empty() && l.fixed_length > 0.0 {
                waiting = Some(l);
            }
        } else {
            out.extend_from_slice(s);
        }
    }
    out.extend_from_slice(&text[pos..]);
    out
}

/// `CoolingBuffer::process_layer`, for the G-code of a layer together with that of supports before it
pub fn cool(text: &[u8], how: &How, state: &mut State, layer: i32) -> Vec<u8> {
    let transition = how.nozzles.get(state.nozzle as usize).unwrap_or(&how.nozzles[0]).transition;
    let mut parts = parse(text, how, state);
    let time = slow_down(&mut parts, transition);
    apply(text, &parts, how, state, layer, time)
}
