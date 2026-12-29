//! `ClipperOffset`: outlines made larger or smaller, before the clipper takes out where they cross themselves.

use crate::clipper::{round32, Clipper, Fill, Kind, Op, Outlines, Pt};
use crate::math::{acos, atan2, cos, sin, tan};
use std::f64::consts::PI;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
#[repr(C)]
pub enum Corner {
    Square,
    Round,
    #[default]
    Miter,
}

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(C)]
pub enum End {
    Polygon,
    Line,
    Butt,
    OpenSquare,
    OpenRound,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Line {
    pub corner: Corner,
    pub end: End,
    pub points: u32,
}

/// Lines and outlines without points twice in a row, and what to do with them
#[derive(Clone, Copy)]
pub struct Offset<'a> {
    pub points: &'a [Pt],
    pub lines: &'a [Line],
    /// The one with the lowest corner of all outlines
    pub lowest: Option<usize>,
    pub delta: f64,
    pub miter: f64,
    pub arc: f64,
}

/// Room that is used again
#[derive(Default)]
pub struct Room {
    src: Vec<Pt>,
    normals: Vec<(f64, f64)>,
    out: Vec<Pt>,
}

struct Corners<'a> {
    src: &'a [Pt],
    normals: &'a mut Vec<(f64, f64)>,
    out: &'a mut Vec<Pt>,
    delta: f64,
    sin_a: f64,
    sin: f64,
    cos: f64,
    limit: f64,
    per_radian: f64,
}

/// `Orientation`
fn forward(p: &[Pt]) -> bool {
    if p.len() < 3 {
        return true;
    }
    let mut a = 0.0;
    let mut j = p[p.len() - 1];
    for &i in p {
        a += (j.x as f64 + i.x as f64) * (j.y as f64 - i.y as f64);
        j = i;
    }
    -a * 0.5 >= 0.0
}

impl Offset<'_> {
    /// Without the frame that a negative one leaves around a tree, see `PolyTree::RemoveOutermostPolygon`.
    pub fn execute(&self, tree: bool, c: &mut Clipper, room: &mut Room, out: &mut Outlines) -> bool {
        self.build(room, c);
        let fill = if self.delta > 0.0 { Fill::Positive } else { Fill::Negative };
        if fill == Fill::Negative {
            let [l, t, r, b] = c.bounds();
            let at = |x: i32, y: i32| Pt::new(x, y);
            let outer = [at(l - 10, b + 10), at(r + 10, b + 10), at(r + 10, t - 10), at(l - 10, t - 10)];
            c.add_path(&outer, Kind::Subject, true);
            c.reverse = true;
        }
        if tree {
            return c.execute_tree(Op::Union, fill, fill, out);
        }
        let fine = c.execute(Op::Union, fill, fill, out);
        if fill == Fill::Negative && !out.heads.is_empty() {
            let first = out.heads.remove(0);
            out.points.drain(..first.points as usize);
        }
        fine
    }

    /// `FixOrientations` and `DoOffset`: gives the clipper what comes out.
    fn build(&self, room: &mut Room, clipper: &mut Clipper) {
        let delta = self.delta;
        let zero = delta > -1.0e-20 && delta < 1.0e-20;
        let d = delta.abs();
        let limit = if self.miter > 2.0 { 2.0 / (self.miter * self.miter) } else { 0.5 };
        let y = if self.arc <= 0.0 {
            0.25
        } else if self.arc > d * 0.25 {
            d * 0.25
        } else {
            self.arc
        };
        let mut steps = 0.0;
        let (mut s, mut co) = (0.0, 0.0);
        if !zero {
            steps = PI / acos(1.0 - y / d);
            if steps > d * PI {
                steps = d * PI;
            }
            (s, co) = (sin(2.0 * PI / steps), cos(2.0 * PI / steps));
            if delta < 0.0 {
                s = -s;
            }
        }
        let start = |k: usize| self.lines[..k].iter().map(|l| l.points as usize).sum::<usize>();
        let turned =
            self.lowest.is_some_and(|k| !forward(&self.points[start(k)..start(k) + self.lines[k].points as usize]));
        let mut at = 0;
        for line in self.lines {
            let (corner, end, n) = (line.corner, line.end, line.points as usize);
            let given = &self.points[at..at + n];
            at += n;
            if n == 0 || if zero { end != End::Polygon } else { delta <= 0.0 && (n < 3 || end != End::Polygon) } {
                continue;
            }
            let Room { src, normals, out } = &mut *room;
            let turn = if turned {
                end == End::Polygon || (end == End::Line && forward(given))
            } else {
                end == End::Line && !forward(given)
            };
            let src = if turn {
                src.clear();
                src.extend(given.iter().rev());
                &src[..]
            } else {
                given
            };
            if zero {
                clipper.add_path(src, Kind::Subject, true);
                continue;
            }
            normals.clear();
            out.clear();
            let mut c = Corners {
                src,
                normals,
                out,
                delta,
                sin_a: 0.0,
                sin: s,
                cos: co,
                limit,
                per_radian: steps / (2.0 * PI),
            };
            let mut done = |out: &mut Vec<Pt>| {
                clipper.add_path(out, Kind::Subject, true);
                out.clear();
            };
            if n == 1 {
                let at = src[0];
                if corner == Corner::Round {
                    let (mut x, mut y) = (1.0, 0.0);
                    let mut j = 1.0;
                    while j <= steps {
                        c.push(at, x, y);
                        (x, y) = (x * co - s * y, x * s + y * co);
                        j += 1.0;
                    }
                } else {
                    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        c.push(at, x, y);
                    }
                }
                done(c.out);
                continue;
            }
            c.normals.extend(src.windows(2).map(|w| normal(w[0], w[1])));
            let last =
                if matches!(end, End::Line | End::Polygon) { normal(src[n - 1], src[0]) } else { c.normals[n - 2] };
            c.normals.push(last);
            let neg = |v: (f64, f64)| (-v.0, -v.1);
            match end {
                End::Polygon => {
                    let mut k = n - 1;
                    for j in 0..n {
                        c.point(j, &mut k, corner);
                    }
                    done(c.out);
                }
                End::Line => {
                    let mut k = n - 1;
                    for j in 0..n {
                        c.point(j, &mut k, corner);
                    }
                    done(c.out);
                    let last = c.normals[n - 1];
                    for j in (1..n).rev() {
                        c.normals[j] = neg(c.normals[j - 1]);
                    }
                    c.normals[0] = neg(last);
                    k = 0;
                    for j in (0..n).rev() {
                        c.point(j, &mut k, corner);
                    }
                    done(c.out);
                }
                _ => {
                    let mut k = 0;
                    for j in 1..n - 1 {
                        c.point(j, &mut k, corner);
                    }
                    let j = n - 1;
                    if end == End::Butt {
                        let v = c.normals[j];
                        c.push(src[j], v.0, v.1);
                        c.push_back(src[j], v);
                    } else {
                        c.sin_a = 0.0;
                        c.normals[j] = neg(c.normals[j]);
                        c.cap(j, n - 2, end);
                    }
                    for j in (1..n).rev() {
                        c.normals[j] = neg(c.normals[j - 1]);
                    }
                    c.normals[0] = neg(c.normals[1]);
                    k = n - 1;
                    for j in (1..n - 1).rev() {
                        c.point(j, &mut k, corner);
                    }
                    if end == End::Butt {
                        let v = c.normals[0];
                        c.push_back(src[0], v);
                        c.push(src[0], v.0, v.1);
                    } else {
                        c.sin_a = 0.0;
                        c.cap(0, 1, end);
                    }
                    done(c.out);
                }
            }
        }
    }
}

