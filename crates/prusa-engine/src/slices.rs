//! From a mesh to the outlines of its layers: PrusaSlicer's `TriangleMeshSlicer`.
//!
//! The original has its threads add lines to the layers as they come. Here, as in the C++ before it, they come in the order of
//! the triangles.

use crate::clipper::{self, Fill, Pt};
use crate::geo::whole32;
use crate::ops::{area, Islands};
use crate::par;
use crate::walls::{Shape, Tools};
use boostvoronoi::utils::sort::sort;
use std::cell::RefCell;
use std::collections::HashMap;

pub type V3 = [f32; 3];
pub type Face = [i32; 3];
/// Rows of a turn and size with a shift
pub type Place = [[f64; 4]; 3];

const SCALE: f64 = 0.000001;
const UP: f64 = 1.0 / SCALE;

#[derive(Clone, Copy)]
pub struct Mesh<'a> {
    pub corners: &'a [V3],
    pub faces: &'a [Face],
    /// One for each face, or none
    pub colors: &'a [u8],
}

/// Not all of it, but enough to tell it from another one
impl std::fmt::Debug for Mesh<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(0x0100_0000_01b3).rotate_left(23);
        let corners = self.corners.iter().flatten().fold(1, |h, v| mix(h, (v + 0.0).to_bits() as u64));
        let faces = self.faces.iter().flatten().fold(1, |h, v| mix(h, *v as u64));
        let colors = self.colors.iter().fold(1, |h, v| mix(h, *v as u64));
        let counts = [self.corners.len(), self.faces.len(), self.colors.len()];
        write!(f, "{counts:?} {corners:x} {faces:x} {colors:x}")
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C)]
pub enum Mode {
    Regular,
    EvenOdd,
    Positive,
    PositiveLargest,
}

/// `MeshSlicingParamsEx`. Lengths are in millimetres.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Settings {
    pub place: Place,
    pub mode: Mode,
    /// For the first layers, as many as `below`
    pub mode_below: Mode,
    pub below: usize,
    pub closing: f32,
    pub extra: f32,
    pub resolution: f64,
}

