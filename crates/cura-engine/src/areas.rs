//! What goes where on each layer: walls, skin and sparse fill.
//! CuraEngine's `FffPolygonGenerator`, `WallsComputation` and `SkinInfillAreaComputation`.

use crate::arachne::{Junction, Line};
use crate::cfg::{Cfg, Cfgs};
use crate::clipper::Fill;
use crate::geo::*;
use crate::rand::Rand;
use crate::walls;
use rayon::prelude::*;

#[derive(Default, Clone)]
pub struct Skin {
    pub outline: Shape,
    pub fill: Shape,
    /// The topmost layers, which may have settings of their own
    pub roofing: Shape,
    pub flooring: Shape,
}

#[derive(Default, Clone)]
pub struct Part {
    pub outline: Shape,
    pub bounds: Box2,
    pub walls: Vec<Vec<Line>>,
    /// Inside the walls
    pub inner: Shape,
    pub infill: Shape,
    /// What is left of it for this model, if not all of it
    pub own: Option<Shape>,
    /// The sparse area cut up by density, the densest first, each next half as dense, and then by how many
    /// layers it is thick
    pub densities: Vec<Vec<Shape>>,
    pub infill_walls: Vec<Vec<Line>>,
    pub skins: Vec<Skin>,
    /// The single outline of a vase
    pub spiral: Shape,
    /// Not covered by the layer above
    pub topmost: Shape,
    /// CuraEngine means what does not rest on the layer below, but looks at the layer above again.
    pub bottommost: Shape,
}

impl Part {
    pub fn own_infill(&self) -> &Shape {
        self.own.as_ref().unwrap_or(&self.infill)
    }
}

#[derive(Default, Clone)]
pub struct Layer {
    pub parts: Vec<Part>,
    /// Lines around nothing, if those are printed
    pub open: Vec<Poly>,
    /// Areas with nothing right above or below them, if anything asks for those
    pub top: Shape,
    pub bottom: Shape,
    /// Whether there was anything here, even if it turned out too thin for a wall
    pub filled: bool,
    /// Where seams were painted
    pub sight: Option<std::sync::Arc<crate::paint::Sight>>,
}

impl Layer {
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty() && self.open.is_empty()
    }
    pub fn outlines(&self) -> Shape {
        Shape(self.parts.iter().flat_map(|p| p.outline.0.iter().cloned()).collect())
    }
}

/// How a conveyor belt lies under tilted layers.
///
/// The model is turned so that its layers lie flat, with the nozzle straight above them. The belt
/// is then a slope: the layer at height `z` meets it along the line `y = line(z)`, which moves
/// down as the layers go up, and everything below that line is belt.
#[derive(Clone, Copy, Debug)]
pub struct Belt {
    /// Between the belt and the layers, in radians
    pub angle: f64,
    /// How far above the first layer the belt's own origin lies
    pub start: C,
    pub flip_x: bool,
}

impl Belt {
    /// Turns a model that lies on the belt, whose second axis runs along it, so that its layers
    /// lie flat. Tilting alone would leave it mirrored, so the first axis is turned around.
    pub fn turn(angle: f64) -> crate::mesh::Transform {
        let (s, c) = angle.sin_cos();
        [-1.0, 0.0, 0.0, 0.0, -c, s, 0.0, s, c, 0.0, 0.0, 0.0]
    }
    pub fn line(&self, z: C) -> C {
        (-(z + self.start) as f64 / self.angle.tan()).round() as C
    }
    /// The belt as an area to rest on.
    pub fn floor(&self, z: C, reach: C) -> Shape {
        let y = self.line(z);
        Shape(vec![vec![pt(-reach, y - reach), pt(reach, y - reach), pt(reach, y), pt(-reach, y)]])
    }
    /// How much further each layer reaches than the one below, resting on the belt alone.
    pub fn strip(&self, thickness: C) -> C {
        (thickness as f64 / self.angle.tan()).ceil() as C
    }
    /// From a spot on a layer to where the machine has to go: across, up the gantry, along the
    /// belt. On these printers the first axis runs against the model's.
    pub fn machine(&self, p: Pt, z: C) -> (f64, f64, f64) {
        let along = (z + self.start) as f64 / self.angle.sin();
        let x = p.x as f64 / 1000.0;
        (if self.flip_x { -x } else { x }, (p.y as C - self.line(z)) as f64 / 1000.0, along / 1000.0)
    }
    /// From a spot on a layer back to how the model lies on the belt
    pub fn model(&self, p: Pt, z: C) -> (f64, f64, f64) {
        let (_, up, along) = self.machine(p, z);
        (-(p.x as f64) / 1000.0, along - up * self.angle.cos(), up * self.angle.sin())
    }
}

