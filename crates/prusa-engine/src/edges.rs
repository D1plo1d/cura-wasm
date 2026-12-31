//! `EdgeGrid`: which edges of some outlines go through each cell of a grid

use crate::clipper::Pt;
use crate::grow::Bounds;
use crate::walls::Shape;

/// An edge: the number of the outline, and that of the point where it begins
pub type Edge = (u32, u32);

pub struct Grid {
    /// What it reaches over
    pub bounds: Bounds,
    left: i32,
    top: i32,
    size: i32,
    cols: i32,
    rows: i32,
    /// Where the edges of each cell end in `edges`
    ends: Vec<u32>,
    edges: Vec<Edge>,
}

impl Grid {
    /// `size`: of a cell. The grid reaches at least over `bounds`.
    pub fn new(s: &Shape, bounds: Bounds, size: i32) -> Grid {
        Grid::with_lines(s, 0, bounds, size)
    }
    /// The first `lines` of them do not go back to where they begin.
    pub fn with_lines(s: &Shape, lines: usize, bounds: Bounds, size: i32) -> Grid {
        let bounds = bounds.with(Bounds::of(&s.points)).wider(16.0);
        let [left, top, right, bottom] = bounds.0;
        let cells = |a: i32, b: i32| (b.wrapping_sub(a).wrapping_add(size) - 1) / size;
        let (cols, rows) = (cells(left, right), cells(top, bottom));
        let mut g =
            Grid { bounds, left, top, size, cols, rows, ends: vec![0; cols as usize * rows as usize], edges: vec![] };
        let each = |f: &mut dyn FnMut(Edge, usize)| {
            for (i, p) in s.iter().enumerate() {
                for (j, a) in p.iter().enumerate().take(p.len() - (i < lines) as usize) {
                    g.along(*a, p[(j + 1) % p.len()], |cell| f((i as u32, j as u32), cell));
                }
            }
        };
        let mut count = vec![0u32; g.ends.len()];
        each(&mut |_, cell| count[cell] += 1);
        let mut at = 0;
        for c in &mut count {
            at += std::mem::replace(c, at);
        }
        let mut edges = vec![(0, 0); at as usize];
        each(&mut |edge, cell| {
            edges[count[cell] as usize] = edge;
            count[cell] += 1;
        });
        (g.ends, g.edges) = (count, edges);
        g
    }
    /// `visit_cells_intersecting_line`: the numbers of the cells from one point to another, in that order
    pub fn along(&self, a: Pt, b: Pt, mut f: impl FnMut(usize)) {
        self.any(a, b, |k| {
            f(k);
            false
        });
    }
    /// The same until `f` says true. Whether it did
    pub fn any(&self, a: Pt, b: Pt, mut f: impl FnMut(usize) -> bool) -> bool {
        let size = self.size as i64;
        let to = |p: Pt| (p.x as i64 - self.left as i64, p.y as i64 - self.top as i64);
        let ((ax, ay), (bx, by)) = (to(a), to(b));
        let (mut x, mut y) = (ax / size, ay / size);
        let (last_x, last_y) = (bx / size, by / size);
        let mut go = |x: i64, y: i64| f((y * self.cols as i64 + x) as usize);
        if go(x, y) {
            return true;
        }
        let (dx, dy) = ((bx - ax).abs(), (by - ay).abs());
        let (right, down) = (ax < bx, ay < by);
        // How far it is to the next cell on either side, each times what the other one takes
        let mut ex = if right { (x + 1) * size - ax } else { ax - x * size } * dy;
        let mut ey = if down { (y + 1) * size - ay } else { ay - y * size } * dx;
        while (x, y) != (last_x, last_y) {
            // Right through a corner it goes over into the cell behind, or first into the one that has the corner.
            let (step_x, step_y) = match ex.cmp(&ey) {
                std::cmp::Ordering::Less => (true, false),
                std::cmp::Ordering::Greater => (false, true),
                std::cmp::Ordering::Equal if right == down => (right || dx > 0, right || dy > 0),
                std::cmp::Ordering::Equal => (right, down),
            };
            match (step_x, step_y) {
                (true, true) => {}
                (true, false) => ey -= ex,
                (false, _) => ex -= ey,
            }
            if step_x {
                ex = dy * size;
                x += if right { 1 } else { -1 };
            }
            if step_y {
                ey = dx * size;
                y += if down { 1 } else { -1 };
            }
            if go(x, y) {
                return true;
            }
        }
        false
    }
    pub fn cell(&self, k: usize) -> &[Edge] {
        &self.edges[if k == 0 { 0 } else { self.ends[k - 1] as usize }..self.ends[k] as usize]
    }
    pub fn cell_or_none(&self, k: usize) -> &[Edge] {
        if k < self.ends.len() {
            self.cell(k)
        } else {
            &[]
        }
    }
    /// `visit_cells_intersecting_box`
    pub fn within(&self, p: Pt, by: i32, mut f: impl FnMut(Edge)) {
        let low = |v: i32, from: i32| (v.wrapping_sub(by).wrapping_sub(from) / self.size).max(0);
        let high =
            |v: i32, from: i32, n: i32| (v.wrapping_add(by).wrapping_sub(from).wrapping_sub(1) / self.size).min(n - 1);
        for y in low(p.y, self.top)..=high(p.y, self.top, self.rows) {
            for x in low(p.x, self.left)..=high(p.x, self.left, self.cols) {
                self.cell((y * self.cols + x) as usize).iter().for_each(|e| f(*e));
            }
        }
    }
    /// The edges in the cells around a point, as `closest_point_signed_distance` goes through them
    pub fn around(&self, p: Pt, by: i32, mut f: impl FnMut(Edge)) {
        let (x, y) = (p.x.wrapping_sub(self.left), p.y.wrapping_sub(self.top));
        if x.wrapping_add(by) < 0 || y.wrapping_add(by) < 0 {
            return;
        }
        let cells =
            |v: i32, n: i32| (v.wrapping_sub(by).max(0) / self.size)..=(v.wrapping_add(by) / self.size).min(n - 1);
        for r in cells(y, self.rows) {
            for c in cells(x, self.cols) {
                self.cell((r * self.cols + c) as usize).iter().for_each(|e| f(*e));
            }
        }
    }
}
