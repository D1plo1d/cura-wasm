//! Infill in straight lines: PrusaSlicer's `FillRectilinear`. The area is turned so that the lines stand upright, cut into
//! rows, and gone through up and down with links along its edge. Tops and bottoms can be asked to be filled in one direction
//! only, for an even sheen; the order of their parts is then looked for by ants that leave a trail.

use crate::clipper::Pt;
use crate::geo::whole32;
use crate::math::{cos, sin};
use crate::memo::{self, Maker};
use crate::ops::{area, Islands};
use crate::surfaces::with;
use crate::walls::{Shape, Tools};
use boostvoronoi::utils::sort::sort;
use std::collections::HashMap;
use std::sync::Arc;

const NEAR: f64 = 0.0001 / 0.000001;

/// The infill could not be made (`InfillFailedException`), and the place stays empty.
#[derive(Debug)]
pub struct Failed;

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Row {
    /// Which way the lines go, and a point that one of them goes through
    pub angle: f32,
    pub through: Pt,
    pub spacing: f64,
    pub overlap: f64,
    pub density: f32,
    /// Links longer than that are left out; 0: none are.
    pub longest: i32,
    pub adjust: i32,
    pub apart: i32,
    pub one_way: i32,
    /// Lines go where they would for the whole object, and always the same way.
    pub steady: i32,
    pub object: [i32; 4],
}
/// Upright lines of an area that was turned by `turn`, turned on by `back`
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Sweep {
    pub turn: f32,
    pub through: Pt,
    pub back: f64,
    pub margin: i32,
    pub spacing: i32,
    pub shift: i32,
}
#[derive(Default, Debug)]
pub struct Lines {
    pub lines: Shape,
    /// The outlines within which they are
    pub outer: Shape,
    /// Which of those are holes, where that counts
    pub holes: Vec<u8>,
    /// How far apart they are now
    pub spacing: f64,
    pub failed: bool,
}
impl Lines {
    pub fn bytes(&self) -> usize {
        memo::size_of_shape(&self.lines) + memo::size_of_shape(&self.outer) + 16
    }
}

pub fn scale(v: f64) -> f64 {
    v / 0.000001
}
fn round(v: f64) -> i32 {
    whole32(v.round())
}
pub fn turned(p: Pt, c: f64, s: f64) -> Pt {
    let (x, y) = (p.x as f64, p.y as f64);
    Pt::new(round(c * x - s * y), round(c * y + s * x))
}
/// `remove_duplicate_points`
pub fn no_doubles(p: &mut Vec<Pt>) {
    p.dedup();
}
/// Whether `b` is the end of a stick without width
fn is_stick(a: Pt, b: Pt, c: Pt) -> bool {
    let sub = |a: Pt, b: Pt| (a.x.wrapping_sub(b.x), a.y.wrapping_sub(b.y));
    let (v, w) = (sub(b, a), sub(c, b));
    let dir = v.0 as i64 * w.0 as i64 + v.1 as i64 * w.1 as i64;
    if dir > 0 {
        return false;
    }
    let (v, w) = ((v.0 as f64, v.1 as f64), (w.0 as f64, w.1 as f64));
    let (l1, l2) = (v.0 * v.0 + v.1 * v.1, w.0 * w.0 + w.1 * w.1);
    if dir == 0 {
        return l1 == 0.0 || l2 == 0.0;
    }
    let cross = v.0 * w.1 - w.0 * v.1;
    cross * cross / if l1 < l2 { l2 } else { l1 } < 0.0001 * 0.0001
}
/// `remove_sticks`. Says whether any were found, though not of those at the very start.
fn no_sticks(p: &mut Vec<Pt>) -> bool {
    let mut some = false;
    let n = p.len();
    if n > 2 {
        let mut j = 1;
        for i in 1..n - 1 {
            if !is_stick(p[j - 1], p[i], p[i + 1]) {
                p[j] = p[i];
                j += 1;
            }
        }
        if j + 1 < n {
            p[j] = p[n - 1];
            p.truncate(j + 1);
            some = true;
        }
    }
    while p.len() >= 3 && is_stick(p[p.len() - 2], p[p.len() - 1], p[0]) {
        p.pop();
        some = true;
    }
    while p.len() >= 3 && is_stick(p[p.len() - 1], p[0], p[1]) {
        p.remove(0);
    }
    some
}

