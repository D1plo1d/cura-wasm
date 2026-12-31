//! In which order lines are drawn, and which way round, so that the way between them is short: PrusaSlicer's
//! `ShortestPath.cpp`. The shortest gaps are closed first, and then pieces of the whole are turned as long as that helps.

use crate::clipper::Pt;
use crate::near::{Queue, Tree, NONE};
use crate::walls::Shape;
use boostvoronoi::utils::sort::sort;

type V = [f64; 2];
/// A line's number, and whether it is turned around
pub type Next = (u32, bool);

fn at(p: Pt) -> V {
    [p.x as f64, p.y as f64]
}
fn apart2(a: V, b: V) -> f64 {
    let (x, y) = (a[0] - b[0], a[1] - b[1]);
    x * x + y * y
}
fn apart(a: V, b: V) -> f64 {
    apart2(a, b).sqrt()
}
/// The same for points as the original has it, where the difference wraps around
fn gap2(a: Pt, b: Pt) -> f64 {
    let (x, y) = (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64);
    x * x + y * y
}

/// Which chain each number is part of now
struct Same(Vec<usize>);
impl Same {
    fn of(&mut self, k: usize) -> usize {
        let mut last = k;
        while self.0[last] != last {
            last = self.0[last];
        }
        self.0[k] = last;
        last
    }
    fn next(&mut self) -> usize {
        self.0.push(self.0.len());
        self.0.len() - 1
    }
}

/// Goes from line to line. `out`: where each end leads to
fn follow(out: &[usize], first: usize, turns: impl Fn(usize) -> bool) -> Option<Vec<Next>> {
    let mut all = Vec::with_capacity(out.len() / 2);
    let mut k = first;
    while k != NONE && all.len() < out.len() / 2 {
        if k & 1 == 1 && !turns(k / 2) {
            return None;
        }
        all.push((k as u32 / 2, k & 1 == 1));
        k = out[k ^ 1];
    }
    Some(all)
}

/// `chain_segments_greedy_constrained_reversals`: `ends` has two for each line. `turns`: which of them can be turned, or all
pub fn chain(ends: &[Pt], turns: Option<&[u8]>, start: Option<Pt>) -> Vec<Next> {
    let turns = |k: usize| turns.is_none_or(|t| t[k] != 0);
    let n = ends.len();
    if n <= 2 {
        let turned = |s: Pt| turns(0) && gap2(ends[1], s) < gap2(ends[0], s);
        return (0..n as u32 / 2).map(|k| (k, start.is_some_and(turned))).collect();
    }
    let tree = Tree::new(ends.iter().map(|p| at(*p)).collect());
    let mut chains = Same(vec![0]);
    let mut part = vec![0; n];
    let mut out = vec![NONE; n];
    let from = start.and_then(|s| tree.nearest(at(s), |k| k & 1 == 0 || turns(k / 2)));
    if let Some(k) = from {
        part[k] = chains.next();
    }
    let mut queue = Queue::new(n);
    for k in (0..n).filter(|k| Some(*k) != from) {
        let p = tree.point(k);
        let near = tree.nearest(p, |i| Some(i) != from && i ^ k > 1);
        out[k] = near.unwrap_or(NONE);
        queue.push(k, near.map_or(f64::MAX, |i| apart2(tree.point(i), p)));
    }
    let mut left = n / 2 - 1;
    let mut first = from;
    let mut last = None;
    while let Some(a) = queue.first() {
        let b = out[a];
        if b == NONE {
            // There is nothing it could go to: the original would crash.
            return closest(&tree, turns, from.unwrap_or(0));
        }
        let (one, two) = (chains.of(part[a ^ 1]), chains.of(part[b ^ 1]));
        if part[b] == 0 && (one != two || one == 0) {
            queue.pop();
            queue.remove(b);
            out[b] = a;
            let all = match (one, two) {
                (0, 0) => chains.next(),
                (0, k) | (k, 0) => k,
                (a, b) => {
                    chains.0[a.max(b)] = a.min(b);
                    a.min(b)
                }
            };
            (part[a], part[b]) = (all, all);
            left -= 1;
            if left == 0 {
                first = first.or_else(|| queue.pop());
                last = queue.pop();
                for k in first.into_iter().chain(last) {
                    out[k] = NONE;
                }
                break;
            }
        } else {
            let p = tree.point(a);
            let near = tree.nearest(p, |i| {
                i ^ a > 1 && part[i] == 0 && {
                    let to = chains.of(part[i ^ 1]);
                    to != one || one == 0
                }
            });
            out[a] = near.unwrap_or(NONE);
            queue.set(a, near.map_or(f64::MAX, |i| apart2(tree.point(i), p)));
        }
    }
    first
        .and_then(|k| follow(&out, k, turns))
        .or_else(|| last.filter(|_| start.is_none()).and_then(|k| follow(&out, k, turns)))
        .unwrap_or_else(|| closest(&tree, turns, from.unwrap_or(0)))
}
/// `chain_points`: the order to go to points in
pub fn points(p: &[Pt], start: Option<Pt>) -> Vec<u32> {
    let ends: Vec<Pt> = p.iter().flat_map(|p| [*p, *p]).collect();
    chain(&ends, None, start).into_iter().map(|(k, _)| k).collect()
}
/// `chain_segments_closest_point`: always on to the nearest one
fn closest(tree: &Tree<2>, turns: impl Fn(usize) -> bool, first: usize) -> Vec<Next> {
    let n = tree.len();
    let mut used = vec![false; n];
    let mut all = vec![];
    let mut k = Some(first);
    while let Some(a) = k {
        (used[a], used[a ^ 1]) = (true, true);
        all.push((a as u32 / 2, a & 1 == 1));
        k = tree.nearest(tree.point(a ^ 1), |i| !used[i] && (i & 1 == 0 || turns(i / 2)));
    }
    all
}

