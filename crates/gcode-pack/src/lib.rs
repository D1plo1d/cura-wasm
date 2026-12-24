//! The G-code of one print for several printers, in one small file.
//!
//! Printers that need different G-code still draw mostly the same lines: they differ in where the seams and travels
//! are, in speeds, temperatures and start code. So the lines are stored once, as whole strokes, and each printer's own
//! part says in which order it draws them, and how fast. How far the extruder turns follows from a line's length and
//! how much of it flows per millimetre, worked out with the same arithmetic as the slicer. What comes out is the same
//! file as before to the byte.
//!
//! A file is cut into parts of some layers each. A printer reads its own file from the parts for all and the ones
//! for itself, one after the other, with about 600 kB of memory; nothing of the other printers' has to be read. It can
//! begin at any part.
//!
//! ```text
//! "GCS1"  length of the table (u32, little endian)  table  parts
//! ```
//! The table holds, for each printer, its name and a line about it for people or programs, how large its file is, and
//! where its parts are. See `Pack` for reading, and `pack` for writing.

#![cfg_attr(not(feature = "write"), no_std)]
#![forbid(unsafe_code)]
extern crate alloc;

pub mod coder;
mod read;
pub mod text;
#[cfg(feature = "write")]
mod write;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use coder::{Bit, Coder, Num, Tree, NEW};
pub use read::{Info, Pack, Part, Unpacker};
#[cfg(feature = "write")]
pub use write::{pack, File};

const MAGIC: &[u8; 4] = b"GCS1";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
struct P {
    x: i32,
    y: i32,
}

/// Lines drawn, or travelled, without a stop
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
struct Stroke {
    from: P,
    to: Vec<P>,
    /// How much flows on each line, as the bits of an `f64`. Nothing at all if it is a travel
    flow: Vec<u64>,
}

/// Where the printer is before a line: what the next one is told against
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct State {
    at: P,
    z: i32,
    e: f64,
    nozzle: u8,
    relative: bool,
}

/// Some lines of a stroke that is there for all
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Piece {
    stroke: u32,
    from: u32,
    count: u32,
}

/// One line of G-code, or several in the case of a stroke
#[derive(Clone, Debug, PartialEq)]
enum Op {
    End,
    Text(Vec<u8>),
    /// `G0` or `G1`, then the speed, the place, the height and how far the extruder turns in 0.01 microns, if there
    Move {
        draws: bool,
        speed: Option<u32>,
        to: Option<P>,
        z: Option<i32>,
        turn: Option<i64>,
    },
    /// One of its own, or some lines of one that is stored for all. Then at which of its lines the speed changes, and
    /// where the extruder's number is not what it should be
    Stroke {
        all: Option<Piece>,
        own: Stroke,
        speeds: Vec<(u32, u32)>,
        off: Vec<(u32, i64)>,
    },
}

/// The last ones used, the latest first: most things come again soon
struct Recent<T> {
    list: Vec<T>,
    rank: [Tree<64>; 4],
}
impl<T> Default for Recent<T> {
    fn default() -> Self {
        Recent { list: Vec::new(), rank: Default::default() }
    }
}
const NOT_THERE: u32 = 63;
impl<T: Clone + PartialEq> Recent<T> {
    /// `new` tells or asks for one that is not there yet
    fn code<C: Coder>(&mut self, c: &mut C, context: usize, v: &T, new: impl FnOnce(&mut C) -> T) -> T {
        let k = self.list.iter().position(|o| o == v).map_or(NOT_THERE, |k| k as u32);
        let k = self.rank[context].code(c, k) as usize;
        let v = if k < self.list.len() { self.list.remove(k) } else { new(c) };
        self.list.insert(0, v.clone());
        self.list.truncate(NOT_THERE as usize);
        v
    }
}

/// Which way the last two lines went, which says much about the next one
#[derive(Default, Clone, Copy)]
struct Way {
    /// The signs of the last one, and those of the one before
    signs: usize,
    size: [usize; 2],
    before: [usize; 2],
    /// Whether the last ones went where one went before
    hits: usize,
}

