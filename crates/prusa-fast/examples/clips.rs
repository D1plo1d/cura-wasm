//! Does what was recorded of PrusaSlicer's Clipper over again, and compares: clips <file> [times]
use prusa_fast::clipper::{Clipper, Fill, Kind, Op, Outlines, Pt};
use std::time::Instant;

struct Path {
    kind: Kind,
    closed: bool,
    collinear: bool,
    points: Vec<Pt>,
}
struct Clip {
    op: Op,
    fills: [Fill; 2],
    reverse: bool,
    strict: bool,
    tree: bool,
    paths: Vec<Path>,
    /// Parent and place in it, whether open, and points
    out: Vec<([i32; 2], bool, Vec<Pt>)>,
}

fn main() {
    let bytes = std::fs::read(std::env::args().nth(1).expect("a file")).unwrap();
    let times = std::env::args().nth(2).map_or(1, |t| t.parse().unwrap());
    let mut words = bytes.chunks_exact(4).map(|c| i32::from_le_bytes(c.try_into().unwrap()));
    let mut clips = vec![];
    while let Some(op) = words.next() {
        let mut n = || words.next().unwrap();
        let fill = |k: i32| [Fill::EvenOdd, Fill::NonZero, Fill::Positive, Fill::Negative][k as usize];
        let op = [Op::Intersection, Op::Union, Op::Difference, Op::Xor][op as usize];
        let fills = [fill(n()), fill(n())];
        let (reverse, strict, tree) = (n() != 0, n() != 0, n() != 0);
        let heads: Vec<[i32; 4]> = (0..n()).map(|_| [n(), n(), n(), n()]).collect();
        let mut points = |k: i32| (0..k).map(|_| Pt { x: words.next().unwrap(), y: words.next().unwrap() }).collect();
        let paths = heads
            .into_iter()
            .map(|h| Path {
                kind: if h[0] == 0 { Kind::Subject } else { Kind::Clip },
                closed: h[1] != 0,
                collinear: h[2] != 0,
                points: points(h[3]),
            })
            .collect();
        let count = words.next().unwrap();
        let out = (0..count)
            .map(|_| {
                let mut n = || words.next().unwrap();
                let (at, open) = if tree { ([n(), n()], n() != 0) } else { ([0; 2], false) };
                let k = n();
                (at, open, (0..k).map(|_| Pt { x: n(), y: n() }).collect())
            })
            .collect();
        clips.push(Clip { op, fills, reverse, strict, tree, paths, out });
    }
    let (mut k, mut out) = (Clipper::new(), Outlines::default());
    let mut wrong = 0;
    let mut t = [0.0f64; 3];
    let mut edges = [0usize; 3];
    for c in &clips {
        let open = c.paths.iter().any(|p| !p.closed);
        let kind = if open {
            1
        } else if c.strict {
            2
        } else {
            0
        };
        edges[kind] += c.paths.iter().map(|p| p.points.len()).sum::<usize>();
        for round in 0..times {
            let start = Instant::now();
            k.clear();
            for p in &c.paths {
                k.collinear = p.collinear;
                k.add_path(&p.points, p.kind, p.closed);
            }
            k.reverse = c.reverse;
            k.strict = c.strict;
            if c.tree {
                k.execute_tree(c.op, c.fills[0], c.fills[1], &mut out);
            } else {
                k.execute(c.op, c.fills[0], c.fills[1], &mut out);
            }
            t[kind] += start.elapsed().as_secs_f64();
            if round > 0 {
                continue;
            }
            let mut children = vec![0; out.heads.len() + 1];
            let got: Vec<_> = out
                .iter()
                .map(|(h, p)| {
                    let k = &mut children[(h.parent + 1) as usize];
                    *k += 1;
                    (if c.tree { [h.parent, *k - 1] } else { [0; 2] }, h.open != 0, p.to_vec())
                })
                .collect();
            if got != c.out {
                wrong += 1;
                if wrong < 4 {
                    println!(
                        "{:?} {:?} strict {} tree {} open {open}: {} paths, {} for {}",
                        c.op,
                        c.fills,
                        c.strict,
                        c.tree,
                        c.paths.len(),
                        got.len(),
                        c.out.len()
                    );
                }
            }
        }
    }
    println!("{} clips, {wrong} wrong", clips.len());
    for (k, name) in ["closed", "open", "strict"].iter().enumerate() {
        println!("{name}: {} edges, {:.1} ns each", edges[k], t[k] * 1e9 / (edges[k] * times) as f64);
    }
}
