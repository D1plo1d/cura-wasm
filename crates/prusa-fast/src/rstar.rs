//! `boost::geometry::index::rtree` with `rstar<16, 4>`, for lines with numbers. Where several are equally near, which one it
//! finds depends on how the tree grew, so it grows in the same way, with the same rounding.

use crate::clipper::Pt;
use boostvoronoi::utils::sort::{nth_element, partial_sort, sort, Queue};

const MOST: usize = 16;
const LEAST: usize = 4;
/// `default_rstar_reinserted_elements_s`
const AGAIN: usize = MOST * 3 / 10;

/// Left, top, right and bottom
type Bounds = [f32; 4];
/// Two points
pub type Segment = [f32; 4];

pub fn segment(a: Pt, b: Pt) -> Segment {
    [a.x as f32, a.y as f32, b.x as f32, b.y as f32]
}

/// A line in a leaf, or a node in another node
#[derive(Clone, Copy, Debug)]
struct Item {
    b: Bounds,
    line: Segment,
    id: u32,
}
fn with(a: Bounds, b: Bounds) -> Bounds {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}
fn all(items: &[Item]) -> Bounds {
    items[1..].iter().fold(items[0].b, |b, i| with(b, i.b))
}
fn content(b: Bounds) -> f64 {
    (b[2] - b[0]) as f64 * (b[3] - b[1]) as f64
}
fn margin(b: Bounds) -> f64 {
    (b[2] - b[0]) as f64 + b[3] as f64 - b[1] as f64
}
fn common(a: Bounds, b: Bounds) -> f64 {
    let c = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    if c[2] < c[0] || c[3] < c[1] {
        0.0
    } else {
        content(c)
    }
}
fn inside(a: Bounds, b: Bounds) -> bool {
    a[0] >= b[0] && a[1] >= b[1] && a[2] <= b[2] && a[3] <= b[3]
}

