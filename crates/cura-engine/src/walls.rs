//! From an outline to its walls: CuraEngine's `WallToolPaths`, `MendedShape` and
//! `ExtrusionLineStitcher`.

use crate::arachne::{self, Junction, Line};
use crate::beading::Strategy;
use crate::geo::*;

/// The settings that shape walls, in microns.
#[derive(Clone, Copy, Debug)]
pub struct WallSettings {
    pub width_0: C,
    pub width_x: C,
    pub thin_walls: bool,
    pub min_feature: C,
    pub min_bead: C,
    pub transition_angle: f64,
    pub transition_length: C,
    pub min_even: C,
    pub min_odd: C,
    pub min_wall: C,
    pub distribution: i32,
    pub filter_distance: C,
    pub filter_deviation: C,
    pub simplify: Simplify,
}

impl WallSettings {
    /// For lines that all want the same width, as in skin and infill.
    pub fn uniform(&self, w: C) -> WallSettings {
        let even = (w as f64 * 0.85).round() as C;
        WallSettings {
            width_0: w,
            width_x: w,
            min_feature: w / 4,
            min_bead: even,
            transition_angle: 10f64.to_radians(),
            transition_length: w,
            min_even: even,
            min_odd: even,
            distribution: 1,
            filter_distance: 100_000,
            filter_deviation: w / 4,
            ..*self
        }
    }
}

/// Makes an outline fit for a Voronoi diagram: nothing thinner than a line, no crossings.
fn mend(outline: &Shape, s: &WallSettings) -> Shape {
    let d = if s.thin_walls { s.min_feature / 2 - 5 } else { s.min_wall / 2 - 5 };
    let mut o = outline.offset(-d).offset(d * 2).offset(-d);
    let small = s.width_0 as f64 / 2000.0;
    o.remove_small(small * small, false);
    let mut o = o.simplify(&s.simplify);
    part_near_misses(&mut o, s.simplify.deviation / 2 - 1);
    o.remove_degenerate();
    o.remove_colinear(0.005);
    let mut o = o.merged_always().simplify(&s.simplify).merged_always();
    o.remove_degenerate();
    o
}

impl Shape {
    /// Cleans up even a single outline, which may cross itself.
    pub fn merged_always(&self) -> Shape {
        Shape(self.parts(true).into_iter().flat_map(|s| s.0).collect())
    }
}

/// `PolygonUtils::fixSelfIntersections`: moves corners away from sides they almost touch.
fn part_near_misses(s: &mut Shape, epsilon: C) {
    if epsilon < 1 || s.is_empty() {
        return;
    }
    let half = ((epsilon + 1) / 2).max(10);
    const CELL: C = 2000;
    // Sides by the cells they pass through
    let mut grid: FxMap<(i32, i32), Vec<(u32, u32)>> = FxMap::default();
    let key = |p: Pt| ((p.x as C).div_euclid(CELL) as i32, (p.y as C).div_euclid(CELL) as i32);
    for (i, p) in s.0.iter().enumerate() {
        for k in 0..p.len() {
            let (a, b) = (p[k], p[(k + 1) % p.len()]);
            let steps = dist(a, b) / (CELL / 2) + 1;
            let mut last = None;
            for t in 0..=steps {
                let c = key(add(a, sub(b, a).mul(t, steps)));
                if last != Some(c) {
                    grid.entry(c).or_default().push((i as u32, k as u32));
                    last = Some(c);
                }
            }
        }
    }
    for i in 0..s.0.len() {
        let n = s.0[i].len();
        for k in 0..n {
            let p = s.0[i][k];
            let (lo, hi) = (key(pt(p.x as C - half, p.y as C - half)), key(pt(p.x as C + half, p.y as C + half)));
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for &(pi, si) in grid.get(&(x, y)).into_iter().flatten() {
                        let (pi, si) = (pi as usize, si as usize);
                        let next = (si + 1) % s.0[pi].len();
                        if pi == i && (k == si || k == next) {
                            continue;
                        }
                        let (a, b, p) = (s.0[pi][si], s.0[pi][next], s.0[i][k]);
                        if dist2_segment(p, a, b) <= half * half {
                            let other = s.0[i][(k + 1) % n];
                            let v = if sub(b, a).cross(sub(other, a)) > 0 { sub(b, a) } else { sub(a, b) };
                            let l = v.len().max(1);
                            s.0[i][k] = add(p, v.left().mul(half - 2, l));
                        }
                    }
                }
            }
        }
    }
}

