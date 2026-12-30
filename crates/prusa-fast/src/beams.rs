//! Beams that hold two materials together where they meet: PrusaSlicer's `InterlockingGenerator`

use crate::clipper::{Fill, Op, Pt};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::hashed::Set;
use crate::math::{cos, sin};
use crate::ops::Islands;
use crate::par;
use crate::rows;
use crate::surfaces::with;
use crate::walls::{Shape, Tools};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub regions: usize,
    /// In degrees
    pub turn: f64,
    /// How many layers a beam is high
    pub layers: i32,
    /// How many beams deep it goes, and how far from the outside it stays
    pub depth: i32,
    pub margin: i32,
    /// In nanometres
    pub width: i32,
}
/// Of a region: who prints it, and how wide its outer walls are
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub nozzle: i32,
    pub wall: i32,
}
type Cell = [i32; 3];
fn hash(c: &Cell) -> u64 {
    c.iter().fold(89i32, |h, v| h.wrapping_mul(31).wrapping_add(*v)) as i64 as u64
}

/// Changes the slices of all regions of all layers, which stand one after the other.
pub fn beams(all: &mut [Islands], regions: &[Region], s: &Settings) {
    for a in 0..s.regions {
        for b in a + 1..s.regions {
            if regions[a].nozzle != regions[b].nozzle {
                Pair { s, a, b, wall: regions[a].wall.min(regions[b].wall) }.go(all);
            }
        }
    }
}

fn cut(t: &mut Tools, op: Op, a: &Shape, b: &Shape) -> Islands {
    t.cut_ex(op, a, b, Fill::NonZero)
}
fn turn(s: &mut Shape, by: f64) {
    let (c, n) = (cos(by), sin(by));
    for p in &mut s.points {
        let (x, y) = (p.x as f64, p.y as f64);
        *p = Pt::new(whole32((c * x - n * y).round()), whole32((c * y + n * x).round()));
    }
}
/// `DilationKernel` of the kind `PRISM`: which cells around one belong to it
fn around(size: i32) -> Vec<Cell> {
    let all = size.wrapping_mul(size).wrapping_mul(size);
    let (from, to) = (-(size / 2), size - size / 2);
    let mut out = vec![];
    for x in from..to {
        for y in from..to {
            for z in from..to {
                let part = |v: i32| {
                    let most = if v < 0 { from } else { to - 1 };
                    all.wrapping_mul(v) / if most == 0 { 1 } else { most }
                };
                if part(x) + part(y) <= all {
                    out.push([x, y, z]);
                }
            }
        }
    }
    out
}
/// `toGridCoord`
fn cell(v: i32, size: i32) -> i32 {
    v / size - (v < 0) as i32
}

