//! Joins the lines of sparse infill along the outline: PrusaSlicer's `Fill::connect_infill`. The shortest ways come first, and
//! where a way is too long, a line gets an anchor along the wall instead. [`hold`] does so for the first layers of supports
//! (`connect_base_support`), where the ways along the outline have to hold up what is above.

use crate::clipper::Pt;
use crate::edges::Grid;
use crate::geo::whole32;
use crate::grow::{sort_by, Bounds};
use crate::memo::{self, Maker};
use crate::rows::Lines;
use crate::walls::Shape;
use boostvoronoi::utils::sort::sort;
use std::sync::Arc;

const NEAR: f64 = 0.0001 / 0.000001;
const NONE: usize = usize::MAX;

type V = (f64, f64);
fn at(p: Pt) -> V {
    (p.x as f64, p.y as f64)
}
fn sub(a: V, b: V) -> V {
    (a.0 - b.0, a.1 - b.1)
}
fn add(a: V, b: V) -> V {
    (a.0 + b.0, a.1 + b.1)
}
fn times(v: V, k: f64) -> V {
    (v.0 * k, v.1 * k)
}
fn dot(a: V, b: V) -> f64 {
    a.0 * b.0 + a.1 * b.1
}
fn len(v: V) -> f64 {
    dot(v, v).sqrt()
}
fn min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
fn max(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}

/// Where an end of a line meets the outline (`ContourIntersectionPoint`)
#[derive(Clone, Copy, Debug)]
struct End {
    outline: usize,
    point: usize,
    /// How far along the outline
    place: f64,
    /// The ones next to it on the outline, either way
    prev: usize,
    next: usize,
    /// How much of the outline is free up to these
    free_prev: f64,
    free_next: f64,
    used: bool,
    cut_prev: bool,
    cut_next: bool,
}
impl End {
    fn use_prev(&mut self) {
        (self.free_prev, self.cut_prev, self.used) = (0.0, true, true);
    }
    fn use_next(&mut self) {
        (self.free_next, self.cut_next, self.used) = (0.0, true, true);
    }
    fn trim_prev(&mut self, to: f64) {
        if to < self.free_prev {
            (self.free_prev, self.cut_prev) = (to, true);
        }
    }
    fn trim_next(&mut self, to: f64) {
        if to < self.free_next {
            (self.free_next, self.cut_next) = (to, true);
        }
    }
}
/// How far it is from one place on an outline to another
fn way(from: f64, to: f64, all: f64) -> f64 {
    let d = to - from;
    if d < 0.0 {
        d + all
    } else {
        d
    }
}

struct Outline {
    p: Vec<Pt>,
    /// How far along each point is, and at last the length of all
    at: Vec<f64>,
}
impl Outline {
    fn all(&self) -> f64 {
        self.at[self.at.len() - 1]
    }
    fn step(&self, i: usize, back: bool) -> usize {
        let n = self.p.len();
        match (back, i) {
            (true, 0) => n - 1,
            (true, _) => i - 1,
            (false, _) if i + 1 == n => 0,
            (false, _) => i + 1,
        }
    }
    /// `take_cw_full`, `take_ccw_full`
    fn take(&self, out: &mut Vec<Pt>, from: usize, to: usize, back: bool) {
        let mut i = self.step(from, back);
        while i != to {
            out.push(self.p[i]);
            i = self.step(i, back);
        }
        out.push(self.p[i]);
    }
    /// The same up to a length
    fn take_some(&self, out: &mut Vec<Pt>, from: usize, to: usize, length: f64, back: bool) {
        let all = self.all();
        let start = self.at[from];
        let (mut last, mut before) = (from, 0.0);
        let mut i = self.step(from, back);
        loop {
            let l = if back { way(self.at[i], start, all) } else { way(start, self.at[i], all) };
            if l >= length {
                let t = (length - before) / (l - before);
                let (a, b) = (at(self.p[last]), at(self.p[i]));
                let p = add(times(a, 1.0 - t), times(b, t));
                out.push(Pt::new(whole32(p.0), whole32(p.1)));
                return;
            }
            out.push(self.p[i]);
            if i == to {
                return;
            }
            (last, before) = (i, l);
            i = self.step(i, back);
        }
    }
}

