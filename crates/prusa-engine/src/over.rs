//! Solid infill that lies on sparse infill as a bridge: which parts of it are not held up, which way their lines go, and how
//! far they have to reach to lie on lines below. PrusaSlicer's `PrintObject::bridge_over_infill`.

use crate::clipper::{Fill, Op, Pt};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::inside::{Surfaces, PLAIN};
use crate::lines::{Line, Lines};
use crate::math::{atan2, cos, sin};
use crate::memo::{self, size_of_shape, Maker};
use crate::ops::{area, Islands};
use crate::par;
use crate::rows::scale;
use crate::surfaces::{kind, with};
use crate::walls::{Shape, Tools};
use boostvoronoi::utils::sort::sort;
use std::f64::consts::PI;
use std::sync::Arc;

const EPSILON: f64 = 0.0001;
/// How much of its height a bridge needs below
const ROOM: f32 = 0.9;

/// A region of a layer
#[derive(Clone, Default, Debug)]
pub struct Part {
    /// All that is within its walls, and what that is
    pub fill: Shape,
    pub inside: Surfaces,
    pub how: How,
}
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct How {
    /// Whether its infill is solid
    pub full: i32,
    pub lightning: i32,
    /// How bridges lie over the lines of this pattern, in parts of half a turn
    pub turn: f64,
    /// Of lines that are not bridges, in nanometres
    pub solid_spacing: i32,
    /// Of bridges: in nanometres, and in millimetres
    pub width: i32,
    pub spacing: i32,
    pub spacing_mm: f32,
    pub height: f32,
}
#[derive(Clone, Default, Debug)]
pub struct Level {
    pub print_z: f64,
    pub parts: Vec<Part>,
}
/// Part of a surface that has to be a bridge
#[derive(Clone, Debug)]
pub struct Bridge {
    pub region: usize,
    /// The number of the surface
    pub from: usize,
    pub area: Shape,
    pub angle: f64,
}

fn offset(t: &mut Tools, s: &Shape, by: f64) -> Shape {
    t.offset(s, by as f32)
}
fn closing(t: &mut Tools, s: &Shape, by: f64) -> Shape {
    let s = offset(t, s, by);
    offset(t, &s, -by)
}
fn both(t: &mut Tools, a: &Shape, b: &Shape) -> Shape {
    t.cut(Op::Intersection, a, b, Fill::NonZero)
}
fn without(t: &mut Tools, a: &Shape, b: &Shape) -> Shape {
    t.cut(Op::Difference, a, b, Fill::NonZero)
}
fn add(to: &mut Shape, s: &Shape) {
    s.iter().for_each(|p| to.push(p));
}
fn size(s: &Shape) -> f64 {
    s.iter().fold(0.0, |a, p| a + area(p))
}
/// `get_extents`, which begins at zero if there is nothing
fn extents(s: &Shape) -> Bounds {
    if s.points.is_empty() {
        return Bounds([0; 4]);
    }
    Bounds::of(&s.points)
}

impl Level {
    fn of(&self, kinds: &[u8]) -> Shape {
        let mut out = Shape::default();
        self.parts.iter().for_each(|p| add(&mut out, &p.inside.of(kinds)));
        out
    }
    fn key(&self, k: &mut Maker) {
        k.word(self.print_z.to_bits());
        for p in &self.parts {
            k.shape(&p.fill);
            k.islands(&p.inside.islands);
            p.inside.kinds.iter().for_each(|v| k.word(*v as u64));
            for m in &p.inside.more {
                [m.thickness, m.bridge_angle].iter().for_each(|v| k.word(v.to_bits()));
                k.word((m.layers as u64) << 16 | m.extra_perimeters as u64);
            }
            let h = &p.how;
            [h.full, h.lightning, h.solid_spacing, h.width, h.spacing].iter().for_each(|v| k.word(*v as u64));
            k.word(h.turn.to_bits());
            [h.spacing_mm, h.height].iter().for_each(|v| k.float(*v));
        }
    }
}