/// Joins pieces whose ends meet. Returns them with loops closed.
fn stitch(lines: Vec<Line>, max: C) -> Vec<Line> {
    const SNAP: C = 10;
    if lines.is_empty() {
        return lines;
    }
    // Pieces come out of the skeleton nearly whole, so most need no search at all.
    let mut grid = Grid::new(max);
    for (i, l) in lines.iter().enumerate() {
        grid.insert(l.j[0].p, (i as u32, true));
        grid.insert(l.j[l.j.len() - 1].p, (i as u32, false));
    }
    let mut used = vec![false; lines.len()];
    let mut open = vec![];
    let mut closed = vec![];
    for i in 0..lines.len() {
        if std::mem::replace(&mut used[i], true) {
            continue;
        }
        let odd = lines[i].odd;
        let mut chain = lines[i].j.clone();
        let mut close = false;
        for reverse in [false, true] {
            if reverse {
                chain.reverse();
            }
            let mut len: C = chain.windows(2).map(|w| dist(w[0].p, w[1].p)).sum();
            loop {
                let from = chain[chain.len() - 1].p;
                let start = chain[0].p;
                let mut best: Option<(C, u32, bool, bool)> = None;
                grid.near(from, max, |p, (k, first)| {
                    let mut d = dist(p, from);
                    if d > max {
                        return true;
                    }
                    let mut closing = false;
                    if dist2(p, start) < SNAP * SNAP {
                        if len + d < 3 * max || chain.len() <= 2 {
                            return true;
                        }
                        closing = true;
                        d += if odd { -10 } else { 10 };
                    } else if used[k as usize] {
                        return true;
                    }
                    let l = &lines[k as usize];
                    let backwards = first == reverse;
                    if (!l.odd && backwards) || l.odd != odd {
                        return true;
                    }
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, k, first, closing));
                    }
                    d >= SNAP
                });
                match best {
                    None => break,
                    Some((_, _, _, true)) => {
                        close = true;
                        break;
                    }
                    Some((d, k, first, _)) => {
                        let old = chain.len();
                        let l = &lines[k as usize].j;
                        let skip = (d < SNAP) as usize;
                        if first {
                            chain.extend_from_slice(&l[skip..]);
                        } else {
                            chain.extend(l.iter().rev().skip(skip));
                        }
                        for i in old..chain.len() {
                            len += dist(chain[i - 1].p, chain[i].p);
                        }
                        used[k as usize] = true;
                    }
                }
            }
            if close {
                if reverse {
                    chain.reverse();
                }
                break;
            }
        }
        if close {
            closed.push(Line { inset: lines[i].inset, odd, closed: true, j: chain });
        } else {
            if !odd {
                chain.reverse();
            }
            open.push(Line { inset: lines[i].inset, odd, closed: false, j: chain });
        }
    }
    open.extend(closed);
    open
}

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
    let mended = mend(outline, s);
    if mended.area() <= 0.0 {
        return Walls { lines: vec![], inner: Shape::new() };
    }
    let split = (2.0 * s.min_even as f64 - s.width_0 as f64) / s.width_0 as f64;
    let beads = Strategy {
        outer: s.width_0,
        inner: s.width_x,
        split_middle: split.clamp(0.01, 0.99),
        add_middle: (s.min_odd as f64 / s.width_x as f64).clamp(0.01, 0.99),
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
    let mut lines = vec![];
    let mut inner = Shape::new();
    for inset in raw {
        let mut list = stitch(inset, s.width_x - 1);
        list.retain(|l| {
            let min = l.j.iter().map(|j| j.w as C).min().unwrap_or(0);
            l.inset == 0 || !l.odd || l.closed || l.length() > min / 2
        });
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
            inner.0.extend(out.iter().filter(|l| !l.odd && l.closed).map(|l| {
                let mut p = l.points();
                p.pop();
                p
            }));
        } else {
            lines.push(out);
        }
    }
    Walls { lines, inner: inner.even_odd() }
}

/// Two walls of plain offsets, to judge the others by.
#[cfg(test)]
fn settings() -> WallSettings {
    WallSettings {
        width_0: 400,
        width_x: 400,
        thin_walls: false,
        min_feature: 100,
        min_bead: 340,
        transition_angle: 10f64.to_radians(),
        transition_length: 400,
        min_even: 340,
        min_odd: 340,
        min_wall: 340,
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
