//! What goes where on each layer: walls, skin, sparse fill and supports.
//! CuraEngine's `FffPolygonGenerator`, `WallsComputation`, `SkinInfillAreaComputation` and
//! `AreaSupport`.

use crate::arachne::{Junction, Line};
use crate::cfg::Cfg;
use crate::geo::*;
use crate::walls;
use rayon::prelude::*;

#[derive(Default, Clone)]
pub struct Skin {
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
    /// The sparse area cut up by density: the densest first, each next half as dense
    pub densities: Vec<Shape>,
    pub infill_walls: Vec<Vec<Line>>,
    pub skins: Vec<Skin>,
    /// The single outline of a vase
    pub spiral: Shape,
}

#[derive(Default, Clone)]
pub struct Layer {
    pub parts: Vec<Part>,
    /// Areas with nothing right above or below them
    pub top: Shape,
    pub bottom: Shape,
}

impl Layer {
    pub fn outlines(&self) -> Shape {
        Shape(self.parts.iter().flat_map(|p| p.outline.0.iter().cloned()).collect())
    }
}

#[derive(Default, Clone)]
pub struct SupportLayer {
    pub infill: Shape,
    pub roof: Shape,
    pub bottom: Shape,
}

impl SupportLayer {
    pub fn is_empty(&self) -> bool {
        self.infill.is_empty() && self.roof.is_empty() && self.bottom.is_empty()
    }
    pub fn outlines(&self) -> Shape {
        let mut s = self.infill.clone();
        s.push_all(&self.roof);
        s.push_all(&self.bottom);
        s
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
pub struct Heights {
    pub first: C,
    pub step: C,
}

impl Heights {
    pub fn top(&self, layer: usize) -> C {
        self.first + self.step * layer as C
    }
    pub fn thickness(&self, layer: usize) -> C {
        if layer == 0 {
            self.first
        } else {
            self.step
        }
    }
}

/// Makes the outer walls rough: points at uneven distances, each moved in or out by chance.
fn fuzz(walls: &mut [Vec<Line>], outline: &Shape, layer: usize, cfg: &Cfg) {
    let (thick, apart) = (cfg.magic_fuzzy_skin_thickness, cfg.magic_fuzzy_skin_point_dist);
    if thick <= 0 || apart < 20 {
        return;
    }
    // The same print every time, but another for each layer and part
    let mut seed = outline.bounds().min.x as u64 ^ (layer as u64) << 32 ^ 0x9E37_79B9_7F4A_7C15;
    let mut chance = |n: C| {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let s = (seed ^ (seed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let s = (s ^ (s >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((s >> 33) % n.max(1) as u64) as C
    };
    let least = apart * 3 / 4;
    let core = cfg.magic_fuzzy_skin_outside_only.then(|| {
        let outside = outline.0.iter().filter(|p| area(p) > 0.0).cloned().collect();
        Shape(outside).offset(-cfg.wall_line_width_0)
    });
    for l in walls.iter_mut().flatten().filter(|l| l.inset == 0 && l.j.len() > 1) {
        if core.as_ref().is_some_and(|c| l.j.iter().any(|j| c.inside(j.p))) {
            continue;
        }
        let mut out: Vec<Junction> = vec![];
        let mut to = least / 4 + chance(least / 4);
        for w in l.j.windows(2) {
            let (a, b) = (w[0], w[1]);
            let ab = sub(b.p, a.p);
            let len = ab.len();
            while to < len {
                let side = V { x: -ab.y, y: ab.x }.normal(chance(thick * 2) - thick);
                let w = a.w as C + (b.w - a.w) as C * to / len;
                out.push(Junction { p: add(add(a.p, ab.normal(to)), side), w: w as i32, inset: a.inset });
                to += least + chance(apart / 2);
            }
            to -= len;
        }
        if out.len() < 3 {
            continue;
        }
        if l.closed {
            out.push(out[0]);
        }
        l.j = out;
    }
}

/// Outlines to parts with walls, for one layer of one model.
pub fn walls_of(outline: &Shape, i: usize, cfg: &Cfg) -> Layer {
    let xy = if i == 0 && cfg.belt.is_none() { cfg.xy_offset_layer_0 } else { cfg.xy_offset };
    let mut o = if xy != 0 { outline.offset(xy) } else { outline.clone() };
    if cfg.hole_xy_offset != 0 {
        let (mut solid, mut holes): (Vec<Poly>, Vec<Poly>) = o.even_odd().0.into_iter().partition(|p| area(p) > 0.0);
        holes.iter_mut().for_each(|h| h.reverse());
        holes = Shape(holes).offset(cfg.hole_xy_offset).0;
        solid = Shape(solid).difference(&Shape(holes)).0;
        o = Shape(solid);
    }
    let mut parts = o.parts(cfg.meshfix_union_all || cfg.meshfix_union_all_remove_holes);
    if cfg.meshfix_union_all_remove_holes {
        parts.iter_mut().for_each(|p| p.0.truncate(1));
    }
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
    let parts = parts
        .into_iter()
        .filter_map(|outline| {
            let mut p = Part { bounds: outline.bounds(), ..Default::default() };
            if count == 0 {
                p.inner = outline.clone();
            } else if vase {
                p.spiral = outline.offset(-s.width_0 / 2 - cfg.wall_0_inset).simplify(&plain);
            } else {
                let w = walls::generate(&outline, count, cfg.wall_0_inset, cfg.wall_x_inset, &s);
                p.walls = w.lines;
                p.inner = w.inner;
                if cfg.magic_fuzzy_skin_enabled && !(i == 0 && cfg.adhesion_type == "brim") {
                    fuzz(&mut p.walls, &outline, i, cfg);
                }
                if p.walls.is_empty() && !s.thin_walls {
                    return None;
                }
            }
            p.outline = outline.simplify(&plain);
            (!p.outline.is_empty()).then_some(p)
        })
        .collect();
    Layer { parts, ..Default::default() }
}

struct SkinJob<'a> {
    cfg: &'a Cfg,
    layers: &'a [Layer],
    h: &'a Heights,
    i: usize,
}

impl SkinJob<'_> {
    /// The outlines on another layer near a part; under a belt printer's model lies the belt.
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
    /// Is this only air down to layer `l`? What the belt carries counts as resting on something
    /// that has no plastic in it, so it does need a bottom.
    fn solid(&self, b: &Box2, from: isize, to: isize) -> Shape {
        let near = from.min(to);
        let far = from.max(to);
        let mut s = self.near(b, if from <= to { near } else { far });
        if !self.cfg.skin_no_small_gaps_heuristic {
            for l in near..=far {
                if s.is_empty() {
                    break;
                }
                if l != from {
                    s = s.intersection(&self.near(b, l));
                }
            }
        }
        if self.cfg.min_infill_area > 0.0 {
            s.remove_small(self.cfg.min_infill_area, false);
        }
        s
    }

    fn run(&self, part: &Part) -> (Shape, Vec<Skin>) {
        let (c, i) = (self.cfg, self.i as isize);
        let first = if c.belt.is_some() { 0 } else { c.initial_bottom_layers as isize };
        let n = self.layers.len() as isize;
        let mut top = Shape::new();
        if c.top_layers > 0 {
            top = part.inner.clone();
            if i <= n - c.top_layers as isize {
                top = top.difference(&self.solid(&part.bounds, i + c.top_layers as isize, i + 1));
            }
        }
        let mut bottom = Shape::new();
        if c.bottom_layers > 0 || i < first {
            bottom = part.inner.clone();
            if i >= first {
                let low = i - c.bottom_layers as isize;
                // Below the first layer of a tilted model there is nothing.
                let below = if low < 0 && c.belt.is_some() {
                    Shape::new()
                } else {
                    self.solid(&part.bounds, low.max(0), i - 1)
                };
                bottom = bottom.difference(&below);
            }
        }
        self.expand(&part.inner, &mut top, &mut bottom);
        let mut skin = top.union(&bottom);
        skin.remove_small(0.16, false);
        let mut infill = part.inner.difference(&skin);
        if !skin.is_empty() && !infill.is_empty() {
            // Slits of sparse fill between skins are not worth keeping.
            let d = c.first_width(c.skin_line_width, self.i) * 2;
            let filled = skin.offset(d).offset(-d - 5).difference(&skin);
            let filled = filled.intersection(&infill).offset(5);
            if !filled.is_empty() {
                skin = skin.union(&filled);
                infill = infill.difference(&filled);
            }
        }
        infill.remove_small(0.16, false);
        let mut skins = vec![];
        for outline in skin.parts(true) {
            skins.push(self.roofing(part, outline));
        }
        (infill, skins)
    }

    fn expand(&self, inner: &Shape, top: &mut Shape, bottom: &mut Shape) {
        let c = self.cfg;
        let min = c.min_skin_width_for_expansion / 2;
        const SHARP: Join = Join::Miter(1e7);
        for (s, grow, shrink, keep) in [
            (bottom, c.bottom_skin_expand_distance, c.bottom_skin_preshrink, true),
            (top, c.top_skin_expand_distance, c.top_skin_preshrink, false),
        ] {
            if s.is_empty() {
                continue;
            }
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

    fn roofing(&self, part: &Part, outline: Shape) -> Skin {
        let c = self.cfg;
        let i = self.i as isize;
        let grow = |s: Shape| {
            if c.skin_overlap_mm != 0 {
                s.offset(c.skin_overlap_mm)
            } else {
                s
            }
        };
        let count = c.roofing_layer_count.min(c.top_layers) as isize;
        // Only worth telling apart when it is printed differently.
        let same = c.roofing_pattern == c.top_bottom_pattern
            && c.roofing_line_width == c.skin_line_width
            && c.roofing_monotonic == c.skin_monotonic
            && c.speed_roofing == c.speed_topbottom
            && c.roofing_material_flow == c.skin_material_flow
            && c.roofing_angles == c.skin_angles
            && c.acceleration_roofing == c.acceleration_topbottom;
        if count == 0 || same {
            return Skin { fill: grow(outline), ..Default::default() };
        }
        let mut above = self.near(&part.bounds, i + count);
        for l in i + 1..i + count {
            above = above.intersection(&self.near(&part.bounds, l));
        }
        if i > 0 {
            let air = self.near(&part.bounds, i).difference(&self.near(&part.bounds, i - 1));
            above = above.union(&air);
        }
        let mut roofing = outline.difference(&above);
        if c.roofing_expansion > 0 {
            roofing = roofing.offset(c.roofing_expansion).intersection(&outline);
        }
        let fill = grow(outline.difference(&roofing)).difference(&roofing);
        Skin { fill, roofing: grow(roofing), flooring: Shape::new() }
    }
}

/// Splits what is inside the walls into skin and sparse fill, on every layer.
pub fn skins(layers: &mut [Layer], h: &Heights, cfg: &Cfg) {
    let out: Vec<(Vec<(Shape, Vec<Skin>)>, Shape, Shape)> = (0..layers.len())
        .into_par_iter()
        .map(|i| {
            let j = SkinJob { cfg, layers, h, i };
            let _ = j.h;
            let vase = cfg.magic_spiralize && i >= cfg.initial_bottom_layers as usize;
            let parts = layers[i].parts.iter().map(|p| if vase { (Shape::new(), vec![]) } else { j.run(p) }).collect();
            let (mut top, mut bottom) = (Shape::new(), Shape::new());
            for p in &layers[i].parts {
                top.push_all(&p.outline.difference(&j.near(&p.bounds, i as isize + 1)));
                bottom.push_all(&p.outline.difference(&j.near(&p.bounds, i as isize - 1)));
            }
            (parts, top, bottom)
        })
        .collect();
    for (l, (parts, top, bottom)) in layers.iter_mut().zip(out) {
        for (p, (infill, skins)) in l.parts.iter_mut().zip(parts) {
            p.infill = infill;
            p.skins = skins;
        }
        l.top = top;
        l.bottom = bottom;
    }
    gradual(layers, cfg);
}

/// Sparse fill gets sparser the further it is below a top.
fn gradual(layers: &mut [Layer], cfg: &Cfg) {
    let per_step = (cfg.gradual_infill_step_height as f64 / cfg.layer_height.max(1) as f64).round().max(1.0) as usize;
    let steps = cfg.gradual_infill_steps.max(0) as usize;
    let walls = cfg.infill_wall_line_count.max(0) as usize;
    let plain = cfg.simplify_plain();
    let s = cfg.walls(false).uniform(cfg.infill_line_width);
    let out: Vec<Vec<(Vec<Shape>, Vec<Vec<Line>>)>> = (0..layers.len())
        .into_par_iter()
        .map(|i| {
            let layer = &layers[i];
            layer
                .parts
                .iter()
                .map(|p| {
                    let (mut infill, mut lines) = (p.infill.clone(), vec![]);
                    if walls > 0 && !infill.is_empty() {
                        let w = walls::generate(&infill, walls, 0, 0, &s);
                        (infill, lines) = (w.inner, w.lines);
                    }
                    let mut out = vec![];
                    if steps > 0 && !infill.is_empty() {
                        let mut sparse = infill.clone();
                        let mut denser = Shape::new();
                        for step in 0..steps {
                            for up in (step * per_step + 1..=(step + 1) * per_step).step_by(per_step.min(8)) {
                                let mut above = Shape::new();
                                for q in layers.get(i + up).into_iter().flat_map(|l| &l.parts) {
                                    if q.bounds.hit(&p.bounds) {
                                        above.push_all(&q.infill);
                                    }
                                }
                                sparse = sparse.intersection(&above);
                            }
                            if sparse.is_empty() {
                                break;
                            }
                            let dense = infill.difference(&sparse);
                            out.push(dense.difference(&denser).simplify(&plain));
                            denser = dense;
                        }
                        out.push(infill.difference(&denser).simplify(&plain));
                    } else {
                        out.push(infill);
                    }
                    (out, lines)
                })
                .collect()
        })
        .collect();
    for (l, parts) in layers.iter_mut().zip(out) {
        for (p, (d, w)) in l.parts.iter_mut().zip(parts) {
            p.densities = d;
            p.infill_walls = w;
        }
    }
}

/// The part of a support that touches the model, and a line's width around it
fn interface(support: &Shape, solid: &Shape, width: C, offset: C, min_area: f64) -> Shape {
    let mut s = support.offset(width / 2).intersection(solid).offset(width).intersection(support);
    if offset != 0 && !s.is_empty() {
        s = s.offset(offset);
        if offset > 0 {
            s = s.intersection(support);
        }
    }
    if min_area > 0.0 {
        s.remove_small(min_area, false);
    }
    s
}

/// For each layer the small parts with nothing at all below them
fn hanging_tips(outlines: &[Shape], tiny: f64, floor: &(dyn Fn(usize) -> Option<Shape> + Sync)) -> Vec<Vec<Shape>> {
    let mut all: Vec<Vec<Shape>> = (1..outlines.len())
        .into_par_iter()
        .map(|i| {
            let mut parts = outlines[i].parts(true);
            parts.retain(|p| area(&p.0[0]) < tiny && p.intersection(&outlines[i - 1]).is_empty());
            if let Some(f) = floor(i).filter(|_| !parts.is_empty()) {
                parts.retain(|p| p.intersection(&f).is_empty());
            }
            parts
        })
        .collect();
    all.insert(0, vec![]);
    all
}

/// Puts a square post in the middle of supports that are only a thin wall.
fn strut(here: &mut Shape, cfg: &Cfg) {
    let (most, r) = (cfg.support_tower_maximum_supported_diameter, cfg.support_tower_diameter / 2);
    let mut posts = vec![];
    for p in here.iter().filter(|p| p.len() < 6) {
        let sides = (0..p.len()).map(|k| (p[k], p[(k + 1) % p.len()]));
        let Some((a, b)) = sides.max_by_key(|&(a, b)| dist2(a, b)) else { continue };
        if dist2(a, b) >= most * most && area(p).abs() / (dist(a, b) as f64) < most as f64 {
            let m = add(a, sub(b, a).mul(1, 2));
            posts.push([(-r, -r), (r, -r), (r, r), (-r, r)].iter().map(|&(x, y)| add(m, V { x, y })).collect());
        }
    }
    if !posts.is_empty() {
        *here = here.union(&Shape(posts).merged());
    }
}

/// Adds the towers of a layer, each a little wider than on the layer above until it has its full width.
fn grow_towers(towers: &mut Vec<Shape>, here: &mut Shape, keep_off: &Shape, cfg: &Cfg) {
    let full = (cfg.support_tower_diameter as f64).powi(2);
    let slope = cfg.support_tower_roof_angle.min(89.0).to_radians().tan();
    let wider = if slope <= 0.0 { cfg.support_tower_diameter / 2 } else { (cfg.layer_height as f64 / slope) as C };
    let step = (cfg.support_line_width / 2).max(wider).max(10);
    let mut all = vec![];
    towers.retain_mut(|t| {
        all.extend(t.0.iter().cloned());
        if t.area() >= full {
            return false;
        }
        // Around the model, not through it
        let near = t.bounds().grow(step * 3);
        let model = keep_off.intersection(&Shape(vec![near.poly()]));
        let grown = t.offset_with(step, Join::Round);
        *t = grown.difference(&model.difference(&grown).offset_with(step, Join::Round));
        if t.area() >= full {
            all.extend(t.0.iter().cloned());
            return false;
        }
        !t.is_empty()
    });
    if !all.is_empty() {
        *here = here.union(&Shape(all).merged());
    }
}

/// Columns under whatever would hang in the air.
pub fn support(outlines: &[Shape], h: &Heights, cfg: &Cfg, belt: Option<Belt>) -> Vec<SupportLayer> {
    let n = outlines.len();
    let mut out = vec![SupportLayer::default(); n];
    if !cfg.support_enable || cfg.support_type == "none" || n < 2 {
        return out;
    }
    let lh = cfg.layer_height.max(1);
    let tan = cfg.support_angle.min(89.9).to_radians().tan();
    let reach = (tan * lh as f64) as C;
    let smooth = (400.0 / lh as f64).round().max(1.0) as usize;
    let floor = |i: usize| belt.map(|b| b.floor(h.top(i), REACH));

    // What hangs over the layers below
    let overhang: Vec<Shape> = (0..n)
        .into_par_iter()
        .map(|i| {
            if (i == 0 && belt.is_none()) || outlines[i].is_empty() {
                return Shape::new();
            }
            let mut below = if i > 0 { outlines[i - 1].offset(reach) } else { Shape::new() };
            for k in 2..=smooth.min(i) {
                below = below.union(&outlines[i - k].offset(reach * k as C));
            }
            if let Some(f) = floor(i) {
                // The strip nearest to the belt rests on it.
                below = below.union(&f.offset(belt.unwrap().strip(h.thickness(i)).max(reach) + 20));
            }
            let basic = outlines[i].difference(&below);
            if basic.is_empty() {
                return basic;
            }
            basic.offset(reach * smooth as C + 100).intersection(&outlines[i])
        })
        .collect();
    if overhang.iter().all(Shape::is_empty) {
        return out;
    }

    let gap = (cfg.support_top_distance / lh) as usize + 1;
    if gap + 1 > n {
        return out;
    }
    let half = cfg.min_even_wall_line_width + 10;
    let z_over_xy = cfg.support_xy_overrides_z == "z_overrides_xy";
    let keep_off: Vec<Shape> = (0..n)
        .into_par_iter()
        .map(|i| {
            let o = &outlines[i];
            if !z_over_xy {
                return o.offset(cfg.support_xy_distance);
            }
            // Next to steep walls the full distance, close under overhangs only the small one.
            let near = o.offset(cfg.support_xy_distance_overhang);
            if i == 0 {
                return o.offset(cfg.support_xy_distance);
            }
            let hanging = o.difference(&outlines[i - 1].offset(10)).offset(cfg.support_xy_distance + 10);
            near.union(&o.offset(cfg.support_xy_distance).difference(&hanging))
        })
        .collect();

    if cfg.support_structure == "tree" && belt.is_none() {
        // Dense layers right under the model, and the branches below those
        let roof =
            if cfg.support_roof_enable { (cfg.support_roof_height as f64 / lh as f64).round() as usize } else { 0 };
        let mut held = vec![Shape::new(); n];
        for i in gap..n {
            if overhang[i].is_empty() {
                continue;
            }
            let low = i - gap;
            for l in &mut out[(low + 1).saturating_sub(roof)..low + 1] {
                l.roof.push_all(&overhang[i]);
            }
            if let Some(h) = low.checked_sub(roof) {
                held[h].push_all(&overhang[i]);
            }
        }
        held.par_iter_mut().for_each(|h| *h = h.merged());
        let trunks = crate::tree::grow(outlines, &held, &keep_off, h, cfg);
        out.par_iter_mut().zip(trunks).enumerate().for_each(|(i, (l, t))| {
            if !l.roof.is_empty() {
                l.roof = l.roof.merged().difference(&keep_off[i]).opened(half);
                l.roof.remove_small(cfg.minimum_roof_area, false);
            }
            l.infill = if l.roof.is_empty() { t } else { t.difference(&l.roof) };
        });
        return out;
    }

    // From the top down
    let bottom_gap = (cfg.support_bottom_distance + lh - 1) / lh;
    let stairs = (cfg.support_bottom_stair_step_height / lh + 1).max(1) as usize;
    let towers = cfg.support_use_towers && cfg.support_tower_maximum_supported_diameter > 0;
    let tiny = (cfg.support_tower_maximum_supported_diameter as f64).powi(2);
    // Small pieces that begin in the air, such as the tip of something that hangs down
    let mut tips: Vec<Vec<Shape>> = if towers { hanging_tips(outlines, tiny, &floor) } else { vec![vec![]; n] };
    let mut growing: Vec<Shape> = vec![];
    // What each layer adds, whatever is above it
    let mut starts: Vec<Shape> = (0..n - gap)
        .into_par_iter()
        .map(|i| {
            let mut here = overhang[i + gap].clone();
            if cfg.support_offset != 0 && !here.is_empty() {
                // Grow around the model, not through it. As in CuraEngine this takes one step more than the setting says.
                let step = (cfg.support_line_width / 2).max(50);
                let mut model = outlines[i].clone();
                let mut grown = here.clone();
                for _ in 0..=cfg.support_offset.max(0) / step {
                    grown = grown.offset(step);
                    model = model.difference(&grown).offset(step);
                    grown = grown.difference(&model);
                }
                here = here.union(&grown);
            }
            if towers {
                strut(&mut here, cfg);
            }
            here
        })
        .collect();
    let mut areas = vec![Shape::new(); n];
    for i in (0..n - gap).rev() {
        let mut here = std::mem::take(&mut starts[i]);
        if towers {
            if i + 2 < n {
                let lower = tips[i].iter().map(|t| t.offset(cfg.support_tower_maximum_supported_diameter * 2));
                let lower = lower.reduce(|a, b| a.union(&b)).unwrap_or_default();
                growing.extend(tips[i + 1].drain(..).map(|t| t.difference(&lower)).filter(|t| !t.is_empty()));
                grow_towers(&mut growing, &mut here, &keep_off[i], cfg);
            }
        }
        let fresh = !here.is_empty();
        let above = &areas[i + 1];
        if !above.is_empty() || !here.is_empty() {
            let mut joined = above.union(&here);
            let d = cfg.support_join_distance;
            // Gaps close up where something new comes in; what was closed above mostly stays so.
            if d > 0 && (fresh || i % 5 == 0) {
                // Growing this far makes every small corner cross many others, so a coarse outline
                // is used. It only adds; the exact one is joined back in.
                let (r, rough) = (Join::Round, Simplify { resolution: 1000, deviation: 50, area_deviation: 0 });
                let grown = joined.offset(-half).simplify(&rough).offset_with(d + half, r).simplify(&rough);
                joined = grown.offset_with(-d, r).union(&joined);
            }
            let mut solid = outlines[i].clone();
            if i as C >= bottom_gap && (bottom_gap > 0 || stairs > 1) {
                // Stand on the model with the gap asked for, in steps.
                let low = i - bottom_gap as usize;
                let low = if stairs > 1 { low - low % stairs } else { low };
                solid = solid.union(&outlines[low]);
            }
            if towers && i + 6 < n && i >= 6 + bottom_gap as usize {
                // What has become too thin to stand gets a tower under it.
                for part in joined.difference(&outlines[i]).parts(true) {
                    if part.area() < tiny * 40.0 {
                        let left = part.difference(&keep_off[i]).opened(half);
                        if !left.is_empty() && left.area() <= tiny {
                            growing.push(left);
                        }
                    }
                }
            }
            here = joined.difference(&solid).simplify(&cfg.simplify_plain());
        }
        if let Some(f) = floor(i) {
            here = here.difference(&f);
        }
        areas[i] = here;
    }
    areas.par_iter_mut().zip(&keep_off).enumerate().for_each(|(i, (a, k))| {
        if a.is_empty() {
            return;
        }
        *a = a.difference(k).opened(half);
        a.remove_small(cfg.minimum_support_area, false);
        for g in 1..gap {
            if let Some(o) = outlines.get(i + g) {
                *a = a.difference(o);
            }
        }
    });
    if cfg.support_type == "buildplate" {
        let mut from_bed = if belt.is_some() { Shape::new() } else { areas[0].clone() };
        for i in 0..n {
            if let Some(f) = floor(i) {
                let touching = areas[i].intersection(&f.offset(cfg.support_line_width));
                if !touching.is_empty() {
                    from_bed = from_bed.union(&touching.offset(cfg.support_line_width));
                }
                // A tilted column slides along the belt with the layers.
                from_bed = from_bed.offset(belt.unwrap().strip(lh) + 10).intersection(&areas[i]);
            } else if i > 0 {
                from_bed = areas[i].intersection(&from_bed);
            }
            areas[i] = from_bed.clone();
        }
    }

    // Dense layers where the support meets the model
    let layers_in = |d: C| (d as f64 / lh as f64).round() as usize;
    let roof = if cfg.support_roof_enable { layers_in(cfg.support_roof_height) } else { 0 };
    let bottom = if cfg.support_bottom_enable { layers_in(cfg.support_bottom_height) } else { 0 };
    out.par_iter_mut().enumerate().for_each(|(i, s)| {
        let a = &areas[i];
        if a.is_empty() {
            return;
        }
        let gather = |range: std::ops::RangeInclusive<usize>| {
            let mut m = Shape::new();
            for o in range.filter_map(|l| outlines.get(l)) {
                m.push_all(o);
            }
            m.merged()
        };
        let mut rest = a.clone();
        let top_gap = ((cfg.support_top_distance + lh - 1) / lh) as usize;
        if bottom > 0 && i as C >= bottom_gap {
            let low = i - bottom_gap as usize;
            let solid = gather(low.saturating_sub(bottom)..=low);
            s.bottom = interface(
                &rest,
                &solid,
                cfg.support_bottom_line_width,
                cfg.support_bottom_offset,
                cfg.minimum_bottom_area,
            );
            rest = rest.difference(&s.bottom);
        }
        if roof > 0 {
            let solid = gather(i + top_gap..=i + top_gap + roof);
            s.roof =
                interface(&rest, &solid, cfg.support_roof_line_width, cfg.support_roof_offset, cfg.minimum_roof_area);
            rest = rest.difference(&s.roof);
        }
        s.infill = rest;
        s.infill.remove_small(0.1, false);
    });
    out
}