/// `line_rounded_thick_segment_collision`: from where to where on a line it is nearer than `r` to a piece of another
fn touched(a: V, b: V, from: V, to: V, r: f64) -> Option<(f64, f64)> {
    let line = sub(b, a);
    let l2 = dot(line, line);
    let piece = sub(to, from);
    let length = len(piece);
    let r2 = r * r;
    let half = |a: V, b: V| times(add(a, b), 0.5);
    if l2 < NEAR * NEAR {
        let p = half(a, b);
        let d = if length > NEAR {
            distance2(from, to, p)
        } else {
            let v = sub(half(from, to), p);
            dot(v, v)
        };
        return (d < r2).then(|| (0.0, l2.sqrt()));
    }
    let mut found = (f64::MAX, -f64::MAX);
    let mut wider = |from: f64, to: f64| found = (min(found.0, from), max(found.1, to));
    let circle = |mid: V, r2: f64, wider: &mut dyn FnMut(f64, f64)| {
        let p = sub(a, mid);
        let (x, y) = (line.1, -line.0);
        let c = -line.1 * p.0 + line.0 * p.1;
        let (x0, y0) = (-x * c, -y * c);
        let d2 = r2 * l2 - c * c;
        if d2 < 0.0 {
            return;
        }
        let d = d2.sqrt();
        let one = |q: V| dot(sub(q, p), line) / l2;
        let s = one(((x0 + y * d) / l2, (y0 - x * d) / l2));
        let e = one(((x0 - y * d) / l2, (y0 + x * d) / l2));
        let (s, e) = if s > e { (e, s) } else { (s, e) };
        let (s, e) = (max(s, 0.0), min(e, 1.0));
        if s <= e {
            wider(s, e);
        }
    };
    if length > NEAR {
        circle(from, r2, &mut wider);
        circle(to, r2, &mut wider);
        let x = (piece.0 / length, piece.1 / length);
        let y = (-x.1, x.0);
        let p = sub(a, from);
        if let Some((s, e)) = within((dot(p, x), dot(p, y)), (dot(line, x), dot(line, y)), length, r) {
            wider(s, e);
        }
    } else {
        // The original has the radius here where its square belongs.
        circle(half(from, to), r, &mut wider);
    }
    let l = l2.sqrt();
    (found.0 <= found.1).then_some((found.0 * l, found.1 * l))
}
/// `liang_barsky_line_clipping_interval` with a box from 0 to `length` and `r` to both sides
fn within(p: V, v: V, length: f64, r: f64) -> Option<(f64, f64)> {
    let (mut t0, mut t1) = (0.0, 1.0);
    for (p, q) in [(-v.0, p.0), (v.0, length - p.0), (-v.1, r + p.1), (v.1, r - p.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let k = q / p;
        if p < 0.0 {
            if k > t1 {
                return None;
            }
            t0 = if k > t0 { k } else { t0 };
        } else {
            if k < t0 {
                return None;
            }
            t1 = if k < t1 { k } else { t1 };
        }
    }
    Some((t0, t1))
}
fn distance2(a: V, b: V, p: V) -> f64 {
    let (v, w) = (sub(b, a), sub(p, a));
    let l2 = dot(v, v);
    let t = dot(w, v);
    if l2 == 0.0 || t <= 0.0 {
        return dot(w, w);
    }
    let d = if t >= l2 { sub(p, b) } else { sub(times(v, t / l2), w) };
    dot(d, d)
}

/// `closest_point_signed_distance`: the edge that a point is on, and where on it
fn nearest(g: &Grid, s: &Shape, p: Pt) -> Option<(u32, u32, f64)> {
    let mut least = whole32(NEAR) as f64;
    let mut found = None;
    let mut l2 = 1.0;
    g.around(p, whole32(NEAR), |(outline, i)| {
        let o = s.get(outline as usize);
        let (i, n) = (i as usize, o.len());
        let sub = |a: Pt, b: Pt| (a.x.wrapping_sub(b.x) as i64, a.y.wrapping_sub(b.y) as i64);
        let dot = |a: (i64, i64), b: (i64, i64)| a.0 * b.0 + a.1 * b.1;
        let (v, w) = (sub(o[(i + 1) % n], o[i]), sub(p, o[i]));
        let (t, all) = (dot(v, w), dot(v, v));
        if t < 0 {
            let d = (dot(w, w) as f64).sqrt();
            if d < least && dot(sub(o[i], o[(i + n - 1) % n]), w) > 0 {
                least = d;
                found = Some((outline, i as u32, 0.0));
            }
        } else if t <= all {
            let d = ((v.1 * w.0 - v.0 * w.1) as f64 / (all as f64).sqrt()).abs();
            if d < least {
                (least, l2) = (d, all as f64);
                found = Some((outline, i as u32, t as f64));
            }
        }
    });
    // Where a corner is nearer than an edge that was looked at before, this divides 0 by the length of that edge.
    found.map(|(o, i, t)| (o, i, t / l2))
}

struct Net {
    outlines: Vec<Outline>,
    /// Both ends of each line
    ends: Vec<End>,
}
impl Net {
    /// `create_boundary_infill_graph`. `spacing` in nanometres
    fn new(lines: &[Vec<Pt>], around: &Shape, bounds: Bounds, spacing: f64) -> Net {
        let mut met = vec![];
        let grid = Grid::new(around, bounds.wider(NEAR), whole32(10.0 / 0.000001));
        for (k, l) in lines.iter().enumerate() {
            for (i, p) in [l[0], l[l.len() - 1]].into_iter().enumerate() {
                if let Some(n) = nearest(&grid, around, p) {
                    met.push((n, k * 2 + i, p));
                }
            }
        }
        sort(&mut met, |a, b| a.0 < b.0);
        let none = End {
            outline: NONE,
            point: NONE,
            place: 0.0,
            prev: NONE,
            next: NONE,
            free_prev: f64::MAX,
            free_next: f64::MAX,
            used: false,
            cut_prev: false,
            cut_next: false,
        };
        let mut net = Net { outlines: vec![], ends: vec![none; lines.len() * 2] };
        let mut met = met.into_iter().peekable();
        let mut order: Vec<Vec<usize>> = vec![];
        for (o, src) in around.iter().enumerate() {
            let mut p: Vec<Pt> = vec![];
            let mut own = vec![];
            for (i, &q) in src.iter().enumerate() {
                if p.last() != Some(&q) {
                    p.push(q);
                }
                while let Some((_, k, e)) = met.next_if(|m| (m.0 .0 as usize, m.0 .1 as usize) == (o, i)) {
                    let mut point = 0;
                    if i + 1 < src.len() || e != p[0] {
                        if p.last() != Some(&e) {
                            p.push(e);
                        }
                        point = p.len() - 1;
                    }
                    net.ends[k] = End { outline: o, point, ..none };
                    own.push(k);
                }
            }
            let mut along = vec![0.0; p.len() + 1];
            for i in 1..p.len() {
                along[i] = along[i - 1] + len(sub(at(p[i]), at(p[i - 1])));
            }
            let n = p.len();
            along[n] = along[n - 1] + len(sub(at(p[n - 1]), at(p[0])));
            let all = along[n];
            for (i, &k) in own.iter().enumerate() {
                let (prev, next) = (own[(i + own.len() - 1) % own.len()], own[(i + 1) % own.len()]);
                let place = |k: usize| along[net.ends[k].point];
                let (this, a, b) = (place(k), place(prev), place(next));
                let e = &mut net.ends[k];
                (e.place, e.prev, e.next) = (this, prev, next);
                (e.free_prev, e.free_next) =
                    if next == k { (all, all) } else { (way(a, this, all), way(this, b, all)) };
            }
            net.outlines.push(Outline { p, at: along });
            order.push(own);
        }
        net.mark(lines, bounds, &order, 1.7 * spacing, 0.8 * spacing);
        net
    }
    fn all(&self, k: usize) -> f64 {
        self.outlines[self.ends[k].outline].all()
    }
    /// `could_connect_prev`, `could_connect_next`
    fn open(&self, k: usize, back: bool) -> bool {
        let e = &self.ends[k];
        let (o, cut) = if back { (e.prev, e.cut_prev) } else { (e.next, e.cut_next) };
        let other = &self.ends[o];
        !e.used && o != k && !other.used && !cut && !(if back { other.cut_next } else { other.cut_prev })
    }

    /// `mark_boundary_segments_touching_infill`: what is so near to a line that no other can go there. `order`: the ends along
    /// each outline
    fn mark(&mut self, lines: &[Vec<Pt>], bounds: Bounds, order: &[Vec<usize>], clip: f64, r: f64) {
        let mut s = Shape::default();
        self.outlines.iter().for_each(|o| s.push(&o.p));
        let grid = Grid::new(&s, bounds.wider(r * 1.43), whole32(max(clip, r) + 10.0 / 0.000001));
        let mut seen: Vec<u32> = vec![0; s.points.len()];
        let mut turn = 0;
        for l in lines {
            let Some((first, a, t)) = inwards(l.iter(), clip) else { continue };
            let Some((last, b, t2)) = inwards(l.iter().rev(), clip) else { continue };
            let last = l.len() - 2 - last;
            if !(first < last || first == last && t < 1.0 - t2) {
                continue;
            }
            for i in first..=last {
                let a = if i == first { a } else { at(l[i]) };
                let b = if i == last { b } else { at(l[i + 1]) };
                let wide = r + NEAR;
                let low = (min(a.0, b.0) - wide, min(a.1, b.1) - wide);
                let high = (max(a.0, b.0) + wide, max(a.1, b.1) + wide);
                let v = sub(b, a);
                let z = dot(v, v);
                let v = if z > 0.0 { (v.0 / z.sqrt(), v.1 / z.sqrt()) } else { v };
                let v = times(v, r);
                let side = (v.1, -v.0);
                let to = |p: V| Pt::new(whole32(p.0), whole32(p.1));
                turn += 1;
                for (from, on) in
                    [(sub(sub(a, v), side), sub(add(b, v), side)), (add(sub(a, v), side), add(add(b, v), side))]
                {
                    grid.along(to(from), to(on), |cell| {
                        for &(o, j) in grid.cell(cell) {
                            // The same edge again changes nothing.
                            let (o, j) = (o as usize, j as usize);
                            let own = &order[o];
                            let was = &mut seen[if o == 0 { 0 } else { s.ends[o - 1] as usize } + j];
                            if own.is_empty() || std::mem::replace(was, turn) == turn {
                                continue;
                            }
                            let out = &self.outlines[o];
                            let (p, q) = (at(out.p[j]), at(out.p[out.step(j, false)]));
                            let apart = high.0 < min(p.0, q.0)
                                || low.0 > max(p.0, q.0)
                                || high.1 < min(p.1, q.1)
                                || low.1 > max(p.1, q.1);
                            if apart {
                                continue;
                            }
                            let Some((s, e)) = touched(p, q, a, b, r) else { continue };
                            let (start, end, all) = (out.at[j], out.at[j + 1], out.all());
                            let (s, e) = (min(end, start + s), min(end, start + e));
                            let ends = &mut self.ends;
                            let (mut low, mut high) = (own[0], own[0]);
                            if own.len() > 1 {
                                let find =
                                    |v: f64| own.get(own.partition_point(|k| ends[*k].place < v)).unwrap_or(&own[0]);
                                (low, high) = (*find(s), *find(e));
                                if ends[low].place != s {
                                    low = ends[low].prev;
                                }
                            }
                            let mut k = ends[low].next;
                            while k != high {
                                ends[k].use_prev();
                                ends[k].use_next();
                                k = ends[k].next;
                            }
                            let l = way(ends[low].place, s, all);
                            ends[low].trim_next(l);
                            let l = way(e, ends[high].place, all);
                            ends[high].trim_prev(l);
                        }
                    });
                }
            }
        }
    }

    /// `take`: joins two lines by the outline from one end to another.
    fn take(&mut self, a: &mut Vec<Pt>, b: &[Pt], from: usize, to: usize, back: bool) {
        let e = self.ends[from];
        self.outlines[e.outline].take(a, e.point, self.ends[to].point, back);
        a.extend(&b[1..]);
        let (start, end) = if back { (to, from) } else { (from, to) };
        let ends = &mut self.ends;
        if ends[start].next != end {
            let mut k = ends[start].next;
            while ends[k].next != end {
                ends[k].use_prev();
                ends[k].use_next();
                k = ends[k].next;
            }
        }
        ends[start].use_next();
        ends[end].use_prev();
    }
    /// Joins two lines, which are turned around where that is needed. The first of them has all then.
    fn unite(
        &mut self,
        lines: &mut [Vec<Pt>],
        part: &mut [usize],
        (a, b): (usize, usize),
        (from, to): (usize, usize),
        back: bool,
    ) {
        if lines[a].first() == Some(&self.point(from)) {
            lines[a].reverse();
        }
        if lines[b].last() == Some(&self.point(to)) {
            lines[b].reverse();
        }
        let (mut one, two) = (std::mem::take(&mut lines[a]), std::mem::take(&mut lines[b]));
        self.take(&mut one, &two, from, to, back);
        lines[a.min(b)] = one;
        part[a.max(b)] = a.min(b);
    }
    fn point(&self, k: usize) -> Pt {
        self.outlines[self.ends[k].outline].p[self.ends[k].point]
    }
    /// `take_limited`: gives a line an anchor along the outline from one end towards another.
    fn anchor(&mut self, line: &mut Vec<Pt>, from: usize, to: usize, back: bool, most: f64, half: f64) {
        let e = self.ends[from];
        if e.used || (if back { e.free_prev } else { e.free_next }) <= NEAR {
            return;
        }
        let o = &self.outlines[e.outline];
        let ends = &mut self.ends;
        let at_start = line[0] == o.p[e.point];
        let before = if at_start { std::mem::take(line) } else { vec![] };
        let all = o.all();
        let mut left = most;
        ends[from].used = true;
        if from == to {
            left = max(0.0, min(left, all - half));
            left = min(left, if back { e.free_prev } else { e.free_next });
            ends[from].use_prev();
            ends[from].use_next();
            if left > NEAR {
                o.take_some(line, e.point, e.point, left, back);
            }
        } else {
            let mut k = from;
            while k != to {
                let e = ends[k];
                let (next, free) = if back { (e.prev, e.free_prev) } else { (e.next, e.free_next) };
                let there = ends[next];
                let l = if back { way(there.place, e.place, all) } else { way(e.place, there.place, all) };
                left = min(left, free);
                left = max(0.0, min(left, l - half));
                if back {
                    ends[k].use_prev();
                } else {
                    ends[k].use_next();
                }
                let trim = |e: &mut End, to: f64| if back { e.trim_next(to) } else { e.trim_prev(to) };
                if l >= left {
                    if left > NEAR {
                        trim(&mut ends[next], l - left);
                        o.take_some(line, e.point, there.point, left, back);
                    }
                    break;
                }
                trim(&mut ends[next], 0.0);
                o.take(line, e.point, there.point, back);
                left -= l;
                k = next;
            }
        }
        if at_start {
            line.reverse();
            line.extend(before);
        }
    }
}
/// `clip_start_segment_and_point`: the piece of a line, the point and the part of the piece where a length is over
fn inwards<'a>(mut p: impl Iterator<Item = &'a Pt>, mut length: f64) -> Option<(usize, V, f64)> {
    let mut last = at(*p.next()?);
    for (i, q) in p.enumerate() {
        let v = sub(at(*q), last);
        let l = len(v);
        if l > length {
            let t = length / l;
            return Some((i, add(last, times(v, t)), t));
        }
        length -= l;
        last = at(*q);
    }
    None
}

