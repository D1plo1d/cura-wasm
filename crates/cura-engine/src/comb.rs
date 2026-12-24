//! Travel that stays inside what has been printed, or goes around it: CuraEngine's `Comb`,
//! `LinePolygonsCrossings` and what they need of `PolygonUtils`, step for step.

use crate::geo::*;
use crate::memo::{self, Key};
use std::sync::{Arc, OnceLock};

/// Outlines and a grid to find their sides by place: `createLocToLineGrid`
#[derive(Default)]
pub struct Edges {
    pub shape: Shape,
    size: C,
    cells: Option<Cells<(u32, u32)>>,
}

impl Edges {
    pub fn new(shape: Shape, size: C) -> Edges {
        let mut cells = Cells::new(size);
        for (k, p) in shape.iter().enumerate() {
            for i in 0..p.len() {
                cells.insert_line(p[i], p[(i + 1) % p.len()], (k as u32, i as u32));
            }
        }
        Edges { shape, size: size.max(1), cells: Some(cells) }
    }
    fn side(&self, (k, i): (u32, u32)) -> (Pt, Pt) {
        let p = &self.shape.0[k as usize];
        (p[i as usize], p[(i as usize + 1) % p.len()])
    }
    /// `polygonCollidesWithLineSegment`
    pub fn hit(&self, from: Pt, to: Pt) -> bool {
        let d = sub(to, from);
        let Some(cells) = self.cells.as_ref().filter(|_| d.len2() >= 2) else { return false };
        let t = Along::new(d);
        let (a, b) = (t.apply(from), t.apply(to));
        let mut hit = false;
        cells.along(from, to, |s| {
            let (p, q) = self.side(s);
            hit = collide(a, b, t.apply(p), t.apply(q));
            !hit
        });
        hit
    }
    /// The sides in the cells within `r`
    pub fn near(&self, p: Pt, r: C, f: &mut dyn FnMut(Pt, Pt)) {
        if let Some(cells) = &self.cells {
            cells.near(p, r, |s| {
                let (a, b) = self.side(s);
                f(a, b);
                true
            });
        }
    }
    /// `findClose`: the closest spot on the sides in the cells around
    fn close(&self, p: Pt, penalty: &dyn Fn(Pt) -> i32) -> Option<Near> {
        let mut best: Option<(C, Near)> = None;
        self.cells.as_ref()?.near(p, self.size, |s| {
            let (a, b) = self.side(s);
            let at = closest_on_segment(p, a, b);
            let d = dist2(p, at) + penalty(at) as C;
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, Near { at, k: s.0 as usize, i: s.1 as usize }));
            }
            true
        });
        best.map(|b| b.1)
    }
}

/// `PointMatrix` of a vector: turns it to point along x
struct Along(f64, f64);
impl Along {
    fn new(v: V) -> Along {
        let (x, y) = (v.x as f64, v.y as f64);
        let f = (x * x + y * y).sqrt();
        Along(x / f, y / f)
    }
    #[inline(always)]
    fn apply(&self, p: Pt) -> V {
        let (x, y) = (p.x as f64, p.y as f64);
        V { x: near(x * self.0 + y * self.1), y: near(x * -self.1 + y * self.0) }
    }
    fn undo(&self, p: V) -> Pt {
        let (x, y) = (p.x as f64, p.y as f64);
        pt(near(x * self.0 + y * -self.1), near(x * self.1 + y * self.0))
    }
}

/// `lineSegmentsCollide`
fn collide(a0: V, a1: V, b0: V, b1: V) -> bool {
    if (b0.y >= a0.y && b1.y <= a0.y) || (b1.y >= a0.y && b0.y <= a0.y) {
        if b1.y == b0.y {
            let (l, r) = (b0.x.min(b1.x), b0.x.max(b1.x));
            return !(l > a1.x || r < a0.x);
        }
        let x = b0.x + (b1.x - b0.x) * (a0.y - b0.y) / (b1.y - b0.y);
        return x >= a0.x && x <= a1.x;
    }
    false
}

/// `polygonCollidesWithLineSegment` without a grid
pub fn hits(s: &Shape, from: Pt, to: Pt) -> bool {
    if from == to {
        return false;
    }
    let t = Along::new(sub(to, from));
    let (a, b) = (t.apply(from), t.apply(to));
    s.iter().filter(|p| !p.is_empty()).any(|p| {
        let mut last = t.apply(p[p.len() - 1]);
        p.iter().any(|&q| {
            let q = t.apply(q);
            collide(a, b, std::mem::replace(&mut last, q), q)
        })
    })
}

