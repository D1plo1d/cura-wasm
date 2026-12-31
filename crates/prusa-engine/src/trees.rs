//! Supports that branch: PrusaSlicer's `TreeSupport.cpp`. Tips go below overhangs, and from there branches go down layer by layer, each
//! as the area that its middle can be in, and join. Then each gets its place.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::clipper::{Fill, Op, Pt};
use crate::edges::Grid;
use crate::geo::{whole32, whole64};
use crate::grow::Bounds;
use crate::math::{acos, cos, sin, tan};
use crate::near::split;
use crate::ops::Islands;
use crate::par;
use crate::plastic::gap2;
use crate::rows::scale;
use crate::support_lines::{self, lay, shorten, Laid, Parts, Pattern};
use crate::supports::{empty, join, kind, without_bridges, Layer, Level, NEAR};
use crate::surfaces::with;
use crate::tree_space::{closed, inside, nm, over, size, Set, Space, Way, TINY};
use crate::walls::Shape;

const PI: f64 = std::f64::consts::PI;
const LEAST_ROOF: f64 = 1e12;

/// `SupportElementState`: a branch in one layer
#[derive(Clone, Debug)]
pub struct State {
    pub plate: bool,
    pub gracious: bool,
    pub least_gap: bool,
    pub roof: bool,
    pub safe: bool,
    pub plain: bool,
    pub lost: bool,
    pub deleted: bool,
    pub marked: bool,
    pub target: i32,
    pub aim: Pt,
    pub layer: i32,
    /// How many layers below its tip it is as wide as it is here, and how many layers below it really is
    pub width: u32,
    pub down: u32,
    pub at: Option<Pt>,
    pub wider: i32,
    pub foot: f64,
    pub still: u32,
    pub last: Step,
    pub roofs: u32,
}
/// `AreaIncreaseSettings`: a way to get to the next layer
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Step {
    pub way: Way,
    pub speed: i32,
    pub wider: bool,
    pub sound: bool,
    pub least_gap: bool,
    pub moves: bool,
}
#[derive(Clone, Debug)]
pub struct Element {
    pub state: State,
    pub parents: Vec<i32>,
    pub area: Shape,
}
impl State {
    /// `propagate_down`
    fn below(&self) -> State {
        State { down: self.down + 1, layer: self.layer - 1, at: None, plain: false, ..self.clone() }
    }
    /// `support_element_radius`, and the one that counts for what is in the way
    pub fn radius(&self, s: &Set) -> i32 {
        let (width, down) = (self.width as usize, self.down as usize);
        s.radius_at(if width < s.until_layer { down.min(s.until_layer) } else { width }, self.foot)
    }
    pub fn own_radius(&self, s: &Set) -> i32 {
        s.radius_at(self.width as usize, self.foot)
    }
}

/// `make_circle`
pub fn circle(radius: f64, error: f64) -> Vec<Pt> {
    let turn = 2.0 * acos(1.0 - error / radius);
    let n = (2.0 * PI / turn).ceil() as usize;
    let step = 2.0 * PI / n as f64;
    let at = |i: usize| (cos(step * i as f64) * radius, sin(step * i as f64) * radius);
    (0..n).map(at).map(|(x, y)| Pt::new(whole32(x), whole32(y))).collect()
}
pub const CIRCLE: f64 = 25.0;
pub fn moved(p: &[Pt], by: Pt) -> Vec<Pt> {
    p.iter().map(|p| Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))).collect()
}
pub fn minus(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x.wrapping_sub(b.x), a.y.wrapping_sub(b.y))
}
pub fn far(a: Pt, b: Pt) -> f64 {
    gap2(a, b).sqrt()
}

/// `move_inside`: the nearest point on outlines, if there are any
pub fn on_outline(s: &Shape, from: Pt) -> Pt {
    let mut best = f64::MAX;
    let mut out = from;
    let v = |a: Pt, b: Pt| (b.x.wrapping_sub(a.x) as i64, b.y.wrapping_sub(a.y) as i64);
    let dot = |a: (i64, i64), b: (i64, i64)| a.0 * b.0 + a.1 * b.1;
    for p in s.iter().filter(|p| p.len() >= 2) {
        let (mut p0, mut p1) = (p[p.len() - 2], p[p.len() - 1]);
        let last = v(p0, p1);
        let mut beyond = dot(last, v(p0, from)) >= dot(last, last);
        for &p2 in p {
            let (ab, ap) = (v(p1, p2), v(p1, from));
            let l2 = dot(ab, ab);
            if l2 <= 0 {
                p1 = p2;
                continue;
            }
            let t = dot(ab, ap);
            let near = if t <= 0 {
                std::mem::replace(&mut beyond, false).then_some(p1)
            } else if t >= l2 {
                beyond = true;
                None
            } else {
                beyond = false;
                let k = t as f64 / l2 as f64;
                let to = Pt::new(whole32(ab.0 as f64 * k), whole32(ab.1 as f64 * k));
                Some(Pt::new(p1.x.wrapping_add(to.x), p1.y.wrapping_add(to.y)))
            };
            if let Some(x) = near {
                let d = v(x, from);
                let d2 = dot(d, d) as f64;
                if d2 < best {
                    (best, out) = (d2, x);
                }
            }
            (p0, p1) = (p1, p2);
        }
        let _ = p0;
    }
    if best < i64::MAX as f64 {
        out
    } else {
        from
    }
}
fn into_area(s: &Shape, p: Pt) -> Pt {
    if inside(s, p) {
        p
    } else {
        on_outline(s, p)
    }
}

/// `generate_overhangs`. `blocked`, `enforced`: in the layers of the object
pub fn overhangs(s: &Set, levels: &[Level]) -> Vec<Shape> {
    let all = &s.all;
    let mut out = vec![Shape::default(); s.raft.len() + levels.len()];
    let forced = levels.iter().any(|l| !empty(&l.enforced));
    let automatic = all.automatic != 0;
    let count = if automatic || forced { levels.len() } else { levels.len().min(all.enforce_layers.max(0) as usize) };
    let slope = if all.threshold == 0 { 0.0 } else { tan(PI * (all.threshold + 1) as f64 / 180.0) };
    let reach = scale(all.tip);
    let found = par::map(count, |k| {
        if k == 0 {
            return Shape::default();
        }
        let (own, under) = (&levels[k], &levels[k - 1]);
        let mut raw = None;
        let mut over = Shape::default();
        let by_hand = (k as i32) < all.enforce_layers;
        with(|t| {
            if automatic || by_hand {
                let by = if by_hand {
                    0.0
                } else if all.threshold == 0 {
                    let all = under.regions.iter().fold(0.0, |a: f32, r| a + r.width as f32);
                    (0.5 * (all / under.regions.len() as f32) as f64) as f32
                } else {
                    scale(under.height / slope) as f32
                };
                if by == 0.0 {
                    over = t.less(&own.slices.shape, &under.slices.shape);
                    raw = Some(over.clone());
                } else {
                    let wide = t.offset_islands(&under.slices, by);
                    over = t.less(&own.slices.shape, &wide);
                }
                if !by_hand && !empty(&own.blocked) {
                    over = t.less_safely(&over, &own.blocked);
                }
                if all.skip_bridges != 0 {
                    for r in &own.regions {
                        over = without_bridges(t, under, r, r.width as f32, std::mem::take(&mut over));
                    }
                }
            }
            if !empty(&own.enforced) {
                let raw = raw.unwrap_or_else(|| t.less(&own.slices.shape, &under.slices.shape));
                let mut more = t.both(&raw, &own.enforced);
                if !empty(&more) {
                    let s = t.union_ex(&more, Fill::NonZero);
                    let wide = t.offset_islands(&s, reach as f32);
                    more = t.less(&wide, &under.slices.shape);
                    over = if empty(&over) { more } else { t.sum(&over, &more) };
                }
            }
        });
        over
    });
    for (to, o) in out[s.raft.len()..].iter_mut().zip(found) {
        *to = o;
    }
    out
}
/// `precalculate`: up to which layer there are supports
pub fn top(s: &Set, over: &[Shape]) -> i32 {
    let from = s.raft.len().max(1).min(over.len());
    let last = over[from..].iter().rposition(|o| !empty(o)).map_or(0, |k| k + from);
    (last as i32 - s.gap_above as i32).max(0)
}

