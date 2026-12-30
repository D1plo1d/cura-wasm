//! In which order lines are printed, where closed ones start and which way open ones go: CuraEngine's
//! `PathOrderOptimizer`, `PathOrderMonotonic` and `InsetOrderOptimizer`, step for step.

use crate::arachne::{Junction, Line};
use crate::bag::Bag;
use crate::comb::{self, Edges, Way};
use crate::geo::*;
use crate::paint::Sight;
use crate::rand::Rand;
use std::borrow::Cow;
use std::sync::Mutex;

/// `EZSeamType`
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SeamKind {
    Shortest,
    /// Closest to a given spot
    Spot,
    Random,
    Corner,
}

/// `EZSeamCornerPrefType`
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Corner {
    Any,
    Inner,
    Outer,
    Weighted,
    None,
}

/// `ZSeamConfig`
#[derive(Clone, Copy, Debug)]
pub struct Seam {
    pub kind: SeamKind,
    pub at: Pt,
    pub corner: Corner,
}

impl Seam {
    pub const SHORTEST: Seam = Seam { kind: SeamKind::Shortest, at: Pt { x: 0, y: 0 }, corner: Corner::Inner };
    pub fn spot(at: Pt) -> Seam {
        Seam { kind: SeamKind::Spot, at, ..Seam::SHORTEST }
    }
    fn fixed(&self) -> bool {
        self.kind != SeamKind::Shortest
    }
}

/// `PathOrdering`
#[derive(Clone, Debug)]
pub struct Path<'a> {
    pub points: Cow<'a, [Pt]>,
    /// What the caller knows it by
    pub id: usize,
    pub closed: bool,
    pub start: usize,
    pub backwards: bool,
    pub outer: bool,
    /// Where it has to start
    pub force: Option<usize>,
    /// Whether nothing else counts then
    pub fixed: bool,
    seam: Seam,
}

impl<'a> Path<'a> {
    pub fn new(points: impl Into<Cow<'a, [Pt]>>, id: usize, closed: bool) -> Path<'a> {
        let seam = Seam::SHORTEST;
        Path {
            points: points.into(),
            id,
            closed,
            start: 0,
            backwards: false,
            outer: false,
            force: None,
            fixed: false,
            seam,
        }
    }
    /// Where the nozzle is after it
    pub fn end(&self) -> Pt {
        let p = &self.points;
        if self.closed {
            p[self.start]
        } else if self.start == 0 {
            p[p.len() - 1]
        } else {
            p[0]
        }
    }
}

/// How many millimetres halve the score of a spot
const DIVIDER: f64 = 20.0;

/// `PathOrderOptimizer`
pub struct Order<'a> {
    pub from: Pt,
    pub seam: Seam,
    pub detect_loops: bool,
    /// What travel should not cross
    pub boundary: Option<&'a Shape>,
    pub reverse: bool,
    /// Which paths come before which others
    pub before: Vec<(u32, u32)>,
    pub group_outer: bool,
    /// Where no seam may be
    pub no_seams: Option<&'a Shape>,
    pub shortest_inner: bool,
    /// Where seams had better not be
    pub overhang: Option<&'a Inside<'a>>,
    /// Where they were painted
    pub paint: Option<&'a Sight>,
    pub longest_first: bool,
    /// Whether starts that do not depend on where the nozzle is are looked up first. The original does not always.
    pub precompute: bool,
    pub edges: Option<Edges>,
    /// Decides on random seams
    pub chance: Option<&'a Mutex<Rand>>,
}