/// `ExPolygonWithOffset`: the outlines where lines end, and those further in where the links between them go
#[derive(Clone, Debug)]
struct Area {
    outlines: Vec<Vec<Pt>>,
    outer: usize,
    /// Of the area itself: left, top, right and bottom
    bounds: [i32; 4],
}
fn bounds(p: &[Pt]) -> [i32; 4] {
    if p.is_empty() {
        return [0; 4];
    }
    crate::grow::Bounds::of(p).0
}
impl Area {
    fn new(t: &mut Tools, s: &Islands, angle: f32, out: i32, inner: i32) -> (Area, Vec<Pt>) {
        let (c, n) = (cos(angle as f64), sin(angle as f64));
        let mut src: Vec<Vec<Pt>> = s
            .shape
            .iter()
            .map(|p| if angle == 0.0 { p.to_vec() } else { p.iter().map(|p| turned(*p, c, n)).collect() })
            .collect();
        // Where the outline has some, holes are not looked at.
        if !no_sticks(&mut src[0]) {
            let mut holes = src.split_off(1);
            holes.iter_mut().for_each(|h| {
                no_sticks(h);
            });
            holes.retain(|h| h.len() >= 3);
            src.append(&mut holes);
        }
        let mut one = Islands::default();
        src.iter().enumerate().for_each(|(i, p)| one.push(p, (i > 0) as u8));
        let around = if out == 0 { one.shape.clone() } else { t.offset_islands(&one, out as f32) };
        let within = if inner < 0 { t.offset(&around, -(out.wrapping_sub(inner) as f32)) } else { Shape::default() };
        let least = 0.01 * inner as f64 * inner as f64;
        let clean = |s: Shape| {
            let mut all: Vec<Vec<Pt>> = s.iter().filter(|p| area(p).abs() >= least).map(|p| p.to_vec()).collect();
            all.iter_mut().for_each(|p| {
                no_sticks(p);
            });
            all.retain(|p| p.len() >= 3);
            all.iter_mut().for_each(no_doubles);
            all
        };
        let mut outlines = clean(around);
        let outer = outlines.len();
        outlines.extend(clean(within));
        let bounds = bounds(&src[0]);
        (Area { outlines, outer, bounds }, src.swap_remove(0))
    }
    fn outer(&self) -> Shape {
        let mut s = Shape::default();
        self.outlines[..self.outer].iter().for_each(|p| s.push(p));
        s
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    OuterLow,
    OuterHigh,
    InnerLow,
    InnerHigh,
}
use Kind::*;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    Level,
    Up,
    Down,
    Made,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Quality {
    Invalid,
    Valid,
    TooLong,
}
/// Where an outline goes on from a crossing: to one on the next line, or on the same one
#[derive(Clone, Copy, Debug)]
struct Link {
    to: i32,
    way: Way,
    quality: Quality,
}
impl Link {
    /// The number of the other one if it is that way, or -1
    fn that(&self, way: Way) -> i32 {
        if self.way == way {
            self.to
        } else {
            -1
        }
    }
    fn upright(&self) -> bool {
        self.way == Way::Up || self.way == Way::Down
    }
}
const LEFT: usize = 0;
const RIGHT: usize = 1;

/// `SegmentIntersection`: where an outline crosses a line. It is at p / q.
#[derive(Clone, Copy, Debug)]
struct Crossing {
    p: i64,
    q: u32,
    outline: u32,
    /// The point where the edge ends
    edge: u32,
    kind: Kind,
    links: [Link; 2],
    done_up: bool,
    done_right: bool,
}
impl Crossing {
    fn y(&self) -> i32 {
        let half = (self.q >> 1) as i64;
        ((if self.p < 0 { self.p - half } else { self.p + half }) / self.q as i64) as i32
    }
    fn lower(&self, o: &Crossing) -> bool {
        if self.q == o.q || (self.p < 0) != (o.p < 0) {
            return self.p < o.p;
        }
        (self.p as i128 * o.q as i128) < (o.p as i128 * self.q as i128)
    }
    fn inner(&self) -> bool {
        matches!(self.kind, InnerLow | InnerHigh)
    }
    fn low(&self) -> bool {
        matches!(self.kind, InnerLow | OuterLow)
    }
    fn level(&self, side: usize) -> i32 {
        self.links[side].that(Way::Level)
    }
    /// `vertical_up` or `vertical_down` with its quality
    fn along(&self, way: Way) -> (i32, Quality) {
        let l = &self.links[if self.links[LEFT].way == way { LEFT } else { RIGHT }];
        (l.that(way), l.quality)
    }
    fn next(&self, way: Way) -> Option<usize> {
        let (to, quality) = self.along(way);
        (to != -1 && quality == Quality::Valid).then_some(to as usize)
    }
}
struct Line {
    x: i32,
    at: Vec<Crossing>,
}
impl Line {
    fn pt(&self, i: usize) -> Pt {
        Pt::new(self.x, self.at[i].y())
    }
}

/// `slice_region_by_vertical_lines`
fn cut(a: &Area, count: usize, x0: i32, spacing: i32) -> Result<Vec<Line>, Failed> {
    let mut lines: Vec<Line> =
        (0..count as i32).map(|i| Line { x: x0.wrapping_add(i.wrapping_mul(spacing)), at: vec![] }).collect();
    for (outline, c) in a.outlines.iter().enumerate() {
        let n = c.len();
        if n < 2 {
            continue;
        }
        for (edge, &p2) in c.iter().enumerate() {
            let before = if edge == 0 { n - 1 } else { edge - 1 };
            let p1 = c[before];
            let (l, r) = (p1.x.min(p2.x), p1.x.max(p2.x));
            let x = |i: i32| i.wrapping_mul(spacing).wrapping_add(x0);
            let mut il = l.wrapping_sub(x0) / spacing;
            while x(il) < l {
                il += 1;
            }
            let mut ir = r.wrapping_sub(x0).wrapping_add(spacing) / spacing;
            while x(ir) > r {
                ir -= 1;
            }
            for i in il.max(0)..=ir.min(count as i32 - 1) {
                let line = &mut lines[i as usize];
                let x = line.x;
                let side = |a: i32| a.wrapping_sub(x) as i64;
                let (p, q);
                if p1.x == x {
                    // Where an outline only touches the line, it does not cross it.
                    let p0 = c[if before == 0 { n - 1 } else { before - 1 }];
                    if p2.x == x || side(p0.x) * side(p2.x) > 0 {
                        continue;
                    }
                    (p, q) = (p1.y as i64, 1);
                } else if p2.x == x {
                    let p3 = c[if edge + 1 == n { 0 } else { edge + 1 }];
                    if side(p3.x) * side(p1.x) > 0 {
                        continue;
                    }
                    (p, q) = (p2.y as i64, 1);
                } else {
                    let (part, all) = if p2.x > p1.x {
                        (x.wrapping_sub(p1.x), p2.x.wrapping_sub(p1.x))
                    } else {
                        (p1.x.wrapping_sub(x), p1.x.wrapping_sub(p2.x))
                    };
                    q = all as u32;
                    p = part as i64 * p2.y.wrapping_sub(p1.y) as i64 + p1.y as i64 * q as i64;
                }
                let link = Link { to: 0, way: Way::Level, quality: Quality::Valid };
                line.at.push(Crossing {
                    p,
                    q,
                    outline: outline as u32,
                    edge: edge as u32,
                    kind: OuterLow,
                    links: [link; 2],
                    done_up: false,
                    done_right: false,
                });
            }
        }
    }
    for line in &mut lines {
        let at = &mut line.at;
        sort(at, |a, b| a.lower(b));
        let mut j = 0;
        for i in 0..at.len() {
            let c = &a.outlines[at[i].outline as usize];
            let edge = at[i].edge as usize;
            let before = c[if edge == 0 { c.len() - 1 } else { edge - 1 }];
            let low = c[edge].x.wrapping_sub(before.x) > 0;
            at[i].kind = match (((at[i].outline as usize) < a.outer), low) {
                (true, true) => OuterLow,
                (true, false) => OuterHigh,
                (false, true) => InnerLow,
                (false, false) => InnerHigh,
            };
            let this = at[i];
            if j > 0 {
                let last = at[j - 1];
                if this.outline == last.outline && this.q == 1 && last.q == 1 {
                    // The outline goes along the line here, or has a sharp end on it.
                    if this.p == last.p {
                        continue;
                    }
                    if this.kind == last.kind {
                        if !low {
                            at[j - 1] = this;
                        }
                        continue;
                    }
                }
            }
            at[j] = this;
            j += 1;
        }
        at.truncate(j);
        sound(at)?;
    }
    Ok(lines)
}
/// In turns out and in, with all that is further in between them
fn sound(at: &[Crossing]) -> Result<(), Failed> {
    let kind = |i: usize| at.get(i).map(|c| c.kind);
    let need = |yes: bool| if yes { Ok(()) } else { Err(Failed) };
    need(at.len() & 1 == 0)?;
    let mut i = 0;
    while i < at.len() {
        need(kind(i) == Some(OuterLow))?;
        let mut j = i + 1;
        need(matches!(kind(j), Some(InnerLow | OuterHigh)))?;
        while at.get(j).is_some_and(|c| c.inner()) {
            j += 1;
        }
        need(j & 1 == 1 && kind(j) == Some(OuterHigh))?;
        need(i + 1 == j || kind(j - 1) == Some(InnerHigh))?;
        i = j + 1;
    }
    Ok(())
}

/// How many points it is from one edge to another
fn steps(n: usize, a: u32, b: u32, forward: bool) -> i32 {
    let d = if forward { b as i32 - a as i32 } else { a as i32 - b as i32 };
    if d < 0 {
        d + n as i32
    } else {
        d
    }
}
/// `segment_length`: from a point on one edge along the outline to one on another
fn length(p: &[Pt], a: (u32, Pt), b: (u32, Pt)) -> f64 {
    let mut last = a.1;
    let mut sum = 0.0;
    let mut go = |q: Pt| {
        let (x, y) = (last.x.wrapping_sub(q.x) as f64, last.y.wrapping_sub(q.y) as f64);
        sum += (x * x + y * y).sqrt();
        last = q;
    };
    let (i, j) = (a.0 as usize, b.0 as usize);
    if i <= j {
        p[i..j].iter().for_each(|q| go(*q));
    } else {
        p[i..].iter().chain(&p[..j]).for_each(|q| go(*q));
    }
    go(b.1);
    sum
}
/// Appends the points between two edges.
fn along(p: &[Pt], a: u32, b: u32, forward: bool, out: &mut Vec<Pt>) {
    let (i, j) = (a as usize, b as usize);
    match (forward, i.cmp(&j)) {
        (_, std::cmp::Ordering::Equal) => {}
        (true, std::cmp::Ordering::Less) => out.extend(&p[i..j]),
        (true, _) => out.extend(p[i..].iter().chain(&p[..j])),
        (false, std::cmp::Ordering::Greater) => out.extend(p[j..i].iter().rev()),
        (false, _) => out.extend(p[..i].iter().rev().chain(p[j..].iter().rev())),
    }
}

struct Net<'a> {
    a: &'a Area,
    lines: Vec<Line>,
}
impl Net<'_> {
    /// `measure_perimeter_horizontal_segment_length`: from a crossing to one on the next line
    fn level_length(&self, v: usize, i: usize, j: usize) -> f64 {
        let (a, b) = (&self.lines[v], &self.lines[v + 1]);
        let p = &self.a.outlines[a.at[i].outline as usize];
        let (s, e) = ((a.at[i].edge, a.pt(i)), (b.at[j].edge, b.pt(j)));
        if a.at[i].low() {
            length(p, s, e)
        } else {
            length(p, e, s)
        }
    }
    /// `measure_perimeter_segment_on_vertical_line_length`
    fn upright_length(&self, v: usize, i: usize, j: usize, forward: bool) -> f64 {
        let l = &self.lines[v];
        let p = &self.a.outlines[l.at[i].outline as usize];
        let (s, e) = ((l.at[i].edge, l.pt(i)), (l.at[j].edge, l.pt(j)));
        if forward {
            length(p, s, e)
        } else {
            length(p, e, s)
        }
    }
    /// `emit_perimeter_prev_next_segment`
    fn go_level(&self, v: usize, i: usize, j: usize, right: bool, out: &mut Vec<Pt>) {
        let (a, b) = (&self.lines[v], &self.lines[if right { v + 1 } else { v - 1 }]);
        let from = &a.at[i];
        along(&self.a.outlines[from.outline as usize], from.edge, b.at[j].edge, from.low() == right, out);
        out.push(b.pt(j));
    }
    /// `emit_perimeter_segment_on_vertical_line`
    fn go_upright(&self, v: usize, i: usize, j: usize, forward: bool, out: &mut Vec<Pt>) {
        let l = &self.lines[v];
        let from = &l.at[i];
        along(&self.a.outlines[from.outline as usize], from.edge, l.at[j].edge, forward, out);
        out.push(l.pt(j));
    }

    /// `connect_segment_intersections_by_contours`
    fn link(&mut self, apart: bool, longest: i32) {
        for v in 0..self.lines.len() {
            for i in 0..self.lines[v].at.len() {
                let this = self.lines[v].at[i];
                let n = self.a.outlines[this.outline as usize].len();
                let forward = this.low();
                let mut links = this.links;
                for (side, l) in links.iter_mut().enumerate() {
                    let far = |o: &Crossing| {
                        if side == LEFT {
                            steps(n, o.edge, this.edge, forward)
                        } else {
                            steps(n, this.edge, o.edge, forward)
                        }
                    };
                    let mut least = i32::MAX;
                    (l.to, l.way) = (-1, Way::Level);
                    let next = if side == LEFT { v.checked_sub(1) } else { Some(v + 1) };
                    if let Some(next) = next.and_then(|k| self.lines.get(k)) {
                        for (k, o) in next.at.iter().enumerate() {
                            if o.outline == this.outline && o.kind == this.kind {
                                let d = far(o);
                                if d < least {
                                    (l.to, least) = (k as i32, d);
                                }
                            }
                        }
                    }
                    for (k, o) in self.lines[v].at.iter().enumerate() {
                        if k != i && o.outline == this.outline && o.kind != this.kind {
                            let d = far(o);
                            if d < least {
                                (l.to, least) = (k as i32, d);
                                l.way = if k < i { Way::Down } else { Way::Up };
                            }
                        }
                    }
                    if l.way != Way::Level {
                        let k = l.to as usize;
                        if self.lines[v].at[i.min(k) + 1..i.max(k)].iter().any(|c| c.inner()) {
                            l.quality = Quality::Invalid;
                        }
                    }
                }
                let [a, b] = &mut links;
                if a.upright() && b.upright() && (a.to > i as i32) == (b.to > i as i32) {
                    (a.quality, b.quality) = (Quality::Invalid, Quality::Invalid);
                }
                for (side, l) in links.iter_mut().enumerate().filter(|l| l.1.quality == Quality::Valid) {
                    let too_long = apart
                        || longest > 0 && l.to != -1 && {
                            let k = l.to as usize;
                            let long = match (side, l.upright()) {
                                (LEFT, true) => self.upright_length(v, k, i, forward),
                                (LEFT, false) => self.level_length(v - 1, k, i),
                                (_, true) => self.upright_length(v, i, k, forward),
                                (_, false) => self.level_length(v, i, k),
                            };
                            long > longest as f64
                        };
                    if too_long {
                        l.quality = Quality::TooLong;
                    }
                }
                self.lines[v].at[i].links = links;
            }
            // What is invalid is so from both ends.
            let at = &mut self.lines[v].at;
            for i in 0..at.len() {
                for side in [LEFT, RIGHT] {
                    let l = at[i].links[side];
                    if l.upright() && l.quality == Quality::Invalid {
                        at[l.to as usize].links[side].quality = Quality::Invalid;
                    }
                }
            }
        }
    }

    /// `intersection_on_prev_next_vertical_line_valid`: whether one can go on to the line on that side
    fn open(&self, v: usize, i: usize, side: usize) -> bool {
        let this = &self.lines[v].at[i];
        let j = this.level(side);
        if this.links[side].upright() || j == -1 {
            return false;
        }
        let at = &self.lines[if side == RIGHT { v + 1 } else { v - 1 }].at;
        let j = j as usize;
        let other = &at[j];
        !at[if other.low() { j - 1 } else { j + 1 }].inner()
            && this.links[side].quality == Quality::Valid
            && !(if side == RIGHT { this.done_right } else { other.done_right })
            && !(if other.low() { other.done_up } else { at[j - 1].done_up })
    }

    /// `traverse_graph_generate_polylines`
    fn go_through(&mut self, steady: bool) -> Vec<Vec<Pt>> {
        for l in &mut self.lines {
            for i in 1..l.at.len() {
                if l.at[i - 1].kind == OuterLow && l.at[i].kind == OuterHigh {
                    l.at[i - 1].done_up = true;
                }
            }
        }
        let mut out: Vec<Vec<Pt>> = vec![];
        let mut first = 0;
        'lines: loop {
            // The next one that was not gone through. Those before it all were.
            let start = (first..self.lines.len()).find_map(|v| {
                let at = &self.lines[v].at;
                let free = |&i: &usize| match at[i].kind {
                    OuterLow => !at[i].done_up,
                    OuterHigh => !at[i - 1].done_up,
                    _ => false,
                };
                let i = if !steady || v % 2 == 0 { (0..at.len()).find(free) } else { (0..at.len()).rev().find(free) };
                Some((v, i?))
            });
            let Some((mut v, mut i)) = start else { return out };
            first = v;
            let mut line = vec![self.lines[v].pt(i)];
            loop {
                let at = &mut self.lines[v].at;
                let up = at[i].low();
                let mut link = false;
                if up {
                    if at[i].inner() {
                        i -= 1;
                    }
                    loop {
                        at[i].done_up = true;
                        i += 1;
                        if at[i].kind == OuterHigh {
                            break;
                        }
                    }
                    if at[i - 1].inner() {
                        i -= 1;
                        link = true;
                    }
                } else {
                    if at[i].inner() {
                        at[i].done_up = true;
                    }
                    loop {
                        i -= 1;
                        at[i].done_up = true;
                        if at[i].kind == OuterLow {
                            break;
                        }
                    }
                    if at[i + 1].inner() {
                        i += 1;
                        link = true;
                    }
                }
                if link {
                    let this = self.lines[v].at[i];
                    let (left, right) = (this.level(LEFT), this.level(RIGHT));
                    let go_left = self.open(v, i, LEFT) && !steady;
                    let go_right = self.open(v, i, RIGHT);
                    if left != -1 {
                        self.lines[v - 1].at[left as usize].done_right = true;
                    }
                    if right != -1 {
                        self.lines[v].at[i].done_right = true;
                    }
                    if go_left || go_right {
                        let right_now = if go_left && go_right {
                            let before = self.level_length(v - 1, left as usize, i);
                            self.level_length(v, i, right as usize) < before
                        } else {
                            go_right
                        };
                        let to = if right_now { right } else { left } as usize;
                        line.push(self.lines[v].pt(i));
                        self.go_level(v, i, to, right_now, &mut line);
                        v = if right_now { v + 1 } else { v - 1 };
                        i = to;
                        continue;
                    }
                    let (to, quality) = this.along(if this.low() { Way::Down } else { Way::Up });
                    let taken = || self.lines[v].at[if up { to } else { to - 1 } as usize].done_up;
                    if to != -1 && !taken() && quality != Quality::Invalid {
                        let to = to as usize;
                        line.push(self.lines[v].pt(i));
                        if quality == Quality::Valid {
                            let l = &this.links;
                            let forward = if up { l[LEFT].way == Way::Up } else { l[RIGHT].way == Way::Down };
                            self.go_upright(v, i, to, forward, &mut line);
                        } else {
                            out.push(std::mem::replace(&mut line, vec![self.lines[v].pt(to)]));
                        }
                        let at = &mut self.lines[v].at;
                        at[i.min(to)..i.max(to)].iter_mut().for_each(|c| c.done_up = true);
                        at[i].done_right = true;
                        at[if up { i + 1 } else { i - 1 }].done_right = true;
                        i = to;
                        continue;
                    }
                    i = if up { i + 1 } else { i - 1 };
                }
                line.push(self.lines[v].pt(i));
                no_doubles(&mut line);
                if !tiny(&line) {
                    out.push(line);
                }
                continue 'lines;
            }
        }
    }
}
fn close(a: Pt, b: Pt) -> bool {
    (a.x.wrapping_sub(b.x).wrapping_abs() as f64) < NEAR && (a.y.wrapping_sub(b.y).wrapping_abs() as f64) < NEAR
}
fn tiny(p: &[Pt]) -> bool {
    p.len() <= 1 || p.len() == 2 && close(p[0], p[1])
}

