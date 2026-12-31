//! The walls of a region of a layer: PrusaSlicer's `PerimeterGenerator`, with walls of equal width or those of Arachne, thin walls,
//! gaps between them, and more walls over overhangs

use crate::arachne::Line as Wall;
use crate::clipper::{Clipper, Fill, Kind, Op, Outlines, Pt, Pz};
use crate::ensure::Thick;
use crate::external;
use crate::fuzzy::{self, Fuzzy};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::lines::{distance2, foot, Lines};
use crate::medial::axis;
use crate::memo::{self, size_of_shape, Maker};
use crate::nested;
use crate::offset::Corner;
use crate::ops::{area, Islands};
use crate::plastic::{self, chain, gap2, in_order, length, of_width, pieces, role, Flow, How, Path, Plastic, TooThin};
use crate::rows::scale;
use crate::surfaces::with;
use crate::variable::Variable;
use crate::walls::{Shape, Tools};
use std::collections::BTreeSet;
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    pub outer: Flow,
    pub inner: Flow,
    /// Of lines over air
    pub bridge: Flow,
    pub solid: Flow,
    pub height: f64,
    /// In nanometres
    pub resolution: f64,
    pub nozzle: f64,
    /// By how much infill goes into the walls: in percent if there is a 1
    pub overlap: f64,
    pub overlap_percent: i32,
    pub layer: i32,
    /// Of infill, in millimetres
    pub infill_width: f64,
    pub fuzzy: Fuzzy,
    pub walls: i32,
    /// `TopOnePerimeterType`: 0 no, 1 on all tops, 2 on the topmost layer
    pub one_on_top: i32,
    pub one_on_first: i32,
    pub arachne: i32,
    pub spiral: i32,
    pub overhangs: i32,
    /// Whether lines over air are told apart, and whether there are more walls there
    pub detect: i32,
    pub extra: i32,
    pub gaps: i32,
    pub thin: i32,
    pub outer_first: i32,
    pub brim: i32,
    pub hollow: i32,
    pub variable: Variable,
}

/// What comes of the surfaces of a region, and where that of each one ends
#[derive(Default, Debug, PartialEq)]
pub struct Made {
    pub walls: Vec<Plastic>,
    pub gaps: Vec<Plastic>,
    pub fill: Islands,
    pub ends: Vec<[u32; 3]>,
}

/// A wall, and those that are inside of it
struct Loop {
    p: Vec<Pt>,
    contour: bool,
    depth: i32,
    inside: Vec<Loop>,
}

/// `surfaces`: with how many walls more each has. `lower`, `upper`: the layers next to this one
pub fn make(
    surfaces: &[(Islands, i32)],
    lower: Option<&Islands>,
    upper: Option<&Islands>,
    regions: &[(Islands, Fuzzy)],
    s: &Settings,
) -> Arc<Result<Made, TooThin>> {
    let key = || {
        let mut k = Maker::new(17);
        for (area, more) in surfaces {
            k.islands(area);
            k.word(*more as u64);
        }
        for o in [lower, upper] {
            k.word(o.is_some() as u64);
            o.into_iter().for_each(|o| k.islands(o));
        }
        for (area, f) in regions {
            k.islands(area);
            f.key(&mut k);
        }
        k.word(regions.len() as u64);
        s.key(&mut k, regions.is_empty() && s.fuzzy.kind == 0);
        k.done()
    };
    let bytes = |m: &Result<Made, TooThin>| m.as_ref().map_or(0, Made::bytes);
    memo::known(key, bytes, || {
        for f in [&s.inner, &s.outer, &s.bridge] {
            f.volume()?;
        }
        with(|t| {
            let mut r = Region { t, s, regions, lower, upper, below: None, made: Made::default() };
            for (area, more) in surfaces {
                if s.arachne != 0 && s.spiral == 0 {
                    r.arachne(area, *more)?;
                } else {
                    r.classic(area, *more)?;
                }
                let m = &mut r.made;
                m.ends.push([m.walls.len() as u32, m.gaps.len() as u32, m.fill.each().count() as u32]);
            }
            Ok(r.made)
        })
    })
}
impl Made {
    fn bytes(&self) -> usize {
        let paths = self.walls.iter().chain(&self.gaps).flat_map(Plastic::paths);
        paths.map(|p| p.points.len() * 8 + 80).sum::<usize>() + size_of_shape(&self.fill.shape)
    }
}
impl Settings {
    fn key(&self, k: &mut Maker, smooth: bool) {
        self.fuzzy.key(k);
        for f in [&self.outer, &self.inner, &self.bridge, &self.solid] {
            [f.width, f.height, f.spacing, f.nozzle].iter().for_each(|v| k.float(*v));
            k.word(f.bridge as u64);
        }
        let real = [self.height, self.resolution, self.nozzle, self.overlap, self.infill_width];
        real.iter().for_each(|v| k.word(v.to_bits()));
        self.variable.key(k);
        let whole = [
            self.overlap_percent,
            // The layer only matters for the first ones and for random numbers.
            if smooth { self.layer.min(1) } else { self.layer },
            self.walls,
            self.one_on_top,
            self.one_on_first,
            self.arachne,
            self.spiral,
            self.overhangs,
            self.detect,
            self.extra,
            self.gaps,
            self.thin,
            self.outer_first,
            self.brim,
            self.hollow,
        ];
        whole.iter().for_each(|v| k.word(*v as u64));
    }
    /// `ext_perimeter_spacing2`: from the outer wall to the next
    fn between(&self) -> i32 {
        whole32(((0.5f32 * (self.outer.spacing + self.inner.spacing)) / 0.000001f32) as f64)
    }
    fn overlap(&self, of: f64) -> f64 {
        if self.overlap_percent != 0 {
            of * self.overlap / 100.0
        } else {
            self.overlap
        }
    }
}

