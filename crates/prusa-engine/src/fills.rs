//! What each area of a layer is filled with, and the lines for it: PrusaSlicer's `Fill.cpp` and `FillBase.cpp`

use std::cmp::Ordering;

use boostvoronoi::utils::sort::sort;

use crate::clipper::{point_in, Fill, Pt};
use crate::cubes;
use crate::ensure::{self, Thick};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::inside::More;
use crate::islands::{distance2, holds};
use crate::join::join;
use crate::lightning;
use crate::object::{For, Layer, Object, Span, Trouble};
use crate::ops::Islands;
use crate::order;
use crate::par;
use crate::patterns::{self, Pattern};
use crate::plastic::{pieces, role, Flow, How, Path, Plastic};
use crate::print::{IRONING, OVER_BRIDGE};
use crate::rows::{self, scale, Row, Sweep};
use crate::surfaces::{kind, with};
use crate::variable::{size_of, Rings};
use crate::walls::Shape;

const EPSILON: f64 = 0.0001;
const PI: f64 = std::f64::consts::PI;

/// `InfillPattern`
pub mod pattern {
    pub const ROWS: i32 = 0;
    pub const MONOTONIC: i32 = 1;
    pub const MONOTONIC_LINES: i32 = 2;
    pub const ALIGNED: i32 = 3;
    pub const GRID: i32 = 4;
    pub const TRIANGLES: i32 = 5;
    pub const STARS: i32 = 6;
    pub const CUBIC: i32 = 7;
    pub const LINE: i32 = 8;
    pub const CONCENTRIC: i32 = 9;
    pub const HONEYCOMB: i32 = 10;
    pub const HONEYCOMB_3D: i32 = 11;
    pub const GYROID: i32 = 12;
    pub const HILBERT: i32 = 13;
    pub const CHORDS: i32 = 14;
    pub const OCTAGRAM: i32 = 15;
    pub const ADAPTIVE: i32 = 16;
    pub const SUPPORT_CUBIC: i32 = 17;
    pub const LIGHTNING: i32 = 19;
    /// Straight lines that keep walls thick enough, and rings where those do not fit
    pub const ENSURING: i32 = 20;
    pub const ZIGZAG: i32 = 21;
}
use pattern::*;

pub fn is_external(k: u8) -> bool {
    matches!(k, kind::TOP | kind::BOTTOM | kind::BOTTOM_BRIDGE)
}
pub fn is_solid(k: u8) -> bool {
    is_external(k) || matches!(k, kind::INTERNAL_SOLID | kind::SOLID_OVER_BRIDGE | kind::INTERNAL_BRIDGE)
}
pub fn is_bridge(k: u8) -> bool {
    matches!(k, kind::BOTTOM_BRIDGE | kind::INTERNAL_BRIDGE)
}

/// `SurfaceFillParams`: how some areas are filled
#[derive(Clone, Copy, Debug)]
struct Filling {
    bridge_angle: f32,
    nozzle: i32,
    pattern: i32,
    spacing: f64,
    angle: f32,
    density: f32,
    anchor: f32,
    most: f32,
    flow: Flow,
    bridge: bool,
    role: u16,
}
impl Filling {
    /// In which order areas are filled
    fn order(&self, o: &Filling) -> Ordering {
        let by = |a: f64, b: f64| if a < b { Ordering::Less } else { Ordering::Greater };
        let parts = [
            (o.bridge_angle as f64, self.bridge_angle as f64),
            (self.nozzle as f64, o.nozzle as f64),
            (self.pattern as f64, o.pattern as f64),
            (self.spacing, o.spacing),
            (self.angle as f64, o.angle as f64),
            (self.density as f64, o.density as f64),
            (self.anchor as f64, o.anchor as f64),
            (self.most as f64, o.most as f64),
            (self.flow.width as f64, o.flow.width as f64),
            (self.flow.height as f64, o.flow.height as f64),
            (self.flow.nozzle as f64, o.flow.nozzle as f64),
            (self.bridge as u8 as f64, o.bridge as u8 as f64),
            (self.role as f64, o.role as f64),
        ];
        parts.into_iter().find(|(a, b)| a != b).map_or(Ordering::Equal, |(a, b)| by(a, b))
    }
}
/// `SurfaceFill`: areas of a layer that are filled alike
struct Group {
    how: Filling,
    region: usize,
    /// Of the first of them
    kind: u8,
    more: More,
    areas: Islands,
}
/// What an area is filled with
enum Lines {
    Even(Shape),
    Thick(Vec<Thick>),
}
/// Draws infill. PrusaSlicer's `Fill`
struct Pen<'a> {
    o: &'a Object<'a>,
    pattern: i32,
    /// The layer from the first of the object on
    layer: usize,
    z: f64,
    height: f64,
    spacing: f64,
    angle: f32,
    /// Links longer than that are left out; 0: none are.
    longest: i32,
    open: f64,
    density: f32,
    anchor: f32,
    most: f32,
    adjust: bool,
    one_way: bool,
    thick: bool,
    clockwise: bool,
}
/// The place stays empty.
struct Failed;

