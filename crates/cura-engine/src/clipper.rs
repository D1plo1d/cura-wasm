//! Clipper 6.4.2 by Angus Johnson, ported step for step.
//!
//! CuraEngine clips every outline with it, and where a corner lands, in what order the outlines
//! come and where each one starts all show in the G-code. So this keeps to the original even
//! where there would be a shorter way. Edges and points live in arrays that are used again for
//! the next clip instead of being allocated one by one.
//!
//! The original is under the Boost Software License: <http://www.boost.org/LICENSE_1_0.txt>

use crate::geo::{pt, Poly, Pt, C};
use crate::stl::sort;
use std::cell::RefCell;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Intersection,
    Union,
    Difference,
    Xor,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fill {
    EvenOdd,
    NonZero,
    Positive,
    Negative,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Subject,
    Clip,
}

type Id = u32;
const NIL: Id = u32::MAX;
const UNASSIGNED: i32 = -1;
const SKIP: i32 = -2;
const HORIZONTAL: f64 = -1.0e40;
const LEFT: u8 = 1;
const RIGHT: u8 = 2;

#[derive(Clone, Copy)]
struct Edge {
    bot: Pt,
    curr: Pt,
    top: Pt,
    dx: f64,
    kind: Kind,
    side: u8,
    delta: i32,
    cnt: i32,
    cnt2: i32,
    out: i32,
    next: Id,
    prev: Id,
    next_lml: Id,
    next_ael: Id,
    prev_ael: Id,
    next_sel: Id,
    prev_sel: Id,
}

#[derive(Clone, Copy)]
struct Minimum {
    y: i32,
    left: Id,
    right: Id,
}

#[derive(Clone, Copy)]
struct Cross {
    a: Id,
    b: Id,
    p: Pt,
}

#[derive(Clone, Copy)]
struct OutPt {
    p: Pt,
    idx: u32,
    next: Id,
    prev: Id,
}

#[derive(Clone, Copy)]
struct OutRec {
    idx: u32,
    hole: bool,
    open: bool,
    first_left: Id,
    pts: Id,
    bottom: Id,
    node: Id,
}

#[derive(Clone, Copy)]
struct Joint {
    a: Id,
    b: Id,
    off: Pt,
}

/// An outline with what lies in it: holes in outlines, islands in holes.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub contour: Poly,
    pub children: Vec<u32>,
    pub open: bool,
}

/// The first node is the root and has no contour.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn root(&self) -> &Node {
        &self.nodes[0]
    }
    /// `ClosedPathsFromPolyTree` and `PolyTreeToPaths`: outlines depth first.
    pub fn paths(mut self, open: bool) -> Vec<Poly> {
        let mut out = vec![];
        let mut stack: Vec<u32> = self.nodes[0].children.iter().rev().copied().collect();
        while let Some(i) = stack.pop() {
            let n = &mut self.nodes[i as usize];
            if open || !n.open {
                out.push(std::mem::take(&mut n.contour));
            }
            stack.extend(n.children.iter().rev());
        }
        out
    }
    pub fn open_paths(mut self) -> Vec<Poly> {
        let all = std::mem::take(&mut self.nodes[0].children);
        let open = all.into_iter().filter(|&i| self.nodes[i as usize].open).collect::<Vec<_>>();
        open.into_iter().map(|i| std::mem::take(&mut self.nodes[i as usize].contour)).collect()
    }
}

/// What the sweep needs to know at every height of an active edge. Mostly nothing happens there but that one edge goes
/// over into the next, and this says so without a look at the edges themselves.
#[derive(Clone, Copy)]
struct Hot {
    bot_x: f64,
    bot_y: f64,
    dx: f64,
    /// Where it is now, not rounded
    x: f64,
    top_y: i32,
    id: Id,
}
impl Hot {
    #[inline(always)]
    fn new(id: Id, d: &Edge, x: i32) -> Hot {
        Hot { bot_x: d.bot.x as f64, bot_y: d.bot.y as f64, dx: d.dx, x: x as f64, top_y: d.top.y, id }
    }
}
/// Rounded to whole microns, two edges can only be the wrong way round if they are nearer than this.
const NEAR: f64 = 1.01;

/// The active edges from left to right
#[derive(Default)]
struct Line {
    /// They are others now, or in another order.
    stale: bool,
    hot: Vec<Hot>,
    /// Places of those that end at this height
    ends: Vec<u32>,
}

impl Line {
    /// Goes to the next height.
    #[inline]
    fn look(&mut self, y: i32) -> Look {
        let (at, mut last) = (y as f64, f64::MIN);
        let mut l = Look { near: (u32::MAX, 0), ends: 0, end: 0, next: i32::MIN };
        for (k, h) in (0..).zip(&mut self.hot) {
            h.x = h.bot_x + h.dx * (at - h.bot_y);
            let near = h.x - last < NEAR;
            l.near.0 = l.near.0.min(if near { k } else { u32::MAX });
            l.near.1 = if near { k } else { l.near.1 };
            last = h.x;
            let here = h.top_y == y;
            l.ends += here as u32;
            l.end = if here { k } else { l.end };
            l.next = l.next.max(if here { i32::MIN } else { h.top_y });
        }
        l
    }
    /// The first place from `from` up to `to` where an edge may have changed places with the one before it
    #[inline]
    fn doubt(&self, from: usize, to: usize) -> Option<usize> {
        // An edge is rounded one way or the other only where it is right between two units.
        const TIE: f64 = 1e-4;
        // Makes all of them positive, and still leaves a millionth of a unit.
        const UP: f64 = (1u64 << 32) as f64;
        let low = |x: f64| (x + UP + (0.5 - TIE)) as u64;
        let high = |x: f64| (x + UP + (0.5 + TIE)) as u64;
        self.hot[from - 1..=to].windows(2).position(|w| w[1].x - w[0].x < NEAR && high(w[0].x) > low(w[1].x)).map(|k| from + k)
    }
}

/// What there is to do at a height
struct Look {
    /// The first and the last edge so close to the one before it that they may have changed places
    near: (u32, u32),
    /// How many edges end, and where the last of them is
    ends: u32,
    end: u32,
    /// Where the next edge ends
    next: i32,
}

struct Failed;
type Res<T> = Result<T, Failed>;

pub struct Clipper {
    e: Vec<Edge>,
    minima: Vec<Minimum>,
    current: usize,
    open: bool,
    beams: BinaryHeap<i32>,
    /// For closed outlines it is enough to know the first of them.
    next: i32,
    active: Id,
    sorted: Id,
    p: Vec<OutPt>,
    rec: Vec<OutRec>,
    joins: Vec<Joint>,
    ghosts: Vec<Joint>,
    crosses: Vec<Cross>,
    maxima: Vec<i32>,
    /// The height the sweep is at
    now: i32,
    /// Whether every edge gets its `curr` at each height, as in the original
    eager: bool,
    line: Box<Line>,
    op: Op,
    subject: Fill,
    clip: Fill,
    pub reverse: bool,
    pub strict: bool,
    pub collinear: bool,
    tree: bool,
}

#[inline(always)]
fn round(v: f64) -> C {
    if v < 0.0 {
        (v - 0.5) as C
    } else {
        (v + 0.5) as C
    }
}

#[inline(always)]
fn slopes3(a: Pt, b: Pt, c: Pt) -> bool {
    (a.y as C - b.y as C) * (b.x as C - c.x as C) == (a.x as C - b.x as C) * (b.y as C - c.y as C)
}
#[inline(always)]
fn slopes4(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    (a.y as C - b.y as C) * (c.x as C - d.x as C) == (a.x as C - b.x as C) * (c.y as C - d.y as C)
}
#[inline]
fn between(a: Pt, b: Pt, c: Pt) -> bool {
    if a == c || a == b || c == b {
        false
    } else if a.x != c.x {
        (b.x > a.x) == (b.x < c.x)
    } else {
        (b.y > a.y) == (b.y < c.y)
    }
}
fn overlap(mut a: i32, mut b: i32, mut c: i32, mut d: i32) -> bool {
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    if c > d {
        std::mem::swap(&mut c, &mut d);
    }
    a < d && c < b
}
#[inline]
fn slope(a: Pt, b: Pt) -> f64 {
    if a.y == b.y {
        HORIZONTAL
    } else {
        (b.x as C - a.x as C) as f64 / (b.y as C - a.y as C) as f64
    }
}

impl Edge {
    #[inline(always)]
    fn horizontal(&self) -> bool {
        self.dx == HORIZONTAL
    }
    #[inline(always)]
    fn top_x(&self, y: i32) -> i32 {
        if y == self.top.y {
            self.top.x
        } else {
            let d = round(self.dx * (y as C - self.bot.y as C) as f64);
            if d.unsigned_abs() > 1 << 31 {
                // A level edge that is still there at another height, which only open lines manage:
                // the original overflows to far on the left.
                return i32::MIN / 2 + self.bot.x;
            }
            (self.bot.x as C + d) as i32
        }
    }
    #[inline(always)]
    fn flip(&mut self) {
        std::mem::swap(&mut self.top.x, &mut self.bot.x);
    }
}

/// Twice as precise as needed, but the sum must come out as in the original.
pub fn area(p: &[Pt]) -> f64 {
    if p.len() < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    let mut j = p[p.len() - 1];
    for &i in p {
        a += (j.x as f64 + i.x as f64) * (j.y as f64 - i.y as f64);
        j = i;
    }
    -a * 0.5
}

/// 0 outside, 1 inside, -1 on the line.
pub fn point_in(at: Pt, path: &[Pt]) -> i32 {
    let n = path.len();
    if n < 3 {
        return 0;
    }
    let mut r = 0;
    let mut a = path[0];
    for i in 1..=n {
        let b = if i == n { path[0] } else { path[i] };
        if step(at, a, b, &mut r) {
            return -1;
        }
        a = b;
    }
    r
}

/// Counts a side for `point_in`. Says whether the point is on it.
#[inline(always)]
pub fn step(p: Pt, a: Pt, b: Pt, r: &mut i32) -> bool {
    if b.y == p.y && (b.x == p.x || (a.y == p.y && ((b.x > p.x) == (a.x < p.x)))) {
        return true;
    }
    if (a.y < p.y) != (b.y < p.y) {
        if a.x >= p.x && b.x > p.x {
            *r = 1 - *r;
        } else if a.x >= p.x || b.x > p.x {
            let d = (a.x as C - p.x as C) as f64 * (b.y as C - p.y as C) as f64
                - (b.x as C - p.x as C) as f64 * (a.y as C - p.y as C) as f64;
            if d == 0.0 {
                return true;
            }
            if (d > 0.0) == (b.y > a.y) {
                *r = 1 - *r;
            }
        }
    }
    false
}

impl Default for Clipper {
    fn default() -> Self {
        Clipper::new()
    }
}

macro_rules! e {
    ($s:ident, $i:expr) => {
        $s.e[$i as usize]
    };
}
macro_rules! p {
    ($s:ident, $i:expr) => {
        $s.p[$i as usize]
    };
}
macro_rules! rec {
    ($s:ident, $i:expr) => {
        $s.rec[$i as usize]
    };
}

impl Clipper {
    pub fn new() -> Clipper {
        Clipper {
            e: vec![],
            minima: vec![],
            current: 0,
            open: false,
            beams: BinaryHeap::new(),
            next: i32::MIN,
            active: NIL,
            sorted: NIL,
            p: vec![],
            rec: vec![],
            joins: vec![],
            ghosts: vec![],
            crosses: vec![],
            maxima: vec![],
            now: 0,
            eager: false,
            line: Box::default(),
            op: Op::Union,
            subject: Fill::EvenOdd,
            clip: Fill::EvenOdd,
            reverse: false,
            strict: false,
            collinear: false,
            tree: false,
        }
    }
    pub fn clear(&mut self) {
        self.e.clear();
        self.minima.clear();
        self.current = 0;
        self.open = false;
        self.reverse = false;
        self.strict = false;
        self.collinear = false;
    }

    fn next_minimum(&self, mut i: Id) -> Id {
        loop {
            while e!(self, i).bot != e!(self, e!(self, i).prev).bot || e!(self, i).curr == e!(self, i).top {
                i = e!(self, i).next;
            }
            if !e!(self, i).horizontal() && !e!(self, e!(self, i).prev).horizontal() {
                break;
            }
            while e!(self, e!(self, i).prev).horizontal() {
                i = e!(self, i).prev;
            }
            let i2 = i;
            while e!(self, i).horizontal() {
                i = e!(self, i).next;
            }
            if e!(self, i).top.y == e!(self, e!(self, i).prev).bot.y {
                continue;
            }
            if e!(self, e!(self, i2).prev).bot.x < e!(self, i).bot.x {
                i = i2;
            }
            break;
        }
        i
    }