/// `connect_infill`. `spacing` and how long anchors are, or ways between two lines at most, in millimetres
pub fn join(lines: &Shape, around: &Shape, bounds: [i32; 4], spacing: f64, anchor: f32, most: f32) -> Arc<Lines> {
    let key = || {
        let mut k = Maker::new(9);
        k.shape(lines);
        k.shape(around);
        bounds.iter().for_each(|v| k.word(*v as u64));
        k.word(spacing.to_bits());
        k.float(anchor);
        k.float(most);
        k.done()
    };
    memo::known(key, Lines::bytes, || {
        let mut out = Lines::default();
        let mut all: Vec<Vec<Pt>> = lines.iter().map(|l| l.to_vec()).collect();
        let scale = |v: f64| v / 0.000001;
        join_all(&mut all, around, Bounds(bounds), scale(spacing), scale(anchor as f64), scale(most as f64));
        all.iter().filter(|l| !l.is_empty()).for_each(|l| out.lines.push(l));
        out
    })
}
/// Which line is one with others now, in `part`
fn whole(part: &mut [usize], k: usize) -> usize {
    let mut last = k;
    while part[last] != last {
        last = part[last];
    }
    part[k] = last;
    last
}
fn join_all(lines: &mut [Vec<Pt>], around: &Shape, bounds: Bounds, spacing: f64, anchor: f64, most: f64) {
    let mut net = Net::new(lines, around, bounds, spacing);
    let half = 0.5 * spacing;
    let mut part: Vec<usize> = (0..lines.len()).collect();
    let known: Vec<usize> = (0..net.ends.len()).filter(|&k| net.ends[k].outline != NONE).collect();
    let mut arcs: Vec<(usize, f64)> = known
        .iter()
        .filter(|&&k| net.open(k, false))
        .map(|&k| (k, way(net.ends[k].place, net.ends[net.ends[k].next].place, net.all(k))))
        .collect();
    sort_by(&mut arcs, |a| a.1);
    for (from, length) in arcs {
        let to = net.ends[from].next;
        if net.ends[from].used || net.ends[to].used {
            continue;
        }
        let (a, b) = (whole(&mut part, from / 2), whole(&mut part, to / 2));
        if a == b {
            continue;
        }
        if length < most {
            net.unite(lines, &mut part, (a, b), (from, to), false);
        } else if anchor > NEAR {
            net.anchor(&mut lines[a], from, to, false, anchor, half);
            net.anchor(&mut lines[b], to, from, true, anchor, half);
        }
    }
    // The ends that are left go to the nearer neighbour, or get an anchor.
    for k in known {
        let e = net.ends[k];
        if e.used {
            continue;
        }
        let all = net.all(k);
        let prev = if net.open(k, true) { way(net.ends[e.prev].place, e.place, all) } else { f64::MAX };
        let next = if net.open(k, false) { way(e.place, net.ends[e.next].place, all) } else { f64::MAX };
        let a = whole(&mut part, k / 2);
        let mut joined = false;
        for l in [min(prev, next), max(prev, next)] {
            if l == f64::MAX || l > most {
                break;
            }
            let back = l == prev;
            let to = if back { e.prev } else { e.next };
            let b = whole(&mut part, to / 2);
            if a == b {
                continue;
            }
            net.unite(lines, &mut part, (a, b), (k, to), back);
            joined = true;
            break;
        }
        if !joined && anchor > NEAR && max(e.free_prev, e.free_next) > NEAR {
            let back = e.free_prev > e.free_next;
            net.anchor(&mut lines[a], k, if back { e.prev } else { e.next }, back, anchor, half);
        }
    }
}

