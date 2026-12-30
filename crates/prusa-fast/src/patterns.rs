//! The patterns of sparse infill that are not just straight lines: gyroid, both honeycombs, spirals, Hilbert's curve, zigzag
//! lines and rings. Each is drawn over the whole area and cut off where the area ends, and its pieces are then joined.

use crate::clipper::{Fill, Kind, Op, Pt};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::join::join;
use crate::math::{acos, asin, cos, sin};
use crate::memo::{self, Maker};
use crate::ops::Islands;
use crate::order;
use crate::rows::{scale, turned, Lines};
use crate::surfaces::with;
use crate::walls::{Shape, Tools};
use boostvoronoi::utils::sort::sort;
use std::f64::consts::PI;
use std::sync::Arc;

const NEAR: f64 = 0.0001 / 0.000001;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Pattern {
    /// See `draw`
    pub kind: i32,
    pub angle: f32,
    pub through: Pt,
    /// In millimetres
    pub spacing: f64,
    pub z: f64,
    pub resolution: f64,
    /// How far a loop stays open, in nanometres
    pub open: f64,
    pub density: f32,
    /// How long anchors are, and ways between two lines at most
    pub anchor: f32,
    pub most: f32,
    /// Whether lines may be further apart to fit in
    pub adjust: i32,
    /// Whether this is every other layer
    pub odd: i32,
    pub clockwise: i32,
    /// Around the whole object: left, top, right and bottom
    pub object: [i32; 4],
}
impl Pattern {
    /// `dont_connect`
    fn apart(&self) -> bool {
        self.most < 0.05
    }
    fn width(&self) -> i32 {
        whole32(scale(self.spacing))
    }
}

/// `_fill_surface_single` for an area with its holes
pub fn fill(s: &Islands, p: &Pattern) -> Arc<Lines> {
    let key = || {
        let mut k = Maker::new(10);
        k.islands(s);
        k.points(&[p.through]);
        [p.spacing, p.z, p.resolution, p.open].iter().for_each(|v| k.word(v.to_bits()));
        [p.angle, p.density, p.anchor, p.most].iter().for_each(|v| k.float(*v));
        [p.kind, p.adjust, p.odd, p.clockwise].iter().chain(&p.object).for_each(|v| k.word(*v as u64));
        k.done()
    };
    memo::known(key, Lines::bytes, || {
        let mut p = *p;
        let lines = with(|t| draw(t, s, &mut p));
        Lines { lines, spacing: p.spacing, ..Lines::default() }
    })
}
fn draw(t: &mut Tools, s: &Islands, p: &mut Pattern) -> Shape {
    match p.kind {
        0 => gyroid(t, s, p),
        1 => honeycomb(t, s, p),
        2 => honeycomb3(t, s, p),
        3 => path(t, s, p, true, spiral),
        4 => path(t, s, p, false, hilbert),
        5 => path(t, s, p, true, octagram),
        6 => zigzag(t, s, p),
        _ => rings(t, s, p),
    }
}

