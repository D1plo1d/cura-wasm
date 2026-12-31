//! From an outline to its walls: PrusaSlicer's `WallToolPaths::generate`.

use crate::arachne::{self, Bones, Junction, Line};
use crate::beading::Strategy;
use crate::clipper::{self, Clipper, Fill, Kind, Op, Outlines, Pt};
use crate::diagram::Skeleton;
use crate::geo::*;
use crate::math::atan2;
use crate::offset::{self, Corner, End, Offset, Room};

/// Outlines one after the other
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Shape {
    pub points: Vec<Pt>,
    pub ends: Vec<u32>,
}
impl Shape {
    pub fn iter(&self) -> impl Iterator<Item = &[Pt]> {
        (0..self.ends.len()).map(|i| self.get(i))
    }
    fn range(&self, i: usize) -> std::ops::Range<usize> {
        (if i == 0 { 0 } else { self.ends[i - 1] as usize })..self.ends[i] as usize
    }
    pub fn get(&self, i: usize) -> &[Pt] {
        &self.points[self.range(i)]
    }
    pub fn end(&mut self) {
        self.ends.push(self.points.len() as u32);
    }
    pub fn push(&mut self, p: &[Pt]) {
        self.points.extend_from_slice(p);
        self.end();
    }
    pub fn of(o: &Outlines) -> Shape {
        let mut s = Shape::default();
        o.iter().for_each(|(_, p)| s.push(p));
        s
    }
}

/// What to work with, which is used again
#[derive(Default)]
pub struct Tools {
    pub clipper: Clipper,
    pub room: Room,
    pub out: Outlines,
    /// How outlines grow around corners
    pub corner: Corner,
    /// Whether sharp corners may reach out 5 times as far, and not only 3
    pub far: bool,
    /// Or only 1.2, for the ends of branches
    pub tight: bool,
    /// How far round corners may be off, or 0
    pub arc: f64,
    path: Vec<Pt>,
    last: Option<Last>,
}

/// The last outline and its skeleton. Often walls are made once with one line, to see whether anything is above, and then with
/// all of them.
struct Last {
    outline: Shape,
    small_area: f64,
    angle: f32,
    /// None if the outline has no area
    made: Option<Option<Bones>>,
}

pub struct Settings {
    pub beads: Strategy,
    /// From which area on something counts
    pub small_area: f64,
    pub filter_deviation: i32,
}

pub enum Walls {
    /// The outer wall first, and what is left inside of them
    Made(Vec<Vec<Line>>, Shape),
    /// The outline has no area.
    None,
    /// There is no sound diagram of it, however it is turned.
    Odd,
}

const RESOLUTION: C = 500_000;
const DEVIATION: C = 25_000;
const AREA_DEVIATION: C = 2_000_000;