/// The solid infill of each layer that nothing below holds up
pub fn open(levels: &[Level]) -> Arc<Vec<Vec<Bridge>>> {
    let key = || {
        let mut k = Maker::new(14);
        levels.iter().for_each(|l| l.key(&mut k));
        k.done()
    };
    let bytes = |all: &Vec<Vec<Bridge>>| all.iter().flatten().map(|b| size_of_shape(&b.area) + 48).sum();
    memo::known(key, bytes, || {
        par::map(levels.len(), |k| if k == 0 { vec![] } else { with(|t| open_in(t, &levels[k], &levels[k - 1])) })
    })
}
fn open_in(t: &mut Tools, own: &Level, below: &Level) -> Vec<Bridge> {
    let spacing = own.parts[0].how.solid_spacing as f64;
    let (mut free, mut solid) = (Shape::default(), Shape::default());
    for p in &below.parts {
        add(&mut free, &p.fill);
        add(&mut solid, &p.inside.some(|k, _| k != kind::INTERNAL || p.how.full != 0).islands.shape);
    }
    let free = closing(t, &free, 100.0);
    // Without what is too narrow to hold anything
    let solid = offset(t, &solid, -spacing);
    let solid = offset(t, &solid, 4.0 * spacing);
    let free = offset(t, &free, -(3.0 * spacing));
    let free = without(t, &free, &solid);
    let mut out = vec![];
    for (region, p) in own.parts.iter().enumerate() {
        for (from, r) in p.inside.islands.each().enumerate() {
            if p.inside.kinds[from] != kind::INTERNAL_SOLID {
                continue;
            }
            let whole = p.inside.islands.some(r).shape;
            let open = both(t, &whole, &free);
            let held = size(&open) < size(&whole) - EPSILON;
            if open.ends.is_empty() || held && size(&open) <= 9.0 * spacing * spacing {
                continue;
            }
            let wide = offset(t, &open, 4.0 * spacing);
            let mut bridge = both(t, &whole, &wide);
            // Bits that would be left over are part of it.
            let wide = offset(t, &bridge, spacing);
            for bit in without(t, &whole, &wide).iter() {
                let a = area(bit);
                if a < spacing * scale(12.0) && a > spacing * spacing {
                    bridge.push(bit);
                }
            }
            let bridge = closing(t, &bridge, 100.0);
            out.push(Bridge { region, from, area: both(t, &bridge, &whole), angle: 0.0 });
        }
    }
    out
}

/// What lightning infill has to fill in each layer, with less of it where bridges are to lie on it
pub fn under_lightning(levels: &[Level], bridges: &[Vec<Bridge>]) -> Vec<Shape> {
    let sparse = [kind::INTERNAL, kind::INTERNAL_VOID];
    par::map(levels.len(), |k| {
        let own = &levels[k];
        let lit = |p: &Part| p.how.lightning != 0 && p.inside.kinds.contains(&kind::INTERNAL);
        if bridges[k].is_empty() || !levels[k - 1].parts.iter().any(lit) {
            return own.of(&sparse);
        }
        let mut out = Shape::default();
        let mut done = 0;
        for (region, p) in own.parts.iter().enumerate() {
            let open = p.inside.of(&[kind::INTERNAL]);
            if open.ends.is_empty() {
                break;
            }
            done += 1;
            with(|t| {
                let mut solid = p.inside.some(|k, _| k == kind::INTERNAL_SOLID).islands;
                for b in bridges[k].iter().filter(|b| b.region == region) {
                    let wide = t.offset(&b.area, scale(3.0) as f32);
                    solid.append(&t.cut_ex(Op::Intersection, &open, &wide, Fill::NonZero));
                }
                let solid = t.offset_ex(&solid, 10.0);
                add(&mut out, &p.inside.of(&[kind::INTERNAL_VOID]));
                add(&mut out, &t.cut_ex(Op::Difference, &open, &solid.shape, Fill::NonZero).shape);
            });
        }
        own.parts[done..].iter().for_each(|p| add(&mut out, &p.inside.of(&sparse)));
        out
    })
}

