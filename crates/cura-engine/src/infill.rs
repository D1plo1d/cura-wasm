//! Fill patterns: CuraEngine's `Infill`, its zigzag connectors and its curved patterns, step for step.

use crate::arachne::Line;
use crate::cross::Cross;
use crate::dump;
use crate::geo::*;
use crate::lightning::Trees;
use crate::memo::{self, Key};
use crate::rand::Rand;
use crate::walls::{self, WallSettings};
use std::f64::consts::PI;

/// What to fill an area with, and how
#[derive(Clone, Debug, Default)]
pub struct Infill<'a> {
    pub kind: &'a str,
    /// Whether the ends of lines are joined along the edge
    pub zigzag: bool,
    /// Whether it is a support
    pub support: bool,
    pub width: C,
    pub distance: C,
    pub overlap: C,
    /// In degrees
    pub angle: f64,
    pub z: C,
    pub shift: C,
    pub simplify: Simplify,
    /// Width taken up by walls around the pattern
    pub walls: C,
    /// Parts that are not wider than this get walls instead of the pattern.
    pub small: C,
    pub origin: Pt,
    pub skip_stitching: bool,
    pub connected_zigzags: bool,
    pub endpieces: bool,
    /// Every so many zigzags the connection is left out, to be easier to break.
    pub skip_zags: usize,
    pub cubes: Option<&'a Cubes>,
    pub cross: Option<&'a Cross>,
    /// How big the pockets of `cross_3d` are where four of its lines meet
    pub pocket: C,
    pub trees: Option<&'a Trees>,
    /// Lines next to each other in place of every one
    pub times: C,
    /// Whether what is made of the connections of lines is left out for now
    pub unconnected: bool,
}

#[derive(Default, Clone, Debug)]
pub struct Filled {
    pub walls: Vec<Vec<Line>>,
    pub polygons: Shape,
    /// Which of them are lines whose ends met, more or less. The gap in those does not count as a side of them.
    pub shut: Vec<bool>,
    pub lines: Vec<Poly>,
    /// What was left for the pattern
    pub inner: Shape,
}

impl Filled {
    /// Adds what another area was filled with
    pub fn add(&mut self, o: Filled) {
        self.walls.extend(o.walls);
        self.polygons.0.extend(o.polygons.0);
        self.shut.extend(o.shut);
        self.lines.extend(o.lines);
    }
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.polygons.is_empty() && self.walls.is_empty()
    }
}

/// `AngleDegrees`
pub fn degrees(a: f64) -> f64 {
    ((a % 360.0) + 360.0) % 360.0
}

/// `PointMatrix`
#[derive(Clone, Copy)]
pub struct Turn([f64; 4]);

impl Turn {
    pub fn new(degrees: f64) -> Turn {
        let a = degrees / 180.0 * PI;
        Turn([a.cos(), -a.sin(), a.sin(), a.cos()])
    }
    #[inline]
    pub fn apply(&self, p: Pt) -> Pt {
        let (x, y) = (p.x as f64, p.y as f64);
        let m = &self.0;
        pt(near(x * m[0] + y * m[1]), near(x * m[2] + y * m[3]))
    }
    #[inline]
    pub fn undo(&self, p: Pt) -> Pt {
        let (x, y) = (p.x as f64, p.y as f64);
        let m = &self.0;
        pt(near(x * m[0] + y * m[2]), near(x * m[1] + y * m[3]))
    }
    pub fn inverse(&self) -> Turn {
        let m = &self.0;
        let d = m[0] * m[3] - m[1] * m[2];
        Turn([m[3] / d, -m[1] / d, -m[2] / d, m[0] / d])
    }
    fn all(&self, l: &[Poly]) -> Vec<Poly> {
        l.iter().map(|p| p.iter().map(|&p| self.apply(p)).collect()).collect()
    }
}

/// `computeScanSegmentIdx`
fn scan_index(x: C, width: C) -> C {
    if x < 0 {
        (x + 1) / width - 1
    } else {
        x / width
    }
}

/// `InfillLineSegment`: an infill line, or a stretch of the edge that joins two
#[derive(Clone, Default)]
struct Segment {
    start: Pt,
    end: Pt,
    /// Where they are after rounding off the corner
    start_to: Pt,
    end_to: Pt,
    start_bend: Option<Pt>,
    end_bend: Option<Pt>,
    /// Outline and side of it
    at: (u32, u32),
    prev: Option<u32>,
    next: Option<u32>,
}

impl Segment {
    fn new(start: Pt, at: (u32, u32), end: Pt) -> Segment {
        Segment { start, end, start_to: start, end_to: end, at, ..Default::default() }
    }
    fn swap(&mut self) {
        std::mem::swap(&mut self.start, &mut self.end);
        std::mem::swap(&mut self.start_to, &mut self.end_to);
        std::mem::swap(&mut self.start_bend, &mut self.end_bend);
        std::mem::swap(&mut self.prev, &mut self.next);
    }
    fn append(&self, out: &mut Poly, start: bool) {
        if start {
            out.push(self.start_to);
        }
        out.extend(self.start_bend);
        out.extend(self.end_bend);
        out.push(self.end_to);
    }
}

/// Lines by which side of which outline they end on
#[derive(Default)]
struct Crossings {
    lines: Vec<Segment>,
    on: Vec<Vec<Vec<u32>>>,
}

