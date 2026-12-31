//! Where supports go, on a grid or snug: PrusaSlicer's `SupportMaterial.cpp`

use std::sync::OnceLock;

use boostvoronoi::utils::sort::sort;

use crate::clipper::{point_in, Fill, Op, Pt};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::math::{atan2, cos, sin, tan};
use crate::offset::{Corner, End};
use crate::ops::Islands;
use crate::par;
use crate::rows::scale;
use crate::surfaces::with;
use crate::walls::{Shape, Tools};
use crate::{raster, smooth};

pub const EPSILON: f64 = 1e-4;
/// `SCALED_EPSILON`
pub const NEAR: f64 = 1e-4 / 0.000001;
const SAFETY: f32 = 10.0;

pub fn nm(v: f64) -> f32 {
    scale(v) as f32
}
pub fn join(a: &mut Shape, b: &Shape) {
    let from = a.points.len() as u32;
    a.points.extend_from_slice(&b.points);
    a.ends.extend(b.ends.iter().map(|e| e + from));
}
pub fn empty(s: &Shape) -> bool {
    s.ends.is_empty()
}
impl Tools {
    /// With square corners, as nearly everything is that is done for supports
    pub fn square<T>(&mut self, f: impl FnOnce(&mut Tools) -> T) -> T {
        self.corner = Corner::Square;
        let out = f(self);
        self.corner = Corner::Miter;
        out
    }
    pub fn less(&mut self, a: &Shape, b: &Shape) -> Shape {
        self.cut(Op::Difference, a, b, Fill::NonZero)
    }
    pub fn both(&mut self, a: &Shape, b: &Shape) -> Shape {
        self.cut(Op::Intersection, a, b, Fill::NonZero)
    }
    pub fn one(&mut self, a: &Shape) -> Shape {
        self.fill(a, Fill::NonZero)
    }
    /// `union_` of two, whose edges have a side each
    pub fn sum(&mut self, a: &Shape, b: &Shape) -> Shape {
        self.cut(Op::Union, a, b, Fill::NonZero)
    }
    /// `diff` with `ApplySafetyOffset::Yes`
    pub fn less_safely(&mut self, a: &Shape, b: &Shape) -> Shape {
        let b = self.each_offset(b, SAFETY, true);
        self.less(a, &b)
    }
    /// Lines that are so wide, with square corners: `offset` of polylines
    pub fn thick(&mut self, lines: &Shape, by: f32) -> Shape {
        self.thick_with(lines, by, Corner::Square)
    }
    pub fn thick_with(&mut self, lines: &Shape, by: f32, corner: Corner) -> Shape {
        let mut raw = Shape::default();
        for l in lines.iter() {
            self.widen(l, corner, End::Butt, by as f64, 0.0, (by as f64 * 0.005).abs());
            join(&mut raw, &Shape::of(&self.out));
        }
        self.one(&raw)
    }
    /// `closing` with square corners
    pub fn close(&mut self, s: &Shape, by: f32, back: f32) -> Shape {
        self.square(|t| {
            let raw = t.each_offset(s, by, true);
            let wide = t.one(&raw);
            t.offset(&wide, -back)
        })
    }
    pub fn open(&mut self, s: &Shape, by: f32, back: f32) -> Shape {
        let thin = self.offset(s, -by);
        self.offset(&thin, back)
    }
}

