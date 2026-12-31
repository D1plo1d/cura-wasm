//! `WipeTower`: the block next to the print on which a printer with several materials changes from one to the next

use std::io::Write;
use std::sync::Arc;

use crate::clipper::{Fill, Op, Pt};
use crate::geo::whole32;
use crate::math::{asin, cos, hypot, sin, tan, tanf};
use crate::ops::Islands;
use crate::rows::{self, Row};
use crate::surfaces::with;
use crate::text::{general, real};
use crate::walls::Shape;

pub type P = [f32; 2];
const PI: f64 = std::f64::consts::PI;
const NEAR: f32 = 1e-3;
const EPSILON: f64 = 1e-4;
/// How much wider a line is than the nozzle
const WIDER: f32 = 1.25;

/// `volume_to_length`
fn length_of(volume: f32, width: f32, height: f32) -> f32 {
    most(0.0, volume / (height * (width - height * (1.0 - PI as f32 / 4.0))))
}
/// `length_to_volume`
fn volume_of(length: f32, width: f32, height: f32) -> f32 {
    most(0.0, length * height * (width - height * (1.0 - PI as f32 / 4.0)))
}
/// `std::max`, `std::min`: the first where they cannot be compared
fn most(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}
fn least(a: f32, b: f32) -> f32 {
    if b < a {
        b
    } else {
        a
    }
}
fn whole(v: f32) -> i32 {
    whole32(v as f64)
}
/// Three or four digits after the point
fn fixed(v: f32, digits: usize) -> String {
    let s = format!("{:.*}", digits, v as f64);
    if v.is_nan() {
        s.replace("NaN", if v.is_sign_negative() { "-nan" } else { "nan" })
    } else {
        s
    }
}
fn plus(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}

/// A line of the tower, for pictures of it and to see where it is: its end, and its width, 0 where nothing comes out
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Line {
    pub to: P,
    pub width: f32,
    pub tool: u32,
}
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub z: f32,
    pub height: f32,
    pub text: Vec<u8>,
    pub lines: Vec<Line>,
    pub start: P,
    pub end: P,
    pub time: f32,
    pub priming: bool,
    /// Where the nozzle can be wiped after it
    pub wipe: Vec<P>,
    pub from: i32,
    pub to: i32,
    pub forced: bool,
}
impl Change {
    /// How long the lines of plastic are
    fn length(&self) -> f32 {
        let mut all = 0.0;
        for w in self.lines.windows(2) {
            if w[1].width > 0.0 {
                let (x, y) = (w[1].to[0] - w[0].to[0], w[1].to[1] - w[0].to[1]);
                all += (x * x + y * y).sqrt();
            }
        }
        all
    }
    /// `merge_tcr`
    fn then(mut self, o: Change) -> Change {
        if self.end != o.start {
            let _ = writeln!(self.text, "G1 X{} Y{} F7200", fixed(o.start[0], 3), fixed(o.start[1], 3));
        }
        self.text.extend(o.text);
        self.lines.extend(o.lines);
        Change { end: o.end, wipe: o.wipe, to: o.to, ..self }
    }
}

/// What the printer and its settings say
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Settings {
    pub width: f64,
    pub brim: f64,
    pub cone: f64,
    pub flow: f64,
    pub spacing: f64,
    pub bridging: f64,
    pub travel: f64,
    pub infill: f64,
    pub perimeter: f64,
    pub first: f64,
    pub tube_retraction: f64,
    pub tube_length: f64,
    pub parking: f64,
    pub loading: f64,
    /// One nozzle for all materials
    pub one_nozzle: i32,
    pub high_current: i32,
    pub no_sparse: i32,
    pub flavor: i32,
    pub extra_ramming: i32,
    pub monitors: i32,
}
/// What `flavor` can be, other than 0
const REP_RAP: i32 = 1;
const KLIPPER: i32 = 2;
const MARLIN: i32 = 3;
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Material {
    pub load: f64,
    pub load_first: f64,
    pub unload: f64,
    pub unload_first: f64,
    pub delay: f64,
    pub cool_first: f64,
    pub cool_last: f64,
    pub stamp_speed: f64,
    pub stamp: f64,
    pub diameter: f64,
    pub nozzle: f64,
    pub volumetric: f64,
    pub ram_volume: f64,
    pub ram_flow: f64,
    pub purge: f64,
    pub cools: i32,
    pub soluble: i32,
    pub temperature: i32,
    pub first_temperature: i32,
    pub rams: i32,
}
struct Filament {
    name: Vec<u8>,
    soluble: bool,
    temperature: i32,
    first_temperature: i32,
    load: f32,
    load_first: f32,
    unload: f32,
    unload_first: f32,
    delay: f32,
    stamp_speed: f32,
    stamp: f32,
    cools: i32,
    cool_first: f32,
    cool_last: f32,
    ram_width: f32,
    ram_step: f32,
    e_speed: f32,
    ram: Vec<f32>,
    area: f32,
    rams: bool,
    ram_time: f32,
    purge: f32,
}

/// `box_coordinates`
#[derive(Clone, Copy)]
struct Area {
    ld: P,
    lu: P,
    rd: P,
    ru: P,
}
impl Area {
    fn new(at: P, width: f32, height: f32) -> Area {
        let [l, b] = at;
        Area { ld: [l, b], lu: [l, b + height], rd: [l + width, b], ru: [l + width, b + height] }
    }
    fn shift(self, by: P) -> Area {
        Area { ld: plus(self.ld, by), lu: plus(self.lu, by), rd: plus(self.rd, by), ru: plus(self.ru, by) }
    }
}