/// `ClosestPointPolygon`: a spot on side `i` of outline `k`
#[derive(Clone, Copy, Debug)]
pub struct Near {
    pub at: Pt,
    pub k: usize,
    pub i: usize,
}

fn none(_: Pt) -> i32 {
    0
}

/// `findClosest` on one outline
fn closest_on(p: &[Pt], from: Pt, k: usize, penalty: &dyn Fn(Pt) -> i32) -> Option<Near> {
    let mut best = Near { at: *p.first()?, k, i: 0 };
    let mut least = dist2(from, best.at) + penalty(best.at) as C;
    for i in 0..p.len() {
        let at = closest_on_segment(from, p[i], p[if i + 1 < p.len() { i + 1 } else { 0 }]);
        let d = dist2(from, at) + penalty(at) as C;
        if d < least {
            least = d;
            best = Near { at, k, i };
        }
    }
    Some(best)
}

/// `findClosest`
pub fn closest(s: &Shape, from: Pt, penalty: &dyn Fn(Pt) -> i32) -> Option<Near> {
    let first = s.iter().position(|p| !p.is_empty())?;
    let mut best = Near { at: s.0[first][0], k: first, i: 0 };
    let mut least = dist2(from, best.at) + penalty(best.at) as C;
    for (k, p) in s.iter().enumerate() {
        if let Some(n) = closest_on(p, from, k, penalty) {
            let d = dist2(from, n.at) + penalty(n.at) as C;
            if d < least {
                least = d;
                best = n;
            }
        }
    }
    Some(best)
}

/// The next corner that is somewhere else than corner `i`
fn other_corner(p: &[Pt], i: usize, back: bool) -> Pt {
    let n = p.len();
    let mut k = i;
    for _ in 0..n {
        k = if back { (k + n - 1) % n } else { (k + 1) % n };
        if p[k] != p[i] {
            break;
        }
    }
    p[k]
}

/// `getBoundaryPointWithOffset`: corner `i` moved out
pub fn corner_out(p: &[Pt], i: usize, d: C) -> Pt {
    let (a, b, c) = (other_corner(p, i, true), p[i], other_corner(p, i, false));
    let inward = sub(b, a).normal(10_000).left() + sub(c, b).normal(10_000).left();
    add(b, inward.normal(-d))
}

/// `moveInside` from a spot on the edge
pub fn inward(s: &[Pt], n: &Near, d: C) -> Pt {
    if d == 0 {
        return n.at;
    }
    let a = s[n.i];
    // Going round once at most
    let len = s.len();
    let mut k = n.i;
    for _ in 0..len {
        k = (k + 1) % len;
        if s[k] != a {
            break;
        }
    }
    let b = s[k];
    if n.at == a {
        corner_out(s, n.i, -d)
    } else if n.at == b {
        corner_out(s, k, -d)
    } else {
        add(n.at, sub(b, a).normal(d).left())
    }
}

/// `_moveInside2`: moves `from` in to a distance `d` if it is not there yet, and tells whether that was close enough.
fn move_in(poly: &[Pt], n: Near, d: C, from: &mut Pt, max2: C) -> Option<Near> {
    let v = sub(*from, n.at);
    let to = inward(poly, &n, d);
    if sub(to, n.at).dot(v) > 0 {
        if v.len2() <= d * d {
            *from = to;
        }
    } else if v.len2() > max2 {
        return None;
    } else {
        *from = to;
    }
    Some(n)
}

/// `ensureInsideOrOutside`, for the inside
fn ensure_inside(e: &Edges, from: &mut Pt, d: C, max2: C) -> Option<Near> {
    let n = e.close(*from, &none).or_else(|| closest(&e.shape, *from, &none))?;
    let n = move_in(&e.shape.0[n.k], n, d, from, max2)?;
    ensure_inside_of(&e.shape, from, n, d, e, &none)
}