pub const REACH: C = 400_000;

/// The height at which each layer is printed, in microns.
#[derive(Clone)]
pub struct Heights {
    pub first: C,
    pub step: C,
    /// Where each layer ends and how thick it is, if that differs
    pub each: Vec<(C, C)>,
}

impl Heights {
    pub fn top(&self, layer: usize) -> C {
        if let Some(l) = self.each.get(layer) {
            return l.0;
        }
        self.first + self.step * layer as C
    }
    pub fn thickness(&self, layer: usize) -> C {
        if let Some(l) = self.each.get(layer) {
            return l.1;
        }
        if layer == 0 {
            self.first
        } else {
            self.step
        }
    }
}

/// `processFuzzyWalls`. Layers go one after the other, because each goes on with the random numbers of the one below.
pub fn fuzz(layers: &mut [Layer], cfg: &Cfg, r: &mut Rand) {
    let (thick, apart) = (cfg.magic_fuzzy_skin_thickness, cfg.magic_fuzzy_skin_point_dist);
    if cfg.wall_line_count <= 0 {
        return;
    }
    let least = apart * 3 / 4;
    let from = (cfg.adhesion_type == "brim" && cfg.belt.is_none()) as usize;
    for p in layers.iter_mut().skip(from).flat_map(|l| &mut l.parts) {
        let core = cfg.magic_fuzzy_skin_outside_only.then(|| p.outline.outside().offset(-cfg.line_width));
        for l in p.walls.iter_mut().flatten().filter(|l| l.inset == 0 && !l.j.is_empty()) {
            if core.as_ref().is_some_and(|c| l.j.iter().any(|j| c.inside(j.p))) {
                continue;
            }
            let mut out: Vec<Junction> = Vec::with_capacity(l.j.len());
            let mut left = least / 4 + r.below(least / 4);
            let mut a = l.j[0];
            for &b in &l.j {
                if a.p == b.p {
                    out.push(b);
                    continue;
                }
                let ab = sub(b.p, a.p);
                let len = ab.len();
                let wide = |p: Pt| ((b.w as C * dist(b.p, p) + a.w as C * dist(a.p, p)) / len.max(1)) as i32;
                let mut to = left;
                if to >= len {
                    let p = sub(b.p, pt(ab.x / 2, ab.y / 2));
                    let p = pt(p.x, p.y);
                    out.push(Junction { p, w: wide(p), inset: b.inset });
                }
                while to < len {
                    let side = ab.left().normal(r.below(thick * 2) - thick);
                    let p = add(a.p, ab.normal(to));
                    out.push(Junction { p: add(p, side), w: wide(p), inset: b.inset });
                    to += least + r.below(apart / 2);
                }
                left = to - len;
                a = b;
            }
            while out.len() < 3 && l.j.len() > 1 {
                out.push(l.j[l.j.len() - 2]);
                if l.j.len() == 2 {
                    break;
                }
            }
            if out.len() < 3 {
                out.clone_from(&l.j);
            }
            if l.j[0].p == l.j[l.j.len() - 1].p {
                let first = out[0].p;
                out.last_mut().unwrap().p = first;
            }
            l.j = out;
        }
    }
}

/// `createLayerWithParts`: outlines to parts, for one layer of one model
pub fn parts_of(outline: &Shape, open: &[Poly], cfg: &Cfg) -> Layer {
    // Lines whose ends are close make outlines after all.
    let joined;
    let (mut outline, mut open) = (outline, open.to_vec());
    if !open.is_empty() {
        let (lines, rings) = stitch_lines(&open, cfg.wall_line_width_0, 10);
        open = lines.iter().filter_map(|l| cfg.simplify().run(l, false)).collect();
        joined = Shape(outline.iter().cloned().chain(rings).collect());
        outline = &joined;
    }
    if !cfg.has_surfaces() {
        open.clear();
    }
    let flat = cfg.meshfix_union_all_remove_holes;
    let parts = if flat {
        // Everything turned the same way round, nothing cuts a hole.
        let mut o = outline.clone();
        o.0.iter_mut().filter(|p| area(p) >= 0.0).for_each(|p| p.reverse());
        if cfg.magic_mesh_surface_mode == "surface" && !cfg.meshfix_union_all {
            o.0.into_iter().map(|p| Shape(vec![p])).collect()
        } else {
            o.parts(true)
        }
    } else if cfg.magic_mesh_surface_mode == "surface" && !cfg.meshfix_union_all {
        outline.iter().map(|p| Shape(vec![p.clone()])).collect()
    } else {
        outline.parts(cfg.meshfix_union_all)
    };
    let part = |outline: Shape| Part { bounds: outline.bounds(), outline, ..Default::default() };
    let filled = !parts.is_empty() || !open.is_empty();
    Layer { parts: parts.into_iter().map(part).collect(), open, filled, ..Default::default() }
}