/// Everything that is learned on the way. Each part begins with a new one.
#[derive(Default)]
struct Model {
    kind: [Tree<4>; 8],
    last: usize,
    flags: [[Tree<16>; 2]; 2],
    speeds: Recent<u32>,
    new_speed: Num,
    paths: Paths,
    x: Sizes,
    y: Sizes,
    signs: Signs,
    height: Num,
    turn: Num,
    turns: Recent<i64>,
    flows: Recent<u64>,
    same_flow: [Flag; 4],
    count: [Num; 2],
    texts: Texts,
    shared: [Flag; 2],
    goes_on: [Flag; 2],
    jump: Num,
    aside: [Flag; 2],
    ends: [Flag; 2],
    part: [Num; 2],
    changes: [Flag; 4],
    any_off: Flag,
    off: Num,
}
struct Flag(Bit);
impl Default for Flag {
    fn default() -> Flag {
        Flag(NEW)
    }
}
impl Flag {
    fn code(&mut self, c: &mut impl Coder, v: bool) -> bool {
        c.bit(&mut self.0, v)
    }
}
const SIZES: usize = 12;
#[derive(Default)]
struct Sizes([Num; SIZES]);
struct Signs([[Bit; 3]; 16]);
impl Default for Signs {
    fn default() -> Signs {
        Signs([[NEW; 3]; 16])
    }
}
/// Letters after ones of the same sort
#[derive(Default)]
struct Letters([Tree<256>; 8]);

fn sort(b: u8) -> usize {
    match b {
        b'0'..=b'9' => 0,
        b'.' => 1,
        b' ' => 2,
        b'A'..=b'Z' => 3,
        b'a'..=b'z' => 4,
        b';' | b':' => 5,
        b'_' | b'-' | b'/' => 6,
        _ => 7,
    }
}

/// Letters with how many there are
#[derive(Default)]
struct Words(Num, Letters);
impl Words {
    fn code<C: Coder>(&mut self, c: &mut C, t: &[u8]) -> Vec<u8> {
        let n = self.0.code(c, t.len() as u64) as usize;
        let mut out = Vec::new();
        let mut last = 7;
        for k in 0..n {
            if c.over() {
                break;
            }
            let b = self.1 .0[last].code(c, t.get(k).copied().unwrap_or(0) as u32) as u8;
            last = sort(b);
            out.push(b);
        }
        out
    }
}

/// Lines that are no moves. They mostly come in the same order again.
#[derive(Default)]
struct Texts {
    seen: Vec<Vec<u8>>,
    recent: Recent<u32>,
    new: Words,
    /// How many of the last lines back there is one that begins the same way, and for how many letters
    like: Tree<8>,
    begins: Num,
    /// The numbers of the last one and the one before
    last: [u32; 2],
    /// What came after a line, and after two
    after: BTreeMap<[u32; 2], u32>,
    right: [Flag; 8],
    history: usize,
}
const ANY: u32 = u32::MAX;
impl Texts {
    fn code<C: Coder>(&mut self, c: &mut C, t: &[u8]) -> Vec<u8> {
        let k = self.seen.iter().rposition(|s| s == t).map_or(ANY, |k| k as u32);
        let [one, two] = [[self.last[0], ANY], self.last].map(|key| self.after.get(&key).copied());
        let guess = two.or(one);
        let hit = guess.is_some_and(|g| self.right[self.history].code(c, g == k));
        let k = if hit {
            guess.unwrap()
        } else {
            let (new, seen, like, begins) = (&mut self.new, &mut self.seen, &mut self.like, &mut self.begins);
            self.recent.code(c, 0, &k, |c| {
                let same = |s: &[u8]| s.iter().zip(t).take_while(|(a, b)| a == b).count();
                let back = seen.iter().rev().take(8).map(|s| same(s)).enumerate();
                let (back, _) = back.fold((0, 0), |a, b| if b.1 > a.1 { b } else { a });
                let mut line = Vec::new();
                if !seen.is_empty() {
                    let back = like.code(c, back as u32) as usize;
                    let from = &seen[seen.len().saturating_sub(back + 1)];
                    let n = begins.code(c, same(from) as u64) as usize;
                    line.extend_from_slice(&from[..n.min(from.len())]);
                }
                let rest = new.code(c, t.get(line.len()..).unwrap_or(&[]));
                line.extend_from_slice(&rest);
                seen.push(line);
                seen.len() as u32 - 1
            })
        };
        if guess.is_some() {
            self.history = (self.history << 1 | hit as usize) & 7;
        }
        self.after.insert([self.last[0], ANY], k);
        self.after.insert(self.last, k);
        self.last = [k, self.last[0]];
        self.seen.get(k as usize).cloned().unwrap_or_default()
    }
}

