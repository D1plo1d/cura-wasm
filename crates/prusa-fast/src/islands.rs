//! The walls of all layers of an object, and which walls and areas for infill belong to which island: what is in PrusaSlicer's `Layer`

use boostvoronoi::utils::sort::sort;

use crate::clipper::{point_in, Fill, Op, Pt};
use crate::fuzzy::Fuzzy;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::inside::{More, Surfaces};
use crate::object::{For, Island, Layer, Object, Source, Span, Trouble};
use crate::ops::Islands;
use crate::par;
use crate::perimeters::{self, Made};
use crate::plastic::{gap2, length, role, Flow, Plastic, TooThin};
use crate::rows::scale;
use crate::surfaces::{kind, with};
use crate::variable::Variable;
use crate::walls::Shape;

const EPSILON: f64 = 0.0001;

impl Plastic {
    pub fn role(&self) -> u16 {
        self.paths().first().map_or(0, |p| p.how.role)
    }
    /// `middle_point`
    pub fn middle(&self) -> Pt {
        let of = |p: &[Pt]| p[p.len() / 2];
        match self {
            Plastic::Path(p, _) => of(&p.points),
            Plastic::Row(p) | Plastic::Loop(p, _) => of(&p[p.len() / 2].points),
            Plastic::All(all, _) => all[all.len() / 2].middle(),
        }
    }
}
impl Islands {
    /// One by one
    pub fn apart(&self) -> Vec<Islands> {
        self.each().map(|r| self.some(r)).collect()
    }
}
/// `ExPolygon::contains`
pub fn holds(s: &Islands, p: Pt) -> bool {
    let mut all = s.shape.iter();
    all.next().is_some_and(|c| point_in(p, c) != 0) && all.all(|h| point_in(p, h) != 1)
}
/// `Polygon::point_projection`: the square of how far a point is from the nearest one on an outline
fn projected(p: Pt, points: &[Pt]) -> (f64, Pt) {
    let far = |q: Pt| gap2(p, q).sqrt();
    let mut best = (f64::MAX, p);
    let mut look = |q: Pt| {
        let d = far(q);
        if d < best.0 {
            best = (d, q);
        }
    };
    for (i, a) in points.iter().enumerate() {
        let b = points[if i + 1 == points.len() { 0 } else { i + 1 }];
        look(*a);
        look(b);
        let sub = |a: Pt, b: Pt| (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64);
        let (v, w) = (sub(b, *a), sub(p, *a));
        let l2 = v.0 * v.0 + v.1 * v.1;
        if l2 > 0.0 {
            let t = (v.0 * w.0 + v.1 * w.1) / l2;
            if t > 0.0 && t < 1.0 {
                let at = |a: i32, v: f64| whole32((a as f64 + t * v + 0.5).floor());
                look(Pt::new(at(a.x, v.0), at(a.y, v.1)));
            }
        }
    }
    (gap2(best.1, p), best.1)
}
/// The square of how far a point is from an island's outlines
pub fn distance2(s: &Islands, p: Pt) -> f64 {
    let mut all = s.shape.iter().map(|o| projected(p, o).0);
    let first = all.next().unwrap_or(f64::MAX);
    all.fold(first, |a, b| if b < a { b } else { a })
}
/// `polygons_match`: the same outline, wherever it begins
fn same_outline(a: &[Pt], b: &[Pt]) -> bool {
    let Some(at) = b.first().and_then(|f| a.iter().position(|p| p == f)) else { return a.is_empty() && b.is_empty() };
    a.len() == b.len() && a[at..].iter().chain(&a[..at]).eq(b)
}
fn same_island(a: &Islands, b: &Islands) -> bool {
    a.hole.len() == b.hole.len() && a.shape.iter().zip(b.shape.iter()).all(|(a, b)| same_outline(a, b))
}
fn corners(b: &Bounds) -> [i32; 4] {
    b.0
}
fn outer(s: &Islands) -> Bounds {
    Bounds::of(s.shape.get(0))
}
/// `union_ex` and the like need everything in one list.
fn together<'a>(all: impl IntoIterator<Item = &'a Islands>) -> Islands {
    let mut out = Islands::default();
    all.into_iter().for_each(|s| out.append(s));
    out
}