impl Tools {
    /// What `ClipperOffset` makes of one line or outline, in `out`. `shortest`: points nearer than that count as one.
    pub fn widen(&mut self, p: &[Pt], corner: Corner, end: End, delta: f64, arc: f64, shortest: f64) {
        self.out.clear();
        // `ClipperOffset::AddPath`
        let least = shortest * shortest;
        let near = |a: Pt, b: Pt| {
            let (x, y) = ((a.x.wrapping_sub(b.x)) as f64, (a.y.wrapping_sub(b.y)) as f64);
            x * x + y * y < least
        };
        let Some(&first) = p.first() else { return };
        let mut n = p.len();
        while n > 1 && matches!(end, End::Polygon | End::Line) && near(p[n - 1], first) {
            n -= 1;
        }
        let mut path = std::mem::take(&mut self.path);
        path.clear();
        path.push(first);
        for &q in &p[1..n] {
            if !near(q, path[path.len() - 1]) {
                path.push(q);
            }
        }
        if path.len() >= 3 || end != End::Polygon {
            let of = Offset {
                points: &path,
                lines: &[offset::Line { corner, end, points: path.len() as u32 }],
                lowest: (end == End::Polygon).then_some(0),
                delta,
                miter: if self.tight {
                    1.2
                } else if self.far {
                    5.0
                } else {
                    3.0
                },
                arc,
            };
            self.clipper.clear();
            of.execute(false, &mut self.clipper, &mut self.room, &mut self.out);
        }
        self.path = path;
    }
    /// `raw_offset`, which goes through the outlines one by one. `turn`: whether those that go backwards shrink where others
    /// grow
    pub fn each_offset(&mut self, s: &Shape, delta: f32, turn: bool) -> Shape {
        let mut all = Shape::default();
        let shortest = (delta as f64 * 0.005).abs();
        for p in s.iter() {
            let forward = !turn || clipper::area(p) >= 0.0;
            self.widen(p, self.corner, End::Polygon, if forward { delta } else { -delta } as f64, self.arc, shortest);
            for (_, p) in self.out.iter() {
                let at = all.points.len();
                all.push(p);
                if !forward {
                    all.points[at..].reverse();
                }
            }
        }
        all
    }
    pub fn fill(&mut self, s: &Shape, fill: Fill) -> Shape {
        self.clipper.clear();
        s.iter().for_each(|p| {
            self.clipper.add_path(p, Kind::Subject, true);
        });
        self.clipper.execute(Op::Union, fill, fill, &mut self.out);
        Shape::of(&self.out)
    }
    /// Gives Clipper these, and a frame around them to have what is outside filled.
    pub fn frame(&mut self, raw: &Shape) {
        let c = &mut self.clipper;
        c.clear();
        raw.iter().for_each(|p| {
            c.add_path(p, Kind::Subject, true);
        });
        let [l, t, r, b] = c.bounds();
        let at = |x: i32, y: i32| Pt::new(x, y);
        let outer = [at(l - 10, b + 10), at(r + 10, b + 10), at(r + 10, t - 10), at(l - 10, t - 10)];
        c.add_path(&outer, Kind::Subject, true);
        c.reverse = true;
    }
    /// `offset`
    pub fn offset(&mut self, s: &Shape, delta: f32) -> Shape {
        let raw = self.each_offset(s, delta, true);
        if delta > 0.0 {
            return self.fill(&raw, Fill::NonZero);
        }
        self.shrunk(raw)
    }
    /// The rest of `shrink_paths`, once each outline has been made smaller
    pub fn shrunk(&mut self, raw: Shape) -> Shape {
        if raw.ends.is_empty() {
            return raw;
        }
        self.frame(&raw);
        self.clipper.execute(Op::Union, Fill::Negative, Fill::Negative, &mut self.out);
        let mut s = Shape::default();
        self.out.iter().skip(1).for_each(|(_, p)| s.push(p));
        s
    }

    /// Makes an outline fit for a Voronoi diagram, with nothing too thin and nothing that nearly touches.
    pub fn mend(&mut self, outline: &Shape, small_area: f64) -> Shape {
        let epsilon = DEVIATION / 2 - 1;
        let e = epsilon as f32;
        let s = self.offset(outline, -e);
        let s = self.offset(&s, e * 2.0);
        let s = self.offset(&s, -e);
        let mut s = simplify(&s);
        part_near_misses(&mut s, epsilon);
        let s = without_spikes(&s);
        let mut s = without_straight(&s, 0.005);
        part_near_misses(&mut s, epsilon);
        let s = without_specks(&without_spikes(&s), small_area);
        self.fill(&s, Fill::NonZero)
    }

