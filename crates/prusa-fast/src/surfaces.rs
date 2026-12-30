//! What kinds of surfaces a layer has: tops, bottoms, what is inside, and what has to be solid to keep the walls thick.
//! PrusaSlicer's `PrintObject::detect_surfaces_type` and `discover_vertical_shells`, for one region of the print.

use crate::clipper::{Fill, Op};
use crate::memo::{self, Key, Maker};
use crate::offset::Corner;
use crate::ops::{area, Islands};
use crate::par;
use crate::walls::{Shape, Tools};
use std::cell::{OnceCell, RefCell};
use std::sync::Arc;

/// `SurfaceType`
pub mod kind {
    pub const TOP: u8 = 0;
    pub const BOTTOM: u8 = 1;
    pub const BOTTOM_BRIDGE: u8 = 2;
    pub const INTERNAL: u8 = 3;
    pub const INTERNAL_SOLID: u8 = 4;
    pub const INTERNAL_BRIDGE: u8 = 5;
    pub const INTERNAL_VOID: u8 = 6;
    pub const SOLID_OVER_BRIDGE: u8 = 8;
    pub const COUNT: u8 = 9;
}

/// Islands, each of some kind
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Surfaces {
    pub islands: Islands,
    pub kinds: Vec<u8>,
    /// Which of the surfaces that were there before each one is a copy of, or -1. Those keep all else that is known of them.
    pub from: Vec<i32>,
}
impl Surfaces {
    fn add(&mut self, s: &Islands, kind: u8, copies: bool) {
        self.islands.append(s);
        let n = s.each().count();
        self.kinds.extend(std::iter::repeat_n(kind, n));
        self.from.extend((0..n as i32).map(|i| if copies { i } else { -1 }));
    }
    /// The outlines of those of some kinds
    fn of(&self, kinds: &[u8]) -> Islands {
        let mut out = Islands::default();
        for (r, k) in self.islands.each().zip(&self.kinds) {
            if kinds.contains(k) {
                r.for_each(|i| out.push(self.islands.shape.get(i), self.islands.hole[i]));
            }
        }
        out
    }
    pub fn bytes(&self) -> usize {
        memo::size_of_shape(&self.islands.shape) + self.kinds.len() * 6
    }
}

thread_local!(static TOOLS: RefCell<Tools> = RefCell::default());
pub(crate) fn with<T>(f: impl FnOnce(&mut Tools) -> T) -> T {
    TOOLS.with_borrow_mut(f)
}
fn join(a: &mut Shape, b: &Shape) {
    b.iter().for_each(|p| a.push(p));
}
const SAFETY: f32 = 10.0;

/// What a layer lies between
pub struct Around<'a> {
    /// What has to be above for it to be no top. None: there is no layer above.
    pub above: Option<&'a Shape>,
    /// What is below it, of all regions
    pub below: Option<&'a Shape>,
    /// What is below of the same region, if that is to matter
    pub below_own: Option<&'a Shape>,
    pub opening: f32,
    /// The kind of a bottom over air
    pub bottom: u8,
}

/// Which parts of a layer are tops and bottoms: `detect_surfaces_type`
pub fn kinds(own: &Islands, a: &Around) -> Arc<Surfaces> {
    let key = || {
        let mut k = Maker::new(1);
        k.islands(own);
        for s in [a.above, a.below, a.below_own] {
            k.word(s.is_some() as u64);
            s.iter().for_each(|s| k.shape(s));
        }
        k.float(a.opening);
        k.word(a.bottom as u64);
        k.done()
    };
    memo::known(key, Surfaces::bytes, || with(|t| kinds_new(t, own, a)))
}
fn kinds_new(t: &mut Tools, own: &Islands, a: &Around) -> Surfaces {
    let bare = |t: &mut Tools, subject: &Shape, clip: &Shape| {
        let clip = t.each_offset(clip, SAFETY, true);
        let left = t.cut_ex(Op::Difference, subject, &clip, Fill::NonZero);
        t.offset2_ex(&left, -a.opening, a.opening)
    };
    let mut top = Surfaces::default();
    match a.above {
        Some(above) => top.add(&bare(t, &own.shape, above), kind::TOP, false),
        None => top.add(own, kind::TOP, true),
    }
    let mut bottom = Surfaces::default();
    match a.below {
        Some(below) => {
            bottom.add(&bare(t, &own.shape, below), a.bottom, false);
            if let Some(same) = a.below_own {
                let held = t.cut(Op::Intersection, &own.shape, below, Fill::NonZero);
                bottom.add(&bare(t, &held, same), kind::BOTTOM, false);
            }
        }
        None => bottom.add(own, kind::BOTTOM, true),
    }
    if !top.kinds.is_empty() && !bottom.kinds.is_empty() {
        let left = t.cut_ex(Op::Difference, &top.islands.shape, &bottom.islands.shape, Fill::NonZero);
        top = Surfaces::default();
        top.add(&left, kind::TOP, false);
    }
    let mut both = top.islands.shape.clone();
    join(&mut both, &bottom.islands.shape);
    let mut out = Surfaces::default();
    out.add(&t.cut_ex(Op::Difference, &own.shape, &both, Fill::NonZero), kind::INTERNAL, false);
    for s in [top, bottom] {
        out.islands.append(&s.islands);
        out.kinds.extend(s.kinds);
        out.from.extend(s.from);
    }
    out
}