#[derive(Default)]
pub struct Tree {
    nodes: Vec<Vec<Item>>,
    root: usize,
    /// How many levels there are above the leaves
    depth: usize,
}
/// Where an item goes
struct Way {
    item: Item,
    level: usize,
    /// Whether this is the first of them, for which a leaf that is full gives some away before it is split
    first: bool,
    /// What is to be put in again, and how far above the leaves
    again: Vec<Item>,
    height: usize,
}
impl Tree {
    pub fn insert(&mut self, line: Segment, id: usize) {
        if self.nodes.is_empty() {
            self.nodes.push(vec![]);
        }
        let b = [line[0].min(line[2]), line[1].min(line[3]), line[0].max(line[2]), line[1].max(line[3])];
        self.put(Item { b, line, id: id as u32 }, 0);
    }
    fn put(&mut self, item: Item, height: usize) {
        let (again, height) = self.send(item, height, true);
        self.put_again(again, height);
    }
    fn put_again(&mut self, items: Vec<Item>, height: usize) {
        for item in items.into_iter().rev() {
            let (again, height) = self.send(item, height, false);
            if height < self.depth {
                self.put_again(again, height);
            }
        }
    }
    fn send(&mut self, item: Item, height: usize, first: bool) -> (Vec<Item>, usize) {
        let mut way = Way { item, level: self.depth - height, first, again: vec![], height: 0 };
        self.visit(&mut way, self.root, None, 0);
        (way.again, way.height)
    }
    fn visit(&mut self, w: &mut Way, n: usize, parent: Option<(usize, usize)>, level: usize) {
        let full = if level < w.level {
            let k = self.choose(n, w.item.b, self.depth - level);
            let child = &mut self.nodes[n][k];
            child.b = with(child.b, w.item.b);
            let to = child.id as usize;
            self.visit(w, to, Some((n, k)), level + 1);
            !w.first && level + 1 == w.level
        } else {
            self.nodes[n].push(w.item);
            if !w.first && self.nodes[n].len() > MOST {
                self.split(n, parent);
            }
            w.first
        };
        if full {
            w.height = self.depth - level;
            if self.nodes[n].len() > MOST {
                match parent {
                    Some((p, k)) => w.again = self.give_away(n, self.nodes[p][k].b),
                    None => self.split(n, None),
                }
            }
        }
        if let (Some((p, k)), false) = (parent, w.again.is_empty()) {
            self.nodes[p][k].b = all(&self.nodes[n]);
        }
    }
    /// `choose_next_node`
    fn choose(&self, n: usize, b: Bounds, height: usize) -> usize {
        let items = &self.nodes[n];
        let more: Vec<(f64, f64)> = items
            .iter()
            .map(|i| {
                let c = content(with(i.b, b));
                (c - content(i.b), c)
            })
            .collect();
        let mut best = (f64::MAX, f64::MAX);
        let mut at = 0;
        for (i, m) in more.iter().enumerate() {
            if *m < best {
                (best, at) = (*m, i);
            }
        }
        if height > 1 || best.0.abs() <= f64::EPSILON {
            return at;
        }
        // The one that will overlap the others least
        let mut best = (f64::MAX, f64::MAX, f64::MAX);
        let mut at = 0;
        for (i, m) in more.iter().enumerate() {
            let wide = with(items[i].b, b);
            let mut over = 0.0;
            for o in items.iter().enumerate().filter(|o| o.0 != i).map(|o| o.1) {
                let c = common(wide, o.b);
                if c.abs() > f64::EPSILON {
                    over += c - common(items[i].b, o.b);
                }
            }
            let this = (over, m.0, m.1);
            if this < best {
                (best, at) = (this, i);
            }
        }
        at
    }
    /// `remove_elements_to_reinsert`: takes out those that are furthest from the middle.
    fn give_away(&mut self, n: usize, b: Bounds) -> Vec<Item> {
        let mid = |b: Bounds| ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
        let c = mid(b);
        let mut items: Vec<(f64, Item)> = self.nodes[n]
            .iter()
            .map(|i| {
                let m = mid(i.b);
                let (x, y) = (c.0 as f64 - m.0 as f64, c.1 as f64 - m.1 as f64);
                (x * x + y * y, *i)
            })
            .collect();
        partial_sort(&mut items, AGAIN, |a, b| a.0 > b.0);
        self.nodes[n] = items[AGAIN..].iter().map(|i| i.1).collect();
        items.truncate(AGAIN);
        items.into_iter().map(|i| i.1).collect()
    }
    fn split(&mut self, n: usize, parent: Option<(usize, usize)>) {
        let mut items = std::mem::take(&mut self.nodes[n]);
        let (mut least, mut side, mut index) = (f64::MAX, 0, LEAST);
        for axis in 0..2 {
            // By lower and by upper corners
            let [(sum1, a), (sum2, b)] = [axis, axis + 2].map(|k| {
                let mut sorted = items.clone();
                sort(&mut sorted, |a, b| a.b[k] < b.b[k]);
                let mut sum = 0.0;
                let mut best = (f64::MAX, f64::MAX, LEAST);
                for i in LEAST..MOST - LEAST + 2 {
                    let (a, b) = (all(&sorted[..i]), all(&sorted[i..]));
                    sum += margin(a) + margin(b);
                    let (over, size) = (common(a, b), content(a) + content(b));
                    if over < best.0 || over == best.0 && size <= best.1 {
                        best = (over, size, i);
                    }
                }
                (sum, best)
            });
            if sum1 + sum2 < least {
                least = sum1 + sum2;
                let lower = a.0 < b.0 || a.0 == b.0 && a.1 <= b.1;
                (side, index) = if lower { (axis, a.2) } else { (axis + 2, b.2) };
            }
        }
        nth_element(&mut items, index, |a, b| a.b[side] < b.b[side]);
        let more = items.split_off(index);
        let (one, two) = (all(&items), all(&more));
        self.nodes[n] = items;
        self.nodes.push(more);
        let item = |b: Bounds, id: usize| Item { b, line: [0.0; 4], id: id as u32 };
        let new = item(two, self.nodes.len() - 1);
        match parent {
            Some((p, k)) => {
                self.nodes[p][k].b = one;
                self.nodes[p].push(new);
            }
            None => {
                self.nodes.push(vec![item(one, n), new]);
                self.root = self.nodes.len() - 1;
                self.depth += 1;
            }
        }
    }

    pub fn remove(&mut self, line: Segment, id: usize) {
        let b = [line[0].min(line[2]), line[1].min(line[3]), line[0].max(line[2]), line[1].max(line[3])];
        let mut left = vec![];
        if self.nodes.is_empty() || self.take(self.root, 0, b, id as u32, &mut left).is_none() || self.depth == 0 {
            return;
        }
        let root = self.root;
        for (n, height) in left.into_iter().rev() {
            for item in std::mem::take(&mut self.nodes[n]) {
                self.put(item, height);
            }
        }
        if let [one] = self.nodes[root][..] {
            self.root = one.id as usize;
            self.depth -= 1;
        }
    }
    /// Takes a line out from below a node, and nodes that have too few then. Says whether that has too few itself.
    fn take(&mut self, n: usize, level: usize, b: Bounds, id: u32, left: &mut Vec<(usize, usize)>) -> Option<bool> {
        if level == self.depth {
            let k = self.nodes[n].iter().position(|i| i.id == id)?;
            self.nodes[n].swap_remove(k);
            return Some(self.nodes[n].len() < LEAST);
        }
        for k in 0..self.nodes[n].len() {
            let i = self.nodes[n][k];
            if !inside(b, i.b) {
                continue;
            }
            if let Some(few) = self.take(i.id as usize, level + 1, b, id, left) {
                if few {
                    left.push((i.id as usize, self.depth - level - 1));
                    self.nodes[n].swap_remove(k);
                } else {
                    self.nodes[n][k].b = all(&self.nodes[i.id as usize]);
                }
                return Some(self.nodes[n].len() < LEAST);
            }
        }
        None
    }

