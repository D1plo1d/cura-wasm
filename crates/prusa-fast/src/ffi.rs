//! What C++ calls, see `prusa/src/fast.h`. Results stay until the same thread calls again.

use crate::beams;
use crate::brim::{self, Brim, Object, Skirt};
use crate::clipper::{self, Clipper, Fill, Head, Height, Kind, Op, Outlines, Point, Pt, Pz};
use crate::cooling;
use crate::cubes;
use crate::elephant;
use crate::ensure;
use crate::estimate::{self, Estimate};
use crate::export;
use crate::external;
use crate::fuzzy::Fuzzy;
use crate::hang;
use crate::inside::{self, More};
use crate::join;
use crate::lightning;
use crate::medial;
use crate::object;
use crate::offset::{Line, Offset};
use crate::ops::Islands;
use crate::order;
use crate::over;
use crate::painted;
use crate::patterns;
use crate::perimeters;
use crate::plastic::{self, Flow, How, Plastic, TooThin};
use crate::pressure::Pressure;
use crate::print;
use crate::reader::Reader;
use crate::replace::Replace;
use crate::rows;
use crate::slices::{self, Layer, Mesh};
use crate::spiral::Spiral;
use crate::stream::Stream;
use crate::support_lines::{self, Parts};
use crate::supports::{self, Supports};
use crate::surfaces::{self, Surfaces};
use crate::tower::{self, Tower};
use crate::tree_space;
use crate::trees;
use crate::variable::{size_of, Rings, Variable};
use crate::walls::{Shape, Tools};
use crate::writing::{Host, State, Var, Vars};
use crate::{curled, lifts, seam_points, seams, sight, ways};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Path {
    kind: Kind,
    closed: i32,
    preserve_collinear: i32,
    points: u32,
}

#[repr(C)]
pub struct Found<Z = ()> {
    points: *const Point<Z>,
    heads: *const Head,
    count: u32,
    fine: i32,
}

#[derive(Default)]
struct Bench {
    tools: Tools,
}
impl Bench {
    fn found(&self, fine: bool) -> Found {
        found(&self.tools.out, fine)
    }
}
thread_local!(static BENCH: RefCell<Bench> = RefCell::default());
fn found<Z>(out: &Outlines<Z>, fine: bool) -> Found<Z> {
    Found { points: out.points.as_ptr(), heads: out.heads.as_ptr(), count: out.heads.len() as u32, fine: fine as i32 }
}

/// # Safety
/// `at` has to have `n` of them, which nobody changes meanwhile.
unsafe fn list<'a, T>(at: *const T, n: usize) -> &'a [T] {
    if n == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(at, n)
    }
}

fn add<Z: Height>(c: &mut Clipper<Z>, points: &[Point<Z>], paths: &[Path]) {
    let mut at = 0;
    for p in paths {
        c.collinear = p.preserve_collinear != 0;
        c.add_path(&points[at..at + p.points as usize], p.kind, p.closed != 0);
        at += p.points as usize;
    }
}

/// `Clipper::Execute` for `paths`, whose points stand one after the other
///
/// # Safety
/// `paths` has to have `count` of them, and `points` all their points.
#[no_mangle]
pub unsafe extern "C" fn fast_clip(
    points: *const Pt,
    paths: *const Path,
    count: usize,
    op: Op,
    fills: *const Fill,
    preserve_collinear: i32,
    reverse: i32,
    strict: i32,
    tree: i32,
) -> Found {
    let paths = list(paths, count);
    let points = list(points, paths.iter().map(|p| p.points as usize).sum());
    let fills = list(fills, 2);
    BENCH.with_borrow_mut(|b| {
        let c = &mut b.tools.clipper;
        c.clear();
        add(c, points, paths);
        (c.collinear, c.reverse, c.strict) = (preserve_collinear != 0, reverse != 0, strict != 0);
        let run = if tree != 0 { Clipper::execute_tree } else { Clipper::execute };
        let fine = run(c, op, fills[0], fills[1], &mut b.tools.out);
        b.found(fine)
    })
}

/// The same for points with heights
///
/// # Safety
/// As `fast_clip`. `fill` has to take `ctx`.
#[no_mangle]
pub unsafe extern "C" fn fast_clip_z(
    points: *const Pz,
    paths: *const Path,
    count: usize,
    op: Op,
    fills: *const Fill,
    preserve_collinear: i32,
    reverse: i32,
    strict: i32,
    fill: Option<unsafe extern "C" fn(*mut c_void, *const Pz, *mut Pz)>,
    ctx: *mut c_void,
    tree: i32,
) -> Found<i32> {
    thread_local!(static HIGH: RefCell<(Clipper<i32>, Outlines<i32>)> = RefCell::default());
    let paths = list(paths, count);
    let points = list(points, paths.iter().map(|p| p.points as usize).sum());
    let fills = list(fills, 2);
    HIGH.with_borrow_mut(|(c, out)| {
        c.clear();
        add(c, points, paths);
        (c.collinear, c.reverse, c.strict) = (preserve_collinear != 0, reverse != 0, strict != 0);
        c.fill = fill.map(|f| Box::new(move |_: &mut _, ends: [Pz; 4], at: &mut Pz| f(ctx, ends.as_ptr(), at)) as _);
        let run = if tree != 0 { Clipper::execute_tree } else { Clipper::execute };
        let fine = run(c, op, fills[0], fills[1], out);
        c.fill = None;
        found(out, fine)
    })
}
/// # Safety
/// `points` has to have `count` of them.
#[no_mangle]
pub unsafe extern "C" fn fast_area(points: *const Pt, count: usize) -> f64 {
    clipper::area(list(points, count))
}
/// # Safety
/// As `fast_area`
#[no_mangle]
pub unsafe extern "C" fn fast_inside(at: *const Pt, points: *const Pt, count: usize) -> i32 {
    clipper::point_in(*at, list(points, count))
}

/// `ClipperBase::GetBounds`: left, top, right, bottom
///
/// # Safety
/// As `fast_clip`. `to` has to have room for four numbers.
#[no_mangle]
pub unsafe extern "C" fn fast_bounds(points: *const Pt, paths: *const Path, count: usize, to: *mut i32) {
    let paths = list(paths, count);
    let points = list(points, paths.iter().map(|p| p.points as usize).sum());
    let r = BENCH.with_borrow_mut(|b| {
        b.tools.clipper.clear();
        add(&mut b.tools.clipper, points, paths);
        b.tools.clipper.bounds()
    });
    std::ptr::copy_nonoverlapping(r.as_ptr(), to, 4);
}

/// `ClipperOffset::Execute`. `lowest`: which has the lowest corner, or -1
///
/// # Safety
/// `lines` has to have `count` of them, and `points` all their points.
#[no_mangle]
pub unsafe extern "C" fn fast_offset(
    points: *const Pt,
    lines: *const Line,
    count: usize,
    lowest: i32,
    delta: f64,
    miter: f64,
    arc: f64,
    tree: i32,
) -> Found {
    let lines = list(lines, count);
    let points = list(points, lines.iter().map(|p| p.points as usize).sum());
    let of = Offset { points, lines, lowest: usize::try_from(lowest).ok(), delta, miter, arc };
    BENCH.with_borrow_mut(|b| {
        b.tools.clipper.clear();
        let fine = of.execute(tree != 0, &mut b.tools.clipper, &mut b.tools.room, &mut b.tools.out);
        b.found(fine)
    })
}

#[repr(C)]
pub struct FastMesh {
    corners: *const slices::V3,
    faces: *const slices::Face,
    /// For each face, or nothing
    colors: *const u8,
    corner_count: usize,
    face_count: usize,
}
impl FastMesh {
    /// # Safety
    /// The lists have to be as long as they say.
    unsafe fn mesh(&self) -> Mesh<'_> {
        Mesh {
            corners: list(self.corners, self.corner_count),
            faces: list(self.faces, self.face_count),
            colors: list(self.colors, if self.colors.is_null() { 0 } else { self.face_count }),
        }
    }
}

/// A layer: `count` outlines, whose points stand one after the other
#[repr(C)]
pub struct FastLayer {
    points: *const Pt,
    ends: *const u32,
    holes: *const u8,
    colors: *const u8,
    count: usize,
}

/// `slice_mesh`, or with `islands` `slice_mesh_ex`. `one`: as for a single layer. `fast_layers_free` has to follow.
///
/// # Safety
/// The mesh has to be as large as it says, and `zs` has to have `count` heights.
#[no_mangle]
pub unsafe extern "C" fn fast_slice(
    mesh: *const FastMesh,
    zs: *const f32,
    count: usize,
    s: *const slices::Settings,
    islands: i32,
    one: i32,
) -> *mut Vec<Layer> {
    let (mesh, zs, s) = ((*mesh).mesh(), list(zs, count), &*s);
    Box::into_raw(Box::new(if one != 0 {
        zs.iter().map(|z| slices::outlines_at(&mesh, *z, s)).collect()
    } else if islands != 0 {
        slices::islands_of(&mesh, zs, s)
    } else {
        slices::outlines_of(&mesh, zs, s)
    }))
}
/// `slice_mesh_slabs`: `count` layers of what looks up if `top`, and then as many of what looks down if `bottom`
///
/// # Safety
/// As `fast_slice`
#[no_mangle]
pub unsafe extern "C" fn fast_slabs(
    mesh: *const FastMesh,
    zs: *const f32,
    count: usize,
    place: *const slices::Place,
    top: i32,
    bottom: i32,
) -> *mut Vec<Layer> {
    let all = slices::slabs(&(*mesh).mesh(), list(zs, count), &*place, top != 0, bottom != 0);
    let layer = |shape: Shape| {
        let hole = vec![0; shape.ends.len()];
        Layer { islands: Islands { shape, hole }, colors: vec![] }
    };
    Box::into_raw(Box::new(all.into_iter().flatten().map(layer).collect()))
}
/// # Safety
/// `all` has to be from `fast_slice` or `fast_slabs`, and have that layer.
#[no_mangle]
pub unsafe extern "C" fn fast_layer(all: *const Vec<Layer>, k: usize) -> FastLayer {
    let l = &(&*all)[k];
    FastLayer {
        points: l.islands.shape.points.as_ptr(),
        ends: l.islands.shape.ends.as_ptr(),
        holes: l.islands.hole.as_ptr(),
        colors: l.colors.as_ptr(),
        count: l.islands.hole.len(),
    }
}
/// # Safety
/// `all` has to be from `fast_slice` or `fast_slabs`, and nobody may use it afterwards.
#[no_mangle]
pub unsafe extern "C" fn fast_layers_free(all: *mut Vec<Layer>) {
    drop(Box::from_raw(all));
}

/// Islands with holes, from C++. `holes` and `kinds` can be missing; there is one of the latter for each island.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FastShape {
    points: *const Pt,
    ends: *const u32,
    holes: *const u8,
    kinds: *const u8,
    count: usize,
    islands: usize,
}
impl FastShape {
    /// # Safety
    /// The lists have to be as long as they say.
    unsafe fn islands(&self) -> Islands {
        let ends = list(self.ends, self.count).to_vec();
        let points = list(self.points, ends.last().map_or(0, |e| *e as usize)).to_vec();
        let hole = if self.holes.is_null() { vec![0; ends.len()] } else { list(self.holes, self.count).to_vec() };
        Islands { shape: Shape { points, ends }, hole }
    }
    unsafe fn surfaces(&self) -> Surfaces {
        let kinds = list(self.kinds, if self.kinds.is_null() { 0 } else { self.islands }).to_vec();
        Surfaces { islands: self.islands(), from: vec![-1; kinds.len()], kinds }
    }
}
unsafe fn maybe(s: *const FastShape) -> Option<Shape> {
    s.as_ref().map(|s| s.islands().shape)
}

#[repr(C)]
pub struct FastSurfaces {
    shape: FastShape,
    from: *const i32,
}

