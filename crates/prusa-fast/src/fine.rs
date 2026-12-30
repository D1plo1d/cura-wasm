//! Lines in a tree of boxes, in millimetres: PrusaSlicer's `AABBTreeLines` for `Linef`

use crate::near::split;
use crate::walls::Shape;
use boostvoronoi::utils::sort::sort;

pub type V2 = (f64, f64);
/// From where to where
pub type Line = [f64; 4];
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
pub struct Fine {
    pub lines: Vec<Line>,
    nodes: Vec<(u32, Line)>,
}
impl Fine {
    pub fn new(lines: Vec<Line>) -> Fine {
        let mut out = Fine { nodes: vec![], lines };
        if !out.lines.is_empty() {
            out.nodes = vec![(INNER, [0.0; 4]); out.lines.len().next_power_of_two() * 2 - 1];
            let mut list: Vec<(u32, [f64; 2])> =
                (0..).zip(out.lines.iter().map(|l| [(l[0] + l[2]) * 0.5, (l[1] + l[3]) * 0.5])).collect();
            out.build(&mut list, 0);
        }
        out
    }
    fn build(&mut self, list: &mut [(u32, [f64; 2])], at: usize) {
        let of = |i: u32| {
            let l = self.lines[i as usize];
            [l[0].min(l[2]), l[1].min(l[3]), l[0].max(l[2]), l[1].max(l[3])]
        };
        if let [one] = list {
            self.nodes[at] = (one.0, of(one.0));
            return;
        }
        let b = list[1..]
            .iter()
            .map(|l| of(l.0))
            .fold(of(list[0].0), |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
        self.nodes[at] = (INNER, b);
        let axis = (b[3] - b[1] > b[2] - b[0]) as usize;
        let mid = (list.len() - 1) / 2;
        split(list, mid, |l| l.1[axis]);
        let (a, b) = list.split_at_mut(mid + 1);
        self.build(a, at * 2 + 1);
        self.build(b, at * 2 + 2);
    }
    /// The square of how far away a box is
    fn away(&self, p: V2, k: usize) -> f64 {
        let b = &self.nodes[k].1;
        let out = |v: f64, low: f64, high: f64| {
            if low > v {
                low - v
            } else if v > high {
                v - high
            } else {
                0.0
            }
        };
        let (x, y) = (out(p.0, b[0], b[2]), out(p.1, b[1], b[3]));
        x * x + y * y
    }
    /// The square of how far away the nearest one is, the point on it, and its number, if that is less than `most`
    pub fn find(&self, p: V2, most: f64) -> (f64, V2, usize) {
        let mut best = (most, (0.0, 0.0), usize::MAX);
        if !self.nodes.is_empty() {
            self.look(p, 0, &mut best);
        }
        best
    }
    /// `distance_from_lines_extra`: how far it is to the nearest one
    pub fn near(&self, p: V2) -> (f64, V2, usize) {
        let (d2, to, i) = self.find(p, f64::INFINITY);
        (d2.sqrt(), to, i)
    }
    fn look(&self, p: V2, at: usize, best: &mut (f64, V2, usize)) {
        let i = self.nodes[at].0;
        if i != INNER {
            let (d2, to) = foot(self.lines[i as usize], p);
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
    fn holds(&self, p: V2, k: usize) -> bool {
        let b = &self.nodes[k].1;
        b[0] <= p.0 && b[1] <= p.1 && p.0 <= b[2] && p.1 <= b[3]
    }

    /// `intersections_with_line`: where a line crosses them, from its beginning on, and their numbers
    pub fn crossings(&self, l: Line) -> Vec<(V2, usize)> {
        let mut found = vec![];
        if !self.nodes.is_empty() {
            let b = [l[0].min(l[2]), l[1].min(l[3]), l[0].max(l[2]), l[1].max(l[3])];
            self.cross(l, b, 0, &mut found);
        }
        sort(&mut found, |a, b| a.0 < b.0);
        found.into_iter().map(|f| (f.1, f.2)).collect()
    }
    fn cross(&self, l: Line, b: Line, at: usize, out: &mut Vec<(f64, V2, usize)>) {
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
    pub fn outside(&self, p: V2) -> i32 {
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
    fn crossed(&self, p: [f64; 2], along: usize, at: usize) -> Option<(i32, i32)> {
        let (i, _) = self.nodes[at];
        let other = 1 - along;
        if i != INNER {
            let l = self.lines[i as usize];
            let (a, b) = ([l[0], l[1]], [l[2], l[3]]);
            if p[other] < a[other].min(b[other]) || p[other] >= a[other].max(b[other]) {
                return Some((0, 0));
            }
            if p[along] > a[along].max(b[along]) {
                return Some((1, 0));
            }
            if p[along] < a[along].min(b[along]) {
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
fn crossing(l: Line, m: Line) -> Option<V2> {
    let cross = |a: V2, b: V2| a.0 * b.1 - a.1 * b.0;
    let (v, w, u) = ((l[2] - l[0], l[3] - l[1]), (m[2] - m[0], m[3] - m[1]), (l[0] - m[0], l[1] - m[1]));
    let all = cross(v, w);
    if all.abs() < 0.0001 {
        return None;
    }
    let (s, t) = (cross(w, u) / all, cross(v, u) / all);
    let within = |t: f64| (0.0..=1.0).contains(&t);
    (within(s) && within(t)).then(|| (l[0] + s * v.0, l[1] + s * v.1))
}
/// `line_alg::distance_to_squared`: the square of how far away a line is, and the point on it that is nearest
pub fn foot(l: Line, p: V2) -> (f64, V2) {
    let len2 = |v: V2| v.0 * v.0 + v.1 * v.1;
    let (a, b) = ((l[0], l[1]), (l[2], l[3]));
    let (v, w) = ((b.0 - a.0, b.1 - a.1), (p.0 - a.0, p.1 - a.1));
    let l2 = len2(v);
    let t = w.0 * v.0 + w.1 * v.1;
    if l2 == 0.0 || t <= 0.0 {
        return (len2(w), a);
    }
    if t >= l2 {
        return (len2((p.0 - b.0, p.1 - b.1)), b);
    }
    let k = t / l2;
    let to = (k * v.0, k * v.1);
    (len2((to.0 - w.0, to.1 - w.1)), (a.0 + to.0, a.1 + to.1))
}
