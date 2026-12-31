//! All of a print that is needed to write its G-code

use std::sync::Arc;

use crate::clipper::Pt;
use crate::config::{Fixed, OfObject, OfRegion};
use crate::ops::Islands;
use crate::order;
use crate::plastic::{role, Flow, How, Path, Plastic};
use crate::seams::Placed;

pub const SKIRT: u16 = 1 << 4;
pub const IRONING: u16 = 1 << 8;
pub const OVER_BRIDGE: u16 = 1 << 10;
pub const MIXED: u16 = 1 << 11;

/// `ExtrusionPath`
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub points: Vec<Pt>,
    /// Its number in the print. Those of a layer follow each other.
    pub id: u32,
    pub how: How,
    /// `OverhangAttributes`
    pub over: Option<[f32; 3]>,
}
/// `ExtrusionEntity`
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// False if it has to go in this direction
    One(Line, bool),
    Row(Vec<Line>),
    Loop(Vec<Line>),
    /// False if they have to stay in this order. For each copy of the object the nozzle that prints it to be cleaned, or -1
    All(Vec<Part>, bool, Vec<i32>),
}
impl From<Plastic> for Part {
    /// The same without a copy
    fn from(p: Plastic) -> Part {
        let line = |p: Path| Line { points: p.points, id: 0, how: p.how, over: None };
        match p {
            Plastic::Path(p, turns) => Part::One(line(p), turns),
            Plastic::Row(l) => Part::Row(l.into_iter().map(line).collect()),
            Plastic::Loop(l, _) => Part::Loop(l.into_iter().map(line).collect()),
            Plastic::All(all, turns) => Part::All(all.into_iter().map(Part::from).collect(), turns, vec![]),
        }
    }
}
impl Part {
    /// Its lines get their numbers later.
    pub fn of(p: &Plastic) -> Part {
        let line = |p: &Path| Line { points: p.points.clone(), id: 0, how: p.how, over: None };
        match p {
            Plastic::Path(p, turns) => Part::One(line(p), *turns),
            Plastic::Row(l) => Part::Row(l.iter().map(line).collect()),
            Plastic::Loop(l, _) => Part::Loop(l.iter().map(line).collect()),
            Plastic::All(all, turns) => Part::All(all.iter().map(Part::of).collect(), *turns, vec![]),
        }
    }
    pub fn lines(&self, f: &mut dyn FnMut(&Line)) {
        match self {
            Part::One(l, _) => f(l),
            Part::Row(l) | Part::Loop(l) => l.iter().for_each(f),
            Part::All(all, ..) => all.iter().for_each(|p| p.lines(f)),
        }
    }
    pub fn each(&mut self, f: &mut dyn FnMut(&mut Line)) {
        match self {
            Part::One(l, _) => f(l),
            Part::Row(l) | Part::Loop(l) => l.iter_mut().for_each(f),
            Part::All(all, ..) => all.iter_mut().for_each(|p| p.each(f)),
        }
    }
    pub fn all(&self) -> Vec<&Line> {
        match self {
            Part::One(l, _) => vec![l],
            Part::Row(l) | Part::Loop(l) => l.iter().collect(),
            Part::All(all, ..) => all.iter().flat_map(Part::all).collect(),
        }
    }
    pub fn some(&self) -> &[Part] {
        match self {
            Part::All(all, ..) => all,
            _ => &[],
        }
    }
    pub fn role(&self) -> u16 {
        match self {
            Part::One(l, _) => l.how.role,
            Part::Row(l) | Part::Loop(l) => l.first().map_or(0, |l| l.how.role),
            Part::All(all, ..) => all.iter().fold(0, |out, p| {
                let r = p.role();
                if out == 0 || out == r {
                    r
                } else {
                    MIXED
                }
            }),
        }
    }
    pub fn is_loop(&self) -> bool {
        matches!(self, Part::Loop(_))
    }
    pub fn turns(&self) -> bool {
        match self {
            Part::One(_, t) | Part::All(_, t, _) => *t,
            Part::Row(_) => true,
            Part::Loop(_) => false,
        }
    }
    pub fn ends(&self) -> [Pt; 2] {
        let of = |l: &[Line]| [l[0].points[0], l[l.len() - 1].points[l[l.len() - 1].points.len() - 1]];
        match self {
            Part::One(l, _) => [l.points[0], l.points[l.points.len() - 1]],
            Part::Row(l) => of(l),
            Part::Loop(l) => [l[0].points[0]; 2],
            Part::All(all, ..) => [all[0].ends()[0], all[all.len() - 1].ends()[1]],
        }
    }
    /// The least plastic that a millimetre of it takes
    pub fn least(&self) -> f64 {
        self.all().iter().map(|l| l.how.volume).fold(f64::MAX, |a, b| if b < a { b } else { a })
    }
    /// `items_count`
    pub fn count(&self) -> usize {
        match self {
            Part::All(all, ..) => all.iter().map(Part::count).sum(),
            _ => 1,
        }
    }
}
/// `chain_extrusion_references`: which comes when, and whether it is turned
pub fn chain<'a>(all: &[&'a Part], start: Option<Pt>, turned: bool) -> Vec<(&'a Part, bool)> {
    let ends: Vec<Pt> = all
        .iter()
        .flat_map(|p| {
            let [a, b] = p.ends();
            if turned {
                [b, a]
            } else {
                [a, b]
            }
        })
        .collect();
    let turns: Vec<u8> = all.iter().map(|p| (p.is_loop() || p.turns()) as u8).collect();
    let next = |(k, t): order::Next| {
        let p = all[k as usize];
        (p, !p.is_loop() && t != turned)
    };
    order::chain(&ends, Some(&turns), start).into_iter().map(next).collect()
}