fn turn(s: &mut Shape, angle: f64) {
    let (c, n) = (cos(angle), sin(angle));
    s.points.iter_mut().for_each(|p| *p = turned(*p, c, n));
}
fn turn_islands(s: &Islands, angle: f64) -> Islands {
    let mut s = s.clone();
    turn(&mut s.shape, angle);
    s
}
fn shift(s: &mut Shape, by: Pt) {
    s.points.iter_mut().for_each(|p| *p = Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y)));
}
/// `align_to_grid`: the next step to the left of `v`
fn step(v: i32, by: i32) -> i32 {
    (if v < 0 { v.wrapping_sub(by).wrapping_add(1) } else { v }).wrapping_div(by).wrapping_mul(by)
}
/// Moves the left and the top edge to the grid.
fn to_grid([left, top, right, bottom]: [i32; 4], x: i32, y: i32) -> [i32; 4] {
    let (a, b) = (step(left, x), step(top, y));
    [left.min(a), top.min(b), right.max(a), bottom.max(b)]
}
fn size(b: [i32; 4]) -> (i32, i32) {
    (b[2].wrapping_sub(b[0]), b[3].wrapping_sub(b[1]))
}
impl Tools {
    /// `intersection_pl`, `diff_pl`: open lines
    pub fn cut_open(&mut self, op: Op, lines: &Shape, area: &Shape) -> Shape {
        self.clipper.clear();
        lines.iter().for_each(|l| {
            self.clipper.add_path(l, Kind::Subject, false);
        });
        area.iter().for_each(|p| {
            self.clipper.add_path(p, Kind::Clip, true);
        });
        self.clipper.execute_tree(op, Fill::NonZero, Fill::NonZero, &mut self.out);
        Shape::of(&self.out)
    }
}
/// Joins lines, or only puts them in order
fn finish(lines: Shape, s: &Islands, p: &Pattern, only_order: bool) -> Shape {
    if only_order {
        return order::lines(&lines);
    }
    join(&lines, &s.shape, Bounds::of(s.shape.get(0)).0, p.spacing, p.anchor, p.most).lines.clone()
}

/// How high the wave is at `x`
#[derive(Clone, Copy)]
struct Wave {
    sin: f64,
    cos: f64,
    upright: bool,
    flip: bool,
}
impl Wave {
    fn at(&self, x: f64) -> f64 {
        let half = |a: bool| if a { PI } else { 0.0 };
        if self.upright {
            let off = half(self.cos < 0.0) + PI;
            let a = sin(x + off);
            let b = -self.cos;
            let c = self.sin * cos(x + off + half(self.flip));
            let r = (a * a + b * b).sqrt();
            asin(a / r) + asin(c / r) + PI
        } else {
            let off = half(self.sin < 0.0);
            let a = cos(x + off);
            let b = -self.sin;
            let c = self.cos * sin(x + off + half(!self.flip));
            let r = (a * a + b * b).sqrt();
            asin(a / r) + asin(c / r) + 0.5 * PI
        }
    }
    /// `make_one_period`, with more points where it bends
    fn period(&self, width: f64, tolerance: f64) -> Vec<(f64, f64)> {
        let point = |x: f64| (x, self.at(x));
        let limit = if width < 2.0 * PI { width } else { 2.0 * PI };
        let mut p = vec![];
        let mut x = 0.0;
        while x < limit - 0.0001 {
            p.push(point(x));
            x += PI / 2.0;
        }
        p.push(point(limit));
        loop {
            let n = p.len();
            for i in 1..n {
                let (a, b) = (p[i - 1], p[i]);
                let c = point(a.0 + (b.0 - a.0) / 2.0);
                let (v, w) = ((c.0 - a.0, c.1 - a.1), (c.0 - b.0, c.1 - b.1));
                if (v.0 * w.1 - v.1 * w.0).abs() > tolerance * tolerance {
                    p.push(c);
                }
            }
            if p.len() == n {
                return p;
            }
            sort(&mut p, |a, b| a.0 < b.0);
        }
    }
    /// `make_wave`: the same again and again, and a last point where the area ends
    fn draw(&self, period: &[(f64, f64)], (width, height): (f64, f64), off: f64, scale: f64, out: &mut Shape) {
        let mut p = period.to_vec();
        let long = p[p.len() - 1].0;
        if width != long {
            p.pop();
            let n = p.len();
            loop {
                let (x, y) = p[p.len() - n];
                p.push((x + long, y));
                if x + long >= width - 0.0001 {
                    break;
                }
            }
            p.push((width, self.at(width)));
        }
        for (x, y) in p {
            let y = y + off;
            let y = if y < 0.0 {
                0.0
            } else if height < y {
                height
            } else {
                y
            };
            let (x, y) = if self.upright { (y, x) } else { (x, y) };
            out.points.push(Pt::new(whole32(x * scale), whole32(y * scale)));
        }
        out.end();
    }
}
fn gyroid(t: &mut Tools, s: &Islands, p: &Pattern) -> Shape {
    let angle = (p.angle as f64 + (-45f32 * 2.0) as f64 * PI / 360.0) as f32;
    let aslant = (angle.abs() as f64) >= 0.0001;
    let s = if aslant { turn_islands(s, -angle as f64) } else { s.clone() };
    let density = p.density as f64 * 2.44;
    let density = if density > 0.0 { density } else { 0.0 };
    let gap = whole32(scale(p.spacing) / density);
    let grid = whole32((2.0 * PI * gap as f64).round());
    let bounds = to_grid(Bounds::of(s.shape.get(0)).0, grid, grid);
    let (w, h) = size(bounds);
    let (width, height) = ((w / gap) as f64 + 1.0, (h / gap) as f64 + 1.0);

    let factor = scale(p.spacing) / density;
    let half = p.spacing / 2.0;
    let tolerance = if 0.2 < half { 0.2 } else { half } / (factor * 0.000001);
    let z = scale(p.z) / factor;
    let (n, c) = (sin(z), cos(z));
    let upright = n.abs() <= c.abs();
    let (from, to, area) =
        if upright { (-PI, width - PI / 2.0, (height, width)) } else { (0.0, height, (width, height)) };
    let waves = [!upright, upright].map(|flip| Wave { sin: n, cos: c, upright, flip });
    let periods = waves.map(|w| w.period(area.0, tolerance));
    let mut lines = Shape::default();
    let mut y = from;
    let mut k = 0;
    while y < to + 0.0001 {
        // The original takes the end of every wave from the second kind.
        waves[1].draw(&periods[k], area, y, factor, &mut lines);
        y += PI;
        k = 1 - k;
    }
    shift(&mut lines, Pt::new(bounds[0], bounds[1]));
    let mut lines = t.cut_open(Op::Intersection, &lines, &s.shape);
    let least = scale(0.8 * p.spacing);
    let length = |l: &[Pt]| {
        l.windows(2).fold(0.0, |s, p| {
            let (x, y) = (p[1].x.wrapping_sub(p[0].x) as f64, p[1].y.wrapping_sub(p[0].y) as f64);
            s + (x * x + y * y).sqrt()
        })
    };
    let mut long = Shape::default();
    lines.iter().filter(|l| length(l) >= least).for_each(|l| long.push(l));
    if long.ends.is_empty() {
        return long;
    }
    lines = finish(long, &s, p, p.apart());
    if aslant {
        turn(&mut lines, angle as f64);
    }
    lines
}

