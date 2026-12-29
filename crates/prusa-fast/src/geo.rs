//! Points and lines the way PrusaSlicer counts with them: whole nanometres in 32 bits, products in 64, and doubles that are
//! cut off, not rounded.

use crate::clipper::Pt;

pub type C = i64;

/// The way from one point to another
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct V {
    pub x: C,
    pub y: C,
}

pub fn pt(x: C, y: C) -> Pt {
    Pt { x: x as i32, y: y as i32 }
}
#[inline(always)]
pub fn sub(a: Pt, b: Pt) -> V {
    V { x: a.x as C - b.x as C, y: a.y as C - b.y as C }
}
#[inline(always)]
pub fn add(a: Pt, v: V) -> Pt {
    pt(a.x as C + v.x, a.y as C + v.y)
}
impl V {
    #[inline(always)]
    pub fn dot(self, o: V) -> C {
        self.x * o.x + self.y * o.y
    }
    #[inline(always)]
    pub fn cross(self, o: V) -> C {
        self.x * o.y - self.y * o.x
    }
    #[inline(always)]
    pub fn len2(self) -> C {
        self.dot(self)
    }
    /// `norm()` of whole numbers
    #[inline(always)]
    pub fn len(self) -> C {
        (self.len2() as f64).sqrt() as C
    }
    /// `perp`
    pub fn left(self) -> V {
        V { x: -self.y, y: self.x }
    }
    #[inline(always)]
    pub fn mul(self, n: C, d: C) -> V {
        V { x: self.x * n / d, y: self.y * n / d }
    }
}
#[inline(always)]
pub fn dist(a: Pt, b: Pt) -> C {
    sub(a, b).len()
}
#[inline(always)]
pub fn dist2(a: Pt, b: Pt) -> C {
    sub(a, b).len2()
}
/// `shorter_then`
#[inline(always)]
pub fn shorter(v: V, len: C) -> bool {
    v.x.abs() <= len && v.y.abs() <= len && v.len2() <= len * len
}

/// A double to an `int`, as x86 does it
#[inline(always)]
pub fn whole32(v: f64) -> i32 {
    if v > -2147483649.0 && v < 2147483648.0 {
        v as i32
    } else {
        i32::MIN
    }
}
#[inline(always)]
pub fn whole64(v: f64) -> i64 {
    if (-9223372036854775808.0..9223372036854775808.0).contains(&v) {
        v as i64
    } else {
        i64::MIN
    }
}
#[inline(always)]
fn cut(x: f64, y: f64) -> Pt {
    Pt { x: whole32(x), y: whole32(y) }
}

/// `Line::distance_to_infinite_squared`: the point next to `p` on the endless line, and how far that is squared
#[inline]
pub fn on_line(p: Pt, a: Pt, b: Pt) -> (Pt, f64) {
    let (vx, vy) = ((b.x.wrapping_sub(a.x)) as f64, (b.y.wrapping_sub(a.y)) as f64);
    let (wx, wy) = ((p.x.wrapping_sub(a.x)) as f64, (p.y.wrapping_sub(a.y)) as f64);
    let l2 = vx * vx + vy * vy;
    if l2 == 0.0 {
        return (a, wx * wx + wy * wy);
    }
    let t = (wx * vx + wy * vy) / l2;
    let (x, y) = (t * vx, t * vy);
    let (dx, dy) = (x - wx, y - wy);
    (cut(a.x as f64 + x, a.y as f64 + y), dx * dx + dy * dy)
}

/// `Line::distance_to_squared`: the point next to `p` between `a` and `b`
#[inline]
pub fn on_segment(p: Pt, a: Pt, b: Pt) -> Pt {
    let (vx, vy) = ((b.x.wrapping_sub(a.x)) as f64, (b.y.wrapping_sub(a.y)) as f64);
    let (wx, wy) = ((p.x.wrapping_sub(a.x)) as f64, (p.y.wrapping_sub(a.y)) as f64);
    let l2 = vx * vx + vy * vy;
    let t = wx * vx + wy * vy;
    if l2 == 0.0 || t <= 0.0 {
        a
    } else if t >= l2 {
        b
    } else {
        let t = t / l2;
        cut(a.x as f64 + t * vx, a.y as f64 + t * vy)
    }
}

