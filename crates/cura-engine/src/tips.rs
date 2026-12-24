//! Where the branches of trees begin: CuraEngine's `TreeSupportTipGenerator`

use crate::cfg::Cfg;
use crate::comb::move_to;
use crate::cross::Cross;
use crate::geo::*;
use crate::infill::{degrees, Infill};
use crate::support::{ceil_div, round_div, SupportLayer};
use crate::tree::{base_circle, grow, open, Elem, Fake, NOWHERE};
use crate::volumes::*;
use crate::walls::{radians, WallSettings};
use rayon::prelude::*;
use std::collections::HashSet;

/// `LineStatus`: where a branch from a point can get to
#[derive(Clone, Copy, PartialEq, Debug)]
enum Goal {
    Unknown,
    Model,
    Flat,
    FlatSafe,
    Bed,
    BedSafe,
}
type Row = Vec<(Pt, Goal)>;

/// `generateSupportInfillLines`
pub struct Pattern<'a> {
    pub c: &'a Cfg,
    pub walls: WallSettings,
    /// The height of each layer
    pub tops: Vec<C>,
    /// Whether any model has a roof of several layers: `some_model_contains_thick_roof`
    pub thick: bool,
}
impl Pattern<'_> {
    /// `held`: whether it holds up other supports. `around`: with the lines along the edge
    #[allow(clippy::too_many_arguments)]
    pub fn lines(
        &self,
        s: &Shape,
        roof: bool,
        layer: C,
        far: C,
        cross: Option<&Cross>,
        around: bool,
        held: bool,
    ) -> Vec<Poly> {
        let c = self.c;
        let kind = match () {
            _ if held => "grid",
            _ if roof => c.support_roof_pattern.as_str(),
            _ => c.support_pattern.as_str(),
        };
        if kind == "lightning" {
            return vec![];
        }
        let angles = if roof { &c.support_roof_angles } else { &c.support_infill_angles };
        let mut angles: Vec<f64> = angles.iter().map(|&a| degrees(a)).collect();
        if angles.is_empty() {
            angles = match c.support_roof_pattern.as_str() {
                _ if !roof => vec![0.0],
                "concentric" => vec![0.0],
                "triangles" => vec![90.0],
                _ if self.thick => vec![45.0, 135.0],
                _ => vec![90.0],
            };
        }
        let walls = match () {
            _ if !around => 0,
            _ if roof => c.support_roof_wall_count * c.support_roof_line_width,
            _ => c.support_wall_thickness,
        };
        let f = Infill {
            kind,
            zigzag: if roof { kind == "zigzag" } else { c.zig_zaggify_support },
            support: true,
            width: if roof { c.support_roof_line_width } else { c.support_line_width },
            distance: far,
            angle: angles[layer.rem_euclid(angles.len() as C) as usize],
            z: self.tops[(layer.max(0) as usize).min(self.tops.len() - 1)],
            shift: if roof { 0 } else { far / 2 },
            simplify: c.simplify(),
            walls,
            connected_zigzags: !roof && c.support_connect_zigzags,
            endpieces: true,
            skip_zags: if !roof && c.support_skip_some_zags { c.support_zag_skip_count as usize } else { 0 },
            cross,
            ..Default::default()
        }
        .generate(s, &self.walls, &Shape::new(), 0);
        let mut out = f.lines;
        for (i, mut p) in f.polygons.0.into_iter().enumerate() {
            if !f.shut.get(i).is_some_and(|&s| s) {
                p.push(p[0]);
            }
            out.push(p);
        }
        for l in f.walls.iter().flatten().filter(|l| !l.j.is_empty()) {
            let mut p: Poly = l.j.iter().map(|j| j.p).collect();
            if l.closed {
                p.push(p[0]);
            }
            out.push(p);
        }
        out
    }
}

/// What the layers add to others, put together in the order of the layers afterwards
#[derive(Default)]
struct Finds {
    points: Vec<(C, Elem)>,
    roofs: Vec<(C, Shape)>,
    fractional: Vec<(C, Shape)>,
}