fn fold(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}
fn unfold(v: u64) -> i64 {
    (v >> 1) as i64 ^ -((v & 1) as i64)
}

/// Where a line went from a spot the last time: on many parts one layer is like the one below.
struct Paths(Vec<(P, P)>, [Flag; 16]);
const PATHS: usize = 4096;
impl Default for Paths {
    fn default() -> Paths {
        Paths(alloc::vec![(P { x: i32::MIN, y: 0 }, P::default()); PATHS], Default::default())
    }
}
fn spot(p: P) -> usize {
    ((p.x as u32).wrapping_mul(0x9E37_79B1) ^ (p.y as u32).wrapping_mul(0x85EB_CA77)) as usize >> 20 & (PATHS - 1)
}

impl Model {
    fn point<C: Coder>(&mut self, c: &mut C, w: &mut Way, from: P, to: P) -> P {
        let k = spot(from);
        let (key, last) = self.paths.0[k];
        if key == from {
            let hit = self.paths.1[w.hits].code(c, to == last);
            w.hits = (w.hits << 1 | hit as usize) & 15;
            if hit {
                *w = self.way(w, from, last);
                return last;
            }
        }
        let to = self.fresh(c, w, from, to);
        self.paths.0[k] = (from, to);
        to
    }
    fn way(&self, w: &Way, from: P, to: P) -> Way {
        let d = [to.x.wrapping_sub(from.x), to.y.wrapping_sub(from.y)];
        let signs = (w.signs << 2 | ((d[0] < 0) as usize) << 1 | (d[1] < 0) as usize) & 15;
        Way { signs, size: d.map(|v| Num::bits(v.unsigned_abs() as u64)), before: w.size, ..*w }
    }
    fn fresh<C: Coder>(&mut self, c: &mut C, w: &mut Way, from: P, to: P) -> P {
        let d = [to.x.wrapping_sub(from.x), to.y.wrapping_sub(from.y)];
        let near = |n: usize| (n / 2).min(SIZES - 1);
        let x = self.x.0[near(w.before[0])].code(c, d[0].unsigned_abs() as u64) as u32;
        let nx = Num::bits(x as u64);
        // A line of about the length of the last but one is likely; else the other axis says something.
        let y = self.y.0[near(w.before[1])].code(c, d[1].unsigned_abs() as u64) as u32;
        let ny = Num::bits(y as u64);
        let s = &mut self.signs.0[w.signs];
        let sx = x != 0 && c.bit(&mut s[0], d[0] < 0);
        let sy = y != 0 && c.bit(&mut s[1 + sx as usize], d[1] < 0);
        *w =
            Way { signs: (w.signs << 2 | (sx as usize) << 1 | sy as usize) & 15, size: [nx, ny], before: w.size, ..*w };
        let signed = |v: u32, minus: bool| if minus { (v as i32).wrapping_neg() } else { v as i32 };
        P { x: from.x.wrapping_add(signed(x, sx)), y: from.y.wrapping_add(signed(y, sy)) }
    }

    fn speed<C: Coder>(&mut self, c: &mut C, context: usize, v: u32) -> u32 {
        let new = &mut self.new_speed;
        self.speeds.code(c, context, &v, |c| new.code(c, v as u64) as u32)
    }