/// `MultiPoint::rotate` around a point
fn turn_around(p: &mut [Pt], angle: f64, mid: Pt) {
    let (n, c) = (sin(angle), cos(angle));
    for p in p {
        let (x, y) = (p.x.wrapping_sub(mid.x) as f64, p.y.wrapping_sub(mid.y) as f64);
        let round = |v: f64| whole32(v.round());
        *p = Pt::new(round(mid.x as f64 + c * x - n * y), round(mid.y as f64 + c * y + n * x));
    }
}
fn honeycomb(t: &mut Tools, s: &Islands, p: &Pattern) -> Shape {
    let root = 3f64.sqrt();
    let width = p.width();
    let gap = whole32((width as f32 / p.density) as f64);
    let side = whole32(gap as f64 / (root / 2.0));
    let short = whole32(gap as f64 * root / 3.0);
    let off = width / 2;
    let down = whole32(off as f64 * root / 3.0);
    let mid = Pt::new(gap, side);
    let angle = p.angle as f64;

    let [left, top, right, bottom] = Bounds::of(s.shape.get(0)).0;
    let mut corners = [Pt::new(left, top), Pt::new(right, top), Pt::new(right, bottom), Pt::new(left, bottom)];
    turn_around(&mut corners, angle, mid);
    let height = side * 2 + side;
    let [left, top, right, bottom] = to_grid(Bounds::of(&corners).0, gap * 2, height);
    let mut lines = Shape::default();
    let mut x = left;
    while x <= right {
        let from = lines.points.len();
        let mut at = [x + off, x + gap - off];
        for _ in 0..2 {
            lines.points[from..].reverse();
            let mut y = top;
            while y <= bottom {
                let mut to = |x: i32, y: i32| lines.points.push(Pt::new(x, y));
                to(at[1], y + down);
                to(at[0], y + short - down);
                to(at[0], y + short + side + down);
                to(at[1], y + short + side + short - down);
                to(at[1], y + short + side + short + side + down);
                y += short + side + short + side;
            }
            at = [at[1] + gap, at[0] + gap];
            x += gap;
        }
        turn_around(&mut lines.points[from..], -p.angle as f64, mid);
        lines.end();
    }
    let lines = t.cut_open(Op::Intersection, &lines, &s.shape);
    let few = lines.ends.len() <= 1;
    finish(lines, s, p, p.apart() || few)
}