impl<'a> Order<'a> {
    pub fn new(from: Pt, seam: Seam) -> Order<'a> {
        Order {
            from,
            seam,
            detect_loops: false,
            boundary: None,
            reverse: false,
            before: vec![],
            group_outer: false,
            no_seams: None,
            shortest_inner: false,
            overhang: None,
            paint: None,
            longest_first: false,
            precompute: true,
            edges: None,
            chance: None,
        }
    }

    pub fn optimize<'b>(&mut self, mut paths: Vec<Path<'b>>) -> Vec<Path<'b>> {
        if paths.is_empty() {
            return paths;
        }
        self.boundary = self.boundary.filter(|b| !b.is_empty());
        self.no_seams = self.no_seams.filter(|b| !b.is_empty());
        self.overhang = self.overhang.filter(|b| !b.is_empty());
        for p in &mut paths {
            if self.detect_loops && !p.closed && !p.points.is_empty() {
                p.closed = dist2(p.points[0], p.points[p.points.len() - 1]) < 100;
            }
            p.seam = self.seam;
            if self.shortest_inner && !p.outer {
                p.seam = Seam::SHORTEST;
                p.force = None;
            }
            if self.precompute && p.seam.fixed() && p.closed && !p.points.is_empty() {
                p.start = self.start(p, p.seam.at, 0);
            }
        }
        if self.before.is_empty() {
            let mut out = self.free(paths);
            if self.reverse {
                out.reverse();
                for p in &mut out {
                    p.backwards = !p.backwards;
                    if !p.closed {
                        p.start = p.points.len().wrapping_sub(1 + p.start);
                    }
                }
            }
            return out;
        }
        self.bound(paths)
    }

    /// `getOptimizedOrder`: always on to the closest
    fn free<'b>(&mut self, mut paths: Vec<Path<'b>>) -> Vec<Path<'b>> {
        let mut grid: Grid<u32> = Grid::new(10);
        for (i, p) in paths.iter().enumerate().filter(|(_, p)| !p.points.is_empty()) {
            if p.closed {
                p.points.iter().for_each(|&q| grid.insert(q, i as u32));
            } else {
                grid.insert(p.points[0], i as u32);
                grid.insert(p.points[p.points.len() - 1], i as u32);
            }
        }
        let n = paths.len();
        let mut left: Vec<u32> = (0..n as u32).collect();
        let mut used = vec![false; n];
        let mut order = Vec::with_capacity(n);
        let mut at = self.from;
        let mut near = vec![];
        while order.len() < n {
            near.clear();
            grid.near(at, 10, |_, i| {
                if !used[i as usize] {
                    near.push(i);
                }
                true
            });
            let best = if near.is_empty() {
                left.retain(|&i| !used[i as usize]);
                self.best(at, &mut paths, left.iter().copied())
            } else {
                self.best(at, &mut paths, near.iter().copied())
            };
            used[best as usize] = true;
            order.push(best);
            if !paths[best as usize].points.is_empty() {
                at = paths[best as usize].end();
            }
        }
        let mut all: Vec<Option<Path>> = paths.into_iter().map(Some).collect();
        order.into_iter().map(|i| all[i as usize].take().unwrap()).collect()
    }

    /// `getOptimizerOrderWithConstraints`
    fn bound<'b>(&mut self, paths: Vec<Path<'b>>) -> Vec<Path<'b>> {
        let n = paths.len();
        let mut w = Walk {
            next: vec![vec![]; n],
            incoming: vec![0; n],
            visited: vec![false; n],
            at: self.from,
            out: Vec::with_capacity(n),
            paths,
        };
        for &(a, b) in &self.before {
            w.next[a as usize].insert(0, b);
            w.incoming[b as usize] += 1;
        }
        let (mut roots, mut leaves) = (Bag::from(0..n as u32), Bag::from(0..n as u32));
        roots.retain(|i| w.incoming[i as usize] == 0);
        leaves.retain(|i| w.next[i as usize].is_empty());
        let (grouped, reverse) = (self.group_outer, self.reverse);
        let mut take = |w: &mut Walk<'b>, set: &mut Bag| {
            let best = self.best(w.at, &mut w.paths, set.iter());
            set.remove(best);
            best
        };
        if grouped && reverse {
            for i in leaves.iter() {
                w.visited[i as usize] = true;
            }
            while !roots.is_empty() {
                let r = take(&mut w, &mut roots);
                w.deep(r, &mut take);
            }
            let mut outer = leaves;
            while !outer.is_empty() {
                let r = take(&mut w, &mut outer);
                w.handle(r);
            }
        } else if grouped {
            let mut outer = roots;
            let mut inner = Bag::default();
            while !outer.is_empty() {
                let r = take(&mut w, &mut outer);
                w.handle(r);
                w.visited[r as usize] = true;
                for i in w.neighbours(r, &mut take) {
                    inner.insert(i);
                }
            }
            while !inner.is_empty() {
                let r = take(&mut w, &mut inner);
                w.deep(r, &mut take);
            }
        } else {
            while !roots.is_empty() {
                let r = take(&mut w, &mut roots);
                w.deep(r, &mut take);
            }
        }
        let mut all: Vec<Option<Path>> = w.paths.into_iter().map(Some).collect();
        w.out
            .into_iter()
            .filter_map(|i| all[i.0 as usize].take().map(|p| Path { start: i.1, backwards: i.2, ..p }))
            .collect()
    }

    /// `findBestPath`
    fn best(&mut self, at: Pt, paths: &mut [Path], among: impl Iterator<Item = u32> + Clone) -> u32 {
        if std::mem::take(&mut self.longest_first) {
            let mut best = (C::MIN, 0);
            for i in among.clone() {
                let p = &paths[i as usize];
                let l = length(&p.points, true);
                if l > best.0 {
                    best = (l, i);
                }
            }
            return best.1;
        }
        let all = paths.len();
        let mut best = (C::MAX, among.clone().next().unwrap());
        for i in among {
            let p = &mut paths[i as usize];
            if p.points.is_empty() {
                if best.0 == C::MAX {
                    best.1 = i;
                }
                continue;
            }
            if !p.closed || !p.seam.fixed() {
                p.start = self.start(p, at, all);
                if !p.closed {
                    p.backwards = p.start > 0;
                }
            }
            let to = p.points[p.start];
            let mut d = dist2(at, to);
            if d < best.0 && self.boundary.is_some() {
                d = self.travel(at, to, all);
            }
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }

    /// `getCombingDistance`, squared
    fn travel(&mut self, a: Pt, b: Pt, all: usize) -> C {
        let s = self.boundary.unwrap();
        if !comb::hits(s, a, b) {
            return dist2(a, b);
        }
        if all > 100 {
            return dist2(a, b) * 5;
        }
        let e = self.edges.get_or_insert_with(|| Edges::new(s.clone(), 2000));
        let mut w = Way::default();
        comb::line(s, e, a, b, &mut w, -25, 0, false);
        let mut last = a;
        let mut sum = 0;
        for p in w.p {
            sum += dist(p, last);
            last = p;
        }
        sum * sum
    }

    /// `findStartLocation`
    fn start(&mut self, p: &Path, to: Pt, all: usize) -> usize {
        let q = &p.points;
        let n = q.len();
        if !p.closed {
            let (first, last) = (q[0], q[n - 1]);
            if self.boundary.is_none() {
                return if dist2(last, to) < dist2(first, to) { n - 1 } else { 0 };
            }
            let back = self.travel(last, to, all);
            let to_back = back < dist2(first, to) || back < self.travel(first, to, all);
            return if to_back { n - 1 } else { 0 };
        }
        let mut best = self.seam_of(p, to);
        if let Some(no) = self.no_seams {
            // `pathIfZseamIsInDisallowedArea`
            let mut seen = 0;
            while n > seen && no.inside_or(q[best], true) {
                best = if n > best + 1 { best + 1 } else { 0 };
                seen += 1;
            }
        }
        best
    }

    /// The best corner of a closed path to start at: `BestElementFinder` and its criteria
    fn seam_of(&self, p: &Path, to: Pt) -> usize {
        if let (Some(i), true) = (p.force, p.fixed) {
            return i;
        }
        let q = &p.points;
        let n = q.len();
        let corners = p.seam.kind == SeamKind::Corner && p.force.is_none();
        let target = match p.force {
            Some(i) => q[i],
            None => to,
        };
        let divider = if p.force.is_some() { 1.0 } else { DIVIDER };
        let near_score = |a: Pt| {
            let (x, y) = ((a.x as C - target.x as C) as f64 / 1000.0, (a.y as C - target.y as C) as f64 / 1000.0);
            1.0 / (1.0 + (x * x + y * y).sqrt() / divider)
        };
        let over = |a: Pt| match self.overhang {
            Some(o) => 2.0 * if o.inside_or(a, true) { 0.0 } else { 1.0 },
            None => 0.0,
        };
        let only_near = p.seam.kind != SeamKind::Corner && p.seam.kind != SeamKind::Random;
        if only_near && self.overhang.is_none() && self.paint.is_none() {
            // Only the closest ones can win.
            let least = q.iter().map(|&a| dist2(a, target)).min().unwrap_or(0);
            let mut best = (f64::MIN, 0);
            for (i, &a) in q.iter().enumerate().filter(|(_, a)| dist2(**a, target) == least) {
                let s = near_score(a);
                if s > best.0 {
                    best = (s, i);
                }
            }
            return best.1;
        }
        let mut score = vec![0.0; n];
        if corners {
            if p.seam.corner != Corner::None {
                corner_scores(q, p.seam.corner, &mut score);
            }
        } else if p.seam.kind == SeamKind::Random && p.force.is_none() {
            // Not even the original does the same twice, as its threads share the numbers. Here each layer has its own.
            if let Some(mut r) = self.chance.and_then(|r| r.lock().ok()) {
                score.iter_mut().for_each(|s| *s = r.next() as f64 / i32::MAX as f64);
            }
        } else {
            score.iter_mut().zip(q.iter()).for_each(|(s, &a)| *s = near_score(a));
        }
        if let Some(s) = self.paint {
            score.iter_mut().zip(q.iter()).for_each(|(v, &a)| *v += 5.0 * s.seam(a));
        }
        if self.overhang.is_some() {
            score.iter_mut().zip(q.iter()).for_each(|(s, &a)| *s += over(a));
        }
        let best = |among: &[usize], score: &dyn Fn(usize) -> f64| {
            let mut best = (f64::MIN, among[0]);
            for &i in among {
                let s = score(i);
                if s > best.0 {
                    best = (s, i);
                }
            }
            best
        };
        let mut left: Vec<usize> = (0..n).collect();
        let b = best(&left, &|i| score[i]);
        if p.seam.kind != SeamKind::Corner {
            return b.1;
        }
        left.retain(|&i| b.0 - score[i] <= 0.05 + f64::EPSILON);
        if left.len() == 1 {
            return left[0];
        }
        // Of those that are as good, one at the back, and to the right
        let max = Box2::of(q.iter()).max;
        let by = |a: i32, b: i32| 1.0 / (1.0 + ((a as C - b as C).abs() as f64 / 1000.0) / DIVIDER);
        let back = |i: usize| by(q[i].y, max.y);
        let b = best(&left, &back);
        left.retain(|&i| b.0 - back(i) <= 0.01 + f64::EPSILON);
        if left.len() == 1 {
            return left[0];
        }
        best(&left, &|i| by(q[i].x, max.x)).1
    }
}

