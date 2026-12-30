//! Lines along the middle of narrow areas, as wide as the areas are: `ExPolygon::medial_axis`, with `Geometry::MedialAxis` and
//! `annotate_inside_outside`

use crate::clipper::Pt;
use crate::diagram::{sides, Exact, Skeleton, NONE};
use crate::ensure::Thick;
use crate::geo::whole32;
use crate::lines::{crossing, distance2};
use crate::math::atan2;
use crate::ops::Islands;
use crate::walls::Tools;
use boostvoronoi::utils::ctypes::ulp_comparison;
use std::cmp::Ordering;
use std::f64::consts::PI;

const EPSILON: f64 = 100.0;

fn sub(a: Pt, b: Pt) -> (f64, f64) {
    (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64)
}
fn length(v: (f64, f64)) -> f64 {
    (v.0 * v.0 + v.1 * v.1).sqrt()
}
fn whole(p: (f64, f64)) -> Pt {
    Pt::new(whole32(p.0.round()), whole32(p.1.round()))
}

#[derive(Clone, Copy, PartialEq)]
enum Where {
    Unknown,
    /// Vertices on the outline. Edges that lead to it. Cells that have some of it.
    Edge,
    Inside,
    Outside,
}
use Where::{Edge, Inside, Outside, Unknown};

