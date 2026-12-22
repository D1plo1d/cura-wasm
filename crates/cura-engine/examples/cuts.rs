//! Lists the outlines of a model's lowest layers.
use cura_engine::{geo::*, mesh::*, slicer};
fn main() {
    let f = std::env::args().nth(1).unwrap();
    let m = Model::load(&f, &std::fs::read(&f).unwrap()).unwrap();
    let low = m.bounds().0[2] as f64;
    let mesh = Mesh::new(m.corners.iter().map(|p| [p[0] as f64, p[1] as f64, p[2] as f64 - low]));
    let z: Vec<i32> = (0..8).map(|i| 100 + 200 * i).collect();
    let s = Simplify { resolution: 250, deviation: 25, area_deviation: 0 };
    for (z, l) in z.iter().zip(slicer::slice(&mesh, &z, &s, 1000)) {
        println!(
            "{z}: {:?}",
            l.0.iter().map(|p| (p.len(), (area(p) / 1e6 * 100.0).round() / 100.0)).collect::<Vec<_>>()
        );
    }
}