/// `pinch_contours_insert_phony_outer_intersections`: parts a line where the area further in is in two pieces there, though
/// the outer one is not.
fn pinch(lines: &mut [Line]) {
    for v in 1..lines.len() {
        let at = &lines[v].at;
        let mut after = vec![];
        let mut i = 1;
        while i + 1 < at.len() {
            if at[i].kind == OuterHigh {
                i += 2;
                continue;
            }
            let high = i + 1;
            i += 2;
            if at[i].kind == InnerLow && at[i].along(Way::Down).0 + 1 != at[high].along(Way::Up).0 {
                after.push(high);
            }
        }
        if after.is_empty() {
            continue;
        }
        let made = |kind, y: i32| {
            let link = Link { to: -1, way: Way::Made, quality: Quality::Invalid };
            let none = u32::MAX;
            Crossing {
                p: y as i64,
                q: 1,
                outline: none,
                edge: none,
                kind,
                links: [link; 2],
                done_up: false,
                done_right: false,
            }
        };
        let mut new = vec![];
        let mut map = vec![];
        let mut after = after.into_iter().peekable();
        for (i, c) in at.iter().enumerate() {
            map.push(new.len() as i32);
            new.push(*c);
            if after.next_if_eq(&i).is_some() {
                let y = c.y().wrapping_add(at[i + 1].y()) / 2;
                new.push(made(OuterHigh, y));
                new.push(made(OuterLow, y));
            }
        }
        for c in &mut new {
            c.links.iter_mut().filter(|l| l.upright()).for_each(|l| l.to = map[l.to as usize]);
        }
        lines[v].at = new;
        let mut fix = |v: usize, side: usize| {
            if let Some(l) = lines.get_mut(v) {
                for c in &mut l.at {
                    let l = &mut c.links[side];
                    if l.way == Way::Level && l.to != -1 {
                        l.to = map[l.to as usize];
                    }
                }
            }
        };
        fix(v - 1, RIGHT);
        fix(v + 1, LEFT);
    }
}