fn ensure_inside_of(all: &Shape, from: &mut Pt, n: Near, d: C, e: &Edges, penalty: &dyn Fn(Pt) -> i32) -> Option<Near> {
    let poly = &e.shape.0[n.k];
    let outer = area(poly) >= 0.0;
    let inside = |p: Pt| (inside_poly(poly, p) == 1) == outer;
    if inside(*from) {
        return Some(n);
    }
    let m = e.close(*from, penalty).or_else(|| closest_on(poly, *from, n.k, penalty));
    if let Some(m) = m {
        move_in(&e.shape.0[m.k], m, d / 2, from, C::MAX);
    }
    if inside(*from) {
        return Some(n);
    }
    let smaller = offset_poly(poly, if outer { -d } else { d } / 2, MITER);
    let mut m = closest(&smaller, *from, penalty)?;
    if !all.inside(m.at) {
        m = closest(&all.offset(-d), *from, penalty).filter(|m| all.inside(m.at))?;
    }
    *from = m.at;
    Some(n)
}

/// `PolygonUtils::moveInside`: moves a spot in by `d`, or out if that is negative.
pub fn move_to(s: &Shape, from: &mut Pt, d: C, max2: C) -> bool {
    let p = *from;
    let mut to = p;
    let mut best = C::MAX;
    let mut there = false;
    for poly in s.iter().filter(|p| p.len() > 1) {
        let mut p0 = poly[poly.len() - 2];
        let mut p1 = poly[poly.len() - 1];
        let mut beyond = sub(p1, p0).dot(sub(p, p0)) >= dist2(p1, p0);
        for &p2 in poly {
            let (ab, ap) = (sub(p2, p1), sub(p, p1));
            let l = ab.len2();
            if l <= 0 {
                p1 = p2;
                continue;
            }
            let dot = ab.dot(ap);
            if dot >= l {
                beyond = true;
            } else if dot > 0 {
                beyond = false;
                let x = add(p1, ab.mul(dot, l));
                let far = dist2(p, x);
                if far < best {
                    best = far;
                    to = x;
                    if d != 0 {
                        let v = ab.normal(d).left();
                        to = add(x, v);
                        there = v.dot(sub(p, x)) >= 0;
                    }
                }
            } else if beyond {
                beyond = false;
                let far = dist2(p1, p);
                if far < best {
                    best = far;
                    to = p1;
                    if d != 0 {
                        let v = (ab.normal(10_000) + sub(p1, p0).normal(10_000)).left();
                        to = add(p1, v.normal(d));
                        there = v.dot(sub(p, p1)) * d >= 0;
                    }
                }
            }
            p0 = p1;
            p1 = p2;
        }
    }
    if there {
        if best < d * d {
            *from = to;
        }
        return true;
    }
    if best < max2 {
        *from = to;
        return true;
    }
    false
}

/// `findNearestClosest`: along the outline as long as it gets closer
fn walk(p: &[Pt], from: Pt, start: usize, k: usize) -> Near {
    let go = |dir: i64| {
        let n = p.len() as i64;
        let mut best = Near { at: p[0], k, i: 0 };
        let mut least = dist2(from, best.at);
        for s in 0..n {
            // The original counts in 64 bits without a sign, which comes to the same for whole outlines only.
            let at = |s: i64| ((n + dir * s + start as i64) as u64 % n as u64) as usize;
            let (a, b) = (at(s), at(s + 1));
            let here = closest_on_segment(from, p[a], p[b]);
            let d = dist2(from, here);
            if d >= least {
                break;
            }
            least = d;
            best = Near { at: here, k, i: if dir > 0 { a } else { b } };
        }
        best
    };
    let (forth, back) = (go(1), go(-1));
    if dist2(forth.at, from) < dist2(back.at, from) {
        forth
    } else {
        back
    }
}

/// `walkToNearestSmallestConnection`
fn walk_together(p: &[Pt], q: &[Pt], a: &mut Near, b: &mut Near) {
    for _ in 0..100 {
        let (i, k) = (a.i, b.i);
        *a = walk(p, b.at, a.i, a.k);
        *b = walk(q, a.at, b.i, b.k);
        if a.i == i && b.i == k {
            break;
        }
    }
    let mut best = dist2(a.at, b.at);
    let mut check = |from: &[Pt], to: &[Pt], a: &mut Near, b: &mut Near, after: usize| {
        let corner = to[(b.i + after) % to.len()];
        let n = walk(from, corner, a.i, a.k);
        let d = dist2(n.at, corner);
        if d < best {
            *a = n;
            b.at = corner;
            best = d;
        }
    };
    check(p, q, a, b, 0);
    check(p, q, a, b, 1);
    check(q, p, b, a, 0);
    check(q, p, b, a, 1);
}

