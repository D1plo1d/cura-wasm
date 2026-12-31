//! `GCodeProcessor`: follows the finished G-code as a printer would, to know how long it takes and what it uses, and writes both
//! into it. What only the original's own viewer needs is left out.

use crate::math::{acos, atan2, cos, cosf, sin, sinf};
use crate::reader::{command, Line, Reader, E, F, OTHER, X, Y, Z};
use crate::text::{find, real, whole, Whole};
use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::PI;

const INCH: f32 = 25.4;
const MINUTE: f32 = 1.0 / 60.0;
const SMALL: f64 = 1e-4;

/// Flavours of G-code, as numbered in the original
pub mod flavor {
    pub const SPRINTER: i32 = 0;
    pub const REPRAP: i32 = 1;
    pub const REPETIER: i32 = 2;
    pub const MAKERWARE: i32 = 4;
    pub const MARLIN_OLD: i32 = 5;
    pub const MARLIN: i32 = 6;
    pub const KLIPPER: i32 = 7;
    pub const SAILFISH: i32 = 8;
    pub const SMOOTHIE: i32 = 11;
}
use flavor::*;

/// A limit of the machine, for the usual way to print and the silent one
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Limit {
    v: [f32; 2],
    count: i32,
}
impl Limit {
    pub fn new(l: &[f64]) -> Limit {
        let mut out = Limit { v: [0.0; 2], count: l.len().min(2) as i32 };
        out.v.iter_mut().zip(l).for_each(|(v, l)| *v = *l as f32);
        out
    }
    fn at(&self, mode: usize) -> f32 {
        match self.count {
            0 => 0.0,
            n => self.v[mode.min(n as usize - 1)],
        }
    }
    fn set(&mut self, mode: usize, v: f32) {
        if (mode as i32) < self.count {
            self.v[mode] = v;
        }
    }
}
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Limits {
    pub speed: [Limit; 4],
    pub acceleration: [Limit; 4],
    pub jerk: [Limit; 4],
    pub junction: Limit,
    pub least_print: Limit,
    pub least_travel: Limit,
    pub print: Limit,
    pub retract: Limit,
    pub travel: Limit,
}
/// What the settings say for one nozzle
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Nozzle {
    pub diameter: f32,
    pub density: f32,
    pub cost: f32,
    pub offset: [f32; 2],
    pub temperature: i32,
    pub first_temperature: i32,
}
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Settings {
    pub limits: Limits,
    pub flavor: i32,
    pub filament: i32,
    pub relative: i32,
    /// Whether there is a silent way to print too
    pub silent: i32,
    /// An XL: heats its tools in time
    pub xl: i32,
    pub remaining: i32,
    pub volumetric: i32,
    pub parking: f32,
    pub loading: f32,
    pub compensation: f64,
    pub first_height: f32,
    pub z_offset: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Kind {
    Noop,
    Retract,
    Unretract,
    Seam,
    Tool,
    Color,
    Pause,
    Custom,
    Travel,
    Wipe,
    Extrude,
    Flush,
}
/// What a viewer shows
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Move {
    pub to: [f32; 3],
    pub width: f32,
    pub height: f32,
    pub speed: f32,
    pub time: f32,
    pub layer: u32,
    pub kind: Kind,
    pub role: u8,
    pub nozzle: u8,
}

const OUTER: u8 = 2;
const OVERHANG: u8 = 3;
const BRIDGE: u8 = 8;
const TOWER: u8 = 13;
const ROLES: [&str; 14] = [
    "Perimeter",
    "External perimeter",
    "Overhang perimeter",
    "Internal infill",
    "Solid infill",
    "Top solid infill",
    "Ironing",
    "Bridge infill",
    "Gap fill",
    "Skirt/Brim",
    "Support material",
    "Support material interface",
    "Wipe tower",
    "Custom",
];

/// Not `f32::max`: which of two equals or odd ones comes out is that of `std::max`.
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
fn sqr(a: f32) -> f32 {
    a * a
}

/// A move as the printer plans it
#[derive(Clone, Copy)]
struct Block {
    way: f32,
    acceleration: f32,
    most_entry: f32,
    safe: f32,
    entry: f32,
    cruise: f32,
    exit: f32,
    /// Reaches its speed from any beginning
    long: bool,
    again: bool,
    /// How far it gets faster, from where on slower, and how fast it is in between
    until: f32,
    after: f32,
    middle: f32,
    id: u32,
    line: u32,
    /// How many parts of an arc follow
    more: u32,
    layer: u32,
}
/// How long it takes from one speed over some way
fn time_over(from: f32, way: f32, acceleration: f32) -> f32 {
    if acceleration == 0.0 {
        0.0
    } else {
        (faster(from, way, acceleration) - from) / acceleration
    }
}
fn faster(from: f32, way: f32, acceleration: f32) -> f32 {
    max(0.0, sqr(from) + 2.0 * acceleration * way).sqrt()
}
fn allowed(acceleration: f32, to: f32, way: f32) -> f32 {
    max(0.0, sqr(to) - 2.0 * acceleration * way).sqrt()
}
impl Block {
    /// `calculate_trapezoid`
    fn shape(&mut self) {
        let over = |a: f32, b: f32, by: f32| if by == 0.0 { 0.0 } else { (sqr(b) - sqr(a)) / (2.0 * by) };
        let mut up = max(0.0, over(self.entry, self.cruise, self.acceleration));
        let down = max(0.0, over(self.cruise, self.exit, -self.acceleration));
        let mut between = self.way - up - down;
        self.middle = self.cruise;
        if between < 0.0 {
            let a = self.acceleration;
            let meet = if a == 0.0 { 0.0 } else { (2.0 * a * self.way - sqr(self.entry) + sqr(self.exit)) / (4.0 * a) };
            up = if meet < 0.0 {
                0.0
            } else if self.way < meet {
                self.way
            } else {
                meet
            };
            between = 0.0;
            self.middle = faster(self.entry, up, a);
        }
        self.until = up;
        self.after = up + between;
    }
    fn time(&self) -> f32 {
        let steady = if self.middle != 0.0 { (self.after - self.until) / self.middle } else { 0.0 };
        time_over(self.entry, self.until, self.acceleration)
            + steady
            + time_over(self.middle, self.way - self.after, -self.acceleration)
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    speed: f32,
    safe: f32,
    axes: [f64; 4],
    abs: [f64; 4],
    way: [f32; 4],
}
#[derive(Clone, Copy)]
struct Passed {
    line: u32,
    more: u32,
    time: f32,
}
/// One way to print
#[derive(Default)]
struct Machine {
    on: bool,
    print: f32,
    most_print: f32,
    retract: f32,
    most_retract: f32,
    travel: f32,
    most_travel: f32,
    /// How much more or less filament than the G-code says
    flow: f32,
    time: f64,
    first_layer: f32,
    /// After which line it stops, and when that is
    stops: Vec<(u32, f32)>,
    now: State,
    before: State,
    blocks: Vec<Block>,
    passed: Vec<Passed>,
}
impl Machine {
    /// Plans what there is, and lets all but the last `keep` pass.
    fn pass(&mut self, moves: Option<&mut [Move]>, keep: usize, more: f32) {
        let b = &mut self.blocks;
        if !self.on || b.len() < 2 {
            return;
        }
        for k in (1..b.len()).rev() {
            let (next, c) = (b[k], &mut b[k - 1]);
            if c.entry != c.most_entry || next.again {
                let new =
                    if c.long { c.most_entry } else { min(c.most_entry, allowed(-c.acceleration, next.entry, c.way)) };
                if c.entry != new {
                    c.entry = new;
                    c.again = true;
                }
            }
        }
        for k in 1..b.len() {
            let (p, c) = (b[k - 1], &mut b[k]);
            if !p.long && p.entry < c.entry {
                let new = allowed(-p.acceleration, p.entry, p.way);
                if new < c.entry {
                    c.entry = new;
                    c.again = true;
                }
            }
        }
        for k in 0..b.len() {
            let next = b.get(k + 1).map(|n| (n.entry, n.again));
            let c = &mut b[k];
            if next.is_none_or(|n| c.again || n.1) {
                c.exit = next.map_or(c.safe, |n| n.0);
                c.shape();
                c.again = false;
            }
        }
        let count = b.len() - keep;
        let mut none = [];
        let moves = moves.unwrap_or(&mut none);
        for (k, b) in self.blocks[..count].iter().enumerate() {
            let mut time = b.time();
            if k + 1 == count {
                time += more;
            }
            self.time += time as f64;
            if let Some(m) = moves.get_mut(b.id as usize) {
                m.time = time;
            }
            if b.layer == 1 {
                self.first_layer += time;
            }
            self.passed.push(Passed { line: b.line, more: b.more, time: self.time as f32 });
            let k = bound(self.stops.len(), |k| self.stops[k].0 < b.line);
            if let Some(s) = self.stops.get_mut(k) {
                s.1 = self.time as f32;
            }
        }
        self.blocks.drain(..count);
        if let Some(first) = self.blocks.first_mut() {
            first.most_entry = first.entry;
        }
    }
}

/// `std::lower_bound` and `std::upper_bound`: how many come before. Step for step, since stops that nothing follows have no time, so
/// that the list may not be in order.
fn bound(mut count: usize, before: impl Fn(usize) -> bool) -> usize {
    let mut first = 0;
    while count > 0 {
        let half = count / 2;
        if before(first + half) {
            first += half + 1;
            count -= half + 1;
        } else {
            count = half;
        }
    }
    first
}

/// How much filament goes where, in mm³
#[derive(Default)]
struct Used {
    tool: f64,
    role: f64,
    /// What is still pulled back, for each nozzle
    back: Vec<f64>,
    changed: bool,
    nozzles: BTreeMap<usize, f64>,
    tower: BTreeMap<usize, f64>,
    flush: BTreeMap<usize, f64>,
}
impl Used {
    fn add(&mut self, mut v: f64, nozzle: usize, parking: f64, loading: f64) {
        if nozzle >= self.back.len() {
            self.back.resize(nozzle + 1, parking);
        }
        if std::mem::replace(&mut self.changed, false) {
            v -= loading;
        }
        let back = &mut self.back[nozzle];
        *back -= v;
        if *back < 0.0 {
            v = -*back;
            *back = 0.0;
            self.tool += v;
            self.role += v;
        }
    }
    fn end_tool(&mut self, nozzle: usize) {
        if self.tool != 0.0 {
            *self.nozzles.entry(nozzle).or_default() += self.tool;
            self.tool = 0.0;
        }
        self.changed = true;
    }
    fn end_role(&mut self, nozzle: usize, role: u8) {
        if self.role != 0.0 && role == TOWER {
            *self.tower.entry(nozzle).or_default() += self.role;
        }
        self.role = 0.0;
    }
}

type Place = [f64; 4];
#[derive(Clone, Copy)]
struct Go {
    to: [Option<f64>; 4],
    speed: Option<f64>,
    /// It is part of an arc.
    arc: bool,
    more: u32,
}
pub struct Estimate {
    set: Settings,
    nozzles: Vec<Nozzle>,
    loads: Vec<f32>,
    unloads: Vec<f32>,
    reader: Option<Reader>,
    m: Core,
}
/// What changes on the way
struct Core {
    machines: [Machine; 2],
    limits: Limits,
    used: Used,
    moves: Vec<Move>,
    start: Place,
    end: Place,
    saved: Place,
    origin: Place,
    stored: (Place, f32),
    inches: bool,
    relative: bool,
    relative_filament: bool,
    speed: f32,
    speed_factor: [f32; 2],
    wiping: bool,
    flushing: bool,
    no_filament: bool,
    unloaded: bool,
    envelope: bool,
    seam: bool,
    role: u8,
    nozzle: u8,
    layer: u32,
    line: u32,
    width: f32,
    height: f32,
    forced_width: f32,
    forced_height: f32,
    printed_z: f32,
}

/// The place of a word that begins with a letter
fn word(l: &Line, letter: u8) -> Option<&[u8]> {
    let s = &l.raw;
    let ends = |c: u8| matches!(c, b' ' | b'\t' | b';' | b'\r' | b'\n' | 0);
    let skip = |mut k: usize, f: &dyn Fn(u8) -> bool| {
        while k < s.len() && f(s[k]) {
            k += 1;
        }
        k
    };
    let blank = |c: u8| c == b' ' || c == b'\t';
    let mut k = skip(skip(0, &blank), &|c| !ends(c));
    loop {
        k = skip(k, &blank);
        let c = *s.get(k)?;
        if ends(c) {
            return None;
        }
        if c == letter {
            return Some(&s[k + 1..]);
        }
        k = skip(k, &|c| !ends(c));
    }
}
fn has(l: &Line, letter: u8) -> bool {
    word(l, letter).is_some()
}
fn number(s: &[u8]) -> Option<f32> {
    let (v, n) = real::<f64>(s)?;
    s.get(n).is_none_or(|c| matches!(c, b' ' | b'\t' | b';' | b'\r' | b'\n' | 0)).then_some(v as f32)
}
fn value(l: &Line, letter: u8) -> Option<f32> {
    number(word(l, letter)?)
}

impl Estimate {
    pub fn new(set: Settings, nozzles: &[Nozzle], loads: &[f32], unloads: &[f32]) -> Estimate {
        let machine = |mode: usize| {
            let or = |v: f32, other: f32| if v > 0.0 { v } else { other };
            let l = &set.limits;
            let (print, retract, travel) = (l.print.at(mode), l.retract.at(mode), l.travel.at(mode));
            Machine {
                on: mode == 0 || set.silent != 0,
                most_print: print,
                print: or(print, 1500.0),
                most_retract: retract,
                retract: or(retract, 1500.0),
                most_travel: travel,
                travel: or(travel, 1250.0),
                flow: 1.0,
                ..Machine::default()
            }
        };
        let none = Move {
            to: [0.0; 3],
            width: 0.0,
            height: 0.0,
            speed: 0.0,
            time: 0.0,
            layer: 0,
            kind: Kind::Noop,
            role: 0,
            nozzle: 0,
        };
        let zero = [0.0; 4];
        let m = Core {
            machines: [machine(0), machine(1)],
            limits: set.limits,
            used: Used::default(),
            moves: vec![none],
            start: zero,
            end: zero,
            saved: zero,
            origin: zero,
            stored: ([f32::MAX as f64; 4], f32::MAX),
            inches: false,
            relative: false,
            relative_filament: false,
            speed: 0.0,
            speed_factor: [1.0; 2],
            wiping: false,
            flushing: false,
            no_filament: false,
            unloaded: true,
            envelope: false,
            seam: false,
            role: 0,
            nozzle: 0,
            layer: 0,
            line: 0,
            width: 0.0,
            height: 0.0,
            forced_width: 0.0,
            forced_height: 0.0,
            printed_z: 0.0,
        };
        let reader = Some(Reader { at: [0.0; 5], filament: set.filament as u8, relative: set.relative != 0 });
        Estimate { set, nozzles: nozzles.to_vec(), loads: loads.to_vec(), unloads: unloads.to_vec(), reader, m }
    }
    pub fn feed(&mut self, text: &[u8]) {
        if let Some(mut reader) = self.reader.take() {
            reader.each(text, |_, l| self.line(l));
            self.reader = Some(reader);
        }
    }
    fn is(&self, all: &[i32]) -> bool {
        all.contains(&self.set.flavor)
    }

    fn line(&mut self, l: &Line) {
        self.m.start = self.m.end;
        let c = command(&l.raw);
        if c.len() < 2 {
            let from = l.raw.iter().take_while(|c| matches!(c, b' ' | 9..=13)).count();
            if let [b';', rest @ ..] = &l.raw[from..] {
                if rest.len() > 1 {
                    self.remark(rest);
                }
            }
            return;
        }
        let name: &[u8] = &c[1..];
        match (c[0].to_ascii_uppercase(), name) {
            (b'G', b"0" | b"1") => {
                let to = std::array::from_fn(|k| l.has(k).then(|| l.to[k] as f64));
                self.go(Go { to, speed: l.has(F).then(|| l.to[F] as f64), arc: false, more: 0 });
            }
            (b'G', b"2") => self.arc(l, true),
            (b'G', b"3") => self.arc(l, false),
            (b'G', b"10") => {
                if !(self.is(&[REPRAP]) && value(l, b'S').is_some()) {
                    self.store(Kind::Retract);
                }
            }
            (b'G', b"22") => self.store(Kind::Retract),
            (b'G', b"11" | b"23") => self.store(Kind::Unretract),
            (b'G', b"20") => self.m.inches = true,
            (b'G', b"21") => self.m.inches = false,
            (b'G', b"28") => {
                let some: [bool; 3] = b"XYZ".map(|c| has(l, c));
                let all = !some.contains(&true);
                let to = std::array::from_fn(|k| (k < 3 && (all || some[k])).then_some(0.0));
                self.go(Go { to, speed: None, arc: false, more: 0 });
            }
            (b'G', b"60") if self.is(&[MARLIN_OLD, MARLIN]) => self.m.saved = self.m.end,
            (b'G', b"61") if self.is(&[MARLIN_OLD, MARLIN]) => {
                let all = (0..4).all(|k| !l.has(k));
                for k in (0..4).filter(|k| all || l.has(*k)) {
                    self.m.end[k] = self.m.saved[k];
                }
                if l.has(F) {
                    self.m.speed = self.m.speed_factor[0] * l.to[F];
                }
                self.store(Kind::Travel);
            }
            (b'G', b"90") => self.m.relative = false,
            (b'G', b"91") => self.m.relative = true,
            (b'G', b"92") => {
                let by = if self.m.inches { INCH } else { 1.0 };
                for k in (0..3).filter(|k| l.has(*k)) {
                    self.m.origin[k] = self.m.end[k] - (l.to[k] * by) as f64;
                }
                if l.has(E) {
                    self.m.end[E] = (l.to[E] * by) as f64;
                } else {
                    self.wait(0.0);
                }
                if (0..4).all(|k| !l.has(k)) && !l.has(OTHER) {
                    self.m.origin = self.m.end;
                }
            }
            (b'M', _) => self.machine(name, l),
            (b'T', _) => self.tool(c),
            _ => {}
        }
    }
    /// Those that begin with an M
    fn machine(&mut self, name: &[u8], l: &Line) {
        let m = &mut self.m;
        // The silent way to print has its own limits only from the first move on.
        let modes = if m.envelope { 0..2 } else { 0..1 };
        let given = |k: usize| l.has(k).then(|| l.to[k]);
        match name {
            b"1" => self.wait(0.0),
            b"82" => m.relative_filament = false,
            b"83" => m.relative_filament = true,
            b"108" | b"135" => {
                if self.is(&[if name == b"108" { SAILFISH } else { MAKERWARE }]) {
                    if let Some(k) = l.raw.iter().position(|c| *c == b'T') {
                        self.tool(&l.raw[k..]);
                    }
                }
            }
            b"132" => {
                for (k, c) in b"XYZE".iter().enumerate() {
                    if has(l, *c) {
                        m.origin[k] = 0.0;
                    }
                }
            }
            b"201" => {
                let inch = m.inches && ![SPRINTER, REPRAP].contains(&self.set.flavor);
                let by = if inch { INCH } else { 1.0 };
                for mode in modes {
                    (0..4).for_each(|k| given(k).into_iter().for_each(|v| m.limits.acceleration[k].set(mode, v * by)));
                }
            }
            b"203" if self.set.flavor != REPETIER => {
                let seconds = [MARLIN_OLD, MARLIN, SMOOTHIE].contains(&self.set.flavor);
                let by = if seconds { 1.0 } else { MINUTE };
                for mode in modes {
                    (0..4).for_each(|k| given(k).into_iter().for_each(|v| m.limits.speed[k].set(mode, v * by)));
                }
            }
            b"204" => {
                let [s, p, r, t] = b"SPRT".map(|c| value(l, c));
                for mode in modes {
                    let c = &mut m.machines[mode];
                    let upto = |v: f32, most: f32| if most == 0.0 { v } else { min(v, most) };
                    if let Some(s) = s {
                        c.print = upto(s, c.most_print);
                        c.travel = upto(s, c.most_travel);
                    }
                    if let Some(p) = p.filter(|_| s.is_none()) {
                        c.print = upto(p, c.most_print);
                    }
                    if let Some(v) = if s.is_some() { t } else { r } {
                        c.retract = upto(v, c.most_retract);
                    }
                    if let Some(t) = t.filter(|_| s.is_none()) {
                        c.travel = upto(t, c.most_travel);
                    }
                }
            }
            b"205" => {
                let (s, t) = (value(l, b'S'), value(l, b'T'));
                for mode in modes {
                    if let Some(v) = given(X) {
                        m.limits.jerk[X].set(mode, v);
                        m.limits.jerk[Y].set(mode, v);
                    }
                    for k in Y..=E {
                        given(k).into_iter().for_each(|v| m.limits.jerk[k].set(mode, v));
                    }
                    s.into_iter().for_each(|v| m.limits.least_print.set(mode, v));
                    t.into_iter().for_each(|v| m.limits.least_travel.set(mode, v));
                }
            }
            b"220" if [MARLIN_OLD, MARLIN, KLIPPER].contains(&self.set.flavor) => {
                let f = &mut self.m.speed_factor;
                if has(l, b'B') {
                    f[1] = f[0];
                }
                if let Some(v) = value(l, b'S') {
                    f[0] = v * 0.01;
                }
                if has(l, b'R') {
                    f[0] = f[1];
                }
            }
            b"221" => {
                if let Some(v) = value(l, b'S').filter(|_| value(l, b'T').is_none()) {
                    m.machines.iter_mut().for_each(|c| c.flow = v * 0.01);
                }
            }
            b"401" if self.set.flavor == REPETIER => m.stored = (m.start.map(|v| v as f32 as f64), m.speed),
            b"402" if self.set.flavor == REPETIER => {
                // It only takes them all back, or none.
                let all = !b"XYZ".iter().any(|c| has(l, *c));
                let (at, speed) = m.stored;
                for k in (0..4).filter(|k| (*k == E || all) && at[*k] != f32::MAX as f64) {
                    m.start[k] = at[k];
                }
                if speed != f32::MAX {
                    m.speed = speed;
                }
            }
            b"566" => {
                for mode in 0..2 {
                    (0..4).for_each(|k| given(k).into_iter().for_each(|v| m.limits.jerk[k].set(mode, v * MINUTE)));
                }
            }
            b"702" if has(l, b'C') => {
                m.unloaded = true;
                self.wait(0.0);
            }
            _ => {}
        }
    }
    fn tool(&mut self, c: &[u8]) {
        let Whole::Is(n @ 0..=255) = whole(&c[1..], i32::MIN as i64, i32::MAX as i64) else { return };
        if !c[1..].iter().all(|c| c.is_ascii_digit()) || n as u8 == self.m.nozzle {
            return;
        }
        if (n as usize) < self.nozzles.len() {
            let old = self.m.nozzle as usize;
            self.m.used.end_role(old, self.m.role);
            self.m.used.end_tool(old);
            self.m.nozzle = n as u8;
            let time = |list: &[f32], k: usize, unloaded: bool| {
                if list.is_empty() || unloaded {
                    0.0
                } else {
                    *list.get(k).unwrap_or(&list[0])
                }
            };
            let more = if self.set.xl != 0 {
                4.5
            } else {
                time(&self.unloads, old, self.m.unloaded) + time(&self.loads, n as usize, false)
            };
            self.m.unloaded = false;
            self.wait(more);
        }
        self.store(Kind::Tool);
    }

    fn remark(&mut self, s: &[u8]) {
        let m = &mut self.m;
        if let Some(role) = s.strip_prefix(b"TYPE:") {
            m.used.end_role(m.nozzle as usize, m.role);
            let k = ROLES.iter().position(|r| r.as_bytes() == role).or((role == b"Skirt").then_some(9));
            m.role = k.map_or(0, |k| k as u8 + 1);
            m.seam |= m.role == OUTER;
        } else if s.starts_with(b"WIPE_START") {
            m.wiping = true;
        } else if s.starts_with(b"WIPE_END") {
            m.wiping = false;
        } else if s.starts_with(b"FLUSH_START") {
            m.flushing = true;
        } else if s.starts_with(b"FLUSH_END") {
            m.flushing = false;
        } else if s.starts_with(b"EXCLUDE_E_START") {
            m.no_filament = true;
        } else if s.starts_with(b"EXCLUDE_E_END") {
            m.no_filament = false;
        } else if let Some(v) = s.strip_prefix(b"HEIGHT:") {
            if let Some((v, _)) = real(v).filter(|r| r.1 == v.len()) {
                m.forced_height = v;
            }
        } else if let Some(v) = s.strip_prefix(b"WIDTH:") {
            if let Some((v, _)) = real(v).filter(|r| r.1 == v.len()) {
                m.forced_width = v;
            }
        } else if s.starts_with(b"COLOR_CHANGE") {
            let mut nozzle = 0;
            // Commas in a row count as one.
            let part = s.iter().position(|c| *c == b',').map(|k| &s[k..]);
            let part = part.map(|s| &s[s.iter().take_while(|c| **c == b',').count()..]);
            if let Some([b'T', rest @ ..]) = part {
                let rest = rest.split(|c| *c == b',').next().unwrap_or(rest);
                match whole(rest, i32::MIN as i64, i32::MAX as i64) {
                    Whole::Is(n @ 0..=255) if rest.iter().all(|c| c.is_ascii_digit()) => nozzle = n as u8,
                    _ => return,
                }
            }
            if m.nozzle == nozzle {
                self.store(Kind::Color);
                self.wait(0.0);
            }
        } else if s == b"PAUSE_PRINT" {
            self.store(Kind::Pause);
            self.wait(0.0);
        } else if s == b"CUSTOM_GCODE" {
            self.store(Kind::Custom);
        } else if s == b"LAYER_CHANGE" {
            m.layer += 1;
        }
    }

    /// `simulate_st_synchronize`: the printer stops until all moves are done, and some more.
    fn wait(&mut self, more: f32) {
        self.pass(0, more);
    }
    fn pass(&mut self, keep: usize, more: f32) {
        let m = &mut self.m;
        let [a, b] = &mut m.machines;
        a.pass(Some(&mut m.moves), keep, more);
        b.pass(None, keep, more);
    }
    fn store(&mut self, kind: Kind) {
        let m = &mut self.m;
        let o = self.nozzles[m.nozzle as usize].offset;
        m.moves.push(Move {
            to: [m.end[X] as f32 + o[0], m.end[Y] as f32 + o[1], (m.end[Z] - self.set.z_offset as f64) as f32],
            width: if kind == Kind::Wipe { 0.05 } else { m.width },
            height: if kind == Kind::Wipe { 0.05 } else { m.height },
            speed: m.speed,
            time: 0.0,
            layer: m.layer.max(1) - 1,
            kind: if m.flushing { Kind::Flush } else { kind },
            role: m.role,
            nozzle: m.nozzle,
        });
        if matches!(kind, Kind::Color | Kind::Pause) {
            m.machines.iter_mut().filter(|c| c.on).for_each(|c| c.stops.push((m.line, 0.0)));
        }
    }

    fn area(&self) -> f32 {
        PI as f32 * sqr(0.5 * self.nozzles[self.m.nozzle as usize].diameter)
    }
    /// `extract_absolute_position_on_axis`
    fn place(&self, k: usize, v: Option<f64>, area: f64) -> f64 {
        let m = &self.m;
        let Some(v) = v else { return m.start[k] };
        let mut v = v * if m.inches { INCH as f64 } else { 1.0 };
        if k == E && self.set.volumetric != 0 {
            v /= area;
        }
        if m.relative || k == E && m.relative_filament {
            m.start[k] + v
        } else {
            m.origin[k] + v
        }
    }

    fn go(&mut self, g: Go) {
        let area = self.area();
        let wide = self.nozzles[self.m.nozzle as usize].diameter;
        let end = std::array::from_fn(|k| self.place(k, g.to[k], area as f64));
        let set = &self.set;
        let m = &mut self.m;
        m.line += 1;
        m.envelope = true;
        m.end = end;
        if let Some(v) = g.speed {
            m.speed = (m.speed_factor[0] as f64 * v * MINUTE as f64) as f32;
        }
        let d: Place = std::array::from_fn(|k| m.end[k] - m.start[k]);
        if d.iter().all(|d| *d == 0.0) {
            return;
        }
        let volume = (area as f64 * d[E]) as f32;
        if volume != 0.0 && !m.no_filament {
            let nozzle = m.nozzle as usize;
            if !m.flushing {
                m.used.add(volume as f64, nozzle, (area * set.parking) as f64, (area * set.loading) as f64);
            } else if volume > 0.0 {
                *m.used.flush.entry(nozzle).or_default() += volume as f64;
                *m.used.nozzles.entry(nozzle).or_default() += volume as f64;
            }
        }
        let flat = d[X] != 0.0 || d[Y] != 0.0;
        let moves = flat || d[Z] != 0.0;
        let kind = if m.wiping {
            Kind::Wipe
        } else if d[E] < 0.0 {
            if moves {
                Kind::Travel
            } else {
                Kind::Retract
            }
        } else if d[E] > 0.0 {
            if flat {
                Kind::Extrude
            } else if moves {
                Kind::Travel
            } else {
                Kind::Unretract
            }
        } else {
            Kind::Travel
        };
        let xyz2 = d[X] * d[X] + d[Y] * d[Y] + d[Z] * d[Z];
        if kind == Kind::Extrude {
            let far = xyz2.sqrt() as f32;
            if m.forced_height > 0.0 {
                m.height = m.forced_height;
            } else if m.layer == 0 {
                m.height = if m.end[Z] > 0.0 { min(m.end[Z] as f32, 2.0) } else { set.first_height + set.z_offset };
            } else if !g.arc && m.end[Z] > m.printed_z as f64 + SMALL && d[Z] == 0.0 {
                m.height = (m.end[Z] - m.printed_z as f64) as f32;
            }
            if m.height == 0.0 {
                m.height = 0.2;
            }
            if !g.arc {
                m.printed_z = m.end[Z] as f32;
            }
            let r = 0.5 * wide;
            let cut = |r: f32| (PI * sqr(r) as f64) as f32 as f64;
            m.width = if m.forced_width > 0.0 {
                m.forced_width
            } else if m.role == OUTER {
                (d[E] * cut(1.05 * r) / (far * m.height) as f64) as f32
            } else if m.role == BRIDGE || m.role == 0 {
                (wide as f64 * (d[E] / far as f64).sqrt()) as f32
            } else {
                (d[E] * cut(r) / (far * m.height) as f64 + ((1.0 - 0.25 * PI) as f32 * m.height) as f64) as f32
            };
            if m.width == 0.0 {
                m.width = 0.4;
            }
            m.width = min(m.width, max(2.0, 4.0 * m.height));
        }
        let far2 = xyz2 as f32;
        let far = if far2 > 0.0 { far2.sqrt() } else { d[E].abs() as f32 };
        for mode in 0..2 {
            if m.machines[mode].on {
                let block = plan(&mut m.machines[mode], &m.limits, mode, &d, far, m.speed, kind);
                m.machines[mode].blocks.push(Block {
                    id: m.moves.len() as u32,
                    line: m.line,
                    more: g.more,
                    layer: m.layer.max(1),
                    ..block
                });
            }
        }
        if m.machines[0].blocks.len() > 256 {
            self.pass(64, 0.0);
        }
        let m = &mut self.m;
        if m.seam && (kind != Kind::Extrude || (m.role != OUTER && m.role != OVERHANG)) {
            let to = m.moves[m.moves.len() - 1].to;
            self.store(Kind::Seam);
            self.m.seam = false;
            if let Some(last) = self.m.moves.last_mut() {
                last.to = to;
            }
        } else if kind == Kind::Extrude && m.role == OUTER {
            m.seam = true;
        }
        self.store(kind);
    }

    /// `process_G2_G3`: an arc, in the pieces that the printer makes of it
    fn arc(&mut self, l: &Line, right: bool) {
        let area = self.area();
        let to: Place = std::array::from_fn(|k| self.place(k, l.has(k).then(|| l.to[k] as f64), area as f64));
        let start = self.m.start;
        let mut c = [0f32; 2];
        if has(l, b'R') {
            let Some(r) = value(l, b'R').filter(|r| *r != 0.0) else { return };
            // `arc_center`
            let (a, b) = ([start[X] as f32, start[Y] as f32], [to[X] as f32, to[Y] as f32]);
            let v = [b[0] - a[0], b[1] - a[1]];
            let q2 = v[0] * v[0] + v[1] * v[1];
            let t2 = r * r / q2 - 0.25;
            let t = if t2 > 0.0 { t2.sqrt() } else { 0.0 };
            let (mid, up) = ([0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])], [-v[1] * t, v[0] * t]);
            let by = if (r > 0.0) == !right { 1.0 } else { -1.0 };
            c = std::array::from_fn(|k| (((mid[k] + by * up[k]) as f64) - start[k]) as f32);
        } else {
            let (i, j) = (word(l, b'I'), word(l, b'J'));
            if i.is_none() && j.is_none() {
                return;
            }
            for (k, s) in [i, j].into_iter().enumerate() {
                if let Some(s) = s {
                    let Some(v) = number(s) else { return };
                    c[k] = v;
                }
            }
        }
        if self.m.inches {
            c = c.map(|v| v * INCH);
        }
        let center = [start[X] + c[0] as f64, start[Y] + c[1] as f64];
        let speed = l.has(F).then(|| self.m.speed_factor[0] * l.to[F] * MINUTE);
        let filament = l.has(E).then(|| (to[E] - start[E]) as f32);
        let (a, b) = ([start[X] - center[0], start[Y] - center[1]], [to[X] - center[0], to[Y] - center[1]]);
        let up = to[Z] - start[Z];
        let angle = if (to[X] - start[X]).abs() < SMALL && (to[Y] - start[Y]).abs() < SMALL {
            2.0 * PI
        } else {
            let mut angle = atan2(a[0] * b[1] - a[1] * b[0], a[0] * b[0] + a[1] * b[1]);
            if angle < 0.0 {
                angle += 2.0 * PI;
            }
            if right {
                angle -= 2.0 * PI;
            }
            angle
        };
        let r = (a[0] * a[0] + a[1] * a[1]).sqrt();
        let length = angle * r;
        if (length * length + up * up).sqrt() < 0.001 {
            return;
        }
        let mut last = start;
        // A piece to some place. The first one sets the speed.
        let mut piece = |to: Place, up: bool, speed: Option<f32>, more: u32, s: &mut Estimate| {
            s.m.start = s.m.end;
            let mut p = to;
            if s.m.relative {
                (0..4).for_each(|k| p[k] -= last[k]);
            } else if s.m.relative_filament {
                p[E] -= last[E];
            }
            if s.set.volumetric != 0 {
                p[E] *= area as f64;
            }
            let p = p.map(|v| v / if s.m.inches { INCH as f64 } else { 1.0 });
            let to4 = [Some(p[X]), Some(p[Y]), up.then_some(p[Z]), filament.map(|_| p[E])];
            s.go(Go { to: to4, speed: speed.map(|v| v as f64), arc: true, more });
            last = to;
        };
        // Exact again after so many pieces
        const EXACT: usize = 25;
        // An arc that ends where it begins can have a radius without end. The original never gets past it.
        const MOST: usize = 1_000_000;
        let count;
        if self.set.flavor == MARLIN {
            let speed_now = speed.unwrap_or(self.m.speed);
            let r = (c[0] * c[0] + c[1] * c[1] + 0.0).sqrt();
            let step = min((8.0 * r * 0.02).sqrt(), speed_now * (1.0 / 50.0));
            let step = step.clamp(0.1, 2.0);
            let flat = (r as f64 * angle.abs()) as f32;
            count = ((flat / step + 0.8) as usize).clamp(1, MOST);
            if count > 1 {
                let part = 1.0 / count as f32;
                let turn = angle as f32 * part;
                let (cos1, sin1) = (cosf(turn), sinf(turn));
                let z = (up * part as f64) as f32;
                let e = filament.map_or(0.0, |v| v * part);
                let mut v = [-c[0], -c[1]];
                let mut now = [0.0, 0.0, start[Z], start[E]];
                let mut left = EXACT;
                for i in 1..count {
                    left -= 1;
                    if left > 0 {
                        v = [v[0] * cos1 - v[1] * sin1, v[0] * sin1 + v[1] * cos1];
                    } else {
                        left = EXACT;
                        let t = i as f32 * turn;
                        let (cos, sin) = (cosf(t), sinf(t));
                        v = [-c[0] * cos + c[1] * sin, -c[0] * sin - c[1] * cos];
                    }
                    now = [center[0] + v[0] as f64, center[1] + v[1] as f64, now[Z] + z as f64, now[E] + e as f64];
                    piece(now, z != 0.0, speed.filter(|_| i == 1), (count - i) as u32, self);
                }
            }
        } else {
            let (off, angle1) = (0.0125, angle.abs());
            let d = r - off;
            count = if d >= SMALL {
                ((angle1 / (2.0 * acos(d / r))).ceil() as usize).min(MOST)
            } else if angle1 < PI || r * (1.0 + cos(PI - 0.5 * angle1)) < off {
                1
            } else {
                2
            };
            let part = 1.0 / count as f64;
            let turn = angle * part;
            let (z, e) = (up * part, filament.map_or(0.0, |v| v as f64 * part));
            let turn2 = turn * turn;
            let (cos1, sin1) = (1.0 - 0.5 * turn2, turn - turn2 * turn / 6.0);
            let mut v = a;
            let mut now = start;
            let mut left = EXACT;
            for i in 1..count {
                if left == 0 {
                    let t = i as f64 * turn;
                    let (cos, sin) = (cos(t), sin(t));
                    let c = c.map(|v| v as f64);
                    v = [-c[0] * cos + c[1] * sin, -c[0] * sin - c[1] * cos];
                    left = EXACT;
                } else {
                    left -= 1;
                    let y = (v[0] * sin1 + v[1] * cos1) as f32;
                    v = [v[0] * cos1 - v[1] * sin1, y as f64];
                }
                now = [center[0] + v[0], center[1] + v[1], now[Z] + z, now[E] + e];
                piece(now, z != 0.0, speed.filter(|_| i == 1), (count - i) as u32, self);
            }
        }
        piece(to, up != 0.0, speed.filter(|_| count == 1), 0, self);
    }
}

