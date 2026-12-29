//! Walls whose line width follows the space there is: CuraEngine's `SkeletalTrapezoidation`.
//!
//! The Voronoi diagram of the outline is cut into quads along its skeleton. Each spot on the
//! skeleton knows its distance to the outline, which decides how many lines fit there, and the
//! lines are drawn across the quads. The original links heap nodes with pointers; here nodes and
//! edges sit in two arrays and refer to each other by index.

use crate::beading::{Beading, Strategy};
use crate::geo::*;
use crate::layer_plan::lerp_pt;
use boostvoronoi::prelude::{Builder, Cell, SourceCategory};
use smallvec::SmallVec;
use std::cmp::Reverse;

/// A point of a wall, with the width of the line there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Junction {
    pub p: Pt,
    pub w: i32,
    pub inset: u16,
}

impl Vertex for Junction {
    #[inline(always)]
    fn at(&self) -> Pt {
        self.p
    }
    fn merged(a: &Self, p: Pt, b: &Self) -> Self {
        Junction { p, w: (a.w + b.w) / 2, inset: a.inset }
    }
    fn area_deviation(a: &Self, v: &Self, b: &Self) -> C {
        if a.w == v.w && v.w == b.w {
            return 0;
        }
        let (ab, bc, ac) = (dist(a.p, v.p), dist(v.p, b.p), dist(a.p, b.p));
        if ab == 0 || bc == 0 || ac == 0 {
            return 0;
        }
        let diff = (v.w - a.w).abs().max((b.w - v.w).abs()) as C;
        if diff > 1 {
            let (wab, wbc) = ((a.w + v.w) as C / 2, (v.w + b.w) as C / 2);
            let mean = (ab * wab + bc * wbc) / ac;
            (wab - mean).abs() * ab + (wbc - mean).abs() * bc
        } else {
            diff * ab.min(bc)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub inset: u16,
    /// A single line down the middle, not a loop around something.
    pub odd: bool,
    pub closed: bool,
    pub j: Vec<Junction>,
}

impl AsRef<[Junction]> for Line {
    fn as_ref(&self) -> &[Junction] {
        &self.j
    }
}

impl Line {
    pub fn length(&self) -> C {
        self.j.windows(2).map(|w| dist(w[0].p, w[1].p)).sum()
    }
    pub fn points(&self) -> Poly {
        self.j.iter().map(|j| j.p).collect()
    }
}

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Node {
    p: Pt,
    r: i32,
    beads: i32,
    /// How far this spot is on the way from `beads` to one more.
    ratio: f64,
    edge: u32,
    beading: u32,
}

#[derive(Clone, Copy)]
struct Edge {
    from: u32,
    to: u32,
    twin: u32,
    next: u32,
    prev: u32,
    mids: u32,
    ends: u32,
    junctions: (u32, u32),
    central: bool,
    extra: bool,
    dead: bool,
}

const EDGE: Edge = Edge {
    from: NONE,
    to: NONE,
    twin: NONE,
    next: NONE,
    prev: NONE,
    mids: NONE,
    ends: NONE,
    junctions: (NONE, 0),
    central: false,
    extra: false,
    dead: false,
};

#[derive(Clone, Copy)]
struct Mid {
    pos: C,
    lower: i32,
    r: C,
    id: u32,
}

#[derive(Clone, Copy)]
struct End {
    pos: C,
    lower: i32,
    low: bool,
}

#[derive(Clone)]
struct Propagated {
    b: Beading,
    to_bottom: C,
    from_top: C,
    upward_only: bool,
}

#[derive(Clone, Copy)]
struct Seg {
    from: Pt,
    to: Pt,
    prev: u32,
    next: u32,
}

pub struct Settings<'a> {
    pub beads: &'a Strategy,
    pub step: C,
    pub filter_dist: C,
    pub filter_deviation: C,
    pub propagation_dist: C,
}

const SNAP: C = 20;

struct Graph<'a> {
    n: Vec<Node>,
    e: Vec<Edge>,
    s: &'a Settings<'a>,
    mids: Vec<SmallVec<[Mid; 2]>>,
    ends: Vec<SmallVec<[End; 2]>>,
    beadings: Vec<Propagated>,
    junctions: Vec<Junction>,
    next_id: u32,
    out: Vec<Vec<Line>>,
    /// How many nodes and edges there were when the skeleton was finished
    built: (usize, usize),
}

impl<'a> Graph<'a> {
    fn new(s: &'a Settings<'a>) -> Graph<'a> {
        Graph {
            n: vec![],
            e: vec![],
            s,
            mids: vec![],
            ends: vec![],
            beadings: vec![],
            junctions: vec![],
            next_id: 0,
            out: vec![],
            built: (0, 0),
        }
    }
}

/// The walls inside `outline`, from the outer one in.
pub fn walls(outline: &Shape, s: &Settings) -> Vec<Vec<Line>> {
    let mut g = Graph::new(s);
    if !g.construct(outline) {
        return vec![];
    }
    g.mark_central();
    g.count_beads();
    g.fill_gaps_between_central();
    g.make_transitions();
    g.make_lines();
    g.out
}

/// One side of an area with the ways from its ends into the middle: a quad, or a triangle where those meet
struct Quad {
    from: Pt,
    to: Pt,
    /// Where the way in from `from` ends, and that from `to` if it is a quad
    inner: Pt,
    other: Option<Pt>,
    /// Where one gets deeper inside from there
    node: u32,
    /// Along the inner side of a quad: from, to and the node there
    up: Option<(Pt, Pt, u32)>,
}

/// Ways from the edge of an area to its middle, for infill that starts and ends in the inside
pub struct Inwards {
    quads: Vec<Quad>,
    /// From each node, where the first way inwards leads
    up: Vec<u32>,
    at: Vec<Pt>,
}

impl Inwards {
    pub fn new(area: &Shape) -> Inwards {
        let beads = Strategy {
            outer: 0,
            inner: 0,
            split_middle: 0.0,
            add_middle: 0.0,
            transition_length: 0,
            transition_angle: 0.0,
            distribution_radius: 0,
            min_variable_ratio: 0.0,
            widening: None,
            outer_inset: 0,
            inner_inset: 0,
            max: 0,
        };
        let s = Settings { beads: &beads, step: 800, filter_dist: 0, filter_deviation: 0, propagation_dist: 0 };
        let mut g = Graph::new(&s);
        if !g.construct(area) {
            return Inwards { quads: vec![], up: vec![], at: vec![] };
        }
        let mut up = vec![NONE; g.n.len()];
        let mut quads = vec![];
        let rises = |e: u32| e != NONE && g.to(e).r > g.from(e).r;
        for e in (0..g.e.len()).map(|k| g.nth_edge(k)).filter(|&e| !g.edge(e).dead) {
            let from = g.edge(e).from as usize;
            if up[from] == NONE && rises(e) {
                up[from] = g.edge(e).to;
            }
            if g.edge(e).prev != NONE {
                continue;
            }
            let next = g.edge(e).next;
            let (mut end, mut n) = (e, 1);
            while g.edge(end).next != NONE {
                (end, n) = (g.edge(end).next, n + 1);
            }
            let quad = n != 2 && next != NONE;
            let climb = [next, if quad { g.edge(next).twin } else { NONE }].into_iter().find(|&e| quad && rises(e));
            quads.push(Quad {
                from: g.from(e).p,
                to: g.to(end).p,
                inner: g.to(e).p,
                other: quad.then(|| g.to(next).p),
                node: g.edge(e).to,
                up: climb.map(|e| (g.from(e).p, g.to(e).p, g.edge(e).to)),
            });
        }
        Inwards { quads, up, at: g.n.iter().map(|n| n.p).collect() }
    }

