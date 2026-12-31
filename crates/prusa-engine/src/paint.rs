//! Painted models. The page paints on a picture on which each triangle has a patch of its own. Here the triangles are cut into
//! smaller ones, each of which has one colour: PrusaSlicer's `TriangleSelector`

use crate::slices::{Face, Mesh, V3};

/// Longer lines than this are cut in half, so that patches fit on the picture.
const LONG: f32 = 40.0;
/// The largest picture that every phone can show
const MOST: usize = 4096;
/// Spare dots around each patch, so that rounding never ends up in another one
const PAD: usize = 1;
/// How large a dot is in millimetres, if the model is not too large for that
const FINE: f32 = 0.25;

/// A triangle, or the four that it is cut into
#[derive(Clone, Debug, PartialEq)]
pub enum Cut {
    One(u8),
    Four(Box<[Cut; 4]>),
}
/// What is painted on a model: something for some of its triangles, in their order
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paint(pub Vec<(usize, Cut)>);
impl Paint {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Which colours there are on painted triangles
    pub fn used(&self) -> [bool; 256] {
        fn look(c: &Cut, out: &mut [bool; 256]) {
            match c {
                Cut::One(c) => out[*c as usize] = true,
                Cut::Four(all) => all.iter().for_each(|c| look(c, out)),
            }
        }
        let mut out = [false; 256];
        self.0.iter().for_each(|(_, c)| look(c, &mut out));
        out
    }
    /// As texts for each triangle that is painted, as they are in a project file: digits from the end, four bits each
    pub fn texts(&self) -> impl Iterator<Item = (usize, String)> + '_ {
        fn put(c: &Cut, out: &mut Vec<u8>) {
            match c {
                Cut::One(c) if *c < 3 => out.push(c << 2),
                Cut::One(c) => out.extend([12, c - 3]),
                Cut::Four(all) => {
                    out.push(3);
                    // Its parts come last to first.
                    all.iter().rev().for_each(|c| put(c, out));
                }
            }
        }
        self.0.iter().map(|(i, c)| {
            let mut out = vec![];
            put(c, &mut out);
            (*i, out.iter().rev().map(|d| b"0123456789ABCDEF"[*d as usize & 15] as char).collect())
        })
    }
    /// The opposite, for those that are cut into four only
    pub fn read(texts: impl Iterator<Item = (usize, String)>) -> Paint {
        fn one(s: &mut impl Iterator<Item = u8>) -> Cut {
            let code = s.next().unwrap_or(0);
            if code & 3 == 0 {
                return Cut::One(if code >> 2 < 3 { code >> 2 } else { s.next().unwrap_or(0) + 3 });
            }
            let [d, c, b, a] = std::array::from_fn(|_| one(s));
            Cut::Four(Box::new([a, b, c, d]))
        }
        let digit = |c: char| c.to_digit(16).unwrap_or(0) as u8;
        Paint(texts.map(|(i, s)| (i, one(&mut s.chars().rev().map(digit)))).collect())
    }
}

/// `its_face_neighbors`: which triangle is on the other side of each edge, or -1
fn neighbors(faces: &[Face]) -> Vec<[i32; 3]> {
    let count = faces.iter().flatten().max().map_or(0, |m| *m as usize + 1);
    let mut start = vec![0usize; count + 1];
    faces.iter().flatten().for_each(|v| start[*v as usize + 1] += 1);
    for i in 0..count {
        start[i + 1] += start[i];
    }
    let (mut next, mut at) = (start.clone(), vec![0usize; faces.len() * 3]);
    for (i, f) in faces.iter().enumerate() {
        for v in f {
            at[next[*v as usize]] = i;
            next[*v as usize] += 1;
        }
    }
    let mut out = vec![[-1; 3]; faces.len()];
    for (i, f) in faces.iter().enumerate() {
        for e in 0..3 {
            if out[i][e] != -1 {
                continue;
            }
            let (a, b) = (f[e], f[(e + 1) % 3]);
            for &o in &at[start[a as usize]..start[a as usize + 1]] {
                let Some(k) = faces[o].iter().position(|v| *v == b).filter(|_| o > i) else { continue };
                if faces[o][(k + 1) % 3] == a {
                    out[i][e] = o as i32;
                    out[o][k] = i as i32;
                    break;
                }
            }
        }
    }
    out
}

