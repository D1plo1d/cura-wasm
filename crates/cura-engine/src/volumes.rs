//! Where the branches of a tree of a given thickness can and cannot be: CuraEngine's `TreeModelVolumes`

use crate::cfg::Cfg;
use crate::geo::*;
use crate::support::{ceil_div, round_div};
use crate::walls::radians;
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// `FUDGE_LENGTH` and `EPSILON`
pub const FUDGE: C = 50;
pub const EPS: C = 5;

/// `AvoidanceType`: how a branch may get away from the model
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Avoid {
    Slow,
    /// Fast, but not into holes it could not get out of
    Safe,
    Fast,
    Collision,
}

/// `TreeSupportSettings`
#[derive(PartialEq)]
pub struct Sizes {
    pub line_width: C,
    pub layer_height: C,
    pub branch: C,
    pub tip: C,
    pub most: C,
    /// How far a branch may move from one layer to the next, and how far it better does
    pub fast: C,
    pub slow: C,
    pub bottom_layers: usize,
    pub tip_layers: usize,
    pub growth: f64,
    pub merge_growth: C,
    pub least_to_model: usize,
    pub on_model: bool,
    /// Whether it goes to the bed wherever that is possible
    pub to_bed: bool,
    pub foot_layers: C,
    pub foot_growth: f64,
    pub over_z: bool,
    pub apart: C,
    pub near: C,
    pub gap: C,
    pub gap_layers: usize,
    pub under_layers: usize,
    pub min_feature: C,
    pub distance: C,
    pub simplify: Simplify,
}

impl Sizes {
    /// `careful`: whether some model cannot rely on the distance above or below it
    pub fn new(c: &Cfg, careful: bool) -> Sizes {
        let lh = c.layer_height;
        let (branch, tip) = (c.support_tree_branch_diameter / 2, c.support_tree_tip_diameter / 2);
        let bed = c.support_tree_bp_diameter / 2;
        let step = |angle: f64| {
            let a = radians(angle);
            if a < std::f64::consts::TAU / 4.0 {
                (a.tan() * lh as f64).round() as C
            } else {
                C::MAX
            }
        };
        let w = c.support_line_width;
        let foot_growth = (0.7f64.sin() * lh as f64 / branch as f64).min(1.0 / (branch as f64 / (w as f64 / 2.0)));
        let over_z = c.support_xy_overrides_z != "z_overrides_xy";
        let mut near = if over_z { c.support_xy_distance } else { c.support_xy_distance_overhang };
        if careful {
            near = near.max(100);
        }
        let on_model = c.support_type == "everywhere";
        Sizes {
            line_width: w,
            layer_height: lh,
            branch,
            tip,
            most: c.support_tree_max_diameter / 2,
            fast: step(c.support_tree_angle),
            slow: step(c.support_tree_angle_slow),
            bottom_layers: if c.support_bottom_enable { round_div(c.support_bottom_height, lh) } else { 0 },
            tip_layers: ((branch - tip) / (w / 3)).max(branch / lh).max(1) as usize,
            growth: radians(c.support_tree_branch_diameter_angle).sin() * lh as f64 / branch as f64,
            merge_growth: c.support_tree_max_diameter_increase_by_merges_when_support_to_model / 2,
            least_to_model: ceil_div(c.support_tree_min_height_to_model, lh),
            on_model,
            to_bed: !(on_model && c.support_tree_rest_preference == "graceful"),
            foot_layers: ((bed - branch) as f64 / (branch as f64 * foot_growth)) as C,
            foot_growth,
            over_z,
            apart: c.support_xy_distance.max(near),
            near,
            gap: c.support_top_distance,
            gap_layers: ceil_div(c.support_top_distance, lh),
            under_layers: ceil_div(c.support_bottom_distance, lh),
            min_feature: c.min_feature_size,
            distance: c.support_line_distance,
            simplify: c.simplify(),
        }
    }
    /// `getRadius`, `down` layers below the tip. `foot`: how often it got wider for the bed
    pub fn radius(&self, down: usize, foot: f64) -> C {
        let b = self.branch;
        // Without a sign, as in the original
        let r = if down <= self.tip_layers {
            let more = ((b - self.tip) as u64).wrapping_mul(down as u64) / self.tip_layers as u64;
            (self.tip as u64).wrapping_add(more) as f64
        } else {
            b as f64 + (b as u64).wrapping_mul((down - self.tip_layers) as u64) as f64 * self.growth
        };
        ((r + b as f64 * foot * (self.foot_growth - self.growth).max(0.0)) as C).min(self.most)
    }
    /// `recommendedMinRadius`
    pub fn foot(&self, layer: C) -> C {
        let scale = (self.foot_layers - layer) as f64 * self.foot_growth;
        if scale > 0.0 {
            ((self.branch as f64 + self.branch as f64 * scale) as C).min(self.most)
        } else {
            0
        }
    }
}

