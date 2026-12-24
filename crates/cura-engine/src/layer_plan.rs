//! What is printed on a layer, line after line, and the travel in between: CuraEngine's `LayerPlan`, step for step.

use crate::arachne::{Inwards, Line};
use crate::cfg::{Cfg, Cfgs};
use crate::comb::{self, Comb, Later};
use crate::config::{Config, Configs};
use crate::geo::*;
use crate::order::{self, InsetOrder, Order, Path, Seam, WallPart};
use crate::paint::Sight;
use crate::rand::Rand;
use crate::support::{Ends, Loose};
use smallvec::SmallVec;
use std::sync::{Arc, Mutex};

/// `EPSILON`
const EPS: C = 5;

/// `Point3LL`: a spot, and how far above the layer
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct P3 {
    pub p: Pt,
    pub z: i32,
}

impl From<Pt> for P3 {
    fn from(p: Pt) -> P3 {
        P3 { p, z: 0 }
    }
}

impl P3 {
    fn len2(self, o: P3) -> C {
        let z = self.z as C - o.z as C;
        dist2(self.p, o.p) + z * z
    }
    pub fn dist(self, o: P3) -> C {
        near((self.len2(o) as f64).sqrt())
    }
    /// `vSizeMM`
    pub fn mm(self, o: P3) -> f64 {
        let f = |a: i32, b: i32| (a as C - b as C) as f64 / 1000.0;
        let (x, y, z) = (f(self.p.x, o.p.x), f(self.p.y, o.p.y), f(self.z, o.z));
        (x * x + y * y + z * z).sqrt()
    }
    /// Towards `to` by `f` of the way, rounded, then divided
    fn part(self, to: P3, f: f64, d: C) -> P3 {
        let c = |a: i32, b: i32| (a as C + ((b as C - a as C) as f64 * f).round() as C / d) as i32;
        P3 { p: Pt { x: c(self.p.x, to.p.x), y: c(self.p.y, to.p.y) }, z: c(self.z, to.z) }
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
fn mix(a: i32, b: i32, t: f64) -> i32 {
    near(lerp(a as f64, b as f64, t)) as i32
}
pub fn lerp_pt(a: Pt, b: Pt, t: f64) -> Pt {
    Pt { x: mix(a.x, b.x, t), y: mix(a.y, b.y, t) }
}
pub fn lerp_3(a: P3, b: P3, t: f64) -> P3 {
    P3 { p: lerp_pt(a.p, b.p, t), z: mix(a.z, b.z, t) }
}

/// `SpaceFillType`
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fill {
    None,
    Polygons,
    PolyLines,
    Lines,
}

/// `ForceRetract`
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Retract {
    Auto,
    Yes,
    No,
}

pub const OVERHANG: u8 = 1;
pub const BRIDGE: u8 = 2;

/// `OverrideArea`: where lines are printed in another way
#[derive(Clone, Debug)]
pub struct Override {
    pub area: Shape,
    pub attributes: u8,
    pub config: Option<Config>,
    pub speed: f64,
}

/// `TimeMaterialEstimates` of a path
#[derive(Clone, Copy, Debug, Default)]
pub struct Times {
    pub extrude: f64,
    pub unretracted: f64,
    pub retracted: f64,
    pub at_minimum: f64,
    pub at_slowest: f64,
}

impl Times {
    /// `getTotalTime`
    pub fn total(&self) -> f64 {
        self.extrude + self.unretracted + self.retracted
    }
}

/// `GCodePath`
#[derive(Clone, Debug)]
pub struct Trip {
    pub z: C,
    pub config: Config,
    pub mesh: Option<usize>,
    pub flow: f64,
    /// Of the configured line width
    pub width: f64,
    pub spiral: bool,
    pub speed: f64,
    pub pressure: f64,
    pub retract: bool,
    pub unretract_early: bool,
    pub hop: bool,
    pub done: bool,
    /// `retract_for_nozzle_switch` and `perform_prime`
    pub switch: bool,
    pub prime: bool,
    pub travel_to_z: bool,
    pub attributes: u8,
    pub fan: f64,
    pub points: SmallVec<[P3; 2]>,
    pub times: Times,
}

impl Trip {
    pub fn travels(&self) -> bool {
        self.config.travels()
    }
    pub fn volume(&self) -> f64 {
        self.flow * self.width * self.config.volume
    }
    pub fn fan(&self) -> f64 {
        if (0.0..=100.0).contains(&self.fan) {
            self.fan
        } else {
            self.config.fan
        }
    }
}

/// How the parts of a trip are made that are the same for many
#[derive(Clone, Copy)]
struct How {
    z: C,
    flow: f64,
    width: f64,
    spiral: bool,
    speed: f64,
    fan: f64,
    travel_to_z: bool,
    attributes: u8,
}
const PLAIN: How =
    How { z: 0, flow: 1.0, width: 1.0, spiral: false, speed: 1.0, fan: -1.0, travel_to_z: true, attributes: 0 };

/// What `addWall` needs for one group of walls
#[derive(Clone, Copy)]
pub struct WallConfigs<'a> {
    /// For the outer wall and for the others
    pub normal: [&'a Config; 2],
    pub roofing: [&'a Config; 2],
    pub flooring: [&'a Config; 2],
    pub bridge: [&'a Config; 2],
}

impl<'a> WallConfigs<'a> {
    pub fn one(c: &'a Config) -> WallConfigs<'a> {
        WallConfigs { normal: [c; 2], roofing: [c; 2], flooring: [c; 2], bridge: [c; 2] }
    }
}

/// `RetractBeforeOuterWall`
#[derive(Clone, Copy, PartialEq)]
pub enum BeforeOuter {
    Auto,
    Yes,
    No,
    NotFromInfill,
}

/// How a group of walls is ordered and printed
#[derive(Clone)]
pub struct WallJob<'a> {
    pub configs: WallConfigs<'a>,
    /// How far to wipe after an outer wall
    pub wipe: C,
    pub seam: Seam,
    pub middle: Pt,
    pub no_seams: Option<&'a Shape>,
    /// Whether these are the walls of a model, with a scarf seam and speeds of their own
    pub own: bool,
    pub overhang: Option<&'a Inside<'a>>,
    pub paint: Option<&'a Sight>,
    pub longest_first: bool,
    pub before_outer: BeforeOuter,
    pub overrides: &'a [Override],
    /// Which of them this nozzle prints
    pub part: WallPart,
}

impl<'a> WallJob<'a> {
    pub fn new(configs: WallConfigs<'a>, seam: Seam, middle: Pt) -> WallJob<'a> {
        WallJob {
            configs,
            wipe: 0,
            seam,
            middle,
            no_seams: None,
            own: false,
            overhang: None,
            paint: None,
            longest_first: false,
            before_outer: BeforeOuter::Auto,
            overrides: &[],
            part: WallPart::All,
        }
    }
}

/// How `addPolygonsByOptimizer` prints outlines
#[derive(Clone, Copy)]
pub struct Rings<'a> {
    pub seam: Seam,
    pub wipe: C,
    pub spiral: bool,
    pub near: Option<Pt>,
    pub reverse: bool,
    pub own: bool,
    pub paint: Option<&'a Sight>,
    pub overrides: &'a [Override],
}
impl Default for Rings<'_> {
    fn default() -> Self {
        Rings {
            seam: Seam::SHORTEST,
            wipe: 0,
            spiral: false,
            near: None,
            reverse: false,
            own: false,
            paint: None,
            overrides: &[],
        }
    }
}

/// How `addLinesByOptimizer` prints lines
#[derive(Clone)]
pub struct Lines<'a> {
    pub fill: Fill,
    pub optimize_travel: bool,
    pub wipe: C,
    pub near: Option<Pt>,
    pub fan: f64,
    pub overrides: &'a [Override],
    pub reverse: bool,
    pub before: Vec<(u32, u32)>,
    /// Up to which distance travel ignores what is in the way
    pub max_ignored: Option<C>,
    /// How far lines start and end inside, and the ways there
    pub inwards: Option<(C, C, &'a Inwards)>,
}
impl Lines<'_> {
    pub fn new(fill: Fill) -> Self {
        Lines {
            fill,
            optimize_travel: false,
            wipe: 0,
            near: None,
            fan: -1.0,
            overrides: &[],
            reverse: false,
            before: vec![],
            max_ignored: None,
            inwards: None,
        }
    }
}

/// A line with a way from and to the inside, and where it starts
fn with_ways_in(path: &Path, (first, last, ways): (C, C, &Inwards)) -> (Poly, usize) {
    let (p, at) = (&path.points[..], path.start);
    let start = p[at];
    let end = p[if path.closed {
        at
    } else if at == 0 {
        p.len() - 1
    } else {
        0
    }];
    let way = |p: Pt, l: C| if l > 0 { ways.way(p, l) } else { vec![] };
    let mut to = way(start, first);
    let mut back = if last == first && start == end { to.clone() } else { way(end, last) };
    if path.closed {
        to.reverse();
        let first = at + back.len();
        ([&p[..at], &back, &to, &p[at..]].concat(), first)
    } else if at == 0 {
        to.reverse();
        ([&to, p, &back].concat(), 0)
    } else {
        back.reverse();
        let all = [&back, p, &to].concat();
        let first = all.len() - 1;
        (all, first)
    }
}

/// Where a wall runs over air: `BridgeLocation`
#[derive(Clone, Copy)]
struct Bridge {
    from: usize,
    to: usize,
    start: C,
    end: C,
    len: C,
    from_end: C,
    from_start: C,
}

pub struct LayerPlan<'a> {
    pub cs: &'a Cfgs,
    /// The settings of what is being printed: those of the model, or of the nozzle for what is no model
    pub c: &'a Cfg,
    pub chance: Mutex<Rand>,
    /// Not in place: plans are passed about, and Safari has little stack.
    pub configs: Arc<Configs>,
    /// Below zero for a raft
    pub number: C,
    pub z: C,
    pub thickness: C,
    /// The nozzle in use, and that at the end of the layer before
    pub nozzle: usize,
    before: usize,
    /// What was printed with other nozzles before: `extruder_plans_`, all but the last
    pub done: Vec<(usize, Vec<Trip>, usize)>,
    pub trips: Vec<Trip>,
    /// By nozzle, whether its skirt and its part of the prime tower are there
    pub skirted: Vec<bool>,
    /// The models and parts that have their infill, in this order
    pub filled: Vec<(usize, usize)>,
    pub primed: Vec<bool>,
    /// Where the nozzle is after what is planned so far
    pub last: Option<P3>,
    pub first_to: Option<Pt>,
    pub first_inside: bool,
    /// Acceleration and jerk of the first line
    pub first_how: Option<(f64, f64)>,
    was_inside: bool,
    is_inside: bool,
    pub mesh: Option<usize>,
    /// `comb_boundary_minimum_` and `comb_boundary_preferred_`
    least: Arc<Later<'a>>,
    pub best: Shape,
    comb: Option<Comb<'a>>,
    /// `boundary` of `addLinesByOptimizer`
    wide: Option<Shape>,
    pub bridges: Shape,
    bridge_bounds: Box2,
    pub seam_overhang: Shape,
    pub roofing: Shape,
    pub flooring: Shape,
}

impl<'a> LayerPlan<'a> {
    pub fn new(
        cs: &'a Cfgs,
        nozzle: usize,
        number: C,
        z: C,
        thickness: C,
        (least, best): (Arc<Later<'a>>, Shape),
        comb: impl FnOnce(Arc<Later<'a>>, &Shape) -> Comb<'a>,
    ) -> LayerPlan<'a> {
        let combs = cs.all.retraction_combing != "off" && cs.all.retraction_combing_avoid_distance > 0;
        LayerPlan {
            configs: Arc::new(Configs::new(cs, number, thickness)),
            chance: Mutex::new(Rand::new(number)),
            cs,
            c: &cs.nozzles[nozzle],
            nozzle,
            before: nozzle,
            done: vec![],
            skirted: vec![false; cs.nozzles.len()],
            filled: vec![],
            primed: vec![false; cs.nozzles.len()],
            number,
            z,
            thickness,
            trips: vec![],
            last: None,
            first_to: None,
            first_inside: false,
            first_how: None,
            was_inside: true,
            is_inside: false,
            mesh: None,
            comb: combs.then(|| comb(least.clone(), &best)),
            least,
            best,
            wide: None,
            bridges: Shape::new(),
            bridge_bounds: Box2::default(),
            seam_overhang: Shape::new(),
            roofing: Shape::new(),
            flooring: Shape::new(),
        }
    }

    pub fn set_inside(&mut self, inside: bool) {
        self.is_inside = inside;
    }
    pub fn set_bridges(&mut self, s: Shape) {
        self.bridge_bounds = s.bounds();
        self.bridges = s;
    }
    /// The settings of the nozzle in use
    pub fn tool(&self) -> &'a Cfg {
        &self.cs.nozzles[self.nozzle]
    }
    /// `mesh_or_extruder_settings`
    fn own(&self) -> &'a Cfg {
        self.mesh.map_or(self.tool(), |m| &self.cs.models[m])
    }
    pub fn at(&self) -> Pt {
        let c = self.tool();
        self.last.map_or(pt(c.layer_start_x, c.layer_start_y), |p| p.p)
    }
    /// `setMesh`
    pub fn set_model(&mut self, m: Option<usize>) {
        self.mesh = m;
        self.c = self.own();
    }

    /// `setExtruder`
    pub fn switch(&mut self, nozzle: usize) -> bool {
        if nozzle == self.nozzle {
            return false;
        }
        self.set_inside(false);
        // An absolute spot is given for the nozzle, the other from where it is.
        let spot = |absolute: bool, x: C, y: C, c: &Cfg, at: Pt| {
            if absolute {
                pt(x + c.machine_nozzle_offset_x, y + c.machine_nozzle_offset_y)
            } else {
                add(at, V { x, y })
            }
        };
        let c = self.tool();
        if c.machine_extruder_end_pos_abs || self.last.is_some() {
            let (x, y) = (c.machine_extruder_end_pos_x, c.machine_extruder_end_pos_y);
            self.travel(spot(c.machine_extruder_end_pos_abs, x, y, c, self.at()));
            self.trips.last_mut().unwrap().switch = true;
        }
        // An empty one is taken over, and there is still another one after it.
        let last = if self.trips.is_empty() { nozzle } else { self.nozzle };
        // One without anything counts for the next nozzle, but goes on by the settings of its own.
        self.done.push((last, std::mem::take(&mut self.trips), self.nozzle));
        self.nozzle = nozzle;
        let c = self.tool();
        self.c = c;
        if c.machine_extruder_start_pos_abs || self.last.is_some() {
            let (x, y) = (c.machine_extruder_start_pos_x, c.machine_extruder_start_pos_y);
            self.last = Some(spot(c.machine_extruder_start_pos_abs, x, y, c, self.at()).into());
        }
        if let Some(comb) = &mut self.comb {
            comb.switch(c.travel_avoid_other_parts, c.travel_avoid_supports);
        }
        true
    }

    /// `planPrime`
    pub fn prime(&mut self, wipe: C) {
        self.close();
        self.go(add(self.at(), V { x: 0, y: wipe }));
        let t = self.trips.last_mut().unwrap();
        (t.retract, t.hop, t.prime) = (false, false, true);
        self.close();
    }
    fn close(&mut self) {
        if let Some(t) = self.trips.last_mut() {
            t.done = true;
        }
    }

    /// `getLatestPathWithConfig`
    fn trip(&mut self, config: &Config, h: &How) -> &mut Trip {
        let same = self.trips.last().is_some_and(|t| {
            !t.done
                && t.flow == h.flow
                && t.width == h.width
                && t.speed == h.speed
                && t.z == h.z
                && t.mesh == self.mesh
                && t.attributes == h.attributes
                && t.config == *config
        });
        if !same {
            self.trips.push(Trip {
                z: h.z,
                config: *config,
                mesh: self.mesh,
                flow: h.flow,
                width: h.width,
                spiral: h.spiral,
                speed: h.speed,
                pressure: 1.0,
                retract: false,
                unretract_early: false,
                hop: false,
                done: false,
                switch: false,
                prime: false,
                travel_to_z: h.travel_to_z,
                attributes: h.attributes,
                fan: -1.0,
                points: SmallVec::new(),
                times: Times::default(),
            });
        }
        self.trips.last_mut().unwrap()
    }

    /// `moveInsideCombBoundary`
    pub fn move_inside(&mut self, d: C, part: Option<&Shape>) {
        self.move_inside_on(d, part, false);
    }
    fn move_inside_on(&mut self, d: C, part: Option<&Shape>, on_trip: bool) {
        let mut p = self.at();
        if comb::move_to(&self.best, &mut p, d, 2000 * 2000) {
            comb::move_to(&self.best, &mut p, d, 2000 * 2000);
            if self.best.inside(p) && part.is_none_or(|s| s.inside(p)) {
                if on_trip {
                    self.trips.last_mut().unwrap().points.push(p.into());
                    self.last = Some(p.into());
                } else {
                    self.go(p);
                }
                self.close();
            }
        }
    }

    /// `addTravel_simple`
    pub fn go(&mut self, p: Pt) {
        if self.last.is_none() {
            self.first_to = Some(p);
            self.first_inside = self.is_inside;
        }
        let travel = self.configs.travel[self.nozzle];
        // Without a travel of its own yet, one that has no height of its own is made.
        self.trip(&travel, &How { flow: 1.0, ..PLAIN }).points.push(p.into());
        self.last = Some(p.into());
    }

    pub fn travel(&mut self, p: Pt) {
        self.travel_with(p, Retract::Auto, 0, None);
    }

    /// `addTravel`
    pub fn travel_with(&mut self, p: Pt, force: Retract, z: C, max_ignored: Option<C>) {
        let c = self.own();
        let config = self.configs.travel[self.nozzle];
        self.trip(&config, &How { z, ..PLAIN });
        let first = self.last.is_none();
        let from = self.at();
        // Whether this is long enough to retract for
        let long = !shorter(sub(from, p), c.retraction_min_travel);
        let (mut retract, mut hop, mut early) = {
            let t = self.trips.last().unwrap();
            (t.retract, t.hop, t.unretract_early)
        };
        // Right after a tool change the nozzle may just hop.
        let changed = self.trips.len() == 1 && (!self.done.is_empty() || self.before != self.nozzle);
        let mut skip_comb = changed && c.retraction_hop_after_extruder_switch;
        if first {
            skip_comb = true;
            self.first_to = Some(p);
            self.first_inside = self.is_inside;
            if self.number == 0 && c.retraction_enable && c.retraction_hop_enabled {
                (retract, hop) = (true, true);
            }
            self.close();
        } else if force == Retract::Yes && long {
            retract = true;
            if self.comb.is_none() {
                hop = c.retraction_hop_enabled;
            }
        }
        let mut combed = false;
        if let Some(comb) = self.comb.as_mut().filter(|_| !skip_comb) {
            let ignored = max_ignored.unwrap_or(c.machine_nozzle_tip_outer_diameter) / 2 * 2;
            let hops = (c.retraction_hop_enabled, c.retraction_hop_only_when_collides);
            let w = comb.calc(from, p, self.was_inside, self.is_inside, ignored, hops);
            combed = w.ok;
            if combed {
                let mut lifts = retract || ((w.ways.len() > 1 || w.retract) && c.retraction_enable);
                if !lifts && (w.through_air || w.ways.iter().any(|w| w.crosses)) {
                    lifts = c.retraction_enable;
                }
                let least = c.meshfix_maximum_travel_resolution * c.meshfix_maximum_travel_resolution;
                let points = &mut self.trips.last_mut().unwrap().points;
                let mut far = 0;
                let mut at = from;
                for w in w.ways.iter().filter(|w| !w.p.is_empty()) {
                    for &q in &w.p {
                        if points.last().is_none_or(|l| dist2(l.p, q) > least) {
                            points.push(q.into());
                            far += dist(at, q);
                            at = q;
                        }
                    }
                    far += dist(at, p);
                    let max = c.retraction_combing_max_distance;
                    retract = lifts || (max > 0 && far > max && c.retraction_enable);
                }
                early = retract && w.unretract_early;
            }
        }
        if force == Retract::No {
            retract = false;
        }
        if !first && !long {
            (retract, hop) = (false, false);
        }
        if !combed && !first && long {
            if self.was_inside {
                self.move_inside_on(self.inner_width(), None, true);
            }
            retract = c.retraction_enable;
            hop = c.retraction_enable && c.retraction_hop_enabled;
        }
        let t = self.trips.last_mut().unwrap();
        (t.retract, t.hop, t.unretract_early) = (retract, hop, early);
        t.done = true;
        t.points.push(p.into());
        self.last = Some(p.into());
        self.was_inside = self.is_inside;
    }

    /// The width of the innermost wall
    pub fn inner_width(&self) -> C {
        let c = self.own();
        let w = if c.wall_line_count > 1 { c.wall_line_width_x } else { c.wall_line_width_0 };
        if self.number == 0 {
            (w as f64 * c.initial_layer_line_width_factor) as C
        } else {
            w
        }
    }

    /// `addExtrusionMove`
    fn line(&mut self, p: P3, config: &Config, h: &How) {
        let t = self.trip(config, &How { z: config.z, ..*h });
        t.points.push(p);
        t.fan = h.fan;
        if self.first_how.is_none() {
            self.first_how = Some((config.accel, config.jerk));
        }
        self.last = Some(p);
    }
    fn line_over(&mut self, p: P3, config: &Config, areas: &[Override], h: &How) {
        match self.last {
            Some(from) if !areas.is_empty() => {
                for (p, area) in split_segment(from, p, areas) {
                    match area.map(|i| &areas[i]) {
                        Some(a) => {
                            let h = How { speed: h.speed * a.speed, attributes: a.attributes, ..*h };
                            self.line(p, a.config.as_ref().unwrap_or(config), &h);
                        }
                        None => self.line(p, config, h),
                    }
                }
            }
            _ => self.line(p, config, h),
        }
    }

    /// `addSkinExtrusion`: a wall line that is partly part of the surface
    fn wall_on_skin(&mut self, a: P3, b: P3, mask: &Shape, on: &Config, off: &Config, areas: &[Override], mut h: How) {
        let mut cuts: Vec<(C, Pt)> = vec![];
        let mut add = |q: Pt| {
            let d = dist2(q, a.p);
            if let Err(i) = cuts.binary_search_by_key(&d, |c| c.0) {
                cuts.insert(i, (d, q));
            }
        };
        for l in mask.cut_lines(&[vec![a.p, b.p]], false) {
            add(l[0]);
            add(l[l.len() - 1]);
        }
        let mut inside = cuts.first().is_some_and(|c| c.1 == a.p);
        if inside {
            cuts.remove(0);
        }
        let d = dist2(b.p, a.p);
        if let Err(i) = cuts.binary_search_by_key(&d, |c| c.0) {
            cuts.insert(i, (d, b.p));
        }
        let long = dist(b.p, a.p);
        let mut at = a.p;
        for (_, q) in cuts {
            if (q == b.p && b.z == 0) || dist2(q, at) > EPS * EPS {
                let mut to = P3 { p: q, z: a.z };
                if b.z != a.z {
                    to.z += mix(0, b.z - a.z, dist(q, a.p) as f64 / long as f64);
                }
                self.line_over(to, if inside { on } else { off }, areas, &h);
                h.travel_to_z = false;
            }
            inside = !inside;
            at = q;
        }
    }

    /// `addWipeTravel`
    fn wipe(&mut self, w: &[Junct], d: C, backwards: bool, start: usize, from: Pt) {
        if w.len() < 2 || d <= 0 {
            return;
        }
        let n = w.len();
        let (mut went, mut i, mut at) = (0, start, from);
        while went < d {
            i = if backwards { (i + n - 1) % n } else { (i + 1) % n };
            if i == start && went == 0 {
                break;
            }
            let to = w[i].0;
            let l = dist(to, at);
            if went + l >= d {
                self.go(add(at, sub(to, at).normal(d - went)));
            } else {
                self.go(to);
            }
            went += l;
            at = to;
        }
        self.close();
    }

    /// `addPolygonsByOptimizer`
    pub fn rings(&mut self, s: &Shape, config: &Config, r: &Rings) {
        if s.is_empty() {
            return;
        }
        let from = r.near.unwrap_or(self.at());
        let mut o = Order { paint: r.paint, chance: Some(&self.chance), ..Order::new(from, r.seam) };
        let paths = o.optimize(s.iter().enumerate().map(|(i, p)| Path::new(&p[..], i, true)).collect());
        self.rings_in_order(paths, config, r);
    }

    /// `addInfillPolygonsByOptimizer`, without a move inwards at the ends
    pub fn infill_rings(&mut self, s: &Shape, config: &Config, near: Option<Pt>, reverse: bool) {
        if s.is_empty() {
            return;
        }
        let mut o = Order { reverse, ..Order::new(near.unwrap_or(self.at()), Seam::SHORTEST) };
        let paths = o.optimize(s.iter().enumerate().map(|(i, p)| Path::new(&p[..], i, true)).collect());
        self.travel(paths[0].points[paths[0].start]);
        self.rings_in_order(paths, config, &Rings::default());
    }

    /// The same if lines have ways inwards at their ends: rings become lines, which are still to be printed. `shut` as
    /// in `Filled`.
    pub fn opened_rings(&self, s: &Shape, shut: &[bool], near: Option<Pt>, reverse: bool) -> Vec<Poly> {
        if s.is_empty() {
            return vec![];
        }
        let mut o = Order { reverse, ..Order::new(near.unwrap_or(self.at()), Seam::SHORTEST) };
        let paths = o.optimize(s.iter().enumerate().map(|(i, p)| Path::new(&p[..], i, true)).collect());
        let open = |p: &Path| {
            let mut l = s.0[p.id].clone();
            let shut = shut[p.id];
            if l.len() >= 3 + shut as usize && p.start > 0 && p.start < l.len() {
                if shut {
                    l.pop();
                }
                let k = p.start.min(l.len());
                l.rotate_left(k);
                if shut {
                    l.push(l[0]);
                }
            }
            if !shut {
                l.push(l[0]);
            }
            l
        };
        paths.iter().map(open).collect()
    }

    fn rings_in_order(&mut self, mut paths: Vec<Path>, config: &Config, r: &Rings) {
        if r.reverse {
            paths.reverse();
        }
        for p in paths {
            // `addPolygon`
            let ring: Vec<Junct> = p.points.iter().map(|&q| (q, config.width as i32)).collect();
            self.travel_with(ring[p.start].0, Retract::Auto, config.z, None);
            let w = SplitWall {
                points: &ring,
                line: None,
                start: p.start,
                closed: true,
                backwards: p.backwards,
                small: false,
                own: r.own,
                retract: Retract::Auto,
            };
            let h = How { spiral: r.spiral, travel_to_z: false, ..PLAIN };
            let end = self.split_wall(&w, config, |s, seg| {
                s.line_over(seg.to, config, r.overrides, &How { width: seg.width, speed: seg.speed, ..h });
            });
            if ring.len() > 2 {
                self.wipe(&ring, r.wipe, p.backwards, end.0, end.1);
            }
        }
    }

    /// `InsetOrderOptimizer::addToLayer`
    pub fn walls(&mut self, sorted: Vec<order::Wall>, j: &WallJob) -> bool {
        let c = self.c;
        let mut force = match j.before_outer {
            BeforeOuter::Auto => Retract::Auto,
            BeforeOuter::Yes => Retract::Yes,
            BeforeOuter::No | BeforeOuter::NotFromInfill => Retract::No,
        };
        let any = !sorted.is_empty();
        for w in sorted {
            let l = &w.line;
            let outer = l.inset == 0;
            let k = !outer as usize;
            let turned = c.material_alternate_walls && ((l.inset % 2 != 0) != (self.number % 2 != 0));
            let backwards = w.backwards != turned;
            let start = if turned { l.j.len() - (w.start + 1) } else { w.start };
            self.set_inside(true);
            let ring: Vec<Junct> = l.j.iter().map(|j| (j.p, j.w)).collect();
            let s = SplitWall {
                points: &ring,
                line: Some(l),
                start,
                closed: w.closed,
                backwards,
                small: outer,
                own: j.own && outer,
                retract: if outer { force } else { Retract::Auto },
            };
            let cs = WallConfigs {
                normal: [j.configs.normal[k]; 2],
                roofing: [j.configs.roofing[k]; 2],
                flooring: [j.configs.flooring[k]; 2],
                bridge: [j.configs.bridge[k]; 2],
            };
            let mut volume = MAX_NON_BRIDGE;
            let config = *cs.normal[0];
            let end = self.split_wall(&s, &config, |s, seg| s.wall_line(seg, &cs, &mut volume, j.overrides));
            if ring.len() >= 2 && w.closed {
                let wipe = if outer && !l.odd { j.wipe } else { 0 };
                self.wipe(&ring, wipe, backwards, end.0, end.1);
            }
            if j.before_outer == BeforeOuter::NotFromInfill {
                force = Retract::Auto;
            }
        }
        any
    }

    /// The order of walls that have the same nozzle: `InsetOrderOptimizer::optimize`
    pub fn sort_walls(&self, paths: &[Vec<Line>], j: &WallJob) -> Vec<order::Wall> {
        let c = self.c;
        let direction = if self.number == 0 { &c.initial_layer_inset_direction } else { &c.inset_direction };
        InsetOrder {
            from: self.at(),
            seam: j.seam,
            middle: j.middle,
            outer_first: direction == "outside_in",
            by_inset: !c.optimize_wall_printing_order,
            group_outer: c.group_outer_walls,
            on_corners: c.z_seam_on_vertex,
            no_seams: j.no_seams,
            overhang: j.overhang,
            paint: j.paint,
            longest_first: j.longest_first,
            chance: Some(&self.chance),
            part: j.part,
        }
        .sort(paths)
    }
    pub fn sort_and_print(&mut self, paths: &[Vec<Line>], j: &WallJob) -> bool {
        let sorted = self.sort_walls(paths, j);
        self.walls(sorted, j)
    }

    /// `addWallLine`
    fn wall_line(&mut self, s: &Segment, cs: &WallConfigs, volume: &mut f64, areas: &[Override]) {
        let (normal, bridge) = (cs.normal[0], cs.bridge[0]);
        let h = How { width: s.width, travel_to_z: s.travel_to_z, ..PLAIN };
        let on_skin = |mask: &Shape, c: &Config| {
            c != normal && (comb::hits(mask, s.from.p, s.to.p) || mask.inside_or(s.to.p, true))
        };
        if on_skin(&self.roofing, cs.roofing[0]) {
            let mask = std::mem::take(&mut self.roofing);
            self.wall_on_skin(s.from, s.to, &mask, cs.roofing[0], normal, areas, h);
            self.roofing = mask;
        } else if self.bridges.is_empty() {
            self.line_over(s.to, normal, areas, &How { speed: s.speed, ..h });
        } else if !s.bridges.is_empty() {
            let mut run = Run { at: s.from, speed: s.speed, to_bridge: s.to_bridge as f64 };
            for &(a, b) in s.bridges {
                let (a, b) = (lerp_3(s.from, s.to, a), lerp_3(s.from, s.to, b));
                self.beside_bridge(a, &mut run, normal, bridge, volume, areas, &h);
                self.line(b, bridge, &How { attributes: BRIDGE, ..h });
                *volume = 0.0;
                run.at = b;
                run.speed = (bridge.speed / normal.speed).clamp(0.5, 1.0);
            }
            self.beside_bridge(s.to, &mut run, normal, bridge, volume, areas, &h);
        } else if on_skin(&self.flooring, cs.flooring[0]) {
            let mask = std::mem::take(&mut self.flooring);
            self.wall_on_skin(s.from, s.to, &mask, cs.flooring[0], normal, areas, h);
            self.flooring = mask;
        } else {
            let mut run = Run { at: s.from, speed: s.speed, to_bridge: s.to_bridge as f64 };
            self.beside_bridge(s.to, &mut run, normal, bridge, volume, areas, &h);
        }
    }

    /// `addNonBridgeLine`: with less pressure in the nozzle when a bridge begins, and slowly faster after one
    #[allow(clippy::too_many_arguments)]
    fn beside_bridge(
        &mut self,
        end: P3,
        run: &mut Run,
        normal: &Config,
        bridge: &Config,
        volume: &mut f64,
        areas: &[Override],
        h: &How,
    ) {
        let mut left = run.at.dist(end);
        while left > EPS {
            let mut to = if run.speed == 1.0 || (left as f64) < 1000.0 { end } else { run.at.part(end, 1000.0, left) };
            let flow = if run.speed > 1.0 { h.flow * (1.0 / run.speed) } else { h.flow };
            let how = How { flow, speed: run.speed, ..*h };
            if run.to_bridge > 0.0 {
                let slow = (bridge.speed * bridge.flow) / (normal.speed * normal.flow);
                let coast = volume.min(MAX_NON_BRIDGE) * (1.0 - slow) * self.c.bridge_wall_coast / 40.0;
                if run.to_bridge - left as f64 <= coast {
                    to = end;
                }
                let len = run.at.dist(to);
                if coast > 0.0 && run.to_bridge - len as f64 <= coast {
                    if len as f64 - coast > EPS as f64 {
                        self.line_over(to.part(run.at, coast, len), normal, areas, &how);
                    }
                    self.line(to, normal, &How { flow: 0.0, travel_to_z: true, ..how });
                } else {
                    self.line_over(to, normal, areas, &how);
                }
                run.to_bridge -= len as f64;
            } else {
                self.line_over(to, normal, areas, &how);
            }
            *volume += run.at.dist(to) as f64 * flow * h.width * run.speed * normal.speed;
            run.at = to;
            run.speed = 1.0 - (1.0 - run.speed) * 0.75;
            if run.speed >= 0.9 {
                run.speed = 1.0;
            }
            left = run.at.dist(end);
        }
    }

    /// `addWallWithScarfSeam`. Gives the corner before the last and where the wall ended.
    fn split_wall(&mut self, w: &SplitWall, config: &Config, mut f: impl FnMut(&mut Self, &Segment)) -> (usize, Pt) {
        let c = self.c;
        if w.points.is_empty() {
            return (w.start, pt(0, 0));
        }
        let p = w.points;
        let closing = if w.closed { dist(p[0].0, p[p.len() - 1].0) } else { 0 };
        let length = p.windows(2).map(|w| dist(w[1].0, w[0].0)).sum::<C>() + closing;
        let small =
            c.small_feature_max_length > 0 && (self.number == 0 || w.small) && length < c.small_feature_max_length;
        let slow = if self.number == 0 { c.small_feature_speed_factor_0 } else { c.small_feature_speed_factor };
        let scarfed = w.own && w.closed && self.number > 0;
        let scarf = length.min(if scarfed { c.scarf_joint_seam_length } else { 0 });
        let up = if scarfed { c.scarf_joint_seam_start_height_ratio } else { 1.0 };
        let top = config.speed;
        let ramp = |ratio: f64, accel: f64| {
            let v = top * ratio;
            if w.own && ratio < 1.0 {
                crate::mesh::micron((top * top - v * v) / (2.0 * accel))
            } else {
                0
            }
        };
        let s = Split {
            length,
            small: small.then(|| slow.max(self.tool().cool_min_speed / top)),
            scarf,
            scarf_z: (-(1.0 - up) * self.thickness as f64) as C as i32,
            start: if w.own { c.wall_0_start_speed_ratio } else { 1.0 },
            end: if w.own { c.wall_0_end_speed_ratio } else { 1.0 },
            faster: ramp(c.wall_0_start_speed_ratio, (c.wall_0_acceleration as C) as f64),
            slower: ramp(c.wall_0_end_speed_ratio, (c.wall_0_deceleration as C) as f64),
        };
        let end = self.split_wall_pass(w, &s, config, false, &mut f);
        if scarf > 0 {
            return self.split_wall_pass(w, &s, config, true, &mut f);
        }
        end
    }

    /// `addSplitWall`
    fn split_wall_pass(
        &mut self,
        w: &SplitWall,
        s: &Split,
        config: &Config,
        closure: bool,
        f: &mut impl FnMut(&mut Self, &Segment),
    ) -> (usize, Pt) {
        let c = self.c;
        let p = w.points;
        let n = p.len();
        let turn = if w.backwards { n - 1 } else { 1 };
        let nominal = config.width;
        let bridged = !self.bridges.is_empty() && w.line.is_some();
        let (mut to_bridges, mut over_air) = (vec![], vec![]);
        if bridged {
            let b = self.find_bridges(p, w.closed, w.start, nominal / 2, w.backwards);
            to_bridges = next_bridge(p, w.start, &b, w.backwards);
            over_air = bridge_parts(p, &b, w.backwards);
        }
        let max_area = (c.meshfix_maximum_extrusion_area_deviation as C).max(1);
        let max_length = c.meshfix_maximum_resolution.max(1);
        let mut to_bridge: Option<C> = None;
        let (mut p0, mut w0) = p[w.start];
        let mut first = !closure;
        let mut from: P3 = p0.into();
        if !closure && s.scarf > 0 {
            from.z = s.scarf_z;
        }
        let mut went = 0;
        let (mut faster_from, mut slower_from) = (0.0, 0.0);
        let slowing_at = s.length - s.slower;
        let mut to: P3 = p0.into();
        let mut previous = w.start;
        let mut goes_on = true;
        let count = if w.closed { n + 1 } else { n };
        let mut i = w.start;
        for _ in 1..count {
            if !goes_on {
                break;
            }
            previous = i;
            i = (i + turn) % n;
            let (p1, w1) = p[i];
            let mut done = 0;
            if bridged && to_bridge.is_none() {
                to_bridge = Some(to_bridges[i]);
            }
            if first {
                self.travel_with(p0, w.retract, 0, None);
                first = false;
            }
            let wider = w1 as C - w0 as C;
            let v = sub(p1, p0);
            let long = v.len();
            let off = wider.abs() * long / 4;
            let pieces = ((off + max_area - 1) / max_area).min(long / max_length).max(1);
            let piece = (long + pieces / 2) / pieces;
            for k in 0..pieces {
                if !goes_on {
                    break;
                }
                let middle = (k as f64 + 0.5) / pieces as f64;
                let width = near(w0 as f64 + middle * wider as f64);
                let width = width as f64 / nominal as f64;
                if let Some(slow) = s.small.filter(|_| !closure) {
                    let q = add(p0, v.normal(piece * (k + 1)));
                    self.line(q.into(), config, &How { width, speed: slow, ..PLAIN });
                    continue;
                }
                let mut left = piece;
                while left > 0 && goes_on {
                    let mut until = went + left;
                    let scarfing = went < s.scarf;
                    if scarfing {
                        until = until.min(s.scarf).min(went + c.scarf_split_distance);
                    }
                    let faster = !closure && went < s.faster;
                    if faster {
                        until = until.min(s.faster).min(went + c.wall_0_speed_split_distance);
                    }
                    let mut slower = false;
                    if !closure && s.slower > 0 {
                        slower = went >= slowing_at;
                        until = until.min(if slower { went + c.wall_0_speed_split_distance } else { slowing_at });
                    }
                    let step = until - went;
                    to = lerp_pt(p0, p1, (done + step) as f64 / long as f64).into();
                    if scarfing && !closure {
                        let t = until as f64 / s.scarf as f64;
                        to.z = near(lerp(s.scarf_z as f64, 0.0, t)) as i32;
                    }
                    let mut speed = 1.0;
                    let mut faster_to = 1.0;
                    if faster {
                        faster_to = until as f64 / s.faster as f64;
                        speed = lerp(s.start, 1.0, (faster_from + faster_to) / 2.0);
                    }
                    let mut slow = if closure { s.end } else { 1.0 };
                    let mut slower_to = 0.0;
                    if slower {
                        slower_to = 1.0 - (s.length - until) as f64 / s.slower as f64;
                        slow = lerp(1.0, s.end, (slower_from + slower_to) / 2.0);
                    }
                    let seg = Segment {
                        // The part over air is looked up one corner back whichever way the wall is printed,
                        // as in the original.
                        bridges: if bridged { &over_air[(i + n - 1) % n] } else { &[] },
                        from,
                        to,
                        speed: speed * slow,
                        width,
                        to_bridge: to_bridge.unwrap_or(0),
                        travel_to_z: went == 0,
                    };
                    f(self, &seg);
                    went = until;
                    done += step;
                    left -= step;
                    from = to;
                    (faster_from, slower_from) = (faster_to, slower_to);
                    if closure {
                        goes_on = went < s.scarf;
                    }
                }
            }
            if let Some(d) = to_bridge.filter(|&d| d > 0) {
                to_bridge = (done < d).then(|| d - done);
            }
            (p0, w0) = (p1, w1);
        }
        (previous, to.p)
    }

    /// `findBridgingSections`
    fn find_bridges(&self, p: &[Junct], closed: bool, start: usize, anchor: C, backwards: bool) -> Vec<Bridge> {
        let mask = &self.bridges;
        let n = p.len();
        let turn = if backwards { n - 1 } else { 1 };
        let mut found: Vec<Bridge> = vec![];
        let (mut from_start, mut from_end) = (0, 0);
        let steps = if closed {
            n
        } else if backwards {
            start
        } else {
            n - start
        };
        let mut i = start;
        for _ in 0..steps {
            let (from, to) = (i, (i + turn) % n);
            i = to;
            let (a, b) = (p[from].0, p[to].0);
            let long = dist(b, a);
            if !self.bridge_bounds.hit(&Box2::of([&a, &b])) {
                from_start += long;
                from_end += long;
                continue;
            }
            let mut cut = mask.cut_lines(&[vec![a, b]], false);
            if !comb::hits(mask, a, b) {
                from_end += long;
                if !cut.is_empty() {
                    found.push(Bridge { from, to, start: 0, end: long, len: long, from_end: long, from_start });
                    from_end = 0;
                }
                from_start += long;
                continue;
            }
            cut.sort_by_key(|l| dist2(l[0], a).min(dist2(l[1], a)));
            for l in cut {
                let (b0, b1) = if dist2(l[0], a) < dist2(l[1], a) { (l[0], l[1]) } else { (l[1], l[0]) };
                if dist2(b1, b0) < EPS * EPS {
                    continue;
                }
                let (s, e, r) = (dist(b0, a), dist(b1, a), dist(b, b1));
                found.push(Bridge {
                    from,
                    to,
                    start: s,
                    end: e,
                    len: long - (s + r),
                    from_end: r,
                    from_start: from_start + s,
                });
            }
            from_start += long;
            from_end = found.last().map_or(0, |b| b.from_end);
        }
        let mut out = vec![];
        let mut keep = |b: Bridge| {
            if b.len < self.c.bridge_wall_min_length {
                return;
            }
            let next = (b.from + turn) % n;
            let s = add(p[b.from].0, sub(p[next].0, p[b.from].0).normal(b.start));
            let last = p[(b.to + n - turn) % n].0;
            let e = add(last, sub(p[b.to].0, last).normal(b.end));
            let mut i = next;
            while i != b.to {
                if dist_line(p[i].0, s, e) > self.c.bridge_wall_max_deviation {
                    return;
                }
                i = (i + turn) % n;
            }
            out.push(b);
        };
        let mut now: Option<Bridge> = None;
        let mut skipped = 0;
        for b in found {
            match &mut now {
                Some(k) => {
                    let gap = b.from_start - (k.from_start + k.len);
                    if gap < anchor {
                        (k.to, k.end, k.from_end) = (b.to, b.end, b.from_end);
                        k.len += b.len + gap;
                    } else {
                        keep(*k);
                        now = Some(b);
                    }
                }
                None if b.from_start - skipped > anchor => now = Some(b),
                None => skipped += b.len,
            }
        }
        if let Some(b) = now.filter(|_| from_end >= anchor) {
            keep(b);
        }
        out
    }

    /// `addLinesByOptimizer`
    pub fn lines(&mut self, lines: &[Poly], config: &Config, l: &Lines) {
        let paths = lines.iter().enumerate().map(|(i, p)| Path::new(&p[..], i, false)).collect();
        self.lines_from(paths, true, |_| 2, config, l);
    }
    /// The same for lines that may be closed
    pub fn loose(&mut self, lines: &[&Loose], config: &Config, l: &Lines) {
        let paths = lines.iter().enumerate().map(|(i, p)| Path::new(&p.p[..], i, p.ends != Ends::Open)).collect();
        let least = |i: usize| match lines[i].ends {
            Ends::Open => 2,
            Ends::Shut => 4,
            Ends::Polygon => 3,
        };
        self.lines_from(paths, false, least, config, l);
    }

    fn lines_from(
        &mut self,
        paths: Vec<Path>,
        detect_loops: bool,
        least: impl Fn(usize) -> usize,
        config: &Config,
        l: &Lines,
    ) {
        if paths.is_empty() {
            return;
        }
        if l.optimize_travel && self.wide.is_none() {
            let more = |c: &Cfg| c.skin_overlap_mm.max(c.infill_overlap_mm).max(0);
            let more = self.cs.models.iter().map(more).max().unwrap_or(0);
            let far = if self.number >= 0 { more + 100 } else { 0 };
            let s = Simplify { resolution: 100, deviation: 100, area_deviation: 0 };
            let least = self.least.get();
            self.wide = Some(if least.is_empty() { Shape::new() } else { least.offset(far).simplify(&s) });
        }
        let ordered = Order {
            detect_loops,
            boundary: self.wide.as_ref().filter(|_| l.optimize_travel),
            reverse: l.reverse,
            before: l.before.clone(),
            ..Order::new(l.near.unwrap_or(self.at()), Seam::SHORTEST)
        }
        .optimize(paths);
        self.lines_in_order(&ordered, least, config, l);
    }

    /// `addLinesInGivenOrder`
    fn lines_in_order(&mut self, paths: &[Path], least: impl Fn(usize) -> usize, config: &Config, l: &Lines) {
        let half = config.width / 2;
        let how = How { fan: l.fan, ..PLAIN };
        let none = How { flow: 0.0, ..how };
        for (k, path) in paths.iter().enumerate() {
            if path.points.len() < least(path.id) {
                continue;
            }
            let longer = l.inwards.map(|w| with_ways_in(path, w));
            let (p, first) = longer.as_ref().map_or((&path.points[..], path.start), |l| (&l.0[..], l.1));
            let n = p.len();
            let start = p[first];
            if dist2(self.at(), start) < half * half {
                self.line_over(start.into(), config, l.overrides, &none);
            } else {
                if config.z != 0 {
                    self.travel(self.at());
                }
                self.travel_with(start, Retract::Auto, 0, l.max_ignored);
            }
            let mut p0 = start;
            for i in 0..n {
                let p1 = if path.closed {
                    p[(first + i + 1) % n]
                } else if first == 0 {
                    p[i]
                } else {
                    p[first - i]
                };
                if dist2(p1, p0) >= EPS * EPS {
                    self.line_over(p1.into(), config, l.overrides, &how);
                    p0 = p1;
                }
            }
            if l.wipe != 0 && length(p, false) > config.width * 2 {
                let (p1, p0) = if first == 0 { (p[n - 1], p[n.max(2) - 2]) } else { (p[0], p[1.min(n - 1)]) };
                let wide = config.width * config.width * 4;
                let near = paths.get(k + 1).is_some_and(|q| dist2(q.points[q.start], p1) <= wide);
                if !near {
                    self.line_over(add(p1, sub(p1, p0).normal(l.wipe)).into(), config, l.overrides, &none);
                }
            }
        }
    }
    /// `addLinesMonotonic`. `direction` in radians.
    #[allow(clippy::too_many_arguments)]
    pub fn lines_monotonic(
        &mut self,
        area: &Shape,
        lines: &[Poly],
        config: &Config,
        direction: f64,
        adjacent: C,
        exclude: C,
        interlaced: bool,
        l: &Lines,
    ) {
        let edge = if area.is_empty() { Shape::new() } else { area.offset(exclude).difference(&area.offset(-exclude)) };
        let from = self.at();
        let ordered = Order::new(from, Seam::SHORTEST)
            .optimize(lines.iter().enumerate().map(|(i, p)| Path::new(&p[..], i, false)).collect());
        // Short ones in between at the edge come last.
        let minor = |p: &Path| {
            let q = &p.points;
            let sum = |a: i32, b: i32| (a as C + b as C) / 2;
            q.len() > 1
                && dist2(q[1], q[0]) < exclude * exclude
                && edge.inside(pt(sum(q[0].x, q[1].x), sum(q[0].y, q[1].y)))
        };
        let (mut main, mut rest) = (vec![], vec![]);
        let mut last = false;
        for (i, p) in ordered.iter().enumerate() {
            if p.points.len() < 2 {
                continue;
            }
            let this = minor(p);
            let q = &lines[p.id][..];
            if this && last && ordered.get(i + 1).is_some_and(minor) {
                rest.push(Path::new(q, p.id, false));
            } else {
                main.push(Path::new(q, p.id, false));
            }
            last = this;
        }
        let sorted = order::monotonic(main, direction, adjacent, from, interlaced);
        self.lines_in_order(&sorted, |_| 2, config, l);
        let l = Lines { near: Some(self.at()), optimize_travel: true, max_ignored: None, ..l.clone() };
        self.lines_from(rest, true, |_| 2, config, &l);
    }

    /// `spiralizeWallSlice`: around once while going up a layer. `seam` and `below.1` are where the walls begin.
    pub fn spiral(
        &mut self,
        config: &Config,
        wall: &[Pt],
        seam: usize,
        below: (&[Pt], Option<usize>),
        first: bool,
        last: bool,
    ) {
        let c = self.tool();
        let smooth = self.cs.all.smooth_spiralized_contours;
        let n = wall.len();
        let origin = match below.1 {
            Some(i) if !first => below.0[i],
            _ => wall[seam],
        };
        self.travel(origin);
        let how = How { spiral: true, ..PLAIN };
        if !smooth && below.1.is_some() {
            let q = closest_on_segment(origin, wall[seam % n], wall[(seam + 1) % n]);
            if dist(q, origin) > 10 {
                self.line(q.into(), config, &how);
            }
        }
        let mm = |a: Pt, b: Pt| P3::from(a).mm(b.into());
        let at = |i: usize| wall[(seam + i) % n];
        let mut total = 0.0;
        let mut p0 = origin;
        for i in 1..=n {
            total += mm(at(i), p0);
            p0 = at(i);
        }
        if total == 0.0 {
            return;
        }
        let under = Shape(vec![below.0.to_vec()]);
        let far = config.width * config.width * 4;
        let mut speed = 1.0;
        if last {
            let time = total / config.speed;
            if time < c.cool_min_layer_time {
                let more = (total * (2.0 - 0.25)) / config.speed;
                speed = time / more.min(c.cool_min_layer_time);
            }
        }
        let mut went = 0.0;
        p0 = origin;
        for i in 1..=n {
            let p = at(i);
            went += mm(p, p0);
            p0 = p;
            let flow = if first { 0.25 + (1.0 - 0.25) * went / total } else { 1.0 };
            let mut to = p;
            if smooth && !first && i < n {
                if let Some(q) = comb::closest(&under, p, &|_| 0).filter(|q| dist2(q.at, p) <= far) {
                    to = add(q.at, sub(p, q.at).times(went / total));
                }
            }
            self.line(to.into(), config, &How { flow, speed, ..how });
        }
        if last {
            let (mut coasted, mut went) = (0.0, 0.0);
            let mut i = 1;
            while i <= n && coasted < 10.0 {
                let p = at(i);
                let l = mm(p, p0);
                went += l;
                p0 = p;
                let mut flow = 1.0 - went / total;
                if flow < 0.25 {
                    flow = 0.0;
                    coasted += l;
                }
                let h = How { flow: (flow * 20.0) as i32 as f64 / 20.0, speed, travel_to_z: false, ..PLAIN };
                self.line(P3 { p, z: (self.thickness as f64 / 2.0) as i32 }, config, &h);
                i += 1;
            }
        }
    }

    /// What `processLayer` does last: `applyGradualFlow` and `applyBackPressureCompensation`
    pub fn finish(&mut self) {
        let all = || self.done.iter().flat_map(|d| &d.1).chain(&self.trips);
        if let Some(t) = all().find(|t| t.travels() && !t.points.is_empty()) {
            self.first_to = Some(t.points[0].p);
        }
        let now = std::iter::once((self.nozzle, &mut self.trips));
        for (n, trips) in self.done.iter_mut().map(|d| (d.0, &mut d.1)).chain(now) {
            trips.retain(|t| !t.points.is_empty());
            let c = &self.cs.nozzles[n];
            if c.gradual_flow_enabled {
                let most = if self.number == 0 { c.layer_0_max_flow_acceleration } else { c.max_flow_acceleration };
                let (step, reset) = (c.gradual_flow_discretisation_step_size, c.reset_flow_duration);
                crate::gradual::limit(trips, most, step, reset);
            }
            let k = c.speed_equalize_flow_width_factor;
            if k != 0.0 {
                for t in trips {
                    let w = t.config.width as f64;
                    if t.width > 0.0 && w > 0.0 && !t.config.bridge {
                        t.pressure = (1.0 + (w / (t.width * w) - 1.0) * k).max(0.001);
                    }
                }
            }
        }
        // Only those for travel are needed any more.
        if self.configs.models.len() > 1 {
            Arc::make_mut(&mut self.configs).models = vec![];
        }
    }

    /// Everything planned for a tool, in the order they are used
    pub fn trips_of(&self, k: usize) -> &[Trip] {
        self.done.get(k).map_or(&self.trips, |d| &d.1)
    }
    pub fn tool_mut(&mut self, k: usize) -> (usize, &mut Vec<Trip>) {
        match self.done.get_mut(k) {
            Some(d) => (d.0, &mut d.1),
            None => (self.nozzle, &mut self.trips),
        }
    }

    /// `calculateMaxOverhangLength`
    pub fn longest_overhang(&self) -> C {
        self.done.iter().map(|d| &d.1).chain([&self.trips]).map(|t| longest_overhang(t)).max().unwrap_or(0)
    }
}

fn longest_overhang(trips: &[Trip]) -> C {
    let (mut best, mut now) = (0, 0);
    let mut over = false;
    let mut at: Option<Pt> = None;
    for t in trips {
        let next = t.attributes & OVERHANG != 0;
        if next != over {
            if over {
                best = best.max(now);
            }
            now = 0;
        }
        if next {
            for p in &t.points {
                now += at.map_or(0, |a| dist(p.p, a));
                at = Some(p.p);
            }
        }
        at = t.points.last().map(|p| p.p);
        over = next;
    }
    best.max(now)
}

/// `max_non_bridge_line_volume`
const MAX_NON_BRIDGE: f64 = 100_000.0;

type Junct = (Pt, i32);

struct Run {
    at: P3,
    speed: f64,
    to_bridge: f64,
}

struct SplitWall<'a> {
    points: &'a [Junct],
    line: Option<&'a Line>,
    start: usize,
    closed: bool,
    backwards: bool,
    /// Whether it is printed slowly if it is short
    small: bool,
    own: bool,
    retract: Retract,
}

