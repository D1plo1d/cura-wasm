//! The way around edges that have curled up: PrusaSlicer's `JPSPathFinder`, which jumps through a grid of squares

use std::collections::{HashMap, HashSet};

use crate::clipper::Pt;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::hashed::Set;
use crate::near::{Queue, Tree};

/// `scaled(1.5)`
const SIZE: i32 = (1.5 / 0.000001) as i32;
fn square(p: Pt) -> Pt {
    Pt::new(p.x / SIZE, p.y / SIZE)
}
fn plus(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x.wrapping_add(b.x), a.y.wrapping_add(b.y))
}
fn minus(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x.wrapping_sub(b.x), a.y.wrapping_sub(b.y))
}
fn norm(v: Pt) -> f64 {
    (v.x as f64 * v.x as f64 + v.y as f64 * v.y as f64).sqrt()
}
/// `dda`: goes through the squares from one to another until `f` says false
fn squares(a: Pt, b: Pt, mut f: impl FnMut(Pt) -> bool) {
    let (dx, dy) = ((b.x - a.x).abs(), (b.y - a.y).abs());
    let (sx, sy) = (if b.x > a.x { 1 } else { -1 }, if b.y > a.y { 1 } else { -1 });
    let mut p = a;
    let mut error = dx - dy;
    for _ in 0..1 + dx + dy {
        if !f(p) {
            return;
        }
        if error > 0 {
            p.x += sx;
            error -= dy * 2;
        } else {
            p.y += sy;
            error += dx * 2;
        }
    }
}

/// Squares that are in the way
pub struct Curled {
    taken: HashSet<(i32, i32)>,
    reach: Bounds,
}
impl Default for Curled {
    fn default() -> Curled {
        Curled { taken: HashSet::new(), reach: Bounds::of(&[]) }
    }
}
impl Curled {
    fn has(&self, p: Pt) -> bool {
        self.taken.contains(&(p.x, p.y))
    }
    /// `add_obstacles`, for one line
    pub fn add(&mut self, a: Pt, b: Pt) {
        let (a, b) = (square(a), square(b));
        let v = (b.y.wrapping_sub(a.y) as f64, b.x.wrapping_sub(a.x) as f64);
        let l2 = v.0 * v.0 + v.1 * v.1;
        let l = if l2 > 0.0 { l2.sqrt() } else { 1.0 };
        let beside = Pt::new(whole32((v.0 / l).ceil()), whole32((v.1 / l).ceil()));
        for (a, b) in [(a, b), (plus(a, beside), plus(b, beside))] {
            squares(a, b, |p| {
                self.reach = self.reach.with(Bounds([p.x, p.y, p.x, p.y]));
                self.taken.insert((p.x, p.y));
                true
            });
        }
    }
    /// `find_path`
    pub fn go(&self, from: Pt, to: Pt) -> Vec<Pt> {
        let (mut start, mut end) = (square(from), square(to));
        let v = minus(start, end);
        if self.taken.is_empty() || ((v.x as f32 * v.x as f32 + v.y as f32 * v.y as f32).sqrt() as f64) < 3.0 {
            return vec![from, to];
        }
        // From the first free square on
        let free = |a: Pt, b: Pt| {
            let mut out = a;
            if self.has(a) {
                squares(a, b, |p| {
                    let is = !self.has(p) || out == b;
                    if is {
                        out = p;
                    }
                    !is
                });
            }
            out
        };
        start = free(start, end);
        end = free(end, start);
        let [mut l, mut t, mut r, mut b] =
            [start.x.min(end.x) - 5, start.y.min(end.y) - 5, start.x.max(end.x) + 5, start.y.max(end.y) + 5];
        let side = 2 * (r - l).max(b - t);
        // Each side moves on its own, and the next one sees that.
        r += (side - (r - l)) / 2;
        l -= (side - (r - l)) / 2;
        b += (side - (b - t)) / 2;
        t -= (side - (b - t)) / 2;
        let m = self.reach.0;
        let reach = Bounds([
            l.max(m[0].wrapping_add(1)),
            t.max(m[1].wrapping_add(1)),
            r.min(m[2].wrapping_sub(1)),
            b.min(m[3].wrapping_sub(1)),
        ]);
        let open = |p: Pt| reach.contains(p) && (p == start || p == end || !self.has(p));
        let mut way = Jumps { end, open: &open }.search(start);
        way.reverse();
        // Without points in the middle of straight lines
        let turn = |a: Pt, b: Pt| {
            let v = minus(b, a);
            let v = (v.x as f32, v.y as f32);
            let l2 = v.0 * v.0 + v.1 * v.1;
            if l2 > 0.0 {
                (v.0 / l2.sqrt(), v.1 / l2.sqrt())
            } else {
                v
            }
        };
        let mut less = vec![way[0]];
        for w in way.windows(3) {
            if turn(w[0], w[1]) != turn(w[1], w[2]) {
                less.push(w[1]);
            }
        }
        less.push(way[way.len() - 1]);
        // And without those that one can go past
        let way = less;
        let mut out = vec![way[0]];
        let mut last = 0;
        for i in 1..way.len() {
            if i - last < 2 {
                continue;
            }
            let mut passable = true;
            squares(out[out.len() - 1], way[i], |p| {
                passable = p == start || p == end || !self.has(p);
                passable
            });
            if !passable {
                out.push(way[i - 1]);
                last = i - 1;
            }
        }
        out.push(way[way.len() - 1]);
        out.iter_mut().for_each(|p| *p = Pt::new(p.x.wrapping_mul(SIZE), p.y.wrapping_mul(SIZE)));
        let n = out.len();
        (out[0], out[n - 1]) = (from, to);
        out
    }
}

