//! Which parts of a layer are painted: PrusaSlicer's `MultiMaterialSegmentation`. The colours of the mesh are brought onto the outlines
//! of the layer, and each point inside gets the colour of the part of the outline that is nearest.

use crate::clipper::{Fill, Op, Pt};
use crate::diagram::{Side, Skeleton, Source, NONE};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::lines::distance2;
use crate::math::{acos, cos};
use crate::ops::{area, without, Islands};
use crate::par;
use crate::plastic::{gap2, sub};
use crate::rows::scale;
use crate::slices::{self, Mesh, Mode, Place};
use crate::surfaces::with;
use crate::walls::{Shape, Tools};
use boostvoronoi::utils::sort::sort;
use std::f64::consts::PI;

pub type Color = u8;

/// One of the bodies of a model
#[derive(Debug)]
pub struct Body<'a> {
    pub place: Place,
    /// With a colour for each face
    pub mesh: Mesh<'a>,
    /// The faces of each colour, for tops and bottoms. Nothing for bodies that change others
    pub faces: Vec<Mesh<'a>>,
}
/// Of a region of a layer
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub nozzle: i32,
    /// How many layers a top or bottom is thick
    pub top: i32,
    pub bottom: i32,
    pub gaps: i32,
    /// Of its walls
    pub width: f32,
    pub spacing: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// How many colours there are, with 0 for what is not painted
    pub colors: usize,
    /// How deep the colours go, and how far they reach into each other, in millimetres. 0: all the way
    pub depth: f32,
    pub interlock: f32,
    /// Whether they are held together by beams instead
    pub beam: i32,
    /// Whether tops and bottoms are looked at, and those of any region
    pub flat: i32,
    pub tops: i32,
    pub bottoms: i32,
}

/// A corner of an outline, with the colours before and after it
#[derive(Clone, Copy, Debug)]
struct Corner {
    p: Pt,
    before: Color,
    after: Color,
}
/// A line of the colour that was painted there
type Stroke = (Pt, Pt, Color);
/// A stroke along a side: how far along it begins and ends, and how far away it is there
#[derive(Clone, Copy, PartialEq)]
struct Along {
    from: (f64, f64),
    to: (f64, f64),
    color: Color,
}
struct Edge {
    a: Pt,
    b: Pt,
    along: Vec<Along>,
    /// From where on which colour goes
    changes: Vec<(f64, Color)>,
}

const FAR: f64 = 0.4;
const SNAP: f64 = 0.01;
const SHORT: f64 = 0.2;
/// `remove_small`: what is smaller goes. In square nanometres
fn small() -> f64 {
    (0.1f32 / 0.000001f32) as f64
}

/// For each layer the parts of each colour but the first. `layers`: all surfaces of each. `regions`: those in each
pub fn parts(
    layers: &[Islands],
    regions: &[&[Region]],
    zs: &[f32],
    bodies: &[Body],
    s: &Settings,
) -> Vec<Vec<Islands>> {
    let outlines = par::map(layers.len(), |k| with(|t| clean(t, &layers[k])));
    let mut strokes: Vec<Vec<Vec<Stroke>>> = (0..layers.len()).map(|_| vec![]).collect();
    for b in bodies {
        let how = slices::Settings {
            place: b.place,
            mode: Mode::Regular,
            mode_below: Mode::Regular,
            below: 0,
            closing: 0.0,
            extra: 0.0,
            resolution: 0.0,
        };
        let cut = slices::outlines_of(&b.mesh, zs, &how);
        par::change(&mut strokes, |k, to| with(|t| to.extend(draw(t, &cut[k], s.colors))));
    }
    // Whether colours end at some depth
    let shallow = (s.depth > 0.0 || s.interlock > 0.0) && s.beam == 0;
    let mut all = par::map(layers.len(), |k| {
        let mut made: Vec<Islands> = vec![Islands::default(); s.colors];
        let mut most = vec![];
        let mut edges = edges(&outlines[k], &strokes[k]);
        for (r, edges) in outlines[k].each().zip(&mut edges) {
            most.push(color_island(&outlines[k].some(r), edges, &mut made));
        }
        if shallow {
            with(|t| made = shell(t, &outlines[k], &made, &most, k, s));
        }
        made
    });
    let flat = if s.flat != 0 { flats(&outlines, regions, zs, bodies, s) } else { vec![] };
    par::change(&mut all, |k, made| with(|t| *made = merge(t, made, &flat, k)));
    all
}

fn cut(t: &mut Tools, op: Op, a: &Shape, b: &Shape) -> Islands {
    t.cut_ex(op, a, b, Fill::NonZero)
}
fn big(p: &[Pt], least: f64) -> bool {
    area(p).abs() >= least
}

