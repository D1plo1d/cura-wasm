//! Supports like trees: CuraEngine's `TreeSupport`. Areas in which branches could be are followed from the tips down
//! to the bed, then one spot is picked in each on the way back up.
//!
//! The original keeps branches in sets sorted by address, and joins them in as many groups as the machine has cores,
//! so it draws other trees each time. Here they are sorted by when they were made, for eight cores.

use crate::areas::Layer;
use crate::cfg::{Cfg, Cfgs};
use crate::comb::move_to;
use crate::cross::Cross;
use crate::dump;
use crate::geo::*;
use crate::support::{ceil_div, lerp, SupportLayer, SupportPart};
use crate::tips::{Pattern, Tips};
use crate::volumes::*;
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, OnceLock};

pub const NOWHERE: Pt = Pt { x: -1, y: -1 };
const CORES: usize = 8;

/// `TreeSupportBaseCircle`, with a radius of 50
pub fn base_circle() -> &'static [V] {
    static CIRCLE: OnceLock<Vec<V>> = OnceLock::new();
    CIRCLE.get_or_init(|| {
        (0..12)
            .map(|i| {
                let a = crate::walls::wrap(i as f64 / 12.0 * std::f64::consts::TAU);
                V { x: (a.cos() * 50.0) as C, y: (a.sin() * 50.0) as C }
            })
            .collect()
    })
}

/// `AreaIncreaseSettings`
#[derive(Clone, Copy, PartialEq, Debug)]
struct Step {
    kind: Avoid,
    speed: C,
    grow: bool,
    clean: bool,
    near: bool,
    moves: bool,
}

/// `TreeSupportElement`: a branch on one layer
#[derive(Clone, Debug)]
pub struct Elem {
    pub target_layer: C,
    pub target: Pt,
    next_at: Pt,
    next_layer: C,
    /// The layers below the tip that count for how thick it is
    thick: usize,
    pub to_bed: bool,
    below_tip: usize,
    area: Arc<Shape>,
    /// Where it is, once that is known
    pub at: Pt,
    grown: C,
    /// Whether it can stand flat on the model
    pub flat: bool,
    foot: f64,
    pub near: bool,
    pub roof: bool,
    /// It stays as it is this many layers below the tip.
    pub still: usize,
    pub safe: bool,
    last: Step,
    pub missing_roof: usize,
    /// Stays round
    pub plain: bool,
    tips: Vec<Pt>,
    pub limited: bool,
    pub reach: C,
    /// Where it may be, close to all its tips
    limit: Shape,
    pub targets: Vec<Pt>,
    above: Vec<u32>,
    below: Option<u32>,
}

impl Elem {
    pub fn tip(p: Pt, layer: C, area: Shape) -> Elem {
        let last = Step { kind: Avoid::Fast, speed: 0, grow: false, clean: false, near: false, moves: false };
        Elem {
            target_layer: layer,
            target: p,
            next_at: p,
            next_layer: layer,
            thick: 0,
            to_bed: false,
            below_tip: 0,
            area: Arc::new(area),
            at: p,
            grown: 0,
            flat: false,
            foot: 0.0,
            near: false,
            roof: false,
            still: 0,
            safe: false,
            last,
            missing_roof: 0,
            plain: false,
            tips: vec![p],
            limited: false,
            reach: 0,
            limit: Shape::new(),
            targets: vec![],
            above: vec![],
            below: None,
        }
    }
    /// The one below `up`
    fn under(up: &Elem, id: u32) -> Elem {
        Elem {
            below_tip: up.below_tip + 1,
            at: NOWHERE,
            plain: false,
            targets: vec![],
            above: vec![id],
            below: None,
            ..up.clone()
        }
    }
    /// `RecreateInfluenceLimitArea`
    pub fn limit(&mut self) {
        if !self.limited {
            return;
        }
        self.limit = Shape::new();
        for &p in &self.tips {
            let c = Shape(vec![base_circle().iter().map(|&v| add(p, v.mul(self.reach, 50))).collect()]);
            self.limit = if self.limit.is_empty() { c } else { self.limit.intersection(&c) };
        }
    }
    fn is_set(&self) -> bool {
        self.at != NOWHERE
    }
}

impl Sizes {
    fn radius_of(&self, e: &Elem) -> C {
        let down = if e.thick < self.tip_layers { e.below_tip.min(self.tip_layers) } else { e.thick };
        self.radius(down, if (e.is_set() || !self.on_model) && e.to_bed { e.foot } else { 0.0 })
    }
    /// `getCollisionRadius`: what is made sure to fit
    fn clear(&self, e: &Elem) -> C {
        self.radius(e.thick, e.foot)
    }
}

/// Lines in place of a dense roof
pub struct Fake {
    pub area: Shape,
    pub distance: C,
    pub fractional: bool,
}

/// `toPolylines`: outlines as lines
pub fn open(s: &Shape) -> Vec<Poly> {
    s.iter().map(|p| p.iter().chain(&p[..1]).copied().collect()).collect()
}

/// `safeUnion`: too narrow areas grow a little rather than vanish.
pub fn safe_union(a: &Shape, b: &Shape) -> Shape {
    let s = a.union(b);
    if s.is_empty() && !(a.is_empty() && b.is_empty()) {
        return offset_lines(&open(a), 2, MITER).union(&offset_lines(&open(b), 2, MITER));
    }
    s
}

/// `safeOffsetInc`: grows an area in steps that are too small to jump over a wall
#[allow(clippy::too_many_arguments)]
pub fn grow(
    s: &Shape,
    far: C,
    off: &Shape,
    safe: C,
    last: C,
    least: usize,
    least_step: C,
    simplify: Option<&Simplify>,
) -> Shape {
    let mut cut = last == 0;
    let mut s = safe_union(s, &Shape::new());
    if far == 0 || safe < 0 || last < 0 {
        return if cut { s.difference(off) } else { s }.merged();
    }
    let mut step = least_step.max(safe);
    let mut steps = if far > last { (far - last) / step } else { 0 } as u64;
    // Counted without a sign, as in the original
    if (far as u64).wrapping_sub(steps.wrapping_mul(step as u64)) > last as u64 {
        if (steps + 1).wrapping_mul(step as u64) <= far as u64 {
            steps += 1;
        } else {
            cut = true;
        }
    }
    let count = steps + (far < last || far % step != 0) as u64;
    if count < least as u64 && least > 1 {
        step = (far as u64 / least as u64) as C;
        if step >= safe {
            step = safe;
            steps = least as u64;
        } else {
            steps = far as u64 / step.max(1) as u64;
        }
    }
    for i in 0..steps {
        s = s.offset_with(step, Join::Round).difference(off).merged();
        if let Some(f) = simplify.filter(|_| i % 10 == 7) {
            s = s.simplify(f);
        }
    }
    s = s.offset_with((far as u64).wrapping_sub(steps.wrapping_mul(step as u64)) as C, Join::Round);
    if let Some(f) = simplify {
        s = s.simplify(f);
    }
    if cut {
        s = s.difference(off);
    }
    s.merged()
}

/// What became of a branch on the way to the layer below, and the areas in which it can be: all of it, and those from
/// where it gets to the bed and to the model
struct Moved {
    e: Elem,
    all: Shape,
    bed: Shape,
    model: Shape,
    /// Whether it stays away from others for now
    alone: bool,
}

struct Tree<'a> {
    z: &'a Sizes,
    v: &'a Volumes<'a>,
    /// Every branch on every layer
    all: Vec<Elem>,
}

