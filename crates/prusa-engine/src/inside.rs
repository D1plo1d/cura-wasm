//! What is done to the inside of layers once their surfaces are known: solid layers under tops and over bottoms, sparse infill
//! for several layers at once, and what lies on bridges. PrusaSlicer's `discover_horizontal_shells`, `combine_infill` and
//! `separate_infill_above_bridges`.

use crate::clipper::{Fill, Op};
use crate::ops::{area, Islands};
use crate::surfaces::kind;
use crate::walls::{Shape, Tools};

/// What is known of a surface besides its kind
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(C)]
pub struct More {
    pub thickness: f64,
    pub bridge_angle: f64,
    pub layers: u16,
    pub extra_perimeters: u16,
}
pub const PLAIN: More = More { thickness: -1.0, bridge_angle: -1.0, layers: 1, extra_perimeters: 0 };

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Surfaces {
    pub islands: Islands,
    pub kinds: Vec<u8>,
    pub more: Vec<More>,
}
impl Surfaces {
    pub fn bytes(&self) -> usize {
        crate::memo::size_of_shape(&self.islands.shape) + self.kinds.len() * 25
    }
    pub fn append(&mut self, o: &Surfaces) {
        self.islands.append(&o.islands);
        self.kinds.extend(&o.kinds);
        self.more.extend(&o.more);
    }
    pub fn add(&mut self, s: &Islands, kind: u8, more: More) {
        self.islands.append(s);
        let n = s.each().count();
        self.kinds.extend(std::iter::repeat_n(kind, n));
        self.more.extend(std::iter::repeat_n(more, n));
    }
    pub fn some(&self, take: impl Fn(u8, &More) -> bool) -> Surfaces {
        let mut out = Surfaces::default();
        for (n, r) in self.islands.each().enumerate() {
            if take(self.kinds[n], &self.more[n]) {
                r.for_each(|i| out.islands.push(self.islands.shape.get(i), self.islands.hole[i]));
                out.kinds.push(self.kinds[n]);
                out.more.push(self.more[n]);
            }
        }
        out
    }
    /// The outlines of those of some kinds
    pub fn of(&self, kinds: &[u8]) -> Shape {
        self.some(|k, _| kinds.contains(&k)).islands.shape
    }
}
const EXTERNAL: [u8; 3] = [kind::TOP, kind::BOTTOM, kind::BOTTOM_BRIDGE];
const SAFETY: f32 = 10.0;

/// A layer as it matters here. Lengths but the heights are in nanometres.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Level {
    pub print_z: f64,
    pub bottom_z: f64,
    pub height: f64,
    /// Whether it is the very first on the bed
    pub first: i32,
    pub outer_width: f32,
    pub solid_width: f32,
    /// How far infill of several layers stays away from other infill, and how small it may be
    pub clearance: f32,
    pub least: f64,
}
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Horizontal {
    /// Every so many layers one is solid, or bridges if there is something below that is not. 0: none
    pub every: i32,
    pub every_kind: i32,
    /// `EnsureVerticalShellThickness::Disabled`: the shells have not been found yet
    pub shells: i32,
    pub top_layers: i32,
    pub bottom_layers: i32,
    pub hollow: i32,
    pub top_thickness: f64,
    pub bottom_thickness: f64,
}

fn join(a: &mut Shape, b: &Shape) {
    b.iter().for_each(|p| a.push(p));
}
fn solid(t: &mut Tools, op: Op, a: &Shape, b: &Shape) -> Shape {
    t.cut(op, a, b, Fill::NonZero)
}

