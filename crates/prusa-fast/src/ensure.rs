//! `FillEnsuring`: solid infill whose lines do not make the printer shake. Straight lines that are all short are left out, what
//! is left open then is filled with walls of any width, and all of it is joined.

use crate::clipper::{Fill, Op, Pt};
use crate::geo::whole32;
use crate::grow::{sort_by, Bounds};
use crate::lines::{Line, Lines};
use crate::math::{atan2, cos, sin};
use crate::near::Tree;
use crate::ops::Islands;
use crate::rows::{scale, turned};
use crate::variable::{size_of, Rings, Variable};
use crate::walls::{Shape, Tools};
use std::collections::{HashSet, VecDeque};
use std::f64::consts::PI;

const SHORT: f64 = (4.0 / 0.000001) as i32 as f64;

/// A line whose width changes: two widths for each piece, where it begins and where it ends
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thick {
    pub points: Vec<Pt>,
    pub width: Vec<f64>,
    pub ends: [bool; 2],
}
impl Thick {
    fn reverse(&mut self) {
        self.points.reverse();
        self.width.reverse();
        self.ends.swap(0, 1);
    }
    fn first(&self) -> Pt {
        self.points[0]
    }
    fn last(&self) -> Pt {
        self.points[self.points.len() - 1]
    }
    fn length(&self) -> f64 {
        self.points.windows(2).fold(0.0, |l, p| l + gap2(p[1], p[0]).sqrt())
    }
}
fn gap(a: Pt, b: Pt) -> (f64, f64) {
    (a.x.wrapping_sub(b.x) as f64, a.y.wrapping_sub(b.y) as f64)
}
fn gap2(a: Pt, b: Pt) -> f64 {
    let (x, y) = gap(a, b);
    x * x + y * y
}
fn moved(p: Pt, x: i32, y: i32) -> Pt {
    Pt::new(p.x.wrapping_add(x), p.y.wrapping_add(y))
}

/// Straight lines, and what they leave open. All is turned by `angle` still.
struct Begun {
    lines: Vec<Line>,
    open: Islands,
    from: Pt,
}
/// `FillEnsuring`: straight lines, and rings where those do not fit
pub fn fill(t: &mut Tools, s: &Shape, angle: f64, overlap: f64, how: Rings, variable: &Variable) -> Vec<Thick> {
    let b = begin(t, s, angle, how.width, overlap);
    let straight = |(a, b): &Line| Thick { points: vec![*a, *b], width: vec![how.width as f64; 2], ends: [true; 2] };
    let mut all: Vec<Thick> = b.lines.iter().map(straight).collect();
    for r in b.open.each() {
        let area = b.open.some(r).shape;
        let bounds = Bounds::of(area.get(0)).0;
        let from = Pt::new(bounds[0], bounds[1]);
        all.extend(variable.rings(t, &area, size_of(area.get(0)), how, from, false));
    }
    finish(all, b.from, how.width, angle)
}
/// `width`: from line to line. `overlap`: with the walls, in millimetres
fn begin(t: &mut Tools, s: &Shape, angle: f64, width: i32, overlap: f64) -> Begun {
    let (c, n) = (cos(angle), sin(angle));
    let mut area = s.clone();
    area.points.iter_mut().for_each(|p| *p = turned(*p, c, n));
    let b = Bounds::of(&area.points).0;
    let w = width as f64;
    let wide = t.offset(&area, -(width.wrapping_mul(2) as f32));
    let wide = t.offset(&wide, width.wrapping_mul(3) as f32);
    let inner = t.cut(Op::Intersection, &area, &wide, Fill::NonZero);
    let inner = t.offset(&inner, -((w * 0.5 - scale(overlap)) as f32));
    let walls = Lines::new(inner.iter().flat_map(|p| (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()]))).collect());

    let count = b[2].wrapping_sub(b[0]).wrapping_add(width).wrapping_sub(1) / width;
    let rows: Vec<Vec<Line>> = (0..count.max(0))
        .map(|i| {
            let x = whole32(b[0] as f64 + i as f64 * w);
            let met = walls.crossings((Pt::new(x, b[1]), Pt::new(x, b[3])));
            let half = |a: i32, b: i32| a.wrapping_add(b) / 2;
            met.windows(2)
                .map(|p| (p[0], p[1]))
                .filter(|(a, b)| walls.outside(Pt::new(half(a.x, b.x), half(a.y, b.y))) < 0)
                .filter(|(a, b)| a.y.wrapping_sub(b.y).wrapping_abs() > width)
                .collect()
        })
        .collect();
    let rows = without_shaking(rows);
    let filled = t.offset(&covered(&rows, width), 10.0);
    let mut open = t.cut_ex(Op::Difference, &area, &filled, Fill::NonZero);
    if overlap != 0.0 {
        open = t.offset_ex(&open, scale(overlap) as f32);
    }
    Begun { lines: rows.concat(), open, from: Pt::new(b[0], b[1]) }
}