    fn bound(&mut self, mut i: Id, forward: bool) -> Id {
        let mut r = i;
        let ahead = |s: &Self, k: Id| if forward { e!(s, k).next } else { e!(s, k).prev };
        let back = |s: &Self, k: Id| if forward { e!(s, k).prev } else { e!(s, k).next };
        if e!(self, i).out == SKIP {
            while e!(self, i).top.y == e!(self, ahead(self, i)).bot.y {
                i = ahead(self, i);
            }
            while i != r && e!(self, i).horizontal() {
                i = back(self, i);
            }
            if i == r {
                r = ahead(self, i);
            } else {
                i = ahead(self, r);
                let m = Minimum { y: e!(self, i).bot.y, left: NIL, right: i };
                e!(self, i).delta = 0;
                r = self.bound(i, forward);
                self.minima.push(m);
            }
            return r;
        }
        if e!(self, i).horizontal() {
            let s = back(self, i);
            let (s, x) = (e!(self, s), e!(self, i).bot.x);
            if s.horizontal() {
                if s.bot.x != x && s.top.x != x {
                    e!(self, i).flip();
                }
            } else if s.bot.x != x {
                e!(self, i).flip();
            }
        }
        let start = i;
        while e!(self, r).top.y == e!(self, ahead(self, r)).bot.y && e!(self, ahead(self, r)).out != SKIP {
            r = ahead(self, r);
        }
        if e!(self, r).horizontal() && e!(self, ahead(self, r)).out != SKIP {
            let mut h = r;
            while e!(self, back(self, h)).horizontal() {
                h = back(self, h);
            }
            let (a, b) = (e!(self, back(self, h)).top.x, e!(self, ahead(self, r)).top.x);
            if a > b || (!forward && a == b) {
                r = back(self, h);
            }
        }
        loop {
            if e!(self, i).horizontal() && i != start && e!(self, i).bot.x != e!(self, back(self, i)).top.x {
                e!(self, i).flip();
            }
            if i == r {
                break;
            }
            let n = ahead(self, i);
            e!(self, i).next_lml = n;
            i = n;
        }
        ahead(self, r)
    }

    pub fn add_paths(&mut self, all: &[Poly], kind: Kind, closed: bool) {
        for p in all {
            self.add_path(p, kind, closed);
        }
    }

    pub fn add_path(&mut self, pg: &[Pt], kind: Kind, closed: bool) -> bool {
        if pg.is_empty() {
            return false;
        }
        let mut hi = pg.len() - 1;
        if closed {
            while hi > 0 && pg[hi] == pg[0] {
                hi -= 1;
            }
        }
        while hi > 0 && pg[hi] == pg[hi - 1] {
            hi -= 1;
        }
        if hi < if closed { 2 } else { 1 } {
            return false;
        }
        let base = self.e.len() as Id;
        let n = hi as Id;
        self.e.extend(pg[..=hi].iter().enumerate().map(|(i, &p)| {
            let i = i as Id;
            Edge {
                bot: pt(0, 0),
                curr: p,
                top: pt(0, 0),
                dx: 0.0,
                kind: Kind::Subject,
                side: 0,
                delta: 0,
                cnt: 0,
                cnt2: 0,
                out: UNASSIGNED,
                next: base + if i == n { 0 } else { i + 1 },
                prev: base + if i == 0 { n } else { i - 1 },
                next_lml: NIL,
                next_ael: NIL,
                prev_ael: NIL,
                next_sel: NIL,
                prev_sel: NIL,
            }
        }));
        let mut start = base;
        let mut i = start;
        let mut stop = start;
        loop {
            let (prev, next) = (e!(self, i).prev, e!(self, i).next);
            if e!(self, i).curr == e!(self, next).curr && (closed || next != start) {
                if i == next {
                    break;
                }
                if i == start {
                    start = next;
                }
                i = self.remove_edge(i);
                stop = i;
                continue;
            }
            if prev == next {
                break;
            }
            if closed {
                let (a, b, c) = (e!(self, prev).curr, e!(self, i).curr, e!(self, next).curr);
                if slopes3(a, b, c) && (!self.collinear || !between(a, b, c)) {
                    if i == start {
                        start = next;
                    }
                    i = self.remove_edge(i);
                    i = e!(self, i).prev;
                    stop = i;
                    continue;
                }
            }
            i = next;
            if i == stop || (!closed && e!(self, i).next == start) {
                break;
            }
        }
        if (!closed && i == e!(self, i).next) || (closed && e!(self, i).prev == e!(self, i).next) {
            self.e.truncate(base as usize);
            return false;
        }
        if !closed {
            self.open = true;
            let l = e!(self, start).prev;
            e!(self, l).out = SKIP;
        }
        i = start;
        let mut flat = true;
        let y0 = e!(self, start).curr.y;
        loop {
            let nc = e!(self, e!(self, i).next).curr;
            let d = &mut e!(self, i);
            if d.curr.y >= nc.y {
                d.bot = d.curr;
                d.top = nc;
            } else {
                d.top = d.curr;
                d.bot = nc;
            }
            let dy = d.top.y as C - d.bot.y as C;
            d.dx = if dy == 0 { HORIZONTAL } else { (d.top.x as C - d.bot.x as C) as f64 / dy as f64 };
            d.kind = kind;
            i = d.next;
            if flat && e!(self, i).curr.y != y0 {
                flat = false;
            }
            if i == start {
                break;
            }
        }
        if flat {
            if closed {
                self.e.truncate(base as usize);
                return false;
            }
            let l = e!(self, i).prev;
            e!(self, l).out = SKIP;
            let m = Minimum { y: e!(self, i).bot.y, left: NIL, right: i };
            e!(self, i).side = RIGHT;
            e!(self, i).delta = 0;
            loop {
                if e!(self, i).bot.x != e!(self, e!(self, i).prev).top.x {
                    e!(self, i).flip();
                }
                let n = e!(self, i).next;
                if e!(self, n).out == SKIP {
                    break;
                }
                e!(self, i).next_lml = n;
                i = n;
            }
            self.minima.push(m);
            return true;
        }
        let mut first = NIL;
        let l = e!(self, e!(self, i).prev);
        if l.bot == l.top {
            i = e!(self, i).next;
        }
        loop {
            i = self.next_minimum(i);
            if i == first {
                break;
            } else if first == NIL {
                first = i;
            }
            let prev = e!(self, i).prev;
            let mut m = Minimum { y: e!(self, i).bot.y, left: i, right: prev };
            let forward = e!(self, i).dx >= e!(self, prev).dx;
            if !forward {
                (m.left, m.right) = (prev, i);
            }
            let d = if !closed {
                0
            } else if e!(self, m.left).next == m.right {
                -1
            } else {
                1
            };
            e!(self, m.left).delta = d;
            e!(self, m.right).delta = -d;
            i = self.bound(m.left, forward);
            if e!(self, i).out == SKIP {
                i = self.bound(i, forward);
            }
            let mut i2 = self.bound(m.right, !forward);
            if e!(self, i2).out == SKIP {
                i2 = self.bound(i2, !forward);
            }
            if e!(self, m.left).out == SKIP {
                m.left = NIL;
            } else if e!(self, m.right).out == SKIP {
                m.right = NIL;
            }
            self.minima.push(m);
            if !forward {
                i = i2;
            }
        }
        true
    }

    fn remove_edge(&mut self, i: Id) -> Id {
        let (p, n) = (e!(self, i).prev, e!(self, i).next);
        e!(self, p).next = n;
        e!(self, n).prev = p;
        n
    }

    /// Left, top, right and bottom.
    pub fn bounds(&self) -> [i32; 4] {
        let Some(m) = self.minima.first() else { return [0; 4] };
        let b = e!(self, m.left).bot;
        let mut r = [b.x, b.y, b.x, b.y];
        for m in &self.minima {
            r[3] = r[3].max(e!(self, m.left).bot.y);
            for s in [m.left, m.right] {
                let mut i = s;
                loop {
                    let d = &e!(self, i);
                    r[0] = r[0].min(d.bot.x);
                    r[2] = r[2].max(d.bot.x);
                    if d.next_lml == NIL {
                        r[0] = r[0].min(d.top.x);
                        r[2] = r[2].max(d.top.x);
                        r[1] = r[1].min(d.top.y);
                        break;
                    }
                    i = d.next_lml;
                }
            }
        }
        r
    }

    fn reset(&mut self) {
        self.current = 0;
        self.active = NIL;
        self.sorted = NIL;
        self.p.clear();
        self.rec.clear();
        self.joins.clear();
        self.ghosts.clear();
        self.crosses.clear();
        self.maxima.clear();
        self.beams.clear();
        self.line.hot.clear();
        self.line.stale = false;
        self.next = i32::MIN;
        // Open lines have level edges that stay, and strictly simple outlines look at every edge.
        self.eager = self.open || self.strict;
        sort(&mut self.minima, |a, b| b.y < a.y);
        for m in &self.minima {
            if self.eager {
                self.beams.push(m.y);
            }
            for (i, side) in [(m.left, LEFT), (m.right, RIGHT)] {
                if i != NIL {
                    let d = &mut self.e[i as usize];
                    d.curr = d.bot;
                    d.side = side;
                    d.out = UNASSIGNED;
                }
            }
        }
    }

    #[inline]
    fn push_beam(&mut self, y: i32) {
        if self.eager {
            self.beams.push(y);
        } else {
            self.next = self.next.max(y);
        }
    }
    fn pop_beam(&mut self) -> Option<i32> {
        if !self.eager {
            let y = self.minima.get(self.current).map_or(self.next, |m| self.next.max(m.y));
            return (y != i32::MIN).then_some(y);
        }
        let y = self.beams.pop()?;
        while self.beams.peek() == Some(&y) {
            self.beams.pop();
        }
        Some(y)
    }

    pub fn execute(&mut self, op: Op, subject: Fill, clip: Fill) -> Vec<Poly> {
        self.tree = false;
        if !self.run(op, subject, clip) {
            return vec![];
        }
        let mut out = Vec::with_capacity(self.rec.len());
        for r in &self.rec {
            if r.pts == NIL {
                continue;
            }
            let start = p!(self, r.pts).prev;
            let n = self.count(start);
            if n >= 2 {
                out.push(self.contour(start, n));
            }
        }
        out
    }

    pub fn execute_tree(&mut self, op: Op, subject: Fill, clip: Fill) -> Tree {
        self.tree = true;
        let mut t = Tree { nodes: vec![Node::default()] };
        if !self.run(op, subject, clip) {
            return t;
        }
        for i in 0..self.rec.len() {
            let r = self.rec[i];
            let n = if r.pts == NIL { 0 } else { self.count(r.pts) };
            if n < if r.open { 2 } else { 3 } {
                continue;
            }
            self.fix_hole(i as Id);
            self.rec[i].node = t.nodes.len() as Id;
            t.nodes.push(Node { contour: self.contour(p!(self, r.pts).prev, n), children: vec![], open: r.open });
        }
        for r in &self.rec {
            if r.node == NIL {
                continue;
            }
            let up = if r.open || r.first_left == NIL { NIL } else { rec!(self, r.first_left).node };
            t.nodes[if up == NIL { 0 } else { up as usize }].children.push(r.node);
        }
        t
    }

    fn count(&self, start: Id) -> usize {
        let mut n = 0;
        let mut i = start;
        loop {
            n += 1;
            i = p!(self, i).next;
            if i == start {
                return n;
            }
        }
    }
    fn contour(&self, mut i: Id, n: usize) -> Poly {
        let mut c = Vec::with_capacity(n);
        for _ in 0..n {
            c.push(p!(self, i).p);
            i = p!(self, i).prev;
        }
        c
    }

    fn fix_hole(&mut self, i: Id) {
        let r = rec!(self, i);
        if r.first_left == NIL {
            return;
        }
        let f = rec!(self, r.first_left);
        if r.hole != f.hole && f.pts != NIL {
            return;
        }
        let mut o = r.first_left;
        while o != NIL && (rec!(self, o).hole == r.hole || rec!(self, o).pts == NIL) {
            o = rec!(self, o).first_left;
        }
        rec!(self, i).first_left = o;
    }