    /// `nearest(p, 1)` of those that are `good`: its number
    pub fn nearest(&self, p: Pt, good: impl Fn(usize) -> bool) -> Option<usize> {
        let p = (p.x as f32 as f64, p.y as f32 as f64);
        let mut todo = Queue::new(|a: &(f64, usize, usize), b: &(f64, usize, usize)| (a.0, a.1) > (b.0, b.1));
        let mut best: Option<(f64, u32)> = None;
        let (mut n, mut height) = (self.root, self.depth);
        loop {
            for i in self.nodes.get(n)? {
                let within = |d: f64| best.is_none_or(|b| d < b.0);
                if height == 0 {
                    if good(i.id as usize) {
                        let d = away(p, i.line);
                        if within(d) {
                            best = Some((d, i.id));
                        }
                    }
                } else {
                    let out = |v: f64, low: f32, high: f32| {
                        let d = if v < low as f64 { low as f64 - v } else { 0.0 };
                        if v > high as f64 {
                            v - high as f64
                        } else {
                            d
                        }
                    };
                    let (x, y) = (out(p.0, i.b[0], i.b[2]), out(p.1, i.b[1], i.b[3]));
                    let d = y * y + x * x;
                    if within(d) {
                        todo.push((d, height - 1, i.id as usize));
                    }
                }
            }
            match todo.first() {
                Some(t) if best.is_none_or(|b| t.0 < b.0) => {}
                _ => break,
            }
            let Some(next) = todo.pop() else { break };
            (height, n) = (next.1, next.2);
        }
        best.map(|b| b.1 as usize)
    }
    /// All that touch a line: their numbers and themselves
    pub fn crossing(&self, line: Segment) -> Vec<(usize, Segment)> {
        let mut found = vec![];
        if !self.nodes.is_empty() {
            self.cross(self.root, self.depth, line, &mut found);
        }
        found
    }
    fn cross(&self, n: usize, height: usize, line: Segment, found: &mut Vec<(usize, Segment)>) {
        for i in &self.nodes[n] {
            if height == 0 {
                if meets(i.line, line) {
                    found.push((i.id as usize, i.line));
                }
            } else if enters(line, i.b) {
                self.cross(i.id as usize, height - 1, line, found);
            }
        }
    }
}

/// The square of how far a point is from a line
fn away(p: (f64, f64), l: Segment) -> f64 {
    let [ax, ay, bx, by] = l.map(|v| v as f64);
    let (vx, vy) = (bx - ax, by - ay);
    let (wx, wy) = (p.0 - ax, p.1 - ay);
    let c1 = wx * vx + wy * vy;
    let c2 = vx * vx + vy * vy;
    let (x, y) = if c1 <= 0.0 {
        (ax, ay)
    } else if c2 <= c1 {
        (bx, by)
    } else {
        let t = c1 / c2;
        (ax + vx * t, ay + vy * t)
    };
    let (x, y) = (p.0 - x, p.1 - y);
    y * y + x * x
}

