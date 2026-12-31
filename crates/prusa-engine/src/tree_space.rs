//! Where branches of supports can go, for each radius and layer: PrusaSlicer's `TreeModelVolumes.cpp` and `TreeSupportCommon.cpp`

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::clipper::{self, Fill, Op, Pt};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::math::tan;
use crate::offset::Corner;
use crate::ops::{area, douglas_peucker};
use crate::par;
use crate::rows::scale;
use crate::supports::{empty, join, EPSILON, NEAR};
use crate::surfaces::with;
use crate::walls::{Shape, Tools};

const PI: f64 = std::f64::consts::PI;
/// Areas smaller than this are none
pub const TINY: f64 = (0.001 / 0.000001) * (0.001 / 0.000001);

/// Settings of the object as they are, in mm and degrees where nothing else is said
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Settings {
    pub layer_height: f64,
    pub resolution: f64,
    pub min_feature: f64,
    /// How wide the outer walls are
    pub wall: f64,
    pub gap_xy: f64,
    pub gap_above: f64,
    pub gap_below: f64,
    pub dense_spacing: f64,
    pub distance: f64,
    pub angle: f64,
    pub angle_slow: f64,
    pub diameter: f64,
    pub diameter_angle: f64,
    pub tip: f64,
    /// In percent
    pub rate: f64,
    /// Of the print
    pub object_bottom: f64,
    pub first_layer: f64,
    pub print_layer: f64,
    pub most_height: f64,
    pub first_height: f64,
    pub raft_base_height: f64,
    pub raft_dense_height: f64,
    pub raft_contact_top: f64,
    pub raft_expansion: f64,
    /// In nm
    pub line: i32,
    pub dense_line: i32,
    pub threshold: i32,
    pub enforce_layers: i32,
    pub automatic: i32,
    pub skip_bridges: i32,
    pub tops: i32,
    pub bottoms: i32,
    pub plate_only: i32,
    /// Whether this or an object before it has no gap below overhangs
    pub touches: i32,
    pub soluble: i32,
    pub raft_base: i32,
    pub raft_dense: i32,
    pub dense_pattern: i32,
    pub organic: i32,
}