pub struct Tips<'a> {
    c: &'a Cfg,
    z: &'a Sizes,
    v: &'a Volumes<'a>,
    pattern: &'a Pattern<'a>,
    /// Lines instead of a dense roof
    fake: bool,
    least: f64,
    least_roof: f64,
    roof_layers: usize,
    connect: C,
    branch_distance: C,
    roof_distance: C,
    roof_outset: C,
    force_roof: bool,
    reach: C,
    gap: usize,
    lag: C,
    tip_roof: f64,
    held_distance: C,
    cross: Option<Cross>,
    /// By layer
    roof: Vec<Shape>,
    roof_tips: Vec<Shape>,
    fractional: Vec<Shape>,
}

/// `Point` by `Point`, as the original divides them
fn coarse(p: Pt, by: C) -> (C, C) {
    (p.x as C / by, p.y as C / by)
}

impl<'a> Tips<'a> {
    pub fn new(
        c: &'a Cfg,
        z: &'a Sizes,
        v: &'a Volumes<'a>,
        pattern: &'a Pattern<'a>,
        n: usize,
        cross: impl Fn(C) -> Option<Cross>,
    ) -> Tips<'a> {
        let fake = !c.support_roof_enable;
        let times = match c.support_pattern.as_str() {
            "triangles" => 3,
            "grid" => 2,
            _ => 1,
        };
        let line = (z.line_width * 100) as f64 / c.support_tree_top_rate;
        let connect = (line + f64::max(2.0 * z.tip as f64 - z.line_width as f64, 0.0)) as C;
        let least = c.minimum_support_area;
        let least_roof = if fake { 100f64.max(least) } else { c.minimum_roof_area };
        let roof_layers = if fake { 1 } else { round_div(c.support_roof_height, z.layer_height) };
        let round = (z.tip * z.tip) as f64 * std::f64::consts::PI;
        let force_roof = round > least_roof * 1e6 && roof_layers > 0 && !fake;
        let angle = radians(c.support_angle);
        let speed =
            if angle < std::f64::consts::TAU / 4.0 { (angle.tan() * z.layer_height as f64) as C } else { C::MAX };
        let lag = if speed < 2 { C::MAX } else { ceil_div(z.apart, speed / 2).max(2 * z.gap_layers) as C };
        let mut merge = 1;
        if (z.branch as f64 * z.growth) < (2 * z.slow) as f64 {
            while 2 * z.slow * merge - z.line_width < z.radius(merge as usize, 0.0) {
                merge += 1;
            }
        } else {
            merge = z.tip_layers as C;
        }
        let branch_distance = times * connect;
        Tips {
            c,
            z,
            v,
            pattern,
            fake,
            least,
            least_roof,
            roof_layers,
            connect,
            branch_distance,
            roof_distance: if fake { (times as f64 * line) as C } else { c.support_roof_line_distance },
            roof_outset: if fake { 0 } else { c.support_roof_offset },
            force_roof,
            reach: if c.support_tree_limit_branch_reach { c.support_tree_branch_reach_limit } else { 0 },
            gap: (z.gap_layers + 1).min(n),
            lag,
            tip_roof: if force_roof { z.tip as f64 * z.tip as f64 * 1e-6 * std::f64::consts::PI } else { 0.0 },
            held_distance: 2 * z.radius(merge as usize, 0.0) + z.line_width + FUDGE,
            cross: cross(branch_distance),
            roof: vec![Shape::new(); n],
            roof_tips: vec![Shape::new(); n],
            fractional: vec![Shape::new(); n],
        }
    }

    /// What tips must stay out of
    fn off(&self, layer: C) -> std::sync::Arc<Shape> {
        let on_model = self.z.on_model;
        let kind = if on_model { Avoid::Collision } else { Avoid::Fast };
        self.v.avoid(self.z.radius(0, 0.0), layer, kind, on_model, !self.z.over_z)
    }
    fn free(&self, p: Pt, layer: C, kind: Avoid, to_model: bool) -> bool {
        !self.v.avoid(self.z.radius(0, 0.0), layer, kind, to_model, !self.z.over_z).inside_or(p, true)
    }
    /// `convertLinesToInternal`
    fn sort_out(&self, lines: &[Poly], layer: C) -> Vec<Row> {
        let z = self.z;
        let mut out = vec![];
        for l in lines {
            let mut row = vec![];
            for &p in l {
                let free = |kind, to_model| self.free(p, layer, kind, to_model);
                let goal = if z.to_bed && free(Avoid::Safe, false) {
                    Goal::BedSafe
                } else if z.to_bed && free(Avoid::Fast, false) {
                    Goal::Bed
                } else if z.on_model && free(Avoid::Safe, true) {
                    Goal::FlatSafe
                } else if z.on_model && free(Avoid::Fast, true) {
                    Goal::Flat
                } else if z.on_model && free(Avoid::Collision, true) {
                    Goal::Model
                } else {
                    if !row.is_empty() {
                        out.push(std::mem::take(&mut row));
                    }
                    continue;
                };
                row.push((p, goal));
            }
            if !row.is_empty() {
                out.push(row);
            }
        }
        out
    }
    /// `getEvaluatePointForNextLayerFunction`: whether a point can move on down from this layer
    fn goes_on(&self, layer: C, (p, goal): (Pt, Goal)) -> bool {
        let z = self.z;
        let free = |kind, to_model| self.free(p, layer - 1, kind, to_model);
        let pick = |safe| if goal == safe { Avoid::Safe } else { Avoid::Fast };
        if z.to_bed && free(pick(Goal::BedSafe), false) {
            return true;
        }
        if z.on_model && goal != Goal::Bed && goal != Goal::BedSafe {
            return match goal {
                Goal::Flat | Goal::FlatSafe => free(pick(Goal::FlatSafe), true),
                _ => free(Avoid::Collision, true),
            };
        }
        false
    }

    /// `ensureMaximumDistancePolyline`: points along lines, `far` from one to the next
    fn spread(input: &[Poly], far: C, least: usize, enforce: bool) -> Vec<Poly> {
        let mut out = vec![];
        for part in input {
            let mut part = part.clone();
            if part.is_empty() {
                continue;
            }
            let long = length(&part, false);
            let mut line: Poly = vec![];
            let mut now = far.max(FUDGE * 2);
            if long < 2 * far && least <= 1 {
                line.push(along(&part, long / 2));
                out.push(line);
                continue;
            }
            let n = part.len();
            let mut end = n - 1;
            if part[0] == part[n - 1] {
                let (mut start, mut most) = (0, 0);
                for a in 0..n - 1 {
                    for b in 0..n - 1 {
                        let d = dist2(part[a], part[b]);
                        if d > most {
                            (start, end, most) = (a, b, d);
                        }
                    }
                }
                part[..n - 1].rotate_left(start);
                part[n - 1] = part[0];
                end = if n > 1 { (end + n - 1 - start) % (n - 1) } else { 0 };
            }
            while line.len() < least && now >= FUDGE * 2 {
                line.clear();
                let mut at = part[0];
                line.push(at);
                let mut ended = !(least > 1 || dist2(part[0], part[end]) > now * now);
                let mut index = 0;
                let mut step = now;
                while let Some((p, pos)) = next_at(at, step, &part, index).filter(|n| (n.1 as C) < part.len() as C - 1)
                {
                    if !ended && pos >= end {
                        index = end;
                        at = part[end];
                        ended = true;
                        line.push(at);
                        continue;
                    }
                    let near = if enforce { line.iter().map(|&q| dist2(q, p)).min().unwrap_or(C::MAX) } else { C::MAX };
                    if !enforce || near >= now * now {
                        line.push(p);
                        (at, index, step) = (p, pos, now);
                    } else if at == p {
                        if step > 2 * now {
                            break;
                        }
                        step += now;
                    } else {
                        step = ((now as f64 - (near as f64).sqrt()) as C).max(FUDGE * 2);
                        (at, index) = (p, pos);
                    }
                }
                if !ended {
                    line.push(part[end]);
                }
                now = (now as f64 * 0.9) as C;
            }
            out.push(line);
        }
        out
    }

    /// `dropOverhangAreas`, for roofs
    fn dropped(&self, basic: &[&Shape]) -> Vec<Shape> {
        let (z, v) = (self.z, self.v);
        let n = basic.len();
        let found: Vec<Vec<(usize, Shape)>> = (1..n.saturating_sub(self.gap))
            .into_par_iter()
            .map(|i| {
                let over = basic[i + self.gap];
                let mut out = vec![];
                if over.is_empty() {
                    return out;
                }
                let near = !z.over_z;
                let off = v.collision(0, i as C, near);
                let model = off.offset_with(-z.near, Join::Round);
                let far = (z.tip as f64 * 1.75 + z.near as f64) as C;
                let good = grow(over, self.roof_outset, &off, far, 0, 1, z.distance / 2, Some(&z.simplify));
                let mut rest = over.offset(self.roof_outset).difference(&good).intersection(&off).difference(&model);
                let mut lag = 1;
                while lag <= self.lag && i as C - lag >= 1 && !rest.is_empty() {
                    let low = i as C - lag;
                    out.push((low as usize, rest.clone()));
                    let off = v.collision(0, low, near).offset(EPS);
                    rest = rest.intersection(&off).merged().difference(&model);
                    lag += 1;
                }
                out
            })
            .collect();
        gather(n, found.into_iter().flatten()).into_par_iter().map(|s| s.merged()).collect()
    }

    /// `calculateRoofAreas`
    fn roofs(&mut self, basic: &[&Shape], full: &[&Shape]) {
        let (z, n) = (self.z, basic.len());
        let r = z.radius(0, 0.0);
        let dropped = if z.over_z { self.dropped(basic) } else { vec![Shape::new(); n] };
        let me = &*self;
        let found: Vec<Vec<(usize, Shape)>> = (0..n - self.gap)
            .into_par_iter()
            .map(|i| {
                let mut out = vec![];
                if basic[i + me.gap].is_empty() {
                    return out;
                }
                let off = |i: C| me.off(i).offset_with(-r, Join::Round);
                let over = full[i + me.gap].union(&dropped[i]);
                let mut s =
                    grow(&over, me.roof_outset, &off(i as C), z.line_width, 0, 1, z.distance / 2, Some(&z.simplify));
                for d in 0..me.roof_layers {
                    if (i as C - d as C) < 1 {
                        break;
                    }
                    s = s.difference(&off((i - d - 1) as C));
                    if me.fake {
                        s.remove_small(me.least_roof, false);
                    }
                    if s.area() <= EPS as f64 {
                        break;
                    }
                    out.push((i - d, s.clone()));
                }
                out
            })
            .collect();
        for (i, l) in found.iter().enumerate() {
            if let Some((_, s)) = l.first() {
                self.fractional[i].push_all(s);
            }
        }
        let maybe: Vec<Shape> = gather(n, found.into_iter().flatten())
            .into_par_iter()
            .map(|s| s.merged().offset(z.near).merged().offset(-z.near).union(&s))
            .collect();
        let me = &*self;
        let more: Vec<Shape> = (0..n)
            .into_par_iter()
            .map(|i| {
                let mut out = Shape::new();
                if maybe[i].is_empty() {
                    return out;
                }
                let off = me.off(i as C).offset_with(-r, Join::Round);
                let least = me.least_roof.max(me.tip_roof);
                let here = maybe[i].difference(&off);
                if me.fake {
                    out = here;
                    out.remove_small(least, false);
                    return out;
                }
                let mut around = Shape::new();
                let k = me.roof_layers;
                for l in i - i.min(k)..i + (n - i).min(k + 1) {
                    around.push_all(&maybe[l]);
                }
                let mut around = around.merged();
                around.remove_small(least, false);
                for p in here.parts(false) {
                    if !p.intersection(&around).is_empty() {
                        out.push_all(&p);
                    }
                }
                out
            })
            .collect();
        self.roof.par_iter_mut().zip(more).for_each(|(r, m)| *r = r.union(&m));
    }

    /// `addPointAsInfluenceArea`
    #[allow(clippy::too_many_arguments)]
    fn point(
        &self,
        f: &mut Finds,
        (p, goal): (Pt, Goal),
        layer: C,
        still: usize,
        roof: bool,
        plain: bool,
        targets: Vec<Pt>,
    ) {
        let to_bed = matches!(goal, Goal::Bed | Goal::BedSafe);
        if !self.z.on_model && !to_bed {
            return;
        }
        let flat = to_bed || matches!(goal, Goal::Flat | Goal::FlatSafe);
        let safe = matches!(goal, Goal::BedSafe | Goal::FlatSafe);
        let area = Shape(vec![base_circle().iter().map(|&v| add(p, v)).collect()]);
        let mut e = Elem::tip(p, layer, area);
        e.to_bed = to_bed;
        e.flat = flat;
        e.near = !self.z.over_z;
        e.still = still;
        e.roof = roof;
        e.safe = safe;
        e.missing_roof = if !roof && self.force_roof { still } else { 0 };
        e.plain = plain;
        e.targets = targets;
        e.limited = self.c.support_tree_limit_branch_reach;
        e.reach = self.reach;
        e.limit();
        f.points.push((layer, e));
    }

    /// `addLinesAsInfluenceAreas`
    #[allow(clippy::too_many_arguments)]
    fn points(
        &self,
        f: &mut Finds,
        mut rows: Vec<Row>,
        roof_layers: usize,
        layer: C,
        roof: bool,
        still: usize,
        connect: bool,
    ) {
        let mut d = 0;
        if self.c.support_roof_wall_count == 0 {
            let big = (self.z.tip / 50).max(1);
            let round = |p: Pt| -> Poly { base_circle().iter().map(|&v| add(p, v.mul(big, 1))).collect() };
            while d < roof_layers && layer - d as C >= 1 {
                let here = layer - d as C;
                let (on, stop) = split(&rows, |p| self.goes_on(here, p));
                let mut put = |rows: Vec<Row>| {
                    for p in rows.into_iter().flatten() {
                        self.point(f, p, here, roof_layers - d, d != 0, false, vec![]);
                    }
                };
                put(stop);
                let (on, stop) = split(&on, |(p, _)| {
                    let s = Shape(vec![round(p)]);
                    !self.pattern.lines(&s, true, here, self.roof_distance, self.cross.as_ref(), true, false).is_empty()
                });
                put(stop);
                rows = on;
                let s = Shape(rows.iter().flatten().map(|p| round(p.0)).collect()).merged();
                if d == 0 {
                    f.fractional.push((layer, s.clone()));
                }
                f.roofs.push((here, s));
                d += 1;
            }
        }
        for row in rows {
            let plain = !connect && self.z.tip < 3 * self.z.line_width && roof_layers == 0 && d == 0;
            for (k, &p) in row.iter().enumerate() {
                let mut targets = vec![];
                if connect {
                    targets.extend(k.checked_sub(1).map(|k| row[k].0));
                    targets.extend(row.get(k + 1).map(|p| p.0));
                }
                self.point(f, p, layer - d as C, still.saturating_sub(d), d != 0 || roof, plain, targets);
            }
        }
    }

    /// Lines that tips are put on
    fn support_lines(&self, s: &Shape, roof: bool, layer: C) -> Vec<Poly> {
        let far = self.held_distance;
        let distance = (if roof { self.roof_distance } else { self.branch_distance }).max(far);
        let dense = roof && !self.fake;
        self.pattern.lines(s, dense, layer, distance, self.cross.as_ref(), dense, distance == far)
    }

    /// The tips under what hangs above one layer
    fn layer(&self, basic: &[&Shape], i: usize) -> Finds {
        let (z, v) = (self.z, self.v);
        let mut f = Finds::default();
        let over = basic[i + self.gap];
        if over.is_empty() && self.roof.get(i + 1).is_none_or(Shape::is_empty) {
            return f;
        }
        let r = z.radius(0, 0.0);
        let off = self.off(i as C).offset(EPS).merged();
        let mut todo: Vec<(Shape, bool)> = vec![];
        let mut core = over.clone();
        if self.roof_layers > 0 && i + 1 < self.roof.len() {
            core = core.difference(&self.roof[i]);
            todo.extend(self.roof[i + 1].difference(&self.roof[i]).parts(true).into_iter().map(|p| (p, true)));
        }
        let far = (z.tip as f64 * 1.75 + z.near as f64) as C;
        let half = z.distance / 2;
        let mut good = grow(&core, 0, &off, far, 0, 1, half, Some(&z.simplify));
        let mut rest = core.difference(&good.offset((z.line_width as f64 * 0.5) as C)).intersection(&off);
        let w = z.line_width;
        let turn = if z.tip < w {
            z.tip / 2
        } else {
            let sq = |v: C| (v * v) as f64;
            (sq(z.tip) - sq(z.tip - w / 2)).sqrt() as C
        };
        let extra = (z.tip - w / 2).max(0) + if z.over_z { 0 } else { w / 2 };
        let mut total = 0;
        let model = v.collision(0, i as C, true);
        while total + w / 8 < extra {
            total += if total + 2 * w > z.tip { w / 8 } else { turn }.min(extra - total);
            let more = (1.5 * total as f64) as C;
            let big = grow(&good, more, &model, z.near + w, 0, 1, half, Some(&z.simplify));
            rest = rest.difference(&big.union(&self.roof[i].offset(more))).merged();
            let next = grow(&rest, total, &model, z.near + w, 0, 1, half, Some(&z.simplify));
            good = good.union(&next.difference(&off));
        }
        if z.over_z {
            for part in rest.parts(false) {
                if part.area() <= (self.least * 1e6) as C as f64 {
                    continue;
                }
                let mut lines = Self::spread(&self.support_lines(&part, false, i as C), z.tip, 1, false);
                if lines.iter().map(Vec::len).sum::<usize>() <= 3 {
                    lines = Self::spread(&open(&part), self.connect, 3, true);
                }
                let mut rows: Vec<Row> =
                    lines.iter().map(|l| l.iter().map(|&p| (p, Goal::Unknown)).collect()).collect();
                let mut lag = 1;
                while lag <= self.lag && !rows.is_empty() && i as C - lag >= 1 {
                    let low = i as C - lag;
                    // Nothing but empty rows is left from here on.
                    if rows.iter().all(Vec::is_empty) {
                        break;
                    }
                    let below = self.off(low);
                    if self.roof_layers > 0 {
                        rows = split(&rows, |p| self.roof[low as usize].inside_or(p.0, true)).1;
                    }
                    let (kept, fresh) = split(&rows, |p| below.inside_or(p.0, true));
                    rows = kept;
                    let fresh: Vec<Poly> = fresh.iter().map(|r| r.iter().map(|p| p.0).collect()).collect();
                    let fresh = self.sort_out(&fresh, low);
                    let roofs = if self.force_roof && lag as usize <= self.roof_layers { self.roof_layers } else { 0 };
                    self.points(&mut f, fresh, roofs, low, false, self.roof_layers, false);
                    lag += 1;
                }
            }
        }
        good.remove_small(self.least, false);
        todo.extend(good.parts(true).into_iter().map(|p| (p, false)));
        for (s, roof) in todo {
            let least = (s.length() / self.connect).clamp(1, EPS) as usize;
            let mut only_lines = true;
            let far = match () {
                _ if !roof => z.tip * 2,
                _ if self.fake => self.held_distance,
                _ => self.connect,
            };
            let mut lines = Self::spread(&self.support_lines(&s, roof, i as C + roof as C), far, 1, false);
            if lines.iter().map(Vec::len).sum::<usize>() <= least {
                only_lines = false;
                let small = s.offset((-w as f64 / 2.2) as C);
                let fits = !small.is_empty() && s.difference(&small.offset(w.max(self.connect))).area() < 1.0;
                lines = Self::spread(&open(if fits { &small } else { &s }), self.connect, least, true);
            }
            if roof {
                lines = push_out(&lines, &off, r + FUDGE / 2);
            }
            let mut rows = self.sort_out(&lines, i as C);
            if rows.is_empty() {
                let s = s.offset_with(r + FUDGE / 2, Join::Round).difference(&off);
                rows = self.sort_out(&Self::spread(&open(&s), self.connect, least, true), i as C);
            }
            let k = self.roof_layers;
            let still = if k > 0 && (self.force_roof || !roof) { k } else { 0 };
            self.points(&mut f, rows, if self.force_roof { k } else { 0 }, i as C, roof, still, only_lines);
        }
        f
    }

    /// `generateTips`, for one model. `extra`: what has to be printed as well
    pub fn make(
        mut self,
        basic: &[&Shape],
        full: &[&Shape],
        layers: &mut [SupportLayer],
        extra: &mut [Shape],
        fakes: &mut [Vec<Fake>],
    ) -> Vec<Vec<Elem>> {
        let n = basic.len();
        let z = self.z;
        if self.roof_layers > 0 {
            self.roofs(basic, full);
        }
        let me = &self;
        let found: Vec<Finds> = (1..(n - self.gap).max(1)).into_par_iter().map(|i| me.layer(basic, i)).collect();
        let mut tips: Vec<Vec<Elem>> = vec![vec![]; n];
        let mut there: Vec<HashSet<(C, C)>> = vec![HashSet::new(); n];
        for f in found {
            for (i, e) in f.points {
                if there[i as usize].insert(coarse(e.target, (z.tip + 1) / 10)) {
                    tips[i as usize].push(e);
                }
            }
            for (i, s) in f.roofs {
                self.roof_tips[i as usize].push_all(&s);
            }
            for (i, s) in f.fractional {
                self.fractional[i as usize].push_all(&s);
            }
        }
        let me = &self;
        let c = self.c;
        let thin = z.gap % z.layer_height != 0;
        layers.par_iter_mut().zip(extra.par_iter_mut()).zip(fakes.par_iter_mut()).enumerate().for_each(
            |(i, ((l, x), k))| {
                if me.fake {
                    let far = me.roof_distance;
                    k.push(Fake { area: me.roof[i].clone(), distance: far, fractional: false });
                    if thin && i > 0 {
                        let area = me.fractional[i - 1].intersection(&me.roof[i - 1]);
                        k.push(Fake { area, distance: far, fractional: true });
                    }
                    return;
                }
                let all = me.roof[i].union(&me.roof_tips[i]);
                if c.support_wall_thickness >= EPS && c.support_roof_wall_count == 0 {
                    for part in all.parts(false) {
                        let lines =
                            me.pattern.lines(&part, true, i as C, me.roof_distance, me.cross.as_ref(), false, false);
                        if lines.is_empty() { &mut *x } else { &mut l.roof }.push_all(&part);
                    }
                    *x = x.merged();
                    l.roof = l.roof.merged();
                    return;
                }
                if thin && i > 0 {
                    let below = me.roof[i - 1].union(&me.roof_tips[i - 1]);
                    let part = me.fractional[i - 1].intersection(&below);
                    l.fractional_roof = l.fractional_roof.union(&part);
                    l.roof.push_all(&part);
                }
                l.roof = l.roof.union(&all);
            },
        );
        // `removeUselessAddedPoints`
        let roof = |i: usize| if self.fake { self.roof[i].clone() } else { layers[i].roof.union(&extra[i]) };
        tips.par_iter_mut().enumerate().filter(|t| t.0 + 1 < n && !t.1.is_empty()).for_each(|(i, t)| {
            let (above, here) = (roof(i + 1), roof(i));
            let r = z.radius(0, 0.0);
            t.retain(|e| {
                if here.inside(e.at) {
                    return false;
                }
                if !e.roof {
                    return true;
                }
                let mut p = e.at;
                move_to(&above, &mut p, 0, C::MAX);
                !(above.is_empty() || !above.inside(e.at) && dist2(p, e.at) > r * r + FUDGE * FUDGE)
            });
        });
        debug_assert!(tips.iter().flatten().all(|e| e.at != NOWHERE));
        tips
    }
}

