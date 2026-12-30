//! `ElephantFootCompensation`: the first layer gets smaller, as it is pressed onto the bed, but not where it is thin.

use crate::clipper::{Fill, Kind, Op, Pt};
use crate::edges::Grid;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::math::{atan2, tan};
use crate::memo::{self, Maker};
use crate::ops::{area, Islands};
use crate::surfaces::{with, Surfaces};
use crate::walls::{Shape, Tools};
use std::f64::consts::PI;
use std::sync::Arc;

const NEAR: f64 = 0.0001 / 0.000001;

type V = (f64, f64);
fn at(p: Pt) -> V {
    (p.x as f64, p.y as f64)
}
fn sub(a: Pt, b: Pt) -> V {
    (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64)
}
fn cross(a: V, b: V) -> f64 {
    a.0 * b.1 - a.1 * b.0
}
fn dot(a: V, b: V) -> f64 {
    a.0 * b.0 + a.1 * b.1
}
fn unit(v: V) -> V {
    let z = dot(v, v);
    if z > 0.0 {
        (v.0 / z.sqrt(), v.1 / z.sqrt())
    } else {
        v
    }
}

/// `width`: how wide an outline is at least, `by`: how much of it to take off, both in millimetres. The result has no kinds.
pub fn compensate(s: &Islands, width: f64, by: f64) -> Arc<Surfaces> {
    let key = || {
        let mut k = Maker::new(6);
        k.islands(s);
        k.word(width.to_bits());
        k.word(by.to_bits());
        k.done()
    };
    memo::known(key, Surfaces::bytes, || {
        let mut out = Surfaces::default();
        for r in s.each() {
            let one = s.some(r);
            let less = with(|t| smaller(t, &one, width / 0.000001, by / 0.000001));
            out.islands.append(&less.unwrap_or(one));
        }
        out
    })
}
/// None: it stays as it is.
fn smaller(t: &mut Tools, s: &Islands, width: f64, by: f64) -> Option<Islands> {
    let wide = width + 2.0 * by;
    let radius = wide + width * 0.5;
    let b = Bounds::of(s.shape.get(0)).0;
    let small = |a: i32, b: i32| (b.wrapping_sub(a) as f64) < wide + NEAR;
    let size = s.shape.iter().enumerate().fold(0.0, |sum, (i, p)| if i == 0 { area(p) } else { sum - -area(p) });
    if small(b[0], b[2]) || small(b[1], b[3]) || size < wide * wide * 5.0 {
        return None;
    }
    let simple = t.simplify_ex(s, NEAR);
    let simple = simple.some(simple.each().next()?);
    let grid = Grid::new(&simple.shape, Bounds::of(simple.shape.get(0)).wider(NEAR), whole32(0.7 * radius));
    let step = 0.5 / 0.000001;
    let mut each = vec![];
    let mut moved = Islands::default();
    for k in 0..simple.hole.len() {
        let (points, places, along) = resample(simple.shape.get(k), step);
        let free = Free { s: &simple.shape, grid: &grid, own: k, places: &places, along: &along, by, radius };
        let mut d: Vec<f32> = (0..points.len()).map(|i| free.distance(&points, i)).collect();
        for d in &mut d {
            *d = if (*d as f64) < width {
                0.0
            } else if *d as f64 > wide {
                -(by as f32)
            } else {
                -(*d - width as f32) / 2.0
            };
        }
        smooth(&points, (0.8 * step) as f32, &mut d);
        moved.push(&points, simple.hole[k]);
        each.push(d);
    }
    let out = shrink(t, &moved, &each);
    (out.each().count() == 1 && out.hole.len() == simple.hole.len()).then_some(out)
}

/// `variable_offset_inner_ex`: takes off as much from an island as it says for each point
pub fn shrink(t: &mut Tools, s: &Islands, by: &[Vec<f32>]) -> Islands {
    let (mut outer, mut holes) = (Shape::default(), Shape::default());
    for (k, d) in by.iter().enumerate() {
        let moved = offset(s.shape.get(k), d, 2.0);
        if moved.is_empty() {
            continue;
        }
        let mut one = Shape::default();
        one.push(&moved);
        if k == 0 {
            // `fix_after_inner_offset`
            t.frame(&one);
            t.clipper.execute(Op::Union, Fill::Negative, Fill::Negative, &mut t.out);
            t.out.iter().skip(1).for_each(|(_, p)| outer.push(p));
        } else {
            t.fill(&one, Fill::Negative).iter().for_each(|p| holes.push(p));
        }
    }
    if holes.ends.is_empty() {
        let mut out = Islands::default();
        outer.iter().for_each(|p| out.push(p, 0));
        out
    } else {
        t.clipper.clear();
        for (s, kind) in [(&outer, Kind::Subject), (&holes, Kind::Clip)] {
            s.iter().for_each(|p| {
                t.clipper.add_path(p, kind, true);
            });
        }
        t.tree(Op::Difference, Fill::NonZero)
    }
}

