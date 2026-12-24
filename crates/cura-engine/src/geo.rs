//! Points and polygons in whole microns: CuraEngine's `Point2LL`, `LinearAlg2D`, `Shape`,
//! `Simplify` and its grids.
//!
//! Where the original divides whole numbers, rounds to even or drops to single precision, so
//! does this: those last microns end up in the G-code.

use crate::clipper::{self, Corner, End, Fill, Kind, Offset, Op, Tree};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// A length, or a product of lengths, in microns.
pub type C = i64;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, PartialOrd, Ord)]
pub struct Pt {
    pub x: i32,
    pub y: i32,
}
pub type Poly = Vec<Pt>;

#[inline(always)]
pub fn pt(x: C, y: C) -> Pt {
    Pt { x: x as i32, y: y as i32 }
}

/// `llrint`: to the nearest whole number, halves to the even one.
#[inline(always)]
pub fn near(v: f64) -> C {
    #[cfg(target_arch = "x86_64")]
    {
        // Older processors have nothing for this, but at this size there is no room for fractions, and sums get rounded.
        const FULL: f64 = (1u64 << 52) as f64;
        if v.abs() < FULL {
            let up = FULL.copysign(v);
            return ((v + up) - up) as C;
        }
    }
    v.round_ties_even() as C
}

