//! Points and polygons in whole microns, after CuraEngine's `Shape`, `Simplify` and `LinearAlg2D`.
//!
//! Clipping is done by `i_overlay`; growing and shrinking builds the same corners as Clipper 6,
//! which CuraEngine uses, so that outlines come out alike.

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay::{Overlay, ShapeType};
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::i_float::int::point::IntPoint;
use i_overlay::string::clip::ClipRule;
use i_overlay::string::overlay::StringOverlay;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// A length, or a product of lengths, in microns.
pub type C = i64;
pub type Pt = IntPoint<i32>;
pub type Poly = Vec<Pt>;

#[inline(always)]
pub fn pt(x: C, y: C) -> Pt {
    Pt { x: x as i32, y: y as i32 }
}

/// A difference of two points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct V {
    pub x: C,
    pub y: C,
}

impl V {
    #[inline(always)]
    pub fn dot(self, o: V) -> C {
        self.x * o.x + self.y * o.y
    }
    #[inline(always)]
    pub fn cross(self, o: V) -> C {
        self.x * o.y - self.y * o.x
    }
    #[inline(always)]
    pub fn len2(self) -> C {
        self.dot(self)
    }
    #[inline(always)]
    pub fn len(self) -> C {
        (self.len2() as f64).sqrt() as C
    }
    #[inline(always)]
    pub fn mul(self, n: C, d: C) -> V {
        V { x: self.x * n / d, y: self.y * n / d }
    }
    /// The same direction with another length.
    #[inline(always)]
    pub fn normal(self, len: C) -> V {
        let l = self.len();
        if l < 1 {
            V { x: len, y: 0 }
        } else {
            self.mul(len, l)
        }
    }
    #[inline(always)]
    pub fn left(self) -> V {
        V { x: -self.y, y: self.x }
    }
}

#[inline(always)]
pub fn sub(a: Pt, b: Pt) -> V {
    V { x: a.x as C - b.x as C, y: a.y as C - b.y as C }
}
#[inline(always)]
pub fn add(a: Pt, v: V) -> Pt {
    pt(a.x as C + v.x, a.y as C + v.y)
}
#[inline(always)]
pub fn dist2(a: Pt, b: Pt) -> C {
    sub(a, b).len2()
}
#[inline(always)]
pub fn dist(a: Pt, b: Pt) -> C {
    sub(a, b).len()
}
#[inline(always)]
pub fn shorter(v: V, len: C) -> bool {
    v.len2() <= len * len
}

/// The closest point to `p` on the endless line through `a` and `b`.
#[inline]
pub fn closest_on_line(p: Pt, a: Pt, b: Pt) -> Pt {
    let (d, v) = (sub(b, a), sub(p, a));
    let l = d.len2();
    if l == 0 {
        return a;
    }
    // A product of three lengths does not fit 64 bits for long lines.
    let t = v.dot(d) as f64 / l as f64;
    pt(a.x as C + (d.x as f64 * t).round() as C, a.y as C + (d.y as f64 * t).round() as C)
}

#[inline]
pub fn closest_on_segment(p: Pt, a: Pt, b: Pt) -> Pt {
    let (d, v) = (sub(b, a), sub(p, a));
    let (l, t) = (d.len2(), v.dot(d));
    if t <= 0 || l == 0 {
        a
    } else if t >= l {
        b
    } else {
        closest_on_line(p, a, b)
    }
}

/// The square of the distance from `p` to the endless line through `a` and `b`.
#[inline]
pub fn dist2_line(p: Pt, a: Pt, b: Pt) -> C {
    let (ab, ap) = (sub(b, a), sub(p, a));
    let l = ab.len2();
    if l == 0 {
        return ap.len2();
    }
    let c = ab.cross(ap) as f64;
    (c * c / l as f64) as C
}

#[inline]
pub fn dist2_segment(p: Pt, a: Pt, b: Pt) -> C {
    dist2(p, closest_on_segment(p, a, b))
}

