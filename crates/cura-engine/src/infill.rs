//! Fill patterns: CuraEngine's `Infill` and its helpers.

use crate::arachne::Line;
use crate::geo::*;
use crate::walls::{self, WallSettings};

/// What to fill an area with.
#[derive(Clone, Debug)]
pub struct Pattern<'a> {
    pub kind: &'a str,
    pub line_width: C,
    pub distance: C,
    pub angle: f64,
    /// Moves every line sideways
    pub shift: C,
    pub z: C,
    pub origin: Pt,
    /// Joins the ends of the lines along the edge of the area
    pub connect: bool,
    pub simplify: Simplify,
}

#[derive(Default, Clone, Debug)]
pub struct Fill {
    pub lines: Vec<Poly>,
    pub loops: Vec<Poly>,
    pub walls: Vec<Vec<Line>>,
}

impl Fill {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.loops.is_empty() && self.walls.iter().all(Vec::is_empty)
    }
}

/// Where an infill line meets the edge of the area.
#[derive(Clone, Copy)]
struct Hit {
    /// Which side of which outline, and how far along it
    poly: u32,
    side: u32,
    at: C,
    /// The line, and which end of it
    line: u32,
    end: u8,
}

struct Turn {
    cos: f64,
    sin: f64,
}

impl Turn {
    fn new(degrees: f64) -> Turn {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Turn { cos, sin }
    }
    #[inline]
    fn apply(&self, p: Pt) -> Pt {
        let (x, y) = (p.x as f64, p.y as f64);
        Pt { x: (x * self.cos - y * self.sin) as i32, y: (x * self.sin + y * self.cos) as i32 }
    }
    #[inline]
    fn undo(&self, x: C, y: C) -> Pt {
        let (x, y) = (x as f64, y as f64);
        Pt { x: (x * self.cos + y * self.sin) as i32, y: (-x * self.sin + y * self.cos) as i32 }
    }
}

pub fn generate(area: &Shape, p: &Pattern, walls: &WallSettings) -> Fill {
    let mut out = Fill::default();
    if area.is_empty() || p.distance <= 0 {
        return out;
    }
    if p.kind == "concentric" {
        concentric(area, p, walls, &mut out);
        return out;
    }
    let zigzag = p.kind == "zigzag";
    let inner;
    let mut area = area;
    if zigzag || p.connect {
        // The connections run along the edge, so make room for half a line.
        inner = area.offset(-p.line_width / 2).simplify(&p.simplify);
        area = &inner;
    }
    if zigzag {
        for island in area.parts(true) {
            scan(&island, p, p.distance, p.angle, 0, true, &mut out.lines, &mut vec![]);
        }
        out.lines = stitch(std::mem::take(&mut out.lines), p.line_width, &mut out.loops);
        thin(&mut out, p);
        return out;
    }
    let mut hits = vec![];
    let l = &mut out.lines;
    let mut lines = |d: C, a: f64, s: C| scan(area, p, d, a, s, false, l, &mut hits);
    let (d, a) = (p.distance, p.angle);
    let mut curved = false;
    match p.kind {
        "grid" => {
            lines(d, a, 0);
            lines(d, a + 90.0, 0);
        }
        "triangles" => (0..3).for_each(|i| lines(d, a + 60.0 * i as f64, 0)),
        "trihexagon" => (0..3).for_each(|i| lines(d, a + 60.0 * i as f64, if i == 2 { d / 2 } else { 0 })),
        "cubic" | "cubicsubdiv" => {
            let s = (p.z as f64 * std::f64::consts::FRAC_1_SQRT_2) as C;
            (0..3).for_each(|i| lines(d, a + 120.0 * i as f64, s));
        }
        "tetrahedral" | "quarter_cubic" => {
            for i in 0..2 {
                let off = if i == 1 && p.kind == "quarter_cubic" { 0.5 } else { 0.0 };
                let period = d * 2;
                let z = p.z as f64 + off * period as f64 * 2.0;
                let s = (z * std::f64::consts::FRAC_1_SQRT_2) as C % period;
                let s = s.min(period - s).min(period / 2 - p.line_width / 2).max(p.line_width / 2);
                lines(period, a + 90.0 * i as f64, s);
                lines(period, a + 90.0 * i as f64, -s);
            }
        }
        "gyroid" | "honeycomb" | "octagon" | "lightning" | "cross" | "cross_3d" => {
            curved = true;
            let t = Turn::new(a);
            let turned = Shape(area.0.iter().map(|q| q.iter().map(|&q| t.apply(q)).collect()).collect());
            let raw = match p.kind {
                "honeycomb" => polygons(&turned.bounds(), d, p.line_width, 6),
                "octagon" => polygons(&turned.bounds(), d, p.line_width, 8),
                _ => gyroid(&turned.bounds(), d, p.z),
            };
            let cut = turned.clip_lines(&raw);
            *l = cut.into_iter().map(|q| q.iter().map(|q| t.undo(q.x as C, q.y as C)).collect()).collect();
            *l = stitch(std::mem::take(l), 10, &mut out.loops);
        }
        _ => lines(d, a, 0),
    }
    if p.connect {
        if curved {
            hits = ends_on(area, &out.lines);
        }
        connect(area, &mut out, hits);
    }
    if p.connect || curved {
        thin(&mut out, p);
    }
    out
}