/// `TreeSupportSettings`, in nm, layers, and radians
pub struct Set {
    pub all: Settings,
    pub line: i32,
    pub layer: i32,
    pub resolution: i32,
    pub radius: i32,
    pub min_radius: i32,
    pub fast: i32,
    pub slow: i32,
    pub bottom_layers: usize,
    pub tip_layers: usize,
    /// How much wider a branch gets with each layer, and how much near the plate
    pub grows: f64,
    pub grows_low: f64,
    pub most_wider: i32,
    pub least_tall: usize,
    pub until_layer: usize,
    pub on_model: bool,
    pub xy: i32,
    pub least_xy: i32,
    pub low_from: i32,
    pub gap_above: usize,
    pub gap_below: usize,
    pub min_feature: i32,
    /// How far apart lines and tips are
    pub apart_dense: i32,
    pub apart: i32,
    /// Heights of layers below the object
    pub raft: Vec<f64>,
}
/// `scaled<coord_t>`
pub fn nm(v: f64) -> i32 {
    whole32(scale(v))
}
/// `round_up_divide`
pub fn over(a: i32, b: i32) -> i32 {
    (a + b - 1) / b.max(1)
}
impl Set {
    pub fn new(all: Settings) -> Set {
        let s = &all;
        let layer = nm(s.layer_height).max(1);
        let turn = |v: f64, most: f64| (v * PI / 180.0).clamp(0.0, most);
        let angle = turn(s.angle, 0.5 * PI - EPSILON);
        let angle_slow = turn(s.angle_slow, angle - EPSILON);
        let across = |a: f64| if a < PI / 2.0 { whole32(tan(a) * layer as f64) } else { i32::MAX };
        let diameter = nm(s.diameter);
        let (radius, min_radius) = (diameter / 2, nm(s.tip).clamp(0, diameter) / 2);
        let xy = nm(s.gap_xy);
        let mut least_xy = xy.min(nm(0.5 * s.wall));
        let mut full_xy = xy;
        if s.touches != 0 {
            least_xy = least_xy.max(nm(0.1));
            full_xy = full_xy.max(least_xy);
        }
        let line = s.line;
        let bottom = if s.tops > 0 && s.bottoms != 0 {
            let n = if s.bottoms > 0 { s.bottoms } else { s.tops };
            (n * layer + layer / 2) / layer
        } else {
            0
        };
        let tip_layers = ((radius - min_radius) / (line / 3).max(1)).max(radius / layer) as usize;
        let low = [tan(0.7) * layer as f64, 0.5 * line as f64];
        let grows_low = if low[1] < low[0] { low[1] } else { low[0] };
        let layers = |gap: f64| (nm(gap) as f64 / layer as f64).round() as usize;
        const LOW_RADIUS: i32 = 3_750_000;
        Set {
            line,
            layer,
            resolution: nm(s.resolution),
            radius,
            min_radius,
            fast: across(angle),
            slow: across(angle_slow),
            bottom_layers: bottom as usize,
            tip_layers,
            grows: tan(turn(s.diameter_angle, 0.5 * PI - EPSILON)) * layer as f64,
            grows_low,
            most_wider: 500_000,
            least_tall: over(1_000_000, layer) as usize,
            until_layer: tip_layers,
            on_model: s.plate_only == 0,
            xy: full_xy,
            least_xy,
            low_from: whole32((LOW_RADIUS - radius) as f64 / grows_low),
            gap_above: layers(s.gap_above),
            gap_below: layers(s.gap_below),
            min_feature: nm(s.min_feature),
            apart_dense: nm(s.dense_spacing) + s.dense_line,
            apart: nm(s.distance),
            raft: raft(s),
            all,
        }
    }
    /// `getRadius`
    pub fn radius_at(&self, down: usize, foot: f64) -> i32 {
        let v = if down <= self.tip_layers {
            (self.min_radius as usize + (self.radius - self.min_radius) as usize * down / self.tip_layers.max(1)) as f64
        } else {
            self.radius as f64 + (down - self.tip_layers) as f64 * self.grows
        };
        let more = self.grows_low - self.grows;
        whole32(v + foot * if more < 0.0 { 0.0 } else { more })
    }
    pub fn tip(&self) -> i32 {
        self.radius_at(0, 0.0)
    }
    /// `recommendedMinRadius`
    pub fn wanted(&self, layer: i32) -> i32 {
        let n = (self.low_from - layer) as f64;
        if n > 0.0 {
            whole32(self.radius as f64 + n * self.grows_low)
        } else {
            0
        }
    }
    /// Whether the distance next to overhangs is another one
    pub fn two_gaps(&self) -> bool {
        self.xy > self.least_xy
    }
    /// How far an area can grow in one step without getting past a wall
    pub fn safe(&self, least: bool) -> i32 {
        (if least { self.least_xy } else { self.xy })
            + if self.gap_above.min(self.gap_below) > 0 { self.min_feature } else { 0 }
    }
    pub fn z(&self, layer: usize) -> f64 {
        let s = &self.all;
        self.raft
            .get(layer)
            .copied()
            .unwrap_or_else(|| s.object_bottom + s.first_layer + (layer - self.raft.len()) as f64 * s.print_layer)
    }
    fn at(&self, z: f64) -> f64 {
        let s = &self.all;
        (z - s.object_bottom - s.first_layer) / s.print_layer
    }
    /// `layer_idx_ceil`, `layer_idx_floor`
    pub fn above(&self, z: f64) -> i32 {
        self.raft.len() as i32 + whole32(self.at(z).ceil()).max(0)
    }
    pub fn below(&self, z: f64) -> i32 {
        self.raft.len() as i32 + whole32(self.at(z).floor()).max(0)
    }
}
fn raft(s: &Settings) -> Vec<f64> {
    let mut out = vec![];
    if s.raft_base + s.raft_dense <= 0 {
        return out;
    }
    let mut z = s.first_height;
    out.push(z);
    for _ in 1..s.raft_base {
        z += s.raft_base_height;
        out.push(z);
    }
    for _ in 1..s.raft_dense {
        z += s.raft_dense_height;
        out.push(z);
    }
    if s.raft_base + s.raft_dense > 1 {
        z = s.raft_contact_top;
        out.push(z);
    }
    let left = s.object_bottom - z;
    if left > EPSILON {
        let n = whole32((left / s.most_height).ceil());
        let step = left / n as f64;
        for _ in 0..n {
            z += step;
            out.push(z);
        }
    }
    out
}

