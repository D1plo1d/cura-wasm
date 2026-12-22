//! Cuts a mesh into closed outlines, one set per layer: CuraEngine's `Slicer`.

use crate::geo::*;
use crate::mesh::Mesh;
use rayon::prelude::*;
use std::cell::RefCell;

#[derive(Clone, Copy)]
struct Segment {
    a: Pt,
    b: Pt,
    /// The mesh edge where the next segment starts
    to: u32,
}

/// `z` holds the height of each cut, rising.
pub fn slice(m: &Mesh, z: &[i32], simplify: &Simplify, min_length: C) -> Vec<Shape> {
    // Which triangles touch which cut, counted first and then filled in.
    let span = |f: &[u32; 3]| {
        let h = f.map(|i| m.v[i as usize].z);
        let (lo, hi) = (h[0].min(h[1]).min(h[2]), h[0].max(h[1]).max(h[2]));
        // Corners at the height of a cut count as above it.
        (z.partition_point(|&z| z <= lo), z.partition_point(|&z| z <= hi))
    };
    let spans: Vec<(u32, u32)> =
        m.f.par_iter().with_min_len(4096).map(span).map(|(a, b)| (a as u32, b as u32)).collect();
    let mut start = vec![0u32; z.len() + 2];
    for &(a, b) in &spans {
        for l in a..b {
            start[l as usize + 1] += 1;
        }
    }
    for i in 1..start.len() {
        start[i] += start[i - 1];
    }
    let mut faces = vec![0u32; start[z.len()] as usize];
    let mut at = start.clone();
    for (i, &(a, b)) in spans.iter().enumerate() {
        for l in a..b {
            faces[at[l as usize] as usize] = i as u32;
            at[l as usize] += 1;
        }
    }
    thread_local! {
        static START_OF: RefCell<Vec<u32>> = const { RefCell::new(vec![]) };
    }
    (0..z.len())
        .into_par_iter()
        .map(|l| {
            let faces = &faces[start[l] as usize..start[l + 1] as usize];
            START_OF.with(|s| {
                let mut s = s.borrow_mut();
                if s.len() < m.edges {
                    s.resize(m.edges, u32::MAX);
                }
                layer(m, faces, z[l], &mut s, simplify, min_length)
            })
        })
        .collect()
}

fn layer(m: &Mesh, faces: &[u32], z: i32, start_of: &mut [u32], simplify: &Simplify, min_length: C) -> Shape {
    let mut segs: Vec<Segment> = Vec::with_capacity(faces.len());
    let mut starts: Vec<u32> = Vec::with_capacity(faces.len());
    let cut = |a: u32, b: u32| {
        // From the lower number to the higher, so that both triangles find the same spot.
        let (a, b) = (m.v[a.min(b) as usize], m.v[a.max(b) as usize]);
        let (t, d) = ((z - a.z) as C, (b.z - a.z) as C);
        pt(a.x as C + (b.x as C - a.x as C) * t / d, a.y as C + (b.y as C - a.y as C) * t / d)
    };
    for &f in faces {
        let (c, e) = (m.f[f as usize], m.e[f as usize]);
        let below = c.map(|i| m.v[i as usize].z < z);
        // Going around the triangle: where it dives under the cut, and where it comes up again.
        let (mut down, mut up) = (None, None);
        for k in 0..3 {
            match (below[k], below[(k + 1) % 3]) {
                (false, true) => down = Some(k),
                (true, false) => up = Some(k),
                _ => {}
            }
        }
        let (Some(d), Some(u)) = (down, up) else {
            continue;
        };
        let (from, to) = (d, u);
        segs.push(Segment { a: cut(c[from], c[(from + 1) % 3]), b: cut(c[to], c[(to + 1) % 3]), to: e[to] });
        starts.push(e[from]);
    }
    for (i, &e) in starts.iter().enumerate() {
        start_of[e as usize] = i as u32;
    }
    let mut used = vec![false; segs.len()];
    let mut closed: Vec<Poly> = vec![];
    let mut open: Vec<Poly> = vec![];
    for i in 0..segs.len() {
        if used[i] {
            continue;
        }
        let mut p = vec![segs[i].a];
        let mut k = i;
        let whole = loop {
            used[k] = true;
            let s = segs[k];
            let n = start_of[s.to as usize] as usize;
            if n == i {
                break true;
            }
            if s.b != p[p.len() - 1] {
                p.push(s.b);
            }
            if n >= segs.len() || used[n] {
                break false;
            }
            k = n;
        };
        if whole {
            closed.push(p);
        } else {
            open.push(p);
        }
    }
    for &e in &starts {
        start_of[e as usize] = u32::MAX;
    }
    if !open.is_empty() {
        join_open(open, &mut closed);
    }
    closed.retain(|p| p.len() > 2 && length(p, true) >= min_length);
    let mut s = Shape(closed).simplify(simplify);
    s.remove_degenerate();
    s
}