/// `CornerScoringCriterion`
fn corner_scores(q: &[Pt], corner: Corner, out: &mut [f64]) {
    use std::f64::consts::PI;
    let n = q.len() as i64;
    let sides: Vec<C> = (0..q.len()).map(|i| dist(q[(i + 1) % q.len()], q[i])).collect();
    let total: C = sides.iter().sum();
    let look = 1000.min(total / 2);
    // `findNeighbourPoint`
    let along = |i: usize, dir: i64| {
        let first = if dir > 0 { -1 } else { 0 };
        let (mut k, mut went, mut side) = (0, 0, 0);
        while went < look {
            k += dir;
            side = sides[(i as i64 + k + first).rem_euclid(n) as usize];
            went += side;
        }
        let to = q[(i as i64 + k).rem_euclid(n) as usize];
        if went > look {
            let from = q[(i as i64 + k - dir).rem_euclid(n) as usize];
            let v = sub(to, from);
            let unit = V { x: v.x * 1000 / side, y: v.y * 1000 / side };
            let far = side - (went - look);
            return add(from, V { x: unit.x * far / 1000, y: unit.y * far / 1000 });
        }
        to
    };
    // `inverse_lerp`
    let part = |a: f64, b: f64, v: f64| (v - a) / (b - a);
    for (i, o) in out.iter_mut().enumerate() {
        // With no distance to look, the direction does not matter.
        let next = along(i, if look > 0 { 1 } else { -1 });
        let last = along(i, -1);
        let a = (angle_left(last, q[i], next) - PI) / PI;
        *o = match corner {
            Corner::Inner => part(1.0, -1.0, a),
            Corner::Outer => part(-1.0, 1.0, a),
            Corner::Any => a.abs(),
            Corner::Weighted => {
                if a < 0.0 {
                    -a
                } else {
                    a / 2.0
                }
            }
            Corner::None => 0.0,
        };
    }
}