fn thin(f: &mut Fill, p: &Pattern) {
    f.lines = f.lines.iter().filter_map(|l| p.simplify.run(l, false)).collect();
    f.loops = f.loops.iter().filter_map(|l| p.simplify.run(l, true)).collect();
}

/// Straight lines across the area: `generateLinearBasedInfill`. With `zigzag`, also the pieces
/// of the edge that join each line to the next.
#[allow(clippy::too_many_arguments)]
fn scan(
    area: &Shape,
    p: &Pattern,
    distance: C,
    angle: f64,
    shift: C,
    zigzag: bool,
    out: &mut Vec<Poly>,
    hits: &mut Vec<Hit>,
) {
    let t = Turn::new(angle);
    let turned: Vec<Poly> = area.0.iter().map(|q| q.iter().map(|&q| t.apply(q)).collect()).collect();
    let b = Box2::of(turned.iter().flatten());
    if b.empty() || distance <= 0 {
        return;
    }
    let origin = t.apply(p.origin).x as C;
    let shift = (shift + p.shift + origin).rem_euclid(distance);
    // A line at x = i * distance + shift is crossed by a side that goes from its left to its right.
    let first = |x: C| (x - shift).div_euclid(distance) + 1;
    let lo = first(b.min.x as C);
    let count = first(b.max.x as C) - lo;
    if count <= 0 {
        return;
    }
    // (line, y, side), all in one list that is sorted once
    let mut cuts: Vec<(i32, i32, u32, u32)> = vec![];
    for (pi, q) in turned.iter().enumerate() {
        let Some(&last) = q.last() else { continue };
        let mut a = last;
        // Along the edge, for the connections: the latest crossing and the corners since
        let mut trail: Vec<Pt> = vec![];
        let mut from: Option<C> = None;
        let mut first_trail: Option<(Vec<Pt>, C)> = None;
        for (si, &c) in q.iter().enumerate() {
            if zigzag {
                trail.push(a);
            }
            if a.x != c.x {
                let (ia, ic) = (first(a.x as C), first(c.x as C));
                let mut cross = |i: C| {
                    let x = i * distance + shift;
                    let y = c.y as C + (a.y as C - c.y as C) * (x - c.x as C) / (a.x as C - c.x as C);
                    cuts.push(((i - lo) as i32, y as i32, pi as u32, si as u32));
                    if zigzag {
                        trail.push(pt(x, y));
                        match from {
                            Some(f) => link(&t, f, i, &trail, p.connect, out),
                            None => first_trail = Some((trail.clone(), i)),
                        }
                        trail.clear();
                        trail.push(pt(x, y));
                        from = Some(i);
                    }
                };
                if ia < ic {
                    (ia..ic).for_each(&mut cross);
                } else {
                    (ic..ia).rev().for_each(&mut cross);
                }
            }
            a = c;
        }
        if let (Some(f), Some((start, i))) = (from, first_trail) {
            trail.extend(start);
            link(&t, f, i, &trail, p.connect, out);
        }
    }
    cuts.sort_unstable_by_key(|c| (c.0, c.1));
    let mut i = 0;
    while i + 1 < cuts.len() {
        let (a, b) = (cuts[i], cuts[i + 1]);
        if a.0 != b.0 {
            i += 1;
            continue;
        }
        i += 2;
        if ((b.1 - a.1) as C) < p.line_width / 5 {
            continue;
        }
        let x = (a.0 as C + lo) * distance + shift;
        let (pa, pb) = (t.undo(x, a.1 as C), t.undo(x, b.1 as C));
        if p.connect && !zigzag {
            let line = out.len() as u32;
            for (c, q, end) in [(a, pa, 0u8), (b, pb, 1)] {
                let outline = &area.0[c.2 as usize];
                let corner = outline[(c.3 as usize + outline.len() - 1) % outline.len()];
                hits.push(Hit { poly: c.2, side: c.3, at: dist2(corner, q), line, end });
            }
        }
        out.push(vec![pa, pb]);
    }
}