/// What there is to know about one region of a layer of the object
#[derive(Default)]
pub struct Region {
    pub slices: Shape,
    pub tops: Shape,
    /// Bottoms that are bridges, and which of them have a direction
    pub bridges: Islands,
    pub directed: Vec<u8>,
    /// Width of the outermost wall
    pub width: i32,
    /// How thick bridges are
    pub thick: f64,
    pub overhangs: bool,
    /// Walls over air, and how wide they are
    pub walls: Shape,
    pub wall_width: Vec<f32>,
    /// All walls, edges of bridges that nothing holds, half the nozzle, and half the width of a wall that is a bridge. For
    /// `dont_support_bridges`
    pub all_walls: Shape,
    pub loose: Shape,
    pub nozzle: f32,
    pub bridge_width: f32,
}
#[derive(Default)]
pub struct Level {
    pub z: f64,
    pub height: f64,
    pub slices: Islands,
    pub regions: Vec<Region>,
    /// Whether any of its lines are bridges
    pub bridging: bool,
    pub enforced: Shape,
    pub blocked: Shape,
    /// Its slices with the distance that supports keep
    pub(crate) apart: OnceLock<Shape>,
}
impl Level {
    fn bottom(&self) -> f64 {
        self.z - self.height
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Settings {
    pub spacing: f64,
    pub angle: f64,
    pub closing: f64,
    pub raft_expansion: f64,
    pub layer_height: f64,
    pub most_height: f64,
    pub least_height: f64,
    pub first_height: f64,
    pub contact_height: f64,
    pub raft_interface_top: f64,
    pub raft_contact_top: f64,
    pub object_bottom: f64,
    pub gap_below: f64,
    pub gap_above: f64,
    pub gap_xy: f64,
    /// How thick what lies on the object is
    pub bottom_height: f64,
    /// Of lines of supports
    pub line_width: f32,
    pub line_spacing: f32,
    pub threshold: i32,
    pub enforce_layers: i32,
    pub raft_layers: i32,
    /// On a grid, or else snug
    pub grid: i32,
    pub some: i32,
    pub auto: i32,
    pub plate_only: i32,
    pub soluble: i32,
    pub thick_bridges: i32,
    pub skip_bridges: i32,
    pub together: i32,
}

/// `SupporLayerType`
pub mod kind {
    pub const RAFT: i32 = 1;
    pub const RAFT_INTERFACE: i32 = 2;
    pub const BOTTOM_CONTACT: i32 = 3;
    pub const BOTTOM_INTERFACE: i32 = 4;
    pub const BASE: i32 = 5;
    pub const TOP_INTERFACE: i32 = 6;
    pub const TOP_CONTACT: i32 = 7;
    pub const BETWEEN: i32 = 8;
}
/// `SupportGeneratorLayer`
#[derive(Clone, Default)]
pub struct Layer {
    pub kind: i32,
    pub z: f64,
    pub bottom: f64,
    pub height: f64,
    pub above: Option<u32>,
    pub below: Option<u32>,
    pub bridging: bool,
    pub area: Shape,
    pub contact: Option<Shape>,
    pub overhang: Option<Shape>,
    pub enforced: Option<Shape>,
}
impl Layer {
    pub fn print_bottom(&self) -> f64 {
        self.z - self.height
    }
    fn extreme(&self) -> f64 {
        if self.kind == kind::TOP_CONTACT {
            self.bottom
        } else {
            self.z
        }
    }
    fn merge(&mut self, o: Layer, t: &mut Tools) {
        self.area = t.sum(&self.area, &o.area);
        for (a, b) in
            [(&mut self.contact, o.contact), (&mut self.overhang, o.overhang), (&mut self.enforced, o.enforced)]
        {
            match (&mut *a, b) {
                (Some(a), b) if !empty(a) => {
                    if let Some(b) = b.filter(|b| !empty(b)) {
                        *a = t.sum(a, &b);
                    }
                }
                (_, b) => *a = b,
            }
        }
    }
}

/// `idx_higher_or_equal` for the first of several, with a binary search
pub fn first<T>(all: &[T], fits: impl Fn(&T) -> bool) -> usize {
    if all.is_empty() {
        return 0;
    }
    let (mut low, mut high) = (0, all.len() - 1);
    while low + 1 < high {
        let mid = (low + high) / 2;
        *(if fits(&all[mid]) { &mut high } else { &mut low }) = mid;
    }
    if fits(&all[low]) {
        low
    } else if fits(&all[high]) {
        high
    } else {
        all.len()
    }
}
/// `idx_lower_or_equal`: how many there are up to the last one that fits
pub fn last<T>(all: &[T], fits: impl Fn(&T) -> bool) -> usize {
    if all.is_empty() {
        return 0;
    }
    let (mut low, mut high) = (0, all.len() - 1);
    while low + 1 < high {
        let mid = (low + high) / 2;
        *(if fits(&all[mid]) { &mut low } else { &mut high }) = mid;
    }
    if fits(&all[high]) {
        high + 1
    } else if fits(&all[low]) {
        low + 1
    } else {
        0
    }
}

fn turned(s: &Shape, angle: f64) -> Shape {
    let (c, n) = (cos(angle), sin(angle));
    let mut s = s.clone();
    for p in &mut s.points {
        let (x, y) = (p.x as f64, p.y as f64);
        *p = Pt::new(whole32((c * x - n * y).round()), whole32((c * y + n * x).round()));
    }
    s
}
/// `SupportGridPattern`
struct Pattern<'a> {
    set: &'a Settings,
    area: std::borrow::Cow<'a, Shape>,
    without: std::borrow::Cow<'a, Shape>,
    cols: i32,
    rows: i32,
    size: f64,
    corner: Pt,
    cells: Vec<u8>,
}
impl<'a> Pattern<'a> {
    fn new(area: &'a Shape, without: &'a Shape, set: &'a Settings) -> Pattern<'a> {
        use std::borrow::Cow::*;
        let (area, without) = (Borrowed(area), Borrowed(without));
        let mut p = Pattern { set, area, without, cols: 0, rows: 0, size: 0.0, corner: Pt::new(0, 0), cells: vec![] };
        if set.grid == 0 {
            return p;
        }
        if set.angle != 0.0 {
            p.area = Owned(turned(&p.area, -set.angle));
            p.without = Owned(turned(&p.without, -set.angle));
        }
        let spacing = scale(set.spacing);
        let step = whole32(spacing);
        // Nothing at all lies around the origin.
        let none = p.area.points.is_empty();
        let around = if none { Bounds([0; 4]) } else { Bounds::of(&p.area.points) };
        let mut b = around.wider(20.0);
        if !none {
            let down = |v: i32| {
                if v < 0 {
                    (v.wrapping_sub(step).wrapping_add(1) / step).wrapping_mul(step)
                } else {
                    v / step * step
                }
            };
            (b.0[0], b.0[1]) = (down(b.0[0]), down(b.0[1]));
        }
        let width = whole32(scale(set.line_spacing as f64));
        let fine = whole32(spacing / (width + 100) as f64).clamp(1, 8);
        let size = most((width + 21) as f64, scale(set.spacing / fine as f64));
        let b = b.wider(size).0;
        let count = |a: i32, b: i32| {
            let raw = whole32((b.wrapping_sub(a) as f64 / size).ceil());
            (raw + fine - 1 - 2) / fine
        };
        let blocks = (count(b[0], b[2]), count(b[1], b[3]));
        (p.cols, p.rows) = (blocks.0 * fine + 2, blocks.1 * fine + 2);
        (p.size, p.corner) = (size, Pt::new(b[0], b[1]));
        p.cells = raster::cells(p.cols, p.rows, size, p.corner, &p.area);
        let shut = raster::cells(p.cols, p.rows, size, p.corner, &p.without);
        p.spread(&inner(&shut, p.cols as usize), blocks, fine);
        p
    }
    /// `seed_fill_block`: fills each block of cells as far as it can without going through what is shut
    fn spread(&mut self, shut: &[u8], blocks: (i32, i32), fine: i32) {
        let stride = self.cols;
        for row in 0..blocks.1 {
            for col in 0..blocks.0 {
                let from = col * fine + 1 + (row * fine + 1) * stride;
                let mut step = |r: i32, c: i32, way: i32| {
                    let at = from + r * stride + c;
                    let (a, b) = (at as usize, (at + way) as usize);
                    if self.cells[b] != 0 && shut[a] == 0 && shut[b] == 0 {
                        self.cells[a] = 1;
                    }
                };
                for r in 0..fine {
                    if r > 0 {
                        (0..fine).for_each(|c| step(r, c, -stride));
                    }
                    (1..fine).for_each(|c| step(r, c, -1));
                    (0..fine - 1).rev().for_each(|c| step(r, c, 1));
                }
                for r in (0..fine - 1).rev() {
                    (0..fine).for_each(|c| step(r, c, stride));
                    (1..fine).for_each(|c| step(r, c, -1));
                    (0..fine - 1).rev().for_each(|c| step(r, c, 1));
                }
            }
        }
    }
    /// `extract_support`. `by`: how much wider
    fn area(&self, t: &mut Tools, by: i32, fill: bool) -> Shape {
        let set = self.set;
        if set.grid == 0 {
            let near = nm(set.closing);
            let closed = t.close(&self.area, near, near);
            return smooth::outward(&closed, whole32(nm(set.line_spacing as f64) as f64));
        }
        let simple = outlines(self.cols, self.rows, self.size, self.corner, &self.cells, by, fill);
        let islands = t.cut_ex(Op::Difference, &simple, &self.without, Fill::NonZero);
        let own = if by > 0 {
            t.union_ex(&self.area, Fill::NonZero)
        } else {
            t.cut_ex(Op::Intersection, &self.area, &islands.shape, Fill::NonZero)
        };
        let samples = samples(t, &own);
        let mut out = Shape::default();
        for r in islands.each() {
            let b = Bounds::of(islands.shape.get(r.start)).0;
            let from = samples.partition_point(|p| (p.x, p.y) < (b[0].wrapping_sub(1), b[1].wrapping_sub(1)));
            let to = samples.partition_point(|p| (p.x, p.y) <= (b[2].wrapping_add(1), b[3].wrapping_add(1)));
            let inside = |p: &&Pt| p.x >= b[0] && p.x <= b[2] && p.y >= b[1] && p.y <= b[3];
            let mut near: Vec<(Pt, bool)> =
                samples[from.min(to)..to].iter().filter(inside).map(|p| (*p, false)).collect();
            if near.is_empty() {
                continue;
            }
            for k in r.clone() {
                let p = islands.shape.get(k);
                let mut j = p[p.len() - 1];
                for &i in p {
                    for (s, hit) in &mut near {
                        if (i.y > s.y) != (j.y > s.y) {
                            let x = i.x as f64
                                + j.x.wrapping_sub(i.x) as f64 * s.y.wrapping_sub(i.y) as f64
                                    / j.y.wrapping_sub(i.y) as f64;
                            *hit ^= (s.x as f64) < x;
                        }
                    }
                    j = i;
                }
            }
            if near.iter().any(|s| s.1) {
                r.for_each(|k| out.push(islands.shape.get(k)));
            }
        }
        if set.angle != 0.0 {
            out = turned(&out, set.angle);
        }
        out
    }
}
fn most(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}
/// `dilate_trimming_region`: cells with nothing else around them
fn inner(cells: &[u8], cols: usize) -> Vec<u8> {
    let rows = cells.len() / cols.max(1);
    let mut out = vec![0; cells.len()];
    for r in 1..rows.saturating_sub(1) {
        for c in 1..cols - 1 {
            let full = |r: usize| cells[r * cols + c - 1..r * cols + c + 2].iter().all(|v| *v != 0);
            out[r * cols + c] = (full(r - 1) && full(r) && full(r + 1)) as u8;
        }
    }
    out
}
/// `contours_simplified`: the outlines of cells
fn outlines(cols: i32, rows: i32, size: f64, corner: Pt, cells: &[u8], by: i32, fill: bool) -> Shape {
    let cell = |r: i32, c: i32| cells[(r * cols + c) as usize] != 0;
    let mut filled = cells.to_vec();
    if fill {
        for r in 1..rows - 1 {
            for c in 1..cols - 1 {
                if cell(r, c - 1) && cell(r, c + 1) || cell(r - 1, c) && cell(r + 1, c) {
                    filled[(r * cols + c) as usize] = 1;
                }
            }
        }
    }
    let cell = |r: i32, c: i32| filled[(r * cols + c) as usize] != 0;
    let mut lines: Vec<(Pt, Pt)> = vec![];
    for r in 1..rows {
        for c in 1..cols {
            let (left, top, now) = (cell(r, c - 1), cell(r - 1, c), cell(r, c));
            if left != now {
                let (a, b) = (Pt::new(c, r), Pt::new(c, r + 1));
                lines.push(if left { (b, a) } else { (a, b) });
            }
            if top != now {
                let (a, b) = (Pt::new(c, r), Pt::new(c + 1, r));
                lines.push(if top { (a, b) } else { (b, a) });
            }
        }
    }
    let mut from: Vec<(Pt, usize)> = lines.iter().enumerate().map(|(i, l)| (l.0, i)).collect();
    let before = |a: Pt, b: Pt| (a.x, a.y) < (b.x, b.y);
    sort(&mut from, |a, b| before(a.0, b.0));
    let mut done = vec![false; lines.len()];
    let mut out = Shape::default();
    for start in 0..lines.len() {
        if done[start] {
            continue;
        }
        done[start] = true;
        let mut poly = vec![lines[start].1];
        let mut at = start;
        loop {
            let end = lines[at].1;
            let next = &from[from.partition_point(|f| before(f.0, end))..];
            let next = next.iter().take_while(|f| f.0 == end);
            let mut found = None;
            let mut closed = false;
            for &(_, i) in next {
                if i == start {
                    closed = true;
                    break;
                }
                if done[i] {
                    continue;
                }
                if found.is_none() {
                    found = Some(i);
                } else {
                    let v = |l: (Pt, Pt)| ((l.1.x - l.0.x) as i64, (l.1.y - l.0.y) as i64);
                    let (a, b) = (v(lines[at]), v(lines[i]));
                    if a.0 * b.1 - b.0 * a.1 > 0 {
                        found = Some(i);
                        break;
                    }
                }
            }
            let Some(i) = found.filter(|_| !closed) else { break };
            done[i] = true;
            at = i;
            poly.push(lines[i].1);
        }
        // Back to where it is, a bit narrower or wider, and only the corners
        let place = |v: i32, corner: i32| whole32(v as f64 * size).wrapping_add(corner);
        let poly: Vec<Pt> = poly.iter().map(|p| Pt::new(place(p.x, corner.x), place(p.y, corner.y))).collect();
        let n = poly.len();
        for (j, p) in poly.iter().enumerate() {
            let (a, b) = (poly[(j + n - 1) % n], poly[(j + 1) % n]);
            let (x, y) = (b.x.wrapping_sub(a.x), b.y.wrapping_sub(a.y));
            if x != 0 && y != 0 {
                out.points.push(Pt::new(
                    p.x.wrapping_add(if y > 0 { -by } else { by }),
                    p.y.wrapping_add(if x < 0 { -by } else { by }),
                ));
            }
        }
        out.end();
    }
    out
}
/// `island_samples`: some points within each island
fn samples(t: &mut Tools, s: &Islands) -> Vec<Pt> {
    let mut out: Vec<Pt> = vec![];
    for r in s.each().filter(|r| s.shape.get(r.start).len() > 2) {
        let less = t.offset_islands(&s.some(r), -20.0);
        let found = less.iter().find(|p| !p.is_empty());
        if let Some(p) = found {
            out.extend(p.iter().step_by(p.len() / p.len().min(4)));
        }
    }
    out.sort_unstable_by_key(|p| (p.x, p.y));
    out
}

/// `is_stick`: whether a line goes back the way it came
fn stick(a: Pt, b: Pt, c: Pt) -> bool {
    let v = |a: Pt, b: Pt| (b.x.wrapping_sub(a.x) as i64, b.y.wrapping_sub(a.y) as i64);
    let (v, w) = (v(a, b), v(b, c));
    let along = v.0 * w.0 + v.1 * w.1;
    if along > 0 {
        return false;
    }
    let (v, w) = ((v.0 as f64, v.1 as f64), (w.0 as f64, w.1 as f64));
    let (l, m) = (v.0 * v.0 + v.1 * v.1, w.0 * w.0 + w.1 * w.1);
    if along == 0 {
        return l == 0.0 || m == 0.0;
    }
    let cross = v.0 * w.1 - w.0 * v.1;
    cross * cross / most(l, m) < EPSILON * EPSILON
}
/// `remove_sticks`, and what then has no area
fn without_sticks(s: &Shape) -> Shape {
    let mut out = Shape::default();
    for p in s.iter() {
        let n = p.len();
        let mut q: Vec<Pt> = p[..n.min(1)].to_vec();
        for i in 1..n.saturating_sub(1) {
            if !stick(q[q.len() - 1], p[i], p[i + 1]) {
                q.push(p[i]);
            }
        }
        if n > 1 {
            q.push(p[n - 1]);
        }
        while q.len() >= 3 && stick(q[q.len() - 2], q[q.len() - 1], q[0]) {
            q.pop();
        }
        while q.len() >= 3 && stick(q[q.len() - 1], q[0], q[1]) {
            q.remove(0);
        }
        if q.len() >= 3 {
            out.push(&q);
        }
    }
    out
}

/// `SlicesMarginCache`
struct Margin {
    by: f32,
    area: Shape,
    /// Without what may only stand on the plate
    all: Shape,
}
struct Overhangs {
    overhang: Shape,
    contact: Shape,
    enforced: Shape,
    width: f32,
    margin: Margin,
}

pub struct Supports<'a> {
    pub set: &'a Settings,
    pub levels: &'a [Level],
    covered: Vec<Shape>,
}
impl Supports<'_> {
    pub fn new<'a>(set: &'a Settings, levels: &'a [Level]) -> Supports<'a> {
        let mut covered = vec![];
        if set.plate_only != 0 {
            covered.push(Shape::default());
            with(|t| {
                for l in &levels[..levels.len().max(1) - 1] {
                    let mut c = covered[covered.len() - 1].clone();
                    join(&mut c, &t.offset_islands(&l.slices, nm(0.01)));
                    covered.push(t.one(&c));
                }
            });
        }
        Supports { set, levels, covered }
    }
    fn covered(&self, k: usize) -> Option<&Shape> {
        self.covered.get(k).filter(|c| !empty(c))
    }