impl Tree<'_> {
    /// `increaseSingleArea`
    #[allow(clippy::too_many_arguments)]
    fn single(&self, s: &Step, layer: C, id: u32, from: &Shape, m: &mut Moved, over: C, merge: bool) -> bool {
        let (z, v) = (self.z, self.v);
        let up = &self.all[id as usize];
        let mut e = Elem::under(up, id);
        if s.grow {
            e.thick += 1;
        }
        let mut radius = z.clear(&e);
        if s.moves {
            m.all = from.clone();
            if over > 0 {
                let safe = if e.near { z.near } else { z.apart } + self.slack();
                let walls = v.walls(z.clear(up), layer, up.near);
                m.all = grow(&m.all, over, &walls, safe, safe + radius, 1, z.distance / 2, None);
            }
            if s.clean {
                m.all = m.all.simplify(&z.simplify);
            }
        } else {
            m.all = (*up.area).clone();
        }
        let low = layer - 1;
        let all = m.all.clone();
        let left =
            |radius: C, kind: Avoid, to_model: bool| all.difference(&v.avoid(radius, low, kind, to_model, s.near));
        let safe = |x: Shape| safe_union(&x, &Shape::new());
        if (merge || e.to_bed) && z.to_bed {
            m.bed = safe(left(radius, s.kind, false));
            if !e.to_bed && m.bed.area() > 1.0 {
                e.to_bed = true;
            }
        }
        if z.on_model {
            if merge || e.flat {
                m.model = safe(left(radius, s.kind, true));
            }
            if !e.flat {
                if merge && m.model.area() >= 1.0 {
                    e.flat = true;
                } else {
                    m.model = safe(left(radius, Avoid::Collision, true));
                }
            }
        }
        let mut check = if e.to_bed { m.bed.clone() } else { m.model.clone() };
        if s.grow && check.area() > 1.0 {
            let fits = |next: C, radius: C, e: &Elem| {
                if v.ceil_for(next, s.near) <= v.ceil_for(radius, s.near) {
                    return true;
                }
                let kind = if e.to_bed || e.flat { s.kind } else { Avoid::Collision };
                (e.to_bed || z.on_model) && left(next, kind, !e.to_bed).merged().area() > 1.0
            };
            let before = v.ceil_for(radius, s.near);
            let behind = |e: &Elem| z.clear(e) < z.branch && z.clear(e) < z.radius_of(e);
            if behind(&e) {
                let aim = z.radius_of(&e).min(z.branch);
                let mut now = v.next(radius, s.near);
                while now < aim && fits(v.next(now + 1, s.near), radius, &e) {
                    now = v.next(now + 1, s.near);
                }
                let mut k = e.thick;
                while k + 1 < e.below_tip
                    && z.radius(k + 1, e.foot) <= now
                    && z.radius(k + 1, e.foot) <= z.radius_of(&e)
                {
                    k += 1;
                }
                e.thick = k;
                if behind(&e) {
                    let off = v.collision(z.radius_of(&e), low, e.near);
                    let cut = |x: &mut Shape| {
                        let less = x.difference(&off);
                        if less.area() > EPS as f64 {
                            *x = less;
                        }
                    };
                    if e.to_bed {
                        cut(&mut m.bed);
                    }
                    if z.on_model && (!e.to_bed || merge) {
                        cut(&mut m.model);
                    }
                }
            }
            radius = z.clear(&e);
            let step = (z.branch as f64 * (z.foot_growth - z.growth).max(0.0)) as C;
            let planned = (z.foot(low) - z.radius_of(&e)) as f64 / step as f64;
            let planned = if planned < 1.0 { planned } else { 1.0 };
            let widens = planned > 0.0 && (e.to_bed || e.flat && !z.to_bed);
            if widens && z.radius_of(&e) >= z.branch && fits(z.radius(e.thick, e.foot + planned), radius, &e) {
                e.foot += planned;
                radius = z.clear(&e);
            }
            if before != v.ceil_for(radius, s.near) {
                if e.to_bed {
                    m.bed = safe(left(radius, s.kind, false));
                }
                if z.on_model && (!e.to_bed || merge) {
                    m.model = safe(left(radius, if e.flat { s.kind } else { Avoid::Collision }, true));
                }
                check = if e.to_bed { m.bed.clone() } else { m.model.clone() };
            }
        }
        // The areas from before the last changes decide, as in the original.
        let good = check.area() > 1.0;
        if e.limited && !e.near && good && (e.flat || e.below_tip <= z.least_to_model) {
            let more = (((z.branch - z.tip) as u64 / z.tip_layers as u64) as C)
                .max((z.branch as f64 * z.growth + z.branch as f64 * (z.foot_growth - z.growth).max(0.0)) as C);
            m.bed = safe_union(&m.bed, &Shape::new());
            m.model = safe_union(&m.model, &Shape::new());
            loop {
                let main = if e.to_bed { &m.bed } else { &m.model }.intersection(&e.limit);
                if main.area() > 1.0 {
                    if e.to_bed {
                        m.model = m.model.intersection(&e.limit);
                        m.bed = main;
                    } else {
                        m.bed = m.bed.intersection(&e.limit);
                        m.model = main;
                    }
                    break;
                }
                e.reach += (e.reach / 4).max(z.fast + more);
                e.limit();
            }
        }
        m.e = e;
        good
    }

    fn slack(&self) -> C {
        if self.z.gap_layers.min(self.z.under_layers) > 0 {
            self.z.min_feature
        } else {
            0
        }
    }

    /// `increaseAreas`, for one branch
    fn increase(&self, id: u32, layer: C, merge: bool) -> Option<Moved> {
        let (z, v) = (self.z, self.v);
        let up = &self.all[id as usize];
        let mut m =
            Moved { e: Elem::under(up, id), all: Shape::new(), bed: Shape::new(), model: Shape::new(), alone: false };
        let e = m.e.clone();
        let clear = z.clear(up);
        let walls = v.walls(clear, layer, up.near);
        let radius = z.clear(&e);
        let (mut extra, mut extra_slow) = (EPS, 0);
        let own = v.ceil_for(clear, up.near);
        let wider = z.radius(up.thick + 1, up.foot);
        let more = wider - clear;
        let safe = if e.near { z.near } else { z.apart } + self.slack();
        if own == v.ceil_for(wider, up.near) || wider < z.branch {
            extra += more;
        } else {
            extra_slow += more.min((z.fast + extra) - (z.slow + extra_slow));
        }
        if z.foot_layers > layer && z.foot(layer - 1) < z.radius(e.thick + 1, e.foot) {
            let step = (z.branch as f64 * z.foot_growth) as C;
            if own == v.ceil_for(z.radius(up.thick + 1, up.foot + 1.0), up.near) {
                extra = (extra as f64 + z.branch as f64 * z.foot_growth) as C;
            } else {
                extra_slow += step.min(z.fast - (z.slow + extra_slow));
            }
        }
        let fast = z.fast + extra;
        let slow = z.slow + extra + extra_slow;

        let mut order: Vec<Step> = vec![];
        let mut add = |kind, speed, grow, clean, near, moves| {
            let s = Step { kind, speed, grow, clean, near, moves };
            if !order.contains(&s) {
                order.push(s);
            }
        };
        let was_slow = e.last.speed < z.fast;
        let odd = was_slow && e.last.kind != Avoid::Slow;
        if e.last.moves && e.last.clean && e.safe && !merge && !odd && (e.below_tip >= z.tip_layers || was_slow) {
            let speed = if was_slow { slow } else { fast };
            for grow in [true, false] {
                add(e.last.kind, speed, grow, e.last.clean, false, e.last.moves);
            }
        }
        if !e.safe {
            add(Avoid::Slow, slow, true, true, false, false);
            if e.below_tip < ceil_div(z.tip_layers as C, 2) {
                add(Avoid::Fast, slow, true, true, false, false);
            }
            add(Avoid::Safe, fast, true, true, false, false);
            add(Avoid::Safe, fast, false, true, false, true);
            add(Avoid::Fast, fast, false, true, false, true);
        } else {
            add(Avoid::Slow, slow, true, true, false, true);
            add(Avoid::Slow, slow, false, true, false, true);
            if e.below_tip < z.tip_layers {
                add(Avoid::Safe, slow, true, true, false, true);
            }
            add(Avoid::Safe, fast, true, true, false, true);
            add(Avoid::Safe, fast, false, true, false, true);
        }
        if e.near {
            order = order.into_iter().flat_map(|s| [s, Step { near: true, ..s }]).collect();
        }
        let mut add = |s: Step, last: bool| {
            if !order.contains(&s) {
                order.insert(if last { order.len() } else { 0 }, s);
            }
        };
        let desperate = Step { kind: Avoid::Fast, speed: fast, grow: false, clean: false, near: e.near, moves: true };
        add(desperate, true);
        let lands = |s: &Shape| !up.area.intersection(s).is_empty();
        if e.to_bed || e.flat && !lands(&v.placeable(radius, layer)) || !e.flat && !lands(&v.under(layer)) {
            add(Step { speed: (fast as f64 * 1.5) as C, ..desperate }, true);
        }
        if e.below_tip < e.still && e.safe {
            add(Step { kind: Avoid::Slow, speed: 0, grow: true, clean: true, near: false, moves: false }, false);
        }

        // Below zero is more than anything here, as the original compares without a sign.
        let many = radius / safe - (z.fast + extra < radius + safe) as C;
        let separate = many as u64 > ceil_div(extra + extra_slow + z.slow, safe) as u64;
        let (mut far_slow, mut far_fast) = (Shape::new(), Shape::new());
        let half = z.distance / 2;
        for s in order {
            if s.moves {
                let last = if separate { safe + radius } else { 0 };
                if far_slow.is_empty() && (s.speed == slow || !separate) {
                    let far = extra + extra_slow + z.slow;
                    far_slow = grow(&up.area, far, &walls, safe, last, 2, half, Some(&z.simplify)).merged();
                }
                if s.speed != slow && far_fast.is_empty() {
                    far_fast = if separate {
                        grow(&up.area, extra + z.fast, &walls, safe, last, 1, half, Some(&z.simplify))
                    } else {
                        let far = z.fast - (z.slow + extra_slow);
                        grow(&far_slow, far, &walls, safe, safe + radius, 1, half, Some(&z.simplify))
                    }
                    .merged();
                }
            }
            let good = if s.clean {
                let from = if s.speed == slow { &far_slow } else { &far_fast };
                self.single(&s, layer, id, from, &mut m, (s.speed - fast).max(0), merge)
            } else {
                let from = up.area.union(&offset_lines(&open(&up.area), EPS, MITER));
                self.single(&s, layer, id, &from, &mut m, s.speed, merge)
            };
            if !good {
                continue;
            }
            let e = &mut m.e;
            let radius = z.clear(e);
            e.last = s;
            m.alone = !s.moves || s.near && e.below_tip < z.tip_layers;
            if s.moves {
                e.still = 0;
            } else {
                e.at = up.at;
            }
            e.safe = s.kind != Avoid::Fast;
            if !s.near {
                e.near = false;
            }
            let off = v.collision(radius, layer - 1, e.near);
            m.all = safe_union(&m.all.difference(&off), &safe_union(&m.bed, &m.model));
            return Some(m);
        }
        None
    }

    /// `mergeHelper`: joins branches of one group that can meet
    fn merge(&self, group: Vec<Moved>, layer: C) -> Vec<Moved> {
        let z = self.z;
        let mut boxes: Vec<Option<Box2>> = vec![];
        let mut out: Vec<Option<Moved>> = vec![];
        // Joined ones come after all others.
        let mut order: BTreeSet<(bool, usize)> = BTreeSet::new();
        for b in group {
            let own = b.all.bounds().grow(z.radius_of(&b.e));
            let mut b = Some(b);
            for (joined, k) in order.iter().copied().collect::<Vec<_>>() {
                if !boxes[k].is_some_and(|x| x.hit(&own)) {
                    continue;
                }
                let (Some(a), Some(m)) = (&out[k], &b) else { continue };
                let Some(new) = self.join(a, m, layer) else { continue };
                order.remove(&(joined, k));
                let reach = new.0;
                out[k] = None;
                order.insert((true, out.len()));
                boxes.push(Some(reach));
                out.push(Some(new.1));
                b = None;
                break;
            }
            if b.is_some() {
                order.insert((false, out.len()));
                boxes.push(Some(own));
                out.push(b);
            }
        }
        order.into_iter().filter_map(|(_, k)| out[k].take()).collect()
    }

    /// Two branches in one, `a` being the one that was there before
    fn join(&self, a: &Moved, b: &Moved, layer: C) -> Option<(Box2, Moved)> {
        let (z, v) = (self.z, self.v);
        let to_bed = a.e.to_bed && b.e.to_bed;
        let mut grown = 0;
        if !to_bed {
            let (rb, ra) = (z.radius_of(&b.e), z.radius_of(&a.e));
            if a.e.to_bed && !b.e.to_bed && rb < ra {
                grown = b.e.grown + ra - rb;
            } else if !a.e.to_bed && b.e.to_bed && rb > ra {
                grown = a.e.grown + rb - ra;
            }
        }
        if a.e.near != b.e.near
            || a.e.flat != b.e.flat
            || grown > z.merge_growth
            || !to_bed && a.e.below_tip.max(b.e.below_tip) < z.least_to_model && !a.e.roof && !b.e.roof
            || a.e.limited && b.e.limited && a.e.reach != b.e.reach
        {
            return None;
        }
        let (small, big) = if z.clear(&a.e) > z.clear(&b.e) { (b, a) } else { (a, b) };
        if !big.e.safe && small.e.safe {
            return None;
        }
        let more = (z.radius_of(&big.e) - z.radius_of(&small.e)).abs();
        let clear = z.clear(&small.e);
        let near = big.e.near && small.e.near;
        let low = layer - 1;
        let off = v.collision(clear, low, near);
        let wide =
            |s: &Shape| grow(s, more, &off, 2 * (z.apart + clear - EPS), 0, 0, z.distance / 2, Some(&z.simplify));
        let main = |m: &Moved| if to_bed { m.bed.clone() } else { m.model.clone() };
        let both = wide(&main(small)).intersection(&main(big));
        if both.area() <= 1.0 || both.offset(-FUDGE / 2).area() <= 1.0 {
            return None;
        }
        let mut at = a.e.next_at;
        if !both.inside_or(at, true) {
            move_to(&both, &mut at, 0, C::MAX);
        }
        if grown == 0 {
            grown = a.e.grown.max(b.e.grown);
        }
        let mut all = safe_union(&both, &wide(&small.all).intersection(&big.all));
        let mut model = Shape::new();
        if to_bed && z.on_model {
            model = wide(&small.model).intersection(&big.model);
            all = safe_union(&all, &model);
        }
        let e = self.joined(&a.e, &b.e, low, at, grown);
        let reach =
            both.union(&model).offset_with(z.radius_of(&e), Join::Round).difference(&v.collision(0, low, false));
        let (bed, model) = if to_bed { (both, model) } else { (Shape::new(), both) };
        Some((reach.bounds(), Moved { e, all, bed, model, alone: false }))
    }

    /// `makeMerged`
    fn joined(&self, a: &Elem, b: &Elem, layer: C, at: Pt, grown: C) -> Elem {
        let z = self.z;
        let far = if a.target_layer > b.target_layer { a } else { b };
        let thick = a.thick.max(b.thick);
        let mut foot = 0.0;
        if z.foot_growth > 0.0 {
            let wide = (z.clear(b).max(z.clear(a)) - z.radius(thick, 0.0)).abs();
            foot = wide as f64 / (z.branch as f64 * (z.foot_growth - z.growth));
        }
        let (l, m) = (&a.last, &b.last);
        let mut e = Elem {
            target_layer: far.target_layer,
            target: far.target,
            next_at: at,
            next_layer: layer,
            thick,
            below_tip: a.below_tip.max(b.below_tip),
            to_bed: a.to_bed && b.to_bed,
            area: Arc::default(),
            at: NOWHERE,
            grown,
            flat: a.flat && b.flat,
            foot,
            near: a.near || b.near,
            roof: a.roof || b.roof,
            still: a.still.max(b.still),
            safe: a.safe || b.safe,
            last: Step {
                kind: l.kind.min(m.kind),
                speed: l.speed.min(m.speed),
                grow: l.grow || m.grow,
                clean: l.clean || m.clean,
                near: l.near && m.near,
                moves: l.moves || m.moves,
            },
            missing_roof: a.missing_roof.min(b.missing_roof),
            plain: false,
            tips: [&a.tips[..], &b.tips[..]].concat(),
            limited: a.limited || b.limited,
            reach: a.reach.max(b.reach),
            limit: Shape::new(),
            targets: vec![],
            above: [&b.above[..], &a.above[..]].concat(),
            below: None,
        };
        e.limit();
        e
    }

    /// `mergeInfluenceAreas`. It means to join more and more groups, but forgets all of them after the first round.
    fn merge_all(&self, all: Vec<Moved>, layer: C) -> Vec<Moved> {
        let n = all.len();
        if n == 0 {
            return all;
        }
        let most = 2f64.powf((ceil_div(n as C, 2) as f64).ln().floor()) as usize;
        let count = most.clamp(1, CORES);
        let (over, each) = (n % count, n / count);
        let mut groups: Vec<Vec<Moved>> = vec![vec![]];
        for m in all {
            let k = groups.len() - 1;
            groups[k].push(m);
            let len = groups[k].len();
            if len == each && k >= over || len > each {
                groups.push(vec![]);
            }
        }
        let groups: Vec<Vec<Moved>> = groups.into_par_iter().map(|g| self.merge(g, layer)).collect();
        // Those that did not change come first.
        let (mut old, mut new) = (vec![], vec![]);
        for m in groups.into_iter().flatten() {
            if m.e.next_layer == layer - 1 && m.e.above.len() > 1 { &mut new } else { &mut old }.push(m);
        }
        old.append(&mut new);
        old
    }

    /// `createLayerPathing`: follows all branches down
    fn paths(&mut self, tips: Vec<Vec<Elem>>) -> Vec<Vec<u32>> {
        let z = self.z;
        let n = tips.len();
        let mut on: Vec<Vec<u32>> = vec![];
        for l in tips {
            let from = self.all.len() as u32;
            on.push((from..from + l.len() as u32).collect());
            self.all.extend(l);
        }
        let mut last = n as C;
        let mut fresh = false;
        let most = (5000 / z.fast.max(100)).min(1000 / z.slow.max(20)).min(3000 / z.layer_height) as u64;
        let mut every = 1u64;
        for i in (1..n).rev() {
            let mut merge = (last - i as C) as u64 >= every;
            if fresh {
                merge = true;
                every = 1;
            }
            let me = &*self;
            let moved: Vec<Option<Moved>> = on[i].par_iter().map(|&id| me.increase(id, i as C, merge)).collect();
            let (mut alone, mut others) = (vec![], vec![]);
            for (m, &id) in moved.into_iter().zip(&on[i]) {
                match m {
                    Some(m) if m.alone => alone.push(m),
                    Some(m) => others.push(m),
                    None => self.all[id as usize].at = NOWHERE,
                }
            }
            if merge {
                let before = others.len();
                others = self.merge_all(others, i as C);
                last = i as C;
                if before <= others.len() && !fresh {
                    every = most.min(every + 1);
                }
            }
            fresh = !on[i - 1].is_empty();
            for m in &mut others {
                m.all = safe_union(&m.all, &Shape::new());
            }
            for m in alone.into_iter().chain(others) {
                let id = self.all.len() as u32;
                for &up in &m.e.above {
                    self.all[up as usize].below = Some(id);
                }
                self.all.push(Elem { area: Arc::new(m.all), ..m.e });
                on[i - 1].push(id);
            }
        }
        on
    }

    /// `setPointsOnAreas`: puts those above as close to this one as they can be
    fn place_above(&mut self, id: u32) {
        let at = self.all[id as usize].at;
        if at == NOWHERE {
            return;
        }
        for up in self.all[id as usize].above.clone() {
            let e = &mut self.all[up as usize];
            if e.at == NOWHERE {
                let mut p = at;
                if !e.area.inside_or(p, true) {
                    move_to(&e.area, &mut p, 0, C::MAX);
                }
                e.at = p;
            }
        }
    }

    /// `setToModelContact`: finds a place on the model for the lowest end of a branch. Tells whether that is higher up.
    fn land(&mut self, on: &mut [Vec<u32>], first: u32, layer: usize) -> bool {
        let (z, v) = (self.z, self.v);
        if self.all[first as usize].flat {
            let mut check = first;
            let mut checked = vec![];
            let mut best = None;
            if !z.to_bed && layer == 0 {
                best = Some((layer, Shape::new()));
            }
            let mut l = layer;
            while self.all[check as usize].next_layer >= l as C {
                let e = &self.all[check as usize];
                let s = e.area.intersection(&v.placeable(z.clear(e), l as C));
                if !s.is_empty() {
                    best = Some((l, s));
                }
                checked.push(check);
                match e.above[..] {
                    [up] => check = up,
                    _ => break,
                }
                l += 1;
            }
            let Some((found, area)) = best else {
                self.all[first as usize].flat = false;
                return self.land(on, first, layer);
            };
            for l in layer + 1..found.saturating_sub(1) {
                on[l].retain(|&e| e != checked[l - layer]);
            }
            if !z.to_bed && found == 0 {
                return false;
            }
            let e = &mut self.all[checked[found - layer] as usize];
            let mut p = e.next_at;
            if !area.inside_or(p, true) {
                move_to(&area, &mut p, 0, C::MAX);
            }
            e.at = p;
            return found != layer;
        }
        let e = &self.all[first as usize];
        let r = z.clear(e);
        let mut p = e.next_at;
        // The original passes what should be the last argument here in place of the one before it.
        let s = e.area.difference(&v.avoid(r, layer as C, Avoid::Collision, e.near, false));
        if !s.inside_or(p, true) {
            if !s.is_empty() {
                move_to(&s, &mut p, 0, C::MAX);
            } else {
                let under = v.under(layer as C);
                let mut places = [-r, -r / 2, 0].into_iter().map(|d| e.area.intersection(&under.offset(d)));
                match places.find(|s| !s.is_empty()) {
                    Some(s) => move_to(&s, &mut p, 0, C::MAX),
                    None => move_to(&e.area, &mut p, 0, C::MAX),
                };
            }
        }
        let e = &mut self.all[first as usize];
        e.at = p;
        e.flat = false;
        false
    }

    /// `createNodesFromArea`: picks a spot for each branch on each layer
    fn place(&mut self, on: &mut [Vec<u32>]) {
        let mut gone = HashSet::new();
        for id in on[0].clone() {
            let e = &mut self.all[id as usize];
            let mut p = e.next_at;
            if !e.area.inside_or(p, true) {
                move_to(&e.area, &mut p, 0, C::MAX);
            }
            e.at = p;
            self.place_above(id);
            if !self.z.to_bed {
                if self.land(on, id, 0) {
                    gone.insert(id);
                } else {
                    // `setToBuildplateForAllParents`
                    let mut up = vec![id];
                    while let Some(k) = up.pop() {
                        let e = &mut self.all[k as usize];
                        (e.to_bed, e.flat) = (true, true);
                        up.extend(&e.above);
                    }
                }
            }
        }
        on[0].retain(|e| !gone.contains(e));
        for i in 1..on.len() {
            gone.clear();
            for id in on[i].clone() {
                let e = &self.all[id as usize];
                if e.at == NOWHERE {
                    if e.to_bed || e.below_tip < self.z.least_to_model && !e.roof {
                        gone.insert(id);
                        for up in e.above.clone() {
                            self.all[up as usize].at = NOWHERE;
                        }
                        continue;
                    }
                    if self.land(on, id, i) {
                        gone.insert(id);
                        continue;
                    }
                }
                self.place_above(id);
            }
            on[i].retain(|e| !gone.contains(e));
        }
    }

    /// `generateBranchAreas`, for one
    fn draw(&self, layer: C, id: u32, below: Option<u32>) -> Shape {
        let (z, v) = (self.z, self.v);
        let e = &self.all[id as usize];
        let radius = z.radius_of(e);
        let mut near = e.near;
        let mut ways = vec![(V::default(), radius)];
        if !e.plain {
            ways.extend(below.map(|b| (sub(self.all[b as usize].at, e.at), radius)));
            for &up in &e.above {
                let up = &self.all[up as usize];
                ways.push((sub(up.at, e.at), z.radius_of(up).max(z.line_width)));
                near |= up.near;
            }
            ways.extend(e.targets.iter().map(|&t| (sub(t, e.at), radius.max(z.line_width))));
        }
        let round: Vec<V> = base_circle().iter().map(|v| v.mul(z.branch, 50)).collect();
        let off = v.collision(0, layer, near);
        let make = |extra: C| {
            let mut s = Shape::new();
            for (d, r) in &ways {
                let scale = (r + extra) as f64 / z.branch as f64;
                let middle = add(e.at, d.mul(1, 2));
                let (x, y) = (d.x as f64 / (scale * z.branch as f64), d.y as f64 / (scale * z.branch as f64));
                let k = 0.5 / (0.01 + (x * x + y * y).sqrt());
                let [a, b, c, d] = [
                    scale * (1.0 + x * x * k),
                    scale * (0.0 + x * y * k),
                    scale * (0.0 + x * y * k),
                    scale * (1.0 + y * y * k),
                ];
                let turn = |v: &V| {
                    let (x, y) = (v.x as f64, v.y as f64);
                    add(middle, V { x: (a * x + b * y) as C, y: (c * x + d * y) as C })
                };
                s.0.push(round.iter().map(turn).collect());
            }
            s.merged().offset(FUDGE.min(z.line_width / 4)).difference(&off)
        };
        let mut s = make(0);
        // Meant for fast moves as well, but how fast one is gets known only while drawing it.
        if radius - z.clear(e) > z.line_width {
            let half = z.line_width / 2;
            let path = |s: &Shape| s.offset(-half);
            let mut p = path(&s);
            if p.parts(false).len() > 1 {
                s = make(half);
                p = path(&s);
                if p.parts(false).len() > 1 {
                    let mut good = Shape::new();
                    for part in p.parts(false) {
                        let mut at = e.at;
                        let inside = part.inside_or(at, true);
                        if !inside {
                            move_to(&part, &mut at, 0, C::MAX);
                        }
                        if inside || dist2(e.at, at) < FUDGE * FUDGE / 4 {
                            good = good.union(&part);
                        }
                    }
                    s = good.offset(half).merged().difference(&off).merged();
                }
            }
        }
        s
    }

    /// `smoothBranchAreas`: keeps branches from getting wider at once
    fn smooth(&self, drawn: &mut [BTreeMap<u32, Shape>]) {
        let z = self.z;
        let most = 1 + z.line_width / 2;
        let odd = |id: u32| {
            let e = &self.all[id as usize];
            z.radius_of(e) != z.clear(e)
        };
        for i in 0..drawn.len().saturating_sub(1) {
            let (here, above) = drawn.split_at_mut(i + 1);
            let (here, above) = (&here[i], &mut above[0]);
            for up in here.keys().flat_map(|&k| &self.all[k as usize].above).filter(|&&k| odd(k)) {
                above.entry(*up).or_default();
            }
            let over = &*above;
            let new: Vec<Vec<(u32, Shape)>> = here
                .par_iter()
                .map(|(&id, s)| {
                    let e = &self.all[id as usize];
                    let ups: Vec<u32> = e.above.iter().copied().filter(|&k| odd(k)).collect();
                    let mut far = 0;
                    for &k in &ups {
                        let up = &self.all[k as usize];
                        far = far.max(dist(e.at, up.at) - (z.radius_of(e) - z.radius_of(up)));
                    }
                    if ups.is_empty() {
                        return vec![];
                    }
                    let room = s.offset(far + most);
                    ups.into_iter().map(|k| (k, over[&k].intersection(&room))).collect()
                })
                .collect();
            above.extend(new.into_iter().flatten());
        }
        let mut changed: HashSet<u32> = HashSet::new();
        for i in (0..drawn.len().saturating_sub(1)).rev() {
            let (here, above) = drawn.split_at_mut(i + 1);
            let (here, above) = (&mut here[i], &mut above[0]);
            for up in here.keys().flat_map(|&k| &self.all[k as usize].above) {
                above.entry(*up).or_default();
            }
            let over = &*above;
            let new: Vec<(u32, Shape)> = here
                .par_iter()
                .filter_map(|(&id, s)| {
                    let e = &self.all[id as usize];
                    if !e.above.iter().any(|&k| changed.contains(&k) || odd(k)) {
                        return None;
                    }
                    let mut room = Shape::new();
                    for k in &e.above {
                        let mut one = over[k].offset(most);
                        one.translate(sub(e.at, self.all[*k as usize].at));
                        room.push_all(&one);
                    }
                    let less = room.merged().intersection(s);
                    (less.area() < s.area()).then_some((id, less))
                })
                .collect();
            changed = new.iter().map(|n| n.0).collect();
            here.extend(new);
        }
    }

    /// `smoothBranchSkeletons`
    fn straighten(&mut self, on: &[Vec<u32>], window: usize) {
        if window < 2 {
            return;
        }
        let mut new = vec![];
        for &id in on.iter().flatten() {
            let e = &self.all[id as usize];
            let most = window.min(e.below_tip);
            let mut sum = V { x: e.at.x as C, y: e.at.y as C };
            let mut count = 1;
            let mut next = e.below;
            while let Some(b) = next.map(|b| &self.all[b as usize]).filter(|b| b.is_set() && count < most) {
                sum = sum + V { x: b.at.x as C, y: b.at.y as C };
                count += 1;
                next = b.below;
            }
            new.push((id, pt(sum.x / count as C, sum.y / count as C)));
        }
        for (id, p) in new {
            self.all[id as usize].at = p;
        }
    }
}

