//! Gets a model ready to be painted: every triangle gets its own patch of one picture, about as large as it is.

use std::collections::HashMap;

/// Longer lines than this are cut in half. The original loses its way on painted triangles above some 55 mm.
const LONG: f32 = 40.0;
/// The largest picture that every phone can show
const MOST: usize = 4096;
/// Spare dots around each patch, so that rounding never ends up in another one
const PAD: usize = 1;
/// How large a dot is in millimetres, if the model is not too large for that
const FINE: f32 = 0.25;

type P = [f32; 3];

fn long(a: P, b: P) -> f32 {
    (0..3).map(|k| (a[k] - b[k]) * (a[k] - b[k])).sum::<f32>().sqrt()
}

/// Cuts long lines in half until there are none. Triangles that share a line cut it at the same spot.
pub fn split(corners: &[P]) -> Vec<P> {
    let mut out = vec![];
    let mut todo: Vec<[P; 3]> = corners.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let mut middles: HashMap<[[u32; 3]; 2], P> = HashMap::new();
    while let Some(t) = todo.pop() {
        // The longest line first, or else flat triangles would never end
        let k = (0..3).max_by(|&i, &j| long(t[i], t[(i + 1) % 3]).total_cmp(&long(t[j], t[(j + 1) % 3]))).unwrap();
        let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
        if long(a, b) <= LONG || out.len() + todo.len() * 3 > 30_000_000 {
            out.extend([a, b, c]);
            continue;
        }
        let mut key = [a, b].map(|p| p.map(f32::to_bits));
        key.sort();
        let m = *middles.entry(key).or_insert_with(|| std::array::from_fn(|k| (a[k] + b[k]) / 2.0));
        todo.extend([[a, m, c], [m, b, c]]);
    }
    out
}

/// Where each corner is on the picture, from 0 to 1, and how large that is in dots
pub struct Patches {
    pub at: Vec<[f32; 2]>,
    pub width: usize,
    pub height: usize,
}

/// Lays the triangles out without stretching them. Nothing if there are too many of them.
pub fn unwrap(corners: &[P]) -> Option<Patches> {
    // The longest line of each lies flat. Its number, its length, and where the third corner is
    let flat: Vec<(usize, f32, f32, f32)> = corners
        .chunks_exact(3)
        .map(|t| {
            let k = (0..3).max_by(|&i, &j| long(t[i], t[(i + 1) % 3]).total_cmp(&long(t[j], t[(j + 1) % 3]))).unwrap();
            let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
            let base = long(a, b);
            if base == 0.0 {
                return (k, 0.0, 0.0, 0.0);
            }
            let along = (0..3).map(|k| (b[k] - a[k]) * (c[k] - a[k])).sum::<f32>() / base;
            let up = (long(a, c).powi(2) - along * along).max(0.0).sqrt();
            (k, base, along.clamp(0.0, base), up)
        })
        .collect();
    let mut dot = FINE;
    loop {
        let size = |v: f32| (v / dot).ceil() as usize + 1 + 2 * PAD;
        let area: usize = flat.iter().map(|f| size(f.1) * size(f.3)).sum();
        let width = [256, 512, 1024, 2048, MOST].into_iter().find(|w| w * w > area).unwrap_or(MOST);
        if flat.iter().all(|f| size(f.1) <= width) {
            // Rows of patches that are about as high
            let mut order: Vec<usize> = (0..flat.len()).collect();
            order.sort_by_key(|&k| std::cmp::Reverse(size(flat[k].3)));
            let (mut x, mut y, mut high) = (0, 0, 0);
            let mut from = vec![(0, 0); flat.len()];
            for k in order {
                let (w, h) = (size(flat[k].1), size(flat[k].3));
                if x + w > width {
                    (x, y, high) = (0, y + high, 0);
                }
                from[k] = (x, y);
                x += w;
                high = high.max(h);
            }
            let height = (y + high).max(1);
            if height <= MOST {
                let mut at = vec![[0.0; 2]; corners.len()];
                for (n, (&(k, base, along, up), (x, y))) in flat.iter().zip(from).enumerate() {
                    let spot = |u: f32, v: f32| {
                        let on = |from: usize, d: f32, size: usize| ((from + PAD) as f32 + 0.5 + d / dot) / size as f32;
                        [on(x, u, width), on(y, v, height)]
                    };
                    at[n * 3 + k] = spot(0.0, 0.0);
                    at[n * 3 + (k + 1) % 3] = spot(base, 0.0);
                    at[n * 3 + (k + 2) % 3] = spot(along, up);
                }
                return Some(Patches { at, width, height });
            }
        }
        dot *= 1.4;
        if dot > 1000.0 {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_and_laid_out() {
        let c = |i: usize| [(i & 1) as f32 * 200.0, (i >> 1 & 1) as f32 * 30.0, (i >> 2) as f32 * 90.0];
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let t: Vec<P> = quads.iter().flat_map(|q| [q[0], q[1], q[2], q[0], q[2], q[3]]).map(c).collect();
        let s = split(&t);
        let mut lines: HashMap<[[u32; 3]; 2], i32> = HashMap::new();
        for t in s.chunks_exact(3) {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                assert!(long(a, b) <= LONG);
                let key = [a, b].map(|p| p.map(f32::to_bits));
                *lines.entry(key).or_default() += 1;
                *lines.entry([key[1], key[0]]).or_default() -= 1;
            }
        }
        // Still without a gap
        assert!(lines.values().all(|n| *n == 0));
        let area = |t: &[P]| {
            let d = |a: usize, k: usize| (t[a][k] - t[0][k]) as f64;
            let x = [0, 1, 2].map(|k| d(1, (k + 1) % 3) * d(2, (k + 2) % 3) - d(1, (k + 2) % 3) * d(2, (k + 1) % 3));
            x.iter().map(|v| v * v).sum::<f64>().sqrt() / 2.0
        };
        assert!((s.chunks_exact(3).map(area).sum::<f64>() - 2.0 * (6000.0 + 18000.0 + 2700.0)).abs() < 0.1);
        let p = unwrap(&s).unwrap();
        assert!(p.width <= MOST && p.height <= MOST && p.at.iter().flatten().all(|v| (0.0..1.0).contains(v)));
        // As large on the picture as they are
        let mut dot = 0.0;
        for (t, at) in s.chunks_exact(3).zip(p.at.chunks_exact(3)) {
            let on = |k: usize| [at[k][0] * p.width as f32, at[k][1] * p.height as f32, 0.0];
            for k in 0..3 {
                let d = long(on(k), on((k + 1) % 3)) / long(t[k], t[(k + 1) % 3]);
                dot = if dot == 0.0 { d } else { dot };
                assert!((d / dot - 1.0).abs() < 0.01);
            }
        }
    }
}
