//! Beams that hold two materials together where they meet: CuraEngine's `InterlockingGenerator`.

use crate::cfg::{Cfg, Cfgs};
use crate::geo::*;
use crate::infill::{degrees, Turn};
use crate::lightning::dots;
use crate::mesh::Mesh;
use crate::outlines::hit;
use rayon::prelude::*;
use std::collections::BTreeSet;

/// Gaps up to this wide do not count.
const GAP: C = 100;

type Cell = [C; 3];
type Cells = BTreeSet<Cell>;

/// `generateInterlockingStructure`, for all models that touch and whose outer walls come from different nozzles
pub fn interlock(models: &mut [Vec<Shape>], meshes: &[Mesh], cs: &Cfgs) {
    let c = &cs.all;
    if !c.interlocking_enable {
        return;
    }
    for i in 0..models.len() {
        for j in i + 1..models.len() {
            let (a, b) = (&cs.models[i], &cs.models[j]);
            let apart = !hit(&meshes[i], &meshes[j], GAP, GAP);
            if !a.is_model() || !b.is_model() || a.by.wall_0 == b.by.wall_0 || apart {
                continue;
            }
            let (low, high) = models.split_at_mut(j);
            let beams = [a.interlocking_beam_width, b.interlocking_beam_width];
            let width = beams[0] + beams[1];
            if width <= 0 || c.interlocking_beam_layer_count <= 0 {
                continue;
            }
            Pair {
                a,
                b,
                beams,
                turn: Turn::new(degrees(c.interlocking_orientation)),
                size: [width, width, 2 * c.interlocking_beam_layer_count],
                thick: c.interlocking_beam_layer_count,
                depth: c.interlocking_depth,
                keep_off: c.interlocking_boundary_avoidance,
            }
            .run(&mut low[i], &mut high[0]);
        }
    }
}

struct Pair<'a> {
    a: &'a Cfg,
    b: &'a Cfg,
    /// How wide the beams of each are
    beams: [C; 2],
    turn: Turn,
    size: Cell,
    /// How many layers a beam is high
    thick: C,
    /// In cells: how far the beams reach, and how far they stay away from the outside
    depth: i64,
    keep_off: i64,
}

fn turned(s: &Shape, t: &Turn) -> Shape {
    Shape(s.iter().map(|p| p.iter().map(|&p| t.apply(p)).collect()).collect())
}

/// `DilationKernel` for a prism
fn prism(n: C) -> Vec<Cell> {
    let all = n * n * n;
    let (start, end) = (-(n / 2), n - n / 2);
    let far = |x: C| {
        let limit = if x < 0 { start } else { end - 1 };
        all * x / if limit == 0 { 1 } else { limit }
    };
    let mut out = vec![];
    for x in start..end {
        for y in (start..end).filter(|&y| far(x) + far(y) <= all) {
            out.extend((start..end).map(|z| [x, y, z]));
        }
    }
    out
}