/// The surfaces of all regions of all layers, with bridges where they have to be. `lines`: the sparse infill of each layer that
/// has bridges above it
pub fn finish(levels: &[Level], bridges: &[Vec<Bridge>], lines: &[Shape]) -> Arc<Vec<Surfaces>> {
    let key = || {
        let mut k = Maker::new(15);
        levels.iter().for_each(|l| l.key(&mut k));
        lines.iter().for_each(|l| k.shape(l));
        k.done()
    };
    let bytes = |all: &Vec<Surfaces>| all.iter().map(Surfaces::bytes).sum();
    memo::known(key, bytes, || {
        let groups = groups(levels, bridges);
        let done = par::map(groups.len(), |g| {
            let mut done: Vec<Vec<Bridge>> = vec![];
            for &k in &groups[g] {
                let bridges =
                    with(|t| reach(t, levels, k, &groups[g][..done.len()], &done, &bridges[k], &lines[k - 1]));
                done.push(bridges);
            }
            done
        });
        let mut all: Vec<Option<Vec<Bridge>>> = vec![None; levels.len() + 1];
        groups.into_iter().flatten().zip(done.into_iter().flatten()).for_each(|(k, b)| all[k] = Some(b));
        let most = levels.iter().map(|l| l.parts.len()).max().unwrap_or(0).max(1);
        par::map(levels.len() * most, |i| {
            let (k, region) = (i / most, i % most);
            if all[k].is_none() && all[k + 1].is_none() {
                return levels[k].parts[region].inside.clone();
            }
            with(|t| lay(t, &levels[k], region, all[k].as_deref(), levels.get(k + 1), all[k + 1].as_deref()))
        })
    })
}
/// Layers with bridges that may be in each other's way
fn groups(levels: &[Level], bridges: &[Vec<Bridge>]) -> Vec<Vec<usize>> {
    let some: Vec<usize> = (0..levels.len()).filter(|k| !bridges[*k].is_empty()).collect();
    let covered = par::map(some.len(), |i| {
        with(|t| {
            let mut all = Shape::default();
            for b in &bridges[some[i]] {
                let [left, top, right, bottom] = extents(&b.area).wider(scale(7.0)).0;
                let mut one = Shape::default();
                one.push(&[Pt::new(left, top), Pt::new(right, top), Pt::new(right, bottom), Pt::new(left, bottom)]);
                all = t.cut(Op::Union, &all, &one, Fill::NonZero);
            }
            all
        })
    });
    let mut out: Vec<Vec<usize>> = vec![];
    for (i, &k) in some.iter().enumerate() {
        let own = &levels[k];
        let near = |last: usize| {
            levels[last].print_z >= own.print_z - (own.parts[0].how.height * ROOM) as f64 - EPSILON
                && !with(|t| both(t, &covered[i - 1], &covered[i])).ends.is_empty()
        };
        match out.last_mut() {
            Some(g) if near(g[g.len() - 1]) => g.push(k),
            _ => out.push(vec![k]),
        }
    }
    out
}
/// Bridges next to each other after each other, so that they go the same way
fn sorted(mut all: Vec<&Bridge>) -> Vec<&Bridge> {
    let left = |b: &Bridge| extents(&b.area).0;
    sort(&mut all, |a, b| {
        let (a, b) = (left(a), left(b));
        if a[0] == b[0] {
            a[1] < b[1]
        } else {
            a[0] < b[0]
        }
    });
    if all.len() > 2 {
        let [_, _, x, y] = left(all[0]);
        let away = |b: &Bridge| {
            let b = left(b);
            let (x, y) = (x as f64 - b[0] as f64, y as f64 - b[1] as f64);
            x * x + y * y
        };
        all[1..].sort_by(|a, b| away(a).total_cmp(&away(b)));
    }
    all
}
/// Where sparse infill goes far enough down for a bridge
fn deep(t: &mut Tools, levels: &[Level], k: usize, height: f32) -> Shape {
    let (mut sparse, mut rest) = (Islands::default(), Islands::default());
    let bottom = levels[k].print_z - (height * ROOM) as f64 - EPSILON;
    for i in (0..k).rev() {
        if levels[i].print_z < bottom && i + 1 < k {
            break;
        }
        for p in &levels[i].parts {
            for (n, r) in p.inside.islands.each().enumerate() {
                let of = p.inside.kinds[n];
                let open = of == kind::INTERNAL && p.how.full == 0 || of == kind::INTERNAL_VOID;
                if open { &mut sparse } else { &mut rest }.append(&p.inside.islands.some(r));
            }
        }
    }
    let [sparse, rest] = [sparse, rest].map(|s| {
        let s = t.union_ex(&s.shape, Fill::NonZero);
        t.offset2_ex(&s, 100.0, -100.0)
    });
    without(t, &sparse.shape, &rest.shape)
}

