//! Columns under whatever would hang in the air: CuraEngine's `AreaSupport`, step for step.

use crate::arachne::{Junction, Line};
use crate::areas::{Belt, Heights, Layer, REACH};
use crate::cfg::{Cfg, Cfgs};
use crate::clipper;
use crate::cross::Cross;
use crate::dump;
use crate::geo::*;
use crate::walls;
use rayon::prelude::*;

/// `SupportInfillPart`: an island of support with nothing dense about it
#[derive(Default, Clone)]
pub struct SupportPart {
    pub outline: Shape,
    pub bounds: Box2,
    pub line_width: C,
    /// How much of it is taken up by its walls
    pub inset: C,
    /// Right under the model, where it may be printed thinner to get the distance right
    pub fractional: bool,
    /// How far its lines are apart, if that is not what the settings say
    pub distance: C,
    pub walls: Vec<Vec<Line>>,
    /// As in `Part::densities`
    pub densities: Vec<Vec<Shape>>,
    /// Where the wider foot of the support ends, outside and inside
    pub base_outside: Option<Shape>,
    pub base_inside: Option<Shape>,
}

/// How a line ends
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ends {
    Open,
    /// Where it starts, with that point or one next to it there again
    Shut,
    /// Where it starts, without another point there
    Polygon,
}

/// A line that belongs to no area
#[derive(Clone, PartialEq, Debug)]
pub struct Loose {
    pub p: Poly,
    pub ends: Ends,
}

#[derive(Default, Clone)]
pub struct SupportLayer {
    pub parts: Vec<SupportPart>,
    pub roof: Shape,
    pub bottom: Shape,
    /// The part of the roof that is right under the model
    pub fractional_roof: Shape,
    pub base: Vec<Loose>,
}

impl SupportLayer {
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty() && self.roof.is_empty() && self.bottom.is_empty()
    }
    /// All of it, with its foot if `base` is set
    pub fn outlines(&self, base: bool) -> Shape {
        let mut s = Shape::new();
        for p in &self.parts {
            s.push_all(p.base_outside.as_ref().filter(|_| base).unwrap_or(&p.outline));
        }
        s.push_all(&self.bottom);
        s.push_all(&self.roof);
        s
    }
}

/// `boundedTan`, of degrees
fn tan(degrees: f64) -> f64 {
    walls::radians(degrees).min(std::f64::consts::PI / 2.0 - 0.001).tan()
}
/// `round_divide` and `round_up_divide`
pub fn round_div(a: C, b: C) -> usize {
    ((a + b / 2) / b).max(0) as usize
}
pub fn ceil_div(a: C, b: C) -> usize {
    ((a + b - 1) / b).max(0) as usize
}

/// What models that are not printed say about supports, by layer. Empty if there are none.
#[derive(Default)]
pub struct Modifiers {
    /// Nothing is held up here,
    pub anti: Vec<Shape>,
    /// everything is held up here,
    pub force: Vec<Shape>,
    /// here is support that goes on down to the bed,
    pub drop: Vec<Shape>,
    /// and here support as it is.
    pub mesh: Vec<Shape>,
}

impl Modifiers {
    /// `handleSupportModifierMesh`. Says whether the model was one of these.
    pub fn take(&mut self, c: &Cfg, layers: &[Shape]) -> bool {
        let to = match () {
            _ if c.anti_overhang_mesh => &mut self.anti,
            _ if c.force_support_overhang_mesh => &mut self.force,
            _ if c.support_mesh && c.support_mesh_drop_down => &mut self.drop,
            _ if c.support_mesh => &mut self.mesh,
            _ => return false,
        };
        if to.len() < layers.len() {
            to.resize(layers.len(), Shape::new());
        }
        to.iter_mut().zip(layers).for_each(|(t, l)| t.push_all(l));
        true
    }
    /// Without the layers below
    pub fn skip(&mut self, layers: usize) {
        for m in [&mut self.anti, &mut self.force, &mut self.drop, &mut self.mesh] {
            drop(m.drain(..layers.min(m.len())));
        }
    }
    /// The last layer with support that comes from a model
    fn top(&self) -> C {
        let last = |m: &[Shape]| m.iter().rposition(|s| !s.is_empty()).map_or(-1, |i| i as C);
        last(&self.drop).max(last(&self.mesh))
    }
}

/// The layer of `m`, if there is anything
fn on(m: &[Shape], i: usize) -> Option<&Shape> {
    m.get(i).filter(|s| !s.is_empty())
}

struct Job<'a> {
    cs: &'a Cfgs,
    layers: &'a [Vec<Layer>],
    /// The outlines of everything on each layer
    all: &'a [Shape],
    mods: &'a Modifiers,
    h: &'a Heights,
    belt: Option<Belt>,
    cone: Cone,
}

/// What cross patterns of supports are made for, around these models
pub fn cross_box(cs: &Cfgs, places: &[Box2]) -> Box2 {
    let mut all = Box2::default();
    for (c, b) in cs.models.iter().zip(places).filter(|m| m.0.is_model()) {
        let less = if c.support_mesh { cs.nozzles[cs.all.by.support_infill].support_offset } else { c.support_offset };
        grow_box(&mut all, b, less);
    }
    all
}
fn grow_box(all: &mut Box2, b: &Box2, less: C) {
    let (a, z) = (b.min, b.max);
    let inner = [pt(a.x as C + less, a.y as C + less), pt(z.x as C - less, z.y as C - less)];
    [a, z].into_iter().chain(inner).for_each(|p| all.add(p));
}

