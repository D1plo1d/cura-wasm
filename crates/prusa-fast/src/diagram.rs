//! The Voronoi diagram of an outline, and whether it is sound: PrusaSlicer's `Geometry/Voronoi.cpp` and `VoronoiUtilsCgal.cpp`

use crate::clipper::Pt;
use crate::geo::{sub, whole32};
use crate::math::{cos, sin};
use crate::walls::Shape;
use boostvoronoi::builder::Events;
use boostvoronoi::prelude::{Builder, Diagram, SourceCategory, Vertex};
use smallvec::SmallVec;
use std::f64::consts::PI;

pub const NONE: u32 = u32::MAX;

/// A side of the outline
#[derive(Clone, Copy)]
pub struct Side {
    pub from: Pt,
    pub to: Pt,
    pub prev: u32,
    pub next: u32,
}

#[derive(Clone, Copy)]
pub struct Edge {
    pub v0: u32,
    pub next: u32,
    pub prev: u32,
    pub cell: u32,
    pub linear: bool,
    pub primary: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    From,
    To,
    Side,
}
#[derive(Clone, Copy)]
pub struct Cell {
    pub source: Source,
    pub side: u32,
    pub edge: u32,
    /// The first and the last edge inside the outline, if it is there
    pub start: u32,
    pub end: u32,
}

/// The two halves of an edge have the numbers 2n and 2n+1.
pub struct Skeleton {
    pub sides: Vec<Side>,
    pub edges: Vec<Edge>,
    pub cells: Vec<Cell>,
    /// An edge out of each
    pub first: Vec<u32>,
    /// On whole units
    pub at: Vec<Pt>,
}

/// A direction, and by how much its end may be off
#[derive(Clone, Copy)]
struct Way {
    x: f64,
    y: f64,
    off: f64,
}
impl Way {
    fn len(self) -> f64 {
        self.x.abs() + self.y.abs()
    }
    /// On which side of this another way is: 1 left, -1 right, 0 if rounding decides. Never says straight on or back.
    #[inline(always)]
    fn side(self, o: Way) -> i8 {
        let s = self.x * o.y - self.y * o.x;
        let doubt = self.off * (o.len() + o.off) + o.off * self.len() + self.len() * o.len() * 1e-15;
        (s > doubt) as i8 - (s < -doubt) as i8
    }
}

/// `in_order` where some of them may not be known (0): true if it holds whatever they are
const fn surely_in_order(ab: i8, ac: i8, bc: i8) -> bool {
    let mut k = 0;
    while k < 27 {
        let (a, b, c) = (k % 3 - 1, k / 3 % 3 - 1, k / 9 - 1);
        let could = (ab == 0 || ab == a) && (ac == 0 || ac == b) && (bc == 0 || bc == c);
        if could && !in_order(a, b, c) {
            return false;
        }
        k += 1;
    }
    true
}
/// By 9 ab + 3 ac + bc, counted from -1
const SURE: [bool; 27] = {
    let mut t = [false; 27];
    let mut k = 0;
    while k < 27 {
        t[k] = surely_in_order(k as i8 / 9 - 1, k as i8 / 3 % 3 - 1, k as i8 % 3 - 1);
        k += 1;
    }
    t
};

/// `check_if_three_edges_are_ccw`, from where the third is seen from the first two and the second from the first
const fn in_order(ab: i8, ac: i8, bc: i8) -> bool {
    match ab {
        0 => ac == -1,
        1 => ac != 1 || bc != -1,
        _ => ac == -1 || bc == 1,
    }
}

impl Skeleton {
    pub fn half(e: u32) -> u32 {
        e ^ 1
    }
    #[inline(always)]
    pub fn v0(&self, e: u32) -> u32 {
        self.edges[e as usize].v0
    }
    #[inline(always)]
    pub fn v1(&self, e: u32) -> u32 {
        self.edges[(e ^ 1) as usize].v0
    }
    #[inline(always)]
    pub fn infinite(&self, e: u32) -> bool {
        self.v0(e) == NONE || self.v1(e) == NONE
    }
    /// The next edge out of the vertex where this one begins
    pub fn around(&self, e: u32) -> u32 {
        match self.edges[e as usize].prev {
            NONE => NONE,
            e => e ^ 1,
        }
    }
    /// The corner that a cell belongs to
    pub fn corner(&self, c: &Cell) -> Option<Pt> {
        let s = &self.sides[c.side as usize];
        match c.source {
            Source::From => Some(s.from),
            Source::To => Some(s.to),
            Source::Side => None,
        }
    }