pub fn size(s: &Shape) -> f64 {
    s.iter().fold(0.0, |a, p| a + area(p))
}
/// `contains`
pub fn inside(s: &Shape, p: Pt) -> bool {
    let mut n = 0;
    for l in s.iter() {
        match clipper::point_in(p, l) {
            -1 => return true,
            k => n += k,
        }
    }
    n % 2 == 1
}
/// Outlines as lines that end where they begin
pub fn closed(s: &Shape) -> Shape {
    let mut out = Shape::default();
    for p in s.iter() {
        out.points.extend(p);
        out.push(&p[..1]);
    }
    out
}
impl Tools {
    /// With corners that do not reach out far
    pub fn blunt<T>(&mut self, f: impl FnOnce(&mut Tools) -> T) -> T {
        self.tight = true;
        let out = f(self);
        self.tight = false;
        out
    }
    pub fn round(&mut self, s: &Shape, by: f32, arc: f64) -> Shape {
        (self.corner, self.arc) = (Corner::Round, arc);
        let out = self.offset(s, by);
        (self.corner, self.arc) = (Corner::Miter, 0.0);
        out
    }
    /// `offset` of `union_ex`, with such corners
    pub fn wider(&mut self, s: &Shape, by: f32) -> Shape {
        let s = self.union_ex(s, Fill::NonZero);
        self.blunt(|t| t.offset_islands(&s, by))
    }
    /// `polygons_simplify`
    pub fn fewer(&mut self, s: &Shape, most: f64) -> Shape {
        let mut out = Shape::default();
        for p in s.iter() {
            let mut p = p.to_vec();
            p.push(p[0]);
            let mut p = douglas_peucker(&p, most);
            p.pop();
            let forward = clipper::area(&p) > 0.0;
            let mut one = Shape::default();
            one.push(&p);
            for l in self.fill(&one, Fill::NonZero).iter() {
                let at = out.points.len();
                out.push(l);
                if !forward {
                    out.points[at..].reverse();
                }
            }
        }
        out
    }
    /// `diff_clipped`, `intersection_clipped`
    pub fn less_near(&mut self, a: &Shape, b: &Shape) -> Shape {
        let b = near(a, b, 0);
        self.less(a, &b)
    }
    pub fn both_near(&mut self, a: &Shape, b: &Shape) -> Shape {
        let b = near(a, b, 0);
        self.cut(Op::Intersection, a, &b, Fill::NonZero)
    }
    /// Lines that are so wide: `offset` of polylines with miter joints
    pub fn wide_lines(&mut self, s: &Shape, by: f32) -> Shape {
        self.blunt(|t| t.thick_with(s, by, Corner::Miter))
    }
    /// `safe_union`: what has no area at least leaves its lines
    pub fn safe(&mut self, a: &Shape, b: &Shape) -> Shape {
        if empty(a) && empty(b) {
            return Shape::default();
        }
        let out = self.sum(a, b);
        if !empty(&out) {
            return out;
        }
        let [a, b] = [a, b].map(|s| self.wide_lines(&closed(s), 2000.0));
        self.sum(&a, &b)
    }
    /// `safe_offset_inc`: grows without getting past what is in the way, in steps. `free`: how much of it does not have to be
    /// looked at.
    pub fn creep(&mut self, s: &Shape, by: i32, wall: &Shape, step: i32, free: i32, least: i32) -> Shape {
        let mut check = free == 0;
        let mut out = self.safe(s, &Shape::default());
        let mut trimmed = Shape::default();
        // What is left of the wall depends on what the area was before it is first needed.
        let mut less = |t: &mut Tools, s: &Shape, before: &Shape| {
            if empty(&trimmed) {
                trimmed = near(before, wall, by.max(0));
            }
            t.less(s, &trimmed)
        };
        if by == 0 || step < 0 || free < 0 {
            return if check { less(self, &out, &out) } else { self.one(&out) };
        }
        let mut size = step.max(1);
        let mut steps = if by > free { (by - free) / size } else { 0 };
        if by - steps * size > free {
            if (steps + 1) * size <= by {
                steps += 1;
            } else {
                check = true;
            }
        }
        if steps + ((by < free || by % size != 0) as i32) < least && least > 1 {
            size = by / least;
            if size >= step {
                size = step;
                steps = least;
            } else {
                steps = by / size.max(1);
            }
        }
        const ARC: f64 = 0.01 / 0.000001;
        const FEW: f64 = 0.015 / 0.000001;
        for i in 0..steps {
            let wide = self.round(&out, size as f32, ARC);
            out = less(self, &wide, &out);
            if i % 10 == 7 {
                out = self.fewer(&out, FEW);
            }
        }
        let last = by - steps * size;
        if last as f32 as f64 > NEAR {
            out = self.round(&out, last as f32, ARC);
        }
        out = self.fewer(&out, FEW);
        if check {
            out = less(self, &out, &out);
        }
        self.one(&out)
    }
}
/// Without what is far from an area
fn near(a: &Shape, b: &Shape, more: i32) -> Shape {
    let mut out = Shape::default();
    if empty(a) {
        return out;
    }
    let around = Bounds::of(&a.points).wider(more as f64 + NEAR);
    for p in b.iter() {
        let p = around.near(p);
        if !p.is_empty() {
            out.push(&p);
        }
    }
    out
}