    fn run(&mut self, op: Op, subject: Fill, clip: Fill) -> bool {
        (self.op, self.subject, self.clip) = (op, subject, clip);
        self.reset();
        if self.sweep().is_err() {
            return false;
        }
        for i in 0..self.rec.len() {
            let r = self.rec[i];
            if r.pts != NIL && !r.open && (r.hole ^ self.reverse) == (self.area_out(r.pts) > 0.0) {
                self.reverse_links(r.pts);
            }
        }
        if !self.joins.is_empty() {
            self.join_edges();
        }
        for i in 0..self.rec.len() {
            if self.rec[i].pts != NIL {
                if self.rec[i].open {
                    self.fix_polyline(i);
                } else {
                    self.fix_polygon(i);
                }
            }
        }
        if self.strict {
            self.simple_polygons();
        }
        true
    }

    fn sweep(&mut self) -> Res<()> {
        let Some(mut y) = self.pop_beam() else {
            return Err(Failed);
        };
        self.now = y;
        self.insert_minima(y);
        loop {
            match self.pop_beam() {
                Some(t) => y = t,
                None if self.current < self.minima.len() => {}
                None => return Ok(()),
            }
            self.next = i32::MIN;
            if self.sorted != NIL {
                self.line.stale = true;
                self.horizontals()?;
            }
            self.ghosts.clear();
            if self.eager {
                self.intersections(y)?;
                self.now = y;
                self.beam_top(y)?;
            } else {
                self.beam(y)?;
            }
            self.insert_minima(y);
        }
    }

    /// Where an edge is at the height of the sweep
    #[inline]
    fn curr(&self, i: Id) -> Pt {
        let d = &e!(self, i);
        if self.eager || d.horizontal() {
            d.curr
        } else {
            Pt { x: d.top_x(self.now), y: self.now }
        }
    }

    /// Reads the active edges again if they have changed.
    fn refresh(&mut self) {
        if !self.line.stale {
            return;
        }
        self.line.stale = false;
        self.line.hot.clear();
        let mut i = self.active;
        while i != NIL {
            let d = &e!(self, i);
            let x = if d.horizontal() { d.curr.x } else { d.top_x(self.now) };
            self.line.hot.push(Hot::new(i, d, x));
            i = d.next_ael;
        }
    }

    /// `intersections` and `beam_top` in one, for closed outlines: does the same in the same order, but only looks at
    /// the edges to which something happens.
    fn beam(&mut self, y: i32) -> Res<()> {
        // A level edge can be followed by one that ends right here. The original comes back to this height then.
        let again = self.next == y;
        self.refresh();
        let Look { near, ends, end, next } = self.line.look(y);
        self.next = if again { y } else { next };
        let moved = near.1 > 0 && self.exchange(y, near)?;
        self.now = y;
        if ends == 1 && !moved {
            // Nearly always it is this.
            let i = self.line.hot[end as usize].id;
            let n = e!(self, i).next_lml;
            if n != NIL && !e!(self, n).horizontal() {
                self.bend(i)?;
                let d = &e!(self, n);
                self.line.hot[end as usize] = Hot::new(n, d, d.bot.x);
                return Ok(());
            }
        }
        if ends > 0 {
            self.tops(y)?;
        }
        Ok(())
    }

    /// `intersections`: neighbours that have changed places since the last height. Whether there are any
    fn exchange(&mut self, y: i32, (from, to): (u32, u32)) -> Res<bool> {
        let Some(mut k) = self.line.doubt(from as usize, to as usize) else { return Ok(false) };
        let before = self.now;
        let mut end = self.line.hot.len();
        // Those from here on are all in order.
        let mut until = to as usize + 1;
        loop {
            let mut first = end;
            let mut last = 0;
            while k < until {
                let (a, b) = (self.line.hot[k - 1], self.line.hot[k]);
                if b.x - a.x < NEAR && e!(self, a.id).top_x(y) > e!(self, b.id).top_x(y) {
                    e!(self, a.id).curr.y = before;
                    let mut p = meet(&e!(self, a.id), &e!(self, b.id));
                    if p.y < y {
                        p = Pt { x: e!(self, a.id).top_x(y), y };
                    }
                    // Whether they can be done in the order of their height is seen from where they were before.
                    for (i, k) in [(a.id, k - 1), (b.id, k)] {
                        let d = &mut e!(self, i);
                        if d.prev_sel == NIL {
                            d.prev_sel = k as Id;
                        }
                    }
                    self.crosses.push(Cross { a: a.id, b: b.id, p });
                    self.line.hot.swap(k - 1, k);
                    first = first.min(k);
                    last = k;
                    until = until.max(k + 2).min(end);
                }
                k += 1;
            }
            // What is last now stays there, and nothing before the first pair that changed can have to.
            if first == end {
                break;
            }
            end -= 1;
            until = (last + 2).min(end);
            k = (first - 1).max(1);
        }
        let n = self.crosses.len();
        let fine = n < 2 || self.order_places();
        for k in 0..n {
            let c = self.crosses[k];
            e!(self, c.a).prev_sel = NIL;
            e!(self, c.b).prev_sel = NIL;
        }
        if !fine {
            return Err(Failed);
        }
        for k in 0..n {
            let c = self.crosses[k];
            self.cross(c.a, c.b, c.p);
            self.swap_ael(c.a, c.b);
        }
        self.crosses.clear();
        self.sorted = NIL;
        Ok(n > 0)
    }

    /// `beam_top` for the edges that end here, from left to right
    fn tops(&mut self, y: i32) -> Res<()> {
        let mut ends = std::mem::take(&mut self.line.ends);
        ends.clear();
        for (k, h) in self.line.hot.iter().enumerate() {
            if h.top_y == y {
                ends.push(k as u32);
            }
        }
        let gone = |s: &Self, i: Id| e!(s, i).prev_ael == NIL && e!(s, i).next_ael == NIL && s.active != i;
        let mut fewer = false;
        for &k in &ends {
            let i = self.line.hot[k as usize].id;
            // One that is gone went together with the one it meets at its top.
            if gone(self, i) {
                continue;
            }
            let (next, beside) = (e!(self, i).next_lml, e!(self, i).next_ael);
            if next == NIL {
                let pair = self.maxima_pair_ex(i);
                if pair == NIL || !e!(self, pair).horizontal() {
                    self.line.stale |= pair != beside;
                    fewer = true;
                    self.maxima_at(i)?;
                }
            } else if e!(self, next).horizontal() {
                self.line.stale = true;
                let i = self.advance(i)?;
                if e!(self, i).out >= 0 {
                    self.add_pt(i, e!(self, i).bot);
                }
                self.add_sel(i);
            }
        }
        if self.sorted != NIL {
            self.line.stale = true;
            self.horizontals()?;
            let mut i = self.active;
            while i != NIL {
                if e!(self, i).top.y == y && e!(self, i).next_lml != NIL {
                    i = self.bend(i)?;
                }
                i = e!(self, i).next_ael;
            }
        } else {
            for &k in &ends {
                let i = self.line.hot[k as usize].id;
                if e!(self, i).next_lml != NIL && !gone(self, i) {
                    let n = self.bend(i)?;
                    let d = &e!(self, n);
                    self.line.hot[k as usize] = Hot::new(n, d, d.bot.x);
                }
            }
            if fewer && !self.line.stale {
                let mut hot = std::mem::take(&mut self.line.hot);
                // Only those that went have nothing beside them.
                hot.retain(|h| h.top_y != y || !gone(self, h.id));
                self.line.hot = hot;
            }
        }
        self.line.ends = ends;
        Ok(())
    }

    /// An edge ends in the middle of its bound, and the next one goes on from there.
    fn bend(&mut self, mut i: Id) -> Res<Id> {
        let d = &e!(self, i);
        let mut op = NIL;
        if d.out >= 0 {
            op = self.add_pt(i, d.top);
        }
        i = self.advance(i)?;
        let d = e!(self, i);
        if op != NIL && d.delta != 0 {
            for o in [d.prev_ael, d.next_ael] {
                if o == NIL {
                    continue;
                }
                let q = &e!(self, o);
                if q.out >= 0 && q.delta != 0 && self.now > q.top.y {
                    let c = self.curr(o);
                    if c == d.bot && slopes4(d.curr, d.top, c, q.top) {
                        let op2 = self.add_pt(o, d.bot);
                        self.joins.push(Joint { a: op, b: op2, off: d.top });
                        break;
                    }
                }
            }
        }
        Ok(i)
    }

    #[inline(always)]
    fn even_odd(&self, k: Kind) -> bool {
        (if k == Kind::Subject { self.subject } else { self.clip }) == Fill::EvenOdd
    }

    fn set_winding(&mut self, i: Id) {
        let d = e!(self, i);
        let mut k = d.prev_ael;
        while k != NIL && (e!(self, k).kind != d.kind || e!(self, k).delta == 0) {
            k = e!(self, k).prev_ael;
        }
        let (cnt, mut cnt2);
        if k == NIL {
            cnt = if d.delta == 0 {
                let f = if d.kind == Kind::Subject { self.subject } else { self.clip };
                if f == Fill::Negative {
                    -1
                } else {
                    1
                }
            } else {
                d.delta
            };
            cnt2 = 0;
            k = self.active;
        } else {
            let o = e!(self, k);
            if d.delta == 0 && self.op != Op::Union {
                cnt = 1;
            } else if self.even_odd(d.kind) {
                cnt = if d.delta == 0 {
                    let mut inside = true;
                    let mut j = o.prev_ael;
                    while j != NIL {
                        if e!(self, j).kind == o.kind && e!(self, j).delta != 0 {
                            inside = !inside;
                        }
                        j = e!(self, j).prev_ael;
                    }
                    if inside {
                        0
                    } else {
                        1
                    }
                } else {
                    d.delta
                };
            } else if o.cnt * o.delta < 0 {
                cnt = if o.cnt.abs() > 1 {
                    if o.delta * d.delta < 0 {
                        o.cnt
                    } else {
                        o.cnt + d.delta
                    }
                } else if d.delta == 0 {
                    1
                } else {
                    d.delta
                };
            } else {
                cnt = if d.delta == 0 {
                    if o.cnt < 0 {
                        o.cnt - 1
                    } else {
                        o.cnt + 1
                    }
                } else if o.delta * d.delta < 0 {
                    o.cnt
                } else {
                    o.cnt + d.delta
                };
            }
            cnt2 = o.cnt2;
            k = o.next_ael;
        }
        let alt = if d.kind == Kind::Subject { Kind::Clip } else { Kind::Subject };
        if self.even_odd(alt) {
            while k != i {
                if e!(self, k).delta != 0 {
                    cnt2 = if cnt2 == 0 { 1 } else { 0 };
                }
                k = e!(self, k).next_ael;
            }
        } else {
            while k != i {
                cnt2 += e!(self, k).delta;
                k = e!(self, k).next_ael;
            }
        }
        e!(self, i).cnt = cnt;
        e!(self, i).cnt2 = cnt2;
    }

    fn contributing(&self, i: Id) -> bool {
        let d = &e!(self, i);
        let subject = d.kind == Kind::Subject;
        let (f, f2) = if subject { (self.subject, self.clip) } else { (self.clip, self.subject) };
        match f {
            Fill::EvenOdd => {
                if d.delta == 0 && d.cnt != 1 {
                    return false;
                }
            }
            Fill::NonZero => {
                if d.cnt.abs() != 1 {
                    return false;
                }
            }
            Fill::Positive => {
                if d.cnt != 1 {
                    return false;
                }
            }
            Fill::Negative => {
                if d.cnt != -1 {
                    return false;
                }
            }
        }
        let inside = match f2 {
            Fill::EvenOdd | Fill::NonZero => d.cnt2 != 0,
            Fill::Positive => d.cnt2 > 0,
            Fill::Negative => d.cnt2 < 0,
        };
        match self.op {
            Op::Intersection => inside,
            Op::Union => !inside,
            Op::Difference => inside != subject,
            Op::Xor => d.delta != 0 || !inside,
        }
    }

