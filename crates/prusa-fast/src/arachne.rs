//! Walls whose line width follows the space there is: PrusaSlicer's `SkeletalTrapezoidation`.
//!
//! The Voronoi diagram of the outline is cut into quads along its skeleton. Each spot on the skeleton knows its distance to
//! the outline, which decides how many lines fit there, and the lines are drawn across the quads. The original links nodes
//! in memory with pointers; here nodes and edges sit in two arrays and refer to each other by index. It started as that of
//! `cura-engine`, but PrusaSlicer's differs in places, and counts with other numbers.

use crate::beading::{Beading, Strategy};
use crate::clipper::Pt;
use crate::diagram::{Cell, Skeleton, Source, NONE};
use crate::geo::*;
use crate::math::tan;
use boostvoronoi::utils::sort::{sort, Queue};
use smallvec::SmallVec;
use std::cell::Cell as Flag;

/// A point of a wall, with the width of the line there.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Junction {
    pub p: Pt,
    pub w: i32,
    pub inset: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub inset: u32,
    /// A single line down the middle, not a loop around something.
    pub odd: bool,
    pub closed: bool,
    pub j: Vec<Junction>,
}

#[derive(Clone, Copy)]
struct Node {
    p: Pt,
    r: i32,
    beads: i32,
    /// How far this spot is on the way from `beads` to one more.
    ratio: f32,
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
    to_bottom: i32,
    from_top: i32,
}

pub struct Settings<'a> {
    pub beads: &'a Strategy,
    pub step: C,
    pub filter_dist: C,
    pub filter_deviation: C,
    pub propagation_dist: i32,
    /// The six corners of a dot of some radius
    pub dot: &'a dyn Fn(i32) -> [Pt; 6],
}

const SNAP: C = 20_000;
/// How deep the original may go into a question about its neighbours. It has no such bound, but its stack has one.
const DEEP: u32 = 50_000;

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
    /// Something came up that the original is not made for either.
    odd: Flag<bool>,
}

/// The skeleton of an outline, before anything about lines went into it
#[derive(Default)]
pub struct Bones {
    n: Vec<Node>,
    e: Vec<Edge>,
    built: (usize, usize),
}

impl<'a> Graph<'a> {
    fn new(s: &'a Settings<'a>, bones: &Bones) -> Graph<'a> {
        let room = |n: usize| n + n / 8;
        let mut g = Graph {
            n: Vec::with_capacity(room(bones.n.len())),
            e: Vec::with_capacity(room(bones.e.len())),
            s,
            mids: vec![],
            ends: vec![],
            beadings: vec![],
            junctions: vec![],
            next_id: 0,
            out: vec![],
            built: bones.built,
            odd: Flag::new(false),
        };
        g.n.extend_from_slice(&bones.n);
        g.e.extend_from_slice(&bones.e);
        g
    }
}

/// None if something is odd about the outline
pub fn bones(d: &Skeleton, s: &Settings) -> Option<Bones> {
    let mut g = Graph::new(s, &Bones::default());
    g.construct(d)?;
    Some(Bones { n: g.n, e: g.e, built: g.built })
}

/// The walls inside an outline, from the outer one in. None if something is odd about it
pub fn walls(bones: &Bones, s: &Settings) -> Option<Vec<Vec<Line>>> {
    let mut g = Graph::new(s, bones);
    g.mark_central();
    g.count_beads();
    g.fill_gaps_between_central();
    g.make_transitions();
    g.make_lines();
    (!g.odd.get()).then_some(g.out)
}