/// How branches may go around things: slowly, fast but not into holes that get narrow, or fast
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Way {
    Slow,
    Safe,
    Fast,
}
const WAYS: [Way; 3] = [Way::Slow, Way::Safe, Way::Fast];

/// `RadiusLayerPolygonCache`: areas for each radius and layer
#[derive(Default)]
struct Known(Mutex<HashMap<i32, Vec<Option<Arc<Shape>>>>>);
impl Known {
    fn get(&self, radius: i32, layer: i32) -> Option<Arc<Shape>> {
        self.0.lock().ok()?.get(&radius)?.get(layer as usize)?.clone()
    }
    /// What is there stays.
    fn put(&self, radius: i32, from: i32, areas: Vec<Shape>) {
        let Ok(mut all) = self.0.lock() else { return };
        let list = all.entry(radius).or_default();
        let end = from as usize + areas.len();
        if list.len() < end {
            list.resize(end, None);
        }
        for (to, s) in list[from as usize..].iter_mut().zip(areas) {
            to.get_or_insert_with(|| Arc::new(s));
        }
    }
    /// The highest layer there is, or -1
    fn top(&self, radius: i32) -> i32 {
        let all = self.0.lock();
        let list = all.as_ref().ok().and_then(|a| a.get(&radius));
        let top = list.and_then(|l| l.iter().rposition(Option::is_some)).unwrap_or(0);
        if top == 0 {
            -1
        } else {
            top as i32
        }
    }
}

