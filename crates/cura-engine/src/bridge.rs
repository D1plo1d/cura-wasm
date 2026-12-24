//! Which way lines run that cross air, and where lines that carry skin over sparse infill have to end so that they rest
//! on the infill below: CuraEngine's `bridge.cpp`, step for step.

use crate::adhesion::convex;
use crate::areas::Layer;
use crate::cfg::Cfg;
use crate::geo::*;
use crate::infill::{degrees, Turn};
use crate::layer_plan::lerp_pt;
use crate::support::SupportLayer;
use std::f64::consts::{PI, TAU};

const EPS: C = 5;
fn same(a: C, b: C) -> bool {
    (b - a).abs() <= EPS
}

/// `infill_angles` as `setInfillAndSkinAngles` fills it in
pub fn infill_angles(c: &Cfg) -> Vec<f64> {
    if !c.infill_angles.is_empty() {
        return c.infill_angles.iter().map(|&a| degrees(a)).collect();
    }
    match c.infill_pattern.as_str() {
        "cross" | "cross_3d" => vec![22.0],
        "lines" | "zigzag" => vec![45.0, 135.0],
        _ => vec![45.0],
    }
}
/// The same for skin and support
pub fn skin_angles(a: &[f64]) -> Vec<f64> {
    if a.is_empty() {
        return vec![45.0, 135.0];
    }
    a.iter().map(|&a| degrees(a)).collect()
}

/// `bridgeOverInfillAngle`
fn over_infill(c: &Cfg, layer: usize) -> f64 {
    if layer == 0 {
        return 0.0;
    }
    let angles = infill_angles(c);
    let below = angles[(layer - 1) % angles.len()];
    match c.infill_pattern.as_str() {
        "cross" | "cross_3d" => 22.5,
        "cubicsubdiv" => degrees(below + 45.0),
        "triangles" | "lines" | "trihexagon" | "cubic" | "zigzag" | "honeycomb" | "octagon" => degrees(below + 90.0),
        "quarter_cubic" | "tetrahedral" | "grid" => below,
        _ => 45.0,
    }
}

/// `lineHorizontalLineIntersection`
fn at_height(a: Pt, b: Pt, y: C) -> Option<C> {
    let (ax, ay, bx, by) = (a.x as C, a.y as C, b.x as C, b.y as C);
    if ay == by {
        return None;
    }
    if ax == bx || y == ay {
        return Some(ax);
    }
    if y == by {
        return Some(bx);
    }
    let k = (by - ay) as f64 / (bx - ax) as f64;
    let c = ay as f64 - k * ax as f64;
    Some(near((y as f64 - c) / k))
}

/// `TransformedSegment`
#[derive(Clone, Copy, Debug)]
struct Seg {
    a: Pt,
    b: Pt,
}

impl Seg {
    fn low(&self) -> C {
        self.a.y.min(self.b.y) as C
    }
    fn high(&self) -> C {
        self.a.y.max(self.b.y) as C
    }
    /// `calculateOverlapping`
    fn overlap(&self, o: &Seg, to: i8) -> Option<(Kind, Seg)> {
        if o.low() > self.high() - EPS || self.low() > o.high() - EPS {
            return None;
        }
        let (min, max) = (self.low().max(o.low()), self.high().min(o.high()));
        let x = |s: &Seg, y: C| at_height(s.a, s.b, y).unwrap_or(0);
        let (x0, x1, o0, o1) = (x(self, min), x(self, max), x(o, min), x(o, max));
        if same(x0, o0) && same(x1, o1) {
            return None;
        }
        let sign = |v: C| if v < 0 { -1i8 } else { 1 };
        let (mut s0, s1) = (sign(o0 - x0), sign(o1 - x1));
        let (top, bottom) = (max == self.high(), min == self.low());
        let mut part = Seg { a: pt(o0, min), b: pt(o1, max) };
        if s0 != s1 {
            if let Some((t, _)) = segments_cross(self.a, self.b, o.a, o.b) {
                let cross = lerp_pt(self.a, self.b, t as f64);
                if cross.y as C >= max - EPS {
                    // Both ends count as the lower one
                } else if cross.y as C <= min + EPS {
                    s0 = s1;
                } else if s1 == to {
                    part.a = cross;
                    return Some((if top { Kind::Top } else { Kind::Middle }, part));
                } else {
                    part.b = cross;
                    return Some((if bottom { Kind::Bottom } else { Kind::Middle }, part));
                }
            }
        }
        (s0 == to).then_some((Kind::of(top, bottom), part))
    }
}