/// All supports, and the last layer with any. `layers` are those of each model.
pub fn support(
    cs: &Cfgs,
    layers: &[Vec<Layer>],
    all: &[Shape],
    places: &[Box2],
    mut mods: Modifiers,
    h: &Heights,
    belt: Option<Belt>,
) -> (Vec<SupportLayer>, C) {
    let n = all.len();
    let mut out = vec![SupportLayer::default(); n];
    let c = &cs.all;
    let cone = Cone::new(cs);
    let job = Job { cs, layers, all, mods: &mods, h, belt, cone };
    let hanging: Vec<Vec<(Shape, Shape)>> = (0..layers.len()).map(|k| job.overhangs(k)).collect();
    let mut tips: Vec<Vec<Vec<Shape>>> = (0..layers.len()).map(|k| job.tips(k, &hanging[k])).collect();
    if dump::on() {
        for (i, (b, f)) in hanging.iter().flat_map(|m| m.iter().enumerate()) {
            dump::shape("overhang", i, b);
            dump::shape("fullhang", i, f);
        }
    }
    let cone = job.cone;
    let mut top = mods.top();
    for m in [&mut mods.anti, &mut mods.force, &mut mods.drop, &mut mods.mesh] {
        m.iter_mut().take(top.max(0) as usize).for_each(|s| *s = s.merged());
    }
    let job = Job { cs, layers, all, mods: &mods, h, belt, cone };

    let mut areas = vec![Shape::new(); n];
    let mut handled = [false; 2];
    let mut any = false;
    for (k, c) in cs.models.iter().enumerate().filter(|m| m.1.is_model()) {
        if c.support_mesh && std::mem::replace(&mut handled[c.support_mesh_drop_down as usize], true) {
            continue;
        }
        if let Some(own) = job.columns(k, &hanging[k], &mut tips[k]) {
            any = true;
            if let Some(i) = own.iter().rposition(|a| !a.is_empty()) {
                top = top.max(i as C);
            }
            areas.iter_mut().zip(&own).for_each(|(all, one)| all.push_all(one));
        }
    }
    if any {
        areas.par_iter_mut().for_each(|a| *a = a.merged());
        areas.iter().enumerate().for_each(|(i, a)| dump::shape("columns", i, a));
        for (l, c) in layers.iter().zip(&cs.models).filter(|m| m.1.is_model()) {
            if c.support_roof_enable {
                job.roofs(c, l, &mut areas, &mut out);
            }
            if c.support_bottom_enable {
                job.bottoms(c, l, &mut areas, &mut out);
            }
        }
        let basic: Vec<Shape> = (0..n)
            .into_par_iter()
            .map(|i| {
                let mut s = Shape::new();
                for (m, c) in hanging.iter().zip(&cs.models) {
                    if let Some((b, _)) = m.get(i + (c.support_top_distance / c.layer_height) as usize + 1) {
                        s.push_all(b);
                    }
                }
                s.merged()
            })
            .collect();
        out[..n - 1].par_iter_mut().enumerate().for_each(|(i, l)| job.split(i, &areas[i], &basic[i], l));
    }

    if belt.is_none() && cs.models.iter().any(|m| crate::tree::Plan::holds(cs, m)) {
        let far = cs.nozzles[c.by.support_infill].support_line_distance;
        let whole = cross(&cs.nozzles[c.by.support_infill], || cross_box(cs, places), far);
        let one = |k: usize, far: C| {
            let c = &cs.models[k];
            let around = || {
                let mut b = Box2::default();
                grow_box(&mut b, &places[k], c.support_offset);
                b
            };
            cross(c, around, far)
        };
        let bed = crate::areas::border(cs, None, &crate::adhesion::used(cs, &[]));
        let plan = crate::tree::Plan {
            cs,
            layers,
            outlines: all,
            hanging: &hanging,
            bed,
            tops: (0..n).map(|i| h.top(i)).collect(),
            anti: &mods.anti,
            cross_all: whole.as_ref(),
            cross: &one,
        };
        plan.grow(&mut out);
        // `layer_nr_max_filled_layer`, for trees
        if let Some(i) = out.iter().rposition(|l| !l.parts.is_empty() || !l.roof.is_empty()) {
            top = top.max(i as C);
        }
    }
    (out, top)
}

fn cross(c: &Cfg, around: impl Fn() -> Box2, far: C) -> Option<Cross> {
    let on = far > 0 && matches!(c.support_pattern.as_str(), "cross" | "cross_3d");
    on.then(|| Cross::new(&around(), far, c.support_line_width))
}

/// Densities and walls. Comes after everything else that needs to know where supports are.
pub fn finish(layers: &mut [SupportLayer], cs: &Cfgs) {
    if layers.iter().all(SupportLayer::is_empty) {
        return;
    }
    let cfg = &cs.nozzles[cs.all.by.support_infill];
    gradual(layers, cfg);
    combine(layers, cfg);
    for l in layers.iter_mut() {
        let w = cs.all.support_line_width;
        let mut i = 0;
        while i < l.parts.len() {
            let p = &l.parts[i];
            if p.inset > 0 || p.densities.iter().flatten().any(|s| !s.is_empty() && s.area() > (w * w) as f64) {
                i += 1;
            } else {
                l.parts.swap_remove(i);
            }
        }
    }
    if dump::on() {
        for (i, l) in layers.iter().enumerate() {
            for p in &l.parts {
                dump::shape("suppart", i, &p.outline);
                p.densities.iter().flatten().for_each(|d| dump::shape("supdensity", i, d));
                dump::lines("supwall", i, &p.walls);
            }
            dump::shape("suproof", i, &l.roof);
            dump::shape("supfrac", i, &l.fractional_roof);
            dump::shape("supbottom", i, &l.bottom);
        }
    }
}

