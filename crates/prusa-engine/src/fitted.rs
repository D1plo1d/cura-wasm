//! Lines of plastic made of straight lines and arcs, loops that are opened at their seams, and scarfs: PrusaSlicer's `SmoothPath`
//! and `add_scarf_seam`

use crate::arcs::{self, fit, nearest, split, Arcs, Near, Seg};
use crate::clipper::Pt;
use crate::geo::whole32;
use crate::lines::distance2;
use crate::math::{atan2, cos, sin};
use crate::plastic::{area, gap2, sub, How, Path};
use crate::print::Line;
use crate::seams::Seam;
use std::f64::consts::PI;

const fn nm(v: f64) -> f64 {
    v / 0.000001
}
/// Pieces of a line that are shorter are not written
pub const SHORT: f64 = nm(0.002);
/// Closer to a corner than that a seam is at the corner
const CORNER: f64 = nm(0.0015);

/// `SmoothPathElement`
#[derive(Clone, Debug)]
pub struct Piece {
    pub how: How,
    /// Over air: how far from the layer below at both ends, and how close to lines that curl up
    pub over: Option<[f32; 3]>,
    pub way: Arcs,
}
pub type Fitted = Vec<Piece>;

pub fn length(p: &Fitted) -> f64 {
    p.iter().fold(0.0, |l, e| l + arcs::length(&e.way))
}
fn longer(p: &Fitted, mut than: f64) -> bool {
    for w in p.iter().flat_map(|e| e.way.windows(2)) {
        than -= arcs::segment(&w[0], &w[1]);
        if than < 0.0 {
            return true;
        }
    }
    than < 0.0
}
/// The point so far from its start
fn sample(p: &Fitted, mut far: f64) -> Option<Pt> {
    if far < 0.0 {
        return None;
    }
    for e in p {
        match arcs::sample(&e.way, far) {
            Ok(p) => return Some(p),
            Err(rest) => far = rest,
        }
    }
    None
}
/// `clip_end`
pub fn clip(p: &mut Fitted, mut far: f64) {
    while far > 0.0 {
        let Some(last) = p.last_mut() else { return };
        far = arcs::clip(&mut last.way, far);
        let n = last.way.len();
        if n == 0 {
            p.pop();
            continue;
        }
        if n >= 2 && arcs::segment(&last.way[n - 2], &last.way[n - 1]) < SHORT {
            last.way.pop();
            if n - 1 < 2 {
                p.pop();
            }
        }
        return;
    }
}
pub fn reverse(p: &mut Fitted) {
    p.reverse();
    p.iter_mut().for_each(|e| arcs::reverse(&mut e.way));
}

/// `SmoothPathCache`: what is fitted already, by the numbers of lines that follow each other
#[derive(Default)]
pub struct Known(Vec<(u32, Vec<Arcs>)>);
impl Known {
    /// `percent`: how far arcs may be off, or 0 for none
    pub fn add<'a>(&mut self, lines: impl Iterator<Item = &'a Line>, tolerance: f64, percent: f64) {
        let mut all: Option<(u32, Vec<Arcs>)> = None;
        for l in lines {
            use crate::plastic::role::{INFILL, SOLID, SUPPORT};
            let is = |r: u16| l.how.role & r != 0;
            let coarse = if is(INFILL) && !is(SOLID) {
                3.0
            } else if is(SUPPORT) || is(crate::print::SKIRT) {
                4.0
            } else {
                1.0
            };
            let some = fit(&l.points, tolerance * coarse, percent);
            all.get_or_insert((l.id, vec![])).1.push(some);
        }
        self.0.extend(all);
    }
    fn get(&self, id: u32) -> Option<&Arcs> {
        self.0.iter().find_map(|(from, all)| all.get(id.checked_sub(*from)? as usize))
    }
    /// `resolve_or_fit`. `turned`: the other way round
    pub fn piece(&self, l: &Line, turned: bool, resolution: f64) -> Piece {
        let mut way = self.get(l.id).cloned().unwrap_or_else(|| fit(&l.points, resolution, 0.0));
        if turned {
            arcs::reverse(&mut way);
        }
        Piece { how: l.how, over: l.over, way }
    }
    pub fn row(&self, l: &[Line], turned: bool, resolution: f64) -> Fitted {
        let one = |l| self.piece(l, turned, resolution);
        if turned {
            l.iter().rev().map(one).collect()
        } else {
            l.iter().map(one).collect()
        }
    }
    /// `resolve_or_fit_split_with_seam`: a loop that begins at a point
    pub fn opened(&self, l: &[Line], turned: bool, resolution: f64, seam: Pt) -> Fitted {
        let mut out = self.row(l, turned, resolution);
        let mut best = Near::default();
        let mut which = None;
        for (i, e) in out.iter().enumerate() {
            let now = nearest(&e.way, seam, best.far2);
            if now.segment.is_some() {
                (best, which) = (now, Some(i));
                if now.far2 == 0.0 {
                    break;
                }
            }
        }
        let Some(k) = which else { return out };
        let (first, second) = split(&out[k].way, &best, CORNER);
        if second.is_empty() {
            out.rotate_left(k + 1);
            return out;
        }
        out.rotate_left(k);
        let (how, over) = (out[0].how, out[0].over);
        out[0].way = second;
        if !first.is_empty() {
            let n = out.len() - 1;
            if alike(&out[n], &how, over) {
                let last = &mut out[n].way;
                last.extend_from_slice(&first[1..]);
            } else {
                out.push(Piece { how, over, way: first });
            }
        }
        out
    }
}
/// `operator==` of `ExtrusionAttributes`
fn alike(e: &Piece, how: &How, over: Option<[f32; 3]>) -> bool {
    // Without a layer below both are endless, and the difference is not a number.
    let far = |a: f32, b: f32| (a - b).abs() > f32::EPSILON;
    let (a, b) = (&e.how, how);
    let flow = a.volume == b.volume && a.width == b.width && a.height == b.height && a.role == b.role;
    flow && match (e.over, over) {
        (None, None) => true,
        (Some(a), Some(b)) => a.into_iter().zip(b).all(|(a, b)| !far(a, b)),
        _ => false,
    }
}
/// `ExtrusionLoop::is_clockwise`
pub fn clockwise(l: &[Line]) -> bool {
    let paths: Vec<Path> = l.iter().map(|l| Path { points: l.points.clone(), how: l.how }).collect();
    area(&paths) < 0.0
}