/// Plans one move after those before it. `d`: how far it goes on each axis, `far`: in all
fn plan(c: &mut Machine, limits: &Limits, mode: usize, d: &Place, far: f32, speed: f32, kind: Kind) -> Block {
    let part = 1.0 / far;
    let least = if d[E] == 0.0 { &limits.least_travel } else { &limits.least_print };
    c.now.speed = if least.count == 0 { speed } else { max(speed, least.at(mode)) };
    let mut factor = 1f32;
    for k in 0..4 {
        let mut v = c.now.speed as f64 * d[k] * part as f64;
        if k == E {
            v *= c.flow as f64;
        }
        c.now.axes[k] = v;
        c.now.abs[k] = v.abs();
        let most = limits.speed[k].at(mode);
        if v != 0.0 && most != 0.0 {
            factor = min(factor, (most as f64 / v.abs()) as f32);
        }
    }
    let cruise = factor * c.now.speed;
    if factor < 1.0 {
        for k in 0..4 {
            c.now.axes[k] *= factor as f64;
            c.now.abs[k] *= factor as f64;
        }
    }
    let mut acceleration = if kind == Kind::Travel {
        c.travel
    } else if d[..3].iter().all(|d| *d == 0.0) && d[E] != 0.0 {
        c.retract
    } else {
        c.print
    };
    for k in 0..4 {
        let most = limits.acceleration[k].at(mode);
        let scale = (d[k].abs() * part as f64) as f32;
        if acceleration * scale > most {
            acceleration = most / scale;
        }
    }
    let goes = !c.blocks.is_empty() && c.before.speed > 0.0001;
    let mut entry = 0f32;
    let mut exit = 0f32;
    let deviation = limits.junction.at(mode);
    if deviation > 0.0 {
        c.now.way = d.map(|d| d as f32 / far);
        if goes {
            let (a, b) = (c.before.way, c.now.way);
            let p: [f32; 4] = std::array::from_fn(|k| -a[k] * b[k]);
            let mut cos = (p[0] + p[2]) + (p[1] + p[3]);
            if cos <= 0.999999 {
                cos = max(cos, -0.999999);
                let v: [f32; 4] = std::array::from_fn(|k| b[k] - a[k]);
                let long = v.iter().fold(0f32, |s, v| s + sqr(*v)).sqrt();
                let mut most = acceleration;
                for k in 0..4 {
                    let v = v[k] / long;
                    if v != 0.0 {
                        most = min(most, (limits.acceleration[k].at(mode) / v).abs());
                    }
                }
                let half = (0.5 * (1.0 - cos)).sqrt();
                let mut speed2 = (most * deviation * half) / (1.0 - half);
                if far < 1.0 && cos < -std::f32::consts::FRAC_1_SQRT_2 {
                    let t = -cos;
                    let sum = -242.719_96 + t * 84.314_66;
                    let sum = 29.661_54 + t * (-131.112_35 + t * (262.813_06 + t * sum));
                    let asin = 0.032_843_707 + t * (-1.451_838_4 + t * sum);
                    let angle = PI as f32 * 90.0 / 180.0 + -asin;
                    speed2 = min(speed2, (far * most) / angle);
                }
                speed2 = min(speed2, min(sqr(cruise), sqr(c.before.speed)));
                entry = speed2.sqrt();
            }
        }
    } else {
        let mut safe = cruise;
        for k in 0..4 {
            let most = limits.jerk[k].at(mode);
            if c.now.abs[k] > most as f64 {
                safe = min(safe, most);
            }
        }
        c.now.safe = safe;
        exit = safe;
        entry = safe;
        if goes {
            let before = c.before.speed;
            let slower = before > cruise;
            let ratio = if slower { cruise / before } else { before / cruise };
            entry = if slower { cruise } else { before };
            let (mut v_factor, mut limited) = (1f32, false);
            for k in 0..4 {
                let (mut out, mut into) = (c.before.axes[k] as f32, c.now.axes[k] as f32);
                if slower {
                    out *= ratio;
                }
                if limited {
                    out *= v_factor;
                    into *= v_factor;
                }
                let jerk = if out > into {
                    if into > 0.0 || out < 0.0 {
                        out - into
                    } else {
                        max(out, -into)
                    }
                } else if into < 0.0 || out > 0.0 {
                    into - out
                } else {
                    max(-out, into)
                };
                let most = limits.jerk[k].at(mode);
                if jerk > most {
                    v_factor *= most / jerk;
                    limited = true;
                }
            }
            if limited {
                entry *= v_factor;
            }
            let nearly = entry * 0.99;
            if c.before.safe > nearly && safe > nearly {
                entry = safe;
            }
        }
    }
    let can = allowed(-acceleration, c.now.safe, far);
    let mut b = Block {
        way: far,
        acceleration,
        most_entry: entry,
        safe: c.now.safe,
        entry: min(entry, can),
        cruise,
        exit,
        long: cruise <= can,
        again: true,
        until: 0.0,
        after: 0.0,
        middle: 0.0,
        id: 0,
        line: 0,
        more: 0,
        layer: 0,
    };
    b.shape();
    c.before = c.now;
    b
}