    /// `detect_overhangs`
    fn overhangs(&self, k: usize) -> Overhangs {
        let (s, l) = (self.set, &self.levels[k]);
        let mut o = Overhangs {
            overhang: Shape::default(),
            contact: Shape::default(),
            enforced: Shape::default(),
            width: 0.0,
            margin: Margin { by: -1.0, area: Shape::default(), all: Shape::default() },
        };
        if k == 0 {
            o.overhang = l.slices.shape.clone();
            o.contact = if s.raft_expansion > 0.0 {
                with(|t| t.offset(&o.overhang, nm(s.raft_expansion)))
            } else {
                o.overhang.clone()
            };
            return o;
        }
        if l.regions.is_empty() {
            return o;
        }
        let under = &self.levels[k - 1];
        let below = &under.slices.shape;
        let steep = if s.threshold > 0 { std::f64::consts::PI * (s.threshold + 1) as f64 / 180.0 } else { 0.0 };
        o.width = l.regions.iter().fold(f32::MAX, |a, r| if (r.width as f32) < a { r.width as f32 } else { a });
        let width = o.width;
        let gap = nm(s.gap_xy);
        let margin = |t: &mut Tools, m: &mut Margin, by: f32| {
            if m.by == by {
                return;
            }
            m.by = by;
            m.area = if by == 0.0 {
                below.clone()
            } else {
                t.square(|t| {
                    let thin = t.offset_islands(&under.slices, -width * 0.5);
                    t.offset(&thin, by + width * 0.5)
                })
            };
            if let Some(c) = self.covered(k) {
                if !empty(&l.enforced) {
                    m.all = m.area.clone();
                }
                m.area = t.sum(&m.area, c);
            }
        };
        let least = |by: f32| if gap < by { gap } else { by };
        let mut by = 0.0;
        with(|t| {
            for r in &l.regions {
                let w = r.width as f32;
                by = if (k as i64) < s.enforce_layers as i64 {
                    0.0
                } else if steep > 0.0 {
                    nm(under.height / tan(steep))
                } else {
                    0.5 * w
                };
                let mut d = Shape::default();
                if by == 0.0 {
                    d = t.less(&r.slices, below);
                    if s.plate_only != 0 {
                        d = t.less(&d, &self.covered[k]);
                    }
                } else if s.some != 0 && s.auto != 0 {
                    let wide = t.square(|t| t.offset(below, by));
                    d = t.less(&r.slices, &wide);
                    if let Some(c) = self.covered(k) {
                        d = t.less(&d, c);
                    }
                    if !empty(&d) {
                        let wide = t.square(|t| t.offset(&d, by));
                        let own = t.both(&wide, &r.slices);
                        d = t.less(&own, below);
                    }
                }
                if empty(&d) {
                    continue;
                }
                if !empty(&l.blocked) {
                    let blocked = t.one(&l.blocked);
                    let blocked = t.offset(&blocked, (1000.0 * NEAR) as f32);
                    d = t.less(&d, &blocked);
                }
                if s.skip_bridges != 0 {
                    d = without_bridges(t, under, r, w, d);
                }
                if empty(&d) {
                    continue;
                }
                join(&mut o.overhang, &d);
                margin(t, &mut o.margin, least(by));
                join(&mut o.contact, &t.less(&d, &o.margin.area));
            }
            if !empty(&l.enforced) {
                let own = t.both(&l.slices.shape, &l.enforced);
                let wide = t.square(|t| t.offset(below, 0.05 * width));
                o.enforced = t.less(&own, &wide);
                if !empty(&o.enforced) {
                    join(&mut o.overhang, &o.enforced);
                    margin(t, &mut o.margin, least(by));
                    let m = if empty(&o.margin.all) { &o.margin.area } else { &o.margin.all };
                    join(&mut o.contact, &t.less(&o.enforced, m));
                }
            }
        });
        o
    }
    /// `new_contact_layer`: one or two layers that hold an overhang, without areas
    fn new_contacts(&self, k: usize) -> Option<(Layer, Option<Layer>)> {
        let (s, l) = (self.set, &self.levels[k]);
        let new = |z: f64, bottom: f64, height: f64| Layer {
            kind: kind::TOP_CONTACT,
            z,
            bottom,
            height,
            above: Some(k as u32),
            ..Layer::default()
        };
        if k == 0 {
            return Some((new(s.raft_contact_top, s.raft_interface_top, s.contact_height), None));
        }
        let under = &self.levels[k - 1];
        if s.soluble != 0 {
            let bottom = if k == 1 { s.object_bottom } else { self.levels[k - 2].z };
            return Some((new(l.bottom(), bottom, under.height), None));
        }
        let z = l.bottom() - s.gap_below;
        if z < s.first_height - EPSILON {
            return None;
        }
        let raft = s.raft_layers > 1;
        let lowest = if raft { s.raft_contact_top } else { s.first_height };
        let low = z < lowest + s.least_height;
        let layer = match (low, raft) {
            (true, true) => new(lowest, s.raft_interface_top, s.contact_height),
            (true, false) => new(lowest, 0.0, lowest),
            _ => new(z, z, 0.0),
        };
        let z = layer.z;
        let mut second = None;
        if s.thick_bridges != 0 && l.bridging {
            let thick = l.regions.iter().fold(0.0, |a, r| a + r.thick) / l.regions.len() as f64;
            let mut top = l.z - thick - s.gap_below;
            if top >= lowest {
                if z < lowest + s.least_height {
                    top = lowest;
                }
                if top < z - EPSILON {
                    second =
                        Some(if top == s.first_height { new(top, 0.0, s.first_height) } else { new(top, top, 0.0) });
                }
            }
        }
        Some((layer, second))
    }
    /// `fill_contact_layer`
    fn fill_contact(&self, k: usize, o: &Overhangs, new: &mut Layer) {
        let s = self.set;
        let out = whole32(scale(s.line_spacing as f64)) / 2 + 5;
        let below = OnceLock::new();
        let dense_below = |t: &mut Tools| {
            let of = |t: &mut Tools| {
                t.square(|t| t.open(&self.levels[k - 1].slices.shape, o.width * 0.5, o.width * (0.6 + 0.5)))
            };
            // An empty one is made again, which gives the same.
            below.get_or_init(|| of(t)).clone()
        };
        let sparse = s.grid != 0 && k > 0 && s.soluble == 0;
        // An overhang, what it has to keep away from, and what is held as a whole
        let dense = |t: &mut Tools, over: &Shape, margin: &Shape, contact: &Shape| {
            let below = dense_below(t);
            let d = t.less(over, &below);
            if empty(&d) {
                return Shape::default();
            }
            let wide = t.offset(&d, o.width * 0.1);
            let d = t.less(&wide, margin);
            let d = t.both(&d, contact);
            Pattern::new(&d, margin, s).area(t, out, false)
        };
        with(|t| {
            let m = &o.margin;
            let p = Pattern::new(&o.contact, &m.area, s);
            let contact = p.area(t, -3, true);
            new.area = if sparse { dense(t, &o.overhang, &m.area, &contact) } else { p.area(t, out, true) };
            new.contact = Some(contact);
            if !empty(&o.enforced) && !empty(&m.all) && k > 0 {
                let p = Pattern::new(&o.enforced, &m.all, s);
                let more = if sparse {
                    let contact = p.area(t, -3, true);
                    dense(t, &o.enforced, &m.all, &contact)
                } else {
                    p.area(t, out, true)
                };
                let several = !empty(&new.area);
                join(&mut new.area, &more);
                if several {
                    new.area = t.one(&new.area);
                }
            }
        });
        new.overhang = Some(o.overhang.clone());
        if !empty(&o.enforced) {
            new.enforced = Some(o.enforced.clone());
        }
    }
    /// `top_contact_layers`: what holds each overhang, from below
    fn tops(&self) -> Vec<Layer> {
        let s = self.set;
        let count = if s.some != 0 || s.enforce_layers != 0 { self.levels.len() } else { self.levels.len().min(1) };
        let from = (s.raft_layers == 0) as usize;
        let found = par::map(count.saturating_sub(from), |k| {
            let k = k + from;
            let o = self.overhangs(k);
            if empty(&o.contact) && empty(&o.overhang) {
                return vec![];
            }
            let Some((mut new, second)) = self.new_contacts(k) else { return vec![] };
            self.fill_contact(k, &o, &mut new);
            match second {
                Some(b) => {
                    let b = Layer { z: b.z, bottom: b.bottom, height: b.height, ..new.clone() };
                    vec![new, b]
                }
                None => vec![new],
            }
        });
        self.merged(found.into_iter().flatten().collect())
    }
    /// `merge_contact_layers`: those that are closer to each other than layers can be become one.
    fn merged(&self, layers: Vec<Layer>) -> Vec<Layer> {
        let s = self.set;
        let mut order: Vec<(f64, usize)> = layers.iter().enumerate().map(|(i, l)| (l.z, i)).collect();
        sort(&mut order, |a, b| a.0 < b.0);
        let mut layers: Vec<Option<Layer>> = layers.into_iter().map(Some).collect();
        let mut out: Vec<Layer> = vec![];
        let first = order.iter().take_while(|o| o.0 < s.first_height + s.least_height - EPSILON).count();
        let mut i = 0;
        while i < order.len() {
            let to = if i == 0 && first > 0 {
                first
            } else {
                let most = order[i].0 + s.least_height + EPSILON;
                i + 1 + order[i + 1..].iter().take_while(|o| o.0 < most).count()
            };
            let mut some = order[i..to].iter().filter_map(|o| layers[o.1].take());
            if let Some(mut l) = some.next() {
                with(|t| some.for_each(|o| l.merge(o, t)));
                if i == 0 && first > 0 {
                    (l.z, l.height, l.bottom) = (s.first_height, s.first_height, 0.0);
                }
                out.push(l);
            }
            i = to;
        }
        out
    }