#[derive(Clone)]
struct Tri {
    corners: Face,
    /// The first of the four that it is cut into
    parts: Option<usize>,
    color: u8,
}
/// `TriangleSelector`
pub struct Painted {
    corners: Vec<V3>,
    faces: Vec<Tri>,
    next: Vec<[i32; 3]>,
}
/// Triangles of their own
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Own {
    pub corners: Vec<V3>,
    pub faces: Vec<Face>,
    pub colors: Vec<u8>,
}
impl Own {
    pub fn mesh(&self) -> Mesh<'_> {
        Mesh { corners: &self.corners, faces: &self.faces, colors: &self.colors }
    }
}
impl Painted {
    pub fn new(corners: &[V3], faces: &[Face], paint: &Paint) -> Painted {
        let one = |f: &Face| Tri { corners: *f, parts: None, color: 0 };
        let mut out =
            Painted { corners: corners.to_vec(), faces: faces.iter().map(one).collect(), next: neighbors(faces) };
        for (i, c) in &paint.0 {
            out.put(*i, out.next[*i], c);
        }
        out
    }
    fn put(&mut self, i: usize, next: [i32; 3], c: &Cut) {
        match c {
            Cut::One(c) => self.faces[i].color = *c,
            Cut::Four(all) => {
                self.cut(i, next);
                for k in (0..4).rev() {
                    let first = self.faces[i].parts.unwrap_or(0);
                    self.put(first + k, self.beside(i, next, k), &all[k]);
                }
            }
        }
    }
    /// `perform_split`. Corners between two others are shared with the neighbours.
    fn cut(&mut self, i: usize, next: [i32; 3]) {
        let [a, b, c] = self.faces[i].corners;
        let ab = self.half_or_new(next[0], b, a);
        let bc = self.half_or_new(next[1], c, b);
        let ca = self.half_or_new(next[2], a, c);
        self.faces[i].parts = Some(self.faces.len());
        for corners in [[a, ab, ca], [ab, b, bc], [bc, c, ca], [ab, bc, ca]] {
            self.faces.push(Tri { corners, parts: None, color: 0 });
        }
    }
    fn half_or_new(&mut self, i: i32, a: i32, b: i32) -> i32 {
        let half = self.half(i, a, b);
        if half != -1 {
            return half;
        }
        let (p, q) = (self.corners[a as usize], self.corners[b as usize]);
        self.corners.push(std::array::from_fn(|k| 0.5 * (p[k] + q[k])));
        self.corners.len() as i32 - 1
    }
    /// Which edge of a triangle that is cut begins there, and the first of its parts
    fn edge(&self, i: i32, from: i32) -> Option<(usize, usize)> {
        let t = self.faces.get(usize::try_from(i).ok()?)?;
        Some((t.corners[..2].iter().position(|c| *c == from).unwrap_or(2), t.parts?))
    }
    /// `triangle_midpoint`: the corner in the middle of an edge that is cut, or -1
    fn half(&self, i: i32, from: i32, _to: i32) -> i32 {
        self.edge(i, from).map_or(-1, |(e, first)| self.faces[first + e].corners[[1, 2, 2][e]])
    }
    /// `neighbor_child`: the first or second part along an edge
    fn part(&self, i: i32, from: i32, second: bool) -> i32 {
        self.edge(i, from).map_or(-1, |(e, first)| (first + (e + second as usize) % 3) as i32)
    }
    /// `child_neighbors`: what is beside a part of a triangle
    fn beside(&self, i: usize, next: [i32; 3], k: usize) -> [i32; 3] {
        let [a, b, c] = self.faces[i].corners;
        let first = self.faces[i].parts.unwrap_or(0) as i32;
        let of = |e: usize, second: bool| self.part(next[e], [b, c, a][e], second);
        match k {
            0 => [of(0, true), first + 3, of(2, false)],
            1 => [of(0, false), of(1, true), first + 3],
            2 => [of(1, false), of(2, true), first + 3],
            _ => [first + 1, first + 2, first],
        }
    }
    /// `get_facets`: the triangles of a colour
    pub fn some(&self, color: u8) -> Own {
        let mut out = Own::default();
        let mut map = vec![-1; self.corners.len()];
        for t in self.faces.iter().filter(|t| t.parts.is_none() && t.color == color) {
            out.faces.push(t.corners.map(|c| {
                let to = &mut map[c as usize];
                if *to == -1 {
                    *to = out.corners.len() as i32;
                    out.corners.push(self.corners[c as usize]);
                }
                *to
            }));
        }
        out
    }
    /// `get_facets_strict`: those of a colour, or all, cut further wherever a neighbour has a corner on an edge
    pub fn strict(&self, color: Option<u8>) -> Own {
        let mut out = Own::default();
        let mut used = vec![false; self.corners.len()];
        self.faces.iter().flat_map(|t| t.corners).for_each(|c| used[c as usize] = true);
        for (i, next) in self.next.iter().enumerate() {
            self.walk(i, *next, color, &mut out);
        }
        let mut map = vec![-1; self.corners.len()];
        for (c, to) in self.corners.iter().zip(&mut map).zip(&used).filter(|(_, u)| **u).map(|(p, _)| p) {
            *to = out.corners.len() as i32;
            out.corners.push(*c);
        }
        out.faces.iter_mut().flatten().for_each(|c| *c = map[*c as usize]);
        if color.is_some() {
            out.colors.clear();
        }
        out
    }
    fn walk(&self, i: usize, next: [i32; 3], color: Option<u8>, out: &mut Own) {
        let t = &self.faces[i];
        if let Some(first) = t.parts {
            (0..4).for_each(|k| self.walk(first + k, self.beside(i, next, k), color, out));
        } else if color.is_none_or(|c| c == t.color) {
            self.joined(t.corners, next, t.color, out);
        }
    }
    /// `get_facets_split_by_tjoints`
    fn joined(&self, v: Face, next: [i32; 3], color: u8, out: &mut Own) {
        let m: [i32; 3] = std::array::from_fn(|e| self.half(next[e], v[(e + 1) % 3], v[e]));
        let part = |e: usize, second: bool| self.part(next[e], v[(e + 1) % 3], second);
        let mut go = |v: Face, next: [i32; 3]| self.joined(v, next, color, out);
        match m.iter().filter(|m| **m != -1).count() {
            0 => {
                out.faces.push(v);
                out.colors.push(color);
            }
            1 => {
                let j = m.iter().position(|m| *m != -1).unwrap_or(0);
                let (i, k) = ((j + 2) % 3, (j + 1) % 3);
                go([v[i], v[j], m[j]], [next[i], part(j, true), -1]);
                go([m[j], v[k], v[i]], [part(j, false), next[k], -1]);
            }
            2 => {
                let j = m.iter().position(|m| *m == -1).unwrap_or(0);
                let (i, k) = ((j + 2) % 3, (j + 1) % 3);
                go([v[i], m[i], m[k]], [part(i, true), -1, part(k, false)]);
                go([m[i], v[j], m[k]], [part(i, false), -1, -1]);
                go([v[j], v[k], m[k]], [next[j], part(k, true), -1]);
            }
            _ => {
                go([v[0], m[0], m[2]], [part(0, true), -1, part(2, false)]);
                go([m[0], v[1], m[1]], [part(0, false), part(1, true), -1]);
                go([m[1], v[2], m[2]], [part(1, false), part(2, true), -1]);
                out.faces.push(m);
                out.colors.push(color);
            }
        }
    }
}