macro_rules! say {
    ($w:expr, $($what:tt)*) => {
        if $w.loud {
            let _ = write!($w.text, $($what)*);
        }
    };
}
/// `WipeTowerWriter`
struct Writer {
    filaments: Arc<Vec<Filament>>,
    flavor: i32,
    height: f32,
    /// Whether it writes at all: nobody reads what comes of the rounds before the last one.
    loud: bool,
    text: Vec<u8>,
    lines: Vec<Line>,
    wipe: Vec<P>,
    start: P,
    at: P,
    feed: f32,
    tool: usize,
    flow: f32,
    hidden: bool,
    time: f32,
    turn: f32,
    shift: f32,
    width: f32,
    depth: f32,
    used: f32,
}
impl Writer {
    fn width_from_here(&mut self, width: f32) {
        say!(self, ";WIDTH:{}\n", general(width as f64));
    }
    fn begin(&mut self, at: P, width: f32, depth: f32, turn: f32) {
        (self.width, self.depth, self.turn) = (width, depth, turn);
        self.start = self.turned(at);
        self.at = at;
    }
    fn shift(&mut self, shift: f32) {
        self.at[1] -= shift - self.shift;
        self.shift = shift;
    }
    /// About the middle of the tower
    fn turned(&self, mut p: P) -> P {
        p[0] -= self.width / 2.0;
        p[1] += self.shift - self.depth / 2.0;
        let angle = (self.turn * (PI / 180.0) as f32) as f64;
        let (c, s) = (cos(angle), sin(angle));
        let (x, y) = (p[0] as f64, p[1] as f64);
        [(x * c - y * s) as f32 + self.width / 2.0, (x * s + y * c) as f32 + self.depth / 2.0]
    }
    fn no_pressure(&mut self) {
        match self.flavor {
            REP_RAP => say!(self, "M572 D{} S0\n", self.tool),
            KLIPPER => say!(self, "SET_PRESSURE_ADVANCE ADVANCE=0\n"),
            _ => say!(self, "M900 K0\n"),
        }
    }
    fn monitor(&mut self, on: bool) {
        say!(self, "G4 S0\nM591 {}\n", if on { "R" } else { "S0" });
    }
    fn set_feed(&mut self, f: f32) {
        say!(self, " F{}", whole((f + 0.5).floor()));
        self.feed = f;
    }
    fn feedrate(&mut self, f: f32) {
        if f != self.feed {
            say!(self, "G1");
            self.set_feed(f);
            say!(self, "\n");
        }
    }
    /// `extrude_explicit`
    fn go(&mut self, to: P, e: f32, mut f: f32, counts: bool, limited: bool) {
        if to == self.at && e == 0.0 && (f == 0.0 || f == self.feed) {
            return;
        }
        let (dx, dy) = (to[0] - self.at[0], to[1] - self.at[1]);
        let len = (dx * dx + dy * dy).sqrt();
        if counts {
            self.used += e;
        }
        let (from, there) = (self.turned(self.at), self.turned(to));
        let tool = self.tool as u32;
        if !self.hidden && e > 0.0 && len > 0.0 {
            let mut width = e * self.filaments[0].area / (len * self.height);
            width += self.height * (1.0 - PI / 4.0) as f32;
            if self.lines.last().is_none_or(|l| l.to != from) {
                self.lines.push(Line { to: from, width: 0.0, tool });
            }
            self.lines.push(Line { to: there, width, tool });
        }
        let begin = self.text.len();
        say!(self, "G1");
        for (k, letter) in [(0, 'X'), (1, 'Y')] {
            if (there[k] - from[k]).abs() > EPSILON as f32 {
                say!(self, " {letter}{}", fixed(there[k], 3));
            }
        }
        if e != 0.0 {
            say!(self, " E{}", fixed(e, 4));
        }
        let way = if len == 0.0 { e.abs() } else { len };
        if f != 0.0 && f != self.feed {
            if limited {
                let speed = e / (way / f * 60.0);
                f /= most(1.0, speed / self.filaments[self.tool].e_speed);
            }
            self.set_feed(f);
        }
        if self.loud {
            if self.text.len() == begin + 2 {
                self.text.truncate(begin);
            } else {
                self.text.push(b'\n');
            }
        }
        self.at = to;
        self.time += way / self.feed * 60.0;
    }
    fn travel(&mut self, to: P, f: f32) {
        self.go(to, 0.0, f, false, true);
    }
    fn extrude(&mut self, to: P, f: f32) {
        let (dx, dy) = (to[0] - self.at[0], to[1] - self.at[1]);
        self.go(to, (dx * dx + dy * dy).sqrt() * self.flow, f, true, true);
    }
    fn rectangle(&mut self, ld: P, width: f32, height: f32, f: f32) {
        let corners = [ld, plus(ld, [width, 0.0]), plus(ld, [width, height]), plus(ld, [0.0, height])];
        let mut nearest = 0;
        if self.at[0] - ld[0] > ld[0] + width - self.at[0] {
            nearest = 1;
        }
        if self.at[1] - ld[1] > ld[1] + height - self.at[1] {
            nearest = if nearest == 0 { 3 } else { 2 };
        }
        self.travel([corners[nearest][0], self.at[1]], 0.0);
        self.travel([self.at[0], corners[nearest][1]], 0.0);
        (1..=4).for_each(|k| self.extrude(corners[(nearest + k) % 4], f));
    }
    fn load(&mut self, e: f32, f: f32) {
        if e == 0.0 && (f == 0.0 || f == self.feed) {
            return;
        }
        say!(self, "G1");
        if e != 0.0 {
            say!(self, " E{}", fixed(e, 4));
        }
        if f != 0.0 && f != self.feed {
            self.set_feed(f);
        }
        say!(self, "\n");
    }
    fn retract(&mut self, e: f32, f: f32) {
        self.load(-e, f);
    }
    /// `load_move_x_advanced`: loads while it moves along x, less far if it would be faster than `fastest`
    fn load_along(&mut self, x: f32, e: f32, speed: f32, fastest: f32) {
        let time = (e / speed).abs();
        let mut far = (x - self.at[0]).abs();
        let mut along = far / time;
        if along > fastest {
            far = fastest * time;
            along = fastest;
        }
        let end = self.at[0] + (if x > self.at[0] { 1.0 } else { -1.0 }) * far;
        self.go([end, self.at[1]], e, along * 60.0, false, false);
    }
    /// `load_move_x_advanced_there_and_back`
    fn load_there_and_back(&mut self, x: f32, e: f32, speed: f32, along: f32) {
        let old = self.at[0];
        let time = (e / speed).abs();
        let far = (x - self.at[0]).abs();
        let way = along * time;
        let n = whole(way / (2.0 * far) + 1.0);
        let r = n.wrapping_mul(2) as f32 * far / way;
        let end = self.at[0] + (if x > self.at[0] { 1.0 } else { -1.0 }) * far / r;
        for _ in 0..n {
            self.go([end, self.at[1]], e / (2.0 * n as f32), along * 60.0, false, false);
            self.go([old, self.at[1]], e / (2.0 * n as f32), along * 60.0, false, false);
        }
    }
    fn temperature(&mut self, t: i32) {
        say!(self, "G4 S0\nM104 S{t}\n");
    }
    fn wait(&mut self, time: f32) {
        if time != 0.0 {
            say!(self, "G4 S{}\n", fixed(time, 3));
        }
    }
    fn normal_speed(&mut self) {
        if self.flavor == MARLIN {
            say!(self, "M220 B\n");
        }
        say!(self, "M220 S100\n");
    }
    fn speed_as_before(&mut self) {
        if self.flavor == MARLIN {
            say!(self, "M220 R\n");
        }
    }
    fn current(&mut self, v: i32) {
        match self.flavor {
            KLIPPER => {}
            REP_RAP => say!(self, "M906 E{v}\n"),
            _ => say!(self, "M907 E{v}\n"),
        }
    }
    fn wipe_to(&mut self, p: P) {
        self.wipe.push(self.turned(p));
    }
}