fn grow(t: &mut Tools, s: &Shape, by: f64) -> Shape {
    t.offset(s, by as f32)
}
fn size(s: &Shape) -> f64 {
    s.iter().fold(0.0, |a, p| a + area(p))
}
fn push_all(to: &mut Shape, s: &Shape) {
    s.iter().for_each(|p| to.push(p));
}
/// `ApplySafetyOffset`
fn safe(t: &mut Tools, s: &Shape) -> Shape {
    t.each_offset(s, 10.0, true)
}
fn diff_ex(t: &mut Tools, a: &Shape, b: &Shape) -> Islands {
    t.cut_ex(Op::Difference, a, b, Fill::NonZero)
}
fn diff_safe(t: &mut Tools, a: &Shape, b: &Shape) -> Islands {
    let b = safe(t, b);
    diff_ex(t, a, &b)
}
fn cut(t: &mut Tools, op: Op, a: &Shape, b: &Shape) -> Shape {
    t.cut(op, a, b, Fill::NonZero)
}
/// `clip_clipper_polygons_with_subject_bbox`
fn near(s: &Shape, b: Bounds) -> Shape {
    let mut out = Shape::default();
    s.iter().map(|p| b.near(p)).filter(|p| !p.is_empty()).for_each(|p| out.push(&p));
    out
}
fn around(s: &Shape) -> Bounds {
    Bounds::of(&s.points).wider(100.0)
}
fn each_axis(t: &mut Tools, s: &Islands, least: f64, most: f64) -> Vec<Thick> {
    s.each().flat_map(|r| axis(t, &s.some(r), least, most).0).collect()
}
fn paths(lines: Vec<Vec<Pt>>, how: How) -> impl Iterator<Item = Path> {
    lines.into_iter().filter(|l| l.len() >= 2).map(move |points| Path { points, how })
}

