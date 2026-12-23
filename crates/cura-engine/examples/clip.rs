//! Clips what it reads, to compare with the C++ original.
use cura_engine::clipper::*;
use cura_engine::geo::{pt, Poly};
use std::io::Read;

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let mut w = s.split_ascii_whitespace();
    let show = |p: &Poly| {
        let q: String = p.iter().map(|p| format!(" {} {}", p.x, p.y)).collect();
        println!("{}{q}", p.len());
    };
    while let Some(k) = w.next() {
        let mut n = || w.next().unwrap().parse::<f64>().unwrap();
        fn paths(n: &mut dyn FnMut() -> f64) -> Vec<Poly> {
            (0..n() as usize).map(|_| (0..n() as usize).map(|_| pt(n() as i64, n() as i64)).collect()).collect()
        }
        println!("=");
        if k == "c" {
            let op = [Op::Intersection, Op::Union, Op::Difference, Op::Xor][n() as usize];
            let fill = [Fill::EvenOdd, Fill::NonZero, Fill::Positive, Fill::Negative];
            let (a, b, tree, strict) = (fill[n() as usize], fill[n() as usize], n() > 0.0, n() > 0.0);
            let (x, l, y) = (paths(&mut n), paths(&mut n), paths(&mut n));
            with(|c| {
                c.strict = strict;
                c.add_paths(&x, Kind::Subject, true);
                c.add_paths(&l, Kind::Subject, false);
                c.add_paths(&y, Kind::Clip, true);
                if tree {
                    fn go(t: &Tree, i: u32, d: usize, show: &dyn Fn(&Poly)) {
                        for &c in &t.nodes[i as usize].children {
                            let n = &t.nodes[c as usize];
                            print!("{d}{} ", if n.open { 'o' } else { 'c' });
                            show(&n.contour);
                            go(t, c, d + 1, show);
                        }
                    }
                    go(&c.execute_tree(op, a, b), 0, 0, &show);
                } else {
                    c.execute(op, a, b).iter().for_each(show);
                }
            });
        } else {
            let (d, j, e, m) = (n(), n() as usize, n() as usize, n());
            let mut o = Offset::new(m, 10.0);
            let e = [End::Polygon, End::Line, End::Butt, End::OpenSquare, End::OpenRound][e];
            o.add_paths(&paths(&mut n), [Corner::Square, Corner::Round, Corner::Miter][j], e);
            o.execute(d).iter().for_each(show);
        }
    }
}
