//! What is on a bed: shapes, where they are, what is painted on them, and their own settings. PrusaSlicer's `Model`

use std::sync::Arc;

use crate::mixed::Mixed;
use crate::object::Kind;
use crate::options::Settings;
use crate::paint::Paint;
use crate::slices::{Face, Mesh, Place, V3};
use crate::whole::Code;

pub const HERE: Place = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

fn sum(a: f64, b: f64, c: f64) -> f64 {
    a + b + c
}
/// One move after another
pub fn after(a: &Place, b: &Place) -> Place {
    std::array::from_fn(|r| {
        let of = |k: usize| sum(a[r][0] * b[0][k], a[r][1] * b[1][k], a[r][2] * b[2][k]);
        [of(0), of(1), of(2), of(3) + a[r][3]]
    })
}
/// The move that takes it back
pub fn back(p: &Place) -> Place {
    let part = |i: usize, j: usize| {
        let (a, b, c, d) = ((i + 1) % 3, (i + 2) % 3, (j + 1) % 3, (j + 2) % 3);
        p[a][c] * p[b][d] - p[a][d] * p[b][c]
    };
    let first = [part(0, 0), part(1, 0), part(2, 0)];
    let by = 1.0 / sum(first[0] * p[0][0], first[1] * p[1][0], first[2] * p[2][0]);
    std::array::from_fn(|r| {
        let of = |k: usize| part(k, r) * by;
        let [a, b, c] = [of(0), of(1), of(2)];
        [a, b, c, sum(-a * p[0][3], -b * p[1][3], -c * p[2][3])]
    })
}
pub fn put(p: &Place, c: V3) -> [f64; 3] {
    let c = c.map(|v| v as f64);
    std::array::from_fn(|r| p[r][3] + sum(p[r][0] * c[0], p[r][1] * c[1], p[r][2] * c[2]))
}
/// The same with less exact numbers
pub fn put_near(p: &[[f32; 4]; 3], c: V3) -> V3 {
    std::array::from_fn(|r| p[r][3] + (p[r][0] * c[0] + p[r][1] * c[1] + p[r][2] * c[2]))
}
pub fn near(p: &Place) -> [[f32; 4]; 3] {
    p.map(|r| r.map(|v| v as f32))
}
/// `Transformation::get_scaling_factor`: how much larger it makes things along each axis. Takes the move apart as Eigen's
/// `JacobiSVD` does.
pub fn sizes(p: &Place) -> [f64; 3] {
    type M = [[f64; 3]; 3];
    const ONE: M = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    // For the columns, or with the matrix on its side for the rows
    fn turn(m: &mut M, a: usize, b: usize, (c, s): (f64, f64)) {
        for r in m {
            let (x, y) = (r[a], r[b]);
            r[a] = c * x + s * y;
            r[b] = -s * x + c * y;
        }
    }
    let flip = |m: &M| -> M { std::array::from_fn(|r| std::array::from_fn(|c| m[c][r])) };
    let most = p.iter().flat_map(|r| &r[..3]).fold(0.0, |m: f64, v| m.max(v.abs()));
    let by = if most == 0.0 { 1.0 } else { most };
    let mut m: M = std::array::from_fn(|r| std::array::from_fn(|c| p[r][c] / by));
    let (mut left, mut right) = (ONE, ONE);
    let mut large = (0..3).map(|k| m[k][k].abs()).fold(0.0, f64::max);
    let mut done = false;
    while !done {
        done = true;
        for (a, b) in [(1, 0), (2, 0), (2, 1)] {
            let least = f64::MIN_POSITIVE.max(2.0 * f64::EPSILON * large);
            if !(m[a][b].abs() > least || m[b][a].abs() > least) {
                continue;
            }
            done = false;
            // `real_2x2_jacobi_svd`
            let (t, d) = (m[a][a] + m[b][b], m[b][a] - m[a][b]);
            let (c, s) = if d.abs() < f64::MIN_POSITIVE {
                (1.0, 0.0)
            } else {
                let u = t / d;
                let l = (1.0 + u * u).sqrt();
                (u / l, 1.0 / l)
            };
            let x = c * m[a][a] + s * m[b][a];
            let y = c * m[a][b] + s * m[b][b];
            let z = -s * m[a][b] + c * m[b][b];
            let twice = 2.0 * y.abs();
            let (rc, rs) = if twice < f64::MIN_POSITIVE {
                (1.0, 0.0)
            } else {
                let tau = (x - z) / twice;
                let w = (tau * tau + 1.0).sqrt();
                let t = 1.0 / if tau > 0.0 { tau + w } else { tau - w };
                let sign = if t > 0.0 { 1.0 } else { -1.0 };
                let n = 1.0 / (t * t + 1.0).sqrt();
                (n, -sign * (y / y.abs()) * t.abs() * n)
            };
            // The first turn after the other one backwards
            let (lc, ls) = (c * rc - s * -rs, c * -rs + s * rc);
            let mut rows = flip(&m);
            turn(&mut rows, a, b, (lc, ls));
            m = flip(&rows);
            turn(&mut left, a, b, (lc, ls));
            turn(&mut m, a, b, (rc, -rs));
            turn(&mut right, a, b, (rc, -rs));
            large = large.max(m[a][a].abs().max(m[b][b].abs()));
        }
    }
    let mut own: [f64; 3] = std::array::from_fn(|k| m[k][k].abs());
    for k in (0..3).filter(|k| m[*k][*k] < 0.0) {
        left.iter_mut().for_each(|r| r[k] = -r[k]);
    }
    own.iter_mut().for_each(|v| *v *= by);
    for i in 0..3 {
        let k = (i..3).fold(i, |k, j| if own[j] > own[k] { j } else { k });
        if own[k] == 0.0 {
            break;
        }
        if k != i {
            own.swap(i, k);
            left.iter_mut().chain(&mut right).for_each(|r| r.swap(i, k));
        }
    }
    // Eigen adds up the last row the other way round.
    let row = |r: usize, [a, b, c]: [f64; 3]| if r < 2 { a + b + c } else { a + (b + c) };
    let both: M =
        std::array::from_fn(|r| std::array::from_fn(|c| row(r, std::array::from_fn(|k| left[r][k] * right[c][k]))));
    let part = |a: usize, b: usize, c: usize| both[0][a] * (both[1][b] * both[2][c] - both[1][c] * both[2][b]);
    own[0] *= part(0, 1, 2) - part(1, 0, 2) + part(2, 0, 1);
    std::array::from_fn(|r| row(r, std::array::from_fn(|k| right[r][k] * own[k] * right[r][k])).abs())
}
pub fn bounds<'a>(mut all: impl Iterator<Item = &'a V3>) -> [V3; 2] {
    let Some(first) = all.next() else { return [[0.0; 3]; 2] };
    all.fold([*first; 2], |[low, high], c| {
        [
            std::array::from_fn(|k| if low[k] < c[k] { low[k] } else { c[k] }),
            std::array::from_fn(|k| if c[k] < high[k] { high[k] } else { c[k] }),
        ]
    })
}
/// The least and the most of some corners, or else nothing
pub fn reach(all: impl Iterator<Item = [f64; 3]>) -> [[f64; 3]; 2] {
    all.fold([[f64::MAX; 3], [-f64::MAX; 3]], |[low, high], c| {
        [std::array::from_fn(|k| low[k].min(c[k])), std::array::from_fn(|k| high[k].max(c[k]))]
    })
}