/// `connect_base_support`. `gap`: from line to line, in nanometres. `first`: the same in the first layer that was made
pub fn hold(lines: &Shape, around: &Shape, bounds: [i32; 4], spacing: f64, gap: f64, first: f64) -> Lines {
    let mut out = Lines::default();
    let lines: Vec<Vec<Pt>> = lines.iter().map(|l| l.to_vec()).collect();
    let spacing = spacing / 0.000001;
    let net = Net::new(&lines, around, Bounds(bounds), spacing);
    let part = (0..lines.len()).collect();
    let mut h = Hold { net, lines, part, half: 0.5 * spacing, cut: 0.5 * spacing * 0.3 };
    if h.net.ends.iter().all(|e| e.outline != NONE) {
        h.all(&mut out.lines, spacing, gap, first);
    }
    h.lines.iter().filter(|l| !l.is_empty()).for_each(|l| out.lines.push(l));
    out
}

#[derive(Clone, Copy, Default)]
struct Arch {
    /// Goes back to its own line
    own: bool,
    cost: f64,
}
struct Hold {
    net: Net,
    lines: Vec<Vec<Pt>>,
    part: Vec<usize>,
    /// Half the width of a line
    half: f64,
    /// How far a loop stays open
    cut: f64,
}
impl Hold {
    fn all(&mut self, out: &mut Shape, spacing: f64, gap: f64, first: f64) {
        let n = self.net.ends.len();
        self.overlaps(0.5 * (spacing + NEAR));
        let mut loops: Vec<Vec<Pt>> = vec![];
        // Outlines that no line touches
        let mut touched = vec![false; self.net.outlines.len()];
        self.net.ends.iter().for_each(|e| touched[e.outline] = true);
        for (o, _) in self.net.outlines.iter().zip(&touched).filter(|o| !o.1) {
            if o.all() > self.cut + 0.5 * gap {
                let mut l = o.p.clone();
                l.push(o.p[0]);
                shorter(&mut l, self.cut);
                if l.len() > 1 {
                    loops.push(l);
                }
            }
        }
        // What is left between two lines
        for k in 0..n {
            let e = self.net.ends[k];
            let next = self.net.ends[e.next];
            if !e.cut_next || !next.cut_prev {
                continue;
            }
            let x = self.net.point(k).x;
            let to = |by: f64| whole32(x as f64 + by);
            let (left, right) = if k % 2 == 0 {
                (to(self.half), to(gap - self.half))
            } else {
                (whole32(x as f64 - (gap - self.half)), whole32(x as f64 - self.half))
            };
            let all = self.net.all(k);
            let (mut start, mut end) = (e.place + e.free_next, next.place - next.free_prev);
            if start >= all {
                start -= all;
            }
            if end < 0.0 {
                end += all;
            }
            band(left, right, &self.net.outlines[e.outline], start, end, 0.5 * gap, &mut loops);
        }
        loops.iter().for_each(|l| out.push(l));
        self.extend(gap);

        // Straight on along walls that go the same way
        for k in 0..n {
            let e = self.net.ends[k];
            if e.used {
                continue;
            }
            let ends = &self.net.ends;
            let good = |free: f64, to: usize| {
                free > NEAR && self.net.point(k).x == self.net.point(to).x && !ends[to].used && to != k ^ 1
            };
            let (prev, next) = (good(e.free_prev, e.prev), good(e.free_next, e.next));
            let back = if e.cut_prev == e.cut_next { e.free_prev > e.free_next } else { !e.cut_prev && e.cut_next };
            if prev && (!next || back) {
                if !e.cut_prev || e.free_prev > 1.3 * gap {
                    self.go(k, true);
                }
            } else if next && (!e.cut_next || e.free_next > 1.3 * gap) {
                self.go(k, false);
            }
        }

        let arches = self.arches();
        let (low, high, highest) = (first * 1.3, first * 2.0, first * 3.0);
        let falling = |a: &usize, b: &usize| arches[*a].cost > arches[*b].cost;
        let mut some = vec![];
        for k in (0..n).filter(|&k| !self.net.ends[k].used) {
            let (a, b) = (arches[k * 2].cost, arches[k * 2 + 1].cost);
            let (least, most) = if a > b { (b, a) } else { (a, b) };
            if most < low || least > high || (most - least) / most < 0.25 {
                continue;
            }
            some.extend([k * 2, k * 2 + 1].into_iter().filter(|&i| arches[i].cost > low));
        }
        sort(&mut some, falling);
        for i in some {
            if !self.net.ends[i / 2].used {
                self.go(i / 2, i % 2 == 0);
            }
        }
        for k in 0..n {
            if !self.net.ends[k].used && self.apart(k, k % 2 == 1) {
                self.go(k, k % 2 == 1);
            }
        }
        for k in 0..n {
            let ends = &self.net.ends;
            let (next, prev) = (ends[k].next == k ^ 1, ends[k ^ 1].next == k);
            if prev && self.can(k, true) {
                self.go(k, true);
            }
            if next && self.can(k, false) {
                self.go(k, false);
            }
        }
        let mut some: Vec<usize> = (0..n * 2).filter(|i| self.can(i / 2, i % 2 == 0)).collect();
        sort(&mut some, falling);
        for i in some {
            let (k, back) = (i / 2, i % 2 == 0);
            if self.can(k, back) && (self.apart(k, back) || arches[i].cost > high) {
                self.go(k, back);
            }
        }
        // Long ways that nothing holds yet
        for k in 0..n {
            for back in [true, false] {
                let e = self.net.ends[k];
                let arch = arches[k * 2 + !back as usize];
                let (mut free, cut, to) =
                    if back { (e.free_prev, e.cut_prev, e.prev) } else { (e.free_next, e.cut_next, e.next) };
                if free <= NEAR || arch.cost <= if arch.own { 0.5 * gap } else { highest } {
                    continue;
                }
                let ends = &mut self.net.ends;
                let trim = |e: &mut End, prev: bool, to: f64| if prev { e.trim_prev(to) } else { e.trim_next(to) };
                if !cut {
                    trim(&mut ends[k], back, free - self.half);
                    trim(&mut ends[to], !back, 0.0);
                    free = if back { ends[k].free_prev } else { ends[k].free_next };
                }
                if free > NEAR {
                    trim(&mut ends[k], back, 0.0);
                    let mut l = vec![self.net.point(k)];
                    self.net.outlines[e.outline].take_some(&mut l, e.point, self.net.ends[to].point, free, back);
                    l.reverse();
                    shorter(&mut l, self.half);
                    if l.len() >= 2 {
                        l.reverse();
                    }
                    out.push(&l);
                }
            }
        }
    }
    /// `could_take_prev`, `could_take_next`
    fn can(&self, k: usize, back: bool) -> bool {
        let e = &self.net.ends[k];
        !e.used && if back { e.free_prev } else { e.free_next } > NEAR
    }
    /// Whether the next end belongs to another line
    fn apart(&mut self, k: usize, back: bool) -> bool {
        let e = &self.net.ends[k];
        let to = if back { e.prev } else { e.next };
        whole(&mut self.part, k / 2) != whole(&mut self.part, to / 2)
    }
    /// `take_next`: from an end along the outline to the next one, or as far as it goes
    fn go(&mut self, k: usize, back: bool) {
        let ends = &mut self.net.ends;
        let e = ends[k];
        if e.used {
            return;
        }
        let (to, cut) = if back { (e.prev, e.cut_prev) } else { (e.next, e.cut_next) };
        let (one, two) = if back { (to, k) } else { (k, to) };
        let (a, b) = (whole(&mut self.part, one / 2), whole(&mut self.part, two / 2));
        let stop = to == k || a == b || ends[to].used || to == k ^ 1;
        if !cut && stop {
            let all = self.net.outlines[e.outline].all();
            let length = if to == k { all } else { way(ends[one].place, ends[two].place, all) };
            let most = max(0.0, length - self.cut - NEAR);
            ends[one].trim_next(if back { 0.0 } else { most });
            ends[two].trim_prev(if back { most } else { 0.0 });
        }
        if cut || stop {
            self.net.anchor(&mut self.lines[if back { b } else { a }], k, to, back, 1e10, self.half);
        } else {
            self.net.unite(&mut self.lines, &mut self.part, (a, b), (one, two), false);
        }
    }

