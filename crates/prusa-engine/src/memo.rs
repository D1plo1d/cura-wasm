//! Work that comes up again: with several printers in a set, or in layers that are alike, the same shapes go through the same
//! steps. A result is kept under all that goes into it, down to 128 bits, and is just what working it out again would give.
//! Nothing is ever taken from what is merely alike, so a file cannot depend on which other printers there are.

use crate::clipper::Pt;
use crate::ops::Islands;
use crate::walls::Shape;
use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key(u64, u64);

const P: [u64; 5] =
    [0x9E3779B185EBCA87, 0xC2B2AE3D27D4EB4F, 0x165667B19E3779F9, 0x85EBCA77C2B2AE63, 0x27D4EB2F165667C5];

/// Puts together what goes into a result. `kind`: a number for each step that keeps something
pub struct Maker(u64, u64);
impl Maker {
    pub fn new(kind: u64) -> Maker {
        Maker(kind.wrapping_mul(P[0]).wrapping_add(P[4]), (!kind).wrapping_mul(P[1]).wrapping_add(P[3]))
    }
    #[inline]
    pub fn word(&mut self, w: u64) {
        self.0 = self.0.wrapping_add(w.wrapping_mul(P[1])).rotate_left(31).wrapping_mul(P[0]);
        self.1 = (self.1 ^ w).wrapping_mul(P[2]).rotate_left(29).wrapping_add(self.0);
    }
    pub fn float(&mut self, v: f32) {
        self.word(v.to_bits() as u64);
    }
    pub fn points(&mut self, p: &[Pt]) {
        self.word(p.len() as u64);
        p.iter().for_each(|p| self.word((p.x as u32 as u64) << 32 | p.y as u32 as u64));
    }
    pub fn shape(&mut self, s: &Shape) {
        self.points(&s.points);
        self.word(s.ends.len() as u64);
        s.ends.iter().for_each(|e| self.word(*e as u64));
    }
    pub fn islands(&mut self, s: &Islands) {
        self.shape(&s.shape);
        s.hole.iter().for_each(|h| self.word(*h as u64));
    }
    pub fn key(&mut self, k: Key) {
        self.word(k.0);
        self.word(k.1);
    }
    pub fn done(&self) -> Key {
        let mix = |v: u64| {
            let v = (v ^ v >> 33).wrapping_mul(P[1]);
            let v = (v ^ v >> 29).wrapping_mul(P[2]);
            v ^ v >> 32
        };
        Key(mix(self.0.wrapping_add(self.1.rotate_left(17))), mix(self.1 ^ self.0.rotate_left(41)))
    }
}

type Kept = HashMap<Key, Arc<dyn Any + Send + Sync>>;
#[derive(Default)]
struct Store {
    parts: [Mutex<Option<Kept>>; 32],
    /// How many bytes to keep. None: nothing is looked up or kept.
    most: AtomicUsize,
    bytes: AtomicUsize,
}
const fn store() -> Store {
    Store { parts: [const { Mutex::new(None) }; 32], most: AtomicUsize::new(0), bytes: AtomicUsize::new(0) }
}
static STORE: Store = store();
/// What is the same for all printers of a set, however different they are
static LASTING: Store = store();

impl Store {
    fn open(&self, most: usize) {
        for p in &self.parts {
            if let Ok(mut p) = p.lock() {
                *p = None;
            }
        }
        self.bytes.store(0, Relaxed);
        self.most.store(most, Relaxed);
    }
}
/// Forgets everything, and keeps up to `most` bytes from now on.
#[no_mangle]
pub extern "C" fn fast_memo(most: usize) {
    STORE.open(most);
}
/// The same for what a whole set has in common
#[no_mangle]
pub extern "C" fn fast_memo_lasting(most: usize) {
    LASTING.open(most);
}

/// What `make` gives, or gave for the same `key`. `size`: about how many bytes that takes
pub fn known<T: Send + Sync + 'static>(
    key: impl FnOnce() -> Key,
    size: impl Fn(&T) -> usize,
    make: impl FnOnce() -> T,
) -> Arc<T> {
    STORE.known(key, size, make)
}
pub fn known_to_all<T: Send + Sync + 'static>(
    key: impl FnOnce() -> Key,
    size: impl Fn(&T) -> usize,
    make: impl FnOnce() -> T,
) -> Arc<T> {
    LASTING.known(key, size, make)
}
impl Store {
    fn known<T: Send + Sync + 'static>(
        &self,
        key: impl FnOnce() -> Key,
        size: impl Fn(&T) -> usize,
        make: impl FnOnce() -> T,
    ) -> Arc<T> {
        if self.most.load(Relaxed) == 0 {
            return Arc::new(make());
        }
        let key = key();
        let part = &self.parts[key.1 as usize % 32];
        let found = part.lock().ok().and_then(|p| p.as_ref()?.get(&key).cloned());
        if let Some(found) = found.and_then(|f| f.downcast::<T>().ok()) {
            return found;
        }
        let made = Arc::new(make());
        let bytes = size(&made) + 128;
        if self.bytes.fetch_add(bytes, Relaxed) + bytes > self.most.load(Relaxed) {
            self.bytes.fetch_sub(bytes, Relaxed);
        } else if let Ok(mut p) = part.lock() {
            p.get_or_insert_default().insert(key, made.clone());
        }
        made
    }
}

pub fn size_of_shape(s: &Shape) -> usize {
    s.points.len() * 8 + s.ends.len() * 4
}