/// Where a run of lines that are linked with each other ends below
fn bottom(at: &[Crossing], mut i: usize) -> usize {
    loop {
        while at[i].kind != InnerLow {
            i -= 1;
        }
        if at[i - 1].kind == InnerHigh {
            i -= 1;
        } else if let Some(k) = at[i].next(Way::Down) {
            i = k;
        } else {
            return i;
        }
    }
}
fn top(at: &[Crossing], mut i: usize) -> usize {
    loop {
        while at[i].kind != InnerHigh {
            i += 1;
        }
        if at[i + 1].kind == InnerLow {
            i += 1;
        } else if let Some(k) = at[i].next(Way::Up) {
            i = k;
        } else {
            return i;
        }
    }
}
/// `end_of_vertical_run`
fn end_of_run(at: &[Crossing], mut i: usize) -> usize {
    loop {
        i += 1;
        while at[i].kind != OuterHigh {
            i += 1;
        }
        if at[i - 1].inner() {
            i -= 1;
        }
        match at[i].next(Way::Up) {
            Some(k) => i = k,
            None => return i,
        }
    }
}
type Run = (usize, usize);
/// The run on the line next to it that has a link with this one
fn overlap(this: &[Crossing], other: &[Crossing], (start, end): Run, side: usize) -> Option<Run> {
    let find = |from: usize, to: usize, up: bool| {
        let mut i = from;
        loop {
            if this[i].inner() {
                let k = this[i].level(side);
                if k != -1 {
                    return Some(k as usize);
                }
                if i == to {
                    return None;
                }
            }
            let (last, next, way) = if up { (InnerHigh, InnerLow, Way::Up) } else { (InnerLow, InnerHigh, Way::Down) };
            let step = if up { i + 1 } else { i.wrapping_sub(1) };
            if this[i].kind != last || this[step].kind == next {
                i = step;
            } else {
                i = this[i].next(way)?;
            }
        }
    };
    let low = bottom(other, find(start, end, true)?);
    Some((low, top(other, find(end, start, false)?)))
}

