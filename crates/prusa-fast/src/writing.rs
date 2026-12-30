//! Writes the lines of a layer as G-code, and the ways between them: PrusaSlicer's `GCodeGenerator`, `Wipe` and `LabelObjects`

use std::sync::Arc;

use crate::arcs::{self, Arcs, Seg};
use crate::clipper::{Op, Pt};
use crate::config::{flavor, Fixed, OfObject, OfRegion, NOTHING};
use crate::curled::Curled;
use crate::fitted::{hide_seam, reverse, Fitted, Piece};
use crate::geo::whole32;
use crate::lifts::{self, Obstacles, Rise};
use crate::ops::Islands;
use crate::plastic::{length, role, How};
use crate::print::{around, as_a, is, Layer, Print, SKIRT};
use crate::rows::scale;
use crate::seams::{Loop, ScarfHow, Seam};
use crate::surfaces::with;
use crate::text::general;
use crate::walls::Shape;
use crate::ways::{Inner, Travel, Ways};
use crate::writer::{rounded2, rounded_e, Writer, CLOSE, EPSILON, P2, P3};
use std::f64::consts::PI;

/// A value for a user's own G-code
pub enum Var {
    Whole(i32),
    Number(f64),
    /// The same for all nozzles
    All(usize, i32),
}
pub type Vars<'a> = &'a [(&'a str, Var)];
/// What a user's own G-code can read, and what of it it can change
pub struct State {
    pub at: P3,
    /// For each nozzle: how much is retracted, how much more comes after, where its filament is, how much of it went in, and its
    /// weight. Only the first three can change.
    pub nozzles: Vec<[f64; 5]>,
}
/// What is not in Rust yet
pub trait Host: Sync {
    /// Makes G-code of a template.
    fn code(&self, name: &str, template: &str, nozzle: usize, vars: Vars, state: &mut State) -> Result<String, String>;
    /// Remembers that a template did not work.
    fn failed(&self, name: &str, why: &str);
    /// A value for all that come after
    fn set(&self, name: &str, value: i32);
    fn warn(&self, critical: bool, text: &str);
    fn seam(&self, seams: usize, layer: usize, l: &Loop, how: &ScarfHow, last: Pt) -> Seam;
}

/// `GCodeExtrusionRole`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    None,
    Perimeter,
    External,
    Overhang,
    Sparse,
    Solid,
    Top,
    Ironing,
    Bridge,
    Gap,
    Skirt,
    Support,
    Interface,
    Tower,
}
impl Kind {
    fn of(r: u16) -> Kind {
        if is::wall(r) {
            return if is::bridge(r) {
                Kind::Overhang
            } else if r & role::EXTERNAL != 0 {
                Kind::External
            } else {
                Kind::Perimeter
            };
        }
        match r {
            as_a::SPARSE => Kind::Sparse,
            as_a::SOLID | as_a::OVER_BRIDGE => Kind::Solid,
            as_a::TOP => Kind::Top,
            as_a::IRONING => Kind::Ironing,
            as_a::BRIDGE => Kind::Bridge,
            as_a::GAP => Kind::Gap,
            SKIRT => Kind::Skirt,
            as_a::SUPPORT => Kind::Support,
            as_a::INTERFACE => Kind::Interface,
            _ => Kind::None,
        }
    }
    fn name(self) -> &'static str {
        [
            "Unknown",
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
        ][self as usize]
    }
}

/// Where the nozzle can be wiped
#[derive(Default)]
pub struct Wipe {
    pub on: bool,
    most: f64,
    way: Arcs,
    by: Pt,
}
/// `calc_wipe_speed`
fn wipe_speed(f: &Fixed) -> f64 {
    f.travel_speed * 0.8
}
fn way_to_filament(f: &Fixed, nozzle: usize) -> f64 {
    0.95 * (f.retract_speed.at(nozzle) + 0.5).floor() / wipe_speed(f)
}
impl Wipe {
    pub fn new(f: &Fixed, nozzles: &[usize]) -> Wipe {
        let mut most = 0.0;
        for &n in nozzles.iter().filter(|n| *f.wipe.at(**n)) {
            let k = way_to_filament(f, n);
            let mut more = |v: f64| {
                if most < v / k {
                    most = v / k;
                }
            };
            more(*f.retract_length.at(n));
            if nozzles.len() > 1 {
                more(*f.retract_length_toolchange.at(n));
            }
        }
        Wipe { on: most != 0.0, most, ..Default::default() }
    }
    pub fn forget(&mut self) {
        self.way.clear();
        self.by = Pt::new(0, 0);
    }
    pub fn set(&mut self, way: Arcs) {
        self.forget();
        if self.on && way.len() > 1 {
            self.way = way;
        }
    }
    fn set_line(&mut self, mut line: Fitted) {
        self.forget();
        if !self.on || line.is_empty() {
            return;
        }
        let most = whole32(scale(self.most)) as i64;
        self.way = std::mem::take(&mut line[0].way);
        let mut far = arcs::at_least(&self.way);
        for e in &line[1..] {
            if far >= most || is::bridge(e.how.role) || self.way.last().map(|s| s.at) != e.way.first().map(|s| s.at) {
                break;
            }
            far += arcs::at_least(&e.way);
            self.way.extend_from_slice(&e.way[1..]);
        }
    }
}

/// Which layer of an object, or of its supports
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Where {
    pub object: usize,
    pub support: bool,
    pub layer: usize,
}
/// The wipe tower while it is printed
pub struct OnTower {
    pub layer: i32,
    pub change: usize,
    pub z: f64,
}
/// What is told of cooling at bridges at the ends of a line
#[derive(Clone, Copy)]
struct Tells {
    reset: bool,
    start: bool,
    end: bool,
}