/// A difference of two points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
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
    /// `vSize`
    #[inline(always)]
    pub fn len(self) -> C {
        near((self.len2() as f64).sqrt())
    }
    #[inline(always)]
    pub fn mul(self, n: C, d: C) -> V {
        V { x: self.x * n / d, y: self.y * n / d }
    }
    /// Times a fraction, as `Point2LL` does it with a `double`.
    #[inline(always)]
    pub fn times(self, t: f64) -> V {
        V { x: near(self.x as f64 * t), y: near(self.y as f64 * t) }
    }
    /// The same with a `float`
    #[inline(always)]
    pub fn times_f32(self, t: f32) -> V {
        V { x: (self.x as f32 * t).round_ties_even() as C, y: (self.y as f32 * t).round_ties_even() as C }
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

impl std::ops::Neg for V {
    type Output = V;
    #[inline(always)]
    fn neg(self) -> V {
        V { x: -self.x, y: -self.y }
    }
}
impl std::ops::Add for V {
    type Output = V;
    #[inline(always)]
    fn add(self, o: V) -> V {
        V { x: self.x + o.x, y: self.y + o.y }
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
/// `shorterThen`: no longer than `len`
#[inline(always)]
pub fn shorter(v: V, len: C) -> bool {
    v.len2() <= len * len
}

/// `getClosestOnLine`: the closest point to `p` on the endless line through `a` and `b`.
#[inline]
pub fn closest_on_line(p: Pt, a: Pt, b: Pt) -> Pt {
    let (d, v) = (sub(b, a), sub(p, a));
    let l = d.len();
    if l == 0 {
        return a;
    }
    add(a, d.mul(v.dot(d) / l, l))
}

/// `getClosestOnLineSegment`
#[inline]
pub fn closest_on_segment(p: Pt, a: Pt, b: Pt) -> Pt {
    let (d, v) = (sub(b, a), sub(p, a));
    let (l, t) = (d.len2(), v.dot(d));
    if t <= 0 || l == 0 {
        a
    } else if t >= l {
        b
    } else {
        add(a, d.mul(t, l))
    }
}

/// `getDistFromLine`: from `p` to the endless line through `a` and `b`.
#[inline]
pub fn dist_line(p: Pt, a: Pt, b: Pt) -> C {
    let ab = sub(b, a);
    let l = ab.len();
    if l == 0 {
        return sub(p, a).len();
    }
    ab.cross(sub(p, a)).abs() / l
}
#[inline]
pub fn dist2_line(p: Pt, a: Pt, b: Pt) -> C {
    let d = dist_line(p, a, b);
    d * d
}

/// `getDist2FromLineSegment`, and whether `p` lies past `a` (-1) or `b` (1).
#[inline]
pub fn dist2_segment_side(p: Pt, a: Pt, b: Pt) -> (C, i32) {
    let (ac, ab) = (sub(b, a), sub(p, a));
    let l = ac.len();
    if l == 0 {
        return (ab.len2(), 0);
    }
    let x = ab.dot(ac) / l;
    if x < 0 {
        return (ab.len2(), -1);
    }
    if x > l {
        return (dist2(p, b), 1);
    }
    let ax = ac.mul(x, l);
    (V { x: ab.x - ax.x, y: ab.y - ax.y }.len2(), 0)
}
#[inline]
pub fn dist2_segment(p: Pt, a: Pt, b: Pt) -> C {
    dist2_segment_side(p, a, b).0
}

/// How far along each of two endless lines they meet, in single precision like the original.
#[inline]
pub fn line_line_at(a: Pt, b: Pt, c: Pt, d: Pt) -> Option<(f32, f32)> {
    let f = |p: i32, q: i32| (p as C - q as C) as f32;
    let (x12, x13, x34) = (f(a.x, b.x), f(a.x, c.x), f(c.x, d.x));
    let (y12, y13, y34) = (f(a.y, b.y), f(a.y, c.y), f(c.y, d.y));
    let (t, u) = (x13 * y34 - y13 * x34, x13 * y12 - y13 * x12);
    let div = x12 * y34 - y12 * x34;
    (div != 0.0).then(|| (t / div, u / div))
}

/// `line_line` for places that may be far away
pub fn line_line_v(a: V, b: V, c: V, d: V) -> Option<Pt> {
    let f = |p: C, q: C| (p - q) as f32;
    let (x12, x13, x34) = (f(a.x, b.x), f(a.x, c.x), f(c.x, d.x));
    let (y12, y13, y34) = (f(a.y, b.y), f(a.y, c.y), f(c.y, d.y));
    let div = x12 * y34 - y12 * x34;
    if div == 0.0 {
        return None;
    }
    let t = (x13 * y34 - y13 * x34) / div;
    let near = |x: C| (x as f32 * t).round_ties_even() as C;
    let (x, y) = (a.x + near(b.x - a.x), a.y + near(b.y - a.y));
    (x.abs() <= i32::MAX as C && y.abs() <= i32::MAX as C).then(|| pt(x, y))
}

/// `lineLineIntersection`: where two endless lines meet.
pub fn line_line(a: Pt, b: Pt, c: Pt, d: Pt) -> Option<Pt> {
    let (t, _) = line_line_at(a, b, c, d)?;
    let v = sub(b, a);
    let near = |x: C| (x as f32 * t).round_ties_even() as C;
    let (x, y) = (a.x as C + near(v.x), a.y as C + near(v.y));
    (x.abs() <= i32::MAX as C && y.abs() <= i32::MAX as C).then(|| pt(x, y))
}

/// Whether two pieces of line cross, and how far along each.
pub fn segments_cross(a: Pt, b: Pt, c: Pt, d: Pt) -> Option<(f32, f32)> {
    line_line_at(a, b, c, d).filter(|&(t, u)| t >= 0.0 && u >= 0.0 && t <= 1.0 && u <= 1.0)
}

/// `pointIsLeftOfLine`: above zero if so.
#[inline(always)]
pub fn left_of(p: Pt, a: Pt, b: Pt) -> C {
    sub(b, a).cross(sub(p, a))
}

/// `getAngleLeft`: the angle from `a` over `b` to `c` on the left side, 0 to 2 pi.
pub fn angle_left(a: Pt, b: Pt, c: Pt) -> f64 {
    let (ba, bc) = (sub(a, b), sub(c, b));
    let (dot, det) = (ba.dot(bc), ba.cross(bc));
    if det == 0 {
        return if (ba.x != 0 && (ba.x > 0) == (bc.x > 0)) || (ba.x == 0 && (ba.y > 0) == (bc.y > 0)) {
            0.0
        } else {
            std::f64::consts::PI
        };
    }
    let angle = -(det as f64).atan2(dot as f64);
    if angle >= 0.0 {
        angle
    } else {
        std::f64::consts::PI * 2.0 + angle
    }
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

/// Outlines are positive and holes negative.
#[inline]
pub fn area(p: &[Pt]) -> f64 {
    clipper::area(p)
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
/// How far an arc may stray from round, in microns
pub const ARC: f64 = 10.0;

impl Join {
    fn parts(self) -> (Corner, f64) {
        match self {
            Join::Miter(m) => (Corner::Miter, m),
            Join::Square => (Corner::Square, 1.2),
            Join::Round => (Corner::Round, 1.2),
        }
    }
}

/// Polygons with holes: outlines run counterclockwise, holes clockwise.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape(pub Vec<Poly>);

fn turns_back(a: Pt, b: Pt, c: Pt) -> bool {
    let (l, n) = (sub(b, a), sub(c, b));
    l.dot(n) == -(l.len() * n.len())
}
/// `LinesSet<OpenPolyline>::removeDegenerateVerts`
pub fn remove_spikes(p: &mut Poly) {
    let Some(end) = p.len().checked_sub(1).filter(|&e| e > 0) else { return };
    let mut r = vec![p[0]];
    for k in 1..end {
        let next = p[k + 1];
        if !turns_back(r[r.len() - 1], p[k], next) {
            r.push(p[k]);
            continue;
        }
        while r.len() > 1 && turns_back(r[r.len() - 2], r[r.len() - 1], next) {
            r.pop();
        }
    }
    r.push(p[end]);
    *p = r;
}
/// `LinesSet<OpenPolyline>::offset`: the area within `d` of open lines.
pub fn offset_lines(lines: &[Poly], d: C, join: Join) -> Shape {
    if lines.is_empty() || d == 0 {
        return Shape::new();
    }
    let (corner, miter) = join.parts();
    let mut o = Offset::new(miter, ARC);
    o.add_paths(lines, corner, if corner == Corner::Miter { End::OpenSquare } else { End::OpenRound });
    Shape(o.execute(d as f64))
}
/// `LinesSet<ClosedPolyline>::offset`: the area within `d` of closed lines.
pub fn offset_rings(lines: &[Poly], d: C, join: Join) -> Shape {
    if d == 0 || lines.is_empty() {
        return Shape(lines.to_vec());
    }
    let (corner, miter) = join.parts();
    let mut o = Offset::new(miter, ARC);
    o.add_paths(lines, corner, End::Line);
    Shape(o.execute(d as f64))
}
/// `Polygon::offset`: a single outline, not cleaned up first.
pub fn offset_poly(p: &[Pt], d: C, join: Join) -> Shape {
    if d == 0 {
        return Shape(vec![p.to_vec()]);
    }
    let (corner, miter) = join.parts();
    let mut o = Offset::new(miter, ARC);
    o.add_path(p, corner, End::Polygon);
    Shape(o.execute(d as f64))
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
        self.0.iter().fold(0.0, |a, p| a + area(p))
    }
    pub fn length(&self) -> C {
        self.0.iter().map(|p| length(p, true)).sum()
    }
    pub fn points(&self) -> usize {
        self.0.iter().map(Vec::len).sum()
    }

    fn run(&self, o: &Shape, kind: Kind, op: Op, fill: Fill) -> Shape {
        Shape(clipper::with(|c| {
            c.add_paths(&self.0, Kind::Subject, true);
            c.add_paths(&o.0, kind, true);
            c.execute(op, fill, fill)
        }))
    }
    pub fn tree(&self, fill: Fill) -> Tree {
        clipper::with(|c| {
            c.add_paths(&self.0, Kind::Subject, true);
            c.execute_tree(Op::Union, fill, fill)
        })
    }

    /// `unionPolygons`
    pub fn union(&self, o: &Shape) -> Shape {
        self.union_with(o, Fill::NonZero)
    }
    pub fn union_with(&self, o: &Shape, fill: Fill) -> Shape {
        if self.is_empty() && o.is_empty() {
            return Shape::new();
        }
        self.run(o, Kind::Subject, Op::Union, fill)
    }
    /// Joins what overlaps among its own polygons.
    pub fn merged(&self) -> Shape {
        self.union(&Shape::new())
    }
    pub fn difference(&self, o: &Shape) -> Shape {
        if self.is_empty() || o.is_empty() {
            return self.clone();
        }
        self.run(o, Kind::Clip, Op::Difference, Fill::EvenOdd)
    }
    pub fn intersection(&self, o: &Shape) -> Shape {
        if self.is_empty() || o.is_empty() {
            return Shape::new();
        }
        self.run(o, Kind::Clip, Op::Intersection, Fill::EvenOdd)
    }
    pub fn xor(&self, o: &Shape) -> Shape {
        if self.is_empty() || o.is_empty() {
            return if self.is_empty() { o.clone() } else { self.clone() };
        }
        self.run(o, Kind::Clip, Op::Xor, Fill::EvenOdd)
    }
    /// `execute`
    pub fn execute(&self) -> Shape {
        self.run(&Shape::new(), Kind::Clip, Op::Xor, Fill::EvenOdd)
    }
    /// `splitIntoParts`: outlines with their own holes. Every other nested outline is a hole
    /// unless `all` is set.
    pub fn parts(&self, all: bool) -> Vec<Shape> {
        let mut t = self.tree(if all { Fill::NonZero } else { Fill::EvenOdd });
        fn go(t: &mut Tree, i: usize, out: &mut Vec<Shape>) {
            for c in std::mem::take(&mut t.nodes[i].children) {
                let mut part = Shape(vec![std::mem::take(&mut t.nodes[c as usize].contour)]);
                for h in std::mem::take(&mut t.nodes[c as usize].children) {
                    part.0.push(std::mem::take(&mut t.nodes[h as usize].contour));
                    go(t, h as usize, out);
                }
                out.push(part);
            }
        }
        let mut out = vec![];
        go(&mut t, 0, &mut out);
        out
    }
    /// `splitIntoPartsView`: the same outlines in another order, and which of them make up each part
    pub fn parts_view(&self) -> (Shape, Vec<Vec<u32>>) {
        let mut t = self.tree(Fill::EvenOdd);
        fn go(t: &mut Tree, i: usize, s: &mut Shape, parts: &mut Vec<Vec<u32>>) {
            for c in std::mem::take(&mut t.nodes[i].children) {
                let at = parts.len();
                parts.push(vec![s.0.len() as u32]);
                s.0.push(std::mem::take(&mut t.nodes[c as usize].contour));
                for h in std::mem::take(&mut t.nodes[c as usize].children) {
                    parts[at].push(s.0.len() as u32);
                    s.0.push(std::mem::take(&mut t.nodes[h as usize].contour));
                    go(t, h as usize, s, parts);
                }
            }
        }
        let (mut s, mut parts) = (Shape::new(), vec![]);
        go(&mut t, 0, &mut s, &mut parts);
        (s, parts)
    }
    /// `sortByNesting`: outlines, their holes, islands in those and so on.
    pub fn by_nesting(&self) -> Vec<Shape> {
        let mut t = self.tree(Fill::EvenOdd);
        fn go(t: &mut Tree, i: usize, depth: usize, out: &mut Vec<Shape>) {
            for c in std::mem::take(&mut t.nodes[i].children) {
                if depth >= out.len() {
                    out.resize_with(depth + 1, Shape::new);
                }
                out[depth].0.push(std::mem::take(&mut t.nodes[c as usize].contour));
                go(t, c as usize, depth + 1, out);
            }
        }
        let mut out = vec![];
        go(&mut t, 0, 0, &mut out);
        out
    }
    /// `getOutsidePolygons`
    pub fn outside(&self) -> Shape {
        if self.0.len() < 2 {
            return self.clone();
        }
        let mut t = self.tree(Fill::EvenOdd);
        let top = std::mem::take(&mut t.nodes[0].children);
        Shape(top.into_iter().map(|i| std::mem::take(&mut t.nodes[i as usize].contour)).collect())
    }
    /// `removeEmptyHoles` keeps holes with something in them; the other way round it keeps
    /// outlines and the holes that hold nothing.
    pub fn even_odd(&self) -> Shape {
        self.run(&Shape::new(), Kind::Clip, Op::Union, Fill::EvenOdd)
    }
    pub fn process_fill(&self, fill: Fill) -> Shape {
        self.run(&Shape::new(), Kind::Clip, Op::Union, fill)
    }
    /// `Shape::simplify`: splits outlines that touch themselves.
    pub fn strictly_simple(&self) -> Shape {
        if self.is_empty() {
            return Shape::new();
        }
        Shape(clipper::with(|c| {
            c.strict = true;
            c.add_paths(&self.0, Kind::Subject, true);
            c.execute(Op::Union, Fill::EvenOdd, Fill::EvenOdd)
        }))
    }

    pub fn offset(&self, d: C) -> Shape {
        self.offset_with(d, MITER)
    }

    pub fn offset_with(&self, d: C, join: Join) -> Shape {
        if d == 0 || self.is_empty() {
            return self.clone();
        }
        self.merged().offset_merged(d, join)
    }
    /// The same for what `merged` gave, which `offset_with` begins with
    pub fn offset_merged(&self, d: C, join: Join) -> Shape {
        if self.is_empty() {
            return Shape::new();
        }
        let (corner, miter) = join.parts();
        let mut o = Offset::new(miter, ARC);
        o.add_paths(&self.0, corner, End::Polygon);
        Shape(o.execute(d as f64))
    }

    /// Shrinks and grows back, which drops everything narrower than `2 * d`.
    pub fn opened(&self, d: C) -> Shape {
        self.offset(-d).offset(d)
    }

    /// `removeSmallAreas`. What goes is replaced by the last one, so the order changes.
    pub fn remove_small(&mut self, min_mm2: f64, remove_holes: bool) {
        let mm2 = |p: &Poly| area(p) / 1e6;
        let v = &mut self.0;
        let mut end = v.len();
        let mut i = 0;
        if remove_holes {
            while i < end {
                if mm2(&v[i]).abs() < min_mm2 {
                    end -= 1;
                    v.swap(i, end);
                } else {
                    i += 1;
                }
            }
        } else {
            let mut holes = vec![];
            while i < end {
                let a = mm2(&v[i]);
                if a.abs() < min_mm2 {
                    if a >= 0.0 {
                        end -= 1;
                        if i < end {
                            v.swap(i, end);
                            continue;
                        }
                        break;
                    }
                    holes.push(i);
                }
                i += 1;
            }
            // Small holes go only along with the outline around them.
            let gone = end;
            for h in holes.into_iter().rev() {
                if (gone..v.len()).any(|o| clipper::point_in(v[h][0], &v[o]) == 1) {
                    end -= 1;
                    v[h] = std::mem::take(&mut v[end]);
                }
            }
        }
        v.truncate(end);
    }

    /// `inside`: not on the border.
    pub fn inside(&self, p: Pt) -> bool {
        self.inside_or(p, false)
    }
    pub fn inside_or(&self, p: Pt, border: bool) -> bool {
        let mut n = 0;
        for poly in &self.0 {
            match clipper::point_in(p, poly) {
                -1 => return border,
                k => n += k,
            }
        }
        n % 2 == 1
    }

    /// To ask `inside_or` for many points
    pub fn index(&self) -> Inside<'_> {
        let edges: usize = self.0.iter().filter(|p| p.len() > 2).map(Vec::len).sum();
        let mut out = Inside { shape: self, low: 0, high: -1, tall: 1, slabs: vec![] };
        if edges < 40 {
            return out;
        }
        let all = self.0.iter().filter(|p| p.len() > 2).flat_map(|p| (0..p.len()).map(move |i| (p, i)));
        let ys = all.clone().map(|(p, i)| p[i].y as C);
        (out.low, out.high) = ys.fold((C::MAX, C::MIN), |r, y| (r.0.min(y), r.1.max(y)));
        let n = (edges / 4).min(512) as C;
        out.tall = (out.high - out.low) / n + 1;
        out.slabs = vec![vec![]; n as usize];
        for (p, i) in all {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            let at = |y: i32| ((y as C - out.low) / out.tall) as usize;
            for s in &mut out.slabs[at(a.y.min(b.y))..=at(a.y.max(b.y))] {
                s.push((a, b));
            }
        }
        out
    }

    /// `intersection` with open lines: the pieces inside, joined where they still meet.
    pub fn clip_lines(&self, lines: &[Poly]) -> Vec<Poly> {
        if self.is_empty() || lines.is_empty() {
            return vec![];
        }
        let cut = self.cut(lines, true);
        let (mut open, closed) = stitch_lines(&cut, 10, 10);
        for mut c in closed {
            if c.len() > 2 {
                c.push(c[0]);
            }
            open.push(c);
        }
        open
    }
    /// The same without joining pieces again, or splitting lines at their corners first.
    pub fn cut_lines(&self, lines: &[Poly], split: bool) -> Vec<Poly> {
        if self.is_empty() || lines.is_empty() {
            return vec![];
        }
        self.cut(lines, split)
    }
    fn cut(&self, lines: &[Poly], split: bool) -> Vec<Poly> {
        clipper::with(|c| {
            for l in lines {
                if split {
                    l.windows(2).for_each(|w| _ = c.add_path(w, Kind::Subject, false));
                } else {
                    c.add_path(l, Kind::Subject, false);
                }
            }
            c.add_paths(&self.0, Kind::Clip, true);
            c.execute_tree(Op::Intersection, Fill::EvenOdd, Fill::EvenOdd).open_paths()
        })
    }

    /// `Shape::intersection` with lines, whose pieces are joined again
    pub fn keep_lines(&self, lines: &[Poly]) -> Vec<Poly> {
        let (mut open, closed) = stitch_lines(&self.cut_lines(lines, true), 10, 10);
        open.extend(closed.into_iter().filter(|l| !l.is_empty()).map(|mut l| {
            if l.len() > 2 {
                l.push(l[0]);
            }
            l
        }));
        open
    }

    /// `OpenLinesSet::difference`: what is left of lines outside
    pub fn cut_away(&self, lines: Vec<Poly>) -> Vec<Poly> {
        if self.is_empty() || lines.is_empty() {
            return lines;
        }
        clipper::with(|c| {
            for l in &lines {
                c.add_path(l, Kind::Subject, false);
            }
            c.add_paths(&self.0, Kind::Clip, true);
            c.execute_tree(Op::Difference, Fill::EvenOdd, Fill::EvenOdd).open_paths()
        })
    }

    pub fn simplify(&self, s: &Simplify) -> Shape {
        Shape(self.0.iter().filter_map(|p| s.run(p, true)).collect())
    }

    pub fn translate(&mut self, v: V) {
        self.0.iter_mut().flatten().for_each(|p| *p = add(*p, v));
    }

    /// The last one takes its place.
    pub fn remove_at(&mut self, i: usize) {
        self.0.swap_remove(i);
    }

    /// `removeDegenerateVerts`: drops points where the outline turns straight back.
    pub fn remove_degenerate(&mut self) {
        let back = turns_back;
        let mut i = 0;
        while i < self.0.len() {
            let p = &self.0[i];
            let n = p.len();
            let mut r: Poly = Vec::with_capacity(n);
            let mut changed = false;
            for k in 0..n {
                let last = *r.last().unwrap_or(&p[n - 1]);
                if k + 1 >= n && r.is_empty() {
                    break;
                }
                let next = if k + 1 >= n { r[0] } else { p[k + 1] };
                if back(last, p[k], next) {
                    changed = true;
                    while r.len() > 1 && back(r[r.len() - 2], r[r.len() - 1], next) {
                        r.pop();
                    }
                } else {
                    r.push(p[k]);
                }
            }
            if changed {
                if r.len() <= 2 {
                    self.remove_at(i);
                    continue;
                }
                self.0[i] = r;
            }
            i += 1;
        }
    }

    /// `removeColinearEdges`: drops corners that turn by less than `angle` radians.
    pub fn remove_colinear(&mut self, angle: f64) {
        let mut i = 0;
        while i < self.0.len() {
            remove_colinear(&mut self.0[i], angle);
            if self.0[i].len() < 3 {
                self.remove_at(i);
            } else {
                i += 1;
            }
        }
    }
}

fn remove_colinear(p: &mut Poly, max: f64) {
    use std::f64::consts::PI;
    loop {
        let mut removed = 0;
        let mut look = vec![true; p.len()];
        let mut go = true;
        while go {
            go = false;
            let n = p.len();
            if n <= 3 {
                return;
            }
            let mut skip = vec![false; n];
            let mut new: Poly = Vec::with_capacity(n);
            let mut i = 0;
            while i < n {
                if !look[i] {
                    new.push(p[i]);
                    i += 1;
                    continue;
                }
                if i == n - 1 && skip[0] {
                    skip[new.len()] = true;
                    go = true;
                    new.push(p[i]);
                    break;
                }
                let next = p[(i + 1) % n];
                let mut a = angle_left(p[(i + n - 1) % n], p[i], next);
                if a >= PI {
                    a -= PI;
                }
                if a > max && a < PI - max {
                    new.push(p[i]);
                } else if i != n - 1 {
                    skip[new.len()] = true;
                    go = true;
                    new.push(next);
                    i += 1;
                }
                i += 1;
            }
            *p = new;
            removed += n - p.len();
            look = skip;
        }
        if removed == 0 {
            return;
        }
    }
}

/// `OpenPolylineStitcher`: joins lines whose ends are at most `max` apart, and returns those
/// that stay open and those that close.
pub fn stitch_lines(lines: &[Poly], max: C, snap: C) -> (Vec<Poly>, Vec<Poly>) {
    let ends = |l: &Poly| (l[0], l[l.len() - 1]);
    let (mut open, mut closed) = (vec![], vec![]);
    stitch(
        lines,
        max,
        snap,
        ends,
        |p| *p,
        |_| (false, true),
        |i, l, c| {
            _ = i;
            if c {
                closed.push(l)
            } else {
                open.push(l)
            }
        },
    );
    (open, closed)
}

/// `PolylineStitcher`. `about` tells whether a line is odd and whether it may be turned round.
pub fn stitch<L: AsRef<[J]>, J: Copy>(
    lines: &[L],
    max: C,
    snap: C,
    ends: impl Fn(&L) -> (Pt, Pt),
    at: impl Fn(&J) -> Pt,
    about: impl Fn(usize) -> (bool, bool),
    mut out: impl FnMut(usize, Vec<J>, bool),
) {
    if lines.is_empty() {
        return;
    }
    let mut grid: Grid<(u32, bool)> = Grid::new(max);
    for (i, l) in lines.iter().enumerate() {
        let (a, b) = ends(l);
        grid.insert(a, (i as u32, true));
        grid.insert(b, (i as u32, l.as_ref().len() == 1));
    }
    let mut used = vec![false; lines.len()];
    for i in 0..lines.len() {
        if std::mem::replace(&mut used[i], true) {
            continue;
        }
        let odd = about(i).0;
        let mut should_close = odd;
        let mut chain = lines[i].as_ref().to_vec();
        let mut close = false;
        for reverse in [false, true] {
            if reverse {
                chain.reverse();
            }
            let mut len: C = chain.windows(2).map(|w| dist(at(&w[0]), at(&w[1]))).sum();
            loop {
                let (from, start) = (at(&chain[chain.len() - 1]), at(&chain[0]));
                let mut best: Option<(C, u32, bool, Pt)> = None;
                grid.near(from, max, |p, (k, first)| {
                    let mut d = dist(p, from);
                    if d > max {
                        return true;
                    }
                    let mut closing = false;
                    if dist2(p, start) < snap * snap {
                        if len + d < 3 * max || chain.len() <= 2 {
                            return true;
                        }
                        closing = true;
                        d += if should_close { -10 } else { 10 };
                    } else if used[k as usize] {
                        return true;
                    }
                    let (o, may) = about(k as usize);
                    // The first line of a chain decides what may join it.
                    if (!may && first == reverse) || o != odd {
                        return true;
                    }
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, k, first, p));
                        close = closing;
                    }
                    d >= snap
                });
                let Some((_, k, first, p)) = best.filter(|_| !close) else {
                    break;
                };
                let old = chain.len();
                let l = lines[k as usize].as_ref();
                let skip = (dist(from, p) < snap) as usize;
                if first {
                    chain.extend_from_slice(&l[skip..]);
                } else {
                    chain.extend(l.iter().rev().skip(skip));
                }
                for i in old..chain.len() {
                    len += dist(at(&chain[i - 1]), at(&chain[i]));
                }
                should_close &= !about(k as usize).0;
                used[k as usize] = true;
            }
            if close {
                if reverse {
                    chain.reverse();
                }
                break;
            }
        }
        if !close && !about(i).1 {
            chain.reverse();
        }
        out(i, chain, close);
    }
}

