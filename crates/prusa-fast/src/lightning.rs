//! Lightning infill (`FillLightning`): trees that grow from what has to be held up, downwards from layer to layer, until they
//! reach a wall.

use crate::clipper::{point_in, Fill, Op, Pt};
use crate::edges::Grid;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::join::join;
use crate::lines::distance2;
use crate::memo::{self, Maker};
use crate::ops::Islands;
use crate::order;
use crate::par;
use crate::patterns::Pattern;
use crate::rows::{grid, scale, Failed, Lines};
use crate::surfaces::with;
use crate::walls::Shape;
use boostvoronoi::utils::sort::stable_sort;
use std::collections::HashMap;
use std::sync::Arc;

/// `locator_cell_size`
const CELL: i32 = (4.0 / 0.000001) as i32;
const NONE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// How far one line holds what is above, and a wall
    pub reach: i32,
    pub wall: i32,
    /// How much shorter branches get from layer to layer, and how far they may move
    pub prune: i32,
    pub straighten: i32,
}

fn sub(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x.wrapping_sub(b.x), a.y.wrapping_sub(b.y))
}
fn add(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x.wrapping_add(b.x), a.y.wrapping_add(b.y))
}
fn at(p: Pt) -> (f64, f64) {
    (p.x as f64, p.y as f64)
}
fn whole(v: (f64, f64)) -> Pt {
    Pt::new(whole32(v.0), whole32(v.1))
}
fn length(p: Pt) -> f64 {
    let (x, y) = at(p);
    (x * x + y * y).sqrt()
}
fn far(a: Pt, b: Pt) -> i32 {
    whole32(length(sub(a, b)))
}
fn len2(p: Pt) -> i64 {
    p.x as i64 * p.x as i64 + p.y as i64 * p.y as i64
}
/// A step of this length in the direction of `p`
fn towards(p: Pt, length: f64) -> Pt {
    let (x, y) = at(p);
    let z = x * x + y * y;
    let (x, y) = if z > 0.0 { (x / z.sqrt(), y / z.sqrt()) } else { (x, y) };
    whole((x * length, y * length))
}

#[derive(Clone, Debug)]
struct Node {
    p: Pt,
    parent: u32,
    children: Vec<u32>,
    root: bool,
    /// Where it stood on a wall, further up
    wall: Option<Pt>,
}
/// The trees of a layer
#[derive(Default, Debug)]
struct Layer {
    nodes: Vec<Node>,
    roots: Vec<u32>,
}
/// Nodes by where they are, those that came last first
type Near = HashMap<(i32, i32), Vec<u32>>;

impl Layer {
    fn node(&mut self, p: Pt, wall: Option<Pt>) -> u32 {
        self.nodes.push(Node { p, parent: NONE, children: vec![], root: true, wall });
        self.nodes.len() as u32 - 1
    }
    fn of(&self, n: u32) -> &Node {
        &self.nodes[n as usize]
    }
    fn of_mut(&mut self, n: u32) -> &mut Node {
        &mut self.nodes[n as usize]
    }
    fn p(&self, n: u32) -> Pt {
        self.of(n).p
    }
    fn add(&mut self, to: u32, n: u32) {
        self.of_mut(to).children.push(n);
        (self.of_mut(n).parent, self.of_mut(n).root) = (to, false);
    }
    /// `f` for a node and all that hang on it, each before what hangs on it
    fn visit(&self, n: u32, f: &mut impl FnMut(u32)) {
        let mut todo = vec![n];
        while let Some(n) = todo.pop() {
            f(n);
            todo.extend(self.of(n).children.iter().rev());
        }
    }
    /// Turns the tree so that this node is its root.
    fn reroot(&mut self, n: u32) {
        let mut way = vec![n];
        while !self.of(way[way.len() - 1]).root {
            way.push(self.of(way[way.len() - 1]).parent);
        }
        for k in (0..way.len()).rev() {
            let n = way[k];
            if k + 1 < way.len() {
                self.of_mut(n).children.push(way[k + 1]);
            }
            let node = self.of_mut(n);
            match k.checked_sub(1) {
                Some(k) => {
                    node.children.retain(|c| *c != way[k]);
                    (node.root, node.parent) = (false, way[k]);
                }
                None => (node.root, node.parent) = (true, NONE),
            }
        }
    }
    fn closest(&self, n: u32, p: Pt) -> u32 {
        let mut best = (far(self.p(n), p), n);
        for &c in &self.of(n).children {
            let found = self.closest(c, p);
            let d = far(self.p(found), p);
            if d < best.0 {
                best = (d, found);
            }
        }
        best.1
    }
    fn hangs_on(&self, mut n: u32, tree: u32) -> bool {
        while n != tree {
            n = self.of(n).parent;
            if n == NONE {
                return false;
            }
        }
        true
    }