    pub fn walls(&mut self, outline: &Shape, s: &Settings) -> Walls {
        let settings = arachne::Settings {
            beads: &s.beads,
            step: 800_000,
            filter_dist: 100_000_000,
            filter_deviation: s.filter_deviation as C,
            propagation_dist: s.beads.transition_length,
            dot: &crate::variable::dot,
        };
        let angle = s.beads.transition_angle;
        let known = |l: &Last| l.outline == *outline && l.small_area == s.small_area && l.angle == angle;
        if !self.last.as_ref().is_some_and(known) {
            let mended = self.mend(outline, s.small_area);
            let made = (mended.iter().map(area).sum::<f64>() > 0.0)
                .then(|| Skeleton::new(mended.iter()).and_then(|d| arachne::bones(&d, &settings)));
            self.last = Some(Last { outline: outline.clone(), small_area: s.small_area, angle, made });
        }
        let raw = match &self.last.as_ref().unwrap().made {
            None => return Walls::None,
            Some(bones) => bones.as_ref().and_then(|b| arachne::walls(b, &settings)),
        };
        let Some(raw) = raw else { return Walls::Odd };
        let mut lines = vec![];
        let mut inner = Shape::default();
        for inset in raw {
            let mut list = join_pieces(inset, s.beads.inner as C - 1);
            drop_specks(&mut list);
            let Some(last) = list.last() else { continue };
            if last.j[0].w == 0 {
                // Lines of no width mark where the walls end.
                for l in list.iter().filter(|l| !l.odd && l.closed) {
                    inner.points.extend(l.j.iter().map(|j| j.p));
                    inner.end();
                }
                continue;
            }
            list.iter_mut().for_each(thin_out);
            lines.push(list);
        }
        Walls::Made(lines, self.fill(&inner, Fill::EvenOdd))
    }
}

/// `simplify`: leaves out corners that hardly matter.
fn simplify(s: &Shape) -> Shape {
    const SMALLEST: C = RESOLUTION * RESOLUTION;
    const ALLOWED: C = DEVIATION * DEVIATION;
    let mut out = Shape::default();
    for p in s.iter() {
        let n = p.len();
        if n < 3 {
            continue;
        }
        if n == 3 {
            out.push(p);
            continue;
        }
        let start = out.points.len();
        let mut previous = p[n - 1];
        let mut before = p[n - 2];
        // Twice the area between the origin and what was left out
        let twice = |a: Pt, b: Pt| a.x as C * b.y as C - a.y as C * b.x as C;
        let mut removed = twice(previous, p[0]);
        for i in 0..n {
            let mut current = p[i];
            let next = if i + 1 < n {
                p[i + 1]
            } else if out.points.len() - start > 1 {
                out.points[start]
            } else {
                p[0]
            };
            let more = twice(current, next);
            let closing = twice(next, previous);
            removed += more;
            let len2 = dist2(current, previous);
            if len2 < 25_000_000 {
                continue;
            }
            let area = (removed + closing) as f64;
            let base = dist2(next, previous);
            if base == 0 {
                continue;
            }
            let height = whole64(area * area / base as f64);
            if height <= 25_000_000 && on_line(current, previous, next).1.sqrt() <= 5000.0 {
                continue;
            }
            if len2 < SMALLEST && height <= ALLOWED {
                if dist2(current, next) <= 4 * SMALLEST {
                    continue;
                }
                // Where the next side is long, the corner moves, so that the direction of both sides stays.
                if let Some(x) = crossing((before, previous), (current, next)) {
                    if on_line(x, previous, current).1 <= ALLOWED as f64
                        && dist2(x, previous) <= SMALLEST
                        && dist2(x, next) <= SMALLEST
                    {
                        current = x;
                        if out.points.len() > start {
                            out.points.pop();
                            previous = before;
                        }
                    }
                }
            }
            removed = more;
            before = previous;
            previous = current;
            out.points.push(current);
        }
        if out.points.len() - start < 3 {
            out.points.truncate(start);
        } else {
            out.end();
        }
    }
    out
}