#[derive(Clone, Copy)]
struct Chain {
    /// How long the ways in it are, and how long they would be if all its lines were turned
    cost: f64,
    turned: f64,
    first: usize,
    last: usize,
}
struct Chains {
    all: Vec<Chain>,
    same: Same,
    /// For each end which chain it is an inner part of
    part: Vec<usize>,
    out: Vec<usize>,
    /// Where to go to from an end
    to: Vec<usize>,
}
impl Chains {
    fn next(&mut self) -> usize {
        self.all.push(Chain { cost: 0.0, turned: 0.0, first: NONE, last: NONE });
        self.same.next()
    }
    /// What it takes to turn all of a chain
    fn price(&mut self, chain: usize) -> f64 {
        let c = &self.all[self.same.of(chain)];
        c.turned - c.cost
    }
    /// Turns each line in a chain where it is.
    fn turn(&mut self, chain: usize) {
        let mut c = self.all[chain];
        let (mut k, mut before) = (c.first, NONE);
        while k != NONE {
            let end = k ^ 1;
            let next = self.out[end];
            self.out[end] = before;
            if before != NONE {
                self.out[before] = end;
            }
            (before, k) = (k, next);
        }
        self.out[before] = NONE;
        std::mem::swap(&mut c.cost, &mut c.turned);
        self.part.swap(c.first, c.first ^ 1);
        self.part.swap(c.last, c.last ^ 1);
        (c.first, c.last) = (c.first ^ 1, c.last ^ 1);
        self.all[chain] = c;
    }
    /// `update_end_point_in_queue`: looks for the nearest end that this one could go to now.
    fn look(&mut self, queue: &mut Queue, tree: &Tree<2>, k: usize) {
        self.to[k] = NONE;
        let own = self.same.of(self.part[k].max(self.part[k ^ 1]));
        let p = tree.point(k);
        let near = tree.nearest(p, |i| {
            let (a, b) = (self.part[i], self.part[i ^ 1]);
            if i ^ k <= 1 || a > 0 && b > 0 {
                return false;
            }
            let other = self.same.of(a.max(b));
            own != other || own == 0
        });
        let mut way = f64::MAX;
        if let Some(i) = near {
            self.to[k] = i;
            way = apart(tree.point(i), p);
            if self.part[k] > 0 {
                way += self.price(own);
            }
            if self.part[i] > 0 {
                way += self.price(self.part[i]);
            }
        }
        queue.set(k, way);
    }
}