impl Pen<'_> {
    /// `_infill_direction`
    fn direction(&self, more: &More) -> f32 {
        let mut out = self.angle;
        if more.bridge_angle >= 0.0 {
            out = more.bridge_angle as f32;
        } else {
            let k = self.layer / more.layers as usize;
            out += match self.pattern {
                ALIGNED | GRID | TRIANGLES | STARS | CUBIC | HILBERT | CHORDS | OCTAGRAM => 0.0,
                HONEYCOMB => (PI / 3.0) as f32 * (k % 3) as f32,
                _ if k & 1 == 1 => (PI / 2.0) as f32,
                _ => 0.0,
            };
        }
        out + (PI / 2.0) as f32
    }
    fn object(&self) -> [i32; 4] {
        let h = self.o.source.half;
        [-h.x, -h.y, h.x, h.y]
    }
    fn fill(&mut self, area: &Islands, more: &More) -> Result<Lines, Failed> {
        let angle = self.direction(more);
        match self.pattern {
            ROWS | MONOTONIC | MONOTONIC_LINES | ALIGNED | ZIGZAG => {
                let how = Row {
                    angle,
                    through: Pt::new(0, 0),
                    spacing: self.spacing,
                    overlap: 0.0,
                    density: self.density,
                    longest: self.longest,
                    adjust: self.adjust as i32,
                    apart: (self.pattern == MONOTONIC_LINES || self.most < 0.05) as i32,
                    one_way: (self.one_way || matches!(self.pattern, MONOTONIC | MONOTONIC_LINES)) as i32,
                    steady: (self.pattern == ZIGZAG) as i32,
                    object: self.object(),
                };
                let made = rows::fill(area, &how);
                if made.failed {
                    return Err(Failed);
                }
                self.spacing = made.spacing;
                Ok(Lines::Even(made.lines.clone()))
            }
            GRID | TRIANGLES | STARS | CUBIC => self.sweeps(area, angle).map(Lines::Even),
            ENSURING => {
                let width = whole32(scale(self.spacing));
                let how = self.rings(width, width as f64 * 0.5);
                let variable = self.o.source.variable();
                let turn = -angle as f64 + PI;
                Ok(Lines::Thick(with(|t| ensure::fill(t, &area.shape, turn, 0.0, how, &variable))))
            }
            _ => self.areas(area, angle, more),
        }
    }
    fn rings(&self, width: i32, open: f64) -> Rings {
        Rings { width, height: self.height, open, clockwise: self.clockwise }
    }
    /// `fill_surface_by_multilines`: lines in several directions
    fn sweeps(&self, area: &Islands, angle: f32) -> Result<Shape, Failed> {
        let third = |k: f64| (k * PI / 3.0) as f32;
        let up = (0.5f64.sqrt() * self.z) as f32;
        let sides = [(0.0f32, 0.0f32), (third(1.0), 0.0), (third(2.0), 0.0)];
        let all = match self.pattern {
            GRID => vec![(0.0, 0.0), ((PI / 2.0) as f32, 0.0)],
            TRIANGLES => sides.to_vec(),
            STARS => {
                let mut all = sides.to_vec();
                all[2].1 = (3.0 / 2.0 * self.spacing / self.density as f64) as f32;
                all
            }
            _ => vec![(0.0, up), (sides[1].0, -up), ((PI * 2.0 / 3.0) as f32, up)],
        };
        let density = (self.density as f64 / all.len() as f64) as f32;
        let width = whole32(scale(self.spacing));
        let spacing = whole32(scale(self.spacing) / density as f64);
        let sweep = |(side, shift): (f32, f32)| Sweep {
            turn: -(angle + side),
            through: Pt::new(0, 0),
            back: (angle + side) as f64,
            margin: width.wrapping_add(whole32(scale(EPSILON))),
            spacing,
            shift: whole32(scale(shift as f64)),
        };
        let all: Vec<Sweep> = all.into_iter().map(sweep).collect();
        let made = rows::hatch(area, 0.0, whole32(scale(-0.5 * self.spacing) as f32 as f64), &all);
        if made.failed {
            return Err(Failed);
        }
        let n = made.lines.ends.len();
        if made.outer.ends.is_empty() || n == 0 {
            return Ok(Shape::default());
        }
        if self.most < 0.05 || n == 1 {
            return Ok(if n > 1 { order::lines(&made.lines) } else { made.lines.clone() });
        }
        let around = Bounds::of(area.shape.get(0)).0;
        Ok(join(&made.lines, &made.outer, around, self.spacing, self.anchor, self.most).lines.clone())
    }
    /// The patterns that work on what is left of an area half a line away from its outlines, one after the other
    fn areas(&mut self, area: &Islands, angle: f32, more: &More) -> Result<Lines, Failed> {
        let by = scale(0.0 - 0.5 * self.spacing) as f32;
        let all = with(|t| {
            let raw = t.offset_islands(area, by);
            t.union_tree(&raw, Fill::EvenOdd)
        });
        let (mut lines, mut thick) = (Shape::default(), vec![]);
        for r in all.each() {
            let one = all.some(r);
            let (kind, odd) = match self.pattern {
                GYROID => (0, 0),
                HONEYCOMB => (1, 0),
                HONEYCOMB_3D => (2, self.layer / more.layers as usize % 2),
                CHORDS => (3, 0),
                HILBERT => (4, 0),
                OCTAGRAM => (5, 0),
                LINE => (6, 0),
                _ => (7, 0),
            };
            let mut how = Pattern {
                kind,
                angle: if self.pattern == GYROID { self.angle } else { angle },
                through: Pt::new(0, 0),
                spacing: self.spacing,
                z: self.z,
                resolution: self.o.source.fixed.gcode_resolution,
                open: self.open,
                density: self.density,
                anchor: self.anchor,
                most: self.most,
                adjust: self.adjust as i32,
                odd: odd as i32,
                clockwise: self.clockwise as i32,
                object: self.object(),
            };
            let width = whole32(scale(self.spacing));
            let made = match self.pattern {
                ADAPTIVE | SUPPORT_CUBIC => {
                    how.adjust = 0;
                    let Some(c) = &self.o.cubes[(self.pattern == SUPPORT_CUBIC) as usize] else { return Err(Failed) };
                    cubes::fill(c, &one, &how)
                }
                LIGHTNING => {
                    let Some(t) = self.o.trees.as_ref().filter(|t| !t.failed) else { return Err(Failed) };
                    lightning::fill(t, self.layer, &one, 0.0, &how).into()
                }
                CONCENTRIC if self.thick && self.density > 0.9999 && self.adjust => {
                    let variable = self.o.source.variable();
                    thick.extend(with(|t| {
                        let outline = t.offset_islands(&one, width as f32 / 2.0);
                        let how = self.rings(width, self.open);
                        variable.rings(t, &outline, size_of(one.shape.get(0)), how, Pt::new(0, 0), true)
                    }));
                    continue;
                }
                _ => patterns::fill(&one, &how),
            };
            self.spacing = made.spacing;
            if self.thick {
                thick.extend(made.lines.iter().map(|p| Thick {
                    points: p.to_vec(),
                    width: vec![width as f64; (p.len() - 1) * 2],
                    ends: [false; 2],
                }));
            } else {
                made.lines.iter().for_each(|l| lines.push(l));
            }
        }
        Ok(if self.thick { Lines::Thick(thick) } else { Lines::Even(lines) })
    }
}
impl Flow {
    /// `with_spacing`
    pub fn with_spacing(&self, spacing: f32) -> Result<Flow, Trouble> {
        let mut out = Flow { spacing, ..*self };
        if self.bridge != 0 {
            out.width = spacing - (self.spacing - self.width);
            out.height = out.width;
        } else {
            out.width += spacing - self.spacing;
            if out.width < out.height {
                return Err(Trouble::Say("Invalid spacing supplied to Flow::with_spacing()".into()));
            }
        }
        Ok(out)
    }
}
/// `bbox_point_distance_squared`
fn box_distance2(b: &Bounds, p: Pt) -> f64 {
    let b = b.0;
    let out = |v: i32, low: i32, high: i32| {
        if v < low {
            low.wrapping_sub(v) as f64
        } else if v > high {
            v.wrapping_sub(high) as f64
        } else {
            0.0
        }
    };
    let (x, y) = (out(p.x, b[0], b[2]), out(p.y, b[1], b[3]));
    x * x + y * y
}