/// The way through paths that have to wait for others
struct Walk<'b> {
    paths: Vec<Path<'b>>,
    next: Vec<Vec<u32>>,
    incoming: Vec<u32>,
    visited: Vec<bool>,
    at: Pt,
    out: Vec<(u32, usize, bool)>,
}

impl<'b> Walk<'b> {
    fn handle(&mut self, i: u32) {
        let p = &self.paths[i as usize];
        self.at = p.end();
        self.out.push((i, p.start, p.backwards));
        for &k in &self.next[i as usize] {
            self.incoming[k as usize] -= 1;
        }
    }
    /// Those that `i` is the last to hold up, by how the nozzle would get from one to the next
    fn neighbours(&mut self, i: u32, take: &mut impl FnMut(&mut Walk<'b>, &mut Bag) -> u32) -> Vec<u32> {
        let mut set = Bag::from(self.next[i as usize].iter().copied().filter(|&k| self.incoming[k as usize] == 0));
        let at = self.at;
        let mut order = vec![];
        while !set.is_empty() {
            let best = take(self, &mut set);
            order.push(best);
            self.at = self.paths[best as usize].end();
        }
        self.at = at;
        order
    }
    /// `actions::dfs`
    fn deep(&mut self, i: u32, take: &mut impl FnMut(&mut Walk<'b>, &mut Bag) -> u32) {
        if std::mem::replace(&mut self.visited[i as usize], true) {
            return;
        }
        self.handle(i);
        for k in self.neighbours(i, take) {
            self.deep(k, take);
        }
    }
}

/// `PathOrderMonotonic`: lines next to each other one after the other, so that all of them overlap the same way.
/// `direction` in radians.
pub fn monotonic<'a>(
    mut paths: Vec<Path<'a>>,
    direction: f64,
    adjacent: C,
    from: Pt,
    interlaced: bool,
) -> Vec<Path<'a>> {
    let v = (-direction.cos(), direction.sin());
    let ends = |p: &Path| (p.points[0], p.points[p.points.len() - 1]);
    let along = |p: Pt| p.x as f64 * v.0 + p.y as f64 * v.1;
    for p in &mut paths {
        if !p.closed && p.points.len() >= 3 {
            let (a, b) = ends(p);
            p.closed = dist2(a, b) < 100;
        }
    }
    let mut lines: Vec<u32> = vec![];
    let mut rest: Vec<u32> = vec![];
    for (i, p) in paths.iter_mut().enumerate() {
        if p.closed || p.points.len() <= 1 {
            rest.push(i as u32);
        } else {
            lines.push(i as u32);
            p.start = p.points.len();
        }
    }
    let key = |i: u32| {
        let (a, b) = ends(&paths[i as usize]);
        along(a).min(along(b))
    };
    lines.sort_by(|&a, &b| key(a).total_cmp(&key(b)));
    let mut order = vec![];
    if interlaced {
        let mut passes = [vec![], vec![]];
        let mut now: Option<(usize, f64)> = None;
        for &i in &lines {
            let at = along(paths[i as usize].points[0]);
            now = match now {
                None => Some((0, at)),
                Some((k, before)) if at - before > (adjacent / 2) as f64 => Some((1 - k, at)),
                same => same,
            };
            passes[now.unwrap().0].push(i);
        }
        let first = row_by_row(&mut paths, &passes[0], v, adjacent * 2, from);
        order = row_by_row(&mut paths, &passes[1], v, adjacent * 2, from);
        order.extend(first);
    } else {
        order.extend(row_by_row(&mut paths, &lines, v, adjacent, from));
    }
    order.extend(rest.into_iter().map(|i| (i, paths[i as usize].start, paths[i as usize].backwards)));
    // A line that two others lead to can be printed twice, as in the original.
    order.into_iter().map(|(i, start, backwards)| Path { start, backwards, ..paths[i as usize].clone() }).collect()
}