    /// `makeInwardsMove`: a way of some length from a point on the edge to the middle
    pub fn way(&self, start: Pt, length: C) -> Poly {
        let mut best: Option<(C, &Quad, f64)> = None;
        for q in &self.quads {
            let (d, t) = if q.from == q.to {
                (dist2(start, q.from), 0.5)
            } else {
                let side = sub(q.to, q.from);
                let t = sub(start, q.from).dot(side) as f64 / side.len2() as f64;
                let near = if t < 0.0 {
                    q.from
                } else if t > 1.0 {
                    q.to
                } else {
                    lerp_pt(q.from, q.to, t)
                };
                (dist2(start, near), t)
            };
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, q, t));
            }
        }
        let Some((d, q, t)) = best else { return vec![] };
        let mut left = (length as f64 - (d as f64).sqrt()) as C;
        if left <= 0 {
            return vec![];
        }
        let inner = q.other.map_or(q.inner, |o| lerp_pt(q.inner, o, t));
        let along = |v: V, l: C| {
            let (x, y) = (v.x as f64, v.y as f64);
            let long = (x * x + y * y).sqrt();
            V { x: near(x / long * l as f64), y: near(y / long * l as f64) }
        };
        let far = dist(inner, start);
        if far > left {
            return vec![add(start, along(sub(inner, start), left))];
        }
        left -= far;
        let mut out = vec![inner];
        let mut climb = |from: Pt, (a, b): (Pt, Pt), left: &mut C| {
            let l = dist(b, from).min(*left);
            if a != b {
                out.push(add(from, along(sub(b, a), l)));
            }
            *left -= l;
        };
        let mut node = if q.other.is_none() {
            q.node
        } else if let Some((a, b, n)) = q.up {
            climb(inner, (a, b), &mut left);
            n
        } else {
            NONE
        };
        while left > 0 && node != NONE && self.up[node as usize] != NONE {
            let next = self.up[node as usize];
            let (a, b) = (self.at[node as usize], self.at[next as usize]);
            climb(a, (a, b), &mut left);
            node = next;
        }
        out
    }
}