/// Where a tip can get from its place
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fate {
    Model,
    ModelGracious,
    ModelSafe,
    Plate,
    PlateSafe,
}
type Tip = (Pt, Fate);
/// What tips add. In the original threads do it as they come to it.
enum Act {
    Roof(Shape, usize, usize),
    Tip { tip: Tip, layer: usize, still: u32, roof: bool, plain: bool },
}

/// Dense layers that are made while tips are
pub struct Roofs<'a> {
    pub s: &'a Set,
    pub contacts: Vec<Option<Layer>>,
    pub dense: Vec<Option<Layer>>,
    pub dense_base: Vec<Option<Layer>>,
    /// How many dense layers there are, and how many of them are not of the base's material
    tops: usize,
    only: usize,
}
pub fn layer_at(s: &Set, kind: i32, layer: usize) -> Layer {
    let (z, bottom) = (s.z(layer), if layer > 0 { s.z(layer - 1) } else { 0.0 });
    Layer { kind, z, bottom, height: z - bottom, ..Layer::default() }
}
impl Roofs<'_> {
    pub fn new<'a>(s: &'a Set, l: &support_lines::Settings, count: usize) -> Roofs<'a> {
        let none = || vec![None; count];
        let (tops, base) = (l.tops as usize, l.tops_of_base as usize);
        Roofs { s, contacts: none(), dense: none(), dense_base: none(), tops, only: tops.wrapping_sub(base) }
    }
    fn add(&mut self, area: Shape, layer: usize, down: usize) {
        let (list, new) = match down {
            0 => (&mut self.contacts, kind::TOP_CONTACT),
            d if d <= self.only => (&mut self.dense, kind::TOP_INTERFACE),
            _ => (&mut self.dense_base, kind::TOP_INTERFACE),
        };
        if let Some(to) = list.get_mut(layer) {
            let s = self.s;
            join(&mut to.get_or_insert_with(|| layer_at(s, new, layer)).area, &area);
        }
    }
    /// `generate_raft_contact`
    pub fn raft(&mut self, first: &Islands) -> Option<usize> {
        let s = self.s;
        let mut k = s.raft.len().checked_sub(1)?;
        while k > 0 && s.raft[k] > s.all.raft_contact_top + 1e-4 {
            k -= 1;
        }
        let by = s.all.raft_expansion;
        let area = if by > 0.0 { with(|t| t.offset_islands(first, scale(by) as f32)) } else { first.shape.clone() };
        self.add(area, k, 0);
        Some(k)
    }
}

