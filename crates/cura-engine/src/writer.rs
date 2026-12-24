//! What is printed on each layer and in which order: CuraEngine's `FffGcodeWriter`, step for step.

use crate::adhesion::{shield_layers, Adhesion};
use crate::arachne::{Inwards, Line};
use crate::areas::{self, Belt, Heights, Layer, Part, REACH};
use crate::bridge::{self, infill_angles, skin_angles};
use crate::cfg::{Cfg, Cfgs};
use crate::comb::Comb;
use crate::config::Config;
use crate::connect::connect;
use crate::cross::Cross;
use crate::dump;
use crate::geo::*;
use crate::infill::{degrees, Cubes, Filled, Infill, Turn};
use crate::layer_plan::{BeforeOuter, Fill, LayerPlan, Lines, Override, Rings, WallConfigs, WallJob, BRIDGE, OVERHANG};
use crate::lightning::{Plan, Trees};
use crate::memo::{self, Key};
use crate::order::{Corner, Order, Path, Seam, SeamKind, WallPart};
use crate::rand::Rand;
use crate::support::{Loose, SupportLayer, SupportPart};
use crate::tower::{Prime, Tower, Use};
use rayon::prelude::*;
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

/// Everything the layers are made from
pub struct Scene<'a> {
    pub cs: &'a Cfgs,
    /// By model and layer
    pub layers: &'a [Vec<Layer>],
    pub outlines: &'a [Shape],
    pub support: &'a [SupportLayer],
    /// The highest layer with support, or -1
    pub support_top: C,
    pub around: &'a Adhesion,
    pub tower: Option<&'a Tower>,
    pub tools: &'a Tools,
    pub heights: Heights,
    pub belt: Option<Belt>,
    /// The middle of each model and that of all of them
    pub middles: &'a [Pt],
    pub middle: Pt,
    pub made: Made,
    /// That of the ground this print stands on
    pub id: u64,
}

/// Which nozzles print, and when
pub struct Tools {
    /// `getExtrudersUsed`
    pub used: Vec<bool>,
    /// `getStartExtruder`
    pub first: usize,
    /// How many layers there are below the model
    pub raft: C,
    /// `extruder_order_per_layer`, from the lowest layer of the raft
    pub uses: Vec<Vec<Use>>,
    /// `extruder_prime_layer_nr`
    primes: Vec<C>,
}

impl Tools {
    pub fn new(
        cs: &Cfgs,
        layers: &[Vec<Layer>],
        support: &[SupportLayer],
        around: &Adhesion,
        tower: Option<&mut Tower>,
        n: usize,
    ) -> Tools {
        let c = &cs.all;
        let used = crate::adhesion::used(cs, &around.skirt);
        let first = Tools::start(cs, &used);
        let raft = Raft::of(cs).map_or(0, |r| r.layers());
        // `getExtruderNeedPrimeBlobDuringFirstLayer`
        let griffin = matches!(c.machine_gcode_flavor.as_str(), "Griffin" | "Cheetah");
        let blob = |n: usize| griffin && used[n] && cs.nozzles[n].prime_blob_enable;
        let on = |i: C| Tools::on(cs, layers, support, around, i);
        let here: Vec<Vec<bool>> = (-raft..n as C).into_par_iter().map(on).collect();

        // `getUsedExtrudersOnLayer`
        let mut last = first;
        let mut uses: Vec<Vec<Use>> = vec![];
        for (i, here) in (-raft..).zip(&here) {
            let mut out = vec![];
            if Raft::part(cs, i) == Some(0) {
                out.push(Use { nozzle: c.by.raft_base, prime: Prime::No });
                let others = (0..used.len()).filter(|&n| n != c.by.raft_base && i == -raft && blob(n));
                out.extend(others.map(|nozzle| Use { nozzle, prime: Prime::No }));
            } else {
                let here: Vec<bool> = here.iter().enumerate().map(|(n, &h)| h || i == -raft && blob(n)).collect();
                let others = (0..used.len()).filter(|&n| n != last && used[n]);
                let mut before = last;
                for nozzle in std::iter::once(last).chain(others) {
                    let prime = tower.as_ref().map_or(Prime::No, |t| t.prime(&here, nozzle, before, i));
                    if here[nozzle] || prime != Prime::No {
                        out.push(Use { nozzle, prime });
                        before = nozzle;
                    }
                }
            }
            last = out.last().map_or(last, |u| u.nozzle);
            uses.push(out);
        }
        if let Some(t) = tower {
            t.plan(cs, &mut uses, first);
        }

        // `calculatePrimeLayerPerExtruder`
        let mut primes = vec![C::MAX; used.len()];
        if griffin {
            primes[first] = C::MIN;
        }
        for (n, p) in primes.iter_mut().enumerate() {
            if blob(n) {
                *p = (*p).min(-raft);
            }
            if let Some(i) = here.iter().position(|h| h[n]) {
                *p = (*p).min(i as C - raft);
            }
        }
        Tools { used, first, raft, uses, primes }
    }

    fn start(cs: &Cfgs, used: &[bool]) -> usize {
        let c = &cs.all;
        if let Some(n) = c.by.skirt {
            let s = &cs.nozzles[n];
            let least = s.skirt_brim_minimal_length > 0;
            if c.adhesion_type == "skirt" && (s.skirt_line_count > 0 || least)
                || (c.adhesion_type == "brim" || c.prime_tower_brim_enable) && (s.brim_line_count > 0 || least)
            {
                return n;
            }
            if c.adhesion_type == "raft" {
                return c.by.raft_base;
            }
        }
        if (c.support_enable || cs.painted_support) && c.support_brim_enable {
            return c.by.support_infill;
        }
        used.iter().position(|&u| u).unwrap_or(used.len() - 1)
    }

    /// `getExtrudersUsed` for a layer
    fn on(cs: &Cfgs, layers: &[Vec<Layer>], support: &[SupportLayer], around: &Adhesion, i: C) -> Vec<bool> {
        let by = &cs.all.by;
        let mut out = vec![false; cs.nozzles.len()];
        match Raft::part(cs, i) {
            Some(0) => {
                out[by.raft_base] = true;
                out.iter_mut().zip(&cs.nozzles).filter(|n| n.1.prime_blob_enable).for_each(|n| *n.0 = true);
            }
            Some(1) => out[by.raft_middle] = true,
            Some(2) => out[by.raft_top] = true,
            _ if i == 0 && matches!(cs.all.adhesion_type.as_str(), "skirt" | "brim") => {
                out.iter_mut().zip(&around.skirt).filter(|n| !n.1.is_empty()).for_each(|n| *n.0 = true);
            }
            _ => {}
        }
        if Raft::part(cs, i).is_none() {
            if let Some(s) = support.get(i.max(0) as usize) {
                if !s.parts.is_empty() {
                    out[if i == 0 { by.support_0 } else { by.support_infill }] = true;
                }
                if !s.bottom.is_empty() {
                    out[by.support_bottom] = true;
                }
                if !s.roof.is_empty() {
                    out[by.support_roof] = true;
                }
            }
        }
        if i >= 0 {
            for (m, c) in layers.iter().zip(&cs.models) {
                let Some(l) = m.get(i as usize) else { continue };
                out.iter_mut().enumerate().filter(|n| !*n.1).for_each(|(n, u)| *u = areas::prints(c, l, n));
            }
        }
        out
    }

    /// The nozzles of a layer
    pub fn of(&self, i: C) -> &[Use] {
        usize::try_from(i + self.raft).ok().and_then(|i| self.uses.get(i)).map_or(&[], |u| &u[..])
    }
    /// `findUsedExtruderIndex`: the one that a layer begins with
    fn begins(&self, i: C) -> usize {
        if let Some(u) = self.of(i).first() {
            return u.nozzle;
        }
        let below = self.uses[..(i + self.raft).max(0) as usize].iter().rev();
        below.filter_map(|u| u.last()).next().map_or(self.first, |u| u.nozzle)
    }
}

/// Worked out once for all layers
#[derive(Default)]
pub struct Made {
    bed: Shape,
    /// Where each nozzle may go, by nozzle
    borders: Vec<Shape>,
    /// `calculateMeshOrder`, by nozzle
    order: Vec<Vec<usize>>,
    cubes: Vec<Option<Cubes>>,
    /// The line of cross infill, by model, and that of supports
    cross: Vec<Option<Cross>>,
    cross_support: Option<Cross>,
    /// The trees of lightning infill, by model and layer, and those of supports
    trees: Vec<Vec<Trees>>,
    tree_support: Vec<Trees>,
    /// The model and corner that a vase goes on from on each layer
    seams: Vec<Option<(usize, usize)>>,
    /// Infill that others depend on, by model, layer and part
    fills: Vec<Vec<Option<Vec<PartFill>>>>,
}

/// `InfillPartArea` and the lines there
#[derive(Clone, Default)]
struct PartFill {
    lines: Vec<Poly>,
    /// What was left for the pattern, if lines are to start or end further inside
    inner: Shape,
    rings: Shape,
    /// As in `Filled`
    shut: Vec<bool>,
    /// By density
    walls: Vec<Vec<Vec<Line>>>,
    /// Under skin
    under: Vec<Poly>,
    under_rings: Shape,
    under_area: Shape,
    under_angle: f64,
    /// Whether that depends on the order in which the layer below prints its parts
    unsure: bool,
}

/// `Raft::LayerType` and how many there are of each
pub struct Raft {
    pub middle: C,
    pub top: C,
    pub filler: C,
}
impl Raft {
    pub fn of(cs: &Cfgs) -> Option<Raft> {
        let (c, by) = (&cs.all, &cs.all.by);
        (c.adhesion_type == "raft" && c.belt.is_none()).then(|| Raft {
            middle: cs.nozzles[by.raft_middle].raft_interface_layers,
            top: cs.nozzles[by.raft_top].raft_surface_layers,
            filler: divide(cs.nozzles[by.raft_top].raft_airgap.max(0), c.layer_height),
        })
    }
    pub fn layers(&self) -> C {
        1 + self.middle + self.top + self.filler
    }
    pub fn height(cs: &Cfgs) -> C {
        let by = &cs.all.by;
        let (base, middle, top) = (&cs.nozzles[by.raft_base], &cs.nozzles[by.raft_middle], &cs.nozzles[by.raft_top]);
        base.raft_base_thickness
            + middle.raft_interface_layers * middle.raft_interface_thickness
            + middle.raft_interface_z_offset
            + top.raft_surface_layers * top.raft_surface_thickness
            + middle.raft_surface_z_offset
    }
    /// The part of the raft that a layer belongs to
    pub fn part(cs: &Cfgs, number: C) -> Option<usize> {
        if number >= 0 {
            return None;
        }
        let r = Raft::of(cs)?;
        if number < -(r.filler + r.top + r.middle) {
            Some(0)
        } else if number < -(r.filler + r.top) {
            Some(1)
        } else {
            (number < -r.filler).then_some(2)
        }
    }
}

/// `round_divide`
fn divide(a: C, b: C) -> C {
    if b == 0 {
        0
    } else {
        (a + b / 2) / b
    }
}