    /// `InsertEdgeIntoAEL`. `start`: where to look from, none for the left end. Returns its place in the line.
    fn insert(&mut self, i: Id, start: Option<usize>) -> usize {
        self.refresh();
        let new = e!(self, i);
        let at = new.curr.x as f64;
        let before = |h: &Hot| {
            if (h.x - at).abs() > NEAR {
                return at < h.x;
            }
            let a = &e!(self, h.id);
            let x = if a.horizontal() { a.curr.x } else { a.top_x(self.now) };
            if new.curr.x == x {
                if new.top.y > a.top.y {
                    new.top.x < a.top_x(new.top.y)
                } else {
                    a.top.x > new.top_x(a.top.y)
                }
            } else {
                new.curr.x < x
            }
        };
        let from = start.map_or(0, |k| k + 1);
        let hot = &self.line.hot;
        let k = hot[from..].iter().position(before).map_or(hot.len(), |k| from + k);
        let (prev, next) = (if k > 0 { hot[k - 1].id } else { NIL }, hot.get(k).map_or(NIL, |h| h.id));
        e!(self, i).prev_ael = prev;
        e!(self, i).next_ael = next;
        if prev == NIL {
            self.active = i;
        } else {
            e!(self, prev).next_ael = i;
        }
        if next != NIL {
            e!(self, next).prev_ael = i;
        }
        self.line.hot.insert(k, Hot::new(i, &new, new.curr.x));
        k
    }

    fn insert_edge(&mut self, i: Id, mut start: Id) {
        if self.active == NIL {
            e!(self, i).prev_ael = NIL;
            e!(self, i).next_ael = NIL;
            self.active = i;
            return;
        }
        let new = e!(self, i);
        let before = |a: &Edge| {
            if new.curr.x == a.curr.x {
                if new.top.y > a.top.y {
                    new.top.x < a.top_x(new.top.y)
                } else {
                    a.top.x > new.top_x(a.top.y)
                }
            } else {
                new.curr.x < a.curr.x
            }
        };
        if start == NIL && before(&e!(self, self.active)) {
            let a = self.active;
            e!(self, i).prev_ael = NIL;
            e!(self, i).next_ael = a;
            e!(self, a).prev_ael = i;
            self.active = i;
            return;
        }
        if start == NIL {
            start = self.active;
        }
        let mut next = e!(self, start).next_ael;
        while next != NIL && !before(&e!(self, next)) {
            start = next;
            next = e!(self, start).next_ael;
        }
        e!(self, i).next_ael = next;
        if next != NIL {
            e!(self, next).prev_ael = i;
        }
        e!(self, i).prev_ael = start;
        e!(self, start).next_ael = i;
    }

    fn insert_minima(&mut self, y: i32) {
        while self.current < self.minima.len() && self.minima[self.current].y == y {
            let m = self.minima[self.current];
            self.current += 1;
            let (l, r) = (m.left, m.right);
            let mut op1 = NIL;
            if l == NIL || r == NIL {
                let i = if l == NIL { r } else { l };
                self.insert_edge(i, NIL);
                self.set_winding(i);
                if self.contributing(i) {
                    op1 = self.add_pt(i, e!(self, i).bot);
                }
                if l != NIL {
                    self.push_beam(e!(self, l).top.y);
                }
            } else {
                if self.eager {
                    self.insert_edge(l, NIL);
                    self.insert_edge(r, l);
                } else {
                    let k = self.insert(l, None);
                    self.insert(r, Some(k));
                }
                self.set_winding(l);
                e!(self, r).cnt = e!(self, l).cnt;
                e!(self, r).cnt2 = e!(self, l).cnt2;
                if self.contributing(l) {
                    op1 = self.local_min(l, r, e!(self, l).bot);
                }
                self.push_beam(e!(self, l).top.y);
            }
            if r != NIL {
                if e!(self, r).horizontal() {
                    self.add_sel(r);
                    let n = e!(self, r).next_lml;
                    if n != NIL {
                        self.push_beam(e!(self, n).top.y);
                    }
                } else {
                    self.push_beam(e!(self, r).top.y);
                }
            }
            if l == NIL || r == NIL {
                continue;
            }
            let rb = e!(self, r);
            if op1 != NIL && rb.horizontal() && !self.ghosts.is_empty() && rb.delta != 0 {
                for k in 0..self.ghosts.len() {
                    let g = self.ghosts[k];
                    if overlap(p!(self, g.a).p.x, g.off.x, rb.bot.x, rb.top.x) {
                        self.joins.push(Joint { a: g.a, b: op1, off: g.off });
                    }
                }
            }
            let lb = e!(self, l);
            if lb.out >= 0 && lb.prev_ael != NIL {
                let o = e!(self, lb.prev_ael);
                if o.out >= 0
                    && self.curr(lb.prev_ael).x == lb.bot.x
                    && slopes4(o.bot, o.top, lb.curr, lb.top)
                    && lb.delta != 0
                    && o.delta != 0
                {
                    let op2 = self.add_pt(lb.prev_ael, lb.bot);
                    self.joins.push(Joint { a: op1, b: op2, off: lb.top });
                }
            }
            if e!(self, l).next_ael != r {
                let rb = e!(self, r);
                let o = e!(self, rb.prev_ael);
                if rb.out >= 0
                    && o.out >= 0
                    && slopes4(self.curr(rb.prev_ael), o.top, rb.curr, rb.top)
                    && rb.delta != 0
                    && o.delta != 0
                {
                    let op2 = self.add_pt(rb.prev_ael, rb.bot);
                    self.joins.push(Joint { a: op1, b: op2, off: rb.top });
                }
                let mut k = e!(self, l).next_ael;
                while k != NIL && k != r {
                    self.cross(r, k, e!(self, l).curr);
                    k = e!(self, k).next_ael;
                }
            }
        }
    }

    fn add_sel(&mut self, i: Id) {
        let s = self.sorted;
        e!(self, i).prev_sel = NIL;
        e!(self, i).next_sel = s;
        if s != NIL {
            e!(self, s).prev_sel = i;
        }
        self.sorted = i;
    }
    fn delete_sel(&mut self, i: Id) {
        let (p, n) = (e!(self, i).prev_sel, e!(self, i).next_sel);
        if p == NIL && n == NIL && i != self.sorted {
            return;
        }
        if p != NIL {
            e!(self, p).next_sel = n;
        } else {
            self.sorted = n;
        }
        if n != NIL {
            e!(self, n).prev_sel = p;
        }
        e!(self, i).next_sel = NIL;
        e!(self, i).prev_sel = NIL;
    }
    fn delete_ael(&mut self, i: Id) {
        let (p, n) = (e!(self, i).prev_ael, e!(self, i).next_ael);
        if p == NIL && n == NIL && i != self.active {
            return;
        }
        if p != NIL {
            e!(self, p).next_ael = n;
        } else {
            self.active = n;
        }
        if n != NIL {
            e!(self, n).prev_ael = p;
        }
        e!(self, i).next_ael = NIL;
        e!(self, i).prev_ael = NIL;
    }

    /// The next edge of the bound takes the place of this one.
    fn advance(&mut self, i: Id) -> Res<Id> {
        let d = e!(self, i);
        let n = d.next_lml;
        if n == NIL {
            return Err(Failed);
        }
        let (p, a) = (d.prev_ael, d.next_ael);
        if p != NIL {
            e!(self, p).next_ael = n;
        } else {
            self.active = n;
        }
        if a != NIL {
            e!(self, a).prev_ael = n;
        }
        let x = &mut e!(self, n);
        x.out = d.out;
        x.side = d.side;
        x.delta = d.delta;
        x.cnt = d.cnt;
        x.cnt2 = d.cnt2;
        x.curr = x.bot;
        x.prev_ael = p;
        x.next_ael = a;
        let (level, top) = (x.horizontal(), x.top.y);
        if !level {
            self.push_beam(top);
        }
        Ok(n)
    }

    fn swap_ael(&mut self, a: Id, b: Id) {
        let (x, y) = (e!(self, a), e!(self, b));
        if x.next_ael == x.prev_ael || y.next_ael == y.prev_ael {
            return;
        }
        if x.next_ael == b || y.next_ael == a {
            // `u` stands just before `v`.
            let (u, v) = if x.next_ael == b { (a, b) } else { (b, a) };
            let (prev, next) = (e!(self, u).prev_ael, e!(self, v).next_ael);
            if next != NIL {
                e!(self, next).prev_ael = u;
            }
            if prev != NIL {
                e!(self, prev).next_ael = v;
            }
            e!(self, v).prev_ael = prev;
            e!(self, v).next_ael = u;
            e!(self, u).prev_ael = v;
            e!(self, u).next_ael = next;
        } else {
            for (i, o) in [(a, y), (b, x)] {
                e!(self, i).next_ael = o.next_ael;
                if o.next_ael != NIL {
                    e!(self, o.next_ael).prev_ael = i;
                }
                e!(self, i).prev_ael = o.prev_ael;
                if o.prev_ael != NIL {
                    e!(self, o.prev_ael).next_ael = i;
                }
            }
        }
        if e!(self, a).prev_ael == NIL {
            self.active = a;
        } else if e!(self, b).prev_ael == NIL {
            self.active = b;
        }
    }
    fn swap_sel(&mut self, a: Id, b: Id) {
        let (x, y) = (e!(self, a), e!(self, b));
        if (x.next_sel == NIL && x.prev_sel == NIL) || (y.next_sel == NIL && y.prev_sel == NIL) {
            return;
        }
        if x.next_sel == b || y.next_sel == a {
            let (u, v) = if x.next_sel == b { (a, b) } else { (b, a) };
            let (prev, next) = (e!(self, u).prev_sel, e!(self, v).next_sel);
            if next != NIL {
                e!(self, next).prev_sel = u;
            }
            if prev != NIL {
                e!(self, prev).next_sel = v;
            }
            e!(self, v).prev_sel = prev;
            e!(self, v).next_sel = u;
            e!(self, u).prev_sel = v;
            e!(self, u).next_sel = next;
        } else {
            for (i, o) in [(a, y), (b, x)] {
                e!(self, i).next_sel = o.next_sel;
                if o.next_sel != NIL {
                    e!(self, o.next_sel).prev_sel = i;
                }
                e!(self, i).prev_sel = o.prev_sel;
                if o.prev_sel != NIL {
                    e!(self, o.prev_sel).next_sel = i;
                }
            }
        }
        if e!(self, a).prev_sel == NIL {
            self.sorted = a;
        } else if e!(self, b).prev_sel == NIL {
            self.sorted = b;
        }
    }

    fn local_min(&mut self, a: Id, b: Id, at: Pt) -> Id {
        let (i, o) = if e!(self, b).horizontal() || e!(self, a).dx > e!(self, b).dx { (a, b) } else { (b, a) };
        let r = self.add_pt(i, at);
        e!(self, o).out = e!(self, i).out;
        e!(self, i).side = LEFT;
        e!(self, o).side = RIGHT;
        let d = e!(self, i);
        let prev = if d.prev_ael == o { e!(self, o).prev_ael } else { d.prev_ael };
        if prev != NIL {
            let q = e!(self, prev);
            if q.out >= 0 && q.top.y < at.y && d.top.y < at.y {
                let (x, y) = (q.top_x(at.y), d.top_x(at.y));
                if x == y && d.delta != 0 && q.delta != 0 {
                    let c = Pt { x, y: at.y };
                    if slopes4(c, q.top, c, d.top) {
                        let o = self.add_pt(prev, at);
                        self.joins.push(Joint { a: r, b: o, off: d.top });
                    }
                }
            }
        }
        r
    }

    fn local_max(&mut self, a: Id, b: Id, at: Pt) {
        self.add_pt(a, at);
        if e!(self, b).delta == 0 {
            self.add_pt(b, at);
        }
        let (x, y) = (e!(self, a).out, e!(self, b).out);
        if x == y {
            e!(self, a).out = UNASSIGNED;
            e!(self, b).out = UNASSIGNED;
        } else if x < y {
            self.append(a, b);
        } else {
            self.append(b, a);
        }
    }

