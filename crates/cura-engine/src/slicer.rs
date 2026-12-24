//! Cuts a mesh into closed outlines, one set per layer: CuraEngine's `Slicer`.

use crate::cfg::Cfg;
use crate::geo::*;
use crate::mesh::{Mesh, Point3};
use crate::paint::{self, Seen};
use crate::stl::Queue;
use rayon::prelude::*;
use std::cell::RefCell;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tolerance {
    Middle,
    Exclusive,
    Inclusive,
}

pub struct Settings {
    pub first: C,
    pub step: C,
    /// Where to cut, if not at regular distances
    pub at: Option<Vec<C>>,
    pub tolerance: Tolerance,
    pub simplify: Simplify,
    pub min_length: C,
    /// Join ends that are up to a centimetre apart
    pub stitch: bool,
    pub stitch_more: bool,
    pub keep_open: bool,
    pub xy_offset: C,
    pub xy_offset_0: C,
    pub hole_offset: C,
    pub hole_offset_max_diameter: C,
}

impl Settings {
    /// As a model wants it
    pub fn new(c: &Cfg, first: C, step: C, tolerance: Tolerance) -> Settings {
        Settings {
            first,
            step,
            at: None,
            tolerance,
            simplify: c.simplify_plain(),
            min_length: c.minimum_polygon_circumference,
            stitch: !c.has_surfaces(),
            stitch_more: c.meshfix_extensive_stitching,
            keep_open: c.meshfix_keep_open_polygons,
            xy_offset: c.xy_offset,
            xy_offset_0: if c.belt.is_some() { c.xy_offset } else { c.xy_offset_layer_0 },
            hole_offset: c.hole_xy_offset,
            hole_offset_max_diameter: c.hole_xy_offset_max_diameter,
        }
    }
}

/// What a cut leaves: for each layer the outlines, the lines that none could be made of, and if the model is painted,
/// which part of the picture belongs to which spot.
pub type Cut = (Vec<Shape>, Vec<Vec<Poly>>, Vec<Vec<Seen>>);

#[derive(Clone, Copy)]
struct Segment {
    a: Pt,
    b: Pt,
    /// The triangle on the other side of where it ends
    face: u32,
    /// The corner of the mesh where it ends, if it does end at one
    vertex: u32,
}

/// How many layers a mesh this high takes.
/// `highest`: how high the highest model is
pub fn layer_count(height: C, highest: C, first: C, step: C, tolerance: Tolerance) -> usize {
    let h = height - first;
    let n = match tolerance {
        Tolerance::Middle if highest < first => return (height > first / 2) as usize,
        Tolerance::Middle => (h + if h < 0 { -step / 2 } else { step / 2 }) / step + 1,
        Tolerance::Exclusive if h < 0 => 0,
        Tolerance::Exclusive => {
            let n = (h - 1).div_euclid(step) + 1;
            n + (n > 0) as C
        }
        Tolerance::Inclusive if h < 0 => return (height > 0) as usize,
        Tolerance::Inclusive => (h + step - 1) / step + 1,
    };
    n.max(0) as usize
}

/// The height of each cut.
pub fn cuts(n: usize, first: C, step: C, tolerance: Tolerance) -> Vec<C> {
    (0..n as C)
        .map(|i| match (tolerance, i) {
            (Tolerance::Middle, 0) => first / 2,
            (Tolerance::Middle, _) => first + step / 2 + step * (i - 1),
            (Tolerance::Inclusive, 0) => 0,
            (_, 0) => (first - step).max(0),
            _ => first + step * (i - 1),
        })
        .collect()
}