pub type Tree = Vec<Vec<Element>>;
/// All that is known while tips are placed
struct Tips<'a> {
    s: &'a Set,
    space: &'a Space,
    lines: &'a support_lines::Settings,
    spacing: &'a Mutex<f64>,
    force: bool,
    roofs: usize,
    connect: i32,
}
impl Tips<'_> {
    /// `convert_lines_to_internal`
    fn fates(&self, lines: &[Vec<Pt>], layer: usize) -> Vec<Vec<Tip>> {
        let (s, least) = (self.s, self.s.two_gaps());
        let avoid = |way, model| self.space.avoid(s.tip(), layer as i32, way, model, least);
        type Areas<'a> = Vec<(Fate, Box<dyn Fn() -> Arc<Shape> + 'a>, std::cell::OnceCell<Arc<Shape>>)>;
        let mut areas: Areas = vec![
            (Fate::PlateSafe, Box::new(|| avoid(Way::Safe, false)), Default::default()),
            (Fate::Plate, Box::new(|| avoid(Way::Fast, false)), Default::default()),
        ];
        if s.on_model {
            areas.push((Fate::ModelSafe, Box::new(|| avoid(Way::Safe, true)), Default::default()));
            areas.push((Fate::ModelGracious, Box::new(|| avoid(Way::Fast, true)), Default::default()));
            let wall = || self.space.wall(s.tip(), layer as i32, least);
            areas.push((Fate::Model, Box::new(wall), Default::default()));
        }
        let mut out = vec![];
        for l in lines {
            let mut now = vec![];
            for &p in l {
                match areas.iter().find(|(_, make, known)| !inside(known.get_or_init(make), p)) {
                    Some((fate, ..)) => now.push((p, *fate)),
                    None if !now.is_empty() => out.push(std::mem::take(&mut now)),
                    None => {}
                }
            }
            if !now.is_empty() {
                out.push(now);
            }
        }
        out
    }
    /// `evaluate_point_for_next_layer_function`: whether a tip can go on below `layer`
    fn goes_on(&self, layer: usize, (p, fate): Tip) -> bool {
        let (s, least, under) = (self.s, self.s.two_gaps(), layer as i32 - 1);
        let way = if fate == Fate::PlateSafe { Way::Safe } else { Way::Fast };
        if !inside(&self.space.avoid(s.tip(), under, way, false, least), p) {
            return true;
        }
        let area = match fate {
            _ if !s.on_model => return false,
            Fate::Plate | Fate::PlateSafe => return false,
            Fate::ModelSafe => self.space.avoid(s.tip(), under, Way::Safe, true, least),
            Fate::ModelGracious => self.space.avoid(s.tip(), under, Way::Fast, true, least),
            Fate::Model => self.space.wall(s.tip(), under, least),
        };
        !inside(&area, p)
    }
    /// `split_lines`: the parts of lines where that is so, and those where it is not
    fn split(&self, lines: Vec<Vec<Tip>>, layer: usize) -> [Vec<Vec<Tip>>; 2] {
        let mut out = [vec![], vec![]];
        for l in lines {
            let (mut now, mut part) = (0, vec![]);
            for tip in l {
                let to = !self.goes_on(layer, tip) as usize;
                if to != now {
                    if !part.is_empty() {
                        out[now].push(std::mem::take(&mut part));
                    }
                    now = to;
                }
                part.push(tip);
            }
            if !part.is_empty() {
                out[now].push(part);
            }
        }
        out
    }
    /// `generate_support_infill_lines`
    fn pattern(&self, area: &Shape, roof: bool, layer: usize, apart: i32) -> Shape {
        let l = self.lines;
        let (flow, pattern) = if roof {
            (&l.dense, Pattern::of(self.s.all.dense_pattern))
        } else {
            (&l.base, Pattern::of(l.base_pattern))
        };
        let quarter = (PI / 4.0) as f32;
        let mut angle = match roof {
            // In the original this looks as if it depended on the layer.
            true if l.dense_angle + (layer & 1) as f32 != 0.0 => -quarter,
            true => quarter,
            false => l.base_angle,
        };
        let wide = scale(flow.spacing as f64) as f32;
        let density = if roof { l.dense_density as f32 } else { wide / (wide + apart as f32) };
        angle += match pattern {
            Pattern::Straight | Pattern::Rings if layer & 1 == 1 => (PI / 2.0) as f32,
            Pattern::Honeycomb => (PI / 3.0) as f32 * (layer % 3) as f32,
            _ => 0.0,
        };
        angle += (PI / 2.0) as f32;
        let islands = with(|t| t.union_ex(area, Fill::NonZero));
        let mut out = Shape::default();
        for r in islands.each() {
            let [left, top, right, bottom] = Bounds::of(islands.shape.get(r.start)).0;
            let through = Pt::new(left.wrapping_add(right) / 2, top.wrapping_add(bottom) / 2);
            let how = Laid { angle, spacing: flow.spacing as f64, density, through, object: [0; 4] };
            join(&mut out, &lay(&islands.some(r), pattern, &how, self.spacing));
        }
        out
    }
    fn roof_pattern(&self, area: &Shape, layer: usize) -> Shape {
        self.pattern(area, true, layer, self.s.apart_dense)
    }

    /// `sample_overhang_area`
    fn sample(&self, mut area: Shape, large: bool, layer: usize, acts: &mut Vec<Act>) {
        let s = self.s;
        let mut tips = vec![];
        let (mut down, mut last) = (0, 0);
        if large {
            let mut added = vec![Shape::default(); self.roofs];
            let mut before = area.clone();
            while down < self.roofs && layer - down >= 1 {
                let (under, least) = ((layer - down - 1) as i32, s.two_gaps());
                let wall = if s.on_model {
                    self.space.wall(s.tip(), under, least)
                } else {
                    self.space.avoid(s.tip(), under, Way::Fast, false, least)
                };
                let next = with(|t| {
                    let wall = t.wider(&wall, scale(0.005) as f32);
                    t.less(&area, &wall)
                });
                if size(&next) < LEAST_ROOF {
                    if down > 0 {
                        let at = layer - (down - 1);
                        let lines = spread(&self.roof_pattern(&before, at), self.connect as f64, 1);
                        [tips, _] = self.split(self.fates(&lines, at), at);
                    }
                    break;
                }
                added[down] = area.clone();
                before = std::mem::replace(&mut area, next);
                down += 1;
            }
            last = down.max(1) - 1;
            if tips.is_empty() && down != 0 && empty(&self.roof_pattern(&area, layer - last)) {
                if let Some(k) = (0..down).find(|k| empty(&self.roof_pattern(&added[*k], layer - k))) {
                    down = k;
                    last = down.max(1) - 1;
                }
            }
            added.truncate(down);
            for (k, a) in added.into_iter().enumerate().filter(|a| !empty(&a.1)) {
                acts.push(Act::Roof(a, layer - k, k));
            }
        }
        if tips.is_empty() {
            let roof = down > 0;
            let apart = if roof { s.apart_dense } else { s.apart };
            let every = if !roof && large { s.min_radius / 2 } else { self.connect };
            let mut lines = spread(&self.pattern(&area, roof, layer - last, apart), every as f64, 1);
            let count: usize = lines.iter().map(Vec::len).sum();
            let around = closed(&area).iter().fold(0.0, |a, p| a + around(p));
            let least = whole32(around / self.connect as f64).clamp(1, 3) as usize;
            if count <= least {
                let less = with(|t| {
                    let less = t.wider(&area, (-s.line as f64 / 2.2) as f32);
                    if empty(&less) {
                        return less;
                    }
                    let rest = t.cut_ex(Op::Difference, &area, &less, Fill::NonZero);
                    let rest = t.blunt(|t| t.offset_islands(&rest, s.line.max(self.connect) as f32));
                    if size(&rest) < TINY {
                        less
                    } else {
                        Shape::default()
                    }
                });
                lines = spread(&closed(if empty(&less) { &area } else { &less }), self.connect as f64, least);
            }
            tips = self.fates(&lines, layer - down);
        }
        if down >= layer && large {
            acts.push(Act::Roof(area, 0, down));
        } else {
            let left = self.roofs.wrapping_sub(down);
            let still = if self.roofs > 0 { left } else { 0 };
            self.along(tips, layer - down, if self.force { left } else { 0 }, down, still, acts);
        }
    }
    /// `add_points_along_lines`
    fn along(
        &self,
        mut lines: Vec<Vec<Tip>>,
        layer: usize,
        tip_roofs: usize,
        roofs: usize,
        still: usize,
        acts: &mut Vec<Act>,
    ) {
        let s = self.s;
        let around = circle(nm(0.01) as f64, CIRCLE);
        let k = (s.min_radius / nm(0.01)) as f64;
        let around: Vec<Pt> =
            around.iter().map(|p| Pt::new(whole32(p.x as f64 * k), whole32(p.y as f64 * k))).collect();
        let mut down = 0;
        while down < tip_roofs && layer.saturating_sub(down) >= 1 {
            let at = layer - down;
            let [go, stop] = self.split(lines, at);
            lines = go;
            for tip in stop.into_iter().flatten() {
                let still = (tip_roofs - down) as u32;
                acts.push(Act::Tip { tip, layer: at, still, roof: down + roofs > 0, plain: false });
            }
            let mut area = Shape::default();
            lines.iter().flatten().for_each(|(p, _)| area.push(&moved(&around, *p)));
            acts.push(Act::Roof(area, at, down + roofs));
            down += 1;
        }
        for l in lines {
            let plain = s.min_radius < 3 * s.line && tip_roofs == 0 && down == 0 && l.len() > 5;
            for tip in l {
                let still = still.saturating_sub(down) as u32;
                acts.push(Act::Tip { tip, layer: layer - down, still, roof: down + roofs > 0, plain });
            }
        }
    }

    /// What one layer's overhangs need
    fn below(&self, layer: usize, raw: &Shape, reach: i32) -> Vec<Act> {
        let (s, least) = (self.s, self.s.two_gaps());
        let mut acts = vec![];
        let wall = if s.on_model {
            self.space.wall(s.tip(), layer as i32, least)
        } else {
            self.space.avoid(s.tip(), layer as i32, Way::Fast, false, least)
        };
        let bare = self.space.wall(0, layer as i32, true);
        let half = |v: f64| whole32(v + s.least_xy as f64);
        let (mut regular, roofs) = with(|t| {
            let wall = t.wider(&wall, scale(0.005) as f32);
            let mut regular = t.creep(raw, 0, &wall, half(s.min_radius as f64 * 1.75), 0, 1);
            let wide = t.wider(&regular, (s.line as f64 * 0.5) as f32);
            let left = t.less(raw, &wide);
            let mut left = t.both(&left, &wall);
            let few = if s.min_radius < s.line {
                s.min_radius / 2
            } else {
                let mm = |v: i32| v as f64 * 0.000001;
                let (a, b) = (mm(s.min_radius), mm(s.min_radius - s.line / 2));
                nm((a * a - b * b).sqrt())
            };
            let mut sum = 0;
            while !empty(&left) && sum + s.line / 8 < reach {
                sum += (if sum + 2 * s.line > s.min_radius { s.line / 8 } else { few }).min(reach - sum);
                let step = s.least_xy + s.line;
                let more = t.creep(&regular, whole32(1.5 * sum as f64), &bare, step, 0, 1);
                left = t.less(&left, &more);
                let wide = t.creep(&left, sum, &bare, step, 0, 1);
                let wide = t.less(&wide, &wall);
                regular = t.sum(&regular, &wide);
            }
            let mut roofs = Islands::default();
            if self.roofs > 0 {
                let all = t.creep(raw, 0, &wall, half((s.min_radius * 2) as f64), 0, 1);
                regular = t.less_safely(&regular, &all);
                roofs = t.union_ex(&all, Fill::NonZero);
            }
            (regular, roofs)
        });
        for r in roofs.each() {
            self.sample(roofs.some(r).shape, true, layer, &mut acts);
        }
        let islands = with(|t| t.union_ex(&std::mem::take(&mut regular), Fill::NonZero));
        for r in islands.each() {
            self.sample(islands.some(r).shape, false, layer, &mut acts);
        }
        acts
    }
}
/// `Polygon::length`
fn around(closed: &[Pt]) -> f64 {
    let n = closed.len() - 1;
    if n < 2 {
        return 0.0;
    }
    let first = far(closed[n - 1], closed[0]);
    closed[..n].windows(2).fold(first, |a, w| a + far(w[1], w[0]))
}