    /// `getBestGroundingLocation`: a node nearby, or else where the nearest wall is. `but`: a tree that does not count
    fn ground(&self, p: Pt, ways: &Ways, reach: i32, wall: i32, near: &Near, but: Option<u32>) -> Result<u32, Pt> {
        let mut best = (f64::MAX, Pt::new(0, 0));
        for o in ways.outlines.iter().filter(|o| o.len() > 2) {
            let mut last = o[o.len() - 1];
            for &q in o {
                let d = distance2(p, (last, q));
                if d < best.0 {
                    best = (d, foot(p, last, q));
                }
                last = q;
            }
        }
        let to_wall = far(best.1, p);
        if to_wall < wall {
            return Err(best.1);
        }
        let r = Pt::new(to_wall, to_wall);
        let low = ways.cell(sub(p, r));
        let high = ways.cell(add(p, add(r, Pt::new(CELL, CELL))));
        let mut found = (to_wall, None);
        for y in low.1..high.1 {
            for x in low.0..high.0 {
                for &n in near.get(&(x, y)).into_iter().flatten().rev() {
                    let node = self.of(n);
                    let count = !node.root as usize + node.children.len();
                    let more = if count > 0 && count < 4 { reach.wrapping_mul(4) } else { 0 };
                    let d = far(node.p, p).wrapping_sub(more);
                    if d < found.0 && but.is_none_or(|b| !self.hangs_on(n, b)) && !ways.blocked(p, node.p) {
                        found = (d, Some(n));
                    }
                }
            }
        }
        found.1.ok_or(best.1)
    }
    /// `generateNewTrees`: a line to everything that nothing holds yet
    fn grow(&mut self, mut open: Open, ways: &Ways, s: &Settings) {
        let mut near = self.near(ways);
        let mut k = 0;
        while let Some(p) = open.next(&mut k) {
            let ground = self.ground(p, ways, s.reach, s.wall, &near, None);
            let (n, from) = match ground {
                Ok(tree) => (self.node(p, None), tree),
                Err(wall) => {
                    let root = self.node(wall, Some(wall));
                    self.roots.push(root);
                    (self.node(p, None), root)
                }
            };
            self.add(from, n);
            near.entry(ways.cell(p)).or_default().push(n);
            if ground.is_err() {
                near.entry(ways.cell(self.p(from))).or_default().push(from);
            }
            open.hold(self.p(from), p);
        }
    }
    fn near(&self, ways: &Ways) -> Near {
        let mut near = Near::new();
        for &r in &self.roots {
            self.visit(r, &mut |n| near.entry(ways.cell(self.p(n))).or_default().push(n));
        }
        near
    }
    /// `reconnectRoots`: has the trees from above stand on a wall again, or on another tree.
    fn reconnect(&mut self, roots: &[u32], ways: &Ways, s: &Settings) {
        let mut near = self.near(ways);
        for &root in roots {
            let Some(k) = self.roots.iter().position(|r| *r == root) else { continue };
            let p = self.p(root);
            if let Some(wall) = self.of(root).wall.filter(|w| *w != p) {
                if let Some(q) = ways.meets(p, wall) {
                    let new = self.node(q, Some(q));
                    self.add(root, new);
                    // It hangs on the old root, and turns that around.
                    self.reroot(new);
                    near.entry(ways.cell(q)).or_default().push(new);
                    self.roots[k] = new;
                    continue;
                }
            }
            match self.ground(p, ways, s.reach, s.wall.wrapping_sub(100), &near, Some(root)) {
                Err(wall) => {
                    if wall == p {
                        continue;
                    }
                    let new = self.node(wall, Some(wall));
                    let end = self.closest(root, wall);
                    self.reroot(end);
                    self.add(new, end);
                    near.entry(ways.cell(wall)).or_default().push(new);
                    self.roots[k] = new;
                }
                Ok(tree) => {
                    let end = self.closest(root, self.p(tree));
                    self.reroot(end);
                    self.add(tree, end);
                    self.roots.swap_remove(k);
                }
            }
        }
    }