/// `filterFloatingLines`: fills holes that stand on nothing
fn fill_holes(layers: &mut [Shape], z: &Sizes, v: &Volumes, c: &Cfg) {
    let n = layers.len();
    let small = z.line_width as f64 / 2.0 / 1000.0;
    let d = if c.fill_outline_gaps { z.min_feature / 2 - 5 } else { c.min_wall_line_width / 2 - 5 };
    let turned = |s: &Shape| Shape(s.iter().map(|p| p.iter().rev().copied().collect()).collect());
    let holes: Vec<Vec<Shape>> = layers
        .par_iter_mut()
        .map(|l| {
            let s = union_many(&unzag(l, FUDGE)).simplify(&z.simplify);
            *l = s.offset(-d).offset(d * 2).offset(-d);
            l.remove_small(small * small, false);
            let mut holes = Shape::new();
            l.by_nesting().iter().skip(1).for_each(|p| holes.push_all(&turned(p)));
            holes.parts(false)
        })
        .collect();
    // Which holes touch the outside or the model, and else on which below they are
    let rests: Vec<Vec<Option<Vec<usize>>>> = (0..n)
        .into_par_iter()
        .map(|i| {
            if i == 0 || holes[i].is_empty() {
                return vec![];
            }
            let model = v.collision(0, i as C, true);
            let below = layers[i - 1].outside();
            let walls = below.difference(&below.offset(-c.support_wall_thickness));
            holes[i]
                .iter()
                .map(|h| {
                    let b = h.bounds().grow(EPS);
                    if h.0.len() > 1
                        || !h.intersection(&clip(&walls, &b)).is_empty()
                        || !h.intersection(&clip(&model, &b)).offset(-z.near / 2).is_empty()
                    {
                        return None;
                    }
                    let on = |(k, o): (usize, &Shape)| {
                        (b.hit(&o.bounds()) && !h.intersection(&clip(o, &b)).is_empty()).then_some(k)
                    };
                    Some(holes[i - 1].iter().enumerate().filter_map(on).collect())
                })
                .collect()
        })
        .collect();
    let mut gone: HashSet<usize> = HashSet::new();
    for i in 1..n {
        let mut keep = Shape::new();
        let mut next = HashSet::new();
        for (k, h) in holes[i].iter().enumerate() {
            if rests[i][k].as_ref().is_none_or(|on| on.iter().any(|b| !gone.contains(b))) {
                keep.push_all(h);
            } else {
                next.insert(k);
            }
        }
        gone = next;
        if !holes[i].is_empty() {
            layers[i] = layers[i].outside();
            layers[i].push_all(&turned(&keep));
        }
    }
}