struct Swap {
    from: usize,
    to: usize,
    depth: f32,
    ram_depth: f32,
    first_line: f32,
    volume: f32,
    volume_in_all: f32,
}
struct Layer {
    z: f32,
    height: f32,
    depth: f32,
    swaps: Vec<Swap>,
}
impl Layer {
    /// `toolchanges_depth`
    fn swapped(&self) -> f32 {
        self.swaps.iter().fold(0.0, |sum, s| sum + s.depth)
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Bed {
    Square,
    Round,
    Other,
}

pub struct Tower {
    set: Settings,
    width: f32,
    brim: f32,
    cone: f32,
    extra_flow: f32,
    extra_wipe: f32,
    extra_ram: f32,
    travel: f32,
    infill: f32,
    perimeter: f32,
    first: f32,
    bed: Bed,
    bed_width: f32,
    bed_corner: P,
    /// How much it takes from each material to each other
    volumes: Vec<f32>,
    materials: Vec<Filament>,
    filaments: Arc<Vec<Filament>>,
    line: f32,

    pub depth: f32,
    pub tall: f32,
    pub real_brim: f32,
    pub finished: bool,
    pub swaps: u32,
    /// How much of each filament has gone in up to each height
    pub used_until: Vec<(f32, Vec<f32>)>,
    used: Vec<f32>,
    layers: u32,
    turn: f32,
    y_shift: f32,
    z: f32,
    height: f32,
    old_temperature: i32,
    flow: f32,
    back: bool,
    tool: usize,
    done: f32,
    to_right: bool,
    plan: Vec<Layer>,
    at: usize,
    first_layer: Option<usize>,
    /// How tall it is without the layers that are left out
    now: f32,
    loud: bool,
}

/// A corner of the tower, or part of the arc between two of them
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Corner,
    Arc,
    ArcEnd,
}

impl Tower {
    pub fn new(set: Settings, bed: &[[f64; 2]], volumes: &[f32], tool: usize) -> Tower {
        let mut first = set.first as f32;
        if first == 0.0 {
            first = 60.0 / 2.0;
        }
        let or = |v: f64| if v as f32 == 0.0 { 80.0 } else { v as f32 };
        let mut s = set;
        if s.one_nozzle == 0 {
            (s.tube_retraction, s.tube_length, s.parking, s.loading, s.high_current) = (0.0, 0.0, 0.0, 0.0, 0);
        }
        let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in bed {
            for k in 0..2 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        let bed_width = (high[0] - low[0]) as f32;
        let mut shape = if bed.len() == 4 { Bed::Square } else { Bed::Round };
        if shape == Bed::Round {
            let two = |v: f64| v * v;
            let (r2, off) = (two(bed_width as f64 / 2.0), two(bed_width as f64 / 10.0));
            let mid = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0];
            if bed.iter().any(|p| (two(p[0] - mid[0]) + two(p[1] - mid[1]) - r2).abs() > off) {
                shape = Bed::Other;
            }
        }
        Tower {
            set: s,
            width: set.width as f32,
            brim: set.brim as f32,
            cone: set.cone as f32,
            extra_flow: (set.flow / 100.0) as f32,
            extra_wipe: (set.spacing / 100.0 * set.flow / 100.0) as f32,
            extra_ram: (set.spacing / 100.0) as f32,
            travel: set.travel as f32,
            infill: or(set.infill),
            perimeter: or(set.perimeter),
            first,
            bed: shape,
            bed_width,
            bed_corner: if shape == Bed::Square { bed[0].map(|v| v as f32) } else { [0.0; 2] },
            volumes: volumes.to_vec(),
            materials: vec![],
            filaments: Arc::default(),
            line: 0.4 * WIDER,
            depth: 0.0,
            tall: 0.0,
            real_brim: 0.0,
            finished: false,
            swaps: 0,
            used_until: vec![],
            used: vec![],
            layers: 0,
            turn: 0.0,
            y_shift: 0.0,
            z: 0.0,
            height: 0.0,
            old_temperature: -1,
            flow: 0.038,
            back: false,
            tool,
            done: 0.0,
            to_right: true,
            plan: vec![],
            at: 0,
            first_layer: None,
            now: 0.0,
            loud: true,
        }
    }
    /// `set_extruder`, for one after the other. `ramming`: speeds for each quarter of a second, after a width and a step in per cent
    pub fn material(&mut self, m: &Material, name: &[u8], ramming: &[u8]) {
        let one = self.set.one_nozzle != 0;
        let of_one = |v: f64| if one { v as f32 } else { 0.0 };
        let area = (PI / 4.0 * (m.diameter * m.diameter)) as f32;
        let mut f = Filament {
            name: name.to_vec(),
            soluble: m.soluble != 0,
            temperature: m.temperature,
            first_temperature: m.first_temperature,
            load: of_one(m.load),
            load_first: of_one(m.load_first),
            unload: of_one(m.unload),
            unload_first: of_one(m.unload_first),
            delay: of_one(m.delay),
            stamp_speed: of_one(m.stamp_speed),
            stamp: of_one(m.stamp),
            cools: if one { m.cools } else { 0 },
            cool_first: of_one(m.cool_first),
            cool_last: of_one(m.cool_last),
            ram_width: 2.0,
            ram_step: 1.0,
            e_speed: f32::MAX,
            ram: vec![],
            area,
            rams: m.rams != 0,
            ram_time: 0.0,
            purge: m.purge as f32,
        };
        let fastest = m.volumetric as f32;
        if fastest != 0.0 {
            f.e_speed = fastest / self.materials.first().map_or(area, |f| f.area);
        }
        self.line = m.nozzle as f32 * WIDER;
        if one {
            let mut all = numbers(ramming).into_iter();
            // What cannot be read is a 0, and what comes after that stays as it is.
            f.ram_width = all.next().unwrap_or(0.0) / 100.0;
            f.ram_step = all.next().unwrap_or(if f.ram_width == 0.0 { 1.0 } else { 0.0 }) / 100.0;
            f.ram = all.collect();
        } else {
            let (volume, flow) = (m.ram_volume as f32, m.ram_flow as f32);
            f.ram.push(flow);
            f.ram_time = volume / flow;
        }
        self.materials.push(f);
        self.used.resize(self.used.len().max(self.materials.len()), 0.0);
    }

    fn area(&self) -> f32 {
        self.filaments[0].area
    }
    fn is_first(&self) -> bool {
        self.first_layer == Some(self.at)
    }
    pub fn set_layer(&mut self, z: f32, height: f32) {
        (self.z, self.height) = (z, height);
        self.done = 0.0;
        self.finished = false;
        while self.at + 1 < self.plan.len() && self.plan[self.at].z < z - NEAR {
            self.at += 1;
        }
        self.back = !self.is_first() && !self.back;
        if self.is_first() {
            (self.layers, self.swaps) = (0, 0);
        } else {
            self.layers += 1;
        }
        if !self.filaments.is_empty() {
            self.flow = height * (self.line - height * (1.0 - PI as f32 / 4.0)) / self.area();
        }
    }
    fn writer(&self) -> Writer {
        let mut w = Writer {
            filaments: self.filaments.clone(),
            flavor: self.set.flavor,
            height: self.height,
            loud: self.loud,
            text: vec![],
            lines: vec![],
            wipe: vec![],
            start: [0.0; 2],
            at: [f32::MAX; 2],
            feed: 0.0,
            tool: self.tool,
            flow: self.flow,
            hidden: false,
            time: 0.0,
            turn: 0.0,
            shift: 0.0,
            width: 0.0,
            depth: 0.0,
            used: 0.0,
        };
        say!(w, ";HEIGHT:{}\n;TYPE:Wipe tower\n", general(self.height as f64));
        w.width_from_here(self.line);
        w
    }
    /// `construct_tcr`
    fn change(&self, w: Writer, priming: bool, from: usize) -> Change {
        Change {
            z: self.z,
            height: self.height,
            start: w.start,
            end: if priming { w.at } else { w.turned(w.at) },
            time: w.time,
            priming,
            from: from as i32,
            to: self.tool as i32,
            forced: false,
            text: w.text,
            lines: w.lines,
            wipe: w.wipe,
        }
    }
    fn count(&mut self, w: &mut Writer) {
        if let Some(u) = self.used.get_mut(self.tool) {
            *u += std::mem::take(&mut w.used);
        }
    }

