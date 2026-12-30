//! Adaptive and support cubic infill (`FillAdaptive`): cubes that stand on a corner, large ones in the middle of a model and
//! small ones where walls or overhangs are. Lines that end at another line get a hook there, or join the next one.

use crate::clipper::{Op, Pt};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::join::join;
use crate::lines::{crossing, distance2, Line};
use crate::math::{cos, sin};
use crate::memo::{self, Key, Maker};
use crate::ops::Islands;
use crate::order;
use crate::patterns::Pattern;
use crate::rows::{scale, Lines};
use crate::rstar::{segment, Tree};
use crate::slices::Mesh;
use crate::surfaces::with;
use crate::walls::Shape;
use boostvoronoi::utils::sort::sort;
use std::f64::consts::PI;
use std::sync::Arc;

const NEAR: f64 = 0.0001 / 0.000001;
type V3 = [f64; 3];

fn of(f: impl Fn(usize) -> f64) -> V3 {
    std::array::from_fn(f)
}
fn sub(a: V3, b: V3) -> V3 {
    of(|i| a[i] - b[i])
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

struct Cube {
    mid: V3,
    inner: [u32; 8],
}
const NONE: u32 = u32::MAX;
/// `CubeProperties`
struct Size {
    edge: f64,
    height: f64,
    diagonal: f64,
    /// Up to how far from its middle there are lines, upwards and to the side
    up: f64,
    side: f64,
}
/// `Octree`
pub struct Cubes {
    /// The first one is around all others.
    cubes: Vec<Cube>,
    /// From the smallest
    sizes: Vec<Size>,
    key: Key,
}
impl Cubes {
    /// `build_octree`. `more`: triangles of overhangs, three corners each. `up`: if there, only what hangs over counts.
    /// `turn`: from the cubes to the printer, row by row
    pub fn new(mesh: &Mesh, more: &[V3], gap: f64, up: Option<V3>, turn: &[V3; 3]) -> Cubes {
        let mut k = Maker::new(11);
        mesh.corners.iter().for_each(|c| c.iter().for_each(|v| k.float(*v)));
        mesh.faces.iter().for_each(|f| f.iter().for_each(|i| k.word(*i as u64)));
        more.iter().chain(&up).chain(turn).for_each(|c| c.iter().for_each(|v| k.word(v.to_bits())));
        k.word(gap.to_bits());
        k.word(up.is_some() as u64);

        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for c in mesh.corners {
            low = std::array::from_fn(|i| low[i].min(c[i]));
            high = std::array::from_fn(|i| high[i].max(c[i]));
        }
        let mid = of(|i| ((low[i] + high[i]) / 2.0) as f64);
        let most = (0..3).map(|i| high[i] - low[i]).fold(f32::MIN, f32::max) as f64 + 0.0001;
        let mut sizes = vec![];
        let mut edge = gap * 2.0;
        loop {
            let root = |v: f64| v.sqrt();
            sizes.push(Size {
                edge,
                height: edge * root(3.0),
                diagonal: edge * root(2.0),
                up: edge / root(3.0),
                side: edge / root(6.0),
            });
            if edge > most || !edge.is_finite() || edge <= 0.0 {
                break;
            }
            edge *= 2.0;
        }
        let mut c = Cubes { cubes: vec![Cube { mid, inner: [NONE; 8] }], sizes, key: k.done() };
        let depth = c.sizes.len() - 1;
        if depth > 0 {
            let half = 0.5 * c.sizes[depth].edge;
            let bounds = (of(|i| mid[i] - half), of(|i| mid[i] + half));
            for f in mesh.faces {
                let t = f.map(|i| mesh.corners[i as usize].map(|v| v as f64));
                let hangs = |up: V3| {
                    let n = cross(sub(t[1], t[0]), sub(t[2], t[1]));
                    dot(n, up) > 0.707 * dot(n, n).sqrt()
                };
                if up.is_none_or(hangs) {
                    c.insert(t, 0, bounds, depth);
                }
            }
            for t in more.chunks(3).filter(|t| t.len() == 3) {
                c.insert([t[0], t[1], t[2]], 0, bounds, depth);
            }
            for cube in &mut c.cubes {
                cube.mid = turn.map(|r| dot(r, cube.mid));
            }
        }
        c
    }
    fn insert(&mut self, t: [V3; 3], at: usize, (low, high): (V3, V3), depth: usize) {
        let depth = depth - 1;
        let mid = self.cubes[at].mid;
        for i in 0..8 {
            let far = |k: usize| i >> k & 1 == 1;
            let bounds = (
                of(|k| if far(k) { mid[k] - 0.0001 } else { low[k] }),
                of(|k| if far(k) { high[k] } else { mid[k] + 0.0001 }),
            );
            if !touches(t, bounds) {
                continue;
            }
            if self.cubes[at].inner[i] == NONE {
                let step = self.sizes[depth].edge / 2.0;
                let mid = of(|k| mid[k] + if far(k) { step } else { -step });
                self.cubes[at].inner[i] = self.cubes.len() as u32;
                self.cubes.push(Cube { mid, inner: [NONE; 8] });
            }
            if depth > 0 {
                self.insert(t, self.cubes[at].inner[i] as usize, bounds, depth);
            }
        }
    }
}
/// `triangle_AABB_intersects`: whether a triangle and a box touch
fn touches(p: [V3; 3], (low, high): (V3, V3)) -> bool {
    for k in 0..3 {
        let (a, b) = (p[0][k].min(p[1][k].min(p[2][k])), p[0][k].max(p[1][k].max(p[2][k])));
        if a >= high[k] || b <= low[k] {
            return false;
        }
    }
    let mid = of(|k| (low[k] + high[k]) * 0.5);
    let h = sub(high, mid);
    let t = [sub(p[1], p[0]), sub(p[2], p[0]), sub(p[2], p[1])];
    let [a, b, c] = p.map(|p| sub(p, mid));
    let n = cross(t[0], t[1]);
    if dot(n, a).abs() >= dot(h, n.map(f64::abs)).abs() {
        return false;
    }
    // The nine axes at right angles to an edge of each
    for (x, y) in [(1, 2), (2, 0), (0, 1)] {
        for (t, o) in [(t[0], c), (t[1], b), (t[2], b)] {
            let d1 = t[x] * a[y] - t[y] * a[x];
            let d2 = t[x] * o[y] - t[y] * o[x];
            let mid = (d1 + d2) * 0.5;
            let (i, j) = (x.min(y), x.max(y));
            let r = h[i] * t[j].abs() + h[j] * t[i].abs();
            if r.abs() + (mid - d1).abs() < mid.abs() {
                return false;
            }
        }
    }
    true
}

/// `FillContext`: draws the lines of all cubes that go one way.
struct Pen<'a> {
    c: &'a Cubes,
    z: f64,
    order: [usize; 8],
    turn: (f64, f64),
    /// Lines that may still go on, by where in the cubes they are
    open: Vec<Option<Line>>,
    done: Vec<Line>,
}
impl Pen<'_> {
    fn draw(&mut self, cube: usize, place: usize, depth: usize) {
        let (mid, s) = (self.c.cubes[cube].mid, &self.c.sizes[depth]);
        let d = self.z - mid[2];
        let away = d.abs();
        if away > s.height / 2.0 {
            return;
        }
        if away < s.up {
            let x = 0.5 * s.diagonal * (s.up - away) / s.up;
            let y = s.side - (s.up + d) / 2f64.sqrt();
            let (c, n) = self.turn;
            let to = |x: f64, y: f64| {
                Pt::new(whole32(scale(c * x - n * y + mid[0])), whole32(scale(n * x + c * y + mid[1])))
            };
            let (from, to) = (to(x, y), to(-x, y));
            let line = &mut self.open[place];
            let start = match *line {
                Some((a, b)) => {
                    let far = |a: i32, b: i32| a.wrapping_sub(b).wrapping_abs();
                    if far(from.x, b.x).max(far(from.y, b.y)) > 1000 {
                        self.done.push((a, b));
                        from
                    } else {
                        a
                    }
                }
                None => from,
            };
            *line = Some((start, to));
        }
        if depth == 0 {
            return;
        }
        for (i, k) in self.order.into_iter().enumerate() {
            let inner = self.c.cubes[cube].inner[k];
            if inner != NONE {
                self.draw(inner as usize, place * 2 + 1 + i / 4, depth - 1);
            }
        }
    }
}
const ORDER: [[usize; 8]; 3] = [[2, 3, 0, 1, 6, 7, 4, 5], [4, 0, 6, 2, 5, 1, 7, 3], [1, 5, 0, 4, 3, 7, 2, 6]];