impl Graph<'_> {
    // CuraEngine keeps nodes and edges in lists. While it builds the skeleton it adds to the front,
    // later to the back, and it goes through them in that order.
    #[inline(always)]
    fn nth_node(&self, k: usize) -> u32 {
        (if k < self.built.0 { self.built.0 - 1 - k } else { k }) as u32
    }
    #[inline(always)]
    fn nth_edge(&self, k: usize) -> u32 {
        (if k < self.built.1 { self.built.1 - 1 - k } else { k }) as u32
    }
    #[inline(always)]
    fn from(&self, e: u32) -> &Node {
        &self.n[self.e[e as usize].from as usize]
    }
    #[inline(always)]
    fn to(&self, e: u32) -> &Node {
        &self.n[self.e[e as usize].to as usize]
    }
    #[inline(always)]
    fn edge(&self, e: u32) -> &Edge {
        &self.e[e as usize]
    }
    #[inline(always)]
    fn len(&self, e: u32) -> C {
        dist(self.from(e).p, self.to(e).p)
    }
    /// The next edge out of the same node.
    #[inline(always)]
    fn around(&self, e: u32) -> u32 {
        let t = self.edge(e).twin;
        if t == NONE {
            NONE
        } else {
            self.edge(t).next
        }
    }
    /// The edges one can go on with after `e`, except back.
    fn onward(&self, e: u32) -> SmallVec<[u32; 6]> {
        let mut v = SmallVec::new();
        let end = self.edge(e).twin;
        let mut o = self.edge(e).next;
        while o != NONE && o != end && v.len() < 1000 {
            v.push(o);
            o = self.around(o);
        }
        v
    }
    fn node(&mut self, p: Pt) -> u32 {
        self.n.push(Node { p, r: -1, beads: -1, ratio: 0.0, edge: NONE, beading: NONE });
        self.n.len() as u32 - 1
    }
    fn new_edge(&mut self, from: u32, to: u32) -> u32 {
        self.e.push(Edge { from, to, ..EDGE });
        self.e.len() as u32 - 1
    }

    fn construct(&mut self, outline: &Shape) -> bool {
        let mut segs: Vec<Seg> = Vec::with_capacity(outline.points());
        for p in outline.iter() {
            let (n, base) = (p.len() as u32, segs.len() as u32);
            for i in 0..n {
                segs.push(Seg {
                    from: p[i as usize],
                    to: p[((i + 1) % n) as usize],
                    prev: base + (i + n - 1) % n,
                    next: base + (i + 1) % n,
                });
            }
        }
        // CuraEngine hands its segments over backwards, and what follows counts on that.
        let input = segs.iter().map(|s| [s.to.x, s.to.y, s.from.x, s.from.y]);
        let Some(d) = Builder::<i32>::default().whole().with_segments(input).ok().and_then(|b| b.build().ok()) else {
            return false;
        };
        self.n.reserve(segs.len() * 4);
        self.e.reserve(segs.len() * 10);

        // The diagram in plain arrays.
        let verts: Vec<Pt> =
            d.vertices().iter().map(|v| pt(v.x().clamp(-2e9, 2e9) as C, v.y().clamp(-2e9, 2e9) as C)).collect();
        let mut notes = String::new();
        if crate::dump::nodes() {
            notes = format!("seg 0 {}", segs.len());
            segs.iter().for_each(|s| notes += &format!(" {} {} {} {}", s.to.x, s.to.y, s.from.x, s.from.y));
            notes += &format!("\nvert 0 {}", verts.len());
            d.vertices().iter().for_each(|v| notes += &format!(" {} {}", v.x(), v.y()));
        }
        #[derive(Clone, Copy)]
        struct VEdge {
            v0: u32,
            next: u32,
            cell: u32,
            secondary: bool,
        }
        let ve: Vec<VEdge> = d
            .edges()
            .iter()
            .map(|e| VEdge {
                v0: e.vertex0().map_or(NONE, |v| v.u32()),
                next: e.next().map_or(NONE, |v| v.u32()),
                cell: e.cell().map_or(NONE, |v| v.u32()),
                secondary: e.is_secondary(),
            })
            .collect();
        let twin = |e: u32| e ^ 1;
        let v0 = |e: u32| ve[e as usize].v0;
        let v1 = |e: u32| ve[(e ^ 1) as usize].v0;
        let infinite = |e: u32| v0(e) == NONE || v1(e) == NONE;
        let mut edge_of = vec![NONE; ve.len()];
        let mut node_of = vec![NONE; verts.len()];

        // A point cell belongs to the corner where one segment ends and the next begins.
        let corner = |c: &Cell| -> Option<(Pt, bool)> {
            let s = segs[c.source_index().usize()];
            Some(match c.source_category() {
                SourceCategory::SegmentStart => {
                    (s.to, sub(s.to, s.from).cross(sub(segs[s.next as usize].to, s.to)) < 0)
                }
                SourceCategory::SegmentEnd => {
                    let before = segs[s.prev as usize];
                    (s.from, sub(s.from, before.from).cross(sub(s.to, s.from)) < 0)
                }
                _ => return None,
            })
        };
        let cells = d.cells();
        let step = self.s.step;
        let angle = self.s.beads.transition_angle;
        let discretize = |e: u32| -> SmallVec<[Pt; 8]> {
            let (a, b) = (verts[v0(e) as usize], verts[v1(e) as usize]);
            let (l, r) = (&cells[ve[e as usize].cell as usize], &cells[ve[twin(e) as usize].cell as usize]);
            match (corner(l), corner(r)) {
                _ if ve[e as usize].secondary => SmallVec::from_slice(&[a, b]),
                (None, None) => SmallVec::from_slice(&[a, b]),
                (Some((p, _)), None) => parabola(p, segs[r.source_index().usize()], a, b, step, angle),
                (None, Some((p, _))) => parabola(p, segs[l.source_index().usize()], a, b, step, angle),
                (Some((p, _)), Some((q, _))) => between_points(p, q, a, b, step, angle),
            }
        };

        for cell in cells {
            let Some(first) = cell.get_incident_edge().map(|e| e.u32()) else {
                continue;
            };
            let (mut start, mut end) = (NONE, NONE);
            let (source_a, source_b);
            if let Some((p, reflex)) = corner(cell) {
                if infinite(first) {
                    continue;
                }
                // The original looks whether one end of the cell's first side is inside the outline. That
                // is so at the corners that stick into it, and has to be looked at only right by the edge.
                let mut some = verts[v0(first) as usize];
                if some == p {
                    some = verts[v1(first) as usize];
                }
                if if shorter(sub(some, p), 4) { !outline.inside(some) } else { !reflex } {
                    continue;
                }
                let mut e = first;
                loop {
                    if infinite(e) {
                        break;
                    }
                    if verts[v1(e) as usize] == p {
                        start = ve[e as usize].next;
                        end = e;
                    }
                    e = ve[e as usize].next;
                    if e == first || e == NONE {
                        break;
                    }
                }
                (source_a, source_b) = (p, p);
            } else {
                let s = segs[cell.source_index().usize()];
                let (mut possible, mut after, mut early) = (false, false, false);
                let mut e = first;
                loop {
                    if !infinite(e) {
                        let (a, b) = (verts[v0(e) as usize], verts[v1(e) as usize]);
                        if a == s.to && !after {
                            start = e;
                            possible = true;
                        } else if possible {
                            after = true;
                        }
                        if b == s.from && (end == NONE || early) {
                            early = !after;
                            end = e;
                        }
                    }
                    e = ve[e as usize].next;
                    if e == first || e == NONE {
                        break;
                    }
                }
                (source_a, source_b) = (s.to, s.from);
            }
            if start == NONE || end == NONE {
                continue;
            }
            // Walk the inside of the cell.
            let mut prev = NONE;
            let mut e = start;
            loop {
                if infinite(e) {
                    return false;
                }
                // What `transferEdge` does: copy the other side if it is there, or cut it up here.
                let other = edge_of[twin(e) as usize];
                if other != NONE {
                    let end_node = node_of[v1(e) as usize];
                    let mut t = other;
                    loop {
                        let (f, to) = (self.edge(t).to, self.edge(t).from);
                        let n = self.new_edge(f, to);
                        self.e[n as usize].twin = t;
                        self.e[t as usize].twin = n;
                        self.n[f as usize].edge = n;
                        if prev != NONE {
                            self.e[n as usize].prev = prev;
                            self.e[prev as usize].next = n;
                        }
                        prev = n;
                        if to == end_node {
                            break;
                        }
                        let p = self.edge(t).prev;
                        if p == NONE || self.edge(p).twin == NONE || self.edge(self.edge(p).twin).prev == NONE {
                            break;
                        }
                        self.rib(&mut prev, source_a, source_b);
                        t = self.edge(self.edge(p).twin).prev;
                    }
                } else {
                    let points = discretize(e);
                    let mut from = if prev != NONE {
                        self.edge(prev).to
                    } else {
                        let v = v0(e) as usize;
                        if node_of[v] == NONE {
                            node_of[v] = self.node(verts[v]);
                        }
                        node_of[v]
                    };
                    for (i, &p) in points.iter().enumerate().skip(1) {
                        let last = i == points.len() - 1;
                        let to = if last {
                            let v = v1(e) as usize;
                            if node_of[v] == NONE {
                                node_of[v] = self.node(verts[v]);
                            }
                            node_of[v]
                        } else {
                            self.node(p)
                        };
                        let n = self.new_edge(from, to);
                        self.n[from as usize].edge = n;
                        if prev != NONE {
                            self.e[n as usize].prev = prev;
                            self.e[prev as usize].next = n;
                        }
                        prev = n;
                        from = to;
                        if !last {
                            self.rib(&mut prev, source_a, source_b);
                        }
                    }
                    edge_of[e as usize] = prev;
                }
                if e == start {
                    let v = node_of[v0(e) as usize];
                    self.n[v as usize].r = 0;
                }
                if e == end {
                    let to = self.edge(prev).to;
                    self.n[to as usize].r = 0;
                    break;
                }
                self.rib(&mut prev, source_a, source_b);
                e = ve[e as usize].next;
            }
        }
        if self.e.iter().any(|e| e.twin == NONE) {
            return false;
        }

        if crate::dump::nodes() {
            notes += &format!("\nnode 0 {}", self.n.len());
            self.n.iter().for_each(|n| notes += &format!(" {},{},{}", n.p.x, n.p.y, n.r));
            crate::dump::text(&(notes + "\n"));
        }
        // Quads that start in the same pointed corner each get a node of their own.
        self.built = (self.n.len(), self.e.len());
        let mut seen = vec![false; self.n.len()];
        for k in 0..self.e.len() {
            let i = self.nth_edge(k) as usize;
            let Edge { prev, from, twin, .. } = self.e[i];
            if prev == NONE {
                if std::mem::replace(&mut seen[from as usize], true) {
                    let mut copy = self.n[from as usize];
                    copy.edge = i as u32;
                    self.n.push(copy);
                    seen.push(true);
                    let new = self.n.len() as u32 - 1;
                    self.e[i].from = new;
                    self.e[twin as usize].to = new;
                }
            }
        }
        self.collapse_small();
        for i in 0..self.e.len() {
            let e = self.e[i];
            if !e.dead && e.prev == NONE {
                self.n[e.from as usize].edge = i as u32;
            }
        }
        true
    }

    /// Connects the end of `prev` straight to the outline and back.
    fn rib(&mut self, prev: &mut u32, a: Pt, b: Pt) {
        let to = self.edge(*prev).to;
        let p = closest_on_line(self.n[to as usize].p, a, b);
        self.n[to as usize].r = dist(self.n[to as usize].p, p) as i32;
        let node = self.node(p);
        self.n[node as usize].r = 0;
        let forth = self.new_edge(to, node);
        let back = self.new_edge(node, to);
        self.e[*prev as usize].next = forth;
        let f = &mut self.e[forth as usize];
        (f.prev, f.twin, f.extra) = (*prev, back, true);
        let b = &mut self.e[back as usize];
        (b.twin, b.extra) = (forth, true);
        self.n[node as usize].edge = back;
        *prev = back;
    }

    fn collapse_small(&mut self) {
        let close = |g: &Self, a: u32, b: u32| shorter(sub(g.n[a as usize].p, g.n[b as usize].p), 5);
        for k in 0..self.e.len() {
            let start = self.nth_edge(k);
            if self.edge(start).dead || self.edge(start).prev != NONE {
                continue;
            }
            let mut end = start;
            while self.edge(end).next != NONE {
                end = self.edge(end).next;
            }
            let mid = self.edge(start).next;
            if mid != end && mid != NONE {
                let m = *self.edge(mid);
                if close(self, m.from, m.to) {
                    let mut e = end;
                    let mut count = 0;
                    while e != NONE && e != m.twin && count < 1000 {
                        self.e[e as usize].from = m.from;
                        let t = self.edge(e).twin;
                        self.e[t as usize].to = m.from;
                        e = self.edge(t).next;
                        count += 1;
                    }
                    let t = *self.edge(m.twin);
                    if self.n[m.from as usize].edge == mid {
                        self.n[m.from as usize].edge = if t.next != NONE { t.next } else { self.edge(m.prev).twin };
                    }
                    self.e[m.prev as usize].next = m.next;
                    self.e[m.next as usize].prev = m.prev;
                    if t.next != NONE {
                        self.e[t.next as usize].prev = t.prev;
                    }
                    if t.prev != NONE {
                        self.e[t.prev as usize].next = t.next;
                    }
                    self.e[mid as usize].dead = true;
                    self.e[m.twin as usize].dead = true;
                    self.n[m.to as usize].edge = NONE;
                }
            }
            let (s, d) = (*self.edge(start), *self.edge(end));
            if start != end && close(self, s.from, d.to) && close(self, s.to, d.from) {
                self.e[s.twin as usize].to = d.to;
                self.n[d.to as usize].edge = d.twin;
                if self.n[d.from as usize].edge == end {
                    let after = self.edge(d.twin).next;
                    self.n[d.from as usize].edge = if after != NONE { after } else { self.edge(d.prev).twin };
                }
                self.n[s.from as usize].edge = NONE;
                self.e[s.twin as usize].twin = d.twin;
                self.e[d.twin as usize].twin = s.twin;
                self.e[start as usize].dead = true;
                self.e[end as usize].dead = true;
            }
        }
    }

    // What the graph can tell about itself

    fn dist_to_go_up(&self, e: u32, depth: u32) -> Option<C> {
        let (a, b) = (self.from(e).r, self.to(e).r);
        if b > a {
            return Some(0);
        }
        if b < a || depth > 500 {
            return None;
        }
        let end = self.edge(e).twin;
        let mut best: Option<C> = None;
        let mut o = self.edge(e).next;
        let mut n = 0;
        while o != end && n < 1000 {
            if o == NONE {
                return Some(0);
            }
            if let Some(d) = self.dist_to_go_up(o, depth + 1) {
                best = Some(best.map_or(d, |b| b.min(d)));
            }
            o = self.around(o);
            n += 1;
        }
        best.map(|d| d + self.len(e))
    }
    fn upward(&self, e: u32) -> bool {
        let (a, b) = (self.from(e).r, self.to(e).r);
        if a != b {
            return b > a;
        }
        match (self.dist_to_go_up(e, 0), self.dist_to_go_up(self.edge(e).twin, 0)) {
            (Some(f), Some(b)) => f < b,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            _ => {
                let (a, b) = (self.from(e).p, self.to(e).p);
                (b.x, b.y) < (a.x, a.y)
            }
        }
    }
    fn can_go_up(&self, e: u32, strict: bool, depth: u32) -> bool {
        let (a, b) = (self.from(e).r, self.to(e).r);
        if b > a {
            return true;
        }
        if b < a || strict || depth > 500 {
            return false;
        }
        let end = self.edge(e).twin;
        let mut o = self.edge(e).next;
        let mut n = 0;
        while o != end && n < 1000 {
            if o == NONE || self.can_go_up(o, false, depth + 1) {
                return true;
            }
            o = self.around(o);
            n += 1;
        }
        false
    }
    fn local_maximum(&self, n: u32, strict: bool) -> bool {
        let node = &self.n[n as usize];
        if node.r == 0 || node.edge == NONE {
            return false;
        }
        let mut e = node.edge;
        for _ in 0..1000 {
            if self.can_go_up(e, strict, 0) {
                return false;
            }
            e = self.around(e);
            if e == NONE {
                return false;
            }
            if e == node.edge {
                break;
            }
        }
        true
    }
    fn central_edges(&self, n: u32) -> usize {
        let first = self.n[n as usize].edge;
        let (mut e, mut count) = (first, 0);
        for _ in 0..1000 {
            if e == NONE {
                break;
            }
            count += self.edge(e).central as usize;
            e = self.around(e);
            if e == first {
                break;
            }
        }
        count
    }
    /// `isMultiIntersection`
    fn crossing(&self, n: u32) -> bool {
        let first = self.n[n as usize].edge;
        let (mut e, mut count) = (first, 0);
        loop {
            if e == NONE {
                return false;
            }
            count += self.edge(e).central as usize;
            e = self.around(e);
            if e == first {
                return count > 2;
            }
        }
    }
    fn end_of_central(&self, e: u32) -> bool {
        self.edge(e).central && !self.onward(e).iter().any(|&o| self.edge(o).central)
    }

    // The steps of `generateToolpaths`

    /// The skeleton counts where the outline runs nearly alongside it.
    fn mark_central(&mut self) {
        let least = self.s.beads.transition(0) / 2;
        let cap = (self.s.beads.transition_angle * 0.5).sin();
        for i in 0..self.e.len() as u32 {
            let e = *self.edge(i);
            if e.dead || e.twin < i {
                if !e.dead {
                    self.e[i as usize].central = self.edge(e.twin).central;
                }
                continue;
            }
            let (a, b) = (self.from(i), self.to(i));
            let central =
                !e.extra && a.r.max(b.r) as C >= least && ((b.r - a.r).abs() as f64) < self.len(i) as f64 * cap;
            self.e[i as usize].central = central;
        }
    }

    fn count_beads(&mut self) {
        for i in 0..self.e.len() {
            let e = self.e[i];
            if !e.dead && e.central {
                let n = &mut self.n[e.to as usize];
                n.beads = self.s.beads.count(n.r as C * 2) as i32;
            }
        }
        for i in 0..self.n.len() as u32 {
            if self.n[i as usize].edge != NONE && self.local_maximum(i, false) {
                let n = &mut self.n[i as usize];
                n.beads = self.s.beads.count(n.r as C * 2) as i32;
            }
        }
    }

    fn fill_gaps_between_central(&mut self) {
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            if !self.edge(i).dead && self.end_of_central(i) {
                let beads = self.to(i).beads;
                self.fill_gap(i, beads, 0, 0);
            }
        }
    }
    fn fill_gap(&mut self, to_edge: u32, beads: i32, travelled: C, depth: u32) -> bool {
        let r = self.to(to_edge).r;
        let next = self
            .onward(to_edge)
            .into_iter()
            .find(|&e| self.to(e).r >= r || shorter(sub(self.to(e).p, self.from(e).p), 10));
        let Some(next) = next else { return false };
        if depth > 1000 {
            return false;
        }
        let len = self.len(next);
        let there = self.to(next).beads;
        let dissolve = if there == beads {
            true
        } else if there < 0 {
            self.fill_gap(next, beads, travelled + len, depth + 1)
        } else {
            travelled + len < 400 && (there - beads).abs() == 1
        };
        if dissolve {
            let Edge { twin, to, .. } = *self.edge(next);
            self.e[next as usize].central = true;
            self.e[twin as usize].central = true;
            let n = &mut self.n[to as usize];
            n.beads = self.s.beads.count(n.r as C * 2) as i32;
            n.ratio = 0.0;
        }
        dissolve
    }

    fn make_transitions(&mut self) {
        // Where the number of lines changes
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let e = *self.edge(i);
            let (a, b) = (*self.from(i), *self.to(i));
            if e.dead || !e.central || a.r >= b.r || a.beads >= b.beads {
                continue;
            }
            let len = self.len(i);
            let mut list = SmallVec::new();
            for lower in a.beads..b.beads {
                let r = (self.s.beads.transition(lower as C) / 2).min(b.r as C).max(a.r as C);
                let pos = len * (r - a.r as C) / (b.r - a.r) as C;
                list.push(Mid { pos, lower, r, id: self.next_id });
                self.next_id += 1;
            }
            self.e[i as usize].mids = self.mids.len() as u32;
            self.mids.push(list);
        }
        self.filter_transitions();
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let m = self.edge(i).mids;
            if self.edge(i).dead || m == NONE {
                continue;
            }
            for mid in self.mids[m as usize].clone() {
                self.transition_ends(i, mid.pos, mid.lower);
            }
        }
        self.apply_transitions();
    }

    fn filter_transitions(&mut self) {
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let m = self.edge(i).mids;
            if self.edge(i).dead || m == NONE || self.mids[m as usize].is_empty() {
                continue;
            }
            let len = self.len(i);
            for up in [true, false] {
                let list = &self.mids[m as usize];
                let Some(&mid) = (if up { list.last() } else { list.first() }) else {
                    break;
                };
                let (start, travelled) = if up { (i, len - mid.pos) } else { (self.edge(i).twin, mid.pos) };
                let refs = self.nearby_transitions(start, mid, travelled, up, 0).unwrap_or_default();
                let mut dissolve = !refs.is_empty();
                let (low, high) = (mid.lower, mid.lower + 1);
                for (e, id) in refs {
                    let (a, b) = if up { (high, low) } else { (low, high) };
                    self.dissolve_region(start, a, b, 0);
                    let at = self.edge(e).mids;
                    self.mids[at as usize].retain(|m| m.id != id);
                }
                let (anchor, l) = (self.s.beads.anchor(low as C), self.s.beads.transition_length(low as C) as f64);
                let half = (if up { 1.0 - anchor } else { anchor } * l) as C;
                dissolve |= self.filter_end(start, travelled, half, if up { low } else { high }, 0);
                if dissolve {
                    self.mids[m as usize].retain(|m| m.id != mid.id);
                }
            }
        }
    }

    /// The opposite changes close by, if there is one in every direction.
    fn nearby_transitions(
        &self,
        start: u32,
        origin: Mid,
        travelled: C,
        up: bool,
        depth: u32,
    ) -> Option<Vec<(u32, u32)>> {
        if travelled > self.s.filter_dist || depth > 1000 {
            return None;
        }
        let mut found = vec![];
        for e in self.onward(start) {
            if !self.edge(e).central {
                continue;
            }
            let len = self.len(e);
            let aligned = self.upward(e);
            let along = if aligned { e } else { self.edge(e).twin };
            let odd = (origin.lower % 2 != 0) == up;
            let deviation = (origin.r - self.from(e).r as C).abs() * if odd { 2 } else { 1 };
            if deviation > self.s.filter_deviation {
                return None;
            }
            let mut seen = false;
            let m = self.edge(along).mids;
            if m != NONE {
                for t in &self.mids[m as usize] {
                    let pos = if aligned { t.pos } else { len - t.pos };
                    if travelled + pos < self.s.filter_dist && t.lower == origin.lower {
                        found.push((along, t.id));
                        seen = true;
                    }
                }
            }
            if !seen {
                let more = self.nearby_transitions(e, origin, travelled + len, up, depth + 1)?;
                if more.is_empty() {
                    return None;
                }
                found.extend(more);
            }
        }
        Some(found)
    }

    fn dissolve_region(&mut self, start: u32, from: i32, to: i32, depth: u32) {
        let n = self.edge(start).to as usize;
        if self.n[n].beads != from || depth > 2000 {
            return;
        }
        self.n[n].beads = to;
        for e in self.onward(start) {
            if self.edge(e).central {
                self.dissolve_region(e, from, to, depth + 1);
            }
        }
    }

    fn filter_end(&mut self, start: u32, travelled: C, max: C, beads: i32, depth: u32) -> bool {
        if travelled > max || depth > 1000 {
            return false;
        }
        let (mut last, mut dissolve) = (true, false);
        for e in self.onward(start) {
            if self.edge(e).central {
                let l = self.len(e);
                dissolve |= self.filter_end(e, travelled + l, max, beads, depth + 1);
                last = false;
            }
        }
        dissolve |= last && travelled < max;
        if dissolve {
            let n = self.edge(start).to as usize;
            self.n[n].beads = beads;
        }
        dissolve
    }

    fn transition_ends(&mut self, e: u32, mid: C, lower: i32) {
        let len = self.len(e);
        let total = self.s.beads.transition_length(lower as C) as f64;
        let anchor = self.s.beads.anchor(lower as C);
        let half = (anchor * total) as C;
        let start = len - mid;
        self.transition_end(self.edge(e).twin, start, start + half, half, anchor, 0.0, lower, 0);
        let half = ((1.0 - anchor) * total) as C;
        self.transition_end(e, mid, mid + half, half, anchor, 1.0, lower, 0);
    }

    #[allow(clippy::too_many_arguments)]
    fn transition_end(
        &mut self,
        e: u32,
        start: C,
        end: C,
        half: C,
        start_rest: f64,
        end_rest: f64,
        lower: i32,
        depth: u32,
    ) -> bool {
        let len = self.len(e);
        if !self.edge(e).central || depth > 1000 {
            return false;
        }
        let going_up = end_rest > start_rest;
        if end > len {
            let rest = end_rest - (start_rest - end_rest) * (end - len) as f64 / (start - end) as f64;
            let next = self.onward(e);
            let count = next.iter().filter(|&&o| self.edge(o).central).count();
            let (mut only_down, mut went) = (true, false);
            for o in next {
                if !self.edge(o).central || count > 1 && going_up && self.going_down(o, 0, end - len + half, lower, 0) {
                    continue;
                }
                only_down &= self.transition_end(o, 0, end - len, half, rest, end_rest, lower, depth + 1);
                went = true;
            }
            if !going_up || (went && !only_down) {
                let n = self.edge(e).to as usize;
                self.n[n].ratio = rest;
                self.n[n].beads = lower;
            }
            return only_down;
        }
        let (up, pos) = if self.upward(e) { (e, end) } else { (self.edge(e).twin, len - end) };
        if self.edge(up).ends == NONE {
            self.e[up as usize].ends = self.ends.len() as u32;
            self.ends.push(SmallVec::new());
        }
        let at = self.edge(up).ends as usize;
        self.ends[at].push(End { pos, lower, low: end_rest == 0.0 });
        false
    }

    fn going_down(&self, e: u32, travelled: C, max: C, lower: i32, depth: u32) -> bool {
        let (a, b) = (self.from(e), self.to(e));
        if b.r == 0 {
            return true;
        }
        if b.beads > lower + 1 || depth > 1000 {
            return false;
        }
        let up = b.r >= a.r;
        let along = if up { e } else { self.edge(e).twin };
        let len = self.len(e);
        let m = self.edge(along).mids;
        if m != NONE {
            let list = &self.mids[m as usize];
            if let Some(mid) = if up { list.first() } else { list.last() } {
                let pos = if up { mid.pos } else { len - mid.pos };
                if mid.lower == lower && pos + travelled < max {
                    return true;
                }
            }
        }
        if travelled + len > max {
            return false;
        }
        if b.beads <= lower && !(b.beads == lower && b.ratio > 0.0) {
            return true;
        }
        let (mut only, mut went) = (true, false);
        for o in self.onward(e) {
            if self.edge(o).central {
                only &= self.going_down(o, travelled + len, max, lower, depth + 1);
                went = true;
            }
        }
        went && only
    }

    fn apply_transitions(&mut self) {
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let e = *self.edge(i);
            if e.dead || self.edge(e.twin).ends == NONE {
                continue;
            }
            let at = self.edge(e.twin).ends as usize;
            let list = std::mem::take(&mut self.ends[at]);
            if list.is_empty() {
                continue;
            }
            let len = self.len(i);
            if e.ends == NONE {
                self.e[i as usize].ends = self.ends.len() as u32;
                self.ends.push(SmallVec::new());
            }
            let own = self.edge(i).ends as usize;
            self.ends[own].extend(list.into_iter().map(|t| End { pos: len - t.pos, ..t }));
        }
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let e = *self.edge(i);
            if e.dead || e.ends == NONE {
                continue;
            }
            let mut list = std::mem::take(&mut self.ends[e.ends as usize]);
            list.sort_by_key(|t| t.pos);
            let (a, b) = (self.n[e.from as usize].p, self.n[e.to as usize].p);
            let ab = sub(b, a);
            let len = ab.len();
            let mut last = i;
            for t in list {
                let beads = if t.low { t.lower } else { t.lower + 1 };
                let close = if t.pos < len / 2 { e.from } else { e.to };
                if (t.pos < SNAP || t.pos > len - SNAP) && self.n[close as usize].beads == beads {
                    self.n[close as usize].ratio = 0.0;
                    continue;
                }
                last = self.insert_node(last, add(a, ab.normal(t.pos)), beads);
            }
        }
    }

    fn insert_node(&mut self, edge: u32, p: Pt, beads: i32) -> u32 {
        let mid = self.node(p);
        let twin = self.edge(edge).twin;
        let (first, second) = self.insert_rib(edge, mid);
        let (twin_first, twin_second) = self.insert_rib(twin, mid);
        self.e[first as usize].twin = twin_second;
        self.e[twin_second as usize].twin = first;
        self.e[second as usize].twin = twin_first;
        self.e[twin_first as usize].twin = second;
        self.n[mid as usize].beads = beads;
        second
    }

    fn insert_rib(&mut self, first: u32, mid: u32) -> (u32, u32) {
        let old = *self.edge(first);
        let (mut a, mut b) = (first, first);
        while self.edge(a).prev != NONE {
            a = self.edge(a).prev;
        }
        while self.edge(b).next != NONE {
            b = self.edge(b).next;
        }
        let p = self.n[mid as usize].p;
        let px = closest_on_segment(p, self.from(a).p, self.to(b).p);
        self.n[mid as usize].r = dist(p, px) as i32;
        self.n[mid as usize].ratio = 0.0;
        let source = self.node(px);
        self.n[source as usize].r = 0;
        let second = self.new_edge(mid, old.to);
        let outward = self.new_edge(mid, source);
        let inward = self.new_edge(source, mid);
        {
            let e = &mut self.e[first as usize];
            (e.to, e.next, e.central, e.ends) = (mid, outward, true, NONE);
        }
        {
            let e = &mut self.e[outward as usize];
            (e.prev, e.twin) = (first, inward);
        }
        {
            let e = &mut self.e[inward as usize];
            (e.next, e.twin) = (second, outward);
        }
        {
            let e = &mut self.e[second as usize];
            (e.prev, e.next, e.central) = (inward, old.next, true);
        }
        if old.next != NONE {
            self.e[old.next as usize].prev = second;
            self.n[old.to as usize].edge = old.next;
        }
        self.n[old.from as usize].edge = first;
        self.n[mid as usize].edge = outward;
        self.n[source as usize].edge = inward;
        (first, second)
    }

    fn keep(&mut self, b: Beading) -> u32 {
        self.beadings.push(Propagated { b, to_bottom: 0, from_top: 0, upward_only: false });
        self.beadings.len() as u32 - 1
    }

    fn make_lines(&mut self) {
        let mut mids: Vec<((Reverse<i32>, bool, C), u32)> = vec![];
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let e = *self.edge(i);
            if e.dead || e.prev == NONE || e.next == NONE || !self.upward(i) {
                continue;
            }
            let flat = self.from(i).r == self.to(i).r;
            let from_up = if flat {
                let (a, b) = (self.dist_to_go_up(i, 0), self.dist_to_go_up(e.twin, 0));
                a.unwrap_or(C::MAX).min(b.unwrap_or(C::MAX)) - self.len(i)
            } else {
                0
            };
            mids.push(((Reverse(self.to(i).r), !flat, from_up), i));
        }
        mids.sort_by_key(|m| m.0);
        for i in 0..self.n.len() {
            let n = self.n[i];
            if n.beads <= 0 || n.edge == NONE {
                continue;
            }
            let (t, c) = (n.r as C * 2, n.beads as C);
            let mut b = self.s.beads.compute(t, c);
            if n.ratio != 0.0 {
                b = interpolate(&b, 1.0 - n.ratio, &self.s.beads.compute(t, c + 1));
            }
            self.n[i].beading = self.keep(b);
        }
        // Up along the skeleton, then down to the outline
        for &(_, e) in mids.iter().rev() {
            let (from, to) = (*self.from(e), *self.to(e));
            if to.beads >= 0 || from.beading == NONE || to.beading != NONE {
                continue;
            }
            let mut b = self.beadings[from.beading as usize].clone();
            b.to_bottom += self.len(e);
            b.upward_only = true;
            self.beadings.push(b);
            let to = self.edge(e).to as usize;
            self.n[to].beading = self.beadings.len() as u32 - 1;
        }
        for &(_, e) in &mids {
            if self.edge(e).central {
                continue;
            }
            let (a, b) = (self.from(e), self.to(e));
            let e = if a.r == b.r && a.beading != NONE && b.beading == NONE { self.edge(e).twin } else { e };
            self.propagate_down(e);
        }
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            if !self.edge(i).dead {
                self.junctions_on(i);
            }
        }
        self.connect();
        self.dots();
    }

    fn propagate_down(&mut self, e: u32) {
        let len = self.len(e);
        let top = self.beading_at(self.edge(e).to);
        let from = self.edge(e).from as usize;
        let own = self.n[from].beading;
        if own == NONE {
            let mut b = self.beadings[top as usize].clone();
            b.from_top += len;
            self.beadings.push(b);
            self.n[from].beading = self.beadings.len() as u32 - 1;
            return;
        }
        let (t, b) = (&self.beadings[top as usize], &self.beadings[own as usize]);
        let total = t.from_top + len + b.to_bottom;
        let ratio = (b.to_bottom as f64 / total.min(self.s.propagation_dist).max(1) as f64).max(0.0);
        if ratio >= 1.0 {
            let mut c = t.clone();
            c.from_top += len;
            self.beadings[own as usize] = c;
        } else {
            let m = interpolate_at(&t.b, ratio, &b.b, self.n[from].r as C);
            self.beadings[own as usize] = Propagated { b: m, to_bottom: 0, from_top: 0, upward_only: false };
        }
    }

    fn beading_at(&mut self, n: u32) -> u32 {
        let node = self.n[n as usize];
        if node.beading != NONE {
            return node.beading;
        }
        if node.beads == -1 {
            if let Some(b) = self.nearest_beading(n, 100) {
                return b;
            }
            let mut d = C::MAX;
            let mut e = node.edge;
            for _ in 0..1000 {
                if e == NONE {
                    break;
                }
                d = d.min(self.to(e).r as C + self.len(e));
                e = self.around(e);
                if e == node.edge {
                    break;
                }
            }
            self.n[n as usize].beads = self.s.beads.count(if d == C::MAX { 0 } else { d * 2 }) as i32;
        }
        let b = self.s.beads.compute(node.r as C * 2, self.n[n as usize].beads as C);
        let b = self.keep(b);
        self.n[n as usize].beading = b;
        b
    }

    fn nearest_beading(&self, n: u32, max: C) -> Option<u32> {
        let mut heap = crate::stl::Queue::new(|a: &(C, u32), b: &(C, u32)| a.0 > b.0);
        let first = self.n[n as usize].edge;
        let mut e = first;
        for _ in 0..1000 {
            if e == NONE {
                break;
            }
            heap.push((self.len(e), e));
            e = self.around(e);
            if e == first {
                break;
            }
        }
        for _ in 0..1000 {
            let (d, e) = heap.pop()?;
            if d > max {
                return None;
            }
            if self.to(e).beading != NONE {
                return Some(self.to(e).beading);
            }
            for o in self.onward(e) {
                heap.push((d + self.len(o), o));
            }
        }
        None
    }

    /// Where the lines cross an edge, from the skeleton out.
    fn junctions_on(&mut self, i: u32) {
        let (a, b) = (*self.to(i), *self.from(i));
        if b.r >= a.r || (a.beads == b.beads && b.beads >= 0) {
            return;
        }
        let beading = self.beading_at(self.edge(i).to) as usize;
        let start = self.junctions.len() as u32;
        let (start_r, end_r) = (a.r as C, b.r as C);
        let bead = &self.beadings[beading].b;
        let n = bead.at.len();
        let ab = sub(b.p, a.p);
        let mut k = (n.max(1) as isize - 1) / 2;
        if n == 0 {
            k = -1;
        }
        while k >= 0 && bead.at[k as usize] > start_r + 1 {
            k -= 1;
        }
        // The very middle is easily missed by a micron.
        let up = (k + 1) as usize;
        if up < n && bead.at[up] <= start_r + 5 && bead.thickness < start_r + 5 {
            k += 1;
        }
        while k >= 0 {
            let r = bead.at[k as usize];
            if r < end_r {
                break;
            }
            let p = if r > start_r - 5 { a.p } else { add(a.p, ab.mul(r - start_r, end_r - start_r)) };
            self.junctions.push(Junction { p, w: bead.widths[k as usize] as i32, inset: k as u16 });
            k -= 1;
        }
        self.e[i as usize].junctions = (start, self.junctions.len() as u32 - start);
    }

    fn on(&self, e: u32) -> &[Junction] {
        let (at, n) = self.edge(e).junctions;
        if at == NONE {
            &[]
        } else {
            &self.junctions[at as usize..(at + n) as usize]
        }
    }

    fn connect(&mut self) {
        let mut done = vec![false; self.e.len()];
        let mut passed = vec![false; self.e.len()];
        let mut from: Vec<Junction> = vec![];
        let mut to: Vec<Junction> = vec![];
        // The original takes them from a set of addresses in memory. What comes out of that first is
        // what went in last, unless two addresses happen to fall together.
        for k in (0..self.e.len()).rev() {
            let first = self.nth_edge(k);
            if self.edge(first).dead || self.edge(first).prev != NONE || done[first as usize] {
                continue;
            }
            let mut start = first;
            let mut new_domain = true;
            loop {
                done[start as usize] = true;
                // The highest spot of the quad
                let (mut end, mut peak, mut max) = (start, start, -1);
                let mut e = start;
                loop {
                    if self.to(e).r > max {
                        max = self.to(e).r;
                        peak = e;
                    }
                    end = if self.edge(e).next == NONE { e } else { end };
                    if self.edge(e).next == NONE {
                        break;
                    }
                    e = self.edge(e).next;
                }
                if self.edge(peak).next == NONE && self.to(peak).r - 5 < self.from(peak).r {
                    peak = self.edge(peak).prev;
                }
                if peak != NONE && self.edge(peak).next != NONE {
                    let down = self.edge(peak).next;
                    from.clear();
                    from.extend_from_slice(self.on(peak));
                    to.clear();
                    to.extend_from_slice(self.on(self.edge(down).twin));
                    let extend = |v: &mut Vec<Junction>, more: &[Junction]| {
                        if let Some(m) = more.first() {
                            while v.last().is_some_and(|l| l.inset <= m.inset) {
                                v.pop();
                            }
                        }
                        v.extend_from_slice(more);
                    };
                    if self.edge(peak).prev != NONE {
                        extend(&mut from, self.on(self.edge(peak).prev));
                    }
                    if self.edge(down).next != NONE {
                        extend(&mut to, self.on(self.edge(self.edge(down).next).twin));
                    }
                    let n = from.len().min(to.len());
                    let (sn, en) = (self.edge(start).to, self.edge(end).from);
                    let odd_at = |g: &Self, n: u32, p: Pt| {
                        let n = &g.n[n as usize];
                        n.beads > 0 && n.beads % 2 == 1 && n.ratio == 0.0 && shorter(sub(p, n.p), 5)
                    };
                    for k in 0..n {
                        let (a, b) = (from[from.len() - 1 - k], to[to.len() - 1 - k]);
                        let (ao, bo) =
                            if k == n - 1 { (odd_at(self, sn, a.p), odd_at(self, en, b.p)) } else { (false, false) };
                        let odd = ao && bo;
                        let next = self.edge(start).next;
                        if odd && passed[self.edge(next).twin as usize] {
                            continue;
                        }
                        let a3 = ao && self.crossing(sn);
                        let b3 = bo && self.crossing(en);
                        passed[next as usize] = true;
                        self.segment(a, b, odd, new_domain, a3, b3);
                    }
                }
                new_domain = false;
                start = self.edge(end).twin;
                if start == first || start == NONE || done[start as usize] || self.edge(start).prev != NONE {
                    break;
                }
            }
        }
    }

    fn segment(&mut self, a: Junction, b: Junction, odd: bool, new: bool, a3: bool, b3: bool) {
        if a == b {
            return;
        }
        let i = a.inset as usize;
        if i >= self.out.len() {
            self.out.resize_with(i + 1, Vec::new);
        }
        let near = |x: &Junction, y: &Junction| shorter(sub(x.p, y.p), 10) && (x.w - y.w).abs() < 10;
        if let Some(l) = self.out[i].last_mut().filter(|l| !new && l.odd == odd) {
            let end = *l.j.last().unwrap();
            if near(&end, &a) && !a3 {
                l.j.push(b);
                return;
            }
            if near(&end, &b) && !b3 {
                l.j.push(a);
                return;
            }
        }
        self.out[i].push(Line { inset: a.inset, odd, closed: false, j: vec![a, b] });
    }

    /// Spots too round and small for a line get a dot.
    fn dots(&mut self) {
        use std::f64::consts::TAU;
        let wrap = |a: f64| (a % TAU + TAU) % TAU;
        let dot = |p: Pt, w: C, inset: usize| {
            let r = (w / 8) as f64;
            let j = (0..=6)
                .map(|i| wrap((i % 6) as f64 * wrap(TAU / 6.0)))
                .map(|a| Junction {
                    p: pt(p.x as C + near(r * a.cos()), p.y as C + near(r * a.sin())),
                    w: w as i32,
                    inset: inset as u16,
                })
                .collect();
            Line { inset: inset as u16, odd: true, closed: false, j }
        };
        let mut centres: Vec<(V, C, C)> = vec![];
        for k in 0..self.n.len() {
            let i = self.nth_node(k);
            let n = self.n[i as usize];
            if n.beading == NONE || n.edge == NONE {
                continue;
            }
            let b = &self.beadings[n.beading as usize].b;
            let k = b.widths.len();
            if k % 2 != 1 || !self.local_maximum(i, true) {
                continue;
            }
            let w = b.widths[k / 2];
            if self.central_edges(i) == 0 {
                if self.out.len() <= k / 2 {
                    self.out.resize_with(k / 2 + 1, Vec::new);
                }
                self.out[k / 2].push(dot(n.p, w, k / 2));
                continue;
            }
            let max = self.s.beads.inner * 3 / 2;
            let v = V { x: n.p.x as C, y: n.p.y as C };
            // The original forgets to divide the sum by how many there are, so a third never joins.
            match centres.iter_mut().find(|c| V { x: c.0.x - v.x, y: c.0.y - v.y }.len2() < max * max) {
                Some(c) => *c = (V { x: c.0.x + v.x, y: c.0.y + v.y }, c.1 + w, c.2 + 1),
                None => centres.push((v, w, 1)),
            }
        }
        let empty = match self.out.first() {
            None => true,
            Some(l) => {
                let min = l.iter().flat_map(|l| &l.j).map(|j| j.w as C).min().unwrap_or(0);
                l.iter().map(Line::length).sum::<C>() <= min / 2
            }
        };
        if empty {
            if self.out.is_empty() {
                self.out.push(vec![]);
            }
            self.out[0] = centres.iter().map(|c| dot(pt(c.0.x / c.2, c.0.y / c.2), c.1 / c.2, 0)).collect();
        }
    }
}