impl Pair<'_> {
    fn run(&self, a: &mut [Shape], b: &mut [Shape]) {
        let shell = |m: &[Shape]| self.around(&m.par_iter().map(|s| turned(s, &self.turn)).collect::<Vec<_>>(), self.depth);
        let (of_a, of_b) = rayon::join(|| shell(a), || shell(b));
        let mut cells: Cells = of_a.intersection(&of_b).copied().collect();
        // `computeUnionedVolumeRegions`, with an empty one on top
        let mut whole: Vec<Shape> = a
            .par_iter()
            .zip(&*b)
            .map(|(a, b)| {
                let mut s = a.clone();
                s.push_all(b);
                turned(&s.offset(GAP).offset(-GAP), &self.turn)
            })
            .collect();
        whole.push(Shape::new());
        if self.keep_off > 0 {
            for c in self.around(&whole, self.keep_off) {
                cells.remove(&c);
            }
            self.thin(&cells, a, b);
        }
        self.build(&cells, &whole, a, b);
    }

    fn cell(&self, p: Pt, z: C) -> Cell {
        let on = |v: C, d: usize| v / self.size[d] - (v < 0) as C;
        [on(p.x as C, 0), on(p.y as C, 1), on(z, 2)]
    }

    /// `addBoundaryCells`: the cells at the surface, and those around them
    fn around(&self, layers: &[Shape], n: C) -> Cells {
        let near = &prism(n);
        let half: Cell = std::array::from_fn(|d| (1 - n % 2) * self.size[d] / 2);
        let found: Vec<Vec<Cell>> = (0..layers.len())
            .into_par_iter()
            .map(|i| {
                let mut out: Vec<Cell> = vec![];
                let mut s = layers[i].clone();
                if half[0] != 0 && half[1] != 0 {
                    s.translate(V { x: half[0], y: half[1] });
                }
                let z = i as C + half[2];
                for p in s.iter().filter(|p| !p.is_empty()) {
                    let mut last = p[p.len() - 1];
                    for &q in p {
                        self.walk(last, q, z, &mut out);
                        last = q;
                    }
                }
                // Flat surfaces
                let mut skin = layers[i].clone();
                if i > 0 {
                    skin = skin.xor(&layers[i - 1]);
                }
                let r = self.size[0] / 2;
                skin = skin.offset(-r).offset(r);
                let by: Cell = std::array::from_fn(|d| half[d] - self.size[d] / 2);
                if by[0] != 0 && by[1] != 0 {
                    skin.translate(V { x: by[0], y: by[1] });
                }
                let z = i as C + by[2];
                for p in dots(&skin, self.size[0]) {
                    out.push(self.cell(add(p, V { x: self.size[0] / 2, y: self.size[1] / 2 }), z));
                }
                out.sort_unstable();
                out.dedup();
                out
            })
            .collect();
        let all: Cells = found.into_iter().flatten().collect();
        all.iter().flat_map(|c| near.iter().map(move |n| [c[0] + n[0], c[1] + n[1], c[2] + n[2]])).collect()
    }

    /// `walkLine`
    fn walk(&self, from: Pt, to: Pt, z: C, out: &mut Vec<Cell>) {
        let end = self.cell(to, z);
        let mut now = self.cell(from, z);
        out.push(now);
        if now == end {
            return;
        }
        let start = [from.x as C, from.y as C];
        let d = [to.x as C - start[0], to.y as C - start[1]];
        loop {
            let mut next = (f64::MAX, 0);
            for k in (0..2).filter(|&k| d[k] != 0) {
                let edge = now[k] * self.size[k] + if d[k] > 0 { self.size[k] } else { 0 };
                let part = (edge - start[k]) as f64 / d[k] as f64;
                if part < next.0 {
                    next = (part, k);
                }
            }
            if next.0 > 1.0 {
                return;
            }
            now[next.1] += d[next.1].signum();
            out.push(now);
        }
    }

    /// `handleThinAreas`: what is too thin for beams is made wider where they are.
    fn thin(&self, cells: &Cells, a: &mut [Shape], b: &mut [Shape]) {
        let wide = self.beams[0].max(self.beams[1]);
        let (detect, expand) = (wide * self.keep_off + 5, wide * (self.keep_off - 1) + 5);
        let gaps = self.a.line_width.min(self.b.line_width) / 4;
        let line = self.a.min_wall_line_width.min(self.b.min_wall_line_width).max(1);
        let back = self.turn.inverse();
        let mut near = vec![Shape::new(); a.len()];
        let [w, d, h] = self.size;
        for c in cells {
            let (x, y) = (c[0] * w, c[1] * d);
            for z in (c[2] * h).max(0)..(c[2] * h + h).min(a.len() as C) {
                near[z as usize].0.push(vec![pt(x, y), pt(x + w, y), pt(x + w, y + d), pt(x, y + d)]);
            }
        }
        a.par_iter_mut().zip(b).zip(near).for_each(|((a, b), near)| {
            let near = turned(&near.offset(5).offset(-5).merged().offset(detect), &back);
            // `growBorderAreasPerpendicular`
            let inside = a.offset(line).union(&b.offset(line)).offset(-2 * line);
            let (mut from_a, mut from_b) = (a.difference(&inside), b.difference(&inside));
            for _ in 0..detect / line + 2 {
                let (x, y) = (from_a.offset(line), from_b.offset(line));
                from_a = x.difference(&y);
                from_b = y.difference(&x);
            }
            let large = |s: &Shape| s.offset(-detect).offset(detect);
            let (large_a, large_b) = (large(a), large(b));
            let more = |own: &Shape, large: &Shape, other: &Shape, from: &Shape| {
                let thin = own.difference(large).offset(expand);
                other.intersection(&thin).intersection(&near).intersection(from).offset(5)
            };
            let more_a = more(a, &large_a, &large_b, &from_a);
            let more_b = more(b, &large_b, &large_a, &from_b);
            *a = a.union(&more_a).difference(&more_b).offset(gaps).offset(-gaps);
            *b = b.union(&more_b).difference(&more_a).offset(gaps).offset(-gaps);
        });
    }

    /// `applyMicrostructureToOutlines`
    fn build(&self, cells: &Cells, whole: &[Shape], a: &mut [Shape], b: &mut [Shape]) {
        let n = a.len();
        let back = self.turn.inverse();
        let [w, d, h] = self.size;
        let middle = w * self.beams[0] / (self.beams[0] + self.beams[1]);
        let boxes = [(0, middle), (middle, w - middle)];
        let count = (n + self.thick as usize - 1) / self.thick as usize;
        let mut beams = [vec![Shape::new(); count], vec![Shape::new(); count]];
        for c in cells {
            let (x, y) = (c[0] * w, c[1] * d);
            for (k, &(from, wide)) in boxes.iter().enumerate() {
                // Those of the next layers lie across.
                let mut z = c[2] * h;
                while z < c[2] * h + h && z < n as C {
                    let level = z / self.thick;
                    if z >= 0 {
                        let all = [(from, 0), (from + wide, 0), (from + wide, d), (from, d)];
                        let p = all.map(|(u, v)| if level % 2 == 0 { (u, v) } else { (v, u) });
                        beams[k][level as usize].0.push(p.map(|(u, v)| pt(x + u, y + v)).to_vec());
                    }
                    z += self.thick;
                }
            }
        }
        beams.par_iter_mut().flatten().for_each(|s| *s = turned(&s.merged(), &back));
        a.par_iter_mut().zip(b).enumerate().for_each(|(i, (a, b))| {
            let whole = turned(&whole[i], &back);
            let level = i / self.thick as usize;
            let own = |k: usize| beams[k][level].intersection(&whole);
            *a = a.difference(&beams[1][level]).union(&own(0));
            *b = b.difference(&beams[0][level]).union(&own(1));
        });
    }
}