/// `SegmentOverlappingType`
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Full,
    Bottom,
    Top,
    Middle,
}
impl Kind {
    fn of(top: bool, bottom: bool) -> Kind {
        match (top, bottom) {
            (true, true) => Kind::Full,
            (_, true) => Kind::Bottom,
            (true, _) => Kind::Top,
            _ => Kind::Middle,
        }
    }
}

/// `TransformedShape`
struct Turned {
    segs: Vec<Seg>,
    low: C,
    high: C,
}
impl Turned {
    fn new() -> Turned {
        Turned { segs: vec![], low: C::MAX, high: C::MIN }
    }
    fn add(&mut self, t: &Turn, a: Pt, b: Pt, steep: bool) {
        let s = Seg { a: t.apply(a), b: t.apply(b) };
        if steep && same(s.low(), s.high()) {
            return;
        }
        self.low = self.low.min(s.low());
        self.high = self.high.max(s.high());
        self.segs.push(s);
    }
    fn add_shape(&mut self, t: &Turn, s: &Shape, steep: bool) {
        for p in s.iter() {
            (0..p.len()).for_each(|i| self.add(t, p[i], p[(i + 1) % p.len()], steep));
        }
    }
    fn of(s: &Shape, t: &Turn) -> Turned {
        let mut r = Turned::new();
        r.add_shape(t, s, false);
        r
    }
}

/// `ExpansionRange`: a stretch of heights, and the line that lines end on there
#[derive(Clone, Copy)]
struct Range {
    /// Where that line runs, or only from where to where up
    seg: Result<Seg, (C, C)>,
    on: Option<usize>,
}
impl Range {
    fn low(&self) -> C {
        self.seg.map_or_else(|r| r.0, |s| s.low())
    }
    fn high(&self) -> C {
        self.seg.map_or_else(|r| r.1, |s| s.high())
    }
    fn valid(&self) -> bool {
        !same(self.high(), self.low())
    }
    fn overlap(&self, o: &Seg, to: i8) -> Option<(Kind, Seg)> {
        let (low, high) = match &self.seg {
            Ok(s) => return s.overlap(o, to),
            Err(r) => *r,
        };
        if o.low() > high - EPS || low > o.high() - EPS {
            return None;
        }
        let x = |y: C| pt(at_height(o.a, o.b, y).unwrap_or(0), y);
        let part = Seg { a: x(low.max(o.low())), b: x(high.min(o.high())) };
        Some((Kind::of(o.high() == high, o.low() == low), part))
    }
    fn crop_top(mut self, y: C) -> Range {
        match &mut self.seg {
            Ok(s) => s.b = pt(at_height(s.a, s.b, y).unwrap_or(0), y),
            Err(r) => r.1 = y,
        }
        self
    }
    fn crop_bottom(mut self, y: C) -> Range {
        match &mut self.seg {
            Ok(s) => s.a = pt(at_height(s.a, s.b, y).unwrap_or(0), y),
            Err(r) => r.0 = y,
        }
        self
    }
}