/// `MonotonicRegion`: runs on lines next to each other that can be filled in one go
#[derive(Clone, Debug)]
struct Part {
    left: (usize, usize, usize),
    right: (usize, usize, usize),
    /// How long the links in it are, the first way round and the other, less what both have
    len: [f32; 2],
    flips: bool,
    before: Vec<usize>,
    after: Vec<usize>,
}
impl Part {
    fn enter(&self, turned: bool) -> usize {
        if turned {
            self.left.2
        } else {
            self.left.1
        }
    }
    fn leave(&self, turned: bool) -> usize {
        if turned == self.flips {
            self.right.1
        } else {
            self.right.2
        }
    }
}
/// `generate_montonous_regions`
fn parts(lines: &mut [Line]) -> Vec<Part> {
    let mut out = vec![];
    for seed in 0..lines.len() {
        let mut i = 1;
        while i + 1 < lines[seed].at.len() {
            let Some(start) = (i..lines[seed].at.len()).find(|&k| lines[seed].at[k].kind == InnerLow) else { break };
            let end = end_of_run(&lines[seed].at, start);
            if !lines[seed].at[start].done_up {
                lines[seed].at[start].done_up = true;
                let mut run = (start, end);
                let mut v = seed;
                while v + 1 < lines.len() {
                    let (a, b) = (&lines[v].at, &lines[v + 1].at);
                    let Some(next) = overlap(a, b, run, RIGHT) else { break };
                    if top(b, next.0) != next.1 || overlap(b, a, next, LEFT) != Some(run) {
                        break;
                    }
                    v += 1;
                    lines[v].at[next.0].done_up = true;
                    run = next;
                }
                out.push(Part {
                    left: (seed, start, end),
                    right: (v, run.0, run.1),
                    len: [0.0; 2],
                    flips: (v - seed) % 2 == 0,
                    before: vec![],
                    after: vec![],
                });
            }
            i = end + 1;
        }
    }
    out
}
impl Net<'_> {
    /// Goes up or down a line from one crossing: calls `run` for each piece and `link` for each link between two. Gives the
    /// last crossing, and the one on the next line where a part goes on.
    fn climb(&self, v: usize, mut i: usize, mut f: impl FnMut(usize, Option<usize>)) -> (usize, i32) {
        let at = &self.lines[v].at;
        let up = at[i].low();
        let mut right = at[i].level(RIGHT);
        loop {
            loop {
                i = if up { i + 1 } else { i - 1 };
                let new = at[i].level(RIGHT);
                if up {
                    right = right.max(new);
                } else if new != -1 {
                    right = new;
                }
                let end = if up {
                    at[i].kind == InnerHigh && at[i + 1].kind == OuterHigh
                } else {
                    at[i].kind == InnerLow && at[i - 1].kind == OuterLow
                };
                if end {
                    break;
                }
            }
            let next = at[i].next(if up { Way::Up } else { Way::Down });
            f(i, next);
            match next {
                Some(k) => i = k,
                None => return (i, right),
            }
        }
    }
    /// Where a part goes on from the last crossing of a line, and whether there is a link to it
    fn across(&self, v: usize, i: usize, right: i32) -> (usize, bool) {
        let this = &self.lines[v].at[i];
        let next = &self.lines[v + 1].at;
        // The run went up if it ended high.
        let to = if right >= 0 {
            if this.low() {
                bottom(next, right as usize)
            } else {
                top(next, right as usize)
            }
        } else {
            // On some pinched outlines none of the crossings it went by has a link to the next line. The original then
            // reads what is in memory in front of the line. Here it goes to where the part does go on.
            let at = &self.lines[v].at;
            let on = overlap(at, next, (bottom(at, i), top(at, i)), RIGHT);
            on.map_or(1, |(low, high)| if this.low() { low } else { high })
        };
        (to, this.level(RIGHT) == to as i32 && this.links[RIGHT].quality == Quality::Valid)
    }
    /// The crossing outside of one that is further in
    fn outside(&self, v: usize, i: usize) -> Pt {
        let l = &self.lines[v];
        l.pt(if l.at[i].low() { i - 1 } else { i + 1 })
    }
    /// `montonous_region_path_length`
    fn part_length(&self, p: &Part, turned: bool) -> f32 {
        let mut i = p.enter(turned);
        let mut sum = 0f32;
        let mut last: Option<Pt> = None;
        for v in p.left.0.. {
            if let Some(a) = last {
                sum += distance(a, self.outside(v, i));
            }
            let (end, right) = self.climb(v, i, |_, _| {});
            if v == p.right.0 {
                break;
            }
            let (to, linked) = self.across(v, end, right);
            last = None;
            if linked {
                sum += 0.5 * self.level_length(v, end, to) as f32;
            } else {
                last = Some(self.outside(v, end));
            }
            i = to;
        }
        sum * 0.000001f32
    }
    /// `connect_monotonic_regions`
    fn neighbours(&self, parts: &mut [Part]) {
        let starts: HashMap<(usize, usize), usize> =
            parts.iter().enumerate().map(|(k, p)| ((p.left.0, p.left.1), k)).collect();
        let ends: HashMap<(usize, usize), usize> =
            parts.iter().enumerate().map(|(k, p)| ((p.right.0, p.right.1), k)).collect();
        for k in 0..parts.len() {
            for side in [LEFT, RIGHT] {
                let (v, low, high) = if side == LEFT { parts[k].left } else { parts[k].right };
                let next = if side == LEFT { v.checked_sub(1) } else { Some(v + 1) };
                let Some((next, l)) = next.and_then(|n| Some((n, self.lines.get(n)?))) else { continue };
                let Some((mut from, to)) = overlap(&self.lines[v].at, &l.at, (low, high), side) else { continue };
                loop {
                    let map = if side == LEFT { &ends } else { &starts };
                    if let Some(&o) = map.get(&(next, from)) {
                        if side == LEFT { &mut parts[o].after } else { &mut parts[o].before }.push(k);
                    }
                    let end = top(&l.at, from);
                    let more = if end == to { None } else { (end..l.at.len()).find(|&i| l.at[i].kind == InnerLow) };
                    match more {
                        Some(i) => from = i,
                        None => break,
                    }
                }
            }
        }
        for p in parts.iter_mut() {
            p.before.sort_unstable();
            p.after.sort_unstable();
        }
        // What is next to the one has the one next to it.
        let add = |list: &mut Vec<usize>, k: usize| {
            let at = list.partition_point(|o| *o < k);
            if list.get(at) != Some(&k) {
                list.insert(at, k);
            }
        };
        for k in 0..parts.len() {
            for i in 0..parts[k].before.len() {
                let o = parts[k].before[i];
                add(&mut parts[o].after, k);
            }
            for i in 0..parts[k].after.len() {
                let o = parts[k].after[i];
                add(&mut parts[o].before, k);
            }
        }
        for p in parts {
            let (a, b) = (self.part_length(p, false), self.part_length(p, true));
            p.len = if a > b { [a - b, 0.0] } else { [0.0, b - a] };
        }
    }
}
fn distance(a: Pt, b: Pt) -> f32 {
    let (x, y) = (a.x as f32 - b.x as f32, a.y as f32 - b.y as f32);
    (x * x + y * y).sqrt()
}

