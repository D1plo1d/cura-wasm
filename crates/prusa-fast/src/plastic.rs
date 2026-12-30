//! Lines of plastic, with how wide and high they are and what they are for: PrusaSlicer's `ExtrusionEntity` and `Flow`

use crate::clipper::{Fill, Pt};
use crate::ensure::Thick;
use crate::geo::whole32;
use crate::offset::{Corner, End};
use crate::order;
use crate::rows::scale;
use crate::walls::{Shape, Tools};
use std::f64::consts::PI;

/// `ExtrusionRoleModifier`
pub mod role {
    pub const PERIMETER: u16 = 1;
    pub const INFILL: u16 = 1 << 1;
    pub const THIN: u16 = 1 << 2;
    pub const SUPPORT: u16 = 1 << 3;
    pub const EXTERNAL: u16 = 1 << 6;
    pub const SOLID: u16 = 1 << 7;
    pub const BRIDGE: u16 = 1 << 9;
}

/// Lines that cannot be as thin as that. The original gives up on the whole print there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TooThin {
    Spacing,
    Flow,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Flow {
    pub width: f32,
    pub height: f32,
    pub spacing: f32,
    pub nozzle: f32,
    pub bridge: i32,
}
impl Flow {
    /// `scaled_width` and `scaled_spacing`
    pub fn width_nm(&self) -> i32 {
        whole32(scale(self.width as f64))
    }
    pub fn spacing_nm(&self) -> i32 {
        whole32(scale(self.spacing as f64))
    }
    /// How much plastic that takes for each millimetre
    pub fn volume(&self) -> Result<f64, TooThin> {
        let (w, h) = (self.width, self.height);
        let v = if self.bridge != 0 {
            ((w * w) as f64 * 0.25 * PI) as f32
        } else {
            (h as f64 * (w as f64 - h as f64 * (1.0 - 0.25 * PI))) as f32
        };
        if v <= 0.0 {
            Err(TooThin::Flow)
        } else {
            Ok(v as f64)
        }
    }
    pub fn new(width: f32, height: f32, nozzle: f32) -> Result<Flow, TooThin> {
        Flow { width, height, spacing: 0.0, nozzle, bridge: 0 }.with_width(width)
    }
    pub fn with_height(&self, height: f32) -> Result<Flow, TooThin> {
        Flow { height, ..*self }.with_width(self.width)
    }
    /// `bridging_flow`: a round thread
    pub fn round(width: f32, nozzle: f32) -> Flow {
        Flow { width, height: width, spacing: (width as f64 + 0.05) as f32, nozzle, bridge: 1 }
    }
    pub fn with_width(&self, width: f32) -> Result<Flow, TooThin> {
        let spacing = width - self.height * (1.0 - 0.25 * PI) as f32;
        if spacing <= 0.0 {
            Err(TooThin::Spacing)
        } else {
            Ok(Flow { width, spacing, ..*self })
        }
    }
    pub fn how(&self, role: u16, wall: i32) -> Result<How, TooThin> {
        Ok(How { volume: self.volume()?, width: self.width, height: self.height, role, crossing: 0, wall })
    }
}