/// A layer: outlines, or islands with holes in them
#[derive(Default, Debug, PartialEq)]
pub struct Layer {
    pub islands: Islands,
    /// Of each line, if the mesh has colours
    pub colors: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Kind {
    #[default]
    General,
    Top,
    Bottom,
    TopBottom,
    Slab,
}

/// Where a triangle meets a layer. Its ends are at a corner of the mesh or on an edge, and the other one of the two is -1.
#[derive(Clone, Copy, Debug)]
struct Cut {
    a: Pt,
    b: Pt,
    a_corner: i32,
    b_corner: i32,
    a_edge: i32,
    b_edge: i32,
    kind: Kind,
    color: u8,
    done: bool,
}
impl Default for Cut {
    fn default() -> Cut {
        let (p, none) = (Pt::default(), -1);
        let kind = Kind::General;
        Cut { a: p, b: p, a_corner: none, b_corner: none, a_edge: none, b_edge: none, kind, color: 0, done: false }
    }
}
impl Cut {
    fn turned(self) -> Cut {
        let Cut { a, b, a_corner, b_corner, a_edge, b_edge, .. } = self;
        Cut { a: b, b: a, a_corner: b_corner, b_corner: a_corner, a_edge: b_edge, b_edge: a_edge, ..self }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    No,
    Slicing,
    Cutting,
}

fn round(v: V3) -> Pt {
    Pt::new(whole32((v[0] + 0.5).floor() as f64), whole32((v[1] + 0.5).floor() as f64))
}
fn cut_off(v: V3) -> Pt {
    Pt::new(whole32(v[0] as f64), whole32(v[1] as f64))
}

/// `slice_facet`
fn slice_face(z: f32, v: &[V3; 3], ids: Face, edges: Face, lowest: usize, color: u8, out: &mut Cut) -> Found {
    // Point, corner and edge
    let mut points = [(Pt::default(), -1i32, -1i32); 3];
    let mut n = 0;
    let mut on_layer = usize::MAX;
    for j in 0..3 {
        let k = (lowest + j) % 3;
        let l = (k + 1) % 3;
        let (mut a, mut b) = (&v[k], &v[l]);
        let (mut a_id, mut b_id) = (ids[k], ids[l]);
        if a[2] == z && b[2] == z {
            let below = v.iter().any(|v| v[2] < z);
            let ends = if below {
                out.kind = Kind::Top;
                (*b, *a, b_id, a_id)
            } else {
                out.kind = Kind::Bottom;
                (*a, *b, a_id, b_id)
            };
            (out.a, out.b, out.a_corner, out.b_corner) = (round(ends.0), round(ends.1), ends.2, ends.3);
            out.color = color;
            return if below { Found::Slicing } else { Found::Cutting };
        }
        if a[2] == z || b[2] == z {
            let (v, id) = if a[2] == z { (a, a_id) } else { (b, b_id) };
            if on_layer == usize::MAX || points[on_layer].1 != id {
                on_layer = n;
                points[n] = (round(*v), id, points[n].2);
                n += 1;
            }
        } else if (a[2] < z && b[2] > z) || (b[2] < z && a[2] > z) {
            if a_id > b_id {
                std::mem::swap(&mut a_id, &mut b_id);
                std::mem::swap(&mut a, &mut b);
            }
            let t = (z as f64 - a[2] as f64) / (b[2] as f64 - a[2] as f64);
            let at = |k: usize| whole32((a[k] as f64 * (1.0 - t) + b[k] as f64 * t + 0.5 + 0.5).floor());
            let p = if t <= 0.0 {
                round(*a)
            } else if t >= 1.0 {
                round(*b)
            } else {
                Pt::new(at(0), at(1))
            };
            points[n] = (p, points[n].1, edges[k]);
            n += 1;
        }
    }
    if n != 2 {
        return Found::No;
    }
    let [b, a, _] = points;
    *out = Cut {
        a: a.0,
        b: b.0,
        a_corner: a.1,
        b_corner: b.1,
        a_edge: a.2,
        b_edge: b.2,
        kind: Kind::General,
        color,
        done: false,
    };
    Found::Slicing
}

/// `its_face_edge_ids`: for each side of each face a number, which is the same for the side of its neighbour
fn edge_ids(faces: &[Face], wanted: impl Fn(usize) -> bool) -> Vec<Face> {
    /// The corners, the lower first, the face, and which side of it from 1 on, below 0 if it goes from the higher corner
    type Side = (i32, i32, i32, i32);
    let same = |a: &Side, b: &Side| (a.0, a.1) == (b.0, b.1);
    let mut sides: Vec<Side> = Vec::with_capacity(faces.len() * 3);
    for (i, f) in faces.iter().enumerate().filter(|f| wanted(f.0)) {
        for k in 0..3 {
            let (a, b, n) = (f[k], f[(k + 1) % 3], k as i32 + 1);
            sides.push(if a > b { (b, a, i as i32, -n) } else { (a, b, i as i32, n) });
        }
    }
    // With no more than two faces at a side it does not matter which comes first.
    let mut sorted = sides.clone();
    sorted.sort_unstable();
    if sorted.windows(3).any(|w| same(&w[0], &w[2])) {
        sort(&mut sides, |a, b| (a.0, a.1) < (b.0, b.1));
    } else {
        sides = sorted;
    }
    let mut out = vec![[-1; 3]; faces.len()];
    let mut count = 0;
    for i in 0..sides.len() {
        let s = sides[i];
        if s.2 == -1 {
            continue;
        }
        let near = || (i + 1..sides.len()).take_while(|&j| same(&s, &sides[j])).filter(|&j| sides[j].2 != -1);
        let other = near().find(|&j| (s.3 < 0) != (sides[j].3 < 0)).or_else(|| near().next());
        out[s.2 as usize][s.3.unsigned_abs() as usize - 1] = count;
        if let Some(j) = other {
            let o = sides[j];
            out[o.2 as usize][o.3.unsigned_abs() as usize - 1] = count;
            sides[j].2 = -1;
        }
        count += 1;
    }
    out
}

/// `create_face_neighbors_index`: the face at each side, or -1
fn neighbors(corners: usize, faces: &[Face]) -> Vec<Face> {
    let mut start = vec![0usize; corners + 1];
    faces.iter().flatten().for_each(|&c| start[c as usize + 1] += 1);
    (1..start.len()).for_each(|i| start[i] += start[i - 1]);
    let mut at = start.clone();
    let mut around = vec![0u32; start[corners]];
    for (i, f) in faces.iter().enumerate() {
        for &c in f {
            around[at[c as usize]] = i as u32;
            at[c as usize] += 1;
        }
    }
    let mut out = vec![[-1; 3]; faces.len()];
    for (i, f) in faces.iter().enumerate() {
        for k in 0..3 {
            if out[i][k] != -1 {
                continue;
            }
            let (a, b) = (f[k], f[(k + 1) % 3]);
            for &o in &around[start[a as usize]..start[a as usize + 1]] {
                let o = o as usize;
                let g = faces[o];
                if o <= i {
                    continue;
                }
                let Some(n) = g.iter().position(|&c| c == b) else { continue };
                if a != g[(n + 1) % 3] {
                    continue;
                }
                out[i][k] = o as i32;
                out[o][n] = i as i32;
                break;
            }
        }
    }
    out
}

/// The other `its_face_edge_ids`, which numbers the sides without a neighbour too, and how many numbers there are
fn edge_ids_of(faces: &[Face], near: &[Face]) -> (Vec<Face>, i32) {
    let mut out = vec![[0; 3]; faces.len()];
    let mut count = 0;
    let side = |f: Face, a: i32, b: i32| (0..3).find(|&k| f[k] == a && f[(k + 1) % 3] == b);
    for i in 0..faces.len() {
        for j in 0..3 {
            let n = near[i][j];
            if n > i as i32 {
                let (a, b) = (faces[i][j], faces[i][(j + 1) % 3]);
                let g = faces[n as usize];
                out[i][j] = count;
                if let Some(k) = side(g, b, a).or_else(|| side(g, a, b)) {
                    out[n as usize][k] = count;
                }
                count += 1;
            } else if n == -1 {
                out[i][j] = count;
                count += 1;
            }
        }
    }
    (out, count)
}

fn plain(place: &Place) -> bool {
    (0..3).all(|r| (0..4).all(|c| place[r][c] == if r == c { 1.0 } else { 0.0 }))
}
/// Turns, moves and scales a corner. Heights stay in millimetres. The order of the sums is that of Eigen.
fn mover(place: &Place) -> impl Fn(V3) -> V3 + Sync {
    let m: [[f32; 4]; 3] = std::array::from_fn(|r| {
        let s = if r < 2 { UP } else { 1.0 };
        std::array::from_fn(|c| (s * place[r][c]) as f32)
    });
    move |v| std::array::from_fn(|r| m[r][3] + ((m[r][0] * v[0] + m[r][1] * v[1]) + m[r][2] * v[2]))
}
/// `transform_mesh_vertices_for_slicing`
fn moved(corners: &[V3], place: &Place) -> Vec<V3> {
    if plain(place) {
        return corners.iter().map(|v| [v[0] * UP as f32, v[1] * UP as f32, v[2]]).collect();
    }
    corners.iter().copied().map(mover(place)).collect()
}
/// The same for one layer only, where the original does it in another way
fn moved_for_one(corners: &[V3], place: &Place) -> Vec<V3> {
    if plain(place) {
        return corners.iter().map(|v| [v[0] / SCALE as f32, v[1] / SCALE as f32, v[2]]).collect();
    }
    corners.iter().copied().map(mover(place)).collect()
}

fn reach(v: &[V3; 3]) -> (f32, f32) {
    (v[0][2].min(v[1][2].min(v[2][2])), v[0][2].max(v[1][2].max(v[2][2])))
}
fn lowest(v: &[V3; 3], min: f32) -> usize {
    if v[1][2] == min {
        1
    } else if v[2][2] == min {
        2
    } else {
        0
    }
}

const FACES_AT_ONCE: usize = 2048;

/// Has `find` put what it finds in each face into one of `lists` of layers, in the order of the faces.
fn gather(
    faces: usize,
    lists: usize,
    layers: usize,
    find: impl Fn(usize, &mut Vec<(u32, u32, Cut)>) + Sync,
) -> Vec<Vec<Vec<Cut>>> {
    let found = par::map(faces.div_ceil(FACES_AT_ONCE), |i| {
        let mut to = vec![];
        for f in i * FACES_AT_ONCE..faces.min((i + 1) * FACES_AT_ONCE) {
            find(f, &mut to);
        }
        to
    });
    let mut count = vec![vec![0; layers]; lists];
    found.iter().flatten().for_each(|f| count[f.0 as usize][f.1 as usize] += 1);
    let room = |c: &Vec<usize>| c.iter().map(|&n| Vec::with_capacity(n)).collect();
    let mut out: Vec<Vec<Vec<Cut>>> = count.iter().map(room).collect();
    for f in found.iter().flatten() {
        out[f.0 as usize][f.1 as usize].push(f.2);
    }
    out
}

/// `slice_mesh`: what each layer has of the mesh, as outlines
fn outlines(mesh: &Mesh, zs: &[f32], s: &Settings, mode: impl Fn(Mode) -> Mode + Sync) -> Vec<Layer> {
    let edges = edge_ids(mesh.faces, |_| true);
    let corners = if zs.len() <= 1 { moved_for_one } else { moved }(mesh.corners, &s.place);
    let mut lines = gather(mesh.faces.len(), 1, zs.len(), |f, to| {
        let ids = mesh.faces[f];
        let v = ids.map(|i| corners[i as usize]);
        let (min, max) = reach(&v);
        // A flat triangle has nothing to say: another one is at each of its sides.
        if min == max {
            return;
        }
        let from = zs.partition_point(|z| *z < min);
        let color = mesh.colors.get(f).copied().unwrap_or(0);
        for (k, &z) in zs.iter().enumerate().skip(from).take_while(|z| *z.1 <= max) {
            let mut cut = Cut::default();
            if slice_face(z, &v, ids, edges[f], lowest(&v, min), color, &mut cut) == Found::Slicing {
                to.push((0, k as u32, cut));
            }
        }
    });
    let colored = !mesh.colors.is_empty();
    let lines = std::mem::take(&mut lines[0]);
    par::map(zs.len(), |k| loops(&lines[k], colored, mode(if k < s.below { s.mode_below } else { s.mode })))
}

/// `slice_mesh` for one layer
pub fn outlines_at(mesh: &Mesh, z: f32, s: &Settings) -> Layer {
    let height = mover(&s.place);
    let straight = plain(&s.place);
    let side = |v: V3| {
        let h = if straight { v[2] } else { height(v)[2] };
        if h < z {
            -1
        } else {
            (h != z) as i32
        }
    };
    let sides: Vec<i32> = mesh.corners.iter().map(|v| side(*v)).collect();
    let meets: Vec<bool> = mesh
        .faces
        .iter()
        .map(|f| f.map(|i| sides[i as usize]))
        .map(|[a, b, c]| a * b <= 0 || b * c <= 0 || a * c <= 0)
        .collect();
    let edges = edge_ids(mesh.faces, |f| meets[f]);
    let corners = moved_for_one(mesh.corners, &s.place);
    let mut lines = vec![];
    for (f, ids) in mesh.faces.iter().enumerate().filter(|f| meets[f.0]) {
        let v = ids.map(|i| corners[i as usize]);
        let (min, max) = reach(&v);
        let color = mesh.colors.get(f).copied().unwrap_or(0);
        let mut cut = Cut::default();
        if min != max && slice_face(z, &v, *ids, edges[f], lowest(&v, min), color, &mut cut) == Found::Slicing {
            lines.push(cut);
        }
    }
    loops(&lines, !mesh.colors.is_empty(), if 0 < s.below { s.mode_below } else { s.mode })
}

/// `slice_mesh`
pub fn outlines_of(mesh: &Mesh, zs: &[f32], s: &Settings) -> Vec<Layer> {
    outlines(mesh, zs, s, |m| m)
}

/// `slice_mesh_ex`: islands with holes
pub fn islands_of(mesh: &Mesh, zs: &[f32], s: &Settings) -> Vec<Layer> {
    let layers = outlines(mesh, zs, s, |m| if m == Mode::PositiveLargest { Mode::Positive } else { m });
    let resolution = (s.resolution / SCALE) as f32;
    let (closing, extra) = (s.closing as f64, s.extra as f64);
    let (first, then) = if s.closing >= s.extra {
        (closing / SCALE, -((s.closing - s.extra) as f64 / SCALE))
    } else {
        (extra / SCALE, 0.0)
    };
    thread_local!(static TOOLS: RefCell<Tools> = RefCell::default());
    par::map(layers.len(), |k| {
        let mode = if k < s.below { s.mode_below } else { s.mode };
        let fill = match mode {
            Mode::EvenOdd => Fill::EvenOdd,
            Mode::PositiveLargest => Fill::Positive,
            _ => Fill::NonZero,
        };
        let islands = TOOLS.with_borrow_mut(|t| {
            let mut all = t.union_ex(&layers[k].islands.shape, fill);
            if first > 0.0 && then < 0.0 {
                all = t.offset2_ex(&all, first as f32, then as f32);
            } else if first > 0.0 {
                all = t.offset_ex(&all, first as f32);
            } else if then < 0.0 {
                all = t.offset_ex(&all, then as f32);
            }
            if mode == Mode::PositiveLargest {
                all = largest(all);
            }
            if resolution != 0.0 {
                all = t.simplify_ex(&all, resolution as f64);
            }
            all
        });
        Layer { islands, colors: vec![] }
    })
}

/// `keep_largest_contour_only`
fn largest(all: Islands) -> Islands {
    if all.each().count() < 2 {
        return all;
    }
    let mut best = (0.0, None);
    for r in all.each() {
        let a = area(all.shape.get(r.start));
        if a > best.0 {
            best = (a, Some(r));
        }
    }
    let mut out = Islands::default();
    for k in best.1.into_iter().flatten() {
        out.push(all.shape.get(k), all.hole[k]);
    }
    out
}

/// `area` for the points of a line, which only its sign is asked of
fn area_of_line(p: &[Pt]) -> f64 {
    let mut sum = 0.0;
    let mut j = p.len().wrapping_sub(1);
    for i in 0..p.len() {
        let (a, b) = (p[i], p[j]);
        sum += a.x.wrapping_add(b.x) as f64 * a.y.wrapping_sub(b.y) as f64;
        j = i;
    }
    sum
}

/// A line that is still open. Its ends are at a corner or an edge of the mesh.
#[derive(Default, Clone)]
struct Open {
    start: (i32, i32),
    end: (i32, i32),
    points: Vec<Pt>,
    colors: Vec<u8>,
    long: f64,
    done: bool,
}
fn long(p: &[Pt]) -> f64 {
    p.windows(2).fold(0.0, |sum, w| {
        let (x, y) = (w[1].x.wrapping_sub(w[0].x) as f64, w[1].y.wrapping_sub(w[0].y) as f64);
        sum + (x * x + y * y).sqrt()
    })
}

#[derive(Default)]
struct Loops {
    done: Vec<(Vec<Pt>, Vec<u8>)>,
    colored: bool,
}

/// `make_loops` with what the mode asks for
fn loops(lines: &[Cut], colored: bool, mode: Mode) -> Layer {
    let mut all = Loops { done: vec![], colored };
    let mut open = all.chain(lines);
    if !open.is_empty() {
        all.chain_ends(&mut open, false);
        all.chain_ends(&mut open, true);
        all.close_gaps(&mut open, false);
        all.close_gaps(&mut open, true);
    }
    match mode {
        Mode::Positive => {
            for (p, colors) in &mut all.done {
                if clipper::area(p) < 0.0 {
                    p.reverse();
                    colors.reverse();
                }
            }
        }
        Mode::PositiveLargest if !all.done.is_empty() => {
            let mut best = (0.0f64, 0);
            for (i, (p, _)) in all.done.iter().enumerate() {
                let a = area(p);
                if a.abs() > best.0.abs() {
                    best = (a, i);
                }
            }
            let mut one = all.done.swap_remove(best.1);
            if best.0 < 0.0 {
                one.0.reverse();
                one.1.reverse();
            }
            all.done = vec![one];
        }
        _ => {}
    }
    let mut out = Layer::default();
    for (p, c) in &all.done {
        out.islands.push(p, 0);
        out.colors.extend(c);
    }
    out
}

/// Lines by a number that they have, in the order that `std::sort` leaves them in
struct By(Vec<(i32, u32)>);
impl By {
    fn new(lines: &[Cut], key: impl Fn(&Cut) -> i32) -> By {
        let list = || lines.iter().zip(0..).map(|(l, i)| (key(l), i)).filter(|l| l.0 != -1);
        let mut sorted: Vec<(i32, u32)> = list().collect();
        sorted.sort_unstable();
        if sorted.windows(2).any(|w| w[0].0 == w[1].0) {
            sorted = list().collect();
            sort(&mut sorted, |a, b| a.0 < b.0);
        }
        By(sorted)
    }
    /// The first of those with the number `key` that is still there
    fn next(&self, key: i32, lines: &[Cut]) -> Option<usize> {
        let from = self.0.partition_point(|l| l.0 < key);
        let mut same = self.0[from..].iter().take_while(|l| l.0 == key);
        same.find(|l| !lines[l.1 as usize].done).map(|l| l.1 as usize)
    }
}

impl Loops {
    /// `chain_lines_by_triangle_connectivity`. Gives the lines that stay open.
    fn chain(&mut self, lines: &[Cut]) -> Vec<Open> {
        let by_edge = By::new(lines, |l| l.a_edge);
        let by_corner = By::new(lines, |l| l.a_corner);
        let mut lines = lines.to_vec();
        let mut open = vec![];
        for seed in 0..lines.len() {
            if lines[seed].done {
                continue;
            }
            lines[seed].done = true;
            let first = lines[seed];
            let mut points = vec![first.a];
            let mut colors = if self.colored { vec![first.color] } else { vec![] };
            let mut last = first;
            loop {
                let mut next = None;
                if last.b_edge != -1 {
                    next = by_edge.next(last.b_edge, &lines);
                }
                if next.is_none() && last.b_corner != -1 {
                    next = by_corner.next(last.b_corner, &lines);
                }
                let Some(n) = next else { break };
                lines[n].done = true;
                last = lines[n];
                points.push(last.a);
                if self.colored {
                    colors.push(last.color);
                }
            }
            if (first.a_edge != -1 && first.a_edge == last.b_edge)
                || (first.a_corner != -1 && first.a_corner == last.b_corner)
            {
                self.done.push((points, colors));
            } else {
                points.push(last.b);
                let (start, end) = ((first.a_corner, first.a_edge), (last.b_corner, last.b_edge));
                open.push(Open { start, end, long: long(&points), points, colors, done: false });
            }
        }
        open
    }