/// `polyline_sample_next_point_at_distance`
fn next_at(l: &[Pt], start: Pt, from: usize, dist: f64) -> Option<(Pt, usize)> {
    let dist2 = dist * dist;
    let whole = whole64(dist2);
    const NONE: f64 = 0.01 / 0.000001;
    let v = |a: Pt, b: Pt| (b.x.wrapping_sub(a.x) as f64, b.y.wrapping_sub(a.y) as f64);
    for i in from + 1..l.len() {
        let (a, b) = (l[i - 1], l[i]);
        let d = minus(b, start);
        if d.x as i64 * d.x as i64 + (d.y as i64 * d.y as i64) < whole {
            continue;
        }
        let ab = v(a, b);
        let l2 = ab.0 * ab.0 + ab.1 * ab.1;
        if l2 < NONE * NONE {
            let c = Pt::new(a.x.wrapping_add(b.x) / 2, a.y.wrapping_add(b.y) / 2);
            if (far(start, c) - dist).abs() < NONE {
                return Some((c, i - 1));
            }
            continue;
        }
        let w = v(a, start);
        let k = (w.0 * ab.0 + w.1 * ab.1) / l2;
        let foot = (ab.0 * k, ab.1 * k);
        let x = (w.0 - foot.0, w.1 - foot.1);
        let left = dist2 - (x.0 * x.0 + x.1 * x.1);
        if left > -NEAR {
            let left = if left < 0.0 { 0.0 } else { left };
            let rest = (ab.0 - foot.0, ab.1 - foot.1);
            if rest.0 * rest.0 + rest.1 * rest.1 >= left {
                let q = (left / l2).sqrt();
                let to = (whole32(foot.0 + ab.0 * q), whole32(foot.1 + ab.1 * q));
                return Some((Pt::new(a.x.wrapping_add(to.0), a.y.wrapping_add(to.1)), i - 1));
            }
        }
    }
    None
}
/// `ensure_maximum_distance_polyline`: points on lines, about so far apart
fn spread(lines: &Shape, dist: f64, least: usize) -> Vec<Vec<Pt>> {
    const CLOSE: f64 = 0.1 / 0.000001;
    let mut out = vec![];
    for l in lines.iter().filter(|l| !l.is_empty()) {
        let mut l = l.to_vec();
        let n = l.len();
        let len = l.windows(2).fold(0.0, |a, w| a + far(w[1], w[0]));
        let mut line = vec![];
        let mut now = if dist < CLOSE { CLOSE } else { dist };
        if len < 2.0 * dist && least <= 1 {
            shorten(&mut l, len / 2.0);
            line.extend(l.last());
            out.push(line);
            continue;
        }
        let mut end = n - 1;
        if l[0] == l[n - 1] && n > 1 {
            let mut start = 0;
            // The original keeps the square in 32 bits, where it rarely fits.
            let mut most = 0;
            for i in 0..n - 1 {
                for j in 0..n - 1 {
                    let d = gap2(l[i], l[j]);
                    if d > most as f64 {
                        (start, end) = (i, j);
                        most = whole32(d);
                    }
                }
            }
            l[..n - 1].rotate_left(start);
            l[n - 1] = l[0];
            end = (n + end - start - 1) % (n - 1);
        }
        while line.len() < least && now >= CLOSE {
            line.clear();
            let (mut at, mut i) = (l[0], 0);
            line.push(at);
            if least > 1 || far(l[0], l[end]) > now {
                line.push(l[end]);
            }
            let mut next = now;
            while let Some((p, k)) = next_at(&l, at, i, next) {
                let near = line.iter().map(|q| far(*q, p)).fold(f64::MAX, |a, d| if d < a { d } else { a });
                if near >= now {
                    line.push(p);
                    (at, i, next) = (p, k, now);
                } else if at == p {
                    if next > 2.0 * now {
                        break;
                    }
                    next += now;
                } else {
                    let left = now - near;
                    next = if left < CLOSE { CLOSE } else { left };
                    (at, i) = (p, k);
                }
            }
            now *= 0.9;
        }
        out.push(line);
    }
    out
}

