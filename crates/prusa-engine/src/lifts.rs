//! How high the nozzle goes on its way, and what it must not run into: PrusaSlicer's `Travels`

use std::collections::HashSet;

use crate::clipper::Pt;
use crate::fine::{mm, outlines, Fine, Line};
use crate::geo::whole32;
use crate::math::tan;
use crate::ops::Islands;
use crate::plastic::length;
use crate::seam_points::{along, len, less, scaled, unit, unscaled};
use crate::supports::holds;

const EPSILON: f64 = 1e-4;

/// `filament_travel_lift_…` and what the machine can do, for one nozzle
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Settings {
    pub lift: f64,
    pub most_lift: f64,
    pub slope: f64,
    pub below: f64,
    pub above: f64,
    pub speed: [f64; 3],
    pub acceleration: f64,
    pub acceleration_z: f64,
    pub jerk_z: f64,
    pub ramps: i32,
    pub marlin: i32,
}
/// `ElevatedTravelParams`
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rise {
    pub height: f64,
    pub end: f64,
    /// Over how much of the way it goes over from rising to level, and in how many steps
    pub blend: f64,
    pub steps: u32,
}
impl Rise {
    /// `ElevatedTravelFormula`: how high it is there
    pub fn at(&self, far: f64) -> f64 {
        let (mut from, mut to) = (self.end - self.blend / 2.0, self.end + self.blend / 2.0);
        if from < 0.0 {
            (from, to) = (self.end, self.end);
        }
        if far > from && far < to {
            let slope = self.height / self.end;
            let a = -slope / 2.0 / self.blend;
            let b = slope * to / self.blend;
            let c = self.height + a * (to * to);
            return a * far * far + b * far + c;
        }
        if far < self.end {
            far / self.end * self.height
        } else {
            self.height
        }
    }
    /// `linspace`: where on the way it needs points
    pub fn places(&self) -> Vec<f64> {
        let (from, to) = (self.end - self.blend / 2.0, self.end + self.blend / 2.0);
        match self.steps {
            0 => vec![],
            1 => vec![(from + to) / 2.0],
            n => {
                let step = (to - from) / n as f64;
                (0..n - 1).map(|i| from + i as f64 * step).chain([to]).collect()
            }
        }
    }
}
/// `slice_xy_path`: a way with points at these places too, and how far along each point is
pub fn sliced(way: &[Pt], places: &[f64]) -> Vec<(Pt, f64)> {
    let mut out = vec![(way[0], 0.0)];
    let mut all = 0.0;
    let mut places = places.iter().peekable();
    for w in way.windows(2) {
        let (a, b) = (unscaled(w[0]), unscaled(w[1]));
        let l = len(less(b, a));
        while let Some(far) = places.next_if(|p| **p <= all + l) {
            let p = scaled(along(a, far - all, unit(less(b, a))));
            if p != w[0] && p != w[1] {
                out.push((p, *far));
            }
        }
        all += l;
        out.push((w[1], all));
    }
    out
}