/// `CombPath`
#[derive(Default, Clone, Debug)]
pub struct Way {
    pub p: Poly,
    pub crosses: bool,
}

/// What `Comb::calc` finds
#[derive(Default, Debug)]
pub struct Ways {
    pub ok: bool,
    pub ways: Vec<Way>,
    pub through_air: bool,
    /// Whether the nozzle is primed before the last move, which leads from inside to where the line begins
    pub unretract_early: bool,
    pub retract: bool,
}

/// `LinePolygonsCrossings::comb`: from here to there without crossing the boundary
pub fn line(shape: &Shape, e: &Edges, from: Pt, to: Pt, out: &mut Way, d: C, near: C, strict: bool) -> bool {
    if shorter(sub(to, from), near) {
        out.p.extend([from, to]);
        return true;
    }
    let t = Along::new(sub(to, from));
    let (a, b) = (t.apply(from), t.apply(to));
    let own: Vec<Vec<V>> = shape.iter().map(|p| p.iter().map(|&p| t.apply(p)).collect()).collect();
    let spans = |p0: V, p1: V| (p0.y >= a.y && p1.y <= a.y) || (p1.y >= a.y && p0.y <= a.y);
    let cut = |p0: V, p1: V| p0.x + (p1.x - p0.x) * (a.y - p0.y) / (p1.y - p0.y);
    let hits = own.iter().any(|p| {
        let mut p0 = p[p.len() - 1];
        p.iter().any(|&p1| {
            let q = std::mem::replace(&mut p0, p1);
            p1.y != q.y && spans(q, p1) && {
                let x = cut(q, p1);
                x > a.x && x < b.x
            }
        })
    });
    if !hits {
        out.p.extend([from, to]);
        return true;
    }
    // Where it crosses: outline, how far along, side
    let mut cross: Vec<(usize, C, usize)> = vec![];
    for (k, p) in own.iter().enumerate() {
        let mut p0 = p[p.len() - 1];
        for (i, &p1) in p.iter().enumerate() {
            let q = std::mem::replace(&mut p0, p1);
            if p1.y == q.y || !spans(q, p1) {
                continue;
            }
            let x = cut(q, p1);
            let touches = (p1.y == a.y && p1.y < q.y) || (q.y == a.y && q.y < p1.y);
            if x >= a.x && x <= b.x && !touches {
                cross.push((k, x, i));
            }
        }
        if strict && cross.len() % 2 == 1 {
            return false;
        }
    }
    cross.sort_by_key(|c| c.1);
    let mut path: Poly = vec![];
    let mut i = 0;
    while i < cross.len() {
        if let Some(j) = (i + 1..cross.len()).find(|&j| cross[j].0 == cross[i].0) {
            around(&shape.0[cross[i].0], cross[i], cross[j], &t, a.y, d, &mut path);
            i = j;
        }
        i += 1;
    }
    path.push(to);
    shorten(&path, e, from, out);
    true
}

/// `generateBasicCombingPath`: around an outline from where the line meets it to where it leaves it, the short way
fn around(p: &[Pt], min: (usize, C, usize), max: (usize, C, usize), t: &Along, y: C, d: C, out: &mut Poly) {
    let n = p.len();
    let start = t.undo(V { x: min.1 - d.abs(), y });
    out.push(start);
    let last = t.undo(V { x: max.1 + d.abs(), y });
    let mut forth = vec![];
    let mut long = 0;
    let mut prev = start;
    let mut i = min.2;
    while i != max.2 {
        let q = corner_out(p, i, d);
        long += dist(q, prev);
        forth.push(q);
        prev = q;
        i = (i + 1) % n;
    }
    if !forth.is_empty() {
        long += dist(last, prev);
    }
    let mut back = vec![];
    let mut other = 0;
    prev = start;
    let end = (max.2 + n - 1) % n;
    i = (min.2 + n - 1) % n;
    while i != end {
        let q = corner_out(p, i, d);
        other += dist(q, prev);
        back.push(q);
        prev = q;
        if other > long {
            break;
        }
        i = (i + n - 1) % n;
    }
    if !back.is_empty() {
        other += dist(last, prev);
    }
    out.extend(if long < other { forth } else { back });
    out.push(last);
}