impl Object<'_> {
    /// `group_fills`
    fn fillings(&self, k: usize) -> Result<Vec<Group>, Trouble> {
        let l = &self.layers[k];
        let s = &self.source;
        let mut all: Vec<Group> = vec![];
        for (region, (part, r)) in l.parts.iter().zip(&s.regions).enumerate() {
            let own = &part.fill;
            for ((range, &kind), more) in own.islands.each().zip(&own.kinds).zip(&own.more) {
                let solid = is_solid(kind);
                if kind == kind::INTERNAL_VOID || !solid && r.fill_density <= 0.0 {
                    continue;
                }
                let what = match kind {
                    kind::TOP => For::Top,
                    _ if solid => For::Solid,
                    _ => For::Sparse,
                };
                let over = l.id > 0 && is_bridge(kind);
                let pattern = match kind {
                    _ if !solid => r.fill_pattern,
                    kind::TOP if !over => r.top_fill_pattern,
                    _ if is_external(kind) && !over => r.bottom_fill_pattern,
                    _ if matches!(r.top_fill_pattern, MONOTONIC | MONOTONIC_LINES) => MONOTONIC,
                    _ => ROWS,
                };
                let role = role::INFILL
                    | match kind {
                        _ if over => role::SOLID | role::BRIDGE | role::EXTERNAL,
                        kind::TOP => role::SOLID | role::EXTERNAL,
                        kind::SOLID_OVER_BRIDGE => role::SOLID | OVER_BRIDGE,
                        _ if solid => role::SOLID,
                        _ => 0,
                    };
                // Lines of the three-dimensional honeycomb hang in the air.
                let bridge = over || pattern == HONEYCOMB_3D;
                let first = l.id == 0;
                let flow = if bridge {
                    let thick = is_bridge(kind) && !is_external(kind);
                    s.over_air(region, what, l.height, first, thick)?
                } else {
                    s.flow(region, what, if more.thickness == -1.0 { l.height } else { more.thickness }, first)?
                };
                let (mut spacing, mut anchor, mut most) = (flow.spacing as f64, 1000.0, 1000.0);
                if !(solid || over) {
                    spacing = s.flow(region, For::Sparse, s.set.layer_height, false)?.spacing as f64;
                    let of = |v: crate::config::Share| {
                        let long = v.value as f32;
                        if v.percent {
                            (long as f64 * 0.01 * spacing) as f32
                        } else {
                            long
                        }
                    };
                    most = of(r.infill_anchor_max);
                    anchor = of(r.infill_anchor);
                    anchor = if most < anchor { most } else { anchor };
                }
                let how = Filling {
                    bridge_angle: more.bridge_angle as f32,
                    nozzle: s.nozzle(region, what),
                    pattern,
                    spacing,
                    angle: (PI * r.fill_angle / 180.0) as f32,
                    density: if solid { 100.0 } else { r.fill_density as f32 },
                    anchor,
                    most,
                    flow,
                    bridge,
                    role,
                };
                let area = own.islands.some(range);
                match all.binary_search_by(|g| g.how.order(&how)) {
                    Ok(i) => all[i].areas.append(&area),
                    Err(i) => all.insert(i, Group { how, region, kind, more: *more, areas: area }),
                }
            }
        }
        // What comes later leaves out what is filled already.
        let mut taken = Shape::default();
        let last = all.len().saturating_sub(1);
        for (i, g) in all.iter_mut().enumerate() {
            let own = g.areas.shape.clone();
            if g.areas.each().nth(1).is_some() || !taken.ends.is_empty() {
                g.areas = with(|t| {
                    if taken.ends.is_empty() {
                        return t.shrink_ex(&own, 10.0);
                    }
                    let clip = t.reach(&taken);
                    t.diff_ex(&own, &clip)
                });
            } else if i == last {
                continue;
            }
            own.iter().for_each(|p| taken.push(p));
        }
        for g in &mut all {
            if matches!(g.kind, kind::INTERNAL_SOLID | kind::SOLID_OVER_BRIDGE) {
                g.how.pattern = ENSURING;
            }
        }
        Ok(all)
    }
    fn pen(&self, k: usize, g: &Group) -> Pen<'_> {
        let l = &self.layers[k];
        Pen {
            o: self,
            pattern: g.how.pattern,
            layer: k,
            z: l.z,
            height: l.height,
            spacing: g.how.spacing,
            angle: g.how.angle,
            longest: 0,
            open: whole32(scale(g.how.flow.nozzle as f64) * 0.15) as f64,
            density: (0.01 * g.how.density as f64) as f32,
            anchor: g.how.anchor,
            most: g.how.most,
            adjust: true,
            one_way: false,
            thick: false,
            clockwise: false,
        }
    }
    /// `generate_sparse_infill_polylines_for_anchoring`: what bridges in the layer above may lie on
    pub fn sparse(&self, k: usize) -> Result<Shape, Trouble> {
        let mut out = Shape::default();
        for g in self.fillings(k)?.iter().filter(|g| g.kind == kind::INTERNAL) {
            for area in g.areas.apart() {
                let mut pen = self.pen(k, g);
                if let Ok(Lines::Even(lines)) = pen.fill(&area, &g.more) {
                    lines.iter().for_each(|l| out.push(l));
                }
            }
        }
        Ok(out)
    }
    /// `PrintObject::infill` and `ironing`
    pub fn fill(&mut self) -> Result<(), Trouble> {
        let last = self.layers.len().saturating_sub(1);
        let made = par::map(self.layers.len(), |k| Ok((self.lines(k)?, self.iron(k, k == last)?)));
        let made = made.into_iter().collect::<Result<Vec<_>, Trouble>>()?;
        par::change(&mut self.layers, |k, l| {
            let (lines, iron) = &made[k];
            let mut to = Sorter::new(l);
            for (region, p) in lines {
                to.put(*region, p);
            }
            to.gaps();
            for (region, p) in iron {
                to.put(*region, p);
            }
            let (fills, islands) = (to.fills, to.islands);
            for (p, f) in l.parts.iter_mut().zip(fills) {
                p.fills = f;
            }
            l.islands = islands;
        });
        Ok(())
    }
    /// `Layer::make_fills`: the lines of each area, and which region they belong to
    fn lines(&self, k: usize) -> Result<Vec<(usize, Plastic)>, Trouble> {
        let mut out = vec![];
        let clockwise = self.source.fixed.prefer_clockwise_movements;
        for g in self.fillings(k)? {
            let how = &g.how;
            let arachne = self.source.set.perimeter_generator == 1;
            let thick = arachne && how.pattern == CONCENTRIC || how.pattern == ENSURING;
            for area in g.areas.apart() {
                let mut pen = Pen { thick, clockwise, ..self.pen(k, &g) };
                let Ok(lines) = pen.fill(&area, &g.more) else { continue };
                let any = match &lines {
                    Lines::Even(l) => !l.ends.is_empty(),
                    Lines::Thick(l) => !l.is_empty(),
                };
                if !any {
                    continue;
                }
                // Sparse infill has the width it was asked for.
                let plain = !is_solid(g.kind) && !how.bridge;
                let flow = if plain { how.flow } else { how.flow.with_spacing(pen.spacing as f32)? };
                let volume = flow.volume()?;
                let sorted = matches!(how.pattern, MONOTONIC | MONOTONIC_LINES | CONCENTRIC | ENSURING);
                let mut all = vec![];
                match lines {
                    Lines::Even(lines) => {
                        let crossing =
                            matches!(how.pattern, GRID | TRIANGLES | STARS | CUBIC | ADAPTIVE | SUPPORT_CUBIC);
                        let how = How {
                            volume,
                            width: flow.width,
                            height: how.flow.height,
                            role: how.role,
                            crossing: crossing as u16,
                            wall: -1,
                        };
                        let valid = lines.iter().filter(|l| l.len() > 1);
                        all.extend(valid.map(|l| Plastic::Path(Path { points: l.to_vec(), how }, !clockwise)));
                    }
                    Lines::Thick(lines) => {
                        let flow = how.flow.with_spacing(pen.spacing as f32)?;
                        for l in lines.iter().filter(|l| l.points.len() > 1) {
                            let (step, same) = (scale(0.05) as f32, scale(EPSILON) as f32);
                            let row = pieces(l, how.role, &flow, step, same, -1)?;
                            if let (Some(a), Some(b)) = (row.first(), row.last()) {
                                let round = a.first() == b.last();
                                all.push(if round { Plastic::Loop(row, false) } else { Plastic::Row(row) });
                            }
                        }
                        if all.is_empty() {
                            continue;
                        }
                    }
                }
                out.push((g.region, Plastic::All(all, !sorted)));
            }
        }
        Ok(out)
    }
    /// `Layer::make_ironing`
    fn iron(&self, k: usize, topmost: bool) -> Result<Vec<(usize, Plastic)>, Trouble> {
        let l = &self.layers[k];
        let s = &self.source;
        // By nozzle, distance of lines, height, speed and angle
        let mut all: Vec<([f64; 5], usize)> = vec![];
        for (i, (p, r)) in l.parts.iter().zip(&s.regions).enumerate() {
            let tops = r.top_solid_layers > 0 && (r.ironing_type == 0 || r.ironing_type == 1 && topmost);
            if !p.slices.kinds.is_empty() && r.ironing && (r.ironing_type == 2 || tops) {
                let height = s.set.layer_height * 0.01 * r.ironing_flowrate;
                let angle = r.fill_angle * PI / 180.0;
                all.push(([r.solid_infill_extruder as f64, r.ironing_spacing, height, r.ironing_speed, angle], i));
            }
        }
        sort(&mut all, |a, b| a.0 < b.0);
        let mut out = vec![];
        for some in all.chunk_by(|a, b| a.0 == b.0) {
            let ([nozzle, spacing, height, _, angle], region) = some[0];
            let nozzle = s.fixed.nozzle_diameter.0[nozzle as usize - 1];
            let (mut areas, mut inner) = (Shape::default(), Shape::default());
            for (_, i) in some {
                let (p, r) = (&l.parts[*i], &s.regions[*i]);
                let all = r.ironing_type == 2;
                let solid = r.fill_density > 95.0;
                let gap = |k: &u8| {
                    !solid && *k == kind::INTERNAL || matches!(*k, kind::INTERNAL_BRIDGE | kind::INTERNAL_VOID)
                };
                if all && !p.fill.kinds.iter().any(gap) {
                    p.slices.islands.shape.iter().for_each(|p| areas.push(p));
                    continue;
                }
                let kinds = if all { &[kind::TOP, kind::BOTTOM][..] } else { &[kind::TOP] };
                p.slices.of(kinds).iter().for_each(|p| areas.push(p));
                if all {
                    p.fill.of(&[kind::INTERNAL_SOLID]).iter().for_each(|p| inner.push(p));
                }
            }
            let areas = with(|t| {
                if !inner.ends.is_empty() || some.len() > 1 {
                    inner.iter().for_each(|p| areas.push(p));
                    areas = t.offset(&areas, 10.0);
                }
                let within = t.offset_islands(&l.shape, -(scale(0.5 * nozzle) as f32));
                t.common_ex(&areas, &within)
            });
            let height = height * spacing / nozzle;
            let width = (nozzle as f32 as f64 + height as f32 as f64 * (1.0 - 0.25 * PI)) as f32;
            for area in areas.apart() {
                let mut pen = Pen {
                    o: self,
                    pattern: ROWS,
                    layer: k,
                    z: l.z,
                    height: l.height,
                    spacing,
                    angle: (angle + 0.25 * PI) as f32,
                    longest: whole32(scale(3.0 * spacing)),
                    open: 0.0,
                    density: 1.0,
                    anchor: 1000.0,
                    most: 1000.0,
                    adjust: false,
                    one_way: true,
                    thick: false,
                    clockwise: false,
                };
                let Ok(Lines::Even(lines)) = pen.fill(&area, &crate::inside::PLAIN) else { continue };
                if lines.ends.is_empty() {
                    continue;
                }
                let how = How {
                    volume: nozzle * height,
                    width,
                    height: height as f32,
                    role: role::INFILL | role::SOLID | IRONING | role::EXTERNAL,
                    crossing: 0,
                    wall: -1,
                };
                let valid = lines.iter().filter(|l| l.len() > 1);
                let all = valid.map(|l| Plastic::Path(Path { points: l.to_vec(), how }, true)).collect();
                out.push((region, Plastic::All(all, false)));
            }
        }
        Ok(out)
    }
}