    fn stroke<C: Coder>(&mut self, c: &mut C, from: P, s: &Stroke) -> Stroke {
        let draws = self.flags[0][0].code(c, !s.flow.is_empty() as u32) == 1;
        let n = self.count[draws as usize].code(c, s.to.len() as u64) as usize;
        let mut out = Stroke { from, ..Default::default() };
        let (mut w, mut at, mut last, mut run) = (Way::default(), from, 0, 0);
        for k in 0..n {
            if c.over() {
                break;
            }
            at = self.point(c, &mut w, at, s.to.get(k).copied().unwrap_or_default());
            out.to.push(at);
            if draws {
                let v = s.flow.get(k).copied().unwrap_or(0);
                let same = k > 0 && self.same_flow[run].code(c, v == last);
                run = (run << 1 | same as usize) & 3;
                if !same {
                    last = self.flows.code(c, (k > 0) as usize, &v, |c| {
                        (c.raw(32, (v >> 32) as u32) as u64) << 32 | c.raw(32, v as u32) as u64
                    });
                }
                out.flow.push(last);
            }
        }
        out
    }

    /// Which lines of the strokes for all. `next`: the ones that would come next, `all`: how many lines each stroke has
    fn piece<C: Coder>(&mut self, c: &mut C, next: &mut Piece, all: &[usize], v: Piece) -> Piece {
        let mut p = Piece { count: 0, ..*next };
        let context = (next.from > 0) as usize;
        if !self.goes_on[context].code(c, (v.stroke, v.from) == (next.stroke, next.from)) {
            let k = self.jump.code(c, fold(v.stroke as i64 - next.stroke as i64));
            p.stroke = (next.stroke as i64).wrapping_add(unfold(k)) as u32;
            p.from = 0;
            if self.aside[0].code(c, v.from > 0) {
                p.from = self.part[0].code(c, v.from as u64) as u32;
            }
        }
        let left = all.get(p.stroke as usize).map_or(0, |n| (*n as u32).saturating_sub(p.from));
        p.count = left;
        if left > 1 && !self.ends[(p.from > 0) as usize].code(c, v.count == left) {
            p.count = (self.part[1].code(c, v.count as u64) as u32).min(left);
        }
        *next = Piece { stroke: p.stroke, from: p.from.saturating_add(p.count), count: 0 };
        if p.count == left {
            *next = Piece { stroke: p.stroke.wrapping_add(1), ..Default::default() };
        }
        p
    }

