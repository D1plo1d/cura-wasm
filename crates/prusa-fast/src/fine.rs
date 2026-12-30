//! Lines in a tree of boxes, in millimetres: PrusaSlicer's `AABBTreeLines` for `Linef`

use crate::near::split;
use crate::walls::Shape;
use boostvoronoi::utils::sort::sort;
use std::ops::{Add, Div, Mul, Sub};

pub type V2<T = f64> = (T, T);
/// From where to where
pub type Line<T = f64> = [T; 4];
/// What places are counted in
pub trait Real:
    Copy
    + PartialOrd
    + Default
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Into<f64>
{
    const ENDLESS: Self;
    const HALF: Self;
    fn of(v: f64) -> Self;
}
impl Real for f64 {
    const ENDLESS: f64 = f64::INFINITY;
    const HALF: f64 = 0.5;
    fn of(v: f64) -> f64 {
        v
    }
}
impl Real for f32 {
    const ENDLESS: f32 = f32::INFINITY;
    const HALF: f32 = 0.5;
    fn of(v: f64) -> f32 {
        v as f32
    }
}
fn less<T: PartialOrd>(a: T, b: T) -> T {
    if b < a {
        b
    } else {
        a
    }
}
fn more<T: PartialOrd>(a: T, b: T) -> T {
    if a < b {
        b
    } else {
        a
    }
}
const INNER: u32 = u32::MAX;

pub fn mm(v: i32) -> f64 {
    v as f64 * 0.000001
}
/// `to_unscaled_linesf`: outlines as lines
pub fn outlines(s: &Shape) -> Vec<Line> {
    let mut lines = vec![];
    for p in s.iter() {
        for (i, a) in p.iter().enumerate() {
            let b = p[(i + 1) % p.len()];
            lines.push([mm(a.x), mm(a.y), mm(b.x), mm(b.y)]);
        }
    }
    lines
}

#[derive(Default)]
pub struct Fine<T = f64> {
    pub lines: Vec<Line<T>>,
    nodes: Vec<(u32, Line<T>)>,
}
impl<T: Real> Fine<T> {
    pub fn new(lines: Vec<Line<T>>) -> Fine<T> {
        let mut out = Fine { nodes: vec![], lines };
        if !out.lines.is_empty() {
            out.nodes = vec![(INNER, [T::default(); 4]); out.lines.len().next_power_of_two() * 2 - 1];
            let mut list: Vec<(u32, [T; 2])> =
                (0..).zip(out.lines.iter().map(|l| [(l[0] + l[2]) * T::HALF, (l[1] + l[3]) * T::HALF])).collect();
            out.build(&mut list, 0);
        }
        out
    }
    fn build(&mut self, list: &mut [(u32, [T; 2])], at: usize) {
        let of = |i: u32| {
            let l = self.lines[i as usize];
            [less(l[0], l[2]), less(l[1], l[3]), more(l[0], l[2]), more(l[1], l[3])]
        };
        if let [one] = list {
            self.nodes[at] = (one.0, of(one.0));
            return;
        }
        let b = list[1..]
            .iter()
            .map(|l| of(l.0))
            .fold(of(list[0].0), |a, b| [less(a[0], b[0]), less(a[1], b[1]), more(a[2], b[2]), more(a[3], b[3])]);
        self.nodes[at] = (INNER, b);
        let axis = (b[3] - b[1] > b[2] - b[0]) as usize;
        let mid = (list.len() - 1) / 2;
        split(list, mid, |l| l.1[axis]);
        let (a, b) = list.split_at_mut(mid + 1);
        self.build(a, at * 2 + 1);
        self.build(b, at * 2 + 2);
    }
    /// The square of how far away a box is
    fn away(&self, p: V2<T>, k: usize) -> T {
        let b = &self.nodes[k].1;
        let out = |v: T, low: T, high: T| {
            if low > v {
                low - v
            } else if v > high {
                v - high
            } else {
                T::default()
            }
        };
        let (x, y) = (out(p.0, b[0], b[2]), out(p.1, b[1], b[3]));
        x * x + y * y
    }
    /// The square of how far away the nearest one is, the point on it, and its number, if that is less than `most`
    pub fn find(&self, p: V2<T>, most: T) -> (T, V2<T>, usize) {
        let mut best = (most, V2::default(), usize::MAX);
        if !self.nodes.is_empty() {
            self.look(p, 0, &mut best);
        }
        best
    }
    /// `distance_from_lines_extra`: how far it is to the nearest one
    pub fn near(&self, p: V2<T>) -> (T, V2<T>, usize) {
        let (d2, to, i) = self.find(p, T::ENDLESS);
        (T::of(d2.into().sqrt()), to, i)
    }
    fn look(&self, p: V2<T>, at: usize, best: &mut (T, V2<T>, usize)) {
        let i = self.nodes[at].0;
        if i != INNER {
            let (d2, to) = foot(self.lines[i as usize], p);
            let d2 = T::of(d2);
            if d2 < best.0 {
                *best = (d2, to, i as usize);
            }
            return;
        }
        let (a, b) = (at * 2 + 1, at * 2 + 2);
        let (da, db) = (self.away(p, a), self.away(p, b));
        // A box that the point is in comes first.
        for k in [a, b] {
            if self.holds(p, k) {
                self.look(p, k, best);
            }
        }
        for (k, d) in if da < db { [(a, da), (b, db)] } else { [(b, db), (a, da)] } {
            if !self.holds(p, k) && d < best.0 {
                self.look(p, k, best);
            }
        }
    }
    fn holds(&self, p: V2<T>, k: usize) -> bool {
        let b = &self.nodes[k].1;
        b[0] <= p.0 && b[1] <= p.1 && p.0 <= b[2] && p.1 <= b[3]
    }