/// `JPSTracer`
struct Jumps<'a> {
    end: Pt,
    open: &'a dyn Fn(Pt) -> bool,
}
/// `astar::QNode`
struct Node {
    at: Pt,
    /// The way that one came
    way: Pt,
    parent: usize,
    far: f32,
    left: f32,
}
const NONE: usize = usize::MAX;
impl Jumps<'_> {
    /// `find_jump_point`
    fn jump(&self, start: Pt, way: Pt) -> Pt {
        let mut next = plus(start, way);
        while next != self.end && (self.open)(next) && !self.stops(next, way) {
            next = plus(next, way);
        }
        if (self.open)(next) {
            next
        } else {
            start
        }
    }
    /// `is_jump_point`
    fn stops(&self, p: Pt, way: Pt) -> bool {
        if way.x != 0 && way.y != 0 {
            let (x, y) = (Pt::new(way.x, 0), Pt::new(0, way.y));
            self.forced(p, way, x, y).iter().any(Option::is_some) || self.jump(p, x) != p || self.jump(p, y) != p
        } else {
            self.sides(p, way).iter().any(Option::is_some)
        }
    }
    /// Where one has to turn round a corner on the way through one
    fn forced(&self, p: Pt, way: Pt, x: Pt, y: Pt) -> [Option<Pt>; 2] {
        [x, y].map(|d| {
            let turn = minus(minus(way, d), d);
            (!(self.open)(minus(p, d)) && (self.open)(plus(p, turn))).then_some(turn)
        })
    }
    /// The same on a straight way
    fn sides(&self, p: Pt, way: Pt) -> [Option<Pt>; 2] {
        let side = Pt::new(way.y, way.x);
        [side, minus(Pt::new(0, 0), side)].map(|d| {
            let turn = plus(way, d);
            (!(self.open)(plus(p, d)) && (self.open)(plus(p, turn))).then_some(turn)
        })
    }
    /// `foreach_reachable`
    fn next(&self, p: Pt, way: Pt) -> Vec<(Pt, Pt)> {
        let at = |x, y| Pt::new(x, y);
        let ways: Vec<Pt> = match (way.x != 0, way.y != 0) {
            (false, false) => {
                vec![at(1, 0), at(1, 1), at(0, 1), at(-1, 1), at(-1, 0), at(-1, -1), at(0, -1), at(1, -1)]
            }
            (true, true) => {
                let (x, y) = (at(way.x, 0), at(0, way.y));
                self.forced(p, way, x, y).into_iter().flatten().chain([x, y, way]).collect()
            }
            _ => self.sides(p, way).into_iter().flatten().chain([way]).collect(),
        };
        ways.into_iter().map(|w| (self.jump(p, w), w)).filter(|n| n.0 != p).collect()
    }
    /// `search_route`: from the end back to the start. Where there is no way, from the end to the nearest square that can be reached
    fn search(&self, start: Pt) -> Vec<Pt> {
        // `unique_id`
        let id = |p: Pt| ((p.x as u16 as u64) << 16) + p.y as u16 as u64;
        let left = |p: Pt| if p == self.end { -1.0 } else { norm(minus(self.end, p)) as f32 };
        let mut nodes = vec![Node { at: start, way: Pt::new(0, 0), parent: NONE, far: 0.0, left: 0.0 }];
        let mut known: HashMap<u64, usize> = HashMap::from([(id(start), 0)]);
        // In the order in which GNU's library goes through them
        let mut order: Set<u64> = Set::new(|v| *v);
        order.insert(id(start));
        let mut queue = Queue::new(1);
        queue.push(0, 0.0);
        let mut goal = if left(start) < 0.0 { 0 } else { NONE };
        while goal == NONE {
            let Some(q) = queue.pop() else { break };
            for (at, way) in self.next(nodes[q].at, nodes[q].way) {
                let far = nodes[q].far + norm(minus(nodes[q].at, at)) as f32;
                let node = Node { at, way, parent: q, far, left: left(at) };
                let is_goal = node.left < 0.0;
                let k = *known.entry(id(at)).or_insert_with(|| {
                    nodes.push(Node { at, way, parent: NONE, far: f32::INFINITY, left: 0.0 });
                    queue.grow();
                    nodes.len() - 1
                });
                order.insert(id(at));
                if is_goal || node.far < nodes[k].far {
                    if !is_goal {
                        queue.set(k, (node.far + node.left) as f64);
                    }
                    nodes[k] = node;
                }
                if is_goal {
                    goal = k;
                    break;
                }
            }
        }
        let mut out = vec![];
        let mut k = goal;
        if goal == NONE {
            let ids: Vec<usize> = order.iter().map(|i| known[i]).collect();
            let at = |p: Pt| [p.x as f32 as f64, p.y as f32 as f64];
            let tree = Tree::new(ids.iter().map(|k| at(nodes[*k].at)).collect());
            k = tree.nearest(at(self.end), |_| true).map_or(0, |i| ids[i]);
            out.push(self.end);
        }
        while k != NONE {
            out.push(nodes[k].at);
            k = nodes[k].parent;
        }
        out
    }
}
