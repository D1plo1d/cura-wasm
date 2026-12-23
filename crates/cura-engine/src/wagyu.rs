//! Wagyu 0.5.0 by Mapbox, ported step for step: joins outlines so that no two sides come closer
//! than the grid they lie on.
//!
//! CuraEngine passes every outline through it before making walls. Only what that takes is
//! here: the union of outlines, where every other nested one is a hole.
//!
//! The original is under a 2-clause BSD licence, copyright 2016 Mapbox.

use crate::geo::{pt, FxMap, Poly, Pt, C};
use std::collections::HashSet;

type Id = u32;
const NIL: Id = u32::MAX;

/// The original gives up here, and CuraEngine with it.
#[derive(Debug)]
pub struct Failed;
type Res<T> = Result<T, Failed>;

/// Equal but for the last four units of precision
#[inline]
fn same(a: f64, b: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return false;
    }
    let order = |v: f64| {
        let b = v.to_bits();
        if b >> 63 == 1 {
            (!b).wrapping_add(1)
        } else {
            1 << 63 | b
        }
    };
    order(a).abs_diff(order(b)) <= 4
}
#[inline]
fn zero(a: f64) -> bool {
    same(a, 0.0)
}
#[inline]
fn at_least(a: f64, b: f64) -> bool {
    a > b || same(a, b)
}
#[inline]
fn above(a: f64, b: f64) -> bool {
    !same(a, b) && a > b
}
/// `llround`: halves away from zero
#[inline]
fn round(v: f64) -> i32 {
    v.round() as i32
}
fn round_min(v: f64) -> i32 {
    if same(v, v.floor() + 0.5) {
        v.floor() as i32
    } else {
        round(v)
    }
}
fn round_max(v: f64) -> i32 {
    if same(v, v.floor() + 0.5) {
        v.ceil() as i32
    } else {
        round(v)
    }
}

fn slopes3(a: Pt, b: Pt, c: Pt) -> bool {
    (a.y as C - b.y as C) * (b.x as C - c.x as C) == (a.x as C - b.x as C) * (b.y as C - c.y as C)
}
fn between(a: Pt, b: Pt, c: Pt) -> bool {
    if a == c || a == b || c == b {
        false
    } else if a.x != c.x {
        (b.x > a.x) == (b.x < c.x)
    } else {
        (b.y > a.y) == (b.y < c.y)
    }
}

#[derive(Clone, Copy)]
struct Edge {
    bot: Pt,
    top: Pt,
    dx: f64,
}

impl Edge {
    fn new(a: Pt, b: Pt) -> Edge {
        let (bot, top) = if a.y >= b.y { (a, b) } else { (b, a) };
        let dy = (top.y as C - bot.y as C) as f64;
        let dx = if dy == 0.0 { f64::INFINITY } else { (top.x as C - bot.x as C) as f64 / dy };
        Edge { bot, top, dx }
    }
    #[inline(always)]
    fn level(&self) -> bool {
        self.dx.is_infinite()
    }
    fn flip(&mut self) {
        std::mem::swap(&mut self.top.x, &mut self.bot.x);
    }
    #[inline(always)]
    fn x_at(&self, y: i32) -> f64 {
        if y == self.top.y {
            self.top.x as f64
        } else {
            self.bot.x as f64 + self.dx * (y as C - self.bot.y as C) as f64
        }
    }
    fn parallel(&self, o: &Edge) -> bool {
        let v = |e: &Edge| (e.top.x as C - e.bot.x as C, e.top.y as C - e.bot.y as C);
        let (a, b) = (v(self), v(o));
        a.1 * b.0 == a.0 * b.1
    }
    /// How far to the left and right the pixels reach that it passes through in a row
    fn reach(&self, y: i32) -> (i32, i32) {
        if self.level() {
            return (self.bot.x.min(self.top.x), self.bot.x.max(self.top.x));
        }
        let row = (y as C - self.bot.y as C) as f64;
        let at_top = || self.bot.x as f64 + self.dx * (row - 0.5);
        let at_bot = || self.bot.x as f64 + self.dx * (row + 0.5);
        let min = if self.dx > 0.0 {
            if y == self.top.y {
                self.top.x
            } else {
                round_min(at_top())
            }
        } else if y == self.bot.y {
            self.bot.x
        } else {
            round_min(at_bot())
        };
        let max = if self.dx < 0.0 {
            if y == self.top.y {
                self.top.x
            } else {
                round_max(at_top())
            }
        } else if y == self.bot.y {
            self.bot.x
        } else {
            round_max(at_bot())
        };
        (min, max)
    }
    fn meet(&self, o: &Edge) -> Res<(f64, f64)> {
        let f = |p: Pt| (p.x as f64, p.y as f64);
        let (p0, p1, p2, p3) = (f(self.bot), f(self.top), f(o.bot), f(o.top));
        let (s1, s2) = ((p1.0 - p0.0, p1.1 - p0.1), (p3.0 - p2.0, p3.1 - p2.1));
        let d = -s2.0 * s1.1 + s1.0 * s2.1;
        let s = (-s1.1 * (p0.0 - p2.0) + s1.0 * (p0.1 - p2.1)) / d;
        let t = (s2.0 * (p0.1 - p2.1) - s2.1 * (p0.0 - p2.0)) / d;
        if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
            Ok((p0.0 + t * s1.0, p0.1 + t * s1.1))
        } else {
            Err(Failed)
        }
    }
}

/// `build_edge_list`: the sides of an outline without repeated points and flat corners.
fn sides(path: &[Pt], edges: &mut Vec<Edge>) -> bool {
    edges.clear();
    let n = path.len();
    if n < 3 {
        return false;
    }
    // `back` is one past the point last taken from the end.
    let mut back = n;
    let mut p1 = path[back - 1];
    let mut p2 = path[0];
    while p1 == p2 {
        back -= 1;
        if back == 0 {
            return false;
        }
        p1 = path[back - 1];
    }
    let mut i = 1;
    let mut p3 = path[i];
    let mut last = back;
    let (mut front, mut behind) = (p2, p2);
    loop {
        if p3 == p2 {
            if i == last {
                break;
            }
            i += 1;
            if i == last {
                if edges.is_empty() {
                    break;
                }
                p3 = front;
            } else {
                p3 = path[i];
            }
            continue;
        }
        if slopes3(p1, p2, p3) {
            p2 = p1;
            edges.pop();
            if let Some(e) = edges.last() {
                p1 = if behind == e.top { e.bot } else { e.top };
                behind = p1;
            } else {
                while path[back - 1] == p2 {
                    back -= 1;
                    if i + 1 == back {
                        return false;
                    }
                }
                p1 = path[back - 1];
                last = back;
            }
            continue;
        }
        if edges.is_empty() {
            front = p2;
        }
        edges.push(Edge::new(p2, p3));
        behind = p2;
        if i == last {
            break;
        }
        p1 = p2;
        p2 = p3;
        i += 1;
        if i == last {
            if edges.is_empty() {
                break;
            }
            p3 = front;
        } else {
            p3 = path[i];
        }
    }
    loop {
        if edges.len() < 3 {
            return false;
        }
        let end = edges.len() - 1;
        let (f, b) = (edges[0], edges[end]);
        if !f.parallel(&b) {
            return true;
        }
        if f.bot == b.top {
            if f.top == b.bot {
                edges.pop();
                edges.remove(0);
            } else {
                edges[0].bot = b.bot;
                edges.pop();
            }
        } else if f.top == b.bot {
            edges[0].top = b.top;
            edges.pop();
        } else if f.top == b.top && f.bot == b.bot {
            edges.pop();
            edges.remove(0);
        } else if f.top == b.top {
            if between(f.top, f.bot, b.bot) {
                edges[end].top = f.bot;
                edges.remove(0);
            } else {
                edges[0].top = b.bot;
                edges.pop();
            }
        } else if f.bot == b.bot {
            if between(f.bot, f.top, b.top) {
                edges[end].bot = f.top;
                edges.remove(0);
            } else {
                edges[0].bot = b.top;
                edges.pop();
            }
        } else {
            return true;
        }
    }
}

/// A run of sides that only goes up
#[derive(Clone, Copy)]
struct Bound {
    first: u32,
    end: u32,
    cur: u32,
    last: Pt,
    ring: Id,
    /// The bound that ends at the same top
    pair: Id,
    x: f64,
    pos: u32,
    left: bool,
}

#[derive(Clone, Copy)]
struct Minimum {
    left: Id,
    right: Id,
    y: i32,
    level: bool,
}

#[derive(Clone, Copy)]
struct Point {
    p: Pt,
    ring: Id,
    next: Id,
    prev: Id,
}

type Box4 = [i32; 4];

struct Ring {
    size: usize,
    area: f64,
    bbox: Box4,
    parent: Id,
    children: Vec<Id>,
    points: Id,
    bottom: Id,
    hole: bool,
    corrected: bool,
}

#[derive(Clone, Copy)]
struct Pair {
    a: Id,
    b: Id,
}

/// Counts of the original that come out of its `unordered_multimap`: the newest first.
#[derive(Default)]
struct Links(FxMap<Id, Vec<Pair>>);