    fn cross(&mut self, a: Id, b: Id, at: Pt) {
        let (mut x, mut y) = (e!(self, a), e!(self, b));
        let (ca, cb) = (x.out >= 0, y.out >= 0);
        if x.delta == 0 || y.delta == 0 {
            if x.delta == 0 && y.delta == 0 {
                return;
            }
            if x.kind == y.kind && x.delta != y.delta && self.op == Op::Union {
                let (line, cl, co) = if x.delta == 0 { (a, ca, cb) } else { (b, cb, ca) };
                if co {
                    self.add_pt(line, at);
                    if cl {
                        e!(self, line).out = UNASSIGNED;
                    }
                }
            } else if x.kind != y.kind {
                if x.delta == 0 && y.cnt.abs() == 1 && (self.op != Op::Union || y.cnt2 == 0) {
                    self.add_pt(a, at);
                    if ca {
                        e!(self, a).out = UNASSIGNED;
                    }
                } else if y.delta == 0 && x.cnt.abs() == 1 && (self.op != Op::Union || x.cnt2 == 0) {
                    self.add_pt(b, at);
                    if cb {
                        e!(self, b).out = UNASSIGNED;
                    }
                }
            }
            return;
        }
        if x.kind == y.kind {
            if self.even_odd(x.kind) {
                std::mem::swap(&mut x.cnt, &mut y.cnt);
            } else {
                x.cnt = if x.cnt + y.delta == 0 { -x.cnt } else { x.cnt + y.delta };
                y.cnt = if y.cnt - x.delta == 0 { -y.cnt } else { y.cnt - x.delta };
            }
        } else {
            x.cnt2 = if !self.even_odd(y.kind) { x.cnt2 + y.delta } else { (x.cnt2 == 0) as i32 };
            y.cnt2 = if !self.even_odd(x.kind) { y.cnt2 - x.delta } else { (y.cnt2 == 0) as i32 };
        }
        e!(self, a).cnt = x.cnt;
        e!(self, a).cnt2 = x.cnt2;
        e!(self, b).cnt = y.cnt;
        e!(self, b).cnt2 = y.cnt2;
        let fills = |k: Kind| if k == Kind::Subject { (self.subject, self.clip) } else { (self.clip, self.subject) };
        let count = |f: Fill, n: i32| match f {
            Fill::Positive => n,
            Fill::Negative => -n,
            _ => n.abs(),
        };
        let ((fa, fa2), (fb, fb2)) = (fills(x.kind), fills(y.kind));
        let (wa, wb) = (count(fa, x.cnt), count(fb, y.cnt));
        let one = |w: i32| w == 0 || w == 1;
        if ca && cb {
            if !one(wa) || !one(wb) || (x.kind != y.kind && self.op != Op::Xor) {
                self.local_max(a, b, at);
            } else {
                self.add_pt(a, at);
                self.add_pt(b, at);
                self.swap_out(a, b);
            }
        } else if ca {
            if one(wb) {
                self.add_pt(a, at);
                self.swap_out(a, b);
            }
        } else if cb {
            if one(wa) {
                self.add_pt(b, at);
                self.swap_out(a, b);
            }
        } else if one(wa) && one(wb) {
            let (wa2, wb2) = (count(fa2, x.cnt2), count(fb2, y.cnt2));
            if x.kind != y.kind {
                self.local_min(a, b, at);
            } else if wa == 1 && wb == 1 {
                let go = match self.op {
                    Op::Intersection => wa2 > 0 && wb2 > 0,
                    Op::Union => wa2 <= 0 && wb2 <= 0,
                    Op::Difference => {
                        (x.kind == Kind::Clip && wa2 > 0 && wb2 > 0)
                            || (x.kind == Kind::Subject && wa2 <= 0 && wb2 <= 0)
                    }
                    Op::Xor => true,
                };
                if go {
                    self.local_min(a, b, at);
                }
            } else {
                e!(self, a).side = y.side;
                e!(self, b).side = x.side;
            }
        }
    }

    fn swap_out(&mut self, a: Id, b: Id) {
        let (x, y) = (e!(self, a), e!(self, b));
        e!(self, a).side = y.side;
        e!(self, a).out = y.out;
        e!(self, b).side = x.side;
        e!(self, b).out = x.out;
    }

    fn create_rec(&mut self) -> Id {
        let idx = self.rec.len() as u32;
        self.rec.push(OutRec { idx, hole: false, open: false, first_left: NIL, pts: NIL, bottom: NIL, node: NIL });
        idx
    }

    fn set_hole(&mut self, i: Id, r: Id) {
        let mut k = e!(self, i).prev_ael;
        let mut t = NIL;
        while k != NIL {
            let d = &e!(self, k);
            if d.out >= 0 && d.delta != 0 {
                if t == NIL {
                    t = k;
                } else if e!(self, t).out == d.out {
                    t = NIL;
                }
            }
            k = d.prev_ael;
        }
        if t != NIL {
            let f = e!(self, t).out as Id;
            rec!(self, r).first_left = f;
            rec!(self, r).hole = !rec!(self, f).hole;
        }
    }

    fn add_pt(&mut self, i: Id, at: Pt) -> Id {
        let d = e!(self, i);
        let new = self.p.len() as Id;
        if d.out < 0 {
            let r = self.create_rec();
            rec!(self, r).open = d.delta == 0;
            rec!(self, r).pts = new;
            self.p.push(OutPt { p: at, idx: r, next: new, prev: new });
            if d.delta != 0 {
                self.set_hole(i, r);
            }
            e!(self, i).out = r as i32;
            return new;
        }
        let r = d.out as usize;
        let op = self.rec[r].pts;
        let front = d.side == LEFT;
        let last = p!(self, op).prev;
        if front && at == p!(self, op).p {
            return op;
        } else if !front && at == p!(self, last).p {
            return last;
        }
        self.p.push(OutPt { p: at, idx: self.rec[r].idx, next: op, prev: last });
        p!(self, last).next = new;
        p!(self, op).prev = new;
        if front {
            self.rec[r].pts = new;
        }
        new
    }

    fn last_pt(&self, i: Id) -> Id {
        let r = &self.rec[e!(self, i).out as usize];
        if e!(self, i).side == LEFT {
            r.pts
        } else {
            p!(self, r.pts).prev
        }
    }

    fn reverse_links(&mut self, start: Id) {
        let mut i = start;
        loop {
            let d = &mut p!(self, i);
            std::mem::swap(&mut d.next, &mut d.prev);
            i = d.prev;
            if i == start {
                return;
            }
        }
    }

    fn area_out(&self, start: Id) -> f64 {
        let mut a = 0.0;
        let mut i = start;
        let mut q = p!(self, p!(self, i).prev).p;
        loop {
            let d = &p!(self, i);
            a += (q.x as C + d.p.x as C) as f64 * (q.y as C - d.p.y as C) as f64;
            q = d.p;
            i = d.next;
            if i == start {
                return a * 0.5;
            }
        }
    }

    fn first_is_bottom(&self, a: Id, b: Id) -> bool {
        let dx = |i: Id, forward: bool| {
            let at = p!(self, i).p;
            let go = |k: Id| if forward { p!(self, k).next } else { p!(self, k).prev };
            let mut k = go(i);
            while p!(self, k).p == at && k != i {
                k = go(k);
            }
            slope(at, p!(self, k).p).abs()
        };
        let (ap, an, bp, bn) = (dx(a, false), dx(a, true), dx(b, false), dx(b, true));
        if ap.max(an) == bp.max(bn) && ap.min(an) == bp.min(bn) {
            self.area_out(a) > 0.0
        } else {
            (ap >= bp && ap >= bn) || (an >= bp && an >= bn)
        }
    }