/// `detect_surfaces_type` for one region of a layer. See `surfaces::Around`
///
/// # Safety
/// All shapes have to be as large as they say, or missing.
#[no_mangle]
pub unsafe extern "C" fn fast_kinds(
    own: *const FastShape,
    above: *const FastShape,
    below: *const FastShape,
    below_own: *const FastShape,
    opening: f32,
    bottom: u8,
) -> *mut Arc<Surfaces> {
    let (above, below, below_own) = (maybe(above), maybe(below), maybe(below_own));
    let (above, below, below_own) = (above.as_ref(), below.as_ref(), below_own.as_ref());
    let around = surfaces::Around { above, below, below_own, opening, bottom };
    Box::into_raw(Box::new(surfaces::kinds(&(*own).islands(), &around)))
}
/// `slices_to_fill_surfaces_clipped`
///
/// # Safety
/// As `fast_kinds`
#[no_mangle]
pub unsafe extern "C" fn fast_within(own: *const FastShape, fill: *const FastShape) -> *mut Arc<Surfaces> {
    Box::into_raw(Box::new(surfaces::within(&(*own).surfaces(), &(*fill).islands().shape)))
}
/// Islands without kinds
///
/// # Safety
/// `s` has to be as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_elephant(s: *const FastShape, width: f64, by: f64) -> *mut Arc<Surfaces> {
    Box::into_raw(Box::new(elephant::compensate(&(*s).islands(), width, by)))
}
/// # Safety
/// `s` has to be from one of the functions above.
#[no_mangle]
pub unsafe extern "C" fn fast_surfaces(s: *const Arc<Surfaces>) -> FastSurfaces {
    let s = &**s;
    FastSurfaces { shape: of(&s.islands, &s.kinds), from: s.from.as_ptr() }
}
fn of(s: &Islands, kinds: &[u8]) -> FastShape {
    FastShape {
        points: s.shape.points.as_ptr(),
        ends: s.shape.ends.as_ptr(),
        holes: s.hole.as_ptr(),
        kinds: kinds.as_ptr(),
        count: s.hole.len(),
        islands: kinds.len(),
    }
}
/// # Safety
/// `s` has to be from one of the functions above, and nobody may use it afterwards.
#[no_mangle]
pub unsafe extern "C" fn fast_surfaces_free(s: *mut Arc<Surfaces>) {
    drop(Box::from_raw(s));
}

/// One region of a layer: see `surfaces::Region`. `inside`: its surfaces that are inside now
#[repr(C)]
pub struct FastRegion {
    slices: FastShape,
    fill: FastShape,
    inside: FastShape,
    solid_spacing: i32,
    reach: f32,
    walls: f32,
    narrowest: f32,
}
#[repr(C)]
pub struct FastLevel {
    print_z: f64,
    bottom_z: f64,
    slices: FastShape,
}
type Shells = Vec<Vec<Arc<surfaces::Inside>>>;

/// `discover_vertical_shells`. `regions`: those of the first layer, then those of the next. `wanted`: numbers of regions, and
/// `solid` what each asks for. `count`: how many layers to do
///
/// # Safety
/// There have to be `level_count` levels, `region_count` regions for each of the first `count`, and `wanted_count` of the
/// last two.
#[no_mangle]
pub unsafe extern "C" fn fast_shells(
    levels: *const FastLevel,
    level_count: usize,
    regions: *const FastRegion,
    region_count: usize,
    count: usize,
    all: i32,
    wanted: *const u32,
    solid: *const surfaces::Solid,
    wanted_count: usize,
) -> *mut Shells {
    let regions = list(regions, region_count * count);
    let region = |r: &FastRegion| surfaces::Region {
        slices: r.slices.surfaces(),
        fill: r.fill.islands().shape,
        solid_spacing: r.solid_spacing,
        reach: r.reach,
        walls: r.walls,
        narrowest: r.narrowest,
    };
    let level = |(k, l): (usize, &FastLevel)| surfaces::Level {
        print_z: l.print_z,
        bottom_z: l.bottom_z,
        slices: l.slices.islands(),
        regions: regions.iter().skip(k * region_count).take(region_count).map(region).collect(),
    };
    let levels: Vec<surfaces::Level> = list(levels, level_count).iter().enumerate().map(level).collect();
    let wanted: Vec<_> = list(wanted, wanted_count)
        .iter()
        .zip(list(solid, wanted_count))
        .map(|(&r, s)| {
            let inside = regions.iter().skip(r as usize).step_by(region_count).map(|r| r.inside.surfaces());
            (r as usize, *s, inside.collect())
        })
        .collect();
    Box::into_raw(Box::new(surfaces::shells(&levels, count, all != 0, &wanted)))
}
/// What is inside a layer now: infill, nothing and solid infill for `what` 0, 1 and 2. Says 0 if it stays as it was.
///
/// # Safety
/// `s` has to be from `fast_shells`, and have that region and layer.
#[no_mangle]
pub unsafe extern "C" fn fast_shell(
    s: *const Shells,
    wanted: usize,
    layer: usize,
    what: usize,
    to: *mut FastShape,
) -> i32 {
    match &*(&*s)[wanted][layer] {
        Some(all) => {
            *to = of(&all[what], &[]);
            1
        }
        None => 0,
    }
}
/// # Safety
/// `s` has to be from `fast_shells`, and nobody may use it afterwards.
#[no_mangle]
pub unsafe extern "C" fn fast_shells_free(s: *mut Shells) {
    drop(Box::from_raw(s));
}

type Stack = Vec<inside::Surfaces>;

/// Surfaces of several layers, for the functions below: see `inside.rs`. `more`: a list for each of them
///
/// # Safety
/// There have to be `count` shapes and lists, each as large as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_stack(shapes: *const FastShape, more: *const *const More, count: usize) -> *mut Stack {
    let one = |(s, more): (&FastShape, &*const More)| {
        let Surfaces { islands, kinds, .. } = s.surfaces();
        let more = list(*more, kinds.len()).to_vec();
        inside::Surfaces { islands, kinds, more }
    };
    Box::into_raw(Box::new(list(shapes, count).iter().zip(list(more, count)).map(one).collect()))
}
/// Gives layer `k` of a stack, and what more is known of its surfaces.
///
/// # Safety
/// `s` has to be from `fast_stack`, and have that layer.
#[no_mangle]
pub unsafe extern "C" fn fast_stack_at(s: *const Stack, k: usize, more: *mut *const More) -> FastShape {
    let s = &(&*s)[k];
    *more = s.more.as_ptr();
    of(&s.islands, &s.kinds)
}
/// # Safety
/// `s` has to be from `fast_stack`, and nobody may use it afterwards.
#[no_mangle]
pub unsafe extern "C" fn fast_stack_free(s: *mut Stack) {
    drop(Box::from_raw(s));
}
/// # Safety
/// The stacks have to be from `fast_stack`, and `levels` as many as each has layers.
#[no_mangle]
pub unsafe extern "C" fn fast_horizontal(
    all: *mut Stack,
    slices: *const Stack,
    levels: *const inside::Level,
    s: *const inside::Horizontal,
) {
    let all = &mut *all;
    let levels = list(levels, all.len());
    inside::horizontal(all, &*slices, levels, &*s);
}
/// `layers`: how many at most, or 0 if only `most` counts
///
/// # Safety
/// As `fast_horizontal`
#[no_mangle]
pub unsafe extern "C" fn fast_combine(all: *mut Stack, levels: *const inside::Level, most: f64, layers: usize) {
    let all = &mut *all;
    let levels = list(levels, all.len());
    inside::combine(all, levels, most, (layers > 0).then_some(layers));
}
/// Solid infill over sparse infill: see `over.rs`
pub struct Floors {
    levels: Vec<over::Level>,
    bridges: Arc<Vec<Vec<over::Bridge>>>,
    /// Layer, region and surface that each is from
    from: Vec<[u32; 3]>,
    lightning: Vec<Islands>,
}
/// `all`: the surfaces of all regions of the first layer, then of the next and so on. `fill`, `how`: for each of those
///
/// # Safety
/// `all` has to be from `fast_stack`, with `regions` for each layer. The other lists have to be as long.
#[no_mangle]
pub unsafe extern "C" fn fast_floors(
    all: *const Stack,
    fill: *const FastShape,
    how: *const over::How,
    print_z: *const f64,
    regions: usize,
) -> *mut Floors {
    let all = &*all;
    let (fill, how) = (list(fill, all.len()), list(how, all.len()));
    let level = |(k, z): (usize, &f64)| {
        let part = |i: usize| over::Part { fill: fill[i].islands().shape, inside: all[i].clone(), how: how[i] };
        over::Level { print_z: *z, parts: (k * regions..(k + 1) * regions).map(part).collect() }
    };
    let levels: Vec<over::Level> = list(print_z, all.len() / regions).iter().enumerate().map(level).collect();
    let bridges = over::open(&levels);
    let place = |(k, b): (usize, &over::Bridge)| [k as u32, b.region as u32, b.from as u32];
    let from = bridges.iter().enumerate().flat_map(|(k, all)| all.iter().map(move |b| (k, b))).map(place).collect();
    Box::into_raw(Box::new(Floors { levels, bridges, from, lightning: vec![] }))
}
/// Where bridges may have to be: layer, region and surface for each
///
/// # Safety
/// `f` has to be from `fast_floors`.
#[no_mangle]
pub unsafe extern "C" fn fast_floors_from(f: *const Floors, count: *mut usize) -> *const [u32; 3] {
    let f = &*f;
    *count = f.from.len();
    f.from.as_ptr()
}
/// What lightning infill has to fill, for each layer
///
/// # Safety
/// As `fast_floors_from`. `out` has to have room for all layers.
#[no_mangle]
pub unsafe extern "C" fn fast_floors_lightning(f: *mut Floors, out: *mut FastShape) {
    let f = &mut *f;
    let all = |shape: Shape| Islands { hole: vec![0; shape.ends.len()], shape };
    f.lightning = over::under_lightning(&f.levels, &f.bridges).into_iter().map(all).collect();
    f.lightning.iter().enumerate().for_each(|(k, s)| *out.add(k) = of(s, &[]));
}
/// Puts the bridges into `all`, and forgets `f`. `lines`: the sparse infill of each layer that has some above it
///
/// # Safety
/// As `fast_floors`
#[no_mangle]
pub unsafe extern "C" fn fast_floors_end(f: *mut Floors, lines: *const FastShape, all: *mut Stack) {
    let f = Box::from_raw(f);
    let lines: Vec<Shape> = list(lines, f.levels.len()).iter().map(|s| s.islands().shape).collect();
    *all = over::finish(&f.levels, &f.bridges, &lines).to_vec();
}
/// `regions`: how many of the surfaces belong to each of `count` layers
///
/// # Safety
/// As `fast_horizontal`
#[no_mangle]
pub unsafe extern "C" fn fast_above_bridges(all: *mut Stack, regions: *const usize, count: usize, by: f32) {
    inside::above_bridges(&mut *all, list(regions, count), by);
}
/// # Safety
/// As `fast_horizontal`
#[no_mangle]
pub unsafe extern "C" fn fast_external(all: *mut Stack, lines: *const external::Lines) {
    let all = &mut *all;
    let lines = list(lines, all.len());
    external::external(all, lines);
}