/// `TreeModelVolumes`
pub struct Space {
    fast: i32,
    slow: i32,
    resolution: f64,
    on_model: bool,
    xy: i32,
    /// How much more distance there is where no overhang is
    more: i32,
    until: i32,
    first: i32,
    above: i32,
    below: i32,
    /// The object, with layers of the raft
    outlines: Vec<Shape>,
    blocked: Vec<Shape>,
    skipped: Vec<i32>,
    walls: Known,
    walls_full: Known,
    ways: [[Known; 3]; 2],
    places: Known,
    limits: Known,
    limits_least: Known,
}
type Area = Arc<Shape>;
impl Space {
    /// `slices`: layers of the object. `blocked`: where the user wants none
    pub fn new(s: &Set, slices: &[&Shape], blocked: Vec<Shape>) -> Space {
        let resolution = s.resolution as f64;
        let mut outlines = vec![Shape::default(); s.raft.len()];
        outlines.extend(par::map(slices.len(), |k| with(|t| t.fewer(slices[k], resolution))));
        Space {
            fast: (s.fast - 2).max(0),
            slow: (s.slow - 2).max(0),
            resolution,
            on_model: s.on_model,
            xy: s.least_xy,
            more: s.xy - s.least_xy,
            until: s.radius,
            first: s.tip(),
            above: s.gap_above as i32,
            below: s.gap_below as i32,
            outlines,
            blocked,
            skipped: vec![],
            walls: Known::default(),
            walls_full: Known::default(),
            ways: Default::default(),
            places: Known::default(),
            limits: Known::default(),
            limits_least: Known::default(),
        }
    }
    /// `precalculate`
    pub fn prepare(&mut self, s: &Set, top: i32) {
        let mut tips: Vec<i32> =
            (0..=s.tip_layers).flat_map(|d| [0, self.more].map(|m| self.step(s.radius_at(d, 0.0) + m))).collect();
        tips.sort_unstable();
        tips.dedup();
        let mut r = self.first;
        while r <= s.radius {
            if tips.binary_search(&r).is_err() {
                self.skipped.push(r);
            }
            r = self.step(r + 1);
        }
        let mut need: Vec<(i32, i32)> = vec![];
        let mut known = std::collections::HashSet::new();
        for down in 0..=top {
            let layer = top - down;
            let own = s.radius_at(down as usize, 0.0);
            for r in [own + self.more, own, s.wanted(layer) + self.more] {
                let r = self.step(r);
                if known.insert(r) {
                    need.push((r, layer));
                }
            }
        }
        let full = self.until + self.more;
        let mut all = need.clone();
        for r in [self.step(full), 0, self.more] {
            all.retain(|a| a.0 != r);
            all.push((r, top));
        }
        let me = &*self;
        par::each(all.len(), |i| me.find_walls(all[i].0, all[i].1));
        let holes: Vec<_> = need.iter().copied().filter(|n| n.0 < full).collect();
        me.find_full(&holes);
        if me.on_model {
            par::each(need.len(), |i| me.find_places(need[i].0, need[i].1));
        }
        me.find_ways(&need, true, me.on_model);
        par::each(need.len(), |i| me.find_limits(need[i].0, need[i].1));
    }

    /// `ceilRadius`: areas are only made for some radiuses.
    fn step(&self, r: i32) -> i32 {
        if r == 0 {
            return 0;
        }
        const FACTOR: f64 = 1.5;
        const FROM: i32 = 1_500_000;
        const STEP: i32 = 500_000;
        let skip = |r: i32| self.skipped.binary_search(&r).is_ok();
        let mut out = self.first;
        if r > self.first {
            let delta = FROM - self.first;
            if delta > STEP {
                let n = over(delta, FROM);
                let size = delta / n;
                out += size;
                for _ in 0..n {
                    if out >= r && !skip(out) {
                        return out;
                    }
                    out += size;
                }
            } else {
                out += STEP;
            }
            while out < r || skip(out) {
                out = whole32(out as f64 * FACTOR);
            }
        }
        out
    }
    pub fn step_with(&self, r: i32, least: bool) -> i32 {
        match (least, r > 0) {
            (true, _) => self.step(r),
            (_, true) => self.step(r + self.more),
            _ => self.more,
        }
    }
    /// `getRadiusNextCeil`
    pub fn next_step(&self, r: i32, least: bool) -> i32 {
        if least {
            self.step(r)
        } else {
            self.step(r + self.more) - self.more
        }
    }