/// What comes out at the end
#[derive(Default)]
pub struct Done {
    pub text: Vec<u8>,
    /// Usual and silent, for the whole print and its first layer
    pub times: [f64; 2],
    pub first_layers: [f32; 2],
    pub used: Vec<f64>,
    pub tower: Vec<f64>,
    pub flush: Vec<f64>,
    /// For each nozzle: mm, cm³, g and what it costs
    pub filament: [Vec<f64>; 4],
    pub grams: f64,
    pub cost: f64,
    /// Lines that change to a tool that there is not
    pub wrong: Vec<u8>,
}
/// `get_time_dhms`
pub fn duration(mut t: f32) -> String {
    let mut take = |size: f32| {
        let n = (t / size) as i32;
        t -= n as f32 * size;
        n
    };
    let (d, h, m) = (take(86400.0), take(3600.0), take(60.0));
    match (d, h, m) {
        (1.., _, _) => format!("{d}d {h}h {m}m {}s", t as i32),
        (_, 1.., _) => format!("{h}h {m}m {}s", t as i32),
        (_, _, 1..) => format!("{m}m {}s", t as i32),
        _ => format!("{}s", t.round() as i32),
    }
}
fn minutes(t: f32) -> i32 {
    ((t + 0.5) / 60.0) as i32
}