/// Broken meshes leave gaps. Ends that nearly meet are joined, the closest first, and then
/// whatever closes over a small enough hole.
fn join_open(mut open: Vec<Poly>, closed: &mut Vec<Poly>) {
    const NEGLECTED: C = 20;
    const LARGEST: C = 10_000;
    for (max, reverse) in [(NEGLECTED, false), (LARGEST, true)] {
        loop {
            // (gap, end of this, start of that, that one is backwards)
            let mut best: Option<(C, usize, usize, bool)> = None;
            let mut offer = |g: C, a, b, r| {
                if g <= max * max && best.is_none_or(|x| g < x.0) {
                    best = Some((g, a, b, r));
                }
            };
            // Two chains that begin at the same spot
            let mut heads: Option<(C, usize, usize)> = None;
            let mut starts = Grid::new(max.max(100));
            for (i, p) in open.iter().enumerate() {
                starts.insert(p[0], (i, false));
                if reverse {
                    starts.insert(p[p.len() - 1], (i, true));
                }
            }
            for (i, p) in open.iter().enumerate() {
                let end = p[p.len() - 1];
                starts.near(end, max, |q, (k, r)| {
                    if !(k == i && r) {
                        offer(dist2(q, end), i, k, r);
                    }
                    true
                });
            }
            if reverse {
                for (i, p) in open.iter().enumerate() {
                    starts.near(p[0], max, |q, (k, r)| {
                        if !r && k > i {
                            let d = dist2(q, p[0]);
                            if d <= max * max && heads.is_none_or(|x: (C, usize, usize)| d < x.0) {
                                heads = Some((d, i, k));
                            }
                        }
                        true
                    });
                }
            }
            if let Some((_, a, b)) = heads.filter(|h| best.is_none_or(|b| h.0 < b.0)) {
                let mut first = std::mem::take(&mut open[a]);
                first.reverse();
                first.append(&mut open[b]);
                open[a] = first;
                open.swap_remove(b);
                continue;
            }
            let Some((_, a, b, r)) = best else { break };
            if a == b {
                closed.push(open.swap_remove(a));
                continue;
            }
            let mut other = std::mem::take(&mut open[b]);
            if r {
                other.reverse();
            }
            open[a].append(&mut other);
            open.swap_remove(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube() {
        let c = |i: usize| [(i & 1) as f64 * 10.0, (i >> 1 & 1) as f64 * 10.0, (i >> 2) as f64 * 10.0];
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let t: Vec<[f64; 3]> = quads.iter().flat_map(|q| [q[0], q[1], q[2], q[0], q[2], q[3]]).map(c).collect();
        let m = Mesh::new(t.iter().copied());
        assert_eq!((m.v.len(), m.f.len(), m.edges), (8, 12, 18));
        let s = Simplify { resolution: 250, deviation: 25, area_deviation: 0 };
        let l = slice(&m, &[0, 100, 5000, 7500, 10000, 10100], &s, 1000);
        assert_eq!(l.iter().map(|s| s.area()).collect::<Vec<_>>(), [0.0, 1e8, 1e8, 1e8, 1e8, 0.0].map(|a: f64| a));
        // One side missing
        let m = Mesh::new(t[..30].iter().copied());
        assert_eq!(slice(&m, &[5000], &s, 1000)[0].area(), 1e8);
    }
}