/// `makeExpandedRanges`: what a side of the area meets first when moved outwards
fn ranges(s: &Seg, below: &[Seg], to: i8) -> Vec<Range> {
    let whole = Range { seg: Err((s.low(), s.high())), on: None };
    let mut all = vec![whole];
    if !whole.valid() {
        return all;
    }
    for (i, line) in below.iter().enumerate() {
        let Some((_, part)) = s.overlap(line, to) else { continue };
        let mut new: Vec<Range> = vec![];
        let mut now: Option<Range> = None;
        fn commit(now: &mut Option<Range>, new: &mut Vec<Range>) {
            new.extend(now.take().filter(Range::valid));
        }
        for r in &all {
            let Some((kind, o)) = r.overlap(&part, -to) else {
                commit(&mut now, &mut new);
                new.push(*r);
                continue;
            };
            if kind != Kind::Bottom && kind != Kind::Full {
                commit(&mut now, &mut new);
                new.extend(Some(r.crop_top(o.low())).filter(Range::valid));
            }
            match &mut now {
                None => now = Some(Range { seg: Ok(o), on: Some(i) }),
                Some(Range { seg: Ok(s), .. }) => s.b = o.b,
                _ => {}
            }
            if kind != Kind::Top && kind != Kind::Full {
                commit(&mut now, &mut new);
                new.extend(Some(r.crop_bottom(o.high())).filter(Range::valid));
            }
        }
        commit(&mut now, &mut new);
        if !new.is_empty() {
            all = new;
        }
    }
    all
}

/// What `updateExpandedPolygon` remembers of the last piece: nothing, that it was a side of the area, or a line below
#[derive(Clone, Copy, PartialEq)]
enum On {
    Start,
    Side(usize),
    Line(usize),
}

/// `makeBridgeOverInfillPrintable`: the area, and the angle of lines in it
pub fn over_sparse(
    contour: &Shape,
    area: &Shape,
    c: &Cfg,
    below: &Layer,
    lines: &mut dyn FnMut(&mut dyn FnMut(Pt, Pt)),
    layer: usize,
) -> (Shape, f64) {
    if layer == 0 || area.is_empty() {
        return (Shape::new(), 0.0);
    }
    let mut hanging = area.clone();
    for s in below.parts.iter().flat_map(|p| &p.skins) {
        hanging = hanging.difference(&s.outline);
    }
    if hanging.is_empty() {
        return (Shape::new(), 0.0);
    }
    let angle = over_infill(c, layer);
    let t = Turn::new(degrees(angle + 90.0));
    let mut under = Turned::new();
    lines(&mut |a, b| under.add(&t, a, b, true));
    under.add_shape(&t, contour, true);
    let mut out = Shape::new();
    for p in hanging.iter() {
        let sides = Turned::of(&Shape(vec![p.clone()]), &t).segs;
        let mut q: Poly = vec![];
        let push = |q: &mut Poly, p: Pt| {
            if q.last().is_none_or(|l| !(same(l.x as C, p.x as C) && same(l.y as C, p.y as C))) {
                q.push(p);
            }
        };
        let mut on = On::Start;
        for (k, s) in sides.iter().enumerate() {
            let to = if s.b.y < s.a.y { -1i8 } else { 1 };
            let mut all = ranges(s, &under.segs, to);
            if to < 0 {
                all.reverse();
            }
            // `updateExpandedPolygon`
            for r in &all {
                let next = r.on.map_or(On::Side(k), On::Line);
                if next == on {
                    continue;
                }
                let begins = r.seg.ok().map(|s| if to > 0 { s.a } else { s.b });
                match on {
                    On::Start => q.push(begins.unwrap_or(s.a)),
                    On::Side(i) | On::Line(i) => {
                        let at = begins.unwrap_or_else(|| {
                            let y = if to > 0 { r.low() } else { r.high() };
                            pt(at_height(s.a, s.b, y).unwrap_or(0), y)
                        });
                        let old = if let On::Side(_) = on { &sides[i] } else { &under.segs[i] };
                        push(&mut q, pt(at_height(old.a, old.b, at.y as C).unwrap_or(0), at.y as C));
                        push(&mut q, at);
                    }
                }
                on = next;
            }
        }
        out.0.push(q);
    }
    let back = t.inverse();
    out.0.iter_mut().flatten().for_each(|p| *p = back.apply(*p));
    (out.offset(EPS).offset(-EPS).intersection(contour), angle)
}