#[repr(C)]
pub struct Rows {
    points: *const Pt,
    ends: *const u32,
    count: usize,
    outer: *const Pt,
    outer_ends: *const u32,
    outer_count: usize,
    /// Which of `outer` are holes, if that is known
    holes: *const u8,
    spacing: f64,
    failed: i32,
}
/// Infill in straight lines
///
/// # Safety
/// `s` has to be as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_rows(s: *const FastShape, how: *const rows::Row) -> *mut Arc<rows::Lines> {
    Box::into_raw(Box::new(rows::fill(&(*s).islands(), &*how)))
}
/// Only the lines, in several directions
///
/// # Safety
/// As `fast_rows`. There have to be `count` sweeps.
#[no_mangle]
pub unsafe extern "C" fn fast_hatch(
    s: *const FastShape,
    angle: f32,
    out: i32,
    sweeps: *const rows::Sweep,
    count: usize,
) -> *mut Arc<rows::Lines> {
    Box::into_raw(Box::new(rows::hatch(&(*s).islands(), angle, out, list(sweeps, count))))
}
/// Points of a grid, each a line of its own
///
/// # Safety
/// As `fast_rows`
#[no_mangle]
pub unsafe extern "C" fn fast_grid(s: *const FastShape, spacing: i32, left: i32, right: i32) -> *mut Arc<rows::Lines> {
    let mut all = rows::Lines::default();
    match rows::grid(&(*s).islands(), spacing, left, right) {
        Ok(p) => all.lines.push(&p),
        Err(_) => all.failed = true,
    }
    Box::into_raw(Box::new(Arc::new(all)))
}
/// The other patterns of infill, in one area
///
/// # Safety
/// As `fast_rows`
#[no_mangle]
pub unsafe extern "C" fn fast_pattern(s: *const FastShape, how: *const patterns::Pattern) -> *mut Arc<rows::Lines> {
    Box::into_raw(Box::new(patterns::fill(&(*s).islands(), &*how)))
}
/// Lines whose width changes. `ends`: where the points of each end. `caps`: two for each
#[repr(C)]
pub struct FastThick {
    points: *const Pt,
    ends: *const u32,
    width: *const f64,
    caps: *const u8,
    count: usize,
}
/// Gives `take` lines whose width changes.
unsafe fn give_thick(
    all: &[ensure::Thick],
    take: unsafe extern "C" fn(*mut c_void, *const FastThick),
    ctx: *mut c_void,
) {
    let (mut points, mut ends, mut widths, mut caps) = (vec![], vec![], vec![], vec![]);
    for l in all {
        points.extend(&l.points);
        ends.push(points.len() as u32);
        widths.extend(&l.width);
        caps.extend(l.ends.map(u8::from));
    }
    let (points, ends, width, caps) = (points.as_ptr(), ends.as_ptr(), widths.as_ptr(), caps.as_ptr());
    take(ctx, &FastThick { points, ends, width, caps, count: all.len() });
}
/// `ExPolygon::medial_axis`: lines along the middle of one area. Gives 0 if that could not be done as in the original.
///
/// # Safety
/// As `fast_rows`. `take` has to take `ctx`.
#[no_mangle]
pub unsafe extern "C" fn fast_axis(
    s: *const FastShape,
    least: f64,
    most: f64,
    take: unsafe extern "C" fn(*mut c_void, *const FastThick),
    ctx: *mut c_void,
) -> i32 {
    let (made, sound) = surfaces::with(|t| medial::axis(t, &(*s).islands(), least, most));
    give_thick(&made, take, ctx);
    sound as i32
}
/// Rings that fill an area from the outside in, for `take`: `FillConcentric`, or with `ensure` lines at an `angle` first and
/// rings where those do not fit: `FillEnsuring`. `open`: how much of the end of a ring is left out
///
/// # Safety
/// As `fast_rows`. `take` has to take `ctx`.
#[no_mangle]
pub unsafe extern "C" fn fast_rings(
    s: *const FastShape,
    how: *const RingsHow,
    variable: *const Variable,
    take: unsafe extern "C" fn(*mut c_void, *const FastThick),
    ctx: *mut c_void,
) {
    let (area, h) = ((*s).islands(), &*how);
    let how = Rings { width: h.width, height: h.height, open: h.open, clockwise: h.clockwise != 0 };
    let all = surfaces::with(|t| {
        if h.ensure != 0 {
            let how = Rings { open: h.width as f64 * 0.5, ..how };
            return ensure::fill(t, &area.shape, h.angle, h.overlap, how, &*variable);
        }
        let outline = t.offset_islands(&area, h.width as f32 / 2.0);
        (*variable).rings(t, &outline, size_of(area.shape.get(0)), how, Pt::new(0, 0), true)
    });
    give_thick(&all, take, ctx);
}
#[repr(C)]
pub struct RingsHow {
    width: i32,
    ensure: i32,
    clockwise: i32,
    height: f64,
    open: f64,
    angle: f64,
    overlap: f64,
}
/// Cubes for adaptive infill. See `cubes::Cubes::new`
///
/// # Safety
/// The lists have to be as long as they say. `up` may be null. `turn` has to have three rows.
#[no_mangle]
pub unsafe extern "C" fn fast_cubes(
    mesh: *const FastMesh,
    more: *const [f64; 3],
    count: usize,
    gap: f64,
    up: *const [f64; 3],
    turn: *const [[f64; 3]; 3],
) -> *mut cubes::Cubes {
    let c = cubes::Cubes::new(&(*mesh).mesh(), list(more, count), gap, up.as_ref().copied(), &*turn);
    Box::into_raw(Box::new(c))
}
/// # Safety
/// `c` has to be from `fast_cubes`, and not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_cubes_free(c: *mut cubes::Cubes) {
    drop(Box::from_raw(c));
}
/// Infill along these cubes
///
/// # Safety
/// As `fast_rows` and `fast_cubes_free`
#[no_mangle]
pub unsafe extern "C" fn fast_cubic(
    c: *const cubes::Cubes,
    s: *const FastShape,
    how: *const patterns::Pattern,
) -> *mut Arc<rows::Lines> {
    Box::into_raw(Box::new(cubes::fill(&*c, &(*s).islands(), &*how)))
}
/// The trees of lightning infill in some layers
///
/// # Safety
/// The list has to be as long as it says, and its shapes too.
#[no_mangle]
pub unsafe extern "C" fn fast_trees(
    layers: *const FastShape,
    count: usize,
    how: *const lightning::Settings,
) -> *mut Arc<lightning::Trees> {
    let areas: Vec<Shape> = list(layers, count).iter().map(|s| s.islands().shape).collect();
    Box::into_raw(Box::new(lightning::Trees::new(&areas, &*how)))
}
/// # Safety
/// `t` has to be from `fast_trees`, and not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_trees_free(t: *mut Arc<lightning::Trees>) {
    drop(Box::from_raw(t));
}
/// Infill along the trees of a layer. `overlap`: with the walls, in millimetres
///
/// # Safety
/// As `fast_rows` and `fast_trees_free`
#[no_mangle]
pub unsafe extern "C" fn fast_lightning(
    t: *const Arc<lightning::Trees>,
    layer: usize,
    s: *const FastShape,
    overlap: f64,
    how: *const patterns::Pattern,
) -> *mut Arc<rows::Lines> {
    let t = &**t;
    let mut lines = lightning::fill(t, layer, &(*s).islands(), overlap, &*how);
    lines.failed |= t.failed;
    Box::into_raw(Box::new(Arc::new(lines)))
}
/// Joins lines along the outlines around them. `bounds`: left, top, right and bottom
///
/// # Safety
/// As `fast_rows`. There have to be four bounds.
#[no_mangle]
pub unsafe extern "C" fn fast_join(
    lines: *const FastShape,
    around: *const FastShape,
    bounds: *const i32,
    spacing: f64,
    anchor: f32,
    most: f32,
) -> *mut Arc<rows::Lines> {
    let (lines, around) = ((*lines).islands().shape, (*around).islands().shape);
    Box::into_raw(Box::new(join::join(&lines, &around, *(bounds as *const [i32; 4]), spacing, anchor, most)))
}
/// The same for the base of supports
///
/// # Safety
/// As `fast_join`
#[no_mangle]
pub unsafe extern "C" fn fast_hold(
    lines: *const FastShape,
    around: *const FastShape,
    bounds: *const i32,
    spacing: f64,
    gap: f64,
    first: f64,
) -> *mut Arc<rows::Lines> {
    let (lines, around) = ((*lines).islands().shape, (*around).islands().shape);
    Box::into_raw(Box::new(Arc::new(join::hold(&lines, &around, *(bounds as *const [i32; 4]), spacing, gap, first))))
}
/// Puts lines in order, and turns them so that the way between them is short
///
/// # Safety
/// As `fast_rows`
#[no_mangle]
pub unsafe extern "C" fn fast_order(lines: *const FastShape) -> *mut Arc<rows::Lines> {
    let lines = order::lines(&(*lines).islands().shape);
    Box::into_raw(Box::new(Arc::new(rows::Lines { lines, ..rows::Lines::default() })))
}
/// The order for `count` things that each begin and end at `ends`. `turns`: for each whether it can be turned around, or null.
/// `out`: twice the number of each, and one more if it is to be turned. Gives how many there are in it.
///
/// # Safety
/// All lists have to be as long as that.
#[no_mangle]
pub unsafe extern "C" fn fast_chain(
    ends: *const Pt,
    count: usize,
    turns: *const u8,
    start: *const Pt,
    out: *mut u32,
) -> usize {
    let turns = (!turns.is_null()).then(|| list(turns, count));
    let all = order::chain(list(ends, count * 2), turns, start.as_ref().copied());
    let out = std::slice::from_raw_parts_mut(out, if count == 0 { 0 } else { count });
    for (to, (k, turned)) in out.iter_mut().zip(&all) {
        *to = k * 2 + *turned as u32;
    }
    all.len().min(count)
}
/// # Safety
/// `s` has to be from one of these above.
#[no_mangle]
pub unsafe extern "C" fn fast_rows_at(s: *const Arc<rows::Lines>) -> Rows {
    let s = &**s;
    Rows {
        points: s.lines.points.as_ptr(),
        ends: s.lines.ends.as_ptr(),
        count: s.lines.ends.len(),
        outer: s.outer.points.as_ptr(),
        outer_ends: s.outer.ends.as_ptr(),
        outer_count: s.outer.ends.len(),
        holes: if s.holes.is_empty() { std::ptr::null() } else { s.holes.as_ptr() },
        spacing: s.spacing,
        failed: s.failed as i32,
    }
}
/// # Safety
/// As `fast_rows_at`, and not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_rows_free(s: *mut Arc<rows::Lines>) {
    drop(Box::from_raw(s));
}

/// An object with the slices of all its layers, or why there is none
///
/// # Safety
/// `data` has to be what `object::Source::read` reads. The meshes have to stay as long as the object.
#[no_mangle]
pub unsafe extern "C" fn fast_object_new(
    data: *const u8,
    length: usize,
    meshes: *const FastMesh,
    count: usize,
    joint: f32,
    wrong: extern "C" fn(*mut c_void, *const u8, usize),
    why: *mut c_void,
) -> *mut object::Object<'static> {
    let meshes: Vec<Mesh<'static>> = list(meshes, count).iter().map(|m| m.mesh()).collect();
    let source = object::Source::read(&mut Stream(list(data, length)), &meshes);
    match object::Object::new(source, joint) {
        Ok(o) => Box::into_raw(Box::new(o)),
        Err(e) => {
            let text = e.text();
            wrong(why, text.as_ptr(), text.len());
            std::ptr::null_mut()
        }
    }
}
/// # Safety
/// `o` has to be from `fast_object_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_object_free(o: *mut object::Object<'static>) {
    drop(Box::from_raw(o));
}
/// The next step in making an object: 1 walls. Says whether that went well, or why not.
///
/// # Safety
/// As `fast_object_free`
#[no_mangle]
pub unsafe extern "C" fn fast_object_go(
    o: *mut object::Object<'static>,
    step: i32,
    wrong: extern "C" fn(*mut c_void, *const u8, usize),
    why: *mut c_void,
) -> i32 {
    went((*o).go(step), wrong, why)
}
fn went(r: Result<(), object::Trouble>, wrong: extern "C" fn(*mut c_void, *const u8, usize), why: *mut c_void) -> i32 {
    if let Err(e) = &r {
        let text = e.text();
        wrong(why, text.as_ptr(), text.len());
    }
    r.is_ok() as i32
}
/// Supports: see `object::Object::hold`
///
/// # Safety
/// As `fast_object_free`
#[no_mangle]
pub unsafe extern "C" fn fast_object_hold(
    o: *mut object::Object<'static>,
    spacing: *mut f64,
    touches: i32,
    wrong: extern "C" fn(*mut c_void, *const u8, usize),
    why: *mut c_void,
) -> i32 {
    let first = Mutex::new(*spacing);
    let made = (*o).hold(&first, touches != 0);
    *spacing = first.into_inner().unwrap_or_default();
    went(made, wrong, why)
}
/// What curls up, and which walls hang over: see `object::Object::hang`
///
/// # Safety
/// As `fast_object_free`. `some` has to have one for each region.
#[no_mangle]
pub unsafe extern "C" fn fast_object_hang(
    o: *mut object::Object<'static>,
    curl: i32,
    some: *const u8,
    wrong: extern "C" fn(*mut c_void, *const u8, usize),
    why: *mut c_void,
) -> i32 {
    let some: Vec<bool> = list(some, (*o).source.regions.len()).iter().map(|s| *s != 0).collect();
    went((*o).hang(curl != 0, &some), wrong, why)
}
/// # Safety
/// As `fast_object_free`
#[no_mangle]
pub unsafe extern "C" fn fast_object_tell(
    o: *const object::Object<'static>,
    what: i32,
    take: extern "C" fn(*mut c_void, usize, *const u8, usize),
    ctx: *mut c_void,
) -> usize {
    let all = (*o).tell(what);
    for (k, l) in all.iter().enumerate() {
        take(ctx, k, l.as_ptr(), l.len());
    }
    all.len()
}
/// What curls up in each layer: see `hang::curls`. `take` gets it with the number of the layer.
///
/// # Safety
/// `data` has to be a list of what `hang::Layer::read` reads.
#[no_mangle]
pub unsafe extern "C" fn fast_curls(
    data: *const u8,
    length: usize,
    support: i32,
    take: extern "C" fn(*mut c_void, usize, *const hang::Curl, usize),
    ctx: *mut c_void,
) {
    let layers = Stream(list(data, length)).list(hang::Layer::read);
    for (i, c) in hang::curls(&layers, support != 0).iter().enumerate() {
        take(ctx, i, c.as_ptr(), c.len());
    }
}
/// Walls in pieces that each hang over by as much: see `hang::Under`. `take` gets all pieces, and how many each line has.
///
/// # Safety
/// `data` has to be what `hang::Under::read` reads, and then a list of what `print::Part::read` reads.
#[no_mangle]
pub unsafe extern "C" fn fast_split(
    data: *const u8,
    length: usize,
    take: extern "C" fn(*mut c_void, *const Pt, *const u32, *const [f32; 3], *const u32),
    ctx: *mut c_void,
) {
    let mut s = Stream(list(data, length));
    let under = hang::Under::read(&mut s);
    let parts = s.list(|s| print::Part::read(s, &mut 0));
    let mut all = Shape::default();
    let mut over = vec![];
    let mut counts = vec![];
    for l in under.pieces(&parts) {
        for l in &l {
            all.push(&l.points);
            over.push(l.over.unwrap_or_default());
        }
        counts.push(l.len() as u32);
    }
    take(ctx, all.points.as_ptr(), all.ends.as_ptr(), over.as_ptr(), counts.as_ptr());
}