#[derive(Clone, Copy, Default)]
struct State {
    skipped: i32,
    short: i32,
    /// Whether the first one lay next to a long line
    touches: bool,
    known: bool,
}
struct Node {
    line: Line,
    next: Vec<usize>,
    prev: Vec<usize>,
    gone: bool,
    state: State,
}
/// `filter_vibrating_extrusions`: takes out short lines next to short lines, for more than five rows or with nothing after them.
fn without_shaking(rows: Vec<Vec<Line>>) -> Vec<Vec<Line>> {
    // The numbers of the lines in each row
    let mut starts = vec![0];
    let mut all: Vec<Node> = vec![];
    for r in &rows {
        let none = |line: &Line| Node { line: *line, next: vec![], prev: vec![], gone: false, state: State::default() };
        all.extend(r.iter().map(none));
        starts.push(all.len());
    }
    let row = |i: usize| starts[i]..starts[i + 1];
    let short = |n: &Node| gap2(n.line.1, n.line.0).sqrt() < SHORT;
    let beside = |a: Line, b: Line| {
        let within = |y: i32, l: Line| l.0.y <= y && y <= l.1.y;
        within(a.0.y, b) || within(a.1.y, b) || within(b.0.y, a) || within(b.1.y, a)
    };
    for i in 1..rows.len() {
        for k in row(i) {
            for j in row(i - 1) {
                if beside(all[k].line, all[j].line) {
                    all[k].prev.push(j);
                    all[j].next.push(k);
                }
            }
        }
    }
    let can_go = |all: &[Node], k: usize| {
        let n = &all[k];
        short(n)
            && (n.state.short > 5
                || !n.prev.iter().any(|j| all[*j].state.touches) && n.next.iter().all(|j| all[*j].gone))
    };
    for i in 0..rows.len() {
        for k in row(i) {
            if !all[k].gone && short(&all[k]) {
                let touches = all[k].prev.iter().any(|j| !all[*j].gone && !short(&all[*j]));
                all[k].state = State { skipped: 0, short: 1, touches, known: true };
            }
        }
        for m in i..rows.len() {
            if m + 1 < rows.len() {
                row(m + 1).for_each(|k| all[k].state = State::default());
            }
            let mut any = false;
            for k in row(m) {
                if all[k].gone || !all[k].state.known {
                    continue;
                }
                any = true;
                let from = all[k].state;
                for j in all[k].next.clone() {
                    let long = !short(&all[j]);
                    if all[j].gone || long && from.skipped >= 2 {
                        continue;
                    }
                    let (count, skipped) = (from.short + !long as i32, from.skipped + long as i32);
                    let to = &mut all[j].state;
                    if to.known {
                        // The original has the number of short ones here.
                        to.skipped = to.skipped.max(count).min(skipped);
                        to.touches &= from.touches;
                    } else {
                        *to = State { skipped, short: count, touches: from.touches, known: true };
                    }
                }
                if can_go(&all, k) {
                    all[k].gone = true;
                    let mut todo: VecDeque<usize> = all[k].prev.iter().copied().filter(|j| !all[*j].gone).collect();
                    while let Some(j) = todo.pop_front() {
                        if can_go(&all, j) {
                            all[j].gone = true;
                            todo.extend(all[j].prev.iter().filter(|j| !all[**j].gone));
                        }
                    }
                }
            }
            if !any && m > i {
                // Nothing goes on from here. All states after it are clear, as they are in the next turn.
                break;
            }
        }
    }
    (0..rows.len()).map(|i| row(i).filter(|k| !all[*k].gone).map(|k| all[k].line).collect()).collect()
}

