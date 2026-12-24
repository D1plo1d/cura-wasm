//! From an outline to its walls: CuraEngine's `WallToolPaths`, `MendedShape` and
//! `ExtrusionLineStitcher`.

use crate::memo::{self, Key};
use crate::arachne::{self, Junction, Line};
use crate::beading::Strategy;
use crate::dump;
use crate::geo::*;

/// The settings that shape walls, in microns.
#[derive(Clone, Copy, Debug)]
pub struct WallSettings {
    pub width_0: C,
    pub width_x: C,
    pub thin_walls: bool,
    pub min_feature: C,
    /// The same as the setting says, for tidying outlines
    pub mend_feature: C,
    pub min_bead: C,
    pub transition_angle: f64,
    pub transition_length: C,
    /// How much of a line there must be room for before the middle line splits or a new one comes
    pub split_middle: f64,
    pub add_middle: f64,
    pub distribution: i32,
    pub filter_distance: C,
    pub filter_deviation: C,
    /// How far ends of lines may be apart that belong together
    pub stitch: C,
    /// These come from the model's settings, whatever is filled with lines.
    pub min_wall: C,
    pub small_area: f64,
    pub simplify: Simplify,
    /// How far corners are moved for smoother motion, the longest side that counts as a corner,
    /// and the cosine of the angle from which on it does
    pub fluid: Option<(C, C, f64)>,
}

/// `AngleRadians`, which loses the last few bits when it wraps an angle into a circle.
pub fn radians(degrees: f64) -> f64 {
    wrap(degrees * std::f64::consts::PI / 180.0)
}
pub fn wrap(angle: f64) -> f64 {
    use std::f64::consts::TAU;
    (angle % TAU + TAU) % TAU
}

/// Never less than a hundredth, nor more than 99 of them
pub fn threshold(ratio: impl Fn(f64) -> f64) -> f64 {
    ratio(100.0).clamp(1.0, 99.0) / 100.0
}

impl WallSettings {
    /// For lines that all want the same width, as in skin and infill.
    pub fn uniform(&self, w: C) -> WallSettings {
        let even = near(w as f64 * 0.85);
        let (e, f) = (even as f64, w as f64);
        WallSettings {
            width_0: w,
            width_x: w,
            min_feature: w / 4,
            min_bead: even,
            transition_angle: radians(10.0),
            transition_length: w,
            split_middle: threshold(|p| p * (2.0 * e - f) / f),
            add_middle: threshold(|p| p * e / f),
            distribution: 1,
            filter_distance: 100_000,
            filter_deviation: w / 4,
            stitch: w - 1,
            ..*self
        }
    }
}

/// `MendedShape`: makes an outline fit for a Voronoi diagram, with nothing thinner than a line and
/// no crossings.
pub fn mend(outline: &Shape, s: &WallSettings) -> Shape {
    let d = if s.thin_walls { s.mend_feature / 2 - 5 } else { s.min_wall / 2 - 5 };
    let epsilon = s.simplify.deviation / 2 - 1;
    let mut o = outline.offset(-d).offset(d * 2).offset(-d);
    o.remove_small(s.small_area, false);
    let mut o = o.simplify(&s.simplify);
    if let Some(f) = s.fluid {
        o.0.iter_mut().for_each(|p| smooth(p, f));
    }
    let mut o = part_near_misses(o, epsilon);
    o.remove_degenerate();
    o.remove_colinear(0.005);
    let mut o = part_near_misses(o, epsilon);
    o.remove_degenerate();
    snap(&o.merged().simplify(&s.simplify))
}

/// `removeNearSelfIntersections`: puts corners on a grid of four microns, so that nothing is
/// nearly the same.
fn snap(o: &Shape) -> Shape {
    let coarse = |p: &Poly| p.iter().map(|p| Pt { x: p.x / 4, y: p.y / 4 }).collect::<Poly>();
    let mut rings: Vec<Poly> = o.parts(false).iter().flat_map(|s| s.0.iter().map(coarse)).collect();
    // Where the original gives up, slicing ends. Going on without this step is kinder.
    if let Ok(r) = crate::wagyu::union(&rings) {
        rings = r;
    }
    rings.iter_mut().flatten().for_each(|p| (p.x, p.y) = (p.x * 4, p.y * 4));
    let mut o = Shape(rings).merged();
    o.remove_colinear(0.0005);
    o
}

