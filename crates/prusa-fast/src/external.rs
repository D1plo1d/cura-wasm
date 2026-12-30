//! Tops, bottoms and bridges grow into what is around them, and bridges get their direction: PrusaSlicer's
//! `LayerRegion::process_external_surfaces`, with `detect_bridging_direction` and `compute_principal_components`.

use crate::clipper::{Fill, Kind, Op, Pt};
use crate::grow::{sort_by, Bounds, Grown, Seed, Steps};
use crate::inside::{More, Surfaces, PLAIN};
use crate::math::atan2;
use crate::memo::{self, Maker};
use crate::ops::Islands;
use crate::par;
use crate::surfaces::{kind, with};
use crate::walls::{Shape, Tools};
use std::f64::consts::PI;

/// How wide the lines of a region are, in nanometres
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Lines {
    pub outer_width: i32,
    pub outer_spacing: i32,
    pub inner_spacing: i32,
    pub solid_spacing: i32,
    pub walls: i32,
    /// The direction of bridges in degrees, if they do not find it themselves
    pub angle: f64,
}

struct Zone {
    islands: Islands,
    steps: Steps,
}

pub fn external(all: &mut [Surfaces], lines: &[Lines]) {
    par::change(all, |k, s| {
        let l = &lines[k];
        let key = || {
            let mut k = Maker::new(5);
            k.islands(&s.islands);
            s.kinds.iter().for_each(|v| k.word(*v as u64));
            s.more.iter().for_each(|m| k.word(m.thickness.to_bits()));
            for v in [l.outer_width, l.outer_spacing, l.inner_spacing, l.solid_spacing, l.walls] {
                k.word(v as u64);
            }
            k.word(l.angle.to_bits());
            k.done()
        };
        let made = memo::known(key, Surfaces::bytes, || with(|t| grow(t, s, l)));
        *s = Surfaces::clone(&made);
    });
}

fn grow(t: &mut Tools, s: &Surfaces, l: &Lines) -> Surfaces {
    // `SCALED_EPSILON`
    let nothing = (0.0001 / 0.000001) as f32;
    let (mut shell, mut least) = (nothing, nothing);
    if l.walls > 0 {
        shell = 0.5 * l.outer_width as f32 + l.outer_spacing as f32;
        shell += l.inner_spacing.wrapping_mul(l.walls - 1) as f32;
        least = l.inner_spacing as f32;
    }
    let into_solid = Steps::new((shell as f64 * 2f64.sqrt()) as f32);
    let into_sparse = Steps::new(least);
    let closing = 0.55 * 0.65 * 1.05 * l.solid_spacing as f32;
    let mut thickness = PLAIN.thickness;
    let mut zone = |t: &mut Tools, kind: u8, steps: Steps| {
        if let Some(k) = s.kinds.iter().rposition(|k| *k == kind) {
            thickness = s.more[k].thickness;
        }
        Zone { islands: t.union_ex(&s.of(&[kind]), Fill::NonZero), steps }
    };
    let mut zones = vec![
        zone(t, kind::INTERNAL_SOLID, into_solid),
        zone(t, kind::INTERNAL, into_sparse),
        zone(t, kind::TOP, into_solid),
    ];
    let islands = |kind: u8| s.some(|k, _| k == kind).islands;
    let of = islands(kind::BOTTOM_BRIDGE);
    let bridges = if l.angle > 0.0 {
        let angle = PI * l.angle / 180.0;
        let grown = merge(t, &of, &mut zones, closing);
        let mut out = Surfaces::default();
        out.add(&grown, kind::BOTTOM_BRIDGE, More { bridge_angle: angle, ..PLAIN });
        out
    } else {
        bridges(t, &of, &mut zones, closing)
    };
    let tops = zones.pop().map(|z| z.islands).unwrap_or_default();
    let bottoms = merge(t, &islands(kind::BOTTOM), &mut zones, closing);
    let tops = merge(t, &tops, &mut zones, closing);
    let mut out = Surfaces::default();
    for (z, kind) in zones.iter().zip([kind::INTERNAL_SOLID, kind::INTERNAL]) {
        out.add(&z.islands, kind, More { thickness, ..PLAIN });
    }
    out.append(&bridges);
    out.add(&bottoms, kind::BOTTOM, PLAIN);
    out.add(&tops, kind::TOP, PLAIN);
    out
}

fn cut_out(t: &mut Tools, zones: &mut [Zone], used: &[bool], by: &Shape) {
    for (z, _) in zones.iter_mut().zip(used).filter(|z| *z.1) {
        z.islands = t.cut_ex(Op::Difference, &z.islands.shape, by, Fill::NonZero);
    }
}

/// `expand_merge_surfaces`
fn merge(t: &mut Tools, src: &Islands, zones: &mut [Zone], closing: f32) -> Islands {
    if src.is_empty() {
        return Islands::default();
    }
    let mut all = vec![];
    let mut used = vec![];
    for z in zones.iter() {
        let seeds = t.seeds(src, &z.islands, &z.steps);
        let some = t.waves(&seeds, &z.islands, &z.steps);
        used.push(!some.is_empty());
        all.extend(some);
    }
    let grown = t.merge_waves(src, all);
    let grown = t.offset2_ex(&grown, closing, -closing);
    cut_out(t, zones, &used, &grown.shape);
    grown
}