/// The outlines of all regions of a layer as one, without what is too small to matter
fn clean(t: &mut Tools, layer: &Islands) -> Islands {
    let mut wide = Islands::default();
    for r in layer.each() {
        wide.append(&t.offset_ex(&layer.some(r), 1000.0));
    }
    let all = t.union_ex(&wide.shape, Fill::NonZero);
    let least = small() * small();
    let mut large = Islands::default();
    for r in all.each() {
        let own = |k: usize| area(all.shape.get(k));
        if r.clone().fold(0.0, |a, k| a + own(k)).abs() < least {
            continue;
        }
        for k in r.clone().filter(|k| *k == r.start || own(*k).abs() >= least) {
            large.push(all.shape.get(k), all.hole[k]);
        }
    }
    let narrow = t.offset_ex(&large, -1000.0);
    let simple = t.simplify_ex(&narrow, 500.0);
    let mut out = Islands::default();
    for r in simple.each() {
        for k in r.clone() {
            let p = without_doubles(simple.shape.get(k));
            if !p.is_empty() {
                out.push(&p, simple.hole[k]);
            } else if k == r.start {
                break;
            }
        }
    }
    out
}
/// `remove_duplicates`: a point near the one before it goes if the line hardly bends there.
fn without_doubles(p: &[Pt]) -> Vec<Pt> {
    if p.len() < 3 {
        return vec![];
    }
    let c = cos(PI / 6.0);
    let v = |a: Pt, b: Pt| (b.x.wrapping_sub(a.x) as i64, b.y.wrapping_sub(a.y) as i64);
    let dot = |a: (i64, i64), b: (i64, i64)| a.0 * b.0 + a.1 * b.1;
    let mut out = vec![p[0]];
    for i in 1..p.len() {
        let last = out[out.len() - 1];
        let (v1, v2) = (v(last, p[i]), v(last, p[(i + 1) % p.len()]));
        let near = dot(v1, v1);
        let square = |x: f64| x * x;
        if near < 10_000 * 10_000 && square(dot(v1, v2) as f64) > c * c * near as f64 * dot(v2, v2) as f64 {
            continue;
        }
        out.push(p[i]);
    }
    if out.len() < 3 {
        out.clear();
    }
    out
}

/// The painted outlines of a body at one height as lines, without specks of colour
fn draw(t: &mut Tools, cut: &slices::Layer, colors: usize) -> Vec<Vec<Stroke>> {
    let mut out = vec![];
    let mut at = 0;
    for p in cut.islands.shape.iter() {
        let own = &cut.colors[at..at + p.len()];
        at += p.len();
        let mut one = Shape::default();
        one.push(p);
        if !big(p, small()) || t.offset(&one, ((0.01f32 / 0.000001f32) as f64) as f32).ends.is_empty() {
            continue;
        }
        let color = |i: usize| if own[i] as usize >= colors { 0 } else { own[i] };
        let n = p.len();
        let corners: Vec<Corner> =
            (0..n).map(|i| Corner { p: p[i], before: color((i + n - 1) % n), after: color(i) }).collect();
        let mut few = fewer(&corners, scale(0.02), scale(SHORT));
        if few.len() < 3 {
            continue;
        }
        without_short(&mut few, scale(SHORT));
        let next = |i: usize| few[(i + 1) % few.len()].p;
        out.push(few.iter().enumerate().map(|(i, c)| (c.p, next(i), c.after)).collect());
    }
    out
}
/// `douglas_peucker` that does not leave out much of another colour
fn fewer(c: &[Corner], tolerance: f64, short: f64) -> Vec<Corner> {
    let most = (tolerance * tolerance) as i64;
    let points: Vec<Pt> = c.iter().map(|c| c.p).collect();
    let stay = without(&points, |a, f, far| {
        if far > most || c[a].after != c[f].before {
            return false;
        }
        let mut other = 0.0;
        let mut last: Option<Pt> = None;
        for q in &c[a + 1..f] {
            if q.after == c[a].after {
                let Some(l) = last.take() else { continue };
                other += gap2(q.p, l);
            } else {
                other = last.map_or(0.0, |l| other + gap2(q.p, l));
                last = Some(q.p);
            }
            if other > short * short {
                return false;
            }
        }
        true
    });
    stay.into_iter().map(|i| c[i]).collect()
}
/// `filter_color_of_small_segments`: short pieces of other colours between two of the same get theirs.
fn without_short(c: &mut [Corner], short: f64) {
    struct Run {
        from: usize,
        to: usize,
        color: Color,
        length: f64,
    }
    let n = c.len();
    let gap = |a: Pt, b: Pt| {
        let v = (b.x as f64 - a.x as f64, b.y as f64 - a.y as f64);
        (v.0 * v.0 + v.1 * v.1).sqrt()
    };
    let mut runs = vec![Run { from: 0, to: 0, color: c[0].after, length: 0.0 }];
    for i in 1..n {
        let last = runs.last_mut().unwrap();
        last.to = i;
        last.length += gap(c[i - 1].p, c[i].p);
        if last.color != c[i].after {
            runs.push(Run { from: i, to: i, color: c[i].after, length: 0.0 });
        }
    }
    let last = runs.last_mut().unwrap();
    last.to = 0;
    last.length += gap(c[n - 1].p, c[0].p);
    if runs.len() > 2 && runs[0].color == runs[runs.len() - 1].color {
        let last = runs.pop().unwrap();
        runs[0].from = last.from;
        runs[0].length += last.length;
    }
    let m = runs.len();
    let mut from = 0;
    while from < m {
        let mut to = (from + 1) % m;
        let (mut other, mut change) = (0.0, false);
        while from != to {
            if other > short {
                break;
            } else if runs[from].color == runs[to].color {
                change = true;
                break;
            }
            other += runs[to].length;
            to = (to + 1) % m;
        }
        if !change {
            from += 1;
            continue;
        }
        let color = runs[from].color;
        let mut k = (from + 1) % m;
        while k != to {
            let mut i = runs[k].from;
            loop {
                (c[i].before, c[i].after) = (color, color);
                if i == runs[k].to {
                    break;
                }
                i = (i + 1) % n;
            }
            runs[k].color = color;
            k = (k + 1) % m;
        }
        if from >= to {
            break;
        }
        from = to;
    }
}