/// Slices of a solid that is made of truncated octahedra
fn honeycomb3(t: &mut Tools, s: &Islands, p: &Pattern) -> Shape {
    let gap = whole32(scale(p.spacing) / p.density as f64);
    let bounds = to_grid(Bounds::of(s.shape.get(0)).0, gap.wrapping_mul(2), gap.wrapping_mul(2));
    let (w, h) = size(bounds);
    let (w, h) = ((w / gap) as f64 + 1.0, (h / gap) as f64 + 1.0);
    let z = whole32(scale(p.z)) as f64 / gap as f64;
    let period = 2f64.sqrt();
    let wave = (z % period - period / 2.0).abs() / period * 4.0 - 1.0;
    let off = wave * 0.5 / 2.0;
    let upright = p.odd == 0;
    let (across, along) = if upright { (w, h) } else { (h, w) };
    // `colinearPoints` for one of the two, and `perpendPoints` for the other
    let straight = |n: usize| -> f64 {
        let off = off.abs();
        match n {
            0 => 0.0 - off,
            _ if n == along as usize * 2 + 1 => along + off,
            _ if n % 2 == 1 => (n / 2) as f64 + off,
            _ => (n / 2) as f64 - off,
        }
    };
    let aside = |n: usize, k: usize| -> f64 {
        let last = along as usize * 2 + 1;
        let side = |v: usize| if v & 1 == 1 { 1.0 } else { -1.0 };
        match n {
            0 => k as f64 - off * side(k),
            _ if n == last => k as f64 - off * side(k + (along as usize).saturating_sub(1)),
            _ => k as f64 + off * side(k + (n - 1) / 2),
        }
    };
    let within = |v: f64, most: f64| {
        if v < 0.0 {
            0.0
        } else if most < v {
            most
        } else {
            v
        }
    };
    let mut lines = Shape::default();
    for k in 0..=across as usize {
        let from = lines.points.len();
        for n in 0..along as usize * 2 + 2 {
            let (a, b) = (aside(n, k), straight(n));
            let (x, y) = if upright { (a, b) } else { (b, a) };
            let to = |v: f64| whole32(v * gap as f64);
            lines.points.push(Pt::new(to(within(x, w)), to(within(y, h))));
        }
        if k & 1 == 1 {
            lines.points[from..].reverse();
        }
        lines.end();
    }
    shift(&mut lines, Pt::new(bounds[0], bounds[1]));
    let lines = t.cut_open(Op::Intersection, &lines, &s.shape);
    let few = lines.ends.len() <= 1;
    finish(lines, s, p, p.apart() || few)
}