    /// `detect_bottom_contacts`: what stands on tops of a layer. Also what no longer goes down there
    fn bottom(&self, k: usize, tops: &[Layer], next: usize, down: &Shape, areas: &mut [Shape]) -> Option<Layer> {
        let (s, l) = (self.set, &self.levels[k]);
        let mut top = Shape::default();
        l.regions.iter().for_each(|r| join(&mut top, &r.tops));
        if empty(&top) {
            return None;
        }
        with(|t| {
            let touching = t.both(&top, down);
            if empty(&touching) {
                return None;
            }
            let above = &self.levels[k + 1];
            let height = if s.soluble != 0 { above.height } else { s.bottom_height };
            let mut new = Layer {
                kind: kind::BOTTOM_CONTACT,
                height,
                z: if s.soluble != 0 { above.z } else { l.z + height + s.gap_above },
                bottom: l.z,
                below: Some(k as u32),
                bridging: s.soluble == 0 && s.thick_bridges != 0,
                area: t.square(|t| t.offset(&touching, whole32(scale(s.line_width as f64)) as f32)),
                ..Layer::default()
            };
            if s.soluble == 0 {
                for c in &tops[next.saturating_sub(1)..] {
                    if c.z >= new.z + s.least_height + EPSILON {
                        break;
                    }
                    if c.z > new.z - s.least_height - EPSILON {
                        let more = new.z - c.z;
                        new.z = c.z;
                        new.height -= more;
                        break;
                    }
                }
            }
            let wide = t.offset(&touching, NEAR as f32);
            for (a, l) in areas[k + 1..].iter_mut().zip(&self.levels[k + 1..]) {
                if l.z > new.z - EPSILON {
                    break;
                }
                if !empty(a) {
                    *a = t.less(a, &wide);
                }
            }
            Some(new)
        })
    }
    /// `project_support_to_grid`: what there is of a support on a layer, and what goes on below it
    fn project(&self, k: usize, down: &Shape, covered: Option<Shape>) -> [Shape; 2] {
        let s = self.set;
        let (left, without) = with(|t| {
            let without = covered.unwrap_or_else(|| t.offset_islands(&self.levels[k].slices, NEAR as f32));
            (without_sticks(&t.less(down, &without)), without)
        });
        let p = Pattern::new(&left, &without, s);
        let out = whole32(scale(s.line_spacing as f64)) / 2 + 5;
        let mut both = par::map(2, |i| with(|t| p.area(t, if i == 0 { out } else { -3 }, true)));
        let down = both.pop().unwrap_or_default();
        [both.pop().unwrap_or_default(), down]
    }
    /// `bottom_contact_layers_and_layer_support_areas`
    fn bottoms(&mut self, tops: &mut [Layer]) -> (Vec<Layer>, Vec<Shape>) {
        let n = self.levels.len();
        let mut areas = vec![Shape::default(); n];
        let mut out = vec![];
        let (mut down, mut enforced) = (Shape::default(), Shape::default());
        let mut next = tops.len();
        for k in (0..n.saturating_sub(1)).rev() {
            while next > 0 && tops[next - 1].z > self.levels[k].z - EPSILON {
                next -= 1;
                let c = &mut tops[next];
                with(|t| {
                    let mut new = c.contact.as_mut().map(std::mem::take).unwrap_or_default();
                    if let Some(o) = &c.overhang {
                        join(&mut new, &t.offset(o, NEAR as f32));
                    }
                    join(&mut down, &t.one(&new));
                    if let Some(e) = &mut c.enforced {
                        join(&mut enforced, &std::mem::take(e));
                    }
                });
            }
            if empty(&down) && empty(&enforced) {
                continue;
            }
            let (all, all_enforced) = with(|t| (t.one(&down), t.one(&enforced)));
            let on_object = if self.covered.is_empty() { &all } else { &all_enforced };
            if !empty(on_object) {
                out.extend(self.bottom(k, tops, next, on_object, &mut areas));
            }
            let covered = self.covered.get_mut(k).map(std::mem::take);
            let more = !empty(&enforced);
            let mut both = par::map(1 + more as usize, |i| {
                if i == 0 {
                    self.project(k, &all, covered.clone())
                } else {
                    self.project(k, &all_enforced, None)
                }
            })
            .into_iter();
            if let Some([area, rest]) = both.next() {
                (areas[k], down) = (area, rest);
            }
            if let Some([area, rest]) = both.next() {
                enforced = rest;
                if empty(&areas[k]) {
                    areas[k] = area;
                } else if !empty(&area) {
                    areas[k] = with(|t| t.sum(&areas[k], &area));
                }
            }
        }
        out.reverse();
        self.keep_apart(&mut out);
        (out, areas)
    }