/// `Polygon::smooth`: takes out tiny zigzags
fn unzag(s: &Shape, most: C) -> Shape {
    let one = |p: &Poly| -> Poly {
        let n = p.len();
        if n == 3 {
            return p.clone();
        }
        let mut out = vec![p[0]];
        let mut v02 = sub(p[2], p[0]);
        let mut keep = false;
        for i in 1..n {
            let (p1, p2, p3) = (p[i], p[(i + 1) % n], p[(i + 2) % n]);
            let (v12, v13) = (sub(p2, p1), sub(p3, p1));
            let (a, b) = (v02.left().dot(v12), v13.left().dot(v12));
            let l = v12.len();
            let zag = l <= most && a < 0 && b <= 0 && -a > v02.len() * l / 2 && -b > v13.len() * l / 2;
            if keep || !zag {
                out.push(p1);
                keep = false;
            } else {
                keep = true;
            }
            v02 = v13;
        }
        if out.len() < 3 {
            out.pop();
        }
        out
    };
    Shape(s.iter().filter(|p| p.len() > 2).map(one).collect())
}

/// `unionManySmall`
fn union_many(s: &Shape) -> Shape {
    if s.0.len() < 8 {
        return s.merged();
    }
    let pick = |odd: usize| Shape(s.iter().skip(odd).step_by(2).cloned().collect());
    union_many(&pick(1)).union(&union_many(&pick(0)))
}

