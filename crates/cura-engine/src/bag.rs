//! `std::unordered_set` of the C++ library, for pointers into one array. The original goes through such sets where
//! two choices are equally good, so the order in which they hand things out is part of what it makes.

/// Numbers of buckets, each used until it holds as many things
const SIZES: [usize; 20] = [
    0, 13, 29, 59, 127, 257, 541, 1109, 2357, 5087, 10273, 20753, 42043, 85229, 172933, 351061, 712697, 1447153,
    2938679, 5967347,
];

#[derive(Clone, Default)]
pub struct Bag {
    /// The first one is last.
    all: Vec<u32>,
    size: usize,
    used: Vec<u32>,
    has: Vec<bool>,
}

impl Bag {
    pub fn from(all: impl Iterator<Item = u32>) -> Bag {
        let mut b = Bag::default();
        all.for_each(|i| {
            b.insert(i);
        });
        b
    }
    pub fn has(&self, i: u32) -> bool {
        self.has.get(i as usize).is_some_and(|&h| h)
    }
    /// Whether it was not there yet
    pub fn insert(&mut self, i: u32) -> bool {
        if self.has(i) {
            return false;
        }
        if self.has.len() <= i as usize {
            self.has.resize(i as usize + 1, false);
        }
        self.has[i as usize] = true;
        if self.all.len() >= SIZES[self.size] {
            self.size += 1;
            self.used = vec![0; SIZES[self.size]];
            let old = std::mem::take(&mut self.all);
            old.into_iter().rev().for_each(|k| self.put(k));
        }
        self.put(i);
        true
    }
    fn put(&mut self, i: u32) {
        let n = SIZES[self.size] as u32;
        let used = &mut self.used[(i % n) as usize];
        *used += 1;
        if *used == 1 {
            self.all.push(i);
        } else {
            // In front of those that share its bucket
            let k = self.all.iter().rposition(|k| k % n == i % n).unwrap();
            self.all.insert(k + 1, i);
        }
    }
    pub fn remove(&mut self, i: u32) {
        if self.has(i) {
            self.has[i as usize] = false;
            self.used[i as usize % SIZES[self.size]] -= 1;
            let k = self.all.iter().rposition(|&k| k == i).unwrap();
            self.all.remove(k);
        }
    }
    pub fn retain(&mut self, mut keep: impl FnMut(u32) -> bool) {
        let out: Vec<u32> = self.iter().filter(|&i| !keep(i)).collect();
        out.into_iter().for_each(|i| self.remove(i));
    }
    pub fn iter(&self) -> impl Iterator<Item = u32> + Clone + '_ {
        self.all.iter().rev().copied()
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
}
