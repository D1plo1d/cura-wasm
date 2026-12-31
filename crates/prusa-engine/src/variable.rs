//! Walls whose width changes: PrusaSlicer's `Arachne::WallToolPaths`, and the rings that it fills areas with

use crate::arachne::Line;
use crate::beading::Strategy;
use crate::clipper::Pt;
use crate::ensure::Thick;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::math::{cos, sin};
use crate::memo::{self, Maker};
use crate::nested::is_contour;
use crate::plastic::{gap2, sub};
use crate::walls::{Settings, Shape, Tools, Walls};
use std::f64::consts::PI;
use std::sync::Arc;

/// Settings of an object, in nanometres
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Variable {
    pub transition_length: i32,
    pub distribution: i32,
    pub min_feature: i32,
    pub min_bead: i32,
    pub transition_deviation: i32,
    pub transition_angle: f32,
}
/// The walls from the outside in, and what is left inside of them
pub type Found = (Vec<Vec<Line>>, Shape);

impl Variable {
    pub fn key(&self, k: &mut Maker) {
        let whole =
            [self.transition_length, self.distribution, self.min_feature, self.min_bead, self.transition_deviation];
        whole.iter().for_each(|v| k.word(*v as u64));
        k.float(self.transition_angle);
    }
    /// `outer`, `inner`: how wide the outermost wall and the others are. `height`: of the layer
    pub fn walls(
        &self,
        t: &mut Tools,
        outline: &Shape,
        (outer, inner): (i32, i32),
        count: i32,
        height: f64,
    ) -> Arc<Found> {
        if count < 1 {
            // Without any walls the inside is the outline, or nothing if there are fewer than none.
            let inside = if count == 0 { outline.clone() } else { Shape::default() };
            return Arc::new((vec![], inside));
        }
        let wide = |spacing: i32| {
            let mm = spacing as f32 * 0.000001f32;
            (mm as f64 + height as f32 as f64 * (1.0 - 0.25 * PI)) as f32
        };
        let bead = self.min_bead as f64 * 0.000001;
        let settings = Settings {
            beads: Strategy {
                outer,
                inner,
                transition_length: self.transition_length,
                distribution_radius: self.distribution,
                min_feature: self.min_feature,
                min_bead: self.min_bead,
                outer_inset: 0,
                max: count.saturating_mul(2),
                transition_angle: self.transition_angle,
                split_middle: (2.0 * bead / wide(outer) as f64 - 1.0).clamp(0.01, 0.99),
                add_middle: (bead / wide(inner) as f64).clamp(0.01, 0.99),
                min_variable_ratio: 0.5,
            },
            small_area: (outer as f64 / 2.0) * (outer as f64 / 2.0),
            filter_deviation: self.transition_deviation,
        };
        let key = || {
            let mut k = Maker::new(16);
            k.shape(outline);
            [outer, inner, count].iter().for_each(|v| k.word(*v as u64));
            k.word(height.to_bits());
            self.key(&mut k);
            k.done()
        };
        let bytes = |m: &Found| m.0.iter().flatten().map(|l| l.j.len() * 16 + 40).sum::<usize>();
        memo::known(key, bytes, || match t.walls(outline, &settings) {
            Walls::Made(walls, inside) => (walls, inside),
            Walls::None => Found::default(),
            // Nothing that has walls. The original stops there, or goes on with places that are not numbers.
            Walls::Odd => (vec![], outline.clone()),
        })
    }

    /// Fills an area with rings that are `width` wide, each of which begins near `last`. That goes on to the end of each if
    /// `spiral`. `open`: how much of the end of a ring is left out
    pub fn rings(
        &self,
        t: &mut Tools,
        outline: &Shape,
        size: (i32, i32),
        how: Rings,
        mut last: Pt,
        spiral: bool,
    ) -> Vec<Thick> {
        let w = how.width;
        let count = size.0.max(size.1).wrapping_add(if spiral { w } else { w - 1 }) / w;
        let mut out = vec![];
        for l in self.walls(t, outline, (w, w), count, how.height).0.iter().flatten() {
            if l.j.len() < 2 {
                continue;
            }
            let mut line = thick(l);
            if l.closed {
                if is_contour(l) != how.clockwise {
                    line.points.reverse();
                    line.width.reverse();
                }
                start_near(&mut line, last);
            }
            if spiral {
                last = line.points[line.points.len() - 1];
            }
            if spiral || l.closed {
                shorten(&mut line, how.open);
            }
            if line.points.len() >= 2 && (spiral || line.points.windows(2).any(|w| w[0] != w[1])) {
                out.push(line);
            }
        }
        out
    }
}
#[derive(Clone, Copy)]
pub struct Rings {
    pub width: i32,
    pub height: f64,
    pub open: f64,
    pub clockwise: bool,
}
pub fn size_of(p: &[Pt]) -> (i32, i32) {
    let b = Bounds::of(p).0;
    (b[2].wrapping_sub(b[0]), b[3].wrapping_sub(b[1]))
}

/// `single_bead`: a dot of plastic
pub fn dot(r: i32) -> [Pt; 6] {
    std::array::from_fn(|k| {
        let a = (2.0 * PI / 6.0 * k as f64) as f32 as f64;
        let at = |v: f64| whole32((r as f32 * v as f32).round() as f64);
        Pt::new(at(cos(a)), at(sin(a)))
    })
}
/// `to_thick_polyline`
fn thick(l: &Line) -> Thick {
    let width = l.j.windows(2).flat_map(|w| [w[0].w as f64, w[1].w as f64]).collect();
    Thick { points: l.j.iter().map(|j| j.p).collect(), width, ends: [false; 2] }
}
/// `start_at_index` of the point that is nearest
fn start_near(l: &mut Thick, p: Pt) {
    let far = |q: &Pt| {
        let of = |a: i32, b: i32| (a.wrapping_sub(b) as i64).pow(2);
        of(q.x, p.x) + of(q.y, p.y)
    };
    let mut best = (i64::MAX, 0);
    for (i, q) in l.points.iter().enumerate() {
        if far(q) < best.0 {
            best = (far(q), i);
        }
    }
    let (i, n) = (best.1, l.points.len());
    if i != 0 && i + 1 != n && l.points[0] == l.points[n - 1] && l.width[0] == l.width[l.width.len() - 1] {
        l.points.pop();
        l.points.rotate_left(i);
        l.width.rotate_left(i * 2);
        l.points.push(l.points[0]);
    }
}
/// `ThickPolyline::clip_end`
fn shorten(l: &mut Thick, mut by: f64) {
    while by > 0.0 {
        let Some(last) = l.points.pop() else { return };
        let Some(&before) = l.points.last() else { return };
        let (Some(wide), Some(next)) = (l.width.pop(), l.width.pop()) else { return };
        let v = sub(before, last);
        let l2 = gap2(before, last);
        if l2 > by * by {
            let t = by / l2.sqrt();
            l.points.push(Pt::new(whole32(last.x as f64 + v.0 * t), whole32(last.y as f64 + v.1 * t)));
            l.width.extend([next, wide + (next - wide) * t]);
            return;
        }
        by -= l2.sqrt();
    }
}