/// Where two endless lines meet.
pub fn line_line(a: Pt, b: Pt, c: Pt, d: Pt) -> Option<Pt> {
    let (ab, cd, ac) = (sub(b, a), sub(d, c), sub(c, a));
    let det = ab.cross(cd);
    if det == 0 {
        return None;
    }
    let t = ac.cross(cd) as f64 / det as f64;
    let (x, y) = (a.x as f64 + ab.x as f64 * t, a.y as f64 + ab.y as f64 * t);
    (x.abs() < 1e9 && y.abs() < 1e9).then(|| pt(x as C, y as C))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Box2 {
    pub min: Pt,
    pub max: Pt,
}

impl Default for Box2 {
    fn default() -> Self {
        Box2 { min: Pt { x: i32::MAX, y: i32::MAX }, max: Pt { x: i32::MIN, y: i32::MIN } }
    }
}

impl Box2 {
    pub fn of<'a>(points: impl IntoIterator<Item = &'a Pt>) -> Box2 {
        let mut b = Box2::default();
        points.into_iter().for_each(|p| b.add(*p));
        b
    }
    #[inline]
    pub fn add(&mut self, p: Pt) {
        self.min.x = self.min.x.min(p.x);
        self.min.y = self.min.y.min(p.y);
        self.max.x = self.max.x.max(p.x);
        self.max.y = self.max.y.max(p.y);
    }
    #[inline]
    pub fn hit(&self, o: &Box2) -> bool {
        self.min.x <= o.max.x && o.min.x <= self.max.x && self.min.y <= o.max.y && o.min.y <= self.max.y
    }
    pub fn empty(&self) -> bool {
        self.min.x > self.max.x
    }
    pub fn grow(mut self, d: C) -> Box2 {
        if !self.empty() {
            self.min = pt(self.min.x as C - d, self.min.y as C - d);
            self.max = pt(self.max.x as C + d, self.max.y as C + d);
        }
        self
    }
    pub fn middle(&self) -> Pt {
        pt((self.min.x as C + self.max.x as C) / 2, (self.min.y as C + self.max.y as C) / 2)
    }
    pub fn join(&mut self, o: &Box2) {
        if !o.empty() {
            self.add(o.min);
            self.add(o.max);
        }
    }
    pub fn poly(&self) -> Poly {
        vec![self.min, Pt { x: self.max.x, y: self.min.y }, self.max, Pt { x: self.min.x, y: self.max.y }]
    }
    pub fn area(&self) -> f64 {
        if self.empty() {
            0.0
        } else {
            (self.max.x as f64 - self.min.x as f64) * (self.max.y as f64 - self.min.y as f64)
        }
    }
}

/// Twice the area is exact; outlines are positive and holes negative.
pub fn area(p: &[Pt]) -> f64 {
    let Some(&o) = p.first() else { return 0.0 };
    let mut a = 0i64;
    for w in p.windows(2) {
        a += sub(w[0], o).cross(sub(w[1], o));
    }
    a as f64 / 2.0
}