    /// `trim_support_layers_by_object`
    fn keep_apart(&self, layers: &mut [Layer]) {
        let s = self.set;
        let gap = nm(s.gap_xy);
        par::change(layers, |_, l| {
            if empty(&l.area) || l.z < s.raft_contact_top + EPSILON {
                return;
            }
            let from = l.print_bottom() - s.gap_above + EPSILON;
            let top = l.z + s.gap_below - EPSILON;
            let mut i = first(self.levels, |o| o.z >= from);
            with(|t| {
                let mut without = Shape::default();
                while i < self.levels.len() && self.levels[i].bottom() <= top {
                    let o = &self.levels[i];
                    join(&mut without, o.apart.get_or_init(|| t.square(|t| t.offset_islands(&o.slices, gap))));
                    i += 1;
                }
                if s.soluble == 0 && s.thick_bridges != 0 {
                    for o in &self.levels[i..] {
                        let mut some = false;
                        for r in &o.regions {
                            if o.z - r.thick > top {
                                break;
                            }
                            some = true;
                            join(&mut without, &t.square(|t| t.offset_islands(&r.bridges, gap)));
                            if r.overhangs {
                                bridging_walls(t, r, gap, &mut without);
                            }
                        }
                        if !some {
                            break;
                        }
                    }
                }
                l.area = t.less(&l.area, &without);
            });
        });
    }