/// `chain_segments_greedy2`: may also go to an end in the middle, if all of one side is turned for it. The original can be told
/// where to start, but then it loses lines, and nothing does so.
fn chain2(ends: &[Pt]) -> Vec<Next> {
    let n = ends.len();
    if n <= 2 {
        return (0..n as u32 / 2).map(|k| (k, false)).collect();
    }
    let tree = Tree::new(ends.iter().map(|p| at(*p)).collect());
    let mut c = Chains {
        all: vec![Chain { cost: 0.0, turned: 0.0, first: NONE, last: NONE }],
        same: Same(vec![0]),
        part: vec![0; n],
        out: vec![NONE; n],
        to: vec![NONE; n],
    };
    let mut queue = Queue::new(n);
    for k in 0..n {
        let p = tree.point(k);
        let near = tree.nearest(p, |i| i ^ k > 1);
        c.to[k] = near.unwrap_or(NONE);
        queue.push(k, near.map_or(f64::MAX, |i| apart(tree.point(i), p)));
    }
    let mut left = n / 2 - 1;
    // The original gives up after as many turns too, and crashes then.
    for _ in 0..n * 8 {
        let Some(a) = queue.first() else { break };
        let b = c.to[a];
        if b == NONE {
            break;
        }
        let (a2, b2) = (a ^ 1, b ^ 1);
        let (turn_a, turn_b) = (c.part[a] > 0, c.part[b] > 0);
        let one = c.same.of(c.part[if turn_a { a } else { a2 }]);
        let two = c.same.of(c.part[if turn_b { b } else { b2 }]);
        let good = !(turn_b && c.part[b2] > 0) && (one != two || one == 0) && {
            let mut way = apart(tree.point(b), tree.point(a));
            if turn_a {
                way += c.price(one);
            }
            if turn_b {
                way += c.price(two);
            }
            // What the queue has may be out of date.
            (way - queue.worth(a)).abs() <= 0.0001 / 0.000001
        };
        if !good {
            c.look(&mut queue, &tree, a);
            continue;
        }
        queue.pop();
        queue.remove(b);
        c.to[a] = NONE;
        if turn_a {
            c.turn(one);
        }
        if turn_b {
            c.turn(two);
        }
        let all = match (one, two) {
            (0, 0) => c.next(),
            (0, k) | (k, 0) => k,
            (a, b) => {
                (c.same.0[a], c.same.0[b]) = (a.min(b), a.min(b));
                a.min(b)
            }
        };
        let side = |chain: usize, end: usize| {
            let k = c.all[chain];
            match chain {
                0 => (end ^ 1, 0.0, 0.0),
                _ if k.first == end => (k.last, k.cost, k.turned),
                _ => (k.first, k.cost, k.turned),
            }
        };
        let ((first, cost1, turned1), (last, cost2, turned2)) = (side(one, a), side(two, b));
        c.all[all] = Chain {
            cost: cost1 + cost2 + apart(tree.point(b), tree.point(a)),
            turned: turned1 + turned2 + apart(tree.point(b2), tree.point(a2)),
            first,
            last,
        };
        for (end, own) in [(first, a2), (last, b2)] {
            if end != own && queue.has(own) {
                queue.remove(own);
            }
        }
        (c.out[a], c.out[b]) = (b, a);
        for k in [a, b, a2, b2] {
            c.part[k] = all;
        }
        (c.part[first], c.part[last]) = (0, 0);
        left -= 1;
        if left == 0 {
            let first = std::iter::from_fn(|| queue.pop()).find(|k| c.out[*k] == NONE);
            return first.and_then(|k| follow(&c.out, k, |_| true)).unwrap_or_default();
        }
        c.look(&mut queue, &tree, first ^ 1);
        c.look(&mut queue, &tree, last ^ 1);
        if turn_a {
            c.look(&mut queue, &tree, first);
        }
        if turn_b {
            c.look(&mut queue, &tree, last);
        }
    }
    closest(&tree, |_| true, 0)
}

