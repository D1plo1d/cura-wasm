//! Turns areas into an ordered list of moves for each layer: CuraEngine's `FffGcodeWriter`,
//! `LayerPlan` and `InsetOrderOptimizer`. Layers do not depend on each other here, so they are
//! planned in parallel.

use crate::arachne::Line;
use crate::areas::*;
use crate::cfg::Cfg;
use crate::geo::*;
use crate::infill::{self, Fill, Pattern};
use crate::route::*;
use crate::walls;
use smallvec::SmallVec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Feature {
    OuterWall = 1,
    InnerWall = 2,
    Skin = 3,
    Support = 4,
    SkirtBrim = 5,
    Infill = 6,
    SupportInfill = 7,
    Travel = 8,
    Retracted = 9,
    SupportInterface = 10,
}

impl Feature {
    pub fn name(self) -> &'static str {
        match self {
            Feature::OuterWall => "WALL-OUTER",
            Feature::InnerWall => "WALL-INNER",
            Feature::Skin => "SKIN",
            Feature::Support | Feature::SupportInfill => "SUPPORT",
            Feature::SkirtBrim => "SKIRT",
            Feature::Infill => "FILL",
            Feature::SupportInterface => "SUPPORT-INTERFACE",
            Feature::Travel | Feature::Retracted => "TRAVEL",
        }
    }
}

/// How one kind of line is printed.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub feature: Feature,
    pub width: C,
    pub flow: f64,
    pub speed: f64,
    pub accel: f64,
    pub jerk: f64,
    pub bridge: bool,
    pub height: C,
    /// Percent, or negative for the layer's own
    pub fan: f32,
}

impl Style {
    /// Plastic per length, in cubic millimetres per millimetre
    pub fn volume(&self) -> f64 {
        self.width as f64 * self.height as f64 / 1e6 * self.flow
    }
}

/// The styles of a layer, by number
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum S {
    Travel,
    Wall0,
    WallX,
    Skin,
    Roofing,
    Infill,
    Support,
    SupportRoof,
    SupportBottom,
    Skirt,
    Ironing,
    Bridge0,
    BridgeX,
    BridgeSkin,
    BridgeSkin2,
    BridgeSkin3,
    RaftBase,
    RaftInterface,
    RaftSurface,
}
const STYLES: usize = 19;

/// Moves in a row that are made the same way.
#[derive(Clone, Copy, Debug)]
pub struct Path {
    pub style: S,
    pub flow: f32,
    /// Of the style's width
    pub width: f32,
    /// Of the style's speed
    pub speed: f32,
    pub fan: f32,
    pub retract: bool,
    pub hop: bool,
    /// Up to the next layer while going
    pub spiral: bool,
    pub from: u32,
    pub to: u32,
}

pub struct LayerPlan {
    pub number: i32,
    pub z: C,
    pub height: C,
    pub styles: [Style; STYLES],
    pub paths: Vec<Path>,
    pub points: Vec<Pt>,
    pub fan: f64,
    /// Seconds to wait at the end so that the layer can cool
    pub wait: f64,
    pub slowed: bool,
    first_inside: bool,
}

pub struct Job<'a> {
    pub cfg: &'a Cfg,
    pub layers: &'a [Vec<Layer>],
    pub outlines: &'a [Shape],
    pub support: &'a [SupportLayer],
    pub centers: &'a [Pt],
    pub heights: Heights,
    pub belt: Option<Belt>,
    /// Added under the model by a raft
    pub lift: C,
    pub on_raft: bool,
}

/// One layer while it is being planned
struct Planner<'a> {
    j: &'a Job<'a>,
    i: usize,
    p: LayerPlan,
    last: Option<Pt>,
    start: Pt,
    split: bool,
    inside: bool,
    was_inside: bool,
    comb: Option<Comb>,
    bridge_mask: Shape,
    /// Where walls hang over, by how much, and how fast to print them there: the steepest first
    overhangs: Vec<(Shape, f32)>,
    /// Below this the lines lie on the belt.
    belt_line: Option<i32>,
}

struct Comb {
    minimum: Vec<Region>,
    preferred: Region,
    outside: Option<Region>,
}

impl Comb {
    fn part(&self, p: Pt) -> Option<usize> {
        self.minimum.iter().position(|r| r.shape.inside(p))
    }
}

fn blend(first: f64, normal: f64, layer: usize, layers: i64) -> f64 {
    if (layer as i64) < layers {
        let l = layers as f64;
        first * (l - layer as f64) / l + normal * layer as f64 / l
    } else {
        normal
    }
}

pub fn styles(c: &Cfg, i: usize, height: C) -> [Style; STYLES] {
    let belt = c.belt.is_some();
    let first = i == 0 && !belt;
    let base = Style {
        feature: Feature::Travel,
        width: 0,
        flow: 0.0,
        speed: c.speed_travel,
        accel: c.acceleration_travel,
        jerk: c.jerk_travel,
        bridge: false,
        height,
        fan: -1.0,
    };
    let slow = if belt { 0 } else { c.speed_slowdown_layers };
    let make = |feature, width: C, flow: f64, speed: f64, accel: f64, jerk: f64| Style {
        feature,
        width: c.first_width(width, i),
        flow: flow * if first { c.material_flow_layer_0 } else { 1.0 },
        speed: blend(c.speed_print_layer_0, speed, i, slow).max(0.1),
        accel: if first { c.acceleration_print_layer_0 } else { accel },
        jerk: if first { c.jerk_print_layer_0 } else { jerk },
        ..base
    };
    // Walls and skins have a first layer's flow of their own.
    let own = |flow: f64, layer_0: f64| if first { flow * layer_0 / c.material_flow_layer_0.max(0.01) } else { flow };
    let mut s = [base; STYLES];
    s[S::Travel as usize].speed = blend(c.speed_travel_layer_0, c.speed_travel, i, slow).max(1.0);
    if first {
        s[S::Travel as usize].accel = c.acceleration_travel_layer_0;
        s[S::Travel as usize].jerk = c.jerk_travel_layer_0;
    }
    let mut set = |k: S, v: Style| s[k as usize] = v;
    use Feature::*;
    let (w0, wx) = (c.wall_line_width_0, c.wall_line_width_x);
    set(
        S::Wall0,
        make(
            OuterWall,
            w0,
            own(c.wall_0_material_flow, c.wall_0_material_flow_layer_0),
            c.speed_wall_0,
            c.acceleration_wall_0,
            c.jerk_wall_0,
        ),
    );
    set(
        S::WallX,
        make(
            InnerWall,
            wx,
            own(c.wall_x_material_flow, c.wall_x_material_flow_layer_0),
            c.speed_wall_x,
            c.acceleration_wall_x,
            c.jerk_wall_x,
        ),
    );
    let (st, at, jt) = (c.speed_topbottom, c.acceleration_topbottom, c.jerk_topbottom);
    set(S::Skin, make(Skin, c.skin_line_width, own(c.skin_material_flow, c.skin_material_flow_layer_0), st, at, jt));
    set(
        S::Roofing,
        make(
            Skin,
            c.roofing_line_width,
            c.roofing_material_flow,
            c.speed_roofing,
            c.acceleration_roofing,
            c.jerk_roofing,
        ),
    );
    set(
        S::Infill,
        make(Infill, c.infill_line_width, c.infill_material_flow, c.speed_infill, c.acceleration_infill, c.jerk_infill),
    );
    set(
        S::Support,
        make(
            SupportInfill,
            c.support_line_width,
            c.support_material_flow,
            c.speed_support_infill,
            c.acceleration_support_infill,
            c.jerk_support_infill,
        ),
    );
    set(
        S::SupportRoof,
        make(
            SupportInterface,
            c.support_roof_line_width,
            c.support_roof_material_flow,
            c.speed_support_roof,
            c.acceleration_support_roof,
            c.jerk_support_roof,
        ),
    );
    set(
        S::SupportBottom,
        make(
            SupportInterface,
            c.support_bottom_line_width,
            c.support_bottom_material_flow,
            c.speed_support_bottom,
            c.acceleration_support_bottom,
            c.jerk_support_bottom,
        ),
    );
    set(
        S::Skirt,
        Style {
            speed: c.skirt_brim_speed.max(0.1),
            accel: c.acceleration_skirt_brim,
            jerk: c.jerk_skirt_brim,
            ..make(SkirtBrim, c.skirt_brim_line_width, c.skirt_brim_material_flow, 1.0, 0.0, 0.0)
        },
    );
    set(
        S::Ironing,
        make(Skin, c.ironing_line_spacing, c.ironing_flow, c.speed_ironing, c.acceleration_ironing, c.jerk_ironing),
    );
    let bridge = |f, w, flow: f64, speed: f64, a, j, fan: f64| Style {
        bridge: true,
        fan: (fan * 100.0) as f32,
        speed: speed.max(0.1),
        ..make(f, w, flow, 1.0, a, j)
    };
    let (bf, bs, fan) = (c.bridge_wall_material_flow, c.bridge_wall_speed, c.bridge_fan_speed);
    set(S::Bridge0, bridge(OuterWall, w0, bf, bs, c.acceleration_wall_0, c.jerk_wall_0, fan));
    set(S::BridgeX, bridge(InnerWall, wx, bf, bs, c.acceleration_wall_x, c.jerk_wall_x, fan));
    let sw = c.skin_line_width;
    set(S::BridgeSkin, bridge(Skin, sw, c.bridge_skin_material_flow, c.bridge_skin_speed, at, jt, fan));
    set(
        S::BridgeSkin2,
        bridge(Skin, sw, c.bridge_skin_material_flow_2, c.bridge_skin_speed_2, at, jt, c.bridge_fan_speed_2),
    );
    set(
        S::BridgeSkin3,
        bridge(Skin, sw, c.bridge_skin_material_flow_3, c.bridge_skin_speed_3, at, jt, c.bridge_fan_speed_3),
    );
    let raft = |w, flow, speed: f64| Style {
        width: w,
        flow,
        speed: speed.max(0.1),
        ..make(SkirtBrim, w, 1.0, 1.0, c.acceleration_print_layer_0, c.jerk_print_layer_0)
    };
    set(S::RaftBase, raft(c.raft_base_line_width, c.raft_base_flow, c.raft_base_speed));
    set(S::RaftInterface, raft(c.raft_interface_line_width, c.raft_interface_flow, c.raft_interface_speed));
    set(S::RaftSurface, raft(c.raft_surface_line_width, c.raft_surface_flow, c.raft_surface_speed));
    s
}