/// Lines of plastic for C++: see `FastPlastic` in fast_more.h
#[derive(Default)]
pub struct Flattened {
    parts: Vec<[i32; 2]>,
    how: Vec<How>,
    ends: Vec<u32>,
    points: Vec<Pt>,
    fill: Shape,
    holes: Vec<u8>,
    counts: Vec<[u32; 3]>,
    failed: i32,
}
impl Flattened {
    fn path(&mut self, p: &plastic::Path) {
        self.points.extend(&p.points);
        self.ends.push(self.points.len() as u32);
        self.how.push(p.how);
    }
    fn add(&mut self, e: &Plastic) {
        match e {
            Plastic::Path(p, turns) => {
                self.parts.push([0, *turns as i32]);
                self.path(p);
            }
            Plastic::Row(p) => {
                self.parts.push([1, p.len() as i32]);
                p.iter().for_each(|p| self.path(p));
            }
            Plastic::Loop(p, inner) => {
                self.parts.push([2 + *inner as i32, p.len() as i32]);
                p.iter().for_each(|p| self.path(p));
            }
            Plastic::All(all, sortable) => {
                self.parts.push([4 + *sortable as i32, all.len() as i32]);
                all.iter().for_each(|e| self.add(e));
            }
        }
    }
}
#[repr(C)]
pub struct PlasticAt {
    parts: *const [i32; 2],
    count: usize,
    how: *const How,
    ends: *const u32,
    paths: usize,
    points: *const Pt,
    counts: *const [u32; 3],
    fill: FastShape,
    failed: i32,
}
/// The walls of the surfaces of a region: see `perimeters::make`. `more`: how many walls more each of the `surfaces` has.
/// `lower`, `upper`: the layers next to it, or null. `regions`: parts of the surfaces with a skin of their own
///
/// # Safety
/// As `fast_rows`, with a number in `more` for each island of `surfaces`
#[no_mangle]
pub unsafe extern "C" fn fast_perimeters(
    surfaces: *const FastShape,
    more: *const i32,
    lower: *const FastShape,
    upper: *const FastShape,
    regions: *const FastShape,
    fuzzy: *const Fuzzy,
    count: usize,
    s: *const perimeters::Settings,
) -> *mut Flattened {
    let all = (*surfaces).islands();
    let surfaces: Vec<_> = all.each().map(|r| all.some(r)).collect();
    let more = list(more, surfaces.len());
    let surfaces: Vec<_> = surfaces.into_iter().zip(more.iter().copied()).collect();
    let (lower, upper) = (lower.as_ref().map(|l| l.islands()), upper.as_ref().map(|u| u.islands()));
    let regions: Vec<_> = list(regions, count).iter().zip(list(fuzzy, count)).map(|(r, f)| (r.islands(), *f)).collect();
    let made = perimeters::make(&surfaces, lower.as_ref(), upper.as_ref(), &regions, &*s);
    let mut out = Flattened::default();
    match &*made {
        Ok(m) => {
            m.walls.iter().chain(&m.gaps).for_each(|e| out.add(e));
            out.fill = m.fill.shape.clone();
            out.holes = m.fill.hole.clone();
            out.counts = m.ends.clone();
        }
        Err(TooThin::Spacing) => out.failed = 1,
        Err(TooThin::Flow) => out.failed = 2,
    }
    Box::into_raw(Box::new(out))
}
/// One line whose width changes as paths: see `plastic::pieces`
///
/// # Safety
/// `line` has to be one line as `fast_ensure_end` takes them.
#[no_mangle]
pub unsafe extern "C" fn fast_pieces(
    line: *const FastThick,
    role: u16,
    flow: *const Flow,
    step: f32,
    merge: f32,
    wall: i32,
) -> *mut Flattened {
    let l = &*line;
    let n = *l.ends as usize;
    let points = list(l.points, n).to_vec();
    let thick = ensure::Thick { points, width: list(l.width, (n - 1) * 2).to_vec(), ends: [false; 2] };
    let mut out = Flattened::default();
    match plastic::pieces(&thick, role, &*flow, step, merge, wall) {
        Ok(p) => out.add(&Plastic::Row(p)),
        Err(TooThin::Spacing) => out.failed = 1,
        Err(TooThin::Flow) => out.failed = 2,
    }
    Box::into_raw(Box::new(out))
}
/// # Safety
/// `s` has to be from one of the two above.
#[no_mangle]
pub unsafe extern "C" fn fast_plastic_at(s: *const Flattened) -> PlasticAt {
    let s = &*s;
    PlasticAt {
        parts: s.parts.as_ptr(),
        count: s.parts.len(),
        how: s.how.as_ptr(),
        ends: s.ends.as_ptr(),
        paths: s.ends.len(),
        points: s.points.as_ptr(),
        counts: s.counts.as_ptr(),
        fill: FastShape {
            points: s.fill.points.as_ptr(),
            ends: s.fill.ends.as_ptr(),
            holes: s.holes.as_ptr(),
            kinds: std::ptr::null(),
            count: s.fill.ends.len(),
            islands: 0,
        },
        failed: s.failed,
    }
}
/// # Safety
/// As `fast_plastic_at`, and not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_plastic_free(s: *mut Flattened) {
    drop(Box::from_raw(s));
}

/// `faces`: a mesh for each colour, or null
#[repr(C)]
pub struct FastBody {
    place: slices::Place,
    mesh: FastMesh,
    faces: *const FastMesh,
}
/// Painted parts of layers: see `painted::parts`. Gives them for each layer, and there for each colour but the first.
///
/// # Safety
/// `layers`, `zs` and `region_ends` have to be `count` long, and `regions` as the last of these says.
#[no_mangle]
pub unsafe extern "C" fn fast_painted(
    layers: *const FastShape,
    zs: *const f32,
    count: usize,
    regions: *const painted::Region,
    region_ends: *const u32,
    bodies: *const FastBody,
    body_count: usize,
    how: *const painted::Settings,
) -> *mut Vec<Layer> {
    let how = &*how;
    let layers: Vec<Islands> = list(layers, count).iter().map(|s| s.islands()).collect();
    let ends = list(region_ends, count);
    let all = list(regions, ends.last().map_or(0, |e| *e as usize));
    let from = |k: usize| if k == 0 { 0 } else { ends[k - 1] as usize };
    let regions: Vec<&[painted::Region]> = (0..count).map(|k| &all[from(k)..ends[k] as usize]).collect();
    let faces = |b: &FastBody| if b.faces.is_null() { 0 } else { how.colors };
    let body = |b: &'static FastBody| painted::Body {
        place: b.place,
        mesh: b.mesh.mesh(),
        faces: list(b.faces, faces(b)).iter().map(|m| m.mesh()).collect(),
    };
    let bodies: Vec<painted::Body> = list(bodies, body_count).iter().map(body).collect();
    let found = painted::parts(&layers, &regions, list(zs, count), &bodies, how);
    let layer = |islands: Islands| Layer { islands, colors: vec![] };
    Box::into_raw(Box::new(found.into_iter().flatten().map(layer).collect()))
}
/// Beams that hold materials together: see `beams.rs`. `slices`: those of all regions of all layers. Gives them all changed.
///
/// # Safety
/// `slices` has to be `count` long, and `regions` as `how` says.
#[no_mangle]
pub unsafe extern "C" fn fast_beams(
    slices: *const FastShape,
    count: usize,
    regions: *const beams::Region,
    how: *const beams::Settings,
) -> *mut Vec<Layer> {
    let mut all: Vec<Islands> = list(slices, count).iter().map(|s| s.islands()).collect();
    beams::beams(&mut all, list(regions, (*how).regions), &*how);
    Box::into_raw(Box::new(all.into_iter().map(|islands| Layer { islands, colors: vec![] }).collect()))
}

/// Gives text to C++, which copies it
type TakeText = extern "C" fn(*mut c_void, *const u8, usize);
#[repr(C)]
pub struct FastCooling {
    /// For each number that a nozzle can have, and the numbers of those that print
    nozzles: *const cooling::Nozzle,
    nozzle_count: usize,
    used: *const u32,
    used_count: usize,
    change: *const u8,
    change_length: usize,
    filament: i32,
    relative: i32,
    remarks: i32,
    fan: cooling::Fan,
    layer: i32,
}
/// Slows a layer down so that it can cool: see `cooling.rs`
///
/// # Safety
/// All have to be as long as it says next to them.
#[no_mangle]
pub unsafe extern "C" fn fast_cooling(
    text: *const u8,
    length: usize,
    how: *const FastCooling,
    state: *mut cooling::State,
    take: TakeText,
    ctx: *mut c_void,
) {
    let h = &*how;
    let how = cooling::How {
        nozzles: list(h.nozzles, h.nozzle_count),
        used: list(h.used, h.used_count),
        change: std::str::from_utf8(list(h.change, h.change_length)).unwrap_or("T"),
        filament: h.filament as u8,
        relative: h.relative != 0,
        remarks: h.remarks != 0,
        fan: h.fan,
    };
    let out = cooling::cool(list(text, length), &how, &mut *state, h.layer);
    take(ctx, out.as_ptr(), out.len());
}

/// # Safety
/// `filaments` has to be `count` long.
#[no_mangle]
pub unsafe extern "C" fn fast_pressure_new(
    rise: f64,
    fall: f64,
    filaments: *const f64,
    count: usize,
    relative: i32,
) -> *mut Pressure {
    Box::into_raw(Box::new(Pressure::new(rise, fall, list(filaments, count), relative != 0)))
}
/// # Safety
/// `p` has to be from `fast_pressure_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_pressure_free(p: *mut Pressure) {
    drop(Box::from_raw(p));
}
/// # Safety
/// `p` has to be from `fast_pressure_new`, and `text` null or `length` long.
#[no_mangle]
pub unsafe extern "C" fn fast_pressure(
    p: *mut Pressure,
    text: *const u8,
    length: usize,
    give: i32,
    take: TakeText,
    ctx: *mut c_void,
) -> i32 {
    let text = (!text.is_null()).then(|| list(text, length));
    match (*p).layer(text, give != 0) {
        Ok(out) => take(ctx, out.as_ptr(), out.len()),
        Err(_) => return 0,
    }
    1
}
#[no_mangle]
pub extern "C" fn fast_spiral_new(z: f32, filament: i32, relative: i32, reach: f32) -> *mut Spiral {
    let reader = Reader { at: [0.0, 0.0, z, 0.0, 0.0], filament: filament as u8, relative: relative != 0 };
    Box::into_raw(Box::new(Spiral::new(reader, reach)))
}
/// # Safety
/// `s` has to be from `fast_spiral_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_spiral_free(s: *mut Spiral) {
    drop(Box::from_raw(s));
}
/// # Safety
/// `s` has to be from `fast_spiral_new`, and `text` `length` long.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn fast_spiral(
    s: *mut Spiral,
    text: *const u8,
    length: usize,
    on: i32,
    first: i32,
    last: i32,
    take: TakeText,
    ctx: *mut c_void,
) {
    let out = (*s).layer(list(text, length), on != 0, first != 0, last != 0);
    take(ctx, out.as_ptr(), out.len());
}