    /// `raft_and_intermediate_support_layers`: layers between those that touch the object, still without areas
    fn between(&self, tops: &mut [Layer], bottoms: &[Layer]) -> Vec<Layer> {
        let s = self.set;
        let mut out: Vec<Layer> = vec![];
        let new =
            |bottom: f64, z: f64, height: f64| Layer { kind: kind::BETWEEN, z, bottom, height, ..Layer::default() };
        // Which it is, a top contact or not, and its height
        let mut all: Vec<(usize, bool, f64)> = tops.iter().enumerate().map(|(i, l)| (i, true, l.extreme())).collect();
        all.extend(bottoms.iter().enumerate().map(|(i, l)| (i, false, l.extreme())));
        sort(&mut all, |a, b| a.2 < b.2 || a.2 == b.2 && a.1 && !b.1);
        let together = s.soluble != 0 && s.together != 0;
        let snap = s.layer_height / 10.0;
        let levels = self.levels;
        let mut at = 0;
        let begin = all.first().is_some_and(|a| (a.2 - s.raft_interface_top).abs() < EPSILON) as usize;
        for i in begin..all.len() {
            let (k, is_top, mut z2) = all[i];
            if (z2 - s.first_height).abs() < EPSILON {
                if out.last().is_none_or(|l| l.z < s.first_height) {
                    out.push(new(0.0, s.first_height, s.first_height));
                }
                continue;
            }
            // The one below may have got its bottom in the meantime.
            let below = (i > begin).then(|| {
                let (k, is_top, z) = all[i - 1];
                if is_top {
                    (is_top, tops[k].extreme(), tops[k].z, tops[k].height)
                } else {
                    (is_top, z, bottoms[k].z, bottoms[k].height)
                }
            });
            let mut z1 = below.map_or(s.raft_interface_top, |b| b.1);
            if z1.abs() < EPSILON {
                z1 = s.first_height;
                out.push(new(0.0, z1, z1));
            }
            let mut dist = z2 - z1;
            if dist == 0.0 {
                continue;
            }
            if together {
                while at < levels.len() && levels[at].z < z1 + EPSILON {
                    at += 1;
                }
                if at == 0 && z1 == s.raft_interface_top {
                    out.push(new(s.raft_interface_top, s.object_bottom, s.object_bottom - s.raft_interface_top));
                }
                while at < levels.len() && levels[at].z < z2 + EPSILON {
                    let l = &levels[at];
                    out.push(new(if at > 0 { levels[at - 1].z } else { l.z - l.height }, l.z, l.height));
                    at += 1;
                }
                continue;
            }
            let count = |dist: f64| (dist / s.most_height).ceil() as usize;
            let mut n = count(dist);
            let mut step = dist / n as f64;
            if let Some((true, bottom, z, height)) = below {
                if z + s.least_height > bottom + step {
                    out.push(new(bottom, z, height));
                    z1 = z;
                    dist = z2 - z1;
                    n = count(dist);
                    if n == 0 {
                        continue;
                    }
                    step = dist / n as f64;
                }
            }
            if s.soluble == 0 && is_top {
                let l = &mut tops[k];
                l.height = step;
                l.bottom = l.z - step;
                z2 = l.bottom;
                n -= 1;
                if n == 0 {
                    continue;
                }
            }
            for i in 0..n {
                let bottom = if i == 0 { z1 } else { out[out.len() - 1].z };
                let mut z = z2;
                if i + 1 < n {
                    z = z1 + (i + 1) as f64 * step;
                    let near = levels.partition_point(|l| l.z < z - snap);
                    if let Some(l) = levels.get(near).filter(|l| l.z <= z + snap) {
                        z = l.z;
                    }
                }
                out.push(new(bottom, z, z - bottom));
            }
        }
        out
    }
    /// `generate_base_layers`: gives these layers what belongs there
    fn fill_between(&self, tops: &[Layer], bottoms: &[Layer], areas: &[Shape], layers: &mut [Layer]) {
        par::change(layers, |_, l| {
            let mut without = Shape::default();
            let above = last(tops, |t| t.bottom <= l.z - EPSILON);
            for t in tops[..above].iter().rev().take_while(|t| t.z >= l.bottom + EPSILON) {
                if l.z <= t.z + EPSILON && l.bottom >= t.bottom - EPSILON {
                    join(&mut without, &t.area);
                }
            }
            let mut area = Shape::default();
            match last(self.levels, |o| o.z <= l.z + EPSILON) {
                0 => {
                    if let (Some(a), Some(o)) = (areas.first(), self.levels.first()) {
                        area = a.clone();
                        for t in tops[above..].iter().take_while(|t| t.z <= o.z + EPSILON) {
                            join(&mut area, &t.area);
                        }
                    }
                }
                k => area = areas[k - 1].clone(),
            }
            let under = last(bottoms, |b| b.print_bottom() <= l.z - EPSILON);
            for b in bottoms[..under].iter().rev().take_while(|b| b.z >= l.print_bottom() + EPSILON) {
                if l.z <= b.z + EPSILON && l.bottom >= b.print_bottom() - EPSILON {
                    join(&mut without, &b.area);
                }
            }
            l.area = if empty(&without) { area } else { with(|t| t.less_safely(&area, &without)) };
            l.kind = kind::BASE;
        });
        self.keep_apart(layers);
    }