/// `optimizePath`: leaves out what can be skipped.
fn shorten(path: &[Pt], e: &Edges, from: Pt, out: &mut Way) {
    let o = &mut out.p;
    let base = o.len();
    o.push(from);
    let toward = |a: Pt, b: Pt, f: f64| add(a, sub(b, a).times(f));
    for i in 1..path.len() {
        if path[i] == path[i - 1] {
            continue;
        }
        let now = o[o.len() - 1];
        if e.hit(now, path[i]) {
            if e.hit(now, path[i - 1]) {
                // The original marks the path that it throws away afterwards.
            }
            let mut n = o.len().min(8);
            while n > 0 {
                if o.len() > n && !e.hit(o[o.len() - n - 1], path[i - 1]) {
                    o.truncate(o.len() - n);
                    break;
                }
                n >>= 1;
            }
            o.push(path[i - 1]);
            if i == 1 {
                let mut p = o[o.len() - 1];
                for f in [0.9, 0.9, 0.7, 0.5] {
                    p = toward(path[1], p, f);
                    if e.hit(from, p) {
                        break;
                    }
                    *o.last_mut().unwrap() = p;
                }
            }
        } else {
            while o.len() > 1 && !e.hit(o[o.len() - 2], path[i]) {
                o.pop();
            }
        }
    }
    let end = path[path.len() - 1];
    if o.len() > 1 {
        let n = o.len();
        if !e.hit(o[n - 2], end) {
            o.pop();
        } else {
            for f in [0.9, 0.9, 0.7, 0.5] {
                let p = toward(o[n - 2], o[n - 1], f);
                if e.hit(p, end) {
                    break;
                }
                o[n - 1] = p;
            }
        }
    }
    o.push(end);
    debug_assert!(base <= o.len());
}

/// `PartsView`: which outlines make up each part, its own first
struct Parts {
    edges: Edges,
    parts: Vec<Vec<u32>>,
}

impl Parts {
    fn new(s: &Shape, size: C) -> Arc<Parts> {
        let make = || {
            let (shape, parts) = s.parts_view();
            Parts { edges: Edges::new(shape, size), parts }
        };
        memo::shared(|| Key::new(8).num(size as u64).shape(s), make)
    }
    /// `getPartContaining`
    fn of(&self, k: usize) -> Option<usize> {
        self.parts.iter().position(|p| p.contains(&(k as u32)))
    }
    fn part(&self, i: usize) -> Shape {
        Shape(self.parts[i].iter().map(|&k| self.edges.shape.0[k as usize].clone()).collect())
    }
}

/// Distance kept from outlines that are walked around
const OFF: C = 40;
/// How far in the ends of a path are moved
const IN: C = 100;

/// An outline that is only worked out if somebody asks for it
pub struct Later<'a> {
    is: OnceLock<Shape>,
    make: Box<dyn Fn() -> Shape + Send + Sync + 'a>,
}
impl<'a> Later<'a> {
    pub fn new(make: impl Fn() -> Shape + Send + Sync + 'a) -> Arc<Later<'a>> {
        Arc::new(Later { is: OnceLock::new(), make: Box::new(make) })
    }
    pub fn get(&self) -> &Shape {
        self.is.get_or_init(&self.make)
    }
}

pub struct Comb<'a> {
    /// Mostly the way is found within `best`.
    least: (Arc<Later<'a>>, OnceLock<Arc<Parts>>),
    best: Arc<Parts>,
    /// `getLayerOutlines` of what is to be avoided
    outlines: Outlines<'a>,
    avoid: C,
    offset: C,
    move_in: C,
    /// Whether the nozzle in use goes around what is printed already, and whether supports count
    avoid_others: bool,
    supports: bool,
    outside: Shape,
    outside_edges: Option<Edges>,
    model_edges: Option<Edges>,
    seen_model: bool,
    /// The same for the other kind of nozzle, if there is one
    other: Option<Box<Outside>>,
}

type Outlines<'a> = Box<dyn Fn(bool) -> Shape + Send + Sync + 'a>;

#[derive(Default)]
struct Outside {
    outside: Shape,
    outside_edges: Option<Edges>,
    model_edges: Option<Edges>,
    seen_model: bool,
}

/// `Comb::Crossing`: how to get out of the part that an end of the path is in
struct Exit {
    inside: bool,
    at: Pt,
    /// Within the part, or that point itself
    mid: Pt,
    out: Pt,
    part: Option<usize>,
    shape: Shape,
    crossing: Option<usize>,
}

impl<'a> Comb<'a> {
    pub fn new(
        least: Arc<Later<'a>>,
        best: &Shape,
        offset: C,
        avoid: C,
        move_in: C,
        (avoid_others, supports): (bool, bool),
        outlines: Outlines<'a>,
    ) -> Comb<'a> {
        Comb {
            least: (least, OnceLock::new()),
            best: Parts::new(best, offset),
            outlines,
            avoid,
            offset,
            move_in,
            avoid_others,
            supports,
            outside: Shape::new(),
            outside_edges: None,
            model_edges: None,
            seen_model: false,
            other: None,
        }
    }