/// The sides of each outline of each island, with the strokes near them
fn edges(outlines: &Islands, strokes: &[Vec<Stroke>]) -> Vec<Vec<Vec<Edge>>> {
    let of = |p: &[Pt]| -> Vec<Edge> {
        let edge = |i: usize| Edge { a: p[i], b: p[(i + 1) % p.len()], along: vec![], changes: vec![] };
        (0..p.len()).map(edge).collect()
    };
    let mut all: Vec<Vec<Vec<Edge>>> =
        outlines.each().map(|r| r.map(|k| of(outlines.shape.get(k))).collect()).collect();
    let far = scale(FAR);
    let reach = far as i64 + 2;
    let strokes: Vec<Stroke> = strokes.iter().flatten().copied().collect();
    // Which of two are near each other. The first goes by its ends.
    let near = |(a, b): (Pt, Pt), (c, d): (Pt, Pt)| {
        let away = |p: Pt| {
            let out = |v: i32, a: i32, b: i32| (a.min(b) as i64 - v as i64).max(v as i64 - a.max(b) as i64);
            out(p.x, c.x, d.x) > reach || out(p.y, c.y, d.y) > reach
        };
        [a, b].iter().any(|p| !away(*p) && distance2(*p, (c, d)) < far * far)
    };
    let mut sides: Vec<&mut Edge> = all.iter_mut().flatten().flatten().collect();
    for s in &strokes {
        for e in sides.iter_mut().filter(|e| near((s.0, s.1), (e.a, e.b))) {
            let along = project(s, (e.a, e.b), far);
            e.along.extend(along);
        }
    }
    for e in &mut sides {
        for s in strokes.iter().filter(|s| near((e.a, e.b), (s.0, s.1))) {
            let along = project(s, (e.a, e.b), far);
            e.along.extend(along);
        }
    }
    all
}
/// `project_color_line_on_projection_line`
fn project(s: &Stroke, (a, b): (Pt, Pt), far: f64) -> Option<Along> {
    let v = sub(b, a);
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 == 0.0 {
        return None;
    }
    let end = |p: Pt| {
        let q = sub(p, a);
        let raw = (q.0 * v.0 + q.1 * v.1) / l2;
        let t = raw.clamp(0.0, 1.0);
        let away = if (0.0..=1.0).contains(&raw) {
            let d = (t * v.0 - q.0, t * v.1 - q.1);
            d.0 * d.0 + d.1 * d.1
        } else {
            distance2(if raw < 0.0 { a } else { b }, (s.0, s.1))
        };
        (t, away.sqrt())
    };
    let (p, q) = (end(s.0), end(s.1));
    if p.0 == q.0 {
        return None;
    }
    let (mut from, mut to) = if p.0 < q.0 { (p, q) } else { (q, p) };
    if from.1 > far && to.1 > far {
        return None;
    }
    if from.1 > far || to.1 > far {
        let t = (far - from.1) / (to.1 - from.1) * (to.0 - from.0) + from.0;
        *if from.1 > far { &mut from } else { &mut to } = (t, far);
    }
    Some(Along { from, to, color: s.2 })
}
/// `update_color_changes_using_color_projection_ranges`: at each place along the edge the nearest stroke counts.
fn nearest(e: &mut Edge) {
    let all = &mut e.along;
    sort(all, |a, b| a.from.0 < b.from.0 || a.from.0 == b.from.0 && a.from.1 < b.from.1);
    all.dedup();
    let holds = |a: &Along, t: f64| a.from.0 <= t && t <= a.to.0;
    let mut events: Vec<f64> = all.iter().flat_map(|a| [a.from.0, a.to.0]).collect();
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            if a.to.0 == b.from.0 {
                continue;
            } else if !holds(a, b.from.0) {
                break;
            }
            events.extend(crossing(a, b));
        }
    }
    events.sort_by(f64::total_cmp);
    events.dedup();
    for w in events.windows(2) {
        let mut best = (f64::MAX, 0);
        for a in all.iter().filter(|a| holds(a, w[0]) && holds(a, w[1])) {
            let away = |t: f64| (t - a.from.0) / (a.to.0 - a.from.0) * (a.to.1 - a.from.1) + a.from.1;
            let size = away(w[0]) + away(w[1]);
            if size < best.0 {
                best = (size, a.color);
            }
        }
        if best.0 != f64::MAX {
            e.changes.push((w[0], best.1));
        }
    }
}
fn crossing(a: &Along, b: &Along) -> Option<f64> {
    let cross = |a: (f64, f64), b: (f64, f64)| a.0 * b.1 - a.1 * b.0;
    let v = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0, b.1 - a.1);
    let (v1, v2, u) = (v(a.from, a.to), v(b.from, b.to), v(b.from, a.from));
    let all = cross(v1, v2);
    if all.abs() < 1e-4 {
        return None;
    }
    let (s, t) = (cross(v2, u) / all, cross(v1, u) / all);
    let within = |t: f64| (0.0..=1.0).contains(&t);
    (within(s) && within(t)).then_some(a.from.0 + s * v1.0)
}

