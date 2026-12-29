//! The Voronoi diagram of an outline, and whether it is sound. PrusaSlicer turns the outline a little and tries again where
//! it is not. That is rare, so it is left to the C++, as is whatever cannot be told for sure.

use crate::clipper::Pt;
use crate::geo::sub;
use boostvoronoi::prelude::{Builder, Diagram, SourceCategory};
use smallvec::SmallVec;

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
    /// The corner that a cell belongs to
    pub fn corner(&self, c: &Cell) -> Option<Pt> {
        let s = &self.sides[c.side as usize];
        match c.source {
            Source::From => Some(s.from),
            Source::To => Some(s.to),
            Source::Side => None,
        }
    }

    pub fn new<'a>(outline: impl Iterator<Item = &'a [Pt]>) -> Option<Skeleton> {
        let mut sides: Vec<Side> = vec![];
        for p in outline {
            let (n, base) = (p.len() as u32, sides.len() as u32);
            for i in 0..n {
                let to = p[((i + 1) % n) as usize];
                sides.push(Side { from: p[i as usize], to, prev: base + (i + n - 1) % n, next: base + (i + 1) % n });
            }
        }
        let input = sides.iter().map(|s| [s.from.x, s.from.y, s.to.x, s.to.y]);
        let (d, mut events) = Builder::<i32>::default().with_segments(input).ok()?.build_quick().ok()?;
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
        let mut at = Vec::with_capacity(d.vertices().len());
        for v in d.vertices() {
            if !(v.x().is_finite() && v.y().is_finite()) {
                return None;
            }
            // What is outside of what fits is outside of the outline too.
            let fit = |v: f64| v.clamp(-2147483647.0, 2147483647.0).round() as i32;
            at.push(Pt { x: fit(v.x()), y: fit(v.y()) });
        }
        let mut s = Skeleton { cells: cells.collect(), sides, edges, at };
        if s.edges.iter().any(|e| e.next == NONE || e.prev == NONE || e.cell == NONE) {
            return None;
        }
        let mut exact = |v: u32| events.exact(&d.vertices()[v as usize]);
        let fine = s.edges_fine() && s.sides_fine(&d, &mut exact) && s.flat(&d, &mut exact);
        fine.then_some(s)
    }

    /// `detect_known_voronoi_edge_issues`
    fn edges_fine(&self) -> bool {
        let of_side = |e: &Edge| self.cells[e.cell as usize].source == Source::Side;
        self.edges
            .chunks_exact(2)
            .all(|p| p[0].linear || p[0].v0 == NONE || p[1].v0 == NONE || !of_side(&p[0]) || !of_side(&p[1]))
    }

    /// `detect_known_voronoi_cell_issues`, which finds out where the cells of sides start and end too
    fn sides_fine(&mut self, d: &Diagram, exact: &mut impl FnMut(u32) -> (f64, f64)) -> bool {
        for k in 0..self.cells.len() {
            let c = self.cells[k];
            if c.edge == NONE || c.source != Source::Side {
                continue;
            }
            let s = self.sides[c.side as usize];
            let (mut start, mut end) = (NONE, NONE);
            let (mut possible, mut after, mut early) = (false, false, false);
            let mut e = c.edge;
            loop {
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
                if e == c.edge {
                    break;
                }
            }
            if start == NONE || end == NONE || start == end {
                return false;
            }
            (self.cells[k].start, self.cells[k].end) = (start, end);
            let v = sub(s.to, s.from);
            let (vx, vy) = (v.x as f64, v.y as f64);
            let mut e = start;
            while e != end {
                if self.infinite(e) {
                    return false;
                }
                // Nothing may be on the other side of the outline.
                let v1 = self.v1(e);
                let p = &d.vertices()[v1 as usize];
                let cross = |x: f64, y: f64| vx * (y - s.from.y as f64) - vy * (x - s.from.x as f64);
                let c = cross(p.x(), p.y());
                if c < p.error() * (vx.abs() + vy.abs()) * 1.01 {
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
    fn flat(&self, d: &Diagram, exact: &mut impl FnMut(u32) -> (f64, f64)) -> bool {
        let mut around: SmallVec<[(u32, Way); 8]> = SmallVec::new();
        for v in d.vertices() {
            let Some(first) = v.get_incident_edge().ok().map(|e| e.u32()) else { return false };
            around.clear();
            let mut e = first;
            loop {
                if !self.infinite(e) {
                    around.push((e, self.way(e, d)));
                }
                e = Self::half(self.edges[e as usize].prev);
                if e == first {
                    break;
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
                let (Some(ab), Some(ac)) = (ab, ac) else { return false };
                let bc = if ab == 0 { Some(0) } else { tell(b.0, c.0) };
                if !bc.is_some_and(|bc| in_order(ab, ac, bc)) {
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
    fn way(&self, e: u32, d: &Diagram) -> Way {
        let (p, q) = (&d.vertices()[self.v0(e) as usize], &d.vertices()[self.v1(e) as usize]);
        let near = |v: f64| v.abs() * 4e-16;
        let round = near(p.x()) + near(p.y()) + near(q.x()) + near(q.y());
        let lost = Way { x: 0.0, y: 0.0, off: 1e300 };
        let line = Way { x: q.x() - p.x(), y: q.y() - p.y(), off: p.error() + q.error() + round };
        if self.edges[e as usize].linear {
            return line;
        }
        let Some((f, s)) = self.between(e) else { return lost };
        // At right angles to the line from the corner to the foot of the plumb line on the side, on the side where the edge
        // goes on
        let f = (f.x as f64, f.y as f64);
        let focus = Way { x: f.0 - p.x(), y: f.1 - p.y(), off: p.error() + round + near(f.0) + near(f.1) };
        let turn = line.side(focus);
        if turn == 0 {
            return lost;
        }
        let (ux, uy) = (s.from.x as f64, s.from.y as f64);
        let (dx, dy) = (s.to.x as f64 - ux, s.to.y as f64 - uy);
        let (px, py) = (p.x() - ux, p.y() - uy);
        let t = (dx * px + dy * py) / (dx * dx + dy * dy);
        let (x, y) = ((f.0 - ux) - dx * t, (f.1 - uy) - dy * t);
        let off = p.error() + round + (px.abs() + py.abs() + (f.0 - ux).abs() + (f.1 - uy).abs()) * 2e-15;
        // The side of the focus the other way round, as the original has it
        if turn > 0 {
            Way { x: y, y: -x, off }
        } else {
            Way { x: -y, y: x, off }
        }
    }

    /// `orientation_of_two_edges`, or none if that takes more than twice the precision of doubles
    #[cold]
    fn side_exactly(&self, a: u32, b: u32, exact: &mut impl FnMut(u32) -> (f64, f64)) -> Option<i8> {
        let mut ways = [None, None];
        for (w, e) in ways.iter_mut().zip([a, b]) {
            let (p, q) = (exact(self.v0(e)), exact(self.v1(e)));
            *w = Some(if self.edges[e as usize].linear {
                between(p, q)
            } else {
                let (f, s) = self.between(e)?;
                let of = |p: Pt| (p.x as f64, p.y as f64);
                let (f, u, v) = (of(f), of(s.from), of(s.to));
                let turn = cross(between(p, q), between(p, f)).sign().filter(|t| *t != 0)?;
                let (d, fu, pu) = (between(u, v), between(u, f), between(u, p));
                let l = d[0] * d[0] + d[1] * d[1];
                let s = d[0] * pu[0] + d[1] * pu[1];
                let (x, y) = (fu[0] * l - d[0] * s, fu[1] * l - d[1] * s);
                if turn > 0 {
                    [y, -x]
                } else {
                    [-y, x]
                }
            });
        }
        cross(ways[0]?, ways[1]?).sign()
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
impl Twice {
    fn join(hi: f64, lo: f64, size: f64, exact: bool) -> Twice {
        let (h, l) = two_sum(hi, lo);
        Twice { hi: h, lo: l, size, exact }
    }
    fn sign(self) -> Option<i8> {
        if self.hi == 0.0 && self.lo == 0.0 && self.exact {
            return Some(0);
        }
        let sure = self.hi.abs() > self.size * 2f64.powi(-90) && self.size > 1e-200 && self.size < 1e280;
        sure.then_some(if self.hi > 0.0 { 1 } else { -1 })
    }
}
impl std::ops::Neg for Twice {
    type Output = Twice;
    fn neg(self) -> Twice {
        Twice { hi: -self.hi, lo: -self.lo, ..self }
    }
}
impl std::ops::Add for Twice {
    type Output = Twice;
    fn add(self, o: Twice) -> Twice {
        let (s, e) = two_sum(self.hi, o.hi);
        let (t, f) = two_sum(self.lo, o.lo);
        let (r, g) = two_sum(e, t);
        let (h, i) = two_sum(s, r);
        let j = i + (g + f);
        Twice::join(h, j, self.size + o.size, self.exact && o.exact && f == 0.0 && (g == 0.0 || i == 0.0))
    }
}
impl std::ops::Sub for Twice {
    type Output = Twice;
    fn sub(self, o: Twice) -> Twice {
        self + -o
    }
}
impl std::ops::Mul for Twice {
    type Output = Twice;
    fn mul(self, o: Twice) -> Twice {
        let halves = |v: f64| {
            let c = 134217729.0 * v;
            let a = c - (c - v);
            (a, v - a)
        };
        let ((a1, a2), (b1, b2)) = (halves(self.hi), halves(o.hi));
        let p = self.hi * o.hi;
        let e = ((a1 * b1 - p) + a1 * b2 + a2 * b1) + a2 * b2;
        let more = self.hi * o.lo + self.lo * o.hi;
        Twice::join(p, e + more, self.size * o.size, self.exact && o.exact && self.lo == 0.0 && o.lo == 0.0)
    }
}
fn between(a: (f64, f64), b: (f64, f64)) -> [Twice; 2] {
    let d = |a: f64, b: f64| {
        let (hi, lo) = two_sum(b, -a);
        Twice { hi, lo, size: hi.abs(), exact: true }
    };
    [d(a.0, b.0), d(a.1, b.1)]
}
fn cross(a: [Twice; 2], b: [Twice; 2]) -> Twice {
    a[0] * b[1] - a[1] * b[0]
}
