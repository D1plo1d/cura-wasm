//! Columns under whatever would hang in the air: CuraEngine's `AreaSupport`, step for step.

use crate::arachne::{Junction, Line};
use crate::areas::{Belt, Heights, Layer, REACH};
use crate::cfg::Cfg;
use crate::clipper;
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
    pub fn infill(&self) -> Shape {
        Shape(self.parts.iter().flat_map(|p| p.outline.0.iter().cloned()).collect())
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
fn round_div(a: C, b: C) -> usize {
    ((a + b / 2) / b).max(0) as usize
}
fn ceil_div(a: C, b: C) -> usize {
    ((a + b - 1) / b).max(0) as usize
}

struct Job<'a> {
    /// The outlines of everything on each layer
    all: &'a [Shape],
    h: &'a Heights,
    cfg: &'a Cfg,
    belt: Option<Belt>,
}

/// All supports. `layers` are those of each model.
pub fn support(layers: &[Vec<Layer>], all: &[Shape], h: &Heights, cfg: &Cfg, belt: Option<Belt>) -> Vec<SupportLayer> {
    let n = all.len();
    let mut out = vec![SupportLayer::default(); n];
    let gap = (cfg.support_top_distance / cfg.layer_height.max(1)) as usize + 1;
    if !cfg.support_enable || n < 2 || gap + 1 > n {
        return out;
    }
    let j = Job { all, h, cfg, belt };
    let hanging: Vec<Vec<(Shape, Shape)>> = layers.iter().map(|l| j.overhangs(l)).collect();
    if dump::on() {
        for (i, (b, f)) in hanging.iter().flat_map(|m| m.iter().enumerate()) {
            dump::shape("overhang", i, b);
            dump::shape("fullhang", i, f);
        }
    }
    if cfg.support_type == "none" {
        return out;
    }
    let hangs = hanging.iter().flatten().any(|(b, f)| !b.is_empty() || !f.is_empty());
    if hangs && cfg.support_structure == "tree" && belt.is_none() {
        j.tree(&hanging, gap, &mut out);
        return out;
    }
    let mut areas = vec![Shape::new(); n];
    for (l, over) in layers.iter().zip(hanging.iter()) {
        if over.iter().all(|(b, f)| b.is_empty() && f.is_empty()) {
            continue;
        }
        for (all, one) in areas.iter_mut().zip(j.columns(l, over, gap)) {
            all.push_all(&one);
        }
    }
    areas.par_iter_mut().for_each(|a| *a = a.merged());
    areas.iter().enumerate().for_each(|(i, a)| dump::shape("columns", i, a));
    for l in layers {
        if cfg.support_roof_enable {
            j.roofs(l, &mut areas, &mut out);
        }
        if cfg.support_bottom_enable {
            j.bottoms(l, &mut areas, &mut out);
        }
    }
    let basic: Vec<Shape> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut s = Shape::new();
            for m in &hanging {
                if let Some((b, _)) = m.get(i + gap) {
                    s.push_all(b);
                }
            }
            s.merged()
        })
        .collect();
    out[..n - 1].par_iter_mut().enumerate().for_each(|(i, l)| j.split(i, &areas[i], &basic[i], l));
    out
}