fn seam_of(c: &Cfg, middle: Pt) -> Seam {
    let kind = match c.z_seam_type.as_str() {
        "random" => SeamKind::Random,
        "sharpest_corner" => SeamKind::Corner,
        "back" => SeamKind::Spot,
        _ => SeamKind::Shortest,
    };
    let corner = match c.z_seam_corner.as_str() {
        "z_seam_corner_outer" => Corner::Outer,
        "z_seam_corner_any" => Corner::Any,
        "z_seam_corner_weighted" => Corner::Weighted,
        _ => Corner::Inner,
    };
    Seam { kind, corner, at: seam_hint(c, middle) }
}
/// `getZSeamHint`
fn seam_hint(c: &Cfg, middle: Pt) -> Pt {
    let at = pt(c.z_seam_x, c.z_seam_y);
    if c.z_seam_relative {
        add(at, V { x: middle.x as C, y: middle.y as C })
    } else {
        at
    }
}

/// `findNearestVert`
fn nearest(from: V, s: &Shape) -> Option<Pt> {
    let d = |p: &Pt| V { x: p.x as C - from.x, y: p.y as C - from.y }.len2();
    s.iter().flatten().min_by_key(|p| d(p)).copied()
}

/// Which patterns count as `SpaceFillType::Lines` and are wiped
fn straight(kind: &str) -> bool {
    matches!(
        kind,
        "grid" | "lines" | "triangles" | "cubic" | "tetrahedral" | "quarter_cubic" | "cubicsubdiv" | "lightning"
    )
}
fn fill_of(kind: &str) -> Fill {
    if kind == "zigzag" {
        Fill::PolyLines
    } else {
        Fill::Lines
    }
}

impl Made {
    /// `places`: the middle and the box of each model. `middles`: as `calculateMeshOrder` sees them
    pub fn new(
        cs: &Cfgs,
        layers: &[Vec<Layer>],
        support: &[SupportLayer],
        places: &[(Pt, Box2)],
        middles: &[Pt],
        tools: &Tools,
    ) -> Made {
        let c = &cs.all;
        let nozzles = 0..cs.nozzles.len();
        let mut m = Made {
            bed: areas::bed(c),
            borders: nozzles.clone().map(|n| areas::border(cs, Some(n), &tools.used)).collect(),
            ..Default::default()
        };
        for n in nozzles {
            let mut left: Vec<usize> =
                (0..layers.len()).filter(|&k| crate::adhesion::prints(&cs.models[k], n)).collect();
            let mut at = pt(cs.nozzles[n].layer_start_x, cs.nozzles[n].layer_start_y);
            let mut order = vec![];
            while !left.is_empty() {
                let k = (0..left.len()).min_by_key(|&k| dist(middles[left[k]], at)).unwrap();
                let next = left.remove(k);
                at = middles[next];
                order.push(next);
            }
            m.order.push(order);
        }
        let is_cross = |k: &str| matches!(k, "cross" | "cross_3d");
        for ((l, (mid, place)), c) in layers.iter().zip(places).zip(&cs.models) {
            let filled = c.infill_line_distance > 0;
            let cubes = c.infill_pattern == "cubicsubdiv" && filled;
            m.cubes.push(cubes.then(|| {
                let square = |v: C| (v * v) as f64;
                let far = (square(c.machine_height) + square(c.machine_depth / 2) + square(c.machine_width / 2)).sqrt();
                let angle = c.infill_angles.first().map_or(0.0, |&a| degrees(a));
                let areas: Vec<Shape> = l
                    .iter()
                    .map(|l| Shape(l.parts.iter().flat_map(|p| p.infill.0.iter().cloned()).collect()))
                    .collect();
                let from = pt(mid.x as C + c.infill_offset_x, mid.y as C + c.infill_offset_y);
                Cubes::new(&areas, c.layer_height, c.infill_line_distance, c.sub_div_rad_add, angle, from, far as C * 2)
            }));
            let on = is_cross(&c.infill_pattern) && filled;
            m.cross.push(on.then(|| Cross::new(place, c.infill_line_distance, c.infill_line_width)));
            m.trees.push(if c.infill_pattern == "lightning" && filled {
                let area = |l: &Layer| Shape(l.parts.iter().flat_map(|p| p.own_infill().0.iter().cloned()).collect());
                // Everything but the condition is asked of the nozzle.
                Plan::infill(&cs.nozzles[c.by.infill]).trees(&l.iter().map(area).collect::<Vec<_>>())
            } else {
                vec![]
            });
        }
        if support.iter().any(|l| !l.is_empty()) {
            let s = &cs.nozzles[c.by.support_infill];
            if is_cross(&s.support_pattern) && s.support_line_distance > 0 {
                let boxes: Vec<Box2> = places.iter().map(|p| p.1).collect();
                let all = crate::support::cross_box(cs, &boxes);
                m.cross_support = Some(Cross::new(&all, s.support_line_distance, s.support_line_width));
            }
            if c.support_pattern == "lightning" && c.support_line_distance > 0 {
                let first =
                    |p: &SupportPart| p.densities.first().and_then(|d| d.first()).map_or(vec![], |s| s.0.clone());
                let area = |l: &SupportLayer| Shape(l.parts.iter().flat_map(first).collect());
                let plan = Plan::support(&cs.nozzles[c.by.support]);
                m.tree_support = plan.trees(&support.iter().map(area).collect::<Vec<_>>());
            }
        }
        if c.magic_spiralize {
            m.find_seams(cs, layers, &places.iter().map(|p| p.0).collect::<Vec<_>>(), tools);
        }
        m
    }

    /// `findLayerSeamsForSpiralize`
    fn find_seams(&mut self, cs: &Cfgs, layers: &[Vec<Layer>], middles: &[Pt], tools: &Tools) {
        let n = layers.iter().map(Vec::len).max().unwrap_or(0);
        self.seams = vec![None; n];
        let mut last: Option<(&Poly, usize)> = None;
        for i in 0..n {
            for &m in tools.of(i as C).iter().flat_map(|u| &self.order[u.nozzle]) {
                let c = &cs.models[m];
                let Some(p) = layers[m].get(i).and_then(|l| l.parts.first()).filter(|p| !p.spiral.is_empty()) else {
                    continue;
                };
                let wall = &p.spiral.0[0];
                let k = match last {
                    None => {
                        let at = if c.z_seam_type == "back" { seam_hint(c, middles[m]) } else { pt(0, 0) };
                        crate::comb::closest(&Shape(vec![wall.clone()]), at, &|_| 0).map_or(0, |n| n.i)
                    }
                    Some((below, seam)) => {
                        let n = wall.len();
                        let at = below[seam];
                        let mut k = (0..n).min_by_key(|&k| dist2(wall[k], at)).unwrap();
                        if dist(at, wall[k]) >= c.meshfix_maximum_resolution {
                            let to = inward_of(below, seam);
                            let a = angle_left(to, at, wall[(k + 1) % n]);
                            if a <= 0.0 || a >= PI {
                                k = (k + 1) % n;
                            }
                        }
                        k
                    }
                };
                self.seams[i] = Some((m, k));
                last = Some((wall, k));
                break;
            }
        }
    }
}

/// A corner moved by `getVertexInwardNormal`
fn inward_of(p: &[Pt], i: usize) -> Pt {
    let n = p.len();
    let turn = |a: Pt, b: Pt| sub(b, a).normal(10_000).left();
    let (mut last, mut next) = ((i + n - 1) % n, (i + 1) % n);
    while last != i && p[last] == p[i] {
        last = (last + n - 1) % n;
    }
    while next != i && p[next] == p[i] {
        next = (next + 1) % n;
    }
    let (a, b) = (turn(p[last], p[i]), turn(p[i], p[next]));
    add(p[i], V { x: a.x + b.x, y: a.y + b.y }.normal(10_000))
}

impl<'a> Scene<'a> {
    pub fn layer_count(&self) -> usize {
        // Layers that are empty in all models are left out at the top.
        let used = |m: &Vec<Layer>| m.iter().rposition(|l| !l.parts.is_empty()).map_or(0, |i| i + 1);
        self.layers.iter().map(used).max().unwrap_or(0)
    }

