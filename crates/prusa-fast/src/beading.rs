//! How many lines fit in a given thickness and how wide each should be: PrusaSlicer's stack of beading strategies, from the
//! innermost (`Distributed`) to the outermost (`Limited`). From `cura-engine`, but PrusaSlicer counts in 32 bits.

use crate::geo::whole32;
use smallvec::SmallVec;

type Widths = SmallVec<[i32; 8]>;

#[derive(Clone, Debug, Default)]
pub struct Beading {
    pub thickness: i32,
    pub widths: Widths,
    pub at: Widths,
}

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Strategy {
    pub outer: i32,
    pub inner: i32,
    pub transition_length: i32,
    pub distribution_radius: i32,
    /// The thinnest wall to print and the thinnest line to print it with
    pub min_feature: i32,
    pub min_bead: i32,
    pub outer_inset: i32,
    /// At most so many lines
    pub max: i32,
    pub transition_angle: f32,
    pub split_middle: f64,
    pub add_middle: f64,
    pub min_variable_ratio: f64,
}

const HUNDREDTH: i32 = 10_000;

impl Strategy {
    // Distributed
    fn optimal(&self) -> i32 {
        if self.max <= 2 {
            self.outer
        } else {
            self.inner
        }
    }
    fn threshold(&self, n: i32) -> f64 {
        if n % 2 == 1 {
            self.split_middle
        } else {
            self.add_middle
        }
    }
    fn d_thickness(&self, n: i32) -> i32 {
        self.optimal().wrapping_mul(n)
    }
    fn d_transition(&self, lower: i32) -> i32 {
        let (a, b) = (self.d_thickness(lower), self.d_thickness(lower + 1));
        whole32(a as f64 + self.threshold(lower) * (b - a) as f64)
    }
    fn d_count(&self, t: i32) -> i32 {
        let w = self.optimal();
        let n = t / w;
        n + (t - n * w >= whole32(w as f64 * self.threshold(n))) as i32
    }
    /// `calc_normalized_weights`
    fn weights(&self, spare: i32, n: i32) -> SmallVec<[f32; 8]> {
        let middle = (n - 1) as f32 / 2.0;
        let r = (self.distribution_radius - 1) as f32;
        let k = if self.distribution_radius >= 2 { 1.0f32 / r * 1.0 / r } else { 1.0 };
        let mut w: SmallVec<[f32; 8]> = (0..n.max(0))
            .map(|i| {
                let off = i as f32 - middle;
                let v = 1.0 - k * (off * off);
                if 0.0 < v {
                    v
                } else {
                    0.0
                }
            })
            .collect();
        let total = w.iter().fold(0.0f32, |a, b| a + b);
        w.iter_mut().for_each(|w| *w /= total);
        let most = -(self.optimal() as f32) / spare as f32 / total;
        let (mut adjust, mut count) = (0.0f32, 0);
        for &w in &w {
            if w > most {
                let over = w - most;
                adjust = if over < adjust { adjust } else { over };
                count += 1;
            }
        }
        let rest = w.len() - count;
        if count > 0 && rest > 0 {
            let more = adjust / rest as f32;
            return w.iter().filter(|w| **w <= most).map(|w| (w + more).max(0.0)).collect();
        }
        w
    }
    fn d_compute(&self, t: i32, n: i32) -> Beading {
        let mut r = Beading { thickness: t, ..Default::default() };
        let spare = t - n * self.optimal();
        let weights = self.weights(spare, n);
        match weights.len() {
            0 => {}
            1 => {
                r.widths.push(t);
                r.at.push(t / 2);
            }
            2 => {
                let w = t / 2;
                r.widths.extend([w, w]);
                r.at.extend([w / 2, t - w / 2]);
            }
            n => {
                let mut sum = 0;
                for (i, weight) in weights.iter().enumerate() {
                    let more = whole32((spare as f32 * weight) as f64);
                    let w = if i == n - 1 { t - sum } else { (self.optimal() + more).max(0) };
                    r.at.push(match (r.at.last(), r.widths.last()) {
                        (Some(a), Some(b)) => a + (b + w) / 2,
                        _ => w / 2,
                    });
                    r.widths.push(w);
                    sum += w;
                }
            }
        }
        r
    }