/// `fixSelfIntersections`: moves corners away from sides they almost touch. It also has Clipper take out where outlines cross
/// themselves, but throws the result away.
fn part_near_misses(s: &mut Shape, epsilon: C) {
    let half = (epsilon + 1) / 2;
    let mut grid: Cells<(u32, u32, u32)> = Cells::new(2_000_000);
    for i in 0..s.ends.len() {
        let r = s.range(i);
        for k in r.clone() {
            let next = if k + 1 == r.end { r.start } else { k + 1 };
            grid.insert_line(s.points[k], s.points[next], (i as u32, k as u32, next as u32));
        }
    }
    grid.done();
    let mut close: Vec<(u32, u32, u32)> = vec![];
    for i in 0..s.ends.len() {
        let r = s.range(i);
        for k in r.clone() {
            close.clear();
            let p = s.points[k];
            let points = &s.points;
            // Those that are far away from it now stay so unless something else moves it.
            let mut any = false;
            grid.near(p, epsilon, |t| {
                let (a, b) = (points[t.1 as usize], points[t.2 as usize]);
                if t.0 as usize == i && (k == t.1 as usize || k == t.2 as usize) {
                    return true;
                }
                let r = half as i32;
                let out = |p: i32, a: i32, b: i32| p < a.min(b) - r || p > a.max(b) + r;
                any |= !out(p.x, a.x, b.x) && !out(p.y, a.y, b.y);
                close.push(t);
                true
            });
            if !any {
                continue;
            }
            for &(_, a, b) in &close {
                let (a, b, p) = (s.points[a as usize], s.points[b as usize], s.points[k]);
                if half * half >= dist2(p, on_segment(p, a, b)) {
                    let other = s.points[if k + 1 == r.end { r.start } else { k + 1 }];
                    let v = if sub(b, a).cross(sub(other, a)) > 0 { sub(b, a) } else { sub(a, b) };
                    let len = v.len();
                    if len == 0 {
                        continue;
                    }
                    s.points[k] = add(p, v.left().mul((half - 2).max(2), len));
                }
            }
        }
    }
}

/// `removeDegenerateVerts`: takes out where an outline goes back the way it came.
fn without_spikes(s: &Shape) -> Shape {
    let back = |a: Pt, b: Pt, c: Pt| {
        let (v, w) = (sub(b, a), sub(c, b));
        let dot = v.dot(w);
        dot <= 0 && dot == -v.len() * w.len()
    };
    let mut out = Shape::default();
    for p in s.iter() {
        let (n, start) = (p.len(), out.points.len());
        let mut changed = false;
        for i in 0..n {
            let kept = out.points.len() - start;
            if i + 1 == n && kept == 0 {
                break;
            }
            let last = if kept == 0 { p[n - 1] } else { out.points[out.points.len() - 1] };
            let next = if i + 1 == n { out.points[start] } else { p[i + 1] };
            if back(last, p[i], next) {
                changed = true;
                while out.points.len() - start > 1 {
                    let m = out.points.len();
                    if !back(out.points[m - 2], out.points[m - 1], next) {
                        break;
                    }
                    out.points.pop();
                }
            } else {
                out.points.push(p[i]);
            }
        }
        if !changed {
            out.points.truncate(start);
            out.push(p);
        } else if out.points.len() - start > 2 {
            out.end();
        } else {
            out.points.truncate(start);
        }
    }
    out
}

/// Whether two sides go nearly straight on, or back: `getAngleLeft`, but for an angle that is far from it without `atan2`
fn straight(a: Pt, b: Pt, c: Pt, most: f64) -> bool {
    use std::f64::consts::PI;
    let (ba, bc) = (sub(a, b), sub(c, b));
    let (dot, det) = (ba.dot(bc), ba.cross(bc));
    if det == 0 {
        return true;
    }
    let (dot, det) = (dot as f64, det as f64);
    if det.abs() > dot.abs() * most * 1.1 {
        return false;
    }
    let angle = -atan2(det, dot) as f32;
    let mut angle = if angle >= 0.0 { angle } else { (PI * 2.0 + angle as f64) as f32 };
    if angle >= PI as f32 {
        angle -= PI as f32;
    }
    !(angle as f64 > most && (angle as f64) < PI - most)
}

