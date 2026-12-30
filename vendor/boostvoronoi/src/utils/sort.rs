//! `std::sort` of GNU's C++ library settles ties in its own way, and PrusaSlicer's output depends on it.

fn sift<T: Copy>(v: &mut [T], mut hole: usize, x: T, less: impl Fn(&T, &T) -> bool) {
    let (top, n) = (hole, v.len());
    let mut c = hole;
    while (c as isize) < (n as isize - 1) / 2 {
        c = 2 * (c + 1);
        if less(&v[c], &v[c - 1]) {
            c -= 1;
        }
        v[hole] = v[c];
        hole = c;
    }
    if n & 1 == 0 && c as isize == (n as isize - 2) / 2 {
        c = 2 * (c + 1);
        v[hole] = v[c - 1];
        hole = c - 1;
    }
    while hole > top {
        let up = (hole - 1) / 2;
        if !less(&v[up], &x) {
            break;
        }
        v[hole] = v[up];
        hole = up;
    }
    v[hole] = x;
}

fn shift<T: Copy>(v: &mut [T], mut i: usize, less: impl Fn(&T, &T) -> bool) {
    let x = v[i];
    while less(&x, &v[i - 1]) {
        v[i] = v[i - 1];
        i -= 1;
    }
    v[i] = x;
}
fn insertion<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    for i in 1..v.len() {
        if less(&v[i], &v[0]) {
            v[..=i].rotate_right(1);
        } else {
            shift(v, i, less);
        }
    }
}
/// Splits at the middle one of three. Gives where the upper part begins.
fn part<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) -> usize {
    let n = v.len();
    let (a, b, c) = (1, n / 2, n - 1);
    let m = if less(&v[a], &v[b]) {
        if less(&v[b], &v[c]) {
            b
        } else if less(&v[a], &v[c]) {
            c
        } else {
            a
        }
    } else if less(&v[a], &v[c]) {
        a
    } else if less(&v[b], &v[c]) {
        c
    } else {
        b
    };
    v.swap(0, m);
    let (mut i, mut j) = (1, n);
    loop {
        while less(&v[i], &v[0]) {
            i += 1;
        }
        j -= 1;
        while less(&v[0], &v[j]) {
            j -= 1;
        }
        if i >= j {
            return i;
        }
        v.swap(i, j);
        i += 1;
    }
}
fn heap<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    for i in (0..v.len() / 2).rev() {
        let x = v[i];
        sift(v, i, x, less);
    }
}
fn unheap<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    for i in (1..v.len()).rev() {
        let x = v[i];
        v[i] = v[0];
        sift(&mut v[..i], 0, x, less);
    }
}
/// The least `count` as a heap in front of the others
fn heap_select<T: Copy>(v: &mut [T], count: usize, less: impl Fn(&T, &T) -> bool + Copy) {
    heap(&mut v[..count], less);
    for i in count..v.len() {
        if less(&v[i], &v[0]) {
            let x = v[i];
            v[i] = v[0];
            sift(&mut v[..count], 0, x, less);
        }
    }
}
/// `std::partial_sort`
pub fn partial_sort<T: Copy>(v: &mut [T], count: usize, less: impl Fn(&T, &T) -> bool + Copy) {
    if count > 0 {
        heap_select(v, count, less);
        unheap(&mut v[..count], less);
    }
}
/// `std::nth_element`
pub fn nth_element<T: Copy>(mut v: &mut [T], mut k: usize, less: impl Fn(&T, &T) -> bool + Copy) {
    if k >= v.len() {
        return;
    }
    let mut depth = 2 * v.len().ilog2();
    while v.len() > 3 {
        if depth == 0 {
            heap_select(v, k + 1, less);
            v.swap(0, k);
            return;
        }
        depth -= 1;
        let i = part(v, less);
        let (l, r) = v.split_at_mut(i);
        if i <= k {
            (v, k) = (r, k - i);
        } else {
            v = l;
        }
    }
    insertion(v, less);
}