/// `generate_initial_areas`: tips, and dense layers above them. `spacing`: how far apart the first pattern for supports was, or 0
pub fn tips(
    s: &Set,
    space: &Space,
    lines: &support_lines::Settings,
    over: &[Shape],
    first: &Islands,
    spacing: &Mutex<f64>,
    roofs: &mut Roofs,
    count: usize,
) -> Tree {
    let mut tree: Tree = vec![vec![]; count];
    let delta = s.gap_above + 1;
    let wide = 2.0 * s.min_radius as f64 - 1.0 * s.line as f64;
    let connect = whole32(s.line as f64 * 100.0 / s.all.rate + if wide < 0.0 { 0.0 } else { wide });
    let reach = (s.min_radius - s.line / 2).max(0) + if s.two_gaps() { s.line / 2 } else { 0 };
    let dense = s.all.tops.max(0) as usize;
    let small = s.min_radius as f64 * s.min_radius as f64 * PI;
    let force = dense > 0 && (s.all.soluble != 0 || small > LEAST_ROOF);
    let raft = roofs.raft(first);
    let from = s.raft.len().saturating_sub(delta).max(1);
    let to = over.len().saturating_sub(delta);
    let need: Vec<usize> = (from..to).filter(|k| !empty(&over[k + delta])).collect();
    let how = Tips { s, space, lines, spacing, force, roofs: dense, connect };
    let known = || spacing.lock().map_or(0.0, |v| *v) != 0.0;
    let mut acts = vec![];
    if lines.connects() {
        while acts.len() < need.len() && !known() {
            let k = need[acts.len()];
            acts.push(how.below(k, &over[k + delta], reach));
        }
    }
    let done = acts.len();
    acts.extend(par::map(need.len() - done, |i| {
        let k = need[done + i];
        how.below(k, &over[k + delta], reach)
    }));

    let point = circle(nm(0.01) as f64, CIRCLE);
    let mut there = HashSet::new();
    let cell = ((s.min_radius + 1) / 10).max(1);
    let gap = s.two_gaps();
    for act in acts.into_iter().flatten() {
        match act {
            Act::Roof(area, 0, down) if down > 0 => roofs.add(area, 0, down.min(roofs.tops)),
            Act::Roof(area, layer, down) => roofs.add(area, layer, down),
            Act::Tip { tip: (p, fate), layer, still, roof, plain } => {
                let plate = matches!(fate, Fate::Plate | Fate::PlateSafe);
                if !s.on_model && !plate || layer >= tree.len() || !there.insert((layer, p.x / cell, p.y / cell)) {
                    continue;
                }
                let mut area = Shape::default();
                area.push(&moved(&point, p));
                let last =
                    Step { way: Way::Fast, speed: 0, wider: false, sound: false, least_gap: false, moves: false };
                let state = State {
                    plate,
                    gracious: fate != Fate::Model,
                    least_gap: gap,
                    roof,
                    safe: matches!(fate, Fate::PlateSafe | Fate::ModelSafe),
                    plain,
                    lost: false,
                    deleted: false,
                    marked: false,
                    target: layer as i32,
                    aim: p,
                    layer: layer as i32,
                    width: 0,
                    down: 0,
                    at: Some(p),
                    wider: 0,
                    foot: 0.0,
                    still,
                    last,
                    roofs: if force { still } else { 0 },
                };
                tree[layer].push(Element { state, parents: vec![], area });
            }
        }
    }
    if let Some(k) = raft {
        finish_raft(s, roofs, k, &mut tree);
    }
    tree
}
/// `finalize_raft_contact`: nothing below the raft's top, and no branches onto it from within
fn finish_raft(s: &Set, roofs: &mut Roofs, k: usize, tree: &mut Tree) {
    let first = (s.all.raft_base + s.all.raft_dense - 1).max(0) as usize;
    for i in 0..first {
        if let Some(l) = roofs.contacts.get_mut(i) {
            *l = None;
        }
        if let Some(l) = tree.get_mut(i) {
            l.clear();
        }
    }
    let by = s.all.raft_expansion;
    let Some(raft) = roofs.contacts.get(k).and_then(Option::as_ref).filter(|_| by > 0.0) else { return };
    let raft = &raft.area;
    let grid = Grid::new(raft, Bounds::of(&raft.points).wider(NEAR), nm(10.0));
    let reach = whole32(scale(by) * 2.0);
    if let Some(l) = tree.get_mut(first) {
        l.retain(|e| {
            let p = e.state.at.unwrap_or(Pt::new(i32::MAX, i32::MAX));
            !signed_distance(&grid, raft, p, reach).is_some_and(|d| d < 0.0)
        });
    }
}
/// `signed_distance_edges`
fn signed_distance(g: &Grid, s: &Shape, p: Pt, reach: i32) -> Option<f64> {
    let (mut best, mut sign) = (reach as f64, 0.0);
    let v = |a: Pt, b: Pt| (b.x.wrapping_sub(a.x) as i64, b.y.wrapping_sub(a.y) as i64);
    let dot = |a: (i64, i64), b: (i64, i64)| a.0 * b.0 + a.1 * b.1;
    let cross = |a: (i64, i64), b: (i64, i64)| a.0 * b.1 - a.1 * b.0;
    g.around(p, reach, |(i, j)| {
        let (l, j) = (s.get(i as usize), j as usize);
        let (a, b) = (l[j], l[(j + 1) % l.len()]);
        let (ab, ap) = (v(a, b), v(a, p));
        let (t, l2) = (dot(ab, ap), dot(ab, ab));
        if t < 0 {
            let d = (dot(ap, ap) as f64).sqrt();
            let before = v(l[(j + l.len() - 1) % l.len()], a);
            if d < best && dot(before, ap) > 0 {
                best = d;
                sign = if cross(before, ab) > 0 { 1.0 } else { -1.0 };
            }
        } else if t <= l2 {
            let side = ab.1 * ap.0 - ab.0 * ap.1;
            let d = (side as f64 / (l2 as f64).sqrt()).abs();
            if d < best {
                best = d;
                sign = side.signum() as f64;
            }
        }
    });
    (best < reach as f64).then_some(best * sign)
}

/// `SupportElementMerging`: a branch that is about to join others
struct Joining {
    state: State,
    parents: Vec<i32>,
    area: Shape,
    /// The parts from which it gets to the plate, and to the object
    plate: Shape,
    model: Shape,
    bounds: Bounds,
}
fn bounds(all: &[&Shape]) -> Bounds {
    let b = all.iter().filter(|s| !s.points.is_empty()).map(|s| Bounds::of(&s.points)).reduce(Bounds::with);
    b.unwrap_or(Bounds([0; 4])).wider(NEAR)
}

/// The areas that one try gives
#[derive(Default)]
struct Areas {
    plate: Shape,
    model: Shape,
    all: Shape,
}
/// `increase_single_area`
#[allow(clippy::too_many_arguments)]
fn try_step(
    s: &Set,
    space: &Space,
    how: &Step,
    layer: i32,
    parent: &Element,
    grown: &Shape,
    out: &mut Areas,
    faster: i32,
    merges: bool,
) -> Option<State> {
    let mut now = parent.state.below();
    if how.wider {
        now.width += 1;
    }
    let mut radius = now.own_radius(s);
    let (under, gap) = (layer - 1, how.least_gap);
    if how.moves {
        out.all = grown.clone();
        if faster > 0 {
            let safe = s.safe(now.least_gap);
            let wall = space.limit(parent.state.own_radius(s), layer, parent.state.least_gap);
            out.all = with(|t| t.creep(&out.all, faster, &wall, safe, safe + radius, 1));
        }
    } else {
        out.all = parent.area.clone();
    }
    let all = &out.all;
    let left = |wall: &Shape| with(|t| t.less_near(all, wall));
    let safe = |wall: &Shape| {
        with(|t| {
            let s = t.less_near(all, wall);
            t.safe(&s, &Shape::default())
        })
    };
    let to_plate = |r: i32| space.avoid(r, under, how.way, false, gap);
    let to_model = |r: i32, gracious: bool| {
        if gracious {
            space.avoid(r, under, how.way, true, gap)
        } else {
            space.wall(r, under, gap)
        }
    };
    if merges || now.plate {
        out.plate = safe(&to_plate(radius));
        if !now.plate && size(&out.plate) > TINY {
            now.plate = true;
        }
    }
    if s.on_model {
        if merges || now.gracious {
            out.model = safe(&to_model(radius, true));
        }
        if !now.gracious {
            if merges && size(&out.model) >= TINY {
                now.gracious = true;
            } else {
                out.model = safe(&to_model(radius, false));
            }
        }
    }
    let mut found = size(if now.plate { &out.plate } else { &out.model });
    if how.wider && found > TINY {
        let step = |r: i32| space.step_with(r, gap);
        let fits = |next: i32, radius: i32, now: &State| {
            if step(next) <= step(radius) {
                return true;
            }
            let area = if now.plate {
                left(&to_plate(next))
            } else if s.on_model {
                left(&to_model(next, now.gracious))
            } else {
                Shape::default()
            };
            size(&area) > TINY
        };
        let before = step(radius);
        if now.own_radius(s) < s.radius && now.own_radius(s) < now.radius(s) {
            let aim = now.radius(s).min(s.radius);
            let mut most = space.next_step(radius, gap);
            while most < aim && fits(space.next_step(most + 1, gap), radius, &now) {
                most = space.next_step(most + 1, gap);
            }
            let mut width = now.width;
            while width + 1 < now.down
                && s.radius_at(width as usize + 1, now.foot) <= most
                && s.radius_at(width as usize + 1, now.foot) <= now.radius(s)
            {
                width += 1;
            }
            now.width = width;
        }
        radius = now.own_radius(s);
        let per_foot = s.grows_low - s.grows;
        let per_foot = whole32(if per_foot < 0.0 { 0.0 } else { per_foot });
        let foot = (s.wanted(under) - now.radius(s)) as f64 / per_foot as f64;
        let foot = if foot < 1.0 { foot } else { 1.0 };
        if foot > 0.0
            && now.plate
            && now.radius(s) >= s.radius
            && fits(s.radius_at(now.width as usize, now.foot + foot), radius, &now)
        {
            now.foot += foot;
            radius = now.own_radius(s);
        }
        if before != step(radius) {
            if now.plate {
                out.plate = safe(&to_plate(radius));
            }
            if s.on_model && (!now.plate || merges) {
                out.model = safe(&to_model(radius, now.gracious));
            }
            found = size(if now.plate { &out.plate } else { &out.model });
        }
    }
    (found > TINY).then_some(now)
}