/// `resample_polygon`: with points in between, so that none are farther apart than `step`. Also which of them were there
/// before, and how far along the outline each is
fn resample(p: &[Pt], step: f64) -> (Vec<Pt>, Vec<usize>, Vec<f64>) {
    let (mut out, mut places, mut along) = (vec![], vec![], vec![]);
    let Some(&last) = p.last().filter(|_| p.len() > 2) else { return (out, places, along) };
    let mut prev = at(last);
    let mut sum = 0.0;
    for &q in p {
        let v = (at(q).0 - prev.0, at(q).1 - prev.1);
        let l = dot(v, v).sqrt();
        let n = (l / step).ceil() as usize;
        for i in 1..=n.max(1) {
            sum = if out.is_empty() { l / n as f64 } else { sum + l / n as f64 };
            along.push(sum);
            if i < n {
                let k = i as f64 / n as f64;
                out.push(Pt::new(whole32(prev.0 + v.0 * k), whole32(prev.1 + v.1 * k)));
            }
        }
        places.push(out.len());
        out.push(q);
        prev = at(q);
    }
    (out, places, along)
}

/// `contour_distance2`: how much room there is inwards of a point
pub struct Free<'a> {
    pub s: &'a Shape,
    pub grid: &'a Grid,
    /// The outline that the points are from
    pub own: usize,
    pub places: &'a [usize],
    pub along: &'a [f64],
    pub by: f64,
    pub radius: f64,
}
impl Free<'_> {
    pub fn distance(&self, points: &[Pt], i: usize) -> f32 {
        let n = points.len();
        let p = points[i];
        let (v1, v2) = (sub(p, points[(i + n - 1) % n]), sub(points[(i + 1) % n], p));
        let inside = (-v1.1 - v2.1, v1.0 + v2.0);
        let mut found = f64::MAX;
        self.grid.within(p, whole32(self.radius.round()), |(outline, j)| {
            let o = self.s.get(outline as usize);
            let j = j as usize;
            let next = (j + 1) % o.len();
            let (a, b) = (o[j], o[next]);
            let (v, va) = (sub(b, a), sub(p, a));
            let l2 = dot(v, v);
            let t = if l2 == 0.0 { 0.0 } else { (dot(va, v) / l2).clamp(0.0, 1.0) };
            let foot = (at(a).0 + t * v.0, at(a).1 + t * v.1);
            let way = (foot.0 - at(p).0, foot.1 - at(p).1);
            let d = dot(way, way).sqrt();
            if d < found
                && dot(inside, way) > 0.0
                && (outline as usize != self.own || self.counts(p, i, o, (j, next), t, t * l2.sqrt(), d))
            {
                found = d;
            }
        });
        if found < self.radius {
            found as f32
        } else {
            self.radius as f32
        }
    }
    /// Whether an edge of the same outline is really across from the point
    #[allow(clippy::too_many_arguments)]
    fn counts(&self, p: Pt, i: usize, o: &[Pt], (j, next): (usize, usize), t: f64, part: f64, d: f64) -> bool {
        let all = self.along[self.along.len() - 1];
        let (a, mut b) = (self.along[i], part);
        if next != 0 {
            b += self.along[self.places[j]];
        }
        let (a, b) = if a > b { (b, a) } else { (a, b) };
        let between = b - a;
        let around = a + all - b;
        let way = if around < between { around } else { between };
        if way < 0.5 * self.by * PI {
            return false;
        }
        if d < self.radius + NEAR {
            let left = |a: Pt, b: Pt| cross(sub(b, a), (at(p).0 - at(a).0, at(p).1 - at(a).1)) > 0.0;
            let corner = |k: usize| {
                let (a, b, c) = (o[(k + o.len() - 1) % o.len()], o[k], o[(k + 1) % o.len()]);
                if cross(sub(b, a), sub(c, b)) > 0.0 {
                    left(a, b) && left(b, c)
                } else {
                    left(a, b) || left(b, c)
                }
            };
            let inside = if t == 0.0 {
                corner(j)
            } else if t == 1.0 {
                corner(next)
            } else {
                left(o[j], o[next])
            };
            return inside && way > 0.6 * PI * d;
        }
        true
    }
}