/// `processWalls`
pub fn walls_of(layer: Layer, i: usize, cfg: &Cfg) -> Layer {
    crate::dump::at(i, 1);
    let Layer { parts, open, filled, .. } = layer;
    parts.iter().for_each(|p| crate::dump::shape("parts", i, &p.outline));
    let mut count = cfg.wall_line_count.max(0) as usize;
    let vase = cfg.magic_spiralize && i >= cfg.initial_bottom_layers as usize;
    if cfg.magic_spiralize && !vase && i % 2 == 1 {
        count += 5;
    }
    if cfg.alternate_extra_perimeter {
        count += i % 2;
    }
    let s = cfg.walls(i == 0);
    let plain = cfg.simplify_plain();
    let spiral = Simplify { area_deviation: 0, ..cfg.from.simplify_wall_0 };
    let parts = parts
        .into_iter()
        .filter_map(|mut p| {
            if cfg.wall_line_count <= 0 {
                p.inner = p.outline.clone();
                return (!p.outline.is_empty()).then_some(p);
            }
            let outline = std::mem::take(&mut p.outline);
            if cfg.magic_spiralize {
                p.spiral = outline.offset(-s.width_0 / 2 - cfg.wall_0_inset).simplify(&spiral);
                p.spiral.remove_degenerate();
            }
            // The spiral starts on top of a layer that has both.
            if !(cfg.magic_spiralize && i > cfg.initial_bottom_layers as usize) {
                let w = walls::generate(&outline, count, cfg.wall_0_inset, cfg.wall_x_inset, &s);
                p.walls = w.lines;
                p.inner = w.inner;
            }
            p.outline = outline.simplify(&plain);
            let bare = !s.thin_walls && p.walls.is_empty() && p.spiral.is_empty();
            (!bare && !p.outline.is_empty()).then_some(p)
        })
        .collect();
    Layer { parts, open, filled, ..Default::default() }
}

/// `processInfillMesh`: a model that is only there to change the infill of others gets as much of that as it covers.
/// `before`: the models that have theirs already
pub fn take_infill(layers: &mut [Vec<Layer>], me: usize, before: &[usize], cfg: &Cfg) {
    let (areas, lines) = (cfg.magic_mesh_surface_mode != "surface", cfg.has_surfaces());
    let mut own = std::mem::take(&mut layers[me]);
    let old = &*layers;
    let changed: Vec<Vec<(usize, usize, Shape)>> = own
        .par_iter_mut()
        .enumerate()
        .map(|(i, l)| {
            if !areas {
                let closed = l.parts.iter().flat_map(|p| p.outline.iter());
                l.open.extend(closed.map(|p| p.iter().chain(&p[..1]).copied().collect::<Poly>()));
                l.parts.clear();
            }
            let (mut parts, mut open, mut out) = (vec![], vec![], vec![]);
            for &k in before {
                let Some(other) = old[k].get(i) else { continue };
                for (n, o) in other.parts.iter().enumerate() {
                    let mut left = None;
                    for p in l.parts.iter().filter(|p| areas && p.bounds.hit(&o.bounds)) {
                        let had = left.as_ref().unwrap_or(o.own_infill());
                        let s = p.outline.intersection(had);
                        parts.extend(if s.0.len() > 1 { s.parts(false) } else { vec![s] });
                        left = Some(had.difference(&p.outline));
                    }
                    if lines {
                        let had = left.as_ref().unwrap_or(o.own_infill());
                        open.extend(had.keep_lines(&l.open));
                        if !had.is_empty() {
                            left = Some(had.difference(&offset_lines(&l.open, cfg.wall_line_width_0 / 2, MITER)));
                        }
                    }
                    out.extend(left.map(|s| (k, n, s)));
                }
            }
            let part = |outline: Shape| Part { bounds: outline.bounds(), outline, ..Default::default() };
            l.parts = parts.into_iter().filter(|p| !p.is_empty()).map(part).collect();
            if lines {
                l.open = open;
            }
            l.filled = !l.parts.is_empty() || lines && !l.open.is_empty();
            out
        })
        .collect();
    layers[me] = own;
    for (i, all) in changed.into_iter().enumerate() {
        for (k, n, s) in all {
            layers[k][i].parts[n].own = Some(s);
        }
    }
}