/// `increase_areas_one_layer` for one branch, or None if it ends there
fn step_down(s: &Set, space: &Space, layer: i32, i: usize, parent: &Element, merges: bool) -> Option<Joining> {
    let from = &parent.state;
    let mut e = from.below();
    let own = from.own_radius(s);
    let wall = space.limit(own, layer, from.least_gap);
    let mut radius = e.own_radius(s);
    let (mut extra, mut extra_slow) = (5, 0);
    let stepped = space.step_with(own, from.least_gap);
    let next = s.radius_at(from.width as usize + 1, from.foot);
    let wider = next - own;
    let safe = s.safe(e.least_gap);
    if stepped == space.step_with(next, from.least_gap) || next < s.radius {
        extra += wider;
    } else {
        extra_slow += wider.min((s.fast + extra) - (s.slow + extra_slow));
    }
    if s.low_from > layer && s.wanted(layer - 1) < s.radius_at(e.width as usize + 1, e.foot) {
        let low = s.radius_at(from.width as usize + 1, from.foot + 1.0);
        if stepped == space.step_with(low, from.least_gap) {
            extra = whole32(extra as f64 + s.grows_low);
        } else {
            extra_slow += whole32(s.grows_low).min(s.fast - (s.slow + extra_slow));
        }
    }
    let (fast, slow) = (s.fast + extra, s.slow + extra + extra_slow);

    let mut order: Vec<Step> = vec![];
    let step = |way, speed, wider, moves| Step { way, speed, wider, sound: true, least_gap: false, moves };
    let mut add = |new: Step| {
        if !order.contains(&new) {
            order.push(new);
        }
    };
    let last = e.last;
    let was_slow = last.speed < s.fast;
    let mismatch = was_slow && last.way != Way::Slow;
    if last.moves && last.sound && e.safe && !merges && !mismatch && (e.down as usize >= s.tip_layers || was_slow) {
        let speed = if was_slow { slow } else { fast };
        add(step(last.way, speed, true, true));
        add(step(last.way, speed, false, true));
    }
    if !e.safe {
        add(step(Way::Slow, slow, true, false));
        if (e.down as usize) < s.tip_layers.div_ceil(2) {
            add(step(Way::Fast, slow, true, false));
        }
        add(step(Way::Safe, fast, true, false));
        add(step(Way::Safe, fast, false, true));
        add(step(Way::Fast, fast, false, true));
    } else {
        add(step(Way::Slow, slow, true, true));
        add(step(Way::Slow, slow, false, true));
        if (e.down as usize) < s.tip_layers {
            add(step(Way::Safe, slow, true, true));
        }
        add(step(Way::Safe, fast, true, true));
        add(step(Way::Safe, fast, false, true));
    }
    if e.least_gap {
        order = order.into_iter().flat_map(|o| [o, Step { least_gap: true, ..o }]).collect();
    }
    let stands = || {
        let place = space.place(radius, layer);
        !empty(&with(|t| t.both(&parent.area, &place)))
    };
    if e.plate || e.gracious && !stands() {
        let new = Step { sound: false, least_gap: e.least_gap, ..step(Way::Fast, fast, false, true) };
        if !order.contains(&new) {
            order.push(new);
        }
    }
    if e.down < e.still && e.safe {
        let new = step(Way::Slow, 0, true, false);
        if !order.contains(&new) {
            order.insert(0, new);
        }
    }

    let alone =
        radius / safe.max(1) - ((s.fast + extra) < radius + safe) as i32 > over(extra + extra_slow + s.slow, safe);
    let free = if alone { safe + radius } else { 0 };
    let (mut grown_slow, mut grown_fast) = (Shape::default(), Shape::default());
    let mut areas = Areas::default();
    for how in &order {
        if how.moves {
            if empty(&grown_slow) && (how.speed == slow || !alone) {
                grown_slow = with(|t| t.creep(&parent.area, extra + extra_slow + s.slow, &wall, safe, free, 2));
            }
            if empty(&grown_fast) && how.speed != slow {
                grown_fast = with(|t| {
                    if alone {
                        t.creep(&parent.area, extra + s.fast, &wall, safe, free, 1)
                    } else {
                        t.creep(&grown_slow, s.fast - (s.slow + extra_slow), &wall, safe, safe + radius, 1)
                    }
                });
            }
        }
        areas.all = Shape::default();
        let found = if how.sound {
            let grown = if how.speed == slow { &grown_slow } else { &grown_fast };
            try_step(s, space, how, layer, parent, grown, &mut areas, 0, merges)
        } else {
            // It moves farther than it should rather than end in the air.
            let area = with(|t| {
                let lines = t.wide_lines(&closed(&parent.area), scale(0.005) as f32);
                t.sum(&parent.area, &lines)
            });
            let speed = whole32((s.fast + extra) as f64 * 1.5);
            try_step(s, space, how, layer, parent, &area, &mut areas, speed, merges)
        };
        let Some(found) = found else { continue };
        e = found;
        radius = e.own_radius(s);
        e.last = *how;
        let bypass = !how.moves || how.least_gap && (e.down as usize) < s.tip_layers;
        if how.moves {
            e.still = 0;
        } else {
            e.at = from.at;
        }
        e.safe = how.way != Way::Fast;
        if !how.least_gap {
            e.least_gap = false;
        }
        let wall = space.wall(radius, layer - 1, e.least_gap);
        let area = with(|t| {
            let a = t.less_near(&areas.all, &wall);
            let b = t.safe(&areas.plate, &areas.model);
            t.safe(&a, &b)
        });
        let mut out = Joining {
            bounds: bounds(&[&area]),
            area,
            plate: Shape::default(),
            model: Shape::default(),
            parents: vec![i as i32],
            state: e,
        };
        if !bypass {
            if out.state.plate {
                out.plate = areas.plate;
            }
            if s.on_model {
                out.model = areas.model;
            }
        }
        return Some(out);
    }
    None
}