impl Infill<'_> {
    /// `connect_lines_`
    fn connects(&self) -> bool {
        let straight = ["lines", "triangles", "grid", "cubic", "tetrahedral", "quarter_cubic", "trihexagon"];
        self.zigzag && straight.contains(&self.kind)
    }

    /// `air`: where nothing is above or below, which keeps small parts there in the pattern. Islands with less than
    /// `least` of lines are left out.
    pub fn generate(&self, outline: &Shape, ws: &WallSettings, air: &Shape, least: C) -> Filled {
        if outline.is_empty() {
            return Filled::default();
        }
        if self.cubes.is_some() || self.cross.is_some() || self.trees.is_some() {
            return self.make(outline, ws, air, least);
        }
        let key = || Key::new(5).num(least as u64).any(&(self, ws)).shape(outline).shape(air);
        memo::once(key, || self.make(outline, ws, air, least))
    }
    fn make(&self, outline: &Shape, ws: &WallSettings, air: &Shape, least: C) -> Filled {
        let mut out = Filled::default();
        // Walls of supports are not smoothed, but their concentric lines are.
        let own = WallSettings { fluid: ws.fluid.filter(|_| !self.support), ..*ws };
        let w = self.width;
        let plain = Simplify { area_deviation: 0, ..self.simplify };
        let mut inner = outline.clone();
        if self.walls > 0 {
            let count = (self.walls as f64 / w as f64).round_ties_even() as C;
            let g = walls::generate(outline, count as usize, 0, 0, &own.uniform(self.walls / count.max(1)));
            (out.walls, inner) = (g.lines, g.inner);
        }
        inner = inner.offset(self.overlap);
        if self.kind != "concentric" && self.small > 0 {
            let too_small = w as f64 / 2.0 / 1000.0;
            let mut small = inner.clone();
            inner = inner.offset(-self.small / 2);
            inner.remove_small(too_small * too_small, true);
            inner = inner.offset(self.small / 2);
            inner = inner.union(air).intersection(&small).simplify(&plain);
            small = small.difference(&inner);
            let parts = small.parts(false);
            small = Shape::new();
            for p in parts {
                if p.offset(-w / 2).offset(w / 2).area() < (w * w * 10) as f64
                    && !inner.intersection(&p.offset(w / 4)).is_empty()
                {
                    inner.push_all(&p);
                } else {
                    small.push_all(&p);
                }
            }
            inner = inner.merged();
            let count = self.small / w + 1;
            out.walls.extend(walls::generate(&small, count as usize, 0, 0, &own.uniform(w)).lines);
        }
        let along = ["gyroid", "honeycomb", "octagon", "cross", "cross_3d"];
        if self.kind == "zigzag"
            || self.connects()
            || (self.zigzag && along.contains(&self.kind))
            || (self.times > 0 && self.times % 2 == 0)
        {
            inner = inner.offset(-w / 2).simplify(&plain);
        }
        let mut made = Filled::default();
        let island_of = Infill { unconnected: self.times > 0 && self.times % 2 == 0, ..self.clone() };
        for island in inner.parts(false) {
            let mut f = island_of.island(&island, ws, &plain);
            if least > 0 {
                let long = f.walls.iter().flatten().map(Line::length).sum::<C>()
                    + f.polygons.iter().zip(&f.shut).map(|(p, &s)| length(p, !s)).sum::<C>()
                    + f.lines.iter().map(|l| length(l, false)).sum::<C>();
                if long < least {
                    continue;
                }
            }
            out.walls.append(&mut f.walls);
            made.polygons.0.append(&mut f.polygons.0);
            made.shut.append(&mut f.shut);
            made.lines.append(&mut f.lines);
        }
        if self.times > 1 {
            self.multiply(&inner, &mut made);
        }
        (out.polygons, out.shut, out.lines, out.inner) = (made.polygons, made.shut, made.lines, inner);
        if dump::on() {
            let (stage, layer) = dump::here("fill");
            out.lines.iter().chain(&out.polygons.0).for_each(|l| dump::text_line(&stage, layer, l));
            dump::text(&format!("{stage} {layer} -\n"));
            dump::lines_here("fillwalls", &out.walls);
        }
        out
    }

    /// `multiplyInfill`: goes around every line instead of along it.
    fn multiply(&self, inner: &Shape, f: &mut Filled) {
        if self.kind == "concentric" {
            f.polygons = f.polygons.even_odd();
        }
        let odd = self.times % 2 == 1;
        let d = if odd { self.width } else { self.width / 2 };
        let around = f.polygons.offset(d).difference(&f.polygons.offset(-d));
        let mut near = offset_lines(&f.lines, d, MITER).union(&around);
        if self.zigzag {
            near = inner.difference(&near);
        }
        let mut all = near.clone();
        for _ in 1..if self.times > 3 { self.times / 2 } else { 1 } {
            near = near.offset(if self.zigzag { -self.width } else { self.width });
            all.push_all(&near);
        }
        if self.zigzag {
            all = all.intersection(inner);
        }
        if !odd {
            *f = Filled::default();
        }
        f.polygons.push_all(&all);
        f.shut.resize(f.polygons.0.len(), false);
        if !self.zigzag {
            let shut = |p: &Poly| p.iter().chain(p.first()).copied().collect();
            let lines: Vec<Poly> = f.polygons.iter().map(shut).collect();
            let (open, closed) = stitch_lines(&inner.keep_lines(&lines), self.width, 10);
            f.lines.extend(open);
            f.shut = vec![true; closed.len()];
            f.polygons = Shape(closed);
        }
    }

    /// `generateForIsland`
    fn island(&self, outline: &Shape, ws: &WallSettings, plain: &Simplify) -> Filled {
        let mut f = Filled::default();
        if outline.is_empty() || self.distance == 0 {
            return f;
        }
        let (d, a) = (self.distance, self.angle);
        let connect = self.connects();
        let mut hits = Crossings::default();
        let mut scan = |d: C, a: f64, s: C| self.scan(outline, d, a, s, false, &mut f.lines, &mut hits);
        match self.kind {
            "grid" => {
                scan(d, a, 0);
                scan(d, degrees(a + 90.0), 0);
            }
            "triangles" => (0..3).for_each(|i| scan(d, degrees(a + 60.0 * i as f64), 0)),
            "trihexagon" => (0..3).for_each(|i| scan(d, degrees(a + 60.0 * i as f64), if i == 2 { d / 2 } else { 0 })),
            "cubic" => {
                let s = (FRAC_1_SQRT_2 * self.z as f64) as C;
                (0..3).for_each(|i| scan(d, degrees(a + 120.0 * i as f64), s));
            }
            "tetrahedral" | "quarter_cubic" => {
                for i in 0..2 {
                    let up = if i == 1 && self.kind == "quarter_cubic" { 0.5 } else { 0.0 };
                    let period = d * 2;
                    let z = self.z as f64 + up * period as f64 * 2.0;
                    let s = (FRAC_1_SQRT_2 * z) as C % period;
                    let s = s.min(period - s).min(period / 2 - self.width / 2).max(self.width / 2);
                    scan(period, degrees(a + 90.0 * i as f64), s);
                    scan(period, degrees(a + 90.0 * i as f64), -s);
                }
            }
            "zigzag" => self.scan(outline, d, a, 0, true, &mut f.lines, &mut hits),
            "concentric" => self.concentric(outline, ws, &mut f.walls),
            "cubicsubdiv" => {
                if let Some(c) = self.cubes {
                    f.lines = outline.offset(self.overlap).cut_lines(&c.lines(self.z), true);
                }
            }
            "gyroid" | "honeycomb" | "octagon" => self.curved(outline, &mut f),
            "cross" | "cross_3d" => self.cross(outline, &mut f),
            "lightning" => {
                if let Some(t) = self.trees.filter(|_| outline.area().abs() >= self.width as f64) {
                    // The original goes on with whatever numbers came last. These are the same every time.
                    f.lines = t.lines(outline, self.width, &mut Rand::new(self.z));
                }
            }
            _ => scan(d, a, 0),
        }
        if connect {
            f.lines = connect_lines(outline, self.width, self.distance, hits);
        }
        // Simplifying forgets that ends met, except for those it does not touch.
        f.shut.resize(f.polygons.0.len(), false);
        let rings =
            f.polygons.iter().zip(&f.shut).filter_map(|(p, &s)| plain.run(p, true).map(|q| (q, s && p.len() == 3)));
        let (rings, shut) = rings.unzip();
        (f.polygons, f.shut) = (Shape(rings), shut);
        let loose = ["cross", "cross_3d", "cubicsubdiv", "gyroid", "honeycomb", "octagon", "zigzag"];
        if !self.skip_stitching && (self.zigzag && !self.unconnected || loose.contains(&self.kind)) {
            let (open, closed) = stitch_lines(&f.lines, self.width, 10);
            f.lines = open;
            f.polygons.0.extend(closed);
            f.shut.resize(f.polygons.0.len(), true);
        }
        f.lines = f.lines.iter().filter_map(|l| plain.run(l, false)).collect();
        f
    }

    /// `generateLinearBasedInfill`: straight lines across the area. With `zigzag`, also the pieces of the edge that
    /// join each line to the next.
    #[allow(clippy::too_many_arguments)]
    fn scan(&self, area: &Shape, d: C, angle: f64, shift: C, zigzag: bool, out: &mut Vec<Poly>, hits: &mut Crossings) {
        if d == 0 || area.is_empty() {
            return;
        }
        let connect = self.connects();
        let t = Turn::new(angle);
        let turned = t.all(&area.0);
        let mut origin = 0;
        if self.origin != pt(0, 0) {
            let a = angle * PI / 180.0;
            origin = (self.origin.x as f64 * a.cos() - self.origin.y as f64 * a.sin()) as C;
        }
        // Both sums are cut to whole numbers one after the other.
        let shift = shift + origin + self.shift;
        let shift = if shift < 0 { d - (-shift) % d } else { shift % d };
        let b = Box2::of(turned.iter().flatten());
        let lowest = scan_index(b.min.x as C - shift, d);
        let count = scan_index(b.max.x as C - shift, d) + 1 - lowest;
        let mut cuts: Vec<Vec<C>> = vec![vec![]; count.max(0) as usize];
        // What crosses each line, for `connectLines`
        let mut crossed: Vec<Vec<(Pt, u32, u32)>> = vec![vec![]; if connect { count as usize + 1 } else { 0 }];
        let mut links =
            Links { t, whole: self.connected_zigzags, endpieces: self.endpieces, skip: self.skip_zags, out };
        if connect {
            hits.on.resize(turned.len(), vec![]);
        }
        for (pi, q) in turned.iter().enumerate() {
            if connect {
                hits.on[pi].resize(q.len(), vec![]);
            }
            let mut z = Trail::default();
            let mut p0 = q[q.len() - 1];
            if zigzag {
                z.vertex(p0);
            }
            for (si, &p1) in q.iter().enumerate() {
                if p1.x != p0.x {
                    let at = |p: Pt| scan_index(p.x as C - shift, d);
                    let mut cross = |i: C| {
                        let x = i * d + shift;
                        let y = p1.y as C + (p0.y as C - p1.y as C) * (x - p1.x as C) / (p0.x as C - p1.x as C);
                        cuts[(i - lowest) as usize].push(y);
                        if zigzag {
                            z.cross(pt(x, y), i, d / 4, &mut links);
                        }
                        if connect {
                            crossed[(i - lowest) as usize].push((pt(x, y), pi as u32, si as u32));
                        }
                    };
                    if p0.x < p1.x {
                        (at(p0) + 1..=at(p1)).for_each(&mut cross);
                    } else {
                        (at(p1) + 1..=at(p0)).rev().for_each(&mut cross);
                    }
                }
                if zigzag {
                    z.vertex(p1);
                }
                p0 = p1;
            }
            if zigzag {
                z.finish(&mut links);
            }
        }
        if connect {
            for l in &mut crossed {
                l.sort_by_key(|c| c.0.y);
                for c in l.chunks_exact(2) {
                    let (a, b) = (t.undo(c[0].0), t.undo(c[1].0));
                    if a == b {
                        continue;
                    }
                    let id = hits.lines.len() as u32;
                    hits.lines.push(Segment::new(a, (c[0].1, c[0].2), b));
                    hits.on[c[0].1 as usize][c[0].2 as usize].push(id);
                    hits.on[c[1].1 as usize][c[1].2 as usize].push(id);
                }
            }
            return;
        }
        if zigzag && self.connected_zigzags && cuts.len() == 1 && cuts[0].len() <= 2 {
            return;
        }
        for (i, c) in cuts.iter_mut().enumerate() {
            let x = (lowest + i as C) * d + shift;
            if x >= b.max.x as C {
                break;
            }
            c.sort_unstable();
            for c in c.chunks_exact(2) {
                if c[1] - c[0] >= self.width / 5 {
                    links.out.push(vec![t.undo(pt(x, c[0])), t.undo(pt(x, c[1]))]);
                }
            }
        }
    }

    /// `generateConcentricInfill`
    fn concentric(&self, area: &Shape, ws: &WallSettings, out: &mut Vec<Vec<Line>>) {
        let w = self.width;
        let ws = ws.uniform(w);
        let mut inner = area.clone();
        loop {
            inner = inner.offset(w - self.distance).simplify(&ws.simplify);
            if inner.area() < (w * w) as f64 {
                return;
            }
            let g = walls::generate(&inner, 1, 0, 0, &ws);
            out.extend(g.lines);
            inner = g.inner;
        }
    }

    /// `AbstractLinesInfill::generateInfill`
    fn curved(&self, area: &Shape, out: &mut Filled) {
        let t = Turn::new(self.angle);
        let turn = self.angle != 0.0;
        let own = if turn { Shape(t.all(&area.0)) } else { area.clone() };
        let raw = match self.kind {
            "honeycomb" => cells(&own.bounds(), self.distance, self.width, 6),
            "octagon" => cells(&own.bounds(), self.distance, self.width, 8),
            _ => gyroid(&own.bounds(), self.distance, self.z),
        };
        let mut lines = vec![];
        let mut ends = vec![];
        for (column, l) in raw.iter().enumerate().filter(|(_, l)| l.len() > 1) {
            for l in own.cut_lines(std::slice::from_ref(l), false) {
                ends.push(([l[0], l[l.len() - 1]], column));
                lines.push(l);
            }
        }
        if self.zigzag && !self.unconnected && !ends.is_empty() {
            lines.extend(zig_zaggify(&ends, &own));
        }
        let (mut open, mut closed) = stitch_lines(&lines, self.width, 10);
        if turn {
            let back = t.inverse();
            open = back.all(&open);
            closed = back.all(&closed);
        }
        out.lines.extend(open);
        out.shut = vec![true; closed.len()];
        out.polygons.0.extend(closed);
    }

    /// `generateCrossInfill`
    fn cross(&self, area: &Shape, out: &mut Filled) {
        let Some(c) = self.cross else { return };
        let mut p = if self.kind == "cross_3d" { c.at_height(self.z, self.width / 2, self.pocket) } else { c.flat() };
        if p.is_empty() {
            return;
        }
        if self.zigzag && !self.unconnected {
            out.polygons = area.intersection(&Shape(vec![p]));
        } else {
            p.push(p[0]);
            let (open, closed) = stitch_lines(&area.keep_lines(&[p]), self.width, 10);
            out.lines = open;
            out.shut = vec![true; closed.len()];
            out.polygons = Shape(closed);
        }
    }
}