    /// `intersections_with_line`: where a line crosses them, from its beginning on, and their numbers
    pub fn crossings(&self, l: Line<T>) -> Vec<(V2<T>, usize)> {
        let mut found = vec![];
        if !self.nodes.is_empty() {
            let b = [less(l[0], l[2]), less(l[1], l[3]), more(l[0], l[2]), more(l[1], l[3])];
            self.cross(l, b, 0, &mut found);
        }
        sort(&mut found, |a: &(T, V2<T>, usize), b| a.0 < b.0);
        found.into_iter().map(|f| (f.1, f.2)).collect()
    }
    fn cross(&self, l: Line<T>, b: Line<T>, at: usize, out: &mut Vec<(T, V2<T>, usize)>) {
        let i = self.nodes[at].0;
        if i != INNER {
            if let Some(p) = crossing(l, self.lines[i as usize]) {
                let v = (p.0 - l[0], p.1 - l[1]);
                out.push((v.0 * v.0 + v.1 * v.1, p, i as usize));
            }
            return;
        }
        for k in [at * 2 + 1, at * 2 + 2] {
            let a = &self.nodes[k].1;
            if a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3] {
                self.cross(l, b, k, out);
            }
        }
    }
    /// `outside`: 1 outside, -1 inside, and 0 on a line or where that is not clear
    pub fn outside(&self, p: V2<T>) -> i32 {
        if self.nodes.is_empty() {
            return 1;
        }
        for along in [0, 1] {
            match self.crossed([p.0, p.1], along, 0) {
                None => return 0,
                Some((a, b)) if a % 2 == 1 && b % 2 == 1 => return -1,
                Some((a, b)) if a % 2 == 0 && b % 2 == 0 => return 1,
                _ => {}
            }
        }
        0
    }
    /// `coordinate_aligned_ray_hit_count`: how many lines there are on either side, or None if the point is on one
    fn crossed(&self, p: [T; 2], along: usize, at: usize) -> Option<(i32, i32)> {
        let (i, _) = self.nodes[at];
        let other = 1 - along;
        if i != INNER {
            let l = self.lines[i as usize];
            let (a, b) = ([l[0], l[1]], [l[2], l[3]]);
            if p[other] < less(a[other], b[other]) || p[other] >= more(a[other], b[other]) {
                return Some((0, 0));
            }
            if p[along] > more(a[along], b[along]) {
                return Some((1, 0));
            }
            if p[along] < less(a[along], b[along]) {
                return Some((0, 1));
            }
            let t = (p[other] - a[other]) / (b[other] - a[other]);
            let v = a[along] + t * (b[along] - a[along]);
            return if p[along] > v {
                Some((1, 0))
            } else if p[along] < v {
                Some((0, 1))
            } else {
                None
            };
        }
        let mut sum = (0, 0);
        for k in [at * 2 + 1, at * 2 + 2] {
            let b = &self.nodes[k].1;
            if b[other] <= p[other] && b[other + 2] >= p[other] {
                let (x, y) = self.crossed(p, along, k)?;
                sum = (sum.0 + x, sum.1 + y);
            }
        }
        Some(sum)
    }
}
impl Fine {
    /// Whether there is a line nearer than `d`: None if it is about there, where only the whole search can tell
    pub fn nearer(&self, p: V2, d: f64) -> Option<bool> {
        const MARGIN: f64 = 1e-9;
        if self.nodes.is_empty() || d.partial_cmp(&MARGIN) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let (least, most) = ((d - MARGIN) * (d - MARGIN), (d + MARGIN) * (d + MARGIN));
        let mut open = vec![];
        let mut result = Some(false);
        if self.away(p, 0) <= most {
            open.push(0);
        }
        while let Some(at) = open.pop() {
            let i = self.nodes[at].0;
            if i != INNER {
                let l = self.lines[i as usize];
                let (v, w) = ((l[2] - l[0], l[3] - l[1]), (p.0 - l[0], p.1 - l[1]));
                let l2 = v.0 * v.0 + v.1 * v.1;
                let t = if l2 > 0.0 { ((w.0 * v.0 + w.1 * v.1) / l2).clamp(0.0, 1.0) } else { 0.0 };
                let x = (w.0 - t * v.0, w.1 - t * v.1);
                let d2 = x.0 * x.0 + x.1 * x.1;
                if d2 < least {
                    return Some(true);
                }
                if d2 <= most {
                    result = None;
                }
                continue;
            }
            let (a, b) = (at * 2 + 1, at * 2 + 2);
            let (da, db) = (self.away(p, a), self.away(p, b));
            for (k, d) in if da < db { [(b, db), (a, da)] } else { [(a, da), (b, db)] } {
                if d <= most {
                    open.push(k);
                }
            }
        }
        result
    }
}
/// `line_alg::intersection`
fn crossing<T: Real>(l: Line<T>, m: Line<T>) -> Option<V2<T>> {
    let cross = |a: V2<T>, b: V2<T>| a.0 * b.1 - a.1 * b.0;
    let sub = |a: V2<T>, b: V2<T>| (a.0 - b.0, a.1 - b.1);
    let (v, w, u) = (sub((l[2], l[3]), (l[0], l[1])), sub((m[2], m[3]), (m[0], m[1])), sub((l[0], l[1]), (m[0], m[1])));
    let all = cross(v, w);
    if all.into().abs() < 0.0001 {
        return None;
    }
    let (s, t) = (cross(w, u) / all, cross(v, u) / all);
    let within = |t: T| (0.0..=1.0).contains(&t.into());
    (within(s) && within(t)).then(|| (l[0] + s * v.0, l[1] + s * v.1))
}
/// `line_alg::distance_to_squared`: the square of how far away a line is, and the point on it that is nearest
pub fn foot<T: Real>(l: Line<T>, p: V2<T>) -> (f64, V2<T>) {
    let len2 = |v: V2| v.0 * v.0 + v.1 * v.1;
    let sub = |a: V2<T>, b: V2<T>| -> V2 { ((a.0 - b.0).into(), (a.1 - b.1).into()) };
    let (a, b) = ((l[0], l[1]), (l[2], l[3]));
    let (v, w) = (sub(b, a), sub(p, a));
    let l2 = len2(v);
    let t = w.0 * v.0 + w.1 * v.1;
    if l2 == 0.0 || t <= 0.0 {
        return (len2(w), a);
    }
    if t >= l2 {
        return (len2(sub(p, b)), b);
    }
    let k = t / l2;
    let to = (k * v.0, k * v.1);
    (len2((to.0 - w.0, to.1 - w.1)), (T::of(a.0.into() + to.0), T::of(a.1.into() + to.1)))
}