impl Job<'_> {
    fn n(&self) -> usize {
        self.all.len()
    }
    /// What the belt takes up on a layer
    fn floor(&self, i: usize) -> Option<Shape> {
        self.belt.map(|b| b.floor(self.h.top(i), REACH))
    }

    /// `computeBasicAndFullOverhang` for all layers: what hangs over the layers below, and that with a bit more
    fn overhangs(&self, k: usize) -> Vec<(Shape, Shape)> {
        let (c, layers) = (&self.cs.models[k], &self.layers[k]);
        if !c.is_model() || !(c.support_enable || c.support_mesh || self.cs.painted_support) {
            return vec![];
        }
        let gap = (c.support_top_distance / c.layer_height) as usize + 1;
        if c.support_mesh || gap + 1 > self.n() {
            return vec![Default::default(); self.n()];
        }
        let smooth = (0.4 / (c.layer_height as f64 / 1000.0)).round() as usize;
        let reach = (tan(c.support_angle) * c.layer_height as f64) as C;
        (0..self.n())
            .into_par_iter()
            .map(|i| {
                if i == 0 && self.belt.is_none() {
                    return Default::default();
                }
                let own = layers[i].outlines();
                let mut below = if i > 0 { self.all[i - 1].offset(reach) } else { Shape::new() };
                for k in 2..=smooth.min(i) {
                    below = below.union(&self.all[i - k].offset(reach * k as C));
                }
                if let Some(f) = self.floor(i) {
                    // The strip nearest to the belt rests on it.
                    let strip = self.belt.unwrap().strip(self.h.thickness(i));
                    below = below.union(&f.offset(strip.max(reach) + 20));
                }
                let mut basic = if c.support_enable { own.difference(&below) } else { Shape::new() };
                if let Some(a) = on(&self.mods.anti, i) {
                    basic = basic.difference(&a.merged());
                }
                if let Some(f) = on(&self.mods.force, i) {
                    let low = i.checked_sub(1).map_or(Shape::new(), |i| self.all[i].offset(5));
                    basic = basic.union(&f.intersection(&own.difference(&low)));
                }
                let full = basic.offset(reach * smooth as C + 100).intersection(&own);
                (basic, full)
            })
            .collect()
    }

    /// `detectOverhangPoints`: for each layer the small parts with nothing at all below them
    fn tips(&self, k: usize, over: &[(Shape, Shape)]) -> Vec<Vec<Shape>> {
        let (c, layers) = (&self.cs.models[k], &self.layers[k]);
        let most = c.support_tower_maximum_supported_diameter;
        let gap = (c.support_top_distance / c.layer_height) as usize + 1;
        if c.support_structure == "tree" && self.belt.is_none() {
            return vec![];
        }
        if over.is_empty() || c.support_mesh || gap + 1 > self.n() || !c.support_use_towers || most <= 0 {
            return vec![];
        }
        let mut all: Vec<Vec<Shape>> = (1..self.n())
            .into_par_iter()
            .map(|i| {
                let small = |p: &&crate::areas::Part| area(&p.outline.0[0]) < (most * most) as f64;
                let mut below = None;
                let mut tips = vec![];
                for p in layers[i].parts.iter().filter(|p| !p.outline.is_empty()).filter(small) {
                    let below = below.get_or_insert_with(|| {
                        let mut s = layers[i - 1].outlines();
                        self.floor(i).iter().for_each(|f| s.push_all(f));
                        s
                    });
                    if below.intersection(&p.outline).is_empty() {
                        let tip = match on(&self.mods.anti, i) {
                            Some(a) => p.outline.difference(a),
                            None => p.outline.clone(),
                        };
                        if !tip.is_empty() {
                            tips.push(tip);
                        }
                    }
                }
                tips
            })
            .collect();
        all.insert(0, vec![]);
        all
    }

    /// `generateVaryingXYDisallowedArea`: next to steep walls the full distance, close to overhangs a smaller one
    fn varying(&self, layers: &[Layer], i: usize) -> Shape {
        let c = &self.cs.all;
        let plain = c.simplify();
        let smooth = |i: usize| layers[i].outlines().offset(-20).offset(20).simplify(&plain);
        let here = smooth(i);
        let angle = walls::radians(c.support_angle);
        let far = c.support_xy_distance as f64;
        let points = here.points();
        let mut sum = vec![(0u32, 0.0f64); points];
        let mut look = |other: Shape, distance: C, dz: C| {
            let natural = distance as f64 * tan(c.support_angle);
            let dz = dz as f64;
            // Anything further away than this counts the same.
            let reach = angle.min(1.57).tan() * dz.abs() + 100.0;
            let reach = if reach < 1e8 { reach as i32 } else { i32::MAX / 4 };
            let sides: Vec<(Box2, Pt, Pt)> = other
                .iter()
                .flat_map(|p| (0..p.len()).map(move |k| (p[k], p[(k + 1) % p.len()])))
                .map(|(a, b)| {
                    let min = pt(a.x.min(b.x) as C - reach as C, a.y.min(b.y) as C - reach as C);
                    let max = pt(a.x.max(b.x) as C + reach as C, a.y.max(b.y) as C + reach as C);
                    (Box2 { min, max }, a, b)
                })
                .collect();
            for (p, s) in here.iter().flatten().zip(&mut sum) {
                let mut least = C::MAX;
                for (b, from, to) in &sides {
                    if (p.x >= b.min.x) & (p.x <= b.max.x) & (p.y >= b.min.y) & (p.y <= b.max.y) {
                        least = least.min(dist2_segment(*p, *from, *to));
                    }
                }
                let wall = ((least as f64).sqrt() / dz).abs().atan();
                let ratio = (wall / angle).clamp(0.0, 1.0);
                s.0 += 1;
                s.1 += lerp(far, natural, ratio);
            }
        };
        if i > 0 {
            look(smooth(i - 1), c.support_bottom_distance, -c.layer_height);
        }
        if i + 1 < layers.len() {
            look(smooth(i + 1), c.support_top_distance, c.layer_height);
        }
        let offsets: Vec<C> = sum.iter().map(|s| if s.0 == 0 { far } else { s.1 / s.0 as f64 } as C).collect();
        let round = (far / 2.0) as C;
        offset_each(&here, &offsets).offset(round).offset(-round)
    }

    /// `generateSupportAreasForMesh`. `tips` are used up.
    fn columns(&self, k: usize, over: &[(Shape, Shape)], tips: &mut Vec<Vec<Shape>>) -> Option<Vec<Shape>> {
        let (cs, all, n) = (self.cs, self.all, self.n());
        let (mesh, layers) = (&cs.models[k], &self.layers[k]);
        // Models that are support themselves are done together, with the settings of the nozzles.
        let made = mesh.support_mesh;
        let (falls, stays) = (made && mesh.support_mesh_drop_down, made && !mesh.support_mesh_drop_down);
        let trees = mesh.support_structure != "normal" && self.belt.is_none();
        let kind = cs.all.support_type.as_str();
        if !made && (!(mesh.support_enable || cs.painted_support) || trees || kind == "none") {
            return None;
        }
        let by = &cs.all.by;
        let c = if made { &cs.nozzles[by.support_infill] } else { mesh };
        let lh = cs.all.layer_height;
        let top = if made && mesh.support_roof_enable { &cs.nozzles[by.support_roof] } else { c };
        let low = if made && mesh.support_bottom_enable { &cs.nozzles[by.support_bottom] } else { c };
        let gap = (top.support_top_distance / lh.max(1)) as usize + 1;
        if n < 2 || gap + 1 > n {
            return None;
        }
        if !made && !cs.painted_support && over.iter().all(|(b, f)| b.is_empty() && f.is_empty()) {
            return None;
        }
        let half = mesh.min_even_wall_line_width + 10;
        let line_width = cs.nozzles[by.support_infill].support_line_width;
        let z_first = c.support_xy_overrides_z == "z_overrides_xy" && !made;
        let keep_off: Vec<Shape> = (0..n)
            .into_par_iter()
            .map(|i| {
                if i == 0 || !z_first {
                    return all[i].offset(c.support_xy_distance);
                }
                let least = layers[i].outlines().offset(c.support_xy_distance_overhang);
                least.union(&self.varying(layers, i))
            })
            .collect();
        keep_off.iter().enumerate().for_each(|(i, s)| dump::shape("keepoff", i, s));

        // Steps where a support stands on a slope of the model
        let stairs = (mesh.support_bottom_stair_step_height.max(0) / lh) as usize + 1;
        let mut slopes = vec![Shape::new(); n];
        if stairs > 1 {
            let d = 10 + (lh as f64 / walls::radians(mesh.support_bottom_stair_step_min_slope).tan()) as C / 2;
            let tube = |s: &Shape, inner: C, outer: C| s.offset(outer).difference(&s.offset(-inner));
            slopes[1..].par_iter_mut().enumerate().for_each(|(k, s)| {
                let edge = tube(&all[k], d, 10).intersection(&tube(&all[k + 1], 10, d));
                *s = edge.offset(-10).offset(10 + d);
            });
            slopes[1..].par_chunks_mut(stairs).for_each(|c| {
                for k in 1..c.len() {
                    c[k] = c[k].union(&c[k - 1]);
                }
            });
        }

        let most = c.support_tower_maximum_supported_diameter;
        let towers = c.support_use_towers && most > 0;
        tips.resize(n, vec![]);
        let bottom_gap = ceil_div(low.support_bottom_distance, lh);
        // What each layer adds, whatever is above it
        let mut starts: Vec<Shape> = (0..n - gap)
            .into_par_iter()
            .map(|i| {
                let mut here = over.get(i + gap).map(|o| o.1.clone()).unwrap_or_default();
                if c.support_offset != 0 && !made && !here.is_empty() {
                    // The original takes one step more than the setting says.
                    let step = line_width / 2;
                    let (mut model, mut grown) = (all[i].clone(), here.clone());
                    let mut d = 0;
                    while d <= c.support_offset && !grown.is_empty() {
                        grown = grown.offset(step);
                        model = model.difference(&grown).offset(step);
                        grown = grown.difference(&model);
                        d += step.max(1);
                    }
                    here = here.union(&grown);
                }
                if towers && !made {
                    struts(&mut here, c);
                }
                here
            })
            .collect();
        let mut standing: Vec<Tower> = vec![];
        let mut stair = Shape::new();
        let mut areas = vec![Shape::new(); n];
        for i in (0..n - gap).rev() {
            let mut here = std::mem::take(&mut starts[i]);
            if towers && !made {
                grow_towers(c, &keep_off[i], &mut here, &mut standing, tips, i);
            }
            let above = areas.get(i + 1);
            let (rest, _) = rayon::join(
                || {
                    if stays {
                        let own = self.mods.mesh.get(i).cloned().unwrap_or_default();
                        here = self.join(&Shape::new(), &here.union(&own));
                    } else {
                        here = self.join(above.unwrap(), &here);
                        if i > 0 || self.belt.is_some() {
                            here = here.difference(&all[i]);
                        }
                    }
                    // What has become too thin to stand gets a tower under it.
                    let thin = || -> Vec<Tower> {
                        if !towers || i + 6 >= n || i < 6 + bottom_gap {
                            return vec![];
                        }
                        let left = here.parts(false).into_par_iter().with_max_len(1).filter_map(|part| {
                            let left = part.difference(&keep_off[i]).offset(-half).offset(half);
                            let a = left.area() as C;
                            (a != 0 && a <= most * most).then(|| Tower::new(left))
                        });
                        left.collect()
                    };
                    // `moveUpFromModel`, and what else is not to be there
                    let mut less = || {
                        let mut here = here.clone();
                        if let Some(d) = on(&self.mods.drop, i).filter(|_| falls) {
                            here = here.union(d);
                        }
                        if i >= bottom_gap && (bottom_gap > 0 || stairs > 1) {
                            let low = i - bottom_gap;
                            if stairs <= 1 {
                                here = here.difference(&all[low]);
                            } else {
                                let gone = stair.union(&all[low]);
                                if i.is_multiple_of(stairs) {
                                    let below = low.checked_sub(1).map(|l| all[l].clone()).unwrap_or_default();
                                    let wide = mesh.support_bottom_stair_step_width.max(0);
                                    let step = below.offset(wide).intersection(&slopes[i]);
                                    stair = match (low + 1).checked_sub(stairs) {
                                        Some(l) => all[l].intersection(&step),
                                        None => step,
                                    };
                                }
                                here = here.difference(&gone);
                            }
                        }
                        if let Some(f) = self.floor(i) {
                            here = here.difference(&f);
                        }
                        here
                    };
                    rayon::join(&mut less, thin)
                },
                || {
                    if i > 0 && !standing.is_empty() {
                        look_ahead(c, &keep_off[i - 1], &mut standing);
                    }
                },
            );
            areas[i] = rest.0;
            standing.extend(rest.1);
        }
        areas.par_iter_mut().zip(&keep_off).for_each(|(a, k)| {
            *a = a.difference(k).offset(-half).offset(half);
            a.remove_small(mesh.minimum_support_area, false);
        });
        if kind == "buildplate" {
            self.above_bed(&mut areas, c, line_width);
        }
        if gap > 1 {
            let last = n.min(n - (gap - 1));
            areas[..last].par_iter_mut().enumerate().for_each(|(i, a)| *a = a.difference(&all[i + gap - 1]));
        }
        // Nothing may stand all by itself.
        for i in 1..n - 1 {
            if !areas[i].is_empty() {
                areas[i] = areas[i].intersection(&areas[i + 1].union(&areas[i - 1]));
            }
        }
        Some(areas)
    }

    fn above_bed(&self, areas: &mut [Shape], c: &Cfg, line_width: C) {
        let (cone, sideways) = Cone::of(c);
        let mut above_bed = if self.belt.is_some() { Shape::new() } else { areas[0].clone() };
        for (i, a) in areas.iter_mut().enumerate() {
            if let Some(f) = self.floor(i) {
                let w = line_width;
                let touching = a.intersection(&f.offset(w));
                if !touching.is_empty() {
                    above_bed = above_bed.union(&touching.offset(w));
                }
                // A tilted column slides along the belt with the layers.
                above_bed = above_bed.offset(self.belt.unwrap().strip(c.layer_height) + 10).intersection(a);
            } else if i > 0 {
                if cone {
                    above_bed = above_bed.offset_with(sideways.abs() + 10, Join::Miter(10.0));
                }
                above_bed = a.intersection(&above_bed);
            }
            *a = above_bed.clone();
        }
    }

    /// `join`: the support of a layer and that of the one above it
    fn join(&self, up: &Shape, here: &Shape) -> Shape {
        let c = &self.cs.nozzles[self.cs.all.by.support_infill];
        let cone = &self.cone;
        let half = c.min_even_wall_line_width + 10;
        let mut joined = if cone.on {
            let small = up.difference(&up.offset(-cone.least / 2).offset(cone.least / 2 + 20));
            here.union(&up.offset(cone.offset)).union(&small).intersection(&cone.room)
        } else {
            here.union(up)
        };
        let d = c.support_join_distance;
        if d > 0 {
            let grown = joined.offset(-half).offset_with(d + half, Join::Round).offset_with(-d, Join::Round);
            joined = grown.union(&joined);
        }
        joined.simplify(&c.simplify())
    }

    /// `generateSupportRoof`
    fn roofs(&self, c: &Cfg, layers: &[Layer], areas: &mut [Shape], out: &mut [SupportLayer]) {
        let n = self.n();
        let lh = self.cs.all.layer_height;
        let nozzle = &self.cs.nozzles[self.cs.all.by.support_roof];
        let count = round_div(c.support_roof_height, lh);
        let gap = ceil_div(c.support_top_distance, lh);
        if count == 0 || gap >= n {
            return;
        }
        let roofs: Vec<Shape> = areas[..n - gap]
            .par_iter_mut()
            .enumerate()
            .map(|(i, a)| {
                let mut model = Shape::new();
                for l in (i + gap..=(i + count + gap).min(n - 1)).rev() {
                    model.push_all(&layers[l].outlines());
                }
                interface(a, &model, nozzle.support_roof_line_width, nozzle.support_roof_offset, c.minimum_roof_area)
            })
            .collect();
        for (i, roof) in roofs.into_iter().enumerate().rev() {
            out[i].roof.push_all(&roof);
            if i > 0 && i < n - 1 && c.support_top_distance % lh != 0 {
                let f = roof.difference(&out[i + 1].roof);
                out[i].fractional_roof.push_all(&f);
            }
        }
        let out = &*out;
        areas.par_iter_mut().enumerate().for_each(|(i, a)| {
            for k in i.saturating_sub(count + gap + 4).max(1)..=i {
                let upper = (k + count + gap + 5).min(n - 1);
                if k < n - gap && i < upper && !out[k].roof.is_empty() {
                    *a = a.difference(&out[k].roof);
                }
            }
        });
    }

    /// `generateSupportBottom`
    fn bottoms(&self, c: &Cfg, layers: &[Layer], areas: &mut [Shape], out: &mut [SupportLayer]) {
        let lh = self.cs.all.layer_height;
        let nozzle = &self.cs.nozzles[self.cs.all.by.support_bottom];
        let count = round_div(c.support_bottom_height, lh);
        let gap = ceil_div(c.support_bottom_distance, lh);
        if count == 0 {
            return;
        }
        areas.par_iter_mut().zip(out).enumerate().skip(gap).for_each(|(i, (a, o))| {
            let mut model = Shape::new();
            for l in i.saturating_sub(count + gap)..=i - gap {
                model.push_all(&layers[l].outlines());
            }
            let (w, d) = (nozzle.support_bottom_line_width, nozzle.support_bottom_offset);
            let s = interface(a, &model, w, d, c.minimum_bottom_area);
            o.bottom.push_all(&s);
        });
    }

    /// `splitGlobalSupportAreasIntoSupportInfillParts` for a layer
    fn split(&self, i: usize, area: &Shape, above: &Shape, out: &mut SupportLayer) {
        let c = &self.cs.nozzles[self.cs.all.by.support_infill];
        if area.is_empty() {
            return;
        }
        let first = i == 0 && self.belt.is_none();
        let mut inset = c.support_wall_thickness;
        if first && (c.support_pattern == "lines" || c.support_pattern == "zigzag") {
            inset += c.support_line_width;
        }
        let mut line_width = c.support_line_width;
        if first && self.cs.all.adhesion_type != "raft" {
            line_width = (line_width as f64 * c.initial_layer_line_width_factor) as C;
        }
        // Part of a layer would mean to move a belt back, so the gap is rounded up there.
        let skip = self.belt.is_some() && c.support_top_distance % c.layer_height != 0;
        for (s, fractional) in [(area.intersection(above), true), (area.difference(above), false)] {
            if fractional && skip {
                continue;
            }
            for outline in s.parts(false) {
                let bounds = outline.bounds();
                out.parts.push(SupportPart { outline, bounds, line_width, inset, fractional, ..Default::default() });
            }
        }
    }
}