/// Lengths by colour, gone through as a `std::unordered_map` is
#[derive(Default)]
struct Lengths(Vec<(Color, f64)>);
impl Lengths {
    fn add(&mut self, c: Color, by: f64) {
        match self.0.iter_mut().find(|l| l.0 == c) {
            Some(l) => l.1 += by,
            None => {
                let k = self.0.iter().position(|l| l.0 % 13 == c % 13).unwrap_or(0);
                self.0.insert(k, (c, by));
            }
        }
    }
    fn longest(&self) -> Option<Color> {
        let mut best: Option<(Color, f64)> = None;
        for l in &self.0 {
            if best.is_none_or(|b| b.1 < l.1) {
                best = Some(*l);
            }
        }
        best.map(|b| b.0)
    }
}
/// `filter_projected_color_points_on_polygon`: changes near a corner go there, with the colour that there is most of.
fn tidy(e: &mut Edge) {
    let c = &mut e.changes;
    if c.is_empty() {
        return;
    }
    sort(c, |a, b| a.0 < b.0);
    let v = sub(e.b, e.a);
    let length = (v.0 * v.0 + v.1 * v.1).sqrt();
    let snap = scale(SNAP);
    let reach = if 10.0 * snap < length { 10.0 * snap } else { length };

    let first = c.iter().take_while(|c| c.0 * length < snap).count();
    if first == 1 {
        c[0].0 = 0.0;
    } else if first > 1 {
        let mut all = Lengths::default();
        let mut past = false;
        for w in c.windows(2) {
            if w[1].0 * length < reach {
                all.add(w[0].1, (w[1].0 - w[0].0) * length);
            } else {
                all.add(w[0].1, reach - w[0].0 * length);
                past = true;
                break;
            }
        }
        if !past {
            let last = c[c.len() - 1];
            all.add(last.1, reach - last.0 * length);
        }
        if let Some(color) = all.longest() {
            c[0].0 = 0.0;
            c[..first].iter_mut().for_each(|c| c.1 = color);
        }
    }

    let last = c.iter().rev().take_while(|c| (1.0 - c.0) * length < snap).count();
    let mut all = Lengths::default();
    let mut from = 1.0;
    for q in c.iter().rev() {
        if (1.0 - q.0) * length < reach {
            all.add(q.1, (from - q.0) * length);
        } else {
            all.add(q.1, reach - (1.0 - from) * length);
            break;
        }
        from = q.0;
    }
    if let Some(color) = all.longest().filter(|_| last > 0) {
        let n = c.len();
        c[n - last..].iter_mut().for_each(|c| c.1 = color);
        c[n - 1].0 = 1.0;
    }

    let mut few = vec![c[0]];
    for q in &c[1..] {
        let l = few.last_mut().unwrap();
        if l.1 == q.1 {
            continue;
        } else if (q.0 - l.0) * length < snap {
            l.1 = q.1;
        } else {
            few.push(*q);
        }
    }
    *c = few;
}
/// `convert_color_polygon_projection_lines_to_color_points`
fn corners(edges: &[Edge]) -> Vec<Corner> {
    let start = match edges.first().and_then(|e| e.changes.first()) {
        Some(c) if c.0 == 0.0 => c.1,
        _ => edges.iter().rev().find_map(|e| e.changes.last()).map_or(0, |c| c.1),
    };
    let mut out = vec![];
    let (mut before, mut now) = (start, start);
    for e in edges {
        if e.changes.first().is_none_or(|c| c.0 != 0.0) {
            out.push(Corner { p: e.a, before, after: now });
            before = now;
        }
        for c in e.changes.iter().filter(|c| c.0 != 1.0) {
            let v = sub(e.b, e.a);
            let p = Pt::new(whole32(c.0 * v.0).wrapping_add(e.a.x), whole32(c.0 * v.1).wrapping_add(e.a.y));
            out.push(Corner { p, before, after: c.1 });
            (now, before) = (c.1, c.1);
        }
        if let Some(c) = e.changes.last().filter(|c| c.0 == 1.0) {
            now = c.1;
        }
    }
    let mut few = fewer(&out, scale(0.001), scale(SHORT));
    if few.len() < 3 {
        return vec![];
    }
    without_short(&mut few, scale(SHORT));
    few
}