    fn bottom_pt(&self, mut pp: Id) -> Id {
        let mut dups = NIL;
        let mut i = p!(self, pp).next;
        while i != pp {
            let (a, b) = (p!(self, i), p!(self, pp));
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
                dups = p!(self, dups).next;
                while p!(self, dups).p != p!(self, pp).p {
                    dups = p!(self, dups).next;
                }
            }
        }
        pp
    }

    fn lowermost(&mut self, a: Id, b: Id) -> Id {
        for r in [a, b] {
            if rec!(self, r).bottom == NIL {
                rec!(self, r).bottom = self.bottom_pt(rec!(self, r).pts);
            }
        }
        let (i, j) = (rec!(self, a).bottom, rec!(self, b).bottom);
        let (x, y) = (p!(self, i), p!(self, j));
        if x.p.y != y.p.y {
            return if x.p.y > y.p.y { a } else { b };
        }
        if x.p.x != y.p.x {
            return if x.p.x < y.p.x { a } else { b };
        }
        if x.next == i {
            b
        } else if y.next == j || self.first_is_bottom(i, j) {
            a
        } else {
            b
        }
    }

    fn right_of(&self, mut a: Id, b: Id) -> bool {
        loop {
            a = rec!(self, a).first_left;
            if a == b {
                return true;
            }
            if a == NIL {
                return false;
            }
        }
    }

    fn hole_state(&mut self, a: Id, b: Id) -> Id {
        if self.right_of(a, b) {
            b
        } else if self.right_of(b, a) {
            a
        } else {
            self.lowermost(a, b)
        }
    }

    fn append(&mut self, a: Id, b: Id) {
        let (r1, r2) = (e!(self, a).out as Id, e!(self, b).out as Id);
        let hole = self.hole_state(r1, r2);
        let l1 = rec!(self, r1).pts;
        let t1 = p!(self, l1).prev;
        let l2 = rec!(self, r2).pts;
        let t2 = p!(self, l2).prev;
        if e!(self, a).side == LEFT {
            if e!(self, b).side == LEFT {
                self.reverse_links(l2);
                p!(self, l2).next = l1;
                p!(self, l1).prev = l2;
                p!(self, t1).next = t2;
                p!(self, t2).prev = t1;
                rec!(self, r1).pts = t2;
            } else {
                p!(self, t2).next = l1;
                p!(self, l1).prev = t2;
                p!(self, l2).prev = t1;
                p!(self, t1).next = l2;
                rec!(self, r1).pts = l2;
            }
        } else if e!(self, b).side == RIGHT {
            self.reverse_links(l2);
            p!(self, t1).next = t2;
            p!(self, t2).prev = t1;
            p!(self, l2).next = l1;
            p!(self, l1).prev = l2;
        } else {
            p!(self, t1).next = l2;
            p!(self, l2).prev = t1;
            p!(self, l1).prev = t2;
            p!(self, t2).next = l1;
        }
        rec!(self, r1).bottom = NIL;
        if hole == r2 {
            if rec!(self, r2).first_left != r1 {
                rec!(self, r1).first_left = rec!(self, r2).first_left;
            }
            rec!(self, r1).hole = rec!(self, r2).hole;
        }
        rec!(self, r2).pts = NIL;
        rec!(self, r2).bottom = NIL;
        rec!(self, r2).first_left = r1;
        let (ok, old) = (e!(self, a).out, e!(self, b).out);
        e!(self, a).out = UNASSIGNED;
        e!(self, b).out = UNASSIGNED;
        let mut i = self.active;
        while i != NIL {
            if e!(self, i).out == old {
                e!(self, i).out = ok;
                e!(self, i).side = e!(self, a).side;
                break;
            }
            i = e!(self, i).next_ael;
        }
        rec!(self, r2).idx = rec!(self, r1).idx;
    }

    fn horizontals(&mut self) -> Res<()> {
        while self.sorted != NIL {
            let i = self.sorted;
            self.delete_sel(i);
            self.horizontal(i)?;
        }
        Ok(())
    }

    fn maxima_pair(&self, i: Id) -> Id {
        let d = &e!(self, i);
        for o in [d.next, d.prev] {
            if e!(self, o).top == d.top && e!(self, o).next_lml == NIL {
                return o;
            }
        }
        NIL
    }
    fn maxima_pair_ex(&self, i: Id) -> Id {
        let r = self.maxima_pair(i);
        if r != NIL {
            let d = &e!(self, r);
            if d.out == SKIP || (d.next_ael == d.prev_ael && !d.horizontal()) {
                return NIL;
            }
        }
        r
    }

    /// Joins with the other level edges still waiting at this height.
    fn join_level(&mut self, i: Id, op1: Id) {
        let mut n = self.sorted;
        while n != NIL {
            let (h, o) = (e!(self, i), e!(self, n));
            if o.out >= 0 && overlap(h.bot.x, h.top.x, o.bot.x, o.top.x) {
                let op2 = self.last_pt(n);
                self.joins.push(Joint { a: op2, b: op1, off: o.top });
            }
            n = o.next_sel;
        }
    }

    fn horizontal(&mut self, mut i: Id) -> Res<()> {
        let open = e!(self, i).delta == 0;
        let direction = |d: &Edge| {
            if d.bot.x < d.top.x {
                (true, d.bot.x, d.top.x)
            } else {
                (false, d.top.x, d.bot.x)
            }
        };
        let (mut right, mut lo, mut hi) = direction(&e!(self, i));
        let mut last = i;
        while e!(self, last).next_lml != NIL && e!(self, e!(self, last).next_lml).horizontal() {
            last = e!(self, last).next_lml;
        }
        let pair = if e!(self, last).next_lml == NIL { self.maxima_pair(last) } else { NIL };
        // Only for strictly simple outlines: tops at this height that lie on the edge
        let mut tops: Vec<i32> = vec![];
        if !self.maxima.is_empty() {
            let (b, t) = (e!(self, i).bot.x, e!(self, last).top.x);
            if right {
                tops.extend(self.maxima.iter().skip_while(|&&m| m <= b));
                if tops.first().is_some_and(|&m| m >= t) {
                    tops.clear();
                }
            } else {
                tops.extend(self.maxima.iter().rev().skip_while(|&&m| m > b));
                if tops.first().is_some_and(|&m| m <= t) {
                    tops.clear();
                }
            }
        }
        let mut top = 0;
        let mut op1 = NIL;
        loop {
            let is_last = i == last;
            let step = |s: &Self, k: Id, right: bool| if right { e!(s, k).next_ael } else { e!(s, k).prev_ael };
            let mut k = step(self, i, right);
            while k != NIL {
                let x = self.curr(k).x;
                while top < tops.len() && (if right { tops[top] < x } else { tops[top] > x }) {
                    if e!(self, i).out >= 0 && !open {
                        let at = Pt { x: tops[top], y: e!(self, i).bot.y };
                        self.add_pt(i, at);
                    }
                    top += 1;
                }
                if (right && x > hi) || (!right && x < lo) {
                    break;
                }
                let h = e!(self, i);
                if x == h.top.x && h.next_lml != NIL && e!(self, k).dx < e!(self, h.next_lml).dx {
                    break;
                }
                if h.out >= 0 && !open {
                    op1 = self.add_pt(i, self.curr(k));
                    self.join_level(i, op1);
                    self.ghosts.push(Joint { a: op1, b: NIL, off: h.bot });
                }
                if k == pair && is_last {
                    if e!(self, i).out >= 0 {
                        self.local_max(i, pair, h.top);
                    }
                    self.delete_ael(i);
                    self.delete_ael(pair);
                    return Ok(());
                }
                let at = Pt { x, y: h.curr.y };
                if right {
                    self.cross(i, k, at);
                } else {
                    self.cross(k, i, at);
                }
                let n = step(self, k, right);
                self.swap_ael(i, k);
                k = n;
            }
            let n = e!(self, i).next_lml;
            if n == NIL || !e!(self, n).horizontal() {
                break;
            }
            i = self.advance(i)?;
            if e!(self, i).out >= 0 {
                self.add_pt(i, e!(self, i).bot);
            }
            (right, lo, hi) = direction(&e!(self, i));
        }
        if e!(self, i).out >= 0 && op1 == NIL {
            op1 = self.last_pt(i);
            self.join_level(i, op1);
            self.ghosts.push(Joint { a: op1, b: NIL, off: e!(self, i).top });
        }
        if e!(self, i).next_lml != NIL {
            if e!(self, i).out >= 0 {
                op1 = self.add_pt(i, e!(self, i).top);
                i = self.advance(i)?;
                let h = e!(self, i);
                if h.delta == 0 {
                    return Ok(());
                }
                for o in [h.prev_ael, h.next_ael] {
                    if o == NIL {
                        continue;
                    }
                    let d = e!(self, o);
                    let c = self.curr(o);
                    if c == h.bot
                        && d.delta != 0
                        && d.out >= 0
                        && c.y > d.top.y
                        && slopes4(h.top, h.bot, d.top, d.bot)
                    {
                        let op2 = self.add_pt(o, h.bot);
                        self.joins.push(Joint { a: op1, b: op2, off: h.top });
                        break;
                    }
                }
            } else {
                self.advance(i)?;
            }
        } else {
            if e!(self, i).out >= 0 {
                self.add_pt(i, e!(self, i).top);
            }
            self.delete_ael(i);
        }
        Ok(())
    }

    fn intersections(&mut self, y: i32) -> Res<()> {
        if self.active == NIL {
            return Ok(());
        }
        self.find_crosses(y);
        let n = self.crosses.len();
        if n == 0 {
            return Ok(());
        }
        if n > 1 && !self.order_crosses() {
            return Err(Failed);
        }
        for k in 0..n {
            let c = self.crosses[k];
            self.cross(c.a, c.b, c.p);
            self.swap_ael(c.a, c.b);
        }
        self.crosses.clear();
        self.sorted = NIL;
        Ok(())
    }

    fn find_crosses(&mut self, y: i32) {
        let mut i = self.active;
        self.sorted = i;
        let mut last = i32::MIN;
        let mut crossed = false;
        while i != NIL {
            let d = &mut e!(self, i);
            d.prev_sel = d.prev_ael;
            d.next_sel = d.next_ael;
            d.curr.x = d.top_x(y);
            crossed |= d.curr.x < last;
            last = d.curr.x;
            i = d.next_ael;
        }
        while crossed {
            crossed = false;
            i = self.sorted;
            loop {
                let n = e!(self, i).next_sel;
                if n == NIL {
                    break;
                }
                if e!(self, i).curr.x > e!(self, n).curr.x {
                    let mut p = meet(&e!(self, i), &e!(self, n));
                    if p.y < y {
                        p = Pt { x: e!(self, i).top_x(y), y };
                    }
                    self.crosses.push(Cross { a: i, b: n, p });
                    self.swap_sel(i, n);
                    crossed = true;
                } else {
                    i = n;
                }
            }
            let p = e!(self, i).prev_sel;
            if p == NIL {
                break;
            }
            e!(self, p).next_sel = NIL;
        }
        self.sorted = NIL;
    }

    /// The same with the places in the line, which are in `prev_sel` meanwhile
    fn order_places(&mut self) -> bool {
        sort(&mut self.crosses, |a, b| b.p.y < a.p.y);
        let place = |s: &Self, i: Id| e!(s, i).prev_sel;
        let adjacent = |s: &Self, c: &Cross| place(s, c.a).abs_diff(place(s, c.b)) == 1;
        let n = self.crosses.len();
        let mut fine = true;
        for i in 0..n {
            if !adjacent(self, &self.crosses[i]) {
                let Some(j) = (i + 1..n).find(|&j| adjacent(self, &self.crosses[j])) else {
                    fine = false;
                    break;
                };
                self.crosses.swap(i, j);
            }
            let c = self.crosses[i];
            let a = place(self, c.a);
            e!(self, c.a).prev_sel = place(self, c.b);
            e!(self, c.b).prev_sel = a;
        }
        fine
    }

    fn order_crosses(&mut self) -> bool {
        let mut i = self.active;
        self.sorted = i;
        while i != NIL {
            let d = &mut e!(self, i);
            d.prev_sel = d.prev_ael;
            d.next_sel = d.next_ael;
            i = d.next_ael;
        }
        sort(&mut self.crosses, |a, b| b.p.y < a.p.y);
        let adjacent = |s: &Self, c: &Cross| e!(s, c.a).next_sel == c.b || e!(s, c.a).prev_sel == c.b;
        let n = self.crosses.len();
        for i in 0..n {
            if !adjacent(self, &self.crosses[i]) {
                let Some(j) = (i + 1..n).find(|&j| adjacent(self, &self.crosses[j])) else {
                    return false;
                };
                self.crosses.swap(i, j);
            }
            let c = self.crosses[i];
            self.swap_sel(c.a, c.b);
        }
        true
    }

    fn maxima_at(&mut self, i: Id) -> Res<()> {
        let pair = self.maxima_pair_ex(i);
        let top = e!(self, i).top;
        if pair == NIL {
            if e!(self, i).out >= 0 {
                self.add_pt(i, top);
            }
            self.delete_ael(i);
            return Ok(());
        }
        let mut n = e!(self, i).next_ael;
        while n != NIL && n != pair {
            self.cross(i, n, top);
            self.swap_ael(i, n);
            n = e!(self, i).next_ael;
        }
        let (a, b) = (e!(self, i).out, e!(self, pair).out);
        if a == UNASSIGNED && b == UNASSIGNED {
        } else if a >= 0 && b >= 0 {
            self.local_max(i, pair, top);
        } else if e!(self, i).delta == 0 {
            for k in [i, pair] {
                if e!(self, k).out >= 0 {
                    self.add_pt(k, top);
                    e!(self, k).out = UNASSIGNED;
                }
            }
        } else {
            return Err(Failed);
        }
        self.delete_ael(i);
        self.delete_ael(pair);
        Ok(())
    }

    fn beam_top(&mut self, y: i32) -> Res<()> {
        let mut i = self.active;
        while i != NIL {
            let d = e!(self, i);
            let mut maxima = d.top.y == y && d.next_lml == NIL;
            if maxima {
                let pair = self.maxima_pair_ex(i);
                maxima = pair == NIL || !e!(self, pair).horizontal();
            }
            if maxima {
                if self.strict {
                    self.maxima.push(d.top.x);
                }
                let prev = d.prev_ael;
                self.maxima_at(i)?;
                i = if prev == NIL { self.active } else { e!(self, prev).next_ael };
                continue;
            }
            if d.top.y == y && d.next_lml != NIL && e!(self, d.next_lml).horizontal() {
                i = self.advance(i)?;
                if e!(self, i).out >= 0 {
                    self.add_pt(i, e!(self, i).bot);
                }
                self.add_sel(i);
            } else {
                e!(self, i).curr = Pt { x: d.top_x(y), y };
            }
            if self.strict {
                let d = e!(self, i);
                if d.out >= 0 && d.delta != 0 && d.prev_ael != NIL {
                    let o = e!(self, d.prev_ael);
                    if o.out >= 0 && o.curr.x == d.curr.x && o.delta != 0 {
                        let a = self.add_pt(d.prev_ael, d.curr);
                        let b = self.add_pt(i, d.curr);
                        self.joins.push(Joint { a, b, off: d.curr });
                    }
                }
            }
            i = e!(self, i).next_ael;
        }
        if self.strict {
            self.maxima.sort();
        }
        self.horizontals()?;
        self.maxima.clear();
        i = self.active;
        while i != NIL {
            let d = &e!(self, i);
            if d.top.y == y && d.next_lml != NIL {
                let mut op = NIL;
                if d.out >= 0 {
                    op = self.add_pt(i, d.top);
                }
                i = self.advance(i)?;
                let d = e!(self, i);
                if op != NIL && d.delta != 0 {
                    for o in [d.prev_ael, d.next_ael] {
                        if o == NIL {
                            continue;
                        }
                        let q = e!(self, o);
                        if q.curr == d.bot
                            && q.out >= 0
                            && q.curr.y > q.top.y
                            && slopes4(d.curr, d.top, q.curr, q.top)
                            && q.delta != 0
                        {
                            let op2 = self.add_pt(o, d.bot);
                            self.joins.push(Joint { a: op, b: op2, off: d.top });
                            break;
                        }
                    }
                }
            }
            i = e!(self, i).next_ael;
        }
        Ok(())
    }

    fn fix_polyline(&mut self, r: usize) {
        let mut i = self.rec[r].pts;
        let mut last = p!(self, i).prev;
        while i != last {
            i = p!(self, i).next;
            let prev = p!(self, i).prev;
            if p!(self, i).p == p!(self, prev).p {
                if i == last {
                    last = prev;
                }
                let n = p!(self, i).next;
                p!(self, prev).next = n;
                p!(self, n).prev = prev;
                i = prev;
            }
        }
        if i == p!(self, i).prev {
            self.rec[r].pts = NIL;
        }
    }

    fn fix_polygon(&mut self, r: usize) {
        let mut ok = NIL;
        self.rec[r].bottom = NIL;
        let mut i = self.rec[r].pts;
        let keep = self.collinear || self.strict;
        loop {
            let d = p!(self, i);
            if d.prev == i || d.prev == d.next {
                self.rec[r].pts = NIL;
                return;
            }
            let (a, b) = (p!(self, d.prev).p, p!(self, d.next).p);
            if d.p == b || d.p == a || (slopes3(a, d.p, b) && (!keep || !between(a, d.p, b))) {
                ok = NIL;
                p!(self, d.prev).next = d.next;
                p!(self, d.next).prev = d.prev;
                i = d.prev;
            } else if i == ok {
                break;
            } else {
                if ok == NIL {
                    ok = i;
                }
                i = d.next;
            }
        }
        self.rec[r].pts = i;
    }

    fn dup(&mut self, i: Id, after: bool) -> Id {
        let new = self.p.len() as Id;
        let d = p!(self, i);
        if after {
            self.p.push(OutPt { next: d.next, prev: i, ..d });
            p!(self, d.next).prev = new;
            p!(self, i).next = new;
        } else {
            self.p.push(OutPt { prev: d.prev, next: i, ..d });
            p!(self, d.prev).next = new;
            p!(self, i).prev = new;
        }
        new
    }

    fn join_level_at(&mut self, a: Id, a2: Id, b: Id, b2: Id, at: Pt, discard_left: bool) -> bool {
        let right = |s: &Self, i: Id, j: Id| p!(s, i).p.x <= p!(s, j).p.x;
        let (d1, d2) = (right(self, a, a2), right(self, b, b2));
        if d1 == d2 {
            return false;
        }
        let mut split = |mut i: Id, right: bool| {
            loop {
                let (q, n) = (p!(self, i).p, p!(self, p!(self, i).next).p);
                let on = if right { n.x <= at.x && n.x >= q.x } else { n.x >= at.x && n.x <= q.x };
                if !on || n.y != at.y {
                    break;
                }
                i = p!(self, i).next;
            }
            if discard_left == right && p!(self, i).p.x != at.x {
                i = p!(self, i).next;
            }
            let after = discard_left != right;
            let mut j = self.dup(i, after);
            if p!(self, j).p != at {
                i = j;
                p!(self, i).p = at;
                j = self.dup(i, after);
            }
            (i, j)
        };
        let (a, a2) = split(a, d1);
        let (b, b2) = split(b, d2);
        if d1 == discard_left {
            p!(self, a).prev = b;
            p!(self, b).next = a;
            p!(self, a2).next = b2;
            p!(self, b2).prev = a2;
        } else {
            p!(self, a).next = b;
            p!(self, b).prev = a;
            p!(self, a2).prev = b2;
            p!(self, b2).next = a2;
        }
        true
    }

    /// Splits both outlines at a shared point and crosses them over.
    fn cross_over(&mut self, j: &mut Joint, a: Id, b: Id, reverse: bool) {
        let a2 = self.dup(a, !reverse);
        let b2 = self.dup(b, reverse);
        if reverse {
            p!(self, a).prev = b;
            p!(self, b).next = a;
            p!(self, a2).next = b2;
            p!(self, b2).prev = a2;
        } else {
            p!(self, a).next = b;
            p!(self, b).prev = a;
            p!(self, a2).prev = b2;
            p!(self, b2).next = a2;
        }
        j.a = a;
        j.b = a2;
    }

    fn join_points(&mut self, j: &mut Joint, r1: Id, r2: Id) -> bool {
        let (mut a, mut b) = (j.a, j.b);
        let (pa, pb) = (p!(self, a).p, p!(self, b).p);
        let level = pa.y == j.off.y;
        if level && j.off == pa && j.off == pb {
            if r1 != r2 {
                return false;
            }
            let below = |s: &Self, i: Id| {
                let mut k = p!(s, i).next;
                while k != i && p!(s, k).p == j.off {
                    k = p!(s, k).next;
                }
                p!(s, k).p.y > j.off.y
            };
            let (x, y) = (below(self, a), below(self, b));
            if x == y {
                return false;
            }
            self.cross_over(j, a, b, x);
            return true;
        }
        if level {
            let mut a2 = a;
            while p!(self, p!(self, a).prev).p.y == p!(self, a).p.y && p!(self, a).prev != a2 && p!(self, a).prev != b {
                a = p!(self, a).prev;
            }
            while p!(self, p!(self, a2).next).p.y == p!(self, a2).p.y
                && p!(self, a2).next != a
                && p!(self, a2).next != b
            {
                a2 = p!(self, a2).next;
            }
            if p!(self, a2).next == a || p!(self, a2).next == b {
                return false;
            }
            let mut b2 = b;
            while p!(self, p!(self, b).prev).p.y == p!(self, b).p.y && p!(self, b).prev != b2 && p!(self, b).prev != a2
            {
                b = p!(self, b).prev;
            }
            while p!(self, p!(self, b2).next).p.y == p!(self, b2).p.y
                && p!(self, b2).next != b
                && p!(self, b2).next != a
            {
                b2 = p!(self, b2).next;
            }
            if p!(self, b2).next == b || p!(self, b2).next == a {
                return false;
            }
            let [x1, x2, y1, y2] = [a, a2, b, b2].map(|i| p!(self, i).p);
            let left = x1.x.min(x2.x).max(y1.x.min(y2.x));
            let right = x1.x.max(x2.x).min(y1.x.max(y2.x));
            if left >= right {
                return false;
            }
            let on = |p: Pt| p.x >= left && p.x <= right;
            let (at, discard) = if on(x1) {
                (x1, x1.x > x2.x)
            } else if on(y1) {
                (y1, y1.x > y2.x)
            } else if on(x2) {
                (x2, x2.x > x1.x)
            } else {
                (y2, y2.x > y1.x)
            };
            j.a = a;
            j.b = b;
            return self.join_level_at(a, a2, b, b2, at, discard);
        }
        // Along a slope: which way round each outline runs up it
        let up = |s: &Self, i: Id| -> Option<(Id, bool)> {
            let at = p!(s, i).p;
            for reverse in [false, true] {
                let go = |k: Id| if reverse { p!(s, k).prev } else { p!(s, k).next };
                let mut k = go(i);
                while p!(s, k).p == at && k != i {
                    k = go(k);
                }
                let q = p!(s, k).p;
                if q.y <= at.y && slopes3(at, q, j.off) {
                    return Some((k, reverse));
                }
            }
            None
        };
        let Some((a2, ra)) = up(self, a) else { return false };
        let Some((b2, rb)) = up(self, b) else { return false };
        if a2 == a || b2 == b || a2 == b2 || (r1 == r2 && ra == rb) {
            return false;
        }
        self.cross_over(j, a, b, ra);
        true
    }

    fn contains(&self, inner: Id, outer: Id) -> bool {
        let mut i = inner;
        loop {
            let r = self.point_in_out(p!(self, i).p, outer);
            if r >= 0 {
                return r > 0;
            }
            i = p!(self, i).next;
            if i == inner {
                return true;
            }
        }
    }
    fn point_in_out(&self, at: Pt, start: Id) -> i32 {
        let mut r = 0;
        let mut i = start;
        loop {
            let d = &p!(self, i);
            if step(at, d.p, p!(self, d.next).p, &mut r) {
                return -1;
            }
            i = d.next;
            if i == start {
                return r;
            }
        }
    }

    fn parse_left(&self, mut i: Id) -> Id {
        while i != NIL && rec!(self, i).pts == NIL {
            i = rec!(self, i).first_left;
        }
        i
    }
    fn fix_lefts1(&mut self, old: Id, new: Id) {
        for i in 0..self.rec.len() {
            let r = self.rec[i];
            if self.parse_left(r.first_left) == old && r.pts != NIL && self.contains(r.pts, rec!(self, new).pts) {
                self.rec[i].first_left = new;
            }
        }
    }
    fn fix_lefts2(&mut self, inner: Id, outer: Id) {
        let o = rec!(self, outer).first_left;
        for i in 0..self.rec.len() {
            let r = self.rec[i];
            if r.pts == NIL || i as Id == outer || i as Id == inner {
                continue;
            }
            let f = self.parse_left(r.first_left);
            if f != o && f != inner && f != outer {
                continue;
            }
            if self.contains(r.pts, rec!(self, inner).pts) {
                self.rec[i].first_left = inner;
            } else if self.contains(r.pts, rec!(self, outer).pts) {
                self.rec[i].first_left = outer;
            } else if r.first_left == inner || r.first_left == outer {
                self.rec[i].first_left = o;
            }
        }
    }
    fn fix_lefts3(&mut self, old: Id, new: Id) {
        for i in 0..self.rec.len() {
            let r = self.rec[i];
            if r.pts != NIL && self.parse_left(r.first_left) == old {
                self.rec[i].first_left = new;
            }
        }
    }

    fn out_rec(&self, mut i: Id) -> Id {
        while i != rec!(self, i).idx {
            i = rec!(self, i).idx;
        }
        i
    }
    fn update_idx(&mut self, r: Id) {
        let (start, idx) = (rec!(self, r).pts, rec!(self, r).idx);
        let mut i = start;
        loop {
            p!(self, i).idx = idx;
            i = p!(self, i).prev;
            if i == start {
                return;
            }
        }
    }

    fn join_edges(&mut self) {
        for k in 0..self.joins.len() {
            let mut j = self.joins[k];
            let (r1, r2) = (self.out_rec(p!(self, j.a).idx), self.out_rec(p!(self, j.b).idx));
            let (a, b) = (rec!(self, r1), rec!(self, r2));
            if a.pts == NIL || b.pts == NIL || a.open || b.open {
                continue;
            }
            let hole = if r1 == r2 { r1 } else { self.hole_state(r1, r2) };
            let joined = self.join_points(&mut j, r1, r2);
            self.joins[k] = j;
            if !joined {
                continue;
            }
            if r1 == r2 {
                rec!(self, r1).pts = j.a;
                rec!(self, r1).bottom = NIL;
                let r2 = self.create_rec();
                rec!(self, r2).pts = j.b;
                self.update_idx(r2);
                self.nest(r1, r2, true);
            } else {
                rec!(self, r2).pts = NIL;
                rec!(self, r2).bottom = NIL;
                rec!(self, r2).idx = rec!(self, r1).idx;
                rec!(self, r1).hole = rec!(self, hole).hole;
                if hole == r2 {
                    rec!(self, r1).first_left = rec!(self, r2).first_left;
                }
                rec!(self, r2).first_left = r1;
                if self.tree {
                    self.fix_lefts3(r2, r1);
                }
            }
        }
    }

    /// An outline fell in two: finds which half is the hole of the other.
    fn nest(&mut self, r1: Id, r2: Id, turn: bool) {
        let (p1, p2) = (rec!(self, r1).pts, rec!(self, r2).pts);
        if self.contains(p2, p1) {
            rec!(self, r2).hole = !rec!(self, r1).hole;
            rec!(self, r2).first_left = r1;
            if self.tree {
                self.fix_lefts2(r2, r1);
            }
            if turn && (rec!(self, r2).hole ^ self.reverse) == (self.area_out(p2) > 0.0) {
                self.reverse_links(p2);
            }
        } else if self.contains(p1, p2) {
            rec!(self, r2).hole = rec!(self, r1).hole;
            rec!(self, r1).hole = !rec!(self, r2).hole;
            rec!(self, r2).first_left = rec!(self, r1).first_left;
            rec!(self, r1).first_left = r2;
            if self.tree {
                self.fix_lefts2(r1, r2);
            }
            if turn && (rec!(self, r1).hole ^ self.reverse) == (self.area_out(p1) > 0.0) {
                self.reverse_links(p1);
            }
        } else {
            rec!(self, r2).hole = rec!(self, r1).hole;
            rec!(self, r2).first_left = rec!(self, r1).first_left;
            if self.tree {
                self.fix_lefts1(r1, r2);
            }
        }
    }

    fn simple_polygons(&mut self) {
        let mut r = 0;
        while r < self.rec.len() {
            let k = r as Id;
            r += 1;
            let mut i = rec!(self, k).pts;
            if i == NIL || rec!(self, k).open {
                continue;
            }
            loop {
                let mut j = p!(self, i).next;
                while j != rec!(self, k).pts {
                    let (x, y) = (p!(self, i), p!(self, j));
                    if x.p == y.p && y.next != i && y.prev != i {
                        let (c, d) = (x.prev, y.prev);
                        p!(self, i).prev = d;
                        p!(self, d).next = i;
                        p!(self, j).prev = c;
                        p!(self, c).next = j;
                        rec!(self, k).pts = i;
                        let r2 = self.create_rec();
                        rec!(self, r2).pts = j;
                        self.update_idx(r2);
                        self.nest(k, r2, false);
                        j = i;
                    }
                    j = p!(self, j).next;
                }
                i = p!(self, i).next;
                if i == rec!(self, k).pts {
                    break;
                }
            }
        }
    }
}

