//! Which way to go: short travels that stay inside the part (`Comb`, `LinePolygonsCrossings`)
//! and a short order to print things in (`PathOrderOptimizer`).

use crate::geo::*;

/// An area to stay inside of, with its sides in small groups that are quick to rule out.
pub struct Region {
    pub shape: Shape,
    groups: Vec<(Box2, u32, u32, u32)>,
}

const GROUP: usize = 12;

impl Region {
    pub fn new(shape: Shape) -> Region {
        let mut groups = vec![];
        for (i, p) in shape.0.iter().enumerate() {
            for s in (0..p.len()).step_by(GROUP) {
                let e = (s + GROUP).min(p.len());
                let mut b = Box2::of(&p[s..e]);
                b.add(p[e % p.len()]);
                groups.push((b, i as u32, s as u32, e as u32));
            }
        }
        Region { shape, groups }
    }

    /// Calls `f` with (outline, side, how far along `a`-`b`) for every side that is crossed.
    fn crossings(&self, a: Pt, b: Pt, mut f: impl FnMut(usize, usize, f64) -> bool) {
        let ab = sub(b, a);
        let own = Box2::of(&[a, b]);
        for &(bounds, i, s, e) in &self.groups {
            if !bounds.hit(&own) {
                continue;
            }
            let p = &self.shape.0[i as usize];
            let mut u = p[s as usize];
            let mut cu = ab.cross(sub(u, a));
            for k in s as usize..e as usize {
                let v = p[(k + 1) % p.len()];
                let cv = ab.cross(sub(v, a));
                if (cu > 0) != (cv > 0) {
                    let uv = sub(v, u);
                    let d = ab.cross(uv);
                    if d != 0 {
                        let t = sub(u, a).cross(uv) as f64 / d as f64;
                        if (0.0..=1.0).contains(&t) && !f(i as usize, k, t) {
                            return;
                        }
                    }
                }
                (u, cu) = (v, cv);
            }
        }
    }

    pub fn blocks(&self, a: Pt, b: Pt) -> bool {
        let mut hit = false;
        self.crossings(a, b, |_, _, _| {
            hit = true;
            false
        });
        hit
    }

    /// The nearest spot on the edge, a little way into the region, if one is near enough.
    pub fn move_inside(&self, p: Pt, max: C, depth: C) -> Option<Pt> {
        let near = Box2::of(&[p]).grow(max);
        let mut best: Option<(C, Pt, V)> = None;
        for &(bounds, i, s, e) in &self.groups {
            if !bounds.hit(&near) {
                continue;
            }
            let q = &self.shape.0[i as usize];
            for k in s as usize..e as usize {
                let (a, b) = (q[k], q[(k + 1) % q.len()]);
                let c = closest_on_segment(p, a, b);
                let d = dist2(p, c);
                if d <= max * max && best.as_ref().is_none_or(|b| d < b.0) {
                    best = Some((d, c, sub(b, a).left()));
                }
            }
        }
        best.map(|(_, c, n)| add(c, n.normal(depth)))
    }

    /// A way from `a` to `b` along the edges that are in between. Both must be inside, or both
    /// outside. Leaves out `a` and `b` themselves.
    pub fn route(&self, a: Pt, b: Pt, inside: bool) -> Option<Vec<Pt>> {
        // For each outline: where the straight line first and last crosses it
        let mut met: Vec<(usize, (usize, f64), (usize, f64))> = vec![];
        self.crossings(a, b, |i, s, t| {
            match met.iter_mut().find(|m| m.0 == i) {
                Some(m) => {
                    if t < m.1 .1 {
                        m.1 = (s, t);
                    }
                    if t > m.2 .1 {
                        m.2 = (s, t);
                    }
                }
                None => met.push((i, (s, t), (s, t))),
            }
            true
        });
        if met.is_empty() {
            return Some(vec![]);
        }
        met.sort_by(|x, y| x.1 .1.total_cmp(&y.1 .1));
        let ab = sub(b, a);
        let mut way = vec![a];
        let mut done = -1.0;
        for (i, first, last) in met {
            if first.1 <= done || first.0 == last.0 && first.1 == last.1 {
                continue;
            }
            done = last.1;
            let p = &self.shape.0[i];
            let n = p.len();
            let at = |t: f64| add(a, V { x: (ab.x as f64 * t) as C, y: (ab.y as f64 * t) as C });
            // Keep clear of the edge itself by a hair, or every step would count as crossing it.
            let side = if inside { 1 } else { -1 };
            let off = |k: usize| {
                let (u, v, w) = (p[(k + n - 1) % n], p[k], p[(k + 1) % n]);
                let m = sub(v, u).left().normal(1000);
                let o = sub(w, v).left().normal(1000);
                let s = V { x: m.x + o.x, y: m.y + o.y };
                let flat = m.dot(o) as f64 / 1e6;
                add(v, s.normal((side as f64 * 15.0 / ((1.0 + flat) / 2.0).max(0.1).sqrt()) as C))
            };
            let back = ab.normal(15);
            let start = add(at(first.1), V { x: -back.x, y: -back.y });
            let end = add(at(last.1), back);
            // Around either way, whichever is shorter
            let go = |forward: bool| -> (Vec<Pt>, C) {
                let mut v = vec![start];
                let mut k = first.0;
                for _ in 0..n {
                    if k == last.0 {
                        break;
                    }
                    if forward {
                        k = (k + 1) % n;
                        v.push(off(k));
                    } else {
                        v.push(off(k));
                        k = (k + n - 1) % n;
                    }
                }
                v.push(end);
                let l = length(&v, false);
                (v, l)
            };
            let (f, r) = (go(true), go(false));
            way.extend(if f.1 <= r.1 { f.0 } else { r.0 });
        }
        way.push(b);
        // Cut corners wherever the straight line is free.
        let mut out = vec![a];
        let mut i = 0;
        while i + 1 < way.len() {
            let mut next = i + 1;
            let mut step = 1;
            // Look further and further ahead while it stays free.
            while next + step < way.len() && !self.blocks(way[i], way[next + step]) {
                next += step;
                step *= 2;
            }
            while step > 1 {
                step /= 2;
                if next + step < way.len() && !self.blocks(way[i], way[next + step]) {
                    next += step;
                }
            }
            out.push(way[next]);
            i = next;
        }
        out.pop();
        out.remove(0);
        Some(out)
    }
}

