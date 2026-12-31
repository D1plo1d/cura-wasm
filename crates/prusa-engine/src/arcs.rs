//! Lines and arcs that a nozzle follows: PrusaSlicer's `ArcWelder`

use std::f64::consts::PI;

use crate::clipper::Pt;
use crate::geo::whole32;
use crate::lines::{distance2, foot};
use crate::math::{asin, asinf, atan2, cos, sin};
use crate::ops::without;
use crate::plastic::{gap2, sub};

const NEAR: f64 = 0.0001 / 0.000001;
/// `scaled<double>`
const fn nm(v: f64) -> f64 {
    v / 0.000001
}

/// `Segment`: where it goes, and how
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Seg {
    pub at: Pt,
    /// 0: straight. Below 0: more than half of a circle
    pub radius: f32,
    /// Against the clock
    pub ccw: bool,
    /// How much of the layer's height, and of the plastic
    pub height: f32,
    pub plastic: f32,
}
pub type Arcs = Vec<Seg>;
impl Seg {
    pub fn to(at: Pt) -> Seg {
        Seg { at, radius: 0.0, ccw: true, height: 1.0, plastic: 1.0 }
    }
    pub fn straight(&self) -> bool {
        self.radius == 0.0
    }
}
type V = (f64, f64);
pub fn wide(p: Pt) -> V {
    (p.x as f64, p.y as f64)
}
fn pt(v: V) -> Pt {
    Pt::new(whole32(v.0), whole32(v.1))
}
fn minus(a: V, b: V) -> V {
    (a.0 - b.0, a.1 - b.1)
}
fn len2(v: V) -> f64 {
    v.0 * v.0 + v.1 * v.1
}
fn norm(v: V) -> f64 {
    len2(v).sqrt()
}
fn dot(a: V, b: V) -> f64 {
    a.0 * b.0 + a.1 * b.1
}
/// `arc_center`
pub fn center(a: V, b: V, radius: f64, ccw: bool) -> V {
    let v = minus(b, a);
    let t2 = radius * radius / len2(v) - 0.25;
    let t = if t2 > 0.0 { t2.sqrt() } else { 0.0 };
    let mid = (0.5 * (a.0 + b.0), 0.5 * (a.1 + b.1));
    let side = (-v.1 * t, v.0 * t);
    if (radius > 0.0) == ccw {
        (mid.0 + side.0, mid.1 + side.1)
    } else {
        (mid.0 - side.0, mid.1 - side.1)
    }
}
/// `arc_angle`
pub fn angle(a: V, b: V, radius: f64) -> f64 {
    let k = 0.5 * norm(minus(b, a)) / radius;
    if radius > 0.0 {
        if k > 1.0 {
            PI
        } else {
            2.0 * asin(k)
        }
    } else if k < -1.0 {
        PI
    } else {
        2.0 * PI + 2.0 * asin(k)
    }
}
/// `segment_length`
pub fn segment(a: &Seg, b: &Seg) -> f64 {
    if b.straight() {
        gap2(b.at, a.at).sqrt()
    } else {
        angle(wide(a.at), wide(b.at), b.radius as f64) * (b.radius as f64).abs()
    }
}
/// `path_length`
pub fn length(p: &[Seg]) -> f64 {
    p.windows(2).fold(0.0, |l, w| l + segment(&w[0], &w[1]))
}
/// `estimate_path_length`: at least so long
pub fn at_least(p: &[Seg]) -> i64 {
    let of = |w: &[Seg]| {
        let (a, b) = (&w[0], &w[1]);
        if b.straight() || b.radius > 0.0 {
            let v = (b.at.x.wrapping_sub(a.at.x).wrapping_abs(), b.at.y.wrapping_sub(a.at.y).wrapping_abs());
            v.0.max(v.1) as i64
        } else {
            -3 * b.radius as i64
        }
    };
    p.windows(2).map(of).sum()
}
/// `Point::rotated`
fn turned(p: Pt, angle: f64, around: Pt) -> Pt {
    let (s, c) = (sin(angle), cos(angle));
    let d = minus(wide(p), wide(around));
    let round = |v: f64| if v == 0.49999999999999994 { 0 } else { whole32((v + 0.5).floor()) };
    let a = wide(around);
    Pt::new(round(a.0 + c * d.0 - s * d.1), round(a.1 + s * d.0 + c * d.1))
}
pub fn reverse(p: &mut [Seg]) {
    if p.len() > 1 {
        for i in 1..p.len() {
            (p[i - 1].radius, p[i - 1].ccw) = (p[i].radius, !p[i].ccw);
        }
        p[p.len() - 1].radius = 0.0;
        p.reverse();
    }
}
/// `clip_end`: takes off that much, and says how much is still to take
pub fn clip(p: &mut Arcs, mut far: f64) -> f64 {
    while far > 0.0 {
        let Some(last) = p.pop() else { break };
        let Some(prev) = p.last().copied() else { break };
        if last.straight() {
            let v = sub(prev.at, last.at);
            let l2 = len2(v);
            if l2 > far * far {
                let k = far / l2.sqrt();
                let by = pt((v.0 * k, v.1 * k));
                p.push(Seg::to(Pt::new(last.at.x.wrapping_add(by.x), last.at.y.wrapping_add(by.y))));
                return 0.0;
            }
            far -= l2.sqrt();
        } else {
            let r = last.radius as f64;
            let mut a = angle(wide(prev.at), wide(last.at), r);
            let l = r.abs() * a;
            if l > far {
                if last.ccw {
                    a *= -1.0;
                }
                let by = a * (far / l);
                let flip = last.radius < 0.0 && a.abs() > PI && (a - by).abs() <= PI;
                let c = pt(center(wide(prev.at), wide(last.at), r, last.ccw));
                let radius = if flip { -last.radius } else { last.radius };
                p.push(Seg { at: turned(last.at, by, c), radius, ccw: last.ccw, ..Seg::to(last.at) });
                return 0.0;
            }
            far -= l;
        }
    }
    far
}

