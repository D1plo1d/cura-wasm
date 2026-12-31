//! `SpiralVase`: turns the ring of each layer into one turn of a spiral

use crate::reader::{Line, Reader, E, X, Y, Z};
use crate::text::rounded;

type P = [f64; 2];
fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// The lines between points, in a tree as in `lines.rs`, which has whole numbers
struct Ring {
    points: Vec<P>,
    /// A line, or `INNER`, with left, top, right and bottom of what is in it
    nodes: Vec<(u32, [f64; 4])>,
}
const INNER: u32 = u32::MAX;
impl Ring {
    fn new(points: &[[f32; 2]]) -> Ring {
        let points: Vec<P> = points.iter().map(|p| p.map(|v| v as f64)).collect();
        let mut r = Ring { nodes: vec![], points };
        let mut list: Vec<(u32, P)> = (0..)
            .zip(r.points.windows(2))
            .map(|(k, w)| (k, [(w[0][0] + w[1][0]) * 0.5, (w[0][1] + w[1][1]) * 0.5]))
            .collect();
        if !list.is_empty() {
            r.nodes = vec![(INNER, [0.0; 4]); list.len().next_power_of_two() * 2 - 1];
            r.build(&mut list, 0);
        }
        r
    }
    fn line(&self, k: u32) -> (P, P) {
        (self.points[k as usize], self.points[k as usize + 1])
    }
    fn build(&mut self, list: &mut [(u32, P)], at: usize) {
        let around = |k: u32| {
            let (a, b) = self.line(k);
            [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
        };
        if let [one] = list {
            self.nodes[at] = (one.0, around(one.0));
            return;
        }
        let with = |a: [f64; 4], b: [f64; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
        let b = list[1..].iter().fold(around(list[0].0), |b, l| with(b, around(l.0)));
        self.nodes[at] = (INNER, b);
        let axis = (b[3] - b[1] > b[2] - b[0]) as usize;
        let mid = (list.len() - 1) / 2;
        crate::near::split(list, mid, |l| l.1[axis]);
        let (a, b) = list.split_at_mut(mid + 1);
        self.build(a, at * 2 + 1);
        self.build(b, at * 2 + 2);
    }
    /// How far the nearest point is, squared, and that point
    fn nearest(&self, p: P) -> (f64, P) {
        let mut best = (f64::INFINITY, [0.0; 2]);
        if !self.nodes.is_empty() {
            self.nearer(p, 0, &mut best);
        }
        best
    }
    fn nearer(&self, p: P, at: usize, best: &mut (f64, P)) {
        let k = self.nodes[at].0;
        if k != INNER {
            let found = foot(p, self.line(k));
            if found.0 < best.0 {
                *best = found;
            }
            return;
        }
        let away = |k: usize| {
            let b = self.nodes[k].1;
            let out = |v: f64, low: f64, high: f64| {
                if low > v {
                    low - v
                } else if v > high {
                    v - high
                } else {
                    0.0
                }
            };
            let (x, y) = (out(p[0], b[0], b[2]), out(p[1], b[1], b[3]));
            (x == 0.0 && y == 0.0, x * x + y * y)
        };
        let (a, b) = (at * 2 + 1, at * 2 + 2);
        let ((in_a, da), (in_b, db)) = (away(a), away(b));
        for (k, within) in [(a, in_a), (b, in_b)] {
            if within {
                self.nearer(p, k, best);
            }
        }
        for (k, within, d) in if da < db { [(a, in_a, da), (b, in_b, db)] } else { [(b, in_b, db), (a, in_a, da)] } {
            if !within && d < best.0 {
                self.nearer(p, k, best);
            }
        }
    }
}
/// `line_alg::distance_to_squared`
fn foot(p: P, (a, b): (P, P)) -> (f64, P) {
    let (v, w) = (sub(b, a), sub(p, a));
    let l2 = dot(v, v);
    let t = dot(w, v);
    if l2 == 0.0 || t <= 0.0 {
        return (dot(w, w), a);
    }
    if t >= l2 {
        let d = sub(p, b);
        return (dot(d, d), b);
    }
    let k = t / l2;
    let u = [k * v[0], k * v[1]];
    let d = sub(u, w);
    (dot(d, d), [a[0] + u[0], a[1] + u[1]])
}

pub struct Spiral {
    reader: Reader,
    /// How far a ring may be from the one below for the two to blend into each other
    reach: f32,
    /// The ring below
    below: Vec<[f32; 2]>,
}
impl Spiral {
    pub fn new(reader: Reader, reach: f32) -> Spiral {
        Spiral { reader, reach, below: vec![] }
    }
    /// `on`: whether this layer is part of the spiral, `first` and `last` in it
    pub fn layer(&mut self, text: &[u8], on: bool, first: bool, last: bool) -> Vec<u8> {
        if !on {
            self.reader.each(text, |_, _| {});
            return text.to_vec();
        }
        let (mut length, mut height, mut z) = (0f32, 0f32, None);
        self.reader.clone().each(text, |r, l| {
            if l.is("G1") {
                if l.prints(r) {
                    length += l.flat(r);
                } else if l.has(Z) {
                    height += l.way(r, Z);
                    z.get_or_insert(l.to[Z]);
                }
            }
        });
        let z = z.unwrap_or(0.0) - height;
        // Amounts of filament that are not relative cannot be changed one by one.
        let relative = self.reader.relative;
        let (first, last) = (first && relative, last && relative);
        let ring = Ring::new(&self.below);
        let mut before = self.below.last().copied().unwrap_or([0.0; 2]);
        let mut done = 0f32;
        let (mut out, mut end, mut points) = (vec![], vec![], vec![]);
        let push = |l: &Line, to: &mut Vec<u8>| {
            to.extend_from_slice(&l.raw);
            to.push(b'\n');
        };
        let reach = self.reach as f64;
        self.reader.each(text, |r, l| {
            if l.is("G1") && l.has(Z) {
                let mut l = l.clone();
                l.set(r, Z, z, 3);
                push(&l, &mut out);
                return;
            }
            if !l.is("G1") || !(l.has(X) || l.has(Y)) {
                push(l, &mut out);
                if last {
                    push(l, &mut end);
                }
                return;
            }
            // Ways without plastic are left out.
            let way = l.flat(r);
            if !(way > 0.0 && l.prints(r)) {
                return;
            }
            let mut l = l.clone();
            done += way;
            let part = done / length;
            if first {
                let e = l.to[E] * part;
                l.set(r, E, e, 5);
            } else if last {
                // The last one has another turn on top, at the same height, with less and less plastic.
                let mut l = l.clone();
                let e = l.to[E] * (1.0 - part);
                l.set(r, E, e, 5);
                push(&l, &mut end);
            }
            l.set(r, Z, z + part * height, 3);
            let mut moves = true;
            if relative {
                let p = [l.to[X], l.to[Y]];
                points.push(p);
                let (d, near) = ring.nearest(p.map(|v| v as f64));
                if d.sqrt() < reach {
                    let to: [f32; 2] = std::array::from_fn(|k| near[k] as f32 * (1.0 - part) + p[k] * part);
                    moves = before.map(|v| rounded(v as f64)) != to.map(|v| rounded(v as f64));
                    l.set(r, X, to[0], 3);
                    l.set(r, Y, to[1], 3);
                    let d = [before[0] - to[0], before[1] - to[1]];
                    let e = l.to[E] * (d[0] * d[0] + d[1] * d[1]).sqrt() / way;
                    l.set(r, E, e, 5);
                    before = to;
                } else {
                    before = p;
                }
            }
            if moves {
                push(&l, &mut out);
            }
        });
        self.below = points;
        out.extend(end);
        out
    }
}