use std::f64::consts::FRAC_1_SQRT_2;

/// Where the pieces along the edge go, and which of them are wanted
struct Links<'a> {
    t: Turn,
    whole: bool,
    endpieces: bool,
    skip: usize,
    out: &'a mut Vec<Poly>,
}

impl Links<'_> {
    /// `shouldAddCurrentConnector`
    fn wanted(&self, from: C, to: C) -> bool {
        if from == to {
            return self.endpieces;
        }
        let skip = self.skip as C;
        let skipped = skip > 0 && (if to > from { from } else { from - 1 }) % skip == 0;
        from % 2 == 0 && !skipped
    }
    /// `addZagConnector`
    fn add(&mut self, l: &[Pt], end: bool) {
        if l.len() >= 2 {
            let l = if end && !self.whole { &l[..l.len() - 1] } else { l };
            self.out.push(l.iter().map(|&p| self.t.undo(p)).collect());
        }
    }
}

/// `ZigzagConnectorProcessor`: follows an outline and keeps the stretches between two lines.
#[derive(Default)]
struct Trail {
    first: Vec<Pt>,
    now: Vec<Pt>,
    first_end: C,
    last: C,
    crossed: bool,
}

impl Trail {
    fn vertex(&mut self, p: Pt) {
        if self.crossed { &mut self.now } else { &mut self.first }.push(p);
    }
    fn cross(&mut self, p: Pt, line: C, least: C, out: &mut Links) {
        if !self.crossed {
            self.first.push(p);
            self.first_end = line;
            self.crossed = true;
        } else if out.wanted(self.last, line) {
            let close = |q: &Pt| (q.x as C - p.x as C).abs() < least;
            if self.now.is_empty() || !self.now.iter().all(close) {
                self.now.push(p);
                out.add(&self.now, line == self.last);
            }
        }
        self.now.clear();
        self.now.push(p);
        self.last = line;
    }
    fn finish(mut self, out: &mut Links) {
        let (from, to) = (self.last, self.first_end);
        let end = !self.crossed || from == to;
        if if end { out.endpieces } else { out.wanted(from, to) } {
            self.now.append(&mut self.first);
            out.add(&self.now, end);
        }
    }
}