struct Axis<'a> {
    s: &'a Skeleton,
    d: &'a Exact,
    least: f64,
    most: f64,
}
impl Axis<'_> {
    fn cell(&self, e: u32) -> usize {
        self.s.edges[e as usize].cell as usize
    }
    fn point(&self, cell: usize) -> Option<Pt> {
        self.s.corner(&self.s.cells[cell])
    }
    /// Whether a vertex is at a point, but for rounding
    fn is_at(&self, v: u32, p: Pt) -> bool {
        let (x, y) = self.d.at(v);
        let same = |a: f64, b: i32| ulp_comparison(a, b as f64, 128) == Ordering::Equal;
        same(x, p.x) && same(y, p.y)
    }
    /// `annotate_inside_outside`, for the vertices
    fn places(&self) -> Vec<Where> {
        let s = self.s;
        let count = s.edges.len() as u32;
        let mut vertex = vec![Unknown; s.at.len()];
        let mut edge = vec![Unknown; s.edges.len()];
        let mut cell = vec![Unknown; s.cells.len()];
        fn put(all: &mut [Where], i: u32, what: Where) {
            if i != NONE {
                all[i as usize] = what;
            }
        }
        // Cells with both are on the outline.
        fn mark(c: &mut Where, new: Where) {
            *c = match (*c, new) {
                (Edge, _) | (Outside, Inside) | (Inside, Outside) => Edge,
                _ => new,
            };
        }
        for e in 0..count {
            let v = s.v0(e);
            if v != NONE {
                let side = &s.sides[s.cells[self.cell(e)].side as usize];
                let on = match self.point(self.cell(e)) {
                    Some(p) => self.is_at(v, p),
                    None => self.is_at(v, side.from) || self.is_at(v, side.to),
                };
                if on {
                    vertex[v as usize] = Edge;
                }
            }
        }
        for e in 0..count {
            let (v0, v1) = (s.v0(e), s.v1(e));
            if s.edges[e as usize].primary || v0 == NONE {
                continue;
            }
            let Some(p) = self.point(self.cell(e)).or_else(|| self.point(self.cell(e ^ 1))) else { continue };
            put(&mut vertex, if v1 == NONE || self.is_at(v0, p) { v0 } else { v1 }, Edge);
        }
        for e in 0..count {
            let (v0, v1) = (s.v0(e), s.v1(e));
            let (own, other) = (self.cell(e), self.cell(e ^ 1));
            if v1 == NONE {
                let second = !s.edges[e as usize].primary;
                edge[e as usize] = Outside;
                edge[(e ^ 1) as usize] = if second { Edge } else { Outside };
                put(&mut vertex, v0, if second { Edge } else { Outside });
                let (a, b) = if self.point(own).is_none() { (other, own) } else { (own, other) };
                mark(&mut cell[a], Outside);
                mark(&mut cell[b], if self.point(b).is_some() { Outside } else { Edge });
            } else if v0 != NONE {
                let (a, b) = if self.point(own).is_none() { (own, other) } else { (other, own) };
                if self.point(a).is_some() {
                    continue;
                }
                let on = |v: u32| vertex[v as usize] == Edge;
                let touches = on(v0) || on(v1);
                if on(v1) {
                    edge[e as usize] = Edge;
                    continue;
                }
                let side = &s.sides[s.cells[a].side as usize];
                let (v, p) = (sub(side.to, side.from), self.d.at(v1));
                let w = (p.0 - side.from.x as f64, p.1 - side.from.y as f64);
                let is = if w.0 * v.1 - w.1 * v.0 > 0.0 { Outside } else { Inside };
                let or = |touches: bool| if touches { Edge } else { is };
                vertex[v1 as usize] = is;
                edge[e as usize] = is;
                vertex[v0 as usize] = or(touches);
                edge[(e ^ 1) as usize] = or(touches);
                mark(&mut cell[a], or(touches));
                mark(&mut cell[b], or(touches && self.point(b).is_none()));
            }
        }
        // Edges between two corners take that from what is next to them.
        for e in 0..count {
            if edge[e as usize] != Unknown {
                continue;
            }
            let (a, b) = (self.cell(e), self.cell(e ^ 1));
            let mut is = if cell[a] == Unknown { cell[b] } else { cell[a] };
            if is == Unknown && s.v0(e) != NONE && vertex[s.v0(e) as usize] != Unknown {
                is = if vertex[s.v0(e) as usize] == Outside { Outside } else { Inside };
            }
            if is == Unknown {
                continue;
            }
            let of = if is == Outside { Outside } else { Inside };
            put(&mut vertex, s.v0(e), of);
            put(&mut vertex, s.v1(e), of);
            (edge[e as usize], edge[(e ^ 1) as usize]) = (of, of);
            let differs = [cell[a] != is, cell[b] != is];
            for (c, _) in [a, b].into_iter().zip(differs).filter(|(_, differs)| *differs) {
                mark(&mut cell[c], is);
            }
        }
        // The original goes on from cell to cell here, which changes edges and cells, but no more vertices.
        vertex
    }

    fn orientation(&self, cell: usize) -> f64 {
        let s = &self.s.sides[self.s.cells[cell].side as usize];
        let v = sub(s.to, s.from);
        let angle = atan2(v.1, v.0);
        if angle < 0.0 {
            2.0 * PI + angle
        } else {
            angle
        }
    }
    /// How wide it is at both ends of an edge, if that is what we look for
    fn width(&self, e: u32) -> Option<[f64; 2]> {
        let end = |v: u32| whole(self.d.at(v));
        let (a, b) = (end(self.s.v0(e)), end(self.s.v1(e)));
        let (l, r) = (self.cell(e), self.cell(e ^ 1));
        let far = |cell: usize, p: Pt| match self.point(cell) {
            Some(q) => length(sub(q, p)) * 2.0,
            None => {
                let s = &self.s.sides[self.s.cells[cell].side as usize];
                distance2(p, (s.from, s.to)).sqrt() * 2.0
            }
        };
        let (w0, w1) = (far(r, a), far(l, b));
        let tiny = w0 < EPSILON || w1 < EPSILON;
        if self.point(l).is_none() && self.point(r).is_none() {
            let angle = (self.orientation(r) - self.orientation(l)).abs();
            let angle = if angle > PI { 2.0 * PI - angle } else { angle };
            if PI - angle > PI / 8.0 && (tiny || length(sub(b, a)) >= self.least) {
                return None;
            }
        } else if tiny {
            return None;
        }
        let fits = (w0 >= self.least || w1 >= self.least) && (w0 <= self.most || w1 <= self.most);
        fits.then_some(if e % 2 == 1 { [w1, w0] } else { [w0, w1] })
    }
    /// Goes on along edges that are left, as long as there is only one of them.
    fn follow(&self, mut e: u32, left: &mut [Option<[f64; 2]>], line: &mut Thick) {
        loop {
            let twin = e ^ 1;
            let round = |e: u32| Some(self.s.around(e)).filter(|e| *e != twin && *e != NONE);
            let all = std::iter::successors(round(twin), |e| round(*e));
            let mut open = all.filter(|e| left[*e as usize / 2].is_some());
            let (next, more) = (open.next(), open.next().is_some());
            line.ends[1] |= next.is_none();
            let Some(next) = next.filter(|_| !more) else { return };
            let [a, b] = left[next as usize / 2].take().unwrap_or_default();
            line.points.push(whole(self.d.at(self.s.v1(next))));
            line.width.extend(if next % 2 == 1 { [b, a] } else { [a, b] });
            e = next;
        }
    }
    fn lines(&self) -> Vec<Thick> {
        let places = self.places();
        let s = self.s;
        let mut left: Vec<Option<[f64; 2]>> = (0..s.edges.len() as u32 / 2)
            .map(|k| {
                let e = k * 2;
                if !s.edges[e as usize].primary || s.infinite(e) {
                    return None;
                }
                let inside = |v: u32| places[v as usize] == Inside;
                (inside(s.v0(e)) || inside(s.v1(e))).then(|| self.width(e))?
            })
            .collect();
        let mut out = vec![];
        let mut back = Thick::default();
        for e in (0..s.edges.len() as u32).step_by(2) {
            let Some(width) = left[e as usize / 2].take() else { continue };
            let points = [s.v0(e), s.v1(e)].map(|v| whole(self.d.at(v))).to_vec();
            let mut line = Thick { points, width: width.to_vec(), ends: [false; 2] };
            self.follow(e, &mut left, &mut line);
            // Once one of them has an end there, the original has one for all that follow.
            back.points.clear();
            back.width.clear();
            self.follow(e ^ 1, &mut left, &mut back);
            line.points = back.points.iter().rev().chain(&line.points).copied().collect();
            line.width = back.width.iter().rev().chain(&line.width).copied().collect();
            line.ends[0] = back.ends[1];
            if line.points.first() == line.points.last() {
                line.ends = [false; 2];
            }
            out.push(line);
        }
        out
    }
}

