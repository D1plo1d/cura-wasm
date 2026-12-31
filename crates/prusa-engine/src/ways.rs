//! The way from one line to the next without crossing walls: PrusaSlicer's `AvoidCrossingPerimeters` and
//! `RetractWhenCrossingPerimeters`

use std::sync::Arc;

use boostvoronoi::utils::sort::sort;

use crate::brim::cross;
use crate::clipper::{Fill, Op, Pt};
use crate::edges::{Edge, Grid};
use crate::elephant::{shrink, Free};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::lines::{crossing, distance2, foot};
use crate::memo::{self, Maker};
use crate::ops::{area, Islands};
use crate::plastic::{gap2, length, sub};
use crate::supports::holds;
use crate::surfaces::with;
use crate::walls::{Shape, Tools};

const NEAR: f64 = 0.0001 / 0.000001;
const CELL: f64 = 1.0 / 0.000001;

type V = (f64, f64);
fn unit(v: V) -> V {
    let z = v.0 * v.0 + v.1 * v.1;
    if z > 0.0 {
        (v.0 / z.sqrt(), v.1 / z.sqrt())
    } else {
        v
    }
}
fn add(p: Pt, x: i32, y: i32) -> Pt {
    Pt::new(p.x.wrapping_add(x), p.y.wrapping_add(y))
}
/// `(a - b).cast<float>().norm()`, squared
fn far2(a: Pt, b: Pt) -> f32 {
    let (x, y) = (a.x.wrapping_sub(b.x) as f32, a.y.wrapping_sub(b.y) as f32);
    x * x + y * y
}
fn far(a: Pt, b: Pt) -> f32 {
    far2(a, b).sqrt()
}

/// `Boundary`: outlines not to be crossed, and how far along each of them its points are
struct Wall {
    outlines: Shape,
    along: Vec<Vec<f32>>,
    grid: Grid,
    reach: Bounds,
}
impl Wall {
    fn new(outlines: Shape) -> Wall {
        let reach = Bounds::of(&outlines.points).wider(NEAR);
        let grid = Grid::new(&outlines, reach, whole32(CELL));
        Wall { along: outlines.iter().map(along).collect(), grid, reach, outlines }
    }
    fn bytes(&self) -> usize {
        self.outlines.points.len() * 60 + 1000
    }
    fn at(&self, (i, k): Edge) -> Pt {
        self.outlines.get(i as usize)[k as usize]
    }
    fn line(&self, (i, k): Edge) -> (Pt, Pt) {
        line(&self.outlines, (i, k))
    }
    /// How far along its outline a point on an edge is
    fn place(&self, e: Edge, p: Pt) -> f32 {
        self.along[e.0 as usize][e.1 as usize] + far(p, self.at(e))
    }
}
fn line(s: &Shape, (i, k): Edge) -> (Pt, Pt) {
    let o = s.get(i as usize);
    (o[k as usize], o[(k as usize + 1) % o.len()])
}
/// `precompute_polygon_distances`
fn along(p: &[Pt]) -> Vec<f32> {
    let mut out = vec![0f32];
    for w in p.windows(2) {
        out.push(out[out.len() - 1] + gap2(w[1], w[0]).sqrt() as f32);
    }
    if let [first, .., last] = p {
        out.push(out[out.len() - 1] + gap2(*last, *first).sqrt() as f32);
    }
    out
}
/// `FirstIntersectionVisitor`: whether an edge crosses this line
fn crosses(s: &Shape, grid: &Grid, a: Pt, b: Pt) -> bool {
    grid.any(a, b, |k| {
        grid.cell_or_none(k).iter().any(|e| {
            let (c, d) = line(s, *e);
            cross([c, d], [a, b])
        })
    })
}