/// Supports that get wider or narrower further down
struct Cone {
    on: bool,
    offset: C,
    least: C,
    /// Where they may go
    room: Shape,
}
impl Cone {
    /// Whether there are any, and how much wider they get from one layer to the one below
    fn of(c: &Cfg) -> (bool, C) {
        let a = c.support_conical_angle;
        let lh = c.layer_height as f64;
        (c.support_conical_enabled && a != 0.0, if a > 0.0 { -tan(a) * lh } else { tan(-a) * lh } as C)
    }
    fn new(cs: &Cfgs) -> Cone {
        let c = &cs.nozzles[cs.all.by.support_infill];
        let (on, offset) = Cone::of(c);
        let mut room = Shape::new();
        if on {
            let used = crate::adhesion::used(cs, &[]);
            let wide = |c: &Cfg| c.skirt_brim_line_width as f64 * c.initial_layer_line_width_factor;
            let extra = cs.nozzles.iter().zip(used).filter(|n| n.1).fold(0, |a, n| (a as f64 + wide(n.0)) as C);
            let around = |of: fn(&Cfg) -> (C, i64)| {
                let nozzles = cs.nozzles.iter().enumerate().filter(|n| cs.all.by.skirt.is_none_or(|s| s == n.0));
                let each = nozzles.map(|(_, c)| {
                    let (gap, lines) = of(c);
                    let w = c.skirt_brim_line_width as f64 * (lines - 1) as f64 * c.initial_layer_line_width_factor;
                    (gap as f64 + w + extra as f64) as C
                });
                each.max().unwrap_or(0).max(0)
            };
            let n = |n: usize| &cs.nozzles[n];
            let by = &cs.all.by;
            let d = match cs.all.adhesion_type.as_str() {
                "skirt" => around(|c| (c.skirt_gap, c.skirt_line_count)),
                "brim" => around(|c| (c.brim_width, c.brim_line_count)),
                "raft" => (n(by.raft_base).raft_base_margin)
                    .max(n(by.raft_middle).raft_interface_margin)
                    .max(n(by.raft_top).raft_surface_margin),
                _ => 0,
            };
            room = crate::areas::bed(&cs.all).offset(-d);
        }
        Cone { on, offset, least: c.support_conical_min_width, room }
    }
}

