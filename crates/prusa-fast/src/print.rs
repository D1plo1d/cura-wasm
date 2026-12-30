//! All of a print that is needed to write its G-code

use std::sync::Arc;

use crate::clipper::Pt;
use crate::config::{Fixed, OfObject, OfRegion, Table};
use crate::ops::Islands;
use crate::order;
use crate::plastic::{role, Flow, How, Path, Plastic};
use crate::seams::Placed;
use crate::stream::Stream;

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
    pub fn read(s: &mut Stream, id: &mut u32) -> Part {
        let mut line = |s: &mut Stream| {
            let how = How {
                volume: s.f64(),
                width: s.f32(),
                height: s.f32(),
                role: s.i32() as u16,
                crossing: s.flag() as u16,
                wall: s.i32(),
            };
            let over = s.flag().then(|| [s.f32(), s.f32(), s.f32()]);
            *id += 1;
            Line { points: s.points(), id: *id - 1, how, over }
        };
        match s.i32() {
            0 => Part::One(line(s), false),
            1 => Part::One(line(s), true),
            2 => Part::Row(s.list(line)),
            3 => Part::Loop(s.list(line)),
            kind => {
                let over = s.list(Stream::i32);
                Part::All(s.list(|s| Part::read(s, id)), kind == 5, over)
            }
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
    fn read(s: &mut Stream, id: &mut u32) -> Layer {
        let range = |s: &mut Stream| (s.size(), s.size()..s.size());
        let island = |s: &mut Stream| Island { start: s.point(), walls: range(s), fills: s.list(range) };
        Layer {
            id: s.size(),
            z: s.f64(),
            height: s.f64(),
            regions: s.list(|s| Region {
                which: s.size(),
                walls: Part::read(s, id),
                fills: Part::read(s, id),
                inside: islands(s),
            }),
            slices: s.list(|s| s.list(island)),
            shape: islands(s),
            tops: islands(s),
            curled: s.list(|s| (s.point(), s.point())),
            wide: [(s.f32(), s.size()), (s.f32(), s.size())],
            support: s.flag().then(|| (Part::read(s, id), s.list(islands))),
        }
    }
    pub fn has_plastic(&self) -> bool {
        let some = |p: &Part| !p.some().is_empty();
        match &self.support {
            Some((p, _)) => some(p),
            None => self.regions.iter().any(|r| some(&r.walls) || some(&r.fills)),
        }
    }
}
fn islands(s: &mut Stream) -> Islands {
    let mut out = Islands::default();
    for _ in 0..s.size() {
        let hole = s.flag();
        out.push(&s.points(), hole as u8);
    }
    out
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
    pub fn read(s: &mut Stream) -> Print {
        let t = Table::read(s);
        let size = |s: &mut Stream| s.size();
        let mut id = 0;
        let mut print = Print {
            fixed: Arc::new(Fixed::new(&t)),
            object: OfObject::new(&t),
            region: OfRegion::new(&t),
            regions: s.list(|s| OfRegion::new(&Table::read(s))),
            objects: vec![],
            skirt: s.list(|s| Part::read(s, &mut id)),
            brim: s.list(|s| Part::read(s, &mut id)),
            skirt_flow: Flow { width: s.f32(), height: s.f32(), spacing: s.f32(), nozzle: s.f32(), bridge: s.i32() },
            tower: s.flag().then(|| Tower::read(s)),
            labels: s.list(|s| Label { name: s.text(), center: s.text(), polygon: s.text(), id: s.i32() }),
            runs: vec![],
            nozzles: s.list(size),
            widths: s.list(|s| s.list(Stream::f32)),
            used: s.list(size),
            bed: s.points(),
            lines: 0,
        };
        print.lines = id;
        print.runs = s.list(|s| Run {
            only: s.flag().then(|| (s.size(), s.size())),
            first: s.size(),
            layers: s.list(|s| Tools {
                z: s.f64(),
                nozzles: s.list(size),
                instead: s.size(),
                for_color: s.size(),
                skirt: s.flag(),
                tower: s.flag(),
                cleans: s.flag(),
                custom: s.flag().then(|| Custom { kind: s.i32(), nozzle: s.i32(), color: s.text(), text: s.text() }),
            }),
        });
        print
    }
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
    /// Where another one is not the same, to compare
    pub fn differs(&self, o: &Print) -> Option<String> {
        fn not<T: PartialEq + std::fmt::Debug>(what: &str, a: &T, b: &T) -> Option<String> {
            if a == b {
                return None;
            }
            let (x, y) = (format!("{a:?}"), format!("{b:?}"));
            if x == y {
                // What is not a number is never the same.
                return None;
            }
            let same = x.bytes().zip(y.bytes()).take_while(|(a, b)| a == b).count();
            let near = |s: &str| {
                String::from_utf8_lossy(&s.as_bytes()[same.saturating_sub(200).min(s.len())..(same + 300).min(s.len())])
                    .into_owned()
            };
            Some(format!("{what}\n{}\n{}", near(&x), near(&y)))
        }
        fn list<T: PartialEq + std::fmt::Debug>(what: &str, a: &[T], b: &[T]) -> Option<String> {
            let one = |(i, (a, b)): (usize, (&T, &T))| not(&format!("{what} {i}"), a, b);
            not(what, &a.len(), &b.len()).or_else(|| a.iter().zip(b).enumerate().find_map(one))
        }
        let object = |(i, (a, b)): (usize, (&Object, &Object))| {
            let layer = |(k, (a, b)): (usize, (&Layer, &Layer))| {
                let at = format!("object {i}, layer {k}, z {}", a.z);
                not(&at, &(a.id, a.z, a.height, a.regions.len()), &(b.id, b.z, b.height, b.regions.len()))
                    .or_else(|| list(&at, &a.regions, &b.regions))
                    .or_else(|| list(&format!("{at}, islands"), &a.slices, &b.slices))
                    .or_else(|| not(&format!("{at}, shape"), &a.shape, &b.shape))
                    .or_else(|| not(&format!("{at}, tops"), &a.tops, &b.tops))
                    .or_else(|| list(&format!("{at}, curled"), &a.curled, &b.curled))
                    .or_else(|| not(&format!("{at}, support"), &a.support, &b.support))
                    .or_else(|| not(&at, a, b))
            };
            not("object", &(&a.name, &a.set, &a.copies), &(&b.name, &b.set, &b.copies))
                .or_else(|| not("object", &(a.rafts, &a.nozzles, a.brim), &(b.rafts, &b.nozzles, b.brim)))
                .or_else(|| not("layers", &a.layers.len(), &b.layers.len()))
                .or_else(|| not("layers of supports", &a.supports.len(), &b.supports.len()))
                .or_else(|| {
                    let all = |o: &'_ Object| o.layers.len();
                    debug_assert_eq!(all(a), all(b));
                    a.layers.iter().zip(&b.layers).enumerate().find_map(layer)
                })
                .or_else(|| {
                    let (a, b) = a.seams.as_ref().zip(b.seams.as_ref())?;
                    not("seams", &a.how(), &b.how()).or_else(|| {
                        (0..a.how().3.len()).find_map(|k| list(&format!("seams, layer {k}"), &a.told(k), &b.told(k)))
                    })
                })
                .or_else(|| a.supports.iter().zip(&b.supports).enumerate().find_map(layer))
        };
        not("settings", &self.fixed, &o.fixed)
            .or_else(|| not("settings of objects", &self.object, &o.object))
            .or_else(|| not("settings of regions", &self.region, &o.region))
            .or_else(|| list("region", &self.regions, &o.regions))
            .or_else(|| list("skirt", &self.skirt, &o.skirt))
            .or_else(|| list("brim", &self.brim, &o.brim))
            .or_else(|| not("skirt's flow", &self.skirt_flow, &o.skirt_flow))
            .or_else(|| not("tower", &self.tower.is_some(), &o.tower.is_some()))
            .or_else(|| {
                let (a, b) = self.tower.as_ref().zip(o.tower.as_ref())?;
                not("tower", &(a.at, a.turn), &(b.at, b.turn))
                    .or_else(|| list("tower, before it", &a.priming, &b.priming))
                    .or_else(|| list("tower, layer", &a.changes, &b.changes))
                    .or_else(|| not("tower, last", &a.last, &b.last))
                    .or_else(|| list("tower, used", &a.used, &b.used))
            })
            .or_else(|| list("label", &self.labels, &o.labels))
            .or_else(|| not("runs", &self.runs.len(), &o.runs.len()))
            .or_else(|| {
                let run = |(a, b): (&Run, &Run)| {
                    not("run", &(a.only, a.first), &(b.only, b.first)).or_else(|| list("tools", &a.layers, &b.layers))
                };
                self.runs.iter().zip(&o.runs).find_map(run)
            })
            .or_else(|| not("nozzles", &(&self.nozzles, &self.used), &(&o.nozzles, &o.used)))
            .or_else(|| not("widths", &self.widths, &o.widths))
            .or_else(|| not("bed", &self.bed, &o.bed))
            .or_else(|| not("objects", &self.objects.len(), &o.objects.len()))
            .or_else(|| self.objects.iter().zip(&o.objects).enumerate().find_map(object))
            .or_else(|| not("lines", &self.lines, &o.lines))
    }
    /// An object without its layers
    pub fn add_object(&mut self, s: &mut Stream) {
        self.objects.push(Object {
            name: s.text(),
            set: OfObject::new(&Table::read(s)),
            copies: s.list(|s| Copy { at: s.point(), label: s.size() }),
            layers: vec![],
            supports: vec![],
            rafts: s.size(),
            nozzles: s.list(Stream::size),
            brim: s.flag(),
            seams: None,
        });
    }
    /// A layer of the last object
    pub fn add_layer(&mut self, s: &mut Stream) {
        let l = Layer::read(s, &mut self.lines);
        if let Some(o) = self.objects.last_mut() {
            if l.support.is_some() { &mut o.supports } else { &mut o.layers }.push(l);
        }
    }
}
impl Tower {
    fn read(s: &mut Stream) -> Tower {
        let p = |s: &mut Stream| [s.f32(), s.f32()];
        let change = |s: &mut Stream| Change {
            z: s.f32(),
            height: s.f32(),
            text: s.text(),
            start: p(s),
            end: p(s),
            priming: s.flag(),
            forced: s.flag(),
            from: s.size(),
            to: s.i32(),
            wipe: s.list(p),
            lines: s.list(|s| (p(s), s.f32())),
        };
        Tower {
            at: [s.f64(), s.f64()],
            turn: s.f64(),
            priming: s.list(change),
            changes: s.list(|s| s.list(change)),
            last: change(s),
            used: s.list(|s| (s.f32(), s.list(Stream::f32))),
        }
    }
}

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
/// Roles as they are in the C++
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