fn interpolate(l: &Beading, ratio: f64, r: &Beading) -> Beading {
    let mut out = if l.thickness > r.thickness { l.clone() } else { r.clone() };
    let other = 1.0 - ratio;
    for i in 0..l.widths.len().min(r.widths.len()) {
        out.widths[i] = if l.widths[i] == 0 || r.widths[i] == 0 {
            0
        } else {
            (ratio * l.widths[i] as f64 + other * r.widths[i] as f64) as C
        };
        out.at[i] = (ratio * l.at[i] as f64 + other * r.at[i] as f64) as C;
    }
    out
}

fn interpolate_at(l: &Beading, ratio: f64, r: &Beading, radius: C) -> Beading {
    let out = interpolate(l, ratio, r);
    let Some(i) = l.at.iter().rposition(|&a| radius > a) else {
        return out;
    };
    if i + 1 == l.at.len() || i >= out.at.len() || i >= r.at.len() || out.at[i] <= radius {
        return out;
    }
    let ratio = (radius - r.at[i]) as f64 / (l.at[i] - r.at[i]) as f64;
    interpolate(l, (ratio + 0.1).min(1.0), r)
}

/// `VoronoiUtils::discretizeParabola`: the border between a corner and a straight side.
fn parabola(p: Pt, seg: Seg, s: Pt, e: Pt, step: C, angle: f64) -> SmallVec<[Pt; 8]> {
    let (a, b) = (seg.from, seg.to);
    let ab = sub(b, a);
    let len = ab.len().max(1);
    let (sx, ex) = (sub(s, a).dot(ab) / len, sub(e, a).dot(ab) / len);
    let px = sub(p, a).dot(ab) / len;
    let foot = closest_on_line(p, a, b);
    let down = sub(foot, p);
    let d = down.len();
    let mut out: SmallVec<[Pt; 8]> = SmallVec::new();
    out.push(s);
    if d == 0 {
        out.push(e);
        return out;
    }
    // `PointMatrix`, whose length is not rounded as `d` is
    let (ux, uy) = (-down.y as f64, down.x as f64);
    let f = (ux * ux + uy * uy).sqrt();
    let (ux, uy) = (ux / f, uy / f);
    let place = |x: C, y: C| {
        let (x, y) = (x as f64, y as f64);
        pt(foot.x as C + near(x * ux + y * -uy), foot.y as C + near(x * uy + y * ux))
    };
    let mark = ((angle * 0.5).atan() * d as f64) as C;
    let h = mark * mark / (2 * d) + d / 2;
    let dir = if sx > ex { -1 } else { 1 };
    // The marks in the order they are passed
    let (m0, m1) = (-mark * dir, mark * dir);
    let (s0, e0) = ((sx - px) * dir, (ex - px) * dir);
    let mut first = -mark > s0 && -mark < e0;
    let mut last = mark > s0 && mark < e0;
    let mut apex = s0 < -10 && e0 > 10;
    let count = ((ex - sx).abs() as f64 / step as f64 + 0.5) as C;
    for i in 1..count {
        let x = sx + (ex - sx) * i / count - px;
        let y = x * x / (2 * d) + d / 2;
        if first && m0 * dir < x * dir {
            out.push(place(m0, h));
            first = false;
        }
        if apex && x * dir > 0 {
            out.push(place(0, d / 2));
            apex = false;
        }
        if last && m1 * dir < x * dir {
            out.push(place(m1, h));
            last = false;
        }
        out.push(place(x, y));
    }
    if apex {
        out.push(place(0, d / 2));
    }
    if last {
        out.push(place(m1, h));
    }
    out.push(e);
    out
}