/// How much a line bends
fn bend(a: Pt, b: Pt, c: Pt) -> f64 {
    let way = |p: Pt| {
        let v = sub(p, b);
        let l2 = v.0 * v.0 + v.1 * v.1;
        if l2 > 0.0 {
            (v.0 / l2.sqrt(), v.1 / l2.sqrt())
        } else {
            v
        }
    };
    let (u, v) = (way(a), way(c));
    let dot = u.0 * v.0 + u.1 * v.1;
    PI - acos(dot.clamp(-1.0, 1.0))
}
const BEND: f64 = PI / 12.0;
/// `snap_projected_color_points_to_nearest_angles`: colours change at a bend, if there is one nearby.
fn to_bends(c: &mut [Corner]) {
    let n = c.len();
    let (next, prev) = (|i: usize| (i + 1) % n, |i: usize| (i + n - 1) % n);
    for i in 0..n {
        let bent = |c: &[Corner], i: usize| bend(c[prev(i)].p, c[i].p, c[next(i)].p);
        if c[prev(i)].after == c[i].after || bent(c, i) > BEND {
            continue;
        }
        // Forward, and then back
        let find = |step: &dyn Fn(usize) -> usize, forward: bool| {
            let mut way = 0.0;
            let mut k = i;
            loop {
                way += gap2(c[step(k)].p, c[k].p);
                if way > scale(0.1) * scale(0.1) {
                    return None;
                }
                let last = k;
                k = step(k);
                let two = if forward { (last, k) } else { (prev(k), k) };
                if c[two.0].after != c[two.1].after {
                    return None;
                }
                if bent(c, k) > BEND {
                    return Some(k);
                }
                if k == i {
                    return None;
                }
            }
        };
        if let Some(to) = find(&next, true) {
            c[to].after = c[i].after;
            let mut k = i;
            while k != to {
                c[k].after = c[prev(i)].after;
                k = next(k);
            }
        } else if let Some(to) = find(&prev, false) {
            c[prev(to)].after = c[prev(i)].after;
            let mut k = to;
            while k != i {
                c[k].after = c[i].after;
                k = next(k);
            }
        }
    }
}

/// Adds the parts of an island to those of their colours. Gives the colour that there is most of.
fn color_island(island: &Islands, edges: &mut [Vec<Edge>], made: &mut [Islands]) -> usize {
    edges.iter_mut().flatten().for_each(|e| {
        nearest(e);
        tidy(e);
    });
    let mut outlines = vec![];
    for (i, e) in edges.iter().enumerate() {
        let c = corners(e);
        if !c.is_empty() {
            outlines.push(c);
        } else if i == 0 {
            return 0;
        }
    }
    outlines.iter_mut().for_each(|c| to_bends(c));
    let first = outlines[0][0].after;
    if outlines.iter().flatten().all(|c| c.after == first) {
        made[first as usize].append(island);
        return first as usize;
    }
    let found = with(|t| split(t, &outlines, made.len()));
    let mut most = (0.0, 0);
    for (k, parts) in found.iter().enumerate() {
        let size = parts.each().fold(0.0, |a, r| {
            let own = r.clone().fold(0.0, |a, k| a + area(parts.shape.get(k)));
            a + own
        });
        if size > most.0 {
            most = (size, k);
        }
        made[k].append(parts);
    }
    most.1
}

// ---- Which colour is nearest