type W = (i64, i64);
fn whole(p: Pt) -> W {
    (p.x as i64, p.y as i64)
}
/// The difference of two points, as whole numbers of 32 bits
fn way(a: Pt, b: Pt) -> W {
    (a.x.wrapping_sub(b.x) as i64, a.y.wrapping_sub(b.y) as i64)
}
fn turn(a: W, b: W) -> i64 {
    a.0 * b.1 - a.1 * b.0
}
fn along(a: W, b: W) -> i64 {
    a.0 * b.0 + a.1 * b.1
}
/// `inside_arc_wedge_vectors`
fn within(a: W, b: W, short: bool, ccw: bool, q: W) -> bool {
    match (short, ccw) {
        (true, true) => turn(a, q) > 0 && turn(q, b) > 0,
        (true, false) => turn(a, q) < 0 && turn(q, b) < 0,
        (false, true) => turn(b, q) < 0 || turn(q, a) < 0,
        (false, false) => turn(b, q) > 0 || turn(q, a) > 0,
    }
}
/// `PathSegmentProjection`: the nearest point on a path
#[derive(Clone, Copy)]
pub struct Near {
    pub segment: Option<usize>,
    pub at: Pt,
    center: Pt,
    pub far2: f64,
}
impl Default for Near {
    fn default() -> Near {
        Near { segment: None, at: Pt::new(0, 0), center: Pt::new(0, 0), far2: f64::MAX }
    }
}
/// `point_to_path_projection`, if it is nearer than `most`
pub fn nearest(path: &[Seg], p: Pt, most: f64) -> Near {
    let mut out = Near { far2: most, ..Near::default() };
    let Some(first) = path.first() else { return out };
    if path.len() < 2 || first.at == p {
        let d2 = if first.at == p { 0.0 } else { gap2(first.at, p) };
        if first.at == p || d2 < out.far2 {
            out = Near { segment: Some(0), at: first.at, far2: d2, ..out };
        }
        return out;
    }
    let mut best = 0;
    let mut prev = first.at;
    for (i, s) in path.iter().enumerate().skip(1) {
        if s.straight() {
            let d2 = distance2(p, (prev, s.at));
            if d2 < out.far2 {
                (out.at, out.far2, best) = (foot(p, prev, s.at), d2, i);
            }
        } else {
            let c = center(wide(prev), wide(s.at), s.radius as f64, s.ccw);
            let c = (crate::geo::whole64(c.0), crate::geo::whole64(c.1));
            let from = |q: Pt| (q.x as i64 - c.0, q.y as i64 - c.1);
            let (a, b, v) = (from(prev), from(s.at), from(p));
            if within(a, b, s.radius > 0.0, s.ccw, v) {
                let r = s.radius.abs() as f64;
                let far = (along(v, v) as f64).sqrt();
                let d2 = (far - r) * (far - r);
                if d2 < out.far2 {
                    let c = Pt::new(c.0 as i32, c.1 as i32);
                    out.at = if far > NEAR {
                        let q = pt((v.0 as f64 * (r / far), v.1 as f64 * (r / far)));
                        Pt::new(c.x.wrapping_add(q.x), c.y.wrapping_add(q.y))
                    } else {
                        prev
                    };
                    (out.far2, out.center, best) = (d2, c, i);
                }
            } else {
                let d = (a.0 - v.0, a.1 - v.1);
                let d2 = along(d, d) as f64;
                if d2 < out.far2 {
                    (out.at, out.far2, best) = (prev, d2, i);
                }
            }
        }
        prev = s.at;
    }
    let last = path[path.len() - 1];
    if !last.straight() {
        let d2 = gap2(last.at, p);
        if d2 < out.far2 {
            (out.at, out.far2, best) = (last.at, d2, path.len() - 1);
        }
    }
    if best != 0 {
        out.segment = Some(best - 1);
    }
    out
}
/// `split_at`
pub fn split(path: &[Seg], near: &Near, least: f64) -> (Arcs, Arcs) {
    let n = path.len();
    let Some(k) = near.segment.filter(|k| k + 1 != n && !(k + 2 == n && near.at == path[n - 1].at)) else {
        return (path.to_vec(), vec![]);
    };
    if k == 0 && near.at == path[0].at {
        return (vec![], path.to_vec());
    }
    let (start, end) = (&path[k], &path[k + 1]);
    let far = |a: Pt| {
        let v = way(near.at, a);
        along(v, v)
    };
    let (d, e) = (far(start.at), far(end.at));
    let least = least * least;
    let mut i = k;
    if (d as f64) < least || (e as f64) < least {
        // At a corner that is there
        if if (d as f64) < least { e < d } else { true } {
            i += 1;
        }
        if i + 1 == n {
            return (path.to_vec(), vec![]);
        }
        if i == 0 {
            return (vec![], path.to_vec());
        }
        let mut b = path[i..].to_vec();
        b[0].radius = 0.0;
        return (path[..=i].to_vec(), b);
    }
    let (mut a, mut b) = (path[..i + 2].to_vec(), path[i..].to_vec());
    let last = a.len() - 1;
    a[last].at = near.at;
    b[0].at = near.at;
    if end.radius < 0.0 {
        let from = |p: Pt| way(p, near.center);
        let (s, e, q) = (from(start.at), from(end.at), from(near.at));
        if (turn(s, q) > 0) == end.ccw {
            a[last].radius *= -1.0;
        }
        if (turn(q, e) > 0) == end.ccw {
            b[1].radius *= -1.0;
        }
        b[0].radius = 0.0;
    }
    (a, b)
}