/// `Intersection`, `ClosestLine`: a point on an edge
#[derive(Clone, Copy)]
struct Hit {
    edge: Edge,
    at: Pt,
    along: f32,
    keep: bool,
}
/// `TravelPoint`
#[derive(Clone, Copy)]
struct Stop {
    at: Pt,
    keep: bool,
}
impl Wall {
    /// `get_closest_lines_in_radius`, the nearest one first
    fn close(&self, p: Pt, radius: f32) -> Vec<Hit> {
        let mut seen: Vec<Edge> = vec![];
        let mut out = vec![];
        self.grid.within(p, whole32((radius as f64).round()), |e| {
            let l = self.line(e);
            if !seen.contains(&e) && distance2(p, l) <= (radius * radius) as f64 {
                seen.push(e);
                let at = foot(p, l.0, l.1);
                out.push((gap2(p, at), Hit { edge: e, at, along: self.place(e, at), keep: true }));
            }
        });
        sort(&mut out, |a, b| a.0 < b.0);
        out.into_iter().map(|h| h.1).collect()
    }
    /// `extend_for_closest_lines`: also goes along edges that are near to the beginning and the end
    fn more(&self, mut hits: Vec<Hit>, from: Pt, to: Pt, radius: f32) -> Vec<Hit> {
        let (start, end) = (self.close(from, radius), self.close(to, radius));
        let of = |list: &[Hit], h: &Hit| list.iter().find(|s| s.edge.0 == h.edge.0).copied();
        if let Some((a, b)) = end.iter().find_map(|e| Some((of(&start, e)?, *e))) {
            return vec![a, b];
        }
        let closer = |list: &[Hit], h: &Hit, p: Pt| {
            let old = far2(p, h.at) as f64;
            let near = old <= (radius * radius) as f64;
            list.iter().find(|c| c.edge.0 == h.edge.0 && near && (far2(p, c.at) as f64) < old).copied()
        };
        if let (Some(first), Some(nearest)) = (hits.first().copied(), start.first()) {
            match closer(&start, &first, from) {
                Some(c) => hits[0] = c,
                None => hits.insert(0, hits.iter().rev().find_map(|h| of(&start, h)).unwrap_or(*nearest)),
            }
        }
        if let (Some(last), Some(nearest)) = (hits.last().copied(), end.first()) {
            let n = hits.len();
            match closer(&end, &last, to) {
                Some(c) => hits[n - 1] = c,
                None => hits.push(hits.iter().find_map(|h| of(&end, h)).unwrap_or(*nearest)),
            }
        }
        hits
    }
    /// `get_shortest_direction`: whether it is shorter with the outline than against it
    fn forward(&self, a: &Hit, b: &Hit) -> bool {
        let all = &self.along[a.edge.0 as usize];
        let all = all[all.len() - 1];
        let swap = a.along > b.along;
        let (low, high) = if swap { (b.along, a.along) } else { (a.along, b.along) };
        let (mut ahead, mut behind) = (high - low, low + all - high);
        if swap {
            (ahead, behind) = (behind, ahead);
        }
        let (la, lb) = (self.line(a.edge), self.line(b.edge));
        ahead -= far(a.at, la.0);
        behind -= far(la.1, a.at);
        ahead -= far(lb.1, b.at);
        behind -= far(b.at, lb.0);
        ahead < behind
    }
    /// `avoid_perimeters`: the way, and how many outlines it meets. `radius`: how near edges are followed anyway
    fn around(&self, from: Pt, to: Pt, radius: f32) -> (Vec<Pt>, usize) {
        let mut hits: Vec<Hit> = vec![];
        self.grid.along(from, to, |k| {
            for e in self.grid.cell_or_none(k) {
                if let Some(at) = crossing((from, to), self.line(*e)).filter(|_| hits.iter().all(|h| h.edge != *e)) {
                    hits.push(Hit { edge: *e, at, along: self.place(*e, at), keep: false });
                }
            }
        });
        let way = sub(to, from);
        sort(&mut hits, |l, r| {
            let d = sub(r.at, l.at);
            d.0 * way.0 + d.1 * way.1 > 0.0
        });
        let hits = self.more(hits, from, to, radius);
        let mut out = vec![Stop { at: from, keep: false }];
        let mut k = 0;
        while let Some(a) = hits.get(k) {
            let o = self.outlines.get(a.edge.0 as usize);
            let n = o.len();
            let on_edge = |h: &Hit| {
                let i = h.edge.1 as usize;
                Stop { at: inwards(o, i, (i + 1) % n, h.at), keep: h.keep }
            };
            let corner = |i: usize| Stop { at: inwards(o, (i + n - 1) % n, (i + 1) % n, o[i]), keep: false };
            out.push(on_edge(a));
            // The last one on the same outline
            if let Some(j) = (k + 1..hits.len()).rev().find(|j| hits[*j].edge.0 == a.edge.0) {
                let b = &hits[j];
                let (mut i, last) = (a.edge.1 as usize, b.edge.1 as usize);
                if self.forward(a, b) {
                    while i != last {
                        i = (i + 1) % n;
                        out.push(corner(i));
                    }
                } else {
                    while i != last {
                        out.push(corner(i));
                        i = (i + n - 1) % n;
                    }
                }
                out.push(on_edge(b));
                k = j;
            }
            k += 1;
        }
        out.push(Stop { at: to, keep: false });
        if !hits.is_empty() {
            out = self.simplify(&out);
        }
        (out.into_iter().map(|s| s.at).collect(), hits.len())
    }
    /// `simplify_travel`: leaves out stops where one can go on straight
    fn simplify(&self, all: &[Stop]) -> Vec<Stop> {
        let mut out = vec![all[0]];
        let mut i = 1;
        while i < all.len() {
            let here = all[i - 1].at;
            let mut next = all[i];
            if !next.keep {
                for (j, s) in all.iter().enumerate().skip(i + 1) {
                    if s.keep {
                        break;
                    }
                    if s.at == here || !crosses(&self.outlines, &self.grid, here, s.at) {
                        next = *s;
                        i = j;
                    }
                }
            }
            out.push(next);
            i += 1;
        }
        out
    }
}
/// `get_middle_point_offset`, `get_polygon_vertex_offset`: a little off a point on an outline to the inside
fn inwards(o: &[Pt], left: usize, right: usize, p: Pt) -> Pt {
    let n = o.len();
    // `find_first_different_vertex`, which goes on from the next one in both directions
    let other = |i: usize, step: usize| {
        if o[i] != p {
            return o[i];
        }
        let mut k = (i + 1) % n;
        while o[k] == p && k != i {
            k = (k + step) % n;
        }
        o[k]
    };
    let left_of = |a: Pt, b: Pt| unit((b.y.wrapping_sub(a.y).wrapping_neg() as f64, b.x.wrapping_sub(a.x) as f64));
    let (a, b) = (left_of(other(left, n - 1), p), left_of(p, other(right, 1)));
    let d = unit((a.0 + b.0, a.1 + b.1));
    let by = whole32(NEAR) as f64;
    add(p, whole32(d.0 * by), whole32(d.1 * by))
}

