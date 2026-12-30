//! In which order the walls of an island are printed: PrusaSlicer's `Arachne::PerimeterOrder`

use crate::arachne::Line;
use crate::clipper::{area, point_in, Pt};
use crate::grow::Bounds;
use crate::plastic::gap2;
use boostvoronoi::utils::sort::sort;

/// A line, and which are right inside or around it
struct Wall<'a> {
    line: &'a Line,
    area: f64,
    outline: Vec<Pt>,
    bounds: Bounds,
    next: Vec<usize>,
    /// How far it is from the nearest outer wall, and which that is
    depth: usize,
    outer: usize,
    contour: bool,
}
const NONE: usize = usize::MAX;

/// `ExtrusionLine::is_contour`
pub fn is_contour(l: &Line) -> bool {
    let p: Vec<Pt> = l.j.iter().map(|j| j.p).collect();
    l.closed && area(&p) < 0.0
}
/// `ExtrusionLine::area`
fn size(l: &Line) -> f64 {
    if !l.closed || l.j.len() < 3 {
        return 0.0;
    }
    let mut last = l.j[l.j.len() - 1].p;
    let sum = l.j.iter().fold(0.0, |a, j| {
        let p = std::mem::replace(&mut last, j.p);
        a + (p.x as f64 * j.p.y as f64 - p.y as f64 * j.p.x as f64)
    });
    (0.5 * sum).abs()
}
fn end(l: &Line) -> Pt {
    if l.closed {
        l.j[0].p
    } else {
        l.j[l.j.len() - 1].p
    }
}

/// Goes to the nearest of some lines, then to the one that is nearest from there and so on. `open`: how many can be next,
/// from how many are done.
fn nearest(lines: &[(&Line, Pt)], limit: impl Fn(usize) -> usize) -> Vec<usize> {
    let mut at = Pt::new(0, 0);
    let mut out = vec![];
    let mut done = vec![false; lines.len()];
    while out.len() < lines.len() {
        let mut best = (f64::MAX, 0, false);
        for i in (0..limit(out.len())).filter(|i| !done[*i]) {
            let l = lines[i].0;
            let d = gap2(at, l.j[0].p);
            if d < best.0 && (l.closed || best.0 == f64::MAX || !best.2) {
                best = (d, i, l.closed);
            }
        }
        done[best.1] = true;
        out.push(best.1);
        at = lines[best.1].1;
    }
    out
}

/// `ordered_perimeter_extrusions`, each with whether it goes around something
pub fn in_order(walls: &[Vec<Line>], outer_first: bool) -> Vec<(&Line, bool)> {
    let all = walls.iter().flatten().filter(|l| !l.j.is_empty());
    let mut all: Vec<Wall> = all
        .map(|line| {
            let points: Vec<Pt> = line.j.iter().map(|j| j.p).collect();
            let bounds = Bounds::of(&points);
            let outline = if line.closed { points[..points.len() - 1].to_vec() } else { vec![] };
            let (area, contour) = (size(line), is_contour(line));
            Wall { line, area, outline, bounds, next: vec![], depth: NONE, outer: NONE, contour }
        })
        .collect();
    let mut by_size: Vec<(f64, usize)> = all.iter().enumerate().map(|(i, w)| (w.area, i)).collect();
    sort(&mut by_size, |a, b| a.0 < b.0);
    let mut from: Vec<Option<Wall>> = all.drain(..).map(Some).collect();
    let mut all: Vec<Wall> = by_size.iter().filter_map(|(_, i)| from[*i].take()).collect();
    let n = all.len();

    // What each one is right around
    let mut top = vec![false; n];
    for i in 0..n {
        if all[i].line.closed {
            for k in 0..n {
                let (a, b) = (all[i].bounds.0, all[k].bounds.0);
                let around = a[0] <= b[0] && a[1] <= b[1] && a[2] >= b[2] && a[3] >= b[3];
                if top[k] && around && point_in(all[k].line.j[0].p, &all[i].outline) != 0 {
                    all[i].next.push(k);
                    all[k].next.push(i);
                    top[k] = false;
                }
            }
        }
        top[i] = true;
    }
    // The outer wall that is nearest, of two rather the one of a contour
    let mut todo = vec![];
    for (i, w) in all.iter_mut().enumerate().filter(|(_, w)| w.line.inset == 0) {
        (w.depth, w.outer) = (0, i);
        todo.push(i);
    }
    while let Some(i) = todo.pop() {
        for k in all[i].next.clone() {
            let depth = all[i].depth + 1;
            if depth < all[k].depth || depth == all[k].depth && !all[all[k].outer].contour && all[i].contour {
                (all[k].depth, all[k].outer) = (depth, all[i].outer);
                todo.push(k);
            }
        }
    }
    // Each outer wall with those that belong to it
    let mut groups: Vec<(usize, Vec<usize>)> = vec![];
    for i in (0..n).filter(|i| all[*i].line.inset == 0) {
        let mut seen = vec![false; n];
        let mut group = vec![];
        let mut todo = vec![i];
        while let Some(k) = todo.pop() {
            seen[k] = true;
            if all[k].outer == i {
                group.push(k);
            }
            let open = |k: &usize| !seen[*k] && all[*k].line.inset != 0 && all[*k].outer == i;
            let mut next: Vec<usize> = all[k].next.iter().copied().filter(open).collect();
            if next.len() > 1 {
                sort(&mut next, |a, b| !all[*a].line.closed && all[*b].line.closed);
                let lines: Vec<(&Line, Pt)> = next.iter().map(|k| (all[*k].line, end(all[*k].line))).collect();
                todo.extend(nearest(&lines, |_| lines.len()).into_iter().rev().map(|i| next[i]));
            } else {
                todo.extend(next);
            }
        }
        if !outer_first {
            group.reverse();
        }
        groups.push((i, group));
    }
    // Holes before contours
    let mut order: Vec<usize> = (0..groups.len()).collect();
    let rank = |g: usize| (all[groups[g].0].contour, all[groups[g].0].line.closed);
    sort(&mut order, |a, b| rank(*a) < rank(*b));
    let holes = groups.iter().filter(|g| !all[g.0].contour).count();
    let of = |g: usize| (all[groups[g].0].line, end(all[groups[g].1[groups[g].1.len() - 1]].line));
    let lines: Vec<(&Line, Pt)> = order.iter().map(|g| of(*g)).collect();
    let limit = |done: usize| if done < holes { holes } else { lines.len() };
    let sequence = nearest(&lines, limit);
    sequence.into_iter().flat_map(|k| &groups[order[k]].1).map(|i| (all[*i].line, all[*i].contour)).collect()
}