/// What the lines cover, as outlines around those that lie next to each other
fn covered(rows: &[Vec<Line>], width: i32) -> Shape {
    let half = (0.5 * width as f64).round() as i32;
    let side = width / 2;
    let near = (2.0 * width as f64) * (2.0 * width as f64);
    let mut out = Shape::default();
    let mut close = |(mut low, high): (Vec<Pt>, Vec<Pt>)| {
        low.extend(high.iter().rev());
        out.push(&low);
    };
    let mut now: Vec<(Vec<Pt>, Vec<Pt>)> = vec![];
    for row in rows {
        let row: Vec<Line> = row.iter().map(|(a, b)| (moved(*a, 0, -half), moved(*b, 0, half))).collect();
        let mut used = HashSet::new();
        let mut on = vec![];
        for (mut low, mut high) in now {
            let (l, h) = (low[low.len() - 1], high[high.len() - 1]);
            let from = row.partition_point(|s| s.1.y <= l.y);
            let to = row.partition_point(|s| s.0.y <= h.y);
            // The first one is taken even if it is not the one that was free.
            if (from..to).any(|k| !used.contains(&k)) {
                used.insert(from);
                for (list, last, next) in [(&mut low, l, row[from].0), (&mut high, h, row[from].1)] {
                    if gap2(last, next) >= near {
                        list.extend([moved(last, side, 0), moved(next, -side, 0)]);
                    }
                    list.push(next);
                }
                on.push((low, high));
            } else {
                low.push(moved(l, side, 0));
                high.push(moved(h, side, 0));
                close((low, high));
            }
        }
        for (_, (a, b)) in row.iter().enumerate().filter(|(k, _)| !used.contains(k)) {
            on.push((vec![moved(*a, -side, 0), *a], vec![moved(*b, -side, 0), *b]));
        }
        now = on;
    }
    now.into_iter().for_each(close);
    out
}

struct End {
    at: [f64; 2],
    line: usize,
    other: usize,
    first: bool,
    used: bool,
}
/// Joins straight lines and walls, puts them in order and turns them back by `angle`.
fn finish(mut all: Vec<Thick>, from: Pt, width: i32, angle: f64) -> Vec<Thick> {
    let w = width as f64;
    sort_by(&mut all, |l| {
        let b = Bounds::of(&l.points).0;
        (b[0], b[1])
    });
    let mut ends: Vec<End> = vec![];
    for (line, l) in all.iter().enumerate() {
        for (p, first) in [(l.first(), true), (l.last(), false)] {
            let other = ends.len() ^ 1;
            ends.push(End { at: [p.x as f64, p.y as f64], line, other, first, used: false });
        }
    }
    let mut straight: Vec<bool> = all
        .iter()
        .map(|l| l.points.len() == 2 && l.points[0].x == l.points[1].x && l.width[0] == w && l.width[1] == w)
        .collect();
    let tree = Tree::new(ends.iter().map(|e| e.at).collect());
    for i in 0..ends.len() {
        if ends[i].used {
            continue;
        }
        for j in tree.within(ends[i].at, w) {
            let (a, b) = (ends[i].line, ends[j].line);
            if ends[j].used || a == b || straight[a] && straight[b] {
                continue;
            }
            let ((to, a), (src, b)) = if a > b { ((i, a), (j, b)) } else { ((j, b), (i, a)) };
            straight[a] |= straight[b];
            // Only at the first point does the original look at the direction.
            let v = if ends[to].first { gap(all[a].points[0], all[a].points[1]) } else { (0.0, 0.0) };
            let u = if ends[src].first { gap(all[b].points[1], all[b].points[0]) } else { (0.0, 0.0) };
            if atan2(v.0 * u.1 - v.1 * u.0, v.0 * u.0 + v.1 * u.1).abs() > PI / 6.0 {
                continue;
            }
            for (end, line, first) in [(to, a, false), (src, b, true)] {
                if ends[end].first != first {
                    all[line].reverse();
                    ends[end].first = first;
                    let other = ends[end].other;
                    ends[other].first = !first;
                }
            }
            let (start, end) = (ends[to].other, ends[src].other);
            let more = Thick { ends: all[b].ends, ..std::mem::take(&mut all[b]) };
            all[b].ends = more.ends;
            join(&mut all[a], &more, |a, b| [a, b]);
            (ends[to].used, ends[src].used) = (true, true);
            (ends[start].line, ends[end].line) = (a, a);
            (ends[start].other, ends[end].other) = (end, start);
            break;
        }
    }
    all.retain(|l| !(l.length() < w && l.width.iter().all(|v| *v < w)));
    let all = in_order(all, from, w * 1.2);
    let near = (2.0 * w) * (2.0 * w);
    let mut out: Vec<Thick> = vec![];
    for mut l in all {
        let Some(tail) = out.last_mut() else {
            out.push(l);
            continue;
        };
        let last = tail.last();
        if gap2(last, l.last()) < gap2(last, l.first()) {
            l.reverse();
        }
        if gap2(last, l.first()) < near {
            join(tail, &l, |_, _| [w, w]);
        } else {
            out.push(l);
        }
    }
    let (c, n) = (cos(-angle), sin(-angle));
    for l in &mut out {
        l.points.iter_mut().for_each(|p| *p = turned(*p, c, n));
    }
    out
}
fn join(to: &mut Thick, l: &Thick, between: impl Fn(f64, f64) -> [f64; 2]) {
    to.width.extend(between(to.width[to.width.len() - 1], l.width[0]));
    to.points.extend(&l.points);
    to.width.extend(&l.width);
}

