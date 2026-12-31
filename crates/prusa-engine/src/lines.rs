//! Lines in a tree, to ask what is near them, what crosses them and what they are around: PrusaSlicer's `AABBTreeLines`

use crate::clipper::Pt;
use crate::geo::whole32;
use boostvoronoi::utils::sort::sort;

pub type Line = (Pt, Pt);
/// Left, top, right and bottom
type Bounds = [i32; 4];
const INNER: u32 = u32::MAX;

fn sub(a: Pt, b: Pt) -> (f64, f64) {
    (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64)
}
fn dot(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.0 + a.1 * b.1
}
fn around((a, b): Line) -> Bounds {
    [a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)]
}
fn with(a: Bounds, b: Bounds) -> Bounds {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}
/// `line_alg::distance_to_squared`
pub fn distance2(p: Pt, (a, b): Line) -> f64 {
    let (v, w) = (sub(b, a), sub(p, a));
    let l2 = dot(v, v);
    let t = dot(w, v);
    if l2 == 0.0 || t <= 0.0 {
        return dot(w, w);
    }
    if t >= l2 {
        let d = sub(p, b);
        return dot(d, d);
    }
    let k = t / l2;
    let d = (k * v.0 - w.0, k * v.1 - w.1);
    dot(d, d)
}
/// `line_alg::distance_to_squared`: the nearest point on a line
pub fn foot(p: Pt, a: Pt, b: Pt) -> Pt {
    let (v, w) = (sub(b, a), sub(p, a));
    let l2 = v.0 * v.0 + v.1 * v.1;
    let t = w.0 * v.0 + w.1 * v.1;
    if l2 == 0.0 || t <= 0.0 {
        a
    } else if t >= l2 {
        b
    } else {
        let k = t / l2;
        Pt::new(whole32(a.x as f64 + k * v.0), whole32(a.y as f64 + k * v.1))
    }
}
/// `line_alg::intersection`
pub fn crossing((a, b): Line, (c, d): Line) -> Option<Pt> {
    let cross = |a: (f64, f64), b: (f64, f64)| a.0 * b.1 - a.1 * b.0;
    let (v, w, u) = (sub(b, a), sub(d, c), sub(a, c));
    let all = cross(v, w);
    if all.abs() < 0.0001 {
        return None;
    }
    let (s, t) = (cross(w, u) / all, cross(v, u) / all);
    let within = |t: f64| (0.0..=1.0).contains(&t);
    (within(s) && within(t)).then(|| Pt::new(whole32(a.x as f64 + s * v.0), whole32(a.y as f64 + s * v.1)))
}