/// `resample_polygon`
fn resample(p: &[Pt], corner: f64, most: f64) -> Vec<Pt> {
    let mut out = vec![];
    for (i, &a) in p.iter().enumerate() {
        out.push(a);
        let b = p[(i + 1) % p.len()];
        let v = sub(b, a);
        let u = unit(v);
        let (x, y) = (whole32(u.0 * corner), whole32(u.1 * corner));
        if (v.0 * v.0 + v.1 * v.1).sqrt() > 2.0 * corner && (x, y) != (0, 0) {
            let from = add(a, x, y);
            out.push(from);
            let rest = |b: i32, a: i32, v: i32| b.wrapping_sub(a).wrapping_sub(v.wrapping_mul(2)) as f64;
            let w = (rest(b.x, a.x, x), rest(b.y, a.y, y));
            let l = (w.0 * w.0 + w.1 * w.1).sqrt();
            if l > most {
                let n = (l / most).ceil() as usize;
                for k in 1..n {
                    let t = k as f64 / n as f64;
                    out.push(Pt::new(whole32(from.x as f64 + w.0 * t), whole32(from.y as f64 + w.1 * t)));
                }
            }
            out.push(add(b, x.wrapping_neg(), y.wrapping_neg()));
        }
    }
    out
}
/// `inner_offset`: takes as much off islands as there is room for
fn inner(t: &mut Tools, s: &Islands, by: f64) -> Islands {
    let mut out = Islands::default();
    for r in s.each() {
        let mut one = Islands::default();
        for k in r {
            one.push(&resample(s.shape.get(k), by / 2.0, 0.5 / 0.000001), s.hole[k]);
        }
        let less = smaller(t, &one, by);
        out.append(&less.unwrap_or(one));
    }
    out
}
fn size(s: &Islands) -> f64 {
    s.shape.iter().enumerate().fold(0.0, |sum, (i, p)| if i == 0 { area(p) } else { sum - -area(p) })
}
/// None: it stays as it is.
fn smaller(t: &mut Tools, s: &Islands, by: f64) -> Option<Islands> {
    let reach = Bounds::of(s.shape.get(0)).wider(NEAR);
    let b = reach.0;
    let least = 0.1f32 as f64 / 0.000001;
    if (b[2].wrapping_sub(b[0]) as f64) * (b[3].wrapping_sub(b[1]) as f64) < least * least {
        return None;
    }
    let widths = [by / 2.0, by, 2.0 * by + NEAR];
    for (i, width) in widths.into_iter().enumerate() {
        let radius = 2.0 * (by + width);
        let grid = Grid::new(&s.shape, reach, whole32(0.7 * radius));
        let each = |k: usize| -> Vec<f32> {
            let p = s.shape.get(k);
            if p.len() < 3 {
                return vec![];
            }
            let places: Vec<usize> = (0..p.len()).collect();
            let along: Vec<f64> = along(p).into_iter().map(f64::from).collect();
            let free = Free { s: &s.shape, grid: &grid, own: k, places: &places, along: &along, by, radius };
            let of = |d: f32| {
                if (d as f64) < width {
                    0.0
                } else if d as f64 > width + 2.0 * by {
                    -(by as f32)
                } else {
                    -(d - width as f32) / 2.0
                }
            };
            (0..p.len()).map(|i| of(free.distance(p, i))).collect()
        };
        let by: Vec<Vec<f32>> = (0..s.hole.len()).map(each).collect();
        let less = shrink(t, s, &by);
        let parts: Vec<_> = less.each().collect();
        if parts.len() == 1 && (less.hole.len() == s.hole.len() || i == 2) {
            return Some(less);
        }
        if i == 2 && parts.len() > 1 {
            let mut best = less.some(parts[0].clone());
            for r in &parts[1..] {
                let one = less.some(r.clone());
                if size(&best) < size(&one) {
                    best = one;
                }
            }
            return Some(best);
        }
    }
    None
}

