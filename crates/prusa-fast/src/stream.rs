//! What C++ packs for Rust: numbers as they are in memory, lists and texts with their length before them

use crate::clipper::Pt;
use crate::walls::Shape;

pub struct Stream<'a>(pub &'a [u8]);
impl<'a> Stream<'a> {
    pub fn bytes(&mut self, n: usize) -> &'a [u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn some<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0; N];
        out.copy_from_slice(self.bytes(N));
        out
    }
    pub fn flag(&mut self) -> bool {
        self.bytes(1)[0] != 0
    }
    pub fn i32(&mut self) -> i32 {
        i32::from_ne_bytes(self.some())
    }
    pub fn size(&mut self) -> usize {
        u32::from_ne_bytes(self.some()) as usize
    }
    pub fn f32(&mut self) -> f32 {
        f32::from_ne_bytes(self.some())
    }
    pub fn f64(&mut self) -> f64 {
        f64::from_ne_bytes(self.some())
    }
    pub fn at(&mut self) -> usize {
        u64::from_ne_bytes(self.some()) as usize
    }
    pub fn point(&mut self) -> Pt {
        Pt::new(self.i32(), self.i32())
    }
    pub fn points(&mut self) -> Vec<Pt> {
        self.list(Stream::point)
    }
    /// Outlines, no matter which are holes
    pub fn shape(&mut self) -> Shape {
        let mut out = Shape::default();
        for _ in 0..self.size() {
            self.flag();
            out.push(&self.points());
        }
        out
    }
    pub fn text(&mut self) -> String {
        let n = self.size();
        String::from_utf8_lossy(self.bytes(n)).into_owned()
    }
    pub fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let n = self.size();
        (0..n).map(|_| one(self)).collect()
    }
}