struct Region<'a> {
    t: &'a mut Tools,
    s: &'a Settings,
    /// Parts whose outside looks different
    regions: &'a [(Islands, Fuzzy)],
    lower: Option<&'a Islands>,
    upper: Option<&'a Islands>,
    /// The lower layer, as far as lines hold on it
    below: Option<Shape>,
    made: Made,
}
impl Region<'_> {
    fn below(&mut self) -> Shape {
        if self.s.overhangs == 0 {
            return Shape::default();
        }
        let Some(lower) = self.lower else { return Shape::default() };
        let by = scale(self.s.nozzle / 2.0) as f32;
        self.below.get_or_insert_with(|| self.t.offset_islands(lower, by)).clone()
    }
    /// The last steps for both kinds of walls. `count`: how many there are
    fn finish(&mut self, mut fill: Islands, below: &Shape, count: i32) -> Result<(), TooThin> {
        if self.s.extra != 0 && self.lower.is_some() {
            let (more, filled) = over_air(self.t, &fill, below, count, &self.s.bridge)?;
            if !more.is_empty() {
                let more = more.into_iter().flatten().map(|p| Plastic::Path(p, true));
                match self.made.walls.last_mut() {
                    Some(Plastic::All(all, _)) => drop(all.splice(0..0, more)),
                    _ => self.made.walls.push(Plastic::All(more.collect(), true)),
                }
                fill = diff_ex(self.t, &fill.shape, &filled);
            }
        }
        self.made.fill.append(&fill);
        Ok(())
    }

    // ---- Walls of equal width

    fn classic(&mut self, surface: &Islands, more: i32) -> Result<(), TooThin> {
        let s = self.s;
        let (width, spacing) = (s.inner.width_nm(), s.inner.spacing_nm());
        let (outer_width, outer_spacing) = (s.outer.width_nm(), s.outer.spacing_nm());
        let (between, solid) = (s.between(), s.solid.spacing_nm());
        let least = whole32(spacing as f64 * (1.0 - 0.4));
        let outer_least = whole32(outer_spacing as f64 * (1.0 - 0.4));
        let below = self.below();
        let t = &mut *self.t;

        // The number of the last wall, from 0
        let mut last_loop = s.walls + more - 1;
        let one = s.one_on_top != 0 && self.upper.is_none() || s.one_on_first != 0 && s.layer == 0;
        if last_loop > 0 && one {
            last_loop = 0;
        }
        let simple = t.simplify(&surface.shape, s.resolution);
        let mut last = t.union_ex(&simple, Fill::NonZero);
        let (mut gaps, mut tops, mut clip) = (Islands::default(), Islands::default(), Islands::default());
        if last_loop >= 0 {
            let mut contours: Vec<Vec<Loop>> = (0..=last_loop).map(|_| vec![]).collect();
            let mut holes: Vec<Vec<Loop>> = (0..=last_loop).map(|_| vec![]).collect();
            let mut thin = vec![];
            // One more than needed, for the gaps behind the last one
            for i in 0.. {
                let next;
                if i == 0 {
                    let half = outer_width as f64 / 2.0;
                    next = if s.thin != 0 {
                        let half_least = outer_least as f64 / 2.0;
                        t.offset2_ex(&last, -((half + half_least - 1.0) as f32), (half_least - 1.0) as f32)
                    } else {
                        t.offset_ex(&last, -(half as f32))
                    };
                    if s.thin != 0 {
                        let narrowest = whole32(scale((s.outer.nozzle / 3.0) as f64));
                        let wide = t.offset_islands(&next, half as f32 + 10.0);
                        let rest = diff_ex(t, &last.shape, &wide);
                        let by = (narrowest as f64 / 2.0) as f32;
                        let rest = t.offset2_ex(&rest, -by, by);
                        thin = each_axis(t, &rest, narrowest as f64, outer_width.wrapping_add(between) as f64);
                    }
                } else {
                    let distance = if i == 1 { between } else { spacing } as f64;
                    next = if s.thin != 0 {
                        let half = least as f64 / 2.0;
                        t.offset2_ex(&last, -((distance + half - 1.0) as f32), (half - 1.0) as f32)
                    } else {
                        t.offset_ex(&last, -(distance as f32))
                    };
                    if s.gaps != 0 {
                        let a = t.offset_islands(&last, -((0.5 * distance) as f32));
                        let b = t.offset_islands(&next, (0.5 * distance + 10.0) as f32);
                        gaps.append(&diff_ex(t, &a, &b));
                    }
                }
                let next = if i == 0 && s.spiral != 0 { largest(next) } else { next };
                if next.is_empty() {
                    last_loop = i - 1;
                    last = Islands::default();
                    break;
                }
                if i > last_loop {
                    break;
                }
                for (p, hole) in next.shape.iter().zip(&next.hole) {
                    let l = Loop { p: p.to_vec(), contour: *hole == 0, depth: i, inside: vec![] };
                    let all = if *hole == 0 { &mut contours } else { &mut holes };
                    all[i as usize].push(l);
                }
                last = next;
                // Only one wall around tops
                if let Some(upper) = self.upper.filter(|_| i == 0 && i != last_loop && s.one_on_top == 1) {
                    let inner = spacing.wrapping_mul(s.walls - 1) as f64;
                    let limit = if s.walls <= 1 { 0.0 } else { 0.9 * inner };
                    let by = if s.walls == 0 { 0.0 } else { 1.5 * (outer_width as f64 + inner) };
                    let by = if by > limit { by - limit } else { 0.0 };
                    let narrowest = (outer_spacing as f32 / 2.0 + (0.00001 / 0.000001) as f32).max(width as f32);
                    let bounds = around(&last.shape);
                    let held = match self.lower {
                        Some(lower) => {
                            let by = 1.5f32 * outer_spacing.max(width) as f32;
                            let bridges = diff_safe(t, &last.shape, &near(&lower.shape, bounds));
                            let bridges = t.offset_ex(&bridges, by);
                            diff_safe(t, &last.shape, &bridges.shape)
                        }
                        None => last.clone(),
                    };
                    let above = t.offset(&near(&upper.shape, bounds), narrowest);
                    let top = diff_safe(t, &held.shape, &above);
                    if !top.is_empty() {
                        clip = t.offset_ex(&last, -(outer_spacing as f32));
                        let wide = t.offset_ex(&top, by as f32 + narrowest - outer_spacing as f32 / 2.0);
                        let rest = diff_safe(t, &last.shape, &wide.shape);
                        let gap = diff_ex(t, &top.shape, &clip.shape);
                        tops = diff_safe(t, &clip.shape, &rest.shape);
                        let by = (outer_spacing as f64 / 2.0 - s.infill_width / 2.0) as f32;
                        clip = t.offset_ex(&last, by);
                        last = t.cut_ex(Op::Intersection, &rest.shape, &last.shape, Fill::NonZero);
                        if s.gaps != 0 {
                            last = t.cut_ex(Op::Union, &last.shape, &gap.shape, Fill::NonZero);
                        }
                    }
                }
                if i == last_loop && (s.gaps == 0 || s.hollow != 0) {
                    break;
                }
            }
            nest(&mut contours, &mut holes, last_loop);
            let outer = if contours.is_empty() { vec![] } else { contours.swap_remove(0) };
            let mut all = self.traverse(&outer, &below, thin)?;
            if s.outer_first != 0 || s.layer == 0 && s.brim != 0 {
                let mut turned = Plastic::All(all, true);
                turned.reverse();
                let Plastic::All(a, _) = turned else { unreachable!() };
                all = a;
            }
            if !all.is_empty() {
                self.made.walls.push(Plastic::All(all, true));
            }
        }
        let t = &mut *self.t;
        if !gaps.is_empty() {
            let min = 0.2 * width as f64 * (1.0 - 0.4);
            let max = 2.0 * spacing as f64;
            let open = t.offset2_ex(&gaps, -((min / 2.0) as f32), (min / 2.0) as f32);
            let wide = t.offset2_ex(&gaps, -((max / 2.0) as f32), (max / 2.0 + 10.0) as f32);
            let gaps = diff_ex(t, &open.shape, &wide.shape);
            let lines = each_axis(t, &gaps, min, max);
            if !lines.is_empty() {
                let mut filled = vec![];
                of_width(&lines, role::THIN, &s.solid, -1, &mut filled)?;
                let covered = t.covered(&filled, 10.0);
                last = diff_ex(t, &last.shape, &covered);
                self.made.gaps.append(&mut filled);
            }
        }
        let inset = match last_loop {
            ..0 => 0,
            0 => outer_spacing / 2,
            _ => spacing / 2,
        };
        let overlap = if inset > 0 { whole32(s.overlap(inset as f64 + solid as f64 / 2.0)) } else { 0 };
        let inset = inset - overlap;
        let half = whole32(solid as f64 * (1.0 - 0.4)) as f64 / 2.0;
        let mut simple = Shape::default();
        last.each().for_each(|r| push_all(&mut simple, &t.simplify(&last.some(r).shape, s.resolution)));
        let fill = t.union_ex(&simple, Fill::NonZero);
        let mut fill = t.offset2_ex(&fill, (-inset as f64 - half) as f32, half as f32);
        if !tops.is_empty() {
            let wide = t.offset_ex(&tops, outer_spacing as f32 / 2.0);
            let tops = t.cut_ex(Op::Intersection, &clip.shape, &wide.shape, Fill::NonZero);
            let tops = t.offset_ex(&tops, overlap as f32);
            fill = t.cut_ex(Op::Union, &fill.shape, &tops.shape, Fill::NonZero);
        }
        self.finish(fill, &below, last_loop + 1)
    }

    /// `traverse_loops_classic`: loops with all that is in them, inner ones first in contours and last in holes
    fn traverse(&mut self, loops: &[Loop], below: &Shape, thin: Vec<Thick>) -> Result<Vec<Plastic>, TooThin> {
        let s = self.s;
        let mut all = vec![];
        for l in loops {
            let outer = l.depth == 0;
            let own = role::PERIMETER | if outer { role::EXTERNAL } else { 0 };
            let flow = if outer { &s.outer } else { &s.inner };
            let how = How { height: s.height as f32, ..flow.how(own, l.depth)? };
            let p = &fuzzy::around(&l.p, (s.layer, l.depth as u32, l.contour), &s.fuzzy, self.regions);
            let mut parts: Vec<Path>;
            if s.detect != 0 {
                let mut one = Shape::default();
                one.push(p);
                let near = near(below, around(&one));
                parts = paths(self.t.cut_around(Op::Intersection, &one, &near), how).collect();
                let over = s.bridge.how(own | role::BRIDGE, l.depth)?;
                parts.extend(paths(self.t.cut_around(Op::Difference, &one, &near), over));
                let Some(first) = parts.first().map(Path::first) else { continue };
                parts = in_order(parts, first);
            } else {
                let points = p.iter().chain(&p[..1]).copied().collect();
                parts = vec![Path { points, how }];
            }
            // Whether there is no contour in it
            let inner = l.contour && !l.inside.iter().any(|l| l.contour);
            all.push(Plastic::Loop(parts, inner));
        }
        of_width(&thin, role::PERIMETER | role::EXTERNAL, &s.outer, 0, &mut all)?;
        let order = chain(&all, Pt::new(0, 0));
        let mut all: Vec<Option<Plastic>> = all.into_iter().map(Some).collect();
        let mut out = vec![];
        for (k, turned) in order {
            let Some(mut e) = all[k as usize].take() else { continue };
            let Some(l) = loops.get(k as usize) else {
                if turned {
                    e.reverse();
                }
                out.push(e);
                continue;
            };
            let mut inside = self.traverse(&l.inside, below, vec![])?;
            if let Plastic::Loop(p, _) | Plastic::Row(p) = &mut e {
                let a = plastic::area(p);
                if if l.contour { a < 0.0 } else { a > 0.0 } {
                    plastic::turn(p);
                }
            }
            if l.contour {
                out.append(&mut inside);
                out.push(e);
            } else {
                out.push(e);
                out.append(&mut inside);
            }
        }
        Ok(out)
    }

    // ---- Walls whose width changes

    fn arachne(&mut self, surface: &Islands, more: i32) -> Result<(), TooThin> {
        let s = self.s;
        let (width, spacing) = (s.inner.width_nm(), s.inner.spacing_nm());
        let (outer_width, outer_spacing) = (s.outer.width_nm(), s.outer.spacing_nm());
        let solid = s.solid.spacing_nm();
        let below = self.below();
        let mut loops = s.walls + more - 1;
        if loops > 0 && (s.one_on_top == 2 && self.upper.is_none() || s.one_on_first != 0 && s.layer == 0) {
            loops = 0;
        }
        let inner_loops = if s.one_on_top == 1 && self.upper.is_some() { loops - 1 } else { -1 };
        if s.one_on_top == 1 {
            loops = 0;
        }
        let simple = self.t.simplify(&surface.shape, s.resolution);
        let by = outer_width as f64 / 2.0 - outer_spacing as f64 / 2.0;
        let last = self.t.shrink_ex(&simple, -(by as f32)).shape;
        let first = s.variable.walls(self.t, &last, (outer_spacing, spacing), loops + 1, s.height);
        let mut walls = first.0.clone();
        let mut inside = self.t.union_ex(&first.1, Fill::NonZero);
        if let Some(upper) = self.upper.filter(|_| inner_loops >= 0) {
            let bounds = if inside.is_empty() { Bounds([0; 4]).wider(100.0) } else { around(&inside.shape) };
            let mut top = diff_ex(self.t, &inside.shape, &near(&upper.shape, bounds));
            if !top.is_empty() {
                let t = &mut *self.t;
                if let Some(lower) = self.lower {
                    let bridges = diff_ex(t, &top.shape, &near(&lower.shape, bounds));
                    let bridges = t.offset_ex(&bridges, outer_spacing.max(width) as f32);
                    top = diff_ex(t, &top.shape, &bridges.shape);
                }
                let narrowest = (outer_spacing as f32 / 4.0 + (0.00001 / 0.000001) as f32).max(width as f32 / 4.0);
                let wide = t.offset2_ex(&top, -narrowest, narrowest + width as f32);
                let rest = diff_ex(t, &inside.shape, &wide.shape);
                let top = t.cut_ex(Op::Intersection, &wide.shape, &inside.shape, Fill::NonZero);
                let inner = s.variable.walls(t, &rest.shape, (spacing, spacing), inner_loops + 1, s.height);
                let shift = !walls.is_empty() as u32;
                let mut inner_walls = inner.0.clone();
                inner_walls.iter_mut().flatten().for_each(|l| l.inset += shift);
                walls.extend(inner_walls);
                inside = self.t.cut_ex(Op::Union, &top.shape, &inner.1, Fill::NonZero);
            } else {
                let both = s.variable.walls(self.t, &last, (outer_spacing, spacing), inner_loops + 2, s.height);
                walls = both.0.clone();
                inside = self.t.union_ex(&both.1, Fill::NonZero);
            }
        }
        let count = walls.len() as i32;
        let all = self.lines(&nested::in_order(&walls, s.outer_first != 0), &below)?;
        if !all.is_empty() {
            self.made.walls.push(Plastic::All(all, true));
        }
        let t = &mut *self.t;
        let half = if count == 1 { s.between() } else { spacing } as f64 / 2.0;
        let deep = |r: std::ops::Range<usize>| {
            let one = inside.some(r).shape;
            crate::deep::deeper(&one.points, &one.ends, half)
        };
        if !inside.each().any(deep) && t.offset_ex(&inside, -(half as f32)).is_empty() {
            inside = Islands::default();
        }
        let inset = match count {
            0 => 0,
            1 => outer_spacing,
            _ => spacing,
        };
        let inset = whole32(scale(s.overlap(inset as f64 * 0.000001)));
        let mut simple = Shape::default();
        inside.each().for_each(|r| push_all(&mut simple, &t.simplify(&inside.some(r).shape, s.resolution)));
        let half = whole32(solid as f64 * (1.0 - 0.4)) as f64 / 2.0;
        let fill = t.union_ex(&simple, Fill::NonZero);
        let fill = t.offset2_ex(&fill, (-half) as f32, (inset as f64 + half) as f32);
        self.finish(fill, &below, count)
    }

    /// `traverse_extrusions`
    fn lines(&mut self, walls: &[(&Wall, bool)], below: &Shape) -> Result<Vec<Plastic>, TooThin> {
        let s = self.s;
        let step = scale(0.05) as f32;
        let mut out = vec![];
        for &(wall, contour) in walls {
            let own = role::PERIMETER | if wall.inset == 0 { role::EXTERNAL } else { 0 };
            let flow = if wall.inset == 0 { &s.outer } else { &s.inner };
            let index = wall.inset as i32;
            let place = (s.layer, wall.inset, !wall.closed || contour);
            let line = &fuzzy::apply(wall, place, &s.fuzzy, self.regions, |l, f| fuzzy::line(l, f, s.layer));
            let mut parts: Vec<Path> = vec![];
            if s.detect != 0 {
                let path: Vec<Pz> = line.j.iter().map(|j| j.p.at(j.w)).collect();
                let points: Vec<Pt> = line.j.iter().map(|j| j.p).collect();
                let area = near(below, Bounds::of(&points).wider(100.0));
                for (op, role, flow) in [(Op::Intersection, own, flow), (Op::Difference, own | role::BRIDGE, &s.bridge)]
                {
                    for p in cut_wide(op, &path, &area) {
                        parts.extend(pieces(&thick(&p), role, flow, step, 100.0, index)?);
                    }
                }
                let Some(first) = parts.first().map(Path::first) else { continue };
                let start = if line.closed { first } else { loose_end(&parts, first) };
                parts = in_order(parts, start);
            } else {
                let path: Vec<Pz> = line.j.iter().map(|j| j.p.at(j.w)).collect();
                parts = pieces(&thick(&path), own, flow, step, 100.0, index)?;
            }
            if parts.is_empty() {
                continue;
            }
            if line.closed {
                if contour == (plastic::area(&parts) < 0.0) {
                    plastic::turn(&mut parts);
                }
                out.push(Plastic::Loop(parts, false));
                continue;
            }
            let mut row: Vec<Path> = vec![];
            for p in parts {
                if row.last().is_some_and(|l| l.last() != p.first()) {
                    out.push(Plastic::Row(std::mem::take(&mut row)));
                }
                row.push(p);
            }
            out.push(Plastic::Row(row));
        }
        Ok(out)
    }
}
/// `to_thick_polyline`
fn thick(p: &[Pz]) -> Thick {
    let width = p.windows(2).flat_map(|w| [w[0].z as f64, w[1].z as f64]).collect();
    Thick { points: p.iter().map(|p| p.flat()).collect(), width, ends: [false; 2] }
}
/// Where to begin with an open line that was cut: at an end of it, rather one that is not over air
fn loose_end(parts: &[Path], first: Pt) -> Pt {
    let mut ends: Vec<(Pt, u32, bool)> = vec![];
    for p in parts {
        for q in [p.first(), p.last()] {
            let k = ends.iter().position(|e| e.0 == q).unwrap_or(ends.len());
            if k == ends.len() {
                ends.push((q, 0, false));
            }
            ends[k].1 += 1;
            ends[k].2 |= p.how.role & role::BRIDGE != 0;
        }
    }
    let mut start = first;
    for e in ends.iter().filter(|e| e.1 == 1) {
        start = e.0;
        if !e.2 {
            break;
        }
    }
    start
}