/// `clipPolygonWithAABB`: leaves out what is too far away to matter
fn clip(s: &Shape, b: &Box2) -> Shape {
    let side = |p: Pt| {
        (p.x < b.min.x) as i32 + (p.x > b.max.x) as i32 * 2 + (p.y < b.min.y) as i32 * 8 + (p.y > b.max.y) as i32 * 4
    };
    let mut out = Shape::new();
    for p in s.iter() {
        let n = p.len();
        if n < 3 {
            return Shape::new();
        }
        let mut poly = vec![];
        let (mut before, mut here) = (side(p[n - 1]), side(p[0]));
        for i in 0..n - 1 {
            let next = side(p[i + 1]);
            if here == 0 || before & here & next == 0 {
                poly.push(p[i]);
                before = here;
            }
            here = next;
        }
        if !poly.is_empty() {
            let next = side(poly[0]);
            if here == 0 || before & here & next == 0 {
                poly.push(p[n - 1]);
            }
            out.0.push(poly);
        }
    }
    out
}

/// What the trees are made for
pub struct Plan<'a> {
    pub cs: &'a Cfgs,
    /// The outlines of each model by layer
    pub layers: &'a [Vec<Layer>],
    /// Those of all together
    pub outlines: &'a [Shape],
    /// For each model what hangs in the air, without and with what is held by itself
    pub hanging: &'a [Vec<(Shape, Shape)>],
    pub bed: Shape,
    pub tops: Vec<C>,
    /// Where no support may be, by layer
    pub anti: &'a [Shape],
    /// For all supports, and for a model and a distance
    pub cross_all: Option<&'a Cross>,
    pub cross: &'a (dyn Fn(usize, C) -> Option<Cross> + Sync),
}