/// `UnionFind`
struct Groups(Vec<u32>, Vec<u32>);
impl Groups {
    fn find(&mut self, i: u32) -> u32 {
        let mut root = i;
        while self.0[root as usize] != root {
            root = self.0[root as usize];
        }
        let mut i = i;
        while self.0[i as usize] != root {
            i = std::mem::replace(&mut self.0[i as usize], root);
        }
        root
    }
    fn unite(&mut self, a: u32, b: u32) {
        let (a, b) = if self.1[a as usize] < self.1[b as usize] { (b, a) } else { (a, b) };
        self.0[b as usize] = a;
        self.1[a as usize] += self.1[b as usize];
    }
}

/// `pointIsProjectedBeyondLine` == 0
fn beside(p: Pt, a: Pt, b: Pt) -> bool {
    let v = sub(b, a);
    let d = sub(p, a).dot(v);
    d >= 0 && d <= v.len2()
}

/// `connectLines`: joins line ends along the edge, but never into a ring.
fn connect_lines(area: &Shape, width: C, distance: C, mut hits: Crossings) -> Vec<Poly> {
    let mut s = std::mem::take(&mut hits.lines);
    let count = s.len();
    // In the order in which they are met along the outlines
    let mut order = vec![];
    let mut group = vec![u32::MAX; count];
    for &l in hits.on.iter().flatten().flatten() {
        if group[l as usize] == u32::MAX {
            group[l as usize] = order.len() as u32;
            order.push(l);
        }
    }
    let mut groups = Groups((0..order.len() as u32).collect(), vec![1; order.len()]);
    let half2 = distance * distance / 4;
    for (pi, q) in area.iter().enumerate().filter(|(_, q)| !q.is_empty()) {
        // The line whose end is to be joined, and the latest piece from there on
        let mut from: Option<(u32, u32)> = None;
        let mut before = q[q.len() - 1];
        for (vi, &after) in q.iter().enumerate() {
            let here = (pi as u32, vi as u32);
            let on = &mut hits.on[pi][vi];
            on.sort_by_key(|&l| {
                let l = &s[l as usize];
                dist(if l.at == here { l.start } else { l.end }, before)
            });
            for &line in on.iter() {
                let Some((first, last)) = from else {
                    from = Some((line, line));
                    continue;
                };
                let (a, b) = (groups.find(group[line as usize]), groups.find(group[first as usize]));
                if a == b {
                    continue;
                }
                let (l, n) = (last as usize, line as usize);
                let (back, on) = (s[l].at == here, s[n].at == here);
                let mut p = if back { s[l].start } else { s[l].end };
                let mut r = if on { s[n].start } else { s[n].end };
                let joint;
                if p == r {
                    *(if back { &mut s[l].prev } else { &mut s[l].next }) = Some(line);
                    joint = last;
                } else {
                    let corner = line_line(s[l].start, s[l].end, s[n].start, s[n].end).filter(|&x| {
                        dist2(p, r) < half2
                            && beside(x, s[l].start, s[l].end)
                            && beside(x, s[n].start, s[n].end)
                            && dist2(p, x) > 25
                            && dist2(r, x) > 25
                    });
                    if let Some(x) = corner {
                        round_off(width, x, &mut p, &mut r, &mut s, l, n, back, on);
                    }
                    joint = s.len() as u32;
                    let mut new = Segment::new(p, here, r);
                    new.prev = Some(last);
                    new.next = Some(line);
                    s.push(new);
                    *(if back { &mut s[l].prev } else { &mut s[l].next }) = Some(joint);
                }
                *(if on { &mut s[n].prev } else { &mut s[n].next }) = Some(joint);
                groups.unite(a, b);
                from = None;
            }
            if let Some((first, last)) = from {
                let l = last as usize;
                let back = s[l].at == here;
                let p = if back { s[l].start } else { s[l].end };
                from = None;
                if p != after {
                    // On to the corner; what comes next starts at the next side.
                    let id = s.len() as u32;
                    let mut new = Segment::new(p, here, after);
                    new.prev = Some(last);
                    s.push(new);
                    *(if back { &mut s[l].prev } else { &mut s[l].next }) = Some(id);
                    from = Some((first, id));
                }
            }
            before = after;
        }
    }
    let mut done = vec![false; order.len()];
    let mut out = vec![];
    for &line in &order {
        let g = groups.find(group[line as usize]) as usize;
        if std::mem::replace(&mut done[g], true) {
            continue;
        }
        let mut now = line as usize;
        let mut at = s[now].start;
        while let (Some(n), Some(p)) = (s[now].next, s[now].prev) {
            let forth = at == s[now].start;
            at = if forth { s[now].end } else { s[now].start };
            now = if forth { n } else { p } as usize;
        }
        let mut l: Poly = vec![];
        if s[now].prev.is_some() {
            s[now].swap();
        }
        s[now].append(&mut l, true);
        at = s[now].end;
        while let Some(n) = s[now].next {
            now = n as usize;
            if at != s[now].start {
                s[now].swap();
            }
            at = s[now].end;
            s[now].append(&mut l, false);
        }
        out.push(l);
    }
    out
}