/// How to make a scarf, a seam where the end lies on a slanted start
#[derive(Clone, Copy)]
pub struct Scarf {
    pub longest_piece: f64,
    pub start_height: f64,
    pub whole_loop: bool,
}
const BROKEN: &str = "Could not split path!";
/// `split_paths`: cuts a line in two at a point after that one
fn cut(l: &mut Vec<Line>, k: usize, after: usize, at: Pt) -> Result<(), String> {
    let line = &l[k];
    if after + 1 >= line.points.len() {
        return Err(BROKEN.into());
    }
    let mut a = line.points[..=after].to_vec();
    a.push(at);
    let mut b = vec![at];
    b.extend_from_slice(&line.points[after + 1..]);
    // Not one of those that are known
    let new = |points| Line { points, id: u32::MAX, ..*line };
    let two = [new(a), new(b)];
    l.splice(k..=k, two);
    Ok(())
}
/// `split_with_seam`: a loop opened there, and how many of its pieces belong to the start of a scarf
pub fn with_seam(
    l: &[Line],
    seam: Seam,
    scarf: &Scarf,
    turned: bool,
    known: &Known,
    resolution: f64,
) -> Result<(Fitted, usize), String> {
    if l.first().is_none_or(|l| l.points.is_empty()) {
        return Ok((vec![], 0));
    }
    let (from, to, before) = match seam {
        Seam::Scarf { from, to, before_to } if from != to || scarf.whole_loop => (from, to, before_to),
        Seam::At(at) | Seam::Scarf { from: at, .. } => return Ok((known.opened(l, turned, resolution, at), 0)),
    };
    // Where it ends
    let mut l: Vec<Line> = l.iter().map(|l| Line { points: l.points.clone(), id: u32::MAX, ..*l }).collect();
    let mut start = 0;
    let k = l.iter().position(|p| {
        let here = before.wrapping_sub(start) < p.points.len();
        if !here {
            start += p.points.len();
        }
        here
    });
    let mut k = k.ok_or("Failed translating global path index!")?;
    let mut after = before - start;
    if after + 1 == l[k].points.len() {
        if (k as i64) < l.len() as i64 - 2 {
            (k, after) = (k + 1, 0);
        } else if after == 0 {
            return Err(BROKEN.into());
        } else {
            after -= 1;
        }
    }
    cut(&mut l, k, after, to)?;
    l.rotate_left(k + 1);
    if turned {
        l.reverse();
        l.iter_mut().for_each(|p| p.points.reverse());
    }
    // Where it begins
    let near = nm(0.01) as i32 as f64;
    let near = near * near;
    let find = || {
        l.iter().enumerate().rev().find_map(|(k, p)| {
            let on = |i: &usize| distance2(from, (p.points[i + 1], p.points[*i])) < near;
            (0..p.points.len() - 1).rev().find(on).map(|i| (k, i, from))
        })
    };
    if !scarf.whole_loop && l.iter().any(|p| p.points.len() < 2) {
        return Err("Invalid path: less than two points".into());
    }
    let place = if scarf.whole_loop { None } else { find() };
    let (k, after, at) = place.unwrap_or((0, 0, l[0].points[0]));
    cut(&mut l, k, after, at)?;
    let count = l.len() - k - 1;
    l.rotate_left(k + 1);
    let most = nm(scarf.longest_piece);
    for p in &mut l[..count] {
        p.points = no_longer(&p.points, most);
    }
    l.extend_from_within(..count);
    // `elevate_scarf`
    let plain = |l: &[Line]| -> Fitted {
        let one = |p: &Line| Piece { how: p.how, over: p.over, way: p.points.iter().map(|p| Seg::to(*p)).collect() };
        l.iter().map(one).collect()
    };
    let mut out = plain(&l[..count]);
    let h = scarf.start_height;
    along(&mut out, |s, part| {
        (s.plastic, s.height) = match part {
            Some(t) if t >= 1.0 => (1.0, 1.0),
            Some(t) => (t as f32, (h + t * (1.0 - h)) as f32),
            None => (0.0, h as f32),
        }
    });
    let n = l.len() - count;
    out.extend(Known::default().row(&l[count..n], false, CORNER));
    let mut last = plain(&l[n..]);
    along(&mut last, |s, part| {
        s.plastic = match part {
            Some(t) if t >= 1.0 => 0.0,
            Some(t) => (1.0 - t) as f32,
            None => 1.0,
        }
    });
    out.extend(last);
    Ok((out, count))
}
/// Tells for each point how much of the way is behind it. None for the first
fn along(p: &mut Fitted, f: impl Fn(&mut Seg, Option<f64>)) {
    let step = |last: &mut Option<Pt>, at: Pt| last.replace(at).map(|l| gap2(at, l).sqrt());
    let mut last = None;
    let mut all = 0.0;
    if p.first().is_some_and(|e| !e.way.is_empty()) {
        for s in p.iter().flat_map(|e| &e.way) {
            all += step(&mut last, s.at).unwrap_or(0.0);
        }
    }
    let mut last = None;
    let mut far = 0.0;
    for s in p.iter_mut().flat_map(|e| &mut e.way) {
        match step(&mut last, s.at) {
            None => f(s, None),
            Some(d) => {
                far += d;
                f(s, Some(if far >= all { 1.0 } else { far / all }));
            }
        }
    }
}
/// `ensure_max_distance`
fn no_longer(p: &[Pt], most: f64) -> Vec<Pt> {
    if p.len() < 2 {
        return p.to_vec();
    }
    let mut out = vec![p[0]];
    for w in p.windows(2) {
        let far = gap2(w[1], w[0]).sqrt();
        if far > most {
            let n = (far / most).ceil() as usize as i32;
            let by = (w[1].x.wrapping_sub(w[0].x) / n, w[1].y.wrapping_sub(w[0].y) / n);
            let at =
                |i: i32| Pt::new(w[0].x.wrapping_add(i.wrapping_mul(by.0)), w[0].y.wrapping_add(i.wrapping_mul(by.1)));
            out.extend((1..n).map(at));
        }
        out.push(w[1]);
    }
    out
}