/// `makeOrderedPath`
fn row_by_row(paths: &mut [Path], lines: &[u32], v: (f64, f64), adjacent: C, from: Pt) -> Vec<(u32, usize, bool)> {
    let side = (-v.1, v.0);
    let on = |p: Pt, v: (f64, f64)| p.x as f64 * v.0 + p.y as f64 * v.1;
    let mut grid: Grid<u32> = Grid::new(2000);
    // How far each line reaches along the direction and across it
    let mut spans: FxMap<u32, [f64; 4]> = FxMap::default();
    let mut place: FxMap<u32, usize> = FxMap::default();
    for (k, &i) in lines.iter().enumerate() {
        let p = &paths[i as usize].points;
        let (a, b) = (p[0], p[p.len() - 1]);
        grid.insert(a, i);
        grid.insert(b, i);
        let (s, e, t, f) = (on(a, v), on(b, v), on(a, side), on(b, side));
        spans.insert(i, [s.min(e), s.max(e), t.min(f), t.max(f)]);
        place.insert(i, k);
    }
    // `getOverlappingLines`: those after a line that lie next to it
    let beside = |i: u32| {
        let pad = adjacent as f64;
        let [min, max, l, r] = spans[&i];
        let (min, max, l, r) = (min - pad, max + pad, l - pad, r + pad);
        let mut out = vec![];
        for &j in &lines[place[&i] + 1..] {
            let [a, b, c, d] = spans[&j];
            if a > max || min > b {
                break;
            }
            if (l >= c && l <= d) || (r >= c && r <= d) || (c >= l && d <= r) {
                out.push(j);
            }
        }
        out
    };
    let mut connected: FxMap<u32, ()> = FxMap::default();
    let mut starts = Bag::default();
    let mut then: FxMap<u32, u32> = FxMap::default();
    for &i in lines {
        if then.contains_key(&i) {
            continue;
        }
        let string = string_of(paths, i, &grid, |p| on(p, v));
        if string.len() > 1 {
            starts.insert(string[0]);
            for w in string.windows(2) {
                then.insert(w[0], w[1]);
                connected.insert(w[1], ());
                for o in beside(w[0]) {
                    if !string.contains(&o) {
                        starts.insert(o);
                        starts.insert(w[1]);
                    }
                }
            }
        } else {
            if !connected.contains_key(&i) {
                starts.insert(i);
            }
            let next = beside(i);
            if let [o] = next[..] {
                then.insert(i, o);
                if connected.insert(o, ()).is_some() {
                    starts.insert(o);
                }
            } else {
                next.into_iter().for_each(|o| {
                    starts.insert(o);
                });
            }
        }
    }
    let row = |i: u32| {
        let p = &paths[i as usize].points;
        let at = |p: Pt| (on(p, v) / 10.0).round() as C;
        let (a, b) = (at(p[0]), at(p[p.len() - 1]));
        (a.min(b), a.max(b))
    };
    let mut rows: Vec<((C, C), u32)> = starts.iter().map(|i| (row(i), i)).collect();
    rows.sort_by_key(|r| r.0);
    let mut out = vec![];
    let mut at = from;
    let mut used = vec![false; rows.len()];
    let mut first = 0;
    while first < rows.len() {
        if used[first] {
            first += 1;
            continue;
        }
        let mut best = (C::MAX, first, false);
        for k in (first..rows.len()).take_while(|&k| rows[k].0 == rows[first].0).filter(|&k| !used[k]) {
            let p = &paths[rows[k].1 as usize].points;
            let (a, b) = (dist2(at, p[0]), dist2(at, p[p.len() - 1]));
            if a < best.0 {
                best = (a, k, false);
            }
            if b < best.0 {
                best = (b, k, true);
            }
        }
        used[best.1] = true;
        let mut i = rows[best.1].1;
        let n = paths[i as usize].points.len();
        let start = if best.2 { n - 1 } else { 0 };
        (paths[i as usize].start, paths[i as usize].backwards) = (start, best.2);
        at = paths[i as usize].points[n - 1 - start];
        out.push((i, start, best.2));
        let mut seen: FxMap<u32, u32> = FxMap::default();
        while let Some(&next) = then.get(&i) {
            if starts.has(next) || seen.get(&i) == Some(&next) {
                break;
            }
            seen.entry(i).or_insert(next);
            let p = &mut paths[next as usize];
            let n = p.points.len();
            if p.start == n {
                let back = dist2(at, p.points[0]) >= dist2(at, p.points[n - 1]);
                (p.start, p.backwards) = (if back { n - 1 } else { 0 }, back);
            }
            at = p.points[n - 1 - p.start];
            out.push((next, p.start, p.backwards));
            i = next;
        }
    }
    out
}