/// The outlines of the models that have the same settings: `layer_outlines_`
pub struct Group {
    /// By layer
    pub outlines: Vec<Shape>,
    /// How far to stay away from them
    pub apart: C,
    pub gap_layers: usize,
    pub under_layers: usize,
    pub on_model: bool,
}

impl Group {
    pub fn new(c: &Cfg, outlines: Vec<Shape>) -> Group {
        Group {
            outlines,
            apart: c.support_xy_distance,
            gap_layers: ceil_div(c.support_top_distance, c.layer_height),
            under_layers: ceil_div(c.support_bottom_distance, c.layer_height),
            on_model: c.support_type == "everywhere",
        }
    }
}

type Cache = Mutex<FxMap<(C, C), Arc<Shape>>>;

fn find(c: &Cache, key: (C, C)) -> Option<Arc<Shape>> {
    c.lock().unwrap().get(&key).cloned()
}
/// What is there already stays.
fn put(c: &Cache, radius: C, all: impl IntoIterator<Item = (C, Shape)>) {
    let mut m = c.lock().unwrap();
    for (layer, s) in all {
        m.entry((radius, layer)).or_insert_with(|| Arc::new(s));
    }
}
/// `getMaxCalculatedLayer`
fn last(c: &Cache, radius: C) -> C {
    let m = c.lock().unwrap();
    let mut l = if m.contains_key(&(radius, 1)) { 1 } else { -1 };
    while m.contains_key(&(radius, l + 1)) {
        l += 1;
    }
    l
}

pub struct Volumes<'a> {
    z: &'a Sizes,
    groups: Vec<Group>,
    /// `anti_overhang_`: where nothing may be, by layer, and the last layer below any of that
    blocked: Vec<Shape>,
    free: C,
    /// Whether a branch can stand on any model
    on_model: bool,
    simplify: Simplify,
    /// Until `prepare` is done
    early: bool,
    border: Shape,
    bed: Shape,
    fast: C,
    slow: C,
    near: C,
    /// How much further away branches usually stay
    extra: C,
    radius_0: C,
    ignored: BTreeSet<C>,
    collision: Cache,
    collision_open: Cache,
    placeable: Cache,
    /// All that could be reached from above, by layer
    under: Mutex<FxMap<C, Arc<Shape>>>,
    /// For each kind of [`Avoid`] but the last, to the bed and to the model
    avoidance: [[Cache; 2]; 3],
    around: Cache,
    walls: [Cache; 2],
}

