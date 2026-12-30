//! Cuts lines into pieces where they go into other regions: PrusaSlicer's `Algorithm::LineSegmentation`

use crate::arachne::Junction;
use crate::clipper::{Clipper, Fill, Kind, Op, Outlines, Pt, Pz};
use crate::geo::whole32;
use crate::ops::Islands;
use crate::plastic::{gap2, sub};
use boostvoronoi::utils::sort::sort;

/// A place on a line: which of its parts, and how far along that
type Place = (usize, f64);
/// Until where which region goes, 0 for none of them
#[derive(Clone, Copy)]
struct Span {
    from: Place,
    to: Place,
    region: usize,
}
fn before(a: Place, b: Place) -> bool {
    a.0 < b.0 || a.0 == b.0 && a.1 < b.1
}
impl Span {
    fn meets(&self, o: &Span) -> bool {
        before(o.from, self.to) && before(self.from, o.to)
    }
    fn holds(&self, o: &Span) -> bool {
        self.meets(o) && !before(o.from, self.from) && !before(self.to, o.to)
    }
}

// What the third number of a point says: whether it is of a region, whether it is new, and which part of the line it is on.
const CLIP: i32 = i32::MIN;
const NEW: i32 = 1 << 30;
fn part(z: i32) -> i32 {
    z & (NEW - 1)
}

/// `project_point_on_line`: how far along the line, and the square of how far from it
fn project(a: Pt, b: Pt, p: Pt) -> (f64, f64) {
    let (v, q) = (sub(b, a), sub(p, a));
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 <= 0.0 {
        return (f64::MAX, f64::MAX);
    }
    let along = q.0 * v.0 + q.1 * v.1;
    let t = (along / l2).clamp(0.0, 1.0);
    if along < 0.0 || along > l2 {
        return (t, f64::MAX);
    }
    let d = (t * v.0 - q.0, t * v.1 - q.1);
    (t, d.0 * d.0 + d.1 * d.1)
}
fn nearest(line: &[Pt], p: Pt) -> Option<usize> {
    let mut best = (f64::MAX, None);
    for (i, w) in line.windows(2).enumerate() {
        let d = project(w[0], w[1], p).1;
        if d <= 100.0 * 100.0 {
            return Some(i);
        }
        if d < best.0 {
            best = (d, Some(i));
        }
    }
    best.1
}
/// `create_line_region_range`
fn span(mut found: Vec<Pz>, line: &[Pt], region: usize) -> Option<Span> {
    if found.len() < 2 {
        return None;
    }
    for p in found.iter_mut().filter(|p| p.z & CLIP != 0) {
        p.z = nearest(line, p.flat())? as i32 | NEW;
    }
    let back = found.windows(2).any(|w| {
        let (a, b) = (part(w[0].z), part(w[1].z));
        let at = line[b as usize];
        a > b || a == b && gap2(w[0].flat(), at) > gap2(w[1].flat(), at)
    });
    if back {
        found.reverse();
    }
    let place = |p: Pz| {
        let i = part(p.z) as usize;
        let t = if p.z & NEW != 0 { project(line[i], line[i + 1], p.flat()).0 } else { 0.0 };
        (t != f64::MAX).then_some((i, t))
    };
    Some(Span { from: place(found[0])?, to: place(found[found.len() - 1])?, region })
}
/// `subject_segmentation`
fn spans(line: &[Pt], regions: &[&Islands]) -> Vec<Span> {
    let path: Vec<Pz> = line.iter().enumerate().map(|(i, p)| p.at(i as i32)).collect();
    let mut all = vec![];
    for (k, area) in regions.iter().enumerate() {
        let mut c = Clipper::<i32>::new();
        c.collinear = true;
        c.fill = Some(Box::new(|_, e, at| {
            let (a, b) = if (e[0].z | e[1].z) & CLIP == 0 { (e[0].z, e[1].z) } else { (e[2].z, e[3].z) };
            if (a | b) & CLIP == 0 {
                at.z = part(a).min(part(b)) | NEW;
            }
        }));
        c.add_path(&path, Kind::Subject, false);
        for p in area.shape.iter() {
            let p: Vec<Pz> = p.iter().map(|p| p.at(CLIP)).collect();
            c.add_path(&p, Kind::Clip, true);
        }
        let mut found = Outlines::<i32>::default();
        c.execute_tree(Op::Intersection, Fill::NonZero, Fill::NonZero, &mut found);
        all.extend(found.iter().filter_map(|(_, p)| span(p.to_vec(), line, k + 1)));
    }
    if all.is_empty() {
        return all;
    }
    sort(&mut all, |a, b| before(a.from, b.from));
    // Those that overlap give way to each other.
    for i in 1..all.len() {
        let (last, this) = (all[i - 1], all[i]);
        if last.holds(&this) {
            all[i] = last;
            all[i - 1].to = last.from;
        } else if last.meets(&this) {
            all[i].from = last.to;
        }
    }
    let mut out = vec![];
    let mut at = (0, 0.0);
    for s in all.iter().filter(|s| s.from != s.to) {
        if at != s.from {
            out.push(Span { from: at, to: s.from, region: 0 });
        }
        out.push(*s);
        at = s.to;
    }
    let count = line.len() - 1;
    if at != (count - 1, 1.0) && at != (count, 0.0) {
        out.push(Span { from: at, to: (count - 1, 1.0), region: 0 });
    }
    out
}

/// The pieces of a line, each with the number of its region, from 1, or 0 for those in none
pub fn cut(line: &[Junction], regions: &[&Islands]) -> Vec<(Vec<Junction>, usize)> {
    let points: Vec<Pt> = line.iter().map(|j| j.p).collect();
    let spans = spans(&points, regions);
    if spans.len() < 2 {
        return vec![(line.to_vec(), spans.first().map_or(0, |s| s.region))];
    }
    let between = |(i, t): Place| {
        let (a, b) = (line[i], line[i + 1]);
        let of = |a: i32, b: i32| whole32((1.0 - t) * a as f64 + t * b as f64);
        Junction { p: Pt::new(of(a.p.x, b.p.x), of(a.p.y, b.p.y)), w: of(a.w, b.w), ..a }
    };
    let piece = |s: &Span| {
        let mut out = vec![if s.from.1 == 0.0 { line[s.from.0] } else { between(s.from) }];
        out.extend(&line[(s.from.0 + 1).min(s.to.0 + 1)..=s.to.0]);
        out.push(match s.to.1 {
            0.0 => line[s.to.0],
            1.0 => line[s.to.0 + 1],
            _ => between(s.to),
        });
        (out, s.region)
    };
    spans.iter().map(piece).collect()
}
