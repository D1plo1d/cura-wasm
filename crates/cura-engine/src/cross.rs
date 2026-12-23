//! Cross infill: one line through all of the area that never crosses itself, made of triangles that are cut in half as
//! often as the density asks for. CuraEngine's `SierpinskiFill`, step for step.

use crate::geo::*;

/// Through which sides of a triangle the line comes in and goes out. C is the straight corner.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    AcToAb,
    AcToBc,
    AbToBc,
}
use Way::*;

/// `SierpinskiTriangle`
#[derive(Clone, Debug)]
struct Triangle {
    c: Pt,
    a: Pt,
    b: Pt,
    way: Way,
    left: bool,
    depth: usize,
    children: Option<[usize; 2]>,
    /// How much line there should be, how much there is, and how much its children have
    wanted: f64,
    own: f64,
    below: f64,
    /// What was passed on from the neighbours
    error_left: f64,
    error_right: f64,
    // Its place in the sequence
    prev: usize,
    next: usize,
}

impl Triangle {
    fn value(&self) -> f64 {
        self.wanted + (self.error_left + self.error_right)
    }
    fn split_error(&self) -> f64 {
        self.value() - self.below
    }
    fn value_error(&self) -> f64 {
        self.value() - self.own
    }
}

/// `allowed_length_error`
const FINE: f64 = 0.01;
/// The triangle that all others are part of, and the end of the sequence
const ROOT: usize = 0;
const END: usize = 1;

#[derive(Debug)]
pub struct Cross {
    t: Vec<Triangle>,
    deepest: usize,
}

impl Cross {
    /// `SierpinskiFillProvider`: for a model with these bounds
    pub fn new(b: &Box2, distance: C, width: C) -> Cross {
        let side = (b.max.x as C - b.min.x as C).max(b.max.y as C - b.min.y as C);
        let mid = b.middle();
        let mut depth = 0;
        let mut size = distance.max(1);
        while size < side {
            size *= 2;
            depth += 2;
        }
        let half = 0.5 * std::f64::consts::SQRT_2;
        if depth > 0 && size as f64 * half >= side as f64 {
            size = (size as f64 * half) as C;
            depth -= 1;
        }
        let r = size / 2;
        let at = |x: C, y: C| pt(mid.x as C + x, mid.y as C + y);
        let (low, high) = (at(-r, -r), at(r, r));
        let nowhere = pt(0, 0);
        let mut x = Cross { t: vec![], deepest: depth };
        x.add(nowhere, nowhere, nowhere, AbToBc, false, 0);
        x.add(nowhere, nowhere, nowhere, AbToBc, false, 0);
        let density = width as f64 / distance as f64;
        let one = x.grow(at(r, -r), low, high, AcToAb, false, 1);
        let two = x.grow(at(-r, r), high, low, AcToAb, false, 1);
        x.t[ROOT].children = Some([one, two]);
        x.measure(ROOT, density, width);
        x.insert(END, ROOT);
        x.lower_bound();
        x.settle();
        x.diffuse();
        x
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, c: Pt, a: Pt, b: Pt, way: Way, left: bool, depth: usize) -> usize {
        self.t.push(Triangle {
            c,
            a,
            b,
            way,
            left,
            depth,
            children: None,
            wanted: 0.0,
            own: 0.0,
            below: 0.0,
            error_left: 0.0,
            error_right: 0.0,
            prev: END,
            next: END,
        });
        self.t.len() - 1
    }
    /// `createTree`
    fn grow(&mut self, c: Pt, a: Pt, b: Pt, way: Way, left: bool, depth: usize) -> usize {
        let i = self.add(c, a, b, way, left, depth);
        if depth < self.deepest {
            let mid = pt((a.x as C + b.x as C) / 2, (a.y as C + b.y as C) / 2);
            let (first, second) = match way {
                AbToBc => (AcToBc, AcToAb),
                AcToAb => (AbToBc, AcToBc),
                AcToBc => (AbToBc, AcToAb),
            };
            let one = self.grow(mid, a, c, first, !left, depth + 1);
            let two = self.grow(mid, c, b, second, !left, depth + 1);
            self.t[i].children = Some([one, two]);
        }
        i
    }
    /// `createTreeStatistics` and `createTreeRequestedLengths`
    fn measure(&mut self, i: usize, density: f64, width: C) {
        let t = &mut self.t[i];
        let mm = |v: V| {
            let (x, y) = (v.x as f64 / 1000.0, v.y as f64 / 1000.0);
            (x * x + y * y).sqrt()
        };
        let ac = sub(t.c, t.a);
        let area = 0.5 * (ac.len2() as f64 / 1_000_000.0);
        t.own = if t.way == AcToBc { 0.5 * mm(sub(t.b, t.a)) } else { 0.5 * mm(ac) };
        let Some(children) = t.children else {
            t.wanted = density * area / (width as f64 / 1000.0);
            return;
        };
        for c in children {
            self.measure(c, density, width);
            self.t[i].wanted += self.t[c].wanted;
            self.t[i].below += self.t[c].own;
        }
    }