/// `expand_bridges_detect_orientations`
fn bridges(t: &mut Tools, src: &Islands, zones: &mut [Zone], closing: f32) -> Surfaces {
    if src.is_empty() {
        return Surfaces::default();
    }
    let mut grown: Vec<Grown<Islands>> = vec![];
    let mut used = vec![];
    let mut before = 0;
    for z in zones.iter() {
        let seeds: Vec<Seed> = t.seeds(src, &z.islands, &z.steps);
        let mut some = t.waves_ex(&seeds, &z.islands, &z.steps);
        used.push(!some.is_empty());
        some.iter_mut().for_each(|g| g.boundary += before);
        grown.append(&mut some);
        before += z.islands.each().count() as u32;
    }
    let mut groups = groups(t, src, &grown);
    sort_by(&mut grown, |g| (g.src, g.boundary));
    let out = merge_bridges(t, src, &mut groups, &grown, closing);
    cut_out(t, zones, &used, &out.islands.shape);
    out
}

/// `group_id`
fn group(groups: &mut [usize], mut i: usize) -> usize {
    while groups[i] != i {
        i = groups[i];
    }
    i
}
/// `get_grouped_bridges`: those that overlap where they are anchored belong together.
fn groups(t: &mut Tools, src: &Islands, grown: &[Grown<Islands>]) -> Vec<usize> {
    let mut out: Vec<usize> = (0..src.each().count()).collect();
    for some in grown.chunk_by(|a, b| a.boundary == b.boundary) {
        let bounds: Vec<Bounds> = some.iter().map(|g| Bounds::of(g.what.shape.get(0))).collect();
        for (i, a) in some.iter().enumerate() {
            for (j, b) in some.iter().enumerate().skip(i + 1) {
                if a.src == b.src || !bounds[i].overlap(&bounds[j]) {
                    continue;
                }
                let outer = |g: &Grown<Islands>| g.what.some(0..1).shape;
                if !t.cut(Op::Intersection, &outer(a), &outer(b), Fill::NonZero).ends.is_empty() {
                    let (x, y) = (group(&mut out, a.src as usize), group(&mut out, b.src as usize));
                    out[x.max(y)] = x.min(y);
                }
            }
        }
    }
    out
}
fn merge_bridges(
    t: &mut Tools,
    src: &Islands,
    groups: &mut [usize],
    grown: &[Grown<Islands>],
    closing: f32,
) -> Surfaces {
    let islands: Vec<_> = src.each().collect();
    let mut out = Surfaces::default();
    for g in 0..islands.len() {
        if group(groups, g) != g {
            continue;
        }
        let (mut all, mut anchors) = (Shape::default(), Shape::default());
        for (i, r) in islands.iter().enumerate().skip(g) {
            if group(groups, i) != g {
                continue;
            }
            r.clone().for_each(|k| all.push(src.shape.get(k)));
            let from = grown.partition_point(|g| (g.src as usize) < i);
            for g in grown[from..].iter().take_while(|g| g.src as usize == i) {
                g.what.shape.iter().for_each(|p| anchors.push(p));
            }
        }
        anchors.iter().for_each(|p| all.push(p));
        // `closing_ex`
        let wide = t.offset(&all, closing);
        let merged = t.shrink_ex(&wide, -closing);
        let held = t.offset(&anchors, (0.0001f64 / 0.000001) as f32);
        for r in merged.each() {
            let one = merged.some(r);
            let (d, _) = direction(t, &one.shape, &held);
            out.add(&one, kind::BOTTOM_BRIDGE, More { bridge_angle: PI + atan2(d.1, d.0), ..PLAIN });
        }
    }
    out
}

