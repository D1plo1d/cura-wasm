//! Lines over air: how far they hang over the layer below, which edges curl up, and walls in pieces that each hang over by as much.
//! PrusaSlicer's `ExtrusionProcessor`, and what of its `SupportSpotsGenerator` is needed

use crate::clipper::{Op, Pt};
use crate::fine::{outlines, Fine, Real, V2};
use crate::geo::whole32;
use crate::lines::{distance2, Lines};
use crate::math::atan2;
use crate::par;
use crate::plastic::How;
use crate::print::{Line, Part};
use crate::rows::scale;
use crate::stream::Stream;
use crate::surfaces::with;
use crate::walls::Shape;
use std::f64::consts::PI;

const EPSILON: f64 = 0.0001;
/// `PropertiesEstimationConfig`
struct Look {
    /// More points where a line goes over an edge
    corners: bool,
    /// The edge of the layer below reaches out by half of a line.
    edge: bool,
    width: f32,
    /// The longest way between two points, or below 0 for any
    most: f32,
}
/// `ExtendedPoint`: how far a point is from the lines below, and how much the line bends there
#[derive(Clone, Copy, Default)]
struct Spot {
    at: V2,
    far: f32,
    bend: f32,
}
fn minus(a: V2, b: V2) -> V2 {
    (a.0 - b.0, a.1 - b.1)
}
fn length(v: V2) -> f64 {
    (v.0 * v.0 + v.1 * v.1).sqrt()
}
fn unit(v: V2) -> V2 {
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 > 0.0 {
        (v.0 / l2.sqrt(), v.1 / l2.sqrt())
    } else {
        v
    }
}
fn single<T: Real>(p: V2) -> V2<T> {
    (T::of(p.0), T::of(p.1))
}
/// `distance_from_lines`, from edges below 0 within them
fn away<T: Real>(below: &Fine<T>, p: V2, signed: bool) -> T {
    if below.lines.is_empty() {
        return T::ENDLESS;
    }
    let d = below.near(single(p)).0;
    if signed {
        d * T::of(below.outside(single(p)) as f64)
    } else {
        d
    }
}
/// `estimate_points_properties`
fn spots<T: Real>(points: &[Pt], below: &Fine<T>, signed: bool, how: &Look) -> Vec<Spot> {
    if points.is_empty() {
        return vec![];
    }
    let closed = points[0] == points[points.len() - 1];
    let edge = if how.edge { (0.5 * how.width as f64) as f32 } else { 0.0 };
    // In numbers of the tree
    let far = |p: V2| (away(below, p, signed) + T::of(edge as f64)).into() as f32;
    let spot = |at: V2| Spot { at, far: far(at), bend: 0.0 };
    let place = |p: Pt| (p.x as f64 * 0.000001, p.y as f64 * 0.000001);
    let mut out = vec![spot(place(points[0]))];
    for p in &points[1..] {
        let next = spot(place(*p));
        let prev = out[out.len() - 1];
        let over = |s: &Spot| s.far as f64 > edge as f64 + EPSILON;
        if over(&prev) != over(&next) {
            let (a, b) = (single::<T>(prev.at), single::<T>(next.at));
            for (p, _) in below.crossings([a.0, a.1, b.0, b.1]) {
                out.push(Spot { at: (p.0.into(), p.1.into()), far: edge, bend: 0.0 });
            }
        }
        out.push(next);
    }
    if how.corners {
        let mut new = vec![out[0]];
        for w in out.windows(2) {
            let (a, b) = (w[0], w[1]);
            let near = |s: &Spot| s.far > -edge && s.far < edge + 2.0;
            if near(&a) || near(&b) {
                let v = minus(b.at, a.at);
                let l = length(v);
                if l > 4.0 {
                    let from = ((a.far + 3.0 * edge) as f64 / l).clamp(0.0, 1.0);
                    let to = (1.0 - (b.far + 3.0 * edge) as f64 / l).clamp(0.0, 1.0);
                    let (t, u) = if to < from { (to, from) } else { (from, to) };
                    let at = |t: f64| spot((a.at.0 + t * v.0, a.at.1 + t * v.1));
                    if t < 1.0 {
                        new.push(at(t));
                    }
                    if u > 0.0 {
                        new.push(at(u));
                    }
                }
            }
            new.push(b);
        }
        out = new;
    }
    if how.most > 0.0 {
        let mut new = vec![];
        for w in out.windows(2) {
            let (a, b) = (w[0].at, w[1].at);
            new.push(w[0]);
            let v = minus(b, a);
            let t = ((how.most * how.most) as f64 / (v.0 * v.0 + v.1 * v.1)).sqrt();
            for j in 1..(1.0 / t) as usize + 1 {
                let k = j as f64 * t;
                new.push(spot((a.0 * (1.0 - k) + b.0 * k, a.1 * (1.0 - k) + b.1 * k)));
            }
        }
        new.push(out[out.len() - 1]);
        out = new;
    }
    bend(&mut out, closed);
    out
}
/// How much the line bends around each point, within 3, 9 and 16 mm
fn bend(all: &mut [Spot], closed: bool) {
    let n = all.len();
    let before = |i: usize| {
        if i > 0 {
            i - 1
        } else if closed {
            n - 1
        } else {
            i
        }
    };
    let after = |i: usize| {
        if i + 1 < n {
            i + 1
        } else if closed {
            0
        } else {
            i
        }
    };
    let mut sum = 0.0f32;
    let ways: Vec<f32> = (0..n)
        .map(|i| {
            let d = length(minus(all[before(i)].at, all[i].at)) as f32;
            sum += d;
            d
        })
        .collect();
    if sum as f64 <= EPSILON {
        return;
    }
    // From a point so far along, or back
    let walk = |all: &[Spot], from: usize, half: f64, next: &dyn Fn(usize) -> usize, way: &dyn Fn(usize) -> f32| {
        let mut to = all[from].at;
        let (mut i, mut far) = (from, 0.0f32);
        while (far as f64) < half && i != next(i) {
            let d = way(i);
            if (far + d) as f64 > half {
                let v = unit(minus(all[next(i)].at, all[i].at));
                let rest = half - far as f64;
                to = (all[i].at.0 + rest * v.0, all[i].at.1 + rest * v.1);
                far = (far as f64 + (half - far as f64 + EPSILON)) as f32;
            } else {
                far += d;
                i = next(i);
            }
        }
        to
    };
    for window in [3.0f32, 9.0, 16.0] {
        let half = window as f64 * 0.5;
        for i in 0..n {
            let at = all[i].at;
            let back = walk(all, i, half, &before, &|i| ways[before(i)]);
            let front = walk(all, i, half, &after, &|i| ways[i]);
            let (v, w) = (minus(at, back), minus(front, at));
            let a = atan2(v.0 * w.1 - v.1 * w.0, v.0 * w.0 + v.1 * w.1);
            let new = (a / window as f64) as f32;
            if all[i].bend.abs() < new.abs() {
                all[i].bend = new;
            }
        }
    }
}