/// Cuts at heights counted from `base`.
pub fn slice(m: &Mesh, n: usize, base: C, s: &Settings) -> Cut {
    let at = s.at.clone().unwrap_or_else(|| cuts(n, s.first, s.step, s.tolerance));
    let z: Vec<i32> = at.iter().map(|z| (z + base) as i32).collect();
    // Which triangles touch which cut, counted first and then filled in.
    let span = |f: &[u32; 3]| {
        let h = f.map(|i| m.v[i as usize].z);
        let (lo, hi) = (h[0].min(h[1]).min(h[2]), h[0].max(h[1]).max(h[2]));
        (z.partition_point(|&z| z < lo), z.partition_point(|&z| z < hi))
    };
    let spans: Vec<(u32, u32)> =
        m.f.par_iter().with_min_len(4096).map(span).map(|(a, b)| (a as u32, b as u32)).collect();
    let mut start = vec![0u32; z.len() + 2];
    for &(a, b) in &spans {
        for l in a..b {
            start[l as usize + 1] += 1;
        }
    }
    for i in 1..start.len() {
        start[i] += start[i - 1];
    }
    let mut faces = vec![0u32; start[z.len()] as usize];
    let mut at = start.clone();
    for (i, &(a, b)) in spans.iter().enumerate() {
        for l in a..b {
            faces[at[l as usize] as usize] = i as u32;
            at[l as usize] += 1;
        }
    }
    thread_local! {
        static SEGMENT_OF: RefCell<Vec<u32>> = const { RefCell::new(vec![]) };
    }
    let ((mut all, mut open), mut seen): ((Vec<Shape>, Vec<Vec<Poly>>), Vec<Vec<Seen>>) = (0..z.len())
        .into_par_iter()
        .map(|l| {
            let faces = &faces[start[l] as usize..start[l + 1] as usize];
            SEGMENT_OF.with(|of| {
                let mut of = of.borrow_mut();
                if of.len() < m.f.len() {
                    of.resize(m.f.len(), NONE);
                }
                layer(m, faces, z[l], &mut of, s)
            })
        })
        .unzip();
    open.resize_with(n, Vec::new);
    seen.resize_with(n, Vec::new);
    match s.tolerance {
        Tolerance::Inclusive => {
            for i in 1..all.len() {
                all[i - 1] = all[i - 1].union(&all[i]);
            }
        }
        Tolerance::Exclusive => {
            for i in 1..all.len() {
                all[i - 1] = all[i - 1].intersection(&all[i]);
            }
            all.pop();
            all.resize_with(n, Shape::new);
        }
        Tolerance::Middle => {}
    }
    let first = all.first().is_some_and(Shape::is_empty) as usize;
    all.par_iter_mut().enumerate().for_each(|(i, o)| {
        let xy = if i <= first { s.xy_offset_0 } else { s.xy_offset };
        if xy != 0 {
            *o = o.offset_with(xy, Join::Round);
        }
        if s.hole_offset != 0 {
            *o = grow_holes(o, s);
        }
    });
    (all, open, seen)
}

fn grow_holes(o: &Shape, s: &Settings) -> Shape {
    let d = s.hole_offset_max_diameter;
    let max = std::f64::consts::PI / 4.0 * (d * d) as f64;
    let mut out = Shape::new();
    for part in o.parts(false) {
        let (mut holes, mut outline) = (Shape::new(), Shape::new());
        for p in part.0 {
            let a = area(&p);
            if a >= 0.0 {
                outline.0.push(p);
            } else if d == 0 {
                holes.push_all(&offset_poly(&p, s.hole_offset, MITER));
            } else if a.abs() < max {
                // `std::lerp` down to nothing at the largest size
                let t = a.abs() / max;
                let by = s.hole_offset as f64;
                holes.push_all(&offset_poly(&p, (t * 0.0 + (1.0 - t) * by) as i32 as C, MITER));
            } else {
                holes.0.push(p);
            }
        }
        out.push_all(&outline.difference(&holes.merged()));
    }
    out
}

/// `interpolate`: rounds up past three quarters.
#[inline(always)]
fn along(z: C, a: i32, b: i32, p: i32, q: i32) -> C {
    let d = b as C - a as C;
    let mut n = (q as C - p as C) * (z - a as C);
    n += if n > 0 { d / 4 } else { -d / 4 };
    p as C + n / d
}