/// `TreeSupportSettings::operator==`
fn same(a: &Cfg, b: &Cfg) -> bool {
    let nums = |c: &Cfg| {
        [
            c.support_roof_line_width,
            c.support_bottom_offset,
            c.support_wall_thickness,
            c.support_enlarged_wall_thickness,
            c.support_roof_line_distance,
            c.support_zag_skip_count,
            c.min_wall_line_width,
            c.support_tree_smooth_layers,
            c.support_wall_thickness_bottom_layers,
            c.support_wall_thickness_top_layers,
            c.support_wall_thickness_layer_smooth,
            c.support_skip_some_zags as C,
            c.support_connect_zigzags as C,
            c.fill_outline_gaps as C,
        ]
    };
    Sizes::new(a, false) == Sizes::new(b, false)
        && nums(a) == nums(b)
        && a.support_pattern == b.support_pattern
        && a.support_roof_pattern == b.support_roof_pattern
        && a.support_roof_angles == b.support_roof_angles
        && a.support_infill_angles == b.support_infill_angles
        && a.support_interface_priority == b.support_interface_priority
}

fn dump(stage: &str, all: &[Elem], on: &[Vec<u32>], area: bool) {
    if !dump::on() {
        return;
    }
    for (i, l) in on.iter().enumerate() {
        for &id in l {
            let e = &all[id as usize];
            let n = |b: bool| b as u8;
            dump::text(&format!(
                "{stage} {i} P {} {} N {} {} thick {} below {} bed {} flat {} foot {} near {} roof {} still {} safe {} miss {} plain {} reach {} grown {} up {}\n",
                e.at.x, e.at.y, e.next_at.x, e.next_at.y, e.thick, e.below_tip, n(e.to_bed), n(e.flat), e.foot, n(e.near),
                n(e.roof), e.still, n(e.safe), e.missing_roof, n(e.plain), e.reach, e.grown, e.above.len()
            ));
            if area {
                dump::shape(stage, i, &e.area);
            }
        }
        dump::text(&format!("{stage} {i} -\n"));
    }
}
fn dump_shapes<'a>(stage: &str, all: impl Iterator<Item = (usize, &'a Shape)>) {
    if dump::on() {
        all.for_each(|(i, s)| dump::shape(stage, i, s));
    }
}

