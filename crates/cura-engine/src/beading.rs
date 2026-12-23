//! How many lines fit in a given thickness and how wide each should be: CuraEngine's stack of
//! beading strategies, from the innermost (`Distributed`) to the outermost (`Limited`).

use crate::geo::C;
use smallvec::SmallVec;

#[derive(Clone, Debug, Default)]
pub struct Beading {
    pub thickness: C,
    pub widths: SmallVec<[C; 8]>,
    pub at: SmallVec<[C; 8]>,
}

#[derive(Clone, Debug)]
pub struct Strategy {
    pub outer: C,
    pub inner: C,
    pub split_middle: f64,
    pub add_middle: f64,
    pub transition_length: C,
    pub transition_angle: f64,
    pub distribution_radius: i32,
    pub min_variable_ratio: f64,
    /// Thin walls: the thinnest feature to print and the thinnest line to print it with.
    pub widening: Option<(C, C)>,
    pub outer_inset: C,
    pub inner_inset: C,
    pub max: C,
}

impl Strategy {
    // Distributed
    fn d_thickness(&self, n: C) -> C {
        self.inner * n
    }
    fn d_transition(&self, lower: C) -> C {
        let (a, b) = (self.d_thickness(lower), self.d_thickness(lower + 1));
        (a as f64 + if lower % 2 == 1 { self.split_middle } else { self.add_middle } * (b - a) as f64) as C
    }
    fn d_count(&self, t: C) -> C {
        let n = t / self.inner;
        let rest = t - n * self.inner;
        let min = (self.inner as f64 * if n % 2 == 1 { self.split_middle } else { self.add_middle }) as C;
        n + (rest >= min) as C
    }
    fn d_compute(&self, t: C, n: C) -> Beading {
        let mut r = Beading { thickness: t, ..Default::default() };
        match n {
            1 => {
                r.widths.push(t);
                r.at.push(t / 2);
            }
            2 => {
                let w = t / 2;
                r.widths.extend([w, w]);
                r.at.extend([w / 2, t - w / 2]);
            }
            n if n > 2 => {
                let spare = (t - n * self.inner) as f64;
                let middle = (n - 1) as f64 / 2.0;
                let k = match self.distribution_radius {
                    d if d >= 2 => (1.0 / (d - 1) as f32 / (d - 1) as f32) as f64,
                    _ => 1.0,
                };
                let weight = |i: C| {
                    let off = i as f64 - middle;
                    (1.0 - k * off * off).max(0.0)
                };
                let total: f64 = (0..n).map(weight).sum();
                for i in 0..n {
                    let w = self.inner + (spare * (weight(i) / total)) as C;
                    r.at.push(match (r.at.last(), r.widths.last()) {
                        (Some(a), Some(b)) => a + (b + w) / 2,
                        _ => w / 2,
                    });
                    r.widths.push(w);
                }
            }
            _ => {}
        }
        r
    }

    // Redistribute: the two outer lines keep their own width
    fn r_thickness(&self, n: C) -> C {
        let inner = (n - 2).max(0);
        self.d_thickness(inner) + self.outer * (n - inner)
    }
    fn r_transition(&self, lower: C) -> C {
        match lower {
            0 => (self.min_variable_ratio * self.outer as f64) as C,
            1 => ((1.0 + self.split_middle) * self.outer as f64) as C,
            n => self.d_transition(n - 2) + 2 * self.outer,
        }
    }
    fn r_count(&self, t: C) -> C {
        let o = self.outer as f64;
        if (t as f64) < self.min_variable_ratio * o {
            0
        } else if t <= 2 * self.outer {
            1 + (t as f64 > (1.0 + self.split_middle) * o) as C
        } else {
            self.d_count(t - 2 * self.outer) + 2
        }
    }
    fn r_compute(&self, t: C, n: C) -> Beading {
        if n == 0 || (t as f64) < self.min_variable_ratio * self.outer as f64 {
            return Beading { thickness: t, ..Default::default() };
        }
        let inner = t - 2 * self.outer;
        let mut r = Beading::default();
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
        r.thickness = t;
        r
    }

    // Widening: thin walls
    fn w_transition(&self, lower: C) -> C {
        match self.widening {
            Some((min, _)) if lower == 0 => min,
            _ => self.r_transition(lower),
        }
    }
    fn w_count(&self, t: C) -> C {
        match self.widening {
            Some((min, _)) if t < min => 0,
            Some(_) => self.r_count(t).max(1),
            None => self.r_count(t),
        }
    }
    fn w_compute(&self, t: C, n: C) -> Beading {
        let mut r = match self.widening {
            Some((min, line)) if t < self.inner => {
                let mut r = Beading { thickness: t, ..Default::default() };
                if t >= min {
                    r.widths.push(t.max(line));
                    r.at.push(t / 2);
                }
                r
            }
            _ => self.r_compute(t, n),
        };
        if r.widths.iter().filter(|w| **w > 0).count() >= 2 {
            if self.outer_inset > 0 {
                r.at[0] = (r.at[0] + self.outer_inset).min(t / 2);
            }
            if self.inner_inset != 0 {
                r.at.iter_mut().skip(1).for_each(|a| *a += self.inner_inset);
            }
        }
        r
    }

    // Limited: at most so many lines, and marks of no width where the walls end
    pub fn transition(&self, lower: C) -> C {
        if lower < self.max {
            self.w_transition(lower)
        } else if lower == self.max {
            self.r_thickness(lower + 1) - 10
        } else {
            9_000_000
        }
    }
    pub fn count(&self, t: C) -> C {
        let n = self.w_count(t);
        if n <= self.max {
            n
        } else if n == self.max + 1 && t < self.r_thickness(self.max + 1) - 10 {
            self.max
        } else {
            self.max + 1
        }
    }
    pub fn compute(&self, t: C, n: C) -> Beading {
        let half = (self.max / 2) as usize;
        if n <= self.max {
            let mut r = self.w_compute(t, n);
            let n = r.at.len();
            if n.is_multiple_of(2) && n as C == self.max && half > 0 {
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
        if half == 0 || n == 0 {
            return r;
        }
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
    pub fn transition_length(&self, lower: C) -> C {
        if lower == 0 {
            10
        } else {
            self.transition_length
        }
    }
    pub fn anchor(&self, lower: C) -> f64 {
        // The original forgets to pass this question on where walls are inset.
        let inset = self.outer_inset > 0 || self.inner_inset != 0;
        let (a, b, t) = if inset {
            (self.r_thickness(lower), self.r_thickness(lower + 1), self.w_transition(lower))
        } else {
            (self.d_thickness(lower), self.d_thickness(lower + 1), self.d_transition(lower))
        };
        1.0 - (t - a) as f64 / (b - a) as f64
    }
}