fn layer(m: &Mesh, faces: &[u32], z: i32, segment_of: &mut [u32], s: &Settings) -> ((Shape, Vec<Poly>), Vec<Seen>) {
    let mut seen = vec![];
    let mut segs: Vec<Segment> = Vec::with_capacity(faces.len());
    let mut ids: Vec<u32> = Vec::with_capacity(faces.len());
    let cut = |a: &Point3, b: &Point3| pt(along(z as C, a.z, b.z, a.x, b.x), along(z as C, a.z, b.z, a.y, b.y));
    for &f in faces {
        let c = m.f[f as usize];
        let mut p = c.map(|i| m.v[i as usize]);
        if s.tolerance != Tolerance::Inclusive && z < 1 {
            // What lies on the bed counts as below it.
            p.iter_mut().filter(|p| p.z == z).for_each(|p| p.z -= 1);
        }
        for k in 0..3 {
            let (a, b, d) = (&p[k], &p[(k + 1) % 3], &p[(k + 2) % 3]);
            let seg = if a.z < z && b.z > z && d.z > z {
                (cut(a, d), cut(a, b), k, NONE)
            } else if a.z > z && b.z <= z && d.z <= z {
                let at = if d.z == z { c[(k + 2) % 3] } else { NONE };
                (cut(a, b), cut(a, d), (k + 2) % 3, at)
            } else {
                continue;
            };
            if let Some(on) = m.on.get(f as usize) {
                // The original puts the corner after the one that the line ends at first.
                let below = a.z < z;
                let (i, j) = if below { ((k + 2) % 3, (k + 1) % 3) } else { ((k + 1) % 3, (k + 2) % 3) };
                seen.extend(paint::seen([a, &p[i], &p[j]], [on[k], on[i], on[j]], seg.0, seg.1, z));
            }
            segment_of[f as usize] = segs.len() as u32;
            ids.push(f);
            segs.push(Segment { a: seg.0, b: seg.1, face: m.other[f as usize][seg.2], vertex: seg.3 });
            break;
        }
    }
    let mut used = vec![false; segs.len()];
    let mut loops = Loops { closed: vec![], open: vec![] };
    let find = |seg: &Segment, face: u32, start: usize, used: &[bool]| -> u32 {
        if face == NONE {
            return NONE;
        }
        let i = segment_of[face as usize];
        let taken = |i: usize| i != start && used[i];
        if i == NONE || !shorter(sub(seg.b, segs[i as usize].a), 10) || taken(i as usize) {
            NONE
        } else {
            i
        }
    };
    for i in 0..segs.len() {
        if used[i] {
            continue;
        }
        let mut p = vec![segs[i].a];
        let mut k = i;
        let whole = loop {
            let seg = &segs[k];
            p.push(seg.b);
            used[k] = true;
            let mut next = NONE;
            if seg.vertex == NONE {
                next = find(seg, seg.face, i, &used);
            } else {
                for &f in m.around(seg.vertex) {
                    let n = find(seg, f, i, &used);
                    if n != NONE {
                        next = n;
                        if n as usize == i {
                            break;
                        }
                    }
                }
            }
            if next as usize == i {
                break true;
            }
            if next == NONE {
                break false;
            }
            k = next as usize;
        };
        if whole {
            loops.closed.push(p);
        } else {
            loops.open.push(p);
        }
    }
    for &f in &ids {
        segment_of[f as usize] = NONE;
    }
    if !loops.open.is_empty() {
        loops.connect(20, 20, false);
        if s.stitch {
            loops.connect(10_000, 10_000, true);
        }
        if s.stitch_more {
            loops.close_gaps();
        }
    }
    let Loops { mut closed, mut open } = loops;
    // These carry their first point again at the end, so nothing is missing.
    let min = s.min_length.max(1);
    closed.retain(|p| length(p, false) >= min);
    if s.keep_open {
        closed.extend(open.iter().filter(|p| !p.is_empty() && length(p, true) >= min).cloned());
    }
    open.retain(|p| !p.is_empty() && length(p, false) >= min);
    open.iter_mut().for_each(crate::geo::remove_spikes);
    let mut o = Shape(closed).simplify(&s.simplify);
    o.remove_degenerate();
    ((o, open), seen)
}

/// Broken meshes leave gaps. Ends that nearly meet are joined, the closest first.
struct Loops {
    closed: Vec<Poly>,
    open: Vec<Poly>,
}

/// An end of an open line: twice its number, and one more for the far end.
type End = u32;

#[derive(Clone, Copy)]
struct Match {
    gap: C,
    a: End,
    b: End,
}