/// `clip_extrusion`: cuts a line whose width is its height
fn cut_wide(op: Op, line: &[Pz], area: &Shape) -> Vec<Vec<Pz>> {
    let mut c = Clipper::<i32>::new();
    c.fill = Some(Box::new(|_, ends, at| {
        let (a, b) = if ends[0].z <= 0 && ends[1].z <= 0 { (ends[2], ends[3]) } else { (ends[0], ends[1]) };
        if a.z <= 0 && b.z <= 0 {
            at.z = 0;
            return;
        }
        // The original takes the width for a third direction here.
        let far = |p: Pz| {
            let of = |a: i32, b: i32| a.wrapping_sub(b) as f64;
            let (x, y, z) = (of(p.x, a.x), of(p.y, a.y), of(p.z, a.z));
            x * x + y * y + z * z
        };
        let t = (far(*at) / far(b)).sqrt();
        at.z = a.z.wrapping_add(whole32(b.z.wrapping_sub(a.z) as f64 * t));
    }));
    c.add_path(line, Kind::Subject, false);
    for p in area.iter() {
        let p: Vec<Pz> = p.iter().map(|p| p.at(0)).collect();
        c.add_path(&p, Kind::Clip, true);
    }
    let mut found = Outlines::<i32>::default();
    c.execute_tree(op, Fill::NonZero, Fill::NonZero, &mut found);
    let mut all: Vec<Vec<Pz>> = found.iter().map(|(_, p)| p.to_vec()).collect();
    // Corners of the area have no width yet.
    for p in all.iter_mut().flatten().filter(|p| p.z == 0 && line.len() > 2) {
        let at = p.flat();
        let mut best = (f64::MAX, 0);
        for (i, w) in line.windows(2).enumerate() {
            let d = distance2(at, (w[0].flat(), w[1].flat()));
            if d < best.0 {
                best = (d, i);
            }
        }
        let (a, b) = (line[best.1], line[best.1 + 1]);
        let on = foot(at, a.flat(), b.flat());
        let part = gap2(on, a.flat()).sqrt() / gap2(b.flat(), a.flat()).sqrt();
        p.z = whole32(a.z as f64 + part * b.z.wrapping_sub(a.z) as f64);
    }
    all
}