/// `bridgeAngle`: the angle for skin that hangs over air, and where it does
#[allow(clippy::too_many_arguments)]
pub fn angle(
    layers: &[Vec<Layer>],
    models: &[Cfg],
    skin: &Shape,
    c: &Cfg,
    layer: usize,
    down: usize,
    support: Option<&SupportLayer>,
) -> Option<(f64, Shape)> {
    if !c.bridge_settings_enabled {
        return None;
    }
    let bounds = skin.bounds();
    let mut infill = Shape::new();
    let mut held = Shape::new();
    for (p, c) in layers.iter().zip(models).flat_map(|(m, c)| m[layer - down].parts.iter().map(move |p| (p, c))) {
        // Named the other way around in the original: this is so without any infill.
        let sparse = c.infill_line_distance == 0;
        infill = infill.union(p.own_infill());
        let mut solid = p.outline.clone();
        if down == 1 && sparse {
            solid = solid.difference(p.own_infill());
        }
        if bounds.hit(&p.bounds) {
            held.push_all(&skin.intersection(&solid));
        }
    }
    if let Some(s) = support {
        if !s.roof.is_empty() {
            if bounds.hit(&s.roof.bounds()) {
                held.push_all(&skin.intersection(&s.roof));
            }
        } else {
            for p in s.parts.iter().filter(|p| bounds.hit(&p.outline.bounds())) {
                held.push_all(&skin.intersection(&p.outline));
            }
        }
    }
    let whole = skin.area() + 1.0;
    let threshold = c.bridge_skin_support_threshold / 100.0;
    if threshold == 0.0 || held.area() / whole >= threshold {
        return None;
    }
    let air = skin.difference(&held.offset(EPS));
    if skin.intersection(&infill).area() / whole > 0.5 {
        return Some((over_infill(c, layer), air));
    }
    let edge = skin.iter().map(|p| p.iter().chain(p.first()).copied().collect()).collect();
    if held.offset(10).cut_away(edge).is_empty() {
        // `minimumAreaOrientedBoundingBox`
        let hull = convex(skin);
        let p = &hull.0[0];
        let mut best = (C::MAX, 0.0, false);
        for i in 0..p.len() {
            let v = sub(p[(i + 1) % p.len()], p[i]);
            let l = v.len();
            if l < 5 {
                continue;
            }
            let on = |q: &Pt| {
                let q = V { x: q.x as C, y: q.y as C };
                (q.dot(v) / l, q.dot(v.left()) / l)
            };
            let (mut a, mut b) = ((C::MAX, C::MAX), (C::MIN, C::MIN));
            for q in p.iter().map(on) {
                a = (a.0.min(q.0), a.1.min(q.1));
                b = (b.0.max(q.0), b.1.max(q.1));
            }
            let (w, h) = (b.0 - a.0, b.1 - a.1);
            if w * h < best.0 {
                best = (w * h, wrap((v.y as f64).atan2(v.x as f64)), h > w);
            }
        }
        let mut a = best.1;
        if best.2 {
            a = wrap(a + 90.0 * TAU / 360.0);
        }
        return Some((degrees(-(a * 360.0 / TAU)), air));
    }
    // Lines that rest on both sides are best. Of angles that do that as well, one along the sides
    let anchored = |a: f64| anchoring(skin, &held, a, c.skin_line_width);
    let mut total = None;
    let mut along = |a: f64| align(skin, a, &mut total);
    let mut best = pick(&(0..180).map(|a| anchored(a as f64)).collect::<Vec<_>>(), 0.05);
    let found = if best.len() == 1 {
        best[0]
    } else {
        let s: Vec<f64> = best.iter().map(|&i| along(i as f64)).collect();
        best.swap_remove(first_max(&s))
    } as f64;
    let mut finer = vec![];
    let mut a = found - 1.0;
    while a <= found + 1.0 {
        finer.push(degrees(a));
        a += 0.05;
    }
    let mut total = None;
    let s: Vec<f64> = finer.iter().map(|&a| align(skin, a, &mut total)).collect();
    Some((degrees(finer[first_max(&s)] + 90.0), air))
}