    // Redistribute: the two outer lines keep their own width
    fn r_thickness(&self, n: i32) -> i32 {
        let inner = (n - 2).max(0);
        self.d_thickness(inner) + self.outer * (n - inner)
    }
    fn r_transition(&self, lower: i32) -> i32 {
        match lower {
            0 => whole32(self.min_variable_ratio * self.outer as f64),
            1 => whole32((1.0 + self.split_middle) * self.outer as f64),
            n => self.d_transition(n - 2) + 2 * self.outer,
        }
    }
    fn r_count(&self, t: i32) -> i32 {
        let o = self.outer as f64;
        if (t as f64) < self.min_variable_ratio * o {
            0
        } else if t <= 2 * self.outer {
            1 + (t as f64 > (1.0 + self.split_middle) * o) as i32
        } else {
            self.d_count(t - 2 * self.outer) + 2
        }
    }
    fn r_compute(&self, t: i32, n: i32) -> Beading {
        let mut r = Beading { thickness: t, ..Default::default() };
        if n == 0 || (t as f64) < self.min_variable_ratio * self.outer as f64 {
            return r;
        }
        let inner = t - 2 * self.outer;
        let w = if n > 2 { (t / 2).min(self.outer) } else { t / n };
        r.widths.push(w);
        r.at.push(w / 2);
        if n > 2 && inner > 0 {
            let i = self.d_compute(inner, n - 2);
            r.widths.extend(i.widths);
            r.at.extend(i.at.into_iter().map(|a| a + self.outer));
        }
        if n > 1 {
            r.widths.push(w);
            r.at.push(t - w / 2);
        }
        r
    }

    // Widening: thin walls, and the outer wall moved in
    fn w_transition(&self, lower: i32) -> i32 {
        if lower == 0 {
            self.min_feature
        } else {
            self.r_transition(lower)
        }
    }
    fn w_count(&self, t: i32) -> i32 {
        if t < self.min_feature {
            0
        } else {
            self.r_count(t).max(1)
        }
    }
    fn w_compute(&self, t: i32, n: i32) -> Beading {
        let mut r = if t < self.optimal() {
            let mut r = Beading { thickness: t, ..Default::default() };
            if t >= self.min_feature {
                r.widths.push(t.max(self.min_bead));
                r.at.push(t / 2);
            }
            r
        } else {
            self.r_compute(t, n)
        };
        if self.outer_inset > 0 && r.widths.iter().filter(|w| **w > 0).count() >= 2 {
            r.at[0] = (r.at[0] + self.outer_inset).min(t / 2);
        }
        r
    }

    // Limited: at most so many lines, and marks of no width where the walls end
    pub fn transition(&self, lower: i32) -> i32 {
        if lower < self.max {
            self.w_transition(lower)
        } else if lower == self.max {
            self.r_thickness(lower + 1) - HUNDREDTH
        } else {
            900_000_000
        }
    }
    pub fn count(&self, t: i32) -> i32 {
        let n = self.w_count(t);
        if n <= self.max {
            n
        } else if n == self.max + 1 && t < self.r_thickness(self.max + 1) - HUNDREDTH {
            self.max
        } else {
            self.max + 1
        }
    }
    pub fn compute(&self, t: i32, n: i32) -> Beading {
        let half = (self.max / 2) as usize;
        if n <= self.max {
            let mut r = self.w_compute(t, n);
            let n = r.at.len();
            if n.is_multiple_of(2) && n as i32 == self.max {
                let (a, w) = (r.at[half - 1], r.widths[half - 1]);
                r.at.insert(half, a + w / 2);
                r.widths.insert(half, 0);
            }
            return r;
        }
        let best = self.r_thickness(self.max);
        let mut r = self.w_compute(best, self.max);
        let n = r.at.len();
        r.thickness = t;
        if n % 2 == 1 {
            r.at[n / 2] = t / 2;
            r.widths[n / 2] = t - best;
        }
        for i in 0..n.div_ceil(2) {
            r.at[n - 1 - i] = t - r.at[i];
        }
        let (a, w) = (r.at[half - 1], r.widths[half - 1]);
        r.at.insert(half, a + w / 2);
        r.widths.insert(half, 0);
        let other = n - (half - 1);
        let (a, w) = (r.at[other], r.widths[other]);
        r.at.insert(other, a - w / 2);
        r.widths.insert(other, 0);
        r
    }
    pub fn transition_length(&self, lower: i32) -> i32 {
        if lower == 0 {
            HUNDREDTH
        } else {
            self.transition_length
        }
    }
    pub fn anchor(&self, lower: i32) -> f32 {
        // The original forgets to pass this question on where the outer wall is inset.
        let (a, b, t) = if self.outer_inset > 0 {
            (self.r_thickness(lower), self.r_thickness(lower + 1), self.w_transition(lower))
        } else {
            (self.d_thickness(lower), self.d_thickness(lower + 1), self.d_transition(lower))
        };
        (1.0 - ((t - a) as f32 / (b - a) as f32) as f64) as f32
    }
}