impl Plan<'_> {
    /// Whether trees hold a model
    pub fn holds(cs: &Cfgs, c: &Cfg) -> bool {
        c.is_model() && !c.support_mesh && c.support_structure == "tree" && (c.support_enable || cs.painted_support)
    }

    /// `generateSupportAreas`, for models with the same settings at a time
    pub fn grow(&self, out: &mut [SupportLayer]) {
        let cs = self.cs;
        let n = self.outlines.len();
        let any = |f: fn(&Cfg) -> bool| cs.models.iter().any(f);
        let careful = any(|c| {
            c.support_top_distance == 0 || c.support_bottom_distance == 0 || c.min_feature_size < FUDGE * 2
        });
        let thick = any(|c| c.support_roof_height >= 2 * c.layer_height);
        let mut fakes: Vec<Vec<Fake>> = (0..n).map(|_| vec![]).collect();
        // The models by their settings, all of them and those with trees
        let mut kinds: Vec<Vec<usize>> = vec![];
        for (k, c) in cs.models.iter().enumerate() {
            match kinds.iter_mut().find(|g| same(&cs.models[g[0]], c)) {
                Some(g) => g.push(k),
                None => kinds.push(vec![k]),
            }
        }
        let mut turns: Vec<(usize, Vec<usize>)> = vec![];
        for (k, c) in cs.models.iter().enumerate().filter(|m| Plan::holds(cs, m.1)) {
            match turns.iter_mut().find(|t| same(&cs.models[t.1[0]], c)) {
                Some(t) => t.1.push(k),
                None => turns.push((kinds.iter().position(|g| g.contains(&k)).unwrap(), vec![k])),
            }
        }
        for (current, own) in turns {
            let c = &cs.models[own[0]];
            let z = Sizes::new(c, careful);
            let blocked = (0..n)
                .into_par_iter()
                .map(|i| {
                    let mut s = Shape::new();
                    s.push_all(&out[i].bottom);
                    s.push_all(&out[i].roof);
                    out[i].parts.iter().for_each(|p| s.push_all(&p.outline));
                    s = s.merged();
                    self.anti.get(i).into_iter().for_each(|a| s.push_all(a));
                    s.merged()
                })
                .collect();
            // `precalculate`
            let gap = z.gap_layers + 1;
            let mut top = -1;
            for m in own.iter().map(|&k| &self.hanging[k]).filter(|m| m.len() > gap) {
                if let Some(i) = (1..m.len() - gap).rev().find(|&i| !m[i + gap].0.is_empty()) {
                    if i as C > top {
                        top = i as C + 1;
                    }
                }
            }
            if top < 0 {
                continue;
            }
            let groups: Vec<Group> = kinds
                .iter()
                .map(|g| {
                    let outline = |i: usize| {
                        let mut s = Shape::new();
                        for &k in g {
                            let (c, Some(l)) = (&cs.models[k], self.layers[k].get(i)) else { continue };
                            if !c.is_model() {
                                continue;
                            }
                            let mut one = l.outlines();
                            if c.has_surfaces() {
                                one = one.union(&offset_lines(&l.open, FUDGE * 2, MITER));
                            }
                            s.push_all(&one.simplify(&c.simplify()));
                        }
                        s.merged()
                    };
                    Group::new(&cs.models[g[0]], (0..n).into_par_iter().map(outline).collect())
                })
                .collect();
            let least = |f: fn(Simplify) -> C| kinds.iter().map(|g| f(cs.models[g[0]].simplify())).min().unwrap();
            let simplify = Simplify {
                resolution: least(|s| s.resolution),
                deviation: least(|s| s.deviation),
                area_deviation: least(|s| s.area_deviation),
            };
            let mut v = Volumes::new(&z, groups, current, blocked, simplify, &self.bed);
            v.prepare(top);
            let v = &v;
            let mut extra = vec![Shape::new(); n];
            let mut tips: Vec<Vec<Elem>> = vec![vec![]; n];
            for &k in &own {
                let c = &cs.models[k];
                let pattern = Pattern { c, walls: c.walls(false), tops: self.tops.clone(), thick };
                let (basic, full): (Vec<&Shape>, Vec<&Shape>) = self.hanging[k].iter().map(|h| (&h.0, &h.1)).unzip();
                let t = Tips::new(c, &z, v, &pattern, n, |far| (self.cross)(k, far));
                for (a, b) in tips.iter_mut().zip(t.make(&basic, &full, out, &mut extra, &mut fakes)) {
                    a.extend(b);
                }
            }
            if dump::on() {
                let all: Vec<Elem> = tips.iter().flatten().cloned().collect();
                let mut k = 0;
                let on = tips.iter().map(|t| (0..t.len()).map(|_| (k, k += 1).0).collect()).collect::<Vec<_>>();
                dump("tips", &all, &on, true);
            }
            let mut t = Tree { z: &z, v, all: vec![] };
            let mut on = t.paths(tips);
            dump("paths", &t.all, &on, true);
            t.place(&mut on);
            dump("place", &t.all, &on, false);
            let pattern = Pattern { c, walls: c.walls(false), tops: self.tops.clone(), thick };
            self.draw(t, on, extra, &fakes, &pattern, out);
        }
    }

    /// `drawAreas`
    fn draw(
        &self,
        mut t: Tree,
        on: Vec<Vec<u32>>,
        extra: Vec<Shape>,
        fakes: &[Vec<Fake>],
        pattern: &Pattern,
        out: &mut [SupportLayer],
    ) {
        let c = pattern.c;
        let (z, v) = (t.z, t.v);
        let n = on.len();
        // Which one is below each
        let mut below: BTreeMap<u32, u32> = BTreeMap::new();
        let mut line: Vec<(usize, u32)> = vec![];
        for (i, l) in on.iter().enumerate() {
            for &id in l {
                let e = &t.all[id as usize];
                let b = below.get(&id);
                if i > 0
                    && (b.is_none() && e.target_layer == i as C && z.least_to_model > 0 && !e.to_bed
                        || b.is_some_and(|&b| !t.all[b as usize].is_set()))
                {
                    continue;
                }
                for &up in &e.above {
                    if t.all[up as usize].is_set() {
                        below.entry(up).or_insert(id);
                    }
                }
                line.push((i, id));
            }
        }
        t.straighten(&on, c.support_tree_smooth_layers as usize);
        let areas: Vec<Shape> = line.par_iter().map(|&(i, id)| t.draw(i as C, id, below.get(&id).copied())).collect();
        let mut drawn: Vec<BTreeMap<u32, Shape>> = vec![BTreeMap::new(); n];
        for (&(i, id), s) in line.iter().zip(areas) {
            drawn[i].insert(id, s);
        }
        let each = |d: &[BTreeMap<u32, Shape>], stage| {
            dump_shapes(stage, d.iter().enumerate().flat_map(|(i, m)| m.values().map(move |s| (i, s))))
        };
        each(&drawn, "draw");
        t.smooth(&mut drawn);
        each(&drawn, "smooth");

        // `dropNonGraciousAreas`: columns below branches that end on a slope
        let rests = |&&(i, id): &&(usize, u32)| {
            let e = &t.all[id as usize];
            !e.flat && !below.contains_key(&id) && i > 0 && !e.to_bed
        };
        let ends: Vec<_> = line.iter().filter(rests).copied().collect();
        ends.iter().for_each(|&(i, _)| _ = v.under(i as C));
        let columns: Vec<Vec<(usize, Shape)>> = ends
            .par_iter()
            .map(|&(i, id)| {
                let mut s = drawn[i].get(&id).cloned().unwrap_or_default().intersection(&v.under(i as C));
                let mut column = vec![];
                let mut k = 1;
                while s.area() > 1.0 && k < i && !s.is_empty() {
                    let l = i - k;
                    s = s.difference(&v.collision(0, l as C, false));
                    for d in drawn[l].values() {
                        s = s.difference(&d.offset(-EPS));
                    }
                    column.push((l, s.clone()));
                    k += 1;
                }
                if !s.is_empty() {
                    let s = s.offset(EPS);
                    column.iter_mut().for_each(|c| c.1 = c.1.difference(&s));
                }
                column
            })
            .collect();
        let mut support = vec![Shape::new(); n];
        for (l, s) in columns.into_iter().flatten() {
            support[l].push_all(&s);
        }

        // How thick the walls are around the middle of each branch
        let (thin, thick) = (c.support_wall_thickness, c.support_enlarged_wall_thickness);
        let smooth = c.support_wall_thickness_layer_smooth;
        let widths: Vec<Grid<(C, f32)>> = (0..n)
            .into_par_iter()
            .map(|i| {
                let mut g = Grid::new(z.branch * 2 + EPS);
                for &id in &on[i] {
                    let e = &t.all[id as usize];
                    let away = (c.support_wall_thickness_bottom_layers - i as C)
                        .max(c.support_wall_thickness_top_layers - e.below_tip as C);
                    let part = smooth.min(away) as f32 / smooth.max(1) as f32;
                    let w = lerp(thick as f64, thin.max(EPS) as f64, part.clamp(0.0, 1.0) as f64) as C;
                    let at = if e.at.x >= 0 && e.at.y >= 0 { e.at } else { e.target };
                    g.insert(at, (w, e.area.area() as f32));
                }
                g
            })
            .collect();

        // Roofs that no line would fit in are none.
        for i in 0..n {
            for (&id, s) in &drawn[i] {
                let e = &mut t.all[id as usize];
                if e.missing_roof > e.below_tip {
                    let lines = pattern.lines(s, true, i as C, c.support_roof_line_distance, None, true, false);
                    if lines.is_empty() {
                        e.missing_roof = 0;
                    }
                }
            }
        }
        let mut roof = vec![Shape::new(); n];
        let mut fractional = vec![Shape::new(); n];
        for (i, d) in drawn.iter().enumerate() {
            for (&id, s) in d {
                let e = &t.all[id as usize];
                let dense = e.missing_roof > e.below_tip;
                if e.above.is_empty() && !e.roof && i + 1 < n && z.gap % z.layer_height > 0 && !dense {
                    fractional[i + 1].push_all(s);
                }
                let to = if dense { &mut roof } else { &mut support };
                to[i].push_all(s);
            }
        }
        fractional.par_iter_mut().for_each(|f| *f = f.merged());
        for (s, x) in support.iter_mut().zip(&extra) {
            s.push_all(x);
        }
        dump_shapes("storage", support.iter().enumerate());
        fill_holes(&mut support, z, v, c);
        dump_shapes("holes", support.iter().enumerate());
        dump_shapes("sfrac", fractional.iter().enumerate());

        // `finalizeInterfaceAndSupportAreas`
        let cross = self.cross_all;
        support.par_iter_mut().zip(out.par_iter_mut()).enumerate().for_each(|(i, (s, l))| {
            let mut lines = Shape::new();
            for f in &fakes[i] {
                let all = pattern.lines(&f.area, false, i as C, f.distance, cross, false, false);
                lines.push_all(&offset_lines(&all, z.line_width / 2, MITER));
            }
            *s = s.difference(&lines.merged());
            l.roof = l.roof.union(&roof[i]);
            if !l.roof.is_empty() && s.intersection(&l.roof).area() > 1.0 {
                match c.support_interface_priority.as_str() {
                    "interface_area_overwrite_support_area" => *s = s.difference(&l.roof),
                    "support_area_overwrite_interface_area" => l.roof = l.roof.difference(s),
                    "interface_lines_overwrite_support_area" => {
                        let all =
                            pattern.lines(&l.roof, true, i as C, c.support_roof_line_distance, cross, true, false);
                        *s = s.difference(&offset_lines(&all, c.support_roof_line_width / 2, MITER));
                    }
                    "support_lines_overwrite_interface_area" => {
                        let all = pattern.lines(s, false, i as C, c.support_line_distance, cross, true, false);
                        let all = Shape::new().union(&offset_lines(&all, z.line_width / 2, MITER));
                        l.roof = l.roof.difference(&all);
                    }
                    _ => {}
                }
            }
            if z.bottom_layers > 0 && !s.is_empty() {
                let mut floor = l.bottom.clone();
                let wide = s.offset(c.support_bottom_offset).difference(&v.collision(0, i as C, false));
                for d in 0..=z.bottom_layers {
                    let at = (i as C - d as C - z.under_layers as C).max(0) as usize;
                    floor.push_all(&wide.intersection(&self.outlines[at]));
                }
                let floor = floor.merged();
                l.bottom = l.bottom.union(&floor);
                *s = s.difference(&floor.offset(10));
            }
        });
        let support = &support;
        out.par_iter_mut().enumerate().for_each(|(i, l)| {
            let early = if i > 0 { fractional[i].intersection(&support[i - 1]) } else { fractional[i].clone() };
            let mut add = |s: &Shape, inset: C, fractional: bool, distance: C| {
                for outline in s.parts(true) {
                    let bounds = outline.bounds();
                    let line_width = z.line_width;
                    l.parts.push(SupportPart {
                        outline,
                        bounds,
                        line_width,
                        inset,
                        fractional,
                        distance,
                        ..Default::default()
                    });
                }
            };
            for part in support[i].parts(false) {
                let b = part.bounds();
                let r = EPS + (b.max.x as C - b.min.x as C).max(b.max.y as C - b.min.y as C) / 2;
                let mut sum = (0f32, 0f32);
                widths[i].near(b.middle(), r, |p, (w, a)| {
                    if part.inside(p) {
                        sum = (w as f32 * a + sum.0, a + sum.1);
                    }
                    true
                });
                let w = (sum.0 / sum.1.max(1.0)) as C;
                let w = if w < thin { thin } else { w.min(thick) };
                add(&part.difference(&early), w, false, 0);
            }
            add(&early, thin, true, 0);
            for f in &fakes[i] {
                add(&f.area, 0, f.fractional, f.distance);
            }
        });
    }
}
