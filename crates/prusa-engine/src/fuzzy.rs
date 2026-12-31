//! Walls that look rough: PrusaSlicer's `Feature::FuzzySkin`. Its random numbers are different each time. Here they follow from the
//! layer and where a line begins, so that the same print is always the same.

use crate::arachne::{Junction, Line};
use crate::clipper::Pt;
use crate::geo::whole32;
use crate::memo::Maker;
use crate::ops::Islands;
use crate::pieces;
use crate::plastic::sub;

/// `std::mt19937`
pub struct Random {
    state: [u32; 624],
    at: usize,
}
impl Random {
    pub fn new(seed: u32) -> Random {
        let mut state = [seed; 624];
        for i in 1..624 {
            let before = state[i - 1];
            state[i] = (before ^ before >> 30).wrapping_mul(1812433253).wrapping_add(i as u32);
        }
        Random { state, at: 624 }
    }
    pub fn next(&mut self) -> u32 {
        if self.at == 624 {
            for i in 0..624 {
                let y = self.state[i] & 0x8000_0000 | self.state[(i + 1) % 624] & 0x7fff_ffff;
                self.state[i] = self.state[(i + 397) % 624] ^ y >> 1 ^ if y & 1 == 1 { 0x9908_b0df } else { 0 };
            }
            self.at = 0;
        }
        let mut y = self.state[self.at];
        self.at += 1;
        y ^= y >> 11;
        y ^= y << 7 & 0x9d2c_5680;
        y ^= y << 15 & 0xefc6_0000;
        y ^ y >> 18
    }
    /// From 0 to 1
    fn part(&mut self) -> f64 {
        let (a, b) = (self.next() >> 5, self.next() >> 6);
        (a as f64 * 67108864.0 + b as f64) / 9007199254740992.0
    }
}

/// Of a region
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fuzzy {
    /// 0: none, 1: the outside, 2: holes too
    pub kind: i32,
    /// How far points move and how far they are from each other, in nanometres
    pub thickness: f64,
    pub distance: f64,
}
impl Fuzzy {
    pub fn key(&self, k: &mut Maker) {
        k.word(self.kind as u64);
        [self.thickness, self.distance].iter().for_each(|v| k.word(v.to_bits()));
    }
    /// `should_fuzzify`
    pub fn takes(&self, layer: i32, wall: u32, contour: bool) -> bool {
        self.kind != 0 && layer > 0 && wall == 0 && (contour || self.kind == 2)
    }
}

/// New points along a way through some others
struct Rough<'a> {
    random: Random,
    f: &'a Fuzzy,
    left: f64,
}
impl Rough<'_> {
    fn new(f: &Fuzzy, layer: i32, first: Pt) -> Rough<'_> {
        let mix = |v: i32, by: u32| (v as u32).wrapping_mul(by);
        let seed = mix(layer, 2654435761) ^ mix(first.x, 2246822519) ^ mix(first.y, 3266489917);
        let mut random = Random::new(seed);
        let left = random.part() * (f.distance * 3.0 / 4.0 / 2.0);
        Rough { random, f, left }
    }
    fn go(&mut self, a: Pt, b: Pt, mut put: impl FnMut(Pt)) {
        let (least, more) = (self.f.distance * 3.0 / 4.0, self.f.distance / 2.0);
        let v = sub(b, a);
        let length = (v.0 * v.0 + v.1 * v.1).sqrt();
        let n = (-v.1, v.0);
        let l2 = n.0 * n.0 + n.1 * n.1;
        let n = if l2 > 0.0 { (n.0 / l2.sqrt(), n.1 / l2.sqrt()) } else { n };
        let mut at = self.left;
        while at < length {
            let r = self.random.part() * (self.f.thickness * 2.0) - self.f.thickness;
            let k = at / length;
            let (x, y) = (whole32(v.0 * k + n.0 * r), whole32(v.1 * k + n.1 * r));
            put(Pt::new(a.x.wrapping_add(x), a.y.wrapping_add(y)));
            at += least + self.random.part() * more;
        }
        self.left = at - length;
    }
}