/// `actions::smooth`: spreads sharp turns over two gentler ones.
fn smooth(p: &mut Poly, (shift, small, max): (C, C, f64)) {
    let n = p.len();
    if n < 5 {
        return;
    }
    type F = (f64, f64);
    let len = |v: V| (v.x as f64).hypot(v.y as f64);
    let cos = |a: V, b: V, la: f64, lb: f64| {
        if la <= f64::EPSILON || lb <= f64::EPSILON {
            0.0
        } else {
            a.dot(b) as f64 / (la * lb)
        }
    };
    let toward = |p: Pt, q: Pt, d: f64| {
        let v = sub(q, p);
        let m: F = (v.x as f64 * d, v.y as f64 * d);
        pt(p.x as C + m.0 as C, p.y as C + m.1 as C)
    };
    for i in 0..n + 3 {
        // The outline, with its last point before it and its first five after it
        let at = |k: usize| (i + k + n - 1) % n;
        let [a, b, c, d] = [0, 1, 2, 3].map(|k| p[at(k)]);
        let (ab, bc, cd) = (len(sub(b, a)), len(sub(c, b)), len(sub(d, c)));
        if bc > small as f64 || ab < (3 * shift) as f64 || cd < (3 * shift) as f64 {
            continue;
        }
        let (a2, d2) = (toward(b, a, 300.0 / ab), toward(c, d, 300.0 / cd));
        let across = sub(d2, a2);
        if cos(across, sub(c, b), len(across), bc) >= max
            || cos(sub(b, a2), sub(c, b), 300.0, bc) >= max
            || cos(sub(c, b), sub(d2, c), bc, 300.0) >= max
        {
            continue;
        }
        p[at(1)] = toward(b, a, shift as f64 / ab);
        p[at(2)] = toward(c, d, shift as f64 / cd);
    }
}

/// `PolygonUtils::fixSelfIntersections`: moves corners away from sides they almost touch.
fn part_near_misses(mut s: Shape, epsilon: C) -> Shape {
    if epsilon < 1 {
        return s.strictly_simple();
    }
    let half = ((epsilon + 1) / 2).max(10);
    let mut grid: Cells<(u32, u32)> = Cells::new(2000);
    for (i, p) in s.0.iter().enumerate() {
        for k in 0..p.len() {
            grid.insert_line(p[k], p[(k + 1) % p.len()], (i as u32, k as u32));
        }
    }
    let mut close = vec![];
    for i in 0..s.0.len() {
        let n = s.0[i].len();
        for k in 0..n {
            close.clear();
            grid.near(s.0[i][k], epsilon * 2, |t| {
                close.push(t);
                true
            });
            for &(pi, si) in &close {
                let (pi, si) = (pi as usize, si as usize);
                let next = (si + 1) % s.0[pi].len();
                if pi == i && (k == si || k == next) {
                    continue;
                }
                let (a, b, p) = (s.0[pi][si], s.0[pi][next], s.0[i][k]);
                if half * half >= dist2(p, closest_on_segment(p, a, b)) {
                    let other = s.0[i][(k + 1) % n];
                    let v = if left_of(other, a, b) > 0 { sub(b, a) } else { sub(a, b) };
                    s.0[i][k] = add(p, v.left().mul(half - 2, v.len().max(1)));
                }
            }
        }
    }
    s.strictly_simple()
}

/// `stitchToolPaths`: joins pieces whose ends meet. Lines first, then loops.
fn join_pieces(lines: Vec<Line>, max: C) -> Vec<Line> {
    let (mut open, mut closed) = (vec![], vec![]);
    let ends = |l: &Line| (l.j[0].p, l.j[l.j.len() - 1].p);
    let about = |i: usize| (lines[i].odd, lines[i].odd);
    stitch(
        &lines,
        max,
        10,
        ends,
        |j| j.p,
        about,
        |i, j, close| {
            let l = Line { inset: lines[i].inset, odd: lines[i].odd, closed: close, j };
            if close {
                closed.push(l);
            } else {
                open.push(l);
            }
        },
    );
    open.append(&mut closed);
    open
}

/// `removeSmallFillLines`: specks in the middle. The last line takes the place of each.
fn drop_specks(list: &mut Vec<Line>) {
    let mut i = 0;
    while i < list.len() {
        let l = &list[i];
        let min = l.j.iter().map(|j| j.w as C).min().unwrap_or(C::MAX);
        if l.inset != 0 && l.odd && !l.closed {
            // The way back counts too.
            let round = length(&l.points(), true);
            if round < min / 2 {
                list.swap_remove(i);
                continue;
            }
        }
        i += 1;
    }
}

#[derive(Clone)]
pub struct Walls {
    /// The outer wall first
    pub lines: Vec<Vec<Line>>,
    /// What is left inside them
    pub inner: Shape,
}