/// `findPolylineString`: lines that go on where another ends
fn string_of(paths: &mut [Path], i: u32, grid: &Grid<u32>, along: impl Fn(Pt) -> f64) -> Vec<u32> {
    let mut out = std::collections::VecDeque::from([i]);
    paths[i as usize].start = 0;
    let p = &paths[i as usize].points;
    let ends = [p[0], p[p.len() - 1]];
    let find = |paths: &[Path], at: Pt| {
        let mut found = None;
        grid.near(at, 10, |p, k| {
            let q = &paths[k as usize];
            if q.start == q.points.len() && dist2(p, at) < 100 {
                found = Some((p, k));
                return false;
            }
            true
        });
        found
    };
    // Both are looked up before any line is taken.
    let mut found = [find(paths, ends[0]), find(paths, ends[1])];
    let mut last = ends;
    for (side, found) in found.iter_mut().enumerate() {
        while let Some((at, k)) = found.take() {
            let q = &mut paths[k as usize];
            let n = q.points.len();
            let far = if dist2(q.points[0], at) < dist2(q.points[n - 1], at) { n - 1 } else { 0 };
            if side == 0 {
                out.push_front(k);
                q.start = far;
            } else {
                out.push_back(k);
                q.start = if far == 0 { n - 1 } else { 0 };
            }
            q.backwards = far != 0;
            last[side] = q.points[far];
            *found = find(paths, last[side]);
        }
    }
    let mut out: Vec<u32> = out.into();
    if along(last[1]) < along(last[0]) {
        out.reverse();
        for &k in &out {
            let q = &mut paths[k as usize];
            q.start = if q.start == 0 { q.points.len() - 1 } else { 0 };
            q.backwards = !q.backwards;
        }
    }
    if let [k] = out[..] {
        paths[k as usize].start = paths[k as usize].points.len();
    }
    out
}