pub struct Gen<'a> {
    pub print: &'a Print,
    pub host: &'a dyn Host,
    pub fixed: Arc<Fixed>,
    pub object: OfObject,
    pub region: OfRegion,
    pub w: Writer,
    pub origin: P2,
    pub last: Option<Pt>,
    pub wipe: Wipe,
    /// The copy whose lines are printed, as far as the G-code says, and that whose lines come now
    pub label: [Option<(usize, usize)>; 2],
    pub ways: Ways,
    /// Between objects, or once, or not at all once
    pub outside: bool,
    pub outside_once: bool,
    pub straight_once: bool,
    pub curled: Option<Curled>,
    inner: Option<(Where, Inner)>,
    pub obstacles: Obstacles,
    pub resolution: f64,
    /// Whether loops end before they are closed
    pub clipping: bool,
    /// Whether to leave marks for the cooling and for the pressure
    pub marks: bool,
    pub mark_roles: bool,
    kind: Kind,
    pub written: Kind,
    pub layer_count: u32,
    pub layer_index: i32,
    pub layer: Option<Where>,
    pub over_raft: bool,
    pub volumetric: f64,
    pub height: f32,
    pub z: f32,
    pub highest: f32,
    width: f32,
    /// Whether the nozzle went to where the layer begins
    pub moved: bool,
    pub tower: Option<OnTower>,
    pub fan: Option<f32>,
    pub skirt_done: Vec<f64>,
    pub brim_done: bool,
    pub second_done: bool,
    /// G-code to write before the next line
    pub pending: String,
    pub copy: Option<(usize, usize)>,
}
fn same(a: P2, b: P2) -> bool {
    a[0] == b[0] && a[1] == b[1]
}
fn plus(p: Pt, by: Pt) -> Pt {
    Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))
}
fn mm(v: i32) -> f64 {
    v as f64 * 0.000001
}
/// `scaled<coord_t>`
pub fn nm(v: f64) -> i32 {
    whole32(scale(v))
}