/// `std::mt19937_64`
pub struct Twister {
    state: [u64; 312],
    at: usize,
}
impl Twister {
    pub fn new(seed: u64) -> Twister {
        let mut state = [seed; 312];
        for i in 1..312 {
            let last = state[i - 1];
            state[i] = (last ^ last >> 62).wrapping_mul(6364136223846793005).wrapping_add(i as u64);
        }
        Twister { state, at: 312 }
    }
    pub fn draw(&mut self) -> u64 {
        if self.at == 312 {
            for i in 0..312 {
                let x = (self.state[i] & 0xFFFFFFFF80000000) | (self.state[(i + 1) % 312] & 0x7FFFFFFF);
                self.state[i] = self.state[(i + 156) % 312] ^ (x >> 1) ^ ((x & 1) * 0xB5026F5AA96619E9);
            }
            self.at = 0;
        }
        let mut x = self.state[self.at];
        self.at += 1;
        x ^= (x >> 29) & 0x5555555555555555;
        x ^= (x << 17) & 0x71D67FFFEDA60000;
        x ^= (x << 37) & 0xFFF7EEE000000000;
        x ^ (x >> 43)
    }
    /// `std::uniform_int_distribution` of GCC, from 0 to below `n`
    fn below(&mut self, n: u64) -> usize {
        let mut product = self.draw() as u128 * n as u128;
        if (product as u64) < n {
            let least = n.wrapping_neg() % n;
            while (product as u64) < least {
                product = self.draw() as u128 * n as u128;
            }
        }
        (product >> 64) as usize
    }
}

/// The way from one part to another (`AntPath`)
#[derive(Clone, Copy)]
struct Trail {
    length: f32,
    visible: f32,
    scent: f32,
}
type Step = (usize, bool);
struct Trails<'a> {
    net: &'a Net<'a>,
    parts: &'a [Part],
    all: Vec<Trail>,
}
impl Trails<'_> {
    fn at(&mut self, from: Step, to: Step) -> usize {
        let n = self.parts.len() * 2;
        let k = (from.0 * 2 + from.1 as usize) * n + to.0 * 2 + to.1 as usize;
        if self.all[k].length == -1.0 {
            // Links along the outline are meant to count with their own length, but PrusaSlicer never gets there: it asks
            // whether a part begins on the line after the one where it ends.
            let (a, b) = (&self.parts[from.0], &self.parts[to.0]);
            let p = self.net.lines[a.right.0].pt(a.leave(from.1));
            let q = self.net.lines[b.left.0].pt(b.enter(to.1));
            let v = (q.x.wrapping_sub(p.x) as f32, q.y.wrapping_sub(p.y) as f32);
            let length = (v.0 * v.0 + v.1 * v.1).sqrt() * 0.000001f32;
            self.all[k].length = length;
            self.all[k].visible = 1.0 / (length + 0.0001f32);
        }
        k
    }
    /// To a part, either way round
    fn both(&mut self, from: Step, k: usize) -> [(Step, usize); 2] {
        [false, true].map(|turned| ((k, turned), self.at(from, (k, turned))))
    }
    fn length(&mut self, from: Step, to: Step) -> f32 {
        let k = self.at(from, to);
        self.all[k].length
    }
}
#[derive(Clone, Copy)]
struct Choice {
    to: Step,
    trail: usize,
    chance: f32,
}