/// `std::lerp`
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    if (a <= 0.0 && b >= 0.0) || (a >= 0.0 && b <= 0.0) {
        return t * b + (1.0 - t) * a;
    }
    if t == 1.0 {
        return b;
    }
    let x = a + t * (b - a);
    if (t > 1.0) == (b > a) {
        if b < x {
            x
        } else {
            b
        }
    } else if b > x {
        x
    } else {
        b
    }
}

/// `offsetMulti`: each corner of an outline moves by a distance of its own.
fn offset_each(s: &Shape, by: &[C]) -> Shape {
    let mut out = vec![];
    let mut i = 0;
    for p in s.iter().filter(|p| !p.is_empty()) {
        let mut q = vec![];
        let (mut last, mut d) = (p[p.len() - 1], by[i + p.len() - 1]);
        for &here in p {
            let v = sub(last, here);
            if v.len2() > 100 {
                q.push(add(last, v.normal(d).left()));
                q.push(add(here, v.normal(by[i]).left()));
            }
            (last, d) = (here, by[i]);
            i += 1;
        }
        out.push(q);
    }
    Shape(clipper::with(|c| {
        c.strict = true;
        c.add_paths(&out, clipper::Kind::Subject, true);
        c.execute(clipper::Op::Union, clipper::Fill::Positive, clipper::Fill::Positive)
    }))
}