#[derive(Clone, Copy)]
struct Circle {
    at: Pt,
    radius: f64,
}
/// `try_create_circle` through three points
fn through(a: Pt, b: Pt, c: Pt, most: f64) -> Option<Circle> {
    let (o, v, w) = (wide(a), minus(wide(b), wide(a)), minus(wide(c), wide(a)));
    let d = v.0 * w.1 - v.1 * w.0;
    if d.abs() < NEAR {
        return None;
    }
    let (lv, lw) = (len2(v), len2(w));
    let u = (lw * v.0 - lv * w.0, lw * v.1 - lv * w.1);
    let at = pt((o.0 + -u.1 / (2.0 * d), o.1 + u.0 / (2.0 * d)));
    let r = way(at, a);
    let r = (along(r, r) as f64).sqrt();
    (r <= most).then_some(Circle { at, radius: r as f32 as f64 })
}
/// `circle_approximation_sufficient`
fn fits(c: &Circle, p: &[Pt], tolerance: f64) -> bool {
    let off = |q: Pt| (gap2(q, c.at).sqrt() - c.radius).abs() > tolerance;
    if off(p[0]) {
        return false;
    }
    p.windows(2).all(|w| {
        if off(w[1]) {
            return false;
        }
        // `foot_pt_on_segment`
        let v = way(w[1], w[0]);
        let l2 = along(v, v);
        let t = along(way(c.at, w[0]), v);
        if l2 <= NEAR as i64 || t < NEAR as i64 || t >= l2 - NEAR as i64 {
            return true;
        }
        let k = t as f64 / l2 as f64;
        let q = pt((k * v.0 as f64, k * v.1 as f64));
        !off(Pt::new(w[0].x.wrapping_add(q.x), w[0].y.wrapping_add(q.y)))
    })
}
/// `arc_fit_center_gauss_newton_ls`: moves a center to where it fits points best
fn better(a: V, b: V, c: V, points: &[V], turns: usize) -> Option<V> {
    let v = minus(b, a);
    let mid = (0.5 * (a.0 + b.0), 0.5 * (a.1 + b.1));
    let l = norm(v);
    let y = (v.0 / l, v.1 / l);
    let x = (-y.1, y.0);
    let off = dot(y, mid);
    let mut at = dot(x, c);
    let half = 0.5 * l;
    let half2 = half * half;
    let base = dot(mid, x);
    for _ in 0..turns {
        let (mut num, mut denom) = (0.0, 0.0);
        let u = base - at;
        let r = (half2 + u * u).sqrt();
        for p in points {
            let (px, py) = (dot(x, *p), dot(y, *p) - off);
            let v = px - at;
            let ri = (v * v + py * py).sqrt();
            if ri >= 1e-4 {
                let j = u / r - v / ri;
                num += j * (ri - r);
                denom += j * j;
            }
        }
        if denom == 0.0 {
            return None;
        }
        at -= num / denom;
    }
    Some((x.0 * at + y.0 * off, x.1 * at + y.1 * off))
}
/// `try_create_circle`
fn circle(p: &[Pt], most: f64, tolerance: f64) -> Option<Circle> {
    let n = p.len();
    let (first, last) = (wide(p[0]), wide(p[n - 1]));
    let between = |a: V, b: V| (0.5 * (a.0 + b.0), 0.5 * (a.1 + b.1));
    let sign = |c: &Circle| if c.radius > 0.0 { 1.0 } else { -1.0 };
    if n == 3 {
        let mut c = through(p[0], p[1], p[2], most)?;
        let at = wide(c.at);
        let mid = wide(p[1]);
        let points = [between(first, mid), mid, between(mid, last)];
        let r = norm(minus(first, at));
        let off = |q: V| (norm(minus(q, at)) - r).abs() < 2.0 * tolerance;
        if !(off(points[0]) && off(points[2])) {
            return None;
        }
        if let Some(o) = better(first, last, at, &points, 3) {
            c = Circle { at: pt(o), radius: sign(&c) * norm(minus(o, first)) };
        }
        return fits(&c, p, tolerance).then_some(c);
    }
    let good = |c: Option<Circle>| c.filter(|c| fits(c, p, tolerance * 2.0));
    let c = good(through(p[0], p[n / 2], p[n - 1], most)).or_else(|| {
        let (a, b) = (whole(p[0]), whole(p[n - 1]));
        let v = (b.0 - a.0, b.1 - a.1);
        let l2 = along(v, v) as f64;
        if l2 <= nm(0.0015) * nm(0.0015) {
            return None;
        }
        // A point as far from both ends
        let c = ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
        let side = |q: W| along(v, (q.0 - c.0, q.1 - c.1));
        let before = side(a).signum();
        let mut mid = Pt::new(0, 0);
        let mut last = before;
        for q in &p[1..] {
            let d = side(whole(*q));
            match d.signum() * last {
                s if s < 0 => {
                    let d = d as f64;
                    mid = pt((c.0 as f64 + v.0 as f64 * d / l2, c.1 as f64 + v.1 as f64 * d / l2));
                    break;
                }
                0 => {
                    mid = *q;
                    break;
                }
                _ => last = d.signum(),
            }
        }
        good(through(p[0], mid, p[n - 1], most))
    })?;
    let mut points = vec![];
    let mut prev = first;
    for q in &p[1..n - 1] {
        let q = wide(*q);
        points.extend([between(prev, q), q]);
        prev = q;
    }
    points.push(between(prev, last));
    let o = better(first, last, wide(c.at), &points, 5)?;
    let r2 = len2(minus(o, first));
    if r2 >= most * most {
        return None;
    }
    let c = Circle { at: pt(o), radius: sign(&c) * r2.sqrt() };
    fits(&c, p, tolerance).then_some(c)
}
#[derive(Clone, Copy)]
struct Arc {
    from: Pt,
    to: Pt,
    center: Pt,
    radius: f64,
    ccw: bool,
}
/// `try_create_arc`
fn arc(p: &[Pt], tolerance: f64, percent: f64) -> Option<Arc> {
    let c = circle(p, nm(600.0), tolerance)?;
    // `arc_orientation`
    let mut dir = 0;
    let first = way(p[0], c.at);
    let mut prev = first;
    for q in &p[1..] {
        let v = way(*q, c.at);
        let d = turn(prev, v).signum();
        if d != 0 {
            if dir * d < 0 {
                return None;
            }
            (dir, prev) = (d, v);
        }
    }
    if dir == 0 {
        return None;
    }
    let last = way(p[p.len() - 1], c.at);
    let mut a = atan2(turn(first, last) as f64, along(first, last) as f64);
    if dir < 0 {
        a *= -1.0;
    }
    if a < 0.0 {
        a += 2.0 * PI;
    }
    let (l, about) = (c.radius * a, crate::plastic::length(p));
    if ((l - about) / about).abs() >= percent {
        return None;
    }
    let radius = if a > PI { -c.radius } else { c.radius };
    Some(Arc { from: p[0], to: p[p.len() - 1], center: c.at, radius, ccw: dir > 0 })
}
/// `fit_path`: lines as lines and arcs. `percent`: how much longer or shorter an arc may be, or 0 for no arcs
pub fn fit(src: &[Pt], tolerance: f64, percent: f64) -> Arcs {
    let all = |p: &[Pt]| p.iter().map(|p| Seg::to(*p)).collect::<Arcs>();
    if tolerance <= 0.0 || src.len() <= 2 {
        return all(src);
    }
    let fine = (0.03 * tolerance).max(nm(0.00006));
    let square = (tolerance * tolerance) as i64;
    if percent <= 0.0 || fine > 0.5 * tolerance {
        return all(&crate::ops::douglas_peucker(src, tolerance));
    }
    let p = crate::ops::douglas_peucker(src, fine);
    let mut out = vec![Seg::to(p[0])];
    let mut lines_from = 0;
    let simplify = |out: &mut Arcs, from: usize| {
        if out.len() - from > 2 {
            let points: Vec<Pt> = out[from..].iter().map(|s| s.at).collect();
            let stay: Vec<Seg> =
                without(&points, |_, _, far| far <= square).into_iter().map(|i| out[from + i]).collect();
            out.truncate(from);
            out.extend(stay);
        }
    };
    let mut i = 1;
    while i < p.len() {
        let begin = i - 1;
        let mut end = i + 1;
        let mut found: Option<Arc> = None;
        'fit: while end != p.len() {
            let mut next = end + 1;
            let Some(a) = arc(&p[begin..next], tolerance, percent) else { break };
            found = Some(a);
            end = next;
            if end == p.len() {
                break;
            }
            while end + 1 != p.len() {
                let Some(a) = found else { break };
                // How far the next points are on the same circle
                let c = whole(a.center);
                let from = |q: Pt| (q.x as i64 - c.0, q.y as i64 - c.1);
                let (v, w) = (from(a.from), from(a.to));
                loop {
                    let off = (norm(minus(wide(a.center), wide(p[next]))) - a.radius).abs() >= tolerance;
                    if off || within(v, w, a.radius > 0.0, a.ccw, from(p[next])) {
                        break;
                    }
                    next += 1;
                    if next == p.len() {
                        break;
                    }
                }
                if next == end {
                    break;
                }
                let mut failed = 0;
                loop {
                    match arc(&p[begin..next], tolerance, percent) {
                        Some(a) => {
                            found = Some(a);
                            end = next;
                            if failed == 0 {
                                if end == p.len() {
                                    break 'fit;
                                }
                                break;
                            }
                        }
                        None => failed = next,
                    }
                    next = end + (failed as isize - end as isize) as usize / 2;
                    if next == end {
                        break 'fit;
                    }
                }
            }
        }
        let good = found.filter(|a| {
            let line = (a.from, a.to);
            gap2(a.to, a.from) >= 2.0 * (nm(0.0011) * nm(0.0011))
                && p[begin + 1..end - 1].iter().any(|q| distance2(*q, line) > tolerance * tolerance)
        });
        if let Some(a) = good {
            simplify(&mut out, lines_from);
            lines_from = out.len();
            i = end;
            out.push(Seg { radius: a.radius as f32, ccw: a.ccw, ..Seg::to(a.to) });
        } else {
            out.push(Seg::to(p[i]));
            i += 1;
        }
    }
    simplify(&mut out, lines_from);
    out
}