/// `Line::intersection_infinite`
pub fn crossing((a, b): (Pt, Pt), (c, d): (Pt, Pt)) -> Option<Pt> {
    let f = |v: V| (v.x as f64, v.y as f64);
    let cross = |a: (f64, f64), b: (f64, f64)| a.0 * b.1 - a.1 * b.0;
    let (v12, v1, v2) = (f(sub(c, a)), f(sub(b, a)), f(sub(d, c)));
    let denom = cross(v1, v2);
    if denom.abs() < 1e-4 {
        return None;
    }
    let t = cross(v12, v2) / denom;
    let (x, y) = (a.x as f64 + t * v1.0, a.y as f64 + t * v1.1);
    let fits = |v: f64| !(v > i32::MAX as f64 || v < i32::MIN as f64);
    (fits(x) && fits(y)).then(|| cut(x, y))
}

/// `Polygon::area`
pub fn area(p: &[Pt]) -> f64 {
    let mut a = 0.0;
    if p.len() >= 3 {
        let mut q = p[p.len() - 1];
        for &r in p {
            a += q.x as f64 * r.y as f64 - q.y as f64 * r.x as f64;
            q = r;
        }
    }
    0.5 * a
}

/// `SparseGrid`: things by place, to find those nearby. As from GNU's `unordered_multimap`, what went in last comes out first.
pub struct Cells<T> {
    size: C,
    /// By cell and then by when they went in, once `done`
    list: Vec<(u64, u32, T)>,
}
fn cell(p: (C, C), size: C) -> (i32, i32) {
    ((p.0 / size) as i32, (p.1 / size) as i32)
}
fn key((x, y): (i32, i32)) -> u64 {
    (y as u32 as u64) << 32 | x as u32 as u64
}

impl<T: Copy> Cells<T> {
    pub fn new(size: C) -> Cells<T> {
        Cells { size: size.max(1), list: vec![] }
    }
    fn put(&mut self, c: (i32, i32), t: T) {
        let n = self.list.len() as u32;
        self.list.push((key(c), n, t));
    }
    pub fn insert(&mut self, p: Pt, t: T) {
        self.put(cell((p.x as C, p.y as C), self.size), t);
    }
    /// `SquareGrid::processLineCells`: into every cell the line passes through
    pub fn insert_line(&mut self, a: Pt, b: Pt, t: T) {
        let size = self.size;
        let (a, b) = if b.x < a.x { (b, a) } else { (a, b) };
        let (first, last) = (cell((a.x as C, a.y as C), size), cell((b.x as C, b.y as C), size));
        if first == last {
            return self.put(first, t);
        }
        let dy = b.y as C - a.y as C;
        let sign = |z: C| if z >= 0 { 1 } else { -1 };
        let dir = sign(dy);
        let mut from = first.0;
        let mut y = first.1;
        while y * dir <= last.1 * dir {
            let next = (y + if sign(y as C) == dir || y == 0 { dir } else { 0 }) as C * size;
            let mut to = last.0;
            if dy != 0 {
                let area = (b.x as C - a.x as C) * (next - a.y as C);
                let x = a.x as C + area / dy;
                to = ((x + (x < 0 && area % dy != 0) as C) / size) as i32;
                if to < first.0 {
                    to = from;
                }
            }
            for x in from..=to {
                self.put((x, y), t);
                if (x, y) == last {
                    return;
                }
            }
            from = to;
            y += dir;
        }
    }
    /// Has to be called after the last one went in.
    pub fn done(&mut self) {
        self.list.sort_unstable_by_key(|e| (e.0, e.1));
    }
    /// Calls `f` with everything in the cells within `r`, until it returns false.
    #[inline]
    pub fn near(&self, p: Pt, r: C, mut f: impl FnMut(T) -> bool) {
        let a = cell((p.x as C - r, p.y as C - r), self.size);
        let b = cell((p.x as C + r, p.y as C + r), self.size);
        for y in a.1..=b.1 {
            for x in a.0..=b.0 {
                let k = key((x, y));
                let mut i = self.list.partition_point(|e| e.0 <= k);
                while i > 0 && self.list[i - 1].0 == k {
                    i -= 1;
                    if !f(self.list[i].2) {
                        return;
                    }
                }
            }
        }
    }
}