/// `handleWallStruts`: a square post in the middle of supports that are only a thin wall
fn struts(here: &mut Shape, c: &Cfg) {
    let (most, r) = (c.support_tower_maximum_supported_diameter, c.support_tower_diameter / 2);
    let mut k = 0;
    while k < here.0.len() {
        let p = &here.0[k];
        k += 1;
        if p.len() >= 6 {
            continue;
        }
        // Lengths of more than 46 mm do not fit the number the original keeps them in.
        let (mut best, mut longest) = (0, -1i32);
        for i in 0..p.len() {
            let l = dist2(p[i], p[(i + 1) % p.len()]) as i32;
            if l > longest {
                (best, longest) = (i, l);
            }
        }
        if (longest as C) < most * most {
            // The rest is not looked at any more.
            break;
        }
        let a = area(p);
        if ((a * a / longest as f64).sqrt() as i32 as C) < most {
            let (a, b) = (p[best], p[(best + 1) % p.len()]);
            let m = pt((a.x as C + b.x as C) / 2, (a.y as C + b.y as C) / 2);
            let post = [(r, r), (-r, r), (-r, -r), (r, -r)].iter().map(|&(x, y)| add(m, V { x, y })).collect();
            *here = here.union(&Shape(vec![post]));
        }
    }
}

/// A tower on its way down
struct Tower {
    is: Shape,
    /// What `grown` says about the next layer. That only depends on the tower and the model, so it is found out while
    /// the rest of a layer is still being done.
    next: Option<Step>,
}
enum Step {
    /// Goes on with this
    On(Shape),
    /// Has its full width, or there is no room left
    Done(Option<Shape>),
}