/// `smooth_compensation_banded`
fn smooth(points: &[Pt], band: f32, d: &mut Vec<f32>) {
    let n = points.len();
    let p: Vec<(f32, f32)> = points.iter().map(|p| (p.x as f32, p.y as f32)).collect();
    let len2 = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1);
    // What it is `band` away from a point, on one side of it
    let away = |d: &[f32], i: usize, step: usize| {
        let mut j = (i + step) % n;
        let mut v = d[j];
        let l2 = len2(p[i], p[j]);
        if l2 < band * band {
            let mut l = l2.sqrt();
            let mut last = j;
            j = (j + step) % n;
            while j != i {
                let this = len2(p[j], p[last]).sqrt();
                let next = l + this;
                if next > band {
                    let t = (band - l) / this;
                    return (1.0 - t) * d[last] + t * d[j];
                }
                v = d[j];
                l = next;
                last = j;
                j = (j + step) % n;
            }
        }
        v
    };
    for _ in 0..3 {
        *d = (0..n)
            .map(|i| {
                let (prev, next) = (away(d, i, n - 1), away(d, i, 1));
                let v = d[i] * (1.0 - 0.3) + 0.5 * 0.3 * (prev + next);
                if v < d[i] {
                    d[i]
                } else {
                    v
                }
            })
            .collect();
    }
}

/// `mittered_offset_path_scaled`: moves each point by as much as it says there.
fn offset(p: &[Pt], d: &[f32], miter: f64) -> Vec<Pt> {
    let mut out = vec![];
    if d.len() <= 2 {
        return out;
    }
    let limit = if miter > 2.0 { 2.0 / (miter * miter) } else { 0.5 };
    let mut add = |x: f64, y: f64| {
        let half = |v: f64| if v < 0.0 { -0.5 } else { 0.5 };
        out.push(Pt::new(whole32(x + half(x)), whole32(y + half(y))));
    };
    let least = d.iter().fold(f32::NEG_INFINITY, |a, b| if a < *b { *b } else { a }) as f64 * 0.005;
    let least = least * least;
    let to = |a: V, b: V| (b.0 - a.0, b.1 - a.1);
    let normal = |a: V, b: V| {
        let v = to(a, b);
        unit((v.1, -v.0))
    };
    let far = |a: V, b: V| dot(to(a, b), to(a, b)) > least;
    let mut this = at(p[0]);
    let Some(last) = (1..p.len()).rev().find(|&k| far(this, at(p[k]))) else { return out };
    let mut before = normal(at(p[last]), this);
    let mut i = 0;
    loop {
        let next = (i + 1..=last).find(|&j| far(this, at(p[j])));
        let to = at(p[next.unwrap_or(0)]);
        let after = normal(this, to);
        let by = d[if next.is_some() { i } else { last }] as f64;
        let sin = cross(before, after).clamp(-1.0, 1.0);
        let convex = sin * by;
        let cos = dot(before, after);
        if convex <= -1.0 {
            add(this.0 + before.0 * by, this.1 + before.1 * by);
            add(this.0, this.1);
            add(this.0 + after.0 * by, this.1 + after.1 * by);
        } else if convex < 1.0 && cos > 0.0 {
            add(this.0 + before.0 * by, this.1 + before.1 * by);
        } else {
            let r = 1.0 + cos;
            if r >= limit {
                let k = by / r;
                add(this.0 + (before.0 + after.0) * k, this.1 + (before.1 + after.1) * k);
            } else {
                let dx = tan(atan2(sin, cos) / 4.0);
                add(this.0 + (before.0 - before.1 * dx) * by, this.1 + (before.1 - -before.0 * dx) * by);
                add(this.0 + (after.0 + after.1 * dx) * by, this.1 + (after.1 + -after.0 * dx) * by);
            }
        }
        let Some(j) = next else { return out };
        (before, this, i) = (after, to, j);
    }
}
