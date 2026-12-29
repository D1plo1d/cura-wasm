//! Whether an area is wide enough somewhere. PrusaSlicer often makes an area smaller only to see whether anything is left.

use crate::clipper::Pt;

/// The widest stretch inside the outlines along a level line, or an upright one: where its middle is and how long it is
fn widest(
    points: &[Pt],
    ends: &[u32],
    at: f64,
    upright: bool,
    through: Option<f64>,
    xs: &mut Vec<f64>,
) -> Option<(f64, f64)> {
    let of = |p: Pt| if upright { (p.y as f64, p.x as f64) } else { (p.x as f64, p.y as f64) };
    xs.clear();
    let mut start = 0;
    for &end in ends {
        let p = &points[start..end as usize];
        start = end as usize;
        let Some(&last) = p.last() else { continue };
        let mut a = of(last);
        for &b in p {
            let b = of(b);
            if (a.1 <= at) != (b.1 <= at) {
                xs.push(a.0 + (b.0 - a.0) * ((at - a.1) / (b.1 - a.1)));
            }
            a = b;
        }
    }
    xs.sort_unstable_by(f64::total_cmp);
    let mut best = None;
    for s in xs.chunks_exact(2) {
        let (middle, wide) = ((s[0] + s[1]) * 0.5, s[1] - s[0]);
        if through.is_none_or(|t| s[0] <= t && t <= s[1]) && best.is_none_or(|(_, w)| wide > w) {
            best = Some((middle, wide));
        }
    }
    best
}

/// True if some point in the outlines is for sure farther than `d` from all of them. False says nothing.
pub fn deeper(points: &[Pt], ends: &[u32], d: f64) -> bool {
    let Some(first) = ends.first().map(|e| &points[..*e as usize]).filter(|p| p.len() > 2) else { return false };
    let (lo, hi) = first.iter().fold((i32::MAX, i32::MIN), |(l, h), p| (l.min(p.y), h.max(p.y)));
    let (lo, high) = (lo as f64, hi as f64 - lo as f64);
    // Far more than what rounding does
    let least = (d + 100.0) * (d + 100.0);
    let mut xs = vec![];
    for part in [0.5, 0.25, 0.75, 0.125, 0.875] {
        // Never right at a corner, which is on a whole unit
        let mut y = (lo + high * part).floor() + 0.5;
        let Some((mut x, _)) = widest(points, ends, y, false, None, &mut xs) else { continue };
        if let Some((m, _)) = widest(points, ends, x.floor() + 0.5, true, Some(y), &mut xs) {
            (x, y) = (x.floor() + 0.5, m.floor() + 0.5);
            if let Some((m, _)) = widest(points, ends, y, false, Some(x), &mut xs) {
                x = m;
            }
        }
        let mut start = 0;
        let mut inside = false;
        let far = ends.iter().all(|&end| {
            let p = &points[start..end as usize];
            start = end as usize;
            let Some(&last) = p.last() else { return true };
            let mut a = (last.x as f64 - x, last.y as f64 - y);
            p.iter().all(|b| {
                let b = (b.x as f64 - x, b.y as f64 - y);
                let v = (b.0 - a.0, b.1 - a.1);
                let l = v.0 * v.0 + v.1 * v.1;
                let t = if l > 0.0 { (-(a.0 * v.0 + a.1 * v.1) / l).clamp(0.0, 1.0) } else { 0.0 };
                let c = (a.0 + v.0 * t, a.1 + v.1 * t);
                if (a.1 <= 0.0) != (b.1 <= 0.0) && a.0 - v.0 * (a.1 / v.1) > 0.0 {
                    inside = !inside;
                }
                a = b;
                c.0 * c.0 + c.1 * c.1 > least
            })
        });
        if far && inside {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame() {
        let ring = |l: i32, h: i32| [(l, l), (h, l), (h, h), (l, h)].map(|(x, y)| Pt::new(x, y));
        let mut p = ring(0, 1_000_000).to_vec();
        assert!(deeper(&p, &[4], 400_000.0));
        assert!(!deeper(&p, &[4], 500_000.0));
        p.extend(ring(200_000, 800_000).iter().rev());
        assert!(deeper(&p, &[4, 8], 90_000.0));
        assert!(!deeper(&p, &[4, 8], 100_000.0));
    }
}
