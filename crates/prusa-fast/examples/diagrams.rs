//! Makes recorded Voronoi diagrams again and compares them with those of Boost: `diagrams file [times]`

use boostvoronoi::prelude::{Builder, SourceCategory};
use std::time::Instant;

struct Vertex {
    x: f64,
    y: f64,
    edge: i32,
}
struct Case {
    lines: Vec<[i32; 4]>,
    vertices: Vec<Vertex>,
    /// Vertex, next, previous, cell, linear and primary, twin
    edges: Vec<[i32; 6]>,
    /// Source, category, edge
    cells: Vec<[i32; 3]>,
}

fn read(path: &str) -> Vec<Case> {
    let data = std::fs::read(path).unwrap();
    let mut at = 0;
    let mut cases = vec![];
    while at < data.len() {
        let mut b8 = |n: usize| {
            at += n;
            data.get(at - n..at)
        };
        macro_rules! i {
            () => {
                i32::from_le_bytes(b8(4).unwrap().try_into().unwrap())
            };
        }
        macro_rules! f {
            () => {
                f64::from_le_bytes(b8(8).unwrap().try_into().unwrap())
            };
        }
        let n = i!();
        let lines = (0..n).map(|_| [i!(), i!(), i!(), i!()]).collect();
        let (v, e, c) = (i!(), i!(), i!());
        let vertices = (0..v).map(|_| Vertex { x: f!(), y: f!(), edge: i!() }).collect();
        let edges = (0..e).map(|_| [i!(), i!(), i!(), i!(), i!(), i!()]).collect();
        let cells = (0..c).map(|_| [i!(), i!(), i!()]).collect();
        cases.push(Case { lines, vertices, edges, cells });
    }
    cases
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cases = read(&args[1]);
    let (mut wrong, mut bits, mut rounded, mut lazy, mut all, mut segments) = (0, 0, 0, 0, 0, 0);
    for (k, c) in cases.iter().enumerate() {
        segments += c.lines.len();
        let (d, mut events) =
            Builder::<i32>::default().with_segments(c.lines.iter().copied()).unwrap().build_quick().unwrap();
        let id = |v: Option<u32>| v.map_or(-1, |v| v as i32);
        let edges: Vec<[i32; 6]> = d
            .edges()
            .iter()
            .map(|e| {
                [
                    id(e.vertex0().map(|v| v.u32())),
                    id(e.next().ok().map(|v| v.u32())),
                    id(e.prev().ok().map(|v| v.u32())),
                    id(e.cell().ok().map(|v| v.u32())),
                    e.is_linear() as i32 | (e.is_primary() as i32) << 1,
                    id(e.twin().ok().map(|v| v.u32())),
                ]
            })
            .collect();
        let cells: Vec<[i32; 3]> = d
            .cells()
            .iter()
            .map(|c| {
                let kind = match c.source_category() {
                    SourceCategory::SinglePoint => 0,
                    SourceCategory::SegmentStart => 1,
                    SourceCategory::SegmentEnd => 2,
                    SourceCategory::Segment => 8,
                };
                [c.source_index().u32() as i32, kind, id(c.get_incident_edge().map(|e| e.u32()))]
            })
            .collect();
        let same_cells = cells.len() == c.cells.len()
            && cells
                .iter()
                .zip(&c.cells)
                .all(|(a, b)| a[0] == b[0] && a[2] == b[2] && (a[1] == b[1] || a[1] == 8 && b[1] >= 8));
        if edges != c.edges || !same_cells || d.vertices().len() != c.vertices.len() {
            wrong += 1;
            if wrong < 4 {
                println!("{} edges {:?} {:?}", edges == c.edges, &cells[..4], &c.cells[..4]);
                println!(
                    "{k}: {} lines, {} of {} edges, {} of {} vertices, cells {same_cells}",
                    c.lines.len(),
                    edges.len(),
                    c.edges.len(),
                    d.vertices().len(),
                    c.vertices.len()
                );
            }
            continue;
        }
        for (v, w) in d.vertices().iter().zip(&c.vertices) {
            all += 1;
            lazy += (v.error() > 0.0) as usize;
            let round = |x: f64| x.signum() * (x.abs() + 0.5).floor();
            let off = (v.x() - w.x).abs().max((v.y() - w.y).abs());
            if round(v.x()) != round(w.x) || round(v.y()) != round(w.y) || off > v.error() {
                rounded += 1;
                if rounded < 6 {
                    println!("{k}: {:?} for {:?}, off by {off} and not {}", (v.x(), v.y()), (w.x, w.y), v.error());
                }
            }
            if events.exact(v) != (w.x, w.y) {
                bits += 1;
                if bits < 6 {
                    println!("{k}: exactly {:?} for {:?}, first {:?}", events.exact(v), (w.x, w.y), (v.x(), v.y()));
                }
            }
            assert_eq!(v.get_incident_edge().map_or(-1, |e| e.u32() as i32), w.edge);
        }
    }
    println!("{} diagrams of {segments} lines, {wrong} wrong; of {all} vertices {bits} differ in the last bits, {rounded} by more than they say, {lazy} not worked out", cases.len());
    let times: usize = args.get(2).map_or(3, |v| v.parse().unwrap());
    let mut best = f64::MAX;
    for _ in 0..times {
        let t = Instant::now();
        for c in &cases {
            std::hint::black_box(
                Builder::<i32>::default().with_segments(c.lines.iter().copied()).unwrap().build_quick().unwrap(),
            );
        }
        best = best.min(t.elapsed().as_secs_f64());
    }
    println!("{:.0} ns a line", best * 1e9 / segments as f64);
}