/// `SliceMeshStorage::getExtruderIsUsed` for one layer
pub fn prints(c: &Cfg, l: &Layer, nozzle: usize) -> bool {
    if !c.printed() || c.support_mesh {
        return false;
    }
    let by = &c.by;
    let wall = |k: usize| l.parts.iter().any(|p| p.walls.iter().flatten().any(|w| w.inset as usize == k));
    let skin = |f: fn(&Skin) -> &Shape| l.parts.iter().flat_map(|p| &p.skins).any(|s| !f(s).is_empty());
    let first = c.wall_line_count > 0 || c.skin_outline_count > 0;
    (by.wall_0 == nozzle && first && (wall(0) || l.parts.iter().any(|p| !p.spiral.is_empty())))
        || (by.wall_0 == nozzle && c.has_surfaces() && !l.open.is_empty())
        || (by.wall_x == nozzle && (c.wall_line_count > 1 || c.alternate_extra_perimeter) && wall(1))
        || (by.infill == nozzle && c.infill_line_distance > 0 && l.parts.iter().any(|p| !p.own_infill().is_empty()))
        || (by.skin == nozzle && skin(|s| &s.fill))
        || (by.roofing == nozzle && skin(|s| &s.roofing))
        || (by.flooring == nozzle && skin(|s| &s.flooring))
}

/// CuraEngine's `MIN_AREA_SIZE`
const LEAST_AREA: f64 = 0.4 * 0.4;

struct SkinJob<'a> {
    cfg: &'a Cfg,
    layers: &'a [Layer],
    bed: &'a Shape,
    i: usize,
    /// Whether there is sparse fill, of this model or of one in it
    fill: bool,
}