    fn least(&self) -> &Parts {
        self.least.1.get_or_init(|| Parts::new(self.least.0.get(), self.offset))
    }

    /// Goes on with a nozzle that avoids other things
    pub fn switch(&mut self, avoid_others: bool, supports: bool) {
        self.avoid_others = avoid_others;
        if self.supports != supports {
            self.supports = supports;
            let o = self.other.get_or_insert_default();
            std::mem::swap(&mut self.outside, &mut o.outside);
            std::mem::swap(&mut self.outside_edges, &mut o.outside_edges);
            std::mem::swap(&mut self.model_edges, &mut o.model_edges);
            std::mem::swap(&mut self.seen_model, &mut o.seen_model);
        }
    }

    fn reach(&self) -> C {
        self.offset + self.avoid
    }
    /// Twice the square of the distance from inside to outside
    fn max_crossing2(&self) -> C {
        self.reach() * self.reach() * 2
    }

    /// `getBoundaryOutside` and its grid
    fn need_outside(&mut self) {
        if self.outside.is_empty() {
            let all = (self.outlines)(self.supports);
            self.outside = memo::once(|| Key::new(7).num(self.avoid as u64).shape(&all), || all.offset(self.avoid));
        }
    }
    fn need_outside_edges(&mut self) {
        if self.outside_edges.is_none() {
            self.need_outside();
            self.outside_edges = Some(Edges::new(self.outside.clone(), self.reach() * 3 / 2));
        }
    }
    /// `getModelBoundaryLocToLine`. The original has the outlines of the model at hand, but hands out those of the
    /// outside, if there are any yet.
    fn need_model_edges(&mut self) {
        self.seen_model = true;
        if self.model_edges.is_none() {
            self.model_edges = Some(Edges::new(self.outside.clone(), self.reach() * 3 / 2));
        }
    }