/// `AngleRadians`
fn wrap(a: f64) -> f64 {
    ((a % TAU) + TAU) % TAU
}
fn first_max(s: &[f64]) -> usize {
    s.iter().enumerate().fold(0, |b, (i, &v)| if v > s[b] { i } else { b })
}
fn pick(s: &[f64], within: f64) -> Vec<usize> {
    let best = s[first_max(s)];
    (0..s.len()).filter(|&i| best - s[i] <= within + f64::EPSILON).collect()
}

/// `AlignShapeScoringCriterion`: how much of the outline runs along or across the lines
fn align(skin: &Shape, angle: f64, total: &mut Option<C>) -> f64 {
    let s = Turned::of(skin, &Turn::new(angle)).segs;
    // Only worked out once, for the first angle
    let total = *total.get_or_insert_with(|| s.iter().map(|s| dist(s.b, s.a)).sum());
    s.iter()
        .map(|s| {
            let v = sub(s.b, s.a);
            let a = wrap((v.y as f64).atan2(v.x as f64).abs());
            let score = ((PI / 2.0 - a).abs() / (PI / 2.0)).powf(3.0);
            v.len() as f64 / total as f64 * score
        })
        .sum()
}

/// `LineAnchoringScoringCriterion`: how much of the lines rests on something at both ends
fn anchoring(skin: &Shape, held: &Shape, angle: f64, width: C) -> f64 {
    let t = Turn::new(angle);
    let (s, h) = (Turned::of(skin, &t), Turned::of(held, &t));
    if s.low >= s.high || h.low >= h.high {
        return 0.0;
    }
    let count = (s.high - s.low) / width;
    let first = (s.low as f64 + width as f64 * 0.5) as C;
    let cuts = |t: &Turned, y: C| {
        let mut v: Vec<C> =
            t.segs.iter().filter(|s| s.low() <= y && s.high() >= y).filter_map(|s| at_height(s.a, s.b, y)).collect();
        v.sort();
        v
    };
    let (mut length, mut score) = (0, 0);
    for i in 0..count {
        let y = first + i * width;
        let on = cuts(&s, y);
        if on.len() < 2 {
            continue;
        }
        let under = if y >= h.low && y <= h.high { cuts(&h, y) } else { vec![] };
        let (l, s) = bridge_line(&on, &under);
        length += l;
        score += s;
    }
    if length == 0 {
        0.0
    } else {
        score as f64 / length as f64
    }
}

/// `evaluateBridgeLine`: how long the line hangs, and how much of that between two supports
fn bridge_line(mut skin: &[C], mut held: &[C]) -> (C, C) {
    #[derive(PartialEq)]
    enum At {
        Outside,
        Hanging,
        Anchored,
        Held,
    }
    let (mut in_skin, mut in_held) = (false, false);
    let mut last = 0;
    let (mut score, mut length) = (0, 0);
    let mut at = At::Outside;
    while !skin.is_empty() || !held.is_empty() {
        let (mut a, mut b) = (false, false);
        match (skin.first(), held.first()) {
            (None, _) => b = true,
            (_, None) => a = true,
            (Some(s), Some(h)) if s == h => (a, b) = (true, true),
            (Some(s), Some(h)) if s < h => {
                a = true;
                b = in_skin && in_held;
            }
            _ => {
                b = true;
                a = !in_held && !in_skin;
            }
        }
        let mut next = last;
        if a {
            next = skin[0];
            skin = &skin[1..];
            in_skin = !in_skin;
        }
        if b {
            next = held[0];
            held = &held[1..];
            in_held = !in_held;
        }
        let leaves = a && !in_skin;
        let lands = b && in_held;
        let mut both = None;
        at = match at {
            At::Outside if lands => At::Held,
            At::Outside => At::Hanging,
            At::Held if leaves => At::Outside,
            At::Held => At::Anchored,
            At::Hanging => {
                both = Some(false);
                if lands {
                    At::Held
                } else {
                    At::Outside
                }
            }
            At::Anchored if lands => {
                both = Some(true);
                At::Held
            }
            At::Anchored if leaves => {
                both = Some(false);
                At::Outside
            }
            At::Anchored => At::Anchored,
        };
        if let Some(both) = both {
            length += next - last;
            if both {
                score += next - last;
            }
        }
        last = next;
    }
    (length, score)
}