/// What of each kind is within the walls: `slices_to_fill_surfaces_clipped`
pub fn within(own: &Surfaces, fill: &Shape) -> Arc<Surfaces> {
    let key = || {
        let mut k = Maker::new(2);
        k.islands(&own.islands);
        own.kinds.iter().for_each(|v| k.word(*v as u64));
        k.shape(fill);
        k.done()
    };
    memo::known(key, Surfaces::bytes, || {
        let mut out = Surfaces::default();
        for kind in 0..kind::COUNT {
            let some = own.of(&[kind]);
            if !some.is_empty() {
                let s = with(|t| t.cut_ex(Op::Intersection, &some.shape, fill, Fill::NonZero));
                out.add(&s, kind, false);
            }
        }
        out
    })
}

/// One region of a layer, for `shells`
pub struct Region {
    pub slices: Surfaces,
    /// What the walls leave free
    pub fill: Shape,
    /// The distance of lines in solid infill
    pub solid_spacing: i32,
    /// The distance of the outermost wall's lines
    pub reach: f32,
    /// How far in the walls go, and how wide the narrowest one is. Without walls 0, and more than any
    pub walls: f32,
    pub narrowest: f32,
}
pub struct Level {
    pub print_z: f64,
    pub bottom_z: f64,
    pub slices: Islands,
    pub regions: Vec<Region>,
}
/// What the settings of a region ask for
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Solid {
    pub top_layers: i32,
    pub bottom_layers: i32,
    pub top_thickness: f64,
    pub bottom_thickness: f64,
    /// `EnsureVerticalShellThickness::Partial`
    pub partial: i32,
}

/// What a layer means for those above and below
struct Known {
    top: Shape,
    bottom: Shape,
    /// Where infill may be
    holes: Shape,
}

/// Grown a little, so that they reach the walls
fn tops(r: &Region, kinds: &[u8]) -> Shape {
    let s = r.slices.of(kinds);
    let by = r.solid_spacing as f32 * 0.05;
    with(|t| t.offset_islands(&s, by))
}
fn know(l: &Level, region: usize, all: bool) -> Known {
    let bottoms = [kind::BOTTOM, kind::BOTTOM_BRIDGE];
    let mut holes = Shape::default();
    l.regions.iter().for_each(|r| join(&mut holes, &r.fill));
    if !all {
        let r = &l.regions[region];
        return Known { top: tops(r, &[kind::TOP]), bottom: tops(r, &bottoms), holes };
    }
    let (mut top, mut bottom) = (Shape::default(), Shape::default());
    let (mut walls, mut narrowest) = (0f32, f32::MAX);
    for r in &l.regions {
        join(&mut top, &tops(r, &[kind::TOP]));
        join(&mut bottom, &tops(r, &bottoms));
        walls = walls.max(r.walls);
        narrowest = narrowest.min(r.narrowest);
    }
    with(|t| {
        let one = |t: &mut Tools, s: &Shape| t.cut(Op::Union, s, &Shape::default(), Fill::NonZero);
        let (top, bottom) = (one(t, &top), one(t, &bottom));
        if walls > 0.0 {
            let grown = t.offset_islands(&l.slices, 0.3 * narrowest);
            join(&mut holes, &t.offset(&grown, -walls - 0.3 * narrowest));
        }
        Known { top, bottom, holes: one(t, &holes) }
    })
}

