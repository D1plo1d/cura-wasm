//! Paints a model by where its dots are, for tests

use serde_json::Value as Json;

/// `std::mt19937`
struct Dice {
    s: [u32; 624],
    at: usize,
}
impl Dice {
    fn new(seed: u32) -> Dice {
        let mut s = [seed; 624];
        for i in 1..624 {
            s[i] = (s[i - 1] ^ s[i - 1] >> 30).wrapping_mul(1_812_433_253).wrapping_add(i as u32);
        }
        Dice { s, at: 624 }
    }
    fn next(&mut self) -> u32 {
        if self.at == 624 {
            for i in 0..624 {
                let y = self.s[i] & 0x8000_0000 | self.s[(i + 1) % 624] & 0x7fff_ffff;
                self.s[i] = self.s[(i + 397) % 624] ^ y >> 1 ^ if y & 1 != 0 { 0x9908_b0df } else { 0 };
            }
            self.at = 0;
        }
        let mut y = self.s[self.at];
        self.at += 1;
        y ^= y >> 11;
        y ^= y << 7 & 0x9d2c_5680;
        y ^= y << 15 & 0xefc6_0000;
        y ^ y >> 18
    }
}

/// `with`: "colours", or a number for spots of any colour anywhere, or {"seams": number} for spots with and without seams, or
/// something else for seams and supports
pub fn dots(corners: &[f32], places: &[f32], [w, h]: [usize; 2], with: &Json) -> Vec<u8> {
    let colours = with == "colours";
    let seams = with.is_object();
    let seed = with["seams"].as_u64().or(with.as_u64());
    let mut spots = vec![];
    if let Some(seed) = seed {
        let mut any = Dice::new(seed as u32);
        for _ in 0..2 + any.next() % 14 {
            let at: [f64; 3] = std::array::from_fn(|_| (any.next() % 500) as f64 / 10.0 - 25.0);
            spots.push((at, if seams { any.next() % 3 } else { (any.next() % 6) << 4 } as u8));
        }
    }
    let mut dots = vec![0; w * h];
    for (p, c) in places.chunks_exact(6).zip(corners.chunks_exact(9)) {
        let u = |k: usize| p[k * 2] as f64 * w as f64;
        let v = |k: usize| p[k * 2 + 1] as f64 * h as f64;
        let area = (u(1) - u(0)) * (v(2) - v(0)) - (u(2) - u(0)) * (v(1) - v(0));
        let ends = |f: &dyn Fn(usize) -> f64| (f(0).min(f(1)).min(f(2)), f(0).max(f(1)).max(f(2)));
        let ((x0, x1), (y0, y1)) = (ends(&u), ends(&v));
        for y in (y0 as usize..h).take_while(|y| *y as f64 <= y1) {
            for x in (x0 as usize..w).take_while(|x| *x as f64 <= x1) {
                let (px, py) = (x as f64 + 0.5 - u(0), y as f64 + 0.5 - v(0));
                let b = (px * (v(2) - v(0)) - (u(2) - u(0)) * py) / area;
                let d = ((u(1) - u(0)) * py - px * (v(1) - v(0))) / area;
                if b < -0.01 || d < -0.01 || b + d > 1.01 {
                    continue;
                }
                let at = |k: usize| c[k] as f64 + b * (c[3 + k] - c[k]) as f64 + d * (c[6 + k] - c[k]) as f64;
                let far = |s: &([f64; 3], u8)| (0..3).map(|k| (s.0[k] - at(k)) * (s.0[k] - at(k))).sum::<f64>();
                dots[y * w + x] = if let Some(first) = spots.first() {
                    spots.iter().fold(first, |a, b| if far(b) < far(a) { b } else { a }).1
                } else if colours {
                    (if at(2) > 12.0 + at(0) / 3.0 { 2 } else { 1 }) << 4
                } else {
                    let side = |v: f64, a: f64, b: f64| if v > a { 1 } else { 2 * (v < b) as u8 };
                    side(at(0), 2.0, -4.0) | side(at(1), 3.0, -6.0) << 2
                };
            }
        }
    }
    dots
}
