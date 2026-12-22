//! Times the basic operations on a model's outlines.
use cura_engine::{geo::*, mesh::*, slicer};
use std::time::Instant;
fn main() {
    let f = std::env::args().nth(1).unwrap();
    let m = Model::load(&f, &std::fs::read(&f).unwrap()).unwrap();
    let (a, b) = m.bounds();
    let mesh = Mesh::new(m.corners.iter().map(|p| [p[0] as f64, p[1] as f64, (p[2] - a[2]) as f64]));
    let n = ((b[2] - a[2]) * 5.0) as i32;
    let z: Vec<i32> = (0..n).map(|i| 100 + 200 * i).collect();
    let s = Simplify { resolution: 250, deviation: 25, area_deviation: 0 };
    let l = slicer::slice(&mesh, &z, &s, 1000);
    let points: usize = l.iter().map(Shape::points).sum();
    println!("{} layers, {} points, {} contours", l.len(), points, l.iter().map(|l| l.0.len()).sum::<usize>());
    let time = |name: &str, f: &dyn Fn(usize) -> usize| {
        let t = Instant::now();
        let out: usize = (1..l.len()).map(f).sum();
        let t = t.elapsed().as_secs_f64();
        println!("{name:>22}: {:6.1} ms, {:5.0} ns a point, {out} points out", t * 1e3, t * 1e9 / points as f64);
    };
    time("offset -170", &|i| l[i].offset(-170).points());
    time("offset 2350 round", &|i| l[i].offset_with(2350, Join::Round).points());
    time("union with next", &|i| l[i].union(&l[i - 1]).points());
    time("difference with next", &|i| l[i].difference(&l[i - 1]).points());
    time("parts", &|i| l[i].parts(true).len());
    time("simplify", &|i| l[i].simplify(&s).points());
}
