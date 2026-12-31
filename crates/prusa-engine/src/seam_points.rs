//! Outer walls with all that decides where a seam may go: what is painted, what hangs over, and where corners are. PrusaSlicer's
//! `SeamGeometry` and `SeamPerimeters`

use std::sync::Arc;

use crate::clipper::{self, Pt};
use crate::fine::{mm, outlines, Fine, Line, V2};
use crate::geo::whole32;
use crate::math;
use crate::near::Tree;
use crate::ops::Islands;
use crate::par;
use crate::sight::Faces;
use crate::slices::V3;
use crate::surfaces::with;
use crate::walls::Shape;

pub fn less(a: V2, b: V2) -> V2 {
    (a.0 - b.0, a.1 - b.1)
}
pub fn len(v: V2) -> f64 {
    (v.0 * v.0 + v.1 * v.1).sqrt()
}
pub fn unit(v: V2) -> V2 {
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 > 0.0 {
        let l = l2.sqrt();
        (v.0 / l, v.1 / l)
    } else {
        v
    }
}
/// `a + k * v`
pub fn along(a: V2, k: f64, v: V2) -> V2 {
    (a.0 + k * v.0, a.1 + k * v.1)
}
pub fn unscaled(p: Pt) -> V2 {
    (mm(p.x), mm(p.y))
}
/// `scaled`, which cuts off what is left
pub fn scaled(p: V2) -> Pt {
    Pt::new(whole32(p.0 / 0.000001), whole32(p.1 / 0.000001))
}

