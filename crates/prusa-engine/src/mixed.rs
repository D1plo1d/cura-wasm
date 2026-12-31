//! Filaments that are mixed from others, one layer of this and one of that: PrusaSlicer's `FullSpectrum`

use crate::stream::Stream;

/// How many layers each step of a fade has at least, and how many steps there are at most
const PER_BAND: usize = 10;
const MOST_BANDS: usize = 11;

/// `VirtualExtruder`. Nozzles count from 1 here.
#[derive(Clone, Debug, PartialEq)]
pub struct Mixed {
    pub id: usize,
    /// Which filaments, and how much of each
    pub parts: Vec<(usize, f64)>,
    pub fade: Option<Fade>,
}
/// From one filament to the next with height
#[derive(Clone, Debug, PartialEq)]
pub struct Fade {
    /// Without both, wherever the filament is used without a gap
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Which filaments, and where between 0 and 1
    pub stops: Vec<(usize, f64)>,
}
fn count(v: i32) -> f64 {
    v as f64
}
/// `quantise_component_counts`: how often each part comes, at least once
fn counts(parts: &[(usize, f64)]) -> Vec<i32> {
    let all = parts.iter().fold(0.0, |a, p| a + p.1);
    let mut out = vec![];
    for cycle in 2..=64 {
        out = parts.iter().map(|p| ((p.1 / all * count(cycle)).round() as i32).max(1)).collect();
        let sum = count(out.iter().sum());
        let off = |(p, n): (&(usize, f64), &i32)| (p.1 / all - count(*n) / sum).abs();
        if parts.iter().zip(&out).map(off).fold(0.0, |a, b| if a < b { b } else { a }) <= 0.03 {
            break;
        }
    }
    let common = |mut a: i32, mut b: i32| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let by = out.iter().copied().fold(0, common);
    out.iter().map(|n| n / by).collect()
}
/// `build_canonical_cycle`: which filament comes after which
fn cycle(parts: &[(usize, f64)]) -> Vec<usize> {
    if parts.len() < 2 {
        return parts.iter().map(|p| p.0).collect();
    }
    let counts = counts(parts);
    let all: i32 = counts.iter().sum();
    let mut used = vec![0; counts.len()];
    (1..=all)
        .map(|k| {
            let (mut best, mut most) = (0, f64::NEG_INFINITY);
            for (i, n) in counts.iter().enumerate() {
                let due = count(k * n) / count(all) - count(used[i]);
                if due > most {
                    (best, most) = (i, due);
                }
            }
            used[best] += 1;
            parts[best].0
        })
        .collect()
}
/// `stop_weights_at_t`, in steps of `STEP`
fn weights(stops: &[(usize, f64)], t: f64) -> Vec<f64> {
    const STEP: f64 = 0.1;
    let last = stops.len() - 1;
    let mut out = vec![0.0; stops.len()];
    if t <= stops[0].1 {
        out[0] = 1.0;
    } else if t >= stops[last].1 {
        out[last] = 1.0;
    } else {
        let next = (1..last).find(|i| stops[*i].1 >= t).unwrap_or(last);
        let up = (t - stops[next - 1].1) / (stops[next].1 - stops[next - 1].1);
        out[next - 1] = 1.0 - up;
        out[next] = up;
    }
    out.iter_mut().for_each(|w| *w = (*w / STEP).round() * STEP);
    let sum = out.iter().fold(0.0, |a, w| a + w);
    if sum > 0.0 {
        out.iter_mut().for_each(|w| *w /= sum);
    }
    out
}
impl Mixed {
    pub fn read(s: &mut Stream) -> Mixed {
        let part = |s: &mut Stream| (s.size(), s.f64());
        let maybe = |s: &mut Stream| s.flag().then(|| s.f64());
        let (id, parts) = (s.size(), s.list(part));
        Mixed { id, parts, fade: s.flag().then(|| Fade { from: maybe(s), to: maybe(s), stops: s.list(part) }) }
    }
    /// `expand_virtual_extruders`: all filaments it can be
    pub fn used(&self) -> impl Iterator<Item = usize> + '_ {
        let of = |p: &(usize, f64)| p.0;
        self.fade.as_ref().map_or(&self.parts, |f| &f.stops).iter().map(of)
    }
    /// Which filament each layer gets, or 0 for the mixed one itself. `used`: in which layers it is
    pub fn layers(&self, z: &[f64], used: impl Fn(usize) -> bool) -> Vec<usize> {
        if let Some(f) = &self.fade {
            if let (Some(a), Some(b)) = (f.from, f.to) {
                return f.layers(z, &[(a, b)]);
            }
            // `detect_gradient_ranges`
            let mut ranges = vec![];
            let mut from = None;
            for i in 0..=z.len() {
                match (i < z.len() && used(i), from) {
                    (true, None) => from = Some(i),
                    (false, Some(k)) => {
                        ranges.push((z[k], z[i - 1]));
                        from = None;
                    }
                    _ => {}
                }
            }
            return f.layers(z, &ranges);
        }
        let mut all = match &self.parts[..] {
            [] => vec![1],
            [one] => vec![one.0],
            many => cycle(&many.iter().copied().filter(|p| p.1 > 0.0).collect::<Vec<_>>()),
        };
        if all.is_empty() {
            all.push(self.parts[0].0);
        }
        (0..z.len()).map(|i| all[i % all.len()]).collect()
    }
}
impl Fade {
    /// `resolve_gradient_with_ranges`
    fn layers(&self, z: &[f64], ranges: &[(f64, f64)]) -> Vec<usize> {
        let mut out = vec![0; z.len()];
        if self.stops.len() < 2 {
            return out;
        }
        for (low, high) in ranges {
            let tall = high - low;
            let within: Vec<usize> = (0..z.len()).filter(|i| z[*i] >= *low && z[*i] <= *high).collect();
            // Not a number is not more than 0 either.
            if tall.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || within.is_empty() {
                continue;
            }
            let bands = (within.len() / PER_BAND).clamp(2, MOST_BANDS);
            let cycles: Vec<Vec<usize>> = (0..bands)
                .map(|b| {
                    let t = (b as f64 + 0.5) / bands as f64;
                    let w = weights(&self.stops, t);
                    let all = cycle(
                        &self.stops.iter().zip(w).filter(|(_, w)| *w > 0.0).map(|(s, w)| (s.0, w)).collect::<Vec<_>>(),
                    );
                    if all.is_empty() {
                        vec![self.stops[if t <= 0.5 { 0 } else { self.stops.len() - 1 }].0]
                    } else {
                        all
                    }
                })
                .collect();
            let mut first = vec![None; bands];
            for (k, i) in within.into_iter().enumerate() {
                let t = ((z[i] - low) / tall).clamp(0.0, 1.0);
                let b = ((t * bands as f64) as usize).min(bands - 1);
                out[i] = cycles[b][(k - *first[b].get_or_insert(k)) % cycles[b].len()];
            }
        }
        out
    }
}
