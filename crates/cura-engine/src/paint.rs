//! What is painted on a model: seams, supports and materials. A picture says for each spot of the surface what it is;
//! CuraEngine's `TextureDataProvider`, `VoxelGrid` and `MeshMaterialSplitter`.

use crate::cfg::Cfg;
use crate::geo::*;
use crate::layer_plan::lerp_pt;
use crate::mesh::{micron, Mesh, Point3};
use crate::slicer::{self, Tolerance};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A picture, and where on it each corner of each triangle lies
#[derive(Clone, Debug, Default)]
pub struct Paint {
    /// Three for each triangle, from 0 to 1
    pub at: Vec<[f32; 2]>,
    pub width: usize,
    pub height: usize,
    /// Bytes of a pixel, the most significant first
    pub bytes: usize,
    pub data: Vec<u8>,
    /// The first and the last bit of the number that tells of `seam`, `support` or `extruder`
    pub fields: Vec<(String, u32, u32)>,
}

impl Paint {
    pub fn has(&self, what: &str) -> bool {
        self.fields.iter().any(|f| f.0 == what)
    }
    /// `getValue`
    fn value(&self, at: [f32; 2], what: &str) -> Option<u32> {
        let f = self.fields.iter().find(|f| f.0 == what)?;
        let on = |t: f32, n: usize| ((t * n as f32) as usize).min(n - 1);
        let k = (on(at[1], self.height) * self.width + on(at[0], self.width)) * self.bytes;
        let v = self.data.get(k..k + self.bytes)?.iter().fold(0u32, |a, &b| a << 8 | b as u32);
        Some((v << (31 - f.2)) >> (31 - (f.2 - f.1)))
    }
}

/// A piece of an outline, and where on the picture its ends are
#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub a: Pt,
    pub b: Pt,
    pub on_a: [f32; 2],
    pub on_b: [f32; 2],
}

/// `SlicedUVCoordinates`: finds the spot of the picture that belongs to one of a layer
pub struct Sight {
    paint: Arc<Paint>,
    ends: Grid<[f32; 2]>,
    lines: Vec<Seen>,
    /// Spots of the outline where a seam is painted, if that counts wherever it is
    here: Option<Grid<()>>,
}
const NEAR: C = 1000;
/// How far apart spots are that are looked at for a painted seam
const STEP: C = 200;