/// `removeColinearEdges`
fn without_straight(s: &Shape, most: f64) -> Shape {
    let mut out = Shape::default();
    let mut path: Vec<Pt> = vec![];
    let mut new: Vec<Pt> = vec![];
    let (mut look, mut skip): (Vec<bool>, Vec<bool>) = (vec![], vec![]);
    for p in s.iter() {
        path.clear();
        path.extend_from_slice(p);
        'all: loop {
            let mut gone = 0;
            look.clear();
            look.resize(path.len(), true);
            let mut go = true;
            while go {
                go = false;
                let n = path.len();
                if n <= 3 {
                    break 'all;
                }
                skip.clear();
                skip.resize(n, false);
                new.clear();
                let mut i = 0;
                while i < n {
                    if !look[i] {
                        new.push(path[i]);
                        i += 1;
                        continue;
                    }
                    if i == n - 1 && skip[0] {
                        skip[new.len()] = true;
                        go = true;
                        new.push(path[i]);
                        break;
                    }
                    let next = path[(i + 1) % n];
                    if !straight(path[(i + n - 1) % n], path[i], next, most) {
                        new.push(path[i]);
                    } else if i != n - 1 {
                        skip[new.len()] = true;
                        go = true;
                        new.push(next);
                        i += 1;
                    }
                    i += 1;
                }
                gone += n - new.len();
                std::mem::swap(&mut path, &mut new);
                std::mem::swap(&mut look, &mut skip);
            }
            if gone == 0 {
                break;
            }
        }
        if path.len() >= 3 {
            out.push(&path);
        }
    }
    out
}

/// `removeSmallAreas`, with holes if they are in something that goes
fn without_specks(s: &Shape, min: f64) -> Shape {
    // Those that go are at the end.
    let mut order: Vec<usize> = (0..s.ends.len()).collect();
    let mut end = order.len();
    let mut holes = vec![];
    let mut i = 0;
    while i < end {
        let area = clipper::area(s.get(order[i]));
        if area.abs() < min {
            if area >= 0.0 {
                end -= 1;
                if i < end {
                    order.swap(i, end);
                    continue;
                }
                break;
            }
            holes.push(order[i]);
        }
        i += 1;
    }
    let gone = end;
    for &h in holes.iter().rev() {
        let first = s.get(h)[0];
        if order[gone..].iter().any(|&o| clipper::point_in(first, s.get(o)) != 0) {
            // It is the last one that goes in the original, whichever that is.
            end -= 1;
        }
    }
    let mut out = Shape::default();
    order[..end].iter().for_each(|&i| out.push(s.get(i)));
    out
}

/// `stitchToolPaths`: joins pieces whose ends meet. Lines first, then loops.
fn join_pieces(lines: Vec<Line>, max: C) -> Vec<Line> {
    const SNAP: C = 10_000;
    if lines.is_empty() {
        return lines;
    }
    let (mut open, mut closed): (Vec<Line>, Vec<Line>) = (vec![], vec![]);
    let mut grid: Cells<(Pt, u32, bool)> = Cells::new(max);
    for (i, l) in lines.iter().enumerate() {
        let last = l.j.len() - 1;
        grid.insert(l.j[0].p, (l.j[0].p, i as u32, true));
        grid.insert(l.j[last].p, (l.j[last].p, i as u32, last == 0));
    }
    grid.done();
    let mut used = vec![false; lines.len()];
    for i in 0..lines.len() {
        if std::mem::replace(&mut used[i], true) {
            continue;
        }
        let odd = lines[i].odd;
        let mut chain = lines[i].j.clone();
        let mut close = false;
        // Whether a ring is better than going on
        let mut ring = odd;
        for reverse in [false, true] {
            if reverse {
                chain.reverse();
            }
            let mut len: C = chain.windows(2).map(|w| dist(w[0].p, w[1].p)).sum();
            loop {
                let (from, start) = (chain[chain.len() - 1].p, chain[0].p);
                let mut best: Option<(C, u32, bool, Pt)> = None;
                grid.near(from, max, |(p, k, first)| {
                    let mut d = dist(p, from);
                    if d > max {
                        return true;
                    }
                    let mut closing = false;
                    if dist2(p, start) < SNAP * SNAP {
                        if len + d < 3 * max || chain.len() <= 2 {
                            return true;
                        }
                        closing = true;
                        d += if ring { -SNAP } else { SNAP };
                    } else if used[k as usize] {
                        return true;
                    }
                    let other = lines[k as usize].odd;
                    // Only what is odd may be turned round.
                    if (!other && first == reverse) || other != odd {
                        return true;
                    }
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, k, first, p));
                        close = closing;
                    }
                    d >= SNAP
                });
                let Some((_, k, first, p)) = best.filter(|_| !close) else {
                    break;
                };
                let old = chain.len();
                let l = &lines[k as usize].j;
                let skip = (dist(from, p) < SNAP) as usize;
                if first {
                    chain.extend_from_slice(&l[skip..]);
                } else {
                    chain.extend(l.iter().rev().skip(skip));
                }
                for i in old..chain.len() {
                    len += dist(chain[i - 1].p, chain[i].p);
                }
                used[k as usize] = true;
                ring &= !lines[k as usize].odd;
            }
            if close {
                if reverse {
                    chain.reverse();
                }
                break;
            }
        }
        if close {
            let (a, b) = (chain[0], chain[chain.len() - 1]);
            if a.p != b.p && (dist2(a.p, b.p) as f64).sqrt() < max as f64 {
                chain.push(a);
            }
        } else if !odd {
            chain.reverse();
        }
        let l = Line { j: chain, closed: close, ..lines[i] };
        if close { &mut closed } else { &mut open }.push(l);
    }
    open.append(&mut closed);
    open
}