/// Whose a line is: the number of the object, that of its copy, and what it is part of
type Whose = (i32, i32, u64);
/// Lines that a nozzle may run into
#[derive(Default)]
struct Lines {
    all: Fine,
    whose: Vec<Whose>,
}
/// An object in this layer, and where its copies are
pub struct Object {
    pub slices: Islands,
    pub copies: Vec<Pt>,
}
/// `TravelObstacleTracker`
#[derive(Default)]
pub struct Obstacles {
    pub objects: Vec<Object>,
    below: Lines,
    here: Lines,
    /// The outer walls that are there already
    done: HashSet<Whose>,
}
fn moved(p: Pt, by: Pt) -> Pt {
    Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))
}
fn fine(a: Pt, b: Pt) -> Line {
    [mm(a.x), mm(a.y), mm(b.x), mm(b.y)]
}
impl Obstacles {
    /// `below`: the slices of the layer below, which are taken for those of all objects. `walls`: outer walls in this layer, each with the
    /// number of its object
    pub fn new(objects: Vec<Object>, below: &Islands, walls: &[(i32, u64, &[Pt])]) -> Obstacles {
        let mut lines: [(Vec<Line>, Vec<Whose>); 2] = Default::default();
        for (i, o) in objects.iter().enumerate() {
            for (k, by) in o.copies.iter().enumerate() {
                let mut shape = below.shape.clone();
                shape.points.iter_mut().for_each(|p| *p = moved(*p, *by));
                let some = outlines(&shape);
                lines[0].1.resize(lines[0].1.len() + some.len(), (i as i32, k as i32, 0));
                lines[0].0.extend(some);
                for w in walls.iter().filter(|w| w.0 == i as i32) {
                    for l in w.2.windows(2) {
                        lines[1].0.push(fine(moved(l[0], *by), moved(l[1], *by)));
                        lines[1].1.push((i as i32, k as i32, w.1));
                    }
                }
            }
        }
        let [below, here] = lines.map(|(all, whose)| Lines { all: Fine::new(all), whose });
        Obstacles { objects, below, here, done: HashSet::new() }
    }
    /// `mark_extruded`
    pub fn mark(&mut self, whose: Whose) {
        self.done.insert(whose);
    }
    /// `get_first_crossed_line_distance`
    fn first(&self, way: &[Pt], lines: &Lines, only_done: bool) -> f64 {
        let mut far = 0.0;
        let mut skip = true;
        // The object where it begins, if it does within one
        let mut start: Option<(i32, i32, bool)> = None;
        for w in way.windows(2) {
            let l = fine(w[0], w[1]);
            let a = (l[0], l[1]);
            let hits = lines.all.crossings(l);
            let Some(first) = hits.first() else { continue };
            let start = *start.get_or_insert_with(|| {
                let (i, k, _) = lines.whose[first.1];
                let o = &self.objects[i as usize];
                let by = o.copies[k as usize];
                let p = Pt::new(way[0].x.wrapping_sub(by.x), way[0].y.wrapping_sub(by.y));
                (i, k, holds(&o.slices, p))
            });
            for (p, i) in hits {
                let d = far + len(less(a, p));
                if d <= EPSILON {
                    continue;
                }
                let whose = lines.whose[i];
                if skip && start == (whose.0, whose.1, true) {
                    skip = false;
                    continue;
                }
                if !only_done || self.done.contains(&whose) {
                    return d;
                }
            }
            far += len(less(a, (l[2], l[3])));
        }
        f64::MAX
    }
    /// `get_elevated_traval_params`
    pub fn rise(&self, way: &[Pt], s: &Settings) -> Rise {
        if s.ramps == 0 {
            return Rise { height: s.lift, end: 0.0, blend: 0.0, steps: 0 };
        }
        let mut out = Rise { height: s.most_lift, end: 0.0, blend: 0.0, steps: 1 };
        if s.slope > 0.0 && s.slope < 90.0 {
            out.end = out.height / tan(s.slope * (std::f64::consts::PI / 180.0));
        }
        let (a, b) = (self.first(way, &self.below, false), self.first(way, &self.here, true));
        let free = if b < a { b } else { a };
        if free < out.end {
            out.end = free;
        }
        (out.blend, out.steps) = blend(&out, length(way) * 0.000001, s);
        out
    }
    /// `generate_travel_to_extrusion`: the way with heights. `origin`: where its zero is
    pub fn go(&self, way: &[Pt], z: f64, origin: Pt, s: &Settings) -> Vec<[i32; 3]> {
        if s.above > 0.0 && z < s.above || s.below > 0.0 && z > s.below {
            // `generate_flat_travel`
            let z = whole32((z as f32 / 0.000001f32) as f64);
            return way.iter().map(|p| [p.x, p.y, z]).collect();
        }
        let global: Vec<Pt> = way.iter().map(|p| moved(*p, origin)).collect();
        lifted(way, z, &self.rise(&global, s))
    }
}
/// `generate_elevated_travel`
pub fn lifted(way: &[Pt], z: f64, rise: &Rise) -> Vec<[i32; 3]> {
    let all = sliced(way, &rise.places());
    all.into_iter().map(|(p, far)| [p.x, p.y, whole32((z + rise.at(far)) / 0.000001)]).collect()
}
/// `get_smoothing_params`
fn blend(r: &Rise, way: f64, s: &Settings) -> (f64, u32) {
    const NONE: (f64, u32) = (0.0, 1);
    if s.marlin == 0 {
        return NONE;
    }
    let slope = r.height / r.end;
    let speed = (s.speed[0] * s.speed[0] + s.speed[1] * s.speed[1]).sqrt();
    let time = speed / s.acceleration;
    if way < 0.5 * s.acceleration * (time * time) {
        return NONE;
    }
    let up = speed * slope;
    let up = if s.speed[2] < up { s.speed[2] } else { up };
    let slowing = up / s.acceleration_z * speed;
    let wide = if r.end > slowing / 2.0 { slowing } else { r.end * 2.0 };
    let steps = if wide > 0.0 { (up / s.jerk_z).ceil() as u32 } else { 1 };
    if wide <= 0.0 || steps > 6 || steps == 0 {
        return NONE;
    }
    (wide, steps)
}