/// # Safety
/// `texts` and `lengths` have to be `count` long, and each text as long as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_replace_new(
    texts: *const *const u8,
    lengths: *const usize,
    count: usize,
    take: TakeText,
    ctx: *mut c_void,
) -> *mut Replace {
    let all: Vec<&[u8]> = list(texts, count).iter().zip(list(lengths, count)).map(|(t, n)| list(*t, *n)).collect();
    match Replace::new(&all) {
        Ok(r) => Box::into_raw(Box::new(r)),
        Err(e) => {
            take(ctx, e.as_ptr(), e.len());
            std::ptr::null_mut()
        }
    }
}
/// # Safety
/// `r` has to be from `fast_replace_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_replace_free(r: *mut Replace) {
    drop(Box::from_raw(r));
}
/// # Safety
/// `r` has to be from `fast_replace_new`, and `text` `length` long.
#[no_mangle]
pub unsafe extern "C" fn fast_replace(
    r: *const Replace,
    text: *const u8,
    length: usize,
    take: TakeText,
    ctx: *mut c_void,
) -> i32 {
    let done = (*r).layer(list(text, length));
    let fine = done.is_ok() as i32;
    let out = done.unwrap_or_else(String::into_bytes);
    take(ctx, out.as_ptr(), out.len());
    fine
}

/// # Safety
/// All have to be as long as it says next to them.
#[no_mangle]
pub unsafe extern "C" fn fast_estimate_new(
    set: *const estimate::Settings,
    nozzles: *const estimate::Nozzle,
    count: usize,
    loads: *const f32,
    load_count: usize,
    unloads: *const f32,
    unload_count: usize,
) -> *mut Estimate {
    let (loads, unloads) = (list(loads, load_count), list(unloads, unload_count));
    Box::into_raw(Box::new(Estimate::new(*set, list(nozzles, count), loads, unloads)))
}
/// # Safety
/// `e` has to be from `fast_estimate_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_estimate_free(e: *mut Estimate) {
    drop(Box::from_raw(e));
}
/// # Safety
/// `e` has to be from `fast_estimate_new`, and `text` `length` long.
#[no_mangle]
pub unsafe extern "C" fn fast_estimate(e: *mut Estimate, text: *const u8, length: usize) {
    (*e).feed(list(text, length));
}
#[repr(C)]
pub struct FastDone {
    times: [f64; 2],
    first_layers: [f32; 2],
    /// For each nozzle, less than nothing if it did not come up: all, for the wipe tower and flushed, in mm³
    used: *const f64,
    tower: *const f64,
    flush: *const f64,
    /// For each nozzle: mm, cm³, g and what it costs
    filament: [*const f64; 4],
    grams: f64,
    cost: f64,
    moves: *const estimate::Move,
    move_count: usize,
}
/// The end: `take` gets the G-code with times in it, and `wrong` the lines that change to tools that there are not, before `done`
/// gets the rest.
///
/// # Safety
/// `e` has to be from `fast_estimate_new`, and `text` `length` long.
#[no_mangle]
pub unsafe extern "C" fn fast_estimate_end(
    e: *mut Estimate,
    text: *const u8,
    length: usize,
    take: TakeText,
    wrong: TakeText,
    done: extern "C" fn(*mut c_void, *const FastDone),
    ctx: *mut c_void,
) {
    let d = (*e).finish(list(text, length));
    take(ctx, d.text.as_ptr(), d.text.len());
    if !d.wrong.is_empty() {
        wrong(ctx, d.wrong.as_ptr(), d.wrong.len());
    }
    let moves = (*e).moves();
    let all = FastDone {
        times: d.times,
        first_layers: d.first_layers,
        used: d.used.as_ptr(),
        tower: d.tower.as_ptr(),
        flush: d.flush.as_ptr(),
        filament: [0, 1, 2, 3].map(|k: usize| d.filament[k].as_ptr()),
        grams: d.grams,
        cost: d.cost,
        moves: moves.as_ptr(),
        move_count: moves.len(),
    };
    done(ctx, &all);
}

/// # Safety
/// `set` has to be as it says, and the lists as long as it says next to them.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_new(
    set: *const tower::Settings,
    bed: *const [f64; 2],
    bed_count: usize,
    volumes: *const f32,
    volume_count: usize,
    tool: u32,
) -> *mut Tower {
    Box::into_raw(Box::new(Tower::new(*set, list(bed, bed_count), list(volumes, volume_count), tool as usize)))
}
/// # Safety
/// `t` has to be from `fast_tower_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_free(t: *mut Tower) {
    drop(Box::from_raw(t));
}
/// # Safety
/// `t` has to be from `fast_tower_new`. All of these come before `fast_tower_prime`.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_material(
    t: *mut Tower,
    m: *const tower::Material,
    name: *const u8,
    name_length: usize,
    ramming: *const u8,
    ramming_length: usize,
) {
    (*t).material(&*m, list(name, name_length), list(ramming, ramming_length));
}
#[repr(C)]
pub struct FastChange {
    z: f32,
    height: f32,
    time: f32,
    start: tower::P,
    end: tower::P,
    priming: i32,
    from: i32,
    to: i32,
    forced: i32,
    text: *const u8,
    length: usize,
    lines: *const tower::Line,
    line_count: usize,
    wipe: *const tower::P,
    wipe_count: usize,
}
type TakeChange = extern "C" fn(*mut c_void, usize, *const FastChange);
fn give(c: &tower::Change, layer: usize, take: TakeChange, ctx: *mut c_void) {
    let out = FastChange {
        z: c.z,
        height: c.height,
        time: c.time,
        start: c.start,
        end: c.end,
        priming: c.priming as i32,
        from: c.from,
        to: c.to,
        forced: c.forced as i32,
        text: c.text.as_ptr(),
        length: c.text.len(),
        lines: c.lines.as_ptr(),
        line_count: c.lines.len(),
        wipe: c.wipe.as_ptr(),
        wipe_count: c.wipe.len(),
    };
    take(ctx, layer, &out);
}
/// # Safety
/// `t` has to be from `fast_tower_new`, and know all `tools`.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_prime(
    t: *mut Tower,
    height: f32,
    tools: *const u32,
    count: usize,
    take: TakeChange,
    ctx: *mut c_void,
) {
    (*t).prime(height, list(tools, count)).iter().for_each(|c| give(c, 0, take, ctx));
}
/// # Safety
/// `t` has to be from `fast_tower_new`, and know both tools.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_plan(t: *mut Tower, z: f32, height: f32, from: u32, to: u32, volume: f32) {
    (*t).plan(z, height, from as usize, to as usize, volume);
}
#[repr(C)]
pub struct FastTowerDone {
    depth: f32,
    brim: f32,
    height: f32,
    swaps: i32,
    finished: i32,
}
unsafe fn state(t: *const Tower) -> FastTowerDone {
    let t = &*t;
    FastTowerDone {
        depth: t.depth,
        brim: t.real_brim,
        height: t.tall,
        swaps: t.swaps as i32,
        finished: t.finished as i32,
    }
}
/// `depths` gets heights from which on the tower is only so deep.
///
/// # Safety
/// `t` has to be from `fast_tower_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_generate(
    t: *mut Tower,
    take: TakeChange,
    depths: extern "C" fn(*mut c_void, *const tower::P, usize),
    ctx: *mut c_void,
) -> FastTowerDone {
    for (layer, all) in (*t).generate().iter().enumerate() {
        all.iter().for_each(|c| give(c, layer, take, ctx));
    }
    let d = (*t).depths();
    depths(ctx, d.as_ptr(), d.len());
    state(t)
}
/// The end, which takes the filament out, on a layer of its own if `above`. `used` gets for each height how much of each filament has
/// gone into the tower by then.
///
/// # Safety
/// `t` has to be from `fast_tower_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_end(
    t: *mut Tower,
    above: i32,
    z: f32,
    height: f32,
    take: TakeChange,
    used: extern "C" fn(*mut c_void, f32, *const f32, usize),
    ctx: *mut c_void,
) -> FastTowerDone {
    if above != 0 {
        (*t).set_layer(z, height);
    }
    give(&(*t).tool_change(None), 0, take, ctx);
    (*t).used_until.iter().for_each(|(z, u)| used(ctx, *z, u.as_ptr(), u.len()));
    state(t)
}
/// How wide the cone under a tower is, and how much less so along x
///
/// # Safety
/// `out` has to have room for two.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_cone(width: f64, height: f64, depth: f64, angle: f64, out: *mut f64) {
    let (r, wide) = tower::cone(width, height, depth, angle);
    *out = r;
    *out.add(1) = wide;
}
/// `out` has to have room for as many as the matrix has. Gives how many there are of them.
///
/// # Safety
/// `matrix` has to be `count` long, and `least` as well as `own`, if there is one, `materials`.
#[no_mangle]
pub unsafe extern "C" fn fast_tower_volumes(
    matrix: *const f64,
    count: usize,
    one_nozzle: i32,
    own: *const f64,
    least: *const f64,
    materials: usize,
    out: *mut f32,
) -> usize {
    let own = (!own.is_null()).then(|| list(own, materials));
    let all = tower::volumes(list(matrix, count), one_nozzle != 0, own, list(least, materials));
    std::ptr::copy_nonoverlapping(all.as_ptr(), out, all.len());
    all.len()
}

#[repr(C)]
pub struct FastBrimObject {
    /// What it has on the first layer, for each region
    regions: *const FastShape,
    region_count: usize,
    /// Where each copy is
    copies: *const Pt,
    copy_count: usize,
    width: f64,
    apart: f64,
    place: i32,
    some: i32,
}
/// The lines of the brim, with `holes` for rings, and as `outer` where it is. `skirt`: the innermost ring and the outermost one, if
/// they can be in the way, or null
///
/// # Safety
/// The lists have to be as long as it says next to them.
#[no_mangle]
pub unsafe extern "C" fn fast_brim(
    objects: *const FastBrimObject,
    count: usize,
    spacing: f32,
    resolution: f64,
    skirt: *const FastShape,
    skirt_spacing: f32,
) -> *mut Arc<rows::Lines> {
    let of = |o: &FastBrimObject| {
        let regions: Vec<Shape> = list(o.regions, o.region_count).iter().map(|s| s.islands().shape).collect();
        Object {
            place: brim::Where::of(o.place),
            width: o.width,
            apart: o.apart,
            some: o.some != 0,
            at: list(o.copies, o.copy_count).to_vec(),
            layer: brim::bottom(&regions),
        }
    };
    let all: Vec<Object> = list(objects, count).iter().map(of).collect();
    let skirt = (!skirt.is_null()).then(|| {
        let s = (*skirt).islands().shape;
        ([s.get(0).to_vec(), s.get(1).to_vec()], skirt_spacing)
    });
    let spacing_nm = crate::geo::whole32(rows::scale(spacing as f64));
    let l = brim::brim(&all, &Brim { spacing, spacing_nm, resolution, skirt });
    Box::into_raw(Box::new(Arc::new(rows::Lines {
        lines: l.lines,
        outer: l.area,
        holes: l.rings,
        ..Default::default()
    })))
}
/// The rings of a skirt, and as `outer` the outline of all of it
///
/// # Safety
/// The lists have to be as long as it says next to them.
#[no_mangle]
pub unsafe extern "C" fn fast_skirt(
    points: *const Pt,
    count: usize,
    rings: usize,
    apart: f64,
    spacing: f32,
    least: f64,
    flow: *const f64,
    nozzles: usize,
) -> *mut Arc<rows::Lines> {
    let how = Skirt { count: rings, apart, spacing, least, flow: list(flow, nozzles) };
    let (lines, outer) = brim::skirt(list(points, count), &how);
    Box::into_raw(Box::new(Arc::new(rows::Lines { lines, outer, ..Default::default() })))
}