    /// The settings of a model
    fn of(&self, m: usize) -> &'a Cfg {
        &self.cs.models[m]
    }

    fn plan(&self, nozzle: usize, number: C, z: C, thickness: C, [offset, move_in, avoid]: [C; 3]) -> LayerPlan<'a> {
        let c = &self.cs.nozzles[nozzle];
        let least = |c: &Cfg| c.machine_nozzle_size / 2 + c.wall_line_width_0 / 2 + 10;
        let best = |c: &Cfg| c.retraction_combing_avoid_distance + c.wall_line_width_0 / 2 + 10;
        let bounds = self.comb_boundaries(number, [&least, &best]).into();
        // Copies of what the closure looks at, so that it can outlive this scene's borrow
        let (all, support, around, tower) = (self.outlines, self.support, self.around, self.tower);
        let kind = Raft::part(self.cs, number);
        let outlines = move |supports: bool| {
            if let Some(k) = kind {
                return if supports { around.raft[k].clone() } else { Shape::new() };
            }
            let mut s = if number >= 0 { all[number as usize].clone() } else { Shape::new() };
            if supports {
                if let Some(l) = support.get(number.max(0) as usize) {
                    s.push_all(&l.outlines(true));
                }
                tower.iter().for_each(|t| s.0.push(t.outline(number).clone()));
            }
            s
        };
        LayerPlan::new(self.cs, nozzle, number, z, thickness, bounds, |least, best| {
            let others = (c.travel_avoid_other_parts, c.travel_avoid_supports);
            Comb::new(least, best, offset, avoid, move_in, others, Box::new(outlines))
        })
    }

    /// `computeCombBoundary` for two distances from the outlines
    fn comb_boundaries(&self, number: C, d: [&dyn Fn(&Cfg) -> C; 2]) -> [Shape; 2] {
        let key = || {
            let of = |c: &Cfg| (c.is_model(), c.retraction_combing.clone(), d.map(|d| d(c)));
            let models: Vec<_> = self.cs.models.iter().map(of).collect();
            Key::new(1).num(self.id).any(&(number, &self.cs.all.retraction_combing, models))
        };
        if number < 0 {
            return self.comb_boundaries_of(number, d);
        }
        memo::once(key, || self.comb_boundaries_of(number, d))
    }
    fn comb_boundaries_of(&self, number: C, d: [&dyn Fn(&Cfg) -> C; 2]) -> [Shape; 2] {
        let mode = self.cs.all.retraction_combing.as_str();
        let mut all = [Shape::new(), Shape::new()];
        if mode == "off" || (number < 0 && mode == "noskin") {
            return all;
        }
        if let Some(k) = Raft::part(self.cs, number) {
            let around = self.around.raft[k].offset(100);
            return [around.clone(), around];
        }
        if number < 0 {
            return all;
        }
        for (m, c) in self.layers.iter().zip(&self.cs.models).filter(|m| m.1.is_model()) {
            let Some(l) = m.get(number as usize) else { continue };
            let (mode, d) = (c.retraction_combing.as_str(), d.map(|d| d(c)));
            for p in &l.parts {
                if mode == "infill" {
                    all.iter_mut().for_each(|a| a.push_all(&p.infill));
                    continue;
                }
                let grown = p.outline.offset(10).merged();
                let skin = if mode == "noskin" { p.inner.difference(&p.infill) } else { Shape::new() };
                for (all, d) in all.iter_mut().zip(d) {
                    let mut b = if d == -10 { p.outline.offset(10) } else { grown.offset_merged(-d - 10, MITER) };
                    if mode == "noskin" {
                        b = b.difference(&skin);
                    } else if mode == "no_outer_surfaces" {
                        for q in &l.parts {
                            b = b.difference(&q.topmost).difference(&q.bottommost);
                        }
                    }
                    all.push_all(&b);
                }
            }
        }
        all
    }

    /// `processLayer`. `number` is below zero between a raft and the model.
    pub fn layer(&self, number: C) -> LayerPlan<'a> {
        let cs = self.cs;
        let i = number.max(0) as usize;
        dump::at(i, 1);
        let (z, thickness) = if number < 0 {
            let gap = cs.nozzles[cs.all.by.raft_top].raft_airgap.max(0);
            let filler = Raft::of(cs).map_or(1, |r| r.filler);
            let h = divide(gap, filler);
            (Raft::height(cs) + (filler + number + 1) * h, h)
        } else {
            (self.height(i), self.heights.thickness(i))
        };
        let (mut avoid, mut offset) = (0, 0);
        for c in cs.nozzles.iter().zip(&self.tools.used).filter(|n| *n.1).map(|n| n.0) {
            if c.travel_avoid_other_parts {
                avoid = avoid.max(c.travel_avoid_distance);
            }
            offset = offset.max(c.retraction_combing_avoid_distance);
        }
        // Nothing is the first layer on a belt.
        let as_if = if self.belt.is_some() { number + BELT } else { number };
        let first = self.tools.begins(number);
        let far = [offset, cs.nozzles[first].wall_line_width_0, avoid];
        let mut l = self.plan(first, number, z, thickness, far);
        if as_if != number {
            l.number = as_if;
            l.configs = Arc::new(crate::config::Configs::new(cs, as_if, thickness));
            self.belt_brim(&mut l, i);
        } else {
            if self.around.skirt.get(first).is_some_and(|s| !s.is_empty()) {
                self.skirt(&mut l, number);
            }
            self.support_brim(&mut l, number);
            self.shields(&mut l, i);
        }
        let by = &cs.all.by;
        let infill = if number <= 0 { by.support_0 } else { by.support_infill };
        for u in self.tools.of(number) {
            let n = u.nozzle;
            self.tool(&mut l, n, number, true);
            if n == infill || n == by.support_roof || n == by.support_bottom {
                self.supports(&mut l, number, [n == infill, n == by.support_roof, n == by.support_bottom]);
            }
            if number >= 0 {
                for &m in &self.made.order[n] {
                    let c = self.of(m);
                    if c.magic_mesh_surface_mode == "surface" && c.by.wall_0 == n {
                        self.surface(&mut l, m, i);
                    } else {
                        self.model(&mut l, m, i);
                    }
                }
            }
        }
        l.number = number;
        l.finish();
        l
    }

    /// `setExtruder_addPrime`
    fn tool(&self, l: &mut LayerPlan<'a>, nozzle: usize, number: C, tower: bool) {
        let before = l.nozzle;
        if l.switch(nozzle) {
            let c = l.tool();
            if self.tools.primes[nozzle] == number {
                if c.prime_blob_enable {
                    let p = pt(c.extruder_prime_pos_x, c.extruder_prime_pos_y);
                    let p = if c.extruder_prime_pos_abs { p } else { add(l.at(), sub(p, Pt::default())) };
                    l.travel(p);
                    l.prime(10_000);
                } else {
                    l.prime(0);
                }
            }
            if !l.skirted[nozzle] {
                self.skirt(l, number);
                self.support_brim(l, number);
            }
        }
        if let Some(t) = self.tower.filter(|_| tower) {
            t.print(l, self.tools.of(number), before);
        }
    }

    /// `processSupportBrim`
    fn support_brim(&self, l: &mut LayerPlan<'a>, number: C) {
        if number > 0 || l.nozzle != self.cs.all.by.support_0 || self.around.support_brim.is_empty() {
            return;
        }
        let config = l.configs.skirt[l.nozzle];
        let lines: Vec<&Loose> = self.around.support_brim.iter().collect();
        let o = Lines { optimize_travel: true, near: Some(l.at()), ..Lines::new(Fill::PolyLines) };
        l.loose(&lines, &config, &o);
    }

    /// `processSkirtBrim`
    fn skirt(&self, l: &mut LayerPlan<'a>, number: C) {
        let c = l.tool();
        if number != 0 && (number >= c.skirt_height || c.adhesion_type != "skirt") || l.skirted[l.nozzle] {
            return;
        }
        l.skirted[l.nozzle] = true;
        let Some(skirt) = self.around.skirt.get(l.nozzle).filter(|s| !s.is_empty()) else { return };
        let start = match pt(c.extruder_prime_pos_x, c.extruder_prime_pos_y) {
            _ if !c.prime_blob_enable => l.at(),
            p if c.extruder_prime_pos_abs => p,
            p => add(l.at(), sub(p, Pt::default())),
        };
        let rounds = if number == 0 { &skirt[..] } else { &skirt[..1] };
        let mut lines: Vec<(usize, &Loose)> = vec![];
        for (k, round) in rounds.iter().enumerate() {
            let real = |l: &&Loose| l.p.len() > if l.ends == crate::support::Ends::Polygon { 0 } else { 1 };
            lines.extend(round.iter().filter(real).map(|l| (k, l)));
        }
        let mut before = vec![];
        if number == 0 {
            let far = (c.skirt_brim_line_width as f64 * c.initial_layer_line_width_factor) as C * 2;
            let mut grid: Grid<u32> = Grid::new(far);
            for (i, (_, l)) in lines.iter().enumerate() {
                l.p.iter().for_each(|&p| grid.insert(p, i as u32));
            }
            let smart = c.brim_smart_ordering && c.adhesion_type == "brim";
            for (i, (round, l)) in lines.iter().enumerate() {
                for &p in &l.p {
                    grid.near(p, far, |_, j| {
                        let other = lines[j as usize].0;
                        if j as usize == i || other == *round {
                            return true;
                        }
                        let (low, high) = if *round < other { (i as u32, j) } else { (j, i as u32) };
                        let (a, b) = (other.min(*round), other.max(*round));
                        match (a, b) {
                            (0, 1) if smart => before.push((low, high)),
                            (0, 2) if smart => before.push((high, low)),
                            (1, 2) if smart => {}
                            _ if b > a + 1 => {}
                            _ => before.push((high, low)),
                        }
                        true
                    });
                }
            }
        }
        let config = l.configs.skirt[l.nozzle];
        let lines: Vec<&Loose> = lines.into_iter().map(|l| l.1).collect();
        l.loose(
            &lines,
            &config,
            &Lines { optimize_travel: true, near: Some(start), before, ..Lines::new(Fill::PolyLines) },
        );
    }

    /// `processOozeShield` and `processDraftShield`
    fn shields(&self, l: &mut LayerPlan<'a>, i: usize) {
        let c = &self.cs.all;
        if i == 0 && c.adhesion_type == "brim" {
            return;
        }
        let config = l.configs.skirt[0];
        let own = std::mem::replace(&mut l.c, c);
        if let Some(s) = self.around.ooze.get(i) {
            l.rings(s, &config, &Rings::default());
        }
        if i <= shield_layers(c, usize::MAX) {
            l.rings(&self.around.shield, &config, &Rings::default());
        }
        l.c = own;
    }

    /// `addSupportToGCode`
    fn supports(&self, l: &mut LayerPlan<'a>, number: C, [infill, roof, bottom]: [bool; 3]) {
        let i = number.max(0) as usize;
        if number > self.support_top || self.support.get(i).is_none_or(|s| s.is_empty()) {
            return;
        }
        let s = &self.support[i];
        dump::section(4);
        let configs = l.configs.clone();
        // A belt cannot go back for part of a layer.
        if self.belt.is_none() && roof {
            self.support_roof(l, s, &s.fractional_roof, &configs.support_roof_fractional);
        }
        if infill {
            self.support_infill(l, s);
        }
        if roof {
            self.support_roof(l, s, &s.roof.difference(&s.fractional_roof), &configs.support_roof);
        }
        if bottom {
            self.support_bottom(l, s);
        }
        dump::section(1);
    }

    fn support_job<'b>(&self, l: &LayerPlan, config: &'b Config) -> WallJob<'b> {
        WallJob::new(WallConfigs::one(config), Seam { at: l.at(), ..Seam::SHORTEST }, self.middle)
    }

    /// `processSupportInfill`
    fn support_infill(&self, l: &mut LayerPlan<'a>, s: &SupportLayer) {
        let c = l.tool();
        if s.parts.is_empty() {
            return;
        }
        let number = l.number;
        let normal = l.configs.support;
        let fractional = l.configs.support_fractional;
        l.loose(&s.base.iter().collect::<Vec<_>>(), &normal, &Lines::new(Fill::PolyLines));
        let distance = if number == 0 { c.support_initial_layer_line_distance } else { c.support_line_distance };
        let by = &self.cs.all.by;
        let angles = if number <= 0 { by.support_0 } else { by.support_infill };
        let angles = &self.cs.nozzles[angles].support_infill_angles;
        let angle =
            if angles.is_empty() { 0.0 } else { degrees(angles[number.rem_euclid(angles.len() as C) as usize]) };
        let denser = if number <= 0 { c.support_infill_density_multiplier_initial_layer } else { 1 };
        // Read as whole millimetres, but used as microns, as in the original
        let walls = c.support_wall_thickness / 1000;
        let mut width = c.support_line_width;
        if number == 0 && self.cs.all.adhesion_type != "raft" {
            width = (width as f64 * c.initial_layer_line_width_factor) as C;
        }
        let kind = match c.support_pattern.as_str() {
            "lines" | "zigzag" if number <= 0 => "grid",
            k => k,
        };
        // Those with a height of their own come first.
        let from = l.at();
        let mut order = vec![];
        for early in [true, false] {
            let paths = s.parts.iter().enumerate().filter(|p| p.1.fractional == early);
            let paths = paths.map(|(i, p)| Path::new(&p.outline.0[0][..], i, true)).collect();
            order.extend(Order::new(from, Seam::SHORTEST).optimize(paths).into_iter().map(|p| p.id));
        }
        let ws = c.walls(false);
        let mut away: Option<Shape> = None;
        let mut spiral = self.cs.all.magic_spiralize && number > c.initial_bottom_layers;
        for i in order {
            let p = &s.parts[i];
            let config = if p.fractional { fractional } else { normal };
            let overlap = if p.inset > 0 { c.infill_overlap_mm } else { 0 };
            if !p.walls.is_empty() {
                let mut j = self.support_job(l, &config);
                if c.support_z_seam_away_from_model && number >= 0 {
                    let far = c.support_z_seam_min_distance;
                    j.no_seams = Some(away.get_or_insert_with(|| {
                        let s = self.outlines[(number % BELT) as usize].clone();
                        if s.is_empty() {
                            s
                        } else {
                            s.offset_with(far, Join::Round)
                        }
                    }));
                }
                l.sort_and_print(&p.walls, &j);
            }
            if distance <= 0 || p.densities.is_empty() {
                continue;
            }
            for k in 0..p.densities[0].len() {
                let wide = width * (k as C + 1);
                let last = p.densities.len() - 1;
                let mut f = Filled::default();
                for d in (0..=last).rev() {
                    let Some(area) = p.densities[d].get(k) else { continue };
                    let mut far = if p.distance > 0 { p.distance } else { distance * (2 << d) };
                    if far != 0 && denser > 1 {
                        far = (far / (1 << (denser - 1))).max(wide);
                    }
                    let shift = far / 2;
                    if p.distance == 0 && (d == last || matches!(kind, "cross" | "cross_3d")) {
                        far /= 2;
                    }
                    let one = Infill {
                        kind,
                        zigzag: c.zig_zaggify_support,
                        width: wide,
                        distance: far,
                        overlap: overlap - if d == last { 0 } else { walls },
                        angle,
                        z: l.z + config.z,
                        shift,
                        simplify: c.simplify(),
                        connected_zigzags: c.support_connect_zigzags,
                        endpieces: true,
                        times: self.cs.all.support_infill_multiplier,
                        cross: self.made.cross_support.as_ref(),
                        trees: self.made.tree_support.get(number.max(0) as usize),
                        skip_zags: if c.support_skip_some_zags { c.support_zag_skip_count as usize } else { 0 },
                        support: true,
                        ..Default::default()
                    };
                    f.add(one.generate(&area.simplify(&c.simplify()), &ws, &Shape::new(), 0));
                }
                if spiral && !(p.walls.is_empty() && f.polygons.is_empty() && f.lines.is_empty()) {
                    // Back to where the spiral of the layer below ended
                    if let Some(Some((m, k))) = self.made.seams.get(number as usize - 1) {
                        l.travel(self.layers[*m][number as usize - 1].parts[0].spiral.0[0][*k]);
                        spiral = false;
                    }
                }
                l.set_inside(false);
                let turned = c.material_alternate_walls && number % 2 == 1;
                let config = config.times(k + 1);
                if !f.polygons.is_empty() {
                    l.travel(f.polygons.0[0][0]);
                    let own = std::mem::replace(&mut l.c, &self.cs.all);
                    l.rings(&f.polygons, &config, &Rings { reverse: turned, ..Rings::default() });
                    l.c = own;
                }
                l.lines(&f.lines, &config, &Lines { reverse: turned, ..Lines::new(fill_of(kind)) });
                if walls == 0 || !f.walls.is_empty() {
                    let config = if p.fractional { fractional } else { normal };
                    let j = self.support_job(l, &config);
                    l.sort_and_print(&f.walls, &j);
                }
            }
        }
    }

    /// `getInterfaceAngles`
    fn interface_angle(&self, own: &[f64], kind: &str, height: fn(&Cfg) -> C, number: C) -> f64 {
        let mut a: Vec<f64> = own.iter().map(|&a| degrees(a)).collect();
        if a.is_empty() {
            a = match kind {
                "concentric" => vec![0.0],
                "triangles" => vec![90.0],
                // Once for each model
                _ => {
                    let thick = |c: &&Cfg| height(c) >= 2 * self.cs.all.layer_height;
                    match self.cs.models.iter().filter(thick).count() {
                        0 => vec![90.0],
                        n => [45.0, 135.0].repeat(n),
                    }
                }
            };
        }
        a[number.rem_euclid(a.len() as C) as usize]
    }

    /// `addSupportRoofsToGCode`
    fn support_roof(&self, l: &mut LayerPlan<'a>, s: &SupportLayer, area: &Shape, config: &Config) {
        let c = l.tool();
        if s.roof.is_empty() {
            return;
        }
        let number = l.number;
        let kind = c.support_roof_pattern.as_str();
        let mut distance = c.support_roof_line_distance;
        let width = c.support_roof_line_width;
        if number == 0 && distance < 2 * width {
            distance = (distance as f64 * c.initial_layer_line_width_factor) as C;
        }
        let mut wall = Shape::new();
        let mut inner = area.clone();
        if number == 0 {
            wall = area.offset(-width / 2);
            inner = wall.offset(-width / 2);
        }
        let f = Infill {
            kind,
            zigzag: kind == "zigzag",
            width: config.width,
            distance,
            angle: self.interface_angle(&c.support_roof_angles, kind, |c| c.support_roof_height, number),
            z: l.z + config.z,
            simplify: c.simplify(),
            walls: c.support_roof_wall_count * config.width,
            small: c.min_even_wall_line_width * 2,
            endpieces: true,
            support: true,
            ..Default::default()
        }
        .generate(&inner.simplify(&c.simplify()), &c.walls(false), &Shape::new(), 0);
        if number == 0 && wall.is_empty() || number > 0 && f.is_empty() {
            return;
        }
        l.set_inside(false);
        if number == 0 {
            l.rings(&wall, config, &Rings::default());
        }
        self.print_support(l, f, config, kind);
    }

    /// `addSupportBottomsToGCode`
    fn support_bottom(&self, l: &mut LayerPlan<'a>, s: &SupportLayer) {
        let c = l.tool();
        if s.bottom.is_empty() {
            return;
        }
        let config = l.configs.support_bottom;
        let kind = c.support_bottom_pattern.as_str();
        let f = Infill {
            kind,
            zigzag: kind == "zigzag",
            width: config.width,
            distance: c.support_bottom_line_distance,
            angle: self.interface_angle(&c.support_bottom_angles, kind, |c| c.support_bottom_height, l.number),
            z: l.z,
            simplify: c.simplify(),
            walls: c.support_bottom_wall_count * config.width,
            small: c.min_even_wall_line_width * 2,
            endpieces: true,
            support: true,
            ..Default::default()
        }
        .generate(&s.bottom, &c.walls(false), &Shape::new(), 0);
        if !f.is_empty() {
            l.set_inside(false);
            self.print_support(l, f, &config, kind);
        }
    }

    fn print_support(&self, l: &mut LayerPlan<'a>, f: Filled, config: &Config, kind: &str) {
        if !f.polygons.is_empty() {
            l.travel(f.polygons.0[0][0]);
            l.rings(&f.polygons, config, &Rings::default());
        }
        if !f.walls.is_empty() {
            let j = self.support_job(l, config);
            l.sort_and_print(&f.walls, &j);
        }
        l.lines(&f.lines, config, &Lines::new(fill_of(kind)));
    }

    /// `addMeshLayerToGCode`
    fn model(&self, l: &mut LayerPlan<'a>, m: usize, i: usize) {
        let Some(layer) = self.layers[m].get(i).filter(|l| !l.parts.is_empty()) else { return };
        let c = self.of(m);
        l.set_model(Some(m));
        let seam = seam_of(c, self.middles[m]);
        let mut order = Order { precompute: false, chance: Some(&l.chance), ..Order::new(l.at(), seam) };
        let paths = layer.parts.iter().enumerate().map(|(i, p)| Path::new(&p.outline.0[0][..], i, true)).collect();
        for k in order.optimize(paths).into_iter().map(|p| p.id) {
            self.part(l, m, i, k);
        }
        if l.nozzle == if c.roofing_layer_count > 0 { c.by.roofing } else { c.by.skin } {
            self.iron(l, m, i, layer);
        }
        if c.has_surfaces() && l.nozzle == c.by.wall_0 {
            self.open_lines(l, m, layer);
        }
        l.set_model(None);
    }

    /// `addMeshOpenPolyLinesToGCode`
    fn open_lines(&self, l: &mut LayerPlan<'a>, m: usize, layer: &Layer) {
        let config = l.configs.models[m].walls[0];
        l.lines(&layer.open, &config, &Lines::new(Fill::PolyLines));
    }

    /// `addMeshLayerToGCode_meshSurfaceMode`: only outlines, right where they are
    fn surface(&self, l: &mut LayerPlan<'a>, m: usize, i: usize) {
        let c = self.of(m);
        let Some(layer) = self.layers[m].get(i) else { return };
        let config = l.configs.models[m].walls[0];
        let rings = Rings {
            seam: seam_of(c, self.middles[m]),
            wipe: c.wall_0_wipe_dist,
            spiral: self.cs.all.magic_spiralize,
            own: true,
            paint: layer.sight.as_deref(),
            ..Rings::default()
        };
        let own = std::mem::replace(&mut l.c, c);
        l.rings(&layer.outlines().simplify(&c.simplify()), &config, &rings);
        l.c = own;
        self.open_lines(l, m, layer);
    }

    /// `addMeshPartToGCode`
    fn part(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, k: usize) {
        let c = self.of(m);
        let part = &self.layers[m][i].parts[k];
        let late = c.infill_before_walls && c.infill_start_end_preference == "end_close_to_seam";
        let overrides = self.masks(l, m, i, part);
        let vase = c.magic_spiralize && i >= c.initial_bottom_layers as usize;
        let n = l.nozzle;
        let walls = match (n == c.by.wall_0, n == c.by.wall_x) {
            _ if c.wall_line_count <= 0 => None,
            (true, true) => Some(WallPart::All),
            (true, false) => Some(WallPart::Outer),
            (false, true) => Some(WallPart::Inner),
            _ => None,
        };
        let seam_overhang = std::mem::take(&mut l.seam_overhang);
        let seam_overhang = seam_overhang.index();
        let configs = l.configs.models[m].clone();
        let two = |c: &'_ [Config; 2]| -> [Config; 2] { *c };
        let (w, r, f, b) = (
            two(&configs.walls),
            two(&configs.walls_roofing),
            two(&configs.walls_flooring),
            two(&configs.walls_bridge),
        );
        let job = WallJob {
            wipe: c.wall_0_wipe_dist,
            own: true,
            overhang: Some(&seam_overhang),
            paint: self.layers[m][i].sight.as_deref(),
            longest_first: late,
            before_outer: match c.travel_retract_before_outer_wall.as_str() {
                "force_retracted" => BeforeOuter::Yes,
                "force_not_retracted" => BeforeOuter::No,
                "force_not_retracted_from_infill" => BeforeOuter::NotFromInfill,
                _ => BeforeOuter::Auto,
            },
            overrides: &overrides,
            part: walls.unwrap_or(WallPart::All),
            ..WallJob::new(
                WallConfigs {
                    normal: [&w[0], &w[1]],
                    roofing: [&r[0], &r[1]],
                    flooring: [&f[0], &f[1]],
                    bridge: [&b[0], &b[1]],
                },
                seam_of(c, self.middles[m]),
                self.middles[m],
            )
        };
        let sorted = walls.filter(|_| !vase).map(|_| l.sort_walls(&part.walls, &job));
        let mut any = false;
        let mut filled = false;
        if c.infill_before_walls {
            let near = sorted.as_ref().filter(|_| late).and_then(|w| w.first()).map(|w| w.line.j[w.start].p);
            filled = self.infill(l, m, i, k, near);
            any |= filled;
        }
        if let Some(sorted) = sorted {
            let mut job = job;
            if job.before_outer == BeforeOuter::NotFromInfill && !filled {
                job.before_outer = BeforeOuter::Auto;
            }
            any |= l.walls(sorted, &job);
        } else if walls.is_some() && n == c.by.wall_0 {
            any |= self.vase(l, m, i, k);
        }
        if !c.infill_before_walls {
            any |= self.infill(l, m, i, k, None);
        }
        let roofs = n == c.by.roofing && c.roofing_layer_count.min(c.top_layers) > 0;
        let floors = n == c.by.flooring && c.flooring_layer_count.min(c.bottom_layers) > 0;
        if n == c.by.skin || n == c.by.wall_0 || roofs || floors {
            any |= self.skins(l, m, i, part);
        }
        if any && (!c.magic_spiralize || (i as C) < c.initial_bottom_layers) {
            l.move_inside(l.inner_width(), Some(&part.outline));
        }
        l.set_inside(false);
    }

    /// `endProcessInsets` for a vase
    fn vase(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, k: usize) -> bool {
        let c = self.of(m);
        let part = &self.layers[m][i].parts[k];
        if part.spiral.is_empty() {
            return false;
        }
        let seams = &self.made.seams;
        let config = l.configs.models[m].walls[0];
        let bottom = i as C == c.initial_bottom_layers;
        let seam = seams[i].map_or(0, |s| s.1);
        if bottom {
            l.set_inside(true);
            if let Some(&p) = part.spiral.0[0].get(seam) {
                l.travel(p);
            }
            l.rings(&part.spiral, &config, &Rings::default());
        }
        l.set_inside(true);
        if k == 0 {
            let below =
                i.checked_sub(1).and_then(|b| seams[b].map(|(m, k)| (&self.layers[m][b].parts[0].spiral.0[0], k)));
            let (last, last_seam) = below.map_or((&part.spiral.0[0], None), |b| (b.0, Some(b.1)));
            let top = i + 1 >= seams.len() || seams[i + 1].is_none();
            for w in part.spiral.iter() {
                // This setting is read as the number of a layer here, counted from one.
                l.spiral(&config, w, seam, (last, last_seam), i as C == c.initial_bottom_layers - 1, top);
            }
        } else {
            // `addWalls`
            let order = Order::new(l.at(), Seam::SHORTEST)
                .optimize(part.spiral.iter().enumerate().map(|(i, p)| Path::new(&p[..], i, true)).collect());
            for p in order {
                let mut j: Vec<_> = p
                    .points
                    .iter()
                    .map(|&p| crate::arachne::Junction { p, w: config.width as i32, inset: 0 })
                    .collect();
                j.push(j[0]);
                let line = Line { j, closed: true, odd: false, inset: 0 };
                let wall = crate::order::Wall { line, start: p.start, closed: true, backwards: false };
                l.walls(vec![wall], &WallJob::new(WallConfigs::one(&config), Seam::SHORTEST, self.middle));
            }
        }
        true
    }

    /// `makeLayerMasks`
    fn masks(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, part: &Part) -> Vec<Override> {
        let c = self.of(m);
        l.set_bridges(Shape::new());
        (l.seam_overhang, l.roofing, l.flooring) = Default::default();
        if self.cs.all.magic_spiralize || i == 0 {
            return vec![];
        }
        let configs = l.configs.clone();
        let configs = &configs.models[m];
        let border = &self.made.borders[c.by.wall_0];
        let w = configs.walls[0].width;
        let h = configs.walls[0].thickness;
        let half = w / 2;
        let mut below = Shape::new();
        for p in self.layers.iter().filter_map(|m| m.get(i - 1)).flat_map(|l| &l.parts) {
            if part.bounds.hit(&p.bounds) {
                below.push_all(&p.outline);
            }
        }
        if c.bridge_settings_enabled {
            let mut held = below.clone();
            let down = (c.support_top_distance / h) as usize + 1;
            if (self.cs.all.support_enable || self.cs.painted_support) && i > down {
                let s = &self.support[i - down];
                if !s.roof.is_empty() {
                    if part.bounds.hit(&s.roof.bounds()) {
                        held.push_all(&s.roof);
                    }
                } else {
                    s.parts.iter().filter(|p| part.bounds.hit(&p.bounds)).for_each(|p| held.push_all(&p.outline));
                }
            }
            let held = held.offset(-half).offset(half);
            let steep = (degrees(c.wall_overhang_angle) * TAU / 360.0).min(PI / 2.0 - 0.001);
            let gap = ((h as f64 * steep.tan()) as C).clamp(half, w);
            let air = part.outline.difference(&held).offset(-gap);
            let more = if configs.walls_bridge[0].flow < 1.0 { half } else { 0 };
            l.set_bridges(air.offset(gap + more).difference(&held));
        }
        let mut firm: Option<Shape> = None;
        let mut supported = |angle: f64| {
            if angle >= 90.0 {
                return Shape::new();
            }
            let by = (h as f64 * (angle * TAU / 360.0).tan()) as C + 10;
            memo::once(
                || Key::new(2).num(half as u64).num(by as u64).shape(&below),
                || firm.get_or_insert_with(|| below.offset(-half).offset(-half).offset(half)).offset(by),
            )
        };
        let mut overhangs = vec![];
        let speeds = &c.wall_overhang_speed_factors;
        let angle = degrees(c.wall_overhang_angle);
        if !speeds.is_empty() && angle < 90.0 {
            let step = degrees(90.0 - angle) / speeds.len() as f64;
            let at = |k: usize| degrees(angle + k as f64 * step);
            // Angles in a row with the same speed count as one.
            let ends: Vec<usize> =
                (0..speeds.len()).filter(|&k| speeds.get(k + 1).is_none_or(|s| *s != speeds[k])).collect();
            if ends.len() > 1 {
                for k in ends {
                    let area = self.made.bed.difference(&supported(at(k)));
                    let speed = speeds[k] / 100.0;
                    overhangs.push(Override { area, attributes: OVERHANG, config: None, speed });
                }
            }
        }
        let seam = degrees(c.seam_overhang_angle);
        if seam < 90.0 {
            l.seam_overhang = border.difference(&supported(seam));
        }
        // The surfaces are only looked at where their walls are printed in another way.
        let exposed = |to: Option<usize>| {
            let mut s = border.clone();
            let Some(to) = to else { return s };
            for p in self.layers[m].get(to).into_iter().flat_map(|l| &l.parts) {
                if part.bounds.hit(&p.bounds) {
                    s = s.difference(&p.outline.offset(-c.wall_line_width_0 / 4));
                }
            }
            s
        };
        let k = configs;
        let roofing = (k.walls_roofing != k.walls).then(|| {
            let up = c.roofing_layer_count.min(c.top_layers) as usize;
            exposed(Some(i + up).filter(|&i| i < self.layers[m].len()))
        });
        let flooring = (k.walls_flooring != k.walls && !l.bridges.is_empty())
            .then(|| exposed(i.checked_sub(c.flooring_layer_count.min(c.bottom_layers) as usize)));
        l.roofing = roofing.unwrap_or_default();
        l.flooring = flooring.unwrap_or_default();
        overhangs
    }

    /// `processInfill`
    fn infill(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, k: usize, near: Option<Pt>) -> bool {
        if l.nozzle != self.of(m).by.infill {
            return false;
        }
        dump::section(2);
        let mut any = self.thick_infill(l, m, i, k, near);
        any |= self.thin_infill(l, m, i, k, near);
        dump::section(1);
        any
    }

    fn infill_angle(&self, m: usize, i: usize) -> f64 {
        let c = self.of(m);
        let angles = infill_angles(c);
        let every = divide(c.infill_sparse_thickness, c.layer_height.max(1)).max(1) as usize;
        angles[i / every % angles.len()]
    }
    fn infill_pattern(&self, m: usize, width: C, distance: C, z: C, i: usize) -> Infill<'_> {
        let c = self.of(m);
        let mid = self.middles[m];
        Infill {
            kind: &c.infill_pattern,
            zigzag: c.zig_zaggify_infill || c.infill_pattern == "zigzag",
            width,
            distance,
            overlap: c.infill_overlap_mm,
            angle: self.infill_angle(m, i),
            z,
            simplify: c.simplify(),
            origin: pt(mid.x as C + c.infill_offset_x, mid.y as C + c.infill_offset_y),
            endpieces: true,
            cubes: self.made.cubes.get(m).and_then(Option::as_ref),
            cross: self.made.cross.get(m).and_then(Option::as_ref),
            pocket: c.cross_infill_pocket_size,
            trees: self.made.trees.get(m).and_then(|t| t.get(i)),
            times: c.infill_multiplier,
            ..Default::default()
        }
    }
    /// How far apart lines are, and how far they are shifted, in the area of a density
    fn spacing(&self, m: usize, d: usize, last: usize) -> (C, C) {
        let far = self.of(m).infill_line_distance << (d + 1);
        let whole = d == last || matches!(self.of(m).infill_pattern.as_str(), "cross" | "cross_3d");
        (if whole { far / 2 } else { far }, far / 2)
    }

    /// Whether infill lines start or end further inside
    fn inwards(&self, m: usize) -> bool {
        let c = self.of(m);
        c.infill_start_move_inwards_length > 0 || c.infill_end_move_inwards_length > 0
    }
    fn ways_in(&self, m: usize, inner: &Shape) -> Option<Inwards> {
        self.inwards(m).then(|| Inwards::new(&crate::walls::mend(inner, &self.of(m).walls(false))))
    }
    fn lengths_in<'b>(&self, m: usize, ways: &'b Option<Inwards>) -> Option<(C, C, &'b Inwards)> {
        let c = self.of(m);
        ways.as_ref().map(|w| (c.infill_start_move_inwards_length, c.infill_end_move_inwards_length, w))
    }

    /// `processMultiLayerInfill`: lines as thick as several layers
    fn thick_infill(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, k: usize, near: Option<Pt>) -> bool {
        let c = self.of(m);
        let part = &self.layers[m][i].parts[k];
        if c.infill_line_distance <= 0 || part.densities.is_empty() {
            return false;
        }
        let mut any = false;
        let last = part.densities.len() - 1;
        for n in 1..part.densities[0].len() {
            let config = l.configs.models[m].infill.times(n + 1);
            let mut f = Filled::default();
            let mut inner = Shape::new();
            for d in (0..=last).rev() {
                let Some(area) = part.densities[d].get(n) else { continue };
                let (distance, shift) = self.spacing(m, d, last);
                let p = Infill { shift, ..self.infill_pattern(m, config.width, distance, l.z, i) };
                let g = p.generate(area, &c.walls(false), &Shape::new(), c.minimum_infill_line_length);
                if self.inwards(m) {
                    inner = inner.union(&g.inner);
                }
                f.add(g);
                if c.connect_infill_polygons {
                    connect(&mut f.polygons, &mut f.shut, &mut vec![], config.width);
                }
            }
            if f.lines.is_empty() && f.polygons.is_empty() {
                continue;
            }
            any = true;
            l.set_inside(true);
            let ways = self.ways_in(m, &inner);
            if ways.is_some() {
                f.lines.extend(l.opened_rings(&f.polygons, &f.shut, None, false));
            } else {
                l.infill_rings(&f.polygons, &config, None, false);
            }
            if !f.lines.is_empty() {
                let mut o = Lines::new(if c.zig_zaggify_infill || c.infill_pattern == "zigzag" {
                    Fill::PolyLines
                } else {
                    Fill::Lines
                });
                o.optimize_travel = c.infill_enable_travel_optimization;
                o.inwards = self.lengths_in(m, &ways);
                if c.infill_start_end_preference == "start_random" {
                    o.near = Some(f.lines[Rand::new(i as C).next() % f.lines.len()][0]);
                } else {
                    (o.near, o.reverse) = (near, near.is_some());
                }
                l.lines(&f.lines, &config, &o);
            }
        }
        any
    }

    /// `partitionInfillBySkinAbove`: the areas under skin that nothing dense holds, the rest, and those between skins
    fn under_skin(&self, m: usize, i: usize, part: &Part, width: C) -> [Shape; 3] {
        if !self.of(m).skin_support() || i == 0 {
            return Default::default();
        }
        let key = || Key::new(3).num(self.id).num(part as *const Part as u64).num(width as u64);
        memo::once(key, || self.under_skin_of(m, i, part, width))
    }
    fn under_skin_of(&self, m: usize, i: usize, part: &Part, width: C) -> [Shape; 3] {
        let layers = &self.layers[m];
        let combined = |i: usize| {
            let mut all = Shape::new();
            if i == 0 || i >= layers.len() {
                return all;
            }
            for s in layers[i].parts.iter().flat_map(|p| &p.skins) {
                if !s.outline.bounds().hit(&part.bounds) {
                    continue;
                }
                let own = s.outline.intersection(part.own_infill());
                if !all.is_empty() && !all.intersection(&own).is_empty() {
                    all = all.difference(&own.offset(20));
                }
                all.push_all(&own);
            }
            all
        };
        let above = combined(i + 1);
        if above.is_empty() {
            // Nothing to hold. The rest is only looked at if there is.
            return Default::default();
        }
        let below = combined(i.max(1) - 1);
        let sparse = &part.densities[part.densities.len() - 1][0];
        let mut under = above.difference(&below).intersection(sparse).offset(-width).offset(width);
        let w = width as f64 / 1000.0;
        let least = w * w * 25.0;
        under.remove_small(least, true);
        let mut rest = sparse.difference(&under);
        rest.remove_small(least, false);
        [under, rest, above.intersection(&below)]
    }

    /// The infill lines of a part: the first half of `processSingleLayerInfill`. `below` lists those of the layer
    /// below, and in which order they are printed.
    fn fill_part(&self, m: usize, i: usize, k: usize, z: C, below: Option<(&[PartFill], &[usize])>) -> PartFill {
        let c = self.of(m);
        let part = &self.layers[m][i].parts[k];
        let mut out = PartFill::default();
        if c.infill_line_distance == 0 || part.densities.is_empty() || part.densities[0].is_empty() {
            return out;
        }
        let width = if self.belt.is_some() {
            c.infill_line_width
        } else {
            c.first_width(c.infill_line_width, i, c.from.wide_infill)
        };
        let last = part.densities.len() - 1;
        let [mut under, mut rest, between] = self.under_skin(m, i, part, width);
        let ws = c.walls(false);
        if !under.is_empty() {
            let inner = part.infill.offset(c.infill_overlap_mm - c.infill_wall_line_count * width);
            let (parts, order) = below.unwrap_or_default();
            let held = inner.difference(&between);
            let over = |order: &[usize]| {
                let mut lines = |f: &mut dyn FnMut(Pt, Pt)| {
                    for p in order.iter().filter_map(|&k| parts.get(k)) {
                        p.lines.iter().for_each(|l| l.windows(2).for_each(|w| f(w[0], w[1])));
                        for (l, &shut) in p.rings.iter().zip(&p.shut) {
                            (0..l.len() - shut as usize).for_each(|i| f(l[i], l[(i + 1) % l.len()]));
                        }
                    }
                };
                bridge::over_sparse(&held, &under, c, &self.layers[m][i - 1], &mut lines, i)
            };
            let (area, angle) = over(order);
            // Lines that end within a few microns of each other are taken as they come.
            if order.iter().filter(|&&k| parts.get(k).is_some_and(|p| !p.lines.is_empty())).count() > 1 {
                let back: Vec<usize> = order.iter().rev().copied().collect();
                out.unsure = over(&back).0 .0 != area.0;
            }
            (under, out.under_angle) = (area, angle);
            rest = rest.difference(&under);
        }
        for d in (0..=last).rev() {
            let mut area = part.densities[d][0].clone();
            if area.is_empty() {
                continue;
            }
            let (distance, shift) = self.spacing(m, d, last);
            if !under.is_empty() {
                let density = c.skin_support_density;
                let distance = if density > 0.0 { (width as f64 / density) as C } else { 0 };
                let f = Infill {
                    kind: "lines",
                    zigzag: false,
                    times: 1,
                    overlap: 0,
                    angle: out.under_angle,
                    endpieces: last == 0,
                    ..self.infill_pattern(m, width, distance, z, i)
                }
                .generate(&under, &ws, &Shape::new(), 0);
                out.walls.push(f.walls);
                out.under.extend(f.lines);
                out.under_rings.push_all(&f.polygons);
                area = rest.clone();
            }
            area.remove_small(0.4 * 0.4 / 40000.0 * area.length() as f64, false);
            let p = Infill { shift, endpieces: last == 0, ..self.infill_pattern(m, width, distance, z, i) };
            let mut f = p.generate(&area, &ws, &Shape::new(), c.minimum_infill_line_length);
            out.lines.extend(f.lines);
            out.rings.push_all(&f.polygons);
            out.shut.extend(&f.shut);
            if self.inwards(m) {
                out.inner = out.inner.union(&f.inner);
            }
            if c.connect_infill_polygons {
                connect(&mut out.rings, &mut out.shut, &mut f.walls, width);
            }
            out.walls.push(f.walls);
        }
        out.walls.push(part.infill_walls.clone());
        out.under_area = under;
        out
    }

    /// Works out infill in advance where that of the layer above depends on it
    pub fn prepare(&mut self) {
        let mut fills = vec![];
        let mut unsure: Vec<(usize, usize, usize)> = vec![];
        for (m, layers) in self.layers.iter().enumerate() {
            let c = self.of(m);
            if !c.skin_support() {
                fills.push(vec![]);
                continue;
            }
            let needs: Vec<bool> = (0..layers.len())
                .into_par_iter()
                .map(|i| {
                    let w = if self.belt.is_some() {
                        c.infill_line_width
                    } else {
                        c.first_width(c.infill_line_width, i, c.from.wide_infill)
                    };
                    let has = |p: &&Part| p.densities.first().is_some_and(|d| !d.is_empty());
                    i > 0 && layers[i].parts.iter().filter(has).any(|p| !self.under_skin(m, i, p, w)[0].is_empty())
                })
                .collect();
            // Layers in a row that each need the one before
            let mut runs: Vec<(usize, usize)> = vec![];
            for i in 1..layers.len() {
                if needs[i] {
                    match runs.last_mut() {
                        Some(r) if r.1 == i - 1 => r.1 = i,
                        _ => runs.push((i - 1, i)),
                    }
                }
            }
            let mut all: Vec<Option<Vec<PartFill>>> = vec![None; layers.len()];
            let made: Vec<_> = runs
                .par_iter()
                .map(|&(from, to)| {
                    let mut out: Vec<Vec<PartFill>> = vec![];
                    for i in from..=to {
                        dump::at(i, 2);
                        let z = self.height(i);
                        let count = |i: usize| 0..layers[i].parts.len();
                        let order: Vec<usize> = count(i.max(1) - 1).collect();
                        let below = out.last().map(|v| (&v[..], &order[..]));
                        let next = count(i).map(|k| self.fill_part(m, i, k, z, below)).collect();
                        out.push(next);
                    }
                    (from, out)
                })
                .collect();
            for (from, v) in made {
                v.into_iter().enumerate().for_each(|(k, v)| all[from + k] = Some(v));
            }
            for (from, to) in runs {
                let sure = |i: &usize| all[*i].iter().flatten().all(|p| !p.unsure);
                unsure.extend((from..=to).find(|i| !sure(i)).map(|i| (i, m, to)));
            }
            fills.push(all);
        }
        self.made.fills = fills;
        // Only planning the layer below tells what comes first there.
        unsure.sort();
        for (from, m, to) in unsure {
            for i in from..=to {
                let order: Vec<usize> =
                    self.layer(i as C - 1).filled.into_iter().filter(|p| p.0 == m).map(|p| p.1).collect();
                dump::at(i, 2);
                let below = self.made.fills[m][i - 1].as_deref().map(|p| (p, &order[..]));
                let z = self.height(i);
                let next = (0..self.layers[m][i].parts.len()).map(|k| self.fill_part(m, i, k, z, below)).collect();
                self.made.fills[m][i] = Some(next);
            }
        }
    }
    fn height(&self, i: usize) -> C {
        let c = &self.cs.nozzles[self.cs.all.by.raft_top];
        let mut z = self.heights.top(i);
        if Raft::of(self.cs).is_some() {
            z += Raft::height(self.cs) + c.raft_airgap - if i == 0 { 0 } else { c.layer_0_z_overlap };
        }
        z
    }

    /// `processSingleLayerInfill` and `InfillOrderOptimizer`
    fn thin_infill(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, k: usize, near_end: Option<Pt>) -> bool {
        let c = self.of(m);
        let own;
        l.filled.push((m, k));
        let f = match self.made.fills.get(m).and_then(|f| f.get(i)?.as_ref()) {
            Some(f) => &f[k],
            None => {
                own = self.fill_part(m, i, k, l.z, None);
                &own
            }
        };
        #[derive(Clone, Copy, PartialEq)]
        enum What {
            Lines,
            Rings,
            Walls,
            Under,
            UnderRings,
        }
        let mut lines = std::borrow::Cow::Borrowed(&f.lines);
        let mut parts = vec![];
        if !f.lines.is_empty() {
            parts.push(What::Lines);
        }
        if !f.rings.is_empty() {
            parts.push(What::Rings);
        }
        if f.walls.iter().flatten().any(|w| !w.is_empty()) {
            parts.push(What::Walls);
        }
        if !f.under.is_empty() {
            parts.push(What::Under);
        }
        if !f.under_rings.is_empty() {
            parts.push(What::UnderRings);
        }
        if parts.is_empty() {
            return false;
        }
        if let Some(end) = near_end {
            // What ends closest to the seam comes last.
            let mut best: Option<(C, usize, usize)> = None;
            let closer = |s: &[Poly], best: &mut Option<(C, usize, usize)>| {
                let mut found = false;
                for (a, l) in s.iter().enumerate() {
                    for (b, &p) in l.iter().enumerate() {
                        let d = dist2(p, end);
                        if best.is_none_or(|b| d < b.0) {
                            *best = Some((d, a, b));
                            found = true;
                        }
                    }
                }
                found
            };
            let mut last = parts.iter().position(|&p| p == What::Walls);
            if last.is_none() && parts.len() > 1 {
                for (n, p) in parts.iter().enumerate() {
                    let near = match p {
                        What::Lines => closer(&f.lines, &mut best),
                        What::Rings => closer(&f.rings.0, &mut best),
                        What::Under if !c.skin_support_interlace_lines => closer(&f.under, &mut best),
                        What::UnderRings => closer(&f.under_rings.0, &mut best),
                        _ => false,
                    };
                    if near {
                        last = Some(n);
                    }
                }
            }
            if let Some(n) = last {
                let p = parts.remove(n);
                parts.push(p);
            }
            if parts.last() == Some(&What::Lines) {
                if best.is_none() {
                    closer(&f.lines, &mut best);
                }
                if let Some((_, a, b)) = best {
                    // `split`
                    let l = lines.to_mut();
                    if a < l.len() && b > 0 && b + 1 < l[a].len() {
                        let tail = l[a][b..].to_vec();
                        l[a].truncate(b + 1);
                        l.insert(a + 1, tail);
                    }
                }
            }
        }
        l.set_inside(true);
        let mut near_start = None;
        if c.infill_start_end_preference == "start_random" {
            let mut r = Rand::new(i as C);
            near_start = match parts[0] {
                What::Lines => Some(lines[r.next() % lines.len()][0]),
                What::Rings => {
                    let p = &f.rings.0[r.next() % f.rings.0.len()];
                    Some(p[r.next() % p.len()])
                }
                What::Walls => loop {
                    let w = &f.walls[r.next() % f.walls.len()];
                    if w.first().is_some_and(|w| !w.is_empty()) {
                        break Some(w[0][0].j[0].p);
                    }
                },
                _ => None,
            };
        }
        let config = l.configs.models[m].infill;
        let holds = l.configs.models[m].skin_support;
        let wide = if c.skin_support_density > 0.0 { (config.width as f64 / c.skin_support_density) as C } else { 0 };
        let fan = if c.cool_fan_enabled { c.skin_support_fan_speed } else { -1.0 };
        let count = parts.len();
        let ways =
            if parts.iter().any(|p| matches!(p, What::Lines | What::Rings)) { self.ways_in(m, &f.inner) } else { None };
        for (n, p) in parts.into_iter().enumerate() {
            let (near, reverse) = match near_end {
                Some(e) if n + 1 == count => (Some(e), true),
                _ if n == 0 => (near_start, false),
                _ => (None, false),
            };
            let o = Lines {
                optimize_travel: c.infill_enable_travel_optimization,
                wipe: if straight(&c.infill_pattern) { c.infill_wipe_dist } else { 0 },
                near,
                reverse,
                inwards: self.lengths_in(m, &ways),
                ..Lines::new(fill_of(&c.infill_pattern))
            };
            match p {
                What::Lines => l.lines(&lines, &config, &o),
                What::Rings if ways.is_some() => {
                    let open = l.opened_rings(&f.rings, &f.shut, near, reverse);
                    l.lines(&open, &config, &o);
                }
                What::Rings => l.infill_rings(&f.rings, &config, near, reverse),
                What::Walls => {
                    for w in &f.walls {
                        let seam = Seam::spot(near.unwrap_or(seam_hint(c, self.middles[m])));
                        l.sort_and_print(w, &WallJob::new(WallConfigs::one(&config), seam, self.middles[m]));
                    }
                }
                What::Under => {
                    let o = Lines { near, reverse, fan, ..Lines::new(Fill::Lines) };
                    if c.skin_support_interlace_lines {
                        let next = (wide as f64 * 1.1) as C;
                        let o = Lines { near: None, reverse: false, max_ignored: Some(next * 4), ..o };
                        let direction = f.under_angle * TAU / 360.0;
                        l.lines_monotonic(&f.under_area, &f.under, &holds, direction, next, 0, true, &o);
                    } else {
                        let o = Lines { optimize_travel: c.infill_enable_travel_optimization, ..o };
                        l.lines(&f.under, &holds, &o);
                    }
                }
                What::UnderRings => l.infill_rings(&f.under_rings, &holds, near, false),
            }
        }
        true
    }

    /// `processSkin`
    fn skins(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, part: &Part) -> bool {
        dump::section(3);
        let c = self.of(m);
        let paths = part.skins.iter().enumerate();
        let paths = paths.map(|(i, s)| Path::new(&s.outline.0[0][..], i, true)).collect();
        let order: Vec<usize> = Order::new(l.at(), Seam::SHORTEST).optimize(paths).into_iter().map(|p| p.id).collect();
        let mut any = false;
        for s in order.into_iter().map(|k| &part.skins[k]) {
            let k = &l.configs.models[m];
            let (roofing, flooring, skin) = (k.roofing, k.flooring, k.skin);
            let by = &c.by;
            let first = l.number == 0;
            let body = if first { &c.top_bottom_pattern_0 } else { &c.top_bottom_pattern };
            let kinds = [
                (&s.roofing, roofing, &c.roofing_pattern, &c.roofing_angles, c.roofing_monotonic, by.roofing),
                (&s.flooring, flooring, &c.flooring_pattern, &c.flooring_angles, c.flooring_monotonic, by.flooring),
                (&s.fill, skin, body, &c.skin_angles, c.skin_monotonic, by.skin),
            ];
            for (n, (area, config, kind, angles, monotonic, nozzle)) in kinds.into_iter().enumerate() {
                if !area.is_empty() && l.nozzle == nozzle {
                    let angles = skin_angles(angles);
                    let surface = n < 2;
                    any |= self.skin(l, m, i, area, config, kind, angles[i % angles.len()], monotonic, surface);
                }
            }
        }
        dump::section(1);
        any
    }

    /// `processTopBottom` and `processSkinPrintFeature`
    #[allow(clippy::too_many_arguments)]
    fn skin(
        &self,
        l: &mut LayerPlan<'a>,
        m: usize,
        i: usize,
        area: &Shape,
        config: Config,
        mut kind: &str,
        mut angle: f64,
        monotonic: bool,
        surface: bool,
    ) -> bool {
        let c = self.of(m);
        let mut density = 1.0;
        let mut over_air: Option<Config> = None;
        let mut overrides: Vec<Override> = vec![];
        let h = l.configs.models[m].walls[0].thickness;
        let first = l.number == 0;
        let held_by = |down: usize| -> Option<&SupportLayer> {
            let k = i as C - (c.support_top_distance / h + 1) - (down as C - 1);
            ((self.cs.all.support_enable || self.cs.painted_support) && k >= 0).then(|| &self.support[k as usize])
        };
        if c.bridge_settings_enabled && !first {
            let bridges = l.configs.models[m].bridge_skin;
            let densities = [c.bridge_skin_density, c.bridge_skin_density_2, c.bridge_skin_density_3];
            let more = c.bridge_enable_more_layers;
            let mut support = None;
            for down in 1..=3usize {
                // Further ones only if nearer ones do not hang over air
                if i < down || down > 1 && !(more && c.bottom_layers >= down as C) {
                    break;
                }
                // The last one looked for stays, as in the original.
                support = held_by(down).or(support);
                if let Some((a, air)) = bridge::angle(self.layers, &self.cs.models, area, c, i, down, support) {
                    let turn = match down {
                        1 => 0.0,
                        2 if c.bottom_layers > 2 => 45.0,
                        2 => 90.0,
                        _ => 135.0,
                    };
                    angle = if down == 1 { a } else { degrees(a + turn) };
                    kind = "lines";
                    density = densities[down - 1];
                    over_air = Some(bridges[down - 1]);
                    overrides.push(Override { area: air, attributes: BRIDGE, config: over_air, speed: 1.0 });
                    break;
                }
            }
        }
        let mut fan = -1.0;
        if !first && c.support_fan_enable && c.cool_fan_enabled {
            if let Some(s) = held_by(1) {
                let b = area.bounds();
                let held = if s.roof.is_empty() {
                    let mut parts = s.parts.iter().filter(|p| b.hit(&p.outline.bounds()));
                    parts.any(|p| !area.intersection(&p.outline).is_empty())
                } else {
                    b.hit(&s.roof.bounds()) && !area.intersection(&s.roof).is_empty()
                };
                if held {
                    fan = c.support_supported_skin_fan_speed * 100.0;
                }
            }
        }
        let interlaced = over_air.is_some() && c.bridge_interlace_lines;
        let sorted = if over_air.is_some() { interlaced } else { monotonic };
        let w = config.width;
        let small = if over_air.is_some() {
            0
        } else if c.small_skin_on_surface || !surface {
            c.small_skin_width
        } else {
            w / 4
        };
        let layer = &self.layers[m][i];
        let exposed = if c.small_skin_on_surface || small <= 0 || kind == "concentric" {
            Shape::new()
        } else {
            layer.either.get_or_init(|| layer.top.union(&layer.bottom)).clone()
        };
        let distance = (w as f64 / density) as C;
        let mut f = Infill {
            kind,
            zigzag: kind == "zigzag",
            width: w,
            distance,
            angle,
            z: l.z,
            simplify: c.simplify(),
            walls: c.skin_outline_count * w,
            small,
            skip_stitching: sorted,
            endpieces: true,
            ..Default::default()
        }
        .generate(area, &c.walls(false), &exposed, 0);
        if c.connect_skin_polygons {
            connect(&mut f.polygons, &mut f.shut, &mut f.walls, w);
        }
        if f.is_empty() {
            return false;
        }
        l.set_inside(true);
        if !f.walls.is_empty() {
            let bridge = over_air.as_ref().unwrap_or(&config);
            let configs = WallConfigs { bridge: [bridge; 2], ..WallConfigs::one(&config) };
            let mid = self.middles[m];
            let j = WallJob { overrides: &overrides, ..WallJob::new(configs, seam_of(c, mid), mid) };
            l.sort_and_print(&f.walls, &j);
        }
        if !f.polygons.is_empty() {
            l.travel(f.polygons.0[0][0]);
            l.rings(&f.polygons, &config, &Rings { overrides: &overrides, ..Rings::default() });
        }
        if sorted {
            let o = Lines {
                wipe: if straight(kind) { c.infill_wipe_dist } else { 0 },
                fan,
                overrides: &overrides,
                ..Lines::new(fill_of(kind))
            };
            let next = (distance as f64 * 1.1) as C;
            let direction = angle * TAU / 360.0;
            l.lines_monotonic(area, &f.lines, &config, direction, next, (w as f64 * 0.8) as C, interlaced, &o);
        } else {
            // Not the pattern that is used here, but that of most skin
            let kind = if first { c.top_bottom_pattern_0.as_str() } else { c.top_bottom_pattern.as_str() };
            let near = if matches!(kind, "lines" | "zigzag") { away_from_seams(area, angle, l.at()) } else { None };
            let o = Lines {
                wipe: if straight(kind) { c.infill_wipe_dist } else { 0 },
                near,
                fan,
                overrides: &overrides,
                ..Lines::new(fill_of(kind))
            };
            l.lines(&f.lines, &config, &o);
        }
        true
    }

    /// `processIroning` and `TopSurface::ironing`
    fn iron(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, layer: &Layer) {
        let c = self.of(m);
        let top = || self.layers[m].iter().rposition(|l| l.filled) == Some(i);
        if !c.ironing_enabled || (c.ironing_only_highest_layer && !top()) {
            return;
        }
        l.set_inside(true);
        self.iron_top(l, m, i, layer);
        l.set_inside(false);
    }
    fn iron_top(&self, l: &mut LayerPlan<'a>, m: usize, i: usize, layer: &Layer) {
        let c = self.of(m);
        if layer.top.is_empty() {
            return;
        }
        dump::section(6);
        let kind = c.ironing_pattern.as_str();
        let config = l.configs.models[m].ironing;
        let angles =
            skin_angles(if c.roofing_layer_count.min(c.top_layers) > 0 { &c.roofing_angles } else { &c.skin_angles });
        let angle = degrees(angles[i % angles.len()] + 90.0);
        let mut inset = -c.ironing_inset;
        let w = config.width as f64;
        if kind == "zigzag" {
            let scale = c.layer_height as f64 / c.infill_sparse_thickness as f64;
            inset = (inset as f64 + scale * w / 2.0) as C;
            inset = (inset as f64 - c.ironing_flow * w / 2.0) as C;
        } else if kind == "concentric" {
            inset += c.ironing_line_spacing - config.width / 2;
            inset = (inset as f64 - c.ironing_flow * w / 2.0) as C;
        }
        let area = layer.top.offset(inset);
        let f = Infill {
            kind,
            zigzag: kind == "zigzag",
            width: config.width,
            distance: c.ironing_line_spacing,
            angle,
            z: l.z - 10,
            simplify: c.simplify(),
            skip_stitching: c.ironing_monotonic,
            ..Default::default()
        }
        .generate(&area, &c.walls(false), &Shape::new(), 0);
        if !f.polygons.is_empty() {
            l.travel(f.polygons.0[0][0]);
            l.rings(&f.polygons, &config, &Rings::default());
        }
        if !f.lines.is_empty() {
            if matches!(kind, "lines" | "zigzag") {
                let b = area.bounds();
                let t = Turn::new(degrees(-angle + 90.0));
                if let Some(p) = ends_of(&area, &b, &t, l.at()) {
                    l.travel(p);
                }
            }
            if c.ironing_monotonic {
                let next = (c.ironing_line_spacing as f64 * 1.1) as C;
                let o = Lines::new(Fill::PolyLines);
                l.lines_monotonic(&Shape::new(), &f.lines, &config, angle * TAU / 360.0, next, 0, false, &o);
            } else {
                l.lines(&f.lines, &config, &Lines::new(Fill::PolyLines));
            }
        }
        if !f.walls.is_empty() {
            let j = self.support_job(l, &config);
            l.sort_and_print(&f.walls, &j);
        }
        dump::section(1);
    }

    /// `processRaft`, from the bed up
    pub fn raft(&self) -> Vec<LayerPlan<'a>> {
        let (cs, by) = (self.cs, &self.cs.all.by);
        let Some(raft) = Raft::of(cs) else { return vec![] };
        let nozzles = [by.raft_base, by.raft_middle, by.raft_top];
        let mut current = by.raft_base;
        let total = raft.layers();
        let mut out: Vec<LayerPlan> = vec![];
        let mut z = 0;
        let mut last: Option<Pt> = None;
        for n in 0..1 + raft.middle + raft.top {
            let number = n - total;
            dump::at(0, 5);
            let part = if n == 0 {
                0
            } else if n <= raft.middle {
                1
            } else {
                2
            };
            let nozzle = nozzles[part];
            let c = &cs.nozzles[nozzle];
            let ws = c.walls(false);
            let (height, spacing, walls, overlap) = [
                (
                    c.raft_base_thickness,
                    c.raft_base_line_spacing,
                    c.raft_base_wall_count,
                    c.raft_base_infill_overlap_mm,
                ),
                (
                    c.raft_interface_thickness,
                    c.raft_interface_line_spacing,
                    c.raft_interface_wall_count,
                    c.raft_interface_infill_overlap_mm,
                ),
                (
                    c.raft_surface_thickness,
                    c.raft_surface_line_spacing,
                    c.raft_surface_wall_count,
                    c.raft_surface_infill_overlap_mm,
                ),
            ][part];
            if n == 1 {
                z += cs.nozzles[by.raft_middle].raft_interface_z_offset;
            }
            if n == raft.middle + 1 {
                z += cs.nozzles[by.raft_middle].raft_surface_z_offset;
            }
            z += height;
            let width = [c.raft_base_line_width, c.raft_interface_line_width, c.raft_surface_line_width][part];
            let mut l = self.plan(current, number, z, height, [spacing.max(width), width, c.travel_avoid_distance]);
            l.set_inside(true);
            if part > 0 {
                // `startRaftLayer`
                self.tool(&mut l, current, number, true);
                if current != nozzle {
                    self.tool(&mut l, nozzle, number, true);
                    current = nozzle;
                }
            }
            let config = l.configs.raft[part];
            let mut area = self.around.raft[part].clone();
            let odd = match part {
                0 => (raft.top + raft.middle) % 2,
                1 => (raft.top + raft.middle - n) % 2,
                _ => (raft.top - (n - raft.middle)) % 2,
            } != 0;
            if part > 0 {
                // Even for the top the width of the middle
                area = area.offset(-(l.configs.raft[1].width / 2)).simplify(&cs.nozzles[by.raft_middle].simplify());
            }
            let angle = if odd { 45.0 } else { 135.0 };
            let monotonic = part == 2 && n == raft.middle + raft.top && c.raft_surface_monotonic;
            let p = Infill {
                kind: if part == 0 { "lines" } else { "zigzag" },
                zigzag: part > 0,
                width: config.width,
                distance: spacing,
                overlap,
                angle,
                z,
                simplify: c.simplify(),
                walls: walls * config.width,
                skip_stitching: monotonic,
                endpieces: true,
                ..Default::default()
            };
            // The tower stands in it.
            let mut areas = vec![(area, spacing)];
            if let Some(t) = self.tower {
                let own = Shape(vec![t.printed(number).clone()]);
                let area = std::mem::take(&mut areas[0].0);
                if part == 0 && c.prime_tower_raft_base_line_spacing == spacing {
                    areas[0].0 = area.union(&own);
                } else {
                    areas[0].0 = area.difference(&own);
                    if part == 0 {
                        areas.push((own, c.prime_tower_raft_base_line_spacing));
                    }
                }
            }
            if part == 2 {
                areas = areas[0].0.parts(false).into_iter().map(|a| (a, spacing)).collect();
            }
            for (area, distance) in areas {
                let p = Infill { distance, ..p.clone() };
                let mut f = p.generate(&area, &ws, &Shape::new(), 0);
                if part < 2 {
                    connect(&mut f.polygons, &mut f.shut, &mut f.walls, config.width);
                }
                l.c = c;
                if !f.walls.is_empty() {
                    let j = self.support_job(&l, &config);
                    l.sort_and_print(&f.walls, &j);
                }
                if monotonic {
                    let o = Lines::new(Fill::PolyLines);
                    l.lines_monotonic(&area, &f.lines, &config, angle * TAU / 360.0, spacing, 0, false, &o);
                    continue;
                }
                l.lines(&f.lines, &config, &Lines { near: last, ..Lines::new(Fill::Lines) });
                last = Some(l.at());
                l.c = &cs.all;
                l.rings(&f.polygons, &config, &Rings { near: last, ..Rings::default() });
                l.c = c;
                last = Some(l.at());
            }
            // `endRaftLayer`
            l.c = l.tool();
            self.tool(&mut l, current, number, part > 0);
            for u in self.tools.of(number) {
                if part == 0 || !l.primed[u.nozzle] && u.prime != Prime::No {
                    self.tool(&mut l, u.nozzle, number, part > 0);
                    current = u.nozzle;
                }
            }
            if part == 1 {
                last = Some(l.at());
            }
            out.push(l);
        }
        out
    }

    /// Lines on the belt beside the part, a strip on each layer
    fn belt_brim(&self, l: &mut LayerPlan<'a>, i: usize) {
        let c = l.tool();
        let (Some(belt), "brim") = (self.belt, c.adhesion_type.as_str()) else { return };
        let config = l.configs.skirt[l.nozzle];
        let w = config.width;
        let reach = (c.brim_line_count * w).max(0);
        if reach == 0 || self.heights.step == 0 {
            return;
        }
        let along = |h: C| (h as f64 / belt.angle.sin()) as C;
        let ahead = (reach / along(self.heights.step).max(1)) as usize;
        // Where the part touches the belt, on this layer and those within reach
        let touch = |i: usize| -> Vec<(C, C)> {
            let Some(o) = self.outlines.get(i).filter(|o| !o.is_empty()) else { return vec![] };
            let z = self.heights.top(i);
            let y = belt.line(z) + belt.strip(self.heights.thickness(i)) / 2 + 10;
            let l = vec![pt(-REACH, y), pt(REACH, y)];
            o.clip_lines(&[l]).iter().map(|l| (l[0].x.min(l[1].x) as C, l[0].x.max(l[1].x) as C)).collect()
        };
        let mut spans: Vec<(C, C)> = vec![];
        for k in i.saturating_sub(ahead)..=i + ahead {
            let gone = k.abs_diff(i) as C * along(self.heights.step);
            let side = (((reach * reach - gone * gone).max(0)) as f64).sqrt() as C;
            spans.extend(touch(k).into_iter().map(|(a, b)| (a - side, b + side)));
        }
        spans.sort_unstable();
        let mut merged: Vec<(C, C)> = vec![];
        for s in spans {
            match merged.last_mut() {
                Some(m) if s.0 <= m.1 => m.1 = m.1.max(s.1),
                _ => merged.push(s),
            }
        }
        let y = belt.line(l.z) + w / 2;
        let own = self.outlines.get(i).cloned().unwrap_or_default().offset(c.brim_gap.max(0) + w / 2);
        let lines = merged.iter().map(|m| vec![pt(m.0, y), pt(m.1, y)]).collect();
        let lines: Vec<Poly> = own.cut_away(lines).into_iter().filter(|l| length(l, false) > w).collect();
        l.lines(&lines, &config, &Lines::new(Fill::Lines));
    }
}

/// Added to the numbers of layers on a belt, none of which lies on it as a whole
pub const BELT: C = 1 << 40;

/// `getSeamAvoidingLocation`
fn away_from_seams(area: &Shape, angle: f64, from: Pt) -> Option<Pt> {
    let turn = Turn::new(((-(angle as i32) + 90) % 360) as f64);
    ends_of(area, &area.bounds(), &turn, from)
}
/// The corner closest to `from` of the two that are the furthest along and against a direction
fn ends_of(area: &Shape, b: &Box2, t: &Turn, from: Pt) -> Option<Pt> {
    let mid = b.middle();
    let far = t.apply(pt(0, dist(b.max, mid) * 100));
    let (x, y) = (far.x as C, far.y as C);
    let p = nearest(V { x: mid.x as C + x, y: mid.y as C + y }, area)?;
    let q = nearest(V { x: mid.x as C - x, y: mid.y as C - y }, area)?;
    Some(if dist2(p, from) < dist2(q, from) { p } else { q })
}