/// What `addWallWithScarfSeam` works out for both rounds
struct Split {
    length: C,
    small: Option<f64>,
    scarf: C,
    scarf_z: i32,
    start: f64,
    end: f64,
    faster: C,
    slower: C,
}

struct Segment<'a> {
    bridges: &'a [(f64, f64)],
    from: P3,
    to: P3,
    speed: f64,
    width: f64,
    to_bridge: C,
    travel_to_z: bool,
}

/// `findNextBridgeDistances`
fn next_bridge(p: &[Junct], start: usize, bridges: &[Bridge], backwards: bool) -> Vec<C> {
    let n = p.len();
    let turn = if backwards { n - 1 } else { 1 };
    let mut out = vec![0; n];
    let mut on = vec![false; n];
    for b in bridges {
        out[b.from] = b.from_start;
        let mut i = b.from;
        while i != b.to {
            on[i] = true;
            i = (i + turn) % n;
        }
    }
    let back = n - turn;
    let (mut far, mut found) = (0, false);
    let mut i = (start + back) % n;
    while i != start {
        if on[i] {
            far = out[i];
            found = true;
        } else if found {
            far += dist(p[(i + turn) % n].0, p[i].0);
            out[i] = far;
        }
        i = (i + back) % n;
    }
    out
}

/// `convertBridgeLocations`
fn bridge_parts(p: &[Junct], bridges: &[Bridge], backwards: bool) -> Vec<Vec<(f64, f64)>> {
    let n = p.len();
    let turn = if backwards { n - 1 } else { 1 };
    let mut out = vec![vec![]; n];
    for b in bridges {
        let mut i = b.from;
        loop {
            let next = (i + turn) % n;
            let l = dist(p[next].0, p[i].0) as f64;
            if l >= EPS as f64 {
                let from = if i == b.from { b.start } else { 0 } as f64 / l;
                let to = 1.0 - if next == b.to { b.from_end } else { 0 } as f64 / l;
                out[i].push((from, to));
            }
            i = next;
            if i == b.to {
                break;
            }
        }
    }
    out
}