/// The least and the most of some points
pub type Frame = [Pt; 2];
pub fn frame(p: impl IntoIterator<Item = Pt>) -> Frame {
    let mut p = p.into_iter();
    let first = p.next().unwrap_or(Pt::new(0, 0));
    p.fold([first; 2], |[a, b], p| [Pt::new(a.x.min(p.x), a.y.min(p.y)), Pt::new(b.x.max(p.x), b.y.max(p.y))])
}
/// `bounding_box_distance`
fn between(a: &Frame, b: &Frame) -> f64 {
    let far = |i: usize| len((mm(a[i].x.wrapping_sub(b[i].x)), mm(a[i].y.wrapping_sub(b[i].y))));
    let (low, high) = (far(0), far(1));
    if high < low {
        low
    } else {
        high
    }
}
/// `pick_closest_bounding_box`: which of them it is, and how far that is off
pub fn closest(to: &Frame, of: impl IntoIterator<Item = Frame>) -> (usize, f64) {
    let mut best = (0, f64::INFINITY);
    for (i, f) in of.into_iter().enumerate() {
        let d = between(&f, to);
        if d < best.1 {
            best = (i, d);
        }
    }
    best
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Paint {
    Enforced,
    Common,
    Blocked,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    Embedded,
    Common,
    Overhang,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bend {
    Convex,
    Concave,
    Smooth,
}
pub const PAINTS: [Paint; 3] = [Paint::Enforced, Paint::Common, Paint::Blocked];
pub const PLACES: [Place; 3] = [Place::Embedded, Place::Common, Place::Overhang];
/// `get_point_value`
pub fn worth(paint: Paint, place: Place) -> u8 {
    9 - paint as u8 * 3 - place as u8
}

/// An outer wall as it is printed
pub struct Wall {
    /// On which island it is
    pub island: u32,
    pub width: f64,
    pub points: Vec<Pt>,
    /// From where to where it hangs over, or None if all of it does
    pub over: Vec<Option<[Pt; 2]>>,
}
/// What a wall is printed as: `ExtrusionPath`, `ExtrusionMultiPath` or `ExtrusionLoop`
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Path,
    Row,
    Loop,
}
impl Wall {
    /// `paths`: the points of each, and whether it is a bridge
    pub fn new(island: u32, width: f64, kind: Kind, paths: &[(&[Pt], bool)]) -> Wall {
        let mut points = vec![];
        for (i, (p, _)) in paths.iter().enumerate() {
            match kind {
                Kind::Path => points.extend(*p),
                Kind::Row => points.extend(&p[(i > 0) as usize..]),
                Kind::Loop => points.extend(&p[..p.len() - 1]),
            }
        }
        if kind == Kind::Loop {
            points.extend(points.first().copied());
        }
        let mut over = vec![];
        if kind == Kind::Loop && paths.iter().all(|p| p.1) {
            over.push(None);
        } else {
            let mut from = None;
            let mut last = Pt::new(0, 0);
            for (p, bridge) in paths {
                match from {
                    None if *bridge => from = Some(p[0]),
                    Some(a) if !bridge => {
                        over.push(Some([a, last]));
                        from = None;
                    }
                    _ => {}
                }
                last = p[p.len() - 1];
            }
            over.extend(from.map(|a| Some([a, last])));
        }
        Wall { island, width, points, over }
    }
}
/// What a layer stands on
pub enum Below {
    Nothing,
    /// The layer before it
    Last,
    Other(Shape),
}
pub struct Layer {
    pub height: f64,
    pub z: f64,
    pub below: Below,
    pub slices: Shape,
    pub islands: Islands,
    pub walls: Vec<Wall>,
}
/// Where people want seams, and where they do not
#[derive(Default)]
pub struct Painted {
    pub wanted: Option<Faces>,
    pub unwanted: Option<Faces>,
}
impl Painted {
    fn within(what: &Option<Faces>, p: V3, r: f32) -> bool {
        what.as_ref().is_some_and(|f| f.any_within(p, r))
    }
    fn any(&self, p: V3, r: f32) -> bool {
        Painted::within(&self.wanted, p, r) || Painted::within(&self.unwanted, p, r)
    }
}

/// `Perimeter`
#[derive(Default)]
pub struct Outline {
    /// Fewer than three points
    pub tiny: bool,
    pub z: f64,
    pub layer: usize,
    pub hole: bool,
    pub points: Vec<V2>,
    pub angles: Vec<f64>,
    pub paints: Vec<Paint>,
    pub places: Vec<Place>,
    pub bends: Vec<Bend>,
    /// For each paint and place the points that are so, with their numbers
    trees: Vec<Option<(Tree<2>, Vec<u32>)>>,
}
#[derive(Clone, Copy)]
struct Point {
    at: V2,
    paint: Paint,
    place: Place,
}
struct Level {
    here: Arc<Fine>,
    below: Option<Arc<Fine>>,
}
const FAR: f64 = 5.0;
const OVERHANG: f64 = std::f64::consts::PI * 55.0 / 180.0;
const CONVEX: f64 = std::f64::consts::PI * 10.0 / 180.0;
const CONCAVE: f64 = std::f64::consts::PI * 15.0 / 180.0;
const EMBEDDED: f64 = 0.5;
const SHARP_ARM: f64 = 0.25;
const SMOOTH_ARM: f64 = 0.5;

/// `get_perimeters`: the outer walls of all layers, each with the box around where it came from. `foot`: how much the first layer has
/// been made smaller. `trees`: whether the nearest points will be looked for
pub fn outlines_of(layers: &[Layer], painted: &Painted, foot: f64, trees: bool) -> Vec<Vec<(Outline, Frame)>> {
    let here = par::map(layers.len(), |i| Arc::new(Fine::new(outlines(&layers[i].slices))));
    let levels: Vec<Level> = (0..layers.len())
        .map(|i| {
            let below = match &layers[i].below {
                Below::Nothing => None,
                Below::Last => Some(here[i - 1].clone()),
                Below::Other(s) => Some(Arc::new(Fine::new(outlines(s)))),
            };
            Level { here: here[i].clone(), below }
        })
        .collect();
    let places = nested(layers.iter().map(|l| l.walls.len()));
    let made = par::map(places.len(), |k| {
        let (i, w) = places[k];
        let l = &layers[i];
        let (points, frame) = traced(&l.walls[w], &l.islands);
        let foot = if i == 0 { foot } else { 0.0 };
        (Outline::new(&points, &l.walls[w].over, painted, l, i, &levels[i], foot, trees), frame)
    });
    let mut out: Vec<Vec<_>> = layers.iter().map(|_| vec![]).collect();
    for ((i, _), o) in places.into_iter().zip(made) {
        out[i].push(o);
    }
    out
}
/// The numbers of all items in lists of lists
pub fn nested(sizes: impl Iterator<Item = usize>) -> Vec<(usize, usize)> {
    sizes.enumerate().flat_map(|(i, n)| (0..n).map(move |k| (i, k))).collect()
}
/// `project_to_geometry`: the outline that a wall follows
fn traced(w: &Wall, islands: &Islands) -> (Vec<Pt>, Frame) {
    let own = frame(w.points.iter().copied());
    if let Some(r) = islands.each().nth(w.island as usize) {
        let of = |k: usize| frame(islands.shape.get(k).iter().copied());
        let (k, d) = closest(&own, r.clone().map(of));
        let k = r.start + k;
        if d <= FAR {
            return (islands.shape.get(k).to_vec(), of(k));
        }
    }
    let more = grown(&w.points, whole32(w.width / 2.0 / 0.000001) as f32);
    let f = more.as_ref().map_or(own, |p| frame(p.iter().copied()));
    (more.unwrap_or_else(|| w.points.clone()), f)
}
/// The first outline of what `expand` gives
fn grown(p: &[Pt], by: f32) -> Option<Vec<Pt>> {
    let mut s = Shape::default();
    s.push(p);
    let s = with(|t| t.each_offset(&s, by, true));
    let first = s.iter().next().map(<[Pt]>::to_vec);
    first
}

impl Outline {
    #[allow(clippy::too_many_arguments)]
    fn new(
        outline: &[Pt],
        over: &[Option<[Pt; 2]>],
        painted: &Painted,
        layer: &Layer,
        number: usize,
        level: &Level,
        foot: f64,
        trees: bool,
    ) -> Outline {
        let mm = |p: &[Pt]| p.iter().map(|p| unscaled(*p)).collect::<Vec<V2>>();
        let mut out = Outline { z: layer.z, layer: number, ..Default::default() };
        if outline.len() < 3 {
            out.tiny = true;
            out.points = mm(outline);
            let n = outline.len();
            out.angles = vec![0.0; n];
            out.paints = vec![Paint::Common; n];
            out.places = vec![Place::Common; n];
            out.bends = vec![Bend::Smooth; n];
        } else {
            let more = if foot > 0.0 { grown(outline, whole32(foot / 0.000001) as f32) } else { None };
            let points = mm(more.as_deref().unwrap_or(outline));
            let points =
                points.into_iter().map(|at| Point { at, paint: Paint::Common, place: Place::Common }).collect();
            let mut points = overhanging(points, over, level, layer.height);
            for p in &mut points {
                if p.place != Place::Common {
                    continue;
                }
                let near = level.here.nearer(p.at, EMBEDDED);
                if !near.unwrap_or_else(|| level.here.near(p.at).0 < EMBEDDED) && level.here.outside(p.at) != 1 {
                    p.place = Place::Embedded;
                }
            }
            let mut points = more_where_painted(points, painted, layer.z);
            for p in &mut points {
                let at = [p.at.0 as f32, p.at.1 as f32, layer.z as f32];
                let is = |what| Painted::within(what, at, 0.05);
                p.paint = if is(&painted.unwanted) {
                    Paint::Blocked
                } else if is(&painted.wanted) {
                    Paint::Enforced
                } else {
                    Paint::Common
                };
            }
            let points = fewer(&points);
            out.points = points.iter().map(|p| p.at).collect();
            out.paints = points.iter().map(|p| p.paint).collect();
            out.places = points.iter().map(|p| p.place).collect();
            let smooth = bends(&angles(&out.points, SMOOTH_ARM));
            out.angles = angles(&out.points, SHARP_ARM);
            out.bends = merged(&bends(&out.angles), &smooth, &out.points);
            out.hole = clipper::area(outline) < 0.0;
        }
        if trees {
            for paint in PAINTS {
                for place in PLACES {
                    let of = |i: &u32| out.is(*i as usize, paint, place);
                    let some: Vec<u32> = (0..out.points.len() as u32).filter(of).collect();
                    let at = some.iter().map(|i| <[f64; 2]>::from(out.points[*i as usize])).collect();
                    out.trees.push((!some.is_empty()).then(|| (Tree::new(at), some)));
                }
            }
        }
        out
    }
    pub fn is(&self, i: usize, paint: Paint, place: Place) -> bool {
        self.paints[i] == paint && self.places[i] == place
    }
    /// The point nearest to `p` that is so
    pub fn nearest(&self, p: V2, paint: Paint, place: Place) -> Option<usize> {
        let (tree, all) = self.trees.get(paint as usize * 3 + place as usize)?.as_ref()?;
        Some(all[tree.nearest(p.into(), |_| true)?] as usize)
    }
    /// Once nothing will be looked for any more
    pub fn forget_trees(&mut self) {
        self.trees = vec![];
    }
    pub fn worth(&self, i: usize) -> u8 {
        worth(self.paints[i], self.places[i])
    }
    pub fn after(&self, i: usize) -> usize {
        if i + 1 == self.points.len() {
            0
        } else {
            i + 1
        }
    }
    pub fn before(&self, i: usize) -> usize {
        i.checked_sub(1).unwrap_or(self.points.len() - 1)
    }
    pub fn bytes(&self) -> usize {
        size_of::<Outline>() + self.points.len() * (if self.trees.is_empty() { 27 } else { 60 })
    }
}
/// `visit_forward`: goes on from `from` until `f` says true
pub fn forward(from: usize, count: usize, mut f: impl FnMut(usize) -> bool) {
    let mut i = from;
    for _ in 0..count + 1 {
        if f(i) {
            return;
        }
        i = if i == count - 1 { 0 } else { i + 1 };
    }
}
/// `visit_backward`, which begins with the one before `from`
pub fn backward(from: usize, count: usize, mut f: impl FnMut(usize) -> bool) {
    let mut i = from;
    for _ in 0..count {
        i = if i == 0 { count - 1 } else { i - 1 };
        if f(i) {
            return;
        }
    }
}
/// The points before and after one that are farther away than `arm`
pub fn arms(points: &[V2], i: usize, arm: f64) -> Option<(usize, usize)> {
    let far = |k: usize| len(less(points[k], points[i])) > arm;
    let (mut before, mut after) = (None, None);
    forward(i, points.len(), |k| {
        after = (k != i && far(k)).then_some(k);
        after.is_some()
    });
    backward(i, points.len(), |k| {
        before = far(k).then_some(k);
        before.is_some()
    });
    before.zip(after)
}
/// `get_vertex_angles`
fn angles(points: &[V2], arm: f64) -> Vec<f64> {
    let of = |i| {
        let Some((a, b)) = arms(points, i, arm) else { return 0.0 };
        let (v, w) = (less(points[i], points[a]), less(points[b], points[i]));
        -math::atan2(v.0 * w.1 - v.1 * w.0, v.0 * w.0 + v.1 * w.1)
    };
    (0..points.len()).map(of).collect()
}
fn bends(angles: &[f64]) -> Vec<Bend> {
    let of = |a: &f64| {
        if *a > CONVEX {
            Bend::Convex
        } else if *a < -CONCAVE {
            Bend::Concave
        } else {
            Bend::Smooth
        }
    };
    angles.iter().map(of).collect()
}
/// `merge_angle_types`
fn merged(sharp: &[Bend], smooth: &[Bend], points: &[V2]) -> Vec<Bend> {
    let of = |i: usize| {
        let (a, b) = (sharp[i], smooth[i]);
        if a == b || b == Bend::Smooth {
            return a;
        }
        let mut out = b;
        let mut look = |k: usize| {
            if len(less(points[k], points[i])) > SMOOTH_ARM {
                return true;
            }
            if sharp[k] == b {
                out = a;
            }
            false
        };
        forward(i, points.len(), &mut look);
        backward(i, points.len(), &mut look);
        out
    };
    (0..points.len()).map(of).collect()
}

/// `classify_overhangs`
fn overhanging(mut points: Vec<Point>, over: &[Option<[Pt; 2]>], level: &Level, height: f64) -> Vec<Point> {
    let Some(below) = &level.below else { return points };
    let mut more: Vec<(usize, Point)> = vec![];
    if over.iter().any(Option::is_some) {
        let lines = |i: usize| -> Line {
            let (a, b) = (points[i].at, points[(i + 1) % points.len()].at);
            [a.0, a.1, b.0, b.1]
        };
        let lines = Fine::new((0..points.len()).map(lines).collect());
        for [a, b] in over.iter().flatten() {
            for (p, order) in [(a, [Place::Common, Place::Overhang]), (b, [Place::Overhang, Place::Common])] {
                let (_, at, i) = lines.near(unscaled(*p));
                more.extend(order.map(|place| (i, Point { at, paint: Paint::Common, place })));
            }
        }
        more.sort_by_key(|m| m.0);
    }
    if over.iter().any(Option::is_none) {
        points.iter_mut().for_each(|p| p.place = Place::Overhang);
    }
    let farthest = height * math::tan(OVERHANG);
    let over = |p: V2| {
        if farthest > 0.0 {
            if let Some(near) = below.nearer(p, farthest) {
                return !near && below.outside(p) == 1;
            }
        }
        let d = below.near(p).0 * below.outside(p) as f64;
        let angle = if d > 0.0 { std::f64::consts::PI / 2.0 - math::atan(height / d) } else { 0.0 };
        angle > OVERHANG
    };
    let mut out = vec![];
    let mut more = more.into_iter().peekable();
    for (i, mut p) in points.into_iter().enumerate() {
        if p.place != Place::Overhang && over(p.at) {
            p.place = Place::Overhang;
        }
        out.push(p);
        while let Some(m) = more.next_if(|m| m.0 == i) {
            out.push(m.1);
        }
    }
    out
}
/// `oversample_painted`
fn more_where_painted(points: Vec<Point>, painted: &Painted, z: f64) -> Vec<Point> {
    if painted.wanted.is_none() && painted.unwanted.is_none() {
        return points;
    }
    let mut out = vec![];
    for (i, p) in points.iter().enumerate() {
        out.push(*p);
        let next = &points[(i + 1) % points.len()];
        let far = len(less(p.at, next.at)) as f32;
        let middle = [((p.at.0 + next.at.0) / 2.0) as f32, ((p.at.1 + next.at.1) / 2.0) as f32, z as f32];
        if !painted.any(middle, (far as f64 / 2.0) as f32) {
            continue;
        }
        let place = if p.place != Place::Common { p.place } else { next.place };
        // `oversample_edge`
        let all = len(less(p.at, next.at));
        let count = (all / 0.2).ceil() as usize + 1;
        let way = unit(less(next.at, p.at));
        let step = all / (count - 1) as f64;
        let step = (step * way.0, step * way.1);
        for k in 1..count - 1 {
            out.push(Point { at: along(p.at, k as f64, step), paint: Paint::Common, place });
        }
    }
    out
}
/// `remove_redundant_points`
fn fewer(points: &[Point]) -> Vec<Point> {
    let mut out = vec![];
    for run in points.chunk_by(|a, b| a.paint == b.paint && a.place == b.place) {
        straight(run, &mut out);
    }
    out
}
/// `douglas_peucker` in millimetres
fn straight(src: &[Point], out: &mut Vec<Point>) {
    if src.len() < 3 {
        return out.extend(src);
    }
    let sq = |v: V2| v.0 * v.0 + v.1 * v.1;
    const MOST: f64 = 0.001 * 0.001;
    out.push(src[0]);
    let (mut anchor, mut floater) = (0, src.len() - 1);
    let mut stack = vec![floater];
    loop {
        let mut farthest: Option<(f64, usize)> = None;
        let (a, f) = (src[anchor].at, src[floater].at);
        let v = less(f, a);
        let l2 = sq(v);
        for (i, p) in src.iter().enumerate().take(floater).skip(anchor + 1) {
            let va = less(p.at, a);
            let t = va.0 * v.0 + va.1 * v.1;
            let d = if l2 == 0.0 || t <= 0.0 {
                sq(va)
            } else if t >= l2 {
                sq(less(p.at, f))
            } else {
                let dt = t / l2;
                if dt <= 0.0 {
                    sq(va)
                } else if dt >= 1.0 {
                    sq(less(p.at, f))
                } else {
                    sq((dt * v.0 - va.0, dt * v.1 - va.1))
                }
            };
            if farthest.is_none_or(|m| d > m.0) {
                farthest = Some((d, i));
            }
        }
        match farthest.filter(|m| m.0 > MOST) {
            Some((_, i)) => {
                floater = i;
                stack.push(i);
            }
            None => {
                out.push(src[floater]);
                anchor = floater;
                stack.pop();
                match stack.last() {
                    Some(&f) => floater = f,
                    None => return,
                }
            }
        }
    }
}