/// What becomes of the inside of a layer: islands of infill, of none, and of solid infill. None: it stays as it is.
pub type Inside = Option<[Islands; 3]>;

/// `discover_vertical_shells` for the first `count` layers, and for each of `wanted`: a region, what it asks for, and of each
/// layer the surfaces that are inside now
pub fn shells(
    levels: &[Level],
    count: usize,
    all: bool,
    wanted: &[(usize, Solid, Vec<Surfaces>)],
) -> Vec<Vec<Arc<Inside>>> {
    let mut known = vec![];
    let mut out = vec![];
    for (region, s, inside) in wanted {
        // With tops and bottoms of all regions these are the same for each.
        if known.is_empty() || !all {
            known = know_all(levels, count, *region, all);
        }
        out.push(shells_of(levels, &known, inside, *region, s));
    }
    out
}
fn know_all(levels: &[Level], count: usize, region: usize, all: bool) -> Vec<(Known, [Key; 3])> {
    par::map(count, |k| {
        let known = know(&levels[k], region, all);
        let key = |s: &Shape| {
            let mut k = Maker::new(3);
            k.shape(s);
            k.done()
        };
        let keys: [Key; 3] = [key(&known.top), key(&known.bottom), key(&known.holes)];
        (known, keys)
    })
}
fn shells_of(
    levels: &[Level],
    known: &[(Known, [Key; 3])],
    inside: &[Surfaces],
    region: usize,
    s: &Solid,
) -> Vec<Arc<Inside>> {
    let count = known.len();
    par::map(count, |at| {
        let l = &levels[at];
        // Which layers above and below count
        let up = (at + 1..count).take_while(|&i| {
            i < at + s.top_layers.max(0) as usize || levels[i].print_z - l.print_z < s.top_thickness - 1e-4
        });
        let down = (0..at).rev().take_while(|&i| {
            i as i64 > at as i64 - s.bottom_layers as i64 || l.bottom_z - levels[i].bottom_z < s.bottom_thickness - 1e-4
        });
        let up: Vec<usize> = if s.top_layers > 0 { up.collect() } else { vec![] };
        let down: Vec<usize> = if s.bottom_layers > 0 { down.collect() } else { vec![] };
        let next_up = (s.top_layers > 0 && up.is_empty() && at + 1 < count).then_some(at + 1);
        let next_down = (s.bottom_layers > 0 && down.is_empty() && at > 0).then(|| at - 1);
        let spacing = l.regions[region].solid_spacing;
        let key = || {
            let mut k = Maker::new(4);
            k.key(known[at].1[2]);
            k.word(s.partial as u64);
            for (list, which) in [(&up, 0), (&down, 1)] {
                k.word(list.len() as u64);
                for &i in list {
                    k.key(known[i].1[which]);
                    k.key(known[i].1[2]);
                }
            }
            for (i, which) in [(next_up, 0), (next_down, 1)] {
                k.word(i.is_some() as u64);
                if i.is_some() {
                    k.key(known[at].1[which]);
                }
            }
            k.float(l.regions[region].reach);
            k.word(spacing as u64);
            for i in [at.checked_sub(1), Some(at + 1)] {
                match i.and_then(|i| levels.get(i)) {
                    Some(l) => k.islands(&l.slices),
                    None => k.word(1 << 40),
                }
            }
            k.islands(&inside[at].islands);
            inside[at].kinds.iter().for_each(|v| k.word(*v as u64));
            k.done()
        };
        let size = |i: &Inside| i.iter().flatten().map(|s| memo::size_of_shape(&s.shape)).sum();
        memo::known(key, size, || {
            with(|t| {
                let mut holes = known[at].0.holes.clone();
                let mut shell = Shape::default();
                let hole = |t: &mut Tools, holes: &mut Shape, other: &Shape| {
                    if s.partial != 0 {
                        return;
                    }
                    *holes = if holes.ends.is_empty() || other.ends.is_empty() {
                        Shape::default()
                    } else {
                        t.cut(Op::Intersection, holes, other, Fill::NonZero)
                    };
                };
                let solid = |t: &mut Tools, shell: &mut Shape, more: &Shape| {
                    if shell.ends.is_empty() {
                        *shell = more.clone();
                    } else if !more.ends.is_empty() {
                        join(shell, more);
                        *shell = t.cut(Op::Union, shell, &Shape::default(), Fill::NonZero);
                    }
                };
                let edge = |t: &mut Tools, s: &Shape, next: usize| {
                    let grown = t.offset(s, l.regions[region].reach);
                    t.cut(Op::Intersection, &grown, &levels[next].slices.shape, Fill::NonZero)
                };
                for &i in &up {
                    hole(t, &mut holes, &known[i].0.holes);
                    solid(t, &mut shell, &known[i].0.top);
                }
                if let Some(i) = next_up {
                    let e = edge(t, &known[at].0.top, i);
                    solid(t, &mut shell, &e);
                }
                for &i in &down {
                    hole(t, &mut holes, &known[i].0.holes);
                    solid(t, &mut shell, &known[i].0.bottom);
                }
                if let Some(i) = next_down {
                    let e = edge(t, &known[at].0.bottom, i);
                    solid(t, &mut shell, &e);
                }
                let below = at.checked_sub(1).map(|i| &levels[i].slices.shape);
                let above = levels.get(at + 1).map(|l| &l.slices.shape);
                regular(t, &shell, &holes, &inside[at], below, above, spacing)
            })
        })
    })
}