    /// The last one there is, even if none is sound however the outline is turned
    pub fn any(outline: &Shape) -> Option<Skeleton> {
        Skeleton::new(outline.iter()).or_else(|| Exact::new(sides(outline.iter())).map(|e| e.s))
    }
    /// None if there is no sound one
    pub fn new<'a>(outline: impl Iterator<Item = &'a [Pt]>) -> Option<Skeleton> {
        let sides = sides(outline);
        let (mut s, spots, mut events) = Skeleton::make(&sides, false)?;
        let mut exact = |v: u32| spots.exact(&mut events, v);
        let linked = |s: &Skeleton| s.edges.iter().all(|e| e.next != NONE && e.prev != NONE);
        if linked(&s)
            && s.edges_fine(&spots)
            && s.ranges()
            && s.sides_fine(&spots, &mut exact)
            && s.flat(&spots, &mut exact)
        {
            return Some(s);
        }
        Exact::new(sides).filter(|e| e.sound).map(|e| e.s).filter(linked)
    }
    fn make(sides: &[Side], exact: bool) -> Option<(Skeleton, Spots, Events<i32>)> {
        let input = sides.iter().map(|s| [s.from.x, s.from.y, s.to.x, s.to.y]);
        let b = Builder::<i32>::default();
        let (d, events) = if exact { b.as_boost() } else { b }.with_segments(input).ok()?.build_quick().ok()?;
        let none = |v: Option<u32>| v.unwrap_or(NONE);
        let edges: Vec<Edge> = d
            .edges()
            .iter()
            .map(|e| Edge {
                v0: none(e.vertex0().map(|v| v.u32())),
                next: none(e.next().ok().map(|v| v.u32())),
                prev: none(e.prev().ok().map(|v| v.u32())),
                cell: none(e.cell().ok().map(|v| v.u32())),
                linear: e.is_linear(),
                primary: e.is_primary(),
            })
            .collect();
        let cells = d.cells().iter().map(|c| Cell {
            source: match c.source_category() {
                SourceCategory::SegmentStart => Source::From,
                SourceCategory::SegmentEnd => Source::To,
                _ => Source::Side,
            },
            side: c.source_index().u32(),
            edge: none(c.get_incident_edge().map(|e| e.u32())),
            start: NONE,
            end: NONE,
        });
        let spot = |v: &Vertex| Spot {
            x: v.x(),
            y: v.y(),
            off: v.error(),
            edge: none(v.get_incident_edge().ok().map(|e| e.u32())),
        };
        let spots: Vec<Spot> = d.vertices().iter().map(spot).collect();
        let at = spots.iter().map(|v| fit(v.x, v.y)).collect();
        let first = spots.iter().map(|v| v.edge).collect();
        let s = Skeleton { cells: cells.collect(), sides: sides.to_vec(), edges, first, at };
        if s.edges.iter().any(|e| e.cell == NONE) || spots.iter().any(|v| v.edge == NONE) {
            return None;
        }
        Some((s, Spots { all: spots, d: Some(d) }, events))
    }

    /// `detect_known_voronoi_edge_issues`
    fn edges_fine(&self, spots: &Spots) -> bool {
        let of_side = |e: &Edge| self.cells[e.cell as usize].source == Source::Side;
        let sound = |v: u32| spots.all[v as usize].x.is_finite() && spots.all[v as usize].y.is_finite();
        self.edges.chunks_exact(2).all(|p| {
            p[0].v0 == NONE
                || p[1].v0 == NONE
                || sound(p[0].v0) && sound(p[1].v0) && (p[0].linear || !of_side(&p[0]) || !of_side(&p[1]))
        })
    }

    /// `compute_segment_cell_range`: where the cells of sides start and end. False if one of them does not.
    fn ranges(&mut self) -> bool {
        let mut all = true;
        for k in 0..self.cells.len() {
            let c = self.cells[k];
            if c.edge == NONE || c.source != Source::Side {
                continue;
            }
            let s = self.sides[c.side as usize];
            let (mut start, mut end) = (NONE, NONE);
            let (mut possible, mut after, mut early) = (false, false, false);
            let mut e = c.edge;
            for step in 0.. {
                if !self.infinite(e) {
                    if self.at[self.v0(e) as usize] == s.to && !after {
                        start = e;
                        possible = true;
                    } else if possible {
                        after = true;
                    }
                    if self.at[self.v1(e) as usize] == s.from && (end == NONE || early) {
                        early = !after;
                        end = e;
                    }
                }
                e = self.edges[e as usize].next;
                if step > self.edges.len() {
                    e = NONE;
                }
                if e == c.edge || e == NONE {
                    break;
                }
            }
            if e == NONE {
                start = NONE;
            }
            if start == NONE || end == NONE || start == end {
                (start, end) = (NONE, NONE);
                all = false;
            }
            (self.cells[k].start, self.cells[k].end) = (start, end);
        }
        all
    }
    /// `detect_known_voronoi_cell_issues`, once the ranges are known
    fn sides_fine(&self, spots: &Spots, exact: &mut impl FnMut(u32) -> (f64, f64)) -> bool {
        for c in self.cells.iter().filter(|c| c.start != NONE) {
            let (start, end) = (c.start, c.end);
            let s = self.sides[c.side as usize];
            let v = sub(s.to, s.from);
            let (vx, vy) = (v.x as f64, v.y as f64);
            let mut e = start;
            let mut steps = 0;
            while e != end {
                steps += 1;
                if e == NONE || self.infinite(e) || steps > self.edges.len() {
                    return false;
                }
                // Nothing may be on the other side of the outline.
                let v1 = self.v1(e);
                let p = &spots.all[v1 as usize];
                let cross = |x: f64, y: f64| vx * (y - s.from.y as f64) - vy * (x - s.from.x as f64);
                let c = cross(p.x, p.y);
                if c < p.off * (vx.abs() + vy.abs()) * 1.01 {
                    let (x, y) = exact(v1);
                    if cross(x, y) < 0.0 {
                        return false;
                    }
                }
                e = self.edges[e as usize].next;
            }
        }
        true
    }

    /// `is_voronoi_diagram_planar_angle`: whether the edges out of each vertex are in order
    fn flat(&self, spots: &Spots, exact: &mut impl FnMut(u32) -> (f64, f64)) -> bool {
        let mut around: SmallVec<[(u32, Way); 8]> = SmallVec::new();
        for v in &spots.all {
            let first = v.edge;
            around.clear();
            let mut e = first;
            for step in 0.. {
                if !self.infinite(e) {
                    around.push((e, self.way(e, spots)));
                }
                e = self.around(e);
                if e == first {
                    break;
                }
                if e == NONE || step > self.edges.len() {
                    return false;
                }
            }
            let n = around.len();
            if n < 3 {
                continue;
            }
            let sure = |ab: i8, ac: i8, bc: i8| SURE[(9 * ab + 3 * ac + bc + 13) as usize];
            if n == 3 {
                let [a, b, c] = [around[0].1, around[1].1, around[2].1];
                let (ab, ac, bc) = (a.side(b), a.side(c), b.side(c));
                if sure(ab, ac, bc) && sure(-ac, -bc, ab) && sure(bc, -ab, -ac) {
                    continue;
                }
            }
            for i in 0..n {
                let [a, b, c] = [around[(i + n - 1) % n], around[i], around[(i + 1) % n]];
                if sure(a.1.side(b.1), a.1.side(c.1), b.1.side(c.1)) {
                    continue;
                }
                let mut tell = |a: u32, b: u32| self.side_exactly(a, b, exact);
                let ab = tell(a.0, b.0);
                let ac = tell(a.0, c.0);
                let bc = if ab == 0 { 0 } else { tell(b.0, c.0) };
                if !in_order(ab, ac, bc) {
                    return false;
                }
            }
        }
        true
    }

    /// The corner and the side that a curved edge is between
    fn between(&self, e: u32) -> Option<(Pt, Side)> {
        let of = |e: u32| self.cells[self.edges[e as usize].cell as usize];
        let (l, r) = (of(e), of(Self::half(e)));
        let (point, side) = if l.source != Source::Side { (l, r) } else { (r, l) };
        Some((self.corner(&point)?, self.sides[side.side as usize]))
    }

    /// Which way an edge leaves its first vertex
    fn way(&self, e: u32, spots: &Spots) -> Way {
        let (p, q) = (&spots.all[self.v0(e) as usize], &spots.all[self.v1(e) as usize]);
        let near = |v: f64| v.abs() * 4e-16;
        let round = near(p.x) + near(p.y) + near(q.x) + near(q.y);
        let lost = Way { x: 0.0, y: 0.0, off: 1e300 };
        let line = Way { x: q.x - p.x, y: q.y - p.y, off: p.off + q.off + round };
        if self.edges[e as usize].linear {
            return line;
        }
        let Some((f, s)) = self.between(e) else { return lost };
        // At right angles to the line from the corner to the foot of the plumb line on the side, on the side where the edge
        // goes on
        let f = (f.x as f64, f.y as f64);
        let focus = Way { x: f.0 - p.x, y: f.1 - p.y, off: p.off + round + near(f.0) + near(f.1) };
        let turn = line.side(focus);
        if turn == 0 {
            return lost;
        }
        let (ux, uy) = (s.from.x as f64, s.from.y as f64);
        let (dx, dy) = (s.to.x as f64 - ux, s.to.y as f64 - uy);
        let (px, py) = (p.x - ux, p.y - uy);
        let t = (dx * px + dy * py) / (dx * dx + dy * dy);
        let (x, y) = ((f.0 - ux) - dx * t, (f.1 - uy) - dy * t);
        let off = p.off + round + (px.abs() + py.abs() + (f.0 - ux).abs() + (f.1 - uy).abs()) * 2e-15;
        // The side of the focus the other way round, as the original has it
        if turn > 0 {
            Way { x: y, y: -x, off }
        } else {
            Way { x: -y, y: x, off }
        }
    }

    /// `orientation_of_two_edges`
    #[cold]
    fn side_exactly(&self, a: u32, b: u32, exact: &mut impl FnMut(u32) -> (f64, f64)) -> i8 {
        let sure = self.side_as::<Twice>(a, b, exact);
        sure.or_else(|| self.side_as::<Sum>(a, b, exact)).unwrap_or(0)
    }
    fn side_as<N: Number>(&self, a: u32, b: u32, exact: &mut impl FnMut(u32) -> (f64, f64)) -> Option<i8> {
        let mut way = |e: u32| {
            let (p, q) = (exact(self.v0(e)), exact(self.v1(e)));
            if self.edges[e as usize].linear {
                return Some(between::<N>(p, q));
            }
            let Some((f, s)) = self.between(e) else { return Some(between(p, q)) };
            let of = |p: Pt| (p.x as f64, p.y as f64);
            let (f, u, v) = (of(f), of(s.from), of(s.to));
            let turn = cross(&between::<N>(p, q), &between(p, f)).sign()?;
            let (d, fu, pu) = (between::<N>(u, v), between::<N>(u, f), between::<N>(u, p));
            let l = d[0].by(&d[0]).and(&d[1].by(&d[1]));
            let s = d[0].by(&pu[0]).and(&d[1].by(&pu[1]));
            let (x, y) = (fu[0].by(&l).and(&d[0].by(&s).negative()), fu[1].by(&l).and(&d[1].by(&s).negative()));
            Some(if turn >= 0 { [y, x.negative()] } else { [y.negative(), x] })
        };
        let (a, b) = (way(a)?, way(b)?);
        cross(&a, &b).sign()
    }
}
/// The diagram with all vertices as Boost has them, to the last digit. Where that gives something odd, the original turns the
/// outline a little and tries again.
pub struct Exact {
    pub s: Skeleton,
    /// Whether it is sound in the end
    pub sound: bool,
    spots: Spots,
}
impl Exact {
    pub fn new(sides: Vec<Side>) -> Option<Exact> {
        Exact::straight(&sides).filter(|e| e.sound).or_else(|| Exact::turned(sides))
    }
    /// For another outline, after one that was not sound. The original takes the old diagram for the new one at first.
    pub fn again(mut self, sides: Vec<Side>) -> Option<Exact> {
        if self.s.cells.iter().all(|c| (c.side as usize) < sides.len()) {
            self.s.sides.clone_from(&sides);
            self.check();
            if self.sound {
                return Some(self);
            }
        }
        Exact::turned(sides)
    }
    pub fn at(&self, v: u32) -> (f64, f64) {
        (self.spots.all[v as usize].x, self.spots.all[v as usize].y)
    }
    fn straight(sides: &[Side]) -> Option<Exact> {
        let (mut s, mut spots, mut events) = Skeleton::make(sides, true)?;
        for v in 0..spots.all.len() {
            let (x, y) = spots.exact(&mut events, v as u32);
            (spots.all[v].x, spots.all[v].y, spots.all[v].off) = (x, y, 0.0);
            s.at[v] = fit(x, y);
        }
        spots.d = None;
        let mut e = Exact { s, spots, sound: false };
        e.check();
        Some(e)
    }
    fn check(&mut self) {
        let whole = self.s.ranges();
        let (s, spots) = (&self.s, &self.spots);
        let mut exact = |v: u32| self.at(v);
        self.sound = whole && s.edges_fine(spots) && s.sides_fine(spots, &mut exact) && s.flat(spots, &mut exact);
    }
    fn turned(sides: Vec<Side>) -> Option<Exact> {
        let mut last = None;
        for part in [6.0, 5.0, 7.0, 11.0] {
            let angle = PI / part;
            let turn = |p: Pt| {
                let (x, y) = turned((p.x as f64, p.y as f64), angle);
                Pt::new(whole32(x.round()), whole32(y.round()))
            };
            let other: Vec<Side> = sides.iter().map(|s| Side { from: turn(s.from), to: turn(s.to), ..*s }).collect();
            let Some(mut e) = Exact::straight(&other) else { continue };
            // Corners get back to where they were, all the rest is turned back.
            let mut corner: Vec<Option<Pt>> = vec![None; e.spots.all.len()];
            for c in e.s.cells.iter().filter(|c| c.start != NONE) {
                let side = sides[c.side as usize];
                corner[e.s.v1(c.end) as usize].get_or_insert(side.from);
                corner[e.s.v0(c.start) as usize].get_or_insert(side.to);
            }
            for (k, (p, corner)) in e.spots.all.iter_mut().zip(corner).enumerate() {
                (p.x, p.y) = match corner {
                    Some(c) => (c.x as f64, c.y as f64),
                    None => turned((p.x, p.y), -angle),
                };
                e.s.at[k] = fit(p.x, p.y);
            }
            e.s.sides.clone_from(&sides);
            e.s.ranges();
            let sound = e.sound;
            last = Some(e);
            if sound {
                break;
            }
        }
        last
    }
}