/// What `InsetOrderOptimizer` needs to know
pub struct InsetOrder<'a> {
    pub from: Pt,
    pub seam: Seam,
    /// Around which spots seams are lined up
    pub middle: Pt,
    pub outer_first: bool,
    pub by_inset: bool,
    pub group_outer: bool,
    pub on_corners: bool,
    pub no_seams: Option<&'a Shape>,
    pub overhang: Option<&'a Inside<'a>>,
    pub paint: Option<&'a Sight>,
    pub longest_first: bool,
    pub chance: Option<&'a Mutex<Rand>>,
    pub part: WallPart,
}

/// Which walls a nozzle prints, if outer and inner ones have a nozzle each
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum WallPart {
    #[default]
    All,
    Outer,
    Inner,
}

/// Makes `p`, on the side after corner `i`, a corner, if it is not next to one
fn corner_at(j: &mut Vec<Junction>, i: usize, p: Pt) -> usize {
    let n = j.len();
    let (a, b) = (j[i], j[(i + 1) % n]);
    if dist2(p, a.p) <= 25 {
        return i;
    }
    if dist2(p, b.p) <= 25 {
        return (i + 1) % n;
    }
    let total = dist(b.p, a.p);
    // The widths of the two ends are the wrong way around, as in the original.
    let w = b.w as C * dist(p, b.p) / total + a.w as C * dist(p, a.p) / total;
    j.insert(i + 1, Junction { p, w: w as i32, inset: a.inset });
    i + 1
}

/// A wall, where on it to start and which way to go
pub struct Wall {
    pub line: Line,
    pub start: usize,
    pub closed: bool,
    pub backwards: bool,
}