    /// `mark_boundary_segments_overlapping_infill`: takes off what a line covers all the way to the next one.
    fn overlaps(&mut self, r: f64) {
        for k in 0..self.net.ends.len() {
            let l = &self.lines[k / 2];
            let (a, b) = (at(l[0]), at(l[l.len() - 1]));
            for back in [false, true] {
                let e = self.net.ends[k];
                let (free, cut, to) =
                    if back { (e.free_prev, e.cut_prev, e.prev) } else { (e.free_next, e.cut_next, e.next) };
                let o = &self.net.outlines[e.outline];
                let far = |i: usize| {
                    let (a, b) = (o.at[e.point], o.at[i]);
                    if back {
                        way(b, a, o.all())
                    } else {
                        way(a, b, o.all())
                    }
                };
                let mut covered = true;
                if self.can(k, back) {
                    let mut i = e.point;
                    while i != self.net.ends[to].point {
                        let j = o.step(i, back);
                        if distance2(a, b, at(o.p[j])) >= r * r {
                            let out = far(i) + touched(at(o.p[i]), at(o.p[j]), a, b, r).map_or(0.0, |t| t.1);
                            if out < free {
                                covered = false;
                                break;
                            }
                        }
                        if far(j) >= free {
                            break;
                        }
                        i = j;
                    }
                    if covered && !cut {
                        let other = &mut self.net.ends[to];
                        if back {
                            other.trim_next(0.0);
                        } else {
                            other.trim_prev(0.0);
                        }
                    }
                }
                let e = &mut self.net.ends[k];
                match (covered, back) {
                    (true, true) => e.trim_prev(0.0),
                    (true, false) => e.trim_next(0.0),
                    _ => {}
                }
            }
        }
    }
    /// `base_support_extend_infill_lines`: a line goes on along a wall that is about as steep.
    fn extend(&mut self, gap: f64) {
        let (aside, least) = (whole32(gap * 0.33), whole32(gap * 0.5));
        for k in 0..self.net.ends.len() {
            let e = self.net.ends[k];
            let o = &self.net.outlines[e.outline];
            let p = o.p[e.point];
            let find = |back: bool| {
                let (to, free) = if back { (e.prev, e.free_prev) } else { (e.next, e.free_next) };
                let to = self.net.ends[to].point;
                if o.p[to].x == p.x {
                    return None;
                }
                let mut i = e.point;
                let mut j = o.step(i, back);
                while j != to && o.p[j].x.wrapping_sub(p.x).wrapping_abs() <= aside {
                    (i, j) = (j, o.step(j, back));
                }
                let up = o.p[i].y.wrapping_sub(p.y);
                let up = if k % 2 == 0 { up.wrapping_neg() } else { up };
                let (a, b) = (o.at[e.point], o.at[i]);
                let length = if back { way(b, a, o.all()) } else { way(a, b, o.all()) };
                (i != e.point && up > least && length < free).then_some((i, length))
            };
            let (next, prev) = (find(false), find(true));
            let back = prev.is_some();
            let Some((i, length)) = prev.or(next) else { continue };
            let line = &mut self.lines[k / 2];
            if k % 2 == 0 {
                line.reverse();
            }
            o.take(line, e.point, i, back);
            if k % 2 == 0 {
                line.reverse();
            }
            let ends = &mut self.net.ends;
            ends[k].point = i;
            if back {
                if e.cut_prev {
                    ends[k].free_prev -= length;
                } else {
                    let l = way(o.at[ends[e.prev].point], o.at[i], o.all());
                    ends[e.prev].free_next = l;
                    ends[k].free_prev = l;
                }
                ends[k].trim_next(0.0);
                ends[e.next].cut_prev = true;
            } else {
                ends[k].trim_prev(0.0);
                ends[e.prev].cut_next = true;
                if e.cut_next {
                    ends[k].free_next -= length;
                } else {
                    let l = way(o.at[i], o.at[ends[e.next].point], o.all());
                    ends[e.next].free_prev = l;
                    ends[k].free_next = l;
                }
            }
        }
    }
    /// `evaluate_support_arches`: how far each way along the outline goes from the straight way, backwards and forwards for each
    /// end
    fn arches(&self) -> Vec<Arch> {
        let mut all = vec![];
        let mut l = vec![];
        for (k, e) in self.net.ends.iter().enumerate() {
            for (to, free, cut, back) in
                [(e.prev, e.free_prev, e.cut_prev, true), (e.next, e.free_next, e.cut_next, false)]
            {
                let mut arch = Arch { own: to == k ^ 1, cost: 0.0 };
                if free > NEAR {
                    l.clear();
                    l.push(self.net.point(k));
                    let (o, end) = (&self.net.outlines[e.outline], self.net.ends[to].point);
                    if cut {
                        o.take_some(&mut l, e.point, end, free, back);
                    } else {
                        o.take(&mut l, e.point, end, back);
                    }
                    let (a, b) = (l[0], l[l.len() - 1]);
                    let (low, high) = (a.y.min(b.y), a.y.max(b.y));
                    for p in &l {
                        let d = max(arch.cost, distance2(at(a), at(b), at(*p)).sqrt());
                        arch.cost = max(d, p.y.wrapping_sub(high).max(low.wrapping_sub(p.y)) as f64);
                    }
                }
                all.push(arch);
            }
        }
        all
    }
}
/// `Polyline::clip_end`
pub fn shorter(l: &mut Vec<Pt>, mut by: f64) {
    while by > 0.0 {
        let Some(last) = l.pop() else { return };
        let Some(&before) = l.last() else { return };
        let v = sub(at(before), at(last));
        let l2 = dot(v, v);
        if l2 > by * by {
            let p = add(at(last), times(v, by / l2.sqrt()));
            l.push(Pt::new(whole32(p.0), whole32(p.1)));
            return;
        }
        by -= l2.sqrt();
    }
}