/// What is known about an object that gets supports
#[derive(Default)]
pub struct Supported {
    levels: Vec<supports::Level>,
}
#[no_mangle]
pub extern "C" fn fast_supports_new() -> *mut Supported {
    Box::into_raw(Box::default())
}
/// # Safety
/// `s` has to be from `fast_supports_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_supports_free(s: *mut Supported) {
    drop(Box::from_raw(s));
}
/// The next layer of the object
///
/// # Safety
/// `s` has to be from `fast_supports_new`, and the shapes as they say.
#[no_mangle]
pub unsafe extern "C" fn fast_supports_level(
    s: *mut Supported,
    z: f64,
    height: f64,
    bridging: i32,
    slices: *const FastShape,
    enforced: *const FastShape,
    blocked: *const FastShape,
) {
    let mut l = supports::Level { z, height, bridging: bridging != 0, ..Default::default() };
    l.slices = (*slices).islands();
    l.enforced = (*enforced).islands().shape;
    l.blocked = (*blocked).islands().shape;
    (*s).levels.push(l);
}
#[repr(C)]
pub struct FastSupportRegion {
    slices: FastShape,
    tops: FastShape,
    bridges: FastShape,
    /// For each of the bridges whether it has a direction
    directed: *const u8,
    directed_count: usize,
    walls: FastShape,
    wall_width: *const f32,
    all_walls: FastShape,
    loose: FastShape,
    thick: f64,
    nozzle: f32,
    bridge_width: f32,
    width: i32,
    overhangs: i32,
}
/// A region of the last layer
///
/// # Safety
/// `s` has to be from `fast_supports_new` and have a layer, and the shapes as they say.
#[no_mangle]
pub unsafe extern "C" fn fast_supports_region(s: *mut Supported, r: *const FastSupportRegion) {
    let r = &*r;
    let walls = r.walls.islands().shape;
    let new = supports::Region {
        slices: r.slices.islands().shape,
        tops: r.tops.islands().shape,
        bridges: r.bridges.islands(),
        directed: list(r.directed, r.directed_count).to_vec(),
        width: r.width,
        thick: r.thick,
        overhangs: r.overhangs != 0,
        wall_width: list(r.wall_width, walls.ends.len()).to_vec(),
        walls,
        all_walls: r.all_walls.islands().shape,
        loose: r.loose.islands().shape,
        nozzle: r.nozzle,
        bridge_width: r.bridge_width,
    };
    if let Some(l) = (*s).levels.last_mut() {
        l.regions.push(new);
    }
}
#[repr(C)]
pub struct FastSupportLayer {
    z: f64,
    bottom: f64,
    height: f64,
    kind: i32,
    /// The layers of the object that it touches, or -1
    above: i32,
    below: i32,
    bridging: i32,
    area: Lines,
    /// Null where there is none
    more: [*const Lines; 3],
}
/// Outlines or lines that Rust keeps
#[repr(C)]
pub struct Lines {
    points: *const Pt,
    ends: *const u32,
    count: usize,
}
impl Lines {
    /// # Safety
    /// The lists have to be as long as they say.
    unsafe fn parts(&self) -> Vec<&[Pt]> {
        let ends = list(self.ends, self.count);
        let points = list(self.points, ends.last().map_or(0, |e| *e as usize));
        let from = [0].into_iter().chain(ends.iter().map(|e| *e as usize));
        from.zip(ends).map(|(a, b)| &points[a..*b as usize]).collect()
    }
}
fn lines(s: &Shape) -> Lines {
    Lines { points: s.points.as_ptr(), ends: s.ends.as_ptr(), count: s.ends.len() }
}
/// Finds where supports go. `fast_support_parts_print` makes lines of it.
///
/// # Safety
/// `s` has to be from `fast_supports_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_supports_make(s: *const Supported, set: *const supports::Settings) -> *mut Parts {
    let mut out = Parts::default();
    let [tops, bottoms, between] = Supports::new(&*set, &(*s).levels).make();
    for (layers, to) in [(tops, 0), (bottoms, 1), (between, 2)] {
        for l in layers {
            let k = out.add(l);
            out.list(to).push(k);
        }
    }
    Box::into_raw(Box::new(out))
}
/// The same for supports that branch, or null if there are none. `blocked`: where the user wants none, without what is painted.
/// `spacing`: see `Parts::print`. `dense`: whether dense layers have to be found
///
/// # Safety
/// `s` has to be from `fast_supports_new`, and `blocked` as long as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_supports_grow(
    s: *const Supported,
    set: *const tree_space::Settings,
    lines: *const support_lines::Settings,
    blocked: *const FastShape,
    count: usize,
    spacing: *mut f64,
    dense: *mut i32,
) -> *mut Parts {
    let blocked = list(blocked, count).iter().map(|b| b.islands().shape).collect();
    let first = Mutex::new(*spacing);
    let made = trees::make(&tree_space::Set::new(*set), &*lines, &(*s).levels, blocked, &first);
    *spacing = first.into_inner().unwrap_or_default();
    match made {
        Some((parts, find)) => {
            *dense = find as i32;
            Box::into_raw(Box::new(parts))
        }
        None => std::ptr::null_mut(),
    }
}
/// # Safety
/// `p` has to be from one of the two above, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_support_parts_free(p: *mut Parts) {
    drop(Box::from_raw(p));
}
/// How many there are in a list
///
/// # Safety
/// `p` has to be from one of these.
#[no_mangle]
pub unsafe extern "C" fn fast_support_parts_count(p: *mut Parts, of: i32) -> usize {
    (*p).list(of).len()
}
type TakeSupport = extern "C" fn(*mut c_void, i32, *const FastSupportLayer);
/// Shows all layers of the lists.
///
/// # Safety
/// `p` has to be from one of these.
#[no_mangle]
pub unsafe extern "C" fn fast_support_parts_each(p: *mut Parts, take: TakeSupport, ctx: *mut c_void) {
    for to in 0..5 {
        for k in (*p).list(to).clone() {
            let l = &(&(*p).all)[k];
            let some = [&l.contact, &l.overhang, &l.enforced].map(|s| s.as_ref().map(lines));
            let out = FastSupportLayer {
                z: l.z,
                bottom: l.bottom,
                height: l.height,
                kind: l.kind,
                above: l.above.map_or(-1, |k| k as i32),
                below: l.below.map_or(-1, |k| k as i32),
                bridging: l.bridging as i32,
                area: lines(&l.area),
                more: some.each_ref().map(|s| s.as_ref().map_or(std::ptr::null(), |s| s as *const Lines)),
            };
            take(ctx, to, &out);
        }
    }
}
/// A layer of supports as it is printed. `held`: its lines, and as `fill` where it is. Belongs to who takes it.
#[repr(C)]
pub struct FastSupportPrinted {
    id: usize,
    height: f64,
    z: f64,
    held: *mut Flattened,
}
type TakePrinted = extern "C" fn(*mut c_void, *const FastSupportPrinted);
/// Lines for supports. `below`: the first layer of the object. `dense`: whether dense layers have to be found. `spacing`: see
/// `Parts::print`; it is changed when it was 0. Gives 1 or 2 where lines are too thin.
///
/// # Safety
/// `p` has to be from one of these, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_support_parts_print(
    p: *mut Parts,
    set: *const support_lines::Settings,
    below: *const FastShape,
    dense: i32,
    spacing: *mut f64,
    take: TakePrinted,
    ctx: *mut c_void,
) -> i32 {
    let mut p = *Box::from_raw(p);
    if dense != 0 {
        p.make_dense(&*set);
    }
    p.make_raft(&*set, &(*below).islands());
    let first = Mutex::new(*spacing);
    let made = p.print(&*set, &first);
    *spacing = first.into_inner().unwrap_or_default();
    let made = match made {
        Ok(m) => m,
        Err(TooThin::Spacing) => return 1,
        Err(TooThin::Flow) => return 2,
    };
    for l in made {
        let mut held = Flattened::default();
        l.lines.iter().for_each(|e| held.add(e));
        held.fill = l.islands.shape;
        held.holes = l.islands.hole;
        let held = Box::into_raw(Box::new(held));
        take(ctx, &FastSupportPrinted { id: l.id, height: l.height, z: l.z, held });
    }
    0
}

/// `Seams::Placer` for one object: see `seams.rs`
pub struct SeamsHeld {
    object: Option<seams::Object>,
    wanted: Vec<sight::Body>,
    unwanted: Vec<sight::Body>,
    made: Option<Arc<seams::Placed>>,
}
#[repr(C)]
pub struct FastSeamsHow {
    turn: slices::Place,
    foot: f64,
    /// 0 random, 1 nearest, 2 aligned, 3 rear
    place: i32,
    staggered: i32,
    thick_bridges: i32,
}
/// # Safety
/// `how` has to be valid.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_new(how: *const FastSeamsHow) -> *mut SeamsHeld {
    use seams::Where::*;
    let h = &*how;
    let object = seams::Object {
        place: [Random, Nearest, Aligned, Rear][h.place as usize],
        turn: h.turn,
        volumes: vec![],
        painted: Default::default(),
        layers: vec![],
        counts: vec![],
        foot: h.foot,
        staggered: h.staggered != 0,
        thick_bridges: h.thick_bridges != 0,
    };
    Box::into_raw(Box::new(SeamsHeld { object: Some(object), wanted: vec![], unwanted: vec![], made: None }))
}
/// # Safety
/// `s` has to be from `fast_seams_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_free(s: *mut SeamsHeld) {
    drop(Box::from_raw(s));
}
/// `kind`: 0 part of the model, 1 what is taken away from it, 2 and 3 where seams are wanted and where not
///
/// # Safety
/// `s` has to be from `fast_seams_new`, and the lists as long as they say.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_body(
    s: *mut SeamsHeld,
    kind: i32,
    place: *const slices::Place,
    mesh: *const FastMesh,
) {
    let (s, m) = (&mut *s, (*mesh).mesh());
    let Some(object) = &mut s.object else { return };
    let body = sight::Body { corners: m.corners.to_vec(), faces: m.faces.to_vec() };
    match kind {
        2 => s.wanted.push(body.moved(&*place)),
        3 => s.unwanted.push(body.moved(&*place)),
        _ => object.volumes.push(sight::Volume { body, place: *place, cuts: kind == 1 }),
    }
}
#[repr(C)]
pub struct FastWall {
    width: f64,
    /// How many paths it has
    paths: u32,
    island: u32,
    /// 0 a path, 1 several that go on without a gap, 2 a loop
    kind: i32,
}
#[repr(C)]
pub struct FastWalls {
    height: f64,
    z: f64,
    /// 0: on nothing, 1: on the layer before, 2: on `below`
    on: i32,
    /// Of all walls, inner ones too
    count: u32,
    below: FastShape,
    slices: FastShape,
    islands: FastShape,
    walls: *const FastWall,
    wall_count: usize,
    paths: Lines,
    /// For each path whether it is a bridge
    bridges: *const u8,
}
/// # Safety
/// `s` has to be from `fast_seams_new`, and the lists as long as they say.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_layer(s: *mut SeamsHeld, l: *const FastWalls) {
    use seam_points::{Below, Kind, Layer, Wall};
    let (Some(o), l) = (&mut (*s).object, &*l) else { return };
    let mut paths = l.paths.parts().into_iter().zip(list(l.bridges, l.paths.count)).map(|(p, b)| (p, *b != 0));
    let walls = list(l.walls, l.wall_count).iter().map(|w| {
        let some: Vec<_> = paths.by_ref().take(w.paths as usize).collect();
        Wall::new(w.island, w.width, [Kind::Path, Kind::Row, Kind::Loop][w.kind as usize], &some)
    });
    o.layers.push(Layer {
        height: l.height,
        z: l.z,
        below: match l.on {
            0 => Below::Nothing,
            1 => Below::Last,
            _ => Below::Other(l.below.islands().shape),
        },
        slices: l.slices.islands().shape,
        islands: l.islands.islands(),
        walls: walls.collect(),
    });
    o.counts.push(l.count);
}
/// Works out all that can be known before the first line is written.
///
/// # Safety
/// `s` has to be from `fast_seams_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_make(s: *mut SeamsHeld) {
    let s = &mut *s;
    let Some(mut object) = s.object.take() else { return };
    object.painted = seam_points::Painted {
        wanted: seams::paint(std::mem::take(&mut s.wanted)),
        unwanted: seams::paint(std::mem::take(&mut s.unwanted)),
    };
    s.made = Some(Arc::new(seams::Placed::new(object)));
}
#[repr(C)]
pub struct FastLoop {
    paths: Lines,
    last: Pt,
    width: f32,
    role: u16,
    flipped: u16,
}
#[repr(C)]
pub struct FastSeam {
    from: Pt,
    to: Pt,
    before_to: usize,
    scarf: i32,
}
/// Where a loop begins, or its scarf
///
/// # Safety
/// `fast_seams_make` has to be done, and the lists as long as they say.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_place(
    s: *const SeamsHeld,
    layer: usize,
    l: *const FastLoop,
    how: *const seams::ScarfHow,
) -> FastSeam {
    let (s, l) = (&*s, &*l);
    let own = seams::Loop { paths: l.paths.parts(), role: l.role, width: l.width, flipped: l.flipped != 0 };
    let Some(made) = &s.made else { return FastSeam { from: l.last, to: l.last, before_to: 0, scarf: 0 } };
    match made.place(layer, &own, &*how, l.last) {
        seams::Seam::At(to) => FastSeam { from: to, to, before_to: 0, scarf: 0 },
        seams::Seam::Scarf { from, to, before_to } => FastSeam { from, to, before_to, scarf: 1 },
    }
}
/// What was chosen for a layer, to compare: for each outer wall the numbers of the points around the seam, and where it is
///
/// # Safety
/// `fast_seams_make` has to be done.
#[no_mangle]
pub unsafe extern "C" fn fast_seams_chosen(
    s: *const SeamsHeld,
    layer: usize,
    take: extern "C" fn(*mut c_void, *const f64, usize),
    ctx: *mut c_void,
) {
    let all = (*s).made.as_ref().map_or(vec![], |m| m.told(layer));
    all.iter().for_each(|v| take(ctx, v.as_ptr(), v.len()));
}