/// The Voronoi diagram of an outline, of which only edges stay that part two colours
struct Borders {
    d: Skeleton,
    gone: Vec<bool>,
    mark: Vec<Mark>,
}
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    None,
    /// On the outline
    Corner,
    Gone,
}
impl Borders {
    fn stay(&self, v: u32) -> usize {
        self.out_of(self.d.first[v as usize]).filter(|e| !self.gone[*e as usize]).count()
    }
    /// All edges out of the vertex where this one begins
    fn out_of(&self, e: u32) -> impl Iterator<Item = u32> + '_ {
        let mut next = Some(e);
        std::iter::from_fn(move || {
            let this = next?;
            let n = self.d.around(this);
            next = (n != e && n != NONE).then_some(n);
            Some(this)
        })
    }
    fn can_go(&self, v: u32) -> bool {
        self.mark[v as usize] == Mark::None && self.stay(v) <= 1
    }
    fn drop_edge(&mut self, e: u32) {
        self.gone[e as usize] = true;
        self.gone[Skeleton::half(e) as usize] = true;
    }
    /// `delete_vertex_deep`
    fn drop_all(&mut self, v: u32) {
        let mut todo = std::collections::VecDeque::from([v]);
        while let Some(v) = todo.pop_front() {
            self.mark[v as usize] = Mark::Gone;
            let around: Vec<u32> = self.out_of(self.d.first[v as usize]).collect();
            for e in around {
                self.drop_edge(e);
                if !self.d.infinite(e) && self.can_go(self.d.v1(e)) {
                    todo.push_back(self.d.v1(e));
                }
            }
        }
    }
    /// `cell_range_to_polygon`: the outline of a cell, from edge to edge
    fn outline(&mut self, start: u32, end: u32) -> Option<Vec<Pt>> {
        let (v0, last) = (self.d.v0(start), self.d.v1(end));
        if start == end || self.mark[v0 as usize] != Mark::Corner {
            return None;
        }
        let mut out = vec![self.d.at[v0 as usize]];
        let mut e = start;
        for _ in 0..self.gone.len() * 2 {
            if self.gone[e as usize] {
                e = self.d.edges[Skeleton::half(e) as usize].next;
            } else {
                let to = self.d.v1(e);
                out.push(self.d.at[to as usize]);
                self.gone[e as usize] = true;
                if self.mark[to as usize] != Mark::None {
                    break;
                }
                e = self.d.edges[e as usize].next;
            }
            if e == start || e == NONE {
                break;
            }
        }
        if e == NONE || self.d.v1(e) != last {
            return None;
        }
        if v0 == last {
            out.pop();
        }
        Some(out)
    }
}
/// `points_inside`: whether the way from the corner between two sides leads into the outline
fn leads_inside(a: Side, b: Side, to: Pt) -> bool {
    let norm = |v: (f64, f64)| {
        let l2 = v.0 * v.0 + v.1 * v.1;
        if l2 > 0.0 {
            (v.0 / l2.sqrt(), v.1 / l2.sqrt())
        } else {
            v
        }
    };
    let left = |a: Pt, b: Pt| norm((a.y.wrapping_sub(b.y) as f64, b.x.wrapping_sub(a.x) as f64));
    let (u, v) = (left(a.from, a.to), left(a.to, b.to));
    let n = norm((u.0 + v.0, u.1 + v.1));
    let w = norm(sub(to, a.to));
    n.0 * w.0 + n.1 * w.1 > 0.0
}
/// `extract_colored_segments`
fn split(t: &mut Tools, outlines: &[Vec<Corner>], colors: usize) -> Vec<Islands> {
    let mut shape = Shape::default();
    let mut color = vec![];
    for c in outlines {
        shape.points.extend(c.iter().map(|c| c.p));
        shape.end();
        color.extend(c.iter().map(|c| c.after));
    }
    let mut parts = vec![Shape::default(); colors];
    if let Some(d) = Skeleton::any(&shape) {
        let (edges, spots) = (d.edges.len(), d.at.len());
        let mut b = Borders { d, gone: vec![false; edges], mark: vec![Mark::None; spots] };
        b.find(Bounds::of(&shape.points), &color, &mut parts);
    }
    let close = |s: &Shape| {
        let all = t.union_ex(s, Fill::NonZero);
        t.offset2_ex(&all, 100.0, -100.0)
    };
    parts.iter().map(close).collect()
}
impl Borders {
    fn find(&mut self, bounds: Bounds, color: &[Color], parts: &mut [Shape]) {
        let cells: Vec<(u32, u32, usize)> = self
            .d
            .cells
            .iter()
            .filter(|c| c.edge != NONE && c.source == Source::Side && c.start != NONE)
            .map(|c| (c.start, c.end, c.side as usize))
            .collect();
        let next = |s: &Skeleton, side: usize| s.sides[side].next as usize;
        for (start, ..) in &cells {
            let v = self.d.v0(*start);
            self.mark[v as usize] = Mark::Corner;
        }
        // What is outside of the outline goes.
        for v in 0..self.mark.len() as u32 {
            let (p, b) = (self.d.at[v as usize], bounds.0);
            if self.mark[v as usize] == Mark::None && !(p.x >= b[0] && p.x <= b[2] && p.y >= b[1] && p.y <= b[3]) {
                self.drop_all(v);
            }
        }
        for e in 0..self.gone.len() as u32 {
            if !self.gone[e as usize] && self.d.infinite(e) {
                self.drop_edge(e);
                for v in [self.d.v0(e), self.d.v1(e)] {
                    if v != NONE && self.can_go(v) {
                        self.drop_all(v);
                    }
                }
            }
        }
        for &(start, _, side) in &cells {
            let (a, b) = (self.d.sides[side], self.d.sides[next(&self.d, side)]);
            let around: Vec<u32> = self.out_of(start).collect();
            for e in around {
                if self.gone[e as usize] {
                    continue;
                }
                let to = self.d.v1(e);
                if !leads_inside(a, b, self.d.at[to as usize]) {
                    self.drop_edge(e);
                    self.drop_all(to);
                }
            }
        }
        // Where the colour stays the same one edge is enough.
        for &(start, _, side) in &cells {
            if color[side] != color[next(&self.d, side)] {
                continue;
            }
            let from = self.d.first[self.d.v0(start) as usize];
            let mut all: Vec<u32> = self.out_of(from).filter(|e| !self.gone[*e as usize]).collect();
            while all.len() > 1 {
                let e = all.pop().unwrap();
                self.drop_edge(e);
                let to = self.d.v1(e);
                if self.can_go(to) {
                    self.drop_all(to);
                }
            }
        }
        for &(start, end, side) in &cells {
            let v = self.d.v0(start);
            if self.mark[v as usize] != Mark::Corner {
                continue;
            }
            let Some(own) = self.outline(start, end) else { continue };
            if self.stay(v) == 1 {
                // What is nearest to the corner itself is for both.
                let Some(first) = self.out_of(start).find(|e| !self.gone[*e as usize]) else { continue };
                let Some(p) = self.outline(first, Skeleton::half(start)) else { continue };
                let (l, r) = halves(&p);
                parts[color[side] as usize].push(&l);
                parts[color[next(&self.d, side)] as usize].push(&r);
            }
            self.mark[v as usize] = Mark::Gone;
            parts[color[side] as usize].push(&own);
        }
    }
}
/// `split_convex_polygon_to_two_polygons_with_equal_area`
fn halves(p: &[Pt]) -> (Vec<Pt>, Vec<Pt>) {
    let half = area(p) / 2.0;
    if half <= 0.0 {
        return (vec![], vec![]);
    }
    let (mut left, mut right) = (vec![p[0]], vec![p[0], p[1]]);
    let mut sum = 0.0;
    let mut i = 2;
    while i < p.len() {
        let (u, v) = (sub(p[i - 1], p[0]), sub(p[i], p[0]));
        let own = (u.0 * v.1 - u.1 * v.0) / 2.0;
        if sum + own <= half {
            sum += own;
            right.push(p[i]);
        } else {
            let part = (half - sum) / own;
            let w = sub(p[i], p[i - 1]);
            let q = p[i - 1];
            let q = Pt::new(q.x.wrapping_add(whole32(part * w.0)), q.y.wrapping_add(whole32(part * w.1)));
            right.push(q);
            left.push(q);
            break;
        }
        i += 1;
    }
    left.extend(&p[i..]);
    (left, right)
}

