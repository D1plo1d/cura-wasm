//! Shapes that grow into others next to them, but not around corners: PrusaSlicer's `Algorithm::RegionExpansion`. A wave
//! starts wherever a source touches a boundary, and goes on in small steps.

use crate::clipper::{self, note_heights, Clipper, Fill, Kind, Op, Outlines, Pt, Pz};
use crate::offset::{Corner, End};
use crate::ops::Islands;
use crate::walls::{Shape, Tools};
use boostvoronoi::utils::sort::sort;
use std::ops::Range;

/// `RegionExpansionParameters`
#[derive(Clone, Copy, Debug)]
pub struct Steps {
    tiny: f32,
    first: f32,
    more: usize,
    most: f32,
    arc: f64,
    shortest: f64,
}
impl Steps {
    pub fn new(full: f32) -> Steps {
        const STEP: f32 = (0.1 / 0.000001) as f32;
        const MOST: usize = 5;
        let mut tiny = (0.25 * full).min(0.05f32 / 0.000001f32);
        let mut n = (((full - tiny) / STEP).ceil() as usize).min(MOST);
        let mut first = (full - tiny) / n as f32;
        if n > 1 && 0.25 * (first as f64) < tiny as f64 {
            n = ((((full - tiny) as f64) / (4.0 * tiny as f64)).floor() as usize).max(1);
            first = (full - tiny) / n as f32;
        }
        if 0.25 * (first as f64) < tiny as f64 || n == 1 {
            tiny = 0.2 * full;
            first = 0.8 * full;
        }
        Steps {
            tiny,
            first,
            more: n - 1,
            most: ((tiny + n as f32 * first) as f64 * 1.1) as f32,
            arc: 0.1 / 0.000001,
            shortest: first as f64 * 0.005,
        }
    }
}

/// `WaveSeed`: a line of a source, grown a little, that lies within a boundary
#[derive(Clone, Debug)]
pub struct Seed {
    pub src: u32,
    pub boundary: u32,
    path: Vec<Pt>,
}
/// `RegionExpansion`: how far a source got into a boundary
#[derive(Clone, Debug)]
pub struct Grown<T> {
    pub src: u32,
    pub boundary: u32,
    pub what: T,
}

/// `std::sort`, which leaves things with equal keys in an order of its own
pub fn sort_by<T, K: Copy + PartialOrd>(list: &mut Vec<T>, key: impl Fn(&T) -> K) {
    let mut order: Vec<(K, usize)> = list.iter().map(key).zip(0..).collect();
    sort(&mut order, |a, b| a.0 < b.0);
    let mut all: Vec<Option<T>> = list.drain(..).map(Some).collect();
    list.extend(order.iter().filter_map(|o| all[o.1].take()));
}