/// A model as it was read
#[derive(Clone, Default)]
pub struct Shape {
    pub name: String,
    /// Its corners as they were in the file. The engine has the model's middle at zero, and moving it back is not always
    /// the same to the last bit.
    pub read: Vec<V3>,
    pub corners: Vec<V3>,
    pub faces: Vec<Face>,
    /// Where its middle was
    pub middle: [f64; 3],
}
impl Shape {
    pub fn new(name: String, read: Vec<V3>, faces: Vec<Face>) -> Shape {
        let bounds = bounds(read.iter());
        Shape::within(name, read, faces, bounds)
    }
    /// `ModelVolume::center_geometry_after_creation`: `bounds` is what it was within before anything was repaired.
    pub fn within(name: String, read: Vec<V3>, faces: Vec<Face>, bounds: [V3; 2]) -> Shape {
        let [low, high] = bounds.map(|c| c.map(|v| v as f64));
        let middle: [f64; 3] = std::array::from_fn(|k| (low[k] + high[k]) / 2.0);
        let by = middle.map(|v| -(v as f32));
        let corners = if by == [0.0; 3] {
            read.clone()
        } else {
            read.iter().map(|c| std::array::from_fn(|k| c[k] + by[k])).collect()
        };
        Shape { name, read, corners, faces, middle }
    }
    pub fn mesh(&self) -> Mesh<'_> {
        Mesh { corners: &self.corners, faces: &self.faces, colors: &[] }
    }
    pub fn place(&self) -> Place {
        let mut out = HERE;
        (0..3).for_each(|k| out[k][3] = self.middle[k]);
        out
    }
}
/// `ModelVolume`
#[derive(Clone)]
pub struct Part {
    pub name: String,
    pub kind: Kind,
    pub shape: Arc<Shape>,
    /// Within its thing
    pub place: Place,
    pub own: Settings,
    /// For supports, the seam, filaments and rough skin
    pub paint: [Paint; 4],
}
pub const SUPPORTS: usize = 0;
pub const SEAM: usize = 1;
pub const COLORS: usize = 2;
pub const ROUGH: usize = 3;
impl Part {
    /// Whether it is printed or changes how others are
    pub fn is_body(&self) -> bool {
        self.kind == Kind::Part || self.kind == Kind::Modifier
    }
}
/// `ModelObject` with its only `ModelInstance`: something to print, and what has a say in it
#[derive(Clone, Default)]
pub struct Thing {
    pub name: String,
    /// What it was read from
    pub file: String,
    /// The first is what it is made of.
    pub parts: Vec<Part>,
    pub place: Place,
    pub own: Settings,
    /// Other settings from one height to another
    pub ranges: Vec<([f64; 2], Settings)>,
    /// How high its layers are: heights and how high a layer is there, in turn
    pub profile: Vec<f64>,
}
impl Thing {
    /// Its parts, and where each of them is on the bed or whatever the thing is put on
    pub fn printed(&self, place: &Place) -> impl Iterator<Item = (&Part, Place)> {
        let place = *place;
        self.parts.iter().filter(|p| p.kind == Kind::Part).map(move |p| (p, after(&place, &p.place)))
    }
    pub fn is_painted(&self, what: usize) -> bool {
        self.parts.iter().any(|p| !p.paint[what].is_empty())
    }
    /// `ModelObject::max_z`
    pub fn top(&self) -> f64 {
        self.printed(&self.place).fold(-f64::MAX, |top, (p, m)| {
            let row = m[2];
            let z = |c: &V3| {
                let [x, y, z] = c.map(|v| v as f64);
                sum(row[0] * x, row[1] * y, row[2] * z)
            };
            top.max(p.shape.corners.iter().map(z).fold(-f64::MAX, f64::max) + row[3])
        })
    }
}
/// What one printer gets
#[derive(Clone)]
pub struct Model {
    pub things: Vec<Thing>,
    pub filaments: Vec<Mixed>,
    /// Where the tower is that nozzles are cleaned on, and by how many degrees it is turned
    pub tower: [f64; 2],
    pub turn: f64,
    /// Changes of colour and the like, and for how many nozzles they are meant
    pub mode: i32,
    pub codes: Vec<Code>,
}
impl Default for Model {
    fn default() -> Model {
        Model { things: vec![], filaments: vec![], tower: [180.0, 140.0], turn: 0.0, mode: 0, codes: vec![] }
    }
}