    /// `propagateToNextLayer`: the trees for the layer below, a bit shorter and straighter
    fn below(&self, ways: &Ways, s: &Settings) -> Layer {
        let mut below = Layer::default();
        for &r in &self.roots {
            let new = below.copy(self, r, NONE);
            below.prune(new, s.prune);
            below.straighten(new, s.straighten, self.p(r), 0);
            if below.realign(new, ways) {
                below.roots.push(new);
            }
        }
        below
    }
    fn copy(&mut self, from: &Layer, n: u32, parent: u32) -> u32 {
        let o = from.of(n);
        let new = self.node(o.p, o.root.then(|| o.wall.unwrap_or(o.p)));
        (self.of_mut(new).root, self.of_mut(new).parent) = (o.root, parent);
        let children = o.children.iter().map(|c| self.copy(from, *c, new)).collect();
        self.of_mut(new).children = children;
        new
    }
    /// Gives how much was taken off.
    fn prune(&mut self, n: u32, by: i32) -> i32 {
        if by <= 0 {
            return 0;
        }
        let mut most = 0;
        let a = self.p(n);
        let mut children = std::mem::take(&mut self.of_mut(n).children);
        children.retain(|&c| {
            let done = self.prune(c, by);
            if done >= by {
                most = most.max(done);
                return true;
            }
            let b = self.p(c);
            let all = done.wrapping_add(far(a, b));
            if all <= by {
                most = most.max(all);
                return false;
            }
            self.of_mut(c).p = add(b, towards(sub(a, b), (by - done) as f64));
            most = most.max(by);
            true
        });
        self.of_mut(n).children = children;
        most
    }
    /// `above`: the fork above it, and `way` how far that is. Gives how long the piece down to the next fork is, and where that
    /// is.
    fn straighten(&mut self, n: u32, by: i32, above: Pt, way: i32) -> (i32, Pt) {
        if let [child] = self.of(n).children[..] {
            let length = far(self.p(n), self.p(child));
            let (all, below) = self.straighten(child, by, above, way.wrapping_add(length));
            if above != below {
                let step = sub(below, above);
                let part = |a: i32, v: i32| (a as i64 + v as i64 * way as i64 / (all as i64).max(1)) as i32;
                let to = Pt::new(part(above.x, step.x), part(above.y, step.y));
                let p = self.p(n);
                let move_by = sub(to, p);
                self.of_mut(n).p =
                    if len2(move_by) <= by as i64 * by as i64 { to } else { add(p, towards(move_by, by as f64)) };
            }
            // A node on a straight line is not needed.
            let child = self.of(n).children[0];
            let parent = self.of(n).parent;
            if parent != NONE {
                let (a, b) = (self.p(parent), self.p(child));
                let most = (CELL / 2) as i64 * (CELL / 2) as i64;
                if len2(sub(b, a)) < most && distance2(self.p(n), (a, b)) < 100.0 {
                    self.of_mut(child).parent = parent;
                    if let Some(c) = self.of_mut(parent).children.iter_mut().find(|c| **c == n) {
                        *c = child;
                    }
                }
            }
            return (all, below);
        }
        let p = self.p(n);
        let mut to = towards(sub(above, p), 1000.0);
        let mut stay = false;
        for k in 0..self.of(n).children.len() {
            let child = self.of(n).children[k];
            let length = far(p, self.p(child));
            let (all, below) = self.straighten(child, by, p, length);
            to = add(to, towards(sub(below, p), 1000.0));
            stay |= all < by;
        }
        let most = by.wrapping_mul(3) / 4;
        if to != Pt::new(0, 0) && !self.of(n).children.is_empty() && !self.of(n).root && !stay {
            let l2 = to.x.wrapping_mul(to.x).wrapping_add(to.y.wrapping_mul(to.y));
            let length = whole32((l2 as f64).sqrt());
            if length > most {
                to = Pt::new(to.x.wrapping_mul(most) / length, to.y.wrapping_mul(most) / length);
            }
            self.of_mut(n).p = add(p, to);
        }
        (way, self.p(n))
    }
    /// Cuts a tree where it goes through a wall. Parts that are left become trees. False: this node is outside.
    fn realign(&mut self, n: u32, ways: &Ways) -> bool {
        if ways.outlines.ends.is_empty() {
            return false;
        }
        let p = self.p(n);
        let mut children = std::mem::take(&mut self.of_mut(n).children);
        if ways.contain(p) {
            let mut cut = false;
            children.retain(|&c| {
                if !self.realign(c, ways) {
                    return false;
                }
                if ways.meets(self.p(c), p).is_none() {
                    return true;
                }
                self.free(c, None);
                cut = true;
                false
            });
            let node = self.of_mut(n);
            node.children = children;
            if cut {
                node.wall = None;
            }
            return true;
        }
        for c in children {
            if self.realign(c, ways) {
                self.free(c, Some(p));
            }
        }
        false
    }
    fn free(&mut self, n: u32, wall: Option<Pt>) {
        let node = self.of_mut(n);
        (node.wall, node.parent, node.root) = (wall, NONE, true);
        self.roots.push(n);
    }

