//! PrusaSlicer's `ClipperUtils`: joining, cutting and growing outlines, with what comes out in the same order.

use crate::clipper::{Fill, Kind, Op, Outlines, Pt};
use crate::stream::Stream;
use crate::walls::{Shape, Tools};

/// `ExPolygons`: outlines, each with its holes after it
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Islands {
    pub shape: Shape,
    /// Which outlines are holes
    pub hole: Vec<u8>,
}
impl Islands {
    /// `PolyTreeToExPolygons` for what is in `root`, or for all with -1
    fn of(tree: &Outlines, root: i32) -> Islands {
        let mut inside: Vec<Vec<usize>> = vec![vec![]; tree.heads.len() + 1];
        for (i, h) in tree.heads.iter().enumerate() {
            inside[(h.parent + 1) as usize].push(i);
        }
        let paths: Vec<&[Pt]> = tree.iter().map(|(_, p)| p).collect();
        let mut out = Islands::default();
        fn put(i: usize, inside: &[Vec<usize>], paths: &[&[Pt]], out: &mut Islands) {
            out.push(paths[i], 0);
            for &h in &inside[i + 1] {
                out.push(paths[h], 1);
            }
            for &h in &inside[i + 1] {
                for &k in &inside[h + 1] {
                    put(k, inside, paths, out);
                }
            }
        }
        for &i in &inside[(root + 1) as usize] {
            put(i, &inside, &paths, &mut out);
        }
        out
    }
    pub fn push(&mut self, p: &[Pt], hole: u8) {
        self.shape.push(p);
        self.hole.push(hole);
    }
    pub fn append(&mut self, o: &Islands) {
        o.shape.iter().zip(&o.hole).for_each(|(p, h)| self.push(p, *h));
    }
    /// Takes one island after the other from a list of outlines.
    pub fn read(s: &mut Stream) -> Islands {
        let mut out = Islands::default();
        for _ in 0..s.size() {
            let hole = s.flag() as u8;
            out.push(&s.points(), hole);
        }
        out
    }
    /// Some of its outlines
    pub fn some(&self, r: std::ops::Range<usize>) -> Islands {
        let mut out = Islands::default();
        r.for_each(|k| out.push(self.shape.get(k), self.hole[k]));
        out
    }
    pub fn is_empty(&self) -> bool {
        self.hole.is_empty()
    }
    /// The numbers of the outlines of each island
    pub fn each(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        let mut at = 0;
        std::iter::from_fn(move || {
            let from = at;
            if from == self.hole.len() {
                return None;
            }
            at += 1;
            while self.hole.get(at) == Some(&1) {
                at += 1;
            }
            Some(from..at)
        })
    }
}

impl Tools {
    /// `clipper_do` with outlines for a result
    pub fn cut(&mut self, op: Op, subject: &Shape, clip: &Shape, fill: Fill) -> Shape {
        self.start(subject, clip);
        self.clipper.execute(op, fill, fill, &mut self.out);
        Shape::of(&self.out)
    }
    fn start(&mut self, subject: &Shape, clip: &Shape) {
        self.clipper.clear();
        for (s, kind) in [(subject, Kind::Subject), (clip, Kind::Clip)] {
            for p in s.iter() {
                self.clipper.add_path(p, kind, true);
            }
        }
    }
    /// `clipper_union` with islands for a result
    pub fn union_tree(&mut self, s: &Shape, fill: Fill) -> Islands {
        self.start(s, &Shape::default());
        self.tree(Op::Union, fill)
    }
    /// What is in the clipper already, as islands
    pub fn tree(&mut self, op: Op, fill: Fill) -> Islands {
        self.clipper.execute_tree(op, fill, fill, &mut self.out);
        Islands::of(&self.out, -1)
    }
    /// `_clipper_ex`
    pub fn cut_ex(&mut self, op: Op, subject: &Shape, clip: &Shape, fill: Fill) -> Islands {
        let s = self.cut(op, subject, clip, fill);
        if s.ends.is_empty() {
            return Islands::default();
        }
        self.union_tree(&s, fill)
    }
    pub fn union_ex(&mut self, s: &Shape, fill: Fill) -> Islands {
        self.cut_ex(Op::Union, s, &Shape::default(), fill)
    }