/// `math::equals`: within one step of what a number of that size can tell
fn same(a: f32, b: f32) -> bool {
    a == b || (a - b).abs() <= f32::EPSILON * a.abs().max(b.abs()).max(1.0)
}
fn same64(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= f64::EPSILON * a.abs().max(b.abs()).max(1.0)
}
fn less(a: f32, b: f32) -> bool {
    a < b && !same(a, b)
}
type P = (f32, f32);
fn one(a: P, b: P) -> bool {
    same(a.0, b.0) && same(a.1, b.1)
}
/// `side_by_triangle`
fn side(a: P, b: P, p: P) -> i32 {
    if one(a, b) || one(a, p) || one(b, p) {
        return 0;
    }
    let before = |a: P, b: P| if same(a.0, b.0) { !same(a.1, b.1) && a.1 < b.1 } else { a.0 < b.0 };
    let (a, b, p) = if before(p, a) {
        if before(p, b) {
            (p, a, b)
        } else {
            (b, p, a)
        }
    } else if before(a, b) {
        (a, b, p)
    } else {
        (b, p, a)
    };
    let [dx, dy, ex, ey] = [b.0 - a.0, b.1 - a.1, p.0 - a.0, p.1 - a.1].map(|v| v as f64);
    let s = dx * ey - dy * ex;
    let most = dx.abs().max(dy.abs()).max(ex.abs()).max(ey.abs()).max(1.0);
    if s == 0.0 || s.abs() <= f64::EPSILON * most {
        0
    } else if s > 0.0 {
        1
    } else {
        -1
    }
}
/// `intersects` for two segments, from `cartesian_segments`
fn meets(p: Segment, q: Segment) -> bool {
    let (p1, p2, q1, q2) = ((p[0], p[1]), (p[2], p[3]), (q[0], q[1]), (q[2], q[3]));
    let (p_dot, q_dot) = (one(p1, p2), one(q1, q2));
    if p_dot && q_dot {
        return one(p1, q2);
    }
    let apart = |a: f32, b: f32, c: f32, d: f32| {
        let ((a, b), (c, d)) = (if a > b { (b, a) } else { (a, b) }, if c > d { (d, c) } else { (c, d) });
        less(b, c) || less(d, a)
    };
    if apart(p1.0, p2.0, q1.0, q2.0) || apart(p1.1, p2.1, q1.1, q2.1) {
        return false;
    }
    let on_one_side = |a: i32, b: i32| a * b == 1;
    let (s1, s2) = (side(q1, q2, p1), side(q1, q2, p2));
    if on_one_side(s1, s2) {
        return false;
    }
    let (t1, t2) = (side(p1, p2, q1), side(p1, p2, q2));
    if on_one_side(t1, t2) {
        return false;
    }
    let (dx, dy, ex, ey) = (p2.0 - p1.0, p2.1 - p1.1, q2.0 - q1.0, q2.1 - q1.1);
    let mut along = s1 == 0 && s2 == 0 && t1 == 0 && t2 == 0;
    if !along {
        let most = dx.abs().max(dy.abs()).max(ex.abs()).max(ey.abs()).max(1.0);
        let none = |v: f32| v == 0.0 || v.is_finite() && v.abs() <= f32::EPSILON * most;
        along = none(dx * ey - dy * ex) || none(ex * dy - ey * dx);
    }
    if !along {
        return true;
    }
    let (x, sure) = if p_dot {
        (ex.abs() >= ey.abs(), true)
    } else if q_dot {
        (dx.abs() >= dy.abs(), true)
    } else {
        let (x, y) = (dx.abs().min(ex.abs()), dy.abs().min(ey.abs()));
        if x == y {
            (true, x > 0.0)
        } else {
            (x > y, true)
        }
    };
    if !sure {
        return true;
    }
    let [a1, a2, b1, b2] = [p1, p2, q1, q2].map(|v| if x { v.0 } else { v.1 });
    if p_dot || q_dot {
        let (d, s1, s2) = if p_dot { (a1, b1, b2) } else { (b1, a1, a2) };
        let (n, d) = (d - s1, s2 - s1);
        let (n, d) = if d < 0.0 { (-n, -d) } else { (n, d) };
        return n >= 0.0 && n <= d;
    }
    let place = |c: f32, a: f32, b: f32| {
        if same(c, a) {
            1
        } else if same(c, b) {
            3
        } else if if a < b { c < a } else { c > a } {
            0
        } else if if a < b { c > b } else { c < b } {
            4
        } else {
            2
        }
    };
    let (a1w, a2w) = (place(a1, b1, b2), place(a2, b1, b2));
    if a1w < 1 && a2w < 1 || a1w > 3 && a2w > 3 {
        return false;
    }
    (1..=3).contains(&a1w) || (1..=3).contains(&a2w) || place(b1, a1, a2) == 2 || place(b2, a1, a2) == 2
}
/// `intersects` for a segment and a box, from `disjoint_segment_box`
fn enters(l: Segment, b: Bounds) -> bool {
    let sign = |v: f64| (v > 0.0) as i32 - (v < 0.0) as i32;
    let axis = |k: usize| {
        let (p, q, low, high) = (l[k] as f64, l[k + 2] as f64, b[k] as f64, b[k + 2] as f64);
        if l[k + 2] >= l[k] {
            (q - p, low - p, high - p)
        } else {
            (p - q, p - high, p - low)
        }
    };
    let (d, mut low, mut high) = axis(0);
    if same64(d, 0.0) {
        if same64(low, 0.0) {
            low = -1.0;
        }
        if same64(high, 0.0) {
            high = 1.0;
        }
        if sign(low) * sign(high) > 0 {
            return false;
        }
    }
    if low > d || high < 0.0 {
        return false;
    }
    let (mut min, mut max) = ((low, d), (high, d));
    let (d, low, high) = axis(1);
    if same64(d, 0.0)
        && (same64(min.1, 0.0) && min.0 > high || same64(max.1, 0.0) && max.0 < low || sign(low) * sign(high) > 0)
    {
        return false;
    }
    let (from, to) = (min.0 * d, max.0 * d);
    if from > high * min.1 || to < low * max.1 {
        return false;
    }
    if low * min.1 > from {
        min = (low, d);
    }
    if high * max.1 < to {
        max = (high, d);
    }
    !(min.0 > min.1 || max.0 < 0.0)
}