    /// `convertToPolylines`: lines along a tree. `any`: gives which branch goes on.
    fn draw(&self, n: u32, line: usize, out: &mut Vec<Vec<Pt>>, any: &mut impl FnMut() -> u32) {
        let node = self.of(n);
        let count = node.children.len();
        if count == 0 {
            out[line].push(node.p);
            return;
        }
        let first = any() as usize % count;
        self.draw(node.children[first], line, out, any);
        out[line].push(node.p);
        for k in 1..count {
            out.push(vec![]);
            let line = out.len() - 1;
            self.draw(node.children[(first + k) % count], line, out, any);
            out[line].push(node.p);
        }
    }
}
/// `line_alg::distance_to_squared`: the nearest point on a line
fn foot(p: Pt, a: Pt, b: Pt) -> Pt {
    let (v, w) = (at(sub(b, a)), at(sub(p, a)));
    let l2 = v.0 * v.0 + v.1 * v.1;
    let t = w.0 * v.0 + w.1 * v.1;
    if l2 == 0.0 || t <= 0.0 {
        a
    } else if t >= l2 {
        b
    } else {
        let k = t / l2;
        whole((a.x as f64 + k * v.0, a.y as f64 + k * v.1))
    }
}
/// `removeJunctionOverlap`: takes a bit off the end of each line, and whole lines that are shorter.
fn shorten(lines: &mut Vec<Vec<Pt>>, by: i32) {
    let mut k = 0;
    while k < lines.len() {
        let l = &mut lines[k];
        let mut left = by;
        while l.len() > 1 {
            let (a, b) = (l[l.len() - 1], l[l.len() - 2]);
            let length = far(b, a);
            if length >= left {
                let (x, y) = at(sub(b, a));
                let part = left as f64 / length as f64;
                let n = l.len() - 1;
                l[n] = add(a, whole((x * part, y * part)));
                break;
            }
            left -= length;
            l.pop();
        }
        if l.len() <= 1 {
            lines.swap_remove(k);
        } else {
            k += 1;
        }
    }
}