/// An edge that curls up, and how high
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curl {
    pub line: [Pt; 2],
    pub height: f32,
}
/// A layer: how high it is, its outlines, and its outer walls or supports with how wide they are
pub struct Layer {
    pub height: f32,
    pub shape: Shape,
    pub walls: Vec<(f32, Vec<Pt>)>,
}
impl Layer {
    pub fn read(s: &mut Stream) -> Layer {
        Layer { height: s.f32(), shape: s.shape(), walls: s.list(|s| (s.f32(), s.points())) }
    }
}
/// `estimate_curled_up_height`
fn curled(far: f32, bend: f32, height: f32, width: f32, below: f32) -> f32 {
    let mut out = 0.0f32;
    if (far.abs() as f64) < 3.0 * width as f64 {
        let v = below - height * 0.75;
        out = if v < 0.0 { 0.0 } else { v };
    }
    if far > 0.2 * width && far < 1.1 * width {
        let swell = (((height + far) / 2.0) - height) / 2.0;
        out += if 0.0 < swell { swell } else { 0.0 };
        if bend as f64 > 0.01 {
            let radius = (1.0 / bend as f64) as f32;
            let b = (radius / 100.0).sqrt() * width;
            let rest = far * far - b * b;
            out += if 0.0 < rest { rest } else { 0.0 }.sqrt();
        }
        let most = 10.0 * height;
        if most < out {
            out = most;
        }
    }
    out
}
/// `estimate_malformations`, and with `support` `estimate_supports_malformations`: what curls up in each layer
pub fn curls(layers: &[Layer], support: bool) -> Vec<Vec<Curl>> {
    let edges = par::map(layers.len(), |i| match i.checked_sub(1).filter(|_| !support) {
        Some(i) => Fine::new(outlines(&layers[i].shape)),
        None => Fine::default(),
    });
    let mut below: (Fine<f32>, Vec<f32>) = Default::default();
    let mut out = vec![];
    for (l, edge) in layers.iter().zip(&edges) {
        let here = par::map(l.walls.len(), |k| {
            let (width, points) = &l.walls[k];
            let how = Look { corners: !support, edge: false, width: *width, most: if support { -1.0 } else { 16.0 } };
            let mut points = std::borrow::Cow::Borrowed(points);
            // `make_counter_clockwise`
            if support && crate::clipper::area(&points) < 0.0 {
                points.to_mut().reverse();
            }
            let all = spots(&points, &below.0, false, &how);
            let line = |i: usize| {
                let (a, b) = (all[i.max(1) - 1], all[i]);
                let (p, q): (V2<f32>, V2<f32>) = (single(a.at), single(b.at));
                let mid = (0.5 * (p.0 + q.0), 0.5 * (p.1 + q.1));
                let (mut far, mut before, mut under) = (f32::INFINITY, 0.0, [0.0; 4]);
                if !below.0.lines.is_empty() {
                    let (d, _, i) = below.0.near(mid);
                    (far, before, under) = (d, below.1[i], below.0.lines[i]);
                }
                let inside = if support {
                    let (v, w) = ((under[2] - under[0], under[3] - under[1]), (p.0 - under[0], p.1 - under[1]));
                    v.0 * w.1 - v.1 * w.0 > 0.0
                } else {
                    away(edge, (mid.0 as f64, mid.1 as f64), true) + ((0.5 * width) as f64) < 0.0
                };
                let sign = if inside { -1.0 } else { 1.0 };
                let bend = (0.5 * (a.bend + b.bend) as f64) as f32;
                ([p.0, p.1, q.0, q.1], curled(far * sign, bend, l.height, *width, before))
            };
            (0..all.len()).map(line).collect::<Vec<_>>()
        });
        let (lines, heights): (Vec<_>, Vec<_>) = here.into_iter().flatten().unzip();
        let nm = |v: f32| whole32(scale(v as f64));
        let curl = |(l, h): (&[f32; 4], &f32)| Curl {
            line: [Pt::new(nm(l[0]), nm(l[1])), Pt::new(nm(l[2]), nm(l[3]))],
            height: *h,
        };
        out.push(lines.iter().zip(&heights).filter(|(_, h)| **h > 0.1).map(curl).collect());
        below = (Fine::new(lines), heights);
    }
    out
}