    /// `getCollision`: where the middle of a branch would have it touch the object
    pub fn wall(&self, r: i32, layer: i32, least: bool) -> Area {
        let r = self.step_with(r, least);
        self.walls.get(r, layer).unwrap_or_else(|| {
            self.find_walls(r, layer);
            self.walls.get(r, layer).unwrap_or_default()
        })
    }
    fn find_walls(&self, r: i32, top: i32) {
        let from = self.walls.top(r) + 1;
        if from > top {
            return;
        }
        let count = self.outlines.len() as i32;
        let first = (from - self.below).max(0);
        let last = count.min(top + 1 + self.above);
        let by = r + self.xy;
        let wide = par::map((last - first).max(0) as usize, |i| {
            let s = &self.outlines[first as usize + i];
            with(|t| if by == 0 { t.one(s) } else { t.wider(s, by as f32) })
        });
        let at = |k: i32| (k >= first && k < last).then(|| &wide[(k - first) as usize]);
        let areas = par::map((top + 1 - from) as usize, |i| {
            let layer = from + i as i32;
            let mut all = Shape::default();
            (-self.below..=0).filter_map(|i| at(layer + i)).for_each(|s| join(&mut all, s));
            for i in 1..=self.above {
                if layer + i < count {
                    let less = if self.above == 1 { 0.5 } else { 0.0 };
                    let part = (i as f64 - less) * self.xy as f64 / self.above as f64;
                    let by = whole32(self.xy as f64 - part);
                    let s = with(|t| t.wider(&self.outlines[(layer + i) as usize], (r + by) as f32));
                    join(&mut all, &s);
                }
            }
            with(|t| t.one(&all))
        });
        if self.on_model && r == 0 {
            let places = par::map(areas.len(), |i| {
                let layer = from + i as i32;
                let under = layer - self.below - 1;
                let Some(own) = at(layer).filter(|_| under >= 0) else { return Shape::default() };
                with(|t| {
                    let wide = t.offset(&self.outlines[under as usize], self.xy as f32);
                    match self.blocked.get(under as usize) {
                        Some(b) => {
                            let all = t.sum(own, b);
                            t.less(&wide, &all)
                        }
                        None => t.less(&wide, own),
                    }
                })
            });
            self.places.put(0, from, places);
        }
        self.walls.put(r, from, areas);
    }
    /// `getCollisionHolefree`: the same without places that branches could only get into while they are thin
    fn wall_full(&self, r: i32, layer: i32) -> Area {
        self.walls_full.get(r, layer).unwrap_or_else(|| {
            self.find_full(&[(r, layer)]);
            self.walls_full.get(r, layer).unwrap_or_default()
        })
    }
    fn find_full(&self, need: &[(i32, i32)]) {
        let top = self.step_with(self.until, false);
        for &(r, last) in need {
            let by = 5 - (top - r);
            let areas = par::map(last as usize + 1, |k| {
                let wall = self.wall(self.until, k as i32, false);
                with(|t| {
                    let s = t.union_ex(&wall, Fill::NonZero);
                    (t.corner, t.arc) = (Corner::Round, self.resolution);
                    let s = t.offset_islands(&s, by as f32);
                    (t.corner, t.arc) = (Corner::Miter, 0.0);
                    t.fewer(&s, self.resolution)
                })
            });
            self.walls_full.put(r, 0, areas);
        }
    }

