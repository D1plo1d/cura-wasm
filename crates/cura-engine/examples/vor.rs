//! Prints the corners of the Voronoi diagram of the lines in a file.
use boostvoronoi::prelude::*;
fn main() {
    let t = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let n: Vec<i32> = t.split_whitespace().map(|v| v.parse().unwrap()).collect();
    let d = Builder::<i32>::default()
        .whole()
        .with_segments(n.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]))
        .unwrap()
        .build()
        .unwrap();
    for v in d.vertices() {
        println!("v {} {}", v.x(), v.y());
    }
}