impl Match {
    fn in_order(&self) -> bool {
        self.a & 1 == 1 && self.b & 1 == 0
    }
    /// Not quite an order: two of these can each come before the other. The queue copes in its
    /// own way.
    fn less(&self, o: &Match) -> bool {
        if self.gap != o.gap {
            return self.gap > o.gap;
        }
        if !self.in_order() && o.in_order() {
            return true;
        }
        if self.a != o.a {
            return self.a > o.a;
        }
        self.b > o.b
    }
}

impl Loops {
    fn connect(&mut self, max: C, cell: C, reverse: bool) {
        let mut queue = Queue::new(Match::less);
        let open = &mut self.open;
        let (mut ends, mut starts) = (Grid::new(cell), Grid::new(cell));
        for (i, p) in open.iter().enumerate().filter(|p| !p.1.is_empty()) {
            ends.insert(p[p.len() - 1], i as u32);
            if reverse {
                starts.insert(p[0], i as u32);
            }
        }
        for (i, p) in open.iter().enumerate().filter(|p| !p.1.is_empty()) {
            let i = i as u32;
            let mut offer = |grid: &Grid<u32>, from: Pt, far_a: u32, far_b: u32, own: bool| {
                grid.near(from, max, |q, k| {
                    let gap = dist2(q, from);
                    if (own || k != i) && gap < max * max {
                        queue.push(Match { gap, a: k * 2 + far_a, b: i * 2 + far_b });
                    }
                    true
                });
            };
            offer(&ends, p[0], 1, 0, true);
            if reverse {
                offer(&ends, p[p.len() - 1], 1, 1, false);
                offer(&starts, p[0], 0, 0, false);
            }
        }
        // Lines grow as they are joined: where each end is now, and which end it was
        let mut now: Vec<End> = (0..open.len() as u32 * 2).collect();
        let mut was = now.clone();
        while let Some(m) = queue.pop() {
            let (mut a, mut b) = (now[m.a as usize], now[m.b as usize]);
            if a == NONE || b == NONE {
                continue;
            }
            if a / 2 == b / 2 {
                self.closed.push(std::mem::take(&mut open[a as usize / 2]));
                for e in [a & !1, a | 1] {
                    now[was[e as usize] as usize] = NONE;
                    was[e as usize] = NONE;
                }
                continue;
            }
            let len = |e: End| open[e as usize / 2].len();
            let (mut turn_a, mut turn_b) = (false, false);
            match (a & 1 == 1, b & 1 == 1) {
                (true, true) => {
                    if len(a) < len(b) {
                        std::mem::swap(&mut a, &mut b);
                    }
                    turn_b = true;
                }
                (true, false) => {}
                (false, true) => std::mem::swap(&mut a, &mut b),
                (false, false) => {
                    if len(a) > len(b) {
                        std::mem::swap(&mut a, &mut b);
                    }
                    turn_a = true;
                }
            }
            let (i, k) = (a / 2, b / 2);
            let mut tail = std::mem::take(&mut open[k as usize]);
            let head = &mut open[i as usize];
            if turn_a {
                head.reverse();
            }
            if turn_b {
                tail.reverse();
            }
            head.append(&mut tail);
            let from = [i * 2, i * 2 + 1, k * 2, k * 2 + 1];
            let mut to = [i * 2, NONE, NONE, i * 2 + 1];
            if turn_a {
                to.swap(0, 1);
            }
            if turn_b {
                to.swap(2, 3);
            }
            let old = from.map(|e| was[e as usize]);
            for (o, t) in old.into_iter().zip(to) {
                if o != NONE {
                    now[o as usize] = t;
                }
                if t != NONE {
                    was[t as usize] = o;
                }
            }
            was[from[2] as usize] = NONE;
            was[from[3] as usize] = NONE;
        }
    }