/// `sort_paths`: always on to the nearest one, but where two touch, the one that came first stays first.
fn in_order(mut all: Vec<Thick>, from: Pt, touch: f64) -> Vec<Thick> {
    let n = all.len();
    if n <= 1 {
        return all;
    }
    let trees: Vec<Lines> =
        all.iter().map(|l| Lines::new(l.points.windows(2).map(|p| (p[0], p[1])).collect())).collect();
    let bounds: Vec<[i32; 4]> = all.iter().map(|l| Bounds::of(&l.points).0).collect();
    let away = |p: Pt, b: [i32; 4]| {
        let out = |v: i32, low: i32, high: i32| (low as f64 - v as f64).max(v as f64 - high as f64).max(0.0);
        let (x, y) = (out(p.x, b[0], b[2]), out(p.y, b[1], b[3]));
        (x * x + y * y).sqrt()
    };
    let reaches = |a: usize, b: usize| {
        let near = |p: Pt| trees[b].distance(p) < touch;
        let lines = &trees[a].all;
        let end = lines[lines.len() - 1].1;
        // The original takes any distance but 0 from the bounds of the other one for the last point.
        lines.iter().any(|l| away(l.0, bounds[b]) < touch && near(l.0)) || away(end, bounds[b]) != 0.0 && near(end)
    };
    // How many have to come before each one, and which ones wait for it
    let mut waits = vec![0; n];
    let mut then: Vec<Vec<usize>> = vec![vec![]; n];
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (bounds[i], bounds[j]);
            let apart = |k: usize| 0.max(a[k].wrapping_sub(b[k + 2])).max(b[k].wrapping_sub(a[k + 2])) as f64;
            let (x, y) = (apart(0), apart(1));
            if (x * x + y * y).sqrt() < touch && (reaches(i, j) || reaches(j, i)) {
                waits[j] += 1;
                then[i].push(j);
            }
        }
    }
    let mut at = from;
    let mut out = Vec::with_capacity(n);
    let mut done = vec![false; n];
    for _ in 0..n {
        let mut best = (f64::MAX, None);
        for i in (0..n).filter(|i| waits[*i] == 0 && !done[*i]) {
            // Far more than what rounding could do
            if away(at, bounds[i]) <= best.0 + 1.0 {
                let d = trees[i].distance(at);
                if d < best.0 {
                    best = (d, Some(i));
                }
            }
        }
        let Some(i) = best.1 else { break };
        let mut l = std::mem::take(&mut all[i]);
        if gap2(l.last(), at) < gap2(l.first(), at) {
            l.reverse();
        }
        at = l.last();
        out.push(l);
        done[i] = true;
        then[i].iter().for_each(|j| waits[*j] -= 1);
    }
    out
}
