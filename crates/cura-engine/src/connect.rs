//! `PolygonConnector`: makes one long loop of loops that lie next to each other, so that there is less travel.

use crate::arachne::{Junction, Line};
use crate::geo::*;

/// Corners of outlines and of walls
pub trait Corner: Copy {
    fn p(&self) -> Pt;
    /// `own`: for outlines, which are as wide everywhere
    fn width(&self, own: C) -> C;
    fn new(p: Pt, width: C) -> Self;
    /// Whether what ends where it starts is a loop, and not everything
    const OPEN: bool;
}

impl Corner for Pt {
    fn p(&self) -> Pt {
        *self
    }
    fn width(&self, own: C) -> C {
        own
    }
    fn new(p: Pt, _: C) -> Pt {
        p
    }
    const OPEN: bool = false;
}

impl Corner for Junction {
    fn p(&self) -> Pt {
        self.p
    }
    fn width(&self, _: C) -> C {
        self.w as C
    }
    fn new(p: Pt, width: C) -> Junction {
        Junction { p, w: width as i32, inset: 1 }
    }
    const OPEN: bool = true;
}

/// `PolygonConnection`: from a side of one loop to a side of another
#[derive(Clone, Copy)]
struct Link {
    from: (usize, Pt),
    to: (usize, Pt),
}

struct Connector {
    width: C,
}

/// How far apart loops may be, in line widths
const GAP: f64 = 0.5;

/// The side that starts at a corner
fn side<V: Corner>(l: &[V], i: usize) -> (V, V) {
    (l[i], l[(i + 1) % l.len()])
}

impl Connector {
    /// `interpolateWidth`, which counts without a sign
    fn width_at<V: Corner>(&self, at: Pt, (a, b): (V, V)) -> C {
        let all = dist(a.p(), b.p());
        if all == 0 {
            return a.width(self.width);
        }
        let on = dist(at, a.p());
        let part = |w: C, l: C| (((w * l) as u64).wrapping_add(all as u64 / 2) / all as u64) as C;
        part(b.width(self.width), on).wrapping_add(part(a.width(self.width), all - on))
    }

    /// `walkUntilDistanceFromLine`
    fn walk<V: Corner>(&self, l: &[V], start: usize, d: C, a: Pt, b: Pt, ahead: bool) -> Option<(Pt, usize)> {
        let n = l.len();
        let long = dist(a, b);
        if long == 0 {
            return None;
        }
        let step = |i: usize, ahead: bool| if ahead { (i + 1) % n } else { (i + n - 1) % n };
        let off = |p: Pt| sub(a, b).cross(sub(a, p)) / long;
        let mut i = step(start, ahead);
        while i != start {
            let p = l[i].p();
            let far = off(p);
            if far.abs() >= d {
                let k = step(i, !ahead);
                let q = l[k].p();
                let near = off(q);
                if near != far {
                    let at = |d: C| (d - near) as f64 / (far - near) as f64;
                    if let Some(t) = [at(d), at(-d)].into_iter().find(|t| (0.0..1.0).contains(t)) {
                        return Some((add(q, sub(p, q).times(t)), if ahead { k } else { i }));
                    }
                }
            }
            i = step(i, ahead);
        }
        None
    }

    /// `getSecondConnection`: the way back, a line further on
    fn second<V: Corner>(&self, f: &[V], t: &[V], first: Link, d: C) -> Option<Link> {
        let (a, b) = (first.from.1, first.to.1);
        let from = [true, false].map(|ahead| self.walk(f, first.from.0, d, a, b, ahead));
        let to = [true, false].map(|ahead| self.walk(t, first.to.0, d, a, b, ahead));
        let mut best = None;
        let mut least = C::MAX;
        for p in from.into_iter().flatten() {
            let own = left_of(b, a, p.0) > 0;
            for q in to.into_iter().flatten() {
                if (left_of(q.0, a, p.0) > 0) != own {
                    continue;
                }
                let gap = dist(q.0, p.0) - self.width_at(p.0, side(f, p.1)) / 2 - self.width_at(q.0, side(t, q.1)) / 2;
                if (gap as f64) < GAP * self.width as f64 && gap < least {
                    best = Some(Link { from: (p.1, p.0), to: (q.1, q.0) });
                    least = gap;
                }
            }
        }
        best
    }

    /// `getBridge`: the loop that is the closest to `f`, and how to get there and back
    fn bridge<V: Corner>(&self, f: &[V], others: &[Vec<V>]) -> Option<(usize, Link, Link)> {
        let own = self.width;
        let gap = own as f64 * GAP;
        let mut least = gap as C;
        let mut best = None;
        for (k, t) in others.iter().enumerate().filter(|(_, t)| closed(t)) {
            for i in 0..t.len() {
                let (t0, t1) = side(t, i);
                let (tw, thin_t) = (t0.width(own), t0.width(own).min(t1.width(own)));
                for j in 0..f.len() {
                    let (f0, f1) = side(f, j);
                    let (fw, thin_f) = (f0.width(own), f0.width(own).min(f1.width(own)));
                    if ((dist_line(f0.p(), t0.p(), t1.p()) - fw - thin_t) as f64) < gap {
                        let p = closest_on_segment(f0.p(), t0.p(), t1.p());
                        if p == t1.p() {
                            continue;
                        }
                        let w = self.width_at(p, (t0, t1));
                        let d = dist(p, f0.p()) - fw - w;
                        if d < least {
                            let a = Link { from: (j, f0.p()), to: (i, p) };
                            if let Some(b) = self.second(f, t, a, (w + fw) / 2) {
                                (least, best) = (d, Some((k, a, b)));
                            }
                        }
                    }
                    if ((dist_line(t0.p(), f0.p(), f1.p()) - thin_f - tw) as f64) < gap {
                        let p = closest_on_segment(t0.p(), f0.p(), f1.p());
                        if p == f1.p() {
                            continue;
                        }
                        let w = self.width_at(p, (f0, f1));
                        let d = dist(p, t0.p()) - w - tw;
                        if d < least {
                            let a = Link { from: (j, p), to: (i, t0.p()) };
                            if let Some(b) = self.second(f, t, a, (tw + w) / 2) {
                                (least, best) = (d, Some((k, a, b)));
                            }
                        }
                    }
                }
            }
        }
        best.map(|(k, a, b)| if left_of(b.from.1, a.from.1, a.to.1) > 0 { (k, b, a) } else { (k, a, b) })
    }