/// `removeSmallLines`: specks in the middle. The last line takes the place of each.
fn drop_specks(list: &mut Vec<Line>) {
    let mut i = 0;
    while i < list.len() {
        let l = &list[i];
        if l.odd && !l.closed {
            let min = l.j.iter().map(|j| j.w).min().unwrap_or(i32::MAX) as C / 2;
            let mut last = l.j[l.j.len() - 1].p;
            let mut len = 0;
            let short = l.j.iter().all(|j| {
                len += dist(last, j.p);
                last = j.p;
                len < min
            });
            if short {
                list.swap_remove(i);
                continue;
            }
        }
        i += 1;
    }
}

/// `calculateExtrusionAreaDeviationError`
fn area_deviation(a: &Junction, b: &Junction, c: &Junction) -> C {
    let (ab, bc) = (dist(a.p, b.p), dist(b.p, c.p));
    let diff = (b.w - a.w).abs().max((c.w - b.w).abs());
    if diff > 1 {
        let (wab, wbc) = (((a.w + b.w) / 2) as C, ((b.w + c.w) / 2) as C);
        let mean = (ab * wab + bc * wbc) / (ab + bc);
        ((wab * ab + wbc * bc) - mean * dist(a.p, c.p)).abs()
    } else {
        diff as C * ab.min(bc)
    }
}

