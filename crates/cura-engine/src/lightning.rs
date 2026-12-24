//! Lightning infill: trees that grow from the walls to just below what they hold. CuraEngine's `LightningGenerator`
//! and what belongs to it, step for step.

use crate::cfg::Cfg;
use crate::comb::{closest, Edges};
use crate::geo::*;
use crate::infill::Infill;
use crate::rand::Rand;
use crate::walls::radians;
use rayon::prelude::*;
use std::collections::HashMap;

/// `locator_cell_size`
const CELL: C = 4000;

/// `LightningTreeNode`, with others by their number
#[derive(Clone, Debug)]
struct Node {
    p: Pt,
    root: bool,
    parent: Option<u32>,
    children: Vec<u32>,
    /// Where its tree was last held
    ground: Option<Pt>,
}

/// The trees on a layer
#[derive(Clone, Debug, Default)]
pub struct Trees {
    n: Vec<Node>,
    roots: Vec<u32>,
}

/// How far things reach, in microns
struct Reach {
    support: C,
    wall: C,
    prune: C,
    straighten: C,
}

/// Where a point can be connected
enum Ground {
    Tree(u32),
    Wall(Pt),
}

type Finder = Cells<u32>;

impl Trees {
    fn at(&self, i: u32) -> Pt {
        self.n[i as usize].p
    }
    fn new_root(&mut self, p: Pt) -> u32 {
        self.n.push(Node { p, root: true, parent: None, children: vec![], ground: Some(p) });
        self.n.len() as u32 - 1
    }
    fn add_child(&mut self, to: u32, child: u32) {
        self.n[to as usize].children.push(child);
        let c = &mut self.n[child as usize];
        (c.parent, c.root) = (Some(to), false);
    }
    fn grow(&mut self, to: u32, p: Pt) -> u32 {
        self.n.push(Node { p, root: true, parent: None, children: vec![], ground: None });
        let child = self.n.len() as u32 - 1;
        self.add_child(to, child);
        child
    }
    fn visit(&self, i: u32, f: &mut dyn FnMut(u32)) {
        f(i);
        self.n[i as usize].children.iter().for_each(|&c| self.visit(c, f));
    }
    /// `fillLocator`
    fn finder(&self) -> Finder {
        let mut all = Cells::new(CELL);
        for &r in &self.roots {
            self.visit(r, &mut |i| all.insert(self.at(i), i));
        }
        all
    }
    fn has(&self, i: u32, other: u32) -> bool {
        i == other || self.n[i as usize].children.iter().any(|&c| self.has(c, other))
    }
    /// `closestNode`
    fn nearest(&self, i: u32, p: Pt) -> u32 {
        let mut best = (i, dist2(self.at(i), p));
        for &c in &self.n[i as usize].children {
            let n = self.nearest(c, p);
            let d = dist2(self.at(n), p);
            if d < best.1 {
                best = (n, d);
            }
        }
        best.0
    }
    /// `reroot`: turns the way from the root round
    fn reroot(&mut self, i: u32, new_parent: Option<u32>) {
        if !self.n[i as usize].root {
            let old = self.n[i as usize].parent.unwrap();
            self.reroot(old, Some(i));
            self.n[i as usize].children.push(old);
        }
        let n = &mut self.n[i as usize];
        if let Some(p) = new_parent {
            n.children.retain(|&c| c != p);
        }
        (n.root, n.parent) = (new_parent.is_none(), new_parent);
    }

    /// `getBestGroundingLocation`
    fn ground(&self, p: Pt, walls: &Edges, reach: C, wall: C, all: &Finder, without: Option<u32>) -> Ground {
        let at = closest(&walls.shape, p, &|_| 0).map_or(p, |n| n.at);
        let mut least = dist(at, p);
        let mut best = None;
        if least >= wall {
            all.near(p, least, |i| {
                let own = without.is_some_and(|w| self.has(w, i));
                if !own && !walls.hit(p, self.at(i)) {
                    let n = &self.n[i as usize];
                    // Ends of branches are preferred.
                    let ways = !n.root as usize + n.children.len();
                    let boost = if ways > 0 && ways < 4 { 4 * reach } else { 0 };
                    let d = dist(n.p, p) - boost;
                    if d < least {
                        (least, best) = (d, Some(i));
                    }
                }
                true
            });
        }
        best.map_or(Ground::Wall(at), Ground::Tree)
    }