    /// `calc`. `from_inside` and `to_inside`: whether these ends are to be inside. `hops`: whether the nozzle hops
    /// anyway, and whether only if it would hit something.
    pub fn calc(&mut self, from: Pt, to: Pt, from_inside: bool, to_inside: bool, near: C, hops: (bool, bool)) -> Ways {
        let mut w = Ways { ok: true, ..Default::default() };
        let (mut a, mut b) = (from, to);
        if shorter(sub(b, a), near) {
            return w;
        }
        let max2 = self.offset * self.offset;
        let enter = |p: &Parts, want: bool, at: &mut Pt, max2: C| {
            let n = if want { ensure_inside(&p.edges, at, IN, max2)? } else { return None };
            Some(n.k)
        };
        let start_poly = enter(&self.best, from_inside, &mut a, max2);
        let end_poly = enter(&self.best, to_inside, &mut b, max2);
        let start_part = start_poly.and_then(|k| self.best.of(k));
        let end_part = end_poly.and_then(|k| self.best.of(k));
        let strict = hops.0 && hops.1;
        if start_poly.is_some() && end_poly.is_some() && start_part == end_part {
            let part = start_part.map(|i| self.best.part(i)).unwrap_or_default();
            let mut way = Way::default();
            w.ok = line(&part, &self.best.edges, a, b, &mut way, -OFF, near, strict);
            w.ways.push(way);
            w.unretract_early = w.ok && b != to;
            return w;
        }
        // The same once more, allowed to move a little further
        let wide = ((self.offset + 250) as f64).powi(2) as C;
        let s = enter(&self.best, from_inside, &mut a, wide);
        let e = enter(&self.best, to_inside, &mut b, wide);
        let (sp, ep) = (s.and_then(|k| self.best.of(k)), e.and_then(|k| self.best.of(k)));
        if s.is_some() && e.is_some() && sp == ep {
            let part = sp.map(|i| self.best.part(i)).unwrap_or_default();
            let mut way = Way::default();
            w.ok = line(&part, &self.best.edges, a, b, &mut way, -OFF, near, strict);
            w.ways.push(self.pull_in(&way));
            w.unretract_early = w.ok && b != to;
            return w;
        }
        let s = enter(self.least(), from_inside, &mut a, max2);
        let e = enter(self.least(), to_inside, &mut b, max2);
        let (sp, ep) = (s.and_then(|k| self.least().of(k)), e.and_then(|k| self.least().of(k)));
        if s.is_some() && e.is_some() && sp == ep {
            let part = sp.map(|i| self.least().part(i)).unwrap_or_default();
            let mut way = Way::default();
            w.ok = line(&part, &self.least().edges, a, b, &mut way, -OFF, near, strict);
            w.ways.push(self.pull_in(&way));
            w.unretract_early = w.ok && b != to;
            w.retract = true;
            return w;
        }
        if hops.0 && !hops.1 {
            w.ok = false;
            return w;
        }
        let exit = |inside: bool, at: Pt, part: Option<usize>| Exit {
            inside,
            at,
            mid: pt(0, 0),
            out: pt(0, 0),
            part,
            shape: Shape::new(),
            crossing: part.map(|p| self.least().parts[p][0] as usize),
        };
        let (mut x, mut y) = (exit(s.is_some(), a, sp), exit(e.is_some(), b, ep));
        self.find_mid(&mut x, b);
        self.find_mid(&mut y, x.mid);
        let skip = dist2(x.mid, y.mid) < self.reach() * self.reach() * 4;
        if self.avoid_others && !skip {
            if !self.find_out(&mut x, y.mid, strict) || !self.find_out(&mut y, x.out, strict) {
                w.ok = false;
                return w;
            }
        }
        if s.is_some() {
            let mut way = Way::default();
            let mut ok = start_poly.is_some()
                && line(&self.best.edges.shape, &self.best.edges, a, x.mid, &mut way, -OFF, near, true);
            if !ok {
                ok = line(&x.shape, &self.least().edges, a, x.mid, &mut way, -OFF, near, strict);
            }
            w.ways.push(way);
            if !ok {
                w.ok = false;
                return w;
            }
        }
        w.through_air = true;
        if self.avoid_others && !skip {
            let mut way = Way::default();
            if dist(x.mid, y.mid) < dist(x.mid, x.out) + dist(y.mid, y.out) {
                way.p.extend([x.mid, y.mid]);
                w.ways.push(way);
            } else {
                w.ways.push(way);
                let mut way = Way::default();
                self.need_outside_edges();
                self.need_outside();
                let e = self.outside_edges.as_ref().unwrap();
                if line(&self.outside, e, x.out, y.out, &mut way, OFF, near, true) {
                    w.ways.push(way);
                } else {
                    w.ways.push(Way { p: vec![x.mid, y.mid], crosses: true });
                    if strict {
                        w.ok = false;
                        return w;
                    }
                }
            }
        } else {
            w.ways.push(Way { p: vec![x.mid, y.mid], crosses: true });
        }
        if skip {
            let (from_in, to_in) = (start_poly.is_some(), end_poly.is_some());
            let crosses = if from_in == to_in && start_part == end_part {
                if from_in {
                    self.best.edges.hit(a, b)
                } else {
                    self.need_model_edges();
                    self.model_edges.as_ref().unwrap().hit(a, b)
                }
            } else {
                true
            };
            w.ways.last_mut().unwrap().crosses = crosses;
        }
        if end_poly.is_some() {
            let mut way = Way::default();
            let mut ok = line(&self.best.edges.shape, &self.best.edges, y.mid, b, &mut way, -OFF, near, true);
            if !ok {
                ok = line(&y.shape, &self.least().edges, y.mid, b, &mut way, -OFF, near, strict);
            }
            w.ways.push(way);
            w.unretract_early = ok && b != to;
            w.ok = ok;
        }
        w
    }

    /// `moveCombPathInside`
    fn pull_in(&self, w: &Way) -> Way {
        let mut out = Way::default();
        let n = w.p.len();
        for (i, &p) in w.p.iter().enumerate() {
            let mut q = p;
            if i > 0 && i + 1 < n {
                move_to(&self.least().edges.shape, &mut q, self.move_in, self.move_in * self.move_in);
                if !self.best.edges.shape.inside(q) {
                    q = p;
                }
            }
            out.p.push(q);
        }
        out
    }