    pub fn diff_ex(&mut self, a: &Shape, b: &Shape) -> Islands {
        self.cut_ex(Op::Difference, a, b, Fill::NonZero)
    }
    pub fn common_ex(&mut self, a: &Shape, b: &Shape) -> Islands {
        self.cut_ex(Op::Intersection, a, b, Fill::NonZero)
    }
    pub fn diff(&mut self, a: &Shape, b: &Shape) -> Shape {
        self.cut(Op::Difference, a, b, Fill::NonZero)
    }
    /// `ApplySafetyOffset`: what cuts reaches out by 10 nanometres.
    pub fn reach(&mut self, s: &Shape) -> Shape {
        self.each_offset(s, 10.0, true)
    }
    /// `closing_ex` of outlines
    pub fn closing_ex(&mut self, s: &Shape, by: f32) -> Islands {
        let s = self.offset(s, by);
        self.shrink_ex(&s, -by)
    }
    /// `opening`
    pub fn opening(&mut self, s: &Shape, less: f32, more: f32) -> Shape {
        let s = self.offset(s, -less);
        self.offset(&s, more)
    }

    /// `offset_expolygon_inner`. Says whether anything is left.
    fn grow_island(&mut self, s: &Islands, r: std::ops::Range<usize>, delta: f32, out: &mut Shape) -> bool {
        let mut one = Shape::default();
        one.push(s.shape.get(r.start));
        let outer = self.each_offset(&one, delta, false);
        if outer.ends.is_empty() {
            return false;
        }
        let mut holes = Shape::default();
        r.skip(1).for_each(|k| holes.push(s.shape.get(k)));
        let holes = if holes.ends.is_empty() { holes } else { self.each_offset(&holes, -delta, false) };
        if holes.ends.is_empty() {
            outer.iter().for_each(|p| out.push(p));
        } else if delta < 0.0 {
            let left = self.cut(Op::Difference, &outer, &holes, Fill::NonZero);
            left.iter().for_each(|p| out.push(p));
            return !left.ends.is_empty();
        } else {
            outer.iter().for_each(|p| out.push(p));
            for p in holes.iter() {
                let at = out.points.len();
                out.push(p);
                out.points[at..].reverse();
            }
        }
        true
    }
    /// `expolygons_offset_raw`
    fn grow_raw(&mut self, s: &Islands, delta: f32) -> (Shape, usize) {
        let mut out = Shape::default();
        let count = s.each().filter(|r| self.grow_island(s, r.clone(), delta, &mut out)).count();
        (out, count)
    }
    /// `offset` of islands, with outlines for a result
    pub fn offset_islands(&mut self, s: &Islands, delta: f32) -> Shape {
        let (raw, count) = self.grow_raw(s, delta);
        if count > 1 && delta > 0.0 {
            self.fill(&raw, Fill::NonZero)
        } else {
            raw
        }
    }
    /// `offset_ex`
    pub fn offset_ex(&mut self, s: &Islands, delta: f32) -> Islands {
        let raw = self.grow_raw(s, delta).0;
        self.union_tree(&raw, Fill::NonZero)
    }
    /// `offset2_ex`
    pub fn offset2_ex(&mut self, s: &Islands, first: f32, then: f32) -> Islands {
        let s = self.offset_islands(s, first);
        self.shrink_ex(&s, then)
    }
    /// `offset_ex` of outlines
    pub fn shrink_ex(&mut self, s: &Shape, then: f32) -> Islands {
        let raw = self.each_offset(s, then, true);
        if then > 0.0 {
            return self.union_tree(&raw, Fill::NonZero);
        }
        if raw.ends.is_empty() {
            return Islands::default();
        }
        self.frame(&raw);
        self.clipper.execute_tree(Op::Union, Fill::Negative, Fill::Negative, &mut self.out);
        // `RemoveOutermostPolygon`
        let mut outside = (0..self.out.heads.len()).filter(|&i| self.out.heads[i].parent == -1);
        match (outside.next(), outside.next()) {
            (Some(frame), None) => Islands::of(&self.out, frame as i32),
            _ => Islands::default(),
        }
    }
    /// `ExPolygon::simplify` for each
    pub fn simplify_ex(&mut self, s: &Islands, tolerance: f64) -> Islands {
        let mut out = Islands::default();
        for r in s.each() {
            let simple = self.simplify(&s.some(r).shape, tolerance);
            out.append(&self.union_ex(&simple, Fill::NonZero));
        }
        out
    }
    /// `ExPolygon::simplify_p`
    pub fn simplify(&mut self, island: &Shape, tolerance: f64) -> Shape {
        let mut few = Shape::default();
        for p in island.iter() {
            let mut p = p.to_vec();
            p.push(p[0]);
            let mut p = douglas_peucker(&p, tolerance);
            p.pop();
            few.push(&p);
        }
        self.start(&few, &Shape::default());
        self.clipper.strict = true;
        self.clipper.execute(Op::Union, Fill::NonZero, Fill::NonZero, &mut self.out);
        Shape::of(&self.out)
    }
    /// `intersection_pl` and `diff_pl` of outlines, whose pieces are joined again where they were cut open
    pub fn cut_around(&mut self, op: Op, outlines: &Shape, area: &Shape) -> Vec<Vec<Pt>> {
        let mut open = Shape::default();
        for p in outlines.iter() {
            open.points.extend(p);
            open.push(&p[..1]);
        }
        let mut all: Vec<Vec<Pt>> = self.cut_open(op, &open, area).iter().map(<[Pt]>::to_vec).collect();
        let mut i = 0;
        while i < all.len() {
            let mut j = i + 1;
            while j < all.len() {
                let ends = |p: &[Pt]| (p[0], p[p.len() - 1]);
                let ((a, b), (c, d)) = (ends(&all[i]), ends(&all[j]));
                if b == c || a != d && a != c && b == d {
                    let mut p = all.remove(j);
                    if b != c {
                        p.reverse();
                    }
                    all[i].extend(&p[1..]);
                } else if a == d || a == c {
                    let mut p = all.remove(j);
                    if a != d {
                        p.reverse();
                    }
                    p.pop();
                    p.append(&mut all[i]);
                    all[i] = p;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
        all
    }
}

/// Leaves out points that are near the line between those that stay.
pub fn douglas_peucker(src: &[Pt], tolerance: f64) -> Vec<Pt> {
    let most = (tolerance * tolerance) as i64;
    without(src, |_, _, far| far <= most).into_iter().map(|i| src[i]).collect()
}
/// Which points stay if those between two others go, wherever `leave` says so: it gets the numbers of both, and the square of how far
/// the farthest between them is from their line.
pub fn without(src: &[Pt], leave: impl Fn(usize, usize, i64) -> bool) -> Vec<usize> {
    if src.len() < 3 {
        return (0..src.len()).collect();
    }
    let sub = |a: Pt, b: Pt| (a.x.wrapping_sub(b.x) as i64, a.y.wrapping_sub(b.y) as i64);
    let sq = |v: (i64, i64)| v.0 * v.0 + v.1 * v.1;
    let mut out = vec![0];
    let (mut anchor, mut floater) = (0, src.len() - 1);
    let mut stack = vec![floater];
    loop {
        let mut furthest = anchor;
        let mut far = None;
        let (a, f) = (src[anchor], src[floater]);
        let v = sub(f, a);
        let l2 = sq(v);
        for (i, &p) in src.iter().enumerate().take(floater).skip(anchor + 1) {
            let va = sub(p, a);
            let t = va.0 * v.0 + va.1 * v.1;
            let d = if l2 == 0 || t <= 0 {
                sq(va)
            } else if t >= l2 {
                sq(sub(p, f))
            } else {
                let dt = t as f64 / l2 as f64;
                if dt <= 0.0 {
                    sq(va)
                } else if dt >= 1.0 {
                    sq(sub(p, f))
                } else {
                    let w = ((dt * v.0 as f64) as i64, (dt * v.1 as f64) as i64);
                    sq((w.0 - va.0, w.1 - va.1))
                }
            };
            if far.is_none_or(|m| d > m) {
                far = Some(d);
                furthest = i;
            }
        }
        if far.is_none_or(|d| leave(anchor, floater, d)) {
            out.push(floater);
            anchor = floater;
            stack.pop();
            match stack.last() {
                Some(&f) => floater = f,
                None => return out,
            }
        } else {
            floater = furthest;
            stack.push(floater);
        }
    }
}

/// `Polygon::area`
pub fn area(p: &[Pt]) -> f64 {
    let Some(last) = p.last().filter(|_| p.len() >= 3) else { return 0.0 };
    let at = |p: &Pt| (p.x as f64, p.y as f64);
    let mut a = at(last);
    let mut sum = 0.0;
    for b in p.iter().map(at) {
        sum += a.0 * b.1 - a.1 * b.0;
        a = b;
    }
    0.5 * sum
}