/// `reorder_by_two_exchanges_with_segment_flipping`: cuts the whole way in three, and puts the pieces together in the best of
/// all orders, turned or not. `edges`: both ends of each line and its number
fn exchange(edges: &mut Vec<([V; 2], usize)>) {
    let n = edges.len();
    if n < 2 {
        return;
    }
    // How long the way up to each line is, and how long it would be with all lines turned
    let mut costs = vec![[0.0; 2]; n];
    let mut gaps: Vec<(f64, usize)> = vec![];
    for _ in 0..n.min(100) {
        gaps.clear();
        for i in 1..n {
            let (a, b) = (&edges[i - 1].0, &edges[i].0);
            let l = apart(b[0], a[1]);
            costs[i] = [costs[i - 1][0] + l, costs[i - 1][1] + apart(b[1], a[0])];
            gaps.push((l, i));
        }
        sort(&mut gaps, |a, b| a.0 > b.0);
        let whole = costs[n - 1];
        let mut tried = vec![false; n];
        let mut found = None;
        for &(_, i) in &gaps {
            tried[i] = true;
            let mut best = whole[0];
            for j in (1..n).filter(|j| !tried[*j]) {
                let (a, b) = (i.min(j), i.max(j));
                let less = |a: [f64; 2], b: [f64; 2]| [a[0] - b[0], a[1] - b[1]];
                let pieces =
                    [(0, a, costs[a - 1]), (a, b, less(costs[b - 1], costs[a])), (b, n, less(whole, costs[b]))];
                if let Some((cost, how)) = cheapest(edges, &pieces, best) {
                    best = cost;
                    found = Some((a, b, how));
                }
            }
            if found.is_some() {
                break;
            }
        }
        let Some((a, b, (order, how))) = found else { return };
        let mut new = Vec::with_capacity(n);
        for (k, piece) in order.into_iter().enumerate() {
            let piece = &edges[[0..a, a..b, b..n][piece].clone()];
            let (back, turned) = (how >> (k * 2) & 1 == 1, how >> (k * 2 + 1) & 1 == 1);
            let from = new.len();
            new.extend_from_slice(piece);
            if back {
                new[from..].reverse();
            }
            if back != turned {
                new[from..].iter_mut().for_each(|e| e.0.swap(0, 1));
            }
        }
        *edges = new;
    }
}
const ORDERS: [[usize; 3]; 3] = [[0, 1, 2], [0, 2, 1], [1, 0, 2]];
/// `minimum_crossover_cost`: the best order of three pieces. Two bits for each say whether it goes backwards and whether its
/// lines are turned. None: none is shorter than `now`.
fn cheapest(
    edges: &[([V; 2], usize)],
    pieces: &[(usize, usize, [f64; 2]); 3],
    now: f64,
) -> Option<(f64, ([usize; 3], usize))> {
    let single = pieces.map(|p| p.0 + 1 == p.1);
    // Where a piece ends with these two bits, and begins if the lower one is the other way round
    let point = |k: usize, how: usize| {
        let (first, last, _) = pieces[k];
        let turned = how >> 1;
        if how & 1 == 1 {
            edges[first].0[turned]
        } else {
            edges[last - 1].0[1 - turned]
        }
    };
    let points: [[V; 4]; 3] = std::array::from_fn(|k| std::array::from_fn(|how| point(k, how)));
    let mut ways = [[None; 16]; 9];
    let mut way = |from: usize, a: usize, to: usize, b: usize| {
        *ways[from * 3 + to][a * 4 + b].get_or_insert_with(|| apart(points[to][b ^ 1], points[from][a]))
    };
    let mut best = now;
    let mut found = None;
    for how in 0..64 {
        for order in ORDERS {
            let bits = [how & 3, how >> 2 & 3, how >> 4];
            let [a, b, c] = order;
            let own = pieces[a].2[bits[0] >> 1] + pieces[b].2[bits[1] >> 1] + pieces[c].2[bits[2] >> 1];
            if own >= best || how == 0 && order == ORDERS[0] || (0..3).any(|k| single[order[k]] && bits[k] & 1 == 1) {
                continue;
            }
            let cost = own + way(a, bits[0], b, bits[1]) + way(b, bits[1], c, bits[2]);
            if cost < best {
                best = cost;
                found = Some((cost, (order, how)));
            }
        }
    }
    found
}

/// `chain_polylines`
pub fn lines(src: &Shape) -> Shape {
    let mut out = Shape::default();
    let ends: Vec<Pt> = src.iter().flat_map(|l| [l[0], l[l.len() - 1]]).collect();
    let mut order = chain2(&ends);
    if order.len() > 1 {
        let end = |(k, turned): &Next, last: bool| ends[*k as usize * 2 + (*turned != last) as usize];
        let mut edges: Vec<_> =
            order.iter().enumerate().map(|(i, o)| ([at(end(o, false)), at(end(o, true))], i)).collect();
        exchange(&mut edges);
        order = edges
            .iter()
            .map(|(e, i)| {
                let (k, turned) = order[*i];
                (k, turned != (e[1] == at(end(&order[*i], false))))
            })
            .collect();
    }
    for (k, turned) in order {
        out.push(src.get(k as usize));
        if turned {
            let from = out.points.len() - src.get(k as usize).len();
            out.points[from..].reverse();
        }
    }
    out
}