/// The walls of a layer
struct Ways<'a> {
    outlines: &'a Shape,
    bounds: Bounds,
    /// This one may still be that of the walls above.
    grid: &'a (Grid, &'a Shape),
}
impl Ways<'_> {
    fn cell(&self, p: Pt) -> (i32, i32) {
        let [left, top, ..] = self.bounds.0;
        (p.x.wrapping_sub(left) / CELL, p.y.wrapping_sub(top) / CELL)
    }
    fn contain(&self, p: Pt) -> bool {
        let mut count = 0;
        for o in self.outlines.iter() {
            match point_in(p, o) {
                -1 => return true,
                k => count += k,
            }
        }
        count % 2 == 1
    }
    /// The edges in the cells from one point to another
    fn along(&self, a: Pt, b: Pt, mut f: impl FnMut(Pt, Pt)) {
        let (grid, s) = self.grid;
        grid.along(a, b, |cell| {
            for &(o, i) in grid.cell_or_none(cell) {
                let o = s.get(o as usize);
                f(o[i as usize], o[(i as usize + 1) % o.len()]);
            }
        });
    }
    /// `polygonCollidesWithLineSegment`
    fn blocked(&self, a: Pt, b: Pt) -> bool {
        let mut any = false;
        self.along(a, b, |c, d| any = any || cross(c, d, a, b));
        any
    }
    /// `lineSegmentPolygonsIntersection`: where a line meets a wall, near its end
    fn meets(&self, a: Pt, b: Pt) -> Option<Pt> {
        let mut best = (0.0, 0.0);
        let mut least = f64::MAX;
        self.along(a, b, |c, d| {
            if let Some(p) = crossing(at(c), at(d), at(a), at(b)) {
                // The original looks at how far the one before is.
                let (x, y) = (best.0 - b.x as f64, best.1 - b.y as f64);
                let d = x * x + y * y;
                if d < least {
                    (least, best) = (d, p);
                }
            }
        });
        let most = CELL.wrapping_mul(2) as f64;
        (least < most * most).then(|| Pt::new(whole32(best.0.round()), whole32(best.1.round())))
    }
}
/// `segments_intersect`
fn cross(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    let sides = |a: Pt, b: Pt, c: Pt, d: Pt| {
        let (v, p, q) = (sub(b, a), sub(c, a), sub(d, a));
        let turn = |p: Pt| (v.x as i64 * p.y as i64 - v.y as i64 * p.x as i64).signum();
        (turn(p), turn(q))
    };
    let (s, t) = (sides(a, b, c, d), sides(c, d, a, b));
    if s.0 * s.1 > 0 || t.0 * t.1 > 0 {
        return false;
    }
    if s.0 * s.1 != 0 || t.0 * t.1 != 0 {
        return true;
    }
    if s != (0, 0) {
        return false;
    }
    let v = sub(b, a);
    let x = v.x.wrapping_abs() > v.y.wrapping_abs();
    let of = |p: Pt| if x { p.x } else { p.y };
    let (i, j) = (of(a).min(of(b)), of(a).max(of(b)));
    let (k, l) = (of(c).min(of(d)), of(c).max(of(d)));
    k >= i && k <= j || i >= k && i <= l
}
/// `segment_segment_intersection`. That takes a point and a direction for each, but gets two points here as in the original.
fn crossing(p: (f64, f64), v: (f64, f64), q: (f64, f64), w: (f64, f64)) -> Option<(f64, f64)> {
    let all = v.0 * w.1 - w.0 * v.1;
    if all.abs() < 0.0001 {
        return None;
    }
    let (x, y) = (p.0 - q.0, p.1 - q.1);
    let s = v.0 * y - v.1 * x;
    let t = w.0 * y - w.1 * x;
    let (s, t) = if all < 0.0 { (-s, t) } else { (s, -t) };
    let all = all.abs();
    if s < 0.0 || t < 0.0 || s > all || t > all {
        return None;
    }
    let t = t / all;
    Some((p.0 + t * v.0, p.1 + t * v.1))
}