/// `cut_segmented_layers`: colours go only so deep, with the inside of each island for the colour that it has most of.
fn shell(
    t: &mut Tools,
    outlines: &Islands,
    made: &[Islands],
    most: &[usize],
    layer: usize,
    s: &Settings,
) -> Vec<Islands> {
    let nm = |v: f32| v / 0.000001f32;
    let (depth, lock) = (nm(s.depth), nm(s.interlock));
    let less = if lock > 0.0 { (depth - lock).max(0.0) } else { 0.0 };
    let depth = if layer.is_multiple_of(2) && less > 0.0 { less } else { depth };
    if depth <= 0.0 {
        return made.to_vec();
    }
    let inside = t.offset_ex(outlines, -depth);
    let mut out: Vec<Islands> = made
        .iter()
        .map(|m| if m.is_empty() { Islands::default() } else { cut(t, Op::Difference, &m.shape, &inside.shape) })
        .collect();
    for (r, &color) in outlines.each().zip(most).filter(|m| *m.1 > 0) {
        let own = cut(t, Op::Intersection, &inside.shape, &outlines.some(r).shape);
        out[color].append(&own);
        out[color] = t.union_ex(&out[color].shape, Fill::NonZero);
    }
    out
}

/// `merge_segmented_layers`. `flat`: tops and bottoms, by layer and colour
fn merge(t: &mut Tools, made: &[Islands], flat: &[Vec<Islands>], layer: usize) -> Vec<Islands> {
    let flat = flat.get(layer).map_or(&[][..], |f| f);
    let one = |k: usize| {
        let mut own = made[k].clone();
        for f in flat {
            if !f.is_empty() && !own.is_empty() {
                own = cut(t, Op::Difference, &own.shape, &f.shape);
            }
        }
        if let Some(f) = flat.get(k).filter(|f| !f.is_empty()) {
            let alone = own.is_empty();
            own.append(f);
            if !alone {
                let all = t.union_ex(&own.shape, Fill::NonZero);
                own = t.offset2_ex(&all, 100.0, -100.0);
            }
        }
        own
    };
    (1..made.len()).map(one).collect()
}

// ---- Tops and bottoms

