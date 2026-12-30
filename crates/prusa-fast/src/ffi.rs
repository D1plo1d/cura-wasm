//! What C++ calls, see `prusa/src/fast.h`. Results stay until the same thread calls again.

use crate::arachne::Junction;
use crate::beading::Strategy;
use crate::clipper::{self, Clipper, Fill, Head, Height, Kind, Op, Outlines, Point, Pt, Pz};
use crate::cubes;
use crate::elephant;
use crate::ensure;
use crate::external;
use crate::inside::{self, More};
use crate::join;
use crate::lightning;
use crate::medial;
use crate::offset::{Line, Offset};
use crate::ops::Islands;
use crate::order;
use crate::over;
use crate::patterns;
use crate::rows;
use crate::slices::{self, Layer, Mesh};
use crate::surfaces::{self, Surfaces};
use crate::walls::{Settings, Shape, Tools, Walls};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Arc;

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
    walls: Lines,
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

/// How to make walls
#[repr(C)]
pub struct WallSettings {
    beads: Strategy,
    small_area: f64,
    filter_deviation: i32,
    /// `generateLocalMaximaSingleBeads` for a radius
    dot: extern "C" fn(i32, *mut Pt),
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct WallLine {
    /// Which list of lines it is in
    list: u32,
    inset: u32,
    odd: i32,
    closed: i32,
    junctions: u32,
}

#[derive(Default)]
struct Lines {
    lines: Vec<WallLine>,
    junctions: Vec<Junction>,
    lists: u32,
    inner: Shape,
}

#[repr(C)]
pub struct FoundWalls {
    lines: *const WallLine,
    count: u32,
    lists: u32,
    junctions: *const Junction,
    inner: *const Pt,
    /// Where each outline ends
    ends: *const u32,
    outlines: u32,
    /// 0: made, 1: there is nothing to make walls in, 2: the original has to look at it
    how: i32,
}

/// `WallToolPaths::generate`
///
/// # Safety
/// `ends` has to have `count` numbers, and `points` as many as the last of them says.
#[no_mangle]
pub unsafe extern "C" fn fast_walls(points: *const Pt, ends: *const u32, count: usize, s: &WallSettings) -> FoundWalls {
    let ends = list(ends, count);
    let points = list(points, ends.last().map_or(0, |e| *e as usize));
    let outline = Shape { points: points.to_vec(), ends: ends.to_vec() };
    let dot = |r: i32| {
        let mut six = [Pt::new(0, 0); 6];
        (s.dot)(r, six.as_mut_ptr());
        six
    };
    let settings = Settings { beads: s.beads, small_area: s.small_area, filter_deviation: s.filter_deviation };
    BENCH.with_borrow_mut(|b| {
        let w = &mut b.walls;
        w.lines.clear();
        w.junctions.clear();
        w.lists = 0;
        w.inner = Shape::default();
        let how = match b.tools.walls(&outline, &settings, &dot) {
            Walls::Made(lists, inner) => {
                w.lists = lists.len() as u32;
                w.inner = inner;
                for (list, l) in lists.iter().enumerate().flat_map(|(i, l)| l.iter().map(move |l| (i as u32, l))) {
                    let junctions = l.j.len() as u32;
                    w.lines.push(WallLine {
                        list,
                        inset: l.inset,
                        odd: l.odd as i32,
                        closed: l.closed as i32,
                        junctions,
                    });
                    w.junctions.extend_from_slice(&l.j);
                }
                0
            }
            Walls::None => 1,
            Walls::Odd => 2,
        };
        FoundWalls {
            lines: w.lines.as_ptr(),
            count: w.lines.len() as u32,
            lists: w.lists,
            junctions: w.junctions.as_ptr(),
            inner: w.inner.points.as_ptr(),
            ends: w.inner.ends.as_ptr(),
            outlines: w.inner.ends.len() as u32,
            how,
        }
    })
}

/// True if some point in the outlines, the first around all others, is for sure farther than `d` from all of them
///
/// # Safety
/// As `fast_walls`
#[no_mangle]
pub unsafe extern "C" fn fast_deeper(points: *const Pt, ends: *const u32, count: usize, d: f64) -> i32 {
    let ends = list(ends, count);
    crate::deep::deeper(list(points, ends.last().map_or(0, |e| *e as usize)), ends, d) as i32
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
/// The first half of `FillEnsuring`. What it leaves open is in `outer`, and `from` gets the corner to begin at.
///
/// # Safety
/// As `fast_rows`. `from` has to have room for a point.
#[no_mangle]
pub unsafe extern "C" fn fast_ensure(
    s: *const FastShape,
    angle: f64,
    width: i32,
    overlap: f64,
    from: *mut Pt,
) -> *mut Arc<rows::Lines> {
    let b = surfaces::with(|t| ensure::begin(t, &(*s).islands().shape, angle, width, overlap));
    *from = b.from;
    let mut lines = Shape::default();
    b.lines.iter().for_each(|(a, b)| lines.push(&[*a, *b]));
    let holes = b.open.hole;
    Box::into_raw(Box::new(Arc::new(rows::Lines { lines, outer: b.open.shape, holes, ..rows::Lines::default() })))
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
/// The second half of `FillEnsuring`, which calls `take` with the result
///
/// # Safety
/// The lists have to be as long as they say, with two widths for each piece of a line. `take` has to take `ctx`.
#[no_mangle]
pub unsafe extern "C" fn fast_ensure_end(
    lines: *const FastThick,
    from: *const Pt,
    width: i32,
    angle: f64,
    take: unsafe extern "C" fn(*mut c_void, *const FastThick),
    ctx: *mut c_void,
) {
    let l = &*lines;
    let ends = list(l.ends, l.count);
    let points = list(l.points, ends.last().map_or(0, |e| *e as usize));
    let widths = list(l.width, points.len().saturating_sub(l.count) * 2);
    let caps = list(l.caps, l.count * 2);
    let mut at = 0;
    let all = ends.iter().enumerate().map(|(i, e)| {
        let from = std::mem::replace(&mut at, *e as usize);
        ensure::Thick {
            points: points[from..at].to_vec(),
            width: widths[(from - i) * 2..(at - i - 1) * 2].to_vec(),
            ends: [caps[i * 2] != 0, caps[i * 2 + 1] != 0],
        }
    });
    let done = ensure::finish(all.collect(), *from, width, angle);
    give_thick(&done, take, ctx);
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