fn merge<T: Copy>(a: &[T], b: &[T], to: &mut [T], less: impl Fn(&T, &T) -> bool) {
    let (mut i, mut j) = (0, 0);
    for to in to {
        let second = i == a.len() || j < b.len() && less(&b[j], &a[i]);
        *to = if second { b[j] } else { a[i] };
        (i, j) = if second { (i, j + 1) } else { (i + 1, j) };
    }
}
/// `std::stable_sort`. How it does it only matters if `less` contradicts itself.
pub fn stable_sort<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    let n = v.len();
    let mid = n.div_ceil(2);
    let mut other = v[..mid].to_vec();
    let (a, b) = v.split_at_mut(mid);
    for half in [a, b] {
        half.chunks_mut(7).for_each(|c| insertion(c, less));
        let other = &mut other[..half.len()];
        let step = |from: &[T], to: &mut [T], size: usize| {
            for (from, to) in from.chunks(size * 2).zip(to.chunks_mut(size * 2)) {
                let (a, b) = from.split_at(size.min(from.len()));
                merge(a, b, to, less);
            }
        };
        let mut size = 7;
        while size < half.len() {
            step(half, other, size);
            step(other, half, size * 2);
            size *= 4;
        }
    }
    if n % 2 == 0 {
        other.copy_from_slice(&v[..mid]);
        let second = v[mid..].to_vec();
        merge(&other, &second, v, less);
        return;
    }
    // From the end
    let (first, second) = (v[..mid].to_vec(), v[mid..].to_vec());
    let (mut i, mut j) = (first.len(), second.len());
    for k in (0..n).rev() {
        let one = j == 0 || i > 0 && less(&second[j - 1], &first[i - 1]);
        v[k] = if one { first[i - 1] } else { second[j - 1] };
        (i, j) = if one { (i - 1, j) } else { (i, j - 1) };
    }
}

/// `std::sort` of GNU's C++ library: which of two equals comes first is up to it, and it shows.
pub fn sort<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    const SMALL: usize = 16;
    fn intro<T: Copy>(mut v: &mut [T], mut depth: u32, less: impl Fn(&T, &T) -> bool + Copy) {
        while v.len() > SMALL {
            if depth == 0 {
                heap(v, less);
                unheap(v, less);
                return;
            }
            depth -= 1;
            let i = part(v, less);
            let (l, r) = v.split_at_mut(i);
            intro(r, depth, less);
            v = l;
        }
    }
    if v.len() < 2 {
        return;
    }
    intro(v, 2 * v.len().ilog2(), less);
    if v.len() > SMALL {
        insertion(&mut v[..SMALL], less);
        for i in SMALL..v.len() {
            shift(v, i, less);
        }
    } else {
        insertion(v, less);
    }
}

/// `std::priority_queue`: the greatest by `less` comes out first.
pub struct Queue<T, F> {
    v: Vec<T>,
    less: F,
}

impl<T: Copy, F: Fn(&T, &T) -> bool> Queue<T, F> {
    pub fn first(&self) -> Option<&T> {
        self.v.first()
    }
    pub fn new(less: F) -> Queue<T, F> {
        Queue { v: vec![], less }
    }
    pub fn push(&mut self, x: T) {
        let mut hole = self.v.len();
        self.v.push(x);
        while hole > 0 {
            let up = (hole - 1) / 2;
            if !(self.less)(&self.v[up], &x) {
                break;
            }
            self.v[hole] = self.v[up];
            hole = up;
        }
        self.v[hole] = x;
    }
    pub fn pop(&mut self) -> Option<T> {
        let top = *self.v.first()?;
        let last = self.v.pop().unwrap();
        if !self.v.is_empty() {
            sift(&mut self.v, 0, last, &self.less);
        }
        Some(top)
    }
}