    /// `at`: where the printer is. For the others see `piece`.
    fn op<C: Coder>(&mut self, c: &mut C, at: &State, next: &mut Piece, all: &[usize], op: &Op) -> Op {
        let kind = match op {
            Op::End => 0,
            Op::Text(_) => 1,
            Op::Move { .. } => 2,
            Op::Stroke { .. } => 3,
        };
        let kind = self.kind[self.last].code(c, kind);
        self.last = (self.last << 2 | kind as usize) & 7;
        match kind {
            0 => Op::End,
            1 => Op::Text(self.texts.code(c, if let Op::Text(t) = op { t } else { &[] })),
            2 => {
                let (draws, speed, to, z, turn) = match op {
                    Op::Move { draws, speed, to, z, turn } => (*draws, *speed, *to, *z, *turn),
                    _ => Default::default(),
                };
                let has = speed.is_some() as u32 | (to.is_some() as u32) << 1 | (z.is_some() as u32) << 2;
                let has = has | (turn.is_some() as u32) << 3;
                let draws = self.kind[4].code(c, draws as u32) == 1;
                let has = self.flags[1][draws as usize].code(c, has);
                let speed = (has & 1 > 0).then(|| self.speed(c, 1 + draws as usize, speed.unwrap_or(0)));
                let to = (has & 2 > 0).then(|| self.point(c, &mut Way::default(), at.at, to.unwrap_or_default()));
                let z = (has & 4 > 0).then(|| {
                    let d = z.unwrap_or(0).wrapping_sub(at.z) as i64;
                    at.z.wrapping_add(unfold(self.height.code(c, fold(d))) as i32)
                });
                let new = &mut self.turn;
                let turn = (has & 8 > 0).then(|| {
                    let v = turn.unwrap_or(0);
                    self.turns.code(c, draws as usize, &v, |c| unfold(new.code(c, fold(v))))
                });
                Op::Move { draws, speed, to, z, turn }
            }
            _ => {
                let none = (None, Stroke::default(), Vec::new(), Vec::new());
                let (shared, own, speeds, off) = match op {
                    Op::Stroke { all, own, speeds, off } => (*all, own, speeds, off),
                    _ => (none.0, &none.1, &none.2, &none.3),
                };
                let from_all = self.shared[0].code(c, shared.is_some());
                let shared = from_all.then(|| self.piece(c, next, all, shared.unwrap_or_default()));
                let own = if from_all { Stroke::default() } else { self.stroke(c, at.at, own) };
                let n = shared.map_or(own.to.len(), |p| p.count as usize);
                let (mut out, mut k, mut before) = (Vec::new(), 0, 0);
                for line in 0..n as u32 {
                    let here = speeds.get(k).filter(|s| s.0 == line);
                    let context = if line == 0 { 2 } else { before };
                    let changed = self.changes[context].code(c, here.is_some());
                    before = changed as usize;
                    if changed {
                        out.push((line, self.speed(c, if line == 0 { 0 } else { 3 }, here.map_or(0, |s| s.1))));
                        k += 1;
                    }
                    if c.over() {
                        break;
                    }
                }
                let mut wrong = Vec::new();
                if self.any_off.code(c, !off.is_empty()) {
                    let count = self.off.code(c, off.len() as u64) as usize;
                    let mut last = 0;
                    for k in 0..count {
                        if c.over() {
                            break;
                        }
                        let (line, by) = off.get(k).copied().unwrap_or((last, 0));
                        last = last.wrapping_add(self.off.code(c, (line - last) as u64) as u32);
                        wrong.push((last, unfold(self.off.code(c, fold(by)))));
                    }
                }
                Op::Stroke { all: shared, own, speeds: out, off: wrong }
            }
        }
    }
}

/// How far it is, in millimetres, as the slicer works it out
fn long(a: P, b: P, up: i32) -> f64 {
    let mm = |v: i64| v as f64 / 1000.0;
    let (x, y, z) = (mm(b.x as i64 - a.x as i64), mm(b.y as i64 - a.y as i64), mm(up as i64));
    libm::sqrt(x * x + y * y + z * z)
}

impl State {
    /// How the extruder's number changes, and what is written for it
    fn turned(&mut self, by: f64) -> f64 {
        let before = self.e;
        self.e += by;
        if self.relative {
            self.e - before
        } else {
            self.e
        }
    }
    /// Lines that are no moves can still change what the next ones mean.
    fn heed(&mut self, line: &[u8]) {
        match line {
            b"G92 E0" => self.e = 0.0,
            [b'M', b'8', b'2', ..] => self.relative = false,
            [b'M', b'8', b'3', ..] => self.relative = true,
            [b'T', n @ b'0'..=b'9'] => self.nozzle = n - b'0',
            [b'T', a @ b'1'..=b'9', b @ b'0'..=b'9'] => self.nozzle = (a - b'0') * 10 + b - b'0',
            _ => {}
        }
    }
    fn code<C: Coder>(&self, c: &mut C) -> State {
        let mut n = Num::default();
        let mut i = |c: &mut C, v: i64| unfold(n.code(c, fold(v)));
        let at = P { x: i(c, self.at.x as i64) as i32, y: i(c, self.at.y as i64) as i32 };
        let z = i(c, self.z as i64) as i32;
        let e = self.e.to_bits();
        let e = (c.raw(32, (e >> 32) as u32) as u64) << 32 | c.raw(32, e as u32) as u64;
        let nozzle = c.raw(8, self.nozzle as u32) as u8;
        State { at, z, e: f64::from_bits(e), nozzle, relative: c.raw(1, self.relative as u32) == 1 }
    }
}