/// `ExtrusionAttributes`
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct How {
    pub volume: f64,
    pub width: f32,
    pub height: f32,
    pub role: u16,
    /// Whether the line may cross itself
    pub crossing: u16,
    /// Which wall it is from the outside, or -1
    pub wall: i32,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Path {
    pub points: Vec<Pt>,
    pub how: How,
}
impl Path {
    pub fn first(&self) -> Pt {
        self.points[0]
    }
    pub fn last(&self) -> Pt {
        self.points[self.points.len() - 1]
    }
    pub fn length(&self) -> f64 {
        length(&self.points)
    }
}
#[derive(Clone, PartialEq, Debug)]
pub enum Plastic {
    /// False if it has to go in this direction
    Path(Path, bool),
    /// One line after the other without a gap
    Row(Vec<Path>),
    /// The same, back to where it begins. `inner`: `elrContourInternalPerimeter`
    Loop(Vec<Path>, bool),
    /// False if they have to stay in this order
    All(Vec<Plastic>, bool),
}

pub fn sub(a: Pt, b: Pt) -> (f64, f64) {
    (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64)
}
pub fn gap2(a: Pt, b: Pt) -> f64 {
    let v = sub(a, b);
    v.0 * v.0 + v.1 * v.1
}
pub fn length(p: &[Pt]) -> f64 {
    p.windows(2).fold(0.0, |a, w| a + gap2(w[1], w[0]).sqrt())
}
/// `ExtrusionLoop::area`
pub fn area(paths: &[Path]) -> f64 {
    let each = paths.iter().flat_map(|p| p.points.windows(2));
    each.fold(0.0, |a, w| a + (w[0].x as f64 * w[1].y as f64 - w[0].y as f64 * w[1].x as f64)) * 0.5
}
pub fn turn(paths: &mut [Path]) {
    paths.iter_mut().for_each(|p| p.points.reverse());
    paths.reverse();
}

impl Plastic {
    pub fn is_empty(&self) -> bool {
        match self {
            Plastic::Path(p, _) => p.points.is_empty(),
            Plastic::Row(p) | Plastic::Loop(p, _) => p.is_empty(),
            Plastic::All(all, _) => all.is_empty(),
        }
    }
    /// `first_point` and `last_point`
    pub fn ends(&self) -> [Pt; 2] {
        match self {
            Plastic::Path(p, _) => [p.first(), p.last()],
            Plastic::Row(p) => [p[0].first(), p[p.len() - 1].last()],
            Plastic::Loop(p, _) => [p[0].first(); 2],
            Plastic::All(all, _) => [all[0].ends()[0], all[all.len() - 1].ends()[1]],
        }
    }
    pub fn reverse(&mut self) {
        match self {
            Plastic::Path(p, _) => p.points.reverse(),
            Plastic::Row(p) => turn(p),
            // The original refuses to do that.
            Plastic::Loop(..) => {}
            Plastic::All(all, _) => {
                for e in all.iter_mut() {
                    // Loops stay as they are.
                    if !matches!(e, Plastic::Loop(..)) {
                        e.reverse();
                    }
                }
                all.reverse();
            }
        }
    }
    /// All its paths, one after the other
    pub fn paths(&self) -> Vec<&Path> {
        match self {
            Plastic::Path(p, _) => vec![p],
            Plastic::Row(p) | Plastic::Loop(p, _) => p.iter().collect(),
            Plastic::All(all, _) => all.iter().flat_map(Plastic::paths).collect(),
        }
    }
}
/// `chain_and_reorder_extrusion_paths`
pub fn in_order(paths: Vec<Path>, start: Pt) -> Vec<Path> {
    let ends: Vec<Pt> = paths.iter().flat_map(|p| [p.first(), p.last()]).collect();
    let mut from: Vec<Option<Path>> = paths.into_iter().map(Some).collect();
    let mut out = vec![];
    for (k, turned) in order::chain(&ends, None, Some(start)) {
        let Some(mut p) = from[k as usize].take() else { continue };
        if turned {
            p.points.reverse();
        }
        out.push(p);
    }
    out
}
/// `chain_extrusion_entities`: which comes when, and whether it is turned
pub fn chain(all: &[Plastic], start: Pt) -> Vec<order::Next> {
    let ends: Vec<Pt> = all.iter().flat_map(Plastic::ends).collect();
    let turns: Vec<u8> =
        all.iter().map(|e| !matches!(e, Plastic::Path(_, false) | Plastic::All(_, false)) as u8).collect();
    let of = |(k, turned): order::Next| (k, turned && !matches!(all[k as usize], Plastic::Loop(..)));
    order::chain(&ends, Some(&turns), Some(start)).into_iter().map(of).collect()
}

/// `thick_polyline_to_multi_path`: a line whose width changes as pieces that each have one width. `step`: by how much the width
/// may change within a piece. `same`: what does not count as a change
pub fn pieces(line: &Thick, role: u16, flow: &Flow, step: f32, same: f32, wall: i32) -> Result<Vec<Path>, TooThin> {
    #[derive(Clone, Copy)]
    struct Piece {
        a: Pt,
        b: Pt,
        wide: [f64; 2],
    }
    let ends = line.points.windows(2).zip(line.width.chunks(2));
    // The next one is the last.
    let mut todo: Vec<Piece> = ends.map(|(p, w)| Piece { a: p[0], b: p[1], wide: [w[0], w[1]] }).rev().collect();
    let mut out: Vec<Path> = vec![];
    let mut path: Option<Path> = None;
    let step = step as f64;
    while let Some(l) = todo.pop() {
        let length = gap2(l.b, l.a).sqrt();
        if length < 100.0 {
            // So short that its width does not matter
            if let Some(p) = &mut path {
                *p.points.last_mut().unwrap() = l.b;
            } else if let Some(next) = todo.last_mut() {
                next.a = l.a;
            } else if let Some(p) = out.last_mut() {
                *p.points.last_mut().unwrap() = l.b;
            }
            continue;
        }
        let change = (l.wide[0] - l.wide[1]).abs();
        if change > step {
            let count = (change / step).ceil() as u32;
            let each = length / count as f64;
            let v = sub(l.b, l.a);
            let v = (v.0 / length, v.1 / length);
            let mut parts = vec![];
            let mut from = (l.a, l.wide[0]);
            for j in 1..count {
                let by = j as f64 * each;
                let p = Pt::new(whole32(l.a.x as f64 + v.0 * by), whole32(l.a.y as f64 + v.1 * by));
                let w = l.wide[0] + by * (l.wide[1] - l.wide[0]) / length;
                parts.push(Piece { a: from.0, b: p, wide: [from.1, w] });
                from = (p, w);
            }
            parts.push(Piece { a: from.0, b: l.b, wide: [from.1, l.wide[1]] });
            todo.extend(parts.into_iter().rev());
            continue;
        }
        let w = l.wide[0].max(l.wide[1]);
        let new = if role & role::BRIDGE != 0 && flow.bridge != 0 {
            *flow
        } else {
            flow.with_width(w as f32 * 0.000001f32 + flow.height * (1.0 - 0.25 * PI) as f32)?
        };
        match &mut path {
            None => path = Some(Path { points: vec![l.a, l.b], how: new.how(role, wall)? }),
            Some(p) => {
                let change = ((p.how.width - new.width).abs() / 0.000001f32) as f64;
                if change <= same as f64 {
                    p.points.push(l.b);
                } else {
                    out.extend(path.take());
                    todo.push(l);
                }
            }
        }
    }
    out.extend(path.filter(|p| p.points.len() >= 2));
    Ok(out)
}
/// `variable_width_classic`
pub fn of_width(lines: &[Thick], role: u16, flow: &Flow, wall: i32, out: &mut Vec<Plastic>) -> Result<(), TooThin> {
    let step = scale(0.05) as f32;
    for l in lines {
        let paths = pieces(l, role, flow, step, step, wall)?;
        if let [first, .., last] | [first @ last] = &paths[..] {
            let closed = first.first() == last.last();
            out.push(if closed { Plastic::Loop(paths, false) } else { Plastic::Row(paths) });
        }
    }
    Ok(())
}

impl Tools {
    /// `polygons_covered_by_width`, with a bit more around it
    pub fn covered(&mut self, all: &[Plastic], more: f32) -> Shape {
        let mut out = Shape::default();
        for p in all.iter().flat_map(Plastic::paths) {
            let by = scale((p.how.width / 2.0) as f64) as f32 + more;
            self.around(&p.points, by).iter().for_each(|p| out.push(p));
        }
        out
    }
    /// `offset` of a line
    pub fn around(&mut self, line: &[Pt], by: f32) -> Shape {
        self.widen(line, Corner::Square, End::Butt, by as f64, 0.0, (by as f64 * 0.005).abs());
        let raw = Shape::of(&self.out);
        self.fill(&raw, Fill::NonZero)
    }
}