    /// `generateNewTrees`: branches to everything that hangs over
    fn sprout(&mut self, hanging: &Shape, walls: &Edges, r: &Reach) {
        let mut open = Hanging::new(r.support, &walls.shape, hanging);
        let mut all = self.finder();
        while let Some(p) = open.next() {
            let (from, child) = match self.ground(p, walls, r.support, r.wall, &all, None) {
                Ground::Wall(at) => {
                    let root = self.new_root(at);
                    let child = self.grow(root, p);
                    self.roots.push(root);
                    all.insert(p, child);
                    all.insert(at, root);
                    (at, child)
                }
                Ground::Tree(t) => {
                    let child = self.grow(t, p);
                    all.insert(p, child);
                    (self.at(t), child)
                }
            };
            _ = child;
            open.update(from, p);
        }
    }

    /// `reconnectRoots`: connects trees from the layer above to the walls here, or to each other
    fn reconnect(&mut self, old: &[u32], walls: &Edges, r: &Reach) {
        let mut all = self.finder();
        for &root in old {
            let k = self.roots.iter().position(|&t| t == root).unwrap();
            let p = self.at(root);
            if let Some(ground) = self.n[root as usize].ground.filter(|g| *g != p) {
                if let Some(at) = meets(p, ground, walls, CELL * 2) {
                    let new = self.new_root(at);
                    self.add_child(root, new);
                    self.reroot(new, None);
                    all.insert(at, new);
                    self.roots[k] = new;
                    continue;
                }
            }
            match self.ground(p, walls, r.support, r.wall - 100, &all, Some(root)) {
                Ground::Wall(at) => {
                    if at == p {
                        continue;
                    }
                    let new = self.new_root(at);
                    let own = self.nearest(root, at);
                    self.reroot(own, None);
                    self.add_child(new, own);
                    all.insert(at, new);
                    self.roots[k] = new;
                }
                Ground::Tree(t) => {
                    let own = self.nearest(root, self.at(t));
                    self.reroot(own, None);
                    self.add_child(t, own);
                    self.roots.swap_remove(k);
                }
            }
        }
    }

    /// `deepCopy` of a tree elsewhere
    fn copy(&mut self, from: &Trees, i: u32) -> u32 {
        let n = &from.n[i as usize];
        let ground = if n.root { Some(n.ground.unwrap_or(n.p)) } else { None };
        self.n.push(Node { p: n.p, root: n.root, parent: None, children: vec![], ground });
        let new = self.n.len() as u32 - 1;
        for &c in &n.children {
            let c = self.copy(from, c);
            self.n[c as usize].parent = Some(new);
            self.n[new as usize].children.push(c);
        }
        new
    }
    /// `propagateToNextLayer`
    fn take_over(&mut self, from: &Trees, walls: &Edges, r: &Reach) {
        for &t in &from.roots {
            let t = self.copy(from, t);
            self.prune(t, r.prune);
            self.straighten(t, r.straighten, self.at(t), 0, (CELL / 2) * (CELL / 2));
            if self.realign(t, walls) {
                self.roots.push(t);
            }
        }
    }

    /// Cuts ends off. Returns how much is gone.
    fn prune(&mut self, i: u32, far: C) -> C {
        if far <= 0 {
            return 0;
        }
        let mut most = 0;
        let mut k = 0;
        while k < self.n[i as usize].children.len() {
            let c = self.n[i as usize].children[k];
            let gone = self.prune(c, far);
            if gone >= far {
                most = most.max(gone);
                k += 1;
                continue;
            }
            let b = self.at(c);
            let ba = sub(self.at(i), b);
            let long = ba.len();
            if gone + long <= far {
                most = most.max(gone + long);
                self.n[i as usize].children.remove(k);
            } else {
                most = most.max(far);
                self.n[c as usize].p = add(b, ba.normal(far - gone));
                k += 1;
            }
        }
        most
    }