/// `resolveIntersection`: where two lines cross just before they meet the edge, both turn away from each other.
#[allow(clippy::too_many_arguments)]
fn round_off(d: C, x: Pt, from: &mut Pt, to: &mut Pt, s: &mut [Segment], a: usize, b: usize, back: bool, on: bool) {
    const LONG: C = 0xFFFF_FFFF;
    let v = |p: Pt| V { x: p.x as C, y: p.y as C };
    let times = |v: V| V { x: v.x * LONG / v.len().max(1), y: v.y * LONG / v.len().max(1) };
    let sum = times(sub(*from, x)) + times(sub(*to, x));
    let bisect = V { x: sum.x / 2, y: sum.y / 2 };
    let off = V { x: d / 2 * -bisect.y / LONG, y: d / 2 * bisect.x / LONG };
    let (q, t) = (v(x) + off, v(x) + -off);
    let (r, u) = (q + bisect, t + bisect);
    let meet = |a: V, b: V, c: Pt, e: Pt| line_line_v(a, b, v(c), v(e)).filter(|&p| beside(p, c, e));
    let forth = |a: Pt, b: Pt, c: V, e: V| line_line_v(v(a), v(b), c, e).filter(|&p| beside(p, a, b));
    let (Some(bend_a), Some(bend_b), Some(end_a), Some(end_b)) = (
        meet(q, r, s[a].start, s[a].end),
        meet(t, u, s[b].start, s[b].end),
        forth(*from, *to, q, r),
        forth(*from, *to, t, u),
    ) else {
        // In the original the lines keep the ends that came out before it was clear that this does not work.
        if let Some(p) = line_line_v(v(*from), v(*to), q, r) {
            *(if back { &mut s[a].start_to } else { &mut s[a].end_to }) = p;
        }
        if let Some(p) = line_line_v(v(*from), v(*to), t, u) {
            *(if on { &mut s[b].start_to } else { &mut s[b].end_to }) = p;
        }
        *(if back { &mut s[a].start_bend } else { &mut s[a].end_bend }) = None;
        *(if on { &mut s[b].start_bend } else { &mut s[b].end_bend }) = None;
        return;
    };
    // The very ends of the lines move along in the original.
    for (i, first, bend, end) in [(a, back, bend_a, end_a), (b, on, bend_b, end_b)] {
        let l = &mut s[i];
        if first {
            (l.start_bend, l.start_to, l.start) = (Some(bend), end, end);
        } else {
            (l.end_bend, l.end_to, l.end) = (Some(bend), end, end);
        }
    }
    (*from, *to) = (end_a, end_b);
}