    /// `findCrossingInOrMid`
    fn find_mid(&self, x: &mut Exit, to: Pt) {
        x.mid = x.at;
        let Some(part) = x.part.filter(|_| x.inside) else { return };
        let at = x.at;
        let e = &self.least().edges;
        x.shape = self.least().part(part);
        let mut best: Option<(C, Near)> = None;
        if let Some(cells) = &e.cells {
            cells.along(at, to, |s| {
                if self.least().parts[part].contains(&s.0) {
                    let (a, b) = e.side(s);
                    let p = closest_on_segment(to, a, b);
                    let d = dist2(to, p) + dist2(at, p) / 10;
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, Near { at: p, k: s.0 as usize, i: s.1 as usize }));
                    }
                }
                true
            });
        }
        let Some((_, n)) = best else { return };
        let mut p = n.at;
        let near_start = |c: Pt| {
            let v = sub(c, at);
            V { x: v.x / 10, y: v.y / 10 }.len2() as i32
        };
        if let Some(n) = ensure_inside_of(&x.shape, &mut p, n, OFF, e, &near_start) {
            x.crossing = Some(n.k);
            x.mid = p;
        }
    }

    /// `findOutside`
    fn find_out(&mut self, x: &mut Exit, to: Pt, strict: bool) -> bool {
        self.need_outside();
        x.out = x.mid;
        if x.inside || self.outside.inside_or(x.mid, true) {
            let wish = add(x.mid, sub(to, x.mid).normal(self.reach()));
            let penalty = |c: Pt| {
                let v = sub(c, wish);
                V { x: v.x / 2, y: v.y / 2 }.len2() as i32
            };
            self.need_outside_edges();
            let e = self.outside_edges.as_ref().unwrap();
            if let Some(n) = e.close(x.mid, &penalty) {
                x.out = inward(&e.shape.0[n.k], &n, -OFF);
            } else {
                move_to(&self.outside, &mut x.out, -OFF, C::MAX);
            }
        }
        if x.inside && dist2(x.out, x.mid) > self.max_crossing2() {
            if let Some((a, b)) = self.best_crossing(x, to) {
                let from = &self.least().edges.shape.0[a.k];
                x.mid = inward(from, &a, OFF);
                x.out = inward(&self.outside_edges.as_ref().unwrap().shape.0[b.k], &b, -OFF);
            }
            if strict && dist2(x.out, x.mid) > self.max_crossing2() {
                return false;
            }
        }
        true
    }

    /// `findBestCrossing`
    fn best_crossing(&self, x: &Exit, to: Pt) -> Option<(Near, Near)> {
        let k = x.crossing?;
        let from = &self.least().edges.shape.0[k];
        let e = self.outside_edges.as_ref()?;
        let max2 = self.max_crossing2();
        let mut best: Option<(C, C, Near, Near)> = None;
        let mut close_enough = false;
        let mut look = |a: Near| {
            let Some(b) = e.close(a.at, &none) else { return };
            let d2 = dist2(a.at, b.at);
            if d2 > max2 * 2 {
                return;
            }
            let detour = dist(b.at, x.at) + dist(b.at, to);
            let score = d2 + detour * detour / 1000;
            let better = best.is_none_or(|b| score < b.0);
            if (!close_enough && (better || d2 <= max2)) || (close_enough && d2 <= max2 && better) {
                close_enough |= d2 <= max2;
                best = Some((score, d2, a, b));
            }
        };
        // `findClose` for a whole outline: its corners, and spots in between
        let size = e.size;
        let mut i0 = from.len() - 1;
        for (i, &p) in from.iter().enumerate() {
            look(Near { at: p, k, i });
            let p0 = from[i0];
            let v = sub(p, p0);
            let mut left = v.len();
            let mut m = 1;
            while left > size * 2 {
                left -= size;
                look(Near { at: add(p0, v.normal(m * size)), k, i: i0 });
                m += 1;
            }
            i0 = i;
        }
        let (_, d2, mut a, mut b) = best?;
        if d2 > max2 {
            walk_together(from, &e.shape.0[b.k], &mut a, &mut b);
            if dist2(a.at, b.at) > max2 {
                return None;
            }
        }
        Some((a, b))
    }
}
