//! GNU's C++ library where it shows: `std::sort` and `std::priority_queue` settle ties in their
//! own way, and CuraEngine's output depends on it.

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

/// `std::sort` of GNU's C++ library: which of two equals comes first is up to it, and it shows.
pub fn sort<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool + Copy) {
    const SMALL: usize = 16;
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
    fn intro<T: Copy>(mut v: &mut [T], mut depth: u32, less: impl Fn(&T, &T) -> bool + Copy) {
        while v.len() > SMALL {
            let n = v.len();
            if depth == 0 {
                for i in (0..=(n - 2) / 2).rev() {
                    let x = v[i];
                    sift(v, i, x, less);
                }
                for i in (1..n).rev() {
                    let x = v[i];
                    v[i] = v[0];
                    sift(&mut v[..i], 0, x, less);
                }
                return;
            }
            depth -= 1;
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
                    break;
                }
                v.swap(i, j);
                i += 1;
            }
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
    pub fn peek(&self) -> Option<&T> {
        self.v.first()
    }
    pub fn is_empty(&self) -> bool {
        self.v.is_empty()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_order() {
        let mut x = 12345u64;
        let mut next = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) as u32
        };
        for n in [0, 1, 2, 15, 16, 17, 40, 1000] {
            let mut v: Vec<u32> = (0..n).map(|_| next() % 50).collect();
            let mut w = v.clone();
            let mut q = Queue::new(|a: &u32, b: &u32| a < b);
            v.iter().for_each(|&i| q.push(i));
            sort(&mut v, |a, b| a < b);
            w.sort();
            assert_eq!(v, w);
            w.reverse();
            assert_eq!(std::iter::from_fn(|| q.pop()).collect::<Vec<_>>(), w);
        }
    }
}