/// `zigZaggify`: joins the ends of curves along the edge.
fn zig_zaggify(lines: &[([Pt; 2], usize)], area: &Shape) -> Vec<Poly> {
    let mut out = vec![];
    let mut left = lines.len() as i64 * 2;
    let mut joined: Vec<[Option<usize>; 2]> = vec![[None; 2]; lines.len()];
    for q in area.iter() {
        let mut path: Poly = vec![];
        let mut first: Option<usize> = None;
        let mut to_first: Poly = vec![];
        let mut drawing = false;
        let mut start: Option<(usize, usize)> = None;
        let mut now = pt(0, 0);
        for i in 0..q.len() {
            if left <= 0 && !drawing {
                break;
            }
            let (a, b) = (q[i], q[(i + 1) % q.len()]);
            let mut on: Vec<(usize, usize)> = vec![];
            for (c, (ends, _)) in lines.iter().enumerate() {
                for (k, &p) in ends.iter().enumerate() {
                    let (d, past) = dist2_segment_side(p, a, b);
                    if d < 10 && past == 0 {
                        on.push((c, k));
                    }
                }
            }
            if i == 0 || dist2(a, now) > 100 {
                if first.is_none() {
                    to_first.push(a);
                }
                now = a;
                if drawing {
                    path.push(a);
                }
            }
            while !on.is_empty() {
                let mut best = (f64::INFINITY, 0);
                for (k, &(c, e)) in on.iter().enumerate() {
                    let v = sub(lines[c].0[e], now);
                    let d = v.x as f64 * v.x as f64 + v.y as f64 * v.y as f64;
                    if d < best.0 {
                        best = (d, k);
                    }
                }
                let (c, e) = on.remove(best.1);
                now = lines[c].0[e];
                if drawing && path.last().is_some_and(|&p| dist2(now, p) < 100) {
                    path.pop();
                }
                path.push(now);
                if first.is_none() {
                    first = Some(c);
                    to_first.push(now);
                }
                if drawing {
                    let from = start.map(|s| s.0);
                    if Some(c) != from && joined[c][(e + 1) % 2] != from {
                        out.push(std::mem::take(&mut path));
                        drawing = false;
                        joined[c][e] = from;
                        let (sc, se) = start.unwrap();
                        joined[sc][se] = Some(c);
                    } else {
                        path.clear();
                        path.push(now);
                        start = Some((c, e));
                    }
                } else {
                    drawing = true;
                    if start.is_none_or(|s| lines[c].1 != lines[s.0].1) {
                        start = Some((c, e));
                    }
                }
                left -= 1;
            }
        }
        let from = start.map(|s| s.0);
        let apart = |f: &usize| Some(*f) != from && joined[*f][0] != from && joined[*f][1] != from;
        if first.filter(|_| drawing).filter(apart).is_some() {
            path.push(q[0]);
            out.push(path);
            out.push(to_first);
        }
        if left < 1 {
            break;
        }
    }
    out
}

/// `GyroidInfill::generateParallelLines`
fn gyroid(b: &Box2, distance: C, z: C) -> Vec<Poly> {
    let mut pitch = (distance as f64 * 2.41) as C;
    let mut steps = 4;
    let mut step = pitch / steps;
    while step > 500 && steps < 16 {
        steps *= 2;
        step = pitch / steps;
    }
    pitch = step * steps;
    if pitch <= 0 {
        return vec![];
    }
    let rad = |c: C| 2.0 * PI * c as f64 / pitch as f64;
    let (cos_z, sin_z) = (rad(z).cos(), rad(z).sin());
    let (mut odd, mut even) = (vec![], vec![]);
    let (min_x, min_y) = (b.min.x as C / pitch, b.min.y as C / pitch);
    let mut out = vec![];
    if sin_z.abs() <= cos_z.abs() {
        let phase = (if cos_z < 0.0 { PI } else { 0.0 }) + PI;
        for y in (0..pitch).step_by(step as usize) {
            let y = rad(y);
            let (a, b) = (cos_z, (y + phase).sin());
            let h = (a * a + b * b).sqrt();
            let add = |to: &mut Vec<C>, c: f64| {
                let x = (if h != 0.0 { (c / h).asin() + (b / h).asin() } else { 0.0 }) - PI / 2.0;
                to.push((x / PI * pitch as f64) as C);
            };
            add(&mut odd, sin_z * (y + phase).cos());
            add(&mut even, sin_z * (y + phase + PI).cos());
        }
        let mut x = ((min_x as f64 - 2.25) * pitch as f64) as C;
        let mut n = 0;
        while x <= b.max.x as C + pitch / 2 {
            let w = if n % 2 == 1 { &odd } else { &even };
            let mut l = vec![];
            let mut y = ((min_y as f64 - 1.0) * pitch as f64) as C;
            while y <= b.max.y as C + pitch {
                l.extend(w.iter().enumerate().map(|(i, w)| pt(x + w / 2 + pitch, y + i as C * step)));
                y += pitch;
            }
            out.push(l);
            n += 1;
            x += pitch / 2;
        }
    } else {
        let phase = if sin_z < 0.0 { PI } else { 0.0 };
        for x in (0..pitch).step_by(step as usize) {
            let x = rad(x);
            let (a, b) = (sin_z, (x + phase).cos());
            let h = (a * a + b * b).sqrt();
            let add = |to: &mut Vec<C>, c: f64| {
                let y = (if h != 0.0 { (c / h).asin() + (b / h).asin() } else { 0.0 }) + PI / 2.0;
                to.push((y / PI * pitch as f64) as C);
            };
            add(&mut odd, cos_z * (x + phase + PI).sin());
            add(&mut even, cos_z * (x + phase).sin());
        }
        let mut y = ((min_y as f64 - 1.0) * pitch as f64) as C;
        let mut n = 0;
        while y <= b.max.y as C + pitch / 2 {
            let w = if n % 2 == 1 { &odd } else { &even };
            let mut l = vec![];
            let mut x = ((min_x as f64 - 1.0) * pitch as f64) as C;
            while x <= b.max.x as C + pitch {
                l.extend(w.iter().enumerate().map(|(i, w)| pt(x + i as C * step, y + w / 2)));
                x += pitch;
            }
            out.push(l);
            n += 1;
            y += pitch / 2;
        }
    }
    out
}