/// Puts what was found for each layer together
fn gather(n: usize, found: impl Iterator<Item = (usize, Shape)>) -> Vec<Shape> {
    let mut out = vec![Shape::new(); n];
    found.for_each(|(i, s)| out[i].push_all(&s));
    out
}

/// `splitLines`: the parts of lines for which something is so, and those for which it isn't
fn split(rows: &[Row], is: impl Fn((Pt, Goal)) -> bool) -> (Vec<Row>, Vec<Row>) {
    let mut out = [vec![], vec![]];
    for row in rows {
        let mut keep = true;
        let mut now = vec![];
        for &p in row {
            if is(p) != keep {
                if !now.is_empty() {
                    out[!keep as usize].push(std::mem::take(&mut now));
                }
                keep = !keep;
            }
            now.push(p);
        }
        if !now.is_empty() {
            out[!keep as usize].push(now);
        }
    }
    let [a, b] = out;
    (a, b)
}

/// `movePointsOutside`
fn push_out(lines: &[Poly], s: &Shape, most: C) -> Vec<Poly> {
    let one = |&p: &Pt| {
        if !s.inside(p) {
            return p;
        }
        let mut q = p;
        move_to(s, &mut q, 0, C::MAX);
        if dist2(p, q) < most * most {
            return q;
        }
        let part = most as f64 / dist(p, q) as f64;
        add(p, sub(q, p).times(part))
    };
    lines.iter().map(|l| l.iter().map(one).collect()).collect()
}