    /// `straighten`: returns the way to the junction below, and where that is
    fn straighten(&mut self, i: u32, most: C, above: Pt, way: C, flat2: C) -> (C, Pt) {
        let junction = most * 3 / 4;
        let p = self.at(i);
        if self.n[i as usize].children.len() == 1 {
            let c = self.n[i as usize].children[0];
            let (total, below) = self.straighten(c, most, above, way + dist(p, self.at(c)), flat2);
            if above != below {
                let ab = sub(below, above);
                let to = add(above, ab.mul(way, total.max(1)));
                self.n[i as usize].p = if shorter(sub(to, p), most) { to } else { add(p, sub(to, p).normal(most)) };
            }
            let c = self.n[i as usize].children[0];
            if let Some(up) = self.n[i as usize].parent {
                let (a, b, p) = (self.at(up), self.at(c), self.at(i));
                if dist2(b, a) < flat2 && dist2_segment(p, a, b) < 10 {
                    // Not needed, as it is on the way.
                    self.n[c as usize].parent = Some(up);
                    let all = &mut self.n[up as usize].children;
                    if let Some(k) = all.iter().position(|&s| s == i) {
                        all[k] = c;
                    }
                }
            }
            return (total, below);
        }
        let mut dir = sub(above, p).normal(1000);
        let mut fixed = false;
        for k in 0..self.n[i as usize].children.len() {
            let c = self.n[i as usize].children[k];
            let (total, below) = self.straighten(c, most, p, dist(p, self.at(c)), flat2);
            dir = dir + sub(below, p).normal(1000);
            fixed |= total < most;
        }
        let n = &mut self.n[i as usize];
        if (dir.x, dir.y) != (0, 0) && !n.children.is_empty() && !n.root && !fixed {
            let l = dir.len();
            if l > junction {
                dir = dir.mul(junction, l);
            }
            n.p = add(p, dir);
        }
        (way, self.at(i))
    }

    /// `realign`: cuts trees where the walls are
    fn realign(&mut self, i: u32, walls: &Edges) -> bool {
        if walls.shape.is_empty() {
            return false;
        }
        let children = std::mem::take(&mut self.n[i as usize].children);
        let p = self.at(i);
        if walls.shape.inside_or(p, true) {
            let mut cut = false;
            for c in children {
                if !self.realign(c, walls) {
                    continue;
                }
                if meets(self.at(c), p, walls, CELL * 2).is_some() {
                    let n = &mut self.n[c as usize];
                    (n.ground, n.parent, n.root) = (None, None, true);
                    self.roots.push(c);
                    cut = true;
                } else {
                    self.n[i as usize].children.push(c);
                }
            }
            if cut {
                self.n[i as usize].ground = None;
            }
            return true;
        }
        for c in children {
            if self.realign(c, walls) {
                let n = &mut self.n[c as usize];
                (n.ground, n.parent, n.root) = (Some(p), None, true);
                self.roots.push(c);
            }
        }
        false
    }

    /// `convertToLines`. Which branch goes on in one line is up to chance.
    pub fn lines(&self, area: &Shape, width: C, r: &mut Rand) -> Vec<Poly> {
        let mut out = vec![];
        for &t in &self.roots {
            let mut own = vec![vec![]];
            self.branch(t, 0, &mut own, r);
            shorten(&mut own, width);
            out.append(&mut own);
        }
        area.keep_lines(&out)
    }
    /// `convertToPolylines`
    fn branch(&self, i: u32, line: usize, out: &mut Vec<Poly>, r: &mut Rand) {
        let n = &self.n[i as usize];
        if n.children.is_empty() {
            out[line].push(n.p);
            return;
        }
        let first = r.next() % n.children.len();
        self.branch(n.children[first], line, out, r);
        out[line].push(n.p);
        for k in 1..n.children.len() {
            out.push(vec![]);
            let line = out.len() - 1;
            self.branch(n.children[(first + k) % n.children.len()], line, out, r);
            out[line].push(n.p);
        }
    }
}