/// `emit_loops_in_band`: the pieces of an outline from one place to another that are between two upright lines. What leaves
/// them on one side and comes back there stays one piece.
fn band(left: i32, right: i32, o: &Outline, start: f64, end: f64, least: f64, out: &mut Vec<Vec<Pt>>) {
    let n = o.p.len();
    let find = |t: f64| o.at.partition_point(|v| *v < t);
    let (mut i, mut last) = (find(start), find(end));
    if o.at.get(i) != Some(&start) {
        i = i.saturating_sub(1);
    }
    i = if i >= n { 0 } else { i };
    last = if last >= n { 0 } else { last };
    let between = |i: usize, j: usize, k: usize, t: f64| {
        let (t1, t2) = (o.at[i], o.at[k]);
        let t = (t - t1) / (t2 - t1);
        let p = add(times(at(o.p[i]), 1.0 - t), times(at(o.p[j]), t));
        Pt::new(whole32(p.0), whole32(p.1))
    };
    // There is one more place than points: the one behind the last is that of the first.
    let from = between(i, (i + 1) % n, (i + 1) % (n + 1), start);
    let to = between(last, (last + n - 1) % n, (last + n) % (n + 1), end);

    struct Pieces<'a> {
        now: Vec<Pt>,
        /// Where it left the band last
        left_at: usize,
        least: f64,
        out: &'a mut Vec<Vec<Pt>>,
    }
    impl Pieces<'_> {
        fn done(&mut self) {
            self.now.truncate(self.left_at);
            let now = std::mem::take(&mut self.now);
            if now.is_empty() {
                return;
            }
            if let Some(l) = self.out.last_mut() {
                let (a, b) = (l[l.len() - 1], now[0]);
                let (x, y) = (a.x.wrapping_sub(b.x) as i64, a.y.wrapping_sub(b.y) as i64);
                if ((x * x + y * y) as f64) < NEAR {
                    l.extend(&now[1..]);
                    return;
                }
            }
            let length = now.windows(2).fold(0.0, |l, p| {
                let (x, y) = (p[1].x.wrapping_sub(p[0].x) as f64, p[1].y.wrapping_sub(p[0].y) as f64);
                l + (x * x + y * y).sqrt()
            });
            if length > self.least {
                self.out.push(now);
            }
        }
    }
    let mut now = Pieces { now: vec![], left_at: 0, least, out };
    let side = |p: Pt| if p.x < left { -1 } else { (p.x > right) as i32 };
    let cross = |a: Pt, b: Pt, side: i32| {
        let x = if side < 0 { left } else { right };
        let up = x.wrapping_sub(a.x) as f64 * b.y.wrapping_sub(a.y) as f64 / b.x.wrapping_sub(a.x) as f64;
        Pt::new(x, a.y.wrapping_add(whole32(up)))
    };
    let mut a = from;
    let mut was = side(a);
    if was == 0 {
        now.now.push(a);
    }
    while i != last {
        let next = if i + 1 == n { 0 } else { i + 1 };
        let b = if next == last { to } else { o.p[next] };
        let is = side(b);
        if was != 0 && is != was {
            // Comes in
            let p = cross(a, b, was);
            if now.left_at > 0 {
                if (was < 0) == (p.y.wrapping_sub(now.now[now.left_at].y) < 0) {
                    now.now.remove(now.left_at);
                } else {
                    now.done();
                    now.now.push(p);
                }
                now.left_at = 0;
            } else {
                now.now.push(p);
            }
        }
        if is != 0 && is != was {
            now.left_at = now.now.len();
            now.now.push(cross(a, b, is));
        }
        if is == 0 || is == was && now.left_at > 0 || was == 0 && now.left_at > 0 {
            now.now.push(b);
        }
        (was, a, i) = (is, b, next);
    }
    now.done();
}