/// `LayerIsland`: a region and which of its walls, and regions and which of their infill
#[derive(Clone, Debug, PartialEq)]
pub struct Island {
    /// Where its outline begins
    pub start: Pt,
    pub walls: (usize, std::ops::Range<usize>),
    pub fills: Vec<(usize, std::ops::Range<usize>)>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    /// Whose settings it has
    pub which: usize,
    pub walls: Part,
    pub fills: Part,
    /// Its surfaces that are inside, if someone asks for them
    pub inside: Islands,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layer {
    pub id: usize,
    pub z: f64,
    pub height: f64,
    pub regions: Vec<Region>,
    /// Pieces of the layer in the order to print them in
    pub slices: Vec<Vec<Island>>,
    /// Its outlines, if someone asks for them, and what is on top
    pub shape: Islands,
    pub tops: Islands,
    /// Lines that curl up
    pub curled: Vec<(Pt, Pt)>,
    /// How wide outer walls are and how far apart walls are, all regions added up, and how many those are
    pub wide: [(f32, usize); 2],
    /// Of supports: what there is to print, and where
    pub support: Option<(Part, Vec<Islands>)>,
}
impl Layer {
    pub fn has_plastic(&self) -> bool {
        let some = |p: &Part| !p.some().is_empty();
        match &self.support {
            Some((p, _)) => some(p),
            None => self.regions.iter().any(|r| some(&r.walls) || some(&r.fills)),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Copy {
    pub at: Pt,
    /// Its place in the names of objects
    pub label: usize,
}
pub struct Object {
    pub name: String,
    pub set: OfObject,
    pub copies: Vec<Copy>,
    pub layers: Vec<Layer>,
    pub supports: Vec<Layer>,
    pub rafts: usize,
    /// The nozzles it is printed with, if no region says how wide lines are
    pub nozzles: Vec<usize>,
    pub brim: bool,
    pub seams: Option<Arc<Placed>>,
}
impl Object {
    /// `get_layer_at_printz`
    pub fn layer_at(&self, z: f64) -> Option<usize> {
        let i = self.layers.partition_point(|l| l.z < z - 1e-4);
        self.layers.get(i).filter(|l| l.z <= z + 1e-4).map(|_| i)
    }
    /// `get_first_layer_bellow_printz`
    pub fn layer_below(&self, z: f64) -> Option<usize> {
        self.layers.partition_point(|l| l.z < z + 1e-4).checked_sub(1)
    }
}
/// `CustomGCode::Item`
#[derive(Clone, Debug, PartialEq)]
pub struct Custom {
    /// 0 another colour, 1 a pause, 2 another nozzle, 3 the printer's, 4 the user's own
    pub kind: i32,
    pub nozzle: i32,
    pub color: String,
    pub text: String,
}
/// `LayerTools`
#[derive(Clone, Debug, PartialEq)]
pub struct Tools {
    pub z: f64,
    pub nozzles: Vec<usize>,
    /// 0 for none, else one more than the nozzle
    pub instead: usize,
    pub for_color: usize,
    pub skirt: bool,
    pub tower: bool,
    pub cleans: bool,
    pub custom: Option<Custom>,
}
/// `WipeTower::ToolChangeResult`
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub z: f32,
    pub height: f32,
    pub text: String,
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub priming: bool,
    pub forced: bool,
    pub from: usize,
    pub to: i32,
    pub wipe: Vec<[f32; 2]>,
    /// Where its lines go, and how wide they are
    pub lines: Vec<([f32; 2], f32)>,
}
pub struct Tower {
    pub at: [f64; 2],
    pub turn: f64,
    pub priming: Vec<Change>,
    pub changes: Vec<Vec<Change>>,
    pub last: Change,
    /// How much filament went into it, by height, for each nozzle
    pub used: Vec<(f32, Vec<f32>)>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub name: String,
    pub center: String,
    pub polygon: String,
    pub id: i32,
}
/// What is printed in one go: all, or one copy of an object
pub struct Run {
    pub layers: Vec<Tools>,
    /// The object and its copy
    pub only: Option<(usize, usize)>,
    /// The nozzles it begins and ends with
    pub first: usize,
}
pub struct Print {
    pub fixed: Arc<Fixed>,
    /// What applies until there is an object or a region
    pub object: OfObject,
    pub region: OfRegion,
    pub regions: Vec<OfRegion>,
    pub objects: Vec<Object>,
    pub skirt: Vec<Part>,
    pub brim: Vec<Part>,
    pub skirt_flow: Flow,
    pub tower: Option<Tower>,
    pub labels: Vec<Label>,
    pub runs: Vec<Run>,
    /// All nozzles there are to be
    pub nozzles: Vec<usize>,
    /// How wide lines are, for each region, for the start of the file. Below 0 for what is not told
    pub widths: Vec<Vec<f32>>,
    /// All nozzles that print something
    pub used: Vec<usize>,
    pub bed: Vec<Pt>,
    /// How many lines there are
    pub lines: u32,
}
impl Print {
    /// Gives all lines their numbers, in the order in which `add_layer` does.
    pub fn number(&mut self) {
        let mut next = 0;
        let mut all: Vec<&mut Part> = self.skirt.iter_mut().chain(&mut self.brim).collect();
        for o in &mut self.objects {
            for l in o.layers.iter_mut().chain(&mut o.supports) {
                all.extend(l.regions.iter_mut().flat_map(|r| [&mut r.walls, &mut r.fills]));
                all.extend(l.support.as_mut().map(|s| &mut s.0));
            }
        }
        for p in all {
            p.each(&mut |l| {
                l.id = next;
                next += 1;
            });
        }
        self.lines = next;
    }
}
impl Tower {}

/// Is that role, and nothing else
pub mod is {
    use super::*;
    pub fn wall(r: u16) -> bool {
        r & role::PERIMETER != 0
    }
    pub fn outer_wall(r: u16) -> bool {
        wall(r) && r & role::EXTERNAL != 0
    }
    pub fn infill(r: u16) -> bool {
        r & role::INFILL != 0
    }
    pub fn solid(r: u16) -> bool {
        infill(r) && r & role::SOLID != 0
    }
    pub fn bridge(r: u16) -> bool {
        r & role::BRIDGE != 0
    }
}
/// Roles as the original numbers them
pub mod as_a {
    use super::*;
    pub const WALL: u16 = role::PERIMETER;
    pub const OUTER_WALL: u16 = role::PERIMETER | role::EXTERNAL;
    pub const SPARSE: u16 = role::INFILL;
    pub const SOLID: u16 = role::INFILL | role::SOLID;
    pub const OVER_BRIDGE: u16 = SOLID | super::OVER_BRIDGE;
    pub const TOP: u16 = SOLID | role::EXTERNAL;
    pub const IRONING: u16 = TOP | super::IRONING;
    pub const BRIDGE: u16 = TOP | role::BRIDGE;
    pub const GAP: u16 = role::THIN;
    pub const SUPPORT: u16 = role::SUPPORT;
    pub const INTERFACE: u16 = role::SUPPORT | role::EXTERNAL;
}
/// Left, bottom, right and top, if there is something
#[derive(Clone, Copy, Debug, Default)]
pub struct Extent(pub Option<[f64; 4]>);
impl Extent {
    pub fn add(&mut self, b: [f64; 4]) {
        let a = self.0.unwrap_or(b);
        let less = |a: f64, b: f64| if b < a { b } else { a };
        let more = |a: f64, b: f64| if a < b { b } else { a };
        self.0 = Some([less(a[0], b[0]), less(a[1], b[1]), more(a[2], b[2]), more(a[3], b[3])]);
    }
    pub fn merge(&mut self, o: Extent) {
        if let Some(b) = o.0 {
            self.add(b);
        }
    }
    pub fn overlaps(&self, o: &Extent) -> bool {
        let none = [0.0; 4];
        let (a, b) = (self.0.unwrap_or(none), o.0.unwrap_or(none));
        !(a[2] < b[0] || a[0] > b[2] || a[3] < b[1] || a[1] > b[3])
    }
}
/// `extrusionentity_extents`
pub fn extent(p: &Part) -> Extent {
    let mut out = Extent::default();
    let mut one = |l: &[Line]| {
        let mut b: Option<[i32; 4]> = None;
        for l in l {
            let r = crate::geo::whole32(crate::rows::scale(0.5 * l.how.width as f64));
            for p in &l.points {
                let a = b.unwrap_or([p.x, p.y, p.x, p.y]);
                b = Some([
                    a[0].min(p.x.wrapping_sub(r)),
                    a[1].min(p.y.wrapping_sub(r)),
                    a[2].max(p.x.wrapping_add(r)),
                    a[3].max(p.y.wrapping_add(r)),
                ]);
            }
        }
        // `empty`
        if let Some(b) = b.filter(|b| b[0] < b[2] && b[1] < b[3]) {
            out.add(b.map(|v| v as f64 * 0.000001));
        }
    };
    match p {
        Part::One(l, _) => one(std::slice::from_ref(l)),
        Part::Row(l) | Part::Loop(l) => one(l),
        Part::All(all, ..) => all.iter().for_each(|p| out.merge(extent(p))),
    }
    out
}
/// How long the lines of a part are
pub fn length(p: &Part) -> f64 {
    let of = |l: &Line| l.points.windows(2).fold(0.0, |a, w| a + crate::plastic::gap2(w[1], w[0]).sqrt());
    match p {
        Part::One(l, _) => of(l),
        Part::Row(l) | Part::Loop(l) => l.iter().fold(0.0, |a, l| a + of(l)),
        Part::All(..) => 0.0,
    }
}
/// The square around some points
pub fn around(p: &[Pt]) -> [i32; 4] {
    p.iter().fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |b, p| {
        [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]
    })
}