    /// Those that are left, the longest first
    fn by_length(open: &mut [Open], again: bool) -> Vec<u32> {
        let mut out = vec![];
        for (i, o) in open.iter_mut().enumerate().filter(|o| !o.1.done) {
            if again {
                o.long = long(&o.points);
            }
            out.push(i as u32);
        }
        sort(&mut out, |a, b| open[*a as usize].long > open[*b as usize].long);
        out
    }

    fn finish(&mut self, o: &mut Open, turn: bool) {
        let (mut p, mut c) = (std::mem::take(&mut o.points), std::mem::take(&mut o.colors));
        if turn {
            p.reverse();
            c.reverse();
        }
        self.done.push((p, c));
    }

    /// `chain_open_polylines_exact`: goes on at the same corner or edge. `turned`: also with lines the other way round
    fn chain_ends(&mut self, open: &mut [Open], turned: bool) {
        /// A line, and whether it is its start
        type End = (u32, bool);
        let id = |open: &[Open], e: End| {
            let o = &open[e.0 as usize];
            let (corner, edge) = if e.1 { o.start } else { o.end };
            if corner >= 0 {
                corner
            } else {
                -edge
            }
        };
        let mut ends: Vec<End> = vec![];
        for (i, o) in open.iter().enumerate() {
            if o.start != (-1, -1) {
                ends.push((i as u32, true));
            }
            if turned && o.end != (-1, -1) {
                ends.push((i as u32, false));
            }
        }
        sort(&mut ends, |a, b| id(open, *a) < id(open, *b));
        for i in Loops::by_length(open, false) {
            let me = i as usize;
            if open[me].done {
                continue;
            }
            open[me].done = true;
            loop {
                let end = id(open, (i, false));
                let from = ends.partition_point(|e| id(open, *e) < end);
                let next = ends[from..]
                    .iter()
                    .take_while(|e| id(open, **e) == end)
                    .find(|e| !open[e.0 as usize].done)
                    .copied();
                let Some((other, start)) = next else {
                    open[me].done = false;
                    break;
                };
                let mut o = std::mem::take(&mut open[other as usize]);
                if !start {
                    o.points.reverse();
                    o.colors.reverse();
                }
                open[me].points.extend(&o.points[1..]);
                open[me].colors.extend(&o.colors);
                open[me].long += o.long;
                open[other as usize] = Open { start: o.start, end: o.end, done: true, ..Default::default() };
                if turned {
                    let find = |open: &[Open], e: End| {
                        let n = id(open, e);
                        let from = ends.partition_point(|e| id(open, *e) < n);
                        (from..ends.len()).take_while(|&k| id(open, ends[k]) == n).find(|&k| ends[k] == e)
                    };
                    let (a, b) = (find(open, (i, false)), find(open, (other, !start)));
                    let mine = open[me].end;
                    let far = if start { &mut open[other as usize].end } else { &mut open[other as usize].start };
                    let theirs = std::mem::replace(far, mine);
                    open[me].end = theirs;
                    if let (Some(a), Some(b)) = (a, b) {
                        ends.swap(a, b);
                    }
                }
                let o = &mut open[me];
                if (o.start.1 != -1 && o.start.1 == o.end.1) || (o.start.0 != -1 && o.start.0 == o.end.0) {
                    o.points.pop();
                    if o.points.len() >= 3 {
                        let turn = turned && area_of_line(&o.points) < 0.0;
                        self.finish(o, turn);
                    }
                    o.points.clear();
                    o.colors.clear();
                    break;
                }
            }
        }
    }