impl<'a> Volumes<'a> {
    /// `current`: the group that this is for. `bed`: where can be printed
    pub fn new(
        z: &'a Sizes,
        mut groups: Vec<Group>,
        current: usize,
        blocked: Vec<Shape>,
        simplify: Simplify,
        bed: &Shape,
    ) -> Volumes<'a> {
        let (near, extra) = if z.over_z { (z.apart, 0) } else { (z.near, (z.apart - z.near).max(0)) };
        groups[current].apart = near;
        let free = blocked.iter().skip(1).position(|b| !b.is_empty()).unwrap_or(blocked.len().max(1) - 1) as C;
        Volumes {
            z,
            on_model: groups.iter().any(|g| g.on_model),
            groups,
            blocked,
            free,
            simplify,
            early: false,
            border: bed.offset(1_000_000).difference(bed),
            bed: bed.clone(),
            fast: (z.fast - 2).max(0),
            slow: (z.slow - 2).max(0),
            near,
            extra,
            radius_0: z.radius(0, 0.0),
            ignored: BTreeSet::new(),
            collision: Cache::default(),
            collision_open: Cache::default(),
            placeable: Cache::default(),
            under: Mutex::default(),
            avoidance: Default::default(),
            around: Cache::default(),
            walls: Default::default(),
        }
    }

    /// `precalculate`
    pub fn prepare(&mut self, top: C) {
        self.early = true;
        let z = self.z;
        let mut tips = BTreeSet::new();
        for d in 0..=z.tip_layers {
            let r = z.radius(d, 0.0);
            tips.extend([self.ceil(r), self.ceil(r + self.extra)]);
        }
        let mut r = self.ceil(1);
        while r <= z.branch {
            if !tips.contains(&r) {
                self.ignored.insert(r);
            }
            r = self.ceil(r + 1);
        }
        let mut until: Vec<(C, C)> = vec![];
        for d in 0..=top {
            let layer = top - d;
            let r = z.radius(d as usize, 0.0);
            for r in [self.ceil(r + self.extra), self.ceil(r), self.ceil(z.foot(layer) + self.extra)] {
                if !until.iter().any(|u| u.0 == r) {
                    until.push((r, layer));
                }
            }
        }
        let mut all = until.clone();
        let mut add = |r: C| match all.iter_mut().find(|a| a.0 == r) {
            Some(a) => a.1 = top,
            None => all.push((r, top)),
        };
        add(self.ceil_for(z.branch, false));
        add(0);
        if self.extra != 0 {
            add(self.extra);
        }
        let me = &*self;
        all.par_iter().for_each(|&k| me.make_collision(k));
        let open: Vec<_> = until.iter().copied().filter(|k| me.may_be_open(k.0)).collect();
        // The original goes on to the top layer for all of them.
        let top = open.iter().map(|k| k.1).max().unwrap_or(0);
        open.par_iter().for_each(|k| me.make_collision_open((k.0, top)));
        let blocked = me.free < top && me.on_model;
        if blocked {
            me.make_under(top);
        }
        if me.on_model {
            until.par_iter().for_each(|&k| me.make_placeable(k));
        }
        let mut jobs = vec![];
        for &k in &until {
            for a in [Avoid::Slow, Avoid::Safe, Avoid::Fast] {
                jobs.extend(z.to_bed.then_some((k, a, false)));
                jobs.extend(me.on_model.then_some((k, a, true)));
            }
        }
        until.par_iter().for_each(|&k| me.make_walls(k));
        jobs.par_iter().for_each(|&(k, a, to_model)| me.make_avoidance(k, a, to_model));
        if blocked {
            until.par_iter().for_each(|&k| me.make_around(k));
        }
        self.early = false;
    }

    fn may_be_open(&self, radius: C) -> bool {
        radius < self.z.branch + self.extra
    }

    /// `ceilRadius`: only some thicknesses are looked at
    pub fn ceil(&self, radius: C) -> C {
        if radius == 0 {
            return 0;
        }
        if radius <= self.radius_0 {
            return self.radius_0;
        }
        let mut big = 1500;
        let step = (big - self.radius_0) / 2;
        let r = self.radius_0 + step;
        if r >= radius && !self.ignored.contains(&r) {
            return r;
        }
        while big < radius || self.ignored.contains(&big) {
            big = ((big as f64 * 1.5) as C).max(big + 500);
        }
        big
    }
    fn ceil_extra(&self, near: bool) -> C {
        if near {
            0
        } else {
            self.extra
        }
    }
    pub fn ceil_for(&self, radius: C, near: bool) -> C {
        self.ceil(radius + self.ceil_extra(near))
    }
    /// `getRadiusNextCeil`
    pub fn next(&self, radius: C, near: bool) -> C {
        self.ceil_for(radius, near) - self.ceil_extra(near)
    }

    /// `getCollision`: where the middle of a branch would be in the model or too close to it
    pub fn collision(&self, radius: C, layer: C, near: bool) -> Arc<Shape> {
        let mut r = radius + self.ceil_extra(near);
        if radius != 0 {
            r = self.ceil(r);
        }
        find(&self.collision, (r, layer)).unwrap_or_else(|| {
            self.make_collision((r, layer));
            find(&self.collision, (r, layer)).unwrap()
        })
    }
    /// `getCollisionHolefree`, always close to the model
    fn collision_open(&self, radius: C, layer: C) -> Arc<Shape> {
        if !self.may_be_open(radius) {
            return self.collision(radius, layer, true);
        }
        find(&self.collision_open, (radius, layer)).unwrap_or_else(|| {
            self.make_collision_open((radius, layer));
            find(&self.collision_open, (radius, layer)).unwrap()
        })
    }
    /// `getAccumulatedPlaceable0`: everything that something could stand on, seen from this layer
    pub fn under(&self, layer: C) -> Arc<Shape> {
        if let Some(s) = self.under.lock().unwrap().get(&layer) {
            return s.clone();
        }
        self.make_under(layer);
        self.under.lock().unwrap()[&layer].clone()
    }
    /// `getAvoidance`: from where a branch cannot get down any more
    pub fn avoid(&self, radius: C, layer: C, kind: Avoid, to_model: bool, near: bool) -> Arc<Shape> {
        if layer == 0 {
            return self.collision(radius, 0, near);
        }
        if kind == Avoid::Collision {
            let r = self.ceil(radius + self.ceil_extra(near));
            if layer <= self.free {
                return self.collision(r, layer, true);
            }
            return find(&self.around, (r, layer)).unwrap_or_else(|| {
                self.make_around((r, layer));
                find(&self.around, (r, layer)).unwrap_or_default()
            });
        }
        let r = self.ceil(radius + self.ceil_extra(near));
        let kind = if kind == Avoid::Safe && !self.may_be_open(r) { Avoid::Fast } else { kind };
        let cache = &self.avoidance[kind as usize][to_model as usize];
        find(cache, (r, layer)).unwrap_or_else(|| {
            self.make_avoidance((r, layer), kind, to_model);
            find(cache, (r, layer)).unwrap()
        })
    }
    /// `getPlaceableAreas`: where a branch can stand on the model
    pub fn placeable(&self, radius: C, layer: C) -> Arc<Shape> {
        let r = self.ceil(radius);
        if let Some(s) = find(&self.placeable, (r, layer)) {
            return s;
        }
        if r != 0 {
            self.make_placeable((r, layer));
        } else {
            self.collision(0, layer, true);
        }
        find(&self.placeable, (r, layer)).unwrap_or_default()
    }
    /// `getWallRestriction`: what a branch must not go through on its way to the layer below
    pub fn walls(&self, radius: C, layer: C, near: bool) -> Arc<Shape> {
        if layer == 0 {
            return self.collision(radius, 0, near);
        }
        let near = near && self.extra > 0;
        let r = self.ceil(radius);
        let cache = &self.walls[near as usize];
        find(cache, (r, layer)).unwrap_or_else(|| {
            self.make_walls((r, layer));
            find(cache, (r, layer)).unwrap()
        })
    }

    /// `calculateCollision`
    fn make_collision(&self, (radius, layer): (C, C)) {
        let known = last(&self.collision, radius);
        let mut all: Vec<(C, Shape)> = vec![];
        let mut stand: Vec<(C, Shape)> = vec![];
        for g in &self.groups {
            let (own, own_stand) = self.collide(g, radius, layer, known);
            for (to, from) in [(&mut all, own), (&mut stand, own_stand)] {
                for (l, s) in from {
                    match to.iter_mut().find(|t| t.0 == l) {
                        Some(t) => t.1 = t.1.union(&s),
                        None => to.push((l, s.merged())),
                    }
                }
            }
        }
        put(&self.collision, radius, all);
        if radius == 0 {
            put(&self.placeable, 0, stand);
        }
    }
    /// The same for one group: where its models are in the way, and what can be stood on
    #[allow(clippy::type_complexity)]
    fn collide(&self, g: &Group, radius: C, layer: C, known: C) -> (Vec<(C, Shape)>, Vec<(C, Shape)>) {
        let (under, over) = (g.under_layers as C, g.gap_layers as C);
        let end = layer + over.max(1);
        let from = (known - under).max(0);
        let blocked = |l: C| self.blocked.get(l as usize).filter(|b| !b.is_empty());
        let highest = self.blocked.len() as C - 1;
        let mut data: Vec<Shape> = (from..=end)
            .map(|l| {
                let mut s = self.border.clone();
                if let Some(o) = g.outlines.get(l as usize) {
                    s.push_all(o);
                }
                s.offset(radius + g.apart)
            })
            .collect();
        let mut stand = vec![];
        let stands = g.on_model || !self.early || self.groups.len() == 1;
        for l in (from..=end).rev() {
            let k = (l - from) as usize;
            for d in 1..=under {
                if l - d > from {
                    let (a, b) = data.split_at_mut(k);
                    b[0].push_all(&a[k - d as usize]);
                }
            }
            if radius == 0 && l < 1 + layer && stands {
                data[k] = data[k].merged();
                let mut above = data[k + 1].merged();
                if let Some(b) = blocked(l).filter(|_| highest > l) {
                    above = above.union(b);
                }
                let s = data[k].merged().difference(&above);
                stand.push((l + 1, Shape::new().union(&s).simplify(&self.simplify)));
            }
        }
        let n = g.outlines.len() as C;
        for l in from..=end {
            let s = &mut data[(l - from) as usize];
            for d in 1..=over {
                if l + d >= n.min(end + 1) {
                    break;
                }
                let part = d as f64 - if over == 1 { 0.5 } else { 0.0 };
                let sideways = (g.apart as f64 - part * g.apart as f64 / over as f64) as C;
                s.push_all(&g.outlines[(l + d) as usize].offset(radius + sideways));
            }
            *s = match blocked(l) {
                Some(b) => s.union(&b.offset(radius)),
                None => s.merged(),
            };
        }
        data.truncate((layer - from + 1).max(0) as usize);
        (data.into_iter().zip(from..).map(|(s, l)| (l, s.simplify(&self.simplify))).collect(), stand)
    }
    /// `calculateCollisionHolefree`
    fn make_collision_open(&self, (radius, layer): (C, C)) {
        let much = self.ceil_for(self.z.branch, false) - self.ceil_for(radius, true);
        let data: Vec<_> = (0..=layer)
            .into_par_iter()
            .map(|l| {
                let s = self.collision(self.z.branch, l, false).offset_with(EPS - much, Join::Round);
                (l, s.merged().simplify(&self.simplify))
            })
            .collect();
        put(&self.collision_open, radius, data);
    }
    /// `calculateAccumulatedPlaceable0`
    fn make_under(&self, layer: C) {
        let mut m = self.under.lock().unwrap();
        if m.contains_key(&layer) {
            return;
        }
        if layer <= 0 {
            m.insert(layer, Arc::default());
            return;
        }
        let far = self.near + self.extra;
        let mut start = 0;
        // Nothing puts layer 0 there unless it is asked for, so this mostly begins anew.
        while m.contains_key(&start) {
            start += 1;
        }
        let start = start.max(1);
        let mut s = if start == 1 { self.bed.clone() } else { m[&(start - 1)].offset(FUDGE + far) };
        let mut data = vec![];
        for l in start..=layer {
            let none = Shape::new();
            let off = self.blocked.get(l as usize).unwrap_or(&none);
            s = s.union(&self.placeable(0, l).offset(FUDGE)).difference(off).simplify(&self.simplify);
            data.push((l, s.clone()));
        }
        let data: Vec<_> = data.into_par_iter().map(|(l, s)| (l, Arc::new(s.offset(-far)))).collect();
        for (l, s) in data {
            m.entry(l).or_insert(s);
        }
    }
    /// `safeOffset`. The original means to do this in steps, but gets the sign of those wrong.
    fn shrink(s: &Shape, by: C, off: &Shape) -> Shape {
        s.offset_with(-by, Join::Round).union(off)
    }
    /// `calculateAvoidance` and `calculateAvoidanceToModel`
    fn make_avoidance(&self, (radius, layer): (C, C), kind: Avoid, to_model: bool) {
        if kind == Avoid::Safe && !self.may_be_open(radius) {
            return;
        }
        let cache = &self.avoidance[kind as usize][to_model as usize];
        let start = (1 + last(cache, radius)).max(1);
        if start > layer {
            return;
        }
        if to_model {
            self.placeable(radius, layer);
        }
        let by = if kind == Avoid::Slow { self.slow } else { self.fast };
        let mut s = (*self.avoid(radius, start - 1, kind, to_model, true)).clone();
        let mut data = vec![];
        for l in start..=layer {
            let off = if kind == Avoid::Safe || kind == Avoid::Slow && self.may_be_open(radius) {
                self.collision_open(radius, l)
            } else {
                self.collision(radius, l, true)
            };
            s = Self::shrink(&s, by, &off);
            if to_model {
                s = s.difference(&self.placeable(radius, l));
            }
            s = s.simplify(&self.simplify).union(&s);
            data.push((l, s.clone()));
        }
        put(cache, radius, data);
    }
    /// `calculateCollisionAvoidance`: from where a branch cannot get around what blocks it
    fn make_around(&self, (radius, layer): (C, C)) {
        let start = 1 + last(&self.around, radius).max(self.free);
        if start > layer {
            return;
        }
        let mut s = (*self.avoid(radius, start - 1, Avoid::Collision, true, true)).clone();
        let mut data = vec![];
        for l in start..=layer {
            let off = self.collision(radius, l, true);
            s = Self::shrink(&s, self.fast, &off);
            let stand = self.under(l).offset_with(-radius.max(self.z.branch), Join::Round);
            s = s.difference(&stand).union(&off);
            s = s.simplify(&self.simplify).union(&s);
            data.push((l, s.clone()));
        }
        put(&self.around, radius, data);
    }
    /// `calculatePlaceables`
    fn make_placeable(&self, (radius, layer): (C, C)) {
        let start = 1 + last(&self.placeable, radius);
        let mut data = vec![];
        for l in start..=layer {
            let s = if l == 0 {
                self.border.difference(&self.collision(radius, 0, true))
            } else {
                let s = self.placeable(0, l).simplify(&self.simplify);
                s.offset(-(radius + self.near + self.extra)).merged()
            };
            data.push((l, s));
        }
        put(&self.placeable, radius, data);
    }
    /// `calculateWallRestrictions`
    fn make_walls(&self, (radius, layer): (C, C)) {
        let from = last(&self.walls[0], radius).max(1);
        for near in [false, true] {
            if near && self.extra == 0 {
                break;
            }
            let data: Vec<_> = (from..=layer)
                .into_par_iter()
                .map(|l| {
                    let s = self.collision(0, l, near).intersection(&self.collision(radius, l - 1, true));
                    (l, s.simplify(&self.simplify))
                })
                .collect();
            put(&self.walls[near as usize], radius, data);
        }
    }
}