/// `merge_support_element_states`
fn merged_state(s: &Set, a: &State, b: &State, aim: Pt, layer: i32) -> State {
    let high = if a.target > b.target { a } else { b };
    let (x, y) = (&a.last, &b.last);
    let mut out = State {
        plate: a.plate && b.plate,
        gracious: a.gracious && b.gracious,
        least_gap: a.least_gap || b.least_gap,
        roof: a.roof || b.roof,
        safe: a.safe || b.safe,
        plain: false,
        lost: false,
        deleted: false,
        marked: false,
        target: high.target,
        aim,
        layer,
        width: a.width.max(b.width),
        down: a.down.max(b.down),
        at: None,
        wider: 0,
        foot: 0.0,
        still: a.still.max(b.still),
        last: Step {
            way: x.way.min(y.way),
            speed: x.speed.min(y.speed),
            wider: x.wider || y.wider,
            sound: x.sound || y.sound,
            least_gap: x.least_gap && y.least_gap,
            moves: x.moves || y.moves,
        },
        roofs: a.roofs.min(b.roofs),
    };
    if s.grows_low > 0.0 {
        let more = (a.own_radius(s).max(b.own_radius(s)) - out.own_radius(s)).abs();
        out.foot = more as f64 / (s.grows_low - s.grows);
    }
    out
}
/// `merge_influence_areas_two_elements`: puts `b` into `a` if they can become one branch.
fn merge_two(s: &Set, space: &Space, layer: i32, a: &mut Joining, b: &Joining) -> bool {
    if a.state.gracious != b.state.gracious || a.state.least_gap != b.state.least_gap {
        return false;
    }
    let (small, big) = if a.state.own_radius(s) > b.state.own_radius(s) { (b, &*a) } else { (&*a, b) };
    let delta = (big.state.radius(s) - small.state.radius(s)).abs();
    let [l, t, r, d] = small.bounds.0;
    if !Bounds([l - delta, t - delta, r + delta, d + delta]).overlap(&big.bounds) {
        return false;
    }
    let mut wider = 0;
    let plate = a.state.plate && b.state.plate;
    if !plate {
        if a.state.plate != b.state.plate {
            let (ra, rb) = (a.state.radius(s), b.state.radius(s));
            if a.state.plate {
                if rb < ra {
                    wider = b.state.wider + ra - rb;
                }
            } else if rb > ra {
                wider = a.state.wider + rb - ra;
            }
            if wider > s.most_wider {
                return false;
            }
        }
        if !a.state.roof && !b.state.roof && (b.state.down.max(a.state.down) as usize) < s.least_tall {
            return false;
        }
    }
    if !big.state.safe && small.state.safe {
        return false;
    }
    let least = big.state.least_gap && small.state.least_gap;
    let radius = small.state.own_radius(s);
    let wall = space.wall(radius, layer - 1, least);
    let cross = |x: &Shape, y: &Shape| {
        with(|t| {
            let x = t.creep(x, delta, &wall, 2 * (s.xy + radius - 3), 0, 0);
            t.both(&x, y)
        })
    };
    let both = if plate { cross(&small.plate, &big.plate) } else { cross(&small.model, &big.model) };
    if size(&both) <= TINY {
        return false;
    }
    if size(&with(|t| t.blunt(|t| t.offset(&both, scale(-0.025) as f32)))) <= TINY {
        return false;
    }
    let aim = into_area(&both, a.state.aim);
    let mut state = merged_state(s, &a.state, &b.state, aim, layer - 1);
    state.wider = if wider == 0 { a.state.wider.max(b.state.wider) } else { wider };
    let area = cross(&small.area, &big.area);
    let area = with(|t| t.safe(&area, &both));
    let mut model = Shape::default();
    if plate && s.on_model {
        model = if state.gracious {
            let m = cross(&small.model, &big.model);
            with(|t| t.safe(&m, &both))
        } else {
            area.clone()
        };
    }
    a.parents.extend(&b.parents);
    a.state = state;
    a.area = area;
    (a.plate, a.model) = if plate { (both, model) } else { (Shape::default(), both) };
    a.bounds = bounds(&[&a.area, &a.plate, &a.model]);
    true
}
/// `merge_influence_areas_leaves`
fn merge_some(s: &Set, space: &Space, layer: i32, all: &mut Vec<Joining>) {
    let mut i = 0;
    while i + 1 < all.len() {
        let (a, rest) = all.split_at_mut(i + 1);
        match rest.iter().position(|b| merge_two(s, space, layer, &mut a[i], b)) {
            Some(j) => {
                all.swap_remove(i + 1 + j);
            }
            None => i += 1,
        }
    }
}
/// `merge_influence_areas_two_sets`
fn merge_sets(s: &Set, space: &Space, layer: i32, to: &mut Vec<Joining>, from: Vec<Joining>) {
    let mut from: Vec<Option<Joining>> = from.into_iter().map(Some).collect();
    let mut begin = 0;
    for i in 0..from.len() {
        let Some(own) = &from[i] else { continue };
        let Some(k) = to.iter_mut().position(|a| merge_two(s, space, layer, a, own)) else { continue };
        from[i] = None;
        from.swap(begin, i);
        begin += 1;
        let mut j = k + 1;
        while j < to.len() {
            let (a, b) = to.split_at_mut(j);
            if merge_two(s, space, layer, &mut a[k], &b[0]) {
                to.swap_remove(j);
            } else {
                j += 1;
            }
        }
    }
    to.extend(from.into_iter().flatten());
}
/// `merge_influence_areas`, as it goes on one core
fn merge(s: &Set, space: &Space, layer: i32, mut all: Vec<Joining>) -> Vec<Joining> {
    if all.len() < 2 {
        return all;
    }
    arrange(&mut all);
    // A last one that would be alone only joins with others later.
    let first = (all.len() + 2) / 4;
    let mut sets: Vec<Vec<Joining>> = vec![];
    let mut it = all.into_iter();
    loop {
        let some: Vec<_> = it.by_ref().take(4).collect();
        if some.is_empty() {
            break;
        }
        sets.push(some);
    }
    par::change(&mut sets, |i, set| {
        if i < first {
            merge_some(s, space, layer, set);
        }
    });
    while sets.len() > 1 {
        let mut pairs: Vec<(Vec<Joining>, Vec<Joining>)> = vec![];
        let mut it = sets.into_iter();
        while let Some(a) = it.next() {
            pairs.push((a, it.next().unwrap_or_default()));
        }
        par::change(&mut pairs, |_, (a, b)| merge_sets(s, space, layer, a, std::mem::take(b)));
        sets = pairs.into_iter().map(|p| p.0).collect();
    }
    sets.pop().unwrap_or_default()
}
/// `build_modify_input`: the order that a tree of boxes puts them into
fn arrange(all: &mut [Joining]) {
    if all.len() < 2 {
        return;
    }
    let b = all[1..].iter().fold(all[0].bounds, |a, b| a.with(b.bounds)).0;
    let axis = (b[3].wrapping_sub(b[1]) > b[2].wrapping_sub(b[0])) as usize;
    let center = (all.len() - 1) / 2;
    split(all, center, |j| j.bounds.0[axis].wrapping_add(j.bounds.0[axis + 2]) / 2);
    let (a, b) = all.split_at_mut(center + 1);
    arrange(a);
    arrange(b);
}