/// `removeJunctionOverlap`: ends lines half a width before what they join
fn shorten(lines: &mut Vec<Poly>, width: C) {
    let mut i = 0;
    while i < lines.len() {
        let l = &mut lines[i];
        let mut less = width / 2;
        if l.len() > 1 {
            let mut a = l[l.len() - 1];
            for k in (0..l.len() - 1).rev() {
                let b = l[k];
                let ab = sub(b, a);
                let long = ab.len();
                if long >= less {
                    // Two spots that are the same have no direction.
                    if long > 0 {
                        *l.last_mut().unwrap() = add(a, ab.mul(less, long));
                    }
                    break;
                }
                less -= long;
                l.pop();
                a = b;
            }
        }
        if l.len() <= 1 {
            lines.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

/// `lineSegmentPolygonsIntersection`: where a line crosses the walls, the closest to its end
fn meets(a: Pt, b: Pt, walls: &Edges, far: C) -> Option<Pt> {
    let mut least = far * far;
    let mut best = None;
    let along = |p: Pt, a: Pt, b: Pt| {
        let ab = sub(b, a);
        (0..=ab.len2()).contains(&sub(p, a).dot(ab))
    };
    let mut test = |p: Pt, q: Pt| {
        if let Some(c) = line_line(a, b, p, q).filter(|&c| along(c, p, q) && along(c, a, b)) {
            let d = dist2(b, c);
            if d < least {
                (least, best) = (d, Some(c));
            }
        }
    };
    walls.near(b, far, &mut test);
    if best.is_some() {
        return best;
    }
    let mut least = far * far;
    let mut best = None;
    for p in walls.shape.iter() {
        for i in 0..p.len() {
            let (p, q) = (p[i], p[(i + 1) % p.len()]);
            if let Some(c) = line_line(a, b, p, q).filter(|&c| along(c, p, q) && along(c, a, b)) {
                let d = dist2(b, c);
                if d < least {
                    (least, best) = (d, Some(c));
                }
            }
        }
    }
    best
}

/// `LightningDistanceField`: dots on what hangs over and is not held yet
struct Hanging {
    size: C,
    reach: C,
    /// In the order in which they are looked at, and whether they are held
    dots: Vec<(Pt, bool)>,
    next: usize,
    cells: HashMap<(i32, i32), u32>,
}

impl Hanging {
    fn new(reach: C, walls: &Shape, hanging: &Shape) -> Hanging {
        let size = (reach / 6).max(1);
        let far = |p: Pt| (p, dist(p, closest(walls, p, &|_| 0).map_or(p, |n| n.at)));
        let dots: Vec<(Pt, C)> = dots(hanging, size).into_iter().map(far).collect();
        // This is no order that can be relied on, so what comes out depends on how it is sorted.
        let hash = |p: Pt| {
            let r = (89i32.wrapping_mul(31).wrapping_add(p.x)).wrapping_mul(31).wrapping_add(p.y);
            r as i64 as u64 % 191
        };
        let before = |a: &(Pt, C), b: &(Pt, C)| {
            if (b.1 - a.1).abs() > reach {
                a.1 < b.1
            } else {
                hash(a.0) < hash(b.0)
            }
        };
        let dots: Vec<(Pt, bool)> = list_sort(dots, before).into_iter().map(|d| (d.0, false)).collect();
        let mut cells = HashMap::with_capacity(dots.len());
        for (i, d) in dots.iter().enumerate() {
            cells.entry(cell(d.0, size)).or_insert(i as u32);
        }
        Hanging { size, reach, dots, next: 0, cells }
    }
    fn next(&mut self) -> Option<Pt> {
        while self.dots.get(self.next)?.1 {
            self.next += 1;
        }
        Some(self.dots[self.next].0)
    }
    fn update(&mut self, from: Pt, to: Pt) {
        let (size, reach) = (self.size, self.reach);
        let mut hold = |c: (i32, i32)| {
            if let Some(&i) = self.cells.get(&c) {
                let d = &mut self.dots[i as usize];
                if shorter(sub(d.0, to), reach) {
                    d.1 = true;
                    self.cells.remove(&c);
                }
            }
            true
        };
        let ab = sub(to, from);
        let side = ab.left().normal(reach);
        // The numbers of cells are taken for places here, as in the original.
        line_cells(add(from, side), add(from, V { x: -side.x, y: -side.y }), size, |c| {
            let p = Pt { x: c.0, y: c.1 };
            line_cells(p, add(p, ab), size, &mut hold);
            true
        });
        let a = cell(add(to, V { x: -reach, y: -reach }), size);
        let b = cell(add(to, V { x: reach, y: reach }), size);
        (a.1..=b.1).for_each(|y| (a.0..=b.0).for_each(|x| _ = hold((x, y))));
        // The one it was about is held in any case, or this would never end.
        self.dots[self.next].1 = true;
    }
}

/// `spreadDotsArea`
pub fn dots(area: &Shape, size: C) -> Vec<Pt> {
    let fill = Infill { kind: "lines", distance: size, ..Default::default() };
    let lines = fill.generate(area, &crate::cfg::Cfg::default().walls(false), &Shape::new(), 0).lines;
    let mut out = vec![];
    for l in &lines {
        let (a, b) = if l[0].y > l[1].y { (l[1], l[0]) } else { (l[0], l[1]) };
        let mut y = a.y as C - a.y as C % size - size;
        while y < b.y as C {
            if y >= a.y as C {
                out.push(pt(a.x as C, y));
            }
            y += size;
        }
    }
    out
}

/// `sort` of GNU's `std::list`
fn list_sort<T>(all: Vec<T>, before: impl Fn(&T, &T) -> bool) -> Vec<T> {
    let merge = |a: Vec<T>, b: Vec<T>| {
        let mut out = Vec::with_capacity(a.len() + b.len());
        let (mut a, mut b) = (a.into_iter().peekable(), b.into_iter().peekable());
        while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
            out.extend(if before(y, x) { b.next() } else { a.next() });
        }
        out.extend(a);
        out.extend(b);
        out
    };
    let mut bins: Vec<Vec<T>> = vec![];
    for t in all {
        let mut carry = vec![t];
        let mut k = 0;
        while k < bins.len() && !bins[k].is_empty() {
            carry = merge(std::mem::take(&mut bins[k]), carry);
            k += 1;
        }
        if k == bins.len() {
            bins.push(carry);
        } else {
            bins[k] = carry;
        }
    }
    bins.into_iter().reduce(|less, more| merge(more, less)).unwrap_or_default()
}

/// How a generator is set up: thickness, line width, inset, distance between lines and the angles
pub struct Plan {
    pub thickness: C,
    pub width: C,
    pub inset: C,
    pub distance: C,
    pub overhang: f64,
    pub prune: f64,
    pub straighten: f64,
}

impl Plan {
    pub fn infill(c: &Cfg) -> Plan {
        Plan {
            thickness: c.layer_height,
            width: c.infill_line_width,
            // The number of walls is taken for their thickness here, as in the original.
            inset: c.infill_wall_line_count,
            distance: c.infill_line_distance,
            overhang: c.lightning_infill_overhang_angle,
            prune: c.lightning_infill_prune_angle,
            straighten: c.lightning_infill_straightening_angle,
        }
    }
    pub fn support(c: &Cfg) -> Plan {
        Plan {
            thickness: c.support_infill_sparse_thickness,
            width: c.support_line_width,
            inset: c.support_wall_thickness,
            distance: c.support_line_distance,
            overhang: c.support_lightning_overhang_angle,
            prune: c.support_lightning_prune_angle,
            straighten: c.support_lightning_straightening_angle,
        }
    }

    /// `generate`, for the infill areas of all layers
    pub fn trees(&self, areas: &[Shape]) -> Vec<Trees> {
        let reach = |degrees: f64| (self.thickness as f64 * radians(degrees).tan()) as C;
        let r = Reach {
            support: self.distance.max(self.width) / 2,
            wall: reach(self.overhang),
            prune: reach(self.prune),
            straighten: reach(self.straighten),
        };
        let inner: Vec<Shape> = areas.par_iter().map(|a| a.offset(-self.inset)).collect();
        let none = Shape::new();
        let hanging: Vec<Shape> = inner
            .par_iter()
            .enumerate()
            .map(|(i, a)| a.offset(-r.wall).difference(inner.get(i + 1).unwrap_or(&none)))
            .collect();
        let mut out: Vec<Trees> = vec![Trees::default(); areas.len()];
        let mut walls: Vec<Edges> = inner.into_par_iter().map(|s| Edges::new(s, CELL)).collect();
        let mut here = walls.pop();
        for i in (0..areas.len()).rev() {
            let own = here.take().unwrap();
            let old = out[i].roots.clone();
            out[i].sprout(&hanging[i], &own, &r);
            out[i].reconnect(&old, &own, &r);
            here = walls.pop();
            if let Some(below) = &here {
                let (low, high) = out.split_at_mut(i);
                low[i - 1].take_over(&high[0], below, &r);
            }
        }
        out
    }
}