impl SkinJob<'_> {
    /// `getOutlineOnLayer`: the outlines on another layer near a part
    fn near(&self, b: &Box2, l: isize) -> Shape {
        let mut s = Shape::new();
        if l >= 0 && (l as usize) < self.layers.len() {
            for p in &self.layers[l as usize].parts {
                if p.bounds.hit(b) {
                    s.push_all(&p.outline);
                }
            }
        }
        s
    }
    /// What is there on all of the layers from the outermost, `far`, to the one next to this layer
    fn solid(&self, b: &Box2, far: isize, between: std::ops::Range<isize>) -> Shape {
        let mut s = self.near(b, far);
        if !self.cfg.skin_no_small_gaps_heuristic {
            for l in between {
                if s.is_empty() {
                    break;
                }
                s = s.intersection(&self.near(b, l));
            }
        }
        s
    }

    /// `generateSkinAndInfillAreas` and `generateSkinRoofingFlooringFill`
    fn run(&self, part: &Part) -> (Shape, Vec<Skin>) {
        let (c, i) = (self.cfg, self.i as isize);
        let fill = self.fill;
        if !fill && c.bottom_layers == 0 && c.top_layers == 0 {
            return Default::default();
        }
        // A tilted model has no layer that lies on the belt as a whole.
        let first = if c.belt.is_some() { 0 } else { c.initial_bottom_layers as isize };
        let n = self.layers.len() as isize;
        let (tops, bottoms) = (c.top_layers as isize, c.bottom_layers as isize);
        let solid = |far, between| {
            let mut s = self.solid(&part.bounds, far, between);
            if c.min_infill_area > 0.0 {
                s.remove_small(c.min_infill_area, false);
            }
            s
        };
        let mut bottom = Shape::new();
        if bottoms > 0 || i < first {
            bottom = part.inner.clone();
        }
        if i >= first && (bottoms > 0 || first > 0) {
            let low = i - bottoms;
            // Below the first layer of a tilted model there is nothing.
            if low >= 0 || c.belt.is_none() {
                bottom = bottom.difference(&solid(low.max(0), low.max(0) + 1..i));
            }
        }
        let mut top = Shape::new();
        if tops > 0 {
            top = part.inner.clone();
            if i <= n - tops {
                top = top.difference(&solid(i + tops, i + 1..i + tops));
            }
        }
        self.expand(&part.inner, &mut top, &mut bottom);
        let mut skin = top.union(&bottom);
        skin.remove_small(LEAST_AREA, false);
        let mut infill = part.inner.difference(&skin);
        // Slits of sparse fill between skins are not worth keeping.
        let d = c.first_width(c.skin_line_width, self.i, c.from.wide_skin) * 2;
        let filled = skin.offset(d).offset(-d - 5).difference(&skin);
        let filled = filled.intersection(&infill).offset(5);
        skin = skin.union(&filled);
        infill = infill.difference(&filled);
        if fill {
            infill.remove_small(LEAST_AREA, false);
        }
        let parts = skin.parts(false);
        if parts.is_empty() {
            return (infill, vec![]);
        }
        // Only worth telling apart when it is printed differently.
        let roofs = if c.roofing_differs { c.roofing_layer_count.min(c.top_layers) as isize } else { 0 };
        let floors = if c.flooring_differs { c.flooring_layer_count.min(c.bottom_layers) as isize } else { 0 };
        let mut above = None;
        if roofs > 0 {
            let mut s = self.solid(&part.bounds, i + roofs, i + 1..i + roofs);
            if i > 0 {
                let air = self.near(&part.bounds, i).difference(&self.near(&part.bounds, i - 1));
                if !air.is_empty() {
                    s = s.union(&air);
                }
            }
            above = Some(s);
        }
        let below = (floors > 0 && i >= floors).then(|| self.solid(&part.bounds, i - floors, i - floors + 1..i));
        let above = above.as_ref().unwrap_or(self.bed);
        let below = below.as_ref().unwrap_or(self.bed);
        let skins = parts.into_iter().map(|o| self.roofing(o, above, below, roofs > 0, floors > 0)).collect();
        (infill, skins)
    }

    /// `applySkinExpansion`
    fn expand(&self, inner: &Shape, top: &mut Shape, bottom: &mut Shape) {
        let c = self.cfg;
        let min = c.min_skin_width_for_expansion / 2;
        const SHARP: Join = Join::Miter(1e7);
        for (s, grow, shrink, keep) in [
            (bottom, c.bottom_skin_expand_distance, c.bottom_skin_preshrink, true),
            (top, c.top_skin_expand_distance, c.top_skin_preshrink, false),
        ] {
            if grow != 0 {
                *s = if min > 0 { s.union(&s.offset(-min).offset(min + grow)) } else { s.offset(grow) };
            }
            let mut clip = grow > 0;
            if shrink > 0 || (min == 0 && grow != 0) {
                let o = s.offset_with(-shrink / 2, SHARP).offset_with(shrink / 2, SHARP);
                *s = if keep { o.intersection(s) } else { o };
                clip = true;
            }
            if clip {
                *s = s.intersection(inner);
            }
        }
    }

    fn roofing(&self, outline: Shape, above: &Shape, below: &Shape, roof: bool, floor: bool) -> Skin {
        let c = self.cfg;
        let (mut roofing, mut flooring) = (Shape::new(), Shape::new());
        if roof {
            let inside = outline.intersection(below);
            roofing = inside.difference(above);
            if c.roofing_expansion > 0 {
                roofing = roofing.offset(c.roofing_expansion).intersection(&inside);
            }
        }
        if floor {
            flooring = outline.intersection(above).difference(below);
        }
        let mut fill = outline.difference(&roofing).intersection(below);
        let near = c.top_bottom_skin_merge_distance;
        if near > 0 {
            merge_thin(near, &mut fill, &mut roofing, true);
            merge_thin(near, &mut fill, &mut flooring, true);
            merge_thin(near, &mut roofing, &mut fill, false);
            merge_thin(near, &mut flooring, &mut fill, false);
        }
        let d = c.skin_overlap_mm;
        let fill = fill.offset(d).difference(&roofing).difference(&flooring);
        let roofing = roofing.offset(d);
        let flooring = flooring.offset(d).difference(&roofing);
        Skin { outline, fill, roofing, flooring }
    }
}

