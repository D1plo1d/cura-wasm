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
    /// `ModelVolume::center_geometry_after_creation`
    pub fn new(name: String, read: Vec<V3>, faces: Vec<Face>) -> Shape {
        let used = faces.iter().flatten().map(|c| read[*c as usize].map(|v| v as f64));
        let [low, high] = reach(used);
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