/// `ZigzagConnectorProcessor`: every other stretch of the edge between two lines is printed.
/// Where the edge comes back to the line it left, it is printed too, all the way only if
/// everything is to hold together.
fn link(t: &Turn, from: C, to: C, trail: &[Pt], whole: bool, out: &mut Vec<Poly>) {
    if from.rem_euclid(2) == 0 || from == to {
        let mut l: Poly = trail.iter().map(|q| t.undo(q.x as C, q.y as C)).collect();
        if from == to && !whole {
            l.pop();
        }
        l.dedup();
        if l.len() > 1 && (from - to).abs() <= 1 {
            out.push(l);
        }
    }
}

/// Finds where lines that came from clipping end on the edge.
fn ends_on(area: &Shape, lines: &[Poly]) -> Vec<Hit> {
    const CELL: C = 2000;
    let mut grid: FxMap<(i32, i32), Vec<(u32, u32)>> = FxMap::default();
    let key = |p: Pt| ((p.x as C).div_euclid(CELL) as i32, (p.y as C).div_euclid(CELL) as i32);
    for (i, q) in area.0.iter().enumerate() {
        for s in 0..q.len() {
            let (a, b) = (q[(s + q.len() - 1) % q.len()], q[s]);
            let n = dist(a, b) / (CELL / 2) + 1;
            let mut last = None;
            for k in 0..=n {
                let c = key(add(a, sub(b, a).mul(k, n)));
                if last != Some(c) {
                    grid.entry(c).or_default().push((i as u32, s as u32));
                    last = Some(c);
                }
            }
        }
    }
    let mut out = vec![];
    for (i, l) in lines.iter().enumerate() {
        for (end, p) in [(0u8, l[0]), (1, l[l.len() - 1])] {
            let c = key(p);
            let mut best = (100 * 100, 0, 0);
            for x in c.0 - 1..=c.0 + 1 {
                for y in c.1 - 1..=c.1 + 1 {
                    for &(pi, s) in grid.get(&(x, y)).into_iter().flatten() {
                        let q = &area.0[pi as usize];
                        let a = q[(s as usize + q.len() - 1) % q.len()];
                        let d = dist2_segment(p, a, q[s as usize]);
                        if d < best.0 {
                            best = (d, pi, s);
                        }
                    }
                }
            }
            if best.0 < 100 * 100 {
                let q = &area.0[best.1 as usize];
                let a = q[(best.2 as usize + q.len() - 1) % q.len()];
                out.push(Hit { poly: best.1, side: best.2, at: dist2(a, p), line: i as u32, end });
            }
        }
    }
    out
}

/// `connectLines`: joins line ends along the edge, but never into a ring.
fn connect(area: &Shape, f: &mut Fill, mut hits: Vec<Hit>) {
    hits.sort_unstable_by_key(|h| (h.poly, h.side, h.at));
    let n = f.lines.len();
    let mut root: Vec<u32> = (0..n as u32).collect();
    fn find(root: &mut [u32], mut i: u32) -> u32 {
        while root[i as usize] != i {
            root[i as usize] = root[root[i as usize] as usize];
            i = root[i as usize];
        }
        i
    }
    // What each end of each line goes on to: another end, and the corners in between
    let mut joins: Vec<Option<(u32, u8, Poly)>> = vec![None; n * 2];
    let mut start = 0;
    while start < hits.len() {
        let end = start + hits[start..].iter().take_while(|h| h.poly == hits[start].poly).count();
        let q = &area.0[hits[start].poly as usize];
        let ring = &hits[start..end];
        let mut from = 0;
        while from + 1 < ring.len() {
            let (a, b) = (ring[from], ring[from + 1]);
            let (ra, rb) = (find(&mut root, a.line), find(&mut root, b.line));
            if ra == rb {
                from += 1;
                continue;
            }
            root[ra as usize] = rb;
            let mut via: Poly = (a.side..b.side).map(|s| q[s as usize]).collect();
            joins[a.line as usize * 2 + a.end as usize] = Some((b.line, b.end, via.clone()));
            via.reverse();
            joins[b.line as usize * 2 + b.end as usize] = Some((a.line, a.end, via));
            from += 2;
        }
        start = end;
    }
    let lines = std::mem::take(&mut f.lines);
    let mut used = vec![false; n];
    for i in 0..n {
        // Start only where nothing leads in; chains cannot be rings.
        let enter = match (&joins[i * 2], &joins[i * 2 + 1]) {
            _ if used[i] => continue,
            (None, _) => 0,
            (_, None) => 1,
            _ => continue,
        };
        let (mut line, mut end) = (i, enter);
        let mut chain: Poly = vec![];
        loop {
            used[line] = true;
            if end == 0 {
                chain.extend_from_slice(&lines[line]);
            } else {
                chain.extend(lines[line].iter().rev());
            }
            match joins[line * 2 + (1 - end)].take() {
                Some((l, e, via)) if !used[l as usize] => {
                    chain.extend(via);
                    (line, end) = (l as usize, e as usize);
                }
                _ => break,
            }
        }
        chain.dedup();
        f.lines.push(chain);
    }
}