/// The border between two corners.
fn between_points(l: Pt, r: Pt, s: Pt, e: Pt, step: C, angle: f64) -> SmallVec<[Pt; 8]> {
    let lr = sub(r, l);
    let d = lr.len();
    let mut out: SmallVec<[Pt; 8]> = SmallVec::new();
    out.push(s);
    let middle = pt((l.x as C + r.x as C) / 2, (l.y as C + r.y as C) / 2);
    let axis = lr.left();
    let len = axis.len().max(1);
    let x_of = |p: Pt| sub(p, middle).dot(axis) / len;
    let bound = 0.5 / ((std::f64::consts::PI - angle) * 0.5).tan();
    let mark = (d as f64 * bound) as C;
    let (sx, ex) = (x_of(s), x_of(e));
    let dir = if sx > ex { -1 } else { 1 };
    let at = |x: C| add(middle, axis.mul(x, len));
    let mut first = -mark > sx * dir;
    let mut last = mark > sx * dir;
    let se = sub(e, s);
    let mut count = (se.len() + step / 2) / step;
    count += count % 2;
    for i in 1..count {
        let here = add(s, se.mul(i, count));
        let x = x_of(here) * dir;
        if first && -mark < x {
            out.push(at(-mark * dir));
            first = false;
        }
        if last && mark < x {
            out.push(at(mark * dir));
            last = false;
        }
        out.push(here);
    }
    if last && mark < ex * dir {
        out.push(at(mark * dir));
    }
    out.push(e);
    out
}