impl<'a> Gen<'a> {
    pub fn new(print: &'a Print, host: &'a dyn Host) -> Gen<'a> {
        let fixed = print.fixed.clone();
        Gen {
            w: Writer::new(fixed.clone()),
            object: print.object.clone(),
            region: print.region.clone(),
            origin: [0.0; 2],
            last: None,
            wipe: Wipe::default(),
            label: [None; 2],
            ways: Ways::default(),
            outside: false,
            outside_once: false,
            straight_once: false,
            curled: None,
            inner: None,
            obstacles: Obstacles::default(),
            resolution: scale(fixed.gcode_resolution),
            clipping: true,
            marks: true,
            mark_roles: fixed.max_volumetric_extrusion_rate_slope_negative > 0.0
                || fixed.max_volumetric_extrusion_rate_slope_positive > 0.0,
            kind: Kind::None,
            written: Kind::None,
            layer_count: 0,
            layer_index: -1,
            layer: None,
            over_raft: false,
            volumetric: 0.0,
            height: 0.0,
            z: 0.0,
            highest: 0.0,
            width: 0.0,
            moved: false,
            tower: None,
            fan: None,
            skirt_done: vec![],
            brim_done: false,
            second_done: false,
            pending: String::new(),
            copy: None,
            fixed,
            print,
            host,
        }
    }
    pub fn set_nozzles(&mut self, ids: &[usize]) {
        self.w.set_nozzles(ids);
        self.wipe = Wipe::new(&self.fixed, ids);
    }
    /// The nozzle in use
    fn id(&self) -> usize {
        self.w.id().unwrap_or(0)
    }
    pub fn at(&self, w: Where) -> &'a Layer {
        let o = &self.print.objects[w.object];
        let all = if w.support { &o.supports } else { &o.layers };
        &all[w.layer]
    }

    /// `point_to_gcode`
    pub fn place(&self, p: Pt) -> P2 {
        let by = self.fixed.extruder_offset.at(self.id());
        [mm(p.x) + self.origin[0] - by[0], mm(p.y) + self.origin[1] - by[1]]
    }
    fn place3(&self, p: [i32; 3]) -> P3 {
        let [x, y] = self.place(Pt::new(p[0], p[1]));
        [x, y, mm(p[2])]
    }
    /// `gcode_to_point`
    pub fn point(&self, p: P2) -> Pt {
        let mut v = [p[0] - self.origin[0], p[1] - self.origin[1]];
        if let Some(id) = self.w.id() {
            let by = self.fixed.extruder_offset.at(id);
            v = [v[0] + by[0], v[1] + by[1]];
        }
        Pt::new(nm(v[0]), nm(v[1]))
    }
    pub fn set_origin(&mut self, to: P2) {
        let by = Pt::new(nm(self.origin[0] - to[0]), nm(self.origin[1] - to[1]));
        self.last = self.last.map(|p| plus(p, by));
        self.wipe.by = plus(self.wipe.by, by);
        self.origin = to;
    }
    pub fn origin_at(&mut self, p: Pt) {
        self.set_origin([mm(p.x), mm(p.y)]);
    }

    /// `placeholder_parser_process`: what a user's own G-code becomes
    pub fn code(&mut self, name: &str, template: &str, nozzle: usize, vars: Vars) -> String {
        self.try_code(name, template, nozzle, vars).unwrap_or_else(|why| {
            self.host.failed(name, &why);
            format!(
                "\n!!!!! Failed to process the custom G-code template {name}\n{why}!!!!! End of an error report for the custom G-code template {name}\n\n"
            )
        })
    }
    fn try_code(&mut self, name: &str, template: &str, nozzle: usize, vars: Vars) -> Result<String, String> {
        let share = self.fixed.used_filament_compensation;
        let tower = self.print.tower.as_ref().map_or(&[][..], |t| &t.used);
        let z = self.w.at[2];
        let used = tower.get(tower.partition_point(|u| u.0 < z as f32)).or(tower.last());
        let count = self.w.nozzles.last().map_or(0, |n| n.id + 1);
        let mut old = State { at: self.w.at, nozzles: vec![[0.0; 5]; count] };
        for n in &self.w.nozzles {
            let more = used.map_or(0.0, |u| u.1[n.id] as f64 * n.section());
            let v = (n.volume() + more) * share;
            old.nozzles[n.id] = [n.retracted, n.extra, n.e, v, v * n.density() * 0.001];
        }
        let mut new = State { at: old.at, nozzles: old.nozzles.clone() };
        let out = self.host.code(name, template, nozzle, vars, &mut new)?;
        if new.at != old.at {
            self.w.at = new.at;
            self.last = Some(self.point([new.at[0], new.at[1]]));
        }
        for n in &mut self.w.nozzles {
            let (a, b) = (&old.nozzles[n.id], &new.nozzles[n.id]);
            let other = |i: usize| (a[i] - b[i]).abs() >= EPSILON;
            if !self.fixed.use_relative_e_distances && other(2) {
                n.e = b[2];
            }
            if other(0) || other(1) {
                n.set_retracted(b[0], b[1])?;
            }
        }
        Ok(out)
    }

    fn label_of(&self, c: (usize, usize)) -> Option<&'a crate::print::Label> {
        self.print.labels.get(self.print.objects[c.0].copies[c.1].label)
    }
    pub fn start_label(&self, l: &crate::print::Label, name: bool, out: &mut String) {
        let f = &self.fixed;
        match f.gcode_label_objects {
            1 => *out += &format!("; printing object {}\n", l.name),
            2 if f.is(&[flavor::REPRAP]) => {
                let name = if name { format!(" A\"{}\"", l.name) } else { String::new() };
                *out += &format!("M486 S{}{name}\n", l.id);
            }
            2 if f.is(&[flavor::MARLIN, flavor::MARLIN_OLD]) => {
                let name = if name { format!("\nM486 A{}", l.name) } else { String::new() };
                *out += &format!("M486 S{}{name}\n", l.id);
            }
            2 if f.is(&[flavor::KLIPPER]) => *out += &format!("EXCLUDE_OBJECT_START NAME='{}'\n", l.name),
            _ => {}
        }
    }
    pub fn stop_label(&self, l: &crate::print::Label, out: &mut String) {
        let f = &self.fixed;
        match f.gcode_label_objects {
            1 => *out += &format!("; stop printing object {}\n", l.name),
            2 if f.is(&[flavor::REPRAP, flavor::MARLIN, flavor::MARLIN_OLD]) => out.push_str("M486 S-1\n"),
            2 if f.is(&[flavor::KLIPPER]) => *out += &format!("EXCLUDE_OBJECT_END NAME='{}'\n", l.name),
            _ => {}
        }
    }
    /// `maybe_stop_instance`
    pub fn stop(&mut self, out: &mut String) {
        if let Some(c) = self.label[0].take() {
            if let Some(l) = self.label_of(c) {
                self.stop_label(l, out);
            }
        }
    }
    /// `maybe_change_instance`
    pub fn relabel(&mut self, out: &mut String) {
        if self.label[1] == self.label[0] {
            return;
        }
        self.stop(out);
        if let Some(c) = self.label[1] {
            self.label[0] = Some(c);
            if let Some(l) = self.label_of(c) {
                self.start_label(l, false, out);
            }
            self.w.reset_e(true, out);
        }
    }

    pub fn retract_and_wipe(&mut self, change: bool, out: &mut String) {
        let Some(id) = self.w.id() else { return };
        if *self.fixed.wipe.at(id) && !self.wipe.way.is_empty() {
            self.w.retract(change, true, out);
            self.do_wipe(change, out);
        }
        self.w.retract(change, false, out);
        self.w.reset_e(false, out);
    }
    /// `Wipe::wipe`
    fn do_wipe(&mut self, change: bool, out: &mut String) {
        const REMARK: &str = "wipe and retract";
        let (way, by) = (std::mem::take(&mut self.wipe.way), self.wipe.by);
        self.wipe.forget();
        let Some(n) = self.w.nozzle() else { return };
        let mut left = n.to_go(n.length(change));
        let Some(last) = self.last.filter(|_| left > 0.0 && !way.is_empty()) else { return };
        let k = way_to_filament(&self.fixed, n.id);
        let speed = wipe_speed(&self.fixed) * 60.0;
        let mark = if self.marks { ";_WIPE" } else { "" };
        let mut prev = rounded2(self.place(last));
        let mut wiped = false;
        let mut p = prev;
        for (i, s) in way.iter().enumerate() {
            p = self.place(plus(s.at, by));
            if same(p, prev) {
                continue;
            }
            if !wiped {
                wiped = true;
                out.push_str(";WIPE_START\n");
                self.w.speed(speed, mark, out);
            }
            let q = rounded2(p);
            // The first one is a way to the start of the line.
            let radius = if i == 0 { 0.0 } else { s.radius as f64 * 0.000001 };
            let mut arc = None;
            let mut done = false;
            if same(q, prev) {
                p = q;
            } else {
                let mut straight = radius == 0.0;
                if !straight {
                    let mut c = arcs::center(pair(prev), pair(q), radius, s.ccw);
                    let mut a = arcs::angle(pair(prev), pair(q), radius) as f32;
                    let mut e = rounded_e(k * (a as f64 * radius.abs()));
                    if e > left - EPSILON {
                        if e > left + EPSILON {
                            c = arcs::center(pair(prev), pair(p), radius, s.ccw);
                            a = arcs::angle(pair(prev), pair(p), radius) as f32;
                            e = k * (a as f64 * radius.abs());
                            let turn = if s.ccw { a } else { -a } as f64 * (left / e);
                            let (sin, cos) = (crate::math::sin(turn), crate::math::cos(turn));
                            let v = (prev[0] - c.0, prev[1] - c.1);
                            p = rounded2([c.0 + (cos * v.0 + -sin * v.1), c.1 + (sin * v.0 + cos * v.1)]);
                        } else {
                            p = q;
                        }
                        e = left;
                        done = true;
                    } else {
                        p = q;
                    }
                    let ij = rounded2([c.0 - prev[0], c.1 - prev[1]]);
                    if same(ij, [0.0; 2]) {
                        (straight, done) = (true, false);
                    } else {
                        arc = Some((ij, e));
                    }
                }
                if let Some((ij, e)) = arc {
                    self.w.arc(p, ij, s.ccw, -e, REMARK, out);
                    left -= e;
                } else if straight {
                    let q = rounded2(p);
                    if same(q, prev) {
                        p = q;
                    } else {
                        let v = [q[0] - prev[0], q[1] - prev[1]];
                        let mut e = rounded_e(k * (v[0] * v[0] + v[1] * v[1]).sqrt());
                        if e > left - EPSILON {
                            if e > left + EPSILON {
                                let t = left / e;
                                p = rounded2([prev[0] + (p[0] - prev[0]) * t, prev[1] + (p[1] - prev[1]) * t]);
                            } else {
                                p = q;
                            }
                            e = left;
                            done = true;
                        } else {
                            p = q;
                        }
                        self.w.line(p, -e, REMARK, out);
                        left -= e;
                    }
                }
            }
            if done {
                break;
            }
            prev = p;
        }
        if wiped {
            out.push_str(";WIPE_END\n");
            self.last = Some(self.point(p));
        }
    }

    /// Between walls of all regions, or how wide outer walls are, on average
    fn mean(&self, w: Where, all: &[(f32, usize)]) -> f32 {
        let (mut sum, mut n) = (0.0f32, 0);
        for (s, c) in all {
            sum += s;
            n += c;
        }
        if n != 0 {
            return sum / n as f32;
        }
        let all = &self.print.objects[w.object].nozzles;
        let sum = all.iter().fold(0.0f32, |a, n| a + scale(*self.fixed.nozzle_diameter.at(*n)) as f32);
        sum / all.len() as f32
    }
    /// `AvoidCrossingPerimeters::init_layer`
    pub fn ways_layer(&mut self, w: Where) {
        let l = self.at(w);
        let width = self.mean(w, &l.wide[..1]);
        self.ways.layer(&l.shape, width);
    }
    fn set_inside(&mut self, w: Where) {
        let l = self.at(w);
        let o = &self.print.objects[w.object];
        let below = if w.support { o.layer_below(l.z).map(|i| &o.layers[i].shape) } else { None };
        let gap = self.mean(w, &l.wide[1..]);
        self.ways.set_inside(&l.shape, below, &l.tops, gap);
    }
    fn set_outside(&mut self, w: Where) {
        let z = self.at(w).z;
        let mut wide = vec![];
        let mut all = Shape::default();
        for o in &self.print.objects {
            let here = o.layer_at(z);
            let below = if w.support { o.layer_below(z) } else { None };
            wide.extend(here.map(|i| o.layers[i].wide[1]));
            let mut holes: Vec<Vec<Pt>> = vec![];
            for i in [here, below].into_iter().flatten() {
                let s = &o.layers[i].shape;
                let some = s.shape.iter().zip(&s.hole).filter(|h| *h.1 != 0);
                holes.extend(some.map(|(p, _)| p.iter().rev().copied().collect()));
            }
            for c in &o.copies {
                for h in &holes {
                    all.push(&h.iter().map(|p| plus(*p, c.at)).collect::<Vec<_>>());
                }
            }
        }
        let gap = self.mean(w, &wide);
        self.ways.set_outside(&all, gap);
    }
    /// `AvoidCrossingPerimeters::travel_to`: a way around walls, and whether the nozzle need not be wiped
    fn around_walls(&mut self, to: Pt) -> (Vec<Pt>, bool) {
        let (Some(w), Some(from)) = (self.layer, self.last) else { return (vec![to], false) };
        let outside = self.outside || self.outside_once;
        let by = if outside { Pt::new(nm(self.origin[0]), nm(self.origin[1])) } else { Pt::new(0, 0) };
        let detour = self.fixed.avoid_crossing_perimeters_max_detour;
        let t = Travel {
            from: plus(from, by),
            to: plus(to, by),
            detour: detour.value,
            spacing: self.mean(w, &self.at(w).wide[1..]),
            percent: detour.percent as i32,
            outside: outside as i32,
            support: w.support as i32,
            lifts: (*self.fixed.travel_max_lift.at(self.id()) > 0.0) as i32,
        };
        let (mut way, smooth) = match self.ways.go(&t, false) {
            Some(out) => out,
            None => {
                if outside {
                    self.set_outside(w);
                } else {
                    self.set_inside(w);
                }
                self.ways.go(&t, true).unwrap_or((vec![t.from, t.to], false))
            }
        };
        if outside {
            way.iter_mut().for_each(|p| *p = Pt::new(p.x.wrapping_sub(by.x), p.y.wrapping_sub(by.y)));
        }
        (way, smooth)
    }
    /// `needs_retraction`
    pub fn needs_retraction(&mut self, way: &[Pt], role: u16) -> bool {
        let Some(id) = self.w.id() else { return false };
        if length(way) < scale(*self.fixed.retract_before_travel.at(id)) {
            return false;
        }
        if let (as_a::SUPPORT, Some(w)) = (role, self.layer) {
            if let Some((_, islands)) = &self.at(w).support {
                let own = around(way);
                let mut left: Option<Shape> = None;
                for i in islands {
                    let b = around(i.shape.get(0));
                    if b[2] < own[0] || b[0] > own[2] || b[3] < own[1] || b[1] > own[3] {
                        continue;
                    }
                    let now = left.take().unwrap_or_else(|| {
                        let mut one = Shape::default();
                        one.push(way);
                        one
                    });
                    let now = with(|t| t.cut_open(Op::Difference, &now, &i.shape));
                    if now.ends.is_empty() {
                        return false;
                    }
                    left = Some(now);
                }
            }
        }
        if let Some(w) = self.layer {
            if self.fixed.only_retract_when_crossing_perimeters && self.region.fill_density > 0.0 {
                if self.inner.as_ref().is_none_or(|i| i.0 != w) {
                    let mut all = Islands::default();
                    self.at(w).regions.iter().for_each(|r| all.append(&r.inside));
                    self.inner = Some((w, Inner::new(&all)));
                }
                if self.inner.as_ref().is_some_and(|i| i.1.holds(way)) {
                    return false;
                }
            }
        }
        true
    }
    /// `generate_travel_xy_path`
    pub fn way(&mut self, from: Pt, to: Pt, retracts: bool, smooth: &mut bool) -> Vec<Pt> {
        let around = self.fixed.avoid_crossing_perimeters && !self.straight_once;
        let mut out = vec![from, to];
        if self.fixed.avoid_crossing_curled_overhangs && !around {
            if let Some(c) = &self.curled {
                let by = Pt::new(nm(self.origin[0]), nm(self.origin[1]));
                let minus = Pt::new(by.x.wrapping_neg(), by.y.wrapping_neg());
                out = c.go(plus(from, by), plus(to, by)).into_iter().map(|p| plus(p, minus)).collect();
            }
        }
        if retracts && around {
            (out, *smooth) = self.around_walls(to);
        }
        out
    }
    pub fn lift(&self, id: usize) -> lifts::Settings {
        let f = &self.fixed;
        lifts::Settings {
            lift: *f.retract_lift.at(id),
            most_lift: *f.travel_max_lift.at(id),
            slope: *f.travel_slope.at(id),
            below: *f.retract_lift_below.at(id),
            above: *f.retract_lift_above.at(id),
            speed: [&f.machine_max_feedrate_x, &f.machine_max_feedrate_y, &f.machine_max_feedrate_z].map(|v| *v.at(id)),
            acceleration: *f.machine_max_acceleration_travel.at(id),
            acceleration_z: *f.machine_max_acceleration_z.at(id),
            jerk_z: *f.machine_max_jerk_z.at(id),
            ramps: *f.travel_ramping_lift.at(id) as i32,
            marlin: f.is(&[flavor::MARLIN]) as i32,
        }
    }
    /// `travel_to`. `label`: whether to say whose lines come next. `height`: whether to write the first height in any case
    pub fn travel(
        &mut self,
        from: [i32; 3],
        to: [i32; 3],
        role: u16,
        remark: &str,
        label: bool,
        height: bool,
        out: &mut String,
    ) {
        let z = mm(from[2]);
        let (a, b) = (Pt::new(from[0], from[1]), Pt::new(to[0], to[1]));
        let mut smooth = false;
        let needs = self.needs_retraction(&[a, b], role);
        let mut way = self.way(a, b, needs, &mut smooth);
        let needs = self.needs_retraction(&way, role);
        if needs {
            if smooth {
                self.wipe.forget();
            }
            let before = self.last;
            self.retract_and_wipe(false, out);
            if let Some(now) = self.last.filter(|_| self.last != before) {
                way = self.way(now, b, needs, &mut smooth);
            }
        } else {
            self.wipe.forget();
        }
        (self.outside_once, self.straight_once) = (false, false);
        let id = self.id();
        let set = self.lift(id);
        let flat = !needs
            || *self.fixed.retract_length.at(id) == 0.0
            || set.above > 0.0 && z < set.above
            || set.below > 0.0 && z > set.below;
        let mut travel: Vec<[i32; 3]> = if flat {
            // `generate_flat_travel` takes a float.
            let z = whole32((z as f32 / 0.000001f32) as f64);
            way.iter().map(|p| [p.x, p.y, z]).collect()
        } else {
            let by = Pt::new(nm(self.origin[0]), nm(self.origin[1]));
            self.obstacles.go(&way, z, by, &set)
        };
        if self.region.scarf_seam_placement != 0
            && role == as_a::OUTER_WALL
            && flat
            && travel.len() == 2
            && nm(2.0) as f64 > length(&way)
        {
            travel.pop();
        }
        travel.push(to);
        let short = self.fixed.travel_short_distance_acceleration > 0.0
            && is::outer_wall(role)
            && length(&way) < scale(*self.fixed.retract_before_travel.at(id));
        self.go(&travel, remark, label, height, short, out);
    }
    /// `generate_travel_gcode`
    pub fn go(&mut self, travel: &[[i32; 3]], remark: &str, label: bool, height: bool, short: bool, out: &mut String) {
        if travel.is_empty() {
            return;
        }
        let all = (self.fixed.travel_acceleration + 0.5) as u32;
        let less = (self.fixed.travel_short_distance_acceleration + 0.5) as u32;
        self.w.accelerate(true, if short { less } else { all }, out);
        for (i, p) in travel.iter().enumerate() {
            let to = self.place3(*p);
            if label && i == travel.len().saturating_sub(2) {
                self.label_now(out);
            }
            if height && i == 0 {
                if (to[0] - self.w.at[0]).abs() < CLOSE && (to[1] - self.w.at[1]).abs() < CLOSE {
                    self.w.to_z_always(to[2], remark, out);
                } else {
                    self.w.to_xyz_always(to, remark, out);
                }
            } else {
                self.w.to_xyz(to, remark, out);
            }
            self.last = Some(Pt::new(p[0], p[1]));
        }
        if short && less != all || !self.w.separate_travel() {
            self.w.accelerate(true, all, out);
        }
    }
    fn label_now(&mut self, out: &mut String) {
        if !self.w.many {
            self.relabel(out);
        }
    }
    /// `travel_to_first_position`
    pub fn first_travel(&mut self, to: [i32; 3], from_z: f64, role: u16, label: bool, out: &mut String) {
        let id = self.id();
        let f = self.fixed.clone();
        let ramps = *f.travel_ramping_lift.at(id);
        let p = self.place3(to);
        if let Some(last) = self.last.filter(|_| !ramps) {
            let from = [last.x, last.y, nm(from_z)];
            self.travel(from, to, role, "travel to first layer point", label, true, out);
        } else {
            let mut lift = *if ramps { &f.travel_max_lift } else { &f.retract_lift }.at(id);
            let (most, least) = (*f.retract_lift_below.at(id), *f.retract_lift_above.at(id));
            if least > 0.0 && p[2] < least || most > 0.0 && p[2] > most {
                lift = 0.0;
            }
            if *f.retract_length.at(id) > 0.0 && self.last.is_none() {
                self.w.retract(false, false, out);
                self.w.to_z_always(from_z + lift, "lift", out);
            }
            const REMARK: &str = "move to first layer point";
            if label {
                self.label_now(out);
            }
            self.w.to_xy_always([p[0], p[1]], REMARK, out);
            self.w.to_z_always(p[2], REMARK, out);
            (self.outside_once, self.straight_once) = (false, false);
            self.last = Some(Pt::new(to[0], to[1]));
            self.w.at = p;
        }
        self.moved = true;
    }
    /// `get_layer_change_xy_path`
    pub fn layer_way(&mut self, from: P2, to: P2) -> Vec<Pt> {
        let (a, b) = (self.point(from), self.point(to));
        let way = self.way(a, b, true, &mut false);
        way.into_iter().map(|p| self.point(self.place(p))).collect()
    }
    /// `get_ramping_layer_change_gcode`
    pub fn ramp(&mut self, from: P3, to: P3, id: usize, out: &mut String) {
        let way = self.layer_way([from[0], from[1]], [to[0], to[1]]);
        let mut r: Rise = self.obstacles.rise(&way, &self.lift(id));
        let up = to[2] - from[2];
        if up >= r.height {
            r.height = up;
        }
        let far = length(&way) * 0.000001;
        let there = r.height / r.end * far;
        let there = if there < r.height { there } else { r.height };
        if there < up {
            (r.height, r.end) = (up, far);
        }
        for p in lifts::lifted(&way, from[2], &r) {
            let p = self.place3(p);
            self.w.to_xyz_always(p, "layer change", out);
        }
    }

    /// `extrude_smooth_path`. `scarf`: how many of its pieces are the start of a scarf
    pub fn line(
        &mut self,
        l: &Fitted,
        closed: bool,
        remark: &str,
        speed: f64,
        scarf: usize,
        out: &mut String,
    ) -> Result<(), String> {
        let mut over_air = false;
        let mut tells = Tells { reset: false, start: false, end: false };
        for (i, e) in l.iter().enumerate() {
            let next = l.get(i + 1);
            if is::bridge(e.how.role) {
                tells.start = !over_air;
                tells.end = next.is_none_or(|n| !is::bridge(n.how.role));
                over_air = true;
            } else if over_air {
                (tells.start, tells.end, over_air) = (false, false, false);
            }
            if next.is_none() {
                tells.reset = true;
            }
            self.extrude(e, remark, speed, tells, out)?;
        }
        let normal = crate::arcs::rounded_up(self.fixed.default_acceleration) as u32;
        self.w.accelerate(false, normal, out);
        if closed {
            self.wipe.set_line(l[scarf.min(l.len())..].to_vec());
        } else {
            let mut back = l.clone();
            reverse(&mut back);
            self.wipe.set_line(back);
        }
        Ok(())
    }
    /// `cap_speed`
    fn capped(&self, mut speed: f64, id: usize, how: &How) -> f64 {
        let f = &self.fixed;
        let mut cap = |most: f64| {
            if most < speed {
                speed = most;
            }
        };
        if f.max_volumetric_speed > 0.0 {
            cap(f.max_volumetric_speed / how.volume);
        }
        let own = *f.filament_max_volumetric_speed.at(id);
        if own > 0.0 {
            cap(own / how.volume);
        }
        if how.role == as_a::SPARSE {
            let most =
                *if how.crossing != 0 { &f.filament_infill_max_crossing_speed } else { &f.filament_infill_max_speed }
                    .at(id);
            if most > 0.0 {
                cap(most);
            }
        }
        speed
    }
    fn acceleration(&self, r: u16) -> f64 {
        let f = &self.fixed;
        let first = self.layer.is_some_and(|w| self.at(w).id == 0);
        let some = [
            (first, f.first_layer_acceleration),
            (self.over_raft, self.object.first_layer_acceleration_over_raft),
            (is::bridge(r), f.bridge_acceleration),
            (r == as_a::TOP, f.top_solid_infill_acceleration),
            (is::solid(r), f.solid_infill_acceleration),
            (is::infill(r), f.infill_acceleration),
            (is::outer_wall(r), f.external_perimeter_acceleration),
            (is::wall(r), f.perimeter_acceleration),
        ];
        some.into_iter().find(|(on, a)| *on && *a > 0.0).map_or(f.default_acceleration, |(_, a)| a)
    }
    fn speed_of(&self, r: u16) -> Result<f64, String> {
        let s = &self.region;
        Ok(match r {
            as_a::WALL => s.perimeter_speed,
            as_a::OUTER_WALL => s.external_speed(),
            r if is::bridge(r) => s.bridge_speed,
            as_a::SPARSE => s.infill_speed,
            as_a::SOLID => s.solid_speed(),
            as_a::OVER_BRIDGE => {
                let solid = s.solid_speed();
                let own = s.over_bridge_speed.of(solid);
                if own > 0.0 {
                    own
                } else {
                    solid
                }
            }
            as_a::TOP => s.top_speed(),
            as_a::IRONING => s.ironing_speed,
            as_a::GAP => s.gap_fill_speed,
            _ => return Err("Invalid speed".into()),
        })
    }
    /// `_extrude`
    fn extrude(
        &mut self,
        e: &Piece,
        remark: &str,
        mut speed: f64,
        tells: Tells,
        out: &mut String,
    ) -> Result<(), String> {
        let (how, r) = (&e.how, e.how.role);
        let bridge = is::bridge(r);
        let on_bridge = if bridge { " (bridge)" } else { "" };
        let labelled = self.label[0].is_some();
        if self.w.many && labelled {
            self.relabel(out);
        }
        let start = e.way[0];
        match self.last {
            None => {
                const REMARK: &str = "move to print after unknown position";
                self.retract_and_wipe(false, out);
                self.label_now(out);
                self.w.to_xy(self.place(start.at), REMARK, out);
                self.w.to_z_always(self.z as f64, REMARK, out);
            }
            Some(last) if last != start.at => {
                let remark = format!("move to first {remark}{on_bridge} point");
                // `scaled` of a float is counted in floats.
                let from = [last.x, last.y, whole32((self.z / 0.000001f32) as f64)];
                let z = self.z as f64 + (start.height as f64 - 1.0) * how.height as f64;
                self.travel(from, [start.at.x, start.at.y, nm(z)], r, &remark, true, false, out);
            }
            _ => {}
        }
        self.w.unretract(out);
        if self.w.many && !labelled {
            self.relabel(out);
        }
        out.push_str(&std::mem::take(&mut self.pending));
        if self.fixed.default_acceleration > 0.0 {
            let a = (self.acceleration(r) + 0.5).floor() as u32;
            self.w.accelerate(false, a, out);
        }
        let id = self.id();
        let mut per_mm = self.w.nozzle().map_or(0.0, |n| n.per_mm3) * how.volume;
        if self.w.letter.is_none() {
            per_mm = 0.0;
        }
        if speed == -1.0 {
            speed = self.speed_of(r)?;
        }
        if self.volumetric != 0.0 && speed == 0.0 {
            speed = self.volumetric / how.volume;
        }
        if self.layer.is_some_and(|w| self.at(w).id == 0) {
            let infill = self.fixed.first_layer_infill_speed.of(speed);
            speed = if r == as_a::SOLID && infill > 0.0 { infill } else { self.fixed.first_layer_speed.of(speed) };
        } else if self.over_raft {
            speed = self.object.first_layer_speed_over_raft.of(speed);
        }
        let mut fan = -1.0f32;
        if let Some(over) = e.over {
            let mut outer = self.region.external_speed();
            if outer == 0.0 {
                outer = self.volumetric / how.volume;
            }
            let outer = self.capped(outer, id, how);
            let (own, f) =
                over_air_speed(how.width, over, &self.region, &self.fixed, id, outer as f32, speed as f32, self.fan);
            if own > -1.0 {
                speed = own as f64;
            }
            fan = f;
        }
        let speed = self.capped(speed, id, how);
        let kind = Kind::of(r);
        if self.mark_roles && kind != self.kind {
            self.kind = kind;
            *out += &format!(";_EXTRUSION_ROLE:{}\n", kind as i32);
        }
        let tower = self.written == Kind::Tower;
        if kind != self.written {
            self.written = kind;
            *out += &format!(";TYPE:{}\n", kind.name());
        }
        if tower || self.width != how.width {
            self.width = how.width;
            *out += &format!(";WIDTH:{}\n", general(how.width as f64));
        }
        if tower || (self.height - how.height).abs() as f64 > EPSILON {
            self.height = how.height;
            *out += &format!(";HEIGHT:{}\n", general(how.height as f64));
        }
        let mut mark = String::new();
        if self.marks {
            if bridge && tells.start {
                out.push_str(";_BRIDGE_FAN_START\n");
            } else if !bridge {
                mark.push_str(";_EXTRUDE_SET_SPEED");
            }
            if is::outer_wall(r) {
                mark.push_str(";_EXTERNAL_PERIMETER");
            } else if is::wall(r) && how.wall >= 0 {
                mark += &format!(";_INTERNAL_PERIMETER{}", how.wall);
            }
        }
        self.w.speed(speed * 60.0, &mark, out);
        if fan >= 0.0 {
            let fan = fan as i32;
            if self.fan != Some(fan as f32) {
                self.fan = Some(fan as f32);
                *out += &format!(";_SET_FAN_SPEED{fan}\n");
            }
        } else if self.fan.is_some() && fan < 0.0 {
            self.fan = None;
            out.push_str(";_RESET_FAN_SPEED\n");
        }
        let remark = if self.fixed.gcode_comments { format!("{remark}{on_bridge}") } else { String::new() };
        let mut exact = self.place(start.at);
        let mut prev = rounded2(exact);
        for s in e.way.windows(2) {
            let (before, s): (&Seg, &Seg) = (&s[0], &s[1]);
            let to = self.place(s.at);
            let p = rounded2(to);
            if same(p, prev) {
                continue;
            }
            let mut arc = None;
            if s.radius != 0.0 {
                let radius = s.radius as f64 * 0.000001;
                let c = arcs::center(pair(exact), pair(to), radius, s.ccw);
                let ij = rounded2([c.0 - prev[0], c.1 - prev[1]]);
                arc = (!same(ij, [0.0; 2])).then_some((radius, ij));
            }
            if let Some((radius, ij)) = arc {
                let far = arcs::angle(pair(prev), pair(p), radius) * radius.abs();
                self.w.arc(p, ij, s.ccw, per_mm * far, &remark, out);
            } else {
                let v = [p[0] - prev[0], p[1] - prev[1]];
                let far = (v[0] * v[0] + v[1] * v[1]).sqrt();
                if far > 0.0 {
                    let more = per_mm * far * s.plastic as f64;
                    if s.height < 1.0 || before.height < 1.0 {
                        let z = self.z + (s.height - 1.0) * self.height;
                        self.w.slope([p[0], p[1], z as f64], more, out);
                    } else {
                        self.w.line(p, more, &remark, out);
                    }
                }
            }
            (prev, exact) = (p, to);
        }
        if self.marks {
            if bridge && tells.end {
                out.push_str(";_BRIDGE_FAN_END\n");
            } else if !bridge {
                out.push_str(";_EXTRUDE_END\n");
            }
        }
        if self.fan.is_some() && tells.reset {
            self.fan = None;
            out.push_str(";_RESET_FAN_SPEED\n");
        }
        self.last = e.way.last().map(|s| s.at);
        Ok(())
    }
    /// `extrude_perimeters`
    pub fn wall_line(
        &mut self,
        w: &crate::turns::Wall,
        slot: usize,
        copy: usize,
        out: &mut String,
    ) -> Result<(), String> {
        const SMALL: f64 = 6.5 / 0.000001 * 2.0 * PI;
        let small = crate::print::length(w.part) <= SMALL;
        let speed = if small { self.region.small_speed() } else { -1.0 };
        self.line(&w.way, w.part.is_loop(), "perimeter", speed, w.scarf, out)?;
        let outer = is::outer_wall(w.part.role());
        if outer {
            self.obstacles.mark((slot as i32, copy as i32, key(w.part)));
        }
        let some = w.way.first().and_then(|e| e.way.first()).is_some_and(|s| s.plastic > 0.0);
        if !self.wipe.on && outer && self.layer.is_some() && self.region.perimeters > 1 && some {
            let far = scale(*self.fixed.nozzle_diameter.at(self.id()));
            if let Some(p) = hide_seam(&w.way, w.turned, far) {
                self.w.to_xy(self.place(p), "move inwards before travel", out);
                self.last = Some(p);
            }
        }
        Ok(())
    }

    fn temperature(&self) -> i32 {
        let id = self.id();
        let f = &self.fixed;
        let normal = *f.temperature.at(id);
        if self.layer.is_none_or(|w| self.at(w).id == 0) || normal == 0 {
            *f.first_layer_temperature.at(id)
        } else {
            normal
        }
    }
    fn oozes(&self) -> bool {
        self.fixed.ooze_prevention && !self.fixed.single_extruder_multi_material
    }
    fn heights(&self) -> [(&'static str, Var); 3] {
        [
            ("layer_num", Var::Whole(self.layer_index)),
            ("layer_z", Var::Number(self.w.at[2] - self.fixed.z_offset)),
            ("max_layer_z", Var::Number(self.highest as f64)),
        ]
    }
    pub fn filament_code(&mut self, start: bool, id: usize, out: &mut String) {
        let f = self.fixed.clone();
        let (name, code) = if start {
            ("start_filament_gcode", f.start_filament_gcode.at(id))
        } else {
            ("end_filament_gcode", f.end_filament_gcode.at(id))
        };
        if code.is_empty() {
            return;
        }
        let [a, b, c] = self.heights();
        *out += &self.code(name, code, id, &[a, b, c, ("filament_extruder_id", Var::Whole(id as i32))]);
        end_line(out);
    }
    /// `set_extruder`
    pub fn change(&mut self, to: usize, z: f64, out: &mut String) {
        if !self.w.needs_change(to) {
            return;
        }
        let f = self.fixed.clone();
        if !self.w.many {
            self.host.set("current_extruder", to as i32);
            self.filament_code(true, to, out);
            self.w.change(to, out);
            return;
        }
        if !f.complete_objects {
            self.stop(out);
        }
        self.retract_and_wipe(true, out);
        self.wipe.forget();
        let before = self.w.id();
        if let Some(id) = before {
            self.filament_code(false, id, out);
            if self.oozes() {
                let idle = *f.idle_temperature.at(id);
                let delta = f.standby_temperature_delta;
                if idle != NOTHING || delta != 0 {
                    let t = if idle == NOTHING { self.temperature() + delta } else { idle };
                    self.w.heat(t, false, Some(id), out);
                    if out.ends_with('\n') {
                        out.pop();
                    }
                    out.push_str(" ;cooldown\n");
                }
            }
        }
        let mut own = String::new();
        if !f.toolchange_gcode.is_empty() {
            let vars = [
                ("previous_extruder", Var::Whole(before.map_or(-1, |i| i as i32))),
                ("next_extruder", Var::Whole(to as i32)),
                ("layer_num", Var::Whole(self.layer_index)),
                ("layer_z", Var::Number(z)),
                ("toolchange_z", Var::Number(z)),
                ("max_layer_z", Var::Number(self.highest as f64)),
            ];
            own = self.code("toolchange_gcode", &f.toolchange_gcode, to, &vars);
            out.push_str(&own);
            end_line(out);
        }
        let mut command = String::new();
        self.w.change(to, &mut command);
        if !changes_tool(&own, self.w.change_prefix(), to) {
            out.push_str(&command);
        }
        let xl = f.printer_notes.contains("PRINTER_VENDOR_PRUSA3D") && f.printer_notes.contains("PRINTER_MODEL_XL");
        if !xl {
            let unload = *f.filament_unload_time.at(before.unwrap_or(usize::MAX)) as f32;
            let time = unload + *f.filament_load_time.at(to) as f32;
            if time > 0.0 {
                *out += &format!(";_TOOLCHANGE_TIME{time:.6}\n");
            }
        }
        self.fan = None;
        out.push_str(";_TOOLCHANGE_END\n");
        if f.single_extruder_multi_material && !f.wipe_tower {
            let t = if self.layer_index <= 0 { &f.first_layer_temperature } else { &f.temperature };
            self.w.heat(*t.at(to), false, None, out);
        }
        self.host.set("current_extruder", to as i32);
        self.filament_code(true, to, out);
        if self.oozes() && f.standby_temperature_delta != 0 {
            self.w.heat(self.temperature(), true, Some(to), out);
        }
        self.last = None;
    }
}
fn pair(p: P2) -> (f64, f64) {
    (p[0], p[1])
}
/// A wall's number, among those of its layer
pub fn key(p: &crate::print::Part) -> u64 {
    p.all().first().map_or(0, |l| l.id as u64)
}
/// `check_add_eol`
pub fn end_line(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}
/// `custom_gcode_changes_tool`
fn changes_tool(code: &str, prefix: &str, to: usize) -> bool {
    let s = code.as_bytes();
    let mut ok = false;
    let mut from = 0;
    while let Some(p) = code.get(from..).and_then(|c| c.find(prefix)) {
        let p = from + p;
        if p + 1 == s.len() {
            break;
        }
        from = p + 1;
        while !code.is_char_boundary(from) {
            from += 1;
        }
        let blank = |c: &&u8| matches!(**c, b' ' | b'\t' | b'\r' | 0x0b | 0x0c);
        let before = s[..p].iter().rev().take_while(|c| **c != b'\n');
        if before.clone().count() != before.filter(blank).count() {
            continue;
        }
        let rest = code[from..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if let Ok(n) = rest[..digits].parse::<u32>() {
            ok = n as usize == to;
        }
    }
    ok
}

/// `calculate_overhang_speed`: how fast to print over air, and how fast the fan turns then. -1 where nothing is said
#[allow(clippy::too_many_arguments)]
fn over_air_speed(
    width: f32,
    over: [f32; 3],
    r: &OfRegion,
    f: &Fixed,
    id: usize,
    outer: f32,
    normal: f32,
    fan_now: Option<f32>,
) -> (f32, f32) {
    // From the largest distance to the smallest one, so that the list is sorted
    let list = |v: [f32; 5]| -> Vec<(f32, f32)> {
        let mut out: Vec<(f32, f32)> = vec![];
        for (percent, v) in [0, 25, 50, 75, 100].into_iter().zip(v) {
            let far = width * (1.0 - percent as f32 / 100.0);
            match out.iter_mut().find(|e| e.0 == far) {
                Some(e) => e.1 = v,
                None => out.push((far, v)),
            }
        }
        out.reverse();
        out
    };
    let at = |list: &[(f32, f32)], far: f32| {
        let k = list.partition_point(|e| e.0 < far);
        let Some(b) = list.get(k) else { return list[list.len() - 1].1 };
        if k == 0 {
            return b.1;
        }
        let a = list[k - 1];
        let t = (far - a.0) / (b.0 - a.0);
        (1.0 - t) * a.1 + t * b.1
    };
    let less = |a: f32, b: f32| if b < a { b } else { a };
    let base = if outer > 0.0 { outer } else { normal };
    let own = |v: f64| {
        let v = v as f32;
        if (v as f64) < EPSILON {
            base
        } else {
            v
        }
    };
    let speeds = if r.enable_dynamic_overhang_speeds {
        let v = [r.overhang_speed_0, r.overhang_speed_1, r.overhang_speed_2, r.overhang_speed_3]
            .map(|v| own(v.of(base as f64)));
        list([v[0], v[1], v[2], v[3], own(normal as f64)])
    } else {
        vec![(0.0, own(normal as f64))]
    };
    let cools = *f.enable_dynamic_fan_speeds.at(id);
    let fans = if cools {
        let v = [&f.overhang_fan_speed_0, &f.overhang_fan_speed_1, &f.overhang_fan_speed_2, &f.overhang_fan_speed_3];
        let v = v.map(|v| *v.at(id) as f32);
        list([v[0], v[1], v[2], v[3], 0.0])
    } else {
        vec![(0.0, 0.0)]
    };
    let here = less(at(&speeds, over[0]), at(&speeds, over[1]));
    let near_curled = at(&speeds, width * over[2]);
    let mut fan = less(at(&fans, over[0]), at(&fans, over[1]));
    let speed = if r.enable_dynamic_overhang_speeds { less(near_curled, here) } else { -1.0 };
    if !cools {
        fan = -1.0;
    } else if let Some(now) = fan_now {
        if fan < now && now - fan <= 3.0 {
            fan = now;
        }
    }
    (speed, fan)
}