    /// `stitch_extensive`: lets open lines borrow from the outlines they run into.
    fn close_gaps(&mut self) {
        loop {
            let mut best: Option<(C, usize, usize, Gap)> = None;
            for i in 0..self.open.len() {
                if self.open[i].is_empty() {
                    continue;
                }
                let from = self.open[i][0];
                for k in std::iter::once(i).chain((0..self.open.len()).filter(|&k| k != i)) {
                    let Some(&to) = self.open[k].last() else { continue };
                    if let Some((len, g)) = self.gap(from, to) {
                        if best.as_ref().is_none_or(|b| len < b.0) {
                            best = Some((len, i, k, g));
                        }
                    }
                }
            }
            let Some((_, i, k, g)) = best else { return };
            let line = std::mem::take(&mut self.open[i]);
            let ring = &self.closed[g.poly];
            let walk = |from: usize, to: usize| {
                let mut out: Poly = vec![];
                let mut j = from;
                while j != to {
                    out.push(ring[j]);
                    j = (j + 1) % ring.len();
                }
                out
            };
            if i == k {
                let mut p;
                if g.a == g.b {
                    p = line;
                } else if g.forward {
                    p = walk(g.a, g.b);
                    p.extend(line.iter().rev());
                } else {
                    p = line;
                    p.extend(walk(g.b, g.a));
                }
                self.closed.push(p);
            } else {
                let mut p = if g.a == g.b {
                    vec![]
                } else if g.forward {
                    let mut w = walk(g.a, g.b);
                    w.reverse();
                    w
                } else {
                    walk(g.b, g.a)
                };
                if g.a != g.b && !g.forward {
                    p.extend(line.iter().rev());
                } else {
                    p.extend(line);
                }
                self.open[k].extend(p);
            }
        }
    }

    fn gap(&self, a: Pt, b: Pt) -> Option<(C, Gap)> {
        let (x, y) = (self.closest(a)?, self.closest(b)?);
        if x.0 != y.0 {
            return None;
        }
        let ring = &self.closed[x.0];
        let mut g = Gap { poly: x.0, a: x.1, b: y.1, forward: true };
        if g.a == g.b {
            return Some((dist(a, b), g));
        }
        let walk = |from: Pt, i: usize, k: usize, to: Pt| {
            let mut p = ring[i];
            let mut l = dist(p, from);
            let mut j = i;
            while j != k {
                l += dist(p, ring[j]);
                p = ring[j];
                j = (j + 1) % ring.len();
            }
            l + dist(p, to)
        };
        let (there, back) = (walk(a, g.a, g.b, b), walk(b, g.b, g.a, a));
        g.forward = there < back;
        Some((there.min(back), g))
    }

    fn closest(&self, p: Pt) -> Option<(usize, usize)> {
        for (n, ring) in self.closed.iter().enumerate() {
            let Some(mut a) = ring.last().copied() else { continue };
            for (i, &b) in ring.iter().enumerate() {
                let d = sub(b, a);
                let l = d.len();
                if l > 1 {
                    let t = d.dot(sub(p, a)) / l;
                    if t >= 0 && t <= l && shorter(sub(add(a, d.mul(t, l)), p), 100) {
                        return Some((n, i));
                    }
                }
                a = b;
            }
        }
        None
    }
}

struct Gap {
    poly: usize,
    a: usize,
    b: usize,
    forward: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube() {
        let c = |i: usize| [(i & 1) as f64 * 10.0, (i >> 1 & 1) as f64 * 10.0, (i >> 2) as f64 * 10.0];
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let t: Vec<[f64; 3]> = quads.iter().flat_map(|q| [q[0], q[1], q[2], q[0], q[2], q[3]]).map(c).collect();
        let m = Mesh::new(t.iter().copied());
        assert_eq!((m.v.len(), m.f.len()), (8, 12));
        let s = Settings {
            first: 300,
            step: 200,
            at: None,
            tolerance: Tolerance::Middle,
            simplify: Simplify { resolution: 250, deviation: 25, area_deviation: 0 },
            min_length: 1000,
            stitch: true,
            stitch_more: false,
            keep_open: false,
            xy_offset: 0,
            xy_offset_0: 0,
            hole_offset: 0,
            hole_offset_max_diameter: 0,
        };
        assert_eq!(layer_count(10_000, 10_000, 300, 200, Tolerance::Middle), 50);
        let l = slice(&m, 51, 0, &s).0;
        // The last cut only touches the top
        assert!(l[..49].iter().all(|s| s.area() == 1e8) && l[49].is_empty());
        // One side missing: only gaps of less than 10 mm are closed
        let open = |size: f64| slice(&Mesh::new(t[..30].iter().map(|p| p.map(|c| c * size))), 20, 0, &s).0[19].area();
        assert_eq!([open(1.0), open(0.9)], [0.0, 0.81e8]);
    }
}