struct Pair<'a> {
    s: &'a Settings,
    a: usize,
    b: usize,
    /// How wide the narrower of their outer walls is
    wall: i32,
}
impl Pair<'_> {
    fn cell(&self) -> Cell {
        [self.s.width * 2, self.s.width * 2, 2 * self.s.layers]
    }
    fn go(&self, all: &mut [Islands]) {
        let n = all.len() / self.s.regions;
        let angle = (std::f64::consts::PI * self.s.turn / 180.0) as f32;
        let turned = |region: usize| {
            par::map(n, |k| {
                let mut s = all[k * self.s.regions + region].clone();
                turn(&mut s.shape, angle as f64);
                s
            })
        };
        let near = around(self.s.depth);
        let (first, second) = (self.edges(&turned(self.a), &near), self.edges(&turned(self.b), &near));
        let mut both: Vec<Cell> = second.iter().filter(|c| first.has(c)).copied().collect();
        if both.is_empty() {
            return;
        }
        // Both as one, with a layer of nothing on top
        let one = |k: usize| {
            let mut s = Islands::default();
            if k < n {
                [self.a, self.b].iter().for_each(|r| s.append(&all[k * self.s.regions + r]));
                s = with(|t| t.offset2_ex(&s, 100.0, -100.0));
                turn(&mut s.shape, angle as f64);
            }
            s
        };
        let whole = par::map(n + 1, one);
        if self.s.margin > 0 {
            let air = self.edges(&whole, &around(self.s.margin));
            both.retain(|c| !air.has(c));
            self.thin(all, &both, n, angle as f64);
        }
        self.beams(all, &both, &whole, n, -angle as f64);
    }

    /// `addBoundaryCells`: those that the edges of the layers go through, or what is new or gone in them, and those `near` these
    fn edges(&self, layers: &[Islands], near: &[Cell]) -> Set<Cell> {
        let size = self.cell();
        let depth = near.iter().map(|c| c[2]).max().unwrap_or(0) - near.iter().map(|c| c[2]).min().unwrap_or(0) + 1;
        let even = (1 - depth % 2) * size[0] / 2;
        let up = (1 - depth % 2) * size[2] / 2;
        let skins = par::map(layers.len(), |k| {
            with(|t| {
                let mut s = layers[k].clone();
                if k > 0 {
                    s = cut(t, Op::Xor, &s.shape, &layers[k - 1].shape);
                }
                let by = size[0] as f32 / 2.0;
                t.offset2_ex(&s, -by, by)
            })
        });
        let mut found = Set::new(hash as fn(&Cell) -> u64);
        let mut add = |c: Cell| {
            for n in near {
                let c = [c[0].wrapping_add(n[0]), c[1].wrapping_add(n[1]), c[2].wrapping_add(n[2])];
                if c[2] >= 0 {
                    found.insert(c);
                }
            }
        };
        for (k, (layer, skin)) in layers.iter().zip(&skins).enumerate() {
            let by = even;
            for p in layer.shape.iter() {
                let at = |p: Pt| [p.x.wrapping_add(by), p.y.wrapping_add(by), k as i32 + up];
                let mut last = p[p.len() - 1];
                for &q in p {
                    walk(at(last), at(q), size, &mut add);
                    last = q;
                }
            }
            let by = even - size[0] / 2;
            for r in skin.each() {
                let mut s = skin.some(r);
                if by != 0 {
                    s.shape.points.iter_mut().for_each(|p| *p = Pt::new(p.x.wrapping_add(by), p.y.wrapping_add(by)));
                }
                let b = Bounds::of(&s.shape.points).0;
                let z = cell(k as i32 + up - size[2] / 2, size[2]);
                for p in rows::grid(&s, size[0], b[0], b[2]).unwrap_or_default() {
                    let of = |v: i32| cell(v.wrapping_add(size[0] / 2), size[0]);
                    add([of(p.x), of(p.y), z]);
                }
            }
        }
        found
    }

    /// `handleThinAreas`: thin parts grow into the other material, so that beams have something to hold on to.
    fn thin(&self, all: &mut [Islands], cells: &[Cell], n: usize, angle: f64) {
        let size = self.cell();
        let detect = self.s.width * self.s.margin + 5;
        let expand = self.s.width * (self.s.margin - 1) + 5;
        let gaps = self.wall / 4;
        let mut near = vec![Shape::default(); n];
        for c in cells {
            let [x, y, z] = [c[0].wrapping_mul(size[0]), c[1].wrapping_mul(size[1]), c[2] * size[2]];
            let square = [(0, 0), (size[0], 0), (size[0], size[1]), (0, size[1])];
            let square = square.map(|(u, v)| Pt::new(x.wrapping_add(u), y.wrapping_add(v)));
            for k in z..(z + size[2]).min(n as i32) {
                near[k as usize].push(&square);
            }
        }
        let made = par::map(n, |k| {
            with(|t| {
                let close = t.offset(&near[k], 5.0);
                let close = t.offset(&close, -5.0);
                let close = t.cut(Op::Union, &close, &Shape::default(), Fill::NonZero);
                let mut near = t.offset(&close, detect as f32);
                turn(&mut near, angle);
                let (a, b) = (&all[k * self.s.regions + self.a], &all[k * self.s.regions + self.b]);
                let (edge_a, edge_b) = self.between(t, a, b, detect);
                let open = |t: &mut Tools, s: &Islands| t.offset2_ex(s, -(detect as f32), detect as f32);
                let (large_a, large_b) = (open(t, a), open(t, b));
                let mut more = |own: &Islands, large: &Islands, other: &Islands, edge: &Islands| {
                    let thin = cut(t, Op::Difference, &own.shape, &large.shape);
                    let wide = t.offset_ex(&thin, expand as f32);
                    let on = cut(t, Op::Intersection, &other.shape, &wide.shape);
                    let on = cut(t, Op::Intersection, &on.shape, &near);
                    let on = cut(t, Op::Intersection, &on.shape, &edge.shape);
                    t.offset_ex(&on, 5.0)
                };
                let (more_a, more_b) = (more(a, &large_a, &large_b, &edge_a), more(b, &large_b, &large_a, &edge_b));
                let mut grown = |own: &Islands, more: &Islands, less: &Islands| {
                    let all = cut(t, Op::Union, &own.shape, &more.shape);
                    let all = cut(t, Op::Difference, &all.shape, &less.shape);
                    t.offset2_ex(&all, gaps as f32, -(gaps as f32))
                };
                (grown(a, &more_a, &more_b), grown(b, &more_b, &more_a))
            })
        });
        for (k, (a, b)) in made.into_iter().enumerate() {
            all[k * self.s.regions + self.a] = a;
            all[k * self.s.regions + self.b] = b;
        }
    }
    /// `growBorderAreasPerpendicular`: the parts of both next to where they meet, grown until they meet too
    fn between(&self, t: &mut Tools, a: &Islands, b: &Islands, detect: i32) -> (Islands, Islands) {
        let w = self.wall;
        let (x, y) = (t.offset_ex(a, w as f32), t.offset_ex(b, w as f32));
        let both = cut(t, Op::Union, &x.shape, &y.shape);
        let less = t.offset_ex(&both, (2 * -w) as f32);
        let mut a = cut(t, Op::Difference, &a.shape, &less.shape);
        let mut b = cut(t, Op::Difference, &b.shape, &less.shape);
        for _ in 0..detect / w + 2 {
            let (x, y) = (t.offset_ex(&a, w as f32), t.offset_ex(&b, w as f32));
            a = cut(t, Op::Difference, &x.shape, &y.shape);
            b = cut(t, Op::Difference, &y.shape, &x.shape);
        }
        (a, b)
    }

    /// `applyMicrostructureToOutlines`
    fn beams(&self, all: &mut [Islands], cells: &[Cell], whole: &[Islands], n: usize, back: f64) {
        let size = self.cell();
        let high = self.s.layers as usize;
        let middle = (size[0] as i64 * self.s.width as i64 / (self.s.width * 2) as i64) as i32;
        // Half a cell for each of both, along it and across in turns
        let half = |mesh: usize, across: bool| {
            let (from, wide) = if mesh == 0 { (0, middle) } else { (middle, size[0] - middle) };
            let p = [(from, 0), (from + wide, 0), (from + wide, size[1]), (from, size[1])];
            p.map(|(x, y)| if across { Pt::new(y, x) } else { Pt::new(x, y) })
        };
        let mut parts = vec![[Shape::default(), Shape::default()]; n.div_ceil(high)];
        for c in cells {
            let [x, y, z] = [c[0].wrapping_mul(size[0]), c[1].wrapping_mul(size[1]), c[2] * size[2]];
            for mesh in 0..2 {
                for k in (z..(z + size[2]).min(n as i32)).step_by(high) {
                    let k = k as usize / high;
                    let p = half(mesh, k % 2 == 1).map(|p| Pt::new(p.x.wrapping_add(x), p.y.wrapping_add(y)));
                    parts[k][mesh].push(&p);
                }
            }
        }
        let parts = par::map(parts.len(), |k| {
            [0, 1].map(|mesh| {
                let mut s = with(|t| t.union_ex(&parts[k][mesh], Fill::NonZero));
                turn(&mut s.shape, back);
                s
            })
        });
        let regions = self.s.regions;
        let made = par::map(n, |k| {
            let mut whole = whole[k].clone();
            turn(&mut whole.shape, back);
            [self.a, self.b].map(|r| {
                let mesh = (r == self.b) as usize;
                with(|t| {
                    let own = cut(t, Op::Intersection, &parts[k / high][mesh].shape, &whole.shape);
                    let less = cut(t, Op::Difference, &all[k * regions + r].shape, &parts[k / high][1 - mesh].shape);
                    cut(t, Op::Union, &less.shape, &own.shape)
                })
            })
        });
        for (k, [a, b]) in made.into_iter().enumerate() {
            all[k * regions + self.a] = a;
            all[k * regions + self.b] = b;
        }
    }
}
/// `walkLine`: all cells that a line goes through
fn walk(from: Cell, to: Cell, size: Cell, add: &mut impl FnMut(Cell)) {
    let way = [0, 1, 2].map(|i| to[i].wrapping_sub(from[i]));
    let of = |p: Cell| [0, 1, 2].map(|i| cell(p[i], size[i]));
    let mut at = of(from);
    if at == of(to) {
        return add(at);
    }
    loop {
        add(at);
        let mut next = (f64::MAX, 0);
        for i in (0..3).filter(|i| way[*i] != 0) {
            let edge = at[i].wrapping_mul(size[i]).wrapping_add(if way[i] > 0 { size[i] } else { 0 });
            let part = edge.wrapping_sub(from[i]) as f64 / way[i] as f64;
            if part < next.0 {
                next = (part, i);
            }
        }
        if next.0 > 1.0 {
            return;
        }
        at[next.1] += if way[next.1] > 0 { 1 } else { -1 };
    }
}