/// Densities and walls. Comes after everything else that needs to know where supports are.
pub fn finish(layers: &mut [SupportLayer], cfg: &Cfg) {
    if layers.iter().all(SupportLayer::is_empty) {
        return;
    }
    gradual(layers, cfg);
    combine(layers, cfg);
    for l in layers.iter_mut() {
        let w = cfg.support_line_width;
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
    fn overhangs(&self, layers: &[Layer]) -> Vec<(Shape, Shape)> {
        let c = self.cfg;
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
                let basic = own.difference(&below);
                let full = basic.offset(reach * smooth as C + 100).intersection(&own);
                (basic, full)
            })
            .collect()
    }

    /// `detectOverhangPoints`: for each layer the small parts with nothing at all below them
    fn tips(&self, layers: &[Layer]) -> Vec<Vec<Shape>> {
        let most = self.cfg.support_tower_maximum_supported_diameter;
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
                        tips.push(p.outline.clone());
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
        let c = self.cfg;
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
                let ratio = (wall / angle).min(1.0).max(0.0);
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

    /// `generateSupportAreasForMesh`
    fn columns(&self, layers: &[Layer], over: &[(Shape, Shape)], gap: usize) -> Vec<Shape> {
        let (c, all, n) = (self.cfg, self.all, self.n());
        let lh = c.layer_height;
        let half = c.min_even_wall_line_width + 10;
        let z_first = c.support_xy_overrides_z == "z_overrides_xy";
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
        let stairs = (c.support_bottom_stair_step_height.max(0) / lh) as usize + 1;
        let mut slopes = vec![Shape::new(); n];
        if stairs > 1 {
            let d = 10 + (lh as f64 / walls::radians(c.support_bottom_stair_step_min_slope).tan()) as C / 2;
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
        let mut tips = if towers { self.tips(layers) } else { vec![] };
        let bottom_gap = ceil_div(c.support_bottom_distance, lh);
        // What each layer adds, whatever is above it
        let mut starts: Vec<Shape> = (0..n - gap)
            .into_par_iter()
            .map(|i| {
                let mut here = over[i + gap].1.clone();
                if c.support_offset != 0 {
                    // The original takes one step more than the setting says.
                    let step = c.support_line_width / 2;
                    let (mut model, mut grown) = (all[i].clone(), here.clone());
                    let mut d = 0;
                    while d <= c.support_offset {
                        grown = grown.offset(step);
                        model = model.difference(&grown).offset(step);
                        grown = grown.difference(&model);
                        d += step.max(1);
                    }
                    here = here.union(&grown);
                }
                if towers {
                    struts(&mut here, c);
                }
                here
            })
            .collect();
        let cone = Cone::new(c);
        let mut roofs: Vec<Shape> = vec![];
        let mut stair = Shape::new();
        let mut areas = vec![Shape::new(); n];
        for i in (0..n - gap).rev() {
            let mut here = std::mem::take(&mut starts[i]);
            if towers {
                grow_towers(c, &keep_off[i], &mut here, &mut roofs, &mut tips, i);
            }
            here = self.join(&areas[i + 1], &here, half, &cone);
            if i > 0 || self.belt.is_some() {
                here = here.difference(&all[i]);
            }
            if towers && i + 6 < n && i >= 6 + bottom_gap {
                // What has become too thin to stand gets a tower under it.
                for part in here.parts(false) {
                    let left = part.difference(&keep_off[i]).offset(-half).offset(half);
                    let a = left.area() as C;
                    if a != 0 && a <= most * most {
                        roofs.push(left);
                    }
                }
            }
            // `moveUpFromModel`
            if i >= bottom_gap && (bottom_gap > 0 || stairs > 1) {
                let low = i - bottom_gap;
                if stairs <= 1 {
                    here = here.difference(&all[low]);
                } else {
                    let gone = stair.union(&all[low]);
                    if i.is_multiple_of(stairs) {
                        let below = low.checked_sub(1).map(|l| all[l].clone()).unwrap_or_default();
                        let step = below.offset(c.support_bottom_stair_step_width.max(0)).intersection(&slopes[i]);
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
            areas[i] = here;
        }
        areas.par_iter_mut().zip(&keep_off).for_each(|(a, k)| {
            *a = a.difference(k).offset(-half).offset(half);
            a.remove_small(c.minimum_support_area, false);
        });
        if c.support_type == "buildplate" {
            self.from_bed(&mut areas, &cone);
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
        areas
    }

    fn from_bed(&self, areas: &mut [Shape], cone: &Cone) {
        let mut from_bed = if self.belt.is_some() { Shape::new() } else { areas[0].clone() };
        for (i, a) in areas.iter_mut().enumerate() {
            if let Some(f) = self.floor(i) {
                let w = self.cfg.support_line_width;
                let touching = a.intersection(&f.offset(w));
                if !touching.is_empty() {
                    from_bed = from_bed.union(&touching.offset(w));
                }
                // A tilted column slides along the belt with the layers.
                from_bed = from_bed.offset(self.belt.unwrap().strip(self.cfg.layer_height) + 10).intersection(a);
            } else if i > 0 {
                if cone.on {
                    from_bed = from_bed.offset_with(cone.offset.abs() + 10, Join::Miter(10.0));
                }
                from_bed = a.intersection(&from_bed);
            }
            *a = from_bed.clone();
        }
    }

    /// `join`: the support of a layer and that of the one above it
    fn join(&self, up: &Shape, here: &Shape, half: C, cone: &Cone) -> Shape {
        let c = self.cfg;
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
    fn roofs(&self, layers: &[Layer], areas: &mut [Shape], out: &mut [SupportLayer]) {
        let (c, n) = (self.cfg, self.n());
        let lh = c.layer_height;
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
                interface(a, &model, c.support_roof_line_width, c.support_roof_offset, c.minimum_roof_area)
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
    fn bottoms(&self, layers: &[Layer], areas: &mut [Shape], out: &mut [SupportLayer]) {
        let c = self.cfg;
        let count = round_div(c.support_bottom_height, c.layer_height);
        let gap = ceil_div(c.support_bottom_distance, c.layer_height);
        if count == 0 {
            return;
        }
        areas.par_iter_mut().zip(out).enumerate().skip(gap).for_each(|(i, (a, o))| {
            let mut model = Shape::new();
            for l in i.saturating_sub(count + gap)..=i - gap {
                model.push_all(&layers[l].outlines());
            }
            let s = interface(a, &model, c.support_bottom_line_width, c.support_bottom_offset, c.minimum_bottom_area);
            o.bottom.push_all(&s);
        });
    }

    /// `splitGlobalSupportAreasIntoSupportInfillParts` for a layer
    fn split(&self, i: usize, area: &Shape, above: &Shape, out: &mut SupportLayer) {
        let c = self.cfg;
        if area.is_empty() {
            return;
        }
        let first = i == 0 && self.belt.is_none();
        let mut inset = c.support_wall_thickness;
        if first && (c.support_pattern == "lines" || c.support_pattern == "zigzag") {
            inset += c.support_line_width;
        }
        let mut line_width = c.support_line_width;
        if first && c.adhesion_type != "raft" {
            line_width = (line_width as f64 * c.initial_layer_line_width_factor) as C;
        }
        for (s, fractional) in [(area.intersection(above), true), (area.difference(above), false)] {
            for outline in s.parts(false) {
                let bounds = outline.bounds();
                out.parts.push(SupportPart { outline, bounds, line_width, inset, fractional, ..Default::default() });
            }
        }
    }

    /// Branches instead of columns
    fn tree(&self, hanging: &[Vec<(Shape, Shape)>], gap: usize, out: &mut [SupportLayer]) {
        let (c, all, n) = (self.cfg, self.all, self.n());
        let over = |i: usize| {
            let mut s = Shape::new();
            hanging.iter().for_each(|m| s.push_all(&m[i].1));
            s
        };
        let half = c.min_even_wall_line_width + 10;
        let keep_off: Vec<Shape> = (0..n)
            .into_par_iter()
            .map(|i| {
                let o = &all[i];
                if c.support_xy_overrides_z != "z_overrides_xy" || i == 0 {
                    return o.offset(c.support_xy_distance);
                }
                let near = o.offset(c.support_xy_distance_overhang);
                let hanging = o.difference(&all[i - 1].offset(10)).offset(c.support_xy_distance + 10);
                near.union(&o.offset(c.support_xy_distance).difference(&hanging))
            })
            .collect();
        // Dense layers right under the model, and the branches below those
        let roof = if c.support_roof_enable { round_div(c.support_roof_height, c.layer_height) } else { 0 };
        let mut held = vec![Shape::new(); n];
        for i in gap..n {
            let here = over(i);
            if here.is_empty() {
                continue;
            }
            let low = i - gap;
            for l in &mut out[(low + 1).saturating_sub(roof)..low + 1] {
                l.roof.push_all(&here);
            }
            if let Some(h) = low.checked_sub(roof) {
                held[h].push_all(&here);
            }
        }
        held.par_iter_mut().for_each(|h| *h = h.merged());
        let trunks = crate::tree::grow(all, &held, &keep_off, self.h, c);
        out.par_iter_mut().zip(trunks).enumerate().for_each(|(i, (l, t))| {
            if !l.roof.is_empty() {
                l.roof = l.roof.merged().difference(&keep_off[i]).opened(half);
                l.roof.remove_small(c.minimum_roof_area, false);
            }
            let rest = t.difference(&l.roof);
            self.split(i, &rest, &Shape::new(), l);
        });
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
    fn new(c: &Cfg) -> Cone {
        let a = c.support_conical_angle;
        let lh = c.layer_height as f64;
        let offset = if a > 0.0 { -tan(a) * lh } else { tan(-a) * lh } as C;
        let on = c.support_conical_enabled && a != 0.0;
        let mut room = Shape::new();
        if on {
            let f = c.initial_layer_line_width_factor;
            let w = c.skirt_brim_line_width as f64;
            let around = |gap: C, lines: i64| (gap as f64 + w * (lines - 1) as f64 * f + ((w * f) as C) as f64) as C;
            let d = match c.adhesion_type.as_str() {
                "skirt" => around(c.skirt_gap, c.skirt_line_count).max(0),
                "brim" => around(c.brim_width, c.brim_line_count).max(0),
                "raft" => c.raft_base_margin.max(c.raft_interface_margin).max(c.raft_surface_margin),
                _ => 0,
            };
            room = crate::areas::bed(c).offset(-d);
        }
        Cone { on, offset, least: c.support_conical_min_width, room }
    }
}

/// `std::lerp`
fn lerp(a: f64, b: f64, t: f64) -> f64 {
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

/// `handleTowers`: adds the towers of a layer, each a little wider than on the layer above until it has its full width.
fn grow_towers(
    c: &Cfg,
    keep_off: &Shape,
    here: &mut Shape,
    roofs: &mut Vec<Shape>,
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
            roofs.push(t.clone());
        }
    }
    let full = (c.support_tower_diameter * c.support_tower_diameter) as f64;
    let wider = if c.support_tower_roof_angle == 0.0 {
        c.support_tower_diameter / 2
    } else {
        (c.layer_height as f64 / tan(c.support_tower_roof_angle)) as C
    };
    let step = (c.support_line_width / 2).max(wider).max(1);
    for t in roofs.iter_mut().filter(|t| !t.is_empty()) {
        *here = here.union(t);
        if t.area() >= full {
            *t = Shape::new();
            continue;
        }
        // Around the model, not through it
        let mut model = keep_off.clone();
        let mut d = 0;
        while d <= wider {
            *t = t.offset_with(step, Join::Round);
            model = model.difference(t).offset_with(step, Join::Round);
            *t = t.difference(&model);
            if t.is_empty() {
                break;
            }
            if t.area() >= full {
                *here = here.union(t);
                *t = Shape::new();
                break;
            }
            d += step;
        }
    }
    roofs.retain(|t| !t.is_empty());
}

/// `generateSupportInterfaceLayer`: the part of a support that touches the model, which is taken out of it
fn interface(support: &mut Shape, model: &Shape, width: C, offset: C, least: f64) -> Shape {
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
fn sloped(width: C, height: C, power: f64, z: C) -> C {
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
pub fn base(layers: &mut [SupportLayer], all: &[Shape], c: &Cfg) {
    let lh = c.layer_height;
    let inside = c.support_brim_enable && c.support_base_inside_width > 0 && c.support_inside_base_height >= lh;
    let outside = c.support_outer_brim_enable && c.support_base_outside_width > 0 && c.support_outside_base_height >= lh;
    let most_in = if inside { c.support_inside_base_height / lh } else { 0 };
    let most_out = if outside { c.support_outside_base_height / lh } else { 0 };
    let last = (most_in.max(most_out) as usize).min(layers.len());
    if last == 0 || c.belt.is_some() {
        return;
    }
    let border = if outside { crate::areas::border(c) } else { Shape::new() };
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