/// `apply_fuzzy_skin`: with the pieces of the line in other regions as those say. `wall`: as `takes`
pub fn apply(
    l: &Line,
    wall: (i32, u32, bool),
    own: &Fuzzy,
    regions: &[(Islands, Fuzzy)],
    rough: impl Fn(&Line, &Fuzzy) -> Vec<Junction>,
) -> Line {
    let takes = |f: &Fuzzy| f.takes(wall.0, wall.1, wall.2);
    let how = |k: usize| if k == 0 { own } else { &regions[k - 1].1 };
    let areas: Vec<&Islands> = regions.iter().map(|r| &r.0).collect();
    let mut pieces = if areas.is_empty() { vec![(vec![], 0)] } else { pieces::cut(&l.j, &areas) };
    if pieces.len() == 1 {
        let f = how(pieces[0].1);
        return if takes(f) { Line { j: rough(l, f), ..l.clone() } } else { l.clone() };
    }
    let mut out: Vec<Junction> = vec![];
    for (j, k) in pieces.drain(..) {
        let one = Line { j, closed: false, ..l.clone() };
        let j = if takes(how(k)) { rough(&one, how(k)) } else { one.j };
        if out.last().is_some_and(|l| l.p == j[0].p) {
            out.pop();
        }
        out.extend(j);
    }
    Line { j: out, ..l.clone() }
}

/// The same for a loop
pub fn around(p: &[Pt], wall: (i32, u32, bool), own: &Fuzzy, regions: &[(Islands, Fuzzy)]) -> Vec<Pt> {
    if !own.takes(wall.0, wall.1, wall.2) && regions.is_empty() {
        return p.to_vec();
    }
    let j: Vec<Junction> = p.iter().chain(&p[..1]).map(|p| Junction { p: *p, w: 0, inset: 0 }).collect();
    let l = Line { j, closed: true, ..Line::default() };
    let made = apply(&l, wall, own, regions, |l, f| {
        let mut p: Vec<Pt> = l.j.iter().map(|j| j.p).collect();
        if l.closed {
            p.pop();
        }
        p = points(&p, l.closed, f, wall.0);
        if l.closed {
            p.push(p[0]);
        }
        p.iter().map(|p| Junction { p: *p, w: 0, inset: 0 }).collect()
    });
    let mut p: Vec<Pt> = made.j.iter().map(|j| j.p).collect();
    if p[0] == p[p.len() - 1] {
        p.pop();
    }
    p
}

/// `fuzzy_polyline`. `closed`: also from the last point to the first
pub fn points(p: &[Pt], closed: bool, f: &Fuzzy, layer: i32) -> Vec<Pt> {
    let mut rough = Rough::new(f, layer, p[0]);
    let mut out = vec![];
    if closed {
        rough.go(p[p.len() - 1], p[0], |q| out.push(q));
    }
    p.windows(2).for_each(|w| rough.go(w[0], w[1], |q| out.push(q)));
    while out.len() < 3 {
        out.push(p[p.len() - 2]);
        if p.len() == 2 {
            break;
        }
    }
    if out.len() < 3 {
        p.to_vec()
    } else {
        out
    }
}
/// `fuzzy_extrusion_line`
pub fn line(l: &Line, f: &Fuzzy, layer: i32) -> Vec<Junction> {
    let j = &l.j;
    let mut rough = Rough::new(f, layer, j[0].p);
    let mut out: Vec<Junction> = vec![];
    let mut from = j[0].p;
    for b in j {
        if from == b.p {
            out.push(*b);
            continue;
        }
        rough.go(from, b.p, |p| out.push(Junction { p, ..*b }));
        from = b.p;
    }
    while out.len() < 3 {
        out.push(j[j.len() - 2]);
        if j.len() == 2 {
            break;
        }
    }
    if j[0].p == j[j.len() - 1].p {
        out[0].p = out[out.len() - 1].p;
    }
    if out.len() < 3 {
        j.clone()
    } else {
        out
    }
}