impl Links {
    fn add(&mut self, ring: Id, a: Id, b: Id) {
        self.0.entry(ring).or_default().push(Pair { a, b });
    }
    fn get(&self, ring: Id) -> Vec<Pair> {
        self.0.get(&ring).map_or(vec![], |l| l.iter().rev().copied().collect())
    }
    /// Goes through a ring's pairs. `f` says whether to keep each, or stops the walk.
    fn sieve(&mut self, ring: Id, mut f: impl FnMut(Pair) -> Sieve) {
        let Some(l) = self.0.get_mut(&ring) else { return };
        let mut i = l.len();
        while i > 0 {
            i -= 1;
            match f(l[i]) {
                Sieve::Keep => {}
                Sieve::Drop => _ = l.remove(i),
                Sieve::Stop => return,
            }
        }
    }
}

enum Sieve {
    Keep,
    Drop,
    Stop,
}

#[derive(Default)]
pub struct Wagyu {
    e: Vec<Edge>,
    b: Vec<Bound>,
    minima: Vec<Minimum>,
    hot: Vec<Pt>,
    hot_at: usize,
    active: Vec<Id>,
    beams: Vec<i32>,
    current: usize,
    p: Vec<Point>,
    r: Vec<Ring>,
    top: Vec<Id>,
}

fn stable<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    // The standard library refuses orders that are not quite consistent, as "nearly equal" is.
    if v.len() < 16 {
        for i in 1..v.len() {
            let x = v[i];
            let mut k = i;
            while k > 0 && less(&x, &v[k - 1]) {
                v[k] = v[k - 1];
                k -= 1;
            }
            v[k] = x;
        }
        return;
    }
    let m = v.len() / 2;
    stable(&mut v[..m], less);
    stable(&mut v[m..], less);
    let l = v[..m].to_vec();
    let (mut i, mut j, mut k) = (0, m, 0);
    while i < l.len() {
        if j < v.len() && less(&v[j], &l[i]) {
            v[k] = v[j];
            j += 1;
        } else {
            v[k] = l[i];
            i += 1;
        }
        k += 1;
    }
}

impl Wagyu {
    pub fn add(&mut self, path: &[Pt]) -> Res<()> {
        let mut edges = vec![];
        if !sides(path, &mut edges) || edges.is_empty() {
            return Ok(());
        }
        // Start at a top.
        let n = edges.len();
        if n > 2 {
            let mut prev = n - 1;
            let mut falling = false;
            let mut at = n;
            for i in 0..n {
                let (e, q) = (&edges[i], &edges[prev]);
                let (l, m) = (e.level(), q.level());
                if !m && !l && e.top == q.top {
                    at = i;
                    break;
                }
                if !l && m {
                    if falling && (e.top == q.bot || e.top == q.top) {
                        at = i;
                        break;
                    }
                } else if !falling && !m && l && (q.top == e.top || q.top == e.bot) {
                    falling = true;
                }
                prev = i;
            }
            edges.rotate_left(at % n);
        }
        let (mut first, mut last) = (NIL, NIL);
        let mut rest = &mut edges[..];
        while !rest.is_empty() {
            let k = run(rest, false);
            let (a, r) = std::mem::take(&mut rest).split_at_mut(k);
            if r.is_empty() {
                return Err(Failed);
            }
            let k = run(r, true);
            let (b, r) = r.split_at_mut(k);
            rest = r;
            a.reverse();
            let (mut down, mut up) = (a.to_vec(), b.to_vec());
            line_up(&mut down);
            line_up(&mut up);
            let flat = |v: &[Edge]| v.iter().take_while(|e| e.level()).count();
            let (fd, fu) = (flat(&down), flat(&up));
            if fd == down.len() || fu == up.len() {
                return Err(Failed);
            }
            let level = fd + fu > 0;
            let down_left;
            if level {
                down_left = up[fu].bot.x > down[fd].bot.x;
                let (l, r) = if down_left { (&mut down, &mut up) } else { (&mut up, &mut down) };
                let k = flat(l);
                l[..k].iter_mut().for_each(Edge::flip);
                l[..k].reverse();
                let moved: Vec<Edge> = l.drain(..k).collect();
                r.splice(..0, moved);
            } else {
                down_left = up[fu].dx <= down[fd].dx;
            }
            // The original reads this after moving the sides away, which leaves them in place.
            let y = down[0].bot.y;
            let id = self.b.len() as Id;
            let (dn, un) = if down_left { (id, id + 1) } else { (id + 1, id) };
            let mut bound = |v: &[Edge], left: bool| {
                let start = self.e.len() as u32;
                self.e.extend_from_slice(v);
                let end = self.e.len() as u32;
                self.b.push(Bound {
                    first: start,
                    end,
                    cur: start,
                    last: pt(0, 0),
                    ring: NIL,
                    pair: NIL,
                    x: 0.0,
                    pos: 0,
                    left,
                });
            };
            if down_left {
                bound(&down, true);
                bound(&up, false);
            } else {
                bound(&up, true);
                bound(&down, false);
            }
            if last == NIL {
                first = dn;
            } else {
                self.b[dn as usize].pair = last;
                self.b[last as usize].pair = dn;
            }
            last = un;
            self.minima.push(Minimum { left: id, right: id + 1, y, level });
        }
        self.b[last as usize].pair = first;
        self.b[first as usize].pair = last;
        Ok(())
    }

    /// The union: each outline followed by its holes, then what lies in those.
    pub fn union(mut self) -> Res<Vec<Poly>> {
        if self.minima.is_empty() {
            return Ok(vec![]);
        }
        stable(&mut self.minima, |a, b| if a.y == b.y { a.level && !b.level } else { b.y < a.y });
        self.hot_pixels()?;
        self.sweep()?;
        self.correct()?;
        let mut out = vec![];
        self.result(&self.top, &mut out);
        Ok(out)
    }

    fn result(&self, rings: &[Id], out: &mut Vec<Poly>) {
        for &r in rings.iter().filter(|r| **r != NIL) {
            let r = &self.r[r as usize];
            let kids = || r.children.iter().filter(|c| **c != NIL).map(|c| &self.r[*c as usize]);
            for r in std::iter::once(r).chain(kids()) {
                let mut p = vec![];
                let mut i = r.points;
                loop {
                    p.push(self.p[i as usize].p);
                    i = self.p[i as usize].prev;
                    if i == r.points {
                        break;
                    }
                }
                out.push(p);
            }
            for c in kids() {
                self.result(&c.children, out);
            }
        }
    }

    #[inline(always)]
    fn edge(&self, b: Id) -> &Edge {
        &self.e[self.b[b as usize].cur as usize]
    }

    fn beam(&mut self, y: i32) {
        if let Err(i) = self.beams.binary_search(&y) {
            self.beams.insert(i, y);
        }
    }

    fn start(&mut self) {
        self.current = 0;
        self.active.clear();
        self.beams = self.minima.iter().map(|m| m.y).collect();
        self.beams.sort_unstable();
    }

    /// Begins both bounds of a minimum and puts them among the active ones.
    fn begin(&mut self, m: Minimum) -> usize {
        for (i, left) in [(m.left, true), (m.right, false)] {
            let b = &mut self.b[i as usize];
            b.cur = b.first;
            b.x = self.e[b.first as usize].bot.x as f64;
            b.left = left;
            b.ring = NIL;
        }
        let (x, e) = (self.b[m.left as usize].x, *self.edge(m.left));
        let at = self.active.iter().position(|&i| {
            let (bx, o) = (self.b[i as usize].x, self.edge(i));
            if same(x, bx) {
                if e.top.y > o.top.y {
                    above(o.x_at(e.top.y), e.top.x as f64)
                } else {
                    above(o.top.x as f64, e.x_at(o.top.y))
                }
            } else {
                x < bx
            }
        });
        let at = at.unwrap_or(self.active.len());
        self.active.splice(at..at, [m.left, m.right]);
        at
    }

    fn next_edge(&mut self, i: Id) {
        let b = &mut self.b[i as usize];
        b.cur += 1;
        if b.cur != b.end {
            let e = self.e[b.cur as usize];
            b.x = e.bot.x as f64;
            if !e.level() {
                self.beam(e.top.y);
            }
        }
    }

    fn update_x(&mut self, y: i32) {
        for (k, &i) in self.active.iter().enumerate() {
            let b = &mut self.b[i as usize];
            b.pos = k as u32;
            b.x = self.e[b.cur as usize].x_at(y);
        }
    }

