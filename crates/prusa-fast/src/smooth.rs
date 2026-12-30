//! `smooth_outward`: fills narrow cracks and sharp corners that go into an outline

use crate::clipper::Pt;
use crate::geo::whole32;
use crate::walls::Shape;

type V = [i64; 2];
fn v(a: Pt, b: Pt) -> V {
    [a.x.wrapping_sub(b.x) as i64, a.y.wrapping_sub(b.y) as i64]
}
fn wide(p: Pt) -> V {
    [p.x as i64, p.y as i64]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1]]
}
fn dot(a: V, b: V) -> i64 {
    a[0] * b[0] + a[1] * b[1]
}
fn cross(a: V, b: V) -> i64 {
    a[0] * b[1] - a[1] * b[0]
}
fn real(a: V) -> [f64; 2] {
    a.map(|v| v as f64)
}
fn dot_real(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
fn moved(p: Pt, v: [f64; 2], t: f64) -> Pt {
    Pt::new(p.x.wrapping_add(whole32(v[0] * t)), p.y.wrapping_add(whole32(v[1] * t)))
}
const NEAR: f64 = 1e-4 / 0.000001;

/// `MutablePolygon`: a ring, in which points keep their number. Those of points that are gone are used again, last first.
struct Ring {
    all: Vec<(Pt, i32, i32)>,
    size: usize,
    head: i32,
    free: i32,
}
/// `MutablePolygon::range`: from one point to another, or -1 for both
struct Range(i32, i32);
impl Ring {
    fn new(p: &[Pt]) -> Ring {
        let n = p.len() as i32;
        let of = |(i, p): (i32, &Pt)| (*p, (i + n - 1) % n, (i + 1) % n);
        Ring { all: (0..).zip(p).map(of).collect(), size: p.len(), head: 0, free: -1 }
    }
    fn at(&self, i: i32) -> Pt {
        self.all[i as usize].0
    }
    fn prev(&self, i: i32) -> i32 {
        self.all[i as usize].1
    }
    fn next(&self, i: i32) -> i32 {
        self.all[i as usize].2
    }
    fn remove(&mut self, i: i32) -> i32 {
        let (_, prev, next) = self.all[i as usize];
        self.all[i as usize].2 = self.free;
        self.free = i;
        self.size -= 1;
        if self.size == 0 {
            self.head = -1;
            return -1;
        }
        if self.head == i {
            self.head = next;
        }
        self.all[prev as usize].2 = next;
        self.all[next as usize].1 = prev;
        next
    }
    /// In front of another
    fn insert(&mut self, i: i32, p: Pt) -> i32 {
        let j = self.prev(i);
        let n = if self.free == -1 {
            self.all.push((p, j, i));
            self.all.len() as i32 - 1
        } else {
            let n = self.free;
            self.free = self.next(n);
            self.all[n as usize] = (p, j, i);
            n
        };
        self.all[j as usize].2 = n;
        self.all[i as usize].1 = n;
        self.size += 1;
        n
    }
    fn remove_front(&mut self, r: &mut Range, i: i32) -> i32 {
        if r.0 == i {
            r.take(self);
        }
        self.remove(i)
    }
    fn remove_back(&mut self, r: &mut Range, i: i32) -> i32 {
        if r.0 != -1 && r.1 == i {
            if r.0 == r.1 {
                *r = Range(-1, -1);
            } else {
                r.1 = self.prev(r.1);
            }
        }
        self.remove(i)
    }
}
impl Range {
    fn take(&mut self, ring: &Ring) -> i32 {
        let i = self.0;
        if self.0 == self.1 {
            *self = Range(-1, -1);
        } else {
            self.0 = ring.next(i);
        }
        i
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Free,
    Blocked,
    Far,
}
/// `clip_narrow_corner`. True if nothing is left to be done
fn narrow(ring: &mut Ring, p1: V, i0: &mut i32, i2: &mut i32, r: &mut Range, mut now: i64, reach: i64) -> bool {
    use Way::*;
    let most = reach * reach;
    let (mut ahead, mut behind) = (Free, Free);
    let (mut p0, mut p2) = (wide(ring.at(*i0)), wide(ring.at(*i2)));
    let (mut p02, mut p22) = ([0; 2], [0; 2]);
    let mut next = 0;
    let far2 = |a: V, b: V| dot(sub(a, b), sub(a, b));
    while ring.size >= 3 {
        if ahead == Far && behind == Far {
            p02 = wide(ring.at(ring.prev(*i0)));
            p22 = wide(ring.at(ring.next(*i2)));
            let d2 = far2(p22, p02);
            if d2 > most {
                next = d2;
                break;
            }
            *i0 = ring.remove_back(r, *i0);
            *i0 = ring.prev(*i0);
            *i2 = ring.remove_front(r, *i2);
            if ring.size <= 2 {
                return true;
            }
            (ahead, behind) = (Free, Free);
            (now, p0, p2) = (d2, p02, p22);
        } else if ahead != Free && behind != Free {
            break;
        }
        if ahead == Free && (behind != Free || far2(p2, p1) < far2(p0, p1)) {
            p22 = wide(ring.at(ring.next(*i2)));
            if cross(sub(p2, p0), sub(p22, p0)) > 0 {
                ahead = Blocked;
            } else {
                let d2 = far2(p22, p0);
                if d2 > most {
                    ahead = Far;
                    next = d2;
                } else {
                    *i2 = ring.remove_front(r, *i2);
                    (p2, now) = (p22, d2);
                }
            }
        } else {
            p02 = wide(ring.at(ring.prev(*i0)));
            if cross(sub(p02, p2), sub(p0, p2)) > 0 {
                behind = Blocked;
            } else {
                let d2 = far2(p2, p02);
                if d2 > most {
                    behind = Far;
                    next = d2;
                } else {
                    *i0 = ring.remove_back(r, *i0);
                    *i0 = ring.prev(*i0);
                    (p0, now) = (p02, d2);
                }
            }
        }
    }
    if ring.size <= 3 {
        if ring.size < 3 || ahead == Far && behind == Far {
            ring.size = 0;
        }
        return true;
    }
    let less = (reach - NEAR as i64) * (reach - NEAR as i64);
    if ahead == Blocked && behind == Blocked || now > less {
    } else if next < less {
        if ahead == Far {
            *i0 = ring.remove_back(r, *i0);
            *i0 = ring.prev(*i0);
        }
        if behind == Far {
            *i2 = ring.remove_front(r, *i2);
        }
        if ring.size <= 2 {
            return true;
        }
    } else if ahead == Blocked || behind == Blocked {
        if ahead == Far {
            std::mem::swap(&mut p0, &mut p2);
            std::mem::swap(&mut p02, &mut p22);
        }
        let (v, d) = (real(sub(p02, p0)), real(sub(p0, p2)));
        let a = dot_real(v, v);
        let b = 2.0 * dot_real(d, v);
        let u = (b * b - 4.0 * a * (dot_real(d, d) - most as f64)).sqrt();
        let t = (-b + u) / (2.0 * a);
        let i = if behind == Far { *i2 } else { *i0 } as usize;
        ring.all[i].0 = moved(ring.all[i].0, v, t);
    } else {
        let now = (now as f64).sqrt();
        let t = (reach as f64 - now) / ((next as f64).sqrt() - now);
        for (i, v) in [(*i0, sub(p02, p0)), (*i2, sub(p22, p2))] {
            ring.all[i as usize].0 = moved(ring.at(i), real(v), t);
        }
    }
    false
}

fn one(p: &[Pt], reach: i32) -> Vec<Pt> {
    if p.is_empty() {
        return vec![];
    }
    let mut ring = Ring::new(p);
    // `remove_duplicates`
    let (begin, least) = (ring.head, (0.01 / 0.000001) * (0.01 / 0.000001));
    let mut i = ring.next(begin);
    while i != begin {
        let w = real(v(ring.at(i), ring.at(ring.prev(i))));
        i = if dot_real(w, w) < least { ring.remove(i) } else { ring.next(i) };
    }
    let far2 = reach as i64 * reach as i64;
    let far2_near = (reach as i64 + NEAR as i64) * (reach as i64 + NEAR as i64);
    let foot2 = NEAR * NEAR;
    let mut r = Range(ring.head, ring.prev(ring.head));
    let mut done = false;
    while !done && r.0 != -1 && ring.size > 2 {
        let i1 = r.take(&ring);
        let (mut i0, mut i2) = (ring.prev(i1), ring.next(i1));
        let (p0, p1, p2) = (ring.at(i0), ring.at(i1), ring.at(i2));
        let (v1, v2) = (v(p0, p1), v(p2, p1));
        if cross(v1, v2) <= 0 {
            continue;
        }
        let along = dot(v1, v2);
        let (mut l1, mut l2) = (dot(v1, v1) as f64, dot(v2, v2) as f64);
        if along <= 0 && along as f64 * along as f64 * 2.0 >= l1 * l2 {
            continue;
        }
        let v02 = v(p2, p0);
        let l02 = dot(v02, v02);
        ring.remove(i1);
        if l02 < far2 {
            // What comes of that is not looked at again.
            done = narrow(&mut ring, wide(p1), &mut i0, &mut i2, &mut r, l02, reach as i64);
        } else if l02 > far2_near {
            let (mut a, mut b) = (real(v1), real(v2));
            let swap = l1 > l2;
            if swap {
                std::mem::swap(&mut a, &mut b);
                std::mem::swap(&mut l1, &mut l2);
            }
            let (la, lb) = (l1.sqrt(), l2.sqrt());
            let mid = [a[0] / la + b[0] / lb, a[1] / la + b[1] / lb];
            let along = dot_real(a, mid);
            let d2 = l1 - along * along / dot_real(mid, mid);
            if d2 < foot2 {
            } else if d2 < 0.25 * far2 as f64 + NEAR {
                let b2 = -2.0 * dot_real(a, b);
                let u = b2 * b2 - 4.0 * l2 * (l1 - far2 as f64);
                let t = (-b2 + u.sqrt()) / (2.0 * l2);
                ring.insert(i2, moved(p1, b, t));
            } else {
                let t = (0.25 * far2 as f64 / d2).sqrt();
                let t2 = t * la / lb;
                let (mut p0, mut p2) = (moved(p1, a, t), moved(p1, b, t2));
                if swap {
                    std::mem::swap(&mut p0, &mut p2);
                }
                let i = ring.insert(i2, p2);
                ring.insert(i, p0);
            }
        }
    }
    if ring.size < 3 {
        return vec![];
    }
    if ring.size == 3 && !done {
        let (p0, p1, p2) = (ring.at(ring.prev(ring.head)), ring.at(ring.head), ring.at(ring.next(ring.head)));
        let (mut v1, mut v2) = (v(p0, p1), v(p2, p1));
        if cross(v1, v2) > 0 {
            let v3 = v(p2, p0);
            let (mut l1, mut l2, l3) = (dot(v1, v1), dot(v2, v2), dot(v3, v3));
            if l2 > l1 && l2 > l3 {
                std::mem::swap(&mut v1, &mut v2);
                std::mem::swap(&mut l1, &mut l2);
            } else if l3 > l1 && l3 > l2 {
                (v1, l1) = (v3, l3);
            }
            let along = dot(v1, v2) as f64;
            if l2 as f64 - along * along / (l1 as f64) < far2 as f64 {
                return vec![];
            }
        }
    }
    let mut out = vec![ring.at(ring.head)];
    let mut i = ring.next(ring.head);
    while i != ring.head {
        out.push(ring.at(i));
        i = ring.next(i);
    }
    out
}
/// `reach`: how wide a crack may be
pub fn outward(s: &Shape, reach: i32) -> Shape {
    let mut out = Shape::default();
    s.iter().map(|p| one(p, reach)).filter(|p| !p.is_empty()).for_each(|p| out.push(&p));
    out
}