/// `keep_largest_contour_only`
fn largest(s: Islands) -> Islands {
    let mut best = (0.0, None);
    for r in s.each() {
        let a = area(s.shape.get(r.start));
        if a > best.0 {
            best = (a, Some(r));
        }
    }
    best.1.map_or(s.clone(), |r| s.some(r))
}

/// Puts each wall into the one that is right around it.
fn nest(contours: &mut [Vec<Loop>], holes: &mut [Vec<Loop>], last: i32) {
    let within = |l: &Loop, o: &Loop| crate::clipper::point_in(l.p[0], &o.p) != 0;
    let last = last.max(-1);
    for d in 0..=last {
        let mut i = 0;
        while i < holes[d as usize].len() {
            let l = &holes[d as usize][i];
            let find = |all: &[Vec<Loop>], t: i32| Some((t, all[t as usize].iter().position(|o| within(l, o))?));
            let hole = (d + 1..=last).find_map(|t| find(holes, t));
            let contour = hole.is_none().then(|| (0..=last).rev().find_map(|t| find(contours, t))).flatten();
            let Some((t, j)) = hole.or(contour) else {
                i += 1;
                continue;
            };
            let l = holes[d as usize].remove(i);
            let all = if hole.is_some() { &mut *holes } else { &mut *contours };
            all[t as usize][j].inside.push(l);
        }
    }
    for d in (1..=last).rev() {
        let mut i = 0;
        while i < contours[d as usize].len() {
            let l = &contours[d as usize][i];
            let found = (0..d).rev().find_map(|t| Some((t, contours[t as usize].iter().position(|o| within(l, o))?)));
            let Some((t, j)) = found else {
                i += 1;
                continue;
            };
            let l = contours[d as usize].remove(i);
            contours[t as usize][j].inside.push(l);
        }
    }
}