/// `RegularNGonalInfill`: honeycombs of six or eight sides, drawn as rows of lines that nearly touch
fn cells(b: &Box2, distance: C, width: C, sides: i32) -> Vec<Poly> {
    let radius = distance as f64 / (PI / 6.0).cos();
    let (up, right, rise, gap, dy, w, h);
    if sides == 8 {
        up = ((PI / 8.0).cos() * radius) / 2.0;
        right = up / 2f64.sqrt();
        rise = right;
        gap = near(up / 2.0);
        dy = -(up * 1.5 + right) as C;
        w = (2.0 * up + 2.0 * right) as C;
        h = w;
    } else {
        let (x, y) = (radius * (PI / 6.0).cos(), radius * (PI / 6.0).sin());
        right = x - width as f64;
        rise = right * (PI / 6.0).tan();
        up = radius + (y - rise);
        gap = width / 2;
        dy = -(up * 1.5 + rise) as C;
        w = distance * 2;
        h = (up * 2.0 + rise * 2.0) as C;
    }
    if w <= 0 || h <= 0 {
        return vec![];
    }
    let (straight, side) = (V { x: 0, y: near(up) }, V { x: near(right), y: near(rise) });
    let mirrored = V { x: -side.x, y: side.y };
    let cols = b.min.x as C / w - 1..=b.max.x as C / w + 1;
    let (from, to) = (b.min.y as C / h - 1, b.max.y as C / h + 1);
    let mut out = vec![];
    for c in cols {
        for (dx, first, second) in [(-gap, mirrored, side), (gap, side, mirrored)] {
            let mut p = V { x: dx + c * w, y: dy + from * h };
            let mut l = vec![pt(p.x, p.y)];
            for _ in from..=to {
                for v in [straight, first, straight, second] {
                    p = p + v;
                    l.push(pt(p.x, p.y));
                }
            }
            out.push(l);
        }
    }
    out
}

/// `SubDivCube`: cubes on their tips, cut into smaller ones near the edge of what is to be filled
#[derive(Clone, Debug, Default)]
pub struct Cubes {
    sizes: Vec<CubeSize>,
    root: Option<Cube>,
    turn: [f64; 4],
}
#[derive(Clone, Copy, Debug)]
struct CubeSize {
    side: C,
    height: C,
    square: C,
    max_z: C,
    max_line: C,
}
#[derive(Clone, Debug)]
struct Cube {
    depth: usize,
    at: [C; 3],
    inside: Vec<Cube>,
}

impl Cubes {
    /// `areas`: what is to be filled on each layer. `reach`: how far the machine goes.
    pub fn new(
        areas: &[Shape],
        layer_height: C,
        distance: C,
        radius_add: C,
        angle: f64,
        origin: Pt,
        reach: C,
    ) -> Cubes {
        let mut sizes = vec![];
        let mut side = distance * 2;
        while distance > 0 && side < reach * 2 {
            let s = side as f64;
            sizes.push(CubeSize {
                side,
                height: (3f64.sqrt() * s) as C,
                square: (2f64.sqrt() * s) as C,
                max_z: (0.577_350_269_189_625_8 * s) as C,
                max_line: (0.408_248_290_463_863 * s) as C,
            });
            side *= 2;
        }
        let turn = Turn::new(angle).0;
        let mut c = Cubes { sizes, root: None, turn };
        if c.sizes.is_empty() {
            return c;
        }
        // The cube on its tip, turned
        let (r2, r3, r6, t) = (FRAC_1_SQRT_2, 0.577_350_269_189_625_8, 0.408_248_290_463_863, 0.816_496_580_927_726);
        let tilt = [[-r2, r2, 0.0], [-r6, -r6, t], [r3, r3, r3]];
        let flat = [[turn[0], turn[1], 0.0], [turn[2], turn[3], 0.0], [0.0, 0.0, 1.0]];
        let mut m = [[0.0; 3]; 3];
        for (o, f) in m.iter_mut().zip(&flat) {
            for (k, o) in o.iter_mut().enumerate() {
                *o = f[0] * tilt[0][k] + f[1] * tilt[1][k] + f[2] * tilt[2][k];
            }
        }
        let at = [origin.x as C, origin.y as C, 0];
        let j = Divide { areas, layer_height, radius_add, sizes: &c.sizes, m };
        c.root = Some(j.cube(at, c.sizes.len() - 1));
        c
    }