/// `create_layer_pathing`
pub fn grow_down(s: &Set, space: &Space, tree: &mut Tree) {
    let mut last_merge = tree.len();
    let mut new = false;
    let few = (5000 / s.fast.max(100)).min(1000 / s.slow.max(20)).min(3000 / s.layer) as usize;
    let mut every = 1;
    for layer in (1..tree.len()).rev() {
        if tree[layer].is_empty() {
            continue;
        }
        let had_new = new;
        let merges = had_new || last_merge - layer >= every;
        if had_new {
            every = 1;
        }
        let (low, high) = tree.split_at_mut(layer);
        let (to, from) = (&mut low[layer - 1], &mut high[0]);
        let made = par::map(from.len(), |i| step_down(s, space, layer as i32, i, &from[i], merges));
        let mut joining = vec![];
        for (e, j) in from.iter_mut().zip(made) {
            let Some(j) = j else {
                e.state.at = None;
                e.state.gracious = false;
                e.state.lost = true;
                continue;
            };
            if empty(&j.area) {
                continue;
            }
            if empty(&j.plate) && empty(&j.model) {
                to.push(Element { state: j.state, parents: j.parents, area: j.area });
            } else {
                joining.push(j);
            }
        }
        new = !to.is_empty();
        if merges {
            joining = merge(s, space, layer as i32, joining);
            last_merge = layer;
            if !had_new {
                every = few.min(every + 1);
            }
        }
        for j in joining.into_iter().filter(|j| !empty(&j.area)) {
            let area = with(|t| t.safe(&j.area, &Shape::default()));
            to.push(Element { state: j.state, parents: j.parents, area });
        }
    }
}

/// `create_nodes_from_area`: where each branch goes through each layer
pub fn place(s: &Set, space: &Space, tree: &mut Tree) {
    let unmark = |tree: &mut Tree, k: usize| {
        if let Some(l) = tree.get_mut(k) {
            l.iter_mut().for_each(|e| e.state.marked = false);
        }
    };
    unmark(tree, 1);
    for i in 0..tree.first().map_or(0, Vec::len) {
        let e = &mut tree[0][i];
        e.state.at = Some(into_area(&e.area, e.state.aim));
        hand_on(tree, 0, i);
    }
    for layer in 1..tree.len() {
        unmark(tree, layer + 1);
        for i in 0..tree[layer].len() {
            if tree[layer][i].state.at.is_none() {
                let e = &tree[layer][i].state;
                if e.plate || (e.down as usize) < s.least_tall && !e.roof {
                    tree[layer][i].state.deleted = true;
                } else if e.gracious {
                    stand(s, space, tree, layer, i);
                } else {
                    let e = &mut tree[layer][i];
                    e.state.at = Some(into_area(&e.area, e.state.aim));
                }
            }
            let e = &mut tree[layer][i].state;
            if !e.deleted && !e.marked && e.target == layer as i32 {
                e.deleted = true;
            }
            if e.deleted {
                for p in tree[layer][i].parents.clone() {
                    tree[layer + 1][p as usize].state.at = None;
                }
            } else {
                hand_on(tree, layer, i);
            }
        }
    }
    sweep(tree);
}
/// `set_points_on_areas`
fn hand_on(tree: &mut Tree, layer: usize, i: usize) {
    let e = &tree[layer][i];
    let Some(at) = e.state.at else { return };
    for p in e.parents.clone() {
        let Some(up) = tree.get_mut(layer + 1).map(|l| &mut l[p as usize]) else { return };
        if up.state.at.is_none() {
            up.state.at = Some(into_area(&up.area, at));
        }
        up.state.marked = true;
    }
}
/// `set_to_model_contact_to_model_gracious`: a branch begins at the last layer where it can stand on the object.
fn stand(s: &Set, space: &Space, tree: &mut Tree, layer: usize, i: usize) {
    let mut last = None;
    let (mut l, mut k) = (layer, i);
    loop {
        let e = &tree[l][k];
        let place = space.place(e.state.own_radius(s), l as i32);
        if empty(&with(|t| t.both(&e.area, &place))) {
            break;
        }
        last = Some((l, k));
        if e.parents.len() != 1 {
            break;
        }
        (l, k) = (l + 1, e.parents[0] as usize);
    }
    let Some(last) = last else {
        let e = &mut tree[layer][i];
        e.state.gracious = false;
        e.state.at = Some(into_area(&e.area, e.state.aim));
        return;
    };
    let mut at = (layer, i);
    while at != last {
        let e = &mut tree[at.0][at.1];
        e.state.deleted = true;
        at = (at.0 + 1, e.parents[0] as usize);
    }
    let e = &mut tree[last.0][last.1];
    e.state.at = Some(into_area(&e.area, e.state.aim));
}
/// `remove_deleted_elements`
fn sweep(tree: &mut Tree) {
    let mut above: Vec<i32> = vec![];
    for layer in tree.iter_mut().rev() {
        let mut now: Vec<i32> = vec![];
        let mut i = 0;
        while i < layer.len() {
            if layer[i].state.deleted {
                if now.is_empty() {
                    now = (0..layer.len() as i32).collect();
                }
                while i < layer.len() && layer[layer.len() - 1].state.deleted {
                    layer.pop();
                    now[layer.len()] = -1;
                }
                if i + 1 < layer.len() {
                    layer.swap_remove(i);
                    now[i] = -1;
                    now[layer.len()] = i as i32;
                }
            } else {
                if !above.is_empty() {
                    layer[i].parents.iter_mut().for_each(|p| *p = above[*p as usize]);
                }
                i += 1;
            }
        }
        above = now;
    }
}

/// `generate_support_areas` for one object: None if it needs nothing. `slices` without those the user blocked by painting: `blocked`
pub fn make(
    s: &Set,
    lines: &support_lines::Settings,
    levels: &[Level],
    blocked: Vec<Shape>,
    spacing: &Mutex<f64>,
) -> Option<(Parts, bool)> {
    let slices: Vec<&Shape> = levels.iter().map(|l| &l.slices.shape).collect();
    let mut space = Space::new(s, &slices, blocked);
    let over = overhangs(s, levels);
    let top = top(s, &over);
    if top > 0 {
        space.prepare(s, top);
    }
    let count = (top as usize).max(s.raft.len());
    let mut roofs = Roofs::new(s, lines, count);
    let first = &levels.first()?.slices;
    let mut out = Parts::default();
    let mut bottoms = vec![None; count];
    let mut between = vec![None; count];
    if top > 0 {
        let mut tree = tips(s, &space, lines, &over, first, spacing, &mut roofs, count);
        grow_down(s, &space, &mut tree);
        place(s, &space, &mut tree);
        if s.all.organic != 0 {
            crate::tree_shapes::organic(s, &mut space, tree, &mut roofs.contacts, &mut bottoms, &mut between);
        } else {
            crate::tree_shapes::plain(s, &space, &over, tree, &mut roofs.contacts, &mut bottoms, &mut between);
        }
    } else {
        roofs.raft(first)?;
    }
    let lists = [roofs.contacts, bottoms, between, roofs.dense, roofs.dense_base];
    for (k, list) in (0..).zip(lists) {
        for l in list.into_iter().flatten() {
            let i = out.add(l);
            out.list(k).push(i);
        }
    }
    Some((out, top > 0))
}