fn meet(a: &Edge, b: &Edge) -> Pt {
    let (ax, ay, bx, by) = (a.bot.x as f64, a.bot.y as f64, b.bot.x as f64, b.bot.y as f64);
    let (mut x, mut y);
    if a.dx == b.dx {
        return Pt { x: a.top_x(a.curr.y), y: a.curr.y };
    } else if a.dx == 0.0 {
        x = a.bot.x as C;
        y = if b.horizontal() { b.bot.y as C } else { round(x as f64 / b.dx + (by - bx / b.dx)) };
    } else if b.dx == 0.0 {
        x = b.bot.x as C;
        y = if a.horizontal() { a.bot.y as C } else { round(x as f64 / a.dx + (ay - ax / a.dx)) };
    } else {
        let (b1, b2) = (ax - ay * a.dx, bx - by * b.dx);
        let q = (b2 - b1) / (a.dx - b.dx);
        y = round(q);
        x = if a.dx.abs() < b.dx.abs() { round(a.dx * q + b1) } else { round(b.dx * q + b2) };
    }
    if y < a.top.y as C || y < b.top.y as C {
        let t = a.top.y.max(b.top.y);
        y = t as C;
        x = if a.dx.abs() < b.dx.abs() { a.top_x(t) } else { b.top_x(t) } as C;
    }
    if y > a.curr.y as C {
        y = a.curr.y as C;
        x = if a.dx.abs() > b.dx.abs() { b.top_x(a.curr.y) } else { a.top_x(a.curr.y) } as C;
    }
    pt(x, y)
}