/// `insert_fills_into_islands`: finds out to which island lines belong
struct Sorter<'a> {
    l: &'a Layer,
    contours: Vec<&'a [Pt]>,
    /// The areas of each region, and those that belong to several
    areas: Vec<[Vec<(Bounds, Islands)>; 2]>,
    fills: Vec<Vec<Plastic>>,
    islands: Vec<Vec<crate::object::Island>>,
}
impl Sorter<'_> {
    fn new(l: &Layer) -> Sorter<'_> {
        let of = |s: &Islands| s.apart().into_iter().map(|s| (Bounds::of(s.shape.get(0)), s)).collect::<Vec<_>>();
        Sorter {
            l,
            contours: l.shape.each().map(|r| l.shape.shape.get(r.start)).collect(),
            areas: l.parts.iter().map(|p| [of(&p.inside), of(&p.shared)]).collect(),
            fills: l.parts.iter().map(|_| vec![]).collect(),
            islands: l.islands.clone(),
        }
    }
    fn put(&mut self, region: usize, p: &Plastic) {
        let at = self.fills[region].len();
        self.fills[region].push(p.clone());
        let Plastic::All(all, _) = p else { return };
        let Some(first) = all.first().map(|p| p.ends()[0]) else { return };
        if let Some((slice, i)) = self.find(first) {
            add(&mut self.islands[slice][i].fills, region, at..at + 1);
        }
    }
    /// The slice of the layer and which of its islands a point is in
    fn find(&self, p: Pt) -> Option<(usize, usize)> {
        let within = |i: &usize| {
            let b = self.l.bounds[*i].0;
            p.x >= b[0] && p.x < b[2] && p.y >= b[1] && p.y < b[3] && point_in(p, self.contours[*i]) != 0
        };
        let slice = (0..self.contours.len()).rev().find(within)?;
        let islands = &self.islands[slice];
        if islands.len() == 1 {
            return Some((slice, 0));
        }
        let area = |i: usize, k: usize| {
            let one = &islands[i];
            match one.whose {
                Some(r) => &self.areas[r][0][k],
                None => &self.areas[one.region][1][k],
            }
        };
        let all = || islands.iter().enumerate().flat_map(|(i, one)| one.areas.clone().map(move |k| (i, k)));
        let mut inside = all().filter(|(i, k)| {
            let (b, s) = area(*i, *k);
            b.contains(p) && holds(s, p)
        });
        if let Some((i, _)) = inside.next() {
            return Some((slice, i));
        }
        let mut near: Vec<(f64, usize, usize)> = all().map(|(i, k)| (box_distance2(&area(i, k).0, p), i, k)).collect();
        sort(&mut near, |a, b| a.0 < b.0);
        let mut best = (f64::MAX, None);
        for (d, i, k) in near {
            if d > best.0 {
                break;
            }
            let d = distance2(&area(i, k).1, p);
            if d < best.0 {
                best = (d, Some(i));
            }
        }
        best.1.map(|i| (slice, i))
    }
    /// Adds what fills gaps between walls, and puts what belongs to each island in order.
    fn gaps(&mut self) {
        for one in self.islands.iter_mut().flatten() {
            if !one.gaps.is_empty() {
                let to = &mut self.fills[one.region];
                to.push(Plastic::All(self.l.parts[one.region].gaps[one.gaps.clone()].to_vec(), true));
                add(&mut one.fills, one.region, to.len() - 1..to.len());
            }
            sort_fills(&mut one.fills);
        }
    }
}
fn add(to: &mut Vec<(usize, Span)>, region: usize, s: Span) {
    match to.last_mut() {
        Some((r, last)) if *r == region && last.end == s.start => last.end = s.end,
        _ => to.push((region, s)),
    }
}
/// Puts them in order, and makes one of those that follow each other.
fn sort_fills(all: &mut Vec<(usize, Span)>) {
    let mut some = std::mem::take(all);
    // No two begin at the same place.
    some.sort_by_key(|(r, s)| (*r, s.start));
    some.into_iter().for_each(|(r, s)| add(all, r, s));
}