/// What walls are looked at with: the edges of the layer below, and what curls up in their own
pub struct Under {
    edge: Fine,
    curls: Lines,
    heights: Vec<f32>,
}
impl Under {
    pub fn read(s: &mut Stream) -> Under {
        let below = s.shape();
        Under::new(&below, &s.list(|s| Curl { line: [s.point(), s.point()], height: s.f32() }))
    }
    pub fn new(below: &Shape, curls: &[Curl]) -> Under {
        Under {
            edge: Fine::new(outlines(below)),
            curls: Lines::new(curls.iter().map(|c| (c.line[0], c.line[1])).collect()),
            heights: curls.iter().map(|c| c.height).collect(),
        }
    }
    /// How near a piece of a wall is to edges that curl up, from 0 to 1
    fn near_curls(&self, a: V2, b: V2, l: &Line) -> f32 {
        let reach = 10.0 * l.how.width as f64;
        let mid = (0.5 * (a.0 + b.0), 0.5 * (a.1 + b.1));
        let nm = |p: V2| Pt::new(whole32(scale(p.0)), whole32(scale(p.1)));
        let mid = nm(mid);
        let most = scale(reach);
        let mut some = self.curls.within(mid, most * most);
        let v = minus(b, a);
        let far = length(v);
        if !some.is_empty() && far > 8.0 {
            let dir = (v.0 / far, v.1 / far);
            let right = (-dir.1 * reach, dir.0 * reach);
            let plus = |p: V2, by: V2| (p.0 + by.0, p.1 + by.1);
            let mut area = Shape::default();
            area.push(&[nm(plus(a, right)), nm(plus(b, right)), nm(minus(b, right)), nm(minus(a, right))]);
            let mut sum = 0.0;
            for i in &some {
                let (p, q) = self.curls.all[*i];
                let mut one = Shape::default();
                one.push(&[p, q]);
                let inside = with(|t| t.cut_open(Op::Intersection, &one, &area));
                if let Some(l) = inside.iter().filter(|l| l.len() >= 2).last() {
                    let d = |a: i32, b: i32| a.wrapping_sub(b) as f64 * 0.000001;
                    let (first, last) = (l[0], l[l.len() - 1]);
                    sum += (dir.0 * d(last.x, first.x) + dir.1 * d(last.y, first.y)).abs();
                }
            }
            if sum < 0.4 * far {
                some.clear();
            }
        }
        let mut out = 0.0f32;
        for i in some {
            let d = (distance2(mid, self.curls.all[i]).sqrt() * 0.000001) as f32;
            let k = 1.0 - d as f64 / reach;
            let v = (k * k * (self.heights[i] / (l.how.height * 10.0)) as f64) as f32;
            if out < v {
                out = v;
            }
        }
        out
    }
    /// `calculate_and_split_overhanging_extrusions`, for one line
    pub fn split(&self, l: &Line) -> Vec<Line> {
        let how = Look { corners: true, edge: true, width: l.how.width, most: -1.0 };
        let all = spots(&l.points, &self.edge, true, &how);
        let far: Vec<(f32, f32)> = (0..all.len())
            .map(|i| {
                let (a, b) = (all[i], all[(i + 1).min(all.len() - 1)]);
                (if a.far < b.far { b.far } else { a.far }, self.near_curls(a.at, b.at, l))
            })
            .collect();
        let nm = |s: &Spot| Pt::new(whole32(scale(s.at.0)), whole32(scale(s.at.1)));
        let begin = |i: usize| Line { points: vec![nm(&all[i])], over: Some([far[i].0, far[i].0, far[i].1]), ..*l };
        let mut out = vec![begin(0)];
        let mut from = 0;
        for i in 1..all.len() {
            let last = out.len() - 1;
            out[last].points.push(nm(&all[i]));
            if let Some(o) = &mut out[last].over {
                o[1] = all[i].far;
            }
            let same = ((far[from].0 - far[i].0).abs() as f64) < 0.001 * l.how.width as f64
                && ((far[from].1 - far[i].1).abs() as f64) < 0.001;
            if !same && i + 1 < all.len() {
                from = i;
                out.push(begin(i));
            }
        }
        out
    }
    /// For each line of a list what becomes of it
    pub fn pieces(&self, all: &[Part]) -> Vec<Vec<Line>> {
        let mut out = vec![];
        for p in all {
            match p {
                Part::Loop(l) => {
                    let mut l = l.clone();
                    join_ends(&mut l);
                    out.extend(l.iter().map(|l| self.split(l)));
                }
                Part::All(all, ..) => out.extend(self.pieces(all)),
                p => out.extend(p.all().into_iter().map(|l| self.split(l))),
            }
        }
        out
    }
    /// The same for a list. What was one line may be several, each on its own.
    pub fn split_all(&self, all: Vec<Part>) -> Vec<Part> {
        let row = |l: &[Line]| l.iter().flat_map(|l| self.split(l)).collect();
        let mut out = vec![];
        for p in all {
            match p {
                Part::One(l, turns) => out.extend(self.split(&l).into_iter().map(|l| Part::One(l, turns))),
                Part::Row(l) => out.push(Part::Row(row(&l))),
                Part::Loop(mut l) => {
                    join_ends(&mut l);
                    out.push(Part::Loop(row(&l)));
                }
                Part::All(all, turns, over) => out.push(Part::All(self.split_all(all), turns, over)),
            }
        }
        out
    }
}
/// Takes away the point where a loop ends if it goes straight on there.
fn join_ends(l: &mut [Line]) {
    let Some(n) = l.len().checked_sub(1) else { return };
    let (a, b) = (&l[0], &l[n]);
    let m = b.points.len();
    let like =
        |a: &How, b: &How| a.volume == b.volume && a.width == b.width && a.height == b.height && a.role == b.role;
    if !(like(&a.how, &b.how) && a.points.len() > 1 && m > 2) {
        return;
    }
    // `Line::direction`
    let dir = |p: Pt, q: Pt| {
        let a = atan2(q.y.wrapping_sub(p.y) as f64, q.x.wrapping_sub(p.x) as f64);
        if (a - PI).abs() < EPSILON {
            0.0
        } else if a < 0.0 {
            a + PI
        } else {
            a
        }
    };
    let before = b.points[m - 2];
    if (dir(a.points[0], a.points[1]) - dir(b.points[m - 1], before)).abs() < 1e-5 {
        l[0].points[0] = before;
        l[n].points.pop();
    }
}