/// `mergeThinOverlap`: gives slivers of `to` to the area next to them.
fn merge_thin(d: C, from: &mut Shape, to: &mut Shape, thin_too: bool) {
    if from.is_empty() || to.is_empty() {
        return;
    }
    let wide = |s: &Shape| s.offset(-d / 2).offset(d / 2 + 5);
    let slivers = to.difference(&wide(to));
    if slivers.is_empty() {
        return;
    }
    let grow = if thin_too { from.clone() } else { from.intersection(&wide(from)) };
    let grown = grow.offset(d).intersection(&slivers).offset(5);
    if !grown.is_empty() {
        *from = from.union(&grown);
        *to = to.difference(&grown);
    }
}

/// `getRawMachineBorder`
pub fn bed(cfg: &Cfg) -> Shape {
    if cfg.belt.is_some() {
        return Shape(vec![vec![pt(-REACH, -REACH), pt(REACH, -REACH), pt(REACH, REACH), pt(-REACH, REACH)]]);
    }
    let (w, d) = (cfg.machine_width, cfg.machine_depth);
    let min = if cfg.machine_center_is_zero { (-w / 2, -d / 2) } else { (0, 0) };
    let max = if cfg.machine_center_is_zero { (w / 2, d / 2) } else { (w, d) };
    let mut p = vec![pt(min.0, min.1), pt(max.0, min.1), pt(max.0, max.1), pt(min.0, max.1)];
    if cfg.machine_shape == "elliptic" {
        let (w, d) = ((max.0 - min.0) as f64, (max.1 - min.1) as f64);
        let (x, y) = (((min.0 + max.0) / 2) as f64, ((min.1 + max.1) / 2) as f64);
        p = (0..50)
            .map(|i| std::f64::consts::PI * 2.0 * i as f64 / 50.0)
            .map(|a| pt((x + a.cos() * w / 2.0) as C, (y + a.sin() * d / 2.0) as C))
            .collect();
    }
    Shape(vec![p])
}

/// `getMachineBorder`: the bed without the places where a nozzle must not go, or none of those that are `used`
pub fn border(cs: &Cfgs, only: Option<usize>, used: &[bool]) -> Shape {
    let cfg = &cs.all;
    let mut off = Shape(cfg.disallowed.clone()).merged();
    if !cfg.machine_center_is_zero {
        for p in off.0.iter_mut().flatten() {
            *p = pt(cfg.machine_width / 2 + p.x as C, cfg.machine_depth / 2 - p.y as C);
        }
    }
    let nozzles: Vec<&Cfg> = cs
        .nozzles
        .iter()
        .enumerate()
        .filter(|(n, _)| only.is_none_or(|o| o == *n) && used.get(*n) == Some(&true))
        .map(|n| n.1)
        .collect();
    let offset = |c: &Cfg| V { x: c.machine_nozzle_offset_x, y: c.machine_nozzle_offset_y };
    for c in &nozzles {
        let blob = pt(c.extruder_prime_pos_x, c.extruder_prime_pos_y);
        if c.prime_blob_enable && cfg.extruder_prime_pos_abs && blob != Pt::default() {
            off = off.union(&disc(add(blob, -offset(c)), 6500, 64));
        }
    }
    let mut all: Option<Shape> = None;
    for c in &nozzles {
        let mut s = off.clone();
        s.translate(offset(c));
        all = Some(match all {
            Some(a) => a.union(&s),
            None => s,
        });
    }
    let whole = bed(cfg);
    let mut reach = whole.clone();
    if cfg.nozzle_offsetting_for_disallowed_areas {
        for c in &nozzles {
            for o in cs.nozzles.iter().filter(|o| o.by.own != c.by.own) {
                let mut s = whole.clone();
                s.translate(V { x: offset(c).x - offset(o).x, y: offset(c).y - offset(o).y });
                reach = reach.intersection(&s);
            }
        }
    }
    reach.difference(&all.unwrap_or_default().process_fill(Fill::NonZero))
}

/// `makeDisc`
pub fn disc(middle: Pt, r: C, steps: usize) -> Shape {
    let wrap = crate::walls::wrap;
    let step = wrap(std::f64::consts::TAU / steps as f64);
    Shape(vec![(0..steps).map(|i| on_circle(middle, r, wrap(i as f64 * step))).collect()])
}
/// `makeCirclePoint`
pub fn on_circle(middle: Pt, r: C, angle: f64) -> Pt {
    pt(middle.x as C + near(r as f64 * angle.cos()), middle.y as C + near(r as f64 * angle.sin()))
}