impl Sight {
    /// `seams`: see `Settings::seams`
    pub fn new(paint: Arc<Paint>, lines: Vec<Seen>, seams: bool) -> Sight {
        let mut ends = Grid::new(NEAR);
        for l in &lines {
            ends.insert(l.a, l.on_a);
            ends.insert(l.b, l.on_b);
        }
        let mut here = Grid::new(NEAR);
        let mut any = false;
        for l in lines.iter().filter(|_| seams && paint.has("seam")) {
            // Not right at the ends, where the next side begins
            let steps = dist(l.a, l.b) / STEP + 1;
            for k in 0..steps {
                let t = (k as f32 + 0.5) / steps as f32;
                let on = [0, 1].map(|k| lerp32(l.on_a[k], l.on_b[k], t));
                if paint.value(on, "seam") == Some(1) {
                    here.insert(lerp_pt(l.a, l.b, t as f64), ());
                    any = true;
                }
            }
        }
        Sight { paint, ends, lines, here: any.then_some(here) }
    }
    /// Where a wall has its seam if one is painted next to it: after which corner, and the spot. That is the sharpest corner
    /// there, or else the middle. `inset`: how many walls are outside of it.
    pub fn wanted(&self, ring: &[Pt], inset: u16) -> Option<(usize, Pt)> {
        let here = self.here.as_ref()?;
        let far = STEP + 500 * (inset as C + 1);
        let is_here = |p: Pt| {
            let mut found = false;
            here.near(p, far, |q, _| {
                found = dist2(p, q) <= far * far;
                !found
            });
            found
        };
        // Spots all along it, and how far along each is
        let (n, mut all, mut long) = (ring.len(), vec![], 0);
        for i in 0..n {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            let (d, steps) = (dist(a, b), dist(a, b) / STEP + 1);
            all.extend((0..steps).filter(|_| d > 0).map(|k| {
                let p = lerp_pt(a, b, k as f64 / steps as f64);
                (i, p, long + d * k / steps, k == 0, is_here(p))
            }));
            long += d;
        }
        // It is painted all around, or not at all.
        let first = (0..all.len()).find(|&k| all[k].4 && !all[(k + all.len() - 1) % all.len()].4)?;
        all.rotate_left(first);
        let start = all[0].2;
        let turn = |i: usize| {
            let p = |k: usize| ring[(i + k) % n];
            let before = (1..n).map(|k| p(n - k)).find(|q| *q != p(0));
            let after = (1..n).map(p).find(|q| *q != p(0));
            before.zip(after).map_or(0.0, |(a, b)| {
                let (u, v) = (sub(p(0), a), sub(b, p(0)));
                let cross = u.x as f64 * v.y as f64 - u.y as f64 * v.x as f64;
                cross.atan2(u.dot(v) as f64).abs()
            })
        };
        let runs = all.chunk_by(|a, b| a.4 == b.4).filter(|run| run[0].4);
        let places = runs.map(|run| {
            let along = |s: &(usize, Pt, C, bool, bool)| (s.2 - start).rem_euclid(long.max(1));
            let middle = (along(&run[0]) + along(&run[run.len() - 1])) / 2;
            let off = |s: &(usize, Pt, C, bool, bool)| (along(s) - middle).abs();
            let sharp = run.iter().filter(|s| s.3).map(|s| (turn(s.0), s)).filter(|s| s.0 > 0.6);
            // Of those that are as sharp the one at the back, and to the right
            let sharpest = sharp.max_by(|(a, s), (b, t)| {
                let as_sharp = (a - b).abs() < 0.1;
                if as_sharp {
                    (s.1.y, s.1.x).cmp(&(t.1.y, t.1.x))
                } else {
                    a.total_cmp(b)
                }
            });
            let best = sharpest.map_or_else(|| run.iter().min_by_key(|s| off(s)).unwrap(), |s| s.1);
            (best.0, best.1)
        });
        places.max_by_key(|p| (p.1.y, p.1.x))
    }
    fn spot(&self, p: Pt) -> Option<[f32; 2]> {
        let mut best: (C, Option<[f32; 2]>) = (NEAR * NEAR, None);
        self.ends.near(p, NEAR, |q, on| {
            let d = dist2(p, q);
            if d < best.0 {
                best = (d, Some(on));
            }
            true
        });
        if best.1.is_some() {
            return best.1;
        }
        // Whole microns, rounded down
        let long = |v: V| (v.len2() as f64).sqrt() as C as f64;
        let mut best = (f64::MAX, None);
        for l in &self.lines {
            let d = sub(l.b, l.a);
            let len = long(d);
            if len < 0.001 {
                continue;
            }
            let along = sub(p, l.a).dot(d) as f64 / len;
            let (t, far) = if along > len {
                (1.0, long(sub(p, l.b)))
            } else if along < 0.0 {
                (0.0, long(sub(p, l.a)))
            } else {
                let t = along / len;
                (t, long(sub(p, lerp_pt(l.a, l.b, t))))
            };
            if far < best.0 {
                let mix = |k: usize| lerp32(l.on_a[k], l.on_b[k], t as f32);
                best = (far, Some([mix(0), mix(1)]));
            }
        }
        best.1
    }
    /// `TextureScoringCriterion`: how good a place for a seam this is
    pub fn seam(&self, p: Pt) -> f64 {
        match self.spot(p).and_then(|on| self.paint.value(on, "seam")) {
            Some(1) => 1.0,
            Some(2) => 0.0,
            _ => 0.5,
        }
    }
}