// ---- More walls over air

/// `generate_extra_perimeters_over_overhangs`: lines for each part that hangs over, and the area that they fill. `count`: of walls
fn over_air(
    t: &mut Tools,
    fill: &Islands,
    lower: &Shape,
    count: i32,
    flow: &Flow,
) -> Result<(Vec<Vec<Path>>, Shape), TooThin> {
    let (width, spacing) = (flow.width_nm(), flow.spacing_nm());
    let reach = whole32(scale(3.0)).min(spacing.wrapping_mul(count + 1));
    let bounds = if fill.is_empty() { Bounds([0; 4]).wider(100.0) } else { around(&fill.shape) };
    let lower = near(lower, bounds);
    let over = cut(t, Op::Difference, &fill.shape, &lower);
    if over.ends.is_empty() {
        return Ok((vec![], Shape::default()));
    }
    let edges = lower.iter().flat_map(|p| (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()])));
    let edges = Lines::new(edges.collect());
    let how = flow.how(role::PERIMETER | role::BRIDGE, -1)?;
    let spacing = spacing as f64;
    let held = cut(t, Op::Intersection, &fill.shape, &lower);
    t.corner = Corner::Square;
    let wide = grow(t, &over, reach as f64 + 0.1 * width as f64);
    t.corner = Corner::Miter;
    let anchors = cut(t, Op::Difference, &held, &wide);
    let open = cut(t, Op::Difference, &fill.shape, &anchors);

    let mut left = Shape::default();
    let mut all: Vec<Vec<Path>> = vec![];
    let parts = t.union_ex(&open, Fill::NonZero);
    for r in parts.each() {
        let part = parts.some(r).shape;
        let wide = grow(t, &part, 1.1 * spacing);
        let narrow = grow(t, &part, -(0.1 * spacing));
        let air = cut(t, Op::Intersection, &part, &over);
        if air.ends.is_empty() {
            push_all(&mut left, &part);
            continue;
        }
        let mut lines: Vec<Path> = vec![];
        let anchor = cut(t, Op::Intersection, &wide, &anchors);
        let bit = grow(t, &part, 0.1 * spacing);
        let both = cut(t, Op::Union, &bit, &anchor);
        let mut wall = grow(t, &both, -spacing * 0.6);
        let hull = hull(&anchor);
        let far = size(&cut(t, Op::Difference, &air, &hull));
        let hanging = cut(t, Op::Difference, &air, &held);
        let held_wide = t.offset(&held, 100.0);
        let (_, loose) = external::direction(t, &hanging, &held_wide);
        let round = air.iter().fold(0.0, |a, p| a + length(p) + gap2(p[0], p[p.len() - 1]).sqrt());
        if far < 0.2 * size(&air) && loose < round * 0.2 {
            push_all(&mut left, &part);
            all.push(lines);
            continue;
        }
        let mut more = 2;
        while more >= 0 {
            let before = wall.clone();
            let closed = closed(&wall);
            let line = t.cut_open(Op::Intersection, &closed, &narrow);
            let both = cut(t, Op::Union, &wall, &anchor);
            let less = grow(t, &both, -spacing);
            wall = cut(t, Op::Intersection, &less, &wide);
            let line: Vec<Vec<Pt>> = line.iter().map(<[Pt]>::to_vec).collect();
            if wall.ends.is_empty() {
                // Gaps that one line fills
                let less = grow(t, &before, -0.3 * spacing);
                let less = cut(t, Op::Intersection, &less, &wide);
                let gap = if less.ends.is_empty() {
                    t.shrink_ex(&before, (spacing * 0.5) as f32)
                } else {
                    lines.extend(paths(joined(line, spacing), how));
                    Islands { hole: vec![0; less.ends.len()], shape: less }
                };
                let mut fills = Shape::default();
                for l in each_axis(t, &gap, 0.75 * width as f64, 3.0 * spacing) {
                    fills.push(&l.points);
                }
                if !fills.ends.is_empty() {
                    let fills = t.cut_open(Op::Intersection, &fills, &narrow);
                    let fills = fills.iter().map(<[Pt]>::to_vec).collect();
                    lines.extend(paths(joined(fills, spacing), how));
                }
                break;
            }
            lines.extend(paths(joined(line, spacing), how));
            if cut(t, Op::Intersection, &wall, &air).ends.is_empty() {
                more -= 1;
            }
            if before == wall {
                break;
            }
        }
        let rest = grow(t, &wall, 0.5 * spacing);
        let rest = cut(t, Op::Union, &rest, &anchor);
        push_all(&mut left, &rest);
        if !lines.is_empty() {
            // How far outside of the lower layer something is
            let out = |p: Pt| {
                if edges.all.is_empty() {
                    f64::INFINITY
                } else {
                    edges.distance(p) * edges.outside(p) as f64
                }
            };
            let lies = |p: Pt| out(p) <= 0.0;
            let first = &mut lines[0];
            let mut one = Shape::default();
            one.push(&first.points);
            let round = first.first() == first.last();
            if round && !t.cut_open(Op::Intersection, &one, &lower).ends.is_empty() {
                // The original looks for the nearest point, but takes the last one within a nanometre.
                let mut found = (f64::MAX, 0);
                for (i, p) in first.points.iter().enumerate() {
                    if out(*p) < found.0 {
                        found = (1.0, i);
                    }
                }
                first.points.rotate_left(found.1);
            } else {
                lines.reverse();
            }
            let (mut sorted, rest): (Vec<Path>, Vec<Path>) =
                lines.into_iter().partition(|p| lies(p.first()) || lies(p.last()));
            let count = sorted.len();
            sorted.extend(rest);
            lines = from_anchors(sorted, count, spacing);
        }
        all.push(lines);
    }
    let left = cut(t, Op::Union, &left, &Shape::default());
    Ok((all, cut(t, Op::Difference, &open, &left)))
}
fn closed(s: &Shape) -> Shape {
    let mut out = Shape::default();
    for p in s.iter() {
        out.points.extend(p);
        out.push(&p[..1]);
    }
    out
}
/// `convex_hull`
pub fn hull(s: &Shape) -> Shape {
    let mut p = s.points.clone();
    p.sort_unstable_by_key(|p| (p.x, p.y));
    p.dedup();
    let mut out = Shape::default();
    if p.len() < 3 {
        return out;
    }
    let left = |a: Pt, b: Pt, c: Pt| {
        let of = |a: Pt, b: Pt| a.x as i64 * b.y as i64 - a.y as i64 * b.x as i64;
        of(b, c).wrapping_sub(of(a, c)).wrapping_add(of(a, b)) > 0
    };
    let mut hull: Vec<Pt> = vec![];
    let mut add = |q: Pt, least: usize| {
        while hull.len() >= least && !left(q, hull[hull.len() - 2], hull[hull.len() - 1]) {
            hull.pop();
        }
        hull.push(q);
        hull.len()
    };
    let half = p.iter().fold(0, |_, q| add(*q, 2));
    for q in p.iter().rev().skip(1) {
        add(*q, half + 1);
    }
    hull.pop();
    out.push(&hull);
    out
}