/// `chain_monotonic_regions`: in which order to fill the parts, and which way round each. No part comes before one that is
/// left of it.
fn chain(net: &Net, parts: &[Part]) -> Vec<Step> {
    const ROUNDS: usize = 25;
    const ROUNDS_FOR_NOTHING: usize = 8;
    let mut dice = Twister::new(5489);
    // How many of those before a part are to come, and one more. 0: it is done.
    let waiting: Vec<i32> = parts.iter().map(|p| 1 + p.before.len() as i32).collect();
    let ready: Vec<usize> = (0..parts.len()).filter(|&k| parts[k].before.is_empty()).collect();
    let blank = Trail { length: -1.0, visible: -1.0, scent: 0.5 };
    let mut trails = Trails { net, parts, all: vec![blank; parts.len() * parts.len() * 4] };
    let take = |queue: &mut Vec<usize>, k: usize| {
        if let Some(at) = queue.iter().position(|q| *q == k) {
            queue.swap_remove(at);
        }
    };

    // Always to the nearest one, to have a length to start with.
    let scent = {
        let (mut queue, mut waiting) = (ready.clone(), waiting.clone());
        let Some(first) = queue.pop() else { return vec![] };
        let mut here = (first, false);
        waiting[first] -= 1;
        let mut sum = parts[first].len[0];
        while !queue.is_empty() || !parts[here.0].after.is_empty() {
            let mut best: Option<Step> = None;
            let mut most = 0.0;
            let mut look = |k: usize| {
                for (to, t) in trails.both(here, k) {
                    if trails.all[t].visible > most {
                        (best, most) = (Some(to), trails.all[t].visible);
                    }
                }
                best.is_some()
            };
            let after = &parts[here.0].after;
            let near = after.iter().filter(|k| waiting[**k] == 2).fold(false, |_, k| look(*k));
            if !near {
                queue.iter().for_each(|k| {
                    look(*k);
                });
            }
            for &k in after {
                waiting[k] -= 1;
                if waiting[k] == 1 && best.is_none_or(|b| b.0 != k) {
                    queue.push(k);
                }
            }
            let Some(next) = best else { break };
            if !near {
                take(&mut queue, next.0);
            }
            sum += parts[next.0].len[next.1 as usize] + trails.length(here, next);
            here = next;
            waiting[next.0] = 0;
        }
        0.1 / sum
    };
    trails.all.iter_mut().for_each(|t| t.scent = scent);

    let (mut path, mut best): (Vec<Step>, Vec<Step>) = (vec![], vec![]);
    // The trails that a path took
    let (mut taken, mut best_taken): (Vec<usize>, Vec<usize>) = (vec![], vec![]);
    let mut shortest = f32::MAX;
    let mut choices: Vec<Choice> = vec![];
    let mut for_nothing = 0;
    for _ in 0..ROUNDS {
        if for_nothing >= ROUNDS_FOR_NOTHING {
            break;
        }
        let mut better = false;
        for _ in 0..parts.len().min(10) {
            path.clear();
            taken.clear();
            let (mut queue, mut waiting) = (ready.clone(), waiting.clone());
            let first = queue.swap_remove(dice.below(ready.len() as u64));
            let mut here = (first, dice.draw() > u64::MAX / 2);
            path.push(here);
            waiting[first] -= 1;
            while !queue.is_empty() || !parts[here.0].after.is_empty() {
                choices.clear();
                let mut add = |k: usize| {
                    for (to, trail) in trails.both(here, k) {
                        let t = trails.all[trail];
                        choices.push(Choice { to, trail, chance: t.scent * (t.visible * t.visible) });
                    }
                };
                let mut near = false;
                for &k in &parts[here.0].after {
                    waiting[k] -= 1;
                    if waiting[k] == 1 {
                        add(k);
                        near = true;
                    }
                }
                if !near {
                    queue.iter().for_each(|k| add(*k));
                }
                let all = u64::MAX as f32;
                let which = if (dice.draw() as f32 / all) < 0.9 {
                    (1..choices.len()).fold(0, |m, k| if choices[m].chance < choices[k].chance { k } else { m })
                } else {
                    let sum = choices.iter().fold(0f32, |s, c| s + c.chance);
                    let mut left = dice.draw() as f32 * sum / all;
                    let hit = choices.iter().position(|c| {
                        left -= c.chance;
                        left <= 0.0
                    });
                    hit.unwrap_or(choices.len().wrapping_sub(1))
                };
                let Some(&choice) = choices.get(which) else { break };
                if near {
                    for c in &choices {
                        if queue.last() != Some(&c.to.0) && c.to.0 != choice.to.0 {
                            queue.push(c.to.0);
                        }
                    }
                } else {
                    take(&mut queue, choice.to.0);
                }
                taken.push(choice.trail);
                here = choice.to;
                path.push(here);
                waiting[here.0] = 0;
                let t = &mut trails.all[choice.trail];
                t.scent = (1.0 - 0.1) * t.scent + 0.1 * scent;
            }
            let own = |s: &Step| parts[s.0].len[s.1 as usize];
            let last = path[path.len() - 1];
            let length = path.windows(2).fold(own(&last), |l, w| l + own(&w[0]) + trails.length(w[0], w[1]));
            if length < shortest {
                shortest = length;
                std::mem::swap(&mut best, &mut path);
                std::mem::swap(&mut best_taken, &mut taken);
                if length == 0.0 {
                    return best;
                }
                better = true;
            }
        }
        // The last path gets the scent, or the best one before if the last is the best now. That is how the original does it.
        let cost = shortest + 0.0001f32;
        for &t in &taken {
            let t = &mut trails.all[t];
            t.scent = (1.0 - 0.1) * t.scent + 0.1 / cost;
        }
        for_nothing = if better { 0 } else { for_nothing + 1 };
    }
    best
}

impl Net<'_> {
    /// `polylines_from_paths`
    fn trace(&self, parts: &[Part], path: &[Step]) -> Vec<Vec<Pt>> {
        let mut out: Vec<Vec<Pt>> = vec![];
        let mut line: Vec<Pt> = vec![];
        let mut finish = |line: &mut Vec<Pt>| {
            let mut line = std::mem::take(line);
            no_doubles(&mut line);
            if tiny(&line) {
                return;
            }
            if let Some(last) = out.last_mut() {
                let end = last[last.len() - 1];
                if close(line[0], end) {
                    let half = |a: i32, b: i32| a.wrapping_add(b) / 2;
                    let k = last.len() - 1;
                    last[k] = Pt::new(half(end.x, line[0].x), half(end.y, line[0].y));
                    last.extend(&line[1..]);
                    return;
                }
            }
            out.push(line);
        };
        let end_outside = |line: &mut Vec<Pt>, v: usize, i: usize| {
            line.pop();
            line.push(self.outside(v, i));
        };
        for (k, &(part, turned)) in path.iter().enumerate() {
            let p = &parts[part];
            let mut i = p.enter(turned);
            if k > 0 {
                let (before, was_turned) = path[k - 1];
                let (v, from) = (parts[before].right.0, parts[before].leave(was_turned));
                let c = &self.lines[v].at[from];
                if v + 1 == p.left.0 && c.level(RIGHT) == i as i32 && c.links[RIGHT].quality == Quality::Valid {
                    self.go_level(v, from, i, true, &mut line);
                } else {
                    end_outside(&mut line, v, from);
                    finish(&mut line);
                }
            }
            for v in p.left.0.. {
                let l = &self.lines[v];
                line.push(if line.is_empty() { self.outside(v, i) } else { l.pt(i) });
                let up = l.at[i].low();
                let (end, right) = self.climb(v, i, |i, next| {
                    line.push(l.pt(i));
                    if let Some(next) = next {
                        let links = &l.at[i].links;
                        let forward = if up { links[LEFT].way == Way::Up } else { links[RIGHT].way == Way::Down };
                        self.go_upright(v, i, next, forward, &mut line);
                    }
                });
                if v == p.right.0 {
                    break;
                }
                let (to, linked) = self.across(v, end, right);
                if linked {
                    self.go_level(v, end, to, true, &mut line);
                } else {
                    end_outside(&mut line, v, end);
                    finish(&mut line);
                }
                i = to;
            }
        }
        if let Some(&(part, turned)) = path.last() {
            let p = &parts[part];
            end_outside(&mut line, p.right.0, p.leave(turned));
            finish(&mut line);
        }
        out
    }
}