/// Makes the bridges of a layer as large as they have to be. `before`: those of the layers `lower` below it
fn reach(
    t: &mut Tools,
    levels: &[Level],
    k: usize,
    lower: &[usize],
    before: &[Vec<Bridge>],
    bridges: &[Bridge],
    lines: &Shape,
) -> Vec<Bridge> {
    let own = &levels[k];
    let bridges = sorted(bridges.iter().collect());
    let first = &own.parts[bridges[0].region].how;
    let spacing = first.spacing as f64;
    let height = first.height * ROOM;
    let mut taken = Shape::default();
    for (l, b) in lower.iter().zip(before).rev() {
        if levels[*l].print_z < own.print_z - height as f64 - EPSILON {
            break;
        }
        b.iter().for_each(|b| add(&mut taken, &b.area));
    }
    let deep = deep(t, levels, k, height);
    let deep = without(t, &deep, &taken);
    let deep = offset(t, &deep, spacing * 1.5);

    let (mut whole, mut lit) = (Shape::default(), Shape::default());
    for p in &own.parts {
        add(&mut whole, &p.fill);
        if p.how.lightning != 0 {
            add(&mut lit, &p.inside.of(&[kind::INTERNAL]));
        }
    }
    let tops = own.of(&[kind::TOP]);
    let whole = closing(t, &whole, 100.0);
    let around = closing(t, &own.of(&[kind::INTERNAL, kind::INTERNAL_SOLID]), 100.0);
    let mut around = both(t, &around, &deep);
    let narrow = offset(t, &around, -spacing);
    let anchors = t.cut_open(Op::Intersection, lines, &narrow);
    let free = offset(t, &deep, -(spacing * 4.5));

    let mut done: Vec<Bridge> = vec![];
    for b in bridges {
        let h = &own.parts[b.region].how;
        let spacing = h.spacing as f64;
        let wide = offset(t, &b.area, spacing);
        let mut area = Shape::default();
        for p in both(t, &wide, &deep).iter() {
            let mut one = Shape::default();
            one.push(p);
            if !both(t, &one, &free).ends.is_empty() {
                area.push(p);
            }
        }
        if area.ends.is_empty() {
            continue;
        }
        let limit = t.cut(Op::Union, &area, &around, Fill::NonZero);
        let mut walls = closed(&offset(t, &whole, 1.3 * spacing));
        // The original forgets that this one is in millimetres.
        add(&mut walls, &closed(&offset(t, &limit, 0.3 * h.spacing_mm as f64)));
        let mut angle = if anchors.ends.is_empty() {
            direction(&area, &pieces(&walls), 0.0)
        } else {
            direction(&area, &pieces(&anchors), h.turn)
        };
        add(&mut walls, &anchors);
        if !lit.ends.is_empty() && !both(t, &area, &lit).ends.is_empty() {
            let wide = offset(t, &area, scale(10.0));
            walls = t.cut_open(Op::Intersection, &walls, &wide);
        }
        let mut bridge = anchored(t, &area, &walls, h, angle);
        // Next to another one it goes the same way.
        let wide = offset(t, &bridge, 3.0 * spacing);
        if let Some(o) = done.iter().find(|o| !both(t, &o.area, &wide).ends.is_empty()) {
            angle = o.angle;
            bridge = anchored(t, &area, &walls, h, angle);
        }
        let s = offset(t, &bridge, -spacing);
        let s = offset(t, &s, spacing);
        let s = closing(t, &s, spacing);
        let s = both(t, &s, &limit);
        let s = both(t, &s, &whole);
        let area = without(t, &s, &tops);
        around = without(t, &around, &area);
        done.push(Bridge { area, angle, ..*b });
    }
    done
}
/// Outlines as lines that end where they begin
fn closed(s: &Shape) -> Shape {
    let mut out = Shape::default();
    for p in s.iter() {
        out.points.extend(p);
        out.push(&p[..1]);
    }
    out
}
fn pieces(s: &Shape) -> Vec<Line> {
    s.iter().flat_map(|l| l.windows(2).map(|w| (w[0], w[1]))).collect()
}