    /// `generateSubdivisionLines`
    fn lines(&self, z: C) -> Vec<Poly> {
        let mut out: [Vec<(Pt, Pt)>; 3] = Default::default();
        if let Some(r) = &self.root {
            self.collect(r, z, &mut out);
        }
        out.into_iter().flatten().map(|(a, b)| vec![a, b]).collect()
    }

    fn collect(&self, c: &Cube, z: C, out: &mut [Vec<(Pt, Pt)>; 3]) {
        let s = self.sizes[c.depth];
        let dz = (z - c.at[2]).abs();
        if dz > s.height / 2 {
            return;
        }
        if dz < s.max_z {
            let x = (s.square / 2) * (s.max_z - dz) / s.max_z;
            let y = (s.max_line as f64 - (z - (c.at[2] - s.max_z)) as f64 * FRAC_1_SQRT_2) as C;
            let t = Turn(self.turn);
            let (mut a, mut b) = (t.apply(pt(x, y)), t.apply(pt(-x, y)));
            for (i, out) in out.iter_mut().enumerate() {
                let to = |p: Pt| pt(c.at[0] + p.x as C, c.at[1] + p.y as C);
                join(out, to(a), to(b));
                if i < 2 {
                    a = third(a);
                    b = third(b);
                }
            }
        }
        c.inside.iter().for_each(|c| self.collect(c, z, out));
    }
}

/// `rotatePoint120`
fn third(p: Pt) -> Pt {
    const S: f64 = 0.866_025_403_784_438_6;
    let (x, y) = (p.x as f64, p.y as f64);
    pt((-0.5 * x - S * y) as C, (-0.5 * y + S * x) as C)
}

/// `addLineAndCombine`
fn join(group: &mut Vec<(Pt, Pt)>, mut from: Pt, mut to: Pt) {
    let near = |a: Pt, b: Pt| (a.x - b.x).abs() < 10 && (a.y - b.y).abs() < 10;
    let mut i = 0;
    while i < group.len() {
        if near(from, group[i].1) {
            from = group.swap_remove(i).0;
        } else if near(to, group[i].0) {
            to = group.swap_remove(i).1;
        } else {
            i += 1;
        }
    }
    group.push((from, to));
}

struct Divide<'a> {
    areas: &'a [Shape],
    layer_height: C,
    radius_add: C,
    sizes: &'a [CubeSize],
    m: [[f64; 3]; 3],
}

impl Divide<'_> {
    fn cube(&self, at: [C; 3], depth: usize) -> Cube {
        let mut c = Cube { depth, at, inside: vec![] };
        if depth == 0 {
            return c;
        }
        let s = self.sizes[depth];
        let radius = (s.height as f64 / 4.0 + self.radius_add as f64) as C;
        let corners =
            [[1, 1, 1], [-1, 1, 1], [1, -1, 1], [1, 1, -1], [-1, -1, -1], [1, -1, -1], [-1, 1, -1], [-1, -1, 1]];
        for k in corners {
            let v = k.map(|k: C| (k * (s.side / 4)) as f64);
            let mut p = at;
            for (p, m) in p.iter_mut().zip(&self.m) {
                *p += near(v[0] * m[0] + v[1] * m[1] + v[2] * m[2]);
            }
            if self.on_edge(p, radius) {
                c.inside.push(self.cube(p, depth - 1));
            }
        }
        c
    }

    /// `isValidSubdivision`: whether the edge of the area runs through a ball
    fn on_edge(&self, at: [C; 3], radius: C) -> bool {
        let lh = self.layer_height;
        let (mut inside, mut outside) = (false, false);
        let mut d2 = 0;
        let mut l = (at[2] - radius) / lh;
        while l <= (at[2] + radius) / lh {
            let part = (l * lh - at[2]) as f64 / radius as f64;
            let slice = ((radius * radius) as f64 * (1.0 - part * part)) as C;
            let mut there = false;
            if l >= 0 && l < self.areas.len() as C {
                let s = &self.areas[l as usize];
                let p = pt(at[0], at[1]);
                there = true;
                let q = crate::comb::closest(s, p, &|_| 0);
                d2 = q.map_or(p.x as C * p.x as C + p.y as C * p.y as C, |q| dist2(q.at, p));
                if s.inside(p) {
                    inside = true;
                } else {
                    outside = true;
                }
            } else {
                outside = true;
            }
            if (inside && outside) || (there && d2 < slice) {
                return true;
            }
            l += 3;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn density() {
        let s = 40_000;
        let ring = Shape(vec![
            vec![pt(0, 0), pt(s, 0), pt(s, s), pt(0, s)],
            vec![pt(15000, 15000), pt(15000, 25000), pt(25000, 25000), pt(25000, 15000)],
        ]);
        let walls = crate::cfg::Cfg::default().walls(false);
        for (kind, sets) in [
            ("lines", 1),
            ("zigzag", 1),
            ("grid", 2),
            ("triangles", 3),
            ("cubic", 3),
            ("trihexagon", 3),
            ("tetrahedral", 2),
            ("quarter_cubic", 2),
            ("gyroid", 1),
            ("honeycomb", 1),
            ("octagon", 1),
            ("concentric", 1),
        ] {
            for zigzag in [false, true] {
                let p = Infill {
                    kind,
                    width: 400,
                    distance: 2000 * sets,
                    angle: 45.0,
                    z: 1300,
                    zigzag,
                    simplify: Simplify { resolution: 500, deviation: 25, area_deviation: 0 },
                    ..Default::default()
                };
                let f = p.generate(&ring, &walls, &Shape::new(), 0);
                let l: C = f.lines.iter().map(|l| length(l, false)).sum::<C>()
                    + f.polygons.length()
                    + f.walls.iter().flatten().map(Line::length).sum::<C>();
                let density = l as f64 * 400.0 / ring.area();
                assert!(density > 0.13 && density < 0.36, "{kind} {density}");
                for p in f.lines.iter().chain(f.polygons.iter()).flatten() {
                    assert!(ring.offset(30).inside(*p), "{kind} {p:?}");
                }
            }
        }
    }
}