/// Takes the points of a long line. What is all outside on one side is left out, if there are bounds.
struct Pen {
    points: Vec<Pt>,
    scale: f64,
    bounds: Option<[i32; 4]>,
    sides: [i32; 2],
}
impl Pen {
    fn to(&mut self, x: f64, y: f64) {
        let place = |v: f64| whole32((v * self.scale + 0.5).floor());
        let p = Pt::new(place(x), place(y));
        if let Some(b) = self.bounds {
            let side =
                (p.x < b[0]) as i32 + (p.x > b[2]) as i32 * 2 + (p.y < b[1]) as i32 * 8 + (p.y > b[3]) as i32 * 4;
            match self.points.len() {
                k @ (0 | 1) => self.sides[k] = side,
                _ => {
                    if self.sides[1] == 0 || self.sides[0] & self.sides[1] & side == 0 {
                        self.sides[0] = self.sides[1];
                    } else {
                        self.points.pop();
                    }
                    self.sides[1] = side;
                }
            }
        }
        self.points.push(p);
    }
}
/// `FillPlanePath`: one line that fills the plane. `draw` gets the bounds in steps.
fn path(t: &mut Tools, s: &Islands, p: &Pattern, centred: bool, draw: impl Fn(&mut Pen, [i32; 4], f64)) -> Shape {
    let angle = p.angle;
    let mut s = turn_islands(s, -angle as f64);
    let align = (p.density as f64) < 0.995;
    let snug = Bounds::of(&s.shape.points).wider(NEAR).0;
    let bounds = if align {
        let [l, t, r, b] = p.object;
        let (c, n) = (cos(-angle as f64), sin(-angle as f64));
        let corners = [(l, t), (r, b), (l, b), (r, t)].map(|(x, y)| turned(Pt::new(x, y), c, n));
        Bounds::of(&corners).0
    } else {
        snug
    };
    let off = if centred {
        Pt::new(bounds[0].wrapping_add(bounds[2]) / 2, bounds[1].wrapping_add(bounds[3]) / 2)
    } else {
        Pt::new(bounds[0], bounds[1])
    };
    let back = Pt::new(off.x.wrapping_neg(), off.y.wrapping_neg());
    shift(&mut s.shape, back);
    let moved = |b: [i32; 4]| {
        [b[0].wrapping_add(back.x), b[1].wrapping_add(back.y), b[2].wrapping_add(back.x), b[3].wrapping_add(back.y)]
    };
    let gap = scale(p.spacing) / p.density as f64;
    let steps = moved(bounds).map(|v| whole32((v as f64 / gap).ceil()));
    let mut pen = Pen { points: vec![], scale: gap, bounds: align.then(|| moved(snug)), sides: [0; 2] };
    draw(&mut pen, steps, scale(p.resolution) / gap);
    if pen.points.len() < 2 {
        return Shape::default();
    }
    let mut line = Shape::default();
    line.push(&pen.points);
    let lines = t.cut_open(Op::Intersection, &line, &s.shape);
    let few = lines.ends.len() <= 1;
    let mut lines = finish(lines, &s, p, p.apart() || p.density as f64 > 0.5 || few);
    shift(&mut lines, off);
    turn(&mut lines, angle as f64);
    lines
}
fn reach(b: [i32; 4]) -> f64 {
    let (x, y) = (b[2] as f64, b[3] as f64);
    (x * x + y * y).sqrt() * 2f64.sqrt() + 1.5
}
/// Archimedean chords
fn spiral(pen: &mut Pen, bounds: [i32; 4], resolution: f64) {
    let (most, b) = (reach(bounds), 1.0 / (2.0 * PI));
    let (mut angle, mut r) = (0.0, 1.0);
    pen.to(0.0, 0.0);
    pen.to(1.0, 0.0);
    while r < most {
        let step = 2.0 * acos(1.0 - resolution / r);
        if step == 0.0 {
            // It would go on for ever.
            break;
        }
        angle += step;
        r = 1.0 + b * angle;
        pen.to(r * cos(angle), r * sin(angle));
    }
}
fn hilbert(pen: &mut Pen, b: [i32; 4], _: f64) {
    const NEXT: [usize; 16] = [4, 0, 0, 12, 0, 4, 4, 8, 12, 8, 8, 4, 8, 12, 12, 0];
    const X: [i32; 16] = [0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 1, 1, 0, 0];
    const Y: [i32; 16] = [0, 0, 1, 1, 0, 1, 1, 0, 1, 1, 0, 0, 1, 0, 0, 1];
    let (w, h) = size(b);
    let mut side = 2usize;
    while side < w.max(h) as usize + 1 {
        side *= 2;
    }
    for n in 0..side * side {
        let digits = (usize::BITS - n.leading_zeros()).div_ceil(2);
        let mut state = if digits & 1 == 1 { 4 } else { 0 };
        let (mut x, mut y) = (0, 0);
        for i in (0..digits).rev() {
            state += n >> (i * 2) & 3;
            x |= X[state] << i;
            y |= Y[state] << i;
            state = NEXT[state];
        }
        pen.to((x + b[0]) as f64, (y + b[1]) as f64);
    }
}
fn octagram(pen: &mut Pen, bounds: [i32; 4], _: f64) {
    let (most, more) = (reach(bounds), 2f64.sqrt());
    let mut r = 0.0;
    pen.to(0.0, 0.0);
    while r < most {
        r += more;
        let a = r / 2f64.sqrt();
        let b = r + a;
        let corners = [(r, 0.0), (b, a), (a, a), (a, b), (0.0, r), (-a, b), (-a, a), (-b, a)];
        corners.into_iter().for_each(|(x, y)| pen.to(x, y));
        let corners = [(-r, 0.0), (-b, -a), (-a, -a), (-a, -b), (0.0, -r), (a, -b), (a, -a), (b + more, -a)];
        corners.into_iter().for_each(|(x, y)| pen.to(x, y));
    }
}