thread_local! {
    static POOL: RefCell<Vec<Clipper>> = const { RefCell::new(vec![]) };
}

/// A clean clipper whose arrays are warm.
pub fn with<T>(f: impl FnOnce(&mut Clipper) -> T) -> T {
    let mut c = POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
    c.clear();
    let t = f(&mut c);
    POOL.with(|p| p.borrow_mut().push(c));
    t
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Corner {
    Square,
    Round,
    Miter,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum End {
    Polygon,
    Line,
    Butt,
    OpenSquare,
    OpenRound,
}

/// `ClipperOffset`
pub struct Offset {
    nodes: Vec<(Poly, Corner, End)>,
    lowest: Option<(usize, usize)>,
    pub miter: f64,
    pub arc: f64,
}

struct Corners<'a> {
    src: &'a [Pt],
    normals: Vec<(f64, f64)>,
    out: Poly,
    delta: f64,
    sin_a: f64,
    sin: f64,
    cos: f64,
    limit: f64,
    per_radian: f64,
}

impl Offset {
    pub fn new(miter: f64, arc: f64) -> Offset {
        Offset { nodes: vec![], lowest: None, miter, arc }
    }

    pub fn add_paths(&mut self, all: &[Poly], corner: Corner, end: End) {
        for p in all {
            self.add_path(p, corner, end);
        }
    }

    pub fn add_path(&mut self, path: &[Pt], corner: Corner, end: End) {
        if path.is_empty() {
            return;
        }
        let mut hi = path.len() - 1;
        if matches!(end, End::Polygon | End::Line) {
            while hi > 0 && path[0] == path[hi] {
                hi -= 1;
            }
        }
        let mut c: Poly = Vec::with_capacity(hi + 1);
        c.push(path[0]);
        let mut k = 0;
        for &p in &path[1..=hi] {
            if c[c.len() - 1] != p {
                c.push(p);
                if p.y > c[k].y || (p.y == c[k].y && p.x < c[k].x) {
                    k = c.len() - 1;
                }
            }
        }
        if end == End::Polygon && c.len() < 3 {
            return;
        }
        let low = c[k];
        let at = self.nodes.len();
        self.nodes.push((c, corner, end));
        if end != End::Polygon {
            return;
        }
        let lower = match self.lowest {
            None => true,
            Some((n, i)) => {
                let q = self.nodes[n].0[i];
                low.y > q.y || (low.y == q.y && low.x < q.x)
            }
        };
        if lower {
            self.lowest = Some((at, k));
        }
    }

    fn fix_orientations(&mut self) {
        let forward = |p: &[Pt]| area(p) >= 0.0;
        if self.lowest.is_some_and(|(n, _)| !forward(&self.nodes[n].0)) {
            for (p, _, end) in &mut self.nodes {
                if *end == End::Polygon || (*end == End::Line && forward(p)) {
                    p.reverse();
                }
            }
        } else {
            for (p, _, end) in &mut self.nodes {
                if *end == End::Line && !forward(p) {
                    p.reverse();
                }
            }
        }
    }

    pub fn execute(mut self, delta: f64) -> Vec<Poly> {
        self.fix_orientations();
        let raw = self.build(delta);
        with(|c| {
            c.add_paths(&raw, Kind::Subject, true);
            if delta > 0.0 {
                return c.execute(Op::Union, Fill::Positive, Fill::Positive);
            }
            let [l, t, r, b] = c.bounds();
            let at = |x: i32, y: i32| Pt { x, y };
            let outer = [at(l - 10, b + 10), at(r + 10, b + 10), at(r + 10, t - 10), at(l - 10, t - 10)];
            c.add_path(&outer, Kind::Subject, true);
            c.reverse = true;
            let mut s = c.execute(Op::Union, Fill::Negative, Fill::Negative);
            if !s.is_empty() {
                s.remove(0);
            }
            s
        })
    }

    fn build(&self, delta: f64) -> Vec<Poly> {
        use std::f64::consts::PI;
        if delta > -1.0e-20 && delta < 1.0e-20 {
            return self.nodes.iter().filter(|n| n.2 == End::Polygon).map(|n| n.0.clone()).collect();
        }
        let d = delta.abs();
        let limit = if self.miter > 2.0 { 2.0 / (self.miter * self.miter) } else { 0.5 };
        let y = if self.arc <= 0.0 {
            0.25
        } else if self.arc > d * 0.25 {
            d * 0.25
        } else {
            self.arc
        };
        let steps = (PI / (1.0 - y / d).acos()).min(d * PI);
        let (mut sin, cos) = ((2.0 * PI / steps).sin(), (2.0 * PI / steps).cos());
        if delta < 0.0 {
            sin = -sin;
        }
        let mut all = Vec::with_capacity(self.nodes.len());
        for (src, corner, end) in &self.nodes {
            let n = src.len();
            if delta <= 0.0 && (n < 3 || *end != End::Polygon) {
                continue;
            }
            let mut c = Corners {
                src,
                normals: Vec::with_capacity(n),
                out: Vec::with_capacity(n * 2),
                delta,
                sin_a: 0.0,
                sin,
                cos,
                limit,
                per_radian: steps / (2.0 * PI),
            };
            if n == 1 {
                let at = src[0];
                if *corner == Corner::Round {
                    let (mut x, mut y) = (1.0, 0.0);
                    let mut j = 1.0;
                    while j <= steps {
                        c.push(at, x, y);
                        (x, y) = (x * cos - sin * y, x * sin + y * cos);
                        j += 1.0;
                    }
                } else {
                    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        c.push(at, x, y);
                    }
                }
                all.push(c.out);
                continue;
            }
            c.normals.extend(src.windows(2).map(|w| normal(w[0], w[1])));
            c.normals.push(if matches!(end, End::Line | End::Polygon) {
                normal(src[n - 1], src[0])
            } else {
                c.normals[n - 2]
            });
            let neg = |v: (f64, f64)| (-v.0, -v.1);
            match end {
                End::Polygon => {
                    let mut k = n - 1;
                    for j in 0..n {
                        c.point(j, &mut k, *corner);
                    }
                    all.push(c.out);
                }
                End::Line => {
                    let mut k = n - 1;
                    for j in 0..n {
                        c.point(j, &mut k, *corner);
                    }
                    all.push(std::mem::take(&mut c.out));
                    let last = c.normals[n - 1];
                    for j in (1..n).rev() {
                        c.normals[j] = neg(c.normals[j - 1]);
                    }
                    c.normals[0] = neg(last);
                    k = 0;
                    for j in (0..n).rev() {
                        c.point(j, &mut k, *corner);
                    }
                    all.push(c.out);
                }
                _ => {
                    let mut k = 0;
                    for j in 1..n - 1 {
                        c.point(j, &mut k, *corner);
                    }
                    let j = n - 1;
                    if *end == End::Butt {
                        let v = c.normals[j];
                        c.push(src[j], v.0, v.1);
                        c.push_back(src[j], v);
                    } else {
                        c.sin_a = 0.0;
                        c.normals[j] = neg(c.normals[j]);
                        c.cap(j, n - 2, *end);
                    }
                    for j in (1..n).rev() {
                        c.normals[j] = neg(c.normals[j - 1]);
                    }
                    c.normals[0] = neg(c.normals[1]);
                    k = n - 1;
                    for j in (1..n - 1).rev() {
                        c.point(j, &mut k, *corner);
                    }
                    if *end == End::Butt {
                        let v = c.normals[0];
                        c.push_back(src[0], v);
                        c.push(src[0], v.0, v.1);
                    } else {
                        c.sin_a = 0.0;
                        c.cap(0, 1, *end);
                    }
                    all.push(c.out);
                }
            }
        }
        all
    }
}

fn normal(a: Pt, b: Pt) -> (f64, f64) {
    if a == b {
        return (0.0, 0.0);
    }
    let (x, y) = ((b.x as C - a.x as C) as f64, (b.y as C - a.y as C) as f64);
    let f = 1.0 / (x * x + y * y).sqrt();
    (y * f, -(x * f))
}

impl Corners<'_> {
    #[inline(always)]
    fn push(&mut self, at: Pt, x: f64, y: f64) {
        self.out.push(pt(round(at.x as f64 + x * self.delta), round(at.y as f64 + y * self.delta)));
    }
    fn push_back(&mut self, at: Pt, v: (f64, f64)) {
        self.out.push(pt(round(at.x as f64 - v.0 * self.delta), round(at.y as f64 - v.1 * self.delta)));
    }
    fn cap(&mut self, j: usize, k: usize, end: End) {
        if end == End::OpenSquare {
            self.square(j, k);
        } else {
            self.round(j, k);
        }
    }
    fn point(&mut self, j: usize, k: &mut usize, corner: Corner) {
        let (a, b, at) = (self.normals[*k], self.normals[j], self.src[j]);
        self.sin_a = a.0 * b.1 - b.0 * a.1;
        if (self.sin_a * self.delta).abs() < 1.0 {
            if a.0 * b.0 + b.1 * a.1 > 0.0 {
                // The corner before stays the one to turn from.
                self.push(at, a.0, a.1);
                return;
            }
        } else {
            self.sin_a = self.sin_a.clamp(-1.0, 1.0);
        }
        if self.sin_a * self.delta < 0.0 {
            self.push(at, a.0, a.1);
            self.out.push(at);
            self.push(at, b.0, b.1);
        } else {
            match corner {
                Corner::Miter => {
                    let r = 1.0 + (b.0 * a.0 + b.1 * a.1);
                    if r >= self.limit {
                        let q = self.delta / r;
                        self.out.push(pt(round(at.x as f64 + (a.0 + b.0) * q), round(at.y as f64 + (a.1 + b.1) * q)));
                    } else {
                        self.square(j, *k);
                    }
                }
                Corner::Square => self.square(j, *k),
                Corner::Round => self.round(j, *k),
            }
        }
        *k = j;
    }
    fn square(&mut self, j: usize, k: usize) {
        let (a, b, at) = (self.normals[k], self.normals[j], self.src[j]);
        let t = (self.sin_a.atan2(a.0 * b.0 + a.1 * b.1) / 4.0).tan();
        let d = self.delta;
        self.out.push(pt(round(at.x as f64 + d * (a.0 - a.1 * t)), round(at.y as f64 + d * (a.1 + a.0 * t))));
        self.out.push(pt(round(at.x as f64 + d * (b.0 + b.1 * t)), round(at.y as f64 + d * (b.1 - b.0 * t))));
    }
    fn round(&mut self, j: usize, k: usize) {
        let (a, b, at) = (self.normals[k], self.normals[j], self.src[j]);
        let turn = self.sin_a.atan2(a.0 * b.0 + a.1 * b.1);
        let steps = (round(self.per_radian * turn.abs()) as i32).max(1);
        let (mut x, mut y) = a;
        for _ in 0..steps {
            self.push(at, x, y);
            (x, y) = (x * self.cos - self.sin * y, x * self.sin + y * self.cos);
        }
        self.push(at, b.0, b.1);
    }
}