/// Spots to visit, each time the closest one left.
pub struct Nearest {
    cell: C,
    min: Pt,
    w: C,
    h: C,
    start: Vec<u32>,
    items: Vec<(Pt, u32)>,
    gone: Vec<bool>,
    left: usize,
}

impl Nearest {
    pub fn new(points: &[Pt]) -> Nearest {
        let b = Box2::of(points);
        let (w, h) = if b.empty() {
            (1, 1)
        } else {
            (b.max.x as C - b.min.x as C + 1, b.max.y as C - b.min.y as C + 1)
        };
        let cell = (((w * h) as f64 / points.len().max(1) as f64 * 2.0).sqrt() as C).max(w.max(h) / 512).max(100);
        let (w, h) = (w / cell + 1, h / cell + 1);
        let at = |p: Pt| ((p.y as C - b.min.y as C) / cell * w + (p.x as C - b.min.x as C) / cell) as usize;
        let mut start = vec![0u32; (w * h) as usize + 1];
        points.iter().for_each(|&p| start[at(p) + 1] += 1);
        for i in 1..start.len() {
            start[i] += start[i - 1];
        }
        let mut fill = start.clone();
        let mut items = vec![(Pt { x: 0, y: 0 }, 0); points.len()];
        for (i, &p) in points.iter().enumerate() {
            let k = at(p);
            items[fill[k] as usize] = (p, i as u32);
            fill[k] += 1;
        }
        Nearest { cell, min: b.min, w, h, start, items, gone: vec![false; points.len()], left: points.len() }
    }
    pub fn remove(&mut self, i: usize) {
        if !std::mem::replace(&mut self.gone[i], true) {
            self.left -= 1;
        }
    }
    pub fn find(&self, p: Pt) -> Option<usize> {
        if self.left == 0 {
            return None;
        }
        let cx = (p.x as C - self.min.x as C).div_euclid(self.cell);
        let cy = (p.y as C - self.min.y as C).div_euclid(self.cell);
        let mut best: Option<(C, u32)> = None;
        // Rings of cells, starting where the first can be in reach
        let first = (-cx).max(cx - self.w + 1).max(-cy).max(cy - self.h + 1).max(0);
        let last = cx.abs().max((self.w - cx).abs()).max(cy.abs()).max((self.h - cy).abs());
        for r in first..=last {
            if best.is_some_and(|b| b.0 <= (r - 1).max(0) * (r - 1).max(0) * self.cell * self.cell) {
                break;
            }
            for y in (cy - r).max(0)..=(cy + r).min(self.h - 1) {
                let edge = (y - cy).abs() == r;
                let mut x = (cx - r).max(0);
                while x <= (cx + r).min(self.w - 1) {
                    if !edge && (x - cx).abs() != r {
                        x = cx + r;
                        continue;
                    }
                    let k = (y * self.w + x) as usize;
                    for &(q, i) in &self.items[self.start[k] as usize..self.start[k + 1] as usize] {
                        if !self.gone[i as usize] {
                            let d = dist2(p, q);
                            if best.is_none_or(|b| (d, i) < b) {
                                best = Some((d, i));
                            }
                        }
                    }
                    x += 1;
                }
            }
        }
        best.map(|b| b.1 as usize)
    }
}

/// The order to print open lines in, and which of them backwards.
pub fn order_lines(lines: &[Poly], mut from: Pt) -> Vec<(usize, bool)> {
    let ends: Vec<Pt> = lines.iter().flat_map(|l| [l[0], l[l.len() - 1]]).collect();
    let mut near = Nearest::new(&ends);
    let mut out = Vec::with_capacity(lines.len());
    while let Some(e) = near.find(from) {
        near.remove(e & !1);
        near.remove(e | 1);
        out.push((e / 2, e % 2 == 1));
        from = ends[e ^ 1];
    }
    out
}