/// `std::lerp` in single precision
fn lerp32(a: f32, b: f32, t: f32) -> f32 {
    if (a <= 0.0 && b >= 0.0) || (a >= 0.0 && b <= 0.0) {
        return t * b + (1.0 - t) * a;
    }
    if t == 1.0 {
        return b;
    }
    let x = a + t * (b - a);
    if (t > 1.0) == (b > a) {
        if b < x {
            x
        } else {
            b
        }
    } else if b > x {
        x
    } else {
        b
    }
}

type Q = [C; 3];
fn minus(a: Q, b: Q) -> Q {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
/// Whole numbers that may run over, as those of the original do
fn dot(a: Q, b: Q) -> C {
    a.iter().zip(b).fold(0, |s: C, (a, b)| s.wrapping_add(a.wrapping_mul(b)))
}
fn point(p: &Point3) -> Q {
    [p.x as C, p.y as C, p.z as C]
}

/// Which cells are what: `VoxelGrid`. Kept in blocks of cells that lie together.
struct Cells {
    origin: [f64; 3],
    size: [f64; 3],
    count: Q,
    blocks: FxMap<u64, Box<[u8; BLOCK]>>,
}
/// Cells of a block, sixteen in a row
const BLOCK: usize = 4096;
const NOTHING: u8 = 255;
type Cell = [u16; 3];

fn key(c: Cell) -> (u64, usize) {
    let [x, y, z] = c.map(|c| c as u64);
    (x >> 4 | y >> 4 << 16 | z >> 4 << 32, (x & 15 | (y & 15) << 4 | (z & 15) << 8) as usize)
}

impl Cells {
    fn new(low: Q, high: Q, most: C) -> Cells {
        let span: Q = minus(high, low);
        let count = span.map(|s| (s as f64 / most as f64) as C + 1);
        let size = std::array::from_fn(|k| span[k] as f64 / count[k] as f64);
        Cells { origin: low.map(|c| c as f64), size, count, blocks: FxMap::default() }
    }
    fn local(&self, v: f64, k: usize) -> u16 {
        ((v - self.origin[k]) / self.size[k]) as i64 as u16
    }
    /// Where a cell begins
    fn edge(&self, c: C, k: usize) -> f64 {
        c as u16 as f64 * self.size[k] + self.origin[k] + 0.0
    }
    fn middle(&self, c: Cell) -> [f64; 3] {
        std::array::from_fn(|k| c[k] as f64 * self.size[k] + self.origin[k] + self.size[k] / 2.0)
    }
    fn get(&self, c: Cell) -> u8 {
        let (b, i) = key(c);
        self.blocks.get(&b).map_or(NOTHING, |b| b[i])
    }
    fn set(&mut self, c: Cell, v: u8) {
        let (b, i) = key(c);
        self.blocks.entry(b).or_insert_with(|| Box::new([NOTHING; BLOCK]))[i] = v;
    }
    /// All that are something
    fn all(&self) -> Vec<(Cell, u8)> {
        let one = |(&b, all): (&u64, &[u8; BLOCK])| {
            let at = move |i: usize| {
                let of = |shift: u32, low: usize| ((b >> shift & 0xffff) as usize * 16 + low) as u16;
                [of(0, i & 15), of(16, i >> 4 & 15), of(32, i >> 8)]
            };
            let some: Vec<_> = (0..BLOCK).filter(|&i| all[i] != NOTHING).map(|i| (at(i), all[i])).collect();
            some
        };
        let mut out: Vec<(Cell, u8)> = self
            .blocks
            .iter()
            .map(|(b, all)| (b, &**all))
            .collect::<Vec<_>>()
            .into_par_iter()
            .flat_map_iter(one)
            .collect();
        out.par_sort_unstable_by_key(|(c, _)| [c[2], c[1], c[0]]);
        out
    }
    /// `getVoxelsAround`
    fn around(&self, c: Cell, mut f: impl FnMut(Cell)) {
        let on = |k: usize| {
            let c = c[k] as C;
            (c - 1).max(0)..=(c + 1).min(self.count[k] - 1)
        };
        for x in on(0) {
            for y in on(1) {
                for z in on(2) {
                    let q = [x as u16, y as u16, z as u16];
                    if q != c {
                        f(q);
                    }
                }
            }
        }
    }

    /// `getTraversedVoxels`: the cells that a triangle goes through
    fn through(&self, t: [Q; 3], mut f: impl FnMut(Cell)) {
        let range = |s: &[Side], k: usize| {
            let all = s.iter().map(|s| s.0[k]);
            (self.local(all.clone().min().unwrap() as f64, k), self.local(all.max().unwrap() as f64, k))
        };
        let layer = |c: u16, k: usize| (self.edge(c as C, k) as C, self.edge(c as C + 1, k) as C);
        let whole = [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
        let (from, to) = range(&whole, 0);
        for x in from..=to {
            let Some(a) = crop(&whole, 0, layer(x, 0)) else { continue };
            let (from, to) = range(&a, 1);
            for y in from..=to {
                let Some(b) = crop(&a, 1, layer(y, 1)) else { continue };
                let (from, to) = range(&b, 2);
                for z in from..=to {
                    if crop(&b, 2, layer(z, 2)).is_some() {
                        f([x, y, z]);
                    }
                }
            }
        }
    }
}

/// `Segment3LL`
type Side = (Q, Q);

/// `PlanarPolygon3LL::intersectionWithLayer`: what of a flat outline is between two heights, along axis `k`
fn crop(sides: &[Side], k: usize, (low, high): (C, C)) -> Option<smallvec::SmallVec<[Side; 12]>> {
    let mut out: smallvec::SmallVec<[Side; 12]> = Default::default();
    let far = |a: Q, b: Q| dot(minus(a, b), minus(a, b));
    let join = |out: &mut smallvec::SmallVec<[Side; 12]>, to: Q| {
        let last = out.last_mut().unwrap();
        if far(last.1, to) > 25 {
            let from = last.1;
            out.push((from, to));
        } else {
            last.1 = to;
        }
    };
    for &(a, b) in sides {
        let where_is = |p: Q| if p[k] < low { -1 } else { (p[k] > high) as i32 };
        let (from, to) = (where_is(a), where_is(b));
        let next = if from == to {
            if from != 0 {
                continue;
            }
            (a, b)
        } else {
            let at = |side: i32, p: Q| {
                if side == 0 {
                    return p;
                }
                let c = if side < 0 { low } else { high };
                let d = minus(b, a);
                let f = (c - a[k]) as f64 / d[k] as f64;
                let mut q: Q = std::array::from_fn(|i| near(a[i] as f64 + f * d[i] as f64));
                q[k] = c;
                q
            };
            let s = (at(from, a), at(to, b));
            if far(s.1, s.0) < 25 {
                continue;
            }
            s
        };
        if !out.is_empty() {
            join(&mut out, next.0);
        }
        out.push(next);
    }
    if out.len() < 2 {
        return None;
    }
    let first = out[0].0;
    join(&mut out, first);
    Some(out)
}

/// `makeVoxelGridFromTexture`: writes down what is painted on the cells of the surface, and says what there was.
fn look(cells: &mut Cells, m: &Mesh, paint: &Paint, what: &str, usual: u8, allowed: &dyn Fn(u32) -> bool) -> Vec<u8> {
    let grid = &*cells;
    let one = |(f, on): (&[u32; 3], &[[f32; 2]; 3])| {
        let t = f.map(|i| point(&m.v[i as usize]));
        let mut out: Vec<(Cell, u32)> = vec![];
        let (v0, v1) = (minus(t[1], t[0]), minus(t[2], t[0]));
        let (d00, d01, d11) = (dot(v0, v0), dot(v0, v1), dot(v1, v1));
        let less = |a: C, b: C, c: C, d: C| a.wrapping_mul(b).wrapping_sub(c.wrapping_mul(d));
        let whole = less(d00, d11, d01, d01);
        if whole == 0 {
            return out;
        }
        grid.through(t, |c| {
            // `getBarycentricCoordinates`. Triangles of more than about 5 cm are too much for its numbers.
            let p = minus(grid.middle(c).map(near), t[0]);
            let (d20, d21) = (dot(p, v0), dot(p, v1));
            let v = less(d11, d20, d01, d21) as f64 / whole as f64;
            let w = less(d00, d21, d01, d20) as f64 / whole as f64;
            let u = 1.0 - v - w;
            if u < 0.0 || v < 0.0 || w < 0.0 {
                return;
            }
            let at = |k: usize| (on[0][k] as f64 * u + on[1][k] as f64 * v + on[2][k] as f64 * w) as f32;
            out.push((c, paint.value([at(0), at(1)], what).unwrap_or(u32::MAX)));
        });
        out
    };
    let all: Vec<(Cell, u32)> = m.f.par_iter().zip(&m.on).flat_map_iter(one).collect();
    let mut found = [false; 256];
    for (c, v) in all {
        let v = if v != u32::MAX && allowed(v) { v as u8 } else { usual };
        found[v as usize] = true;
        cells.set(c, v.min(cells.get(c)));
    }
    (0..=255).filter(|&v| found[v as usize]).collect()
}

/// `SpatialLookup`: finds the closest painted cell
struct Closest<'a> {
    grid: &'a Cells,
    boxes: FxMap<(C, C, C), Vec<(Cell, u8)>>,
}
const BOX: C = 6;

impl<'a> Closest<'a> {
    fn new(grid: &'a Cells, all: &[(Cell, u8)]) -> Closest<'a> {
        let mut boxes: FxMap<(C, C, C), Vec<(Cell, u8)>> = FxMap::default();
        for &(c, v) in all {
            boxes.entry((c[0] as C / BOX, c[1] as C / BOX, c[2] as C / BOX)).or_default().push((c, v));
        }
        Closest { grid, boxes }
    }
    /// How far it is, squared, and what it is, if there is any within `far`. Of several as close as that the lowest;
    /// which one the original takes depends on how its threads take turns.
    fn find(&self, c: Cell, far: f64) -> Option<(f64, u8)> {
        let p = self.grid.middle(c);
        let least = self.grid.size.iter().copied().fold(f64::MAX, f64::min);
        let [x, y, z] = c.map(|c| c as C / BOX);
        let mut near: Vec<(f64, [u16; 3], u8)> = vec![];
        let mut best = f64::MAX;
        for r in 0.. {
            // Boxes further out are at least this far away.
            let away = ((r - 1) * BOX + 1).max(0) as f64 * least;
            if away > far + 1.0 || away * away > best + 1.0 {
                break;
            }
            for i in -r..=r {
                for j in -r..=r {
                    let step = if i.abs() == r || j.abs() == r { 1 } else { 2 * r.max(1) };
                    for k in (-r..=r).step_by(step as usize) {
                        for &(q, v) in self.boxes.get(&(x + i, y + j, z + k)).into_iter().flatten() {
                            let m = self.grid.middle(q);
                            let d = [m[0] - p[0], m[1] - p[1], m[2] - p[2]];
                            let d = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
                            if d <= best + 1.0 {
                                best = best.min(d);
                                near.push((d, [q[2], q[1], q[0]], v));
                            }
                        }
                    }
                }
            }
        }
        near.into_iter().filter(|n| n.0 <= best + 1.0).min_by_key(|n| n.1).map(|n| (best, n.2))
    }
}

/// `sliceMesh`: the model at the height of each cell, and a bit around it
fn rough(m: &Mesh, c: &Cfg, grid: &Cells) -> Vec<Shape> {
    let thick = grid.size[2] as C;
    let below = grid.local((m.min.z as C).max(0) as f64, 2) as C;
    let n = (grid.local(m.max.z as f64, 2) as C - below + 1).max(0) as usize;
    let more = format!("{:.6}", grid.size[0].max(grid.size[1]) * 2.0 / 1000.0);
    let more = micron(more.parse().unwrap_or(0.0));
    let s = slicer::Settings {
        xy_offset: more,
        xy_offset_0: more,
        hole_offset: 0,
        hole_offset_max_diameter: 0,
        ..slicer::Settings::new(c, thick, thick, Tolerance::Inclusive)
    };
    let cuts = slicer::slice(m, n, 0, &s).0;
    (0..grid.count[2])
        .into_par_iter()
        .map(|z| {
            let around = (z - 2..=z + 2).filter_map(|k| cuts.get(usize::try_from(k - below).ok()?));
            around.fold(Shape::new(), |a, b| a.union(b))
        })
        .collect()
}

/// `makeMaterialModifierMeshes`: what of a model is to be printed by other nozzles than its own, by nozzle
fn materials(m: &Mesh, c: &Cfg, paint: &Paint, nozzles: usize) -> BTreeMap<u8, Mesh> {
    let own = c.by.own as u8;
    let (fine, depth) = (c.multi_material_paint_resolution.max(1), c.multi_material_paint_depth);
    let (low, high) = (point(&m.min).map(|c| c - 8 * fine), point(&m.max).map(|c| c + 8 * fine));
    let mut cells = Cells::new(low, high, fine);
    let found = look(&mut cells, m, paint, "extruder", own, &|v| (v as usize) < nozzles);
    if found.iter().all(|&v| v == own) {
        return Default::default();
    }
    let surface = cells.all();
    let shapes = rough(m, c, &cells);
    let deep = (depth * depth) as f64;
    // Only the outline is copied, for the closest cells to be found while others are written.
    let frame = Cells { blocks: FxMap::default(), ..cells };
    let closest = Closest::new(&frame, &surface);
    let mut cells = Cells { origin: frame.origin, size: frame.size, count: frame.count, blocks: cells.blocks };
    let mut now: Vec<Cell> = surface.iter().filter(|s| s.1 != own).map(|s| s.0).collect();
    // `propagateVoxels`: from cell to cell inwards, as long as there is more than one kind around
    while !now.is_empty() {
        let next = beyond(&cells, &now);
        let values: Vec<u8> = next
            .par_iter()
            .map(|&q| {
                let p = cells.middle(q);
                if !shapes[q[2] as usize].inside_or(pt(p[0] as C, p[1] as C), true) {
                    return own;
                }
                closest.find(q, depth as f64).filter(|f| f.0 <= deep).map_or(own, |f| f.1)
            })
            .collect();
        next.iter().zip(&values).for_each(|(&q, &v)| cells.set(q, v));
        now = next
            .into_par_iter()
            .zip(values)
            .filter(|&(q, v)| {
                let mut mixed = false;
                cells.around(q, |o| mixed |= !matches!(cells.get(o), NOTHING) && cells.get(o) != v);
                mixed
            })
            .map(|q| q.0)
            .collect();
    }
    solids(&cells, own, true)
}

/// `findVoxelsToEvaluate`: the cells next to these that are nothing yet
fn beyond(cells: &Cells, now: &[Cell]) -> Vec<Cell> {
    let mut next: Vec<Cell> = now
        .par_chunks(1024)
        .flat_map_iter(|c| {
            let mut out = vec![];
            c.iter().for_each(|&q| cells.around(q, |o| out.extend((cells.get(o) == NOTHING).then_some(o))));
            out.sort_unstable();
            out.dedup();
            out
        })
        .collect();
    next.par_sort_unstable();
    next.dedup();
    next
}

/// `makeSupportModifierMeshes`: where supports are wanted, 1, and where not, 2
fn supports(m: &Mesh, c: &Cfg, paint: &Paint) -> BTreeMap<u8, Mesh> {
    let fine = c.support_paint_resolution.max(1);
    let (low, high) = (point(&m.min).map(|c| c - 2 * fine), point(&m.max).map(|c| c + 2 * fine));
    let mut cells = Cells::new(low, high, fine);
    let found = look(&mut cells, m, paint, "support", 0, &|v| v == 1 || v == 2);
    if found.iter().all(|&v| v == 0) {
        return Default::default();
    }
    let surface = cells.all();
    let now: Vec<Cell> = surface.iter().filter(|s| s.1 != 0).map(|s| s.0).collect();
    let next = beyond(&cells, &now);
    let far = cells.size.iter().sum::<f64>() * 2.0;
    let closest = Closest::new(&cells, &surface);
    let values: Vec<u8> = next.par_iter().map(|&q| closest.find(q, far).map_or(0, |f| f.1)).collect();
    next.into_iter().zip(values).filter(|v| v.1 != 0).for_each(|(q, v)| cells.set(q, v));
    solids(&cells, 0, false)
}

/// `makeMeshesFromVoxelsGrid`: a body around the cells of each kind but `none`. `hollow`: only where kinds meet
fn solids(cells: &Cells, none: u8, hollow: bool) -> BTreeMap<u8, Mesh> {
    // Marching squares, for each height
    let mut starts: Vec<Cell> = cells
        .all()
        .into_par_iter()
        .filter(|c| c.1 != none)
        .flat_map_iter(|([x, y, z], _)| {
            let left = |c: u16| c.checked_sub(1);
            let all = [Some((x, y)), left(x).map(|x| (x, y)), left(y).map(|y| (x, y)), left(x).zip(left(y))];
            all.into_iter().flatten().map(move |(x, y)| [z, y, x])
        })
        .collect();
    starts.par_sort_unstable();
    starts.dedup();
    let (hx, hy) = (cells.size[0] / 2.0, cells.size[1] / 2.0);
    let (w, h) = (hx as C, hy as C);
    let (left, right, front, back) = ((-w, 0), (w, 0), (0, -h), (0, h));
    type Line = ((C, C), (C, C));
    let segments: [&[Line]; 16] = [
        &[],
        &[(back, right)],
        &[(left, back)],
        &[(left, right)],
        &[(right, front)],
        &[(back, front)],
        &[(left, back), (right, front)],
        &[(left, front)],
        &[(front, left)],
        &[(front, left), (back, right)],
        &[(front, back)],
        &[(front, right)],
        &[(right, left)],
        &[(back, left)],
        &[(right, back)],
        &[],
    ];
    let mut contours: BTreeMap<(u8, u16), Vec<Poly>> = BTreeMap::new();
    for [z, y, x] in starts {
        // The one to the right and behind, behind, to the right, and this one
        let kinds = [(1, 1), (0, 1), (1, 0), (0, 0)].map(|(i, j)| {
            let on = |a: u16, by: u16| a.checked_add(by);
            on(x, i).zip(on(y, j)).map_or(NOTHING, |(x, y)| cells.get([x, y, z]))
        });
        let mut all: smallvec::SmallVec<[u8; 5]> = Default::default();
        for k in kinds {
            let k = match k {
                NOTHING if hollow => continue,
                NOTHING => none,
                k => k,
            };
            if !all.contains(&k) {
                all.push(k);
            }
        }
        if all.len() < 2 {
            continue;
        }
        let m = cells.middle([x, y, z]);
        let (mx, my) = ((m[0] + hx) as C, (m[1] + hy) as C);
        for v in all.into_iter().filter(|&v| v != none) {
            let k: usize = kinds.iter().enumerate().map(|(i, &k)| ((k == v) as usize) << i).sum();
            let lines = segments[k].iter().map(|(a, b)| vec![pt(mx + a.0, my + a.1), pt(mx + b.0, my + b.1)]);
            contours.entry((v, z)).or_default().extend(lines);
        }
    }
    let least = cells.size.iter().copied().fold(f64::MAX, f64::min) / 2.0;
    let simple = Simplify { resolution: least as C, deviation: (least / 2.0) as C, area_deviation: C::MAX };
    let shapes: Vec<((u8, u16), Shape)> = contours
        .into_par_iter()
        .map(|(at, lines)| (at, Shape(stitch_lines(&lines, 100, 10).1).simplify(&simple).offset(5)))
        .collect();
    let mut corners: BTreeMap<u8, Vec<Q>> = BTreeMap::new();
    for ((v, z), s) in shapes {
        let [low, high] = [z as C, z as C + 1].map(|z| cells.edge(z, 2) as C);
        let out = corners.entry(v).or_default();
        for p in s.iter() {
            for (i, a) in p.iter().enumerate() {
                let b = p[(i + 1) % p.len()];
                let at = |p: &Pt, z: C| [p.x as C, p.y as C, z];
                out.extend([at(a, low), at(&b, low), at(&b, high), at(&b, high), at(a, high), at(a, low)]);
            }
        }
    }
    corners.into_iter().filter(|c| !c.1.is_empty()).map(|(v, c)| (v, Mesh::loose(c.into_iter()))).collect()
}

/// `makePaintingModifierMeshes`: the bodies that a painted model needs, and what each is to be: `material`, by the
/// number of its nozzle, or `support`, 1 for wanted and 2 for unwanted
pub fn bodies(m: &Mesh, c: &Cfg, paint: &Paint, nozzles: usize) -> (BTreeMap<u8, Mesh>, BTreeMap<u8, Mesh>) {
    let other = paint.has("extruder") && paint.at.len() >= 3;
    let held = paint.has("support") && paint.at.len() >= 3;
    let material = if other { materials(m, c, paint, nozzles) } else { Default::default() };
    (material, if held { supports(m, c, paint) } else { Default::default() })
}

/// `project2D` for the picture: where the ends of a cut through a triangle lie on it
pub fn seen(p: [&Point3; 3], on: [[f32; 2]; 3], a: Pt, b: Pt, z: i32) -> Option<Seen> {
    let q = p.map(point);
    let (v0, v1) = (minus(q[1], q[0]), minus(q[2], q[0]));
    let [d00, d01, d11] = [(v0, v0), (v0, v1), (v1, v1)].map(|(a, b)| dot(a, b) as f64);
    let whole = d00 * d11 - d01 * d01;
    if whole.abs() < 0.000001 {
        return None;
    }
    let at = |e: Pt| {
        let v2 = minus([e.x as C, e.y as C, z as C], q[0]);
        let (d20, d21) = (dot(v2, v0) as f64, dot(v2, v1) as f64);
        let v = (d11 * d20 - d01 * d21) / whole;
        let w = (d00 * d21 - d01 * d20) / whole;
        let u = 1.0 - v - w;
        [0, 1].map(|k| (u * on[0][k] as f64 + v * on[1][k] as f64 + w * on[2][k] as f64) as f32)
    };
    Some(Seen { a, b, on_a: at(a), on_b: at(b) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seam_goes_where_it_is_painted() {
        // A square of 20 mm: each side has a row of the picture for itself.
        let ring = [pt(0, 0), pt(20000, 0), pt(20000, 20000), pt(0, 20000)];
        let wall: Vec<Pt> = [(200, 200), (19800, 200), (19800, 19800), (200, 19800)].map(|(x, y)| pt(x, y)).to_vec();
        let sight = |seams: bool, painted: &dyn Fn(usize, usize) -> bool| {
            let data = (0..400).map(|k| painted(k / 100, k % 100) as u8).collect();
            let fields = vec![("seam".to_string(), 0, 1)];
            let paint = Paint { width: 100, height: 4, bytes: 1, data, fields, ..Default::default() };
            let on = |k: usize, x: f32| [x, (k as f32 + 0.5) / 4.0];
            let lines = (0..4).map(|k| Seen { a: ring[k], b: ring[(k + 1) % 4], on_a: on(k, 0.0), on_b: on(k, 1.0) });
            Sight::new(Arc::new(paint), lines.collect(), seams)
        };
        // In the middle of a side, where there is no corner
        let strip = |side: usize, along: usize| side == 3 && (40..60).contains(&along);
        let (i, p) = sight(true, &strip).wanted(&wall, 0).unwrap();
        assert!(i == 3 && p.x == 200 && (p.y - 10000).abs() < 300, "{i} {p:?}");
        assert_eq!(sight(false, &strip).wanted(&wall, 0), None);
        // A whole side has its corners: the one at the back
        assert_eq!(sight(true, &|side, _| side == 3).wanted(&wall, 0), Some((3, wall[3])));
        assert_eq!(sight(true, &|_, _| true).wanted(&wall, 0), None);
        assert_eq!(sight(true, &|_, _| false).wanted(&wall, 0), None);
    }
}