/// Joins lines whose ends meet.
pub fn stitch(lines: Vec<Poly>, max: C, loops: &mut Vec<Poly>) -> Vec<Poly> {
    let mut grid = Grid::new(max.max(10));
    for (i, l) in lines.iter().enumerate() {
        grid.insert(l[0], (i as u32, true));
        grid.insert(l[l.len() - 1], (i as u32, false));
    }
    let mut used = vec![false; lines.len()];
    let mut out = vec![];
    for i in 0..lines.len() {
        if std::mem::replace(&mut used[i], true) {
            continue;
        }
        let mut chain = lines[i].clone();
        for _ in 0..2 {
            loop {
                let from = chain[chain.len() - 1];
                let mut best: Option<(C, u32, bool)> = None;
                grid.near(from, max, |p, (k, first)| {
                    let d = dist2(p, from);
                    if !used[k as usize] && d <= max * max && best.is_none_or(|b| d < b.0) {
                        best = Some((d, k, first));
                    }
                    true
                });
                let Some((d, k, first)) = best else { break };
                used[k as usize] = true;
                let l = &lines[k as usize];
                let skip = (d < 100) as usize;
                if first {
                    chain.extend_from_slice(&l[skip..]);
                } else {
                    chain.extend(l.iter().rev().skip(skip));
                }
            }
            chain.reverse();
        }
        if chain.len() > 3 && dist2(chain[0], chain[chain.len() - 1]) <= 100 {
            chain.pop();
            loops.push(chain);
        } else {
            out.push(chain);
        }
    }
    out
}

fn concentric(area: &Shape, p: &Pattern, walls: &WallSettings, out: &mut Fill) {
    let min = (p.line_width * p.line_width) as f64;
    let s = walls.uniform(p.line_width);
    let mut inner = area.clone();
    for _ in 0..10_000 {
        inner = inner.offset(p.line_width - p.distance).simplify(&p.simplify);
        if inner.area() < min {
            break;
        }
        let w = walls::generate(&inner, 1, 0, 0, &s);
        for mut l in w.lines {
            // Keep them in order from the outside in.
            let k = out.walls.len() as u16;
            l.iter_mut().for_each(|l| l.inset = k);
            out.walls.push(l);
        }
        inner = w.inner;
    }
}