/// 1 inside, 0 on the border, -1 outside.
pub fn inside_poly(poly: &[Pt], p: Pt) -> i32 {
    clipper::point_in(p, poly)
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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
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
        let max = self.deviation * self.deviation;
        // Mostly there is nothing to do, or little.
        let mut worth: Vec<C> = Vec::with_capacity(n);
        for i in 0..n {
            let (a, b) = (if i == 0 { n - 1 } else { i - 1 }, if i + 1 == n { 0 } else { i + 1 });
            let end = !closed && (i == 0 || i == n - 1);
            worth.push(if end { C::MAX } else { self.importance(&src[a], &src[i], &src[b]) });
        }
        if worth.iter().all(|&v| v > max) {
            return Some(src.to_vec());
        }
        let mut p = src.to_vec();
        let mut l = Links {
            next: (0..n as u32).map(|i| (i + 1) % n as u32).collect(),
            prev: (0..n as u32).map(|i| (i + n as u32 - 1) % n as u32).collect(),
        };
        let mut any = false;
        // The original puts every point into one heap and takes them out by importance. One that turns out to have
        // another importance by then goes back in, one that is right and too important is done with. So of those that
        // are too important only those count whose neighbours change, and only those get into a heap, a second one.
        let mut heap: BinaryHeap<Reverse<(C, u32)>> = BinaryHeap::new();
        let mut touched: BinaryHeap<Reverse<(C, u32)>> = BinaryHeap::new();
        let mut marked = vec![false; n];
        loop {
            // The original counts from the full number of points again each time around.
            let mut gone = 0;
            heap.extend(
                (0..n).filter(|&i| l.next[i] != u32::MAX && worth[i] <= max).map(|i| Reverse((worth[i], i as u32))),
            );
            if heap.is_empty() {
                break;
            }
            // How far the original's heap is emptied
            let mut done = (C::MIN, 0);
            while n - gone > min {
                let (v, i) = if let Some(Reverse(t)) = heap.pop() {
                    t
                } else if let Some(Reverse(t)) = touched.pop() {
                    marked[t.1 as usize] = false;
                    if t <= done || l.next[t.1 as usize] == u32::MAX {
                        continue;
                    }
                    done = t;
                    t
                } else {
                    break;
                };
                let i = i as usize;
                let now = self.importance_of(&p, &l, i, closed);
                if now != v {
                    worth[i] = now;
                    if now <= max {
                        heap.push(Reverse((now, i as u32)));
                    }
                    continue;
                }
                if now > max {
                    continue;
                }
                let (a, b) = (l.prev[i], l.next[i]);
                if self.remove(&mut p, &mut l, i, now, closed) {
                    gone += 1;
                    for k in [l.prev[a as usize], a, b, l.next[b as usize]] {
                        let k = k as usize;
                        if worth[k] > max && !marked[k] {
                            marked[k] = true;
                            touched.push(Reverse((worth[k], k as u32)));
                        }
                    }
                }
            }
            any |= gone > 0;
            if gone == 0 || n - gone <= min {
                break;
            }
            touched.clear();
            marked.fill(false);
            for i in (0..n).filter(|&i| l.next[i] != u32::MAX) {
                worth[i] = self.importance_of(&p, &l, i, closed);
            }
        }
        if any {
            let mut i = 0;
            p.retain(|_| {
                i += 1;
                l.next[i - 1] != u32::MAX
            });
        }
        (!small(&p)).then_some(p)
    }

    #[inline]
    fn importance_of<T: Vertex>(&self, p: &[T], l: &Links, i: usize, closed: bool) -> C {
        if !closed && (i == 0 || i == p.len() - 1) {
            return C::MAX;
        }
        self.importance(&p[l.prev[i] as usize], &p[i], &p[l.next[i] as usize])
    }
    #[inline]
    fn importance<T: Vertex>(&self, a: &T, v: &T, b: &T) -> C {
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
        let Some(x) = line_line(f0, f1, g0, g1) else {
            return false;
        };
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

/// The cell of a grid. Dividing drops the remainder, so the cells around zero are twice as wide.
#[inline(always)]
pub fn cell(p: Pt, size: C) -> (i32, i32) {
    ((p.x as C / size) as i32, (p.y as C / size) as i32)
}

/// `SparseGrid`: items by place, to find those nearby. The last one put in comes out first, as
/// from GNU's `unordered_multimap`.
pub struct Cells<T> {
    size: C,
    map: FxMap<(i32, i32), smallvec::SmallVec<[T; 4]>>,
}

impl<T: Copy> Cells<T> {
    pub fn new(size: C) -> Cells<T> {
        Cells { size: size.max(1), map: FxMap::default() }
    }
    pub fn insert(&mut self, p: Pt, t: T) {
        self.map.entry(cell(p, self.size)).or_default().push(t);
    }
    /// `SparseLineGrid::insert`: into every cell the line passes through
    pub fn insert_line(&mut self, a: Pt, b: Pt, t: T) {
        let map = &mut self.map;
        line_cells(a, b, self.size, |c| {
            map.entry(c).or_default().push(t);
            true
        });
    }
    /// Calls `f` with everything in the cells within `r`, until it returns false.
    #[inline]
    pub fn near(&self, p: Pt, r: C, mut f: impl FnMut(T) -> bool) -> bool {
        let a = cell(pt(p.x as C - r, p.y as C - r), self.size);
        let b = cell(pt(p.x as C + r, p.y as C + r), self.size);
        for y in a.1..=b.1 {
            for x in a.0..=b.0 {
                if let Some(l) = self.map.get(&(x, y)) {
                    for t in l.iter().rev() {
                        if !f(*t) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }
    /// Everything in the cells along a line
    pub fn along(&self, a: Pt, b: Pt, mut f: impl FnMut(T) -> bool) {
        line_cells(a, b, self.size, |c| {
            self.map.get(&c).is_none_or(|l| {
                for t in l.iter().rev() {
                    if !f(*t) {
                        return false;
                    }
                }
                true
            })
        });
    }
}

/// `processLineCells`: the cells a line passes through, from left to right.
pub fn line_cells(a: Pt, b: Pt, size: C, mut f: impl FnMut((i32, i32)) -> bool) {
    let (a, b) = if b.x < a.x { (b, a) } else { (a, b) };
    let (first, last) = (cell(a, size), cell(b, size));
    let dy = b.y as C - a.y as C;
    let sign = |z: C| if z >= 0 { 1 } else { -1 };
    let dir = sign(dy);
    let mut from = first.0;
    let mut y = first.1;
    while y * dir <= last.1 * dir {
        let next = (y + if sign(y as C) == dir || y == 0 { dir } else { 0 }) as C * size;
        let mut to = last.0;
        if dy != 0 {
            let area = (b.x as C - a.x as C) * (next - a.y as C);
            let x = a.x as C + area / dy;
            to = ((x + (x < 0 && area % dy != 0) as C) / size) as i32;
            if to < first.0 {
                to = from;
            }
        }
        for x in from..=to {
            if !f((x, y)) || (x, y) == last {
                return;
            }
        }
        from = to;
        y += dir;
    }
}

/// `SparsePointGrid`: `Cells` that hand back where each item is.
pub struct Grid<T>(Cells<(Pt, T)>);

impl<T: Copy> Grid<T> {
    pub fn new(size: C) -> Grid<T> {
        Grid(Cells::new(size))
    }
    pub fn insert(&mut self, p: Pt, t: T) {
        self.0.insert(p, (p, t));
    }
    #[inline]
    pub fn near(&self, p: Pt, r: C, mut f: impl FnMut(Pt, T) -> bool) {
        self.0.near(p, r, |(q, t)| f(q, t));
    }
}

/// A shape with its sides sorted by how far up they are
pub struct Inside<'a> {
    shape: &'a Shape,
    low: C,
    high: C,
    /// How high each slab is
    tall: C,
    slabs: Vec<Vec<(Pt, Pt)>>,
}

impl Inside<'_> {
    pub fn is_empty(&self) -> bool {
        self.shape.is_empty()
    }
    /// As `Shape::inside_or`. Only sides as far up as the point have a say in it.
    pub fn inside_or(&self, p: Pt, border: bool) -> bool {
        if self.slabs.is_empty() {
            return self.shape.inside_or(p, border);
        }
        let y = p.y as C;
        if y < self.low || y > self.high {
            return false;
        }
        let mut n = 0;
        for &(a, b) in &self.slabs[((y - self.low) / self.tall) as usize] {
            if clipper::step(p, a, b, &mut n) {
                return border;
            }
        }
        n == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(a: i32, b: i32) -> Poly {
        vec![Pt { x: a, y: a }, Pt { x: b, y: a }, Pt { x: b, y: b }, Pt { x: a, y: b }]
    }

    /// `Simplify::run` as CuraEngine does it: every point goes through the heap.
    fn plainly(s: &Simplify, src: &[Pt], closed: bool) -> Vec<Pt> {
        let min = if closed { 3 } else { 2 };
        let n = src.len();
        let mut p = src.to_vec();
        let mut l = Links {
            next: (0..n as u32).map(|i| (i + 1) % n as u32).collect(),
            prev: (0..n as u32).map(|i| (i + n as u32 - 1) % n as u32).collect(),
        };
        let max = s.deviation * s.deviation;
        let mut heap = BinaryHeap::new();
        loop {
            let mut gone = 0;
            for i in (0..n).filter(|&i| l.next[i] != u32::MAX) {
                heap.push(Reverse((s.importance_of(&p, &l, i, closed), i as u32)));
            }
            if heap.peek().is_none_or(|Reverse(t)| t.0 > max) {
                break;
            }
            while n - gone > min {
                let Some(Reverse((v, i))) = heap.pop() else { break };
                let now = s.importance_of(&p, &l, i as usize, closed);
                if now != v {
                    heap.push(Reverse((now, i)));
                } else if now <= max && s.remove(&mut p, &mut l, i as usize, now, closed) {
                    gone += 1;
                }
            }
            if gone == 0 || n - gone <= min {
                break;
            }
        }
        (0..n).filter(|&i| l.next[i] != u32::MAX).map(|i| p[i]).collect()
    }

    #[test]
    fn simplify_as_with_one_heap() {
        let mut seed = 1u64;
        let mut any = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut fewer = 0;
        for k in 0..20_000 {
            let n = 4 + any(if k % 10 == 0 { 300 } else { 24 }) as usize;
            let (wide, rough) = (1 << (6 + any(9)), 1 + any(60));
            let mut at = (0i32, 0i32);
            let line: Vec<Pt> = (0..n)
                .map(|i| {
                    let turn = i as f64 / n as f64 * std::f64::consts::TAU;
                    let (x, y) = (turn.cos() * wide as f64 * 8.0, turn.sin() * wide as f64 * 8.0);
                    at = (any(2 * rough) as i32 - rough as i32, any(2 * rough) as i32 - rough as i32);
                    Pt { x: x as i32 + at.0, y: y as i32 + at.1 }
                })
                .collect();
            let s = Simplify {
                resolution: [100, 250, 500, 3000][any(4) as usize],
                deviation: [6, 25, 50, 200][any(4) as usize],
                area_deviation: 2000,
            };
            for closed in [true, false] {
                if let Some(r) = s.run(&line, closed) {
                    assert_eq!(r, plainly(&s, &line, closed), "{s:?} {line:?}");
                    fewer += (r.len() < n) as u32;
                }
            }
        }
        assert!(fewer > 5_000, "{fewer}");
    }

    #[test]
    fn nearest() {
        for v in
            [0.5, 1.5, 2.5, -0.5, -1.5, -2.5, 0.49999999999999994, 1e15 + 0.5, -7.3, 4503599627370495.5, 9e15, 1e18]
        {
            assert_eq!(near(v), v.round_ties_even() as C);
        }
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
        assert!((round - (100e6 + 40e6 + std::f64::consts::PI * 1e6)).abs() < 1e5, "{round}");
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