/// Splits what is inside the walls into skin and sparse fill, on every layer.
pub fn skins(layers: &mut [Layer], cfg: &Cfg, fill: bool) {
    let bed = bed(cfg);
    let last = layers.iter().rposition(|l| l.filled).unwrap_or(usize::MAX);
    type Out = (Vec<(Shape, Vec<Skin>, Shape, Shape)>, Shape, Shape);
    let out: Vec<Out> = (0..layers.len())
        .into_par_iter()
        .map(|i| {
            if cfg.magic_spiralize && i >= cfg.initial_bottom_layers as usize {
                return (vec![], Shape::new(), Shape::new());
            }
            let j = SkinJob { cfg, layers, bed: &bed, i, fill };
            let parts = layers[i].parts.iter();
            let parts = parts
                .map(|p| {
                    let (infill, skins) = j.run(p);
                    let top = p.outline.difference(&j.near(&p.bounds, i as isize + 1));
                    let bottom = if i > 0 { top.clone() } else { p.outline.clone() };
                    (infill, skins, top, bottom)
                })
                .collect();
            let (mut top, mut bottom) = (Shape::new(), Shape::new());
            if (cfg.ironing_enabled && !cfg.ironing_only_highest_layer) || i == last || !cfg.small_skin_on_surface {
                let above = layers.get(i + 1).map(Layer::outlines).unwrap_or_default();
                if !cfg.magic_spiralize {
                    top = layers[i].outlines().difference(&above);
                } else if i + 1 == cfg.initial_bottom_layers as usize {
                    top = layers[i].outlines();
                }
            }
            if !cfg.small_skin_on_surface {
                bottom = layers[i].outlines();
                if i > 0 {
                    bottom = bottom.difference(&layers[i - 1].outlines());
                }
            }
            (parts, top, bottom)
        })
        .collect();
    for (l, (parts, top, bottom)) in layers.iter_mut().zip(out) {
        for (p, (infill, skins, topmost, bottommost)) in l.parts.iter_mut().zip(parts) {
            p.infill = infill;
            p.skins = skins;
            p.topmost = topmost;
            p.bottommost = bottommost;
        }
        l.top = top;
        l.bottom = bottom;
    }
}

/// `processDerivedWallsSkinInfill`
pub fn infills(layers: &mut [Layer], cfg: &Cfg) {
    if cfg.infill_support_enabled {
        infill_support(layers, cfg);
    }
    gradual(layers, cfg);
    combine(layers, cfg);
    if crate::dump::on() {
        for (i, l) in layers.iter().enumerate() {
            for p in &l.parts {
                crate::dump::shape("inner", i, &p.inner);
                crate::dump::shape("infill", i, &p.infill);
                for s in &p.skins {
                    crate::dump::shape("skin", i, &s.outline);
                    crate::dump::shape("skinfill", i, &s.fill);
                    crate::dump::shape("roofing", i, &s.roofing);
                    crate::dump::shape("flooring", i, &s.flooring);
                }
                p.densities.iter().flatten().for_each(|d| crate::dump::shape("density", i, d));
            }
            crate::dump::shape("topsurface", i, &l.top);
            crate::dump::shape("bottomsurface", i, &l.bottom);
        }
    }
}

/// Only as much sparse fill as it takes to hold up what is above
fn infill_support(layers: &mut [Layer], cfg: &Cfg) {
    let reach = ((walls::radians(cfg.infill_support_angle).tan() - 0.01) * cfg.layer_height as f64) as C;
    for i in (0..layers.len().saturating_sub(1)).rev() {
        let (low, high) = layers.split_at_mut(i + 1);
        let (mut inside, mut own) = (Shape::new(), Shape::new());
        for p in &high[0].parts {
            inside.push_all(&p.infill);
            own.push_all(p.own_infill());
        }
        for p in low[i].parts.iter_mut().filter(|p| !p.infill.is_empty()) {
            let hanging = p.infill.offset(-reach).difference(&inside).offset(reach + 50).difference(&inside);
            p.own = Some(own.union(&hanging).intersection(p.own_infill()));
        }
    }
}