/// Leaves out what is too narrow or too small, and cuts the inside of the layer.
fn regular(
    t: &mut Tools,
    shell: &Shape,
    holes: &Shape,
    inside: &Surfaces,
    below: Option<&Shape>,
    above: Option<&Shape>,
    spacing: i32,
) -> Inside {
    let all = inside.of(&[kind::INTERNAL, kind::INTERNAL_VOID, kind::INTERNAL_SOLID]).shape;
    let clip = t.each_offset(&all, SAFETY, true);
    let mut shell = t.cut(Op::Intersection, shell, &clip, Fill::NonZero);
    join(&mut shell, &t.cut(Op::Difference, &all, holes, Fill::NonZero));
    if shell.ends.is_empty() {
        return None;
    }
    join(&mut shell, &inside.of(&[kind::INTERNAL_SOLID]).shape);
    let spacing = spacing as f32 * 1.05;
    let narrow = 0.5 * 0.65 * spacing;
    let sparse = 0.5 * 1.2 * spacing;
    let overlap = 0.2 * spacing;
    let one = t.union_ex(&shell, Fill::NonZero);
    t.corner = Corner::Square;
    let wide = t.offset2_ex(&one, -narrow, narrow + sparse);
    let regular = t.offset_ex(&wide, -(sparse - overlap));
    t.corner = Corner::Miter;
    let nothing = Shape::default();
    let held = OnceCell::new();
    let within = OnceCell::new();
    let mut kept = Islands::default();
    for r in regular.each() {
        let mut p = Shape::default();
        r.clone().for_each(|i| p.push(regular.shape.get(i)));
        let a: f64 = p.iter().map(area).sum();
        let small = a < (spacing * 1_500_000.0) as f64
            || (a < (spacing * 8_000_000.0) as f64 && {
                let held = held.get_or_init(|| {
                    t.cut(Op::Intersection, below.unwrap_or(&nothing), above.unwrap_or(&nothing), Fill::NonZero)
                });
                t.cut(Op::Difference, &p, held, Fill::NonZero).ends.is_empty()
            });
        // One that is small and holds nothing together is left out.
        let gone = small && {
            let within = within.get_or_init(|| {
                let grown = t.offset(&all, 100.0);
                t.offset(&grown, -100.0)
            });
            let grown = t.offset(&p, spacing);
            t.cut(Op::Difference, within, &grown, Fill::NonZero).ends.len() >= within.ends.len()
        };
        if !gone {
            r.for_each(|i| kept.push(regular.shape.get(i), regular.hole[i]));
        }
    }
    if kept.is_empty() {
        return None;
    }
    let solid = t.cut_ex(Op::Intersection, &all, &kept.shape, Fill::NonZero);
    let mut without = |kind: u8| t.cut_ex(Op::Difference, &inside.of(&[kind]).shape, &kept.shape, Fill::NonZero);
    Some([without(kind::INTERNAL), without(kind::INTERNAL_VOID), solid])
}