/// `Filler::_fill_surface_single`
pub fn fill(c: &Cubes, s: &Islands, p: &Pattern) -> Arc<Lines> {
    let key = || {
        let mut k = Maker::new(12);
        k.key(c.key);
        k.islands(s);
        [p.spacing, p.z].iter().for_each(|v| k.word(v.to_bits()));
        [p.anchor, p.most].iter().for_each(|v| k.float(*v));
        k.done()
    };
    memo::known(key, Lines::bytes, || {
        let mut lines = Shape::default();
        for (order, angle) in ORDER.into_iter().zip([0.0, 2.0 * PI / 3.0, -(2.0 * PI) / 3.0]) {
            let open = vec![None; (1 << c.sizes.len()) - 1];
            let mut pen = Pen { c, z: p.z, order, turn: (cos(angle), sin(angle)), open, done: vec![] };
            pen.draw(0, 0, c.sizes.len() - 1);
            pen.done.iter().chain(pen.open.iter().flatten()).for_each(|(a, b)| lines.push(&[*a, *b]));
        }
        let lines = with(|t| t.cut_open(Op::Intersection, &lines, &s.shape));
        let mut lines: Vec<Vec<Pt>> = lines.iter().map(|l| vec![l[0], l[l.len() - 1]]).collect();
        if lines.len() > 1 {
            let most = |v: f32| (i32::MAX as f32).min(scale(v as f64) as f32) as f64;
            lines = Hooks::new(lines, p.spacing, most(p.anchor), most(p.most)).all(s);
        }
        let mut all = Shape::default();
        lines.iter().filter(|l| !l.is_empty()).for_each(|l| all.push(l));
        let lines = if p.most < 0.05 || all.ends.len() <= 1 {
            order::lines(&all)
        } else {
            join(&all, &s.shape, Bounds::of(s.shape.get(0)).0, p.spacing, p.anchor, p.most).lines.clone()
        };
        Lines { lines, spacing: p.spacing, ..Lines::default() }
    })
}

