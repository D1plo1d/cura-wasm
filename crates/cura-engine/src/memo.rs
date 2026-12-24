//! Remembers what was worked out before, for printers that need the same. Everything is found by what went into it, so
//! it does not matter who asks.

use crate::geo::{Poly, Shape};
use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

/// Two sums over all that goes into a result. They are long enough to never be the same by chance.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key(u64, u64);

impl Key {
    pub fn new(what: u64) -> Key {
        Key(0x9e37_79b9_7f4a_7c15 ^ what, 0xc2b2_ae3d_27d4_eb4f)
    }
    #[inline]
    pub fn num(mut self, v: u64) -> Key {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        self.1 = (self.1 ^ v).wrapping_mul(0x9fb2_1c65_1e98_df25);
        self.1 ^= self.1 >> 29;
        self
    }
    /// Whatever has a `Debug`, with all of its fields
    pub fn any(self, v: &impl std::fmt::Debug) -> Key {
        struct Sum(Key);
        impl std::fmt::Write for Sum {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                for b in s.as_bytes().chunks(8) {
                    let mut a = [0; 8];
                    a[..b.len()].copy_from_slice(b);
                    self.0 = self.0.num(u64::from_le_bytes(a)).num(b.len() as u64);
                }
                Ok(())
            }
        }
        let mut s = Sum(self);
        let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{v:?}"));
        s.0
    }
    pub fn line(self, p: &Poly) -> Key {
        p.iter().fold(self.num(p.len() as u64), |k, p| k.num((p.x as u32 as u64) << 32 | p.y as u32 as u64))
    }
    pub fn shape(self, s: &Shape) -> Key {
        s.0.iter().fold(self.num(s.0.len() as u64), Key::line)
    }
}

type Found = Arc<dyn Any + Send + Sync>;

/// Results, some way apart so that threads do not wait for each other
struct Local([Mutex<HashMap<Key, Found>>; 64]);

impl Default for Local {
    fn default() -> Local {
        Local(std::array::from_fn(|_| Default::default()))
    }
}

impl Local {
    fn get<T: Send + Sync + 'static>(&self, k: Key, make: impl FnOnce() -> T) -> Arc<T> {
        let slot = &self.0[(k.1 >> 58) as usize];
        if let Some(v) = slot.lock().unwrap().get(&k) {
            return v.clone().downcast().unwrap();
        }
        let v = Arc::new(make());
        slot.lock().unwrap().insert(k, v.clone());
        v
    }
}

static ALL: RwLock<Option<Arc<Local>>> = RwLock::new(None);

/// Results are remembered for as long as this is kept.
pub struct Share;
pub fn share() -> Share {
    *ALL.write().unwrap() = Some(Default::default());
    Share
}
impl Drop for Share {
    fn drop(&mut self) {
        *ALL.write().unwrap() = None;
    }
}

/// The same for what is too large to copy
pub fn shared<T: Send + Sync + 'static>(key: impl FnOnce() -> Key, make: impl FnOnce() -> T) -> Arc<T> {
    let all = ALL.read().unwrap().clone();
    match all {
        Some(all) => all.get(key(), make),
        None => Arc::new(make()),
    }
}

/// What `make` gives, or gave before for the same `key`. Without anyone to share with it is just made.
pub fn once<T: Clone + Send + Sync + 'static>(key: impl FnOnce() -> Key, make: impl FnOnce() -> T) -> T {
    let all = ALL.read().unwrap().clone();
    match all {
        Some(all) => (*all.get(key(), make)).clone(),
        None => make(),
    }
}