/// `determine_bridging_angle`: across most of the lines around an area
fn direction(area: &Shape, anchors: &[Line], turn: f64) -> f64 {
    let step = whole32(scale(2.0)) as f64;
    let mut found = vec![];
    if !anchors.is_empty() {
        let tree = Lines::new(anchors.to_vec());
        for p in area.iter() {
            let mut way = 0.0;
            for w in p.windows(2) {
                let (a, b) = ((w[0].x as f64, w[0].y as f64), (w[1].x as f64, w[1].y as f64));
                let v = (b.0 - a.0, b.1 - a.1);
                let l2 = v.0 * v.0 + v.1 * v.1;
                let length = l2.sqrt();
                way += length;
                if way <= step {
                    continue;
                }
                way = 0.0;
                let v = if l2 > 0.0 { (v.0 / length, v.1 / length) } else { v };
                let count = whole32((length / step).ceil());
                let each = (length / count as f64) as f32;
                for i in 0..count {
                    let by = (i as f32 * each) as f64;
                    let q = Pt::new(whole32(a.0 + v.0 * by), whole32(a.1 + v.1 * by));
                    let (a, b) = tree.nearest(q);
                    let mut angle = atan2(b.y.wrapping_sub(a.y) as f64, b.x.wrapping_sub(a.x) as f64);
                    if angle < 0.0 {
                        angle += 2.0 * PI;
                    }
                    if angle > PI {
                        angle -= PI;
                    }
                    found.push(angle + PI * 0.5);
                }
            }
        }
    }
    found.sort_by(f64::total_cmp);
    let mut counted: Vec<(f64, i32)> = vec![];
    for a in found {
        match counted.last_mut() {
            Some(last) if last.0 == a => last.1 += 1,
            _ => counted.push((a, 1)),
        }
    }
    // The part of the circle with most of them
    let low = |a: f64| counted.partition_point(|c| c.0 < a);
    let high = |a: f64| counted.partition_point(|c| c.0 <= a);
    let mut best = (0.0, 0);
    for &(a, _) in &counted {
        let (from, to) = (a - PI * 0.1, a + PI * 0.1);
        let (mut sum, mut score) = (0.0, 0);
        let mut take = |r: std::ops::Range<usize>| {
            for c in &counted[r] {
                sum += c.0 * c.1 as f64;
                score += c.1;
            }
        };
        take(low(from)..high(to));
        if from < 0.5 * PI {
            take(low(1.5 * PI - (0.5 * PI - from))..counted.len());
        }
        if from > 1.5 * PI {
            take(0..high(from - 1.5 * PI));
        }
        if score > best.1 {
            best = (sum / score as f64, score);
        }
    }
    let angle = if best.0 == 0.0 { 0.001 } else { best.0 };
    if turn == 0.0 {
        angle
    } else {
        angle + turn * PI
    }
}