impl Source<'_> {
    /// `LayerRegion::bridging_flow`. `thick`: whatever the settings say
    pub fn over_air(&self, region: usize, what: For, height: f64, first: bool, thick: bool) -> Result<Flow, TooThin> {
        let ratio = self.regions[region].bridge_flow_ratio;
        if self.set.thick_bridges || thick {
            let i = (self.nozzle(region, what) as usize).wrapping_sub(1);
            let nozzle = *self.fixed.nozzle_diameter.at(i) as f32;
            return Ok(Flow::round(ratio.sqrt() as f32 * nozzle, nozzle));
        }
        let f = self.flow(region, what, height, first)?;
        f.with_volume((f.volume()? * ratio) as f32)
    }
    /// `has_compatible_layer_regions`: whether two regions can have their walls made as one
    fn alike(&self, a: usize, b: usize) -> bool {
        let (a, b) = (&self.regions[a], &self.regions[b]);
        let gaps = |r: &crate::config::OfRegion| if r.gap_fill_enabled { r.gap_fill_speed } else { 0.0 };
        a.perimeter_extruder == b.perimeter_extruder
            && a.perimeters == b.perimeters
            && a.perimeter_speed == b.perimeter_speed
            && a.external_perimeter_speed == b.external_perimeter_speed
            && gaps(a) == gaps(b)
            && a.overhangs == b.overhangs
            && a.perimeter_extrusion_width == b.perimeter_extrusion_width
            && a.thin_walls == b.thin_walls
            && a.external_perimeters_first == b.external_perimeters_first
            && a.infill_overlap == b.infill_overlap
            && a.enable_dynamic_overhang_speeds == b.enable_dynamic_overhang_speeds
            && (!a.enable_dynamic_overhang_speeds
                || a.overhang_speed_0 == b.overhang_speed_0
                    && a.overhang_speed_1 == b.overhang_speed_1
                    && a.overhang_speed_2 == b.overhang_speed_2
                    && a.overhang_speed_3 == b.overhang_speed_3)
    }
    fn skin(&self, region: usize) -> Fuzzy {
        let r = &self.regions[region];
        Fuzzy { kind: r.fuzzy_skin, thickness: scale(r.fuzzy_skin_thickness), distance: scale(r.fuzzy_skin_point_dist) }
    }
    /// How wide Arachne's walls may be
    pub fn variable(&self) -> Variable {
        let o = &self.set;
        let nozzles = &self.fixed.nozzle_diameter.0;
        let least = nozzles.iter().copied().fold(f64::INFINITY, |a, b| if b < a { b } else { a }) as f32;
        let of =
            |s: crate::config::Share| whole32(scale(if s.percent { s.value * 0.01 * least as f64 } else { s.value }));
        Variable {
            transition_length: of(o.wall_transition_length),
            distribution: o.wall_distribution_count,
            min_feature: of(o.min_feature_size),
            min_bead: of(o.min_bead_width),
            transition_deviation: of(o.wall_transition_filter_deviation),
            transition_angle: (std::f64::consts::PI * o.wall_transition_angle / 180.0) as f32,
        }
    }
    /// All that `perimeters::make` has to know
    fn walls(&self, l: &Layer, region: usize) -> Result<perimeters::Settings, TooThin> {
        let (f, o, r) = (&self.fixed, &self.set, &self.regions[region]);
        let flow = |what| self.flow(region, what, l.height, l.id == 0);
        let solid = flow(For::Solid)?;
        let spiral =
            f.spiral_vase && l.id >= r.bottom_solid_layers as usize && l.z >= r.bottom_solid_min_thickness - EPSILON;
        let in_air = r.overhangs && l.id as i32 > o.raft_layers;
        let held = o.has_support() && o.support_material_contact_distance == 0.0;
        Ok(perimeters::Settings {
            outer: flow(For::Outer)?,
            inner: flow(For::Inner)?,
            bridge: self.over_air(region, For::Inner, l.height, l.id == 0, false)?,
            solid,
            height: l.height,
            resolution: scale(f.gcode_resolution),
            nozzle: *f.nozzle_diameter.at((r.perimeter_extruder as usize).wrapping_sub(1)),
            overlap: r.infill_overlap.value,
            overlap_percent: r.infill_overlap.percent as i32,
            layer: l.id as i32,
            infill_width: r.infill_extrusion_width.of(solid.nozzle as f64),
            fuzzy: self.skin(region),
            walls: r.perimeters,
            one_on_top: r.top_one_perimeter_type,
            one_on_first: r.only_one_perimeter_first_layer as i32,
            arachne: (o.perimeter_generator == 1) as i32,
            spiral: spiral as i32,
            overhangs: r.overhangs as i32,
            detect: (in_air && !held) as i32,
            extra: (in_air && r.extra_perimeters_on_overhangs && r.perimeters > 0) as i32,
            gaps: r.fills_gaps() as i32,
            thin: r.thin_walls as i32,
            outer_first: r.external_perimeters_first as i32,
            brim: (o.brim_width > 0.0) as i32,
            hollow: (r.fill_density == 0.0) as i32,
            variable: self.variable(),
        })
    }
}
impl Flow {
    /// `with_cross_section`
    pub fn with_volume(&self, new: f32) -> Result<Flow, TooThin> {
        const ROUND: f64 = 1.0 - 0.25 * std::f64::consts::PI;
        let old = self.volume()? as f32;
        let wide = |spacing: f32, height: f32| (spacing as f64 + height as f64 * ROUND) as f32;
        if new as f64 > old as f64 + EPSILON {
            if new / self.height > self.spacing {
                let height = new / self.spacing;
                return Ok(Flow { width: wide(self.spacing, height), height, bridge: 0, ..*self });
            }
            return self.with_width(wide(old / self.height, self.height));
        }
        if (new as f64) < old as f64 - EPSILON {
            let width = self.width - (old - new) / self.height;
            if width > self.height {
                return self.with_width(width);
            }
            let across = (2.0 * (new as f64 / std::f64::consts::PI).sqrt() as f32 as f64) as f32;
            return Ok(Flow { width: across, height: across, bridge: 0, ..*self });
        }
        Ok(*self)
    }
}