    /// What touches overhangs from below, what stands on the object, and what is in between
    pub fn make(&mut self) -> [Vec<Layer>; 3] {
        let mut tops = self.tops();
        if tops.is_empty() {
            return Default::default();
        }
        let (bottoms, areas) = self.bottoms(&mut tops);
        let mut between = self.between(&mut tops, &bottoms);
        self.keep_apart(&mut tops);
        self.fill_between(&tops, &bottoms, &areas, &mut between);
        // `trim_top_contacts_by_bottom_contacts`
        par::change(&mut tops, |_, l| {
            let under = last(&bottoms, |b| b.print_bottom() - EPSILON <= l.bottom);
            for b in bottoms[..under].iter().rev().take_while(|b| l.z < b.z + EPSILON) {
                l.area = with(|t| t.less(&l.area, &b.area));
            }
        });
        [tops, bottoms, between]
    }
}

/// `collect_bridging_perimeter_areas`
fn bridging_walls(t: &mut Tools, r: &Region, gap: f32, out: &mut Shape) {
    for (p, w) in r.walls.iter().zip(&r.wall_width) {
        let by = 0.5 * scale(*w as f64) as f32 + gap;
        if p[0] == p[p.len() - 1] {
            if p.len() < 3 {
                continue;
            }
            let mut p = p[..p.len() - 1].to_vec();
            if crate::clipper::area(&p) < 0.0 {
                p.reverse();
            }
            let mut one = Shape::default();
            one.push(&p);
            t.square(|t| {
                join(out, &t.each_offset(&one, by, true));
                for h in t.each_offset(&one, -by, true).iter() {
                    let at = out.points.len();
                    out.push(h);
                    out.points[at..].reverse();
                }
            });
        } else {
            let mut one = Shape::default();
            one.push(p);
            join(out, &t.thick(&one, by));
        }
    }
}
/// `Line::direction`
fn direction(a: Pt, b: Pt) -> f64 {
    let v = atan2(b.y.wrapping_sub(a.y) as f64, b.x.wrapping_sub(a.x) as f64);
    const PI: f64 = std::f64::consts::PI;
    if (v - PI).abs() < EPSILON {
        0.0
    } else if v < 0.0 {
        v + PI
    } else {
        v
    }
}
fn straight(l: &[Pt]) -> bool {
    let to = direction(l[0], l[l.len() - 1]);
    l.windows(2).all(|w| {
        let off = (direction(w[0], w[1]) - to).abs();
        off < EPSILON || (off - std::f64::consts::PI).abs() < EPSILON
    })
}
/// `expolygons_contain`
pub fn holds(s: &Islands, p: Pt) -> bool {
    s.each().any(|r| point_in(p, s.shape.get(r.start)) != 0 && r.skip(1).all(|h| point_in(p, s.shape.get(h)) != 1))
}
/// `remove_bridges_from_contacts`
pub fn without_bridges(t: &mut Tools, under: &Level, r: &Region, width: f32, area: Shape) -> Shape {
    let wide = t.square(|t| t.offset_islands(&under.slices, r.nozzle));
    let mut held = Shape::default();
    for l in t.cut_open(Op::Difference, &r.all_walls, &wide).iter().filter(|l| straight(l)) {
        let mut l = l.to_vec();
        let n = l.len();
        for (end, next) in [(0, 1), (n - 1, n - 2)] {
            let (x, y) = (l[end].x.wrapping_sub(l[next].x) as f64, l[end].y.wrapping_sub(l[next].y) as f64);
            let far = x * x + y * y;
            let (x, y) = if far > 0.0 { (x / far.sqrt(), y / far.sqrt()) } else { (x, y) };
            let by = width as f64;
            l[end] = Pt::new(l[end].x.wrapping_add(whole32(x * by)), l[end].y.wrapping_add(whole32(y * by)));
        }
        if holds(&under.slices, l[0]) && holds(&under.slices, l[n - 1]) {
            let mut one = Shape::default();
            one.push(&l);
            join(&mut held, &t.thick(&one, r.bridge_width));
        }
    }
    let mut held = t.one(&held);
    for (k, r2) in r.bridges.each().enumerate() {
        if r.directed[k] != 0 {
            r2.for_each(|i| held.push(r.bridges.shape.get(i)));
        }
    }
    let loose = t.thick(&r.loose, nm(1.5));
    let held = t.less(&held, &loose);
    t.less_safely(&area, &held)
}