/// `Polygon::on_boundary`
fn on_outline(p: Pt, outline: &[Pt]) -> bool {
    let mut best = (f64::MAX, p);
    let mut take = |q: Pt| {
        let d = length(sub(p, q));
        if d < best.0 {
            best = (d, q);
        }
    };
    for i in 0..outline.len() {
        let (a, b) = (outline[i], outline[(i + 1) % outline.len()]);
        take(a);
        take(b);
        let v = sub(b, a);
        let l2 = v.0 * v.0 + v.1 * v.1;
        if l2 > 0.0 {
            let w = sub(p, a);
            let t = (v.0 * w.0 + v.1 * w.1) / l2;
            if t > 0.0 && t < 1.0 {
                let on = |a: i32, v: f64| whole32((a as f64 + t * v + 0.5).floor());
                take(Pt::new(on(a.x, v.0), on(a.y, v.1)));
            }
        }
    }
    let d = sub(best.1, p);
    d.0 * d.0 + d.1 * d.1 < EPSILON * EPSILON
}
fn turn(l: &mut Thick) {
    l.points.reverse();
    l.width.reverse();
    l.ends.reverse();
}

/// Lines along the middle of one area, where it is as wide as that. False if there is no sound diagram of it at all. Then the
/// original gives other lines, which come from edges that cross each other.
pub fn axis(t: &mut Tools, island: &Islands, least: f64, most: f64) -> (Vec<Thick>, bool) {
    let Some(mut d) = Exact::new(sides(island.shape.iter())) else { return (vec![], false) };
    if !d.sound {
        let closed = t.offset2_ex(island, 200.0, -200.0);
        let Some(again) = d.again(sides(closed.shape.iter())) else { return (vec![], false) };
        d = again;
    }
    let mut all = Axis { s: &d.s, d: &d, least, most }.lines();
    let widest = all.iter().flat_map(|l| &l.width).fold(0f32, |a, b| a.max(*b as f32)) as f64;
    // Ends go on to the outline.
    let outline = island.shape.get(0);
    let near = |p: Pt| island.shape.iter().any(|o| on_outline(p, o));
    let before = all.len();
    all.retain_mut(|l| {
        let n = l.points.len();
        let (first, last) = (l.points[0], l.points[n - 1]);
        let at = |p: Pt| (p.x as f64, p.y as f64);
        let cut = |p: (f64, f64)| Pt::new(whole32(p.0), whole32(p.1));
        let meet = |a: (f64, f64), b: (f64, f64)| {
            let line = (cut(a), cut(b));
            let last = (outline[0], outline[outline.len() - 1]);
            crossing(last, line).or_else(|| outline.windows(2).find_map(|w| crossing((w[0], w[1]), line)))
        };
        let step = |from: (f64, f64), to: (f64, f64)| {
            let v = (to.0 - from.0, to.1 - from.1);
            let l2 = v.0 * v.0 + v.1 * v.1;
            let v = if l2 > 0.0 { (v.0 / l2.sqrt(), v.1 / l2.sqrt()) } else { v };
            (v.0 * most, v.1 * most)
        };
        let half = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        let mut ends = [first, last];
        if l.ends[0] && !near(first) {
            let (p, mut q) = (at(first), at(l.points[1]));
            if n == 2 {
                q = half(p, q);
            }
            let v = step(p, q);
            ends[0] = meet((p.0 - v.0, p.1 - v.1), q).unwrap_or(first);
        }
        if l.ends[1] && !near(last) {
            let (mut p, q) = (at(l.points[n - 2]), at(last));
            if n == 2 {
                p = half(p, q);
            }
            let v = step(p, q);
            ends[1] = meet(p, (q.0 + v.0, q.1 + v.1)).unwrap_or(last);
        }
        (l.points[0], l.points[n - 1]) = (ends[0], ends[1]);
        let long: f64 = l.points.windows(2).fold(0.0, |a, w| a + length(sub(w[1], w[0])));
        !((l.ends[0] || l.ends[1]) && long < widest * 2.0)
    });
    if all.len() == before {
        return (all, d.sound);
    }
    // Where short ones are gone, two others may meet.
    let mut i = 0;
    while i < all.len() {
        if all[i].ends != [true, true] {
            let mut j = i + 1;
            while j < all.len() {
                let (head, tail) = all.split_at_mut(j);
                let (line, other) = (&mut head[i], &mut tail[0]);
                let ends = |l: &Thick| (l.points[0], l.points[l.points.len() - 1]);
                let ((a, b), (c, d)) = (ends(line), ends(other));
                if b == d {
                    turn(other);
                } else if a == d {
                    turn(line);
                    turn(other);
                } else if a == c {
                    turn(line);
                } else if b != c {
                    j += 1;
                    continue;
                }
                line.points.extend(&other.points[1..]);
                line.width.extend(&other.width);
                line.ends[1] = other.ends[1];
                all.remove(j);
                j = i + 1;
            }
        }
        i += 1;
    }
    (all, d.sound)
}
