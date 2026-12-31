//! Finding the nearest of many points, and a queue whose items may change: PrusaSlicer's `KDTreeIndirect` and
//! `MutablePriorityQueue`. Which of several equals comes first is the same too.

pub const NONE: usize = usize::MAX;

/// `KDTreeIndirect` of points
pub struct Tree<const D: usize> {
    points: Vec<[f64; D]>,
    nodes: Vec<u32>,
}
const EMPTY: u32 = u32::MAX;
impl<const D: usize> Tree<D> {
    pub fn new(points: Vec<[f64; D]>) -> Tree<D> {
        let mut t = Tree { nodes: vec![], points };
        if !t.points.is_empty() {
            t.nodes = vec![EMPTY; (t.points.len() + 1).next_power_of_two()];
            let mut all: Vec<u32> = (0..t.points.len() as u32).collect();
            t.build(&mut all, 0, 0);
        }
        t
    }
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.points.len()
    }
    pub fn point(&self, i: usize) -> [f64; D] {
        self.points[i]
    }
    fn build(&mut self, all: &mut [u32], node: usize, axis: usize) {
        let Some(last) = all.len().checked_sub(1) else { return };
        let mid = last / 2;
        split(all, mid, |i| self.points[*i as usize][axis]);
        self.nodes[node] = all[mid];
        let axis = (axis + 1) % D;
        self.build(&mut all[..mid], node * 2 + 1, axis);
        self.build(&mut all[mid + 1..], node * 2 + 2, axis);
    }
    /// `find_closest_point`: the nearest one that is `good`
    pub fn nearest(&self, p: [f64; D], mut good: impl FnMut(usize) -> bool) -> Option<usize> {
        let mut best = (NONE, f64::MAX);
        self.visit(p, 0, 0, &mut |i, d| {
            if good(i) && best.1 >= d() {
                best = (i, d());
            }
            best.1
        });
        (best.0 != NONE).then_some(best.0)
    }
    /// `find_nearby_points`: all that are nearer than `most`
    pub fn within(&self, p: [f64; D], most: f64) -> Vec<usize> {
        let mut found = vec![];
        self.visit(p, 0, 0, &mut |i, d| {
            if d() < most * most {
                found.push(i);
            }
            most * most
        });
        found
    }
    /// `f` gets a point and how far that is, squared, and says how far to look on.
    fn visit(&self, p: [f64; D], node: usize, axis: usize, f: &mut dyn FnMut(usize, &dyn Fn() -> f64) -> f64) {
        let Some(&i) = self.nodes.get(node).filter(|i| **i != EMPTY) else { return };
        let q = &self.points[i as usize];
        let reach = f(i as usize, &|| p.iter().zip(q).fold(0.0, |s, (a, b)| s + (a - b) * (a - b)));
        let d = p[axis] - q[axis];
        let both = d * d < reach + 1e-4;
        let next = (axis + 1) % D;
        if both || d <= 0.0 {
            self.visit(p, node * 2 + 1, next, f);
        }
        if both || d > 0.0 {
            self.visit(p, node * 2 + 2, next, f);
        }
    }
}

/// `partition_input`: puts the `k`th one where it belongs, lower ones in front of it and higher ones behind.
pub fn split<T, V: Copy + PartialOrd>(all: &mut [T], k: usize, value: impl Fn(&T) -> V) {
    let Some(mut right) = all.len().checked_sub(1) else { return };
    let mut left = 0;
    while left < right {
        let mid = (left + right) / 2;
        for (a, b) in [(left, mid), (left, right), (mid, right)] {
            if value(&all[a]) > value(&all[b]) {
                all.swap(a, b);
            }
        }
        let pivot = value(&all[mid]);
        if right <= left + 2 {
            return;
        }
        let (mut i, mut j) = (left, right - 1);
        all.swap(mid, j);
        loop {
            i += 1;
            while value(&all[i]) < pivot {
                i += 1;
            }
            j -= 1;
            while value(&all[j]) > pivot && i < j {
                j -= 1;
            }
            if i >= j {
                break;
            }
            all.swap(i, j);
        }
        all.swap(i, right - 1);
        match k.cmp(&i) {
            std::cmp::Ordering::Less => right = i - 1,
            std::cmp::Ordering::Equal => return,
            std::cmp::Ordering::Greater => left = i + 1,
        }
    }
}

/// `MutablePriorityQueue` of numbers, each with what it is worth. The least comes first.
#[derive(Default)]
pub struct Queue {
    heap: Vec<(f64, u32)>,
    /// Where each number is, or `EMPTY`
    at: Vec<u32>,
}
impl Queue {
    pub fn new(count: usize) -> Queue {
        Queue { heap: Vec::with_capacity(count), at: vec![EMPTY; count] }
    }
    /// Makes room for one more number.
    pub fn grow(&mut self) {
        self.at.push(EMPTY);
    }
    pub fn has(&self, i: usize) -> bool {
        self.at[i] != EMPTY
    }
    pub fn first(&self) -> Option<usize> {
        self.heap.first().map(|h| h.1 as usize)
    }
    pub fn worth(&self, i: usize) -> f64 {
        self.heap[self.at[i] as usize].0
    }
    fn put(&mut self, k: usize, item: (f64, u32)) {
        self.at[item.1 as usize] = k as u32;
        self.heap[k] = item;
    }
    pub fn push(&mut self, i: usize, worth: f64) {
        let item = (worth, i as u32);
        self.heap.push(item);
        self.put(self.heap.len() - 1, item);
        self.up(self.heap.len() - 1);
    }
    pub fn pop(&mut self) -> Option<usize> {
        let first = self.first()?;
        self.at[first] = EMPTY;
        let last = self.heap.pop()?;
        if !self.heap.is_empty() {
            self.put(0, last);
            self.down(0);
        }
        Some(first)
    }
    pub fn remove(&mut self, i: usize) {
        let k = self.at[i] as usize;
        self.at[i] = EMPTY;
        let Some(last) = self.heap.pop() else { return };
        if k < self.heap.len() {
            self.put(k, last);
            self.down(k);
            self.up(k);
        }
    }
    /// Gives a number that may be in it another worth
    pub fn set(&mut self, i: usize, worth: f64) {
        if self.has(i) {
            self.remove(i);
        }
        self.push(i, worth);
    }
    /// Goes all the way up, as the original does: equals change places.
    fn up(&mut self, mut k: usize) {
        while k > 0 {
            let above = (k - 1) / 2;
            let (a, b) = (self.heap[above], self.heap[k]);
            if a.0 >= b.0 {
                self.put(k, a);
                self.put(above, b);
            }
            k = above;
        }
    }
    fn down(&mut self, mut k: usize) {
        loop {
            let mut next = k * 2 + 1;
            if next >= self.heap.len() {
                return;
            }
            if next + 1 < self.heap.len() && self.heap[next].0 >= self.heap[next + 1].0 {
                next += 1;
            }
            let (a, b) = (self.heap[k], self.heap[next]);
            if a.0 < b.0 {
                return;
            }
            self.put(next, a);
            self.put(k, b);
            k = next;
        }
    }
}