impl Tower {
    fn new(is: Shape) -> Tower {
        Tower { is, next: None }
    }
    /// A tower gets a little wider with every layer, until it has its full width.
    fn grown(&self, c: &Cfg, keep_off: &Shape) -> Step {
        let full = (c.support_tower_diameter * c.support_tower_diameter) as f64;
        let wider = if c.support_tower_roof_angle == 0.0 {
            c.support_tower_diameter / 2
        } else {
            (c.layer_height as f64 / tan(c.support_tower_roof_angle)) as C
        };
        let step = (c.support_line_width / 2).max(wider).max(1);
        if self.is.area() >= full {
            return Step::Done(None);
        }
        // Around the model, not through it
        let mut model = keep_off.clone();
        let mut t = self.is.clone();
        let mut d = 0;
        while d <= wider {
            t = t.offset_with(step, Join::Round);
            model = model.difference(&t).offset_with(step, Join::Round);
            t = t.difference(&model);
            if t.is_empty() {
                return Step::Done(None);
            }
            if t.area() >= full {
                return Step::Done(Some(t));
            }
            d += step;
        }
        Step::On(t)
    }
}

/// Finds out how towers go on. Not needed, but then it is done one after the other later.
fn look_ahead(c: &Cfg, keep_off: &Shape, towers: &mut [Tower]) {
    towers
        .par_iter_mut()
        .with_max_len(1)
        .filter(|t| t.next.is_none())
        .for_each(|t| t.next = Some(t.grown(c, keep_off)));
}

/// `handleTowers`: adds the towers of a layer.
fn grow_towers(
    c: &Cfg,
    keep_off: &Shape,
    here: &mut Shape,
    towers: &mut Vec<Tower>,
    tips: &mut [Vec<Shape>],
    i: usize,
) {
    let n = tips.len();
    let top = i + 1;
    if top + 1 >= n {
        return;
    }
    let (low, high) = tips.split_at_mut(top);
    for t in &mut high[0] {
        for b in &low[i] {
            *t = t.difference(&b.offset(c.support_tower_maximum_supported_diameter * 2));
        }
        if !t.is_empty() {
            towers.push(Tower::new(t.clone()));
        }
    }
    look_ahead(c, keep_off, towers);
    towers.retain_mut(|t| {
        *here = here.union(&t.is);
        match t.next.take() {
            Some(Step::On(s)) => {
                t.is = s;
                true
            }
            Some(Step::Done(last)) => {
                if let Some(last) = last {
                    *here = here.union(&last);
                }
                false
            }
            None => false,
        }
    });
}

/// `generateSupportInterfaceLayer`: the part of a support that touches the model, which is taken out of it
fn interface(support: &mut Shape, model: &Shape, width: C, offset: C, least: f64) -> Shape {
    if support.is_empty() {
        return Shape::new();
    }
    let mut s = support.offset(width / 2).intersection(&model.merged());
    s = s.offset(width).intersection(support);
    if offset != 0 {
        s = s.offset(offset);
        if offset > 0 {
            s = s.intersection(support);
        }
    }
    if least > 0.0 {
        s.remove_small(least, false);
    }
    *support = support.difference(&s);
    s
}

/// `getSlopedWidth`
pub fn sloped(width: C, height: C, power: f64, z: C) -> C {
    if width == 0 || height == 0 {
        return 0;
    }
    (width as f64 * (1.0 - z as f64 / height as f64).powf(power)).round_ties_even() as C
}

/// `generateInsetOutset`: lines next to each other out from an outline or into it, and how far they get
pub fn rings(s: &Shape, width: C, line: C) -> (Vec<Shape>, C) {
    let half = line / 2;
    let (mut d, sign) = (half, if width > 0 { 1 } else { -1 });
    let mut out = vec![];
    let mut now = s.clone();
    while d + half <= width * sign && !now.is_empty() {
        now = s.offset(d * sign);
        out.push(now.clone());
        d += line;
    }
    (out, (d - half) * sign)
}

/// `generateSupportBase`: the feet of supports
pub fn base(layers: &mut [SupportLayer], all: &[Shape], cs: &Cfgs, tower: Option<&crate::tower::Tower>, used: &[bool]) {
    let c = &cs.nozzles[cs.all.by.support];
    let lh = c.layer_height;
    let inside = c.support_brim_enable && c.support_base_inside_width > 0 && c.support_inside_base_height >= lh;
    let outside =
        c.support_outer_brim_enable && c.support_base_outside_width > 0 && c.support_outside_base_height >= lh;
    let most_in = if inside { c.support_inside_base_height / lh } else { 0 };
    let most_out = if outside { c.support_outside_base_height / lh } else { 0 };
    let last = (most_in.max(most_out) as usize).min(layers.len());
    if last == 0 || c.belt.is_some() {
        return;
    }
    let border = if outside { crate::areas::border(cs, None, used) } else { Shape::new() };
    layers[..last].par_iter_mut().enumerate().for_each(|(i, l)| {
        let z = i as C * lh;
        if l.parts.iter().all(|p| p.fractional) {
            return;
        }
        let wider = sloped(
            c.support_base_outside_width,
            c.support_outside_base_height,
            c.support_outside_base_curve_magnitude,
            z,
        );
        for p in l.parts.iter_mut().filter(|p| !p.fractional) {
            p.base_outside = Some(p.outline.offset(wider));
        }
        if i == 0 && c.adhesion_type != "raft" {
            return;
        }
        if outside && (i as C) < most_out {
            let mut keep_off = Shape::new();
            l.parts.iter().filter(|p| p.fractional).for_each(|p| keep_off.push_all(&p.outline));
            keep_off.push_all(&all[i].offset(c.support_xy_distance));
            tower.iter().for_each(|t| keep_off.0.push(t.outline(i as C).clone()));
            keep_off.push_all(&l.roof);
            keep_off.push_all(&l.bottom);
            let keep_off = keep_off.merged();
            let mut own = Shape::new();
            l.parts.iter().filter(|p| !p.fractional).for_each(|p| own.push_all(&p.outline));
            let lines: Vec<Poly> = rings(&own, wider, c.support_line_width).0.into_iter().flat_map(|s| s.0).collect();
            let lines = lines.into_iter().map(|p| Loose { p, ends: Ends::Polygon }).collect();
            l.base.extend(cut_loose(cut_loose(lines, &keep_off, false), &border, true));
        }
        if inside && (i as C) < most_in {
            let w = sloped(
                c.support_base_inside_width,
                c.support_inside_base_height,
                c.support_inside_base_curve_magnitude,
                z,
            );
            for p in l.parts.iter_mut().filter(|p| !p.fractional) {
                let own = p.outline.offset(-p.inset);
                let (lines, d) = rings(&own, -w, c.support_line_width);
                p.base_inside = Some(own.offset(d));
                l.base.extend(lines.into_iter().flat_map(|s| s.0).map(|p| Loose { p, ends: Ends::Polygon }));
            }
        }
    });
}