    /// Sorts the active bounds by where they are now, and tells of each pair that crossed.
    fn bubble(&mut self, mut f: impl FnMut(&mut Self, Id, Id, (f64, f64))) -> Res<()> {
        let n = self.active.len();
        loop {
            let mut changed = false;
            for k in 1..n {
                let (a, b) = (self.active[k - 1], self.active[k]);
                if self.b[a as usize].x > self.b[b as usize].x && !self.edge(a).parallel(self.edge(b)) {
                    let at = self.edge(a).meet(self.edge(b))?;
                    f(self, a, b, at);
                    self.active.swap(k - 1, k);
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
        }
    }

    fn hot_pixels(&mut self) -> Res<()> {
        self.start();
        let mut y = i32::MAX;
        loop {
            match self.beams.pop() {
                Some(t) => y = t,
                None if self.current < self.minima.len() => {}
                None => break,
            }
            self.update_x(y);
            self.bubble(|s, _, _, p| s.hot.push(pt(round_max(p.0) as C, round_max(p.1) as C)))?;
            while self.current < self.minima.len() && self.minima[self.current].y == y {
                let m = self.minima[self.current];
                self.current += 1;
                self.hot.push(self.e[self.b[m.left as usize].first as usize].bot);
                self.begin(m);
                for i in [m.left, m.right] {
                    let e = *self.edge(i);
                    if !e.level() {
                        self.beam(e.top.y);
                    }
                }
            }
            self.hot_tops(y);
        }
        crate::stl::sort(&mut self.hot, |a, b| if a.y == b.y { a.x < b.x } else { a.y > b.y });
        self.hot.dedup();
        Ok(())
    }

    fn hot_tops(&mut self, y: i32) {
        let mut k = 0;
        while k < self.active.len() {
            let i = self.active[k];
            if i == NIL {
                k += 1;
                continue;
            }
            let mut at = k;
            let mut shifted = false;
            while self.b[i as usize].cur != self.b[i as usize].end && self.edge(i).top.y == y {
                let e = *self.edge(i);
                self.hot.push(e.top);
                if e.level() {
                    let x = e.top.x as f64;
                    self.b[i as usize].x = x;
                    let passes = |s: &mut Self, o: Id| {
                        if o != NIL && s.edge(o).top.y != y && s.edge(o).bot.y != y {
                            s.hot.push(Pt { x: round(s.b[o as usize].x), y });
                        }
                    };
                    if e.bot.x < e.top.x {
                        while at + 1 < self.active.len() {
                            let o = self.active[at + 1];
                            if o != NIL && self.b[o as usize].x >= x {
                                break;
                            }
                            passes(self, o);
                            self.active.swap(at, at + 1);
                            at += 1;
                            shifted = true;
                        }
                    } else {
                        while at > 0 {
                            let o = self.active[at - 1];
                            if o != NIL && self.b[o as usize].x <= x {
                                break;
                            }
                            passes(self, o);
                            self.active.swap(at, at - 1);
                            at -= 1;
                        }
                    }
                }
                self.next_edge(i);
            }
            if self.b[i as usize].cur == self.b[i as usize].end {
                self.active[at] = NIL;
            }
            if !shifted {
                k += 1;
            }
        }
        self.active.retain(|&i| i != NIL);
    }

    fn sweep(&mut self) -> Res<()> {
        self.start();
        self.hot_at = 0;
        let mut y = i32::MAX;
        loop {
            match self.beams.pop() {
                Some(t) => y = t,
                None if self.current < self.minima.len() => {}
                None => return Ok(()),
            }
            self.intersections(y)?;
            while self.hot_at + 1 < self.hot.len() && self.hot[self.hot_at].y > y {
                self.hot_at += 1;
            }
            self.beam_top(y)?;
            self.insert_minima(y, false);
        }
    }

    fn insert_minima(&mut self, y: i32, level_only: bool) {
        while self.current < self.minima.len()
            && self.minima[self.current].y == y
            && (!level_only || self.minima[self.current].level)
        {
            let m = self.minima[self.current];
            self.current += 1;
            self.begin(m);
            self.local_min(m.left, m.right, self.edge(m.left).bot);
            self.beam(self.edge(m.left).top.y);
            if !self.edge(m.right).level() {
                self.beam(self.edge(m.right).top.y);
            }
        }
    }

    fn intersections(&mut self, y: i32) -> Res<()> {
        if self.active.is_empty() {
            return Ok(());
        }
        self.update_x(y);
        let mut all: Vec<(Id, Id, (f64, f64))> = vec![];
        self.bubble(|_, a, b, p| all.push((a, b, p)))?;
        if all.is_empty() {
            return Ok(());
        }
        let b = &self.b;
        self.active.sort_by_key(|&i| b[i as usize].pos);
        stable(&mut all, |a, b| !same(b.2 .1, a.2 .1) && b.2 .1 < a.2 .1);
        // Where the two stand side by side, if they do
        let beside = |s: &Self, a: Id, b: Id| {
            let k = s.active.iter().position(|&i| i == a || i == b)?;
            s.active.get(k + 1).filter(|&&n| n == a || n == b).map(|_| k)
        };
        for n in 0..all.len() {
            let mut k = beside(self, all[n].0, all[n].1);
            if k.is_none() {
                for m in n + 1..all.len() {
                    k = beside(self, all[m].0, all[m].1);
                    if k.is_some() {
                        all.swap(n, m);
                        break;
                    }
                }
            }
            let k = k.ok_or(Failed)?;
            let (a, b, p) = all[n];
            self.cross(a, b, pt(round_max(p.0) as C, round_max(p.1) as C));
            self.active.swap(k, k + 1);
        }
        Ok(())
    }

    /// `intersect_bounds`. With every other outline a hole, each bound is always part of one, and
    /// two that cross trade places.
    fn cross(&mut self, a: Id, b: Id, at: Pt) {
        let (ra, rb) = (self.b[a as usize].ring != NIL, self.b[b as usize].ring != NIL);
        if !ra && !rb {
            self.local_min(a, b, at);
            return;
        }
        for (i, has) in [(a, ra), (b, rb)] {
            if has {
                self.add_point(i, at);
            } else {
                self.b[i as usize].last = at;
            }
        }
        let (x, y) = (self.b[a as usize], self.b[b as usize]);
        (self.b[a as usize].left, self.b[a as usize].ring) = (y.left, y.ring);
        (self.b[b as usize].left, self.b[b as usize].ring) = (x.left, x.ring);
    }

    fn local_min(&mut self, a: Id, b: Id, at: Pt) {
        let first = self.edge(b).level() || self.edge(a).dx > self.edge(b).dx;
        let (l, r) = if first { (a, b) } else { (b, a) };
        self.add_point(l, at);
        self.b[r as usize].last = at;
        self.b[r as usize].ring = self.b[l as usize].ring;
        self.b[l as usize].left = true;
        self.b[r as usize].left = false;
    }

    fn local_max(&mut self, a: Id, b: Id, at: Pt) {
        self.hot_path(b, at);
        self.add_point(a, at);
        let (x, y) = (self.b[a as usize].ring, self.b[b as usize].ring);
        if x == y {
            self.b[a as usize].ring = NIL;
            self.b[b as usize].ring = NIL;
        } else if x < y {
            self.append(a, b);
        } else {
            self.append(b, a);
        }
    }

    fn new_ring(&mut self) -> Id {
        self.r.push(Ring {
            size: 0,
            area: f64::NAN,
            bbox: [0; 4],
            parent: NIL,
            children: vec![],
            points: NIL,
            bottom: NIL,
            hole: false,
            corrected: false,
        });
        self.r.len() as Id - 1
    }

    fn add_point(&mut self, i: Id, at: Pt) {
        if self.b[i as usize].ring != NIL {
            self.hot_path(i, at);
            self.push(i, at);
            return;
        }
        let r = self.new_ring();
        self.b[i as usize].ring = r;
        let id = self.p.len() as Id;
        self.p.push(Point { p: at, ring: r, next: id, prev: id });
        self.r[r as usize].points = id;
        // Whose hole it is
        let k = self.active.iter().rposition(|&k| k == i).unwrap_or(0);
        let mut t = NIL;
        for &o in self.active[..k].iter().rev() {
            if o != NIL && self.b[o as usize].ring != NIL {
                if t == NIL {
                    t = o;
                } else if self.b[t as usize].ring == self.b[o as usize].ring {
                    t = NIL;
                }
            }
        }
        let parent = if t == NIL { NIL } else { self.b[t as usize].ring };
        self.r[r as usize].parent = parent;
        self.children(parent).push(r);
        self.b[i as usize].last = at;
    }

    fn push(&mut self, i: Id, at: Pt) {
        let b = self.b[i as usize];
        let op = self.r[b.ring as usize].points;
        let prev = self.p[op as usize].prev;
        if at == self.p[if b.left { op } else { prev } as usize].p {
            return;
        }
        let id = self.p.len() as Id;
        self.p.push(Point { p: at, ring: b.ring, next: op, prev });
        self.p[prev as usize].next = id;
        self.p[op as usize].prev = id;
        if b.left {
            self.r[b.ring as usize].points = id;
        }
    }

    /// `insert_hot_pixels_in_path`: bends a side to every corner whose pixel it passes through.
    fn hot_path(&mut self, i: Id, end: Pt) {
        let b = self.b[i as usize];
        if end == b.last {
            return;
        }
        let (start, e) = (b.last, *self.edge(i));
        let mut k = self.hot_at;
        while self.hot[k].y <= start.y && k != 0 {
            k -= 1;
        }
        while k < self.hot.len() {
            let y = self.hot[k].y;
            if y > start.y {
                k += 1;
                continue;
            }
            if y < end.y {
                break;
            }
            let from = k;
            while k < self.hot.len() && self.hot[k].y == y {
                k += 1;
            }
            let (lo, hi) = e.reach(y);
            let (lo, hi) = (lo.max(start.x.min(end.x)), hi.min(start.x.max(end.x)));
            let mut visit = |s: &mut Self, k: usize| {
                let q = s.hot[k];
                if q.x >= lo && q.x <= hi && (y != end.y || q.x != end.x) {
                    s.push(i, q);
                }
            };
            if start.x > end.x {
                (from..k).rev().for_each(|k| visit(self, k));
            } else {
                (from..k).for_each(|k| visit(self, k));
            }
        }
        self.b[i as usize].last = end;
    }

    fn slope(a: Pt, b: Pt) -> f64 {
        if a.y == b.y {
            f64::INFINITY
        } else {
            (b.x as C - a.x as C) as f64 / (b.y as C - a.y as C) as f64
        }
    }

    fn first_is_bottom(&self, a: Id, b: Id) -> bool {
        let dx = |i: Id, forward: bool| {
            let at = self.p[i as usize].p;
            let go = |k: Id| if forward { self.p[k as usize].next } else { self.p[k as usize].prev };
            let mut k = go(i);
            while self.p[k as usize].p == at && k != i {
                k = go(k);
            }
            Self::slope(at, self.p[k as usize].p).abs()
        };
        let (ap, an, bp, bn) = (dx(a, false), dx(a, true), dx(b, false), dx(b, true));
        if same(ap.max(an), bp.max(bn)) && same(ap.min(an), bp.min(bn)) {
            self.measure(a).0 > 0.0
        } else {
            (at_least(ap, bp) && at_least(ap, bn)) || (at_least(an, bp) && at_least(an, bn))
        }
    }

    fn bottom(&self, mut pp: Id) -> Id {
        let mut dups = NIL;
        let mut i = self.p[pp as usize].next;
        while i != pp {
            let (a, b) = (self.p[i as usize], self.p[pp as usize]);
            if a.p.y > b.p.y {
                pp = i;
                dups = NIL;
            } else if a.p.y == b.p.y && a.p.x <= b.p.x {
                if a.p.x < b.p.x {
                    dups = NIL;
                    pp = i;
                } else if a.next != pp && a.prev != pp {
                    dups = i;
                }
            }
            i = a.next;
        }
        if dups != NIL {
            while dups != i {
                if !self.first_is_bottom(i, dups) {
                    pp = dups;
                }
                dups = self.p[dups as usize].next;
                while self.p[dups as usize].p != self.p[pp as usize].p {
                    dups = self.p[dups as usize].next;
                }
            }
        }
        pp
    }

    fn lower(&mut self, a: Id, b: Id) -> Id {
        for r in [a, b] {
            if self.r[r as usize].bottom == NIL {
                self.r[r as usize].bottom = self.bottom(self.r[r as usize].points);
            }
        }
        let (i, j) = (self.r[a as usize].bottom, self.r[b as usize].bottom);
        let (x, y) = (self.p[i as usize], self.p[j as usize]);
        let first = if x.p.y != y.p.y {
            x.p.y > y.p.y
        } else if x.p.x != y.p.x {
            x.p.x < y.p.x
        } else if x.next == i {
            false
        } else {
            y.next == j || self.first_is_bottom(i, j)
        };
        if first {
            a
        } else {
            b
        }
    }

    fn below(&self, mut a: Id, b: Id) -> bool {
        while a != NIL {
            a = self.r[a as usize].parent;
            if a == b {
                return true;
            }
        }
        false
    }

    fn update_ring(&mut self, r: Id) {
        let start = self.r[r as usize].points;
        let mut i = start;
        loop {
            self.p[i as usize].ring = r;
            i = self.p[i as usize].prev;
            if i == start {
                return;
            }
        }
    }

    fn append(&mut self, a: Id, b: Id) {
        let (r1, r2) = (self.b[a as usize].ring, self.b[b as usize].ring);
        let second = self.below(r1, r2) || (!self.below(r2, r1) && self.lower(r1, r2) != r1);
        let ((keep, kb), (gone, gb)) = if second { ((r2, b), (r1, a)) } else { ((r1, a), (r2, b)) };
        let l1 = self.r[keep as usize].points;
        let t1 = self.p[l1 as usize].prev;
        let l2 = self.r[gone as usize].points;
        let t2 = self.p[l2 as usize].prev;
        let mut link = |a: Id, b: Id| {
            self.p[a as usize].next = b;
            self.p[b as usize].prev = a;
        };
        let (kl, gl) = (self.b[kb as usize].left, self.b[gb as usize].left);
        if kl == gl {
            let mut i = l2;
            loop {
                let d = &mut self.p[i as usize];
                std::mem::swap(&mut d.next, &mut d.prev);
                i = d.prev;
                if i == l2 {
                    break;
                }
            }
            let mut link = |a: Id, b: Id| {
                self.p[a as usize].next = b;
                self.p[b as usize].prev = a;
            };
            link(l2, l1);
            link(t1, t2);
            if kl {
                self.r[keep as usize].points = t2;
            }
        } else {
            link(t2, l1);
            link(t1, l2);
            if kl {
                self.r[keep as usize].points = l2;
            }
        }
        self.r[keep as usize].bottom = NIL;
        let (kh, gh) = (self.depth(keep) & 1, self.depth(gone) & 1);
        self.r[gone as usize].points = NIL;
        self.r[gone as usize].bottom = NIL;
        let to = if kh != gh { self.r[keep as usize].parent } else { keep };
        self.replace(to, gone);
        self.update_ring(keep);
        self.b[kb as usize].ring = NIL;
        self.b[gb as usize].ring = NIL;
        for &i in &self.active {
            if i != NIL && self.b[i as usize].ring == gone {
                self.b[i as usize].ring = keep;
                self.b[i as usize].left = kl;
                break;
            }
        }
    }

    fn pair_at(&self, i: Id) -> usize {
        let p = self.b[i as usize].pair;
        self.active.iter().position(|&k| k == p).unwrap_or(self.active.len())
    }
    fn is_maxima(&self, i: Id, y: i32) -> bool {
        let b = &self.b[i as usize];
        b.cur + 1 == b.end && self.edge(i).top.y == y
    }
    fn is_intermediate(&self, i: Id, y: i32) -> bool {
        let b = &self.b[i as usize];
        b.cur + 1 != b.end && self.edge(i).top.y == y
    }

    fn beam_top(&mut self, y: i32) -> Res<()> {
        let mut k = 0;
        while k < self.active.len() {
            let i = self.active[k];
            if i == NIL {
                k += 1;
                continue;
            }
            if self.is_maxima(i, y) {
                let m = self.pair_at(i);
                if m == self.active.len() {
                    return Err(Failed);
                }
                let o = self.active[m];
                if !self.edge(o).level() && self.is_maxima(o, y) {
                    k = self.maxima(k, m)?;
                    continue;
                }
            }
            let b = self.b[i as usize];
            if self.is_intermediate(i, y) && self.e[b.cur as usize + 1].level() {
                if b.ring != NIL {
                    self.hot_path(i, self.edge(i).top);
                }
                self.next_edge(i);
                if b.ring != NIL {
                    self.add_point(i, self.edge(i).bot);
                }
            } else {
                self.b[i as usize].x = self.edge(i).x_at(y);
            }
            k += 1;
        }
        self.active.retain(|&i| i != NIL);
        self.insert_minima(y, true);
        let mut k = 0;
        while k < self.active.len() {
            let i = self.active[k];
            if i != NIL && self.edge(i).level() {
                let e = *self.edge(i);
                k = if e.bot.x < e.top.x { self.level_right(y, k) } else { self.level_left(y, k) };
            } else {
                k += 1;
            }
        }
        self.active.retain(|&i| i != NIL);
        for k in 0..self.active.len() {
            let i = self.active[k];
            if self.is_intermediate(i, y) {
                if self.b[i as usize].ring != NIL {
                    self.add_point(i, self.edge(i).top);
                }
                self.next_edge(i);
            }
        }
        Ok(())
    }

    fn maxima(&mut self, mut k: usize, pair: usize) -> Res<usize> {
        let from = k;
        let mut skipped = false;
        let i = self.active[k];
        let top = self.edge(i).top;
        let mut n = k + 1;
        while n < self.active.len() && n != pair {
            if self.active[n] != NIL {
                skipped = true;
                self.cross(i, self.active[n], top);
                self.active.swap(k, n);
                k = n;
            }
            n += 1;
        }
        let o = self.active[pair];
        match (self.b[i as usize].ring != NIL, self.b[o as usize].ring != NIL) {
            (true, true) => self.local_max(i, o, top),
            (false, false) => {}
            _ => return Err(Failed),
        }
        self.active[pair] = NIL;
        self.active[k] = NIL;
        Ok(if skipped { from } else { from + 1 })
    }

    fn has_ring(&self, i: Id) -> bool {
        self.b[i as usize].ring != NIL
    }

    /// Ends a level side: goes on with the next one, or is done.
    fn level_end(&mut self, at: usize) {
        let i = self.active[at];
        if self.has_ring(i) {
            self.add_point(i, self.edge(i).top);
        }
        if self.b[i as usize].cur + 1 != self.b[i as usize].end {
            self.next_edge(i);
        } else {
            self.active[at] = NIL;
        }
    }

    fn level_right(&mut self, y: i32, from: usize) -> usize {
        let i = self.active[from];
        let mut at = from;
        let mut shifted = false;
        let pair = if self.is_maxima(i, y) { self.pair_at(i) } else { usize::MAX };
        let e = *self.edge(i);
        let more = self.b[i as usize].cur + 1 != self.b[i as usize].end;
        let mut hp = self.hot_at;
        while hp < self.hot.len() && (self.hot[hp].y > y || (self.hot[hp].y == y && self.hot[hp].x < e.bot.x)) {
            hp += 1;
        }
        let mut k = from + 1;
        while k < self.active.len() {
            let o = self.active[k];
            if o == NIL {
                k += 1;
                continue;
            }
            let x = self.b[o as usize].x;
            while hp < self.hot.len() && self.hot[hp].y == y && self.hot[hp].x < round(x) && self.hot[hp].x < e.top.x {
                if self.has_ring(i) {
                    self.add_point(i, self.hot[hp]);
                }
                hp += 1;
            }
            if above(x, e.top.x as f64) {
                break;
            }
            // A level side leans infinitely far, so none is steeper.
            if round(x) == e.top.x && more && e.dx < self.e[self.b[i as usize].cur as usize + 1].dx {
                break;
            }
            let here = Pt { x: round(x), y };
            if self.has_ring(i) {
                self.add_point(i, here);
            }
            if k == pair {
                if self.has_ring(i) && self.has_ring(o) {
                    self.local_max(i, o, e.top);
                }
                self.active[k] = NIL;
                self.active[at] = NIL;
                return if shifted { from } else { from + 1 };
            }
            self.cross(i, o, here);
            self.active.swap(at, k);
            at = k;
            k += 1;
            shifted = true;
        }
        if self.has_ring(i) {
            while hp < self.hot.len() && self.hot[hp].y == y && self.hot[hp].x < e.top.x {
                self.add_point(i, self.hot[hp]);
                hp += 1;
            }
        }
        self.level_end(at);
        if shifted {
            from
        } else {
            from + 1
        }
    }

    fn level_left(&mut self, y: i32, from: usize) -> usize {
        let i = self.active[from];
        let next = from + 1;
        let mut at = from;
        let pair = if self.is_maxima(i, y) { self.pair_at(i) } else { usize::MAX };
        let e = *self.edge(i);
        let more = self.b[i as usize].cur + 1 != self.b[i as usize].end;
        let mut hp = self.hot_at;
        while hp < self.hot.len() && (self.hot[hp].y < y || (self.hot[hp].y == y && self.hot[hp].x < e.top.x)) {
            hp += 1;
        }
        // From here on `hp` is one past the pixel it stands for.
        let mut k = from;
        while k > 0 {
            let o = self.active[k - 1];
            if o == NIL {
                k -= 1;
                continue;
            }
            let x = self.b[o as usize].x;
            while hp > 0 && self.hot[hp - 1].y == y && self.hot[hp - 1].x > round(x) && self.hot[hp - 1].x > e.top.x {
                if self.has_ring(i) {
                    self.add_point(i, self.hot[hp - 1]);
                }
                hp -= 1;
            }
            if above(e.top.x as f64, x) {
                break;
            }
            if round(x) == e.top.x && more && e.dx < self.e[self.b[i as usize].cur as usize + 1].dx {
                break;
            }
            let here = Pt { x: round(x), y };
            if self.has_ring(i) {
                self.add_point(i, here);
            }
            if k - 1 == pair {
                if self.has_ring(i) && self.has_ring(o) {
                    self.local_max(i, o, e.top);
                }
                self.active[k - 1] = NIL;
                self.active[at] = NIL;
                return next;
            }
            self.cross(o, i, here);
            self.active.swap(at, k - 1);
            at = k - 1;
            k -= 1;
        }
        if self.has_ring(i) {
            while hp > 0 && self.hot[hp - 1].y == y && self.hot[hp - 1].x > e.top.x {
                self.add_point(i, self.hot[hp - 1]);
                hp -= 1;
            }
        }
        self.level_end(at);
        next
    }

    // Rings and what lies in what

    fn children(&mut self, r: Id) -> &mut Vec<Id> {
        if r == NIL {
            &mut self.top
        } else {
            &mut self.r[r as usize].children
        }
    }
    fn set_child(&mut self, r: Id, parent: Id) {
        let c = self.children(parent);
        match c.iter_mut().find(|c| **c == NIL) {
            Some(c) => *c = r,
            None => c.push(r),
        }
    }
    fn drop_child(&mut self, r: Id) {
        let parent = self.r[r as usize].parent;
        if let Some(c) = self.children(parent).iter_mut().find(|c| **c == r) {
            *c = NIL;
        }
    }
    fn fits(&mut self, r: Id, parent: Id) -> Res<()> {
        let hole = self.is_hole(r);
        if (parent == NIL && hole) || (parent != NIL && hole == self.is_hole(parent)) {
            return Err(Failed);
        }
        Ok(())
    }
    fn assign(&mut self, r: Id, parent: Id) -> Res<()> {
        self.fits(r, parent)?;
        self.set_child(r, parent);
        self.r[r as usize].parent = parent;
        Ok(())
    }
    fn reassign(&mut self, r: Id, parent: Id) -> Res<()> {
        self.fits(r, parent)?;
        self.drop_child(r);
        self.set_child(r, parent);
        self.r[r as usize].parent = parent;
        Ok(())
    }
    /// `ring1_replaces_ring2`
    fn replace(&mut self, r1: Id, r2: Id) {
        for k in 0..self.r[r2 as usize].children.len() {
            let c = self.r[r2 as usize].children[k];
            if c != NIL {
                self.r[c as usize].parent = r1;
                self.set_child(c, r1);
                self.r[r2 as usize].children[k] = NIL;
            }
        }
        self.drop_child(r2);
        self.reset(r2);
    }
    fn reset(&mut self, r: Id) {
        let r = &mut self.r[r as usize];
        r.points = NIL;
        r.area = f64::NAN;
        r.hole = false;
        r.bbox = [0; 4];
        r.size = 0;
    }
    /// Drops a ring but not what lies in it, which is left without a parent.
    fn remove_ring(&mut self, r: Id, points: bool) {
        self.r[r as usize].children.fill(NIL);
        self.drop_child(r);
        let start = self.r[r as usize].points;
        if points && start != NIL {
            self.kill(start, NIL);
        }
        self.reset(r);
    }
    /// Takes points out of use from `i` up to `end`, or all the way around.
    fn kill(&mut self, mut i: Id, end: Id) {
        let before = self.p[i as usize].prev;
        self.p[before as usize].next = NIL;
        while i != NIL && i != end {
            let n = self.p[i as usize].next;
            self.p[i as usize] = Point { ring: NIL, next: NIL, prev: NIL, ..self.p[i as usize] };
            i = n;
        }
    }
    fn depth(&self, mut r: Id) -> usize {
        let mut d = 0;
        while r != NIL && self.r[r as usize].parent != NIL {
            d += 1;
            r = self.r[r as usize].parent;
        }
        d
    }

    /// Area, number of points and bounds
    fn measure(&self, start: Id) -> (f64, usize, Box4) {
        let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let (mut n, mut a) = (0, 0.0);
        let mut i = start;
        loop {
            let d = &self.p[i as usize];
            n += 1;
            b = [b[0].min(d.p.x), b[1].min(d.p.y), b[2].max(d.p.x), b[3].max(d.p.y)];
            let q = self.p[d.prev as usize].p;
            a += (q.x as C + d.p.x as C) as f64 * (q.y as C - d.p.y as C) as f64;
            i = d.next;
            if i == start {
                return (a * 0.5, n, b);
            }
        }
    }
    fn recalculate(&mut self, r: Id) {
        let p = self.r[r as usize].points;
        if p != NIL {
            let m = self.measure(p);
            self.set_stats(r, m);
        }
    }
    fn set_stats(&mut self, r: Id, m: (f64, usize, Box4)) {
        let r = &mut self.r[r as usize];
        (r.area, r.size, r.bbox) = m;
        r.hole = r.area.is_nan() || r.area <= 0.0;
    }
    fn area(&mut self, r: Id) -> f64 {
        if self.r[r as usize].area.is_nan() {
            self.recalculate(r);
        }
        self.r[r as usize].area
    }
    fn is_hole(&mut self, r: Id) -> bool {
        self.area(r);
        self.r[r as usize].hole
    }

    /// -1 on the line, 0 inside, 1 outside
    fn point_in(&self, at: Pt, start: Id) -> i32 {
        let mut r = 1;
        let mut i = start;
        loop {
            let d = &self.p[i as usize];
            let (a, b) = (d.p, self.p[d.next as usize].p);
            if b.y == at.y && (b.x == at.x || (a.y == at.y && ((b.x > at.x) == (a.x < at.x)))) {
                return -1;
            }
            if (a.y < at.y) != (b.y < at.y) {
                if a.x >= at.x && b.x > at.x {
                    r = 1 - r;
                } else if a.x >= at.x || b.x > at.x {
                    let v = |p: i32, q: i32| (p as C - q as C) as f64;
                    let c = v(a.x, at.x) * v(b.y, at.y) - v(b.x, at.x) * v(a.y, at.y);
                    if zero(c) {
                        return -1;
                    }
                    if (c > 0.0) == (b.y > a.y) {
                        r = 1 - r;
                    }
                }
            }
            i = d.next;
            if i == start {
                return r;
            }
        }
    }
    fn spot_in(&self, at: (f64, f64), start: Id) -> i32 {
        let mut r = 1;
        let mut i = start;
        loop {
            let d = &self.p[i as usize];
            let f = |p: Pt| (p.x as f64, p.y as f64);
            let (a, b) = (f(d.p), f(self.p[d.next as usize].p));
            if same(b.1, at.1) && (same(b.0, at.0) || (same(a.1, at.1) && ((b.0 > at.0) == (a.0 < at.0)))) {
                return -1;
            }
            if (a.1 < at.1) != (b.1 < at.1) {
                let (l, m) = (at_least(a.0, at.0), b.0 > at.0);
                if l && m {
                    r = 1 - r;
                } else if l || m {
                    let c = (a.0 - at.0) * (b.1 - at.1) - (b.0 - at.0) * (a.1 - at.1);
                    if zero(c) {
                        return -1;
                    }
                    if (c > 0.0) == (b.1 > a.1) {
                        r = 1 - r;
                    }
                }
            }
            i = d.next;
            if i == start {
                return r;
            }
        }
    }

    /// `poly2_contains_poly1`
    fn contains(&mut self, inner: Id, outer: Id) -> Res<bool> {
        let (a, b) = (self.r[inner as usize].bbox, self.r[outer as usize].bbox);
        if !(b[2] >= a[2] && b[3] >= a[3] && b[0] <= a[0] && b[1] <= a[1])
            || self.area(outer).abs() < self.area(inner).abs()
        {
            return Ok(false);
        }
        let first = self.p[self.r[inner as usize].points as usize].next;
        let other = self.p[self.r[outer as usize].points as usize].next;
        let mut i = first;
        loop {
            let k = self.point_in(self.p[i as usize].p, other);
            if k != -1 {
                return Ok(k == 0);
            }
            i = self.p[i as usize].next;
            if i == first {
                break;
            }
        }
        // Every corner lies on the other one: try the middle of a corner.
        loop {
            let d = self.p[i as usize];
            let (a, b, c) = (self.p[d.prev as usize].p, d.p, self.p[d.next as usize].p);
            let (v1, v2) = (crate::geo::sub(b, a), crate::geo::sub(c, b));
            let turn = v1.x * v2.y - v2.x * v1.y;
            let area = self.area(d.ring);
            if (turn < 0 && area > 0.0) || (turn > 0 && area < 0.0) {
                let sum = |a: i32, b: i32, c: i32| (a as C + b as C + c as C) as f64 / 3.0;
                let at = (sum(a.x, b.x, c.x), sum(a.y, b.y, c.y));
                if self.spot_in(at, first) == 0 {
                    return Ok(self.spot_in(at, other) == 0);
                }
            }
            i = d.next;
            if i == first {
                return Err(Failed);
            }
        }
    }

    // Putting right what rounding has made of the outlines

    fn correct(&mut self) -> Res<()> {
        let mut all: Vec<Id> = (0..self.p.len() as Id).collect();
        let depth: Vec<usize> = (0..self.r.len() as Id).map(|r| self.depth(r)).collect();
        let p = &self.p;
        all.sort_by(|&a, &b| {
            let (x, y) = (&p[a as usize], &p[b as usize]);
            let deep = |r: Id| if r == NIL { 0 } else { depth[r as usize] };
            y.p.y.cmp(&x.p.y).then(x.p.x.cmp(&y.p.x)).then_with(|| deep(y.ring).cmp(&deep(x.ring)))
        });
        for r in 0..self.r.len() as Id {
            if self.r[r as usize].points == NIL {
                continue;
            }
            self.recalculate(r);
            if self.r[r as usize].size < 3 {
                self.remove_ring(r, true);
                continue;
            }
            if (self.depth(r) & 1 == 1) != self.r[r as usize].hole {
                let start = self.r[r as usize].points;
                let mut i = start;
                loop {
                    let d = &mut self.p[i as usize];
                    std::mem::swap(&mut d.next, &mut d.prev);
                    i = d.prev;
                    if i == start {
                        break;
                    }
                }
                self.recalculate(r);
            }
        }
        // Points that ended up on the same spot
        let mut groups: Vec<(usize, usize)> = vec![];
        let mut i = 0;
        while i < all.len() {
            let mut k = i + 1;
            while k < all.len() && self.p[all[k] as usize].p == self.p[all[i] as usize].p {
                k += 1;
            }
            if k > i + 1 {
                groups.push((i, k));
            }
            i = k;
        }
        for &(a, b) in &groups {
            self.collinear(&all[a..b]);
        }
        self.self_crossings(false)?;
        self.rebuild_tree()?;
        loop {
            let mut links = Links::default();
            for &(a, b) in &groups {
                let g = &all[a..b];
                for i in 0..g.len() {
                    for k in i + 1..g.len() {
                        if self.p[g[i] as usize].ring == NIL {
                            break;
                        }
                        if self.p[g[k] as usize].ring != NIL {
                            self.chained(&mut links, g[i], g[k])?;
                        }
                    }
                }
            }
            if !self.self_crossings(true)? {
                return Ok(());
            }
        }
    }

    fn collinear(&mut self, group: &[Id]) {
        for &a in group {
            if self.p[a as usize].ring == NIL {
                continue;
            }
            let mut k = 0;
            while k < group.len() && self.p[a as usize].ring != NIL {
                let b = group[k];
                if self.p[b as usize].ring != NIL && b != a && self.collinear_pair(a, b) {
                    k = 0;
                } else {
                    k += 1;
                }
            }
        }
    }

    fn collinear_pair(&mut self, a: Id, b: Id) -> bool {
        if self.drop_twins(a, b) {
            return true;
        }
        let (pa, pb) = (self.p[a as usize], self.p[b as usize]);
        let at = |i: Id| self.p[i as usize].p;
        if at(pa.next) != at(pb.prev) && at(pb.next) != at(pa.prev) {
            if pa.ring == pb.ring {
                self.split(a, b);
                return true;
            }
            return false;
        }
        let (ra, rb) = (pa.ring, pb.ring);
        let bigger = ra == rb || self.area(ra).abs() > self.area(rb).abs();
        let path = self.shared_path(a, b);
        let (x, y) = self.cut_path(path);
        if ra == rb {
            if x == NIL {
                self.remove_ring(ra, false);
            } else {
                if y != NIL {
                    let r = self.new_ring();
                    self.r[r as usize].points = y;
                    self.recalculate(r);
                    self.update_ring(r);
                }
                self.r[ra as usize].points = x;
                self.recalculate(ra);
            }
            return true;
        }
        if x == NIL {
            self.remove_ring(ra, false);
            self.remove_ring(rb, false);
            return true;
        }
        let (keep, gone) = if bigger { (ra, rb) } else { (rb, ra) };
        self.r[keep as usize].points = x;
        self.update_ring(keep);
        self.recalculate(keep);
        if self.r[keep as usize].size < 3 {
            self.remove_ring(keep, true);
        }
        self.remove_ring(gone, false);
        true
    }

    /// `remove_duplicate_points`: true if either is gone afterwards.
    fn drop_twins(&mut self, a: Id, b: Id) -> bool {
        let forget = |s: &mut Self, keep: Id, gone: Id| {
            let d = s.p[gone as usize];
            s.p[d.prev as usize].next = d.next;
            s.p[d.next as usize].prev = d.prev;
            s.p[gone as usize] = Point { ring: NIL, next: NIL, prev: NIL, ..d };
            let r = s.p[keep as usize].ring;
            if s.r[r as usize].points == gone {
                s.r[r as usize].points = keep;
            }
        };
        let (pa, pb) = (self.p[a as usize], self.p[b as usize]);
        if pa.ring == pb.ring && (pa.next == b || pb.next == a) {
            forget(self, a, b);
            return true;
        }
        for (i, other) in [(a, b), (b, a)] {
            for forward in [true, false] {
                loop {
                    let d = self.p[i as usize];
                    let n = if forward { d.next } else { d.prev };
                    if n == i || self.p[n as usize].p != d.p {
                        break;
                    }
                    forget(self, i, n);
                }
            }
            if self.p[i as usize].next == i {
                self.remove_ring(self.p[i as usize].ring, true);
                return true;
            }
            if self.p[other as usize].ring == NIL {
                return true;
            }
        }
        false
    }

    /// `find_start_and_end_of_collinear_edges`: how far two outlines run back along each other.
    fn shared_path(&self, a: Id, b: Id) -> [Id; 4] {
        let one = self.p[a as usize].ring == self.p[b as usize].ring;
        let at = |i: Id| self.p[i as usize].p;
        let (next, prev) = (|i: Id| self.p[i as usize].next, |i: Id| self.p[i as usize].prev);
        let walk = |from: Id, to: Id, limit: Option<(Id, Id)>| {
            let (mut back, mut forward) = (from, to);
            let mut first = true;
            loop {
                while at(prev(back)) == at(back) && back != forward {
                    back = prev(back);
                    if back == from {
                        break;
                    }
                }
                if back == forward {
                    return (prev(back), next(forward));
                }
                while at(next(forward)) == at(forward) && back != forward {
                    forward = next(forward);
                    if forward == to {
                        break;
                    }
                }
                if !first && (back == from || forward == to) {
                    return (back, forward);
                }
                let met = !first && limit.is_some_and(|(e, s)| back == e || forward == s);
                if back == forward || met {
                    return (prev(back), next(forward));
                }
                back = prev(back);
                forward = next(forward);
                first = false;
                if at(back) != at(forward) {
                    return (back, forward);
                }
            }
        };
        let trim = |(back, forward): (Id, Id), from: Id, to: Id| {
            let mut start = next(back);
            while !one && at(start) == at(next(start)) && start != from {
                start = next(start);
            }
            let mut end = prev(forward);
            while !one && at(end) == at(prev(end)) && end != to {
                end = prev(end);
            }
            (start, end)
        };
        let (start_a, end_b) = trim(walk(a, b, None), a, b);
        let (start_b, end_a) = trim(walk(b, a, Some((end_b, start_a))), b, a);
        [start_a, end_a, start_b, end_b]
    }

    /// `fix_collinear_path`
    fn cut_path(&mut self, [s1, e1, s2, e2]: [Id; 4]) -> (Id, Id) {
        let (left, right) = (s1 == e2, s2 == e1);
        let join = |s: &mut Self, a: Id, b: Id| {
            s.p[a as usize].next = b;
            s.p[b as usize].prev = a;
        };
        if left && right {
            // The original stops after one point here, having just cut it off from the next.
            let d = self.p[s1 as usize];
            self.p[d.prev as usize].next = NIL;
            let mut i = s1;
            while i != NIL {
                let n = self.p[i as usize].next;
                let q = self.p[i as usize].prev;
                if q != NIL {
                    self.p[q as usize].next = NIL;
                }
                self.p[i as usize].prev = NIL;
                self.p[i as usize].ring = NIL;
                i = n;
            }
            return (NIL, NIL);
        }
        if left || right {
            let (s, e) = if left { (s2, e1) } else { (s1, e2) };
            let prev = self.p[s as usize].prev;
            if s != e {
                self.cut_off(s, e);
            }
            join(self, prev, e);
            return (e, NIL);
        }
        let (p1, p2) = (self.p[s1 as usize].prev, self.p[s2 as usize].prev);
        self.cut_off(s1, e1);
        self.cut_off(s2, e2);
        match (s1 == e1, s2 == e2) {
            (true, true) => (NIL, NIL),
            (true, false) => {
                join(self, p2, e2);
                (e2, NIL)
            }
            (false, true) => {
                join(self, p1, e1);
                (e1, NIL)
            }
            (false, false) => {
                join(self, p1, e2);
                join(self, p2, e1);
                (e1, e2)
            }
        }
    }
    fn cut_off(&mut self, from: Id, to: Id) {
        let mut i = from;
        loop {
            let d = self.p[i as usize];
            if d.prev != NIL {
                self.p[d.prev as usize].next = NIL;
            }
            self.p[i as usize].prev = NIL;
            self.p[i as usize].ring = NIL;
            i = self.p[i as usize].next;
            if i == to || i == NIL {
                return;
            }
        }
    }

    /// `correct_self_intersection`: an outline that touches itself becomes two.
    fn split(&mut self, a: Id, b: Id) -> Id {
        let r = self.p[a as usize].ring;
        if r != self.p[b as usize].ring {
            return NIL;
        }
        let (c, d) = (self.p[a as usize].prev, self.p[b as usize].prev);
        self.p[a as usize].prev = d;
        self.p[d as usize].next = a;
        self.p[b as usize].prev = c;
        self.p[c as usize].next = b;
        let new = self.new_ring();
        let (x, y) = (self.measure(a), self.measure(b));
        let ((p1, m1), (p2, m2)) = if x.0.abs() > y.0.abs() { ((a, x), (b, y)) } else { ((b, y), (a, x)) };
        self.r[r as usize].points = p1;
        self.set_stats(r, m1);
        self.r[new as usize].points = p2;
        self.set_stats(new, m2);
        self.update_ring(new);
        new
    }

    fn by_area(&mut self, largest: bool) -> Vec<Id> {
        let area: Vec<f64> = (0..self.r.len() as Id)
            .map(|r| if self.r[r as usize].points == NIL { -1.0 } else { self.area(r).abs() })
            .collect();
        let mut all: Vec<Id> = (0..self.r.len() as Id).collect();
        all.sort_by(|&a, &b| {
            let (x, y) = (area[a as usize], area[b as usize]);
            if x < 0.0 || y < 0.0 {
                (x < 0.0).cmp(&(y < 0.0))
            } else if largest {
                y.total_cmp(&x)
            } else {
                x.total_cmp(&y)
            }
        });
        all
    }

    fn self_crossings(&mut self, tree: bool) -> Res<bool> {
        let mut fixed = false;
        for r in self.by_area(false) {
            if self.r[r as usize].corrected || self.r[r as usize].points == NIL {
                continue;
            }
            let mut pts = vec![];
            let start = self.r[r as usize].points;
            let mut i = start;
            loop {
                pts.push(i);
                i = self.p[i as usize].next;
                if i == start {
                    break;
                }
            }
            pts.sort_by_key(|&i| {
                let p = self.p[i as usize].p;
                (-(p.y as C), p.x)
            });
            let mut new = vec![];
            let mut i = 0;
            while i < pts.len() {
                let mut k = i + 1;
                while k < pts.len() && self.p[pts[k] as usize].p == self.p[pts[i] as usize].p {
                    k += 1;
                }
                for x in i..k {
                    for y in x + 1..k {
                        let (a, b) = (pts[x], pts[y]);
                        if self.p[a as usize].ring != NIL && self.p[b as usize].ring != NIL {
                            let n = self.split(a, b);
                            if n != NIL {
                                new.push(n);
                            }
                        }
                    }
                }
                i = k;
            }
            if tree {
                self.parents(r, new)?;
            }
            self.r[r as usize].corrected = true;
            fixed = true;
        }
        Ok(fixed)
    }

    fn take_children(&mut self, new: Id, from: Id, not: &[Id]) -> Res<()> {
        let kids = self.children(from).clone();
        for c in kids {
            if c != NIL && !not.contains(&c) && self.contains(c, new)? {
                self.reassign(c, new)?;
            }
        }
        Ok(())
    }

    fn find_parent(&mut self, r: Id, parent: Id) -> Res<bool> {
        for c in self.r[parent as usize].children.clone() {
            if c == NIL {
                continue;
            }
            for g in self.r[c as usize].children.clone() {
                if g != NIL && self.find_parent(r, g)? {
                    return Ok(true);
                }
            }
        }
        if self.contains(r, parent)? {
            self.reassign(r, parent)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `assign_new_ring_parents`
    fn parents(&mut self, old: Id, mut new: Vec<Id>) -> Res<()> {
        new.retain(|&r| self.r[r as usize].points != NIL && !zero(self.area(r)));
        if new.is_empty() {
            return Ok(());
        }
        let up = self.r[old as usize].parent;
        let positive = self.area(old) > 0.0;
        if let [r] = new[..] {
            return if (self.area(r) > 0.0) == positive {
                self.assign(r, up)?;
                self.take_children(r, old, &new)
            } else {
                self.assign(r, old)?;
                self.take_children(r, up, &new)
            };
        }
        new.sort_by(|&a, &b| self.r[b as usize].area.abs().total_cmp(&self.r[a as usize].area.abs()));
        for k in 0..new.len() {
            let r = new[k];
            let alike = (self.area(r) > 0.0) == positive;
            let mut found = false;
            for &s in &new[..k] {
                if self.r[s as usize].parent != up {
                    continue;
                }
                if alike {
                    for c in self.r[s as usize].children.clone() {
                        if c != NIL && self.find_parent(r, c)? {
                            self.take_children(r, old, &new)?;
                            found = true;
                            break;
                        }
                    }
                } else if self.find_parent(r, s)? {
                    self.take_children(r, up, &new)?;
                    found = true;
                }
                if found {
                    break;
                }
            }
            if found {
                continue;
            }
            if alike {
                for c in self.r[old as usize].children.clone() {
                    if c != NIL && self.find_parent(r, c)? {
                        self.take_children(r, old, &new)?;
                        found = true;
                        break;
                    }
                }
                if !found {
                    self.assign(r, up)?;
                    self.take_children(r, old, &new)?;
                }
            } else if self.find_parent(r, old)? {
                self.take_children(r, up, &new)?;
            } else {
                return Err(Failed);
            }
        }
        Ok(())
    }

    /// `correct_tree`
    fn rebuild_tree(&mut self) -> Res<()> {
        let all = self.by_area(true);
        for k in 0..all.len() {
            let r = all[k];
            if self.r[r as usize].points == NIL {
                continue;
            }
            if self.r[r as usize].size < 3 || zero(self.area(r)) {
                self.remove_ring(r, true);
                continue;
            }
            self.r[r as usize].corrected = true;
            let hole = self.is_hole(r);
            let mut found = false;
            for &o in all[..k].iter().rev() {
                if self.is_hole(o) != hole && self.contains(r, o)? {
                    self.reassign(r, o)?;
                    found = true;
                    break;
                }
            }
            if !found {
                if hole {
                    return Err(Failed);
                }
                self.reassign(r, NIL)?;
            }
        }
        Ok(())
    }

    /// `find_intersect_loop`: a way from ring to ring over shared points back to the first.
    fn find_loop(
        &mut self,
        links: &mut Links,
        list: &mut Vec<(Id, Pair)>,
        [parent, origin, search]: [Id; 3],
        seen: &mut HashSet<Id>,
        first: Pt,
        prev: Pt,
    ) -> bool {
        let mut hit = None;
        links.sieve(search, |l| {
            let (r1, r2) = (self.p[l.a as usize].ring, self.p[l.b as usize].ring);
            if r1 == NIL || r2 == NIL || r1 != search || (!self.is_hole(r1) && !self.is_hole(r2)) {
                return Sieve::Drop;
            }
            let at = self.p[l.b as usize].p;
            if r2 == origin
                && (parent == r2 || parent == self.r[r2 as usize].parent)
                && prev != at
                && first != at
            {
                hit = Some(l);
                return Sieve::Stop;
            }
            Sieve::Keep
        });
        if let Some(l) = hit {
            list.insert(0, (search, l));
            return true;
        }
        seen.insert(search);
        for l in links.get(search) {
            let r = self.p[l.b as usize].ring;
            let at = self.p[l.b as usize].p;
            if r == NIL
                || seen.contains(&r)
                || (parent != r && parent != self.r[r as usize].parent)
                || zero(self.area(r))
                || prev == at
            {
                continue;
            }
            if self.find_loop(links, list, [parent, origin, r], seen, first, at) {
                list.insert(0, (search, l));
                return true;
            }
        }
        false
    }

    /// `process_single_intersection`
    fn chained(&mut self, links: &mut Links, j: Id, k: Id) -> Res<()> {
        let (rj, rk) = (self.p[j as usize].ring, self.p[k as usize].ring);
        if rj == rk || (!self.is_hole(rj) && !self.is_hole(rk)) {
            return Ok(());
        }
        let (mut origin, mut parent, search, mut o1, mut o2);
        if !self.is_hole(rj) {
            (origin, parent, search, o1, o2) = (rj, rj, rk, j, k);
        } else if !self.is_hole(rk) {
            (origin, parent, search, o1, o2) = (rk, rk, rj, k, j);
        } else {
            (origin, parent, search, o1, o2) = (rj, self.r[rj as usize].parent, rk, j, k);
        }
        if parent != self.r[search as usize].parent {
            return Ok(());
        }
        let mut found = false;
        let mut list: Vec<(Id, Pair)> = vec![];
        let at = self.p[o1 as usize].p;
        links.sieve(search, |l| {
            let (r1, r2) = (self.p[l.a as usize].ring, self.p[l.b as usize].ring);
            if r1 == NIL || r2 == NIL {
                return Sieve::Drop;
            }
            if r2 == origin {
                found = true;
                if at != self.p[l.b as usize].p {
                    list.push((search, l));
                    return Sieve::Stop;
                }
            }
            Sieve::Keep
        });
        if list.is_empty() {
            let mut seen = HashSet::from([search]);
            for l in links.get(search) {
                let r = self.p[l.b as usize].ring;
                let q = self.p[l.b as usize].p;
                let first = self.p[o2 as usize].p;
                if r != search
                    && first != q
                    && r != NIL
                    && (parent == r || parent == self.r[r as usize].parent)
                    && !zero(self.area(r))
                    && self.find_loop(links, &mut list, [parent, origin, r], &mut seen, first, q)
                {
                    found = true;
                    list.insert(0, (search, l));
                    break;
                }
            }
        }
        if !found {
            links.add(origin, o1, o2);
            links.add(search, o2, o1);
            return Ok(());
        }
        if list.is_empty() {
            if !links.get(origin).iter().any(|l| self.p[l.b as usize].ring == search) {
                links.add(origin, o1, o2);
            }
            return Ok(());
        }
        if self.is_hole(origin) {
            for l in &mut list {
                if !self.is_hole(l.0) {
                    std::mem::swap(&mut o1, &mut l.1.a);
                    std::mem::swap(&mut o2, &mut l.1.b);
                    std::mem::swap(&mut origin, &mut l.0);
                    parent = origin;
                    break;
                }
            }
        }
        let hole = self.is_hole(origin);
        for (a, b) in std::iter::once((o1, o2)).chain(list.iter().map(|l| (l.1.a, l.1.b))) {
            let (an, bn) = (self.p[a as usize].next, self.p[b as usize].next);
            self.p[a as usize].next = bn;
            self.p[b as usize].next = an;
            self.p[an as usize].prev = b;
            self.p[bn as usize].prev = a;
        }
        let new = self.new_ring();
        self.r[origin as usize].corrected = false;
        let (m1, m2) = (self.measure(o1), self.measure(o2));
        let ((p, m), (q, n)) = if hole && m1.0 < 0.0 { ((o1, m1), (o2, m2)) } else { ((o2, m2), (o1, m1)) };
        self.r[origin as usize].points = p;
        self.set_stats(origin, m);
        self.r[new as usize].points = q;
        self.set_stats(new, n);
        self.update_ring(origin);
        self.update_ring(new);
        self.r[origin as usize].bottom = NIL;
        for l in &list {
            self.r[l.0 as usize].bottom = NIL;
            let to = if hole { origin } else { self.r[origin as usize].parent };
            self.replace(to, l.0);
        }
        let from = if hole {
            self.assign(new, origin)?;
            parent
        } else {
            let up = self.r[origin as usize].parent;
            if self.is_hole(new) != self.is_hole(origin) {
                return Err(Failed);
            }
            self.set_child(new, up);
            self.r[new as usize].parent = up;
            origin
        };
        if from != NIL {
            for c in self.r[from as usize].children.clone() {
                if c != NIL && self.contains(c, new)? {
                    self.reassign(c, new)?;
                }
            }
        }
        let mut moved: Vec<(Id, Pair)> = vec![];
        for l in &list {
            for q in links.get(l.0) {
                let (r1, r2) = (self.p[q.a as usize].ring, self.p[q.b as usize].ring);
                if r1 != NIL && r2 != NIL && r1 != r2 && (self.is_hole(r1) || self.is_hole(r2)) {
                    moved.push((r1, q));
                }
            }
            links.0.remove(&l.0);
        }
        links.sieve(origin, |q| {
            let (r1, r2) = (self.p[q.a as usize].ring, self.p[q.b as usize].ring);
            if r1 == NIL || r2 == NIL || r1 == r2 {
                return Sieve::Drop;
            }
            let either = self.is_hole(r1) || self.is_hole(r2);
            if r1 != origin && either {
                moved.push((r1, q));
            }
            if r1 == origin && either {
                Sieve::Keep
            } else {
                Sieve::Drop
            }
        });
        for (r, q) in moved {
            links.add(r, q.a, q.b);
        }
        Ok(())
    }
}

/// How many sides go down to the next bottom, or up to the next top. Level ones on the way down
/// are turned round.
fn run(edges: &mut [Edge], up: bool) -> usize {
    let n = edges.len();
    if !up && edges[0].level() {
        edges[0].flip();
    }
    let end = |e: &Edge| if up { e.top } else { e.bot };
    let far = |e: &Edge| if up { e.bot } else { e.top };
    let mut turned = false;
    for i in 1..n {
        let (e, o) = (edges[i - 1], edges[i]);
        let (l, m) = (e.level(), o.level());
        if !m && !l && end(&e) == end(&o) {
            return i;
        }
        if !m && l {
            if turned && (end(&o) == e.bot || end(&o) == e.top) {
                return i;
            }
        } else if !turned && !l && m && (end(&e) == end(&o) || end(&e) == far(&o)) {
            turned = true;
        }
        if !up && m {
            edges[i].flip();
        }
    }
    n
}

/// `fix_horizontals`: turns level sides so that each begins where the last one ended.
fn line_up(v: &mut [Edge]) {
    if v.len() < 2 {
        return;
    }
    if v[0].level() && v[1].bot != v[0].top {
        v[0].flip();
    }
    for i in 1..v.len() {
        if v[i].level() && v[i - 1].top != v[i].bot {
            v[i].flip();
        }
    }
}

/// Joins outlines on whatever grid their points lie.
pub fn union(paths: &[Poly]) -> Res<Vec<Poly>> {
    let mut w = Wagyu::default();
    for p in paths {
        w.add(p)?;
    }
    w.union()
}