type Spot = [f32; 2];
/// What is painted on, and where each corner of each triangle is on it, from 0 to 1
#[derive(Clone, Default)]
pub struct Picture {
    pub at: Vec<Spot>,
    pub width: usize,
    pub height: usize,
    /// A byte for each dot. Bits 0 and 1 are for the seam and 2 and 3 for supports, 1 for wanted and 2 for unwanted; the
    /// others are one more than the number of the nozzle, or 0 for that of the model.
    pub dots: Vec<u8>,
}
fn minus(a: V3, b: V3) -> V3 {
    std::array::from_fn(|k| a[k] - b[k])
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn far(a: V3, b: V3) -> f32 {
    dot(minus(a, b), minus(a, b)).sqrt()
}
fn first_most(d: [f32; 3]) -> usize {
    let k = (d[1] > d[0]) as usize;
    if d[2] > d[k] {
        2
    } else {
        k
    }
}
fn longest(t: &[V3; 3]) -> usize {
    first_most([far(t[0], t[1]), far(t[1], t[2]), far(t[2], t[0])])
}
/// Triangles with no long lines in them, and a picture that has room for each. The triangles are the corners, three each.
pub fn paintable(all: impl DoubleEndedIterator<Item = [V3; 3]>) -> Result<(Vec<V3>, Picture), String> {
    let mut todo: Vec<[V3; 3]> = all.rev().collect();
    let mut all = vec![];
    while let Some(t) = todo.pop() {
        // The longest line first, or else flat triangles would never end. Those that share a line cut it at the same spot.
        let k = longest(&t);
        let [a, b, c] = [t[k], t[(k + 1) % 3], t[(k + 2) % 3]];
        if far(a, b) <= LONG || all.len() + todo.len() > 10_000_000 {
            all.push(t);
            continue;
        }
        let m = std::array::from_fn(|i| (a[i] + b[i]) * 0.5);
        todo.extend([[m, b, c], [a, m, c]]);
    }
    struct Flat {
        k: usize,
        base: f32,
        along: f32,
        up: f32,
    }
    let flat: Vec<Flat> = all
        .iter()
        .map(|t| {
            let k = longest(t);
            let [a, b, c] = [t[k], t[(k + 1) % 3], t[(k + 2) % 3]];
            let base = far(a, b);
            if base == 0.0 {
                return Flat { k, base, along: 0.0, up: 0.0 };
            }
            let along = dot(minus(b, a), minus(c, a)) / base;
            let up = (dot(minus(c, a), minus(c, a)) - along * along).max(0.0).sqrt();
            Flat { k, base, along: along.clamp(0.0, base), up }
        })
        .collect();
    let mut size_of_dot = FINE;
    let mut out = Picture::default();
    while out.dots.is_empty() {
        let d = size_of_dot;
        size_of_dot *= 1.4;
        if d > 1000.0 {
            return Err("This model has too many triangles to paint it.".into());
        }
        let size = |v: f32| (v / d).ceil() as usize + 1 + 2 * PAD;
        let area: usize = flat.iter().map(|f| size(f.base) * size(f.up)).sum();
        let mut width = 256;
        while width < MOST && width * width <= area {
            width *= 2;
        }
        if flat.iter().any(|f| size(f.base) > width) {
            continue;
        }
        let mut order: Vec<usize> = (0..flat.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(size(flat[*i].up)));
        let (mut x, mut y, mut high) = (0, 0, 0);
        let mut at = vec![(0, 0); flat.len()];
        for i in order {
            let (w, h) = (size(flat[i].base), size(flat[i].up));
            if x + w > width {
                (x, y, high) = (0, y + high, 0);
            }
            at[i] = (x, y);
            x += w;
            high = high.max(h);
        }
        let height = (y + high).max(1);
        if height > MOST {
            continue;
        }
        out = Picture { at: vec![[0.0; 2]; all.len() * 3], width, height, dots: vec![0; width * height] };
        for (i, f) in flat.iter().enumerate() {
            let on = |from: usize, v: f32, all: usize| ((from + PAD) as f32 + 0.5 + v / d) / all as f32;
            let spot = |u: f32, v: f32| [on(at[i].0, u, width), on(at[i].1, v, height)];
            for (k, s) in [spot(0.0, 0.0), spot(f.base, 0.0), spot(f.along, f.up)].into_iter().enumerate() {
                out.at[i * 3 + (f.k + k) % 3] = s;
            }
        }
    }
    Ok((all.into_iter().flatten().collect(), out))
}

/// Cuts a triangle for as long as there are several colours in it.
struct Cutter<'a> {
    p: &'a Picture,
    to: [u8; 256],
}
impl Cutter<'_> {
    fn at(&self, x: f32, y: f32) -> u8 {
        let u = x.clamp(0.0, (self.p.width - 1) as f32) as usize;
        let v = y.clamp(0.0, (self.p.height - 1) as f32) as usize;
        self.to[self.p.dots[v * self.p.width + u] as usize]
    }
    /// Its colour, and whether all dots in it have that
    fn one(&self, t: &[Spot; 3]) -> (u8, bool) {
        let range = |k: usize| {
            let (mut low, mut high) = (t[0][k], t[0][k]);
            for s in &t[1..] {
                low = if s[k] < low { s[k] } else { low };
                high = if s[k] < high { high } else { s[k] };
            }
            (low, high)
        };
        let ((x0, x1), (y0, y1)) = (range(0), range(1));
        let side = |a: Spot, b: Spot, x: f32, y: f32| (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
        let turn = if side(t[0], t[1], t[2][0], t[2][1]) < 0.0 { -1.0 } else { 1.0 };
        let color = self.at((t[0][0] + t[1][0] + t[2][0]) / 3.0, (t[0][1] + t[1][1] + t[2][1]) / 3.0);
        let mut y = y0.floor() + 0.5;
        while y <= y1 {
            let mut x = x0.floor() + 0.5;
            while x <= x1 {
                let inside = (0..3).all(|k| side(t[k], t[(k + 1) % 3], x, y) * turn >= 0.0);
                if inside && self.at(x, y) != color {
                    return (color, false);
                }
                x += 1.0;
            }
            y += 1.0;
        }
        (color, true)
    }
    fn cut(&self, t: [Spot; 3], deep: usize) -> Cut {
        let length = |a: Spot, b: Spot| (a[0] - b[0]).hypot(a[1] - b[1]);
        let d = [length(t[0], t[1]), length(t[1], t[2]), length(t[2], t[0])];
        let (color, one) = self.one(&t);
        if one || d[first_most(d)] < 1.5 || deep == 9 {
            return Cut::One(color);
        }
        let mid = |a: Spot, b: Spot| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let [a, b, c] = [mid(t[0], t[1]), mid(t[1], t[2]), mid(t[2], t[0])];
        let parts = [[t[0], a, c], [a, t[1], b], [b, t[2], c], [a, b, c]];
        Cut::Four(Box::new(parts.map(|t| self.cut(t, deep + 1))))
    }
}
/// What is on the picture as paint on the triangles: for supports, the seam, and nozzles. `own`: that of the model, from 0
pub fn painted(p: &Picture, own: usize, nozzles: usize) -> [Paint; 3] {
    let used = p.dots.iter().fold(0, |a, d| a | d);
    let wanted = |v: u8| if v == 3 { 0 } else { v };
    std::array::from_fn(|what| {
        let there = match what {
            0 => used & 12 != 0,
            1 => used & 3 != 0,
            _ => used >> 4 != 0 && nozzles > 1,
        };
        if !there {
            return Paint::default();
        }
        // A nozzle's colour is its number, from 1.
        let nozzle = |d: usize| if d == 0 || d == own + 1 { 0 } else { d.min(nozzles) as u8 };
        let to = std::array::from_fn(|d| match what {
            0 => wanted(d as u8 >> 2 & 3),
            1 => wanted(d as u8 & 3),
            _ => nozzle(d >> 4),
        });
        let c = Cutter { p, to };
        let mut out = vec![];
        for (i, t) in p.at.chunks_exact(3).enumerate() {
            let spot = |s: Spot| [s[0] * p.width as f32, s[1] * p.height as f32];
            let cut = c.cut([spot(t[0]), spot(t[1]), spot(t[2])], 0);
            if cut != Cut::One(0) {
                out.push((i, cut));
            }
        }
        Paint(out)
    })
}