/// `MixedLinesSet::intersection` or `difference`
pub fn cut_loose(lines: Vec<Loose>, by: &Shape, keep: bool) -> Vec<Loose> {
    if lines.is_empty() || by.is_empty() {
        return if keep { vec![] } else { lines };
    }
    let paths: Vec<Poly> = lines
        .into_iter()
        .map(|mut l| {
            if l.ends == Ends::Polygon {
                l.p.push(l.p[0]);
            }
            l.p
        })
        .collect();
    let op = if keep { clipper::Op::Intersection } else { clipper::Op::Difference };
    let cut = clipper::with(|c| {
        paths.iter().for_each(|p| _ = c.add_path(p, clipper::Kind::Subject, false));
        c.add_paths(&by.0, clipper::Kind::Clip, true);
        c.execute_tree(op, clipper::Fill::EvenOdd, clipper::Fill::EvenOdd).open_paths()
    });
    let ends = |p: &Poly| if p.first() == p.last() { Ends::Shut } else { Ends::Open };
    cut.into_iter().filter(|p| !p.is_empty()).map(|p| Loose { ends: ends(&p), p }).collect()
}

/// `generateNaiveInset`: walls that follow the outline at even distances
fn plain_walls(s: &Shape, thickness: C, width: C) -> (Vec<Vec<Line>>, Shape) {
    if thickness <= 0 {
        return (vec![], s.clone());
    }
    let count = (thickness as f64 / width as f64).round_ties_even() as C;
    let w = thickness / count.max(1);
    if count == 0 {
        return (vec![], Shape::new());
    }
    let lines = (0..count).map(|k| {
        let d = if k == 0 { w / 2 } else { w + (k - 1) * w + w / 2 };
        let one = |p: Poly| {
            let j = p.iter().chain(&p[..1]).map(|&p| Junction { p, w: w as i32, inset: k as u16 }).collect();
            Line { inset: k as u16, odd: false, closed: false, j }
        };
        s.offset(-d).0.into_iter().filter(|p| p.len() > 2).map(one).collect()
    });
    (lines.collect(), s.offset(-(w + (count - 1) * w)))
}

/// `generateGradualSupport`
fn gradual(layers: &mut [SupportLayer], c: &Cfg) {
    let n = layers.len();
    let lh = c.layer_height;
    let per_step = round_div(c.gradual_support_infill_step_height, lh) as i64;
    let skip = per_step as f64 / (per_step as f64 / 8.0).ceil().max(1.0);
    let connected = c.zig_zaggify_infill || c.infill_pattern == "zigzag";
    let plain = c.simplify();
    let old = &*layers;
    type Out = (Vec<Vec<Line>>, Vec<Vec<Shape>>);
    let all: Vec<Vec<Out>> = (0..n - 1)
        .into_par_iter()
        .map(|i| {
            let one = |p: &SupportPart| {
                if p.outline.is_empty() {
                    return Default::default();
                }
                let (walls, inner) = plain_walls(&p.outline, p.inset, c.support_line_width);
                let infill = p.base_inside.clone().unwrap_or(inner);
                let (mut sparse, mut denser) = (infill.clone(), Shape::new());
                let mut out = vec![];
                for step in 0..c.gradual_support_infill_steps {
                    let mut up = (i as i64 + step * per_step + skip as i64) as f64;
                    let last = (i as i64 + (step + 1) * per_step) as f64;
                    while up <= last {
                        if up as usize >= n {
                            sparse = Shape::new();
                            break;
                        }
                        let mut above = Shape::new();
                        for q in old[up as usize].parts.iter().filter(|q| q.bounds.hit(&p.bounds)) {
                            above.push_all(&q.outline);
                        }
                        sparse = sparse.intersection(&above);
                        if skip <= 0.0 {
                            break;
                        }
                        up += skip;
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
                (walls, out)
            };
            old[i].parts.iter().map(one).collect()
        })
        .collect();
    for (l, all) in layers.iter_mut().zip(all) {
        for (p, (walls, densities)) in l.parts.iter_mut().zip(all) {
            p.walls = walls;
            p.densities = densities;
        }
    }
}

/// `combineSupportInfillLayers`
fn combine(layers: &mut [SupportLayer], c: &Cfg) {
    let amount = round_div(c.support_infill_sparse_thickness, c.layer_height).max(1);
    if amount <= 1 || layers.is_empty() {
        return;
    }
    let first = (amount - 1) - (amount - 1) % amount;
    let last = layers.len() - 1;
    for i in (first..=last - last % amount).step_by(amount) {
        for k in 1..amount {
            if i < k + first {
                break;
            }
            let (low, high) = layers.split_at_mut(i);
            let low = &mut low[i - k];
            for p in high[0].parts.iter_mut().filter(|p| !p.outline.is_empty()) {
                let count = p.densities.len();
                for (d, all) in p.densities.iter_mut().enumerate() {
                    let mut result = Shape::new();
                    for q in low.parts.iter_mut().filter(|q| q.bounds.hit(&p.bounds)) {
                        let both = all[k - 1].intersection(&q.outline).offset(-200).offset(200);
                        if both.is_empty() {
                            continue;
                        }
                        result.push_all(&both);
                        all[k - 1] = all[k - 1].difference(&both);
                        let deepest = if d + 1 == count { q.densities.len() } else { d + 1 };
                        for e in d..deepest.min(q.densities.len()) {
                            q.densities[e][0] = q.densities[e][0].difference(&both);
                        }
                    }
                    all.push(result);
                }
            }
        }
    }
}