/// `wipe_hide_seam`: where to go from the end of a loop so that its seam is hidden
pub fn hide_seam(p: &Fitted, turned: bool, far: f64) -> Option<Pt> {
    if !longer(p, 2.5 * far) {
        return None;
    }
    let now = p.last()?.way.last()?.at;
    let next = p.first()?.way.first()?.at;
    let v = sub(next, now);
    let rest = far - (v.0 * v.0 + v.1 * v.1).sqrt();
    if rest > 0.0 {
        sample(p, rest)?;
    }
    let before = sub(sample(p, far)?, now);
    // `angle`
    let turn = v.0 * before.1 - v.1 * before.0;
    let mut a = atan2(turn, v.0 * before.0 + v.1 * before.1);
    if turned {
        if a > 0.0 {
            a -= 2.0 * PI;
        }
    } else if a < 0.0 {
        a += 2.0 * PI;
    }
    let l2 = v.0 * v.0 + v.1 * v.1;
    let u = if l2 > 0.0 { (v.0 / l2.sqrt(), v.1 / l2.sqrt()) } else { v };
    let (s, c) = (sin(a), cos(a));
    let w = (c * u.0 + -s * u.1, s * u.0 + c * u.1);
    Some(Pt::new(now.x.wrapping_add(whole32(w.0 * far)), now.y.wrapping_add(whole32(w.1 * far))))
}
