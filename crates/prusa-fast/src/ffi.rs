//! What C++ calls, see `prusa/src/fast.h`. Results stay until the same thread calls again.

use crate::arachne::Junction;
use crate::beading::Strategy;
use crate::clipper::{Clipper, Fill, Head, Kind, Op, Pt};
use crate::offset::{Line, Offset};
use crate::slices::{self, Layer, Mesh};
use crate::walls::{Settings, Shape, Tools, Walls};
use std::cell::RefCell;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Path {
    kind: Kind,
    closed: i32,
    preserve_collinear: i32,
    points: u32,
}

#[repr(C)]
pub struct Found {
    points: *const Pt,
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
        let out = &self.tools.out;
        Found {
            points: out.points.as_ptr(),
            heads: out.heads.as_ptr(),
            count: out.heads.len() as u32,
            fine: fine as i32,
        }
    }
}
thread_local!(static BENCH: RefCell<Bench> = RefCell::default());

/// # Safety
/// `at` has to have `n` of them, which nobody changes meanwhile.
unsafe fn list<'a, T>(at: *const T, n: usize) -> &'a [T] {
    if n == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(at, n)
    }
}

fn add(c: &mut Clipper, points: &[Pt], paths: &[Path]) {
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
        let mut six = [Pt { x: 0, y: 0 }; 6];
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
        Layer { islands: crate::ops::Islands { shape, hole }, colors: vec![] }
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