/// `DistanceField`: points of a grid that nothing holds yet, nearest to the walls first
struct Open {
    points: Vec<Pt>,
    held: Vec<bool>,
    size: i32,
    reach: i32,
    bounds: Bounds,
    /// Left, top, right and bottom of the cells, and which point is in each
    cells: [i32; 4],
    index: Vec<u32>,
}
impl Open {
    fn new(over: &Shape, bounds: Bounds, reach: i32) -> Result<Open, Failed> {
        let size = reach / 6;
        let around = Bounds::of(&over.points).0;
        let mut found: Vec<(Pt, i32)> = vec![];
        let areas = with(|t| t.union_ex(over, Fill::NonZero));
        for r in areas.each() {
            let s = areas.some(r);
            for p in grid(&s, size, around[0], around[2])? {
                let mut least = f64::MAX;
                for o in s.shape.iter().filter(|o| o.len() > 2) {
                    let mut last = o[o.len() - 1];
                    for &q in o {
                        least = least.min(distance2(p, (last, q)));
                        last = q;
                    }
                }
                found.push((p, whole32(least.sqrt())));
            }
        }
        let hash = |p: Pt| {
            let h = ((89 * 31 + p.x as i64) * 31).wrapping_add(p.y as i64) as i32;
            h as i64 as u64 % 191
        };
        stable_sort(&mut found, |a, b| {
            if b.1.wrapping_sub(a.1).wrapping_abs() > reach {
                a.1 < b.1
            } else {
                hash(a.0) < hash(b.0)
            }
        });
        let points: Vec<Pt> = found.into_iter().map(|f| f.0).collect();
        let held = vec![false; points.len()];
        let mut o = Open { points, held, size, reach, bounds, cells: [0; 4], index: vec![] };
        if !o.points.is_empty() {
            let b = Bounds::of(&o.points).0;
            let (low, high) = (o.cell(Pt::new(b[0], b[1])), o.cell(Pt::new(b[2], b[3])));
            o.cells = [low.x, low.y, high.x, high.y];
            o.index = vec![NONE; (high.x - low.x + 1) as usize * (high.y - low.y + 1) as usize];
            for k in 0..o.points.len() {
                if let Some(i) = o.place(o.cell(o.points[k])) {
                    o.index[i] = k as u32;
                }
            }
        }
        Ok(o)
    }
    fn cell(&self, p: Pt) -> Pt {
        let [left, top, ..] = self.bounds.0;
        Pt::new(p.x.wrapping_sub(left) / self.size, p.y.wrapping_sub(top) / self.size)
    }
    fn place(&self, p: Pt) -> Option<usize> {
        let [left, top, right, bottom] = self.cells;
        let within = p.x >= left && p.x <= right && p.y >= top && p.y <= bottom && !self.index.is_empty();
        within.then(|| (p.y - top) as usize * (right - left + 1) as usize + (p.x - left) as usize)
    }
    fn next(&self, k: &mut usize) -> Option<Pt> {
        while *k < self.held.len() && self.held[*k] {
            *k += 1;
        }
        self.points.get(*k).copied()
    }
    /// `update`: takes out what a line holds.
    fn hold(&mut self, from: Pt, end: Pt) {
        let v = at(sub(end, from));
        let l2 = v.0 * v.0 + v.1 * v.1;
        let r = self.reach as f64;
        let aside = (-v.1 * r / l2.sqrt(), v.0 * r / l2.sqrt());
        let side = whole(aside);
        let round = Pt::new(self.reach, self.reach);
        let corners =
            [sub(end, round), add(end, round), sub(from, side), add(from, side), sub(end, side), add(end, side)];
        let (b, all) = (Bounds::of(&corners).0, self.bounds.0);
        let low = self.cell(Pt::new(b[0].max(all[0]), b[1].max(all[1])));
        let high = self.cell(Pt::new(b[2].min(all[2]), b[3].min(all[3])));
        let reach2 = self.reach as i64 * self.reach as i64;
        for y in low.y..=high.y {
            for x in low.x..=high.x {
                let p = Pt::new(
                    x.wrapping_mul(self.size).wrapping_add(all[0]),
                    y.wrapping_mul(self.size).wrapping_add(all[1]),
                );
                if len2(sub(p, end)) > reach2 {
                    let w = at(sub(p, from));
                    let d = v.0 * w.0 + v.1 * w.1;
                    if d >= 0.0 && d <= l2 && (aside.0 * w.0 + aside.1 * w.1).abs() > 1.0 {
                        continue;
                    }
                }
                let Some(i) = self.place(Pt::new(x, y)) else { continue };
                let k = self.index[i];
                if k != NONE && len2(sub(self.points[k as usize], end)) <= reach2 {
                    self.held[k as usize] = true;
                    self.index[i] = NONE;
                }
            }
        }
    }
}

