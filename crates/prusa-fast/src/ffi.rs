//! What C++ calls, see `prusa/src/fast.h`. Results stay until the same thread calls again.

use crate::clipper::{Clipper, Fill, Head, Kind, Op, Outlines, Pt};
use crate::offset::{Line, Offset, Room};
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
    clipper: Clipper,
    room: Room,
    out: Outlines,
}
impl Bench {
    fn found(&self, fine: bool) -> Found {
        let out = &self.out;
        Found { points: out.points.as_ptr(), heads: out.heads.as_ptr(), count: out.heads.len() as u32, fine: fine as i32 }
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
        let c = &mut b.clipper;
        c.clear();
        add(c, points, paths);
        (c.collinear, c.reverse, c.strict) = (preserve_collinear != 0, reverse != 0, strict != 0);
        let run = if tree != 0 { Clipper::execute_tree } else { Clipper::execute };
        let fine = run(c, op, fills[0], fills[1], &mut b.out);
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
        b.clipper.clear();
        add(&mut b.clipper, points, paths);
        b.clipper.bounds()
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
        b.clipper.clear();
        let fine = of.execute(tree != 0, &mut b.clipper, &mut b.room, &mut b.out);
        b.found(fine)
    })
}