    /// `handle_color_at_gap_between_open_polylines`: whether there is a new point in the middle
    fn color_gap(&self, o: &mut Open, to: Pt, color: u8) -> bool {
        let Some(&mine) = o.colors.last().filter(|_| self.colored) else { return false };
        if mine != color {
            let p = o.points[o.points.len() - 1];
            o.points.push(Pt::new(p.x.wrapping_add(to.x) / 2, p.y.wrapping_add(to.y) / 2));
            o.colors.push(mine);
        }
        o.colors.push(color);
        mine != color
    }

    /// `chain_open_polylines_close_gaps`: goes on where another end is not far
    fn close_gaps(&mut self, open: &mut [Open], turned: bool) {
        let most = whole32(2.0 / SCALE);
        let list = Loops::by_length(open, true);
        let mut near = Near::new(most);
        for &i in &list {
            near.insert(open, (i, true));
            if turned {
                near.insert(open, (i, false));
            }
        }
        for i in list {
            let me = i as usize;
            if open[me].done {
                continue;
            }
            if turned {
                near.erase(open, (i, false));
            }
            open[me].done = true;
            let mut joined = 1;
            loop {
                let next = near.find(open, open[me].points[open[me].points.len() - 1]);
                let o = &mut open[me];
                let (first, last) = (o.points[0], o.points[o.points.len() - 1]);
                let d = (last.x.wrapping_sub(first.x) as f64, last.y.wrapping_sub(first.y) as f64);
                let d = d.0 * d.0 + d.1 * d.1;
                let mut closed = d < most as f64 * most as f64;
                if next.is_some_and(|n| closed && d < n.1) {
                    closed = d.sqrt() < 0.3 * long(&o.points);
                }
                if closed {
                    o.done = false;
                    near.erase(open, (i, true));
                    let o = &mut open[me];
                    let mut middle = false;
                    if d == 0.0 {
                        o.points.pop();
                    } else if self.colored {
                        middle = self.color_gap(o, first, o.colors[0]);
                    }
                    if o.points.len() >= 3 + middle as usize {
                        let turn = turned && joined > 1 && area_of_line(&o.points) < 0.0;
                        self.finish(o, turn);
                    }
                    o.points.clear();
                    o.colors.clear();
                    o.done = true;
                    break;
                }
                let Some(((other, start), _)) = next else {
                    o.done = false;
                    if turned {
                        near.insert(open, (i, false));
                    }
                    break;
                };
                near.erase(open, (other, true));
                if turned {
                    near.erase(open, (other, false));
                }
                let mut o = std::mem::take(&mut open[other as usize]);
                open[other as usize] = Open { start: o.start, end: o.end, done: true, ..Default::default() };
                if !start {
                    o.points.reverse();
                    o.colors.reverse();
                }
                let me = &mut open[me];
                let same = o.points[0] == last;
                if !same {
                    self.color_gap(me, o.points[0], o.colors.first().copied().unwrap_or(0));
                }
                me.points.extend(&o.points[same as usize..]);
                me.colors.extend(&o.colors);
                joined += 1;
            }
        }
    }
}

/// `ClosestPointInRadiusLookup` for ends of lines
struct Near {
    radius: i32,
    log2: u32,
    cells: HashMap<(i32, i32), Vec<(u32, bool)>>,
}
impl Near {
    fn new(radius: i32) -> Near {
        let mut size = 2 * radius + 4;
        let mut log2 = 0;
        for (most, by) in [(32767, 16), (127, 8), (7, 4), (1, 2)] {
            if size > most {
                size >>= by;
                log2 += by;
            }
        }
        if size > 0 {
            log2 += 1;
        }
        Near { radius, log2, cells: HashMap::new() }
    }
    fn at(open: &[Open], e: (u32, bool)) -> Option<Pt> {
        let o = &open[e.0 as usize];
        if o.done {
            None
        } else if e.1 {
            o.points.first().copied()
        } else {
            o.points.last().copied()
        }
    }
    fn cell(&self, p: Pt) -> (i32, i32) {
        (p.x >> self.log2, p.y >> self.log2)
    }
    fn insert(&mut self, open: &[Open], e: (u32, bool)) {
        if let Some(p) = Near::at(open, e) {
            self.cells.entry(self.cell(p)).or_default().push(e);
        }
    }
    fn erase(&mut self, open: &[Open], e: (u32, bool)) {
        let Some(p) = Near::at(open, e) else { return };
        let cell = self.cell(p);
        if let Some(list) = self.cells.get_mut(&cell) {
            if let Some(k) = list.iter().rposition(|o| *o == e) {
                list.remove(k);
            }
        }
    }
    /// The nearest, and how far it is, squared
    fn find(&self, open: &[Open], p: Pt) -> Option<((u32, bool), f64)> {
        let half = 1 << (self.log2 - 1);
        let (x, y) = self.cell(Pt::new(p.x.wrapping_add(half), p.y.wrapping_add(half)));
        let mut best: Option<((u32, bool), f64)> = None;
        for (x, y) in [(x - 1, y - 1), (x, y - 1), (x - 1, y), (x, y)] {
            // The last one that came is the first in a hash table of GNU's library.
            for &e in self.cells.get(&(x, y)).into_iter().flatten().rev() {
                let Some(q) = Near::at(open, e) else { continue };
                let d = (p.x.wrapping_sub(q.x) as f64, p.y.wrapping_sub(q.y) as f64);
                let d = d.0 * d.0 + d.1 * d.1;
                if best.is_none_or(|b| d < b.1) {
                    best = Some((e, d));
                }
            }
        }
        best.filter(|b| b.1 < self.radius as f64 * self.radius as f64)
    }
}

/// Which way a face looks
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Up,
    Down,
    Vertical,
    Degenerate,
}

/// `slice_mesh_slabs`: what of the faces that look up lies between each layer and the next, and of those that look down between
/// each and the one below. Empty for what is not asked for
pub fn slabs(mesh: &Mesh, zs: &[f32], place: &Place, top: bool, bottom: bool) -> [Vec<Shape>; 2] {
    let corners = moved(mesh.corners, place);
    let [x, y, z] = place;
    // Only its sign counts, and Eigen works it out in this order.
    let turn =
        x[0] * (y[1] * z[2] - y[2] * z[1]) - x[1] * (y[0] * z[2] - y[2] * z[0]) + x[2] * (y[0] * z[1] - y[1] * z[0]);
    let sign = if turn < 0.0 { -1 } else { 1 };
    let ways: Vec<Way> = mesh
        .faces
        .iter()
        .map(|f| {
            let v = f.map(|i| corners[i as usize]);
            let [a, b, c] = v.map(cut_off);
            let sub = |a: Pt, b: Pt| (a.x.wrapping_sub(b.x) as i64, a.y.wrapping_sub(b.y) as i64);
            let (p, q) = (sub(b, a), sub(c, b));
            match (p.0 * q.1 - p.1 * q.0) * sign {
                1.. => Way::Up,
                0 if v[0] == v[1] || v[0] == v[2] || v[1] == v[2] => Way::Degenerate,
                0 => Way::Vertical,
                _ => Way::Down,
            }
        })
        .collect();
    let near = neighbors(corners.len(), mesh.faces);
    let (edges, count) = edge_ids_of(mesh.faces, &near);
    // At the slice and between slices, for those that look up and then for those that look down
    let lines = gather(mesh.faces.len(), 4, zs.len(), |f, to| {
        for (want, way) in [(top, Way::Up), (bottom, Way::Down)] {
            if !want || (ways[f] != way && ways[f] != Way::Degenerate) {
                continue;
            }
            // One that looks the other way is no neighbour.
            let looks = |n: i32| n != -1 && [way, Way::Degenerate].contains(&ways[n as usize]);
            let near = near[f].map(looks);
            let v = mesh.faces[f].map(|i| corners[i as usize]);
            let face = Slab { v: &v, ids: mesh.faces[f], near, edges: edges[f], count, zs, up: way == Way::Up };
            face.slice(&mut |between, layer, cut| {
                to.push((2 * (way == Way::Down) as u32 + between as u32, layer as u32, cut));
            });
        }
    });
    let make = |on: &Vec<Vec<Cut>>, between: &Vec<Vec<Cut>>, up: bool| {
        par::map(zs.len(), |k| {
            let (below, above) = if up { (Some(k), k + 1) } else { (k.checked_sub(1), k) };
            let mut all = vec![];
            if let Some(b) = below {
                all.extend(on[b].iter().filter(|l| l.kind != Kind::Top));
            }
            all.extend(&between[k]);
            for l in on.get(above).into_iter().flatten().filter(|l| l.kind != Kind::Bottom) {
                let mut l = l.turned();
                // The edges of the layer above have numbers of their own.
                for e in [&mut l.a_edge, &mut l.b_edge] {
                    if *e >= 0 {
                        *e += count;
                    }
                }
                all.push(l);
            }
            let mut loops = Loops::default();
            loops.chain(&all);
            let mut out = Shape::default();
            loops.done.iter().for_each(|p| out.push(&p.0));
            out
        })
    };
    let [a, b, c, d] = &lines[..] else { unreachable!() };
    [if top { make(a, b, true) } else { vec![] }, if bottom { make(c, d, false) } else { vec![] }]
}

/// One face for `slabs`
struct Slab<'a> {
    v: &'a [V3; 3],
    ids: Face,
    /// Whether there is a neighbour at each side
    near: [bool; 3],
    edges: Face,
    /// How many edges there are
    count: i32,
    zs: &'a [f32],
    up: bool,
}
impl Slab<'_> {
    /// `slice_facet_with_slabs`. `put(between, layer, line)`
    fn slice(&self, put: &mut impl FnMut(bool, usize, Cut)) {
        let Slab { v, ids, near, edges, count, zs, up } = *self;
        let (min, max) = reach(v);
        let flat = min == max;
        let from = zs.partition_point(|z| *z < min);
        let to = from + zs[from..].partition_point(|z| *z <= max);
        let open = (0..3).filter(|&k| !near[k]);
        let edge = |put: &mut dyn FnMut(bool, usize, Cut), cut: Cut, slab: usize, turn: bool| {
            let cut = Cut { kind: Kind::Slab, ..cut };
            put(true, slab, if turn { cut.turned() } else { cut });
        };
        let whole = |i: usize| {
            let j = (i + 1) % 3;
            Cut { a: cut_off(v[i]), b: cut_off(v[j]), a_corner: ids[i], b_corner: ids[j], ..Default::default() }
        };
        if from == to || flat {
            if flat && from < zs.len() && zs[from] == min {
                // Those that look down belong to the layer above, as `slice_mesh` has it.
                let line = if up { from } else { from + 1 };
                if up || line < zs.len() {
                    for i in open {
                        put(false, line, Cut { kind: if up { Kind::Bottom } else { Kind::Top }, ..whole(i) });
                    }
                }
                return;
            }
            let slab = if up {
                if to == 0 {
                    return;
                }
                to - 1
            } else {
                if from == zs.len() {
                    return;
                }
                from
            };
            for i in open {
                edge(put, whole(i), slab, !up);
            }
            return;
        }
        let low = lowest(v, min);
        let on = |c: &Cut, e: i32| c.a_edge == e || c.b_edge == e;
        let point = |c: &Cut, e: i32| if c.a_edge == e { c.a } else { c.b };
        let mut previous = Cut::default();
        for at in from..to {
            let z = zs[at];
            let mut cut = Cut::default();
            let mut found = slice_face(z, v, ids, edges, low, 0, &mut cut);
            if found != Found::No {
                if matches!(cut.kind, Kind::Top | Kind::Bottom) {
                    // At one of its sides. If that has a neighbour, the line goes in only once.
                    let start = if found == Found::Cutting { cut.a_corner } else { cut.b_corner };
                    let side = if start == ids[0] {
                        0
                    } else if start == ids[1] {
                        1
                    } else {
                        2
                    };
                    if !near[side] {
                        found = Found::Slicing;
                    } else if cut.kind == Kind::Top {
                        cut.kind = Kind::TopBottom;
                    }
                }
                if found == Found::Slicing {
                    if !up {
                        cut = cut.turned();
                    }
                    put(false, at, cut);
                }
            }
            if !up || at != 0 {
                let slab = if up { at - 1 } else { at };
                for i in open.clone() {
                    let (j, e) = ((i + 1) % 3, edges[i]);
                    let rises = v[j][2] > v[i][2];
                    let (here, before) = (on(&cut, e), on(&previous, e));
                    let turn = up != rises;
                    if here && before {
                        let (a, b) = (point(&previous, e), point(&cut, e));
                        edge(put, Cut { a, b, a_edge: e, b_edge: e + count, ..Default::default() }, slab, turn);
                    } else if here {
                        let k = if rises { i } else { j };
                        let (a, b) = (cut_off(v[k]), point(&cut, e));
                        let line = Cut { a, b, a_corner: ids[k], b_edge: e + count, ..Default::default() };
                        edge(put, line, slab, turn);
                    } else if before {
                        let k = if rises { j } else { i };
                        let (a, b) = (point(&previous, e), cut_off(v[k]));
                        let line = Cut { a, b, b_corner: ids[k], a_edge: e, ..Default::default() };
                        edge(put, line, slab, turn);
                    } else if v[i][2] < z || v[j][2] < z {
                        let inside = at == from || v[i][2] > zs[at - 1] || v[j][2] > zs[at - 1];
                        if inside {
                            edge(put, whole(i), slab, !up);
                        }
                    }
                }
            }
            previous = cut;
        }
        if up || to != zs.len() {
            let z = zs[to - 1];
            let slab = if up { to - 1 } else { to };
            for i in open {
                let (j, e) = ((i + 1) % 3, edges[i]);
                if on(&previous, e) {
                    let rises = v[j][2] > v[i][2];
                    let k = if rises { j } else { i };
                    let (a, b) = (point(&previous, e), cut_off(v[k]));
                    let line = Cut { a, b, b_corner: ids[k], a_edge: e, ..Default::default() };
                    edge(put, line, slab, up != rises);
                } else if v[i][2] > z || v[j][2] > z {
                    edge(put, whole(i), slab, !up);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Place = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
    fn settings() -> Settings {
        let mode = Mode::Regular;
        Settings { place: PLAIN, mode, mode_below: mode, below: 0, closing: 0.049, extra: 0.0, resolution: 0.0 }
    }
    /// A box with a well in it that does not go through
    fn well() -> (Vec<V3>, Vec<Face>) {
        let mut corners = vec![];
        for (a, b, z) in [(0.0, 20.0, 0.0), (0.0, 20.0, 10.0), (5.0, 15.0, 10.0), (5.0, 15.0, 4.0)] {
            corners.extend([[a, a, z], [b, a, z], [b, b, z], [a, b, z]]);
        }
        let mut faces = vec![[0, 2, 1], [0, 3, 2], [12, 13, 14], [12, 14, 15]];
        for ring in 0..3 {
            for k in 0..4 {
                let (a, b) = (4 * ring + k, 4 * ring + (k + 1) % 4);
                faces.extend([[a, b, b + 4], [a, b + 4, a + 4]]);
            }
        }
        (corners, faces)
    }

    #[test]
    fn hole() {
        let (corners, faces) = well();
        let mesh = Mesh { corners: &corners, faces: &faces, colors: &[] };
        let layers = islands_of(&mesh, &[0.1, 5.0, 9.9, 11.0], &settings());
        let holes: Vec<&[u8]> = layers.iter().map(|l| &l.islands.hole[..]).collect();
        assert_eq!(holes, [&[0][..], &[0, 1], &[0, 1], &[]]);
        let sum = |l: &Layer| l.islands.shape.iter().map(area).sum::<f64>() / 1e12;
        assert!((sum(&layers[0]) - 400.0).abs() < 1e-6 && (sum(&layers[1]) - 300.0).abs() < 1e-6);
    }

    #[test]
    fn open_mesh() {
        // Without one of its sides, the outline is closed where the gap is not too wide.
        let (mut corners, mut faces) = well();
        corners.iter_mut().for_each(|c| c[0] *= 0.05);
        faces.truncate(12);
        faces.drain(4..6);
        let mesh = Mesh { corners: &corners, faces: &faces, colors: &[] };
        let layers = outlines_of(&mesh, &[5.0], &settings());
        assert_eq!(layers[0].islands.shape.ends.len(), 1);
    }

    #[test]
    fn tops_and_bottoms() {
        let (corners, faces) = well();
        let mesh = Mesh { corners: &corners, faces: &faces, colors: &[] };
        let zs: Vec<f32> = (0..12).map(|k| k as f32 + 0.5).collect();
        let [top, bottom] = slabs(&mesh, &zs, &PLAIN, true, true);
        let areas = |s: &Vec<Shape>| -> Vec<(usize, i64)> {
            let sum = |s: &Shape| (s.iter().map(area).sum::<f64>() / 1e12).round() as i64;
            s.iter().map(sum).enumerate().filter(|a| a.1 != 0).collect()
        };
        assert_eq!(areas(&top), [(3, 100), (9, 300)]);
        assert_eq!(areas(&bottom), [(0, 400)]);
    }
}