    /// Lines at the front of the bed that get all nozzles going. They come before the first layer is planned.
    pub fn prime(&mut self, height: f32, tools: &[u32]) -> Vec<Change> {
        self.filaments = Arc::new(std::mem::take(&mut self.materials));
        self.set_layer(height, height);
        let count = tools.len() as f32;
        let Some(&first) = tools.first() else { return vec![] };
        self.tool = first as usize;
        let section = least(0.9 * self.bed_width / count, 60.0);
        let mut area = if self.bed == Bed::Round {
            let half = count * section / 2.0;
            let (r, h) = (self.bed_width / 2.0, 1.05 * half);
            Area::new([0.0; 2], section, 100.0).shift([-half, -most(0.0, r * r - h * h).sqrt()])
        } else {
            Area::new([0.02 * self.bed_width, 0.01 + self.line / 2.0], section, 100.0).shift(self.bed_corner)
        };
        let mut all: Vec<Change> = vec![];
        for (k, &tool) in tools.iter().enumerate() {
            let (old, tool, last) = (self.tool, tool as usize, k + 1 == tools.len());
            let mut w = self.writer();
            if let Some(c) = all.last() {
                w.begin(c.end, 0.0, 0.0, 0.0);
            } else {
                say!(w, ";--------------------\n; CP PRIMING START\n;--------------------\n");
                w.normal_speed();
                w.begin([0.0; 2], 0.0, 0.0, 0.0);
                w.travel(area.ld, 7200.0);
                if self.set.high_current != 0 {
                    w.current(750);
                }
            }
            self.to_right = true;
            self.swap(&mut w, tool);
            self.load(&mut w, &area);
            if last {
                let n = (self.volumes.len() as f64).sqrt() as usize;
                let volume = k.checked_sub(1).and_then(|k| self.volumes.get(tools[k] as usize * n + tool));
                self.wipe(&mut w, &area, volume.copied().unwrap_or(0.0));
            } else {
                self.wipe(&mut w, &area, 20.0);
                let under = area.shift([0.0, w.at[1] - area.ld[1] + self.line]);
                let next = self.filaments[tools[k + 1] as usize].first_temperature;
                self.unload(&mut w, &under, self.filaments[self.tool].first_temperature, next);
                area = area.shift([section, 0.0]);
                w.travel(area.ld, 7200.0);
            }
            self.swaps += 1;
            self.count(&mut w);
            if last {
                if self.set.high_current != 0 {
                    w.current(550);
                }
                w.speed_as_before();
                w.feedrate(self.travel * 60.0);
                say!(w, "G4 S0\nG92 E0\n; CP PRIMING END\n;------------------\n\n\n");
            }
            all.push(self.change(w, true, old));
        }
        self.old_temperature = -1;
        all
    }

    /// `tool_change`. Without a tool it only takes the filament out.
    pub fn tool_change(&mut self, tool: Option<usize>) -> Change {
        let old = self.tool;
        let (mut depth, mut volume) = (0.0, 0.0);
        if let Some(s) = tool.and_then(|t| self.plan[self.at].swaps.iter().find(|s| s.to == t)) {
            (depth, volume) = (s.depth, s.volume);
        }
        let area = Area::new(
            [self.line / 2.0; 2],
            self.width - self.line,
            if tool.is_some() { depth + self.done - 0.5 * self.line } else { self.depth - self.line },
        );
        let mut w = self.writer();
        w.shift(
            self.y_shift
                + if tool.is_some() && self.back {
                    self.plan[self.at].depth - self.plan[self.at].swapped()
                } else {
                    0.0
                },
        );
        say!(w, ";--------------------\n; CP TOOLCHANGE START\n");
        if let Some(t) = tool {
            say!(w, "; toolchange #{}\n; material : ", self.swaps.wrapping_add(1) as i32);
            if self.loud {
                w.text.extend(self.filaments.get(old).map_or(&b"(NONE)"[..], |f| &f.name));
                w.text.extend(b" -> ");
                w.text.extend(&self.filaments[t].name);
            }
            say!(w, "\n;--------------------\n");
        }
        w.normal_speed();
        w.begin(plus(area.ld, [0.0, self.done]), self.width, self.depth, self.turn);
        if self.set.high_current != 0 {
            w.current(750);
        }
        if let Some(t) = tool {
            let first = self.is_first();
            let warm = |t: usize| {
                let f = &self.filaments[t];
                if first {
                    f.first_temperature
                } else {
                    f.temperature
                }
            };
            let (a, b) = (warm(old), warm(t));
            self.unload(&mut w, &area, a, b);
            self.swap(&mut w, t);
            self.load(&mut w, &area);
            w.travel([w.at[0], w.at[1] - self.line], 0.0);
            self.wipe(&mut w, &area, volume);
            self.swaps += 1;
        } else {
            let t = self.filaments[old].temperature;
            self.unload(&mut w, &area, t, t);
        }
        self.done += depth;
        if self.set.high_current != 0 {
            w.current(550);
        }
        w.speed_as_before();
        w.feedrate(self.travel * 60.0);
        say!(w, "G4 S0\nG92 E0\n; CP TOOLCHANGE END\n;------------------\n\n\n");
        self.count(&mut w);
        self.change(w, false, old)
    }