    /// `connectPolygonsAlongBridge`
    fn join<V: Corner>(&self, f: &[V], t: &[V], a: Link, b: Link) -> Vec<V> {
        let mut out = vec![];
        let n = f.len();
        out.push(V::new(b.from.1, self.width_at(b.from.1, side(f, b.from.0))));
        let mut ahead = if a.from.0 == b.from.0 {
            let (with, against) = both_ways(side(f, b.from.0), a.from.1, b.from.1);
            with < against
        } else {
            (b.from.0 + n - a.from.0) % n < (a.from.0 + n - b.from.0) % n
        };
        let step = |i: usize, n: usize, ahead: bool| if ahead { (i + 1) % n } else { (i + n - 1) % n };
        let first = if ahead { (b.from.0 + 1) % n } else { b.from.0 % n };
        let mut last = a.from.0;
        if first == last {
            last = step(last, n, !ahead);
        }
        let end = step(last, n, ahead);
        let mut i = first;
        loop {
            out.push(f[i]);
            i = step(i, n, ahead);
            if i == end {
                break;
            }
        }
        out.push(V::new(a.from.1, self.width_at(a.from.1, side(f, a.from.0))));
        let n = t.len();
        out.push(V::new(a.to.1, self.width_at(a.to.1, side(t, a.to.0))));
        ahead = if a.to.0 == b.to.0 {
            let (with, against) = both_ways(side(t, b.to.0), a.to.1, b.to.1);
            with > against
        } else {
            (a.to.0 + n - b.to.0) % n < (b.to.0 + n - a.to.0) % n
        };
        let from = |i: usize| if ahead { (i + 1) % n } else { i };
        let end = from(b.to.0);
        i = from(a.to.0);
        loop {
            out.push(t[i]);
            i = step(i, n, ahead);
            if i == end {
                break;
            }
        }
        out.push(V::new(b.to.1, self.width_at(b.to.1, side(t, b.to.0))));
        if out[out.len() - 1].p() != out[0].p() {
            out.push(V::new(out[0].p(), out[0].width(self.width)));
        }
        out
    }

    /// `connectGroup`. The number that comes with each is that of the one it was, or none if it is made of several.
    fn group<V: Corner>(&self, mut rest: Vec<Vec<V>>, mut names: Vec<Option<usize>>) -> Vec<(Vec<V>, Option<usize>)> {
        let mut out = vec![];
        while let (Some(l), Some(name)) = (rest.pop(), names.pop()) {
            match if rest.is_empty() || !closed(&l) { None } else { self.bridge(&l, &rest) } {
                Some((k, a, b)) => {
                    rest[k] = self.join(&l, &rest[k], a, b);
                    names[k] = None;
                }
                None => out.push((l, name)),
            }
        }
        out
    }
}

/// How far the way from `a` to `b` is from that along a side, in its direction and against it, squared
fn both_ways<K: Corner>((v, w): (K, K), a: Pt, b: Pt) -> (C, C) {
    let (d, ab) = (sub(w.p(), v.p()), sub(b, a));
    let long = |s: C| V { x: s * d.x - ab.x, y: s * d.y - ab.y }.len2();
    (long(1), long(-1))
}

fn closed<V: Corner>(l: &[V]) -> bool {
    !V::OPEN || dist2(l[0].p(), l[l.len() - 1].p()) < 25
}

/// The last part of `Infill::generate`, for `connect_polygons`
pub fn connect(rings: &mut Shape, shut: &mut Vec<bool>, walls: &mut Vec<Vec<Line>>, width: C) {
    let c = Connector { width };
    let own: Vec<(Poly, bool)> = rings.0.drain(..).zip(shut.drain(..)).collect();
    let own = own.into_iter().filter(|(p, s)| length(p, !s) >= width * 2);
    let (own, was): (Vec<Poly>, Vec<bool>) = own.unzip();
    let names = (0..own.len()).map(Some).collect();
    for (p, name) in c.group(own, names) {
        rings.0.push(p);
        shut.push(name.is_some_and(|i| was[i]));
    }
    let mut lines: Vec<Line> = std::mem::take(walls).into_iter().flatten().collect();
    let names = (0..lines.len()).map(Some).collect();
    let own = lines.iter_mut().map(|l| std::mem::take(&mut l.j)).collect();
    let made = c.group(own, names).into_iter().map(|(j, name)| match name {
        Some(i) => Line { j, ..lines[i].clone() },
        None => Line { j, inset: 1, odd: false, closed: true },
    });
    let made = made.collect();
    walls.push(made);
}
