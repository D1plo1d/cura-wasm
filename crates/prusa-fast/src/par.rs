//! Work for all cores. Threads belong to whoever uses this crate: they call `work` and stay in it. With none, everything is done by
//! who asks for it, so the same code serves a page that cannot have threads.
//!
//! What is asked for is split into pieces that any thread can take, the one that asked too. Work within work goes on the same list,
//! and threads take from the newest first, so what somebody waits for is done before anything new is begun.

use std::any::Any;
use std::cell::Cell;
use std::ffi::c_void;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

/// Calls `run(ctx, i)` for each `i` below `count`, in any order, on any threads, and comes back once all are done.
pub type Each = extern "C" fn(count: usize, ctx: *const c_void, run: extern "C" fn(*const c_void, usize));
static EACH: OnceLock<Each> = OnceLock::new();

/// Has somebody else's threads do all of it.
#[no_mangle]
pub extern "C" fn fast_threads(each: Each) {
    let _ = EACH.set(each);
}

type Run = extern "C" fn(*const c_void, usize);
struct Job {
    next: AtomicUsize,
    count: usize,
    run: Run,
    ctx: *const c_void,
    failed: AtomicBool,
    error: Mutex<Option<Box<dyn Any + Send>>>,
    /// How many threads are at it that did not ask for it. Only changes under the lock
    inside: Cell<usize>,
    /// Its pieces take long, so who waits for them helps with other things meanwhile.
    large: bool,
    below: Cell<*const Job>,
}
struct Pool {
    /// The newest job. Jobs are on the stacks of those who asked, and off the list before they go.
    top: *const Job,
    finish: bool,
}
// SAFETY: the jobs that it leads to are only used under the lock, or by threads that they count as `inside`.
unsafe impl Send for Pool {}
static POOL: Mutex<Pool> = Mutex::new(Pool { top: std::ptr::null(), finish: false });
static MORE: Condvar = Condvar::new();
static DONE: Condvar = Condvar::new();
static WORKERS: AtomicUsize = AtomicUsize::new(0);
static LARGE: AtomicUsize = AtomicUsize::new(0);

fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}
/// How many threads take part, with the one that asks
pub fn threads() -> usize {
    WORKERS.load(Relaxed) + 1
}
/// Says how many threads will call `work`, before the first of them does.
pub fn expect(workers: usize) {
    WORKERS.store(workers, Relaxed);
}
impl Job {
    fn help(&self) {
        loop {
            let i = self.next.fetch_add(1, Relaxed);
            if i >= self.count {
                return;
            }
            if self.failed.load(Relaxed) {
                continue;
            }
            if let Err(e) = catch_unwind(AssertUnwindSafe(|| (self.run)(self.ctx, i))) {
                self.failed.store(true, Relaxed);
                self.error.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(e);
            }
        }
    }
}
/// The newest that still has pieces to give away
fn open(p: &Pool) -> Option<*const Job> {
    let mut at = p.top;
    // SAFETY: what is on the list is still there, as the lock is held.
    while let Some(job) = unsafe { at.as_ref() } {
        if job.next.load(Relaxed) < job.count {
            return Some(at);
        }
        at = job.below.get();
    }
    None
}
/// Helps with somebody else's job. The lock is free meanwhile.
fn help(job: *const Job, p: MutexGuard<'static, Pool>) -> MutexGuard<'static, Pool> {
    // SAFETY: who asked for it stays until nobody is inside any more.
    let job = unsafe { &*job };
    job.inside.set(job.inside.get() + 1);
    drop(p);
    job.help();
    let p = pool();
    job.inside.set(job.inside.get() - 1);
    if job.inside.get() == 0 {
        DONE.notify_all();
    }
    p
}
fn wait(on: &Condvar, p: MutexGuard<'static, Pool>) -> MutexGuard<'static, Pool> {
    on.wait(p).unwrap_or_else(|e| e.into_inner())
}
fn ask(job: &Job) {
    {
        let mut p = pool();
        job.below.set(p.top);
        p.top = job;
    }
    if job.count > 2 {
        MORE.notify_all();
    } else {
        MORE.notify_one();
    }
    if LARGE.load(Relaxed) > 0 {
        DONE.notify_all();
    }
    LARGE.fetch_add(job.large as usize, Relaxed);
    job.help();
    let mut p = pool();
    let me: *const Job = job;
    if p.top == me {
        p.top = job.below.get();
    } else {
        // SAFETY: as in `open`
        let mut at = unsafe { p.top.as_ref() };
        while let Some(j) = at {
            if j.below.get() == me {
                j.below.set(job.below.get());
                break;
            }
            at = unsafe { j.below.get().as_ref() };
        }
    }
    while job.inside.get() > 0 {
        p = match open(&p).filter(|_| job.large) {
            Some(other) => help(other, p),
            None => wait(&DONE, p),
        };
    }
    drop(p);
    LARGE.fetch_sub(job.large as usize, Relaxed);
    if let Some(e) = job.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
        resume_unwind(e);
    }
}
/// A thread's life. Comes back after `finish`.
pub fn work() {
    let mut p = pool();
    while !p.finish {
        p = match open(&p) {
            Some(job) => help(job, p),
            None => wait(&MORE, p),
        };
    }
}
pub fn finish() {
    pool().finish = true;
    MORE.notify_all();
}

fn run_all<F: Fn(usize) + Sync>(count: usize, large: bool, f: F) {
    extern "C" fn run<F: Fn(usize) + Sync>(ctx: *const c_void, i: usize) {
        // SAFETY: it is the `f` below, which outlives all calls.
        unsafe { (*ctx.cast::<F>())(i) }
    }
    match EACH.get() {
        Some(each) if count > 1 => each(count, (&raw const f).cast(), run::<F>),
        None if count > 1 && threads() > 1 => ask(&Job {
            next: AtomicUsize::new(0),
            count,
            run: run::<F>,
            ctx: (&raw const f).cast(),
            failed: AtomicBool::new(false),
            error: Mutex::new(None),
            inside: Cell::new(0),
            large,
            below: Cell::new(std::ptr::null()),
        }),
        _ => (0..count).for_each(f),
    }
}
pub fn each<F: Fn(usize) + Sync>(count: usize, f: F) {
    run_all(count, false, f);
}
/// The same for pieces that take long, so that who waits for them helps with whatever else there is
pub fn each_large<F: Fn(usize) + Sync>(count: usize, f: F) {
    run_all(count, true, f);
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
    let slots: Vec<Mutex<&mut T>> = list.iter_mut().map(Mutex::new).collect();
    each(slots.len(), |i| {
        if let Ok(mut t) = slots[i].lock() {
            f(i, &mut t);
        }
    });
}

/// Something on its way: which one it is, and what comes next for it
struct Token<T> {
    seq: usize,
    step: usize,
    what: T,
}
struct Line<T, E> {
    waiting: Vec<Token<T>>,
    /// Whose turn it is at each step, and whether somebody is at it
    turn: Vec<usize>,
    busy: Vec<bool>,
    made: usize,
    flying: usize,
    wrong: Option<E>,
}
pub type Step<'a, T, E> = &'a (dyn Fn(usize, &mut T) -> Result<(), E> + Sync);
/// Takes `count` things through all steps. Each step does one thing at a time, in order, and different steps can be done at once.
/// No more than `most` things are on their way.
pub fn line<T: Default + Send, E: Send>(count: usize, most: usize, steps: &[Step<T, E>]) -> Result<(), E> {
    if threads() == 1 && EACH.get().is_none() {
        for i in 0..count {
            let mut t = T::default();
            steps.iter().try_for_each(|s| s(i, &mut t))?;
        }
        return Ok(());
    }
    let state = Mutex::new(Line {
        waiting: vec![],
        turn: vec![0; steps.len()],
        busy: vec![false; steps.len()],
        made: 0,
        flying: 0,
        wrong: None,
    });
    let changed = Condvar::new();
    let hold = || state.lock().unwrap_or_else(|e| e.into_inner());
    let lane = |_| {
        let mut l = hold();
        loop {
            if l.wrong.is_some() || l.made == count && l.flying == 0 {
                changed.notify_all();
                return;
            }
            // The oldest that can go on, or else a new one
            let goes = |t: &Token<T>| !l.busy[t.step] && l.turn[t.step] == t.seq;
            let best = (0..l.waiting.len()).filter(|i| goes(&l.waiting[*i])).min_by_key(|i| l.waiting[*i].seq);
            let mut t = if let Some(i) = best {
                l.waiting.swap_remove(i)
            } else if l.made < count && !l.busy[0] && l.flying < most {
                l.flying += 1;
                l.made += 1;
                Token { seq: l.made - 1, step: 0, what: T::default() }
            } else {
                l = changed.wait(l).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            while t.step < steps.len() {
                if l.busy[t.step] || l.turn[t.step] != t.seq {
                    l.waiting.push(t);
                    break;
                }
                l.busy[t.step] = true;
                drop(l);
                let made = steps[t.step](t.seq, &mut t.what);
                l = hold();
                l.busy[t.step] = false;
                l.turn[t.step] += 1;
                changed.notify_all();
                if let Err(e) = made {
                    l.wrong.get_or_insert(e);
                    return;
                }
                t.step += 1;
                if t.step == steps.len() {
                    l.flying -= 1;
                    break;
                }
                if l.wrong.is_some() {
                    return;
                }
            }
        }
    };
    // With several prints other threads have better things to do than to wait here.
    let lanes = if LARGE.load(Relaxed) > 0 { 3 } else { steps.len() };
    each(lanes.min(most).min(if EACH.get().is_some() { lanes } else { threads() }), lane);
    state.into_inner().unwrap_or_else(|e| e.into_inner()).wrong.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_of_it() {
        expect(3);
        std::thread::scope(|s| {
            (0..3).for_each(|_| drop(s.spawn(work)));
            for round in 0..200 {
                let sums = map(20, |i| map(30, |k| i * k + round).into_iter().sum::<usize>());
                assert!(sums.iter().enumerate().all(|(i, s)| *s == i * 435 + 30 * round));
                let out = Mutex::new(vec![]);
                let double = |i: usize, t: &mut usize| {
                    *t += i;
                    if round == 7 && i == 50 {
                        return Err(i);
                    }
                    Ok(())
                };
                let last = |i: usize, t: &mut usize| {
                    out.lock().unwrap().push((i, *t));
                    Ok(())
                };
                let r = line(100, 12, &[&double, &double, &last]);
                assert_eq!(r.is_err(), round == 7);
                assert!(out.lock().unwrap().iter().enumerate().all(|(i, o)| *o == (i, 2 * i)));
            }
            finish();
        });
        expect(0);
    }
}