    // The sequence of triangles that the line goes through, as a list that ends where it begins

    fn first(&self) -> usize {
        self.t[END].next
    }
    fn prev(&self, i: usize) -> usize {
        self.t[i].prev
    }
    fn next(&self, i: usize) -> usize {
        self.t[i].next
    }
    /// Puts `i` before `at`.
    fn insert(&mut self, at: usize, i: usize) {
        let p = self.prev(at);
        (self.t[i].prev, self.t[i].next) = (p, at);
        self.t[p].next = i;
        self.t[at].prev = i;
    }
    fn sequence(&self) -> impl Iterator<Item = usize> + '_ {
        let mut i = END;
        std::iter::from_fn(move || {
            i = self.next(i);
            (i != END).then_some(i)
        })
    }
    /// From `a` up to `b`
    fn some(&self, a: usize, b: usize) -> Vec<usize> {
        let mut out = vec![];
        let mut i = a;
        while i != b {
            out.push(i);
            i = self.next(i);
        }
        out
    }
    fn by_depth(&self) -> Vec<Vec<usize>> {
        let mut out = vec![vec![]; self.deepest.max(1) + 1];
        self.sequence().for_each(|i| out[self.t[i].depth].push(i));
        out
    }

    /// `isConstrainedBackward` and `isConstrainedForward`: whether a neighbour has to be cut first
    fn held_back(&self, i: usize) -> bool {
        let p = self.prev(i);
        p != END && self.t[i].way == AbToBc && self.t[p].depth < self.t[i].depth
    }
    fn held_ahead(&self, i: usize) -> bool {
        let n = self.next(i);
        n != END && self.t[i].way == AcToAb && self.t[n].depth < self.t[i].depth
    }

    /// `createLowerBoundSequence`
    fn lower_bound(&mut self) {
        for _ in 0..999 {
            let mut change = self.divide_all();
            change |= self.bubble_up();
            if !change {
                break;
            }
        }
    }
    /// `subdivideAll`
    fn divide_all(&mut self) -> bool {
        let mut change = false;
        let all = self.by_depth();
        for i in all.into_iter().take(self.deepest).flatten() {
            let (mut begin, end) = (i, self.next(i));
            // Two that share a side on which the line crosses are only cut together.
            if self.t[i].way == AcToAb && end != END {
                continue;
            }
            if self.t[i].way == AbToBc && self.prev(i) != END {
                begin = self.prev(i);
            }
            if self.held_back(begin) || self.held_ahead(self.prev(end)) {
                continue;
            }
            let error: f64 = self.some(begin, end).iter().map(|&i| self.t[i].split_error()).fold(0.0, |a, b| a + b);
            if self.t[i].children.is_some() && error >= 0.0 {
                self.divide(begin, end, true);
                change = true;
            }
        }
        change
    }
    /// `bubbleUpConstraintErrors`
    fn bubble_up(&mut self) -> bool {
        let mut change = false;
        for i in self.by_depth().into_iter().rev().flatten() {
            let mut error = self.t[i].value_error();
            let (ahead, back) = (self.held_ahead(i), self.held_back(i));
            if error > FINE && (ahead || back) {
                if ahead && back {
                    error *= 0.5;
                }
                if ahead {
                    let n = self.next(i);
                    self.t[i].error_right -= error;
                    self.t[n].error_left += error;
                }
                if back {
                    let p = self.prev(i);
                    self.t[i].error_left -= error;
                    self.t[p].error_right += error;
                }
                change |= error.abs() > FINE;
            }
        }
        change
    }
    /// `subdivide`: puts children in the place of their parents. Returns the last one.
    fn divide(&mut self, begin: usize, end: usize, share: bool) -> usize {
        let last = self.prev(end);
        if share {
            self.pass_on(begin, end, true);
            let (l, r) = (self.t[begin].error_left, self.t[last].error_right);
            let (a, b) = (self.t[begin].children.unwrap()[0], self.t[last].children.unwrap()[1]);
            self.t[a].error_left += l;
            self.t[b].error_right += r;
        }
        let before = self.prev(begin);
        let old = self.some(begin, end);
        for &i in &old {
            for c in self.t[i].children.into_iter().flatten() {
                self.insert(begin, c);
            }
        }
        let first = self.next(before);
        let new_last = self.prev(begin);
        self.t[new_last].next = end;
        self.t[end].prev = new_last;
        if share {
            self.balance(&self.some(first, end));
        }
        new_last
    }
    /// `redistributeLeftoverErrors`
    fn pass_on(&mut self, begin: usize, end: usize, splitting: bool) {
        let (prev, last) = (self.prev(begin), self.prev(end));
        let all = self.some(begin, end);
        for w in all.windows(2) {
            let (a, b) = (w[0], w[1]);
            let mut e = self.t[a].error_right;
            if self.t[a].error_right < self.t[b].error_left {
                e *= -1.0;
            }
            self.t[a].error_right -= e;
            self.t[b].error_left += e;
        }
        let error = |t: &Triangle| if splitting { t.split_error() } else { t.value_error() };
        let mut spare = all.iter().fold(0.0, |s, &i| s + error(&self.t[i]));
        if spare < FINE {
            return;
        }
        let (l, r) = (self.t[begin].error_left, self.t[last].error_right);
        let (can_left, can_right) = (prev != END && l > FINE, end != END && r > FINE);
        if can_left && can_right {
            let sum = l + r;
            spare = min(spare, sum);
            let (to_left, to_right) = (spare * l / sum, spare * r / sum);
            self.t[begin].error_left -= to_left;
            self.t[prev].error_right += to_left;
            self.t[last].error_right -= to_right;
            self.t[end].error_left += to_right;
        } else if can_left {
            spare = min(spare, l);
            self.t[begin].error_left -= spare;
            self.t[prev].error_right += spare;
        } else if can_right {
            spare = min(spare, r);
            self.t[last].error_right -= spare;
            self.t[end].error_left += spare;
        }
    }
    /// `balanceErrors`: those with too much give to those with too little.
    fn balance(&mut self, all: &[usize]) {
        let errors: Vec<f64> = all.iter().map(|&i| self.t[i].value_error()).collect();
        let mut order: Vec<usize> = (0..all.len()).collect();
        order.sort_by(|&a, &b| errors[a].partial_cmp(&errors[b]).unwrap_or(std::cmp::Ordering::Equal));
        let mut give = vec![0.0; all.len()];
        let mut added = 0.0;
        let mut k = 0;
        while k < order.len() && errors[order[k]] < 0.0 {
            added -= errors[order[k]];
            give[order[k]] = -errors[order[k]];
            k += 1;
        }
        if added == 0.0 {
            return;
        }
        let left = order[k..].iter().fold(0.0, |s, &i| s + errors[i]);
        if left.abs() < 0.0001 {
            return;
        }
        order[k..].iter().for_each(|&i| give[i] = -(added * errors[i] / left));
        let mut energy = 0.0;
        for (&i, g) in all.iter().zip(give) {
            self.t[i].error_left -= energy;
            energy += g;
            self.t[i].error_right += energy;
        }
    }
    /// `settleErrors`
    fn settle(&mut self) {
        for i in self.by_depth().into_iter().take(self.deepest).flatten() {
            self.pass_on(i, self.next(i), false);
        }
    }
    /// `diffuseError`: dithers along the line to get the density right on average.
    fn diffuse(&mut self) {
        let mut error = 0.0;
        let mut i = self.first();
        while i != END {
            let t = &self.t[i];
            let bound = (t.own + t.below) * 0.5;
            let value = t.value();
            let (own, below, whole) = (t.own, t.below, t.children.is_none());
            let (mut begin, end) = (i, self.next(i));
            if t.way == AcToAb && end != END {
                i = end;
                continue;
            }
            if t.way == AbToBc && self.prev(i) != END {
                begin = self.prev(i);
            }
            let held = self.some(begin, end).iter().any(|&i| self.held_back(i) || self.held_ahead(i));
            if !held && value - bound + error >= 0.0 && !whole {
                i = self.divide(begin, end, false);
                error += value - below;
            } else {
                error += value - own;
            }
            i = self.next(i);
        }
    }

    /// `generateCross`: the same line on every layer
    pub fn flat(&self) -> Poly {
        let middle = |i: usize| {
            let t = &self.t[i];
            let (a, b) = match t.way {
                AbToBc | AcToBc => (t.b, t.c),
                AcToAb => (t.a, t.b),
            };
            pt((a.x as C + b.x as C) / 2, (a.y as C + b.y as C) / 2)
        };
        self.sequence().map(middle).collect()
    }
    /// `generateCross` for `cross_3d`: the line moves along the sides of the triangles with the height.
    pub fn at_height(&self, z: C, least: C, pocket: C) -> Poly {
        let cross = |period: C, (l, r): (Pt, Pt)| {
            let mut far = z % (period * 2);
            if far > period {
                far = period * 2 - far;
            }
            let side = dist(l, r);
            far = (far * side / period).max(least).min(side - least);
            add(l, sub(r, l).normal(far))
        };
        let turn = |t: &Triangle, (l, r): (Pt, Pt)| if t.left { (l, r) } else { (r, l) };
        let mut out: Poly = vec![];
        let mut last = END;
        for i in self.sequence() {
            let t = &self.t[i];
            let from = if t.way == AbToBc { (t.a, t.b) } else { (t.c, t.a) };
            out.push(cross(dist(t.c, t.a).max(1), turn(t, from)));
            last = i;
        }
        let t = &self.t[last];
        let to = if t.way == AcToAb { (t.b, t.a) } else { (t.c, t.b) };
        out.push(cross(dist(t.c, t.a).max(1), turn(t, to)));
        if pocket <= 10 {
            return out;
        }
        let pocket = (pocket as f64 * std::f64::consts::SQRT_2 / 2.0) as C;
        let n = out.len();
        let mut round = Vec::with_capacity(n * 3 / 2);
        for i in 0..n {
            let (p0, p1, p2) = (out[(i + n - 1) % n], out[i], out[(i + 1) % n]);
            let (u, v) = (sub(p0, p1), sub(p2, p1));
            let (lu, lv) = (u.len(), v.len());
            if (u.dot(v).abs() as f64) < ((lu * lv) as f64).sqrt() * least as f64 {
                let r = pocket.min(lu / 3).min(lv / 3);
                round.push(add(p1, u.normal(r)));
                round.push(add(p1, v.normal(r)));
            } else {
                round.push(p1);
            }
        }
        round
    }
}

/// `std::min`
fn min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