type V = (f64, f64);
fn gap(a: Pt, b: Pt) -> V {
    (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64)
}
fn gap2(a: Pt, b: Pt) -> f64 {
    let v = gap(a, b);
    v.0 * v.0 + v.1 * v.1
}
fn unit(v: V) -> V {
    let z = v.0 * v.0 + v.1 * v.1;
    if z > 0.0 {
        (v.0 / z.sqrt(), v.1 / z.sqrt())
    } else {
        v
    }
}
fn turns(a: V, b: V) -> f64 {
    a.0 * b.1 - a.1 * b.0
}
fn moved(p: Pt, v: V) -> Pt {
    Pt::new(p.x.wrapping_add(whole32(v.0)), p.y.wrapping_add(whole32(v.1)))
}
fn dir(l: Line) -> V {
    gap(l.1, l.0)
}

/// Where a line ends at another one (`Intersection`)
#[derive(Clone, Copy)]
struct Stop {
    /// The line it ends at, itself, and which line it is part of now
    at: usize,
    own: usize,
    part: usize,
    p: Pt,
    front: bool,
    left: bool,
    used: bool,
}
struct Hooks {
    lines: Vec<Vec<Pt>>,
    src: Vec<Line>,
    tree: Tree,
    /// Which line each one is part of now
    part: Vec<usize>,
    /// How far next to a line another one goes, and how much an end stays away
    off: f32,
    trim: f32,
    length: f64,
    most: f64,
}
impl Hooks {
    fn new(lines: Vec<Vec<Pt>>, spacing: f64, length: f64, most: f64) -> Hooks {
        let part = (0..lines.len()).collect();
        let (off, trim) = ((scale(spacing) * 0.81) as f32, (scale(spacing) * 0.5 * 0.75) as f32);
        Hooks { lines, src: vec![], tree: Tree::default(), part, off, trim, length, most }
    }
    /// `connect_lines_using_hooks`
    fn all(mut self, s: &Islands) -> Vec<Vec<Pt>> {
        let mut touching = self.merge_ends();
        self.src = self
            .lines
            .iter()
            .map(|l| if l.is_empty() { (Pt::new(0, 0), Pt::new(0, 0)) } else { (l[0], l[1]) })
            .collect();
        touching.sort_unstable();
        touching.dedup();
        let mut stops = self.stops(&touching);
        sort(&mut stops, |a, b| (a.at, a.left) < (b.at, b.left));
        let mut n = self.lines.len();
        for p in s.shape.iter() {
            let mut last = p[p.len() - 1];
            for &q in p {
                self.tree.insert(segment(last, q), n);
                last = q;
                n += 1;
            }
        }
        for &(a, b) in touching.iter().rev() {
            self.merge(a, b);
        }
        for group in stops.chunk_by_mut(|a, b| a.at == b.at && a.left == b.left) {
            let way = dir(self.src[group[0].at]);
            let mut order: Vec<(f64, usize)> =
                group.iter().enumerate().map(|(i, s)| (way.0 * s.p.x as f64 + way.1 * s.p.y as f64, i)).collect();
            sort(&mut order, |a, b| a.0 < b.0);
            if order.len() == 1 {
                self.update(&mut group[0]);
                if self.fresh(&group[0]) {
                    self.hook(&group[0]);
                    group[0].used = true;
                }
                continue;
            }
            for k in 0..order.len() {
                let i = order[k].1;
                self.update(&mut group[i]);
                if !self.fresh(&group[i]) {
                    continue;
                }
                let mut fresh = [false; 2];
                for (to, near) in fresh.iter_mut().zip([k.checked_sub(1), Some(k + 1)]) {
                    if let Some(o) = near.and_then(|n| order.get(n)) {
                        self.update(&mut group[o.1]);
                        *to = self.fresh(&group[o.1]);
                    }
                }
                let next = if k == 0 {
                    true
                } else if k + 1 == order.len() {
                    false
                } else if fresh[0] && fresh[1] {
                    order[k + 1].0 - order[k].0 < order[k].0 - order[k - 1].0
                } else {
                    fresh[1]
                };
                let j = order[if next { k + 1 } else { k - 1 }].1;
                if self.connect(group[i], group[j]) {
                    group[j].used = true;
                } else {
                    self.hook(&group[i]);
                }
                group[i].used = true;
            }
        }
        self.lines
    }