/// `generateGradualInfill`: sparse fill gets sparser the further it is below a top.
fn gradual(layers: &mut [Layer], cfg: &Cfg) {
    let lh = cfg.layer_height.max(1);
    let per_step = (cfg.gradual_infill_step_height + lh / 2) / lh;
    let skip = if cfg.skin_no_small_gaps_heuristic { 8.0 } else { 1.0 };
    let skip = per_step as f64 / (per_step as f64 / skip).ceil().max(1.0);
    let steps = cfg.gradual_infill_steps.max(0);
    let (min, max) = (cfg.initial_bottom_layers, layers.len() as i64 - 1 - cfg.top_layers);
    let connected = cfg.zig_zaggify_infill || cfg.infill_pattern == "zigzag";
    let walls = cfg.infill_wall_line_count.max(0) as usize;
    let plain = cfg.from.simplify_infill;
    let s = cfg.walls(false).uniform(cfg.infill_line_width);
    let out: Vec<Vec<(Vec<Vec<Shape>>, Vec<Vec<Line>>)>> = (0..layers.len())
        .into_par_iter()
        .map(|i| {
            crate::dump::at(i, 3);
            let one = |p: &Part| {
                let (mut infill, mut lines) = (p.own_infill().clone(), vec![]);
                if walls > 0 {
                    let w = walls::generate(&infill, walls, 0, 0, &s);
                    (infill, lines) = (w.inner, w.lines);
                }
                if infill.is_empty() || (i as i64) < min || i as i64 > max {
                    return (vec![vec![Shape::new()]], lines);
                }
                let mut sparse = infill.clone();
                let mut denser = Shape::new();
                let mut out = vec![];
                for step in 0..steps {
                    let mut up = (i as i64 + step * per_step + skip as i64) as f64;
                    let last = (i as i64 + (step + 1) * per_step) as f64;
                    while up <= last {
                        let Some(l) = layers.get(up as usize).filter(|_| up < layers.len() as f64) else {
                            sparse = Shape::new();
                            break;
                        };
                        let mut above = Shape::new();
                        for q in l.parts.iter().filter(|q| q.bounds.hit(&p.bounds)) {
                            above.push_all(q.own_infill());
                        }
                        sparse = sparse.intersection(&above);
                        up += skip;
                        if skip <= 0.0 {
                            break;
                        }
                    }
                    if sparse.is_empty() {
                        break;
                    }
                    let dense = infill.difference(&sparse);
                    out.push(vec![dense.difference(&denser).simplify(&plain)]);
                    if connected {
                        denser = denser.union(&dense);
                    }
                }
                out.push(vec![infill.difference(&denser).simplify(&plain)]);
                (out, lines)
            };
            layers[i].parts.iter().map(one).collect()
        })
        .collect();
    for (l, parts) in layers.iter_mut().zip(out) {
        for (p, (d, w)) in l.parts.iter_mut().zip(parts) {
            p.densities = d;
            p.infill_walls = w;
            p.own = None;
        }
    }
}

/// `combineInfillLayers`: sparse fill of several layers printed at once
fn combine(layers: &mut [Layer], cfg: &Cfg) {
    let n = layers.len() as i64;
    let lh = cfg.layer_height.max(1);
    let amount = ((cfg.infill_sparse_thickness + lh / 2) / lh).max(1);
    if n == 0 || n - 1 < cfg.top_layers || cfg.infill_line_distance == 0 || amount <= 1 {
        return;
    }
    let mut first = cfg.initial_bottom_layers + amount - 1;
    first -= first % amount;
    let mut last = n - 1 - cfg.top_layers;
    last -= last % amount;
    let mut i = first;
    while i <= last {
        for k in 1..amount {
            let j = i - k;
            if j < first {
                break;
            }
            let (low, high) = layers.split_at_mut(i as usize);
            let low = &mut low[j as usize];
            for p in &mut high[0].parts {
                let count = p.densities.len();
                for (d, all) in p.densities.iter_mut().enumerate() {
                    let mut result = Shape::new();
                    let thin = k as usize - 1;
                    for q in low.parts.iter_mut().filter(|q| q.bounds.hit(&p.bounds)) {
                        let both = all[thin].intersection(&q.infill).offset(-200).offset(200);
                        result.push_all(&both);
                        all[thin] = all[thin].difference(&both);
                        let deepest = if d + 1 == count { q.densities.len() } else { d + 1 };
                        for e in d..deepest.min(q.densities.len()) {
                            q.densities[e][0] = q.densities[e][0].difference(&both);
                        }
                    }
                    all.push(result);
                }
            }
        }
        i += amount;
    }
}