/// `_adjust_solid_spacing`: makes the gap wider so that lines fit into `width`, by a fifth at most.
pub fn fit(width: i32, gap: i32) -> i32 {
    let n = whole32((width as f64 - 0.0001) / gap as f64);
    let new = if n == 0 { gap } else { whole32((width as f64 - 0.0001) / n as f64) };
    if new as f64 / gap as f64 > 1.2 {
        whole32((gap as f64 * 1.2 + 0.5).floor())
    } else {
        new
    }
}
/// `FillLine`: lines that lean to one side and to the other in turn
fn zigzag(t: &mut Tools, s: &Islands, p: &mut Pattern) -> Shape {
    let s = turn_islands(s, -p.angle as f64);
    let width = p.width();
    let mut gap = whole32(width as f64 / p.density as f64);
    let (most, lean) = (gap.wrapping_mul(2), gap.wrapping_sub(width));
    let mut b = Bounds::of(s.shape.get(0)).0;
    if p.density > 0.9999 && p.adjust != 0 {
        gap = fit(size(b).0, gap);
        p.spacing = gap as f64 * 0.000001;
    } else {
        let through = turned(p.through, cos(-p.angle as f64), sin(-p.angle as f64));
        let on = |v: i32, base: i32| base.wrapping_add(step(v.wrapping_sub(base), gap));
        let (x, y) = (on(b[0], through.x), on(b[1], through.y));
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    let last = whole32(b[2] as f64 + NEAR);
    let mut lines = Shape::default();
    for (i, x) in (b[0]..=last).step_by(gap.max(1) as usize).enumerate() {
        let lean = if i & 1 == 1 { lean } else { 0 };
        lines.push(&[Pt::new(x.wrapping_sub(lean), b[1]), Pt::new(x.wrapping_add(lean), b[3])]);
    }
    let around = t.offset_islands(&s, (0.02 / 0.000001) as f32);
    let mut lines = t.cut_open(Op::Intersection, &lines, &around);
    let more = whole32((width as f32 * 0.3 + 0.5).floor() as f64);
    let mut from = 0;
    for end in &lines.ends {
        let (mut a, mut b) = (from, *end as usize - 1);
        if lines.points[a].y > lines.points[b].y {
            std::mem::swap(&mut a, &mut b);
        }
        lines.points[a].y = lines.points[a].y.wrapping_sub(more);
        lines.points[b].y = lines.points[b].y.wrapping_add(more);
        from = *end as usize;
    }
    let mut out = Shape::default();
    if lines.ends.is_empty() {
        return out;
    }
    let wide = t.offset_ex(&s, (width / 2) as f32);
    let wide = wide.each().next().map(|r| wide.some(r)).unwrap_or_default();
    let slack = whole32(10.0 * NEAR);
    let mut now: Vec<Pt> = vec![];
    for l in order::lines(&lines).iter() {
        if let Some(&end) = now.last() {
            let (x, y) = (end.x.wrapping_sub(l[0].x).wrapping_abs(), end.y.wrapping_sub(l[0].y).wrapping_abs());
            let near = x >= gap.wrapping_sub(lean).wrapping_sub(slack)
                && x <= gap.wrapping_add(lean).wrapping_add(slack)
                && y <= most;
            if near {
                let mut way = Shape::default();
                way.push(&[end, l[0]]);
                if t.cut_open(Op::Difference, &way, &wide.shape).ends.is_empty() {
                    now.extend(l);
                    continue;
                }
            }
            out.push(&now);
        }
        now = l.to_vec();
    }
    out.push(&now);
    turn(&mut out, p.angle as f64);
    out
}

/// `FillConcentric`: the outline again and again, each time further in
fn rings(t: &mut Tools, s: &Islands, p: &mut Pattern) -> Shape {
    let width = p.width();
    let mut gap = whole32((width as f32 / p.density) as f64);
    if p.density > 0.9999 && p.adjust != 0 {
        gap = fit(size(Bounds::of(s.shape.get(0)).0).0, gap);
        p.spacing = gap as f64 * 0.000001;
    }
    let half = width / 2;
    let mut all = s.shape.clone();
    let mut last = s.clone();
    while !last.is_empty() {
        last = t.offset2_ex(&last, gap.wrapping_add(half).wrapping_neg() as f32, half as f32);
        last.shape.iter().for_each(|p| all.push(p));
    }
    let mut out = Shape::default();
    let mut end = Pt::new(0, 0);
    for ring in t.outside_in(&all) {
        let near = ring.iter().map(|p| {
            let (x, y) = (p.x.wrapping_sub(end.x) as i64, p.y.wrapping_sub(end.y) as i64);
            x * x + y * y
        });
        let Some((k, _)) = near.enumerate().min_by_key(|(k, d)| (*d, *k)) else { continue };
        let mut l = ring[k..].to_vec();
        l.extend(&ring[..=k]);
        end = ring[k];
        crate::join::shorter(&mut l, p.open);
        if l.len() < 2 {
            continue;
        }
        if p.clockwise != 0 {
            l.reverse();
        }
        out.push(&l);
    }
    out
}
impl Tools {
    /// `union_pt_chained_outside_in`: each outline before those in it, all counter-clockwise
    fn outside_in(&mut self, s: &Shape) -> Vec<Vec<Pt>> {
        self.clipper.clear();
        for p in s.iter() {
            self.clipper.add_path(p, Kind::Subject, true);
        }
        self.clipper.execute_tree(Op::Union, Fill::EvenOdd, Fill::EvenOdd, &mut self.out);
        let heads = &self.out.heads;
        let mut inside: Vec<Vec<usize>> = vec![vec![]; heads.len() + 1];
        heads.iter().enumerate().for_each(|(i, h)| inside[(h.parent + 1) as usize].push(i));
        let mut paths: Vec<Vec<Pt>> = self.out.iter().map(|(_, p)| p.to_vec()).collect();
        let sorted = |all: &[usize], paths: &[Vec<Pt>], hole: bool, todo: &mut Vec<(usize, bool)>| {
            let first: Vec<Pt> = all.iter().map(|k| paths[*k][0]).collect();
            todo.extend(order::points(&first, None).into_iter().rev().map(|k| (all[k as usize], hole)));
        };
        let mut todo = vec![];
        sorted(&inside[0], &paths, false, &mut todo);
        let mut out = vec![];
        while let Some((k, hole)) = todo.pop() {
            sorted(&inside[k + 1], &paths, !hole, &mut todo);
            let mut p = std::mem::take(&mut paths[k]);
            if hole {
                p.reverse();
            }
            out.push(p);
        }
        out
    }
}