/// The lines that wait to be written, with how much time has passed at each
struct Lines<'a> {
    machines: &'a [Machine; 2],
    all: VecDeque<(Vec<u8>, [f32; 2])>,
    now: [f32; 2],
    at: usize,
    /// Only an XL may still put something in front of what is there.
    waits: bool,
    out: Vec<u8>,
}
impl Lines<'_> {
    fn push(&mut self, line: &[u8]) {
        if self.waits {
            self.all.push_back((line.to_vec(), self.now));
        } else {
            self.out.extend_from_slice(line);
        }
    }
    /// Finds how much time has passed after a line. Gives how many moves are inside of it, if it is an arc.
    fn update(&mut self, moves: bool, arc: bool, count: u32) -> u32 {
        if !moves {
            return 0;
        }
        let passed = &self.machines[0].passed;
        let mut count = count + 1;
        while passed.get(self.at).is_some_and(|p| p.line < count) {
            self.at += 1;
        }
        let mut inside = 0;
        if passed.get(self.at).is_none_or(|p| p.line > count) {
            return 0;
        }
        while arc && passed.get(self.at).is_some_and(|p| p.more > 0) {
            self.at += 1;
            count += 1;
            inside += 1;
        }
        if let Some(p) = passed.get(self.at).filter(|p| p.line == count) {
            self.now[0] = p.time;
            if let Some(p) = self.machines[1].passed.get(self.at) {
                self.now[1] = p.time;
            }
        }
        inside
    }
    /// Lets a tool that is needed now heat up in time, with commands up to two minutes before
    fn heat(&mut self, name: &[u8], tool: i32, temperature: i32) {
        let ends = |s: &[u8]| {
            let c = command(s);
            c == name || c == b"G28" || c == b"G29"
        };
        let mut from = self.all.len();
        let mut last = 0f32;
        for i in 0..10 {
            let since = self.now[0] - (i + 1) as f32 * (120.0 / 10.0);
            let mut k = from;
            while k > 0 && self.all[k - 1].1[0] > since && !ends(&self.all[k - 1].0) {
                let line = &mut self.all[k - 1].0;
                if command(line) == b"M104" && find(line, "cooldown").is_some() {
                    let l = Line { raw: line.strip_suffix(b"\n").unwrap_or(line).to_vec(), to: [0.0; 5], has: 0 };
                    if value(&l, b'T').is_some_and(|v| v as i32 == tool) {
                        *line = b"; removed M104\n".to_vec();
                    }
                }
                k -= 1;
            }
            if k > 0 && ends(&self.all[k - 1].0) {
                break;
            }
            if k > 0 && k != from && self.all[k - 1].1[0] != last {
                let times = self.all[k - 1].1;
                last = times[0];
                let mut s = format!("M104.1 T{tool} P{}", (self.now[0] - last).round() as i32);
                if !self.machines[1].passed.is_empty() {
                    s += &format!(" Q{}", (self.now[1] - times[1]).round() as i32);
                }
                s += &format!(" S{temperature}\n");
                self.all.insert(k, (s.into_bytes(), times));
                from = k;
            }
        }
    }
    fn write(&mut self, all: bool) {
        while self.all.front().is_some_and(|l| all || l.1[0] < self.now[0] - 1.1 * 120.0) {
            if let Some((s, _)) = self.all.pop_front() {
                self.out.extend_from_slice(&s);
            }
        }
    }
}