pub fn length(p: &[Pt], closed: bool) -> C {
    let l: C = p.windows(2).map(|w| dist(w[0], w[1])).sum();
    if closed && p.len() > 1 {
        l + dist(p[0], p[p.len() - 1])
    } else {
        l
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Join {
    /// Pointed corners, cut off past this many times the distance.
    Miter(f64),
    Square,
    Round,
}

/// What CuraEngine passes when it says nothing.
pub const MITER: Join = Join::Miter(1.2);

/// Polygons with holes: outlines run counterclockwise, holes clockwise.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape(pub Vec<Poly>);

thread_local! {
    static OVERLAY: RefCell<Overlay<i32>> = RefCell::new(Overlay::new(256));
}

fn with_overlay<T>(f: impl FnOnce(&mut Overlay<i32>) -> T) -> T {
    OVERLAY.with(|o| {
        let mut o = o.borrow_mut();
        o.clear();
        // Sorting inside one clip is never worth a thread: the layers already use them all.
        o.solver.multithreading = None;
        f(&mut o)
    })
}

impl Shape {
    pub fn new() -> Shape {
        Shape(vec![])
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> std::slice::Iter<'_, Poly> {
        self.0.iter()
    }
    pub fn push_all(&mut self, o: &Shape) {
        self.0.extend(o.0.iter().cloned());
    }
    pub fn bounds(&self) -> Box2 {
        Box2::of(self.0.iter().flatten())
    }
    pub fn area(&self) -> f64 {
        self.0.iter().map(|p| area(p)).sum()
    }
    pub fn length(&self) -> C {
        self.0.iter().map(|p| length(p, true)).sum()
    }
    pub fn points(&self) -> usize {
        self.0.iter().map(Vec::len).sum()
    }

    fn run(&self, o: &Shape, rule: OverlayRule, fill: FillRule) -> Vec<Vec<Poly>> {
        with_overlay(|v| {
            v.add_source(&self.0, ShapeType::Subject);
            v.add_source(&o.0, ShapeType::Clip);
            v.overlay(rule, fill)
        })
    }
    fn op(&self, o: &Shape, rule: OverlayRule) -> Shape {
        Shape(self.run(o, rule, FillRule::NonZero).into_iter().flatten().collect())
    }

    pub fn union(&self, o: &Shape) -> Shape {
        if o.is_empty() && self.0.len() < 2 {
            return self.clone();
        }
        self.op(o, OverlayRule::Union)
    }
    /// Joins what overlaps among its own polygons.
    pub fn merged(&self) -> Shape {
        if self.0.len() < 2 {
            return self.clone();
        }
        self.op(&Shape::new(), OverlayRule::Subject)
    }
    pub fn difference(&self, o: &Shape) -> Shape {
        if self.is_empty() || o.is_empty() || !self.bounds().hit(&o.bounds()) {
            return self.clone();
        }
        self.op(o, OverlayRule::Difference)
    }
    pub fn intersection(&self, o: &Shape) -> Shape {
        if self.is_empty() || o.is_empty() || !self.bounds().hit(&o.bounds()) {
            return Shape::new();
        }
        self.op(o, OverlayRule::Intersect)
    }
    /// Outlines with their own holes. Every other nested outline is a hole unless `all` is set.
    pub fn parts(&self, all: bool) -> Vec<Shape> {
        if self.is_empty() {
            return vec![];
        }
        if self.0.len() == 1 && all {
            // One simple outline is by far the most common case.
            let fill = FillRule::NonZero;
            return self.run(&Shape::new(), OverlayRule::Subject, fill).into_iter().map(Shape).collect();
        }
        let fill = if all { FillRule::NonZero } else { FillRule::EvenOdd };
        self.run(&Shape::new(), OverlayRule::Subject, fill).into_iter().map(Shape).collect()
    }
    pub fn even_odd(&self) -> Shape {
        Shape(self.parts(false).into_iter().flat_map(|s| s.0).collect())
    }

    pub fn offset(&self, d: C) -> Shape {
        self.offset_with(d, MITER)
    }

    pub fn offset_with(&self, d: C, join: Join) -> Shape {
        if d == 0 {
            return self.merged();
        }
        if self.is_empty() {
            return Shape::new();
        }
        let mut raw = Vec::with_capacity(self.0.len());
        for p in &self.0 {
            // A hole or island that the offset closes up entirely leaves nothing to clip.
            let a = area(p);
            if (a > 0.0) == (d < 0) {
                let b = Box2::of(p);
                let w = (b.max.x as C - b.min.x as C).min(b.max.y as C - b.min.y as C);
                if w <= 2 * d.abs() {
                    continue;
                }
            }
            offset_contour(p, d as f64, join, &mut raw);
        }
        if raw.is_empty() {
            return Shape::new();
        }
        with_overlay(|v| {
            v.add_source(&raw, ShapeType::Subject);
            Shape(v.overlay(OverlayRule::Subject, FillRule::Positive).into_iter().flatten().collect())
        })
    }

    /// Shrinks and grows back, which drops everything narrower than `2 * d`.
    pub fn opened(&self, d: C) -> Shape {
        self.offset(-d).offset(d)
    }

    pub fn remove_small(&mut self, min_mm2: f64, remove_holes: bool) {
        let min = min_mm2 * 1e6;
        if remove_holes {
            self.0.retain(|p| area(p).abs() >= min);
            return;
        }
        // Holes go only along with the outline around them.
        let mut dropped = vec![];
        self.0.retain(|p| {
            let a = area(p);
            if a >= 0.0 && a < min {
                dropped.push(p.clone());
                return false;
            }
            true
        });
        if !dropped.is_empty() {
            self.0.retain(|p| area(p) >= 0.0 || !dropped.iter().any(|d| inside_poly(d, p[0]) > 0));
        }
    }

    pub fn inside(&self, p: Pt) -> bool {
        let mut n = 0;
        for poly in &self.0 {
            match inside_poly(poly, p) {
                0 => return true,
                1 => n += 1,
                _ => {}
            }
        }
        n % 2 == 1
    }

    /// The parts of open lines that lie inside.
    pub fn clip_lines(&self, lines: &[Poly]) -> Vec<Poly> {
        self.cut_lines(lines, false)
    }
    pub fn cut_lines(&self, lines: &[Poly], outside: bool) -> Vec<Poly> {
        if self.is_empty() || lines.is_empty() {
            return if outside { lines.to_vec() } else { vec![] };
        }
        let mut o = StringOverlay::<i32>::new(self.points() + lines.len() * 4);
        o.add_shape_source(&self.0);
        o.add_string_source(lines);
        o.clip_string_lines(FillRule::NonZero, ClipRule { invert: outside, boundary_included: false })
    }

    pub fn simplify(&self, s: &Simplify) -> Shape {
        Shape(self.0.iter().filter_map(|p| s.run(p, true)).collect())
    }

    pub fn translate(&mut self, v: V) {
        self.0.iter_mut().flatten().for_each(|p| *p = add(*p, v));
    }

    /// Drops points where the outline turns straight back.
    pub fn remove_degenerate(&mut self) {
        self.0.retain_mut(|p| {
            loop {
                let n = p.len();
                if n < 3 {
                    return false;
                }
                let mut keep = Vec::with_capacity(n);
                for i in 0..n {
                    let last = *keep.last().unwrap_or(&p[n - 1]);
                    let (a, b) = (sub(p[i], last), sub(p[(i + 1) % n], p[i]));
                    let back = a.len2() == 0
                        || (a.cross(b) == 0 && a.dot(b) < 0)
                        || (a.dot(b) < 0 && (a.dot(b) as f64).powi(2) >= a.len2() as f64 * b.len2() as f64 * 0.99999999);
                    if !back {
                        keep.push(p[i]);
                    }
                }
                let done = keep.len() == n;
                *p = keep;
                if done {
                    return true;
                }
            }
        });
    }

    /// Drops corners that turn by less than `angle` radians.
    pub fn remove_colinear(&mut self, angle: f64) {
        let max = angle.sin();
        self.0.retain_mut(|p| {
            loop {
                let n = p.len();
                if n < 3 {
                    return false;
                }
                let mut keep: Poly = Vec::with_capacity(n);
                let mut skipped = false;
                for i in 0..n {
                    let last = *keep.last().unwrap_or(&p[n - 1]);
                    let (a, b) = (sub(p[i], last), sub(p[(i + 1) % n], p[i]));
                    let l = (a.len2() as f64 * b.len2() as f64).sqrt();
                    // Never two in a row, or a gentle curve would vanish.
                    if !skipped && a.dot(b) > 0 && (a.cross(b) as f64).abs() < max * l {
                        skipped = true;
                    } else {
                        keep.push(p[i]);
                        skipped = false;
                    }
                }
                let done = keep.len() == n;
                *p = keep;
                if done {
                    return true;
                }
            }
        });
    }
}

/// 1 inside, 0 on the border, -1 outside.
pub fn inside_poly(poly: &[Pt], p: Pt) -> i32 {
    let mut odd = false;
    let Some(mut a) = poly.last().copied() else { return -1 };
    for &b in poly {
        if (a.y > p.y) != (b.y > p.y) {
            let c = sub(b, a).cross(sub(p, a));
            if c == 0 {
                return 0;
            }
            if (c > 0) == (b.y > a.y) {
                odd = !odd;
            }
        } else if a.y == p.y && b.y == p.y && a.x.min(b.x) <= p.x && p.x <= a.x.max(b.x) || p == b {
            return 0;
        }
        a = b;
    }
    if odd {
        1
    } else {
        -1
    }
}

/// `ClipperOffset::DoOffset` for a closed polygon.
fn offset_contour(src: &[Pt], d: f64, join: Join, out: &mut Vec<Poly>) {
    let n = src.len();
    if n < 3 {
        return;
    }
    let normal = |a: Pt, b: Pt| {
        let (x, y) = ((b.x as f64) - a.x as f64, b.y as f64 - a.y as f64);
        let l = (x * x + y * y).sqrt();
        if l == 0.0 {
            (0.0, 0.0)
        } else {
            (y / l, -x / l)
        }
    };
    let limit = match join {
        Join::Miter(l) if l > 2.0 => 2.0 / (l * l),
        _ => 0.5,
    };
    // Clipper's default: an arc may stray a quarter of a micron.
    let steps = std::f64::consts::PI / (1.0 - 0.25 / d.abs().max(0.25)).acos().max(1e-3);
    let steps = steps.min(d.abs() * std::f64::consts::PI) / std::f64::consts::TAU;
    let mut p = Vec::with_capacity(n * 2);
    let mut push = |x: f64, y: f64| p.push(Pt { x: x.round() as i32, y: y.round() as i32 });
    let mut nk = normal(src[n - 1], src[0]);
    for j in 0..n {
        let c = (src[j].x as f64, src[j].y as f64);
        let nj = normal(src[j], src[(j + 1) % n]);
        if nj == (0.0, 0.0) {
            continue;
        }
        let mut sin = nk.0 * nj.1 - nj.0 * nk.1;
        let cos = nk.0 * nj.0 + nk.1 * nj.1;
        if (sin * d).abs() < 1.0 && cos > 0.0 {
            push(c.0 + nk.0 * d, c.1 + nk.1 * d);
            nk = nj;
            continue;
        }
        sin = sin.clamp(-1.0, 1.0);
        if sin * d < 0.0 {
            push(c.0 + nk.0 * d, c.1 + nk.1 * d);
            push(c.0, c.1);
            push(c.0 + nj.0 * d, c.1 + nj.1 * d);
        } else {
            let r = 1.0 + cos;
            match join {
                Join::Miter(_) if r >= limit => {
                    let q = d / r;
                    push(c.0 + (nk.0 + nj.0) * q, c.1 + (nk.1 + nj.1) * q);
                }
                Join::Round => {
                    let a = sin.atan2(cos);
                    let count = ((steps * a.abs()).round() as i32).max(1);
                    let (s, co) = (a / count as f64).sin_cos();
                    let (mut x, mut y) = nk;
                    for _ in 0..count {
                        push(c.0 + x * d, c.1 + y * d);
                        (x, y) = (x * co - s * y, x * s + y * co);
                    }
                    push(c.0 + nj.0 * d, c.1 + nj.1 * d);
                }
                _ => {
                    let t = (sin.atan2(cos) / 4.0).tan();
                    push(c.0 + d * (nk.0 - nk.1 * t), c.1 + d * (nk.1 + nk.0 * t));
                    push(c.0 + d * (nj.0 + nj.1 * t), c.1 + d * (nj.1 - nj.0 * t));
                }
            }
        }
        nk = nj;
    }
    if p.len() > 2 {
        out.push(p);
    }
}

/// Something with a place that `Simplify` can thin out.
pub trait Vertex: Copy {
    fn at(&self) -> Pt;
    fn merged(a: &Self, p: Pt, b: &Self) -> Self;
    fn area_deviation(_: &Self, _: &Self, _: &Self) -> C {
        0
    }
}

impl Vertex for Pt {
    #[inline(always)]
    fn at(&self) -> Pt {
        *self
    }
    fn merged(_: &Pt, p: Pt, _: &Pt) -> Pt {
        p
    }
}

/// Drops points that hardly change a line, the least important first.
#[derive(Clone, Copy, Debug)]
pub struct Simplify {
    pub resolution: C,
    pub deviation: C,
    pub area_deviation: C,
}

const MIN_RESOLUTION: C = 5;

/// The points still there, linked to their neighbours.
struct Links {
    next: Vec<u32>,
    prev: Vec<u32>,
}

impl Links {
    fn drop(&mut self, i: usize) {
        let (n, p) = (self.next[i], self.prev[i]);
        self.next[p as usize] = n;
        self.prev[n as usize] = p;
        self.next[i] = u32::MAX;
    }
}

impl Simplify {
    pub fn run<T: Vertex>(&self, src: &[T], closed: bool) -> Option<Vec<T>> {
        let min = if closed { 3 } else { 2 };
        let small = |p: &[T]| {
            p.len() < min
                || p.len() == min && {
                    let (a, b, c) = (p[0].at(), p[1].at(), p[min - 1].at());
                    dist2(a, b).max(dist2(a, c)).max(dist2(b, c)) < MIN_RESOLUTION * MIN_RESOLUTION
                }
        };
        if small(src) {
            return None;
        }
        if src.len() == min {
            return Some(src.to_vec());
        }
        let n = src.len();
        let mut p = src.to_vec();
        let mut l = Links {
            next: (0..n as u32).map(|i| (i + 1) % n as u32).collect(),
            prev: (0..n as u32).map(|i| (i + n as u32 - 1) % n as u32).collect(),
        };
        let mut left = n;
        let max = self.deviation * self.deviation;
        let mut heap: BinaryHeap<Reverse<(C, u32)>> = BinaryHeap::with_capacity(n);
        loop {
            let before = left;
            for i in 0..n {
                if l.next[i] != u32::MAX {
                    let v = self.importance(&p, &l, i, closed);
                    // Points that must stay need not be looked at again until a neighbour goes.
                    if v <= max {
                        heap.push(Reverse((v, i as u32)));
                    }
                }
            }
            while left > min {
                let Some(Reverse((v, i))) = heap.pop() else { break };
                let now = self.importance(&p, &l, i as usize, closed);
                if now != v {
                    if now <= max {
                        heap.push(Reverse((now, i)));
                    }
                    continue;
                }
                if self.remove(&mut p, &mut l, i as usize, now, closed) {
                    left -= 1;
                }
            }
            heap.clear();
            if left == before || left <= min {
                break;
            }
        }
        if left < n {
            let mut i = 0;
            p.retain(|_| {
                i += 1;
                l.next[i - 1] != u32::MAX
            });
        }
        (!small(&p)).then_some(p)
    }

    #[inline]
    fn importance<T: Vertex>(&self, p: &[T], l: &Links, i: usize, closed: bool) -> C {
        if !closed && (i == 0 || i == p.len() - 1) {
            return C::MAX;
        }
        let (a, v, b) = (&p[l.prev[i] as usize], &p[i], &p[l.next[i] as usize]);
        if T::area_deviation(a, v, b) > self.area_deviation {
            return C::MAX;
        }
        let d = dist2_line(v.at(), a.at(), b.at());
        if d <= MIN_RESOLUTION * MIN_RESOLUTION {
            return d;
        }
        let r = self.resolution * self.resolution;
        if dist2(a.at(), v.at()) > r && dist2(b.at(), v.at()) > r {
            return C::MAX;
        }
        d
    }

    fn remove<T: Vertex>(&self, p: &mut [T], l: &mut Links, i: usize, d: C, closed: bool) -> bool {
        if d <= MIN_RESOLUTION * MIN_RESOLUTION {
            l.drop(i);
            return true;
        }
        let (a, b) = (l.prev[i] as usize, l.next[i] as usize);
        let (la, lb) = (dist2(p[i].at(), p[a].at()), dist2(p[i].at(), p[b].at()));
        let r = self.resolution * self.resolution;
        if la <= r && lb <= r {
            l.drop(i);
            return true;
        }
        // One long side: put the corner where the lines around the short side meet instead.
        let (f0, f1, g0, g1, corner) = if la <= lb {
            if !closed && a == 0 {
                return false;
            }
            (p[l.prev[a] as usize].at(), p[a].at(), p[i].at(), p[b].at(), a)
        } else {
            if !closed && b == p.len() - 1 {
                return false;
            }
            (p[a].at(), p[i].at(), p[b].at(), p[l.next[b] as usize].at(), b)
        };
        let Some(x) = line_line(f0, f1, g0, g1) else { return false };
        if dist2_segment(x, f1, g0) > self.deviation * self.deviation {
            return false;
        }
        p[corner] = T::merged(&p[a], x, &p[b]);
        l.drop(i);
        true
    }
}

/// A quick hash for small keys; the standard one guards against attacks that cannot happen here.
#[derive(Default, Clone, Copy)]
pub struct Fx(u64);

impl std::hash::Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        b.iter().for_each(|&b| self.write_u64(b as u64));
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(n as u64);
    }
    fn write_i32(&mut self, n: i32) {
        self.write_u64(n as u32 as u64);
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

pub type FxMap<K, T> = std::collections::HashMap<K, T, std::hash::BuildHasherDefault<Fx>>;

/// Items by place, to find those nearby.
pub struct Grid<T> {
    cell: C,
    map: FxMap<(i32, i32), smallvec::SmallVec<[(Pt, T); 4]>>,
}

impl<T: Copy> Grid<T> {
    pub fn new(cell: C) -> Grid<T> {
        Grid { cell: cell.max(1), map: FxMap::default() }
    }
    #[inline]
    fn key(&self, p: Pt) -> (i32, i32) {
        ((p.x as C).div_euclid(self.cell) as i32, (p.y as C).div_euclid(self.cell) as i32)
    }
    pub fn insert(&mut self, p: Pt, t: T) {
        let k = self.key(p);
        self.map.entry(k).or_default().push((p, t));
    }
    /// Calls `f` with everything in the cells within `r`, until it returns false.
    pub fn near(&self, p: Pt, r: C, mut f: impl FnMut(Pt, T) -> bool) {
        let (a, b) = (self.key(pt(p.x as C - r, p.y as C - r)), self.key(pt(p.x as C + r, p.y as C + r)));
        for x in a.0..=b.0 {
            for y in a.1..=b.1 {
                for &(q, t) in self.map.get(&(x, y)).into_iter().flatten() {
                    if !f(q, t) {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(a: i32, b: i32) -> Poly {
        vec![Pt { x: a, y: a }, Pt { x: b, y: a }, Pt { x: b, y: b }, Pt { x: a, y: b }]
    }

    #[test]
    fn clip_and_offset() {
        let a = Shape(vec![square(0, 10000)]);
        let b = Shape(vec![square(2000, 5000)]);
        let ring = a.difference(&b);
        assert_eq!(ring.0.len(), 2);
        assert_eq!(ring.area(), 100e6 - 9e6);
        assert!(area(&ring.0[0]) > 0.0 && area(&ring.0[1]) < 0.0);
        assert_eq!(ring.offset(100).area(), 10200f64.powi(2) - 2800f64.powi(2));
        assert_eq!(ring.offset(-100).area(), 9800f64.powi(2) - 3200f64.powi(2));
        assert!(ring.offset(-3000).is_empty() || ring.offset(-3000).area() < 10e6);
        assert_eq!(ring.offset(1500).0.len(), 1);
        assert!(ring.inside(pt(1000, 1000)) && !ring.inside(pt(3000, 3000)));
        let l = ring.clip_lines(&[vec![pt(-500, 3000), pt(20000, 3000)]]);
        assert_eq!(l.iter().map(|l| length(l, false)).sum::<C>(), 7000);
        assert_eq!(Shape(vec![square(0, 9), square(20, 30)]).parts(true).len(), 2);
        let round = a.offset_with(1000, Join::Round).area();
        assert!((round - (100e6 + 40e6 + std::f64::consts::PI * 1e6)).abs() < 1e4, "{round}");
    }

    #[test]
    fn thinning() {
        let s = Simplify { resolution: 500, deviation: 25, area_deviation: 0 };
        let circle: Poly = (0..1000)
            .map(|i| (i as f64 * std::f64::consts::TAU / 1000.0).sin_cos())
            .map(|(y, x)| pt((x * 10000.0) as C, (y * 10000.0) as C))
            .collect();
        let few = s.run(&circle, true).unwrap();
        assert!(few.len() < 100 && few.len() > 20, "{}", few.len());
        assert!((area(&few) / area(&circle) - 1.0).abs() < 0.01);
    }
}