/// `detect_bridging_direction`: the one in which the fewest lines end over air, and how much of the edge that is. `held`: where
/// they may end
pub fn direction(t: &mut Tools, area: &Shape, held: &Shape) -> ((f64, f64), f64) {
    // The edges that nothing holds: `diff_pl`
    t.clipper.clear();
    for p in area.iter() {
        let closed: Vec<Pt> = p.iter().chain(&p[..1]).copied().collect();
        t.clipper.add_path(&closed, Kind::Subject, false);
    }
    for p in held.iter() {
        t.clipper.add_path(p, Kind::Clip, true);
    }
    t.clipper.execute_tree(Op::Difference, Fill::NonZero, Fill::NonZero, &mut t.out);
    let edges = t.out.iter().flat_map(|(_, p)| p.windows(2));
    let edges: Vec<(f64, f64)> =
        edges.map(|w| (w[1].x.wrapping_sub(w[0].x) as f64, w[1].y.wrapping_sub(w[0].y) as f64)).collect();
    if edges.is_empty() {
        let d = narrow(area);
        let d = if d == (0.0, 0.0) {
            (1.0, 0.0)
        } else {
            let z = d.0 * d.0 + d.1 * d.1;
            let l = if z > 0.0 { z.sqrt() } else { 1.0 };
            ((d.0 / l) as f64, (d.1 / l) as f64)
        };
        return (d, 0.0);
    }
    let mut angles: Vec<u64> = vec![];
    let mut normals = vec![];
    for &(x, y) in &edges {
        let (x, y) = (y, 0.0 - x);
        let z = x * x + y * y;
        let n = if z > 0.0 { (x / z.sqrt(), y / z.sqrt()) } else { (x, y) };
        let angle = (atan2(n.1, n.0) * 1000.0).ceil();
        // Zero is the same with either sign.
        let bits = (angle + 0.0).to_bits();
        if !angles.contains(&bits) {
            angles.push(bits);
            normals.push(n);
        }
    }
    let (mut best, mut least) = ((1.0, 1.0), f64::MAX);
    for k in order(&angles) {
        let n = normals[k];
        let cost = edges.iter().fold(0.0, |sum, e| sum + (e.0 * n.0 + e.1 * n.1).abs());
        if cost < least {
            (best, least) = ((n.1, -n.0), cost);
        }
    }
    (best, least)
}

/// The order in which one goes through GCC's `std::unordered_map` with these numbers as keys, put in one after the other.
/// Of several directions that are as good, the first one counts.
fn order(keys: &[u64]) -> Vec<usize> {
    const SIZES: [u64; 10] = [13, 29, 59, 127, 257, 541, 1109, 2357, 5087, 10273];
    const MUL: u64 = 0xc6a4a7935bd1e995;
    let mix = |v: u64| v ^ (v >> 47);
    let hash = |bits: u64| {
        if bits == 0 {
            return 0;
        }
        let h = (0xc70f6907 ^ 8u64.wrapping_mul(MUL)) ^ mix(bits.wrapping_mul(MUL)).wrapping_mul(MUL);
        mix(mix(h.wrapping_mul(MUL)).wrapping_mul(MUL))
    };
    let hashes: Vec<u64> = keys.iter().map(|k| hash(*k)).collect();
    // What is new goes to the front of its bucket, and a new bucket to the front of all.
    let put = |list: &mut Vec<usize>, new: usize, size: u64| {
        let bucket = hashes[new] % size;
        let at = list.iter().position(|&k| hashes[k] % size == bucket).unwrap_or(0);
        list.insert(at, new);
    };
    let mut list: Vec<usize> = vec![];
    let mut sizes = SIZES.iter();
    let mut size = 0;
    for new in 0..keys.len() {
        if new as u64 >= size {
            size = *sizes.next().unwrap_or(&u64::MAX);
            for k in std::mem::take(&mut list) {
                put(&mut list, k, size);
            }
        }
        put(&mut list, new, size);
    }
    list
}

/// The second of `compute_principal_components`: the direction in which a shape is narrowest
fn narrow(s: &Shape) -> (f32, f32) {
    let to = |p: Pt| [(p.x as f64 * 0.000001) as f32, (p.y as f64 * 0.000001) as f32];
    let (mut sum, mut first, mut second, mut both) = (0f32, [0f32; 2], [0f32; 2], 0f32);
    for p in s.iter() {
        let a = to(p[0]);
        for w in p[1..].windows(2) {
            let (b, c) = (to(w[0]), to(w[1]));
            let sign = if (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]) > 0.0 { 1f32 } else { -1.0 };
            let d = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs();
            sum += sign * (d * 0.5);
            for i in 0..2 {
                let (a, b, c) = (a[i], b[i], c[i]);
                first[i] += sign * (d * (a + b + c) / 6.0);
                second[i] += sign * (d * (a * a + b * b + b * c + c * c + a * (b + c)) / 12.0);
            }
            both += sign
                * (d * (1f32 / 24.0)
                    * (a[1] * (b[0] + c[0])
                        + a[0] * (2.0 * a[1] + b[1] + c[1])
                        + b[1] * c[0]
                        + b[0] * c[1]
                        + 2.0 * b[0] * b[1]
                        + 2.0 * c[0] * c[1]));
        }
    }
    if sum <= 0.0 {
        return (0.0, 0.0);
    }
    let mid = first.map(|v| v / sum);
    let v = [second[0] / sum - mid[0] * mid[0], second[1] / sum - mid[1] * mid[1]];
    let both = (both / sum - mid[0] * mid[1]) as f64;
    if both.abs() < 0.0001 {
        return if v[1] > v[0] { (v[0], 0.0) } else { (0.0, v[1]) };
    }
    let root = (((v[0] - v[1]) * (v[0] - v[1])) as f64 + 4.0 * both * both).sqrt();
    let long = (0.5 * ((v[0] + v[1]) as f64 + root)) as f32;
    let short = (0.5 * ((v[0] + v[1]) as f64 - root)) as f32;
    let along = |e: f32| (((e - v[1]) as f64 / both) as f32, 1.0);
    if long > short {
        along(short)
    } else {
        along(long)
    }
}