/// Neat parallel lines in one direction only, so that the surface shines evenly:
/// CuraEngine's `PathOrderMonotonic`.
pub fn order_monotonic(lines: &[Poly], mut from: Pt, angle: f64, adjacent: C) -> Vec<(usize, bool)> {
    let (sin, cos) = angle.to_radians().sin_cos();
    // Across the lines, and along them
    let place = |p: Pt| {
        ((p.x as f64 * cos - p.y as f64 * sin) as C, (p.x as f64 * sin + p.y as f64 * cos) as C)
    };
    let mut l: Vec<(C, C, C, usize)> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let (a, b) = (place(l[0]), place(l[l.len() - 1]));
            (a.0.min(b.0), a.1.min(b.1), a.1.max(b.1), i)
        })
        .collect();
    l.sort_unstable();
    let n = l.len();
    let mut after: Vec<smallvec::SmallVec<[u32; 3]>> = vec![Default::default(); n];
    let mut before = vec![0u32; n];
    for i in 0..n {
        for j in i + 1..n {
            if l[j].0 - l[i].0 > adjacent {
                break;
            }
            if l[j].0 - l[i].0 > adjacent / 4 && l[j].1 <= l[i].2 && l[i].1 <= l[j].2 {
                after[i].push(j as u32);
                before[j] += 1;
            }
        }
    }
    let ends: Vec<Pt> = l.iter().flat_map(|l| [lines[l.3][0], *lines[l.3].last().unwrap()]).collect();
    let mut wait = before.clone();
    let mut ready: Vec<usize> = (0..n).filter(|&i| before[i] == 0).collect();
    let mut out = Vec::with_capacity(n);
    while !ready.is_empty() {
        let close = |i: &usize| dist2(from, ends[i * 2]).min(dist2(from, ends[i * 2 + 1]));
        let k = (0..ready.len()).min_by_key(|&k| close(&ready[k])).unwrap();
        let mut i = ready.swap_remove(k);
        // Follow a run of neighbours to its end.
        loop {
            let back = dist2(from, ends[i * 2 + 1]) < dist2(from, ends[i * 2]);
            out.push((l[i].3, back));
            from = ends[i * 2 + !back as usize];
            let mut next = None;
            let only = after[i].len() == 1;
            for &j in &after[i] {
                let j = j as usize;
                wait[j] -= 1;
                if wait[j] == 0 {
                    if only && before[j] == 1 {
                        next = Some(j);
                    } else {
                        ready.push(j);
                    }
                }
            }
            match next {
                Some(j) => i = j,
                None => break,
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn around_a_hole() {
        let outer = vec![pt(0, 0), pt(100000, 0), pt(100000, 100000), pt(0, 100000)];
        let hole = vec![pt(40000, 10000), pt(40000, 60000), pt(60000, 60000), pt(60000, 10000)];
        let r = Region::new(Shape(vec![outer, hole]));
        let (a, b) = (pt(20000, 20000), pt(80000, 20000));
        assert!(r.blocks(a, b));
        let mut way = vec![a];
        way.extend(r.route(a, b, true).unwrap());
        way.push(b);
        assert!(way.len() == 4, "{way:?}");
        assert!(way.windows(2).all(|w| !r.blocks(w[0], w[1])), "{way:?}");
        assert!(way[1].y < 10000);
        assert_eq!(r.route(a, pt(20000, 90000), true).unwrap(), vec![]);
        assert!(r.shape.inside(r.move_inside(pt(-50, 500), 1000, 50).unwrap()));
    }

    #[test]
    fn nearest() {
        let mut x = 7u32;
        let mut rnd = || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) as C % 50000
        };
        let p: Vec<Pt> = (0..500).map(|_| pt(rnd(), rnd() / 10)).collect();
        let mut n = Nearest::new(&p);
        let mut left: Vec<usize> = (0..500).collect();
        let mut at = pt(-9000, 90000);
        while let Some(i) = n.find(at) {
            let best = left.iter().map(|&i| dist2(p[i], at)).min().unwrap();
            assert_eq!(dist2(p[i], at), best);
            n.remove(i);
            left.retain(|&k| k != i);
            at = p[i];
        }
        assert!(left.is_empty());
    }

    #[test]
    fn monotonic() {
        let lines: Vec<Poly> = [5, 1, 3, 2, 4, 0].iter().map(|&i| vec![pt(i * 400, 0), pt(i * 400, 9000)]).collect();
        let o = order_monotonic(&lines, pt(0, 0), 0.0, 440);
        assert_eq!(o.iter().map(|o| o.0).collect::<Vec<_>>(), [5, 1, 3, 2, 4, 0]);
        assert_eq!(o.iter().map(|o| o.1).collect::<Vec<_>>(), [false, true, false, true, false, true]);
    }
}