fn turned((x, y): (f64, f64), angle: f64) -> (f64, f64) {
    let (c, s) = (cos(angle), sin(angle));
    (c * x - s * y, c * y + s * x)
}
/// What is outside of what fits is outside of the outline too.
fn fit(x: f64, y: f64) -> Pt {
    let fit = |v: f64| if v.is_nan() { i32::MIN } else { v.clamp(-2147483647.0, 2147483647.0).round() as i32 };
    Pt::new(fit(x), fit(y))
}
pub fn sides<'a>(outline: impl Iterator<Item = &'a [Pt]>) -> Vec<Side> {
    let mut sides: Vec<Side> = vec![];
    for p in outline {
        let (n, base) = (p.len() as u32, sides.len() as u32);
        for i in 0..n {
            let to = p[((i + 1) % n) as usize];
            sides.push(Side { from: p[i as usize], to, prev: base + (i + n - 1) % n, next: base + (i + 1) % n });
        }
    }
    sides
}

/// Where a vertex is, by how much that may be off, and an edge that begins there
struct Spot {
    x: f64,
    y: f64,
    off: f64,
    edge: u32,
}
struct Spots {
    all: Vec<Spot>,
    d: Option<Diagram>,
}
impl Spots {
    fn exact(&self, events: &mut Events<i32>, v: u32) -> (f64, f64) {
        match &self.d {
            Some(d) => events.exact(&d.vertices()[v as usize]),
            None => (self.all[v as usize].x, self.all[v as usize].y),
        }
    }
}