/// The way from one line to the next: see `ways.rs`
#[no_mangle]
pub extern "C" fn fast_ways_new() -> *mut ways::Ways {
    Box::into_raw(Box::default())
}
/// # Safety
/// `w` has to be from `fast_ways_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_ways_free(w: *mut ways::Ways) {
    drop(Box::from_raw(w));
}
/// # Safety
/// `w` has to be from `fast_ways_new`, and the shape as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_ways_layer(w: *mut ways::Ways, slices: *const FastShape, width: f32) {
    (*w).layer(&(*slices).islands(), width);
}
/// # Safety
/// `w` has to be from `fast_ways_new`, and the shapes as they say. `below` may be missing.
#[no_mangle]
pub unsafe extern "C" fn fast_ways_inside(
    w: *mut ways::Ways,
    slices: *const FastShape,
    below: *const FastShape,
    tops: *const FastShape,
    spacing: f32,
) {
    let below = below.as_ref().map(|b| b.islands());
    (*w).set_inside(&(*slices).islands(), below.as_ref(), &(*tops).islands(), spacing);
}
/// # Safety
/// `w` has to be from `fast_ways_new`, and the shape as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_ways_outside(w: *mut ways::Ways, holes: *const FastShape, spacing: f32) {
    (*w).set_outside(&(*holes).islands().shape, spacing);
}
type TakeWay = extern "C" fn(*mut c_void, *const Pt, usize, i32);
/// Gives the way, and whether the nozzle need not be wiped on it. Says 0 if what is around it has to be set first. `set`: that is done.
///
/// # Safety
/// `w` has to be from `fast_ways_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_ways_go(
    w: *const ways::Ways,
    t: *const ways::Travel,
    set: i32,
    take: TakeWay,
    ctx: *mut c_void,
) -> i32 {
    let Some((way, smooth)) = (*w).go(&*t, set != 0) else { return 0 };
    take(ctx, way.as_ptr(), way.len(), smooth as i32);
    1
}
/// Islands, to ask whether a way stays on one of them
///
/// # Safety
/// The shape has to be as it says.
#[no_mangle]
pub unsafe extern "C" fn fast_inner_new(s: *const FastShape) -> *mut ways::Inner {
    Box::into_raw(Box::new(ways::Inner::new(&(*s).islands())))
}
/// # Safety
/// `s` has to be from `fast_inner_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_inner_free(s: *mut ways::Inner) {
    drop(Box::from_raw(s));
}
/// # Safety
/// `s` has to be from `fast_inner_new`, and there have to be `count` points.
#[no_mangle]
pub unsafe extern "C" fn fast_inner_holds(s: *const ways::Inner, way: *const Pt, count: usize) -> i32 {
    (*s).holds(list(way, count)) as i32
}

/// Edges that have curled up: see `curled.rs`
#[no_mangle]
pub extern "C" fn fast_curled_new() -> *mut curled::Curled {
    Box::into_raw(Box::default())
}
/// # Safety
/// `c` has to be from `fast_curled_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_curled_free(c: *mut curled::Curled) {
    drop(Box::from_raw(c));
}
/// # Safety
/// `c` has to be from `fast_curled_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_curled_add(c: *mut curled::Curled, a: Pt, b: Pt) {
    (*c).add(a, b);
}
/// # Safety
/// `c` has to be from `fast_curled_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_curled_go(c: *const curled::Curled, a: Pt, b: Pt, take: TakeWay, ctx: *mut c_void) {
    let way = (*c).go(a, b);
    take(ctx, way.as_ptr(), way.len(), 0);
}

/// What the nozzle may run into, and how high it goes: see `lifts.rs`
#[repr(C)]
pub struct FastCopies {
    slices: FastShape,
    copies: *const Pt,
    count: usize,
}
#[repr(C)]
pub struct FastOuter {
    key: u64,
    object: i32,
}
/// # Safety
/// The lists have to be as long as they say. There is a line for each wall.
#[no_mangle]
pub unsafe extern "C" fn fast_obstacles_new(
    objects: *const FastCopies,
    count: usize,
    below: *const FastShape,
    walls: *const FastOuter,
    paths: *const Lines,
) -> *mut lifts::Obstacles {
    let of = |o: &FastCopies| lifts::Object { slices: o.slices.islands(), copies: list(o.copies, o.count).to_vec() };
    let paths = (*paths).parts();
    let walls: Vec<_> = list(walls, paths.len()).iter().zip(&paths).map(|(w, p)| (w.object, w.key, *p)).collect();
    let objects = list(objects, count).iter().map(of).collect();
    Box::into_raw(Box::new(lifts::Obstacles::new(objects, &(*below).islands(), &walls)))
}
/// # Safety
/// `o` has to be from `fast_obstacles_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_obstacles_free(o: *mut lifts::Obstacles) {
    drop(Box::from_raw(o));
}
/// An outer wall is there now.
///
/// # Safety
/// `o` has to be from `fast_obstacles_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_obstacles_done(o: *mut lifts::Obstacles, object: i32, copy: i32, key: u64) {
    (*o).mark((object, copy, key));
}
/// # Safety
/// `o` has to be from `fast_obstacles_new`, or missing if there are none, and there have to be `count` points.
#[no_mangle]
pub unsafe extern "C" fn fast_rise(
    o: *const lifts::Obstacles,
    way: *const Pt,
    count: usize,
    set: *const lifts::Settings,
) -> lifts::Rise {
    match o.as_ref() {
        Some(o) => o.rise(list(way, count), &*set),
        None => lifts::Obstacles::default().rise(list(way, count), &*set),
    }
}
/// # Safety
/// `r` has to be valid.
#[no_mangle]
pub unsafe extern "C" fn fast_rise_at(r: *const lifts::Rise, far: f64) -> f64 {
    (*r).at(far)
}
/// Points on a way at some more places, and how far along each is
///
/// # Safety
/// The lists have to be as long as they say, and there has to be at least one point.
#[no_mangle]
pub unsafe extern "C" fn fast_sliced(
    way: *const Pt,
    count: usize,
    places: *const f64,
    more: usize,
    take: extern "C" fn(*mut c_void, Pt, f64),
    ctx: *mut c_void,
) {
    lifts::sliced(list(way, count), list(places, more)).into_iter().for_each(|(p, far)| take(ctx, p, far));
}
/// The way to a line, with heights
///
/// # Safety
/// As `fast_rise`
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn fast_lifted(
    o: *const lifts::Obstacles,
    way: *const Pt,
    count: usize,
    z: f64,
    origin: Pt,
    set: *const lifts::Settings,
    take: extern "C" fn(*mut c_void, *const [i32; 3], usize),
    ctx: *mut c_void,
) {
    let none = lifts::Obstacles::default();
    let out = o.as_ref().unwrap_or(&none).go(list(way, count), z, origin, &*set);
    take(ctx, out.as_ptr(), out.len());
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FastText {
    text: *const u8,
    length: usize,
}
impl From<&str> for FastText {
    fn from(s: &str) -> FastText {
        FastText { text: s.as_ptr(), length: s.len() }
    }
}
/// A value for a user's own G-code
#[repr(C)]
pub struct FastVar {
    name: FastText,
    /// 0 a whole number, 1 a number, 2 a whole number for so many nozzles
    kind: i32,
    count: i32,
    value: f64,
}
#[repr(C)]
pub struct FastState {
    at: [f64; 3],
    nozzles: *mut [f64; 5],
    count: usize,
}
/// What C++ does for `writing::Gen`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FastHost {
    ctx: *mut c_void,
    /// Gives G-code, or with 0 what is wrong, to `fast_give`.
    code:
        extern "C" fn(*mut c_void, FastText, FastText, u32, *const FastVar, usize, *mut FastState, *mut c_void) -> i32,
    failed: extern "C" fn(*mut c_void, FastText, FastText),
    set: extern "C" fn(*mut c_void, FastText, i32),
    warn: extern "C" fn(*mut c_void, i32, FastText),
}
// SAFETY: C++ only gets calls from the one thread at a time that holds the generator.
unsafe impl Sync for FastHost {}
unsafe impl Send for FastHost {}
/// # Safety
/// `to` has to be the last argument of `FastHost::code`, and `text` that long.
#[no_mangle]
pub unsafe extern "C" fn fast_give(to: *mut c_void, text: *const u8, length: usize) {
    (*to.cast::<String>()).push_str(&String::from_utf8_lossy(list(text, length)));
}
impl Host for FastHost {
    fn code(&self, name: &str, template: &str, nozzle: usize, vars: Vars, state: &mut State) -> Result<String, String> {
        let one = |(name, v): &(&str, Var)| {
            let (kind, count, value) = match *v {
                Var::Whole(v) => (0, 1, v as f64),
                Var::Number(v) => (1, 1, v),
                Var::All(n, v) => (2, n as i32, v as f64),
            };
            FastVar { name: (*name).into(), kind, count, value }
        };
        let vars: Vec<FastVar> = vars.iter().map(one).collect();
        let mut s = FastState { at: state.at, nozzles: state.nozzles.as_mut_ptr(), count: state.nozzles.len() };
        let mut out = String::new();
        let to = (&raw mut out).cast();
        let fine =
            (self.code)(self.ctx, name.into(), template.into(), nozzle as u32, vars.as_ptr(), vars.len(), &mut s, to);
        state.at = s.at;
        if fine != 0 {
            Ok(out)
        } else {
            Err(out)
        }
    }
    fn failed(&self, name: &str, why: &str) {
        (self.failed)(self.ctx, name.into(), why.into());
    }
    fn set(&self, name: &str, value: i32) {
        (self.set)(self.ctx, name.into(), value);
    }
    fn warn(&self, critical: bool, text: &str) {
        (self.warn)(self.ctx, critical as i32, text.into());
    }
}
/// `replace`: whether the user's own replacements are for that piece
type TakePiece = extern "C" fn(*mut c_void, i32, *const u8, usize);