/// `LinesDistancer`
#[derive(Default)]
pub struct Lines {
    pub all: Vec<Line>,
    nodes: Vec<(u32, Bounds)>,
}
impl Lines {
    pub fn new(all: Vec<Line>) -> Lines {
        let mut l = Lines { nodes: vec![], all };
        if !l.all.is_empty() {
            // Each with its middle
            let half = |a: i32, b: i32| a.wrapping_add(b) / 2;
            let mut list: Vec<(u32, [i32; 2])> =
                (0..).zip(l.all.iter().map(|(a, b)| [half(a.x, b.x), half(a.y, b.y)])).collect();
            l.nodes = vec![(INNER, [0; 4]); list.len().next_power_of_two() * 2 - 1];
            l.build(&mut list, 0);
        }
        l
    }
    fn build(&mut self, list: &mut [(u32, [i32; 2])], at: usize) {
        let bounds = |i: u32| around(self.all[i as usize]);
        if let [one] = list {
            self.nodes[at] = (one.0, bounds(one.0));
            return;
        }
        let b = list[1..].iter().fold(bounds(list[0].0), |b, l| with(b, bounds(l.0)));
        self.nodes[at] = (INNER, b);
        let axis = (b[3].wrapping_sub(b[1]) > b[2].wrapping_sub(b[0])) as usize;
        let mid = (list.len() - 1) / 2;
        crate::near::split(list, mid, |l| l.1[axis]);
        let (a, b) = list.split_at_mut(mid + 1);
        self.build(a, at * 2 + 1);
        self.build(b, at * 2 + 2);
    }
    /// How far a point is from the nearest line
    pub fn distance(&self, p: Pt) -> f64 {
        self.near(p).0.sqrt()
    }
    /// The line that is nearest
    pub fn nearest(&self, p: Pt) -> Line {
        self.all[self.near(p).1 as usize]
    }
    /// The original looks for it with squares that do not fit into its numbers, so it may well miss the nearest one. It always
    /// misses it in the same way.
    fn near(&self, p: Pt) -> (f64, u32) {
        let mut best = (f64::INFINITY, 0);
        if !self.nodes.is_empty() {
            self.nearer(p, 0, &mut best);
        }
        best
    }
    /// Whether a point is in a box, and the square of how far it is from it
    fn away(&self, p: Pt, k: usize) -> (bool, i32) {
        let (_, b) = self.nodes[k];
        let out = |v: i32, low: i32, high: i32| if low > v { low.wrapping_sub(v) } else { v.wrapping_sub(high).max(0) };
        let (x, y) = (out(p.x, b[0], b[2]), out(p.y, b[1], b[3]));
        (x == 0 && y == 0, x.wrapping_mul(x).wrapping_add(y.wrapping_mul(y)))
    }
    fn nearer(&self, p: Pt, at: usize, best: &mut (f64, u32)) {
        let i = self.nodes[at].0;
        if i != INNER {
            let d = distance2(p, self.all[i as usize]);
            if d < best.0 {
                *best = (d, i);
            }
            return;
        }
        let (a, b) = (at * 2 + 1, at * 2 + 2);
        let ((in_a, da), (in_b, db)) = (self.away(p, a), self.away(p, b));
        for (k, within) in [(a, in_a), (b, in_b)] {
            if within {
                self.nearer(p, k, best);
            }
        }
        for (k, within, d) in if da < db { [(a, in_a, da), (b, in_b, db)] } else { [(b, in_b, db), (a, in_a, da)] } {
            if !within && (d as f64) < best.0 {
                self.nearer(p, k, best);
            }
        }
    }
    /// `all_lines_in_radius`: the numbers of those whose square of how far away they are is less than that
    pub fn within(&self, p: Pt, most: f64) -> Vec<usize> {
        let mut out = vec![];
        let mut open = if self.nodes.is_empty() { vec![] } else { vec![0] };
        while let Some(at) = open.pop() {
            let i = self.nodes[at].0;
            if i != INNER {
                if distance2(p, self.all[i as usize]) < most {
                    out.push(i as usize);
                }
                continue;
            }
            // The first one comes out first.
            open.extend([at * 2 + 2, at * 2 + 1].into_iter().filter(|k| (self.away(p, *k).1 as f64) < most));
        }
        out
    }
    /// `intersections_with_line`, from its beginning on
    pub fn crossings(&self, line: Line) -> Vec<Pt> {
        let mut found = vec![];
        if !self.nodes.is_empty() {
            self.cross(line, around(line), 0, &mut found);
        }
        let mut found: Vec<(f64, Pt)> = found
            .into_iter()
            .map(|p| {
                let d = sub(p, line.0);
                (dot(d, d), p)
            })
            .collect();
        sort(&mut found, |a, b| a.0 < b.0);
        found.into_iter().map(|f| f.1).collect()
    }
    fn cross(&self, line: Line, b: Bounds, at: usize, out: &mut Vec<Pt>) {
        let i = self.nodes[at].0;
        if i != INNER {
            out.extend(crossing(line, self.all[i as usize]));
            return;
        }
        for k in [at * 2 + 1, at * 2 + 2] {
            let (_, a) = self.nodes[k];
            if a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3] {
                self.cross(line, b, k, out);
            }
        }
    }
    /// `outside`: 1 if a point is, -1 if it is inside, and 0 on a line or where that cannot be told
    pub fn outside(&self, p: Pt) -> i32 {
        if self.nodes.is_empty() {
            return 1;
        }
        for axis in 0..2 {
            let mut hits = [0, 0];
            if !self.ray(p, axis, 0, &mut hits) {
                return 0;
            }
            match hits.map(|h| h % 2) {
                [1, 1] => return -1,
                [0, 0] => return 1,
                _ => {}
            }
        }
        0
    }
    /// Counts the lines on both sides of a point. False: it is on one of them.
    fn ray(&self, p: Pt, axis: usize, at: usize, hits: &mut [i32; 2]) -> bool {
        let of = |p: Pt| if axis == 0 { (p.x, p.y) } else { (p.y, p.x) };
        let (x, y) = of(p);
        let i = self.nodes[at].0;
        if i == INNER {
            return [at * 2 + 1, at * 2 + 2].into_iter().all(|k| {
                let b = self.nodes[k].1;
                !(b[1 - axis] <= y && b[3 - axis] >= y) || self.ray(p, axis, k, hits)
            });
        }
        let (a, b) = self.all[i as usize];
        let ((ax, ay), (bx, by)) = (of(a), of(b));
        if y < ay.min(by) || y >= ay.max(by) {
            return true;
        }
        let side = if x > ax.max(bx) {
            0
        } else if x < ax.min(bx) {
            1
        } else {
            let t = y.wrapping_sub(ay) as f64 / by.wrapping_sub(ay) as f64;
            let v = ax as f64 + t * bx.wrapping_sub(ax) as f64;
            if x as f64 > v {
                0
            } else if (x as f64) < v {
                1
            } else {
                return false;
            }
        };
        hits[side] += 1;
        true
    }
}