    /// `toolchange_Unload`: squeezes out what is hot, takes the filament back and lets it cool
    fn unload(&mut self, w: &mut Writer, area: &Area, old_temperature: i32, new_temperature: i32) {
        let filaments = self.filaments.clone();
        let f = &filaments[self.tool];
        let line = self.line;
        let (xl, xr) = (area.ld[0] + line, area.rd[0] - line);
        let width = line * f.ram_width;
        let step = width * f.ram_step * self.extra_ram;
        let start = [xl, area.ld[1] + self.done + step / 2.0];
        say!(w, "; CP TOOLCHANGE UNLOAD\n");
        w.width_from_here(width);

        self.to_right = true;
        let mut left = xr - xl;
        let one = self.set.one_nozzle != 0;
        let extra = self.set.extra_ramming != 0;
        let rams = one || f.rams;
        if rams {
            w.travel(start, 0.0);
            if extra {
                w.temperature(old_temperature.wrapping_sub(20));
            } else {
                w.no_pressure();
            }
        } else {
            w.at = start;
        }
        // Where the end would be in mid-air, it goes to the end of the tower.
        if rams && self.at > 1 && self.at < self.plan.len() {
            let (before, now) = (&self.plan[self.at - 1], &self.plan[self.at]);
            let sparse = if self.back {
                0.0 + ((before.depth - before.swapped()) - (now.depth - now.swapped()))
            } else {
                0.0 + (before.swapped() + line)
            };
            let mut sum = 0.0;
            for s in &now.swaps {
                if s.from == self.tool {
                    sum += s.ram_depth;
                    let end = sum - (step / self.extra_ram - line) / 2.0;
                    let out = if self.back { end < sparse - 0.5 * line } else { end > sparse + 0.5 * line };
                    if out {
                        w.extrude([xl + s.first_line - line, w.at[1]], 0.0);
                        left -= s.first_line - line;
                    }
                    break;
                }
                sum += s.depth;
            }
        }
        if self.set.monitors != 0 {
            w.monitor(false);
        }
        if extra {
            w.wait(1.5);
        }

        let (mut k, mut done) = (0, 0.0);
        while rams && k < f.ram.len() {
            let time = if one { 0.25 } else { f.ram_time };
            let x = length_of(f.ram[k] * time, width, self.height);
            let e = f.ram[k] * time / filaments[0].area;
            let far = least(x - done, left);
            let real = far / x * time;
            if xr <= xl && x > done {
                // There is no room at all, and the original never ends.
                break;
            }
            w.go(w.at, 0.0, far / (real / 60.0), true, false);
            let to = w.at[0] + (if self.to_right { 1.0 } else { -1.0 }) * far;
            w.go([to, w.at[1]], e * (far / x), 0.0, true, false);
            left -= far;
            if left < NEAR {
                w.travel([w.at[0], w.at[1] + step], 7200.0);
                self.to_right = !self.to_right;
                left = xr - xl;
            }
            done += far;
            if done > x - NEAR {
                k += 1;
                done = 0.0;
            }
        }
        let end = w.at;
        w.width_from_here(line);

        let (tube_back, tube) = (self.set.tube_retraction as f32, self.set.tube_length as f32);
        if one && (tube_back != 0.0 || tube != 0.0) {
            let far = tube_back + tube / 2.0 - 15.0;
            w.hidden = true;
            w.retract(15.0, f.unload_first * 60.0);
            w.retract(0.70 * far, 1.0 * f.unload * 60.0);
            w.retract(0.20 * far, 0.5 * f.unload * 60.0);
            w.retract(0.10 * far, 0.3 * f.unload * 60.0);
            w.hidden = false;
        }
        let cools = one && f.cools > 0;
        let mut later = false;
        if one && new_temperature != 0 && (new_temperature != self.old_temperature || self.is_first() || extra) {
            if extra && cools {
                later = true;
            } else {
                w.temperature(new_temperature);
            }
            self.old_temperature = new_temperature;
        }
        if cools {
            let more = (f.cool_last - f.cool_first) / (2.0 * f.cools as f32 - 1.0);
            if extra {
                w.no_pressure();
            }
            w.hidden = true;
            w.travel([w.at[0], w.at[1] + step], 0.0);
            let old = w.at[0];
            let turn = if xr - old > old - xl { xr } else { xl };
            let stamp = f.stamp + tube / 2.0;
            for i in 0..f.cools {
                if i > 0 && f.stamp != 0.0 {
                    let there = old + 20.0 * if turn - old > 0.0 { 1.0 } else { -1.0 };
                    let there = if there < xl {
                        xl
                    } else if xr < there {
                        xr
                    } else {
                        there
                    };
                    if stamp > 5.0 {
                        let mid = w.at[0];
                        w.load_along(there, stamp - 5.0, f.stamp_speed, 200.0);
                        w.load_along(mid, 5.0, f.stamp_speed, self.travel);
                        w.travel([mid, w.at[1]], 0.0);
                    } else {
                        w.load_there_and_back(there, stamp, f.stamp_speed, self.travel);
                    }
                    w.retract(stamp, f.unload * 60.0);
                }
                if i == f.cools - 1 && later {
                    w.temperature(new_temperature);
                }
                let speed = f.cool_first + more * 2.0 * i as f32;
                w.load_along(turn, tube, speed, 50.0);
                w.load_along(old, -tube, speed + more, 50.0);
            }
        }
        if one {
            w.wait(f.delay);
            w.retract(-tube / 2.0 + self.set.parking as f32 - tube_back, 2000.0);
        }
        // So that what wipes goes on at the same distance
        let at = [end[0], end[1] + (step / self.extra_ram - line) / 2.0 + line];
        if rams {
            w.travel(at, 2400.0);
        } else {
            w.at = at;
        }
        w.hidden = false;
        say!(w, "G4 S0\n");
    }
    /// `toolchange_Change`
    fn swap(&mut self, w: &mut Writer, tool: usize) {
        self.count(w);
        say!(w, "[toolchange_gcode_from_wipe_tower_generator]\n");
        if self.set.monitors != 0 {
            w.monitor(true);
        }
        let at = w.turned(w.at);
        w.feedrate(self.travel * 60.0);
        let (x, y) = (general(at[0] as f64), general(at[1] as f64));
        say!(w, "G1 X{x} Y{y}_GCODE_WIPE_TOWER_NEVER_SKIP_TAG\n[deretraction_from_wipe_tower_generator]");
        w.tool = tool;
        say!(w, "G4 S0\n");
        self.tool = tool;
    }
    /// `toolchange_Load`
    fn load(&mut self, w: &mut Writer, area: &Area) {
        let (parking, more) = (self.set.parking as f32, self.set.loading as f32);
        if self.set.one_nozzle == 0 || parking == 0.0 && more == 0.0 {
            return;
        }
        let (xl, xr) = (area.ld[0] + self.line * 0.75, area.rd[0] - self.line * 0.75);
        let old = w.at[0];
        let turn = if old - xl < xr - old { xr } else { xl };
        let far = parking + more;
        let filaments = self.filaments.clone();
        let f = &filaments[self.tool];
        say!(w, "; CP TOOLCHANGE LOAD\n");
        w.hidden = true;
        w.load(0.2 * far, 60.0 * f.load_first);
        w.load_along(turn, 0.7 * far, f.load, 50.0);
        w.load_along(old, 0.1 * far, 0.1 * f.load, 50.0);
        w.travel([old, w.at[1]], 0.0);
        w.hidden = false;
        if self.set.high_current != 0 {
            w.current(550);
        }
    }
    /// `toolchange_Wipe`
    fn wipe(&mut self, w: &mut Writer, area: &Area, volume: f32) {
        say!(w, "; CP TOOLCHANGE WIPE\n");
        let (xl, xr) = (area.ld[0], area.rd[0]);
        w.flow = self.flow * self.extra_flow;
        let line = self.line * self.extra_flow;
        w.width_from_here(line);
        let mut left = length_of(volume, self.line, self.height) / self.extra_flow;
        let first = self.is_first();
        let dy = (if first { self.extra_flow } else { self.extra_wipe }) * self.line;
        if first {
            let tall = area.lu[1] - 0.5 * line - EPSILON as f32 - (w.at[1] + dy);
            let count = whole((tall / dy).floor()).wrapping_add(1);
            left = most(left, (xr - xl) * count as f32);
        }
        let fastest = if first { self.first * 60.0 } else { self.infill * 60.0 };
        let mut speed = 0.33 * fastest;
        let near = if self.to_right { xr - w.at[0] } else { w.at[0] - xl };
        if near < 2.5 * line {
            w.travel([if self.to_right { xr - line } else { xl + line }, w.at[1] + dy], 0.0);
            self.to_right = !self.to_right;
        }
        let mut i = 0i32;
        loop {
            if i != 0 {
                speed = if speed < 0.34 * fastest {
                    0.375 * fastest
                } else if (speed as f64) < 0.377 * fastest as f64 {
                    0.458 * fastest
                } else if speed < 0.46 * fastest {
                    0.875 * fastest
                } else {
                    least(fastest, speed + 50.0)
                };
            }
            let from = w.at[0];
            let to = if self.to_right {
                xr - if i % 4 == 0 { 0.0 } else { 1.5 * line }
            } else {
                xl + if i % 4 == 1 { 0.0 } else { 1.5 * line }
            };
            w.extrude([to, w.at[1]], speed);
            if w.at[1] + EPSILON as f32 > area.lu[1] - 0.5 * line {
                break;
            }
            left -= (from - w.at[0]).abs();
            if left < NEAR {
                w.travel([if self.to_right { xl + 1.5 * line } else { xr - 1.5 * line }, w.at[1]], 7200.0);
                break;
            }
            let side = match i % 4 {
                0 => -1.0,
                1 => 1.0,
                _ => 0.0,
            };
            w.extrude([w.at[0] + side * 1.5 * line, w.at[1] + dy], 0.0);
            self.to_right = !self.to_right;
            i += 1;
        }
        w.wipe_to(w.at);
        w.wipe_to([w.at[0], w.at[1] - dy]);
        w.wipe_to([if self.to_right { 0.0 } else { self.width }, w.at[1] - dy]);
        if self.plan.get(self.at).is_some_and(|l| l.swaps.last().is_none_or(|s| s.to != self.tool)) {
            self.to_right = !self.to_right;
        }
        w.flow = self.flow;
        w.width_from_here(self.line);
    }