fn pt(x: i32, y: i32) -> Pt {
    Pt::new(x, y)
}

fn normal(a: Pt, b: Pt) -> (f64, f64) {
    if a == b {
        return (0.0, 0.0);
    }
    let (x, y) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let f = 1.0 / (x * x + y * y).sqrt();
    (y * f, -(x * f))
}

impl Corners<'_> {
    #[inline(always)]
    fn push(&mut self, at: Pt, x: f64, y: f64) {
        self.out.push(pt(round32(at.x as f64 + x * self.delta), round32(at.y as f64 + y * self.delta)));
    }
    fn push_back(&mut self, at: Pt, v: (f64, f64)) {
        self.out.push(pt(round32(at.x as f64 - v.0 * self.delta), round32(at.y as f64 - v.1 * self.delta)));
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
                        self.out
                            .push(pt(round32(at.x as f64 + (a.0 + b.0) * q), round32(at.y as f64 + (a.1 + b.1) * q)));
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
        let t = tan(atan2(self.sin_a, a.0 * b.0 + a.1 * b.1) / 4.0);
        let d = self.delta;
        self.out.push(pt(round32(at.x as f64 + d * (a.0 - a.1 * t)), round32(at.y as f64 + d * (a.1 + a.0 * t))));
        self.out.push(pt(round32(at.x as f64 + d * (b.0 + b.1 * t)), round32(at.y as f64 + d * (b.1 - b.0 * t))));
    }
    fn round(&mut self, j: usize, k: usize) {
        let (a, b, at) = (self.normals[k], self.normals[j], self.src[j]);
        let turn = atan2(self.sin_a, a.0 * b.0 + a.1 * b.1);
        let steps = round32(self.per_radian * turn.abs()).max(1);
        let (mut x, mut y) = a;
        for _ in 0..steps {
            self.push(at, x, y);
            (x, y) = (x * self.cos - self.sin * y, x * self.sin + y * self.cos);
        }
        self.push(at, b.0, b.1);
    }
}