/// Numbers with more digits than a double
trait Number: Sized {
    /// `b - a`
    fn step(a: f64, b: f64) -> Self;
    fn and(&self, o: &Self) -> Self;
    fn by(&self, o: &Self) -> Self;
    fn negative(&self) -> Self;
    /// None if that is not sure
    fn sign(&self) -> Option<i8>;
}
fn between<N: Number>(a: (f64, f64), b: (f64, f64)) -> [N; 2] {
    [N::step(a.0, b.0), N::step(a.1, b.1)]
}
fn cross<N: Number>(a: &[N; 2], b: &[N; 2]) -> N {
    a[0].by(&b[1]).and(&a[1].by(&b[0]).negative())
}
/// A sum of doubles without anything lost, the smallest first. That is slow, and hardly ever needed.
struct Sum(Vec<f64>);
impl Sum {
    fn add(&mut self, mut v: f64) {
        let mut out = vec![];
        for &a in &self.0 {
            let (s, e) = two_sum(v, a);
            if e != 0.0 {
                out.push(e);
            }
            v = s;
        }
        out.push(v);
        self.0 = out;
    }
}
impl Number for Sum {
    fn step(a: f64, b: f64) -> Sum {
        let (s, e) = two_sum(b, -a);
        Sum(vec![e, s])
    }
    fn and(&self, o: &Sum) -> Sum {
        let mut s = Sum(self.0.clone());
        o.0.iter().for_each(|v| s.add(*v));
        s
    }
    fn by(&self, o: &Sum) -> Sum {
        let mut s = Sum(vec![]);
        for &a in &self.0 {
            for &b in &o.0 {
                let (p, e) = two_product(a, b);
                s.add(e);
                s.add(p);
            }
        }
        s
    }
    fn negative(&self) -> Sum {
        Sum(self.0.iter().map(|v| -v).collect())
    }
    fn sign(&self) -> Option<i8> {
        let v = self.0.iter().rev().find(|v| **v != 0.0).copied().unwrap_or(0.0);
        Some((v > 0.0) as i8 - (v < 0.0) as i8)
    }
}