    /// `finish_layer`: what else belongs to a layer, sparse infill and walls
    fn finish_layer(&mut self) -> Change {
        self.finished = true;
        let old = self.tool;
        let line = self.line;
        let l = &self.plan[self.at];
        let (depth, tall, swapped) = (l.depth, l.height, l.swapped());
        let mut w = self.writer();
        w.shift(self.y_shift - if self.back { swapped } else { 0.0 });
        let first = self.is_first();
        let feed = if first { self.first * 60.0 } else { self.infill * 60.0 };
        let free = depth - swapped;
        let fill = Area::new([line, depth - (free - line)], self.width - 2.0 * line, free - line);
        w.begin(if self.to_right { fill.ru } else { fill.lu }, self.width, self.depth, self.turn);
        let around = Area::new([0.0, if self.back { swapped } else { 0.0 }], self.width, depth + line);

        if fill.ru[1] - fill.rd[1] > line - NEAR {
            w.rectangle(fill.ld, fill.rd[0] - fill.ld[0], fill.ru[1] - fill.rd[1], feed);
        }
        if w.at[0] as f64 > fill.ld[0] as f64 + EPSILON {
            w.travel([fill.ld[0], w.at[1]], 0.0);
        }
        if w.at[1] as f64 > fill.ld[1] as f64 + EPSILON {
            w.travel([w.at[0], fill.ld[1]], 0.0);
        }
        let dy = fill.lu[1] - fill.ld[1] - line;
        let (mut left, mut right) = (fill.lu[0] + 2.0 * line, fill.ru[0] - 2.0 * line);
        if dy > line {
            w.travel(plus(fill.ld, [line * 2.0, 0.0]), 0.0);
            say!(w, ";--------------------\n; CP EMPTY GRID START\n; layer #{}\n", self.layers.wrapping_add(1) as i32);
            let soluble = |s: &Swap| self.filaments[s.to].soluble || self.filaments[s.from].soluble;
            if first || self.plan.get(self.at + 1).is_some_and(|l| l.swaps.iter().any(soluble)) {
                let mut sparse = 1.5;
                if first {
                    left -= line;
                    right += line;
                    sparse = 1.0;
                }
                let mut y = fill.ld[1] + line;
                let n = whole(dy / (line * sparse));
                let step = (dy - line) / n.wrapping_sub(1) as f32;
                for i in 0..n {
                    w.extrude([w.at[0], y], feed);
                    w.extrude([if i % 2 != 0 { left } else { right }, y], 0.0);
                    y += step;
                }
                w.extrude([w.at[0], fill.lu[1]], 0.0);
            } else {
                w.extrude(plus(fill.lu, [line * 2.0, 0.0]), feed);
                let n = whole((right - left) / self.set.bridging as f32).wrapping_add(1);
                let dx = (right - left) / n as f32;
                for i in 1..=n {
                    let x = left + dx * i as f32;
                    w.travel([x, w.at[1]], 0.0);
                    w.extrude([x, if i % 2 != 0 { fill.rd[1] } else { fill.ru[1] }], 0.0);
                }
            }
            say!(w, "; CP EMPTY GRID END\n;------------------\n\n\n\n\n\n\n");
        }

        let spacing = line - self.height * (1.0 - PI / 4.0) as f32;
        let feed = if first { self.first * 60.0 } else { self.perimeter * 60.0 };
        let solid = first && self.width > 2.0 * spacing && self.depth > 2.0 * spacing;
        let mut poly = self.walls(&mut w, &around, feed, solid, spacing);
        if first {
            let loops = (self.brim + spacing / 2.0) / spacing;
            let loops = if loops > 0.0 { loops as usize } else { 0 };
            for _ in 0..loops {
                let Some(wider) = with(|t| grown(t, &poly, spacing as f64)) else { break };
                poly = wider;
                let near = nearest(&poly, scaled(w.at));
                w.travel(back(poly[near]), 0.0);
                (1..=poly.len()).for_each(|k| w.extrude(back(poly[(near + k) % poly.len()]), 0.0));
            }
            self.real_brim = loops as f32 * spacing;
        }
        let near = nearest(&poly, scaled(w.at));
        w.wipe_to(w.at);
        w.wipe_to(back(poly[(near + poly.len() - 1) % poly.len()]));
        if self.set.no_sparse == 0 || swapped > NEAR || first {
            self.count(&mut w);
            self.now += tall;
        }
        self.change(w, false, old)
    }
    /// The outline, which is wider at the bottom if the tower stands on a cone. Gives it in nanometres.
    fn walls(&self, w: &mut Writer, b: &Area, feed: f32, solid: bool, spacing: f32) -> Vec<Pt> {
        let wide = cone(self.width as f64, self.tall as f64, self.depth as f64, self.cone as f64).1;
        let l = &self.plan[self.at];
        let z = if self.set.no_sparse != 0 { self.now + l.height } else { l.z } as f64;
        let r = tanf(PI as f32 * (self.cone / 2.0) / 180.0) as f64 * (self.tall as f64 - z);
        let mid = [(b.lu[0] + b.rd[0]) / 2.0, (b.lu[1] + b.rd[1]) / 2.0];
        let tall = (b.lu[1] - b.ld[1]) as f64;
        let mut all = vec![(b.ru, Place::Corner)];
        let start = asin(0.5 * tall / r);
        if !start.is_nan() && r > 0.5 * tall + 0.01 {
            let mut a = start;
            while a < PI - start + 0.001 {
                let p = [mid[0] as f64 + r * cos(a) / wide, mid[1] as f64 + r * sin(a)];
                all.push((p.map(|v| v as f32), Place::Arc));
                a += (PI - 2.0 * start) / 40.0;
            }
            if let Some(p) = all.last_mut() {
                p.1 = Place::ArcEnd;
            }
        }
        all.push((b.lu, Place::Corner));
        all.push((b.ld, Place::Corner));
        for i in (1..all.len() - 2).rev() {
            let p = all[i].0;
            all.push(([p[0], 2.0 * mid[1] - p[1]], if i == 1 { Place::ArcEnd } else { Place::Arc }));
        }
        all.push((b.rd, Place::Corner));
        let outline: Vec<Pt> = all.iter().map(|p| scaled(p.0)).collect();
        let lines = if solid { foot(&outline, b, spacing) } else { vec![] };

        let mut near = (f64::MAX, 0);
        for (i, (p, place)) in all.iter().enumerate() {
            let (x, y) = (p[0] - w.at[0], p[1] - w.at[1]);
            let d = (x * x + y * y) as f64;
            if *place == Place::Corner && d < near.0 {
                near = (d, i);
            }
        }
        w.travel(all[near.1].0, 0.0);
        for k in 1..all.len() {
            let (p, place) = all[(near.1 + k) % all.len()];
            w.extrude(p, feed);
            if place != Place::ArcEnd || lines.is_empty() {
                continue;
            }
            // The other side gets the same lines, turned around.
            let there = lines[0][0].y as f64 * 0.000001 - mid[1] as f64;
            let side = if (p[1] - mid[1]) as f64 * there < 0.0 { 1.0 } else { -1.0 };
            let put = |p: Pt| {
                let p = back(p);
                [mid[0] - side * (p[0] - mid[0]), mid[1] - side * (p[1] - mid[1])]
            };
            for l in &lines {
                w.travel(put(l[0]), 0.0);
                l.iter().for_each(|p| w.extrude(put(*p), 0.0));
            }
            w.travel(p, 0.0);
        }
        w.extrude(all[near.1].0, feed);
        outline
    }