/// `reconnect_polylines`: joins lines whose ends are near each other. What is left comes last first.
fn joined(lines: Vec<Vec<Pt>>, near: f64) -> Vec<Vec<Pt>> {
    let mut all: Vec<Option<Vec<Pt>>> = lines.into_iter().map(|l| (!l.is_empty()).then_some(l)).collect();
    let close = |a: Pt, b: Pt| gap2(a, b) < near * near;
    for i in 0..all.len() {
        let Some(mut base) = all[i].take() else { continue };
        for other in &mut all[i + 1..] {
            let Some(mut next) = other.take() else { continue };
            let ends = |l: &[Pt]| (l[0], l[l.len() - 1]);
            let ((a, b), (c, d)) = (ends(&base), ends(&next));
            if close(b, c) {
                base.append(&mut next);
            } else if close(b, d) {
                base.extend(next.iter().rev());
            } else if close(a, d) {
                next.append(&mut base);
                next.reverse();
                base = next;
            } else if close(a, c) {
                base.reverse();
                base.append(&mut next);
                base.reverse();
            } else {
                *other = Some(next);
            }
        }
        all[i] = Some(base);
    }
    all.into_iter().rev().flatten().collect()
}

/// `paths_touch`
fn touch(a: &Path, b: &Path, most: f64) -> bool {
    let near = |a: &Path, b: &Path| {
        let tree = Lines::new(b.points.windows(2).map(|w| (w[0], w[1])).collect());
        !tree.all.is_empty() && a.points.iter().any(|p| tree.distance(*p) < most)
    };
    near(a, b) || near(b, a)
}
/// `sort_extra_perimeters`: from those that lie on something to those that hold on to them. `held`: how many do
fn from_anchors(all: Vec<Path>, held: usize, spacing: f64) -> Vec<Path> {
    let n = all.len();
    let most = spacing * 1.5;
    let mut after: Vec<BTreeSet<usize>> =
        (0..n).map(|i| (0..i).filter(|k| touch(&all[i], &all[*k], most)).collect()).collect();
    let mut done: Vec<bool> = (0..n).map(|i| i < held).collect();
    for _ in held..n {
        let mut change = false;
        for i in held..n {
            if done[i] || !after[i].iter().any(|k| done[*k]) {
                continue;
            }
            for k in after[i].clone() {
                if !done[k] {
                    after[k].insert(i);
                    after[i].remove(&k);
                }
            }
            (done[i], change) = (true, true);
        }
        if !change {
            break;
        }
    }
    let mut at = all[0].first();
    let mut sorted: Vec<Path> = vec![];
    let nearest = |after: &[BTreeSet<usize>], at: Pt| {
        let mut best = (f64::MAX, None);
        for i in (0..n).filter(|i| after[*i].is_empty()) {
            for (p, turned) in [(all[i].first(), false), (all[i].last(), true)] {
                let d = gap2(p, at);
                if d < best.0 {
                    best = (d, Some((i, turned)));
                }
            }
        }
        best.1
    };
    let mut next = nearest(&after, at);
    while let Some((i, turned)) = next {
        let mut p = all[i].clone();
        if turned {
            p.points.reverse();
        }
        at = p.last();
        sorted.push(p);
        after[i].insert(usize::MAX);
        for a in &mut after {
            a.remove(&i);
        }
        next = nearest(&after, at);
    }
    let mut out: Vec<Path> = vec![];
    for p in sorted {
        match out.last_mut() {
            Some(l) if gap2(l.last(), p.first()) < spacing * spacing * 4.0 => l.points.extend(p.points),
            _ => out.push(p),
        }
    }
    out.retain(|p| p.length() > 3.0 * spacing);
    out
}