impl Estimate {
    pub fn moves(&self) -> &[Move] {
        &self.m.moves
    }
    /// The rest of the time, and the file again with times and filament in it
    pub fn finish(&mut self, text: &[u8]) -> Done {
        self.pass(0, 0.0);
        let (nozzle, role) = (self.m.nozzle as usize, self.m.role);
        self.m.used.end_tool(nozzle);
        self.m.used.end_role(nozzle, role);
        let mut done = Done::default();
        let count = self.nozzles.len();
        let by = self.set.compensation;
        let list = |m: &BTreeMap<usize, f64>| (0..count).map(|k| m.get(&k).map_or(-1.0, |v| v * by)).collect();
        let used = &self.m.used;
        (done.used, done.tower, done.flush) = (list(&used.nozzles), list(&used.tower), list(&used.flush));
        for (k, n) in self.nozzles.iter().enumerate() {
            let v = done.used[k].max(0.0);
            let r = 0.5 * n.diameter as f64;
            let cm3 = v * 0.001;
            let g = cm3 * n.density as f64;
            let cost = g * n.cost as f64 * 0.001;
            [v / (PI * (r * r)), cm3, g, cost].into_iter().enumerate().for_each(|(i, v)| done.filament[i].push(v));
            done.grams += g;
            done.cost += cost;
        }
        for k in 0..2 {
            done.times[k] = self.m.machines[k].time;
            done.first_layers[k] = self.m.machines[k].first_layer;
        }
        self.write(text, &mut done);
        done
    }
    fn write(&self, text: &[u8], done: &mut Done) {
        let machines = &self.m.machines;
        let on: Vec<usize> = (0..2).filter(|k| machines[*k].on).collect();
        let waits = self.set.xl != 0;
        let mut out = Lines { machines, all: VecDeque::new(), now: [0.0; 2], at: 0, waits, out: vec![] };
        out.out.reserve(text.len() + text.len() / 16);
        let mut count = 0u32;
        let mut told = Told {
            main: [0, 1].map(|k| (0, minutes(machines[k].time as f32))),
            stop: [0, 1].map(|k| minutes(machines[k].time as f32)),
            at: [0; 2],
        };
        let mut line = vec![];
        lines(text, |s| {
            line.clear();
            line.extend_from_slice(s);
            line.push(b'\n');
            let c = command(s);
            let arc = c == b"G2" || c == b"G3";
            let straight = c == b"G0" || c == b"G1";
            let inside = out.update(straight || arc || c == b"G28", arc, count);
            if straight || arc {
                out.push(&line);
                told.moved(self, count + inside, &mut out);
                count += 1 + inside;
            } else if s.first() == Some(&b';') && self.fill(s, &on, &mut told, done, &mut out) {
                // It is replaced.
            } else {
                if c == b"G28" {
                    count += 1;
                } else if waits && c.first() == Some(&b'T') && c.len() > 1 {
                    self.heat(c, &line, done, &mut out);
                }
                out.push(&line);
            }
            if waits {
                out.write(false);
            }
        });
        out.write(true);
        done.text = out.out;
    }
}
/// What M73 calls how much is done, how long it takes and when it stops, usually and silently
const LETTERS: [[char; 3]; 2] = [['P', 'R', 'C'], ['Q', 'S', 'D']];
/// What was said last about the time that is left, and which move that was at
struct Told {
    main: [(i32, i32); 2],
    stop: [i32; 2],
    at: [usize; 2],
}
impl Told {
    /// After a move: how much is left, if that is news
    fn moved(&mut self, e: &Estimate, count: u32, out: &mut Lines) {
        if e.set.remaining == 0 {
            return;
        }
        for (k, m) in e.m.machines.iter().enumerate().filter(|m| m.1.on) {
            let at = &mut self.at[k];
            while m.passed.get(*at).is_some_and(|p| p.line < count) {
                *at += 1;
            }
            let Some(p) = m.passed.get(*at).filter(|p| p.line == count) else { continue };
            let main = (((100.0 * p.time) as f64 / m.time) as i32, minutes((m.time - p.time as f64) as f32));
            let [a, b, c] = LETTERS[k];
            if self.main[k] != main {
                out.push(format!("M73 {a}{} {b}{}\n", main.0, main.1).as_bytes());
                self.main[k] = main;
            }
            let after = |t: f32| bound(m.stops.len(), |k| m.stops[k].1 <= t);
            let stop = after(p.time);
            let Some(next) = m.stops.get(stop) else { continue };
            let left = next.1 - p.time;
            let whole = minutes(left);
            if self.stop[k] == whole {
                continue;
            }
            if whole <= 0 {
                // In the last minute only once, with parts of it
                let text = |t: f32| format!("{:.2}", (t / 60.0) as f64);
                let last = m.passed.get(*at + 1).is_none_or(|q| {
                    let is = |s: String| s.parse::<f64>().unwrap_or(0.0);
                    after(q.time) != stop || is(text(left)) > 0.0 && is(text(next.1 - q.time)) == 0.0
                });
                if !last {
                    continue;
                }
                if stop + 1 != m.stops.len() {
                    out.push(format!("M73 {c}{}\n", text(left)).as_bytes());
                    self.stop[k] = whole;
                    continue;
                }
            }
            out.push(format!("M73 {c}{whole}\n").as_bytes());
            self.stop[k] = whole;
        }
    }
}
impl Estimate {
    /// Puts times and filament where they belong.
    fn fill(&self, s: &[u8], on: &[usize], told: &mut Told, done: &Done, out: &mut Lines) -> bool {
        let machines = &self.m.machines;
        match &s[1..] {
            b"_GP_FIRST_LINE_M73_PLACEHOLDER" if self.set.remaining != 0 => {
                for k in on.iter().copied() {
                    let [a, b, c] = LETTERS[k];
                    out.push(format!("M73 {a}0 {b}{}\n", minutes(machines[k].time as f32)).as_bytes());
                    if let Some(s) = machines[k].stops.first() {
                        told.stop[k] = minutes(s.1);
                        out.push(format!("M73 {c}{}\n", told.stop[k]).as_bytes());
                    }
                }
                return true;
            }
            b"_GP_LAST_LINE_M73_PLACEHOLDER" if self.set.remaining != 0 => {
                for k in on {
                    let [a, b, _] = LETTERS[*k];
                    out.push(format!("M73 {a}100 {b}0\n").as_bytes());
                }
                return true;
            }
            b"_GP_ESTIMATED_PRINTING_TIME_PLACEHOLDER" => {
                for what in ["", "first layer "] {
                    for k in on {
                        let m = &machines[*k];
                        let t = duration(if what.is_empty() { m.time as f32 } else { m.first_layer });
                        let mode = if *k == 0 { "normal" } else { "silent" };
                        out.push(format!("; estimated {what}printing time ({mode} mode) = {t}\n").as_bytes());
                    }
                }
                return true;
            }
            _ => {}
        }
        let [mm, cm3, g, cost] = &done.filament;
        let all: [(&str, &[f64]); 6] = [
            ("; filament used [mm] =", mm),
            ("; filament used [g] =", g),
            ("; total filament used [g] =", &[done.grams]),
            ("; filament used [cm3] =", cm3),
            ("; filament cost =", cost),
            ("; total filament cost =", &[done.cost]),
        ];
        let Some((tag, values)) = all.iter().find(|t| s.starts_with(t.0.as_bytes())) else { return false };
        let list: Vec<String> = values.iter().map(|v| format!(" {v:.2}")).collect();
        out.push(format!("{tag}{}\n", list.join(",")).as_bytes());
        true
    }
    fn heat(&self, name: &[u8], line: &[u8], done: &mut Done, out: &mut Lines) {
        let digits = &name[1 + matches!(name[1], b'+' | b'-') as usize..];
        let mut tool = match whole(digits, 0, i32::MAX as i64) {
            Whole::None => 0,
            Whole::Large => i32::MAX,
            Whole::Is(n) => n as i32,
        };
        if name[1] == b'-' {
            tool = -tool;
        }
        if tool != -1 && !(0..self.nozzles.len() as i32).contains(&tool) {
            tool = self.nozzles.len() as i32 - 1;
            done.wrong.extend_from_slice(line);
        }
        let Some(n) = self.nozzles.get(tool as usize) else { return };
        let usual = if n.temperature == 0 { n.first_temperature } else { n.temperature };
        out.heat(name, tool, if self.m.layer == 1 { n.first_temperature } else { usual });
    }
}
/// Every line. The original reads a piece at a time, and where one ends between both ends of a line, it gets an empty line more.
fn lines(text: &[u8], mut f: impl FnMut(&[u8])) {
    const PIECE: usize = 65536 * 10;
    let mut at = 0;
    let mut start = 0;
    while at < text.len() {
        if !matches!(text[at], b'\r' | b'\n') {
            at += 1;
            continue;
        }
        f(&text[start..at]);
        let end = (at / PIECE + 1) * PIECE;
        let two = text[at] == b'\r' && at + 1 < end && text.get(at + 1) == Some(&b'\n');
        at += 1 + two as usize;
        start = at;
    }
    if start < text.len() {
        f(&text[start..]);
    }
}