/// `ExtrusionLine::simplify`
fn thin_out(l: &mut Line) {
    const SMALLEST: C = RESOLUTION * RESOLUTION;
    const ALLOWED: C = DEVIATION * DEVIATION;
    let j = &l.j;
    let n = j.len();
    if n <= if l.closed { 3 } else { 2 } {
        return;
    }
    let mut new: Vec<Junction> = Vec::with_capacity(n);
    new.push(j[0]);
    let mut previous = j[0];
    let mut before = if l.closed { j[n - 2] } else { j[0] };
    let twice = |a: Pt, b: Pt| a.x as C * b.y as C - a.y as C * b.x as C;
    let mut removed = twice(previous.p, j[1].p);
    for i in 1..n - !l.closed as usize {
        let current = if i + 1 == n { new[0] } else { j[i] };
        if l.closed && new.len() + (n - i) <= 3 {
            new.push(current);
            continue;
        }
        let over = l.closed && i + 2 >= n && i + 2 - n < new.len();
        let next = if over { new[i + 2 - n] } else { j[i + 1] };
        let more = twice(current.p, next.p);
        let closing = twice(next.p, previous.p);
        removed += more;
        let len2 = dist2(current.p, previous.p);
        if len2 < DEVIATION {
            continue;
        }
        let area = (removed + closing) as f64;
        let base = dist2(next.p, previous.p);
        if base == 0 {
            continue;
        }
        let height = whole64(area * area / base as f64);
        if height <= 1000
            && on_line(current.p, previous.p, next.p).1.sqrt() <= 0.001 / 0.000001
            && area_deviation(&previous, &current, &next) <= AREA_DEVIATION
        {
            continue;
        }
        let mut add = current;
        if len2 < SMALLEST && height <= ALLOWED {
            if dist2(current.p, next.p) <= 4 * SMALLEST {
                continue;
            }
            let far = |a: Pt, b: Pt| {
                let v = sub(a, b);
                v.x.abs() > SMALLEST || v.y.abs() > SMALLEST || v.len2() > SMALLEST
            };
            if let Some(x) = crossing((before.p, previous.p), (current.p, next.p)) {
                if on_line(x, previous.p, current.p).1 <= ALLOWED as f64 && !far(x, previous.p) && !far(x, current.p) {
                    add = Junction { p: x, ..current };
                    if new.pop().is_some() {
                        previous = before;
                    }
                }
            }
        }
        removed = more;
        before = previous;
        previous = add;
        new.push(add);
    }
    if l.closed {
        new[0].p = new[new.len() - 1].p;
    } else {
        new.push(j[n - 1]);
    }
    l.j = new;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walls(outline: &[&[(i32, i32)]], count: i32) -> (Vec<Vec<Line>>, Shape) {
        let mut s = Shape::default();
        for p in outline {
            s.push(&p.iter().map(|&(x, y)| Pt::new(x * 1000, y * 1000)).collect::<Vec<_>>());
        }
        let beads = Strategy {
            outer: 407_000,
            inner: 407_000,
            transition_length: 400_000,
            distribution_radius: 1,
            min_feature: 100_000,
            min_bead: 340_000,
            outer_inset: 0,
            max: 2 * count,
            transition_angle: 10f32.to_radians(),
            split_middle: 0.51,
            add_middle: 0.75,
            min_variable_ratio: 0.5,
        };
        let settings = Settings { beads, small_area: 4e10, filter_deviation: 100_000 };
        match Tools::default().walls(&s, &settings) {
            Walls::Made(lines, inner) => (lines, inner),
            Walls::None => (vec![], Shape::default()),
            Walls::Odd => panic!("no sound diagram"),
        }
    }

    #[test]
    fn square() {
        let (lines, inner) = walls(&[&[(0, 0), (20000, 0), (20000, 20000), (0, 20000)]], 2);
        assert_eq!(lines.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
        assert!(lines.iter().flatten().all(|l| l.closed && !l.odd && l.j.iter().all(|j| (j.w - 407_000).abs() < 2)));
        let side = 20_000_000.0 - 4.0 * 407_000.0;
        assert!((inner.iter().map(area).sum::<f64>() / (side * side) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn thin_wall_and_specks() {
        // One line down the middle, as wide as the wall
        let (lines, inner) = walls(&[&[(0, 0), (20000, 0), (20000, 500), (0, 500)]], 2);
        assert!(lines[0].iter().any(|l| l.odd && l.j.iter().any(|j| (j.w - 500_000).abs() < 1000)));
        assert!(inner.ends.is_empty());
        assert!(walls(&[&[(0, 0), (30, 0), (30, 30), (0, 30)]], 2).0.is_empty());
        assert!(walls(&[], 2).0.is_empty());
    }

    #[test]
    fn hole() {
        let hole: &[(i32, i32)] = &[(5000, 5000), (5000, 15000), (15000, 15000), (15000, 5000)];
        let (lines, inner) = walls(&[&[(0, 0), (20000, 0), (20000, 20000), (0, 20000)], hole], 3);
        assert_eq!(lines.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 2]);
        assert_eq!(inner.ends.len(), 2);
    }
}