    /// Puts lines that go on in each other together, and all into the tree. Gives those that only touch.
    fn merge_ends(&mut self) -> Vec<(usize, usize)> {
        let mut touching = vec![];
        for i in 0..self.lines.len() {
            let ends = [self.lines[i][0], self.lines[i][1]];
            if i > 0 {
                let mut found = [None; 2];
                for (k, found) in found.iter_mut().enumerate() {
                    let (p, other) = (ends[k], ends[1 - k]);
                    let Some(o) = self.tree.nearest(p, |_| true) else { continue };
                    let l = &self.lines[o];
                    let (front, back) = (gap2(l[0], p), gap2(l[1], p));
                    let least = front.min(back);
                    if least >= 1200.0 * 1200.0 || gap2(l[0], other).min(gap2(l[1], other)) <= least {
                        continue;
                    }
                    let (v, w) = (unit(gap(other, p)), unit(gap(l[1], l[0])));
                    if (v.0 * w.0 + v.1 * w.1).abs() > 0.99f32 as f64 {
                        self.tree.remove(segment(l[0], l[1]), o);
                        *found = Some((o, l[if least == front { 1 } else { 0 }]));
                    } else {
                        touching.push((o.min(i), o.max(i)));
                    }
                }
                for (k, found) in found.into_iter().enumerate() {
                    if let Some((o, p)) = found {
                        self.lines[i][k] = p;
                        self.lines[o].clear();
                    }
                }
            }
            let l = &self.lines[i];
            self.tree.insert(segment(l[0], l[1]), i);
        }
        touching
    }
    /// Finds where lines end at others. Those that are too short are left out, or only made shorter.
    fn stops(&mut self, touching: &[(usize, usize)]) -> Vec<Stop> {
        let off = self.off as f64;
        let bend = cos(PI / 6.0);
        let (both, one) = (off * (2.0 / bend + 0.5) + NEAR, off * (1.0 / bend + 1.5) + NEAR);
        let mut stops = vec![];
        for i in 0..self.lines.len() {
            if self.lines[i].is_empty() {
                continue;
            }
            let ends = [self.lines[i][0], self.lines[i][1]];
            let at = ends.map(|p| {
                let along = |o: usize| {
                    let (a, b) = self.src[o];
                    let (v, w) = (gap(b, a), gap(p, a));
                    let (l2, t) = (v.0 * v.0 + v.1 * v.1, w.0 * v.0 + w.1 * v.1);
                    o != i && l2 > 0.0 && t > NEAR && t < l2 - NEAR
                };
                let o = self.tree.nearest(p, along)?;
                let l = &self.lines[o];
                let good = l.len() >= 2 && distance2(p, (l[0], l[l.len() - 1])) <= 1000.0 * 1000.0;
                (good && touching.binary_search(&(o.min(i), o.max(i))).is_err()).then_some(o)
            });
            let count = at.iter().flatten().count();
            if count == 0 {
                continue;
            }
            let least = if count == 1 { one } else { both };
            let length = gap2(ends[1], ends[0]).sqrt();
            if length < least {
                self.lines[i].clear();
            } else if length > least + off {
                for (k, at) in at.into_iter().enumerate() {
                    if let Some(at) = at {
                        let l = self.src[i];
                        let way = if ends[k] == l.0 { dir(l) } else { gap(l.0, l.1) };
                        let left = turns(dir(self.src[at]), way) > 0.0;
                        stops.push(Stop { at, own: i, part: i, p: ends[k], front: k == 0, left, used: false });
                    }
                }
            } else {
                let trim = self.trim as f64 * 1.155;
                for k in 0..2 {
                    if at[k].is_some() {
                        let l = &mut self.lines[i];
                        let v = unit(gap(l[1 - k], l[k]));
                        l[k] = moved(l[k], (trim * v.0, trim * v.1));
                    }
                }
            }
        }
        let mut k = 0;
        while k < stops.len() {
            if self.lines[stops[k].at].is_empty() {
                stops.swap_remove(k);
            } else {
                k += 1;
            }
        }
        stops
    }
    fn whole(&mut self, k: usize) -> usize {
        let mut last = k;
        while self.part[last] != last {
            last = self.part[last];
        }
        self.part[k] = last;
        last
    }
    /// Joins two lines that touch.
    fn merge(&mut self, a: usize, b: usize) {
        let b = self.whole(b);
        if a == b || self.lines[a].is_empty() || self.lines[b].is_empty() {
            return;
        }
        let mut two = std::mem::take(&mut self.lines[b]);
        let one = &mut self.lines[a];
        let ends = |l: &Vec<Pt>| [l[0], l[l.len() - 1]];
        let ([a1, a2], [b1, b2]) = (ends(one), ends(&two));
        let (d11, d12, d21, d22) = (gap2(a1, b1), gap2(a1, b2), gap2(a2, b1), gap2(a2, b2));
        let (d1, d2) = (d11.min(d12), d21.min(d22));
        if d1 < d2 {
            one.reverse();
            if d12 == d1 {
                two.reverse();
            }
        } else if d22 == d2 {
            two.reverse();
        }
        let n = one.len() - 1;
        let half = |a: i32, b: i32| a.wrapping_add(b) / 2;
        one[n] = Pt::new(half(one[n].x, two[0].x), half(one[n].y, two[0].y));
        one.extend(&two[1..]);
        self.part[b] = a;
    }
    fn fresh(&self, s: &Stop) -> bool {
        !s.used && !self.lines[s.part].is_empty()
    }
    /// `update_merged_polyline`
    fn update(&mut self, s: &mut Stop) {
        s.part = self.whole(s.part);
        if self.fresh(s) {
            s.front = self.lines[s.part][0] == s.p;
        }
    }
    /// The hook at the other end of a line, or what is there
    fn other(&self, s: &Stop) -> Option<Line> {
        let l = &self.lines[s.part];
        let n = l.len();
        (n >= 3).then(|| if s.front { (l[1], l[2]) } else { (l[n - 2], l[n - 3]) })
    }
    /// `create_offset_line`: moves a line to the side that `s` comes from, and makes it longer.
    fn beside(&self, l: Line, s: &Stop) -> Line {
        let off = self.off as f64;
        let l = self.aside(l, s, off);
        let v = unit(dir(l));
        let by = whole32(off * 1.16) as f64;
        let v = Pt::new(whole32(by * v.0), whole32(by * v.1));
        let less = |a: i32, b: i32| a.wrapping_sub(b);
        (Pt::new(less(l.0.x, v.x), less(l.0.y, v.y)), Pt::new(l.1.x.wrapping_add(v.x), l.1.y.wrapping_add(v.y)))
    }
    fn aside(&self, l: Line, s: &Stop, by: f64) -> Line {
        let v = unit(dir(self.src[s.at]));
        let by = if s.left { by } else { -by };
        let v = (-v.1 * by, v.0 * by);
        (moved(l.0, v), moved(l.1, v))
    }
    /// Joins the ends of two lines at a third one, if nothing is in the way.
    fn connect(&mut self, s: Stop, o: Stop) -> bool {
        let beside = self.beside((s.p, o.p), &s);
        if !self.fresh(&o) {
            return false;
        }
        let (Some(mut a), Some(mut b)) = (crossing(self.src[s.own], beside), crossing(self.src[o.own], beside)) else {
            return false;
        };
        if gap2(b, a) > self.most * self.most {
            return false;
        }
        if self.tree.crossing(segment(a, b)).iter().any(|f| f.0 != s.own && f.0 != o.own) {
            return false;
        }
        if s.part == o.part {
            if !s.front {
                std::mem::swap(&mut a, &mut b);
            }
            let l = &mut self.lines[s.part];
            let n = l.len() - 1;
            (l[0], l[n]) = (a, b);
            l.insert(0, b);
            return true;
        }
        let near = self.aside((a, b), &s, self.trim as f64);
        let cut = |s: &Stop| {
            let own = self.other(s).filter(|_| self.lines[s.part].len() == 3);
            own.and_then(|l| crossing(l, near))
        };
        let (start, end) = (cut(&s), cut(&o));
        let (mut one, two) = (std::mem::take(&mut self.lines[s.part]), std::mem::take(&mut self.lines[o.part]));
        if s.front {
            one.reverse();
        }
        if let Some(p) = start {
            one[0] = p;
        }
        let n = one.len() - 1;
        one[n] = a;
        one.push(b);
        if o.front {
            one.extend(&two[1..]);
        } else {
            one.extend(two.iter().rev().skip(1));
        }
        if let Some(p) = end {
            let n = one.len() - 1;
            one[n] = p;
        }
        let (to, from) = (s.part.min(o.part), s.part.max(o.part));
        self.lines[to] = one;
        self.part[from] = to;
        true
    }
    /// `add_hook`: a short piece along the line that this one ends at, to the side where there is more room
    fn hook(&mut self, s: &Stop) {
        if self.length < NEAR {
            return;
        }
        let trim = self.trim as f64;
        let start = crossing(self.src[s.own], self.beside(self.src[s.at], s)).unwrap_or(Pt::new(0, 0));
        let other = self.other(s);
        let v = unit(dir(self.src[s.at]));
        let far = self.length + 1.16 * trim;
        let step = Pt::new(whole32(far * v.0), whole32(far * v.1));
        let p = (start.x as f64, start.y as f64);
        // `max_hook_length`
        let room = |end: Pt, v: V| {
            let thick = |w: V| trim * turns(v, unit(w)).abs();
            let mut most = self.length;
            for (i, l) in self.tree.crossing(segment(start, end)).into_iter().filter(|f| f.0 != s.own) {
                let l = l.map(|v| v as f64);
                let w = (l[2] - l[0], l[3] - l[1]);
                let mut t = turns((l[0] - p.0, l[1] - p.1), w) / turns(v, w);
                if i < self.src.len() {
                    t -= thick(w);
                }
                if t < most {
                    most = t;
                }
            }
            if let Some((o, q)) = other.and_then(|o| Some((o, crossing(o, (start, end))?))) {
                let t = (q.x as f64 - p.0) * v.0 + (q.y as f64 - p.1) * v.1 - thick(dir(o));
                if t < most {
                    most = t;
                }
            }
            if 0.0 < most {
                most
            } else {
                0.0
            }
        };
        let ahead = room(Pt::new(start.x.wrapping_add(step.x), start.y.wrapping_add(step.y)), v);
        let mut back = 0.0;
        if ahead < self.length - NEAR {
            back = room(Pt::new(start.x.wrapping_sub(step.x), start.y.wrapping_sub(step.y)), (-v.0, -v.1));
        }
        let by = if ahead > back { ahead } else { -back };
        let end = moved(start, (by * v.0, by * v.1));
        let l = &mut self.lines[s.part];
        if s.front {
            l[0] = start;
            l.insert(0, end);
        } else {
            let n = l.len() - 1;
            l[n] = start;
            l.push(end);
        }
    }
}
