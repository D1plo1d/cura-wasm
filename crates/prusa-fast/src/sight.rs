//! How much of a model can be seen from where: PrusaSlicer's `ModelInfo::Visibility`, with `ShortEdgeCollapse` and
//! `TriangleSetSampling`. Seams go where it is least.

use std::sync::Arc;

use crate::math::{cosf, sinf};
use crate::memo::{self, Maker};
use crate::near::split;
use crate::par;
use crate::rows::Twister;
use crate::slices::{Face, Place, V3};

type D3 = [f64; 3];
#[derive(Default, Clone)]
pub struct Body {
    pub corners: Vec<V3>,
    pub faces: Vec<Face>,
}
/// Eigen's order for three floats
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + (a[1] * b[1] + a[2] * b[2])
}
fn dot_d(a: D3, b: D3) -> f64 {
    (a[0] * b[0] + a[1] * b[1]) + a[2] * b[2]
}
pub fn less(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn less_d(a: D3, b: D3) -> D3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn times(a: V3, k: f32) -> V3 {
    a.map(|v| v * k)
}
fn plus(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn cross_d(a: D3, b: D3) -> D3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn unit(v: V3) -> V3 {
    let l2 = dot(v, v);
    if l2 > 0.0 {
        let l = l2.sqrt();
        v.map(|x| x / l)
    } else {
        v
    }
}
fn wide(v: V3) -> D3 {
    v.map(f64::from)
}

impl Body {
    /// `its_transform`
    pub fn moved(&self, place: &Place) -> Body {
        let to = |v: &V3| {
            let v = wide(*v);
            std::array::from_fn(|r| {
                let p = &place[r];
                (p[3] + ((p[0] * v[0] + p[1] * v[1]) + p[2] * v[2])) as f32
            })
        };
        Body { corners: self.corners.iter().map(to).collect(), faces: self.faces.clone() }
    }
    /// `its_merge`
    pub fn add(&mut self, o: &Body) {
        let from = self.corners.len() as i32;
        self.corners.extend(&o.corners);
        self.faces.extend(o.faces.iter().map(|f| f.map(|i| i + from)));
    }
    fn face(&self, f: usize) -> [V3; 3] {
        self.faces[f].map(|i| self.corners[i as usize])
    }
    /// `its_face_normal`
    fn normal(&self, f: usize) -> V3 {
        let [a, b, c] = self.face(f);
        unit(unit(cross(less(b, a), less(c, b))))
    }
    /// `its_face_neighbors`: the face across each edge, or -1
    fn neighbors(&self) -> Vec<[i32; 3]> {
        let mut ends = vec![0usize; self.corners.len() + 1];
        self.faces.iter().flatten().for_each(|i| ends[*i as usize + 1] += 1);
        for i in 1..ends.len() {
            ends[i] += ends[i - 1];
        }
        let mut at = ends.clone();
        let mut of = vec![0usize; self.faces.len() * 3];
        for (f, face) in self.faces.iter().enumerate() {
            for i in face {
                of[at[*i as usize]] = f;
                at[*i as usize] += 1;
            }
        }
        let mut out = vec![[-1; 3]; self.faces.len()];
        for f in 0..self.faces.len() {
            for e in 0..3 {
                if out[f][e] != -1 {
                    continue;
                }
                let (a, b) = (self.faces[f][e], self.faces[f][(e + 1) % 3]);
                for &g in &of[ends[a as usize]..ends[a as usize + 1]] {
                    if g <= f {
                        continue;
                    }
                    let other = self.faces[g];
                    let Some(k) = other.iter().position(|i| *i == b) else { continue };
                    if other[(k + 1) % 3] == a {
                        out[f][e] = g as i32;
                        out[g][k] = f as i32;
                        break;
                    }
                }
            }
        }
        out
    }
    /// `create_normals_nelson_weighted`: for each corner
    fn corner_normals(&self) -> Vec<V3> {
        let mut out = vec![([0f32; 3], 0f32); self.corners.len()];
        for (f, face) in self.faces.iter().enumerate() {
            let [a, b, c] = self.face(f);
            let n = unit(cross(less(b, a), less(c, a)));
            let far = |a: V3, b: V3| {
                let v = less(a, b);
                dot(v, v).sqrt()
            };
            let (e0, e1, e2) = (far(a, b), far(b, c), far(c, a));
            for (i, w) in face.iter().zip([e0 * e2, e0 * e1, e1 * e2]) {
                let to = &mut out[*i as usize];
                *to = (plus(to.0, times(n, w)), to.1 + w);
            }
        }
        out.into_iter().map(|(n, w)| n.map(|v| v / w)).collect()
    }

    /// `its_short_edge_collpase`: fewer faces, by leaving out short edges
    fn collapse(&mut self, target: usize) {
        let mut same: Vec<usize> = (0..self.corners.len()).collect();
        fn last(same: &mut [usize], i: usize) -> usize {
            let mut k = i;
            while same[k] != k {
                k = same[k];
            }
            let mut j = i;
            while same[j] != j {
                j = std::mem::replace(&mut same[j], k);
            }
            k
        }
        let mut gone = vec![false; self.faces.len()];
        let mut next = self.neighbors();
        let mut flat = vec![1f32; self.corners.len()];
        let normals = self.corner_normals();
        for (f, face) in self.faces.iter().enumerate() {
            let n = self.normal(f);
            for i in face.map(|i| i as usize) {
                let d = dot(n, normals[i]);
                flat[i] = if d < flat[i] { d } else { flat[i] };
            }
        }
        let remove = |f: i32, other: i32, gone: &mut [bool], next: &mut [[i32; 3]]| {
            if f < 0 {
                return;
            }
            gone[f as usize] = true;
            let n = next[f as usize];
            let a = if n[0] != other { n[0] } else { n[1] };
            let b = if n[2] != other { n[2] } else { n[1] };
            for (x, y) in [(a, b), (b, a)] {
                if x > 0 {
                    if let Some(k) = next[x as usize].iter().position(|k| *k == f) {
                        next[x as usize][k] = y;
                    }
                }
            }
        };
        let mut random = Twister::new(27644437);
        let mut faces: Vec<usize> = (0..self.faces.len()).collect();
        let (mut ratio, mut len) = (1f32, 0.2f32);
        while faces.len() > target {
            len = (len as f64 * ((1f32 as f64 + 1.0) - ratio as f64)) as f32;
            let most = len * len;
            let n = faces.len();
            for i in 0..n.saturating_sub(2) {
                faces.swap(i, i + below(&mut random, (n - i) as u64) as usize);
            }
            let mut left = n as i32 - target as i32;
            for &f in &faces {
                if gone[f] {
                    continue;
                }
                for e in 0..3 {
                    let mut keep = last(&mut same, self.faces[f][e] as usize);
                    let mut drop = last(&mut same, self.faces[f][(e + 1) % 3] as usize);
                    let v = less(self.corners[keep], self.corners[drop]);
                    if dot(v, v) > most {
                        continue;
                    }
                    if flat[drop] < flat[keep] {
                        (keep, drop) = (drop, keep);
                    }
                    same[drop] = same[keep];
                    let other = next[f][e];
                    remove(f as i32, other, &mut gone, &mut next);
                    remove(other, f as i32, &mut gone, &mut next);
                    left -= 2;
                    break;
                }
                if left <= 0 {
                    break;
                }
            }
            faces.retain(|f| !gone[*f]);
            ratio = (n - faces.len()) as f32 / n as f32;
        }
        let mut place = vec![-1i32; self.corners.len()];
        let mut out = Body::default();
        for f in faces {
            let ids = self.faces[f].map(|i| last(&mut same, i as usize));
            if ids[0] == ids[1] || ids[1] == ids[2] || ids[2] == ids[0] {
                continue;
            }
            out.faces.push(ids.map(|i| {
                if place[i] < 0 {
                    place[i] = out.corners.len() as i32;
                    out.corners.push(self.corners[i]);
                }
                place[i]
            }));
        }
        *self = out;
    }
}
/// `boost::random::uniform_int_distribution`, from 0 to below `n`
fn below(random: &mut Twister, n: u64) -> u64 {
    if n <= 1 {
        return 0;
    }
    let size = u64::MAX / n + (u64::MAX % n == n - 1) as u64;
    loop {
        let v = random.draw() / size;
        if v < n {
            return v;
        }
    }
}

/// `AABBTreeIndirect` of triangles
pub struct Faces {
    pub body: Body,
    /// The number of the face or -1, and the box
    nodes: Vec<(i32, [f32; 6])>,
}
impl Faces {
    pub fn new(body: Body) -> Faces {
        let mut out = Faces { nodes: vec![], body };
        if !out.body.faces.is_empty() {
            let third = (1.0 / 3.0) as f32;
            out.nodes = vec![(-1, [0.0; 6]); out.body.faces.len().next_power_of_two() * 2 - 1];
            let of = |f: usize| {
                let [a, b, c] = out.body.face(f);
                let low = std::array::from_fn::<_, 3, _>(|i| a[i].min(b[i]).min(c[i]));
                let high = std::array::from_fn::<_, 3, _>(|i| a[i].max(b[i]).max(c[i]));
                let middle = plus(plus(a, b), c).map(|v| third * v);
                (f as i32, [low[0], low[1], low[2], high[0], high[1], high[2]], middle)
            };
            let mut list: Vec<_> = (0..out.body.faces.len()).map(of).collect();
            build(&mut out.nodes, &mut list, 0);
        }
        out
    }
    /// The first face that a ray hits. Like the original's, but for the way through the tree: where several are at the same distance
    /// it takes the one that comes first in the tree.
    fn first_hit(&self, from: D3, dir: D3) -> Option<usize> {
        let inv = dir.map(|v| 1.0 / v);
        let near: [usize; 3] = std::array::from_fn(|i| if inv[i] < 0.0 { i + 3 } else { i });
        let far: [usize; 3] = std::array::from_fn(|i| if inv[i] < 0.0 { i } else { i + 3 });
        let max = |a: f64, b: f64| if a < b { b } else { a };
        let min = |a: f64, b: f64| if b < a { b } else { a };
        let enter = |k: usize| {
            let b = &self.nodes[k].1;
            let at = |s: &[usize; 3]| std::array::from_fn::<_, 3, _>(|i| (b[s[i]] as f64 - from[i]) * inv[i]);
            let (x, y) = (at(&near), at(&far));
            let (t, u) = (max(max(x[0], x[1]), x[2]), min(min(y[0], y[1]), y[2]));
            (t <= u && u > 0.0).then_some(t)
        };
        // Whether a place in the tree comes before another one
        let before = |a: usize, b: usize| {
            let (a, b) = (a + 1, b + 1);
            let (la, lb) = (a.ilog2(), b.ilog2());
            a >> la.saturating_sub(lb) < b >> lb.saturating_sub(la)
        };
        let mut open = [(0usize, 0f64); 128];
        let mut count = 0;
        let mut best = (f32::INFINITY, None, 0);
        if let Some(t) = enter(0) {
            open[0] = (0, t);
            count = 1;
        }
        while count > 0 {
            count -= 1;
            let (k, t) = open[count];
            // Distances are compared as `f32`.
            if t as f32 > best.0 {
                continue;
            }
            let f = self.nodes[k].0;
            if f >= 0 {
                if let Some(t) = self.meets(f as usize, from, dir) {
                    let t = t as f32;
                    if t < best.0 || t == best.0 && best.1.is_some() && before(k, best.2) {
                        best = (t, Some(f as usize), k);
                    }
                }
                continue;
            }
            let (a, b) = (k * 2 + 1, k * 2 + 2);
            let within = |t: &f64| *t as f32 <= best.0;
            let (x, y) = (enter(a).filter(within), enter(b).filter(within));
            let mut put = |k, t: Option<f64>| {
                if let Some(t) = t {
                    open[count] = (k, t);
                    count += 1;
                }
            };
            if x.zip(y).is_none_or(|(x, y)| x <= y) {
                put(b, y);
                put(a, x);
            } else {
                put(a, x);
                put(b, y);
            }
        }
        best.1
    }
    /// `intersect_triangle`: how far away a ray meets a face, if in front of it
    fn meets(&self, f: usize, from: D3, dir: D3) -> Option<f64> {
        let [a, b, c] = self.body.face(f).map(wide);
        let (e, g) = (less_d(b, a), less_d(c, a));
        let p = cross_d(dir, g);
        let det = dot_d(e, p);
        const LEAST: f64 = 0.000001;
        if det.is_nan() || det.abs() <= LEAST {
            return None;
        }
        let v = less_d(from, a);
        let u = dot_d(v, p);
        let q = cross_d(v, e);
        let w = dot_d(dir, q);
        let miss = if det > 0.0 {
            u < 0.0 || u > det || w < 0.0 || u + w > det
        } else {
            u > 0.0 || u < det || w > 0.0 || u + w < det
        };
        let t = dot_d(g, q) * (1.0 / det);
        (!miss && t > 0.0).then_some(t)
    }
    /// `ray_box_intersect_invdir`
    fn enters(&self, k: usize, from: D3, inv: D3, most: f64) -> bool {
        let b = self.nodes[k].1.map(f64::from);
        let span = |i: usize| {
            let (a, b) = if inv[i] < 0.0 { (b[i + 3], b[i]) } else { (b[i], b[i + 3]) };
            ((a - from[i]) * inv[i], (b - from[i]) * inv[i])
        };
        let ((mut low, mut high), (y0, y1)) = (span(0), span(1));
        if low > y1 || y0 > high {
            return false;
        }
        low = if y0 > low { y0 } else { low };
        high = if y1 < high { y1 } else { high };
        let (z0, z1) = span(2);
        if z0 > high || low > z1 {
            return false;
        }
        low = if z0 > low { z0 } else { low };
        high = if z1 < high { z1 } else { high };
        low < most && high > 0.0
    }
    /// `intersect_ray_first_hit`, for rays along an axis
    fn first_hit_slowly(&self, k: usize, from: D3, dir: D3, most: f64) -> Option<(f32, usize)> {
        if !self.enters(k, from, dir.map(|v| 1.0 / v), most) {
            return None;
        }
        let f = self.nodes[k].0;
        if f >= 0 {
            return self.meets(f as usize, from, dir).map(|t| (t as f32, f as usize));
        }
        let a = self.first_hit_slowly(k * 2 + 1, from, dir, most).filter(|h| (h.0 as f64) < most);
        let most = a.map_or(most, |h| h.0 as f64);
        self.first_hit_slowly(k * 2 + 2, from, dir, most).filter(|h| (h.0 as f64) < most).or(a)
    }
    /// `intersect_ray_all_hits`
    fn all_hits(&self, k: usize, from: D3, dir: D3, f: &mut impl FnMut(usize)) {
        if self.enters(k, from, dir.map(|v| 1.0 / v), f64::INFINITY) {
            let face = self.nodes[k].0;
            if face < 0 {
                self.all_hits(k * 2 + 1, from, dir, f);
                self.all_hits(k * 2 + 2, from, dir, f);
            } else if self.meets(face as usize, from, dir).is_some() {
                f(face as usize);
            }
        }
    }

    /// `is_any_triangle_in_radius`
    pub fn any_within(&self, p: V3, radius: f32) -> bool {
        !self.nodes.is_empty() && self.near(p, 0, &mut (radius * radius, false))
    }
    fn near(&self, p: V3, k: usize, best: &mut (f32, bool)) -> bool {
        let f = self.nodes[k].0;
        if f >= 0 {
            let v = less(p, on_face(p, self.body.face(f as usize)));
            let d = dot(v, v);
            if d < best.0 {
                *best = (d, true);
            }
            return best.1;
        }
        let away = |k: usize| {
            let b = &self.nodes[k].1;
            let mut sum = 0f32;
            for i in 0..3 {
                let v = if b[i] > p[i] {
                    b[i] - p[i]
                } else if p[i] > b[i + 3] {
                    p[i] - b[i + 3]
                } else {
                    continue;
                };
                sum += v * v;
            }
            ((0..3).all(|i| b[i] <= p[i] && p[i] <= b[i + 3]), sum)
        };
        for k in [k * 2 + 1, k * 2 + 2] {
            let (within, d) = away(k);
            // One is enough.
            if (within || d < best.0) && self.near(p, k, best) {
                return true;
            }
        }
        false
    }
}
type Boxed = (i32, [f32; 6], V3);
fn build(nodes: &mut [(i32, [f32; 6])], list: &mut [Boxed], at: usize) {
    if let [one] = list {
        nodes[at] = (one.0, one.1);
        return;
    }
    let b = list[1..]
        .iter()
        .fold(list[0].1, |a, b| std::array::from_fn(|i| if i < 3 { a[i].min(b.1[i]) } else { a[i].max(b.1[i]) }));
    nodes[at] = (-1, b);
    let size: V3 = std::array::from_fn(|i| b[i + 3] - b[i]);
    let mut axis = 0;
    for i in 1..3 {
        if size[i] > size[axis] {
            axis = i;
        }
    }
    let mid = (list.len() - 1) / 2;
    split(list, mid, |l| l.2[axis]);
    let (a, b) = list.split_at_mut(mid + 1);
    build(nodes, a, at * 2 + 1);
    build(nodes, b, at * 2 + 2);
}
/// `closest_point_to_triangle`
fn on_face(p: V3, [a, b, c]: [V3; 3]) -> V3 {
    let (ab, ac, ap) = (less(b, a), less(c, a), less(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = less(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if a != b && vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return plus(a, times(ab, d1 / (d1 - d3)));
    }
    let cp = less(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return plus(a, times(ac, d2 / (d2 - d6)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return plus(b, times(less(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))));
    }
    let k = 1.0 / (va + vb + vc);
    plus(plus(a, times(ab, vb * k)), times(ac, vc * k))
}

/// Part of a model, and whether it takes away instead
pub struct Volume {
    pub body: Body,
    pub place: Place,
    pub cuts: bool,
}
struct Sample {
    at: V3,
    normal: V3,
    /// Between 0 and 1, where 1 is seen from everywhere
    seen: f32,
}
/// `Visibility`
pub struct Sight {
    /// In a tree, with None where there is nothing
    nodes: Vec<Option<Sample>>,
    radius: f32,
}
const SAMPLES: usize = 30000;
const FACES: usize = 16000;
const RAYS: usize = 5;
impl Sight {
    pub fn of(volumes: &[Volume], place: &Place) -> Arc<Sight> {
        let key = || {
            let mut k = Maker::new(19);
            let mut put = |p: &Place| p.iter().flatten().for_each(|v| k.word(v.to_bits()));
            put(place);
            volumes.iter().for_each(|v| put(&v.place));
            for v in volumes {
                k.word(v.cuts as u64);
                k.word(v.body.corners.len() as u64);
                v.body.corners.iter().flatten().for_each(|c| k.float(*c));
                v.body.faces.iter().flatten().for_each(|f| k.word(*f as u64));
            }
            k.done()
        };
        let size = |s: &Sight| s.nodes.len() * size_of::<Option<Sample>>();
        memo::known_to_all(key, size, || Sight::new(volumes, place))
    }
    fn new(volumes: &[Volume], place: &Place) -> Sight {
        let (mut all, mut cuts) = (Body::default(), Body::default());
        for v in volumes {
            (if v.cuts { &mut cuts } else { &mut all }).add(&v.body.moved(&v.place));
        }
        all.collapse(FACES);
        cuts.collapse(FACES);
        let first_cut = all.faces.len();
        all.add(&cuts);
        let all = all.moved(place);
        let (points, area) = scatter(&all);
        let faces = Faces::new(all);
        let seen = look(&faces, &points, first_cut);
        let density = SAMPLES as f32 / area;
        // `-logf(0.9f)`
        let wide = 4f32 / (0.105360545f32 * density);
        let radius = (wide as f64 / std::f64::consts::PI).sqrt() as f32;
        let mut nodes = vec![];
        if !points.is_empty() {
            nodes.resize_with((points.len() + 1).next_power_of_two(), || None);
            let mut order: Vec<usize> = (0..points.len()).collect();
            let put = |i: usize| Sample { at: points[i].0, normal: points[i].1, seen: seen[i] };
            plant(&mut nodes, &mut order, 0, 0, &points, &put);
        }
        Sight { nodes, radius }
    }
    /// `calculate_point_visibility`
    pub fn seen(&self, p: V3) -> f32 {
        let most = self.radius as f64 * self.radius as f64;
        let mut open = [(0usize, 0usize); 128];
        let mut count = 1;
        // Seen, weighed, and the weights
        let (mut sum, mut weight, mut some) = (0f32, 0f32, false);
        while count > 0 {
            count -= 1;
            let (k, axis) = open[count];
            let Some(s) = self.nodes.get(k).and_then(Option::as_ref) else { continue };
            let d = less(p, s.at);
            if d.iter().fold(0.0, |a, v| a + *v as f64 * *v as f64) < most {
                let mut w = self.radius - dot(d, s.normal).abs();
                w += self.radius - dot(d, d).sqrt();
                sum += w * s.seen;
                weight += w;
                some = true;
            }
            let across = d[axis];
            let both = across as f64 * (across as f64) < most + 1e-4;
            let next = (axis + 1) % 3;
            if both || across > 0.0 {
                open[count] = (k * 2 + 2, next);
                count += 1;
            }
            if both || across.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                open[count] = (k * 2 + 1, next);
                count += 1;
            }
        }
        if some {
            sum / weight
        } else {
            1.0
        }
    }
}
fn plant(
    nodes: &mut [Option<Sample>],
    order: &mut [usize],
    at: usize,
    axis: usize,
    points: &[Point],
    put: &impl Fn(usize) -> Sample,
) {
    let Some(last) = order.len().checked_sub(1) else { return };
    let mid = last / 2;
    split(order, mid, |i| points[*i].0[axis]);
    nodes[at] = Some(put(order[mid]));
    let next = (axis + 1) % 3;
    plant(nodes, &mut order[..mid], at * 2 + 1, next, points, put);
    plant(nodes, &mut order[mid + 1..], at * 2 + 2, next, points, put);
}
/// Where it is, which way it looks, and on which face
type Point = (V3, V3, usize);
/// `sample_its_uniform_parallel`: points all over a body, and its area
fn scatter(b: &Body) -> (Vec<Point>, f32) {
    let areas = par::map(b.faces.len(), |f| {
        let [x, y, z] = b.face(f);
        let v = cross(less(y, x), less(z, x));
        0.5 * dot(v, v).sqrt() as f64
    });
    let mut area = 0f32;
    let mut sums: Vec<(f64, usize)> = vec![];
    for (f, a) in areas.into_iter().enumerate() {
        area = (area as f64 + a) as f32;
        match sums.last_mut().filter(|s| s.0 == area as f64) {
            Some(s) => s.1 = f,
            None => sums.push((area as f64, f)),
        }
    }
    if sums.is_empty() {
        return (vec![], area);
    }
    let mut random = Twister::new(27644437);
    let mut part = || loop {
        let v = random.draw() as f64 / 18446744073709551616.0;
        if v < 1.0 {
            return v;
        }
    };
    let at: Vec<D3> = (0..SAMPLES).map(|_| [part(), part(), part()]).collect();
    let points = par::map(SAMPLES, |i| {
        let [t, u, v] = at[i];
        let t = t * area as f64;
        let f = sums[sums.partition_point(|s| s.0 <= t).min(sums.len() - 1)].1;
        let u = u.sqrt();
        let [x, y, z] = b.face(f);
        let p = plus(times(x, (1.0 - u) as f32), times(y, (u * (1.0 - v)) as f32));
        (plus(p, times(z, (v * u) as f32)), unit(cross(less(y, x), less(z, y))), f)
    });
    (points, area)
}
/// `raycast_visibility`
fn look(faces: &Faces, points: &[Point], first_cut: usize) -> Vec<f32> {
    let step = 1f32 / RAYS as f32;
    let mut rays = vec![];
    for x in 0..RAYS {
        let x = ((x as f32 * step) as f64 + step as f64 / 2.0) as f32;
        for y in 0..RAYS {
            let y = ((y as f32 * step) as f64 + step as f64 / 2.0) as f32;
            // `sample_hemisphere_uniform`
            let a = 2f32 * std::f64::consts::PI as f32 * x;
            let b = 2f32 * (y - y * y).sqrt();
            rays.push([cosf(a) * b, sinf(a) * b, (1f32 - 2f32 * y).abs()]);
        }
    }
    let cuts = first_cut < faces.body.faces.len();
    let less_each = 1f32 / (RAYS * RAYS) as f32;
    par::map(points.len(), |i| {
        let (at, normal, face) = points[i];
        let z = unit(normal);
        let x = if z[0].abs() > 0.99 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let y = unit(cross(z, x));
        let x = cross(y, z);
        let mut seen = 1f32;
        for r in &rays {
            let mut dir = plus(plus(times(x, r[0]), times(y, r[1])), times(z, r[2]));
            let mut from = wide(plus(at, times(normal, 0.01)));
            if !cuts {
                let ray = wide(dir);
                let hit = if ray.iter().all(|v| *v != 0.0) {
                    faces.first_hit(from, ray)
                } else {
                    faces.first_hit_slowly(0, from, ray, f64::INFINITY).map(|h| h.1)
                };
                if hit.is_some_and(|f| dot(faces.body.normal(f), dir) <= 0.0) {
                    seen -= less_each;
                }
                continue;
            }
            if face >= first_cut {
                dir = times(dir, -1.0);
                from = wide(less(at, times(normal, 0.01)));
            }
            let (mut count, mut some) = (0, false);
            faces.all_hits(0, from, wide(dir), &mut |f| {
                let d = dot(faces.body.normal(f), dir);
                let side = (0.0 < d) as i32 - (d < 0.0) as i32;
                count += if f >= first_cut { -side } else { side };
                some = true;
            });
            if some && count == 0 {
                seen -= less_each;
            }
        }
        seen
    })
}