fn gyroid(b: &Box2, distance: C, z: C) -> Vec<Poly> {
    use std::f64::consts::PI;
    let mut pitch = (distance as f64 * 2.41) as C;
    let mut steps = 4;
    let mut step = pitch / steps;
    while step > 500 && steps < 16 {
        steps *= 2;
        step = pitch / steps;
    }
    pitch = (step * steps).max(4);
    let rad = |c: C| 2.0 * PI * c as f64 / pitch as f64;
    let (sin, cos) = rad(z).sin_cos();
    let upright = sin.abs() <= cos.abs();
    let (a, other, phase, turn) = if upright {
        (cos, sin, if cos < 0.0 { 2.0 * PI } else { PI }, -PI / 2.0)
    } else {
        (sin, cos, if sin < 0.0 { PI } else { 0.0 }, PI / 2.0)
    };
    let mut wave = [vec![], vec![]];
    for i in 0..steps {
        let r = rad(i * step) + phase;
        let (b, c) = if upright { (r.sin(), other * r.cos()) } else { (r.cos(), -other * r.sin()) };
        let h = (a * a + b * b).sqrt();
        for (k, c) in [c, -c].into_iter().enumerate() {
            let v = if h != 0.0 { (c / h).clamp(-1.0, 1.0).asin() + (b / h).clamp(-1.0, 1.0).asin() } else { 0.0 };
            wave[k].push(((v + turn) / PI * pitch as f64) as C / 2);
        }
    }
    // Along the waves, and across them
    let (along, across) =
        if upright { ((b.min.y, b.max.y), (b.min.x, b.max.x)) } else { ((b.min.x, b.max.x), (b.min.y, b.max.y)) };
    let from = ((across.0 as C).div_euclid(pitch) - 2) * pitch - if upright { pitch / 4 } else { 0 };
    let mut out = vec![];
    let mut u = from;
    let mut n = 0;
    while u <= across.1 as C + pitch {
        // The first of each pair is "even".
        let w = &wave[1 - n % 2];
        let mut line = vec![];
        let mut v = ((along.0 as C).div_euclid(pitch) - 1) * pitch;
        while v <= along.1 as C + pitch {
            for (i, d) in w.iter().enumerate() {
                let (u, v) = (u + d + if upright { pitch } else { 0 }, v + i as C * step);
                line.push(if upright { pt(u, v) } else { pt(v, u) });
            }
            v += pitch;
        }
        out.push(line);
        u += pitch / 2;
        n += 1;
    }
    out
}

/// Honeycombs of six or eight sides, drawn as rows of lines that nearly touch.
fn polygons(b: &Box2, distance: C, width: C, sides: i32) -> Vec<Poly> {
    use std::f64::consts::PI;
    let radius = distance as f64 / (PI / 6.0).cos();
    let (up, right, rise, gap, dy, w, h);
    if sides == 8 {
        let l = (PI / 8.0).cos() * radius / 2.0;
        let s = l / 2f64.sqrt();
        (up, right, rise, gap) = (l, s, s, l / 2.0);
        dy = -(l * 1.5 + s);
        w = 2.0 * l + 2.0 * s;
        h = w;
    } else {
        let (x, y) = (radius * (PI / 6.0).cos(), radius * (PI / 6.0).sin());
        let rx = x - width as f64;
        let ry = rx * (PI / 6.0).tan();
        let l = radius + (y - ry);
        (up, right, rise, gap) = (l, rx, ry, width as f64 / 2.0);
        dy = -(l * 1.5 + ry);
        w = distance as f64 * 2.0;
        h = l * 2.0 + ry * 2.0;
    }
    if w < 100.0 || h < 100.0 || right <= 0.0 {
        return vec![];
    }
    let mut out = vec![];
    let cols = (b.min.x as f64 / w).floor() as i32 - 1..=(b.max.x as f64 / w).ceil() as i32 + 1;
    let rows = (b.min.y as f64 / h).floor() as i32 - 1..=(b.max.y as f64 / h).ceil() as i32 + 1;
    for c in cols {
        for side in [-1.0, 1.0] {
            let (mut x, mut y) = (c as f64 * w + side * gap, dy + *rows.start() as f64 * h);
            let mut l = vec![pt(x as C, y as C)];
            for _ in rows.clone() {
                for (mx, my) in [(0.0, up), (side * right, rise), (0.0, up), (-side * right, rise)] {
                    x += mx;
                    y += my;
                    l.push(pt(x as C, y as C));
                }
            }
            out.push(l);
        }
    }
    out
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
            for connect in [false, true] {
                let p = Pattern {
                    kind,
                    line_width: 400,
                    distance: 2000 * sets,
                    angle: 45.0,
                    shift: 0,
                    z: 1300,
                    origin: pt(0, 0),
                    connect,
                    simplify: Simplify { resolution: 500, deviation: 25, area_deviation: 0 },
                };
                let f = generate(&ring, &p, &walls);
                let l: C = f.lines.iter().map(|l| length(l, false)).sum::<C>()
                    + f.loops.iter().map(|l| length(l, true)).sum::<C>()
                    + f.walls.iter().flatten().map(Line::length).sum::<C>();
                let density = l as f64 * 400.0 / ring.area();
                println!("{kind} connect={connect}: density {density:.3}, {} pieces", f.lines.len() + f.loops.len());
                assert!(density > 0.13 && density < 0.36, "{kind} {density}");
                for p in f.lines.iter().chain(&f.loops).flatten() {
                    assert!(ring.offset(30).inside(*p), "{kind} {p:?}");
                }
            }
        }
    }
}