/// What is known of a layer
#[derive(Default)]
pub struct Ways {
    /// Its islands without the outer half of the outer wall
    islands: Option<Arc<(Islands, Vec<Bounds>, Grid)>>,
    inside: Option<Arc<Wall>>,
    outside: Option<Arc<Wall>>,
}
/// How to go
#[repr(C)]
pub struct Travel {
    pub from: Pt,
    pub to: Pt,
    /// How much longer it may get at most, in percent or in millimetres, or 0
    pub detour: f64,
    /// How far apart walls are
    pub spacing: f32,
    pub percent: i32,
    /// From one object to another
    pub outside: i32,
    pub support: i32,
    pub lifts: i32,
}
impl Ways {
    /// `init_layer`. `width`: of outer walls
    pub fn layer(&mut self, slices: &Islands, width: f32) {
        let key = || {
            let mut k = Maker::new(20);
            k.islands(slices);
            k.float(width);
            k.done()
        };
        let known = memo::known(
            key,
            |k: &(Islands, _, _)| k.0.shape.points.len() * 40,
            || {
                let less = with(|t| t.offset_ex(slices, -width / 2.0));
                let bounds = less.each().map(|r| Bounds::of(less.shape.get(r.start))).collect();
                let reach = if slices.is_empty() { Bounds([0; 4]) } else { Bounds::of(&slices.shape.points) };
                let grid = Grid::new(&less.shape, reach.wider(NEAR), whole32(CELL));
                (less, bounds, grid)
            },
        );
        *self = Ways { islands: Some(known), inside: None, outside: None };
    }
    /// `get_boundary`. `below`: what supports stand on, `tops`: what must stay smooth
    pub fn set_inside(&mut self, slices: &Islands, below: Option<&Islands>, tops: &Islands, spacing: f32) {
        let key = || {
            let mut k = Maker::new(21);
            k.islands(slices);
            k.word(below.is_some() as u64);
            below.iter().for_each(|b| k.islands(b));
            k.islands(tops);
            k.float(spacing);
            k.done()
        };
        self.inside = Some(memo::known(key, Wall::bytes, || {
            with(|t| {
                let by = 1.5 * spacing as f64;
                let mut all = inner(t, slices, by);
                all = t.union_ex(&all.shape, Fill::NonZero);
                if let Some(b) = below {
                    let more = inner(t, b, by);
                    all.append(&more);
                    all = t.union_ex(&all.shape, Fill::NonZero);
                }
                if !tops.is_empty() {
                    let tops = t.union_ex(&tops.shape, Fill::NonZero);
                    let less = t.offset_ex(&tops, -(spacing / 2.0));
                    all = t.cut_ex(Op::Difference, &all.shape, &less.shape, Fill::NonZero);
                }
                Wall::new(all.shape)
            })
        }));
    }
    /// `get_boundary_external`. `holes`: of all objects, turned round
    pub fn set_outside(&mut self, holes: &Shape, spacing: f32) {
        let key = || {
            let mut k = Maker::new(22);
            k.shape(holes);
            k.float(spacing);
            k.done()
        };
        self.outside = Some(memo::known(key, Wall::bytes, || {
            let wide = with(|t| t.offset(holes, spacing / 2.0));
            let mut turned = Shape::default();
            for p in wide.iter() {
                turned.push(&p.iter().rev().copied().collect::<Vec<Pt>>());
            }
            Wall::new(turned)
        }));
    }
    /// `any_expolygon_contains`: whether a way stays on one island
    fn on_island(&self, way: &[Pt]) -> bool {
        let Some((s, bounds, grid)) = self.islands.as_deref() else { return false };
        way.iter().all(|p| grid.bounds.contains(*p))
            && !way.windows(2).any(|w| crosses(&s.shape, grid, w[0], w[1]))
            && s.each().zip(bounds).any(|(r, b)| way.iter().all(|p| b.contains(*p)) && holds(&s.some(r), way[0]))
    }
    fn avoids(&self, t: &Travel) -> bool {
        let some = self.islands.as_ref().is_some_and(|i| !i.0.is_empty());
        t.support != 0 || some && !self.on_island(&[t.from, t.to])
    }
    /// `travel_to`: the way, and whether the nozzle need not be wiped on it. None: `set_inside` or `set_outside` has to come first. That is
    /// also so if there was nothing the last time, since the printer may be at another layer now. `set`: that has just been done.
    pub fn go(&self, t: &Travel, set: bool) -> Option<(Vec<Pt>, bool)> {
        let outside = t.outside != 0;
        let direct = [t.from, t.to];
        let some = |w: &Arc<Wall>| set || !w.outlines.ends.is_empty();
        let wall = if outside {
            Some(self.outside.as_ref().filter(|w| some(w))?)
        } else if self.avoids(t) {
            Some(self.inside.as_ref().filter(|w| some(w))?)
        } else {
            None
        };
        let found = wall.filter(|w| !w.outlines.ends.is_empty()).and_then(|w| {
            let (a, b) = clip(t.from, t.to, &w.reach)?;
            let (mut way, met) = w.around(a, b, 2.0 * t.spacing);
            let n = way.len();
            (way[0], way[n - 1]) = (t.from, t.to);
            Some((way, met))
        });
        let (mut way, met) = found.unwrap_or((direct.to_vec(), 0));
        let mut too_long = false;
        if t.detour > 0.0 {
            let straight = gap2(t.to, t.from).sqrt();
            let most = if t.percent != 0 { straight * 0.01 * t.detour } else { t.detour / 0.000001 };
            if length(&way) - straight > most {
                way = direct.to_vec();
                too_long = true;
            }
        }
        // `need_wipe`
        let wipe = || {
            if met == 0 {
                false
            } else if t.lifts == 0 {
                !self.on_island(&way)
            } else if self.on_island(&direct) {
                let ends = way.len() > 2 && way[0] == t.from && way[way.len() - 1] == t.to;
                !ends && !self.on_island(&way)
            } else {
                true
            }
        };
        let smooth = !outside && !too_long && !wipe();
        Some((way, smooth))
    }
}
/// `liang_barsky_line_clipping`
fn clip(a: Pt, b: Pt, reach: &Bounds) -> Option<(Pt, Pt)> {
    let (x, y) = (a.x as f64, a.y as f64);
    let v = (b.x as f64 - x, b.y as f64 - y);
    let r = reach.0.map(f64::from);
    let (mut from, mut to) = (0.0, 1.0);
    let mut side = |p: f64, q: f64| {
        if p == 0.0 {
            return q >= 0.0;
        }
        let r = q / p;
        if p < 0.0 {
            if r > to {
                return false;
            }
            from = if r > from { r } else { from };
        } else {
            if r < from {
                return false;
            }
            to = if r < to { r } else { to };
        }
        true
    };
    let some = side(-v.0, -r[0] + x) && side(v.0, r[2] - x) && side(-v.1, -r[1] + y) && side(v.1, r[3] - y);
    let at = |k: f64| Pt::new(whole32(x + k * v.0), whole32(y + k * v.1));
    some.then(|| (at(from), at(to)))
}

/// `RetractWhenCrossingPerimeters`: islands, to ask whether a way stays on one of them
pub struct Inner(Vec<(Shape, Bounds)>);
impl Inner {
    pub fn new(s: &Islands) -> Inner {
        Inner(
            s.each()
                .map(|r| (Bounds::of(s.shape.get(r.start)).wider(NEAR), s.some(r)))
                .map(|(b, s)| (s.shape, b))
                .collect(),
        )
    }
    pub fn holds(&self, way: &[Pt]) -> bool {
        let own = Bounds::of(way);
        let near = own.wider(NEAR);
        let mut one = Shape::default();
        one.push(way);
        self.0.iter().filter(|p| p.1.overlap(&own)).any(|(s, _)| {
            let mut area = Shape::default();
            s.iter().map(|p| near.near(p)).filter(|p| !p.is_empty()).for_each(|p| area.push(&p));
            with(|t| t.cut_open(Op::Difference, &one, &area)).ends.is_empty()
        })
    }
}