fn turned(p: Pt, cos: f64, sin: f64) -> Pt {
    let (x, y) = (p.x as f64, p.y as f64);
    Pt::new(whole32((cos * x - sin * y).round()), whole32((cos * y + sin * x).round()))
}
/// `construct_anchored_polygon`: covers an area with lines that reach to the next anchor on both sides, and goes around them.
fn anchored(t: &mut Tools, area: &Shape, anchors: &Shape, h: &How, angle: f64) -> Shape {
    let align = -angle + PI * 0.5;
    let (c, s) = (cos(align), sin(align));
    let turn = |s: &Shape, c: f64, n: f64| Shape {
        points: s.points.iter().map(|p| turned(*p, c, n)).collect(),
        ends: s.ends.clone(),
    };
    let area = turn(area, c, s);
    let anchors: Vec<Line> = pieces(anchors).into_iter().map(|(a, b)| (turned(a, c, s), turned(b, c, s))).collect();
    let [left, _, right, _] = extents(&area).0;
    let [_, top, _, bottom] = Bounds::of(anchors.iter().flat_map(|(a, b)| [a, b])).0;
    let (top, bottom) = if anchors.is_empty() { (0, 0) } else { (top, bottom) };
    let (spacing, width) = (h.spacing, h.width);
    let count = (right.wrapping_sub(left).wrapping_add(spacing) - 1) / spacing;
    let anchors = Lines::new(anchors);
    let edges = Lines::new(area.iter().flat_map(|p| (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()]))).collect());
    let step = |p: Pt, by: i32| Pt::new(p.x.wrapping_add(by), p.y);

    let mut out = Shape::default();
    // Lines along the lower and the upper ends of what is open
    let mut open: Vec<(Vec<Pt>, Vec<Pt>)> = vec![];
    let end = |(mut low, high): (Vec<Pt>, Vec<Pt>), out: &mut Shape| {
        low.extend(high.iter().rev());
        out.push(&low);
    };
    for i in 0..count {
        let x = left.wrapping_add(i.wrapping_mul(spacing));
        let line = (Pt::new(x, top.wrapping_sub(spacing)), Pt::new(x, bottom.wrapping_add(spacing)));
        let mut parts: Vec<Line> = vec![];
        for w in edges.crossings(line).windows(2) {
            let mid = Pt::new(w[0].x.wrapping_add(w[1].x) / 2, w[0].y.wrapping_add(w[1].y) / 2);
            if edges.outside(mid) < 0 {
                parts.push((w[0], w[1]));
            }
        }
        let held = anchors.crossings(line);
        for p in &mut parts {
            if let Some(k) = held.partition_point(|q| q.y < p.0.y).checked_sub(1) {
                p.0 = Pt::new(held[k].x, held[k].y.wrapping_sub(width));
            }
            if let Some(q) = held.get(held.partition_point(|q| q.y <= p.1.y)) {
                p.1 = Pt::new(q.x, q.y.wrapping_add(width));
            }
        }
        for k in 1..parts.len() {
            let (a, b) = (parts[k - 1], parts[k]);
            let within = |v: i32, l: Line| v >= l.0.y && v <= l.1.y;
            if within(a.0.y, b) || within(a.1.y, b) || within(b.0.y, a) || within(b.1.y, a) {
                parts[k].0 = if a.0.y < b.0.y { a.0 } else { b.0 };
                parts[k].1 = if a.1.y < b.1.y { b.1 } else { a.1 };
                parts[k - 1].0 = a.1;
            }
        }
        parts.retain(|p| p.0 != p.1);
        sort(&mut parts, |a, b| a.0.y < b.1.y);

        let mut used = vec![false; parts.len()];
        let near = |a: Pt, b: Pt| {
            let (x, y) = (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64);
            x * x + y * y < 36.0 * spacing as f64 * spacing as f64
        };
        let half = spacing / 2;
        let go = |to: &mut Vec<Pt>, p: Pt| {
            let last = to[to.len() - 1];
            if !near(last, p) {
                to.extend([step(last, half), step(p, -half)]);
            }
            to.push(p);
        };
        let mut still = vec![];
        for (mut low, mut high) in std::mem::take(&mut open) {
            let (a, b) = (low[low.len() - 1], high[high.len() - 1]);
            let from = parts.partition_point(|p| p.1.y <= a.y);
            let to = parts.partition_point(|p| p.0.y <= b.y);
            match (from..to).find(|k| !used[*k]) {
                Some(k) => {
                    used[k] = true;
                    go(&mut low, parts[k].0);
                    go(&mut high, parts[k].1);
                    still.push((low, high));
                }
                None => {
                    low.push(step(a, half));
                    high.push(step(b, half));
                    end((low, high), &mut out);
                }
            }
        }
        open = still;
        for (p, _) in parts.iter().zip(used).filter(|(_, used)| !used) {
            open.push((vec![step(p.0, -half), p.0], vec![step(p.1, -half), p.1]));
        }
    }
    open.into_iter().for_each(|o| end(o, &mut out));
    let out = t.offset(&out, 10.0);
    let back = -align;
    turn(&out, cos(back), sin(back))
}