/// `discover_horizontal_shells` for one region. `slices`: its surfaces as they were found, `all`: those to fill
pub fn horizontal(all: &mut [Surfaces], slices: &[Surfaces], levels: &[Level], s: &Horizontal) {
    let mut t = Tools::default();
    let count = all.len() as i64;
    for i in 0..all.len() {
        if s.every > 0 && i % s.every as usize == 0 {
            let inside = all[i].kinds.iter_mut().filter(|k| **k == kind::INTERNAL);
            inside.for_each(|k| *k = s.every_kind as u8);
        }
        if s.shells == 0 {
            continue;
        }
        for kind in EXTERNAL {
            let up = kind == kind::TOP;
            let most = if up { s.top_layers } else { s.bottom_layers } as i64;
            if most == 0 {
                continue;
            }
            let mut above = slices[i].of(&[kind]);
            join(&mut above, &all[i].of(&[kind]));
            if above.ends.is_empty() {
                continue;
            }
            let (z, bottom, i) = (levels[i].print_z, levels[i].bottom_z, i as i64);
            let mut n = if up { i - 1 } else { i + 1 };
            while (0..count).contains(&n) {
                let there = levels[n as usize];
                let near = if up {
                    i - n < most || z - there.print_z < s.top_thickness - 1e-4
                } else {
                    n - i < most || there.bottom_z - bottom < s.bottom_thickness - 1e-4
                };
                if !near || !project(&mut t, &mut above, &mut all[n as usize], &there, &levels[i as usize], s) {
                    break;
                }
                n += if up { -1 } else { 1 };
            }
        }
    }
}
/// Makes solid what is under or over something in another layer. Says whether there was anything.
fn project(t: &mut Tools, above: &mut Shape, to: &mut Surfaces, there: &Level, here: &Level, s: &Horizontal) -> bool {
    let clip = t.each_offset(&to.of(&[kind::INTERNAL, kind::INTERNAL_SOLID]), SAFETY, true);
    let mut new = solid(t, Op::Intersection, above, &clip);
    if new.ends.is_empty() {
        return false;
    }
    let narrow = |t: &mut Tools, new: &Shape, margin: f32| {
        t.far = true;
        let less = t.offset(new, -margin);
        let open = t.offset(&less, margin + SAFETY);
        t.far = false;
        solid(t, Op::Difference, new, &open)
    };
    // What is as narrow as the walls would only be in their way.
    let gone = narrow(t, &new, there.outer_width * if s.hollow != 0 { 1.0 } else { 0.5 });
    if !gone.ends.is_empty() {
        new = solid(t, Op::Difference, &new, &gone);
        *above = new.clone();
    }
    // What is narrow otherwise has to grow, as far as there is room inside.
    let margin = here.solid_width;
    let thin = narrow(t, &new, margin);
    if !thin.ends.is_empty() {
        let room = to.some(|k, _| !EXTERNAL.contains(&k) && k != kind::INTERNAL_BRIDGE).islands.shape;
        let grown = t.offset(&thin, margin);
        join(&mut new, &solid(t, Op::Intersection, &grown, &room));
    }
    join(&mut new, &to.of(&[kind::INTERNAL_SOLID]));
    let mut out = Surfaces::default();
    let full = t.union_ex(&new, Fill::NonZero);
    out.add(&full, kind::INTERNAL_SOLID, PLAIN);
    let mut taken = full.shape;
    let clip = t.each_offset(&taken, SAFETY, true);
    let rest = t.cut_ex(Op::Difference, &to.of(&[kind::INTERNAL]), &clip, Fill::NonZero);
    out.add(&rest, kind::INTERNAL, PLAIN);
    join(&mut taken, &rest.shape);
    // Tops and bottoms, those that are alike together
    let same = |a: &(u8, More), k: u8, m: &More| {
        a.0 == k && (a.1.thickness, a.1.layers, a.1.bridge_angle) == (m.thickness, m.layers, m.bridge_angle)
    };
    let mut groups: Vec<(u8, More)> = vec![];
    for (k, m) in to.kinds.iter().zip(&to.more).filter(|k| EXTERNAL.contains(k.0)) {
        if !groups.iter().any(|g| same(g, *k, m)) {
            groups.push((*k, *m));
        }
    }
    for g in groups {
        let some = to.some(|k, m| same(&g, k, m)).islands.shape;
        out.add(&t.cut_ex(Op::Difference, &some, &taken, Fill::NonZero), g.0, g.1);
    }
    *to = out;
    true
}