/// `Generator`
#[derive(Debug, Default)]
pub struct Trees {
    layers: Vec<Layer>,
    pub failed: bool,
}
impl Trees {
    /// `areas`: what is to be filled in each layer
    pub fn new(areas: &[Shape], s: &Settings) -> Arc<Trees> {
        let key = || {
            let mut k = Maker::new(13);
            areas.iter().for_each(|a| k.shape(a));
            [s.reach, s.wall, s.prune, s.straighten].iter().for_each(|v| k.word(*v as u64));
            k.done()
        };
        let bytes = |t: &Trees| t.layers.iter().map(|l| l.nodes.len() * (std::mem::size_of::<Node>() + 8)).sum();
        memo::known(key, bytes, || {
            let layers = Trees::grow(areas, s);
            Trees { failed: layers.is_err(), layers: layers.unwrap_or_default() }
        })
    }
    fn grow(areas: &[Shape], s: &Settings) -> Result<Vec<Layer>, Failed> {
        let n = areas.len();
        let walls = par::map(n, |i| with(|t| t.cut(Op::Union, &areas[i], &Shape::default(), Fill::NonZero)));
        let bounds: Vec<Bounds> = walls.iter().map(|w| Bounds::of(&w.points)).collect();
        // What nothing is below of
        let open = par::map(n, |i| {
            let none = Shape::default();
            let above = walls.get(i + 1).unwrap_or(&none);
            let over = with(|t| {
                let inner = t.offset(&walls[i], -(s.wall as f32));
                let over = t.cut(Op::Difference, &inner, above, Fill::NonZero);
                let less = t.offset(&over, -100.0);
                t.offset(&less, 100.0)
            });
            Open::new(&over, bounds[i], s.reach)
        });
        let mut layers: Vec<Layer> = (0..n).map(|_| Layer::default()).collect();
        let Some(top) = n.checked_sub(1) else { return Ok(layers) };
        let empty = |i: usize| walls[i].ends.is_empty();
        // Without any walls there is nothing the grid has to reach over.
        let mut known = !empty(top);
        let around = if known { bounds[top].wider(100.0) } else { Bounds([0; 4]) };
        let mut grid = (Grid::new(&walls[top], around, CELL), &walls[top]);
        for (i, open) in (0..n).zip(open).rev() {
            let layer = &mut layers[i];
            let ways = Ways { outlines: &walls[i], bounds: bounds[i], grid: &grid };
            let old = layer.roots.clone();
            layer.grow(open?, &ways, s);
            layer.reconnect(&old, &ways, s);
            if i == 0 {
                break;
            }
            // The grid grows with each layer.
            let mut around: Option<Bounds> = (!empty(i - 1)).then(|| bounds[i - 1].wider(100.0));
            let mut more = |b: Bounds| around = Some(around.map_or(b, |a| a.with(b)));
            if known {
                more(grid.0.bounds);
            }
            let mut nodes = vec![];
            layer.roots.iter().for_each(|r| layer.visit(*r, &mut |n| nodes.push(layer.p(n))));
            if !nodes.is_empty() {
                more(Bounds::of(&nodes).wider(100.0));
            }
            known = around.is_some();
            let around = around.unwrap_or(Bounds([0; 4]));
            grid = (Grid::new(&walls[i - 1], around, CELL), &walls[i - 1]);
            let ways = Ways { outlines: &walls[i - 1], bounds: bounds[i - 1], grid: &grid };
            let below = layers[i].below(&ways, s);
            layers[i - 1] = below;
        }
        Ok(layers)
    }
}
/// `Filler::_fill_surface_single`. `overlap`: with the walls, in millimetres
pub fn fill(t: &Trees, layer: usize, s: &Islands, overlap: f64, p: &Pattern) -> Lines {
    let mut all = Shape::default();
    if let Some(l) = t.layers.get(layer) {
        let first = s.shape.get(0)[0];
        let mix = |v: u32, by: u32| v.wrapping_mul(by);
        let mut state =
            mix(layer as u32, 2654435761) ^ mix(first.x as u32, 2246822519) ^ mix(first.y as u32, 3266489917);
        let mut any = || {
            state = state.wrapping_mul(1103515245).wrapping_add(12345);
            state >> 16
        };
        let by = whole32(scale(0.5 * p.spacing - overlap));
        for &r in &l.roots {
            let mut lines = vec![vec![]];
            l.draw(r, 0, &mut lines, &mut any);
            shorten(&mut lines, by);
            lines.iter().for_each(|l| all.push(l));
        }
        if !l.roots.is_empty() {
            all = with(|t| t.cut_open(Op::Intersection, &all, &s.shape));
        }
    }
    let lines = if p.most < 0.05 || all.ends.len() <= 1 {
        order::lines(&all)
    } else {
        join(&all, &s.shape, Bounds::of(s.shape.get(0)).0, p.spacing, p.anchor, p.most).lines.clone()
    };
    Lines { lines, spacing: p.spacing, ..Lines::default() }
}