/// `align_to_grid`
fn align(v: i32, spacing: i32, base: i32) -> i32 {
    let v = v.wrapping_sub(base);
    base.wrapping_add((if v < 0 { v.wrapping_sub(spacing).wrapping_add(1) } else { v }) / spacing * spacing)
}
/// `_adjust_solid_spacing`: so that whole lines fill the width
fn adjusted(width: i32, spacing: i32) -> i32 {
    let w = width as f64 - 0.0001;
    let n = whole32(w / spacing as f64);
    let new = if n == 0 { spacing } else { whole32(w / n as f64) };
    if new as f64 / spacing as f64 > 1.2 {
        whole32((spacing as f64 * 1.2 + 0.5).floor())
    } else {
        new
    }
}
fn count(left: i32, right: i32, spacing: i32) -> usize {
    (right.wrapping_sub(left).wrapping_add(spacing).wrapping_sub(1) / spacing).max(0) as usize
}

/// `fill_surface_by_lines` for one island
pub fn fill(s: &Islands, r: &Row) -> Arc<Lines> {
    let key = || {
        let mut k = Maker::new(7);
        k.islands(s);
        k.float(r.angle);
        k.points(&[r.through]);
        k.word(r.spacing.to_bits());
        k.word(r.overlap.to_bits());
        k.float(r.density);
        for v in [r.longest, r.adjust, r.apart, r.one_way, r.steady] {
            k.word(v as u64);
        }
        if r.steady != 0 {
            r.object.iter().for_each(|v| k.word(*v as u64));
        }
        k.done()
    };
    memo::known(key, Lines::bytes, || {
        with(|t| rows(t, s, r)).unwrap_or(Lines { failed: true, spacing: r.spacing, ..Lines::default() })
    })
}
fn rows(t: &mut Tools, s: &Islands, r: &Row) -> Result<Lines, Failed> {
    let mut spacing = whole32(scale(r.spacing) / r.density as f64);
    let out = whole32(scale(r.overlap - (0.5 - 0.45f32 as f64) * r.spacing) as f32 as f64);
    let inner = whole32(scale(r.overlap - 0.5f32 as f64 * r.spacing) as f32 as f64);
    let (a, _) = Area::new(t, s, -r.angle, out, inner);
    let mut done = Lines { spacing: r.spacing, ..Lines::default() };
    if a.outlines.len() == a.outer {
        return Ok(done);
    }
    let [mut left, _, mut right, _] = a.bounds;
    if r.steady != 0 {
        // `extended_object_bounding_box`
        let [l, t, r, b] = r.object;
        let far = |v: i32| whole32(v as f64 * 2f64.sqrt());
        (left, right) = (far(l.min(t)), far(r.max(b)));
    }
    if r.density > 0.9999 && r.adjust != 0 {
        spacing = adjusted(a.bounds[2].wrapping_sub(a.bounds[0]), spacing);
        done.spacing = spacing as f64 * 0.000001;
    } else {
        let turn = -r.angle as f64;
        let to = turned(r.through, cos(turn), sin(turn));
        let x = align(left, spacing, to.x);
        (left, right) = (left.min(x), right.max(x));
    }
    let mut x0 = left;
    if r.density > 0.9999 {
        x0 = x0.wrapping_add(spacing.wrapping_add(whole32(NEAR)) / 2);
    }
    let lines = cut(&a, count(left, right, spacing), x0, spacing)?;
    let mut net = Net { a: &a, lines };
    net.link(r.apart != 0, r.longest);
    let found = if r.one_way != 0 {
        pinch(&mut net.lines);
        let mut parts = parts(&mut net.lines);
        net.neighbours(&mut parts);
        let path = chain(&net, &parts);
        net.trace(&parts, &path)
    } else {
        net.go_through(r.steady != 0)
    };
    let (c, n) = (cos(r.angle as f64), sin(r.angle as f64));
    for mut l in found {
        l.iter_mut().for_each(|p| *p = turned(*p, c, n));
        no_doubles(&mut l);
        done.lines.push(&l);
    }
    Ok(done)
}

/// `make_fill_lines` for several directions, with nothing between the lines. `angle`: turns the area before it grows by `out`.
pub fn hatch(s: &Islands, angle: f32, out: i32, sweeps: &[Sweep]) -> Arc<Lines> {
    let key = || {
        let mut k = Maker::new(8);
        k.islands(s);
        k.float(angle);
        k.word(out as u64);
        for w in sweeps {
            k.float(w.turn);
            k.points(&[w.through]);
            k.word(w.back.to_bits());
            [w.margin, w.spacing, w.shift].iter().for_each(|v| k.word(*v as u64));
        }
        k.done()
    };
    memo::known(key, Lines::bytes, || {
        let (a, src) = with(|t| Area::new(t, s, angle, out, 0));
        let mut done = Lines { outer: a.outer(), ..Lines::default() };
        if a.outlines.is_empty() {
            return done;
        }
        for w in sweeps {
            done.failed |= sweep(&a, &src, w, &mut done.lines).is_err();
        }
        done
    })
}
fn sweep(a: &Area, src: &[Pt], w: &Sweep, to: &mut Shape) -> Result<(), Failed> {
    let mut a = a.clone();
    if w.turn != 0.0 {
        let (c, n) = (cos(w.turn as f64), sin(w.turn as f64));
        a.outlines.iter_mut().flatten().for_each(|p| *p = turned(*p, c, n));
        let src: Vec<Pt> = src.iter().map(|p| turned(*p, c, n)).collect();
        a.bounds = bounds(&src);
    }
    let (left, right) = (a.bounds[0], a.bounds[2]);
    let (least, most) = (left.wrapping_add(w.margin), right.wrapping_sub(w.margin));
    let shift = w.shift % w.spacing;
    let base = w.through.x.wrapping_sub(if shift >= 0 { shift } else { w.spacing.wrapping_add(shift) });
    let x = align(left, w.spacing, base);
    let (left, right) = (left.min(x), right.max(x));
    let (c, n) = (cos(w.back), sin(w.back));
    for l in cut(&a, count(left, right, w.spacing), left, w.spacing)? {
        if l.x < least {
            continue;
        }
        if l.x > most {
            break;
        }
        for i in 1..l.at.len() {
            if l.at[i - 1].kind == OuterLow && l.at[i].kind == OuterHigh {
                let ends = [l.pt(i - 1), l.pt(i)];
                to.push(&if w.back == 0.0 { ends } else { ends.map(|p| turned(p, c, n)) });
            }
        }
    }
    Ok(())
}

/// `sample_grid_pattern`: the points of a grid that are in some islands. `object`: left and right of the grid
pub fn grid(s: &Islands, spacing: i32, left: i32, right: i32) -> Result<Vec<Pt>, Failed> {
    let mut out = vec![];
    for r in s.each() {
        let (a, _) = with(|t| Area::new(t, &s.some(r), 0.0, 0, 0));
        for l in cut(&a, count(left, right, spacing), left, spacing)? {
            for two in l.at.chunks_exact(2) {
                let (from, to) = (two[0].y(), two[1].y());
                let mut y = from - from % spacing - spacing;
                while y < to {
                    if y > from {
                        out.push(Pt::new(l.x, y));
                    }
                    y += spacing;
                }
            }
        }
    }
    Ok(out)
}
