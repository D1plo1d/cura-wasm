//! An allocator for many threads. The standard one for WebAssembly has one lock for everybody,
//! and slicing allocates all the time, so threads would mostly wait for each other. Here each
//! thread keeps freed blocks of up to 32 kB for itself, sorted by size, and goes to the shared
//! store only for a batch at a time.
//!
//! This is the one place in the project with `unsafe` code: an allocator cannot be written
//! without it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

/// Block sizes: 16 to 64 in steps of 16, then four to each doubling, up to 32 kB
const CLASSES: usize = 40;
const LARGEST: usize = 32 * 1024;
const CHUNK: usize = 256 * 1024;

#[inline]
fn class(size: usize) -> usize {
    if size <= 64 {
        (size.max(1) - 1) / 16
    } else {
        let bits = usize::BITS - (size - 1).leading_zeros() - 1;
        4 + (bits as usize - 6) * 4 + (((size - 1) >> (bits - 2)) & 3)
    }
}
#[inline]
fn size_of(class: usize) -> usize {
    if class < 4 {
        (class + 1) * 16
    } else {
        let (d, q) = ((class - 4) / 4, (class - 4) % 4);
        (64 << d) + (16 << d) * (q + 1)
    }
}
/// How many blocks move between a thread and the shared store at once
#[inline]
fn batch(class: usize) -> usize {
    (16 * 1024 / size_of(class)).clamp(2, 64)
}

struct Free {
    next: *mut Free,
}

struct Cache {
    list: [*mut Free; CLASSES],
    count: [u32; CLASSES],
    chunk: *mut u8,
    left: usize,
}

const EMPTY: Cache = Cache { list: [null_mut(); CLASSES], count: [0; CLASSES], chunk: null_mut(), left: 0 };

struct Shared {
    lock: AtomicBool,
    list: UnsafeCell<[*mut Free; CLASSES]>,
}

// SAFETY: `list` is only touched while `lock` is held.
unsafe impl Sync for Shared {}

static SHARED: Shared = Shared { lock: AtomicBool::new(false), list: UnsafeCell::new([null_mut(); CLASSES]) };

impl Shared {
    fn with<T>(&self, f: impl FnOnce(&mut [*mut Free; CLASSES]) -> T) -> T {
        while self.lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            std::hint::spin_loop();
        }
        // SAFETY: the lock is held until after `f`, which cannot allocate.
        let r = f(unsafe { &mut *self.list.get() });
        self.lock.store(false, Ordering::Release);
        r
    }
}

thread_local! {
    // Constant and without anything to drop, so using it never allocates.
    static CACHE: UnsafeCell<Cache> = const { UnsafeCell::new(EMPTY) };
}

pub struct Heap;

impl Cache {
    /// Called when the thread has no block of this class.
    #[cold]
    unsafe fn fill(&mut self, c: usize) -> *mut u8 {
        let want = batch(c);
        let got = SHARED.with(|s| {
            let first = s[c];
            if first.is_null() {
                return null_mut();
            }
            let mut last = first;
            let mut n = 1;
            // SAFETY: the list holds valid free blocks linked by their first word.
            unsafe {
                while n < want && !(*last).next.is_null() {
                    last = (*last).next;
                    n += 1;
                }
                s[c] = (*last).next;
                (*last).next = null_mut();
            }
            self.count[c] = n as u32 - 1;
            first
        });
        if !got.is_null() {
            self.list[c] = (*got).next;
            return got as *mut u8;
        }
        let size = size_of(c);
        if self.left < size {
            // What is left of the old chunk is less than one block, and stays unused.
            let chunk = System.alloc(Layout::from_size_align_unchecked(CHUNK, 16));
            if chunk.is_null() {
                return chunk;
            }
            self.chunk = chunk;
            self.left = CHUNK;
        }
        let p = self.chunk;
        self.chunk = p.add(size);
        self.left -= size;
        p
    }

    #[cold]
    unsafe fn give_back(&mut self, c: usize) {
        let n = batch(c);
        let first = self.list[c];
        let mut last = first;
        for _ in 1..n {
            last = (*last).next;
        }
        self.list[c] = (*last).next;
        self.count[c] -= n as u32;
        SHARED.with(|s| {
            // SAFETY: `last` ends a list of blocks this thread owned until now.
            unsafe { (*last).next = s[c] };
            s[c] = first;
        });
    }
}

// SAFETY: blocks come from `System`, are at least as large as asked for, aligned to 16 bytes
// (anything stricter goes to `System` itself), and are handed out only once until freed.
unsafe impl GlobalAlloc for Heap {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.size() > LARGEST || l.align() > 16 {
            return System.alloc(l);
        }
        let c = class(l.size());
        CACHE.with(|h| {
            let h = &mut *h.get();
            let p = h.list[c];
            if p.is_null() {
                return h.fill(c);
            }
            h.list[c] = (*p).next;
            h.count[c] -= 1;
            p as *mut u8
        })
    }
    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if l.size() > LARGEST || l.align() > 16 {
            return System.dealloc(p, l);
        }
        let c = class(l.size());
        CACHE.with(|h| {
            let h = &mut *h.get();
            let p = p as *mut Free;
            (*p).next = h.list[c];
            h.list[c] = p;
            h.count[c] += 1;
            if h.count[c] as usize > 4 * batch(c) {
                h.give_back(c);
            }
        })
    }
    #[inline]
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let small = l.size() <= LARGEST && l.align() <= 16;
        if small && size <= LARGEST && class(size) == class(l.size()) {
            return p;
        }
        if !small && size > LARGEST {
            return System.realloc(p, l, size);
        }
        let q = self.alloc(Layout::from_size_align_unchecked(size, l.align()));
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(size));
            self.dealloc(p, l);
        }
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        for size in 1..=LARGEST {
            let c = class(size);
            assert!(c < CLASSES && size_of(c) >= size, "{size}");
            assert!(c == 0 || size_of(c - 1) < size, "{size}");
        }
        assert_eq!(size_of(CLASSES - 1), LARGEST);
    }

    #[test]
    fn threads() {
        // Blocks made on one thread and freed on another, all with their own contents.
        let mut threads = vec![];
        let (tx, rx) = std::sync::mpsc::channel::<Vec<(usize, usize, u8)>>();
        for t in 0..4u8 {
            let tx = tx.clone();
            threads.push(std::thread::spawn(move || {
                let mut out = vec![];
                for i in 0..20_000usize {
                    let size = 1 + (i * 7919 + t as usize) % 3000;
                    let l = Layout::from_size_align(size, 8).unwrap();
                    unsafe {
                        let p = Heap.alloc(l);
                        assert_eq!(p as usize % 16, 0);
                        p.write_bytes(t ^ i as u8, size);
                        if i % 3 == 0 {
                            Heap.dealloc(p, l);
                        } else {
                            let p = Heap.realloc(p, l, size * 2);
                            out.push((p as usize, size, t ^ i as u8));
                        }
                    }
                }
                tx.send(out).unwrap();
            }));
        }
        drop(tx);
        for (p, size, v) in rx.iter().flatten() {
            unsafe {
                assert!(std::slice::from_raw_parts(p as *const u8, size).iter().all(|b| *b == v));
                Heap.dealloc(p as *mut u8, Layout::from_size_align(size * 2, 8).unwrap());
            }
        }
        threads.into_iter().for_each(|t| t.join().unwrap());
    }
}
