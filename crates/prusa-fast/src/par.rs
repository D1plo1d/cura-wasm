//! Work for all cores. Whoever uses this crate has the threads, and says how to give them something to do.

use std::ffi::c_void;
use std::sync::OnceLock;

/// Calls `run(ctx, i)` for each `i` below `count`, in any order, on any threads, and comes back once all are done.
pub type Each = extern "C" fn(count: usize, ctx: *const c_void, run: extern "C" fn(*const c_void, usize));
static EACH: OnceLock<Each> = OnceLock::new();

/// Without this everything is done by who asks for it.
#[no_mangle]
pub extern "C" fn fast_threads(each: Each) {
    let _ = EACH.set(each);
}

pub fn each<F: Fn(usize) + Sync>(count: usize, f: F) {
    extern "C" fn run<F: Fn(usize) + Sync>(ctx: *const c_void, i: usize) {
        // SAFETY: it is the `f` below, which outlives all calls.
        unsafe { (*ctx.cast::<F>())(i) }
    }
    match EACH.get() {
        Some(each) if count > 1 => each(count, (&raw const f).cast(), run::<F>),
        _ => (0..count).for_each(f),
    }
}

/// What `f` makes of each number below `count`, in order
pub fn map<T: Send + Sync, F: Fn(usize) -> T + Sync>(count: usize, f: F) -> Vec<T> {
    let out: Vec<OnceLock<T>> = (0..count).map(|_| OnceLock::new()).collect();
    each(count, |i| {
        let _ = out[i].set(f(i));
    });
    out.into_iter().filter_map(OnceLock::into_inner).collect()
}

/// `f` for each part of a list
pub fn change<T: Send, F: Fn(usize, &mut T) + Sync>(list: &mut [T], f: F) {
    let slots: Vec<std::sync::Mutex<&mut T>> = list.iter_mut().map(std::sync::Mutex::new).collect();
    each(slots.len(), |i| {
        if let Ok(mut t) = slots[i].lock() {
            f(i, &mut t);
        }
    });
}
