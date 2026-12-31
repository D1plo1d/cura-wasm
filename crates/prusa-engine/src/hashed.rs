//! A `std::unordered_set` of GNU's C++ library, for those who go through one: its order is up to it, and it shows.

const NONE: u32 = u32::MAX;
/// How many buckets it goes on to as it grows, each time to the next prime from twice as many
const SIZES: [u64; 22] = [
    13, 29, 59, 127, 257, 541, 1109, 2357, 5087, 10273, 20753, 42043, 85229, 172933, 351061, 712697, 1447153, 2938679,
    5967347, 12117689, 24607243, 49969847,
];
struct Node<T> {
    value: T,
    hash: u64,
    next: u32,
}
/// `hash` has to give the same as the `std::hash` that is used there.
pub struct Set<T> {
    nodes: Vec<Node<T>>,
    first: u32,
    /// The node before the first one of each bucket, with `START` for none
    buckets: Vec<u32>,
    grown: usize,
    hash: fn(&T) -> u64,
}
const START: u32 = u32::MAX - 1;
impl<T: PartialEq> Set<T> {
    pub fn new(hash: fn(&T) -> u64) -> Set<T> {
        Set { nodes: vec![], first: NONE, buckets: vec![], grown: 0, hash }
    }
    fn bucket(&self, k: u32) -> usize {
        (self.nodes[k as usize].hash % self.buckets.len() as u64) as usize
    }
    /// A node goes to the front of its bucket, and a new bucket to the front of all.
    fn link(&mut self, k: u32) {
        let b = self.bucket(k);
        match self.buckets[b] {
            NONE => {
                self.nodes[k as usize].next = self.first;
                if self.first != NONE {
                    let other = self.bucket(self.first);
                    self.buckets[other] = k;
                }
                self.first = k;
                self.buckets[b] = START;
            }
            START => {
                self.nodes[k as usize].next = self.first;
                self.first = k;
            }
            before => {
                self.nodes[k as usize].next = self.nodes[before as usize].next;
                self.nodes[before as usize].next = k;
            }
        }
    }
    pub fn has(&self, value: &T) -> bool {
        if self.buckets.is_empty() {
            return false;
        }
        let hash = (self.hash)(value);
        let b = (hash % self.buckets.len() as u64) as usize;
        let mut k = match self.buckets[b] {
            NONE => return false,
            START => self.first,
            before => self.nodes[before as usize].next,
        };
        while k != NONE && self.bucket(k) == b {
            let n = &self.nodes[k as usize];
            if n.hash == hash && n.value == *value {
                return true;
            }
            k = n.next;
        }
        false
    }
    pub fn insert(&mut self, value: T) {
        if self.has(&value) {
            return;
        }
        if self.nodes.len() >= self.buckets.len() {
            let all = self.order();
            self.buckets = vec![NONE; SIZES.get(self.grown).copied().unwrap_or(u32::MAX as u64) as usize];
            self.grown += 1;
            self.first = NONE;
            all.into_iter().for_each(|k| self.link(k));
        }
        let hash = (self.hash)(&value);
        self.nodes.push(Node { value, hash, next: NONE });
        self.link(self.nodes.len() as u32 - 1);
    }
    fn order(&self) -> Vec<u32> {
        let mut all = Vec::with_capacity(self.nodes.len());
        let mut k = self.first;
        while k != NONE {
            all.push(k);
            k = self.nodes[k as usize].next;
        }
        all
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.order().into_iter().map(|k| &self.nodes[k as usize].value)
    }
}