/// Left, top, right and bottom
#[derive(Clone, Copy, Debug)]
pub struct Bounds(pub [i32; 4]);
impl Bounds {
    pub fn of<'a>(p: impl IntoIterator<Item = &'a Pt>) -> Bounds {
        let start = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        Bounds(p.into_iter().fold(start, |b, p| [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]))
    }
    pub fn wider(self, by: f64) -> Bounds {
        let by = crate::geo::whole32(by.round());
        let b = self.0;
        Bounds([b[0].wrapping_sub(by), b[1].wrapping_sub(by), b[2].wrapping_add(by), b[3].wrapping_add(by)])
    }
    pub fn with(self, o: Bounds) -> Bounds {
        let (a, b) = (self.0, o.0);
        Bounds([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
    }
    fn contains(&self, p: Pt) -> bool {
        p.x >= self.0[0] && p.x <= self.0[2] && p.y >= self.0[1] && p.y <= self.0[3]
    }
    pub fn overlap(&self, o: &Bounds) -> bool {
        !(self.0[2] < o.0[0] || self.0[0] > o.0[2] || self.0[3] < o.0[1] || self.0[1] > o.0[3])
    }
    /// `clip_clipper_polygon_with_subject_bbox`: without points that only matter far away
    fn near(&self, p: &[Pt]) -> Vec<Pt> {
        let n = p.len();
        if n < 3 {
            return vec![];
        }
        let b = &self.0;
        let sides = |p: Pt| {
            (p.x < b[0]) as u8 | ((p.x > b[2]) as u8) << 1 | ((p.y > b[3]) as u8) << 2 | ((p.y < b[1]) as u8) << 3
        };
        let mut out = vec![];
        let (mut prev, mut this) = (sides(p[n - 1]), sides(p[0]));
        for w in p.windows(2) {
            let next = sides(w[1]);
            if prev & this & next == 0 {
                out.push(w[0]);
                prev = this;
            }
            this = next;
        }
        if out.first().is_some_and(|&f| prev & this & sides(f) == 0) {
            out.push(p[n - 1]);
        }
        out
    }
}

/// `AABBTreeIndirect`, to ask in which island a point is. Where they touch it can be in several, and the order decides.
struct Tree {
    nodes: Vec<(usize, Bounds)>,
    islands: Vec<Range<usize>>,
}
const INNER: usize = usize::MAX;
impl Tree {
    fn new(s: &Islands) -> Tree {
        let islands: Vec<_> = s.each().collect();
        // `SCALED_EPSILON`
        let mut list: Vec<(usize, Bounds)> =
            islands.iter().map(|r| Bounds::of(s.shape.get(r.start)).wider(0.0001 / 0.000001)).enumerate().collect();
        let mut nodes = vec![];
        if !list.is_empty() {
            nodes.resize(list.len().next_power_of_two() * 2 - 1, (INNER, Bounds([0; 4])));
            Tree::build(&mut nodes, &mut list, 0);
        }
        Tree { nodes, islands }
    }
    fn build(nodes: &mut [(usize, Bounds)], list: &mut [(usize, Bounds)], at: usize) {
        if let [one] = list {
            nodes[at] = *one;
            return;
        }
        let all = list[1..].iter().fold(list[0].1, |a, b| a.with(b.1));
        let b = all.0;
        let axis = (b[3].wrapping_sub(b[1]) > b[2].wrapping_sub(b[0])) as usize;
        let center = (list.len() - 1) / 2;
        Tree::part(list, axis, center);
        nodes[at] = (INNER, all);
        let (a, b) = list.split_at_mut(center + 1);
        Tree::build(nodes, a, at * 2 + 1);
        Tree::build(nodes, b, at * 2 + 2);
    }
    /// `partition_input`
    fn part(list: &mut [(usize, Bounds)], axis: usize, k: usize) {
        let value = |b: &(usize, Bounds)| (b.1 .0[axis] as i64 + b.1 .0[axis + 2] as i64) / 2;
        let (mut left, mut right) = (0, list.len() - 1);
        while left < right {
            let center = (left + right) / 2;
            for (a, b) in [(left, center), (left, right), (center, right)] {
                if value(&list[a]) > value(&list[b]) {
                    list.swap(a, b);
                }
            }
            let pivot = value(&list[center]);
            if right <= left + 2 {
                break;
            }
            let (mut i, mut j) = (left, right - 1);
            list.swap(center, j);
            loop {
                i += 1;
                while value(&list[i]) < pivot {
                    i += 1;
                }
                j -= 1;
                while value(&list[j]) > pivot && i < j {
                    j -= 1;
                }
                if i >= j {
                    break;
                }
                list.swap(i, j);
            }
            list.swap(i, right - 1);
            match k.cmp(&i) {
                std::cmp::Ordering::Less => right = i - 1,
                std::cmp::Ordering::Equal => break,
                std::cmp::Ordering::Greater => left = i + 1,
            }
        }
    }
    /// `sample_in_expolygons`
    fn find(&self, s: &Islands, p: Pt) -> Option<usize> {
        self.look(s, p, 0)
    }
    fn look(&self, s: &Islands, p: Pt, at: usize) -> Option<usize> {
        let (i, b) = self.nodes.get(at)?;
        if !b.contains(p) {
            None
        } else if *i == INNER {
            self.look(s, p, at * 2 + 1).or_else(|| self.look(s, p, at * 2 + 2))
        } else {
            let mut r = self.islands[*i].clone();
            let inside = |k: usize| clipper::point_in(p, s.shape.get(k));
            (r.next().is_some_and(|k| inside(k) != 0) && r.all(|k| inside(k) != 1)).then_some(*i)
        }
    }
}

fn lower(a: &Pz, b: &Pz) -> bool {
    (a.x, a.y, a.z) < (b.x, b.y, b.z)
}
fn same(a: Pz, b: Pz) -> bool {
    a == b && a.z == b.z
}
/// `merge_splits`: lines that were only cut where an outline begins
fn merge_splits(paths: &mut Vec<Vec<Pz>>, splits: &mut [(Pz, i32)]) {
    let mut at = 0;
    while at < paths.len() {
        let mut merged = false;
        let ends = paths[at].first().copied().zip(paths[at].last().copied()).filter(|_| paths[at].len() >= 2);
        if let Some((front, back)) = ends.filter(|(a, b)| a != b) {
            let find = |p: Pz| {
                let k = splits.partition_point(|s| lower(&s.0, &p));
                splits.get(k).is_some_and(|s| same(s.0, p)).then_some(k)
            };
            let first = find(front);
            if let Some(k) = first.or_else(|| find(back)) {
                let (point, other) = splits[k];
                if other < 0 {
                    splits[k].1 = at as i32;
                } else {
                    let mut path = std::mem::take(&mut paths[at]);
                    let to = &mut paths[other as usize];
                    // `polylines_merge`
                    match (same(to[0], point), first.is_some()) {
                        (true, true) => to.reverse(),
                        (true, false) => std::mem::swap(to, &mut path),
                        (false, false) => path.reverse(),
                        (false, true) => {}
                    }
                    to.append(&mut path);
                    paths.swap_remove(at);
                    merged = true;
                }
            }
        }
        if !merged {
            at += 1;
        }
    }
}

impl Tools {
    /// `wave_seeds`, sorted by boundary
    pub fn seeds(&mut self, src: &Islands, boundary: &Islands, steps: &Steps) -> Vec<Seed> {
        if src.is_empty() || boundary.is_empty() {
            return vec![];
        }
        // Heights say what a point is from: first the boundaries from 1 on, and then the sources.
        let mut c = Clipper::<i32>::new();
        c.fill = Some(Box::new(note_heights));
        let add = |c: &mut Clipper<i32>, p: &[Pt], z: i32, kind: Kind| {
            let mut p: Vec<Pz> = p.iter().map(|p| p.at(z)).collect();
            if kind == Kind::Subject {
                p.push(p[0]);
            }
            c.add_path(&p, kind, kind == Kind::Clip);
            p[0]
        };
        let mut z = 1;
        for r in boundary.each() {
            for k in r {
                add(&mut c, boundary.shape.get(k), z, Kind::Clip);
            }
            z += 1;
        }
        let from = z;
        let mut splits = vec![];
        self.corner = Corner::Square;
        for r in src.each() {
            for k in r.clone() {
                let mut one = Shape::default();
                one.push(src.shape.get(k));
                let by = if k == r.start { steps.tiny } else { -steps.tiny };
                for p in self.each_offset(&one, by, false).iter() {
                    splits.push((add(&mut c, p, z, Kind::Subject), -1));
                }
            }
            z += 1;
        }
        self.corner = Corner::Miter;
        sort(&mut splits, |a, b| lower(&a.0, &b.0));
        let mut found = Outlines::<i32>::default();
        c.execute_tree(Op::Intersection, Fill::NonZero, Fill::NonZero, &mut found);
        let mut paths: Vec<Vec<Pz>> = found.iter().map(|(_, p)| p.to_vec()).collect();
        merge_splits(&mut paths, &mut splits);

        let mut tree = None;
        let mut out = vec![];
        for p in paths {
            let met = |p: &Pz| {
                let [a, b] = *c.met.get((-1i32).checked_sub(p.z).filter(|k| *k >= 0)? as usize)?;
                (a >= 1 && a < from && b >= from && b < z).then_some((b, a - 1))
            };
            let who = met(&p[0]).or_else(|| met(&p[p.len() - 1])).or_else(|| {
                let tree = tree.get_or_insert_with(|| Tree::new(boundary));
                let mut own = p.iter().filter(|p| p.z >= from && p.z < z);
                own.find_map(|p| Some((p.z, tree.find(boundary, p.flat())? as i32)))
            });
            if let Some((src, boundary)) = who {
                let path = p.iter().map(|p| p.flat()).collect();
                out.push(Seed { src: (src - from) as u32, boundary: boundary as u32, path });
            }
        }
        sort_by(&mut out, |s| (s.boundary, s.src));
        out
    }

    /// `propagate_waves`
    pub fn waves(&mut self, seeds: &[Seed], boundary: &Islands, steps: &Steps) -> Vec<Grown<Vec<Pt>>> {
        let islands: Vec<_> = boundary.each().collect();
        let mut out = vec![];
        for some in seeds.chunk_by(|a, b| (a.boundary, a.src) == (b.boundary, b.src)) {
            let near = Bounds::of(some.iter().flat_map(|s| &s.path)).wider(steps.most as f64);
            let mut clip = Shape::default();
            for k in islands[some[0].boundary as usize].clone() {
                let p = near.near(boundary.shape.get(k));
                if !p.is_empty() {
                    clip.push(&p);
                }
            }
            let mut wave = Shape::default();
            for s in some {
                let end = if s.path.first() == s.path.last() { End::Line } else { End::OpenRound };
                self.widen(&s.path, Corner::Round, end, steps.first as f64, steps.arc, steps.shortest);
                self.out.iter().for_each(|(_, p)| wave.push(p));
            }
            wave = self.cut(Op::Intersection, &wave, &clip, Fill::Positive);
            for _ in 0..steps.more {
                let mut next = Shape::default();
                for p in wave.iter() {
                    let forward = clipper::area(p) >= 0.0;
                    let by = if forward { steps.first } else { -steps.first } as f64;
                    self.widen(p, Corner::Round, End::Polygon, by, steps.arc, steps.shortest);
                    for (_, p) in self.out.iter() {
                        let at = next.points.len();
                        next.push(p);
                        if !forward {
                            next.points[at..].reverse();
                        }
                    }
                }
                wave = self.cut(Op::Intersection, &next, &clip, Fill::Positive);
            }
            let Seed { src, boundary, .. } = some[0];
            out.extend(wave.iter().map(|p| Grown { src, boundary, what: p.to_vec() }));
        }
        out
    }
    /// `propagate_waves_ex`
    pub fn waves_ex(&mut self, seeds: &[Seed], boundary: &Islands, steps: &Steps) -> Vec<Grown<Islands>> {
        let all = self.waves(seeds, boundary, steps);
        let mut out = vec![];
        for some in all.chunk_by(|a, b| (a.boundary, a.src) == (b.boundary, b.src)) {
            let Grown { src, boundary, ref what } = some[0];
            let mut add = |what: Islands| out.push(Grown { src, boundary, what });
            if some.len() == 1 {
                let mut one = Islands::default();
                one.push(what, 0);
                add(one);
                continue;
            }
            let mut s = Shape::default();
            some.iter().for_each(|g| s.push(&g.what));
            let all = self.union_ex(&s, Fill::NonZero);
            all.each().for_each(|r| add(all.some(r)));
        }
        out
    }
    /// `merge_expansions_into_expolygons`: each island with what it grew by
    pub fn merge_waves(&mut self, src: &Islands, mut grown: Vec<Grown<Vec<Pt>>>) -> Islands {
        sort_by(&mut grown, |g| g.src);
        let mut out = Islands::default();
        let mut at = 0;
        for (i, r) in src.each().enumerate() {
            let mut all = Shape::default();
            while grown.get(at).is_some_and(|g| g.src as usize == i) {
                all.push(&grown[at].what);
                at += 1;
            }
            let own = src.some(r);
            if all.ends.is_empty() {
                out.append(&own);
                continue;
            }
            own.shape.iter().for_each(|p| all.push(p));
            let raw = self.each_offset(&all, 10.0, true);
            let merged = self.union_tree(&raw, Fill::NonZero);
            let parts: Vec<_> = merged.each().collect();
            let which = if parts.len() > 1 { Tree::new(&merged).find(&merged, own.shape.points[0]) } else { Some(0) };
            if let Some(r) = which.and_then(|i| parts.get(i)) {
                out.append(&merged.some(r.clone()));
            }
        }
        out
    }
}