/// `PolygonUtils::walk`, from the first point on
fn along(p: &[Pt], mut far: C) -> Pt {
    let mut last = p[0];
    let mut i = 0;
    loop {
        i = if i + 1 == p.len() { 0 } else { i + 1 };
        let next = p[i];
        far -= dist(last, next);
        if far <= 0 {
            return add(next, sub(last, next).normal(-far));
        }
        last = next;
    }
}

/// `getNextPointWithDistance`: where a line gets `far` from a point, and after which of its points
fn next_at(from: Pt, far: C, p: &[Pt], start: usize) -> Option<(Pt, usize)> {
    let mut last = p[start % p.len()];
    for i in start..p.len() {
        let next = p[(i + 1) % p.len()];
        if shorter(sub(next, from), far) {
            last = next;
            continue;
        }
        let pn = sub(next, last);
        if shorter(pn, 100) {
            let middle = pt((next.x as C + last.x as C) / 2, (next.y as C + last.y as C) / 2);
            let d = dist(from, middle) - far;
            if d < 100 && d > -100 {
                return Some((middle, i));
            }
            last = next;
            continue;
        }
        let pf = sub(from, last);
        let long = pn.len();
        let px = pn.mul(pf.dot(pn) / long, long);
        let xf = pf + -px;
        if !shorter(xf, far) {
            last = next;
            continue;
        }
        let xr = ((far * far - xf.len2()) as f64).sqrt() as C;
        if (pn + -px).len() - xr < 1 {
            last = next;
            continue;
        }
        return Some((add(last, px + pn.mul(xr, long)), i));
    }
    None
}