impl Graph<'_> {
    // The original keeps nodes and edges in lists. While it builds the skeleton it adds to the front,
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
    fn deep(&self, depth: u32) -> bool {
        if depth > DEEP {
            self.odd.set(true);
        }
        depth > DEEP
    }
    fn node(&mut self, p: Pt) -> u32 {
        self.n.push(Node { p, r: -1, beads: -1, ratio: 0.0, edge: NONE, beading: NONE });
        self.n.len() as u32 - 1
    }
    fn new_edge(&mut self, from: u32, to: u32) -> u32 {
        self.e.push(Edge { from, to, ..EDGE });
        self.e.len() as u32 - 1
    }

    /// `makeNode`
    fn node_at(&mut self, of: &mut [u32], v: u32, p: Pt) -> u32 {
        if of[v as usize] == NONE {
            of[v as usize] = self.node(p);
        }
        of[v as usize]
    }

    fn construct(&mut self, d: &Skeleton) -> Option<()> {
        self.n.reserve(d.sides.len() * 6);
        self.e.reserve(d.sides.len() * 16);
        let mut edge_of = vec![NONE; d.edges.len()];
        let mut node_of = vec![NONE; d.at.len()];
        let cut = Cut::new(self.s, d);
        let mut points: SmallVec<[Pt; 8]> = SmallVec::new();
        for cell in &d.cells {
            if cell.edge == NONE {
                continue;
            }
            let (source_a, source_b, start, end);
            if let Some(p) = d.corner(cell) {
                match around_corner(d, cell, p) {
                    None => return None,
                    Some(None) => continue,
                    Some(Some((s, e))) => (start, end) = (s, e),
                }
                (source_a, source_b) = (p, p);
            } else {
                let s = &d.sides[cell.side as usize];
                (source_a, source_b) = (s.to, s.from);
                (start, end) = (cell.start, cell.end);
            }
            if start == NONE || end == NONE {
                continue;
            }
            // Walk the inside of the cell.
            let mut prev = NONE;
            let mut e = start;
            loop {
                if d.infinite(e) {
                    return None;
                }
                // What `transferEdge` does: copy the other side if it is there, or cut it up here.
                let other = edge_of[Skeleton::half(e) as usize];
                if other != NONE {
                    let end_node = node_of[d.v1(e) as usize];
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
                            return None;
                        }
                        self.rib(&mut prev, source_a, source_b);
                        t = self.edge(self.edge(p).twin).prev;
                    }
                } else {
                    points.clear();
                    cut.edge(e, &mut points);
                    let mut from = if prev != NONE {
                        self.edge(prev).to
                    } else {
                        self.node_at(&mut node_of, d.v0(e), d.at[d.v0(e) as usize])
                    };
                    for (i, &p) in points.iter().enumerate().skip(1) {
                        let last = i == points.len() - 1;
                        let to = if last {
                            self.node_at(&mut node_of, d.v1(e), d.at[d.v1(e) as usize])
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
                    let v = node_of[d.v0(e) as usize];
                    self.n[v as usize].r = 0;
                }
                if e == end {
                    let to = self.edge(prev).to;
                    self.n[to as usize].r = 0;
                    break;
                }
                self.rib(&mut prev, source_a, source_b);
                e = d.edges[e as usize].next;
            }
        }
        if self.e.iter().any(|e| e.twin == NONE) {
            return None;
        }

        // Quads that start in the same pointed corner each get a node of their own.
        self.built = (self.n.len(), self.e.len());
        let mut seen = vec![false; self.n.len()];
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let Edge { prev, from, twin, .. } = *self.edge(i);
            if prev == NONE && std::mem::replace(&mut seen[from as usize], true) {
                let mut copy = self.n[from as usize];
                copy.edge = i;
                self.n.push(copy);
                let new = self.n.len() as u32 - 1;
                self.e[i as usize].from = new;
                self.e[twin as usize].to = new;
            }
        }
        self.collapse_small();
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let e = *self.edge(i);
            if !e.dead && e.prev == NONE {
                self.n[e.from as usize].edge = i;
            }
        }
        Some(())
    }

    /// Connects the end of `prev` straight to the outline and back.
    fn rib(&mut self, prev: &mut u32, a: Pt, b: Pt) {
        let to = self.edge(*prev).to;
        let p = on_line(self.n[to as usize].p, a, b).0;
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

    /// How far it is from the end of `e` to where it goes up
    fn dist_to_go_up(&self, e: u32) -> Option<C> {
        let mut best: Option<C> = None;
        let mut todo = vec![(e, 0, 0)];
        while let Some((e, far, depth)) = todo.pop() {
            let (a, b) = (self.from(e).r, self.to(e).r);
            let mut found = b > a;
            if b == a && !self.deep(depth) {
                let end = self.edge(e).twin;
                let mut o = self.edge(e).next;
                for _ in 0..1000 {
                    if o == end {
                        break;
                    }
                    if o == NONE {
                        found = true;
                        break;
                    }
                    todo.push((o, far + self.len(e), depth + 1));
                    o = self.around(o);
                }
            }
            if found {
                best = Some(best.map_or(far, |b| b.min(far)));
            }
        }
        best
    }
    fn upward(&self, e: u32) -> bool {
        let (a, b) = (self.from(e).r, self.to(e).r);
        if a != b {
            return b > a;
        }
        match (self.dist_to_go_up(e), self.dist_to_go_up(self.edge(e).twin)) {
            (Some(f), Some(b)) => f < b,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            _ => {
                let (a, b) = (self.from(e).p, self.to(e).p);
                (b.x, b.y) < (a.x, a.y)
            }
        }
    }
    fn can_go_up(&self, e: u32, strict: bool) -> bool {
        let mut todo: SmallVec<[(u32, u32); 8]> = SmallVec::from_slice(&[(e, 0)]);
        while let Some((e, depth)) = todo.pop() {
            let (a, b) = (self.from(e).r, self.to(e).r);
            if b > a {
                return true;
            }
            if b < a || strict || self.deep(depth) {
                continue;
            }
            let end = self.edge(e).twin;
            let mut o = self.edge(e).next;
            for _ in 0..1000 {
                if o == end {
                    break;
                }
                if o == NONE {
                    return true;
                }
                todo.push((o, depth + 1));
                o = self.around(o);
            }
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
            if self.can_go_up(e, strict) {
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
        let cap = crate::math::sin(self.s.beads.transition_angle as f64 * 0.5) as f32;
        for i in 0..self.e.len() as u32 {
            let e = *self.edge(i);
            if e.dead || e.twin < i {
                if !e.dead {
                    self.e[i as usize].central = self.edge(e.twin).central;
                }
                continue;
            }
            let (a, b) = (self.from(i), self.to(i));
            let central = !e.extra && a.r.max(b.r) >= least && ((b.r - a.r).abs() as f32) < self.len(i) as f32 * cap;
            self.e[i as usize].central = central;
        }
    }

    fn count_beads(&mut self) {
        for i in 0..self.e.len() {
            let e = self.e[i];
            if !e.dead && e.central {
                let n = &mut self.n[e.to as usize];
                n.beads = self.s.beads.count(n.r * 2);
            }
        }
        for i in 0..self.n.len() as u32 {
            if self.n[i as usize].edge != NONE && self.local_maximum(i, false) {
                let n = &mut self.n[i as usize];
                n.beads = self.s.beads.count(n.r * 2);
            }
        }
    }

    fn fill_gaps_between_central(&mut self) {
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            if !self.edge(i).dead && self.end_of_central(i) {
                let beads = self.to(i).beads;
                self.fill_gap(i, beads);
            }
        }
    }
    fn fill_gap(&mut self, mut to_edge: u32, beads: i32) -> bool {
        let mut way = vec![];
        let mut travelled = 0;
        let dissolve = loop {
            let r = self.to(to_edge).r;
            let next = self
                .onward(to_edge)
                .into_iter()
                .find(|&e| self.to(e).r >= r || shorter(sub(self.to(e).p, self.from(e).p), 10_000));
            let Some(next) = next else { break false };
            if self.deep(way.len() as u32) {
                break false;
            }
            way.push(next);
            travelled += self.len(next);
            let there = self.to(next).beads;
            if there == beads {
                break true;
            }
            if there >= 0 {
                break travelled < 400_000 && (there - beads).abs() == 1;
            }
            to_edge = next;
        };
        if dissolve {
            for next in way.into_iter().rev() {
                let Edge { twin, to, .. } = *self.edge(next);
                self.e[next as usize].central = true;
                self.e[twin as usize].central = true;
                let n = &mut self.n[to as usize];
                n.beads = self.s.beads.count(n.r * 2);
                n.ratio = 0.0;
            }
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
                let r = ((self.s.beads.transition(lower) / 2).min(b.r).max(a.r)) as C;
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
                let refs = self.nearby_transitions(start, mid, travelled, up).unwrap_or_default();
                let mut dissolve = !refs.is_empty();
                let (low, high) = (mid.lower, mid.lower + 1);
                for (e, id) in refs {
                    let (a, b) = if up { (high, low) } else { (low, high) };
                    self.dissolve_region(start, a, b);
                    let at = self.edge(e).mids;
                    self.mids[at as usize].retain(|m| m.id != id);
                }
                let (anchor, l) = (self.s.beads.anchor(low), self.s.beads.transition_length(low));
                let half = if up { (1.0 - anchor as f64) * l as f64 } else { (anchor * l as f32) as f64 } as C;
                dissolve |= self.filter_end(start, travelled, half, if up { low } else { high });
                if dissolve {
                    self.mids[m as usize].retain(|m| m.id != mid.id);
                }
            }
        }
    }

    /// The opposite changes close by, if there is one in every direction.
    fn nearby_transitions(&self, start: u32, origin: Mid, travelled: C, up: bool) -> Option<Vec<(u32, u32)>> {
        /// Edges that are still to look at from one place on, how far that is, and how many were found before it
        struct Place {
            edges: SmallVec<[u32; 6]>,
            next: usize,
            travelled: C,
            before: usize,
        }
        let mut found = vec![];
        let place = |start: u32, travelled: C, before: usize, depth: usize| {
            let far = travelled > self.s.filter_dist || self.deep(depth as u32);
            (!far).then(|| Place { edges: self.onward(start), next: 0, travelled, before })
        };
        let mut places = vec![place(start, travelled, 0, 0)?];
        loop {
            let depth = places.len();
            let Some(p) = places.last_mut() else { return Some(found) };
            let Some(&e) = p.edges.get(p.next) else {
                if depth > 1 && p.before == found.len() {
                    return None;
                }
                places.pop();
                continue;
            };
            p.next += 1;
            let travelled = p.travelled;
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
                places.push(place(e, travelled + len, found.len(), depth)?);
            }
        }
    }

    fn dissolve_region(&mut self, start: u32, from: i32, to: i32) {
        let mut todo = vec![start];
        while let Some(e) = todo.pop() {
            let n = self.edge(e).to as usize;
            if self.n[n].beads == from {
                self.n[n].beads = to;
                todo.extend(self.onward(e).into_iter().filter(|&e| self.edge(e).central));
            }
        }
    }

    fn filter_end(&mut self, start: u32, travelled: C, max: C, beads: i32) -> bool {
        struct Place {
            start: u32,
            edges: SmallVec<[u32; 6]>,
            next: usize,
            travelled: C,
            dissolve: bool,
        }
        let place = |g: &Self, start: u32, travelled: C, depth: usize| {
            if travelled > max || g.deep(depth as u32) {
                return None;
            }
            let mut edges = g.onward(start);
            edges.retain(|e| g.edge(*e).central);
            // The last one
            let dissolve = edges.is_empty() && travelled < max;
            Some(Place { start, edges, next: 0, travelled, dissolve })
        };
        let mut places: Vec<Place> = place(self, start, travelled, 0).into_iter().collect();
        loop {
            let depth = places.len();
            let Some(p) = places.last_mut() else { return false };
            if let Some(&e) = p.edges.get(p.next) {
                p.next += 1;
                let travelled = p.travelled + self.len(e);
                places.extend(place(self, e, travelled, depth));
                continue;
            }
            let (start, dissolve) = (p.start, p.dissolve);
            if dissolve {
                let n = self.edge(start).to as usize;
                self.n[n].beads = beads;
            }
            places.pop();
            match places.last_mut() {
                Some(p) => p.dissolve |= dissolve,
                None => return dissolve,
            }
        }
    }

    fn transition_ends(&mut self, e: u32, mid: C, lower: i32) {
        let len = self.len(e);
        let total = self.s.beads.transition_length(lower);
        let mid_rest = self.s.beads.anchor(lower);
        let anchor = mid_rest as f64;
        let half = (mid_rest * total as f32) as C;
        let start = len - mid;
        self.transition_end(self.edge(e).twin, start, start + half, half, anchor, 0.0, lower);
        let half = ((1.0 - anchor) * total as f64) as C;
        self.transition_end(e, mid, mid + half, half, anchor, 1.0, lower);
    }

    #[allow(clippy::too_many_arguments)]
    fn transition_end(&mut self, e: u32, start: C, end: C, half: C, start_rest: f64, end_rest: f64, lower: i32) {
        /// Where it goes on after an edge
        struct Place {
            e: u32,
            edges: SmallVec<[u32; 6]>,
            next: usize,
            end: C,
            rest: f32,
            several: bool,
            going_up: bool,
            only_down: bool,
            went: bool,
        }
        let mut places: Vec<Place> = vec![];
        let mut now = Some((e, start, end, start_rest));
        loop {
            // What came of the edge that was looked at last
            let mut done = None;
            if let Some((e, start, end, start_rest)) = now.take() {
                let len = self.len(e);
                if !self.edge(e).central || self.deep(places.len() as u32) {
                    done = Some(false);
                } else if end > len {
                    let rest = end_rest - (start_rest - end_rest) * (end - len) as f64 / (start - end) as f64;
                    let edges = self.onward(e);
                    let several = edges.iter().filter(|&&o| self.edge(o).central).count() > 1;
                    let going_up = end_rest > start_rest;
                    let (only_down, went) = (true, false);
                    let (end, rest) = (end - len, rest as f32);
                    places.push(Place { e, edges, next: 0, end, rest, several, going_up, only_down, went });
                } else {
                    let (up, pos) = if self.upward(e) { (e, end) } else { (self.edge(e).twin, len - end) };
                    if self.edge(up).ends == NONE {
                        self.e[up as usize].ends = self.ends.len() as u32;
                        self.ends.push(SmallVec::new());
                    }
                    let at = self.edge(up).ends as usize;
                    self.ends[at].push(End { pos, lower, low: end_rest == 0.0 });
                    done = Some(false);
                }
            }
            let Some(p) = places.last_mut() else { return };
            if let Some(only_down) = done {
                p.only_down &= only_down;
                p.went = true;
            }
            while let Some(&o) = p.edges.get(p.next) {
                p.next += 1;
                let far = p.end + half;
                if self.edge(o).central && !(p.several && p.going_up && self.going_down(o, far, lower)) {
                    now = Some((o, 0, p.end, p.rest as f64));
                    break;
                }
            }
            if now.is_some() {
                continue;
            }
            if let Some(p) = places.pop() {
                if !p.going_up || (p.went && !p.only_down) {
                    let n = self.edge(p.e).to as usize;
                    self.n[n].ratio = p.rest;
                    self.n[n].beads = lower;
                }
                if let Some(before) = places.last_mut() {
                    before.only_down &= p.only_down;
                    before.went = true;
                }
            }
        }
    }

    /// Whether it goes down in every direction
    fn going_down(&self, e: u32, max: C, lower: i32) -> bool {
        let mut todo: SmallVec<[(u32, C, u32); 8]> = SmallVec::from_slice(&[(e, 0, 0)]);
        while let Some((e, travelled, depth)) = todo.pop() {
            let (a, b) = (self.from(e), self.to(e));
            if b.r == 0 {
                continue;
            }
            if b.beads > lower + 1 || self.deep(depth) {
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
                        continue;
                    }
                }
            }
            if travelled + len > max {
                return false;
            }
            if b.beads <= lower && !(b.beads == lower && b.ratio > 0.0) {
                continue;
            }
            let before = todo.len();
            let next = self.onward(e).into_iter().filter(|&o| self.edge(o).central);
            todo.extend(next.map(|o| (o, travelled + len, depth + 1)));
            if todo.len() == before {
                return false;
            }
        }
        true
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
                last = self.insert_node(
                    last,
                    add(a, if len < 1 { V { x: t.pos, y: 0 } } else { ab.mul(t.pos, len) }),
                    beads,
                );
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
        let px = on_segment(p, self.from(a).p, self.to(b).p);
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
        self.beadings.push(Propagated { b, to_bottom: 0, from_top: 0 });
        self.beadings.len() as u32 - 1
    }

    fn make_lines(&mut self) {
        #[derive(Clone, Copy)]
        struct Upward {
            r: i32,
            flat: bool,
            from_up: C,
            e: u32,
        }
        let mut mids: Vec<Upward> = vec![];
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            let e = *self.edge(i);
            if e.dead || e.prev == NONE || e.next == NONE || !self.upward(i) {
                continue;
            }
            let flat = self.from(i).r == self.to(i).r;
            let from_up = if flat {
                let max = i32::MAX as C;
                let (a, b) = (self.dist_to_go_up(i), self.dist_to_go_up(e.twin));
                a.unwrap_or(max).min(b.unwrap_or(max)) - self.len(i)
            } else {
                0
            };
            mids.push(Upward { r: self.to(i).r, flat, from_up, e: i });
        }
        sort(&mut mids, |a, b| {
            if a.r == b.r {
                if a.flat && b.flat {
                    return a.from_up < b.from_up;
                } else if a.flat || b.flat {
                    return a.flat;
                }
            }
            a.r > b.r
        });
        for i in 0..self.n.len() {
            let n = self.n[i];
            if n.beads <= 0 || n.edge == NONE {
                continue;
            }
            let (t, c) = (n.r * 2, n.beads);
            let mut b = self.s.beads.compute(t, c);
            if n.ratio != 0.0 {
                b = interpolate(&b, 1.0 - n.ratio as f64, &self.s.beads.compute(t, c + 1));
            }
            self.n[i].beading = self.keep(b);
        }
        // Up along the skeleton, then down to the outline
        for &Upward { e, .. } in mids.iter().rev() {
            let (from, to) = (*self.from(e), *self.to(e));
            if to.beads >= 0 || from.beading == NONE || to.beading != NONE {
                continue;
            }
            let mut b = self.beadings[from.beading as usize].clone();
            b.to_bottom += self.len(e) as i32;
            self.beadings.push(b);
            let to = self.edge(e).to as usize;
            self.n[to].beading = self.beadings.len() as u32 - 1;
        }
        for &Upward { e, .. } in &mids {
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
        let len = self.len(e) as i32;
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
        let ratio = ((b.to_bottom as f32 / total.min(self.s.propagation_dist) as f32) as f64).max(0.0);
        if ratio >= 1.0 {
            let mut c = t.clone();
            c.from_top += len;
            self.beadings[own as usize] = c;
        } else {
            let m = interpolate_at(&t.b, ratio, &b.b, self.n[from].r);
            self.beadings[own as usize] = Propagated { b: m, to_bottom: 0, from_top: 0 };
        }
    }

    fn beading_at(&mut self, n: u32) -> u32 {
        let node = self.n[n as usize];
        if node.beading != NONE {
            return node.beading;
        }
        if node.beads == -1 {
            if let Some(b) = self.nearest_beading(n, 100_000) {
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
            if d == C::MAX {
                self.odd.set(true);
                d = 0;
            }
            self.n[n as usize].beads = self.s.beads.count(d as i32 * 2);
        }
        let b = self.s.beads.compute(node.r * 2, self.n[n as usize].beads);
        let b = self.keep(b);
        self.n[n as usize].beading = b;
        b
    }

    fn nearest_beading(&self, n: u32, max: C) -> Option<u32> {
        let mut heap = Queue::new(|a: &(C, u32), b: &(C, u32)| a.0 > b.0);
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
        while k >= 0 && bead.at[k as usize] as C > start_r + 1 {
            k -= 1;
        }
        // The very middle is easily missed by a micron.
        let up = (k + 1) as usize;
        if up < n && (bead.at[up] as C) <= start_r + 5000 && (bead.thickness as C) < start_r + 5000 {
            k += 1;
        }
        while k >= 0 {
            let r = bead.at[k as usize] as C;
            if r < end_r {
                break;
            }
            let p = if r > start_r - 5000 { a.p } else { add(a.p, ab.mul(r - start_r, end_r - start_r)) };
            self.junctions.push(Junction { p, w: bead.widths[k as usize], inset: k as u32 });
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
        let mut passed = vec![false; self.e.len()];
        let mut from: Vec<Junction> = vec![];
        let mut to: Vec<Junction> = vec![];
        // `ankerl::unordered_dense::set`: whatever leaves, the last one takes its place.
        let mut left: Vec<u32> = Vec::with_capacity(self.e.len() / 4);
        let mut place = vec![NONE; self.e.len()];
        for k in 0..self.e.len() {
            let i = self.nth_edge(k);
            if !self.edge(i).dead && self.edge(i).prev == NONE {
                place[i as usize] = left.len() as u32;
                left.push(i);
            }
        }
        while let Some(&first) = left.first() {
            let mut start = first;
            let mut new_domain = true;
            let mut turns = 0;
            loop {
                let at = std::mem::replace(&mut place[start as usize], NONE);
                if at != NONE {
                    left.swap_remove(at as usize);
                    if let Some(&moved) = left.get(at as usize) {
                        place[moved as usize] = at;
                    }
                }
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
                if self.edge(peak).next == NONE && self.to(peak).r - 5000 < self.from(peak).r {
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
                        n.beads > 0 && n.beads % 2 == 1 && n.ratio == 0.0 && shorter(sub(p, n.p), 5000)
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
                if start == first {
                    break;
                }
                turns += 1;
                if start == NONE || turns > self.e.len() {
                    self.odd.set(true);
                    return;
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
        let near = |x: &Junction, y: &Junction| shorter(sub(x.p, y.p), 10_000) && (x.w - y.w).abs() < 10_000;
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
        for k in 0..self.n.len() {
            let i = self.nth_node(k);
            let n = self.n[i as usize];
            if n.beading == NONE || n.edge == NONE {
                continue;
            }
            let b = &self.beadings[n.beading as usize].b;
            let k = b.widths.len();
            if k % 2 != 1 || !self.local_maximum(i, true) || self.central_edges(i) != 0 {
                continue;
            }
            let (w, inset) = (b.widths[k / 2], k as u32 / 2);
            if self.out.len() <= k / 2 {
                self.out.resize_with(k / 2 + 1, Vec::new);
            }
            let at = |c: Pt| Pt { x: n.p.x.wrapping_add(c.x), y: n.p.y.wrapping_add(c.y) };
            let j = (self.s.dot)(w / 8).iter().map(|&c| Junction { p: at(c), w, inset }).collect();
            self.out[k / 2].push(Line { inset, odd: true, closed: false, j });
        }
    }
}

fn interpolate(l: &Beading, ratio: f64, r: &Beading) -> Beading {
    let mut out = if l.thickness > r.thickness { l.clone() } else { r.clone() };
    let other = (1.0 - ratio) as f32;
    for i in 0..l.widths.len().min(r.widths.len()) {
        out.widths[i] = if l.widths[i] == 0 || r.widths[i] == 0 {
            0
        } else {
            whole32(ratio * l.widths[i] as f64 + (other * r.widths[i] as f32) as f64)
        };
        out.at[i] = whole32(ratio * l.at[i] as f64 + (other * r.at[i] as f32) as f64);
    }
    out
}

fn interpolate_at(l: &Beading, ratio: f64, r: &Beading, radius: i32) -> Beading {
    let out = interpolate(l, ratio, r);
    let Some(i) = l.at.iter().rposition(|&a| radius > a) else {
        return out;
    };
    if i + 1 == l.at.len() || i >= out.at.len() || i >= r.at.len() || out.at[i] <= radius {
        return out;
    }
    let ratio = (radius - r.at[i]) as f32 / (l.at[i] - r.at[i]) as f32;
    interpolate(l, (ratio as f64 + 0.1).min(1.0) as f32 as f64, r)
}

/// `compute_point_cell_range` for a corner: the edges inside the outline, or none if the corner sticks into the outline. The
/// outer none stands for what the original is not made for.
#[allow(clippy::option_option)]
fn around_corner(d: &Skeleton, cell: &Cell, p: Pt) -> Option<Option<(u32, u32)>> {
    let first = cell.edge;
    if d.infinite(first) {
        return Some(None);
    }
    let (a, b) = (d.at[d.v0(first) as usize], d.at[d.v1(first) as usize]);
    let far = |p: Pt| p.x.unsigned_abs().max(p.y.unsigned_abs()) == i32::MAX as u32;
    if far(a) || far(b) {
        return Some(None);
    }
    let some = if a == p { b } else { a };
    let k = if cell.source == Source::From { cell.side } else { d.sides[cell.side as usize].next };
    let side = &d.sides[k as usize];
    if !in_corner(d.sides[side.prev as usize].from, side.from, side.to, some) {
        return Some(None);
    }
    let (mut start, mut end) = (NONE, NONE);
    let mut e = first;
    loop {
        if d.v1(e) == NONE {
            return None;
        }
        if d.at[d.v1(e) as usize] == p {
            start = d.edges[e as usize].next;
            end = e;
        }
        e = d.edges[e as usize].next;
        if e == first {
            break;
        }
    }
    Some((start != end).then_some((start, end)))
}

/// `is_point_inside_polygon_corner`
fn in_corner(a: Pt, b: Pt, c: Pt, q: Pt) -> bool {
    let way = |p: Pt| {
        let v = sub(p, b);
        let (x, y) = (v.x as f64, v.y as f64);
        let z = x * x + y * y;
        if z > 0.0 {
            let l = z.sqrt();
            (x / l, y / l)
        } else {
            (x, y)
        }
    };
    let dot = |a: (f64, f64), b: (f64, f64)| a.0 * b.0 + a.1 * b.1;
    let (ba, bc, bq) = (way(a), way(c), way(q));
    let left = (-bq.1, bq.0);
    let (na, nc) = (dot(ba, left), dot(bc, left));
    if (na > 0.0) != (nc > 0.0) {
        na > 0.0
    } else {
        let (a, c) = (dot(ba, bq), dot(bc, bq));
        if na > 0.0 {
            c < a
        } else {
            c >= a
        }
    }
}

/// Cuts up edges of the diagram, as the room there is changes along them.
struct Cut<'a> {
    d: &'a Skeleton,
    step: C,
    /// How far from the middle a wall between two corners gets steep enough to matter, and next to a side
    corners: f32,
    side: f64,
}
impl<'a> Cut<'a> {
    fn new(s: &Settings, d: &'a Skeleton) -> Cut<'a> {
        let angle = s.beads.transition_angle;
        let corners = (0.5 / tan((std::f64::consts::PI - angle as f64) * 0.5)) as f32;
        Cut { d, step: s.step, corners, side: crate::math::atan(angle as f64 * 0.5) }
    }

    /// `discretize`
    fn edge(&self, e: u32, out: &mut SmallVec<[Pt; 8]>) {
        let d = self.d;
        let (a, b) = (d.at[d.v0(e) as usize], d.at[d.v1(e) as usize]);
        let (one, two) = (d.edges[e as usize], d.edges[Skeleton::half(e) as usize]);
        let (l, r) = (&d.cells[one.cell as usize], &d.cells[two.cell as usize]);
        match (d.corner(l), d.corner(r)) {
            (None, None) => out.extend([a, b]),
            _ if !one.primary => out.extend([a, b]),
            (Some(p), None) => self.next_to_side(p, r.side, a, b, out),
            (None, Some(p)) => self.next_to_side(p, l.side, a, b, out),
            (Some(p), Some(q)) => self.between_corners(p, q, a, b, out),
        }
    }

    /// `VoronoiUtils::discretize_parabola`: the border between a corner and a straight side.
    fn next_to_side(&self, p: Pt, side: u32, s: Pt, e: Pt, out: &mut SmallVec<[Pt; 8]>) {
        let (a, b) = (self.d.sides[side as usize].from, self.d.sides[side as usize].to);
        let ab = sub(b, a);
        let len = ab.len();
        let (sx, ex) = (sub(s, a).dot(ab) / len, sub(e, a).dot(ab) / len);
        let px = sub(p, a).dot(ab) / len;
        let foot = on_line(p, a, b).0;
        let down = sub(foot, p);
        let d = down.len();
        out.push(s);
        if d == 0 {
            out.push(e);
            return;
        }
        let (ux, uy) = (-down.y as f64, down.x as f64);
        let f = (ux * ux + uy * uy).sqrt();
        let (cos, sin) = (ux / f, uy / f);
        let place = |x: C, y: C| {
            let (x, y) = (x as i32 as f64, y as i32 as f64);
            let turned = Pt { x: whole32((cos * x - sin * y).round()), y: whole32((cos * y + sin * x).round()) };
            Pt { x: turned.x.wrapping_add(foot.x), y: turned.y.wrapping_add(foot.y) }
        };
        let mark = whole64(self.side * d as f64);
        let h = mark * mark / (2 * d) + d / 2;
        let dir = if sx > ex { -1 } else { 1 };
        // The marks in the order they are passed
        let (s0, e0) = ((sx - px) * dir, (ex - px) * dir);
        let mut first = -mark > s0 && -mark < e0;
        let mut last = mark > s0 && mark < e0;
        let mut apex = s0 < 0 && e0 > 0;
        let count = ((ex - sx).abs() as f64 / self.step as f64).round() as C;
        for i in 1..count {
            let x = sx + (ex - sx) * i / count - px;
            let y = x * x / (2 * d) + d / 2;
            if first && -mark < x * dir {
                out.push(place(-mark * dir, h));
                first = false;
            }
            if apex && x * dir > 0 {
                out.push(place(0, d / 2));
                apex = false;
            }
            if last && mark < x * dir {
                out.push(place(mark * dir, h));
                last = false;
            }
            out.push(place(x, y));
        }
        if apex {
            out.push(place(0, d / 2));
        }
        if last {
            out.push(place(mark * dir, h));
        }
        out.push(e);
    }

    /// The border between two corners, where the wall gets narrower in the middle
    fn between_corners(&self, l: Pt, r: Pt, s: Pt, e: Pt, out: &mut SmallVec<[Pt; 8]>) {
        let lr = sub(r, l);
        let d = lr.len();
        out.push(s);
        let middle = Pt { x: l.x.wrapping_add(r.x) / 2, y: l.y.wrapping_add(r.y) / 2 };
        let axis = lr.left();
        let len = axis.len();
        let x_of = |p: Pt| sub(p, middle).dot(axis) / len;
        let mark = whole64((d as f32 * self.corners) as f64);
        let (sx, ex) = (x_of(s), x_of(e));
        let dir = if sx > ex { -1 } else { 1 };
        let at = |x: C| add(middle, axis.mul(x, len));
        let mut first = -mark > sx * dir;
        let mut last = mark > sx * dir;
        let se = sub(e, s);
        let mut count = (se.len() + self.step / 2) / self.step;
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
    }
}