impl<'a> Planner<'a> {
    fn new(j: &'a Job<'a>, i: usize, number: i32, z: C, height: C) -> Planner<'a> {
        let c = j.cfg;
        let mut start = pt(c.layer_start_x, c.layer_start_y);
        if !c.machine_center_is_zero && j.belt.is_none() {
            start = pt(c.layer_start_x - c.machine_width / 2, c.layer_start_y - c.machine_depth / 2);
        }
        let belt_line = j.belt.map(|b| (b.line(z) + b.strip(height)) as i32);
        if let Some(l) = belt_line {
            // Begin at the belt, where the first strip of plastic has to stick.
            start = Pt { x: 0, y: l };
        }
        Planner {
            j,
            i,
            p: LayerPlan {
                number,
                z,
                height,
                styles: styles(c, i, height),
                paths: vec![],
                points: vec![],
                fan: 0.0,
                wait: 0.0,
                slowed: false,
                first_inside: false,
            },
            last: None,
            start,
            split: true,
            inside: false,
            was_inside: false,
            comb: None,
            bridge_mask: Shape::new(),
            overhangs: vec![],
            belt_line,
        }
    }

    fn at(&self) -> Pt {
        self.last.unwrap_or(self.start)
    }

    fn push(&mut self, p: Pt, style: S, flow: f32, width: f32, speed: f32, fan: f32) {
        let new = match self.p.paths.last() {
            Some(l) => {
                self.split
                    || l.style != style
                    || l.flow != flow
                    || l.width != width
                    || l.speed != speed
                    || l.fan != fan
                    || l.spiral
            }
            None => true,
        };
        if new {
            let from = self.p.points.len() as u32;
            self.p.paths.push(Path {
                style,
                flow,
                width,
                speed,
                fan,
                retract: false,
                hop: false,
                spiral: false,
                from,
                to: from,
            });
            self.split = false;
        }
        self.p.points.push(p);
        self.p.paths.last_mut().unwrap().to += 1;
        self.last = Some(p);
    }

    /// Prints a straight line to `p`.
    fn line(&mut self, p: Pt, style: S, flow: f32, width: f32, speed: f32, fan: f32) {
        if let (Some(l), Some(a)) = (self.belt_line, self.last) {
            let st = &self.p.styles[style as usize];
            if a.y <= l && p.y <= l && flow > 0.0 {
                // What lies on the belt is a first layer: slow, and with the plastic that asks for.
                let slow = (self.j.cfg.speed_print_layer_0 / st.speed).min(1.0) as f32;
                let more = self.j.cfg.material_flow_layer_0 as f32;
                let fan = (self.j.cfg.cool_fan_speed_0 * 100.0) as f32;
                self.push(p, style, flow * more, width, speed.min(slow), fan);
                return;
            }
        }
        self.push(p, style, flow, width, speed, fan);
    }

    /// `LayerPlan::addTravel`
    fn travel(&mut self, p: Pt) {
        let c = self.j.cfg;
        let from = self.last;
        self.split = true;
        let start = self.p.points.len();
        let mut retract = false;
        let mut hop = false;
        match from {
            None => {
                self.p.first_inside = self.inside;
                // The way here belongs to the end of the layer before.
            }
            Some(a) => {
                if dist2(a, p) < 100 && self.p.paths.last().is_some_and(|l| l.style != S::Travel) {
                    self.was_inside = self.inside;
                    self.split = true;
                    return;
                }
                let far = dist2(a, p) > c.retraction_min_travel * c.retraction_min_travel;
                match self.comb_to(a, p) {
                    Some(way) => {
                        let mut prev = a;
                        let mut total = 0;
                        for q in way {
                            let r = c.meshfix_maximum_travel_resolution;
                            if dist2(prev, q) > r * r {
                                self.p.points.push(q);
                                total += dist(prev, q);
                                prev = q;
                            }
                        }
                        total += dist(prev, p);
                        let max = c.retraction_combing_max_distance;
                        retract = far && max > 0 && total > max;
                    }
                    None => {
                        retract = far;
                        hop = far && c.retraction_hop_enabled;
                    }
                }
            }
        }
        self.p.points.push(p);
        self.p.paths.push(Path {
            style: S::Travel,
            flow: 0.0,
            width: 1.0,
            speed: 1.0,
            fan: -1.0,
            retract: retract && c.retraction_enable,
            hop: hop && c.retraction_enable,
            spiral: false,
            from: start as u32,
            to: self.p.points.len() as u32,
        });
        self.last = Some(p);
        self.was_inside = self.inside;
    }

    fn comb_to(&mut self, a: Pt, b: Pt) -> Option<Vec<Pt>> {
        let c = self.j.cfg;
        let near = (c.machine_nozzle_tip_outer_diameter / 2 * 2).max(100);
        if dist2(a, b) < near * near {
            return (c.retraction_combing != "off").then(Vec::new);
        }
        if c.retraction_combing == "off" {
            return None;
        }
        if self.comb.is_none() {
            self.comb = Some(self.make_comb());
        }
        let comb = self.comb.as_ref().unwrap();
        // The ends usually lie on a wall, just outside of where combing is allowed.
        let max = c.machine_nozzle_size / 2 + c.wall_line_width_0 + 200;
        let enter = |p: Pt| -> Option<(usize, Pt)> {
            if let Some(i) = comb.part(p) {
                return Some((i, p));
            }
            comb.minimum.iter().enumerate().find_map(|(i, r)| {
                let q = r.move_inside(p, max, 20)?;
                r.shape.inside(q).then_some((i, q))
            })
        };
        let inside = if self.was_inside && self.inside { enter(a).zip(enter(b)) } else { None };
        if let Some(((i, pa), (k, pb))) = inside {
            if i == k {
                let r = &comb.minimum[i];
                let r = if comb.preferred.shape.inside(pa) && comb.preferred.shape.inside(pb) {
                    let way = comb.preferred.route(pa, pb, true)?;
                    // Its parts may be apart even where the part itself is whole.
                    let mut all = vec![pa];
                    all.extend(way);
                    all.push(pb);
                    if all.windows(2).all(|w| !comb.preferred.blocks(w[0], w[1])) {
                        all.retain(|q| *q != a && *q != b);
                        return Some(all);
                    }
                    r
                } else {
                    r
                };
                let mut all = vec![pa];
                all.extend(r.route(pa, pb, true)?);
                all.push(pb);
                all.retain(|q| *q != a && *q != b);
                return Some(all);
            }
        }
        // Through the air, but not through other parts if they are to be avoided.
        if let Some(o) = &comb.outside {
            let out = |p: Pt| {
                if o.shape.inside(p) {
                    o.move_inside(p, 10_000, -20)
                } else {
                    Some(p)
                }
            };
            if let Some((pa, pb)) = out(a).zip(out(b)) {
                if dist(pa, a) + dist(pb, b) < dist(a, b) {
                    if let Some(way) = o.route(pa, pb, false) {
                        let mut all = vec![pa];
                        all.extend(way);
                        all.push(pb);
                        all.retain(|q| *q != a && *q != b);
                        self.p.points.extend(all);
                    }
                }
            }
        }
        None
    }

    fn make_comb(&self) -> Comb {
        let c = self.j.cfg;
        let near = c.machine_nozzle_size / 2 + c.wall_line_width_0 / 2 + 10;
        let far = c.retraction_combing_avoid_distance + c.wall_line_width_0 / 2 + 10;
        let make = |d: C| {
            let mut all = Shape::new();
            for part in self.j.layers.iter().filter_map(|m| m.get(self.i)).flat_map(|l| &l.parts) {
                let b = if c.retraction_combing == "infill" {
                    part.infill.clone()
                } else {
                    let b = part.outline.offset(-d);
                    match c.retraction_combing.as_str() {
                        "noskin" => b.difference(&part.inner.difference(&part.infill)),
                        "no_outer_surfaces" => {
                            let mut b = b;
                            for m in self.j.layers {
                                if let Some(l) = m.get(self.i) {
                                    b = b.difference(&l.top).difference(&l.bottom);
                                }
                            }
                            b
                        }
                        _ => b,
                    }
                };
                all.push_all(&b);
            }
            all
        };
        let outside = c.travel_avoid_other_parts.then(|| {
            let mut o = self.j.outlines.get(self.i).cloned().unwrap_or_default();
            if c.travel_avoid_supports {
                if let Some(s) = self.j.support.get(self.i) {
                    o.push_all(&s.outlines());
                }
            }
            Region::new(o.offset(c.travel_avoid_distance.max(100)))
        });
        Comb {
            minimum: make(near).parts(true).into_iter().map(Region::new).collect(),
            preferred: Region::new(make(far)),
            outside,
        }
    }

    // Lines and loops

    fn lines(&mut self, lines: &[Poly], order: &[(usize, bool)], style: S, wipe: C, fan: f32) {
        let w = self.p.styles[style as usize].width;
        for (k, &(i, back)) in order.iter().enumerate() {
            let l = &lines[i];
            let n = l.len();
            let at = |k: usize| if back { l[n - 1 - k] } else { l[k] };
            if self.last.is_some_and(|a| dist2(a, at(0)) < w * w / 4) {
                // So close that lifting off is not worth it
                let p = at(0);
                self.push(p, style, 0.0, 1.0, 1.0, fan);
            } else {
                self.travel(at(0));
            }
            for k in 1..n {
                if dist2(at(k), at(k - 1)) >= 25 {
                    self.line(at(k), style, 1.0, 1.0, 1.0, fan);
                }
            }
            if wipe > 0 && length(l, false) > w * 2 {
                let end = at(n - 1);
                let next = order.get(k + 1).map(|&(i, b)| if b { *lines[i].last().unwrap() } else { lines[i][0] });
                if next.is_none_or(|q| dist2(q, end) > 4 * w * w) {
                    let v = sub(end, at(n - 2)).normal(wipe);
                    self.push(add(end, v), style, 0.0, 1.0, 1.0, fan);
                }
            }
        }
    }

    fn loops(&mut self, loops: &[Poly], style: S, fan: f32) {
        let mut left: Vec<&Poly> = loops.iter().filter(|p| p.len() > 1).collect();
        while !left.is_empty() {
            let from = self.at();
            let (i, k, _) = left
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let (k, d) = p.iter().enumerate().map(|(k, q)| (k, dist2(*q, from))).min_by_key(|x| x.1).unwrap();
                    (i, k, d)
                })
                .min_by_key(|x| x.2)
                .unwrap();
            let p = left.swap_remove(i);
            self.travel(p[k]);
            for s in 1..=p.len() {
                self.line(p[(k + s) % p.len()], style, 1.0, 1.0, 1.0, fan);
            }
        }
    }

    /// Where a loop starts, so that the seams end up where the user wants them. May add a point.
    fn seam(&self, l: &mut Line, center: Pt) -> usize {
        let c = self.j.cfg;
        let n = l.j.len() - 1;
        let target = match c.z_seam_type.as_str() {
            "sharpest_corner" => return self.corner(l),
            "random" => {
                // The same every time, but without a pattern
                let mut h = (self.i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (l.j[0].p.x as u64) << 7;
                h = (h ^ h >> 31).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                return (h >> 33) as usize % n;
            }
            "back" => {
                let mut p = if c.z_seam_relative || c.machine_center_is_zero || self.j.belt.is_some() {
                    pt(c.z_seam_x, c.z_seam_y)
                } else {
                    pt(c.z_seam_x - c.machine_width / 2, c.z_seam_y - c.machine_depth / 2)
                };
                if self.j.belt.is_some() {
                    p = pt(center.x as C, center.y as C + 1_000_000);
                } else if c.z_seam_relative {
                    p = add(center, sub(p, pt(0, 0)));
                }
                Some(add(center, V { x: sub(p, center).x * 10, y: sub(p, center).y * 10 }))
            }
            _ => None,
        };
        let from = target.unwrap_or(self.at());
        let mut best = (C::MAX, 0, l.j[0].p);
        if target.is_some() {
            // Where the way from the middle of the model to the seam's direction leaves the loop
            let ray = sub(from, center);
            for i in 0..n {
                let (a, b) = (l.j[i].p, l.j[i + 1].p);
                let ab = sub(b, a);
                let d = ray.x as f64 * ab.y as f64 - ray.y as f64 * ab.x as f64;
                if d == 0.0 {
                    continue;
                }
                let ca = sub(a, center);
                let t = (ca.x as f64 * ab.y as f64 - ca.y as f64 * ab.x as f64) / d;
                let u = (ca.x as f64 * ray.y as f64 - ca.y as f64 * ray.x as f64) / d;
                if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                    let p = add(a, V { x: (ab.x as f64 * u) as C, y: (ab.y as f64 * u) as C });
                    let g = dist2(p, from);
                    if g < best.0 {
                        best = (g, i, p);
                    }
                }
            }
        }
        if best.0 == C::MAX {
            for i in 0..n {
                let p = closest_on_segment(from, l.j[i].p, l.j[i + 1].p);
                let g = dist2(p, from);
                if g < best.0 {
                    best = (g, i, p);
                }
            }
        }
        let (_, i, p) = best;
        let (a, b) = (l.j[i], l.j[i + 1]);
        if dist2(p, a.p) <= 25 {
            return i;
        }
        if dist2(p, b.p) <= 25 {
            return (i + 1) % n;
        }
        if c.z_seam_on_vertex {
            return if dist2(p, a.p) < dist2(p, b.p) { i } else { (i + 1) % n };
        }
        let t = dist(a.p, p) as f64 / dist(a.p, b.p).max(1) as f64;
        let w = (a.w as f64 + (b.w - a.w) as f64 * t) as i32;
        l.j.insert(i + 1, crate::arachne::Junction { p, w, inset: a.inset });
        i + 1
    }

    fn corner(&self, l: &Line) -> usize {
        let pref = self.j.cfg.z_seam_corner.as_str();
        let n = l.j.len() - 1;
        let b = Box2::of(l.j.iter().map(|j| &j.p));
        let around = |i: usize, step: isize| {
            // The direction over a whole line's width, not just to the next point
            let p = l.j[i].p;
            let mut k = i as isize;
            for _ in 0..n {
                k = (k + step).rem_euclid(n as isize);
                if dist2(l.j[k as usize].p, p) > 400 * 400 {
                    break;
                }
            }
            l.j[k as usize].p
        };
        (0..n)
            .map(|i| {
                let p = l.j[i].p;
                let (u, v) = (sub(p, around(i, -1)), sub(around(i, 1), p));
                let turn = (u.cross(v) as f64).atan2(u.dot(v) as f64) / std::f64::consts::PI;
                let s = match pref {
                    "z_seam_corner_inner" => (-turn).max(0.0),
                    "z_seam_corner_outer" => turn.max(0.0),
                    "z_seam_corner_any" => turn.abs(),
                    "z_seam_corner_none" => 0.0,
                    _ => {
                        if turn < 0.0 {
                            -turn * 2.0
                        } else {
                            turn
                        }
                    }
                };
                // Among equals, the one furthest back
                let back = sub(p, b.min);
                let back = back.y as f64 + back.x as f64 * 0.01;
                (i, (s * 20.0).round() + back / 1e6)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |b| b.0)
    }

    fn walls(&mut self, insets: &[Vec<Line>], styles: (S, S), bridges: (S, S), center: Pt, wipe: C, fan: f32) {
        let c = self.j.cfg;
        let mut lines: Vec<Line> = insets.iter().flatten().filter(|l| l.j.len() > 1).cloned().collect();
        if lines.is_empty() {
            return;
        }
        let outside_in =
            (if self.i == 0 { &c.initial_layer_inset_direction } else { &c.inset_direction }) == "outside_in";
        let order =
            if c.optimize_wall_printing_order { by_region(&lines, outside_in) } else { by_inset(&lines, outside_in) };
        let n = lines.len();
        let mut wait = vec![0u32; n];
        let mut after: Vec<SmallVec<[u32; 4]>> = vec![Default::default(); n];
        for (a, b) in order {
            wait[b as usize] += 1;
            after[a as usize].push(b);
        }
        // The seam decides where to start, except when it is to be as close as possible.
        let fixed = !matches!(c.z_seam_type.as_str(), "shortest");
        let mut seams: Vec<Option<usize>> =
            lines.iter_mut().map(|l| (l.closed && fixed).then(|| self.seam(l, center))).collect();
        let bounds: Vec<Box2> = lines.iter().map(|l| Box2::of(l.j.iter().map(|j| &j.p))).collect();
        let mut ready: Vec<usize> = (0..n).filter(|&i| wait[i] == 0).collect();
        // Seeing one wall group through before going on to the next saves travel.
        let mut chosen: Option<usize> = None;
        while !ready.is_empty() {
            let from = self.at();
            let gap = |i: usize| -> C {
                let l = &lines[i];
                match seams[i] {
                    Some(s) => dist2(from, l.j[s].p),
                    None if l.closed => {
                        let b = &bounds[i];
                        let x = (b.min.x - from.x).max(from.x - b.max.x).max(0) as C;
                        let y = (b.min.y - from.y).max(from.y - b.max.y).max(0) as C;
                        let far = x * x + y * y;
                        if far > 0 && ready.len() > 50 {
                            far
                        } else {
                            l.j.iter().map(|j| dist2(from, j.p)).min().unwrap()
                        }
                    }
                    None => dist2(from, l.j[0].p).min(dist2(from, l.j[l.j.len() - 1].p)),
                }
            };
            let k = match chosen.take().and_then(|c| ready.iter().position(|&r| r == c)) {
                Some(k) => k,
                None => (0..ready.len()).min_by_key(|&k| gap(ready[k])).unwrap(),
            };
            let i = ready.swap_remove(k);
            let seam = match seams[i].take() {
                Some(s) => s,
                None if lines[i].closed => {
                    let mut l = std::mem::take(&mut lines[i]);
                    let s = self.seam(&mut l, center);
                    lines[i] = l;
                    s
                }
                None => {
                    let l = &lines[i];
                    let last = l.j.len() - 1;
                    if dist2(from, l.j[last].p) < dist2(from, l.j[0].p) {
                        last
                    } else {
                        0
                    }
                }
            };
            let outer = lines[i].inset == 0;
            let (style, bridge) = if outer { (styles.0, bridges.0) } else { (styles.1, bridges.1) };
            let wipe = if outer && !lines[i].odd { wipe } else { 0 };
            self.inside = true;
            self.wall(&lines[i], seam, style, bridge, wipe, fan);
            let mut free: SmallVec<[usize; 4]> = SmallVec::new();
            for &b in &after[i] {
                wait[b as usize] -= 1;
                if wait[b as usize] == 0 {
                    ready.push(b as usize);
                    free.push(b as usize);
                }
            }
            if free.len() == 1 {
                chosen = Some(free[0]);
            }
        }
    }

    fn wall(&mut self, l: &Line, start: usize, style: S, bridge: S, wipe: C, fan: f32) {
        let c = self.j.cfg;
        let nominal = self.p.styles[style as usize].width;
        let n = l.j.len();
        // A closed line ends with its first point again.
        let m = if l.closed { n - 1 } else { n };
        let back = !l.closed && start > 0;
        let at = |k: usize| {
            if l.closed {
                l.j[(start + k) % m]
            } else if back {
                l.j[n - 1 - k]
            } else {
                l.j[k]
            }
        };
        let count = if l.closed { m + 1 } else { n };
        let mut a = at(0);
        self.travel(a.p);
        let max_deviation = (c.meshfix_maximum_extrusion_area_deviation as C).max(1);
        let resolution = c.meshfix_maximum_resolution.max(1);
        for k in 1..count {
            let b = at(k);
            let ab = sub(b.p, a.p);
            let len = ab.len();
            if len == 0 {
                a = b;
                continue;
            }
            let dw = (b.w - a.w) as C;
            let pieces = ((dw.abs() * len / 4 + max_deviation - 1) / max_deviation).min(len / resolution).max(1);
            for i in 0..pieces {
                let w = a.w as f64 + dw as f64 * (i as f64 + 0.5) / pieces as f64;
                let p = if i == pieces - 1 { b.p } else { add(a.p, ab.mul(i + 1, pieces)) };
                self.bridged(p, style, bridge, (w.round() / nominal as f64) as f32, fan);
            }
            a = b;
        }
        if wipe > 0 && l.closed {
            // Go on along the start of the wall without plastic, to wipe the nozzle.
            let mut left = wipe;
            let mut from = at(0).p;
            for k in 1..m {
                let to = at(k).p;
                let d = dist(from, to);
                let end = if d > left { add(from, sub(to, from).normal(left)) } else { to };
                self.push(end, style, 0.0, 1.0, 1.0, fan);
                left -= d;
                from = to;
                if left <= 0 {
                    break;
                }
            }
            self.split = true;
        }
    }

    /// Prints on to `p`: in the bridge style where there is nothing below, and at the speed for overhangs where too
    /// little is.
    fn bridged(&mut self, p: Pt, style: S, bridge: S, width: f32, fan: f32) {
        let walls = matches!(style, S::Wall0 | S::WallX);
        let bridges = !self.bridge_mask.is_empty() && bridge != style;
        let hangs = walls && !self.overhangs.is_empty();
        if !bridges && !hangs {
            self.line(p, style, 1.0, width, 1.0, fan);
            return;
        }
        let a = self.at();
        let ab = sub(p, a);
        let mut cuts: SmallVec<[f64; 8]> = SmallVec::from_slice(&[0.0, 1.0]);
        if bridges {
            crossings(a, ab, &self.bridge_mask, &mut cuts);
        }
        if hangs {
            self.overhangs.iter().for_each(|(o, _)| crossings(a, ab, o, &mut cuts));
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        let on = |t: f64| add(a, V { x: (ab.x as f64 * t) as C, y: (ab.y as f64 * t) as C });
        let least = self.j.cfg.bridge_wall_min_length.min(2000) as f64;
        let mut speed = 1.0;
        for w in cuts.windows(2) {
            let end = if w[1] == 1.0 { p } else { on(w[1]) };
            let (long, mid) = ((w[1] - w[0]) * ab.len() as f64, on((w[0] + w[1]) / 2.0));
            let hanging = bridges && long >= least && self.bridge_mask.inside(mid);
            if hanging {
                self.line(end, bridge, 1.0, width, 1.0, self.p.styles[bridge as usize].fan);
                continue;
            }
            // Too short to change the speed for
            if hangs && long >= 50.0 {
                speed = self.overhangs.iter().find(|(o, _)| o.inside(mid)).map_or(1.0, |o| o.1);
            }
            self.line(end, style, 1.0, width, speed, fan);
        }
    }

    // The parts of a layer

    fn model(&mut self) {
        let mut parts: Vec<(usize, &Part)> = self
            .j
            .layers
            .iter()
            .enumerate()
            .flat_map(|(m, l)| l.get(self.i).into_iter().flat_map(move |l| l.parts.iter().map(move |p| (m, p))))
            .collect();
        while !parts.is_empty() {
            let from = self.at();
            let gap = |p: &Part| {
                let b = &p.bounds;
                let x = (b.min.x - from.x).max(from.x - b.max.x).max(0) as C;
                let y = (b.min.y - from.y).max(from.y - b.max.y).max(0) as C;
                x * x + y * y
            };
            // The bounds are enough to rule most out; only the likely ones are measured.
            let exact =
                |p: &Part| p.outline.0.first().map_or(C::MAX, |o| o.iter().map(|q| dist2(*q, from)).min().unwrap());
            let mut best = (C::MAX, 0);
            for (k, (_, p)) in parts.iter().enumerate() {
                if gap(p) < best.0 {
                    let d = exact(p);
                    if d < best.0 {
                        best = (d, k);
                    }
                }
            }
            let (m, p) = parts.swap_remove(best.1);
            self.part(m, p);
        }
        if self.j.cfg.ironing_enabled {
            self.ironing();
        }
    }

    fn part(&mut self, m: usize, part: &Part) {
        let c = self.j.cfg;
        let center = self.j.centers[m];
        if !part.spiral.is_empty() {
            self.vase(part, center);
            return;
        }
        self.bridge_mask = Shape::new();
        if c.bridge_settings_enabled && (self.i > 0 || self.belt_line.is_some()) {
            let w = self.p.styles[S::Wall0 as usize].width;
            let below = self.below(&part.bounds).opened(w / 2);
            let air = part.outline.difference(&below).offset(-w / 2);
            if !air.is_empty() {
                let more = if c.bridge_wall_material_flow < 1.0 { w / 2 } else { 0 };
                self.bridge_mask = air.offset(w / 2 + more).difference(&below);
            }
        }
        self.overhangs.clear();
        if self.i > 0 && c.wall_overhang_angle < 90.0 && !c.wall_overhang_speed_factors.is_empty() {
            let w = self.p.styles[S::Wall0 as usize].width;
            let below = self.below(&part.bounds).offset(-w / 2).opened(w / 2);
            let factors = &c.wall_overhang_speed_factors;
            let step = (90.0 - c.wall_overhang_angle) / factors.len() as f64;
            for (k, f) in factors.iter().enumerate().rev() {
                let angle = (c.wall_overhang_angle + step * k as f64).to_radians();
                let reach = (self.p.height as f64 * angle.tan()).min(1e6) as C + 10;
                let air = part.outline.offset(w).difference(&below.offset(reach));
                if !air.is_empty() {
                    self.overhangs.push((air, (f / 100.0).clamp(0.01, 10.0) as f32));
                }
            }
        }
        if c.infill_before_walls {
            self.infill(m, part);
        }
        self.walls(&part.walls, (S::Wall0, S::WallX), (S::Bridge0, S::BridgeX), center, c.wall_0_wipe_dist, -1.0);
        if !c.infill_before_walls {
            self.infill(m, part);
        }
        for s in &part.skins {
            self.inside = true;
            self.skin(m, &s.roofing, true);
            self.skin(m, &s.fill, false);
        }
        self.overhangs.clear();
        self.inside = false;
    }

    /// What carries this layer near `b`: the layer below, supports and the belt.
    fn below(&self, b: &Box2) -> Shape {
        let mut s = Shape::new();
        if self.i > 0 {
            for p in self.j.layers.iter().filter_map(|m| m.get(self.i - 1)).flat_map(|l| &l.parts) {
                if p.bounds.hit(b) {
                    s.push_all(&p.outline);
                }
            }
            let c = self.j.cfg;
            if c.support_enable {
                let gap = (c.support_top_distance / c.layer_height.max(1)) as usize + 1;
                if let Some(l) = self.i.checked_sub(gap).and_then(|i| self.j.support.get(i)) {
                    s = s.union(&l.outlines());
                }
            }
        }
        if let Some(belt) = &self.j.belt {
            s = s.union(&belt.floor(self.p.z, REACH).offset(belt.strip(self.p.height) + 20));
        }
        s
    }

    /// One turn around the vase, rising all the way
    fn vase(&mut self, part: &Part, center: Pt) {
        let w = self.p.styles[S::Wall0 as usize].width as i32;
        for p in &part.spiral.0 {
            let mut l = Line { inset: 0, odd: false, closed: true, j: vec![] };
            l.j.extend(p.iter().chain(p.first()).map(|&p| crate::arachne::Junction { p, w, inset: 0 }));
            let s = self.seam(&mut l, center);
            let n = l.j.len() - 1;
            self.inside = true;
            self.travel(l.j[s].p);
            for k in 1..=n {
                self.line(l.j[(s + k) % n].p, S::Wall0, 1.0, 1.0, 1.0, -1.0);
            }
            if let Some(p) = self.p.paths.last_mut() {
                p.spiral = true;
            }
        }
    }

    fn infill(&mut self, m: usize, part: &Part) {
        let c = self.j.cfg;
        self.inside = true;
        if !part.infill_walls.is_empty() {
            self.walls(&part.infill_walls, (S::Infill, S::Infill), (S::Infill, S::Infill), self.j.centers[m], 0, -1.0);
        }
        if c.infill_line_distance <= 0 || part.densities.iter().all(Shape::is_empty) {
            return;
        }
        let angle = match c.infill_angles.as_slice() {
            [] => match c.infill_pattern.as_str() {
                "cross" | "cross_3d" => 22.0,
                "lines" | "zigzag" => [45.0, 135.0][self.i % 2],
                _ => 45.0,
            },
            a => a[self.i % a.len()],
        };
        let width = self.p.styles[S::Infill as usize].width;
        let origin = add(self.j.centers[m], V { x: c.infill_offset_x, y: c.infill_offset_y });
        let ws = c.walls(self.i == 0);
        let n = part.densities.len();
        let mut fill = Fill::default();
        let mut dense: Vec<Poly> = vec![];
        for (k, area) in part.densities.iter().enumerate().rev() {
            if area.is_empty() {
                continue;
            }
            let mut area = area.clone();
            if k == n - 1 {
                // Right under a skin the fill is closer, so that the skin has something to lie on.
                let under = self.under_skin(m, &area, width);
                if !under.is_empty() {
                    let sets = match c.infill_pattern.as_str() {
                        "grid" | "tetrahedral" | "quarter_cubic" => 2,
                        "triangles" | "trihexagon" | "cubic" | "cubicsubdiv" => 3,
                        _ => 1,
                    };
                    // Out to where the lines below can hold its ends
                    let reach = (c.infill_line_distance / sets / 2).max(width);
                    let under = under.offset(reach).intersection(&part.infill.offset(c.infill_overlap_mm));
                    let turn = match c.infill_pattern.as_str() {
                        "grid" | "tetrahedral" | "quarter_cubic" => 0.0,
                        "gyroid" | "concentric" | "lightning" => 45.0 - angle,
                        _ => 90.0,
                    };
                    let p = Pattern {
                        kind: "lines",
                        line_width: width,
                        distance: width * 2,
                        angle: angle + turn,
                        shift: 0,
                        z: self.p.z,
                        origin,
                        connect: false,
                        simplify: c.simplify_plain(),
                    };
                    dense = infill::generate(&under, &p, &ws).lines;
                    area = area.difference(&under);
                }
            }
            let min = 0.4 * 0.4 / 40000.0 * area.length() as f64;
            area.remove_small(min, false);
            let full = c.infill_line_distance << (k + 1);
            let shift = full / 2;
            let distance = if k == n - 1 { full / 2 } else { full };
            let kind = c.infill_pattern.as_str();
            let p = Pattern {
                kind,
                line_width: width,
                distance,
                angle,
                shift,
                z: self.p.z,
                origin,
                connect: c.zig_zaggify_infill && !matches!(kind, "concentric" | "zigzag" | "cubicsubdiv" | "lightning"),
                simplify: c.simplify_plain(),
            };
            let area = if c.infill_overlap_mm != 0 { area.offset(c.infill_overlap_mm) } else { area };
            let f = infill::generate(&area, &p, &ws);
            fill.lines.extend(f.lines);
            fill.loops.extend(f.loops);
            fill.walls.extend(f.walls);
        }
        let wipe = if c.zig_zaggify_infill { 0 } else { c.infill_wipe_dist };
        if !fill.walls.is_empty() {
            self.walls(&fill.walls, (S::Infill, S::Infill), (S::Infill, S::Infill), self.j.centers[m], 0, -1.0);
        }
        self.loops(&fill.loops, S::Infill, -1.0);
        let min = c.minimum_infill_line_length;
        fill.lines.retain(|l| l.len() > 1 && length(l, false) >= min);
        self.lines(&fill.lines, &order_lines(&fill.lines, self.at()), S::Infill, wipe, -1.0);
        self.lines(&dense, &order_lines(&dense, self.at()), S::Infill, 0, -1.0);
    }

    fn under_skin(&self, m: usize, area: &Shape, width: C) -> Shape {
        let skin_at = |i: usize| {
            let mut s = Shape::new();
            for p in self.j.layers[m].get(i).into_iter().flat_map(|l| &l.parts) {
                for k in &p.skins {
                    s.push_all(&k.fill);
                    s.push_all(&k.roofing);
                }
            }
            s
        };
        if !self.j.cfg.skin_support() || self.i == 0 {
            return Shape::new();
        }
        let above = skin_at(self.i + 1);
        if above.is_empty() {
            return above;
        }
        let mut s = above.intersection(area);
        if s.is_empty() {
            return s;
        }
        s = s.difference(&skin_at(self.i - 1)).offset(-width).offset(width);
        let w = width as f64 / 1000.0;
        s.remove_small(w * w * 25.0, true);
        s
    }

    fn skin(&mut self, m: usize, area: &Shape, roofing: bool) {
        if area.is_empty() {
            return;
        }
        let c = self.j.cfg;
        let first = self.i == 0 && self.belt_line.is_none();
        let (mut style, mut kind, angles, mut monotonic) = if roofing {
            (S::Roofing, c.roofing_pattern.as_str(), &c.roofing_angles, c.roofing_monotonic)
        } else {
            let k = if first { &c.top_bottom_pattern_0 } else { &c.top_bottom_pattern };
            (S::Skin, k.as_str(), &c.skin_angles, c.skin_monotonic)
        };
        let mut angle = if angles.is_empty() { [45.0, 135.0][self.i % 2] } else { angles[self.i % angles.len()] };
        let mut density = 1.0;
        let mut small = c.small_skin_width;
        let mut fan = -1.0;
        if c.bridge_settings_enabled && self.i > 0 && !roofing {
            let more = if c.bridge_enable_more_layers { 3 } else { 1 };
            for k in 1..=more.min(self.i).min(c.bottom_layers.max(1) as usize) {
                let Some(a) = self.bridge_angle(area, k) else {
                    continue;
                };
                (style, density, angle) = match k {
                    1 => (S::BridgeSkin, c.bridge_skin_density, a),
                    2 => (S::BridgeSkin2, c.bridge_skin_density_2, a + if c.bottom_layers > 2 { 45.0 } else { 90.0 }),
                    _ => (S::BridgeSkin3, c.bridge_skin_density_3, a + 135.0),
                };
                (kind, monotonic, small) = ("lines", false, 0);
                fan = self.p.styles[style as usize].fan;
                break;
            }
        }
        if fan < 0.0 && c.support_enable && c.support_fan_enable && self.i > 0 {
            // More air where the skin lies on support, to come off easily
            let gap = (c.support_top_distance / c.layer_height.max(1)) as usize + 1;
            if let Some(s) = self.i.checked_sub(gap).and_then(|i| self.j.support.get(i)) {
                if !s.is_empty() && !area.intersection(&s.outlines()).is_empty() {
                    fan = (c.support_supported_skin_fan_speed * 100.0) as f32;
                }
            }
        }
        let width = self.p.styles[style as usize].width;
        let ws = c.walls(first);
        let uniform = ws.uniform(width);
        let mut lines: Vec<Vec<Line>> = vec![];
        let mut inner = area.clone();
        if c.skin_outline_count > 0 && kind != "concentric" {
            let w = walls::generate(area, c.skin_outline_count as usize, 0, 0, &uniform);
            (lines, inner) = (w.lines, w.inner);
        }
        if kind != "concentric" && small > 0 {
            // Slivers too narrow for lines back and forth are filled lengthwise.
            let mut wide = inner.offset(-small / 2);
            let l = width as f64 / 2000.0;
            wide.remove_small(l * l, true);
            wide = wide.offset(small / 2);
            if !c.small_skin_on_surface {
                let mut air = Shape::new();
                if let Some(l) = self.j.layers[m].get(self.i) {
                    air = l.top.union(&l.bottom);
                }
                wide = wide.union(&air);
            }
            wide = wide.intersection(&inner).simplify(&c.simplify_plain());
            let narrow = inner.difference(&wide);
            inner = wide;
            let mut rest = Shape::new();
            for s in narrow.parts(true) {
                let tiny = s.opened(width / 2).area() < (width * width * 10) as f64;
                if tiny && !inner.intersection(&s.offset(width / 4)).is_empty() {
                    inner.push_all(&s);
                } else {
                    rest.push_all(&s);
                }
            }
            inner = inner.merged();
            if !rest.is_empty() {
                let n = (small / width + 1) as usize;
                lines.extend(walls::generate(&rest, n, 0, 0, &uniform).lines);
            }
        }
        let p = Pattern {
            kind,
            line_width: width,
            distance: ((width as f64 / density) as C).max(50),
            angle,
            shift: 0,
            z: self.p.z,
            origin: pt(0, 0),
            connect: false,
            simplify: c.simplify_plain(),
        };
        let mut f = infill::generate(&inner, &p, &ws);
        lines.extend(f.walls);
        self.inside = true;
        if !lines.is_empty() {
            self.walls(&lines, (style, style), (style, style), self.j.centers[m], 0, fan);
        }
        self.loops(&f.loops, style, fan);
        f.lines.retain(|l| l.len() > 1);
        let wipe = if kind == "lines" { c.infill_wipe_dist } else { 0 };
        let order = if monotonic && kind != "concentric" {
            order_monotonic(&f.lines, self.at(), angle, p.distance * 11 / 10)
        } else {
            order_lines(&f.lines, self.at())
        };
        self.lines(&f.lines, &order, style, wipe, fan);
    }

    /// The direction in which lines over a gap are held best at both ends, if there is a gap.
    fn bridge_angle(&self, skin: &Shape, down: usize) -> Option<f64> {
        let c = self.j.cfg;
        let bounds = skin.bounds();
        let mut held = Shape::new();
        for p in self.j.layers.iter().filter_map(|m| m.get(self.i - down)).flat_map(|l| &l.parts) {
            if p.bounds.hit(&bounds) {
                held.push_all(&p.outline);
            }
        }
        if let Some(b) = &self.j.belt {
            held = held.union(&b.floor(self.p.z, REACH).offset(b.strip(self.p.height) * down as C + 20));
        }
        if c.support_enable {
            let gap = (c.support_top_distance / c.layer_height.max(1)) as usize + down;
            if let Some(s) = self.i.checked_sub(gap).and_then(|i| self.j.support.get(i)) {
                held = held.union(&s.outlines());
            }
        }
        let area = skin.area();
        let on = skin.intersection(&held);
        if c.bridge_skin_support_threshold == 0.0 || on.area() / (area + 1.0) >= c.bridge_skin_support_threshold / 100.0
        {
            return None;
        }
        // Try directions, and see how much of the length is held on both ends.
        let hold = held.offset(20);
        let step = (c.skin_line_width * 2).max(area.sqrt() as C / 40);
        let mut best = (f64::MIN, 0.0);
        for k in 0..36 {
            let angle = k as f64 * 5.0;
            let p = Pattern {
                kind: "lines",
                line_width: 400,
                distance: step,
                angle,
                shift: step / 2,
                z: 0,
                origin: pt(0, 0),
                connect: false,
                simplify: c.simplify_plain(),
            };
            let grown = skin.offset(c.skin_line_width);
            let (mut good, mut all, mut count) = (0.0, 0.0, 0.0);
            for l in infill::generate(&grown, &p, &c.walls(false)).lines {
                let len = length(&l, false) as f64;
                let ends = hold.inside(l[0]) as u8 + hold.inside(l[1]) as u8;
                all += len;
                count += 1.0;
                good += len * [0.0, 0.2, 1.0][ends as usize];
            }
            if all > 0.0 {
                // Between equals, the shorter span
                let score = (good / all * 20.0).round() - (all / count) / 1e6;
                if score > best.0 {
                    best = (score, angle);
                }
            }
        }
        Some(best.1)
    }

    fn ironing(&mut self) {
        let c = self.j.cfg;
        for m in 0..self.j.layers.len() {
            let Some(l) = self.j.layers[m].get(self.i) else {
                continue;
            };
            if c.ironing_only_highest_layer && self.j.layers[m][self.i + 1..].iter().any(|l| !l.parts.is_empty()) {
                continue;
            }
            let area = l.top.offset(-c.ironing_inset - c.ironing_line_spacing / 2);
            if area.is_empty() {
                continue;
            }
            let angle = [45.0, 135.0][self.i % 2] + 90.0;
            let p = Pattern {
                kind: if c.ironing_pattern == "concentric" { "concentric" } else { "zigzag" },
                line_width: c.ironing_line_spacing,
                distance: c.ironing_line_spacing.max(20),
                angle,
                shift: 0,
                z: 0,
                origin: pt(0, 0),
                connect: false,
                simplify: c.simplify_plain(),
            };
            let f = infill::generate(&area, &p, &c.walls(false));
            self.inside = true;
            self.walls(&f.walls, (S::Ironing, S::Ironing), (S::Ironing, S::Ironing), self.j.centers[m], 0, -1.0);
            self.lines(&f.lines, &order_lines(&f.lines, self.at()), S::Ironing, 0, -1.0);
        }
    }

    fn support(&mut self) {
        let Some(s) = self.j.support.get(self.i) else {
            return;
        };
        if s.is_empty() {
            return;
        }
        let c = self.j.cfg;
        self.inside = false;
        let first = self.i == 0 && self.belt_line.is_none();
        let ws = c.walls(first);
        let mut infill = std::borrow::Cow::Borrowed(&s.infill);
        if first && !self.j.on_raft && c.support_brim_enable && c.support_brim_line_count > 0 {
            // A few lines along the edge, inside it, that hold the supports to the bed
            let w = self.p.styles[S::Skirt as usize].width;
            for k in 0..c.support_brim_line_count {
                let mut ring = s.infill.offset(-w / 2 - w * k);
                ring.0.retain(|p| !(-c.support_brim_minimum_hole_area * 1e6..0.0).contains(&area(p)));
                self.loops(&ring.0, S::Skirt, -1.0);
            }
            infill = std::borrow::Cow::Owned(s.infill.offset(-w * c.support_brim_line_count));
        }
        let pick = |a: &[f64], i: usize, or: &[f64]| {
            if a.is_empty() {
                or[i % or.len()]
            } else {
                a[i % a.len()]
            }
        };
        let distance = if first && c.support_initial_layer_line_distance > 0 {
            c.support_initial_layer_line_distance
        } else {
            c.support_line_distance
        };
        let jobs = [
            (
                &*infill,
                S::Support,
                c.support_pattern.as_str(),
                distance,
                pick(&c.support_infill_angles, self.i, &[0.0]),
                c.support_wall_count,
            ),
            (
                &s.bottom,
                S::SupportBottom,
                c.support_bottom_pattern.as_str(),
                c.support_bottom_line_distance,
                pick(&c.support_bottom_angles, self.i, &[45.0, 135.0]),
                c.support_bottom_wall_count,
            ),
            (
                &s.roof,
                S::SupportRoof,
                c.support_roof_pattern.as_str(),
                c.support_roof_line_distance,
                pick(&c.support_roof_angles, self.i, &[45.0, 135.0]),
                c.support_roof_wall_count,
            ),
        ];
        for (area, style, kind, distance, angle, count) in jobs {
            if area.is_empty() || (distance <= 0 && count <= 0) {
                continue;
            }
            let w = self.p.styles[style as usize].width;
            let u = ws.uniform(w);
            for island in area.parts(true) {
                let mut inner = island.clone();
                let mut lines = vec![];
                if count > 0 {
                    let g = walls::generate(&island, count as usize, 0, 0, &u);
                    (inner, lines) = (g.inner, g.lines);
                }
                let zigzag = kind == "zigzag";
                let p = Pattern {
                    kind,
                    line_width: w,
                    distance,
                    angle,
                    shift: 0,
                    z: self.p.z,
                    origin: pt(0, 0),
                    connect: if zigzag {
                        c.support_connect_zigzags
                    } else {
                        c.zig_zaggify_support && kind != "concentric"
                    },
                    simplify: c.simplify_plain(),
                };
                let f = if distance > 0 { infill::generate(&inner, &p, &ws) } else { Default::default() };
                lines.extend(f.walls);
                self.walls(&lines, (style, style), (style, style), island.bounds().middle(), 0, -1.0);
                self.inside = false;
                self.loops(&f.loops, style, -1.0);
                self.lines(&f.lines, &order_lines(&f.lines, self.at()), style, 0, -1.0);
            }
        }
        self.inside = false;
    }

    fn adhesion(&mut self) {
        let c = self.j.cfg;
        let w = self.p.styles[S::Skirt as usize].width;
        let mut o = self.j.outlines.get(self.i).cloned().unwrap_or_default();
        if let Some(s) = self.j.support.get(self.i) {
            o = o.union(&s.outlines());
        }
        if o.is_empty() || w <= 0 {
            return;
        }
        let round = Join::Round;
        let s = c.simplify_plain();
        match c.adhesion_type.as_str() {
            "skirt" if (self.i as i64) < c.skirt_height.max(1) && c.skirt_line_count > 0 => {
                if self.i > 0 {
                    o = self.j.outlines[0].clone();
                }
                let hull = Shape(vec![hull(o.0.iter().flatten().copied().collect())]);
                let count = if self.i == 0 { c.skirt_line_count } else { 1 };
                let mut total = 0;
                let mut rings = vec![];
                let mut k = 0;
                while k < count || (self.i == 0 && total < c.skirt_brim_minimal_length && k < 100) {
                    let ring = hull.offset_with(c.skirt_gap + w / 2 + w * k, round).simplify(&s);
                    if ring.is_empty() {
                        break;
                    }
                    total += ring.length();
                    rings.extend(ring.0);
                    k += 1;
                }
                rings.reverse();
                for r in rings {
                    self.loops(&[r], S::Skirt, -1.0);
                }
            }
            "brim" if self.i == 0 => {
                let outside = c.brim_outside_only || c.brim_location == "outside";
                let inside = c.brim_location == "inside";
                let mut total = 0;
                let mut rings = vec![];
                let solid = o.clone();
                if outside {
                    o = Shape(o.0.into_iter().filter(|p| area(p) > 0.0).collect()).merged();
                }
                let mut k = 0;
                while k < c.brim_line_count || (total < c.skirt_brim_minimal_length && k < 100) {
                    let mut ring = o.offset_with(c.brim_gap + w / 2 + w * k, round).simplify(&s);
                    if inside {
                        ring.0.retain(|p| area(p) < 0.0);
                    }
                    if ring.is_empty() {
                        break;
                    }
                    total += ring.length();
                    // Not through anything that stands in a hole
                    let clear = solid.offset(c.brim_gap);
                    if outside && ring.0.iter().flatten().any(|p| clear.inside(*p)) {
                        let mut lines: Vec<Poly> =
                            ring.0.iter().map(|r| r.iter().chain(r.first()).copied().collect()).collect();
                        lines = clear.cut_lines(&lines, true);
                        self.lines(&lines, &order_lines(&lines, self.at()), S::Skirt, 0, -1.0);
                    } else {
                        rings.push(ring);
                    }
                    k += 1;
                }
                // From the outside in, so that the model sticks to something already cool.
                for r in rings.into_iter().rev() {
                    self.loops(&r.0, S::Skirt, -1.0);
                }
            }
            _ => {}
        }
    }

    /// On a belt: strips beside and before the part that hold it down. Each layer adds the line
    /// that touches the belt, so together they make a sheet.
    fn belt_brim(&mut self) {
        let c = self.j.cfg;
        let (Some(belt), "brim") = (self.j.belt, c.adhesion_type.as_str()) else {
            return;
        };
        let w = self.p.styles[S::Skirt as usize].width;
        let reach = (c.brim_line_count * w).max(0);
        if reach == 0 || self.j.heights.step == 0 {
            return;
        }
        let along = |h: C| (h as f64 / belt.angle.sin()) as C;
        let ahead = (reach / along(self.j.heights.step).max(1)) as usize;
        // Where the part touches the belt, on this layer and those within reach
        let touch = |i: usize| -> Vec<(C, C)> {
            let Some(o) = self.j.outlines.get(i).filter(|o| !o.is_empty()) else {
                return vec![];
            };
            let z = self.j.heights.top(i);
            let y = belt.line(z) + belt.strip(self.j.heights.thickness(i)) / 2 + 10;
            let l = vec![pt(-REACH, y), pt(REACH, y)];
            o.clip_lines(&[l]).iter().map(|l| (l[0].x.min(l[1].x) as C, l[0].x.max(l[1].x) as C)).collect()
        };
        let mut spans: Vec<(C, C)> = vec![];
        for i in self.i.saturating_sub(ahead)..=self.i + ahead {
            let gone = i.abs_diff(self.i) as C * along(self.j.heights.step);
            let side = (((reach * reach - gone * gone).max(0)) as f64).sqrt() as C;
            spans.extend(touch(i).into_iter().map(|(a, b)| (a - side, b + side)));
        }
        spans.sort_unstable();
        let mut merged: Vec<(C, C)> = vec![];
        for s in spans {
            match merged.last_mut() {
                Some(m) if s.0 <= m.1 => m.1 = m.1.max(s.1),
                _ => merged.push(s),
            }
        }
        let y = belt.line(self.p.z) + w / 2;
        let own = self.j.outlines.get(self.i).cloned().unwrap_or_default().offset(c.brim_gap.max(0) + w / 2);
        let lines: Vec<Poly> = merged.iter().map(|m| vec![pt(m.0, y), pt(m.1, y)]).collect();
        let lines: Vec<Poly> = own.cut_lines(&lines, true).into_iter().filter(|l| length(l, false) > w).collect();
        self.inside = false;
        self.lines(&lines, &order_lines(&lines, self.at()), S::Skirt, 0, -1.0);
    }

    /// Slows the layer down if it would be over too soon, and sets the fan.
    fn cool(&mut self) {
        let c = self.j.cfg;
        let raft = self.p.number < 0;
        let mut travel = 0.0;
        // (length, speed) of everything printed
        let mut printed: Vec<(f64, f64)> = vec![];
        let mut at = self.start;
        for p in &self.p.paths {
            let st = &self.p.styles[p.style as usize];
            let mut l = 0.0;
            for &q in &self.p.points[p.from as usize..p.to as usize] {
                l += (dist2(at, q) as f64).sqrt() / 1000.0;
                at = q;
            }
            if p.style == S::Travel {
                travel += l / st.speed;
                if p.retract {
                    travel += c.retraction_amount.abs() / c.retraction_retract_speed.max(0.1)
                        + c.retraction_amount.abs() / c.retraction_prime_speed.max(0.1);
                }
            } else {
                printed.push((l, st.speed * p.speed as f64));
            }
        }
        let time = |cap: f64| printed.iter().map(|&(l, s)| l / s.min(cap)).sum::<f64>();
        let mut total = travel + time(f64::MAX);
        let least = c.cool_min_layer_time;
        if total < least - 0.01 && !printed.is_empty() {
            let slowest = c.cool_min_speed.max(0.1);
            let mut cap = slowest;
            if travel + time(slowest) > least {
                let (mut lo, mut hi) = (slowest, printed.iter().map(|p| p.1).fold(slowest, f64::max));
                for _ in 0..30 {
                    let mid = (lo + hi) / 2.0;
                    if travel + time(mid) < least {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                cap = lo;
            }
            total = travel + time(cap);
            if c.cool_lift_head {
                self.p.wait = (least - total).max(0.0);
            }
            for p in &mut self.p.paths {
                if p.style != S::Travel {
                    let s = self.p.styles[p.style as usize].speed;
                    p.speed = p.speed.min((cap / s) as f32);
                }
            }
            self.p.slowed = true;
        }
        if !c.cool_fan_enabled {
            return;
        }
        let (min, max) = (c.cool_fan_speed_min * 100.0, c.cool_fan_speed_max * 100.0);
        let mut fan = min;
        let full = c.cool_fan_full_layer;
        if (self.p.number as i64) < full && full > 0 && !raft && self.belt_line.is_none() {
            let zero = c.cool_fan_speed_0 * 100.0;
            fan = zero + (fan - zero) * self.p.number.max(0) as f64 / full as f64;
        }
        let slope = c.cool_min_layer_time_fan_speed_max - least;
        let t = if slope != 0.0 { ((total - least) / slope).clamp(0.0, 1.0) } else { 1.0 };
        self.p.fan = max + (fan - max) * t;
    }

    fn done(mut self) -> (LayerPlan, Option<Comb>) {
        self.cool();
        (self.p, self.comb)
    }
}

/// Convex outline around points (Andrew's monotone chain)
pub fn hull(mut p: Vec<Pt>) -> Poly {
    p.sort_unstable_by_key(|p| (p.x, p.y));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let half = |it: &mut dyn Iterator<Item = &Pt>| {
        let mut h: Poly = vec![];
        for &q in it {
            while h.len() > 1 && sub(h[h.len() - 1], h[h.len() - 2]).cross(sub(q, h[h.len() - 1])) <= 0 {
                h.pop();
            }
            h.push(q);
        }
        h.pop();
        h
    };
    let mut a = half(&mut p.iter());
    a.extend(half(&mut p.iter().rev()));
    a
}

fn by_inset(lines: &[Line], outside_in: bool) -> Vec<(u32, u32)> {
    let mut out = vec![];
    for (i, a) in lines.iter().enumerate() {
        for (k, b) in lines.iter().enumerate() {
            if b.inset == a.inset + 1 && !a.odd {
                // The ones in the middle fill what the walls left, so they come last.
                if b.odd || outside_in {
                    out.push((i as u32, k as u32));
                } else {
                    out.push((k as u32, i as u32));
                }
            }
        }
    }
    out
}

/// `InsetOrderOptimizer::getRegionOrder`: which walls lie around which, seen from the closest
/// outer wall.
fn by_region(lines: &[Line], outside_in: bool) -> Vec<(u32, u32)> {
    let n = lines.len();
    let points: Vec<Poly> = lines.iter().map(|l| l.points()).collect();
    let bounds: Vec<Box2> = points.iter().map(Box2::of).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| bounds[a].area().total_cmp(&bounds[b].area()));
    let mut graph: Vec<SmallVec<[u32; 4]>> = vec![Default::default(); n];
    let mut roots: Vec<usize> = vec![];
    for &i in &order {
        if lines[i].closed {
            roots.retain(|&r| {
                let p = points[r][0];
                let b = &bounds[i];
                let within = p.x >= b.min.x && p.x <= b.max.x && p.y >= b.min.y && p.y <= b.max.y;
                if within && inside_poly(&points[i], p) > 0 {
                    graph[i].push(r as u32);
                    graph[r].push(i as u32);
                    return false;
                }
                true
            });
        }
        roots.push(i);
    }
    // Breadth first from all outer walls at once gives each line its closest one.
    let mut depth = vec![u32::MAX; n];
    let mut queue = std::collections::VecDeque::new();
    for i in 0..n {
        if lines[i].inset == 0 {
            depth[i] = 0;
            queue.push_back(i);
        }
    }
    let mut out = vec![];
    while let Some(i) = queue.pop_front() {
        for &k in &graph[i] {
            if depth[k as usize] == u32::MAX {
                depth[k as usize] = depth[i] + 1;
                out.push(if outside_in { (i as u32, k) } else { (k, i as u32) });
                queue.push_back(k as usize);
            }
        }
    }
    out
}

pub struct Planned {
    pub plan: LayerPlan,
    comb: Option<Comb>,
    end: Option<Pt>,
}

/// Plans one layer of the model.
pub fn layer(j: &Job, i: usize) -> Planned {
    let z = j.heights.top(i) + j.lift;
    let mut p = Planner::new(j, i, i as i32, z, j.heights.thickness(i));
    if j.belt.is_some() {
        p.belt_brim();
    } else if !j.on_raft {
        p.adhesion();
    }
    p.support();
    p.model();
    if i + 1 < j.heights_count() && p.comb.is_none() && j.cfg.retraction_combing != "off" && p.last.is_some() {
        p.comb = Some(p.make_comb());
    }
    let end = p.last;
    let (plan, comb) = p.done();
    Planned { plan, comb, end }
}

impl Job<'_> {
    fn heights_count(&self) -> usize {
        self.outlines.len()
    }
}

/// The travel at the end of a layer to where the next one starts.
pub fn join(j: &Job, a: &mut Planned, to: Pt, to_inside: bool) {
    let Some(end) = a.end else { return };
    let i = a.plan.number.max(0) as usize;
    let mut p = Planner::new(j, i, a.plan.number, a.plan.z, a.plan.height);
    std::mem::swap(&mut p.p, &mut a.plan);
    p.comb = a.comb.take();
    p.last = Some(end);
    p.was_inside = true;
    p.inside = to_inside || !p.p.first_inside;
    p.travel(to);
    if j.cfg.retract_at_layer_change && j.cfg.retraction_enable {
        if let Some(l) = p.p.paths.last_mut() {
            l.retract = true;
        }
    }
    std::mem::swap(&mut p.p, &mut a.plan);
}

impl LayerPlan {
    /// Where the first line starts
    pub fn first(&self) -> Option<Pt> {
        self.paths.iter().find(|p| p.style == S::Travel).map(|p| self.points[p.to as usize - 1])
    }
    pub fn first_inside(&self) -> bool {
        self.first_inside
    }
}

/// The layers of a raft, which carries the model instead of the bed.
pub fn raft(j: &Job) -> Vec<Planned> {
    let c = j.cfg;
    let mut o = j.outlines.first().cloned().unwrap_or_default();
    if let Some(s) = j.support.first() {
        o = o.union(&s.outlines());
    }
    let mut area = o.offset_with(c.raft_margin, Join::Round);
    if c.raft_smoothing > 0 {
        area = area.offset_with(c.raft_smoothing, Join::Round).offset_with(-c.raft_smoothing, Join::Round);
    }
    let area = area.simplify(&c.simplify_plain());
    let mut out = vec![];
    let total = 1 + c.raft_interface_layers + c.raft_surface_layers;
    let mut z = 0;
    let mut kinds = vec![(S::RaftBase, c.raft_base_thickness, c.raft_base_line_spacing, 0.0)];
    for k in 0..c.raft_interface_layers {
        kinds.push((
            S::RaftInterface,
            c.raft_interface_thickness,
            c.raft_interface_line_spacing,
            if k % 2 == 0 { 45.0 } else { 135.0 },
        ));
    }
    for k in 0..c.raft_surface_layers {
        kinds.push((
            S::RaftSurface,
            c.raft_surface_thickness,
            c.raft_surface_line_spacing,
            if k % 2 == 0 { 0.0 } else { 90.0 },
        ));
    }
    for (k, (style, height, spacing, angle)) in kinds.into_iter().enumerate() {
        z += height;
        let mut p = Planner::new(j, 0, k as i32 - total as i32, z, height);
        p.belt_line = None;
        let w = p.p.styles[style as usize].width;
        let f = infill::generate(
            &area.offset(-w / 2),
            &Pattern {
                kind: "zigzag",
                line_width: w,
                distance: spacing.max(w),
                angle,
                shift: 0,
                z: 0,
                origin: pt(0, 0),
                connect: false,
                simplify: c.simplify_plain(),
            },
            &c.walls(false),
        );
        if k == 0 {
            p.loops(&area.offset(-w / 2).0, style, -1.0);
        }
        p.lines(&f.lines, &order_lines(&f.lines, p.at()), style, 0, -1.0);
        let end = p.last;
        let (plan, comb) = p.done();
        out.push(Planned { plan, comb, end });
    }
    out
}

pub fn raft_height(c: &Cfg) -> C {
    c.raft_base_thickness
        + c.raft_interface_thickness * c.raft_interface_layers
        + c.raft_surface_thickness * c.raft_surface_layers
}

/// How far along the line from `a` it crosses the outlines of `s`, from 0 to 1
fn crossings(a: Pt, ab: V, s: &Shape, cuts: &mut SmallVec<[f64; 8]>) {
    for q in s.iter() {
        for k in 0..q.len() {
            let (u, v) = (q[k], q[(k + 1) % q.len()]);
            let uv = sub(v, u);
            let d = ab.cross(uv);
            if d != 0 {
                let t = sub(u, a).cross(uv) as f64 / d as f64;
                let s = sub(u, a).cross(ab) as f64 / d as f64;
                if t > 0.0 && t < 1.0 && (0.0..=1.0).contains(&s) {
                    cuts.push(t);
                }
            }
        }
    }
}