    /// `plan_toolchange`. With the same tool twice it is a layer without a change.
    pub fn plan(&mut self, z: f32, height: f32, from: usize, to: usize, volume: f32) {
        if self.plan.last().is_none_or(|l| l.z + NEAR < z) {
            self.plan.push(Layer { z, height, depth: 0.0, swaps: vec![] });
        }
        let n = self.plan.len();
        if self.first_layer.is_none() && (self.set.no_sparse == 0 || from != to || n == 1) {
            self.first_layer = Some(n - 1);
        }
        if from == to {
            return;
        }
        let (line, f) = (self.line, &self.filaments[from]);
        let width = self.width - 3.0 * line;
        let ram = f.ram.iter().fold(0.0, |sum, v| sum + v);
        let length = length_of(0.25 * ram, line * f.ram_width, height);
        let ram_depth =
            whole(length / width).wrapping_add(1) as f32 * (line * f.ram_width * f.ram_step) * self.extra_ram;
        let first_line = -(width * ((length / width) - whole(length / width) as f32) - width);
        let first = volume_of(first_line, line * self.extra_flow, height);
        let depth = ram_depth + self.wipe_depth(volume - first, height, width);
        let swap = Swap { from, to, depth, ram_depth, first_line, volume, volume_in_all: volume };
        self.plan[n - 1].swaps.push(swap);
    }
    /// `get_wipe_depth`
    fn wipe_depth(&self, volume: f32, height: f32, width: f32) -> f32 {
        let length = most(length_of(volume, self.line, height) / self.extra_flow, 0.0);
        whole(length / width).wrapping_add(1) as f32 * self.line * self.extra_wipe
    }
    /// `plan_tower`: each layer is as deep as those above it
    fn lay_out(&mut self) {
        self.depth = 0.0;
        self.plan.iter_mut().for_each(|l| l.depth = 0.0);
        self.tall = self.plan.last().map_or(0.0, |l| l.z);
        self.now = 0.0;
        for k in (0..self.plan.len()).rev() {
            let depth = most(self.plan[k].depth, self.plan[k].swapped());
            self.plan[k].depth = depth;
            if depth > self.depth - self.line {
                self.depth = depth + self.line;
            }
            for l in self.plan[..k].iter_mut().rev() {
                if l.depth - depth < 2.0 * self.line {
                    l.depth = depth;
                }
            }
        }
    }
    /// The first change to something that does not dissolve
    fn firm(&self, l: &Layer) -> Option<usize> {
        l.swaps.iter().position(|s| !self.filaments[s.to].soluble)
    }
    /// `save_on_last_wipe`: what the rest of a layer takes need not be wiped.
    fn save(&mut self) {
        self.at = 0;
        while self.at < self.plan.len() {
            let k = self.at;
            self.set_layer(self.plan[k].z, self.plan[k].height);
            if self.plan[k].swaps.is_empty() {
                self.at += 1;
                continue;
            }
            let firm = self.firm(&self.plan[k]);
            if firm.is_none() {
                self.finish_layer();
            }
            for i in 0..self.plan[k].swaps.len() {
                self.tool_change(Some(self.plan[k].swaps[i].to));
                if firm != Some(i) {
                    continue;
                }
                let width = self.width - 3.0 * self.line;
                let saved = self.finish_layer().length();
                let (height, s) = (self.plan[k].height, &self.plan[k].swaps[i]);
                let saved = volume_of(saved, self.line, height);
                let left = most(self.filaments[s.to].purge, s.volume_in_all - saved);
                let deep = most(0.0, left - volume_of(s.first_line, self.line * self.extra_flow, height));
                let depth = self.wipe_depth(deep, height, width);
                let s = &mut self.plan[k].swaps[i];
                s.depth = s.ram_depth + depth;
                s.volume = left;
            }
            self.at += 1;
        }
    }
    /// All layers, with the changes of each
    pub fn generate(&mut self) -> Vec<Vec<Change>> {
        if self.plan.is_empty() {
            return vec![];
        }
        self.loud = false;
        self.lay_out();
        for _ in 0..5 {
            self.save();
            self.lay_out();
        }
        self.loud = true;
        self.at = 0;
        self.now = 0.0;
        if let Some(s) = self.plan.iter().find_map(|l| l.swaps.first()) {
            self.tool = s.from;
        }
        self.used.fill(0.0);
        self.used_until.push((0.0, self.used.clone()));
        self.old_temperature = -1;
        let mut all = vec![];
        for k in 0..self.plan.len() {
            let (z, height) = (self.plan[k].z, self.plan[k].height);
            self.set_layer(z, height);
            self.turn += 180.0;
            let depth = self.plan[self.at].depth;
            if depth < self.depth - self.line {
                self.y_shift = (self.depth - depth - self.line) / 2.0;
            }
            let firm = self.firm(&self.plan[k]);
            let mut rest = firm.is_none().then(|| self.finish_layer());
            let mut layer = vec![];
            for i in 0..self.plan[k].swaps.len() {
                let c = self.tool_change(Some(self.plan[k].swaps[i].to));
                layer.push(match rest.take() {
                    Some(r) => Change { forced: true, ..r.then(c) },
                    None if firm == Some(i) => c.then(self.finish_layer()),
                    None => c,
                });
            }
            layer.extend(rest);
            all.push(layer);
            if self.used_until.last().is_none_or(|u| u.0 != z) {
                self.used_until.push((z, vec![]));
            }
            if let Some(u) = self.used_until.last_mut() {
                u.1.clone_from(&self.used);
            }
        }
        all
    }
    /// `get_z_and_depth_pairs`
    pub fn depths(&self) -> Vec<P> {
        let mut out = vec![[0.0, self.depth]];
        let mut last = self.depth;
        for l in &self.plan {
            if l.depth < last - NEAR {
                out.push([l.z, l.depth]);
                last = l.depth;
            }
        }
        if out[out.len() - 1][0] < self.tall - NEAR {
            out.push([self.tall, 0.0]);
        }
        out
    }
}

/// The numbers that some text begins with
fn numbers(mut s: &[u8]) -> Vec<f32> {
    let mut all = vec![];
    loop {
        s = s.trim_ascii_start();
        s = s.strip_prefix(b"+").unwrap_or(s);
        let Some((v, n)) = real::<f32>(s) else { return all };
        all.push(v);
        s = &s[n..];
    }
}
fn scaled(p: P) -> Pt {
    Pt::new(whole32(p[0] as f64 / 0.000001), whole32(p[1] as f64 / 0.000001))
}
fn back(p: Pt) -> P {
    [(p.x as f64 * 0.000001) as f32, (p.y as f64 * 0.000001) as f32]
}
/// `closest_point_index`
fn nearest(all: &[Pt], p: Pt) -> usize {
    let far = |a: Pt| {
        let (x, y) = (a.x.wrapping_sub(p.x) as f64, a.y.wrapping_sub(p.y) as f64);
        (x * x + y * y).sqrt()
    };
    let mut best = (f64::INFINITY, 0);
    for (i, a) in all.iter().enumerate() {
        if far(*a) < best.0 {
            best = (far(*a), i);
        }
    }
    best.1
}
/// An outline that is wider by so many mm
fn grown(t: &mut crate::walls::Tools, p: &[Pt], by: f64) -> Option<Vec<Pt>> {
    let mut one = Shape::default();
    one.push(p);
    let s = t.each_offset(&one, (by / 0.000001) as f32, true);
    (!s.ends.is_empty()).then(|| s.get(0).to_vec())
}
/// Solid infill between the tower and the edge of its cone, on the side that is nearer to the front
fn foot(outline: &[Pt], b: &Area, spacing: f32) -> Vec<Vec<Pt>> {
    let by = -spacing as f64 / 2.0;
    let around = |p: &[Pt]| {
        let (mut l, mut h) = (p[0], p[0]);
        for p in p {
            l = Pt::new(l.x.min(p.x), l.y.min(p.y));
            h = Pt::new(h.x.max(p.x), h.y.max(p.y));
        }
        (l, h)
    };
    let side = with(|t| {
        let inner = grown(t, &[b.ld, b.rd, b.ru, b.lu].map(scaled), by)?;
        let mut whole = Islands::default();
        whole.push(outline, 0);
        let raw = t.offset_islands(&whole, (by / 0.000001) as f32);
        let outer = t.union_tree(&raw, Fill::EvenOdd);
        let outer = outer.some(outer.each().next()?);
        let mut clip = Shape::default();
        clip.push(&inner);
        let both = t.cut_ex(Op::Difference, &outer.shape, &clip, Fill::NonZero);
        let parts: Vec<_> = both.each().collect();
        let [p, q] = &parts[..] else { return None };
        let low = |r: &std::ops::Range<usize>| both.shape.get(r.start)[0].y;
        Some(both.some(if low(p) < low(q) { p.clone() } else { q.clone() }))
    });
    let Some(side) = side else { return vec![] };
    let (l, h) = around(side.shape.get(0));
    let row = Row {
        angle: PI as f32 * 45.0 / 180.0 + (PI / 2.0) as f32,
        through: Pt::new(l.x.wrapping_add(h.x) / 2, l.y.wrapping_add(h.y) / 2),
        spacing: spacing as f64,
        overlap: 0.0,
        density: 1.0,
        longest: 0,
        adjust: 0,
        apart: 1,
        one_way: 1,
        steady: 0,
        object: [l.x, l.y, h.x, h.y],
    };
    let made = rows::fill(&side, &row);
    let mut lines: Vec<Vec<Pt>> = made.lines.iter().map(|l| l.to_vec()).filter(|l| !l.is_empty()).collect();
    if let (Some(a), Some(z)) = (lines.first(), lines.last()) {
        if a[0].x > z[z.len() - 1].x {
            lines.reverse();
            lines.iter_mut().for_each(|l| l.reverse());
        }
    }
    lines
}

/// `get_wipe_tower_cone_base`: how wide the cone under it is, and how much less so along x
pub fn cone(width: f64, height: f64, depth: f64, angle: f64) -> (f64, f64) {
    let r = tan(PI * (angle / 2.0) / 180.0) * height;
    let w = 0.66 * width;
    let diagonal = hypot(w / 2.0, depth / 2.0);
    if r > diagonal {
        let (sin, tan) = (0.5 * depth / diagonal, depth / w);
        let t = (r - diagonal) * sin;
        (r, (w / 2.0 + t / tan + t * tan) / (w / 2.0))
    } else {
        (r, 1.0)
    }
}

/// `extract_wipe_volumes`: how much it takes from each material to each other. `matrix` is only asked with one nozzle for all, and
/// `own`, how much each takes no matter from which, comes in its place if there is one. `least`: for each
pub fn volumes(matrix: &[f64], one_nozzle: bool, own: Option<&[f64]>, least: &[f64]) -> Vec<f32> {
    let n = ((matrix.len() as f64).sqrt() + EPSILON) as usize;
    let mut all: Vec<f32> = matrix.iter().map(|v| if one_nozzle { *v as f32 } else { 0.0 }).collect();
    all.truncate(n * n);
    for (i, v) in all.iter_mut().enumerate() {
        let (from, to) = (i / n, i % n);
        if let (Some(own), true) = (own, from != to) {
            *v = own[to] as f32;
        }
        *v = most(*v, least[to] as f32);
    }
    all
}