/// `segmentation_top_and_bottom_layers`: what is painted from above and below, by layer and colour
fn flats(outlines: &[Islands], regions: &[&[Region]], zs: &[f32], bodies: &[Body], s: &Settings) -> Vec<Vec<Islands>> {
    let n = outlines.len();
    // From above and from below: for each colour, for each layer
    let mut raw: [Vec<Vec<Shape>>; 2] = [vec![vec![]; s.colors], vec![vec![]; s.colors]];
    for b in bodies.iter().filter(|_| s.tops > 0 || s.bottoms > 0) {
        for (color, mesh) in b.faces.iter().enumerate().filter(|f| !f.1.faces.is_empty()) {
            let found = slabs(mesh, zs, &b.place, s.tops > 0, s.bottoms > 0);
            for (all, found) in raw.iter_mut().zip(found) {
                let to = &mut all[color];
                if found.iter().all(|f| f.ends.is_empty()) {
                    continue;
                }
                if to.is_empty() {
                    *to = found;
                } else {
                    to.iter_mut().zip(&found).for_each(|(to, f)| f.iter().for_each(|p| to.push(p)));
                }
            }
        }
    }
    let least = small() * small();
    let [tops, bottoms] = &mut raw;
    for (all, up) in [(tops, true), (bottoms, false)] {
        for one in all.iter_mut().filter(|a| !a.is_empty()) {
            par::change(one, |k, p| {
                let mut large = Shape::default();
                p.iter().filter(|p| big(p, least)).for_each(|p| large.push(p));
                *p = large;
                let other = if up { outlines.get(k + 1) } else { k.checked_sub(1).map(|k| &outlines[k]) };
                if let Some(other) = other.filter(|_| !p.ends.is_empty()) {
                    *p = with(|t| t.cut(Op::Difference, p, &other.shape, Fill::NonZero));
                }
            });
        }
    }
    // How each goes on in the layers below or above it: from the layer it is on, the colour, and what there is in the next ones
    let spread = |up: bool| {
        let (own, against) = if up { (&raw[0], &raw[1]) } else { (&raw[1], &raw[0]) };
        par::map(n * s.colors, |i| {
            let (layer, color) = (i / s.colors, i % s.colors);
            let mut out: Vec<Islands> = vec![];
            let Some(from) = own[color].get(layer).filter(|p| !p.ends.is_empty()) else { return out };
            let how = Reach::of(regions[layer], color);
            with(|t| {
                let mut start = t.union_ex(from, Fill::NonZero);
                if start.is_empty() {
                    return;
                }
                let open = |t: &mut Tools, s: Islands| {
                    if how.least > 0.0 {
                        t.offset2_ex(&s, -how.least, how.least)
                    } else {
                        s
                    }
                };
                start = open(t, start);
                if start.is_empty() {
                    return;
                }
                out.push(start.clone());
                let mut by = 0f32;
                let mut held = outlines[layer].clone();
                let next: Vec<usize> = if up {
                    ((layer as i64 - how.top as i64).max(0)..layer as i64).rev().map(|k| k as usize).collect()
                } else {
                    (layer + 1..(layer as i64 + how.bottom as i64).clamp(0, n as i64) as usize).collect()
                };
                for k in next {
                    by -= how.width;
                    held = cut(t, Op::Intersection, &held.shape, &outlines[k].shape);
                    let less = t.offset_ex(&held, by);
                    let mut last = cut(t, Op::Intersection, &start.shape, &less.shape);
                    for other in against.iter().filter_map(|a| a.get(k)).filter(|a| !a.ends.is_empty()) {
                        last = cut(t, Op::Difference, &last.shape, other);
                    }
                    last = open(t, last);
                    if last.is_empty() {
                        break;
                    }
                    out.push(last);
                }
            });
            out
        })
    };
    let (up, down) = (spread(true), spread(false));
    par::map(n, |layer| {
        with(|t| {
            let mut all: Vec<Islands> = (0..s.colors)
                .map(|color| {
                    let mut own = Islands::default();
                    let mut add = |p: Option<&Islands>| p.into_iter().for_each(|p| own.append(p));
                    (0..=layer).for_each(|from| add(down[from * s.colors + color].get(layer - from)));
                    (layer..n).for_each(|from| add(up[from * s.colors + color].get(from - layer)));
                    t.union_ex(&own.shape, Fill::NonZero)
                })
                .collect();
            for k in 1..all.len() {
                all[k] = cut(t, Op::Difference, &all[k].shape, &all[k - 1].shape);
            }
            all
        })
    })
}
/// How far tops and bottoms of a colour go
struct Reach {
    width: f32,
    /// What is thinner cannot be printed.
    least: f32,
    top: i32,
    bottom: i32,
}
impl Reach {
    fn of(regions: &[Region], color: usize) -> Reach {
        let mut r = Reach { width: 0.0, least: 0.0, top: 0, bottom: 0 };
        for o in regions.iter().filter(|r| color == 0 || r.nozzle == color as i32) {
            r.width = r.width.max(o.width);
            r.top = r.top.max(o.top);
            r.bottom = r.bottom.max(o.bottom);
            let least = if o.gaps != 0 { 0.5f32 * o.width } else { o.width + 0.7f32 * o.spacing };
            r.least = least * 0.5f32 / 0.000001f32;
        }
        r.width /= 0.000001f32;
        r
    }
}
/// `slice_mesh_slabs`, also for bodies that reach into the bed
fn slabs(mesh: &Mesh, zs: &[f32], place: &Place, top: bool, bottom: bool) -> [Vec<Shape>; 2] {
    let r = place[2].map(|v| v as f32);
    let sinks = mesh.corners.iter().any(|c| r[3] + ((r[0] * c[0] + r[1] * c[1]) + r[2] * c[2]) < -0.001);
    if zs.is_empty() || !sinks {
        return slices::slabs(mesh, zs, place, top, bottom);
    }
    let from: Vec<f32> = [0.0].iter().chain(zs).copied().collect();
    let mut found = slices::slabs(mesh, &from, place, top, bottom);
    let how = slices::Settings {
        place: *place,
        mode: Mode::Regular,
        mode_below: Mode::Regular,
        below: 0,
        closing: 0.0,
        extra: 0.0,
        resolution: 0.0,
    };
    let cut = slices::outlines_at(mesh, zs[0], &how).islands.shape;
    found.iter_mut().filter(|f| !f.is_empty()).for_each(|f| drop(f.remove(0)));
    if let Some(first) = found[1].first_mut() {
        *first = with(|t| t.cut(Op::Union, first, &cut, Fill::NonZero));
    }
    found
}