/// The surfaces of a region, once its bridges and those `above` are known
fn lay(
    t: &mut Tools,
    own: &Level,
    region: usize,
    bridges: Option<&[Bridge]>,
    next: Option<&Level>,
    above: Option<&[Bridge]>,
) -> Surfaces {
    let part = &own.parts[region];
    let mut gone = Shape::default();
    bridges.into_iter().flatten().for_each(|b| add(&mut gone, &b.area));
    // Around bridges, whatever is below next to a wall gets solid.
    let mut more = Shape::default();
    if let Some(next) = next {
        for b in above.into_iter().flatten() {
            let less = offset(t, &b.area, -next.parts[b.region].how.solid_spacing as f64);
            add(&mut more, &without(t, &b.area, &less));
        }
    }
    let all = t.shrink_ex(&part.inside.islands.shape, 10.0).shape;
    let less = offset(t, &all, -part.how.solid_spacing as f64);
    let rim = without(t, &all, &less);
    let more = t.cut_ex(Op::Intersection, &more, &rim, Fill::NonZero);

    let mut new = Surfaces::default();
    let sparse = t.cut_ex(Op::Difference, &part.inside.of(&[kind::INTERNAL]), &gone, Fill::NonZero);
    let sparse = t.cut_ex(Op::Difference, &sparse.shape, &more.shape, Fill::NonZero);
    new.add(&sparse, kind::INTERNAL, PLAIN);
    for b in bridges.into_iter().flatten().filter(|b| b.region == region) {
        let mut how = part.inside.more[b.from];
        how.bridge_angle = b.angle;
        new.add(&t.union_ex(&b.area, Fill::NonZero), kind::INTERNAL_BRIDGE, how);
    }
    let mut solid = part.inside.of(&[kind::INTERNAL_SOLID]);
    add(&mut solid, &more.shape);
    let solid = t.cut_ex(Op::Difference, &solid, &gone, Fill::NonZero);
    new.add(&t.offset_ex(&solid, 10.0), kind::INTERNAL_SOLID, PLAIN);

    let mut out = part.inside.some(|k, _| k != kind::INTERNAL && k != kind::INTERNAL_SOLID);
    out.append(&new);
    out
}