/// A sum of two doubles, and how large the numbers were that went into it
#[derive(Clone, Copy, Debug)]
struct Twice {
    hi: f64,
    lo: f64,
    size: f64,
    /// Nothing was lost so far.
    exact: bool,
}
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let t = s - a;
    (s, (a - (s - t)) + (b - t))
}
fn two_product(a: f64, b: f64) -> (f64, f64) {
    let halves = |v: f64| {
        let c = 134217729.0 * v;
        let a = c - (c - v);
        (a, v - a)
    };
    let ((a1, a2), (b1, b2)) = (halves(a), halves(b));
    let p = a * b;
    (p, ((a1 * b1 - p) + a1 * b2 + a2 * b1) + a2 * b2)
}
impl Twice {
    fn join(hi: f64, lo: f64, size: f64, exact: bool) -> Twice {
        let (h, l) = two_sum(hi, lo);
        Twice { hi: h, lo: l, size, exact }
    }
}
impl Number for Twice {
    fn step(a: f64, b: f64) -> Twice {
        let (hi, lo) = two_sum(b, -a);
        Twice { hi, lo, size: hi.abs(), exact: true }
    }
    fn sign(&self) -> Option<i8> {
        if self.hi == 0.0 && self.lo == 0.0 && self.exact {
            return Some(0);
        }
        let sure = self.hi.abs() > self.size * 2f64.powi(-90) && self.size > 1e-200 && self.size < 1e280;
        sure.then_some(if self.hi > 0.0 { 1 } else { -1 })
    }
    fn negative(&self) -> Twice {
        Twice { hi: -self.hi, lo: -self.lo, ..*self }
    }
    fn and(&self, o: &Twice) -> Twice {
        let (s, e) = two_sum(self.hi, o.hi);
        let (t, f) = two_sum(self.lo, o.lo);
        let (r, g) = two_sum(e, t);
        let (h, i) = two_sum(s, r);
        let j = i + (g + f);
        Twice::join(h, j, self.size + o.size, self.exact && o.exact && f == 0.0 && (g == 0.0 || i == 0.0))
    }
    fn by(&self, o: &Twice) -> Twice {
        let (p, e) = two_product(self.hi, o.hi);
        let more = self.hi * o.lo + self.lo * o.hi;
        Twice::join(p, e + more, self.size * o.size, self.exact && o.exact && self.lo == 0.0 && o.lo == 0.0)
    }
}
