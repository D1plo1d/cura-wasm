//! Which cells of a grid some outlines touch, as `rasterizer_scanline_aa` of AGG 2.4 says

use crate::clipper::Pt;
use crate::geo::whole32;
use crate::walls::Shape;

/// A place is so many parts of a cell.
const SHIFT: i32 = 8;
const SCALE: i32 = 1 << SHIFT;
const MASK: i32 = SCALE - 1;

pub struct Grid {
    pub cols: i32,
    pub rows: i32,
    /// For each cell how much edges go up in it, and the area to the left of them. Column 0 is for everything further left.
    cells: Vec<[i32; 2]>,
}
impl Grid {
    fn add(&mut self, x: i32, y: i32, cover: i32, area: i32) {
        if y >= 0 && y < self.rows && x < self.cols {
            let c = &mut self.cells[(y * (self.cols + 1) + (x + 1).max(0)) as usize];
            c[0] += cover;
            c[1] += area;
        }
    }
    /// `render_hline`: along one row
    fn across(&mut self, y: i32, x1: i32, y1: i32, x2: i32, y2: i32) {
        let (mut c1, c2) = (x1 >> SHIFT, x2 >> SHIFT);
        let (f1, f2) = (x1 & MASK, x2 & MASK);
        if y1 == y2 {
            return;
        }
        if c1 == c2 {
            self.add(c1, y, y2 - y1, (f1 + f2).wrapping_mul(y2 - y1));
            return;
        }
        let dx = x2 as i64 - x1 as i64;
        let (p, first, step) = if dx < 0 { (f1 * (y2 - y1), 0, -1) } else { ((SCALE - f1) * (y2 - y1), SCALE, 1) };
        let dx = dx.abs();
        let (delta, mut rest) = ((p as i64).div_euclid(dx) as i32, (p as i64).rem_euclid(dx) as i32);
        self.add(c1, y, delta, (f1 + first) * delta);
        c1 += step;
        let mut at = y1 + delta;
        if c1 != c2 {
            let p = (SCALE * (y2 - at + delta)) as i64;
            let (lift, more) = (p.div_euclid(dx) as i32, p.rem_euclid(dx) as i32);
            rest -= dx as i32;
            while c1 != c2 {
                let mut delta = lift;
                rest += more;
                if rest >= 0 {
                    rest -= dx as i32;
                    delta += 1;
                }
                self.add(c1, y, delta, SCALE * delta);
                at += delta;
                c1 += step;
            }
        }
        self.add(c2, y, y2 - at, (f2 + SCALE - first) * (y2 - at));
    }
    fn line(&mut self, [x1, y1]: [i32; 2], [x2, y2]: [i32; 2]) {
        let dx = x2 as i64 - x1 as i64;
        let limit = 16384 << SHIFT;
        if dx >= limit || dx <= -limit {
            let mid = [((x1 as i64 + x2 as i64) >> 1) as i32, ((y1 as i64 + y2 as i64) >> 1) as i32];
            self.line([x1, y1], mid);
            self.line(mid, [x2, y2]);
            // It goes on all the same, as in AGG.
        }
        let dy = y2 as i64 - y1 as i64;
        let (mut r1, r2) = (y1 >> SHIFT, y2 >> SHIFT);
        let (f1, f2) = (y1 & MASK, y2 & MASK);
        if r1 == r2 {
            self.across(r1, x1, f1, x2, f2);
            return;
        }
        let (first, step) = if dy < 0 { (0, -1) } else { (SCALE, 1) };
        if dx == 0 {
            let c = x1 >> SHIFT;
            let two = (x1 & MASK) << 1;
            self.add(c, r1, first - f1, two * (first - f1));
            r1 += step;
            let delta = first + first - SCALE;
            while r1 != r2 {
                self.add(c, r1, delta, two * delta);
                r1 += step;
            }
            let delta = f2 - SCALE + first;
            self.add(c, r2, delta, two * delta);
            return;
        }
        let p = if dy < 0 { f1 as i64 * dx } else { (SCALE - f1) as i64 * dx };
        let dy = dy.abs();
        let (delta, mut rest) = (p.div_euclid(dy) as i32, p.rem_euclid(dy) as i32);
        let mut x = x1.wrapping_add(delta);
        self.across(r1, x1, f1, x, first);
        r1 += step;
        if r1 != r2 {
            let p = SCALE as i64 * dx;
            let (lift, more) = (p.div_euclid(dy) as i32, p.rem_euclid(dy) as i32);
            rest -= dy as i32;
            while r1 != r2 {
                let mut delta = lift;
                rest = rest.wrapping_add(more);
                if rest >= 0 {
                    rest -= dy as i32;
                    delta += 1;
                }
                let to = x.wrapping_add(delta);
                self.across(r1, x, SCALE - first, to, first);
                x = to;
                r1 += step;
            }
        }
        self.across(r2, x, SCALE - first, x2, f2);
    }
}

/// `rasterize_polygons`: 1 for each cell that is touched. `size`: of a cell. `corner`: where the first one is
pub fn cells(cols: i32, rows: i32, size: f64, corner: Pt, s: &Shape) -> Vec<u8> {
    let mut g = Grid { cols, rows, cells: vec![[0; 2]; ((cols + 1) * rows).max(0) as usize] };
    let part = |v: f64| {
        let v = v * SCALE as f64;
        whole32(if v < 0.0 { v - 0.5 } else { v + 0.5 })
    };
    let to = |p: Pt| [part(p.x.wrapping_sub(corner.x) as f64 / size), part(p.y.wrapping_sub(corner.y) as f64 / size)];
    for p in s.iter() {
        for (i, a) in p.iter().enumerate() {
            g.line(to(*a), to(p[(i + 1) % p.len()]));
        }
    }
    let mut out = vec![];
    for row in g.cells.chunks((cols + 1).max(1) as usize) {
        let mut cover = row[0][0];
        for c in &row[1..] {
            cover += c[0];
            out.push(((cover.wrapping_shl(SHIFT as u32 + 1).wrapping_sub(c[1])) >> (SHIFT + 1) != 0) as u8);
        }
    }
    out
}