/// `splitExtrusionSegment`: where along a line each area begins and ends
fn split_segment(a: P3, b: P3, areas: &[Override]) -> SmallVec<[(P3, Option<usize>); 2]> {
    let long = b.dist(a);
    if long <= EPS {
        return SmallVec::from_slice(&[(b, None)]);
    }
    let eps = EPS as f32 / long as f32;
    let at = |t: f32| lerp_3(a, b, t as f64);
    let mut under = 0u64;
    let mut cuts: Vec<SmallVec<[f32; 4]>> = vec![SmallVec::new(); areas.len()];
    let (from, to) = (at(eps).p, at((1.0 - eps as f64) as f32).p);
    let bounds = Box2::of([&from, &to]);
    for (k, o) in areas.iter().enumerate() {
        let mut c: SmallVec<[f32; 4]> = SmallVec::new();
        for p in o.area.iter().filter(|p| Box2::of(p.iter()).grow(2).hit(&bounds)) {
            for i in 0..p.len() {
                if let Some((t, _)) = segments_cross(from, to, p[i], p[(i + 1) % p.len()]) {
                    c.push(t);
                }
            }
        }
        c.sort_by(f32::total_cmp);
        let inside = |p: Pt| {
            let mut n = 0;
            for q in o.area.iter() {
                match inside_poly(q, p) {
                    -1 => return None,
                    i => n += i,
                }
            }
            Some(n % 2 == 1)
        };
        let mut starts = None;
        if c.is_empty() {
            starts = inside(at(0.5).p);
        } else {
            for i in 0..=c.len() {
                let s = if i == 0 { 0.0 } else { c[i - 1] };
                let e = if i == c.len() { 1.0 } else { c[i] };
                if let Some(x) = inside(at((s + e) * 0.5).p) {
                    starts = Some(x == (i % 2 == 0));
                    break;
                }
            }
        }
        let Some(starts) = starts else { continue };
        if starts {
            under |= 1 << k;
        }
        cuts[k] = c;
    }
    let first = under;
    let top = |u: u64| (u != 0).then(|| 63 - u.leading_zeros() as usize);
    let mut now = top(under);
    let mut out: SmallVec<[(P3, Option<usize>); 2]> = SmallVec::new();
    loop {
        let Some(next) = cuts.iter().filter_map(|c| c.first().copied()).reduce(|a, b| if b < a { b } else { a }) else {
            out.push((b, now));
            break;
        };
        // Those that are almost at the same spot count as one.
        let mut last = next;
        let mut limit = last + eps * 2.0;
        let (mut count, mut crossed) = (0, 0);
        loop {
            let mut more = false;
            for (k, c) in cuts.iter_mut().enumerate() {
                while c.first().is_some_and(|&t| t <= limit) {
                    last = last.max(c[0]);
                    limit = last + eps * 2.0;
                    c.remove(0);
                    count += 1;
                    more = true;
                    crossed = k;
                }
            }
            if !more {
                break;
            }
        }
        if count == 1 {
            under ^= 1 << crossed;
        } else {
            let p = at(last + eps).p;
            // Areas without more crossings go back to what they were at the start, as in the original.
            under = first;
            for (k, o) in areas.iter().enumerate().filter(|(k, _)| !cuts[*k].is_empty()) {
                under = under & !(1 << k) | (o.area.inside_or(p, true) as u64) << k;
            }
        }
        let new = top(under);
        if new != now {
            out.push((at(next), now));
            now = new;
        }
    }
    // `filterOutMicroSegments`
    let mut kept: SmallVec<[(P3, Option<usize>); 2]> = SmallVec::new();
    let mut from = a;
    for &s in &out[..out.len() - 1] {
        if s.0.len2(from) >= EPS * EPS {
            kept.push(s);
        }
        from = s.0;
    }
    let end = out[out.len() - 1];
    if kept.is_empty() || end.0.len2(from) >= EPS * EPS {
        kept.push(end);
    } else {
        kept.last_mut().unwrap().0 = end.0;
    }
    kept
}