/// A print, and then what writes its G-code. The latter borrows from the first two, so it goes first.
pub struct ExportHeld {
    export: Option<export::Export<'static>>,
    print: *mut print::Print,
    host: *mut FastHost,
}
impl Drop for ExportHeld {
    fn drop(&mut self) {
        self.export = None;
        // SAFETY: both are from `Box::into_raw`, and nothing else has them any more.
        unsafe {
            drop(Box::from_raw(self.print));
            drop(Box::from_raw(self.host));
        }
    }
}
/// # Safety
/// `data` has to be what `print::Print::read` reads, and `host` valid until `fast_export_free`.
#[no_mangle]
pub unsafe extern "C" fn fast_export_new(data: *const u8, length: usize, host: *const FastHost) -> *mut ExportHeld {
    let print = print::Print::read(&mut Stream(list(data, length)));
    let print = Box::into_raw(Box::new(print));
    Box::into_raw(Box::new(ExportHeld { export: None, print, host: Box::into_raw(Box::new(*host)) }))
}
/// # Safety
/// `e` has to be from `fast_export_new`.
#[no_mangle]
pub unsafe extern "C" fn fast_export_free(e: *mut ExportHeld) {
    drop(Box::from_raw(e));
}
/// An object, or with `layer` a layer of the last one. Only before `fast_export_ready`
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_add(e: *mut ExportHeld, layer: i32, data: *const u8, length: usize) {
    let print = &mut *(*e).print;
    let mut s = Stream(list(data, length));
    if layer != 0 {
        print.add_layer(&mut s);
    } else {
        print.add_object(&mut s);
        let seams = &*(s.at() as *const SeamsHeld);
        print.objects.last_mut().unwrap().seams = seams.made.clone();
    }
}
unsafe fn or_wrong<T>(r: Result<T, String>, wrong: TakeText, ctx: *mut c_void) -> Option<T> {
    r.map_err(|e| wrong(ctx, e.as_ptr(), e.len())).ok()
}
/// Once all is there. 0 if something is wrong
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_ready(e: *mut ExportHeld, wrong: TakeText, ctx: *mut c_void) -> i32 {
    let e = &mut *e;
    e.export = or_wrong(export::Export::new(&*e.print, &*e.host), wrong, ctx);
    e.export.is_some() as i32
}
unsafe fn ready<'a>(e: *const ExportHeld) -> &'a export::Export<'static> {
    (*e).export.as_ref().expect("fast_export_ready comes first")
}
fn pieces(all: export::Pieces, take: TakePiece, ctx: *mut c_void) {
    all.iter().for_each(|(replace, s)| take(ctx, *replace as i32, s.as_ptr(), s.len()));
}
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_begin(e: *const ExportHeld, layers: u32, take: TakePiece, ctx: *mut c_void) {
    pieces(ready(e).begin(layers), take, ctx);
}
/// How many layers a run has, after what comes before them. Below 0 if something is wrong
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_start(
    e: *const ExportHeld,
    run: usize,
    take: TakePiece,
    ctx: *mut c_void,
    wrong: TakeText,
    why: *mut c_void,
) -> i32 {
    let Some(all) = or_wrong(ready(e).start(run), wrong, why) else { return -1 };
    pieces(all, take, ctx);
    ready(e).count(run) as i32
}
/// Where the nozzle is
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_at(e: *const ExportHeld, at: *mut [f64; 3]) {
    *at = ready(e).at();
}
/// Gets a layer ready, on any thread
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_fit(e: *const ExportHeld, run: usize, layer: usize) {
    ready(e).fit(run, layer);
}
#[repr(C)]
pub struct FastMade {
    id: usize,
    spiral: i32,
    flush: i32,
}
/// The G-code of a layer, one after the other. 0 and what is wrong if something is
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_layer(
    e: *const ExportHeld,
    run: usize,
    layer: usize,
    made: *mut FastMade,
    take: TakeText,
    ctx: *mut c_void,
) -> i32 {
    let Some(m) = or_wrong(ready(e).layer(run, layer), take, ctx) else { return 0 };
    *made = FastMade { id: m.id, spiral: m.spiral as i32, flush: m.flush as i32 };
    take(ctx, m.text.as_ptr(), m.text.len());
    1
}
/// All after the last layer. `plain`: the file is a text. 0 and what is wrong if something is
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_end(
    e: *const ExportHeld,
    plain: i32,
    totals: *mut export::Totals,
    take: TakePiece,
    ctx: *mut c_void,
    wrong: TakeText,
    why: *mut c_void,
) -> i32 {
    let Some((all, sum)) = or_wrong(ready(e).end(plain != 0), wrong, why) else { return 0 };
    *totals = sum;
    pieces(all, take, ctx);
    1
}
/// Which objects there are
///
/// # Safety
/// As `fast_export_new`
#[no_mangle]
pub unsafe extern "C" fn fast_export_json(e: *const ExportHeld, take: TakeText, ctx: *mut c_void) {
    let s = ready(e).json();
    take(ctx, s.as_ptr(), s.len());
}

/// A whole print: see `whole.rs`
///
/// # Safety
/// `data` has to be what `crate::whole::Job::read` reads, `meshes` as long as it says, and the meshes there until `fast_whole_free`.
/// `tell` gets how far it is, on any thread, and says whether to go on.
#[no_mangle]
pub unsafe extern "C" fn fast_whole_new(
    data: *const u8,
    length: usize,
    meshes: *const FastMesh,
    count: usize,
    tell: extern "C" fn(*const c_void, i32) -> i32,
    ctx: *const c_void,
    wrong: extern "C" fn(*mut c_void, *const u8, usize),
    why: *mut c_void,
) -> *mut crate::whole::Whole<'static> {
    struct Ctx(*const c_void);
    // SAFETY: `tell` may be called on any thread, see above.
    unsafe impl Sync for Ctx {}
    let ctx = &Ctx(ctx);
    let meshes: Vec<slices::Mesh> = list(meshes, count).iter().map(|m| m.mesh()).collect();
    let job = crate::whole::Job::read(&mut Stream(list(data, length)), &meshes);
    match crate::whole::Whole::new(job, &move |p| tell(ctx.0, p) != 0) {
        Ok(w) => Box::into_raw(Box::new(w)),
        Err(e) => {
            went(Err(e), wrong, why);
            std::ptr::null_mut()
        }
    }
}
/// # Safety
/// `w` has to be from `fast_whole_new`, and is not used after this.
#[no_mangle]
pub unsafe extern "C" fn fast_whole_free(w: *mut crate::whole::Whole<'static>) {
    drop(Box::from_raw(w));
}
/// What it is made from is packed: gives what `fast_export_new` would. Only once
///
/// # Safety
/// `w` has to be from `fast_whole_new`, and `host` valid until `fast_export_free`.
#[no_mangle]
pub unsafe extern "C" fn fast_whole_export(
    w: *mut crate::whole::Whole<'static>,
    host: *const FastHost,
    wrong: extern "C" fn(*mut c_void, *const u8, usize),
    why: *mut c_void,
) -> *mut ExportHeld {
    match (*w).print() {
        Ok(p) => {
            let print = Box::into_raw(Box::new(p));
            Box::into_raw(Box::new(ExportHeld { export: None, print, host: Box::into_raw(Box::new(*host)) }))
        }
        Err(e) => {
            went(Err(e), wrong, why);
            std::ptr::null_mut()
        }
    }
}
#[repr(C)]
pub struct FastTold {
    all: *const u32,
    all_count: usize,
    nozzles: *const u32,
    nozzle_count: usize,
    runs: *const [u32; 2],
    run_count: usize,
    hull: *const Pt,
    hull_count: usize,
    layers: usize,
    tallest: usize,
    tower: i32,
}
/// What the start of a file is told. Only after `fast_whole_export`
///
/// # Safety
/// `w` has to be from `fast_whole_new`, and what this gives is there until `fast_whole_free`.
#[no_mangle]
pub unsafe extern "C" fn fast_whole_told(w: *const crate::whole::Whole<'static>) -> FastTold {
    let (t, hull) = (&(*w).told, &(*w).hull);
    FastTold {
        all: t.all.as_ptr(),
        all_count: t.all.len(),
        nozzles: t.nozzles.as_ptr(),
        nozzle_count: t.nozzles.len(),
        runs: t.runs.as_ptr(),
        run_count: t.runs.len(),
        hull: hull.as_ptr(),
        hull_count: hull.len(),
        layers: t.layers,
        tallest: t.tallest,
        tower: t.tower as i32,
    }
}
/// Where two prints are not the same, to compare. 0 if they are
///
/// # Safety
/// Both have to be from `fast_export_new` or `fast_whole_export`.
#[no_mangle]
pub unsafe extern "C" fn fast_export_differs(
    a: *const ExportHeld,
    b: *const ExportHeld,
    take: extern "C" fn(*mut c_void, *const u8, usize),
    ctx: *mut c_void,
) -> i32 {
    let out = (*(*a).print).differs(&*(*b).print);
    out.map_or(0, |s| {
        take(ctx, s.as_ptr(), s.len());
        1
    })
}

/// What differs between what is made here of some JSON and what C++ made of it: see `setup::compare`
///
/// # Safety
/// `text` has to be that long.
#[no_mangle]
pub unsafe extern "C" fn fast_setup_differs(
    text: *const u8,
    length: usize,
    take: extern "C" fn(*mut c_void, *const u8, usize),
    ctx: *mut c_void,
) {
    let what = serde_json::from_slice(std::slice::from_raw_parts(text, length));
    let out = what.map_or_else(|e| vec![e.to_string()], |w| crate::setup::compare(&w)).join("\n");
    take(ctx, out.as_ptr(), out.len());
}
/// What differs between the job made here of a model and settings, and the one that C++ made of them: see `start::compare`
///
/// # Safety
/// As for `fast_whole_new`, for both
#[no_mangle]
pub unsafe extern "C" fn fast_start_differs(
    model: *const u8,
    length: usize,
    data: *const u8,
    size: usize,
    meshes: *const FastMesh,
    count: usize,
    take: extern "C" fn(*mut c_void, *const u8, usize),
    ctx: *mut c_void,
) {
    let meshes: Vec<slices::Mesh> = list(meshes, count).iter().map(|m| m.mesh()).collect();
    let (mut a, mut b) = (Stream(list(model, length)), Stream(list(data, size)));
    if let Some(out) = crate::start::compare(&mut a, &mut b, &meshes) {
        take(ctx, out.as_ptr(), out.len());
    }
}
/// What differs when a user's own code is run here: see `codes::compare`
///
/// # Safety
/// `data` has to be what that reads.
#[no_mangle]
pub unsafe extern "C" fn fast_code_differs(
    data: *const u8,
    length: usize,
    take: extern "C" fn(*mut c_void, *const u8, usize),
    ctx: *mut c_void,
) {
    if let Some(out) = crate::codes::compare(&mut Stream(list(data, length))) {
        take(ctx, out.as_ptr(), out.len());
    }
}
/// Slices a model once more, all of it in Rust, and says what differs from what C++ made of it. `model` as for
/// `fast_start_differs`, and `made` is what `crate::one::compare` reads.
///
/// # Safety
/// As for `fast_whole_new`
#[no_mangle]
pub unsafe extern "C" fn fast_slice_differs(
    model: *const u8,
    length: usize,
    made: *const u8,
    size: usize,
    meshes: *const FastMesh,
    count: usize,
    take: TakeText,
    ctx: *mut c_void,
) {
    let meshes: Vec<slices::Mesh> = list(meshes, count).iter().map(|m| m.mesh()).collect();
    let wrong = crate::one::compare(&mut Stream(list(model, length)), &mut Stream(list(made, size)), &meshes);
    if let Some(wrong) = wrong {
        take(ctx, wrong.as_ptr(), wrong.len());
    }
}
/// Reads a model file once more, and says what differs from the corners and faces that C++ got: none if it could not read it
///
/// # Safety
/// All have to be as long as it says next to them.
#[no_mangle]
pub unsafe extern "C" fn fast_file_differs(
    name: FastText,
    data: *const u8,
    length: usize,
    corners: *const slices::V3,
    corner_count: usize,
    centred: *const slices::V3,
    middle: *const [f64; 3],
    faces: *const slices::Face,
    face_count: usize,
    take: TakeText,
    ctx: *mut c_void,
) {
    let theirs = (list(corners, corner_count), list(faces, face_count));
    let wrong = match crate::files::read(&String::from_utf8_lossy(list(name.text, name.length)), list(data, length)) {
        Err(e) if theirs.1.is_empty() => return drop(e),
        Err(e) => e,
        Ok(s) => {
            let bits = |l: &[slices::V3]| l.iter().map(|c| c.map(f32::to_bits)).collect::<Vec<_>>();
            if bits(&s.read) == bits(theirs.0) && s.faces == theirs.1 {
                if bits(&s.corners) != bits(list(centred, corner_count)) || s.middle != *middle {
                    let why = format!("in the middle of {:?} and not {:?}", s.middle, *middle);
                    take(ctx, why.as_ptr(), why.len());
                }
                return;
            }
            let at = s.read.iter().zip(theirs.0).position(|(a, b)| a != b);
            let face = s.faces.iter().zip(theirs.1).position(|(a, b)| a != b);
            let (a, b) = ((s.read.len(), s.faces.len()), (corner_count, face_count));
            format!("{a:?} and not {b:?} corners and faces, first {at:?} and {face:?}")
        }
    };
    take(ctx, wrong.as_ptr(), wrong.len());
}