pub fn generate(outline: &Shape, count: usize, inset_0: C, inset_x: C, s: &WallSettings) -> Walls {
    if count == 0 {
        return Walls { lines: vec![], inner: outline.clone() };
    }
    let key = || Key::new(4).num(count as u64).any(&(inset_0, inset_x, s)).shape(outline);
    memo::once(key, || make(outline, count, inset_0, inset_x, s))
}
fn make(outline: &Shape, count: usize, inset_0: C, inset_x: C, s: &WallSettings) -> Walls {
    dump::shape_here("prem", outline);
    let mended = mend(outline, s);
    dump::shape_here("mend", &mended);
    if mended.area() <= 0.0 {
        return Walls { lines: vec![], inner: Shape::new() };
    }
    let beads = Strategy {
        outer: s.width_0,
        inner: s.width_x,
        split_middle: s.split_middle,
        add_middle: s.add_middle,
        transition_length: s.transition_length,
        transition_angle: s.transition_angle,
        distribution_radius: s.distribution,
        min_variable_ratio: 0.5,
        widening: s.thin_walls.then_some((s.min_feature, s.min_bead)),
        outer_inset: inset_0,
        inner_inset: inset_x,
        max: 2 * count as C,
    };
    let settings = arachne::Settings {
        beads: &beads,
        step: 800,
        filter_dist: s.filter_distance,
        filter_deviation: s.filter_deviation,
        propagation_dist: s.transition_length,
    };
    let raw = arachne::walls(&mended, &settings);
    dump::lines_here("raw", &raw);
    let mut lines = vec![];
    let mut inner = Shape::new();
    for inset in raw {
        let mut list = join_pieces(inset, s.stitch);
        drop_specks(&mut list);
        let mut out: Vec<Line> = Vec::with_capacity(list.len());
        for mut l in list {
            if let Some(j) = s.simplify.run(&l.j, l.closed) {
                l.j = j;
                if l.closed && l.j[0] != l.j[l.j.len() - 1] {
                    let first = l.j[0];
                    l.j.push(first);
                }
                out.push(l);
            }
        }
        if out.is_empty() {
            continue;
        }
        if out[out.len() - 1].j[0].w == 0 {
            // Lines of no width mark where the walls end.
            inner.0.extend(out.iter().filter(|l| !l.odd && l.closed).map(Line::points));
        } else {
            lines.push(out);
        }
    }
    let inner = inner.even_odd();
    dump::lines_here("walls", &lines);
    dump::shape_here("inner", &inner);
    Walls { lines, inner }
}

/// Two walls of plain offsets, to judge the others by.
#[cfg(test)]
fn settings() -> WallSettings {
    WallSettings {
        width_0: 400,
        width_x: 400,
        thin_walls: false,
        min_feature: 100,
        mend_feature: 100,
        min_bead: 340,
        transition_angle: 10f64.to_radians(),
        transition_length: 400,
        split_middle: 0.7,
        add_middle: 0.85,
        min_wall: 340,
        stitch: 399,
        small_area: 0.04,
        fluid: None,
        distribution: 1,
        filter_distance: 100_000,
        filter_deviation: 100,
        simplify: Simplify { resolution: 250, deviation: 25, area_deviation: 2000 },
    }
}

#[allow(dead_code)]
fn total(j: &[Junction]) -> f64 {
    j.windows(2).map(|w| dist(w[0].p, w[1].p) as f64 * (w[0].w + w[1].w) as f64 / 2.0).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, s: Shape, count: usize) -> Walls {
        let w = generate(&s, count, 0, 0, &settings());
        let plastic: f64 = w.lines.iter().flatten().map(|l| total(&l.j)).sum();
        let filled = s.area() - w.inner.area();
        println!(
            "{name}: {} insets, {:?} lines, closed {:?}, plastic {:.4}",
            w.lines.len(),
            w.lines.iter().map(Vec::len).collect::<Vec<_>>(),
            w.lines.iter().map(|i| i.iter().filter(|l| l.closed).count()).collect::<Vec<_>>(),
            plastic / filled
        );
        assert!((plastic / filled - 1.0).abs() < 0.08, "{name}: {plastic} of {filled}");
        w
    }

    #[test]
    fn shapes() {
        let rect = |x0: C, y0: C, x1: C, y1: C| vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)];
        let hole = |mut p: Poly| {
            p.reverse();
            p
        };
        let circle = |r: f64, n: i32| -> Poly {
            (0..n)
                .map(|i| (i as f64 * std::f64::consts::TAU / n as f64).sin_cos())
                .map(|(y, x)| pt((x * r) as C, (y * r) as C))
                .collect()
        };
        let w = check("square", Shape(vec![rect(0, 0, 10000, 10000)]), 2);
        assert_eq!(w.lines.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
        assert!((w.inner.area() - 8400f64.powi(2)).abs() < 1e5, "{}", w.inner.area());
        check("ring", Shape(vec![circle(10000.0, 100), hole(circle(6000.0, 60))]), 3);
        check("thin ring", Shape(vec![circle(10000.0, 100), hole(circle(9000.0, 60))]), 3);
        check("frame", Shape(vec![rect(0, 0, 20000, 20000), hole(rect(1100, 1100, 18000, 18500))]), 2);
        check("wedge", Shape(vec![vec![pt(0, 0), pt(20000, 0), pt(0, 3000)]]), 2);
        let star: Poly = (0..14)
            .map(|i| (i as f64 * std::f64::consts::TAU / 14.0, if i % 2 == 0 { 12000.0 } else { 5000.0 }))
            .map(|(a, r)| pt((a.cos() * r) as C, (a.sin() * r) as C))
            .collect();
        check("star", Shape(vec![star]), 4);
    }
}