impl InsetOrder<'_> {
    /// `optimize`
    pub fn sort(&self, paths: &[Vec<Line>]) -> Vec<Wall> {
        let (reverse, paths) = match self.part {
            WallPart::All => (!self.outer_first, paths),
            WallPart::Outer => (false, &paths[..paths.len().min(1)]),
            WallPart::Inner => (true, &paths[paths.len().min(1)..]),
        };
        let all = |l: &Vec<Line>| l.iter().filter(|l| !l.j.is_empty()).cloned().collect::<Vec<_>>();
        let mut lines: Vec<Line> =
            if reverse { paths.iter().rev().flat_map(all).collect() } else { paths.iter().flat_map(all).collect() };
        if lines.is_empty() {
            return vec![];
        }
        let before = if self.by_inset { self.inset_order(&lines) } else { self.region_order(&lines) };
        let force = |l: &mut Line| match l.closed && !self.on_corners {
            true => self.painted_seam(l).map(|i| (i, true)).or_else(|| self.insert_seam(l).map(|i| (i, false))),
            false => None,
        };
        let forced: Vec<Option<(usize, bool)>> = lines.iter_mut().map(force).collect();
        let points: Vec<Vec<Pt>> = lines.iter().map(|l| l.j.iter().map(|j| j.p).collect()).collect();
        let paths = lines.iter().zip(&points).zip(forced).enumerate();
        let paths = paths.map(|(i, ((l, p), force))| Path {
            force: force.map(|f| f.0),
            fixed: force.is_some_and(|f| f.1),
            outer: l.closed && l.inset == 0,
            ..Path::new(&p[..], i, l.closed)
        });
        let mut o = Order {
            reverse,
            before,
            group_outer: self.group_outer,
            no_seams: self.no_seams,
            shortest_inner: self.outer_first,
            overhang: self.overhang,
            paint: self.paint,
            longest_first: self.longest_first,
            chance: self.chance,
            ..Order::new(self.from, self.seam)
        };
        let order: Vec<_> =
            o.optimize(paths.collect()).into_iter().map(|p| (p.id, p.start, p.closed, p.backwards)).collect();
        let mut lines: Vec<Option<Line>> = lines.into_iter().map(Some).collect();
        order
            .into_iter()
            .filter_map(|(i, start, closed, backwards)| {
                lines[i].take().map(|line| Wall { line, start, closed, backwards })
            })
            .collect()
    }

    /// A corner where a seam is painted, if that is to count wherever it is
    fn painted_seam(&self, l: &mut Line) -> Option<usize> {
        let paint = self.paint?;
        let ring: Vec<Pt> = l.j.iter().map(|j| j.p).collect();
        let (i, p) = paint.wanted(&ring, l.inset)?;
        Some(corner_at(&mut l.j, i, p))
    }

    /// `insertSeamPoint`: a corner right where the seam should be
    fn insert_seam(&self, l: &mut Line) -> Option<usize> {
        let mut want = match self.seam.kind {
            SeamKind::Spot => self.seam.at,
            SeamKind::Shortest => self.from,
            _ => return None,
        };
        let j = &mut l.j;
        let n = j.len();
        let mut best: Option<(C, usize, Pt)> = None;
        if self.seam.kind == SeamKind::Spot {
            let from = self.middle;
            want = add(from, sub(want, from).mul(10, 1));
            for i in 0..n {
                if let Some((t, _)) = segments_cross(from, want, j[i].p, j[(i + 1) % n].p) {
                    let p = add(from, sub(want, from).times_f32(t));
                    let d = dist2(want, p);
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, i, p));
                    }
                }
            }
        }
        let (i, p) = match best {
            Some((_, i, p)) => (i, p),
            None => {
                let mut best = (C::MAX, 0);
                for i in 0..n {
                    let d = dist2_segment(want, j[i].p, j[(i + 1) % n].p);
                    if d < best.0 {
                        best = (d, i);
                    }
                }
                (best.1, closest_on_segment(want, j[best.1].p, j[(best.1 + 1) % n].p))
            }
        };
        Some(corner_at(j, i, p))
    }

    /// `getRegionOrder`: which walls enclose which others
    fn region_order(&self, lines: &[Line]) -> Vec<(u32, u32)> {
        let mut by_area: Vec<(C, u32)> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let b = Box2::of(l.j.iter().map(|j| &j.p));
                ((b.max.x as C - b.min.x as C) * (b.max.y as C - b.min.y as C), i as u32)
            })
            .collect();
        by_area.sort_by_key(|a| a.0);
        let mut graph: Vec<Vec<u32>> = vec![vec![]; lines.len()];
        let mut outermost = Bag::default();
        for &(_, i) in &by_area {
            let l = &lines[i as usize];
            if l.closed {
                let p: Vec<Pt> = l.j.iter().map(|j| j.p).collect();
                outermost.retain(|k| {
                    let inside = inside_poly(&p, lines[k as usize].j[0].p) == 1;
                    if inside {
                        graph[i as usize].insert(0, k);
                        graph[k as usize].insert(0, i);
                    }
                    !inside
                });
            }
            outermost.insert(i);
        }
        let outer: Vec<u32> = (0..lines.len() as u32).filter(|&i| lines[i as usize].inset == 0).collect();
        // For each wall the outer wall that it is the fewest steps away from
        let mut closest: Vec<(u32, u32)> = vec![(u32::MAX, u32::MAX); lines.len()];
        let mut trips = vec![];
        for &o in &outer {
            let mut seen = vec![false; lines.len()];
            let mut stack = vec![(o, u32::MAX, 0u32)];
            let mut trip = vec![];
            while let Some((i, parent, depth)) = stack.pop() {
                if std::mem::replace(&mut seen[i as usize], true) {
                    continue;
                }
                if depth < closest[i as usize].0 {
                    closest[i as usize] = (depth, o);
                }
                trip.push((i, parent));
                stack.extend(graph[i as usize].iter().rev().map(|&k| (k, i, depth + 1)));
            }
            trips.push(trip);
        }
        let mut order = vec![];
        for (&o, trip) in outer.iter().zip(trips) {
            for (i, parent) in trip {
                if parent != u32::MAX && closest[i as usize].1 == o {
                    order.push(if self.outer_first { (parent, i) } else { (i, parent) });
                }
            }
        }
        order
    }

    /// `getInsetOrder`
    fn inset_order(&self, lines: &[Line]) -> Vec<(u32, u32)> {
        let deepest = lines.iter().map(|l| l.inset as usize + 1).max().unwrap_or(0);
        let (mut walls, mut fillers) = (vec![vec![]; deepest], vec![vec![]; deepest]);
        for (i, l) in lines.iter().enumerate() {
            let to = if l.odd { &mut fillers } else { &mut walls };
            to[l.inset as usize].push(i as u32);
        }
        let mut order = vec![];
        for w in walls.windows(2) {
            for &a in &w[0] {
                order.extend(w[1].iter().map(|&b| if self.outer_first { (a, b) } else { (b, a) }));
            }
        }
        for i in 1..deepest {
            for &f in &fillers[i] {
                order.extend(walls[i - 1].iter().map(|&w| (w, f)));
            }
        }
        order
    }
}