/// What the walls of some regions of a layer leave: those of one of them, and all that belongs to them
struct Group {
    region: usize,
    /// All that share these walls
    all: Vec<usize>,
    slices: Surfaces,
    made: std::sync::Arc<Result<Made, TooThin>>,
}

impl Object<'_> {
    /// `PrintObject::make_perimeters`
    pub fn walls(&mut self) -> Result<(), Trouble> {
        for r in 0..self.source.regions.len() {
            let s = &self.source.regions[r];
            if s.extra_perimeters && s.perimeters > 0 && s.fill_density != 0.0 && self.layers.len() > 1 {
                let made = par::map(self.layers.len() - 1, |k| self.more_walls(k, r));
                for (l, more) in self.layers.iter_mut().zip(made) {
                    for (m, more) in l.parts[r].slices.more.iter_mut().zip(more?) {
                        m.extra_perimeters = more;
                    }
                }
            }
        }
        let made = par::map(self.layers.len(), |k| self.groups(k));
        let made = made.into_iter().collect::<Result<Vec<_>, _>>()?;
        let layers = &mut self.layers;
        let source = &self.source;
        let results: Vec<std::sync::Mutex<Option<TooThin>>> = layers.iter().map(|_| None.into()).collect();
        par::change(layers, |k, l| {
            l.islands = l.shape.each().map(|_| vec![]).collect();
            for g in &made[k] {
                match &*g.made {
                    Ok(m) => l.sort_in(source, g, m),
                    Err(e) => *results[k].lock().unwrap_or_else(|e| e.into_inner()) = Some(*e),
                }
            }
        });
        for r in results {
            if let Some(e) = r.into_inner().unwrap_or_else(|e| e.into_inner()) {
                return Err(e.into());
            }
        }
        Ok(())
    }
    /// How many walls more each surface has, for what is above to have something to stand on
    fn more_walls(&self, k: usize, region: usize) -> Result<Vec<u16>, TooThin> {
        let above = &self.layers[k + 1].parts[region].slices.islands.shape;
        let around = |p: &[Pt]| {
            let ends = if p.len() > 1 { gap2(p[p.len() - 1], p[0]).sqrt() } else { 0.0 };
            p.windows(2).fold(ends, |a, w| a + gap2(w[1], w[0]).sqrt())
        };
        let all = above.iter().fold(0.0, |a, p| a + around(p));
        let mut lines = Shape::default();
        for p in above.iter() {
            lines.points.extend(p);
            lines.push(&p[..1]);
        }
        let spacing = self.flow(k, region, For::Inner)?.spacing_nm();
        let outer = self.flow(k, region, For::Outer)?;
        let first = outer.width_nm() / 2 + outer.spacing_nm() / 2;
        let more = self.source.regions[region].perimeters - 1;
        let deep = whole32(spacing as f64 * 1.5);
        let own = &self.layers[k].parts[region].slices;
        let count = |(s, m): (Islands, &More)| {
            let mut extra = m.extra_perimeters;
            loop {
                let thick = first.wrapping_add((more + extra as i32).wrapping_mul(spacing));
                let inside = with(|t| {
                    let a = t.offset_islands(&s, -(thick as f32));
                    let b = t.offset_islands(&s, -(thick.wrapping_add(deep) as f32));
                    let near = t.diff(&a, &b);
                    t.cut_open(Op::Intersection, &lines, &near)
                });
                if inside.iter().fold(0.0, |a, l| a + length(l)) <= all * 0.3 {
                    return extra;
                }
                extra += 1;
            }
        };
        Ok(own.islands.apart().into_iter().zip(&own.more).map(count).collect())
    }
    /// `Layer::make_perimeters`, up to the walls themselves
    fn groups(&self, k: usize) -> Result<Vec<Group>, TooThin> {
        let l = &self.layers[k];
        let s = &self.source;
        let has = |r: &usize| !l.parts[*r].slices.kinds.is_empty();
        let mut done = vec![false; l.parts.len()];
        let mut out = vec![];
        for first in (0..l.parts.len()).filter(has) {
            if done[first] {
                continue;
            }
            let all: Vec<usize> =
                (first..l.parts.len()).filter(has).filter(|r| *r == first || s.alike(first, *r)).collect();
            all.iter().for_each(|r| done[*r] = true);
            // Parts with a skin of their own, those that look the same as one
            let skins = |r: usize| {
                let r = &s.regions[r];
                (r.fuzzy_skin, r.fuzzy_skin_thickness, r.fuzzy_skin_point_dist)
            };
            let mut parts: Vec<(usize, Islands, bool)> = vec![];
            for r in all[1..].iter().filter(|r| skins(**r) != skins(first)) {
                let own = &l.parts[*r].slices.islands;
                match parts.last_mut() {
                    Some((o, to, many)) if skins(*o) == skins(*r) => {
                        to.append(own);
                        *many = true;
                    }
                    _ => parts.push((*r, own.clone(), false)),
                }
            }
            let parts: Vec<(Islands, Fuzzy)> = parts
                .into_iter()
                .map(|(r, p, many)| (if many { with(|t| t.union_ex(&p.shape, Fill::NonZero)) } else { p }, s.skin(r)))
                .collect();
            let (mut region, mut slices) = (first, l.parts[first].slices.clone());
            if all.len() > 1 {
                for r in &all {
                    if s.regions[*r].fill_density > s.regions[region].fill_density {
                        region = *r;
                    }
                }
                slices = l.merge(&all);
            }
            let surfaces: Vec<(Islands, i32)> = slices
                .islands
                .apart()
                .into_iter()
                .zip(&slices.more)
                .map(|(i, m)| (i, m.extra_perimeters as i32))
                .collect();
            let near = |k: Option<usize>| k.and_then(|k| self.layers.get(k)).map(|l| &l.shape);
            let how = s.walls(l, region)?;
            let made = perimeters::make(&surfaces, near(k.checked_sub(1)), near(Some(k + 1)), &parts, &how);
            out.push(Group { region, all, slices, made });
        }
        Ok(out)
    }
}
impl Layer {
    /// The slices of several regions as one, apart by how many more walls they have
    fn merge(&self, all: &[usize]) -> Surfaces {
        let every: Vec<(Islands, More)> = all
            .iter()
            .flat_map(|r| {
                let s = &self.parts[*r].slices;
                s.islands.apart().into_iter().zip(s.more.iter().copied())
            })
            .collect();
        let mut order: Vec<(u16, usize)> = every.iter().map(|e| e.1.extra_perimeters).zip(0..).collect();
        sort(&mut order, |a, b| a.0 < b.0);
        let mut out = Surfaces::default();
        for some in order.chunk_by(|a, b| a.0 == b.0) {
            let more = every[some[0].1].1;
            let s = together(some.iter().map(|o| &every[o.1].0));
            let s = if some.len() == 1 { s } else { with(|t| t.offset_ex(&s, 10.0)) };
            out.add(&s, kind::INTERNAL, more);
        }
        out
    }
    /// `sort_perimeters_into_islands`
    fn sort_in(&mut self, source: &Source, g: &Group, made: &Made) {
        let areas = made.fill.apart();
        let bounds: Vec<Bounds> = areas.iter().map(outer).collect();
        // What each surface has: walls, gaps, and areas for infill
        let mut spans: Vec<[Span; 3]> = vec![];
        for e in &made.ends {
            let from = spans.last().map_or([0; 3], |s| [s[0].end, s[1].end, s[2].end]);
            spans.push(std::array::from_fn(|i| from[i]..e[i] as usize));
        }
        // A point in each
        let mut queue: Vec<(usize, Pt)> = vec![];
        for (i, [walls, gaps, inside]) in spans.iter().enumerate() {
            let area = inside.clone().find_map(|k| {
                let p = areas[k].shape.get(0);
                (!p.is_empty()).then(|| p[p.len() / 2])
            });
            let inner = |p: &&Plastic| p.role() & role::EXTERNAL == 0;
            let wall = || {
                made.walls[walls.clone()].iter().find_map(|w| match w {
                    Plastic::All(all, _) => all.iter().find(inner).map(Plastic::middle),
                    w => Some(w).filter(inner).map(Plastic::middle),
                })
            };
            let any = || {
                let gap = made.gaps[gaps.clone()].first();
                gap.or_else(|| made.walls[walls.clone()].first()).map(Plastic::middle)
            };
            if let Some(p) = area.or_else(wall).or_else(any) {
                queue.push((i, p));
            }
        }
        let many = g.all.len() > 1;
        // For each area which region it belongs to, and which it is there
        let mut whose: Vec<Option<(usize, usize)>> = vec![];
        if many {
            whose = self.whose(&g.all, &areas, &bounds, &spans);
        } else {
            self.parts[g.region].inside = made.fill.clone();
        }
        self.parts[g.region].walls = made.walls.clone();
        self.parts[g.region].gaps = made.gaps.clone();
        let mut slices = g.slices.islands.each();
        let starts: Vec<Pt> =
            std::iter::from_fn(|| slices.next()).map(|r| g.slices.islands.shape.get(r.start)[0]).collect();
        let mut shared = 0;
        let mut put = |to: &mut Layer, island: usize, i: usize| {
            let [walls, gaps, inside] = spans[i].clone();
            let mut one =
                Island { start: starts[i], region: g.region, walls, gaps, fills: vec![], areas: 0..0, whose: Some(0) };
            if !inside.is_empty() {
                one.areas = inside.clone();
                one.whose = Some(g.region);
                if many {
                    let all = &whose[inside.clone()];
                    let same = all[0].filter(|f| all.iter().all(|o| o.is_some_and(|o| o.0 == f.0)));
                    match (same, all[all.len() - 1]) {
                        (Some(a), Some(b)) => {
                            one.areas = a.1..b.1 + 1;
                            one.whose = Some(a.0);
                        }
                        _ => {
                            one.areas = shared..shared + inside.len();
                            one.whose = None;
                            shared += inside.len();
                            for k in inside {
                                to.parts[g.region].shared.append(&areas[k]);
                            }
                        }
                    }
                }
            }
            to.islands[island].push(one);
        };
        let shapes = self.shape.apart();
        let within = |i: usize, p: Pt| {
            let b = self.bounds[i].0;
            p.x >= b[0] && p.x < b[2] && p.y >= b[1] && p.y < b[3] && holds(&shapes[i], p)
        };
        let mut found: Vec<(usize, usize)> = vec![];
        for i in (0..shapes.len()).rev() {
            if let Some(k) = queue.iter().position(|q| within(i, q.1)) {
                found.push((i, queue.swap_remove(k).0));
            }
        }
        if !queue.is_empty() {
            let r = &source.regions[g.region];
            let rough = if r.fuzzy_skin == 0 { 0.0 } else { r.fuzzy_skin_thickness + r.fuzzy_skin_point_dist };
            let by = whole32(scale(EPSILON + source.fixed.gcode_resolution + rough));
            for (k, p) in &queue {
                let near = |i: &usize| {
                    let b = self.bounds[*i].0;
                    !(p.x < b[0].wrapping_sub(by)
                        || p.x > b[2].wrapping_add(by)
                        || p.y < b[1].wrapping_sub(by)
                        || p.y > b[3].wrapping_add(by))
                };
                let nearest = |some: &dyn Fn(&usize) -> bool| {
                    let mut best = (f64::MAX, None);
                    for i in (0..shapes.len()).rev().filter(some) {
                        let d = distance2(&shapes[i], *p);
                        if d < best.0 {
                            best = (d, Some(i));
                        }
                    }
                    best.1
                };
                if let Some(i) = nearest(&near).or_else(|| nearest(&|_| true)) {
                    found.push((i, *k));
                }
            }
        }
        for (island, i) in found {
            put(self, island, i);
        }
    }
    /// What areas for infill each of several regions has, and for each area the region that has just that one, if there is one
    fn whose(
        &mut self,
        all: &[usize],
        areas: &[Islands],
        bounds: &[Bounds],
        spans: &[[Span; 3]],
    ) -> Vec<Option<(usize, usize)>> {
        let mut out: Vec<Option<(usize, usize)>> = vec![None; areas.len()];
        let mut order: Vec<([i32; 4], usize)> = bounds.iter().map(corners).zip(0..).collect();
        sort(&mut order, |a, b| a.0 < b.0);
        let every = together(areas);
        if areas.is_empty() {
            return out;
        }
        let mut own: Vec<Vec<Islands>> = vec![];
        for r in all {
            let s = with(|t| t.common_ex(&self.parts[*r].slices.islands.shape, &every.shape)).apart();
            for (k, one) in s.iter().enumerate() {
                let b = outer(one).0;
                let at = order.partition_point(|o| o.0 < b);
                if let Some((_, i)) = order.get(at).filter(|o| o.0 == b) {
                    if same_island(one, &areas[*i]) {
                        out[*i] = Some((*r, k));
                    }
                }
            }
            own.push(s);
        }
        // Areas of one surface have to follow each other.
        loop {
            let unsorted = |s: &[Span; 3]| {
                let some = &out[s[2].clone()];
                let (region, first) = some.first().copied().flatten().filter(|_| some.len() > 1)?;
                let mut sorted = true;
                for (i, o) in some.iter().enumerate().skip(1) {
                    match o {
                        Some((r, k)) if *r == region => sorted &= *k == first + i,
                        _ => return None,
                    }
                }
                (!sorted).then_some(region)
            };
            let Some(region) = spans.iter().find_map(unsorted) else { break };
            let Some(at) = all.iter().position(|r| *r == region) else { break };
            let mut new = vec![None; own[at].len()];
            let mut last = 0;
            for (r, k) in out.iter_mut().flatten().filter(|o| o.0 == region) {
                let _ = r;
                new[*k] = Some(last);
                *k = last;
                last += 1;
            }
            let mut to = vec![Islands::default(); new.len()];
            for (s, n) in std::mem::take(&mut own[at]).into_iter().zip(new) {
                let n = n.unwrap_or_else(|| {
                    last += 1;
                    last - 1
                });
                to[n] = s;
            }
            own[at] = to;
        }
        for (r, s) in all.iter().zip(own) {
            self.parts[*r].inside = together(&s);
        }
        out
    }
}