    /// `getAvoidance`: from where a branch cannot get to the plate, or if `model` to a place on the object either
    pub fn avoid(&self, r: i32, layer: i32, way: Way, model: bool, least: bool) -> Area {
        if layer == 0 {
            return self.wall(r, 0, least);
        }
        let r = self.step_with(r, least);
        let way = if way == Way::Safe && r >= self.until + self.more { Way::Fast } else { way };
        let known = &self.ways[model as usize][way as usize];
        known.get(r, layer).unwrap_or_else(|| {
            self.find_ways(&[(r, layer)], !model, model);
            known.get(r, layer).unwrap_or_default()
        })
    }
    fn find_ways(&self, need: &[(i32, i32)], plate: bool, model: bool) {
        let full = self.until + self.more;
        let mut tasks = vec![];
        for &(r, top) in need {
            for to_model in [false, true].into_iter().filter(|m| if *m { model } else { plate }) {
                for way in WAYS.into_iter().filter(|w| *w != Way::Safe || r < full) {
                    let from = (1 + self.ways[to_model as usize][way as usize].top(r)).max(1);
                    if from <= top {
                        tasks.push((r, top, to_model, way, from));
                    }
                }
            }
        }
        par::each(tasks.len(), |i| {
            let (r, top, model, way, from) = tasks[i];
            let without_holes = way != Way::Fast && r < full;
            let most = if way == Way::Slow { self.slow } else { self.fast } as f32;
            let mut step = (1.9 * r.max(self.xy) as f64) as f32;
            let mut steps = over(whole32(most as f64), whole32(step as f64));
            let mut last = most - (steps - 1) as f32 * step;
            if last < scale(0.05) as f32 && steps > 1 {
                steps -= 1;
                step = most / steps as f32;
                last = step;
            }
            let mut now = (*self.avoid(r, from - 1, way, model, true)).clone();
            let mut areas = vec![];
            for layer in from..=top {
                let wall = if without_holes { self.wall_full(r, layer) } else { self.wall(r, layer, true) };
                with(|t| {
                    for i in 0..steps {
                        let less = t.round(&now, if i + 1 == steps { -last } else { -step }, self.resolution);
                        now = t.sum(&wall, &less);
                    }
                });
                if model {
                    let place = self.place(r, layer);
                    now = with(|t| t.less(&now, &place));
                }
                now = with(|t| t.fewer(&now, self.resolution));
                areas.push(now.clone());
            }
            self.ways[model as usize][way as usize].put(r, from, areas);
        });
    }

    /// Leaves only what `wall` and `place` have for branches without a radius.
    pub fn forget(&mut self) {
        self.walls_full = Known::default();
        self.ways = Default::default();
        self.limits = Known::default();
        self.limits_least = Known::default();
        if let Ok(p) = self.places.0.get_mut() {
            p.retain(|r, _| *r == 0);
        }
    }

    /// `getPlaceableAreas`: where a branch can stand on the object
    pub fn place(&self, r: i32, layer: i32) -> Area {
        let step = self.step(r);
        if let Some(a) = self.places.get(step, layer) {
            return a;
        }
        if r == 0 {
            return self.wall(0, layer, true);
        }
        self.find_places(step, layer);
        self.places.get(step, layer).unwrap_or_default()
    }
    fn find_places(&self, r: i32, top: i32) {
        let from = 1 + self.places.top(r);
        if from > top {
            return;
        }
        let areas = par::map((top + 1 - from) as usize, |i| {
            let layer = from + i as i32;
            if layer == 0 {
                return Shape::default();
            }
            let all = self.place(0, layer);
            with(|t| t.wider(&all, -(r + self.xy + self.more) as f32))
        });
        self.places.put(r, from, areas);
    }

    /// `getWallRestriction`: what an area must not grow past on its way down
    pub fn limit(&self, r: i32, layer: i32, least: bool) -> Area {
        if layer == 0 {
            return self.wall(r, 0, least);
        }
        let known = if least && self.more > 0 { &self.limits_least } else { &self.limits };
        let r = self.step(r);
        known.get(r, layer).unwrap_or_else(|| {
            self.find_limits(r, layer);
            known.get(r, layer).unwrap_or_default()
        })
    }
    fn find_limits(&self, r: i32, top: i32) {
        let from = self.limits.top(r).max(1);
        if from > top {
            return;
        }
        let find = |least: bool| {
            par::map((top + 1 - from) as usize, |i| {
                let layer = from + i as i32;
                let (a, b) = (self.wall(0, layer, least), self.wall(r, layer - 1, true));
                with(|t| {
                    let s = t.both(&a, &b);
                    t.fewer(&s, self.resolution)
                })
            })
        };
        self.limits.put(r, from, find(false));
        if self.more > 0 {
            self.limits_least.put(r, from, find(true));
        }
    }
}