/// `combine_infill` for one region: sparse infill of several layers is printed at once with the last of them, up to `most`
/// millimetres or, if there is a number, up to so many layers.
pub fn combine(all: &mut [Surfaces], levels: &[Level], most: f64, layers: Option<usize>) {
    let mut t = Tools::default();
    let mut together = vec![0; all.len()];
    let (mut height, mut n) = (0.0, 0);
    for (k, l) in levels.iter().enumerate() {
        if l.first != 0 {
            continue;
        }
        if height + l.height >= most + 1e-4 || layers.is_some_and(|m| n >= m) {
            if k > 0 {
                together[k - 1] = n;
            }
            (height, n) = (0.0, 0);
        }
        height += l.height;
        n += 1;
    }
    if let Some(last) = together.last_mut() {
        *last = n;
    }
    for (last, &n) in together.iter().enumerate().filter(|n| *n.1 > 1) {
        let range = last + 1 - n..last + 1;
        let first = range.start;
        let mut common = all[first].some(|k, _| k == kind::INTERNAL).islands;
        for one in &all[first + 1..=last] {
            common = t.cut_ex(Op::Intersection, &one.of(&[kind::INTERNAL]), &common.shape, Fill::NonZero);
        }
        let least = levels[first].least;
        let mut large = Islands::default();
        for r in common.each() {
            let a: f64 = r.clone().map(|i| area(common.shape.get(i))).sum();
            if least <= 0.0 || a > least {
                r.for_each(|i| large.push(common.shape.get(i), common.hole[i]));
            }
        }
        if large.is_empty() {
            continue;
        }
        let mut wide = Shape::default();
        for r in large.each() {
            let mut one = Islands::default();
            r.for_each(|i| one.push(large.shape.get(i), large.hole[i]));
            join(&mut wide, &t.offset_islands(&one, levels[last].clearance));
        }
        for k in range {
            let inside = all[k].of(&[kind::INTERNAL]);
            let mut out = all[k].some(|k, _| k != kind::INTERNAL);
            out.add(&t.cut_ex(Op::Difference, &inside, &wide, Fill::NonZero), kind::INTERNAL, PLAIN);
            if k == last {
                let thickness = levels[first..=last].iter().fold(0.0, |a, l| a + l.height);
                out.add(&large, kind::INTERNAL, More { thickness, layers: n as u16, ..PLAIN });
            } else {
                let left = t.cut_ex(Op::Intersection, &inside, &wide, Fill::NonZero);
                out.add(&left, kind::INTERNAL_VOID, PLAIN);
            }
            all[k] = out;
        }
    }
}

/// `separate_infill_above_bridges`. `layers`: how many regions each layer has
pub fn above_bridges(all: &mut [Surfaces], layers: &[usize], by: f32) {
    let mut t = Tools::default();
    let mut at = 0;
    for w in layers.windows(2) {
        let (below, here) = all[at..at + w[0] + w[1]].split_at_mut(w[0]);
        at += w[0];
        let mut bridges = Islands::default();
        below.iter().for_each(|s| bridges.append(&s.some(|k, _| k == kind::BOTTOM_BRIDGE).islands));
        if bridges.is_empty() {
            continue;
        }
        let marker = t.offset_ex(&bridges, by).shape;
        for s in here {
            let full = s.of(&[kind::INTERNAL_SOLID]);
            let over = t.cut_ex(Op::Intersection, &full, &marker, Fill::NonZero);
            if over.is_empty() {
                continue;
            }
            let clip = t.each_offset(&marker, SAFETY, true);
            let rest = t.cut_ex(Op::Difference, &full, &clip, Fill::NonZero);
            let mut out = s.some(|k, _| k != kind::INTERNAL_SOLID);
            out.add(&rest, kind::INTERNAL_SOLID, PLAIN);
            out.add(&over, kind::SOLID_OVER_BRIDGE, PLAIN);
            *s = out;
        }
    }
}