/// `sample_path_point_at_distance_from_start`, for one part of a path: a point, or how far there is still to go
pub fn sample(p: &[Seg], mut far: f64) -> Result<Pt, f64> {
    for w in p.windows(2) {
        let (a, b) = (w[0].at, &w[1]);
        if b.straight() {
            let v = sub(b.at, a);
            let l2 = len2(v);
            if l2 > far * far {
                let k = far / l2.sqrt();
                let by = pt((v.0 * k, v.1 * k));
                return Ok(Pt::new(a.x.wrapping_add(by.x), a.y.wrapping_add(by.y)));
            }
            far -= l2.sqrt();
        } else {
            let (x, y, r) = ((a.x as f32, a.y as f32), (b.at.x as f32, b.at.y as f32), b.radius);
            let v = (y.0 - x.0, y.1 - x.1);
            let l2 = v.0 * v.0 + v.1 * v.1;
            let k = 0.5 * l2.sqrt() / r;
            let half = PI as f32;
            let angle = if r > 0.0 {
                if k > 1.0 {
                    half
                } else {
                    2.0 * asinf(k)
                }
            } else if k < -1.0 {
                half
            } else {
                (2.0 * PI) as f32 + 2.0 * asinf(k)
            };
            let l = (r.abs() * angle) as f64;
            if l > far {
                let t2 = r * r / l2 - 0.25;
                let t = if t2 > 0.0 { t2.sqrt() } else { 0.0 };
                let (mid, side) = ((0.5 * (x.0 + y.0), 0.5 * (x.1 + y.1)), (-v.1 * t, v.0 * t));
                let c = if (r > 0.0) == b.ccw {
                    (mid.0 + side.0, mid.1 + side.1)
                } else {
                    (mid.0 - side.0, mid.1 - side.1)
                };
                let dir = if b.ccw { 1.0f32 } else { -1.0 };
                return Ok(turned(a, (dir * angle) as f64 * (far / l), pt((c.0 as f64, c.1 as f64))));
            }
            far -= l;
        }
        if far < 0.0 {
            return Ok(b.at);
        }
    }
    Err(far)
}
/// `fast_round_up`
pub fn rounded_up(v: f64) -> i64 {
    if v == 0.49999999999999994 {
        0
    } else {
        crate::geo::whole64((v + 0.5).floor())
    }
}
