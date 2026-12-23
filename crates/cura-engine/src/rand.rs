//! `rand()` of the GNU C library, which decides where random seams go and how fuzzy skin is.

pub struct Rand([i32; 32], usize);

impl Rand {
    /// `srand`
    pub fn new(seed: i64) -> Rand {
        let mut r = vec![if seed == 0 { 1 } else { seed as i32 }];
        for i in 1..31 {
            let w = (16807 * r[i - 1] as i64) % 2147483647;
            r.push(if w < 0 { w + 2147483647 } else { w } as i32);
        }
        (31..34).for_each(|i| r.push(r[i - 31]));
        let mut last = [0; 32];
        (2..34).for_each(|i| last[i % 32] = r[i]);
        let mut r = Rand(last, 34);
        (34..344).for_each(|_| drop(r.next()));
        r
    }
    pub fn next(&mut self) -> usize {
        let i = self.1;
        let v = self.0[(i + 1) % 32].wrapping_add(self.0[(i + 29) % 32]);
        self.0[i % 32] = v;
        self.1 += 1;
        (v as u32 >> 1) as usize
    }
    /// Below `n`
    pub fn below(&mut self, n: i64) -> i64 {
        self.next() as i64 % n.max(1)
    }
}

#[test]
fn as_in_glibc() {
    let mut r = Rand::new(1);
    let first: Vec<usize> = (0..5).map(|_| r.next()).collect();
    assert_eq!(first, [1804289383, 846930886, 1681692777, 1714636915, 1957747793]);
}
