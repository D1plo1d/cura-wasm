//! Joins what it reads, to compare with the C++ original.
use cura_engine::geo::pt;
use std::io::Read;

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let mut w = s.split_ascii_whitespace().map(|w| w.parse::<i64>().unwrap());
    while let Some(k) = w.next() {
        let mut n = || w.next().unwrap();
        let p: Vec<_> = (0..k).map(|_| (0..n()).map(|_| pt(n(), n())).collect()).collect();
        println!("=");
        let Ok(o) = cura_engine::wagyu::union(&p) else {
            println!("FAILED");
            continue;
        };
        for p in o {
            let q: String = p.iter().map(|p| format!(" {} {}", p.x, p.y)).collect();
            println!("{}{q}", p.len());
        }
    }
}
