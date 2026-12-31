//! Models from files. STL files are repaired as `admesh` does it.

use std::collections::HashMap;

use crate::model::{bounds, Shape};
use crate::slices::{Face, V3};
use crate::text::real;

/// Reads an STL, OBJ or 3MF file. Everything that is in it becomes one shape.
pub fn read(name: &str, data: &[u8]) -> Result<Shape, String> {
    let ends =
        |e: &str| name.len() >= e.len() && name.as_bytes()[name.len() - e.len()..].eq_ignore_ascii_case(e.as_bytes());
    let mesh = if ends(".stl") {
        stl(data)
    } else if ends(".obj") {
        all(obj(data))
    } else if ends(".3mf") {
        all(crate::project::mesh(data))
    } else {
        return Err("Only STL, OBJ and 3MF files can be read.".into());
    };
    let some = mesh.filter(|((corners, faces), _)| !corners.is_empty() && !faces.is_empty());
    let ((corners, faces), within) = some.ok_or_else(|| format!("{name} could not be read."))?;
    Ok(Shape::within(name.into(), corners, faces, within))
}
/// With what it is within
type Within = Option<(Raw, [V3; 2])>;
fn all(mesh: Option<Raw>) -> Within {
    mesh.map(|m| {
        let b = bounds(m.0.iter());
        (m, b)
    })
}
pub type Raw = (Vec<V3>, Vec<Face>);

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// Eigen adds up three from the end.
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + (a[1] * b[1] + a[2] * b[2])
}
fn largest(a: V3) -> f32 {
    let max = |a: f32, b: f32| if a < b { b } else { a };
    max(a[0], max(a[1], a[2]))
}
fn blank(c: u8) -> bool {
    matches!(c, b' ' | 9..=13)
}
/// How long the number is that `strtof` finds there, without names and hexadecimal ones
fn number(s: &[u8]) -> Option<(f32, usize)> {
    let digits = |from: usize| s[from.min(s.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    let sign = matches!(s.first(), Some(b'+' | b'-')) as usize;
    let mut n = sign + digits(sign);
    let mut some = n > sign;
    if s.get(n) == Some(&b'.') {
        let more = digits(n + 1);
        some |= more > 0;
        n += 1 + more;
    }
    if !some {
        return None;
    }
    if matches!(s.get(n), Some(b'e' | b'E')) {
        let sign = matches!(s.get(n + 1), Some(b'+' | b'-')) as usize;
        let more = digits(n + 1 + sign);
        // `scanf` does not give back what it has read of it.
        if more == 0 {
            return None;
        }
        n += 1 + sign + more;
    }
    std::str::from_utf8(&s[..n]).ok()?.parse().ok().map(|v| (v, n))
}

/// What is left of a text to read as `fscanf` and `fgets` do
struct Scan<'a>(&'a [u8]);
impl<'a> Scan<'a> {
    fn blank(&mut self) {
        self.0 = &self.0[self.0.iter().take_while(|c| blank(**c)).count()..];
    }
    /// After any blanks. What fits of it is gone in any case.
    fn word(&mut self, w: &str) -> bool {
        self.blank();
        let n = self.0.iter().zip(w.as_bytes()).take_while(|(a, b)| a == b).count();
        self.0 = &self.0[n..];
        n == w.len()
    }
    /// `%*[^\n]\n`
    fn rest(&mut self) {
        let n = self.0.iter().take_while(|c| **c != b'\n').count();
        if n > 0 {
            self.0 = &self.0[n..];
            self.blank();
        }
    }
    fn text(&mut self, most: usize) -> Option<&'a [u8]> {
        self.blank();
        let n = self.0.iter().take(most).take_while(|c| !blank(**c)).count();
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        (n > 0).then_some(a)
    }
    fn corner(&mut self) -> Option<V3> {
        self.word("vertex").then_some(())?;
        let mut out = [0.0; 3];
        for v in &mut out {
            self.blank();
            let (x, n) = number(self.0)?;
            *v = x;
            self.0 = &self.0[n..];
        }
        Some(out)
    }
    fn line(&mut self, most: usize) -> &'a [u8] {
        let most = most.min(self.0.len());
        let (a, b) = self.0.split_at(self.0[..most].iter().position(|c| *c == b'\n').map_or(most, |n| n + 1));
        self.0 = b;
        a
    }
    fn ends(&mut self, with: &str) -> bool {
        let l = self.line(2046);
        l.strip_prefix(with.as_bytes()).is_some_and(|r| matches!(r.first(), Some(b'\r' | b'\n' | b' ' | b'\t')))
    }
}

#[derive(Clone, Copy)]
struct Facet {
    normal: V3,
    corners: [V3; 3],
}
impl Facet {
    fn degenerate(&self) -> bool {
        let [a, b, c] = self.corners;
        a == b || b == c || a == c
    }
    fn own_normal(&self) -> V3 {
        let [a, b, c] = self.corners;
        unit(cross(sub(b, a), sub(c, a)))
    }
}
fn unit(n: V3) -> V3 {
    let [x, y, z] = n.map(|v| v as f64);
    let long = (x * x + (y * y + z * z)).sqrt();
    if long < 0.000000000001 {
        [0.0; 3]
    } else {
        let by = (1.0 / long) as f32;
        n.map(|v| v * by)
    }
}
/// What is next to each edge of a facet, less than nothing if there is nothing, and which corner there is not on that edge, with 3
/// more if it is the other way round
#[derive(Clone, Copy)]
struct Beside {
    facet: [i32; 3],
    not: [i32; 3],
}
const ALONE: Beside = Beside { facet: [-1; 3], not: [-1; 3] };
impl Beside {
    fn count(&self) -> usize {
        self.facet.iter().filter(|n| **n != -1).count()
    }
}
#[derive(Clone, Copy)]
struct Edge {
    facet: i32,
    which: i32,
}
#[derive(Default)]
struct Edges(HashMap<[u32; 6], Vec<Edge>, Quick>);
pub type Quick = std::hash::BuildHasherDefault<Hash>;
#[derive(Default)]
pub struct Hash(u64);
impl std::hash::Hasher for Hash {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }
    fn write(&mut self, s: &[u8]) {
        s.chunks(4).for_each(|c| self.write_u32(c.iter().fold(0, |v, c| v << 8 | *c as u32)));
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0.rotate_left(26) ^ v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}
impl Edges {
    /// The first with the same ends that is not of the same facet, which is gone then
    fn meet(&mut self, key: [u32; 6], e: Edge) -> Option<Edge> {
        let all = self.0.entry(key).or_default();
        match all.iter().position(|o| o.facet != e.facet) {
            Some(k) => Some(all.remove(k)),
            None => {
                all.push(e);
                None
            }
        }
    }
}

struct Stl {
    /// How many there are. What comes after them is what the original also still has there.
    count: usize,
    facets: Vec<Facet>,
    beside: Vec<Beside>,
    least: V3,
    shortest: f32,
    /// How many have at least one, two and three others beside them
    joined: [i32; 3],
    degenerate: usize,
}
fn next(k: i32, by: i32) -> usize {
    ((k + by) % 3) as usize
}
/// From one facet around a corner to the next: which corner it is, and over which edge it goes on
fn pivot(not: i32, way: &mut bool) -> (usize, usize) {
    if not > 2 {
        *way = !*way;
        if *way {
            (next(not, 2), next(not, 2))
        } else {
            (next(not, 1), next(not, 0))
        }
    } else if *way {
        (next(not, 2), next(not, 2))
    } else {
        (next(not, 1), not as usize)
    }
}
impl Stl {
    fn read(d: &[u8]) -> Option<Stl> {
        const HEAD: usize = 84;
        const SIZE: usize = 50;
        let binary = d.get(HEAD..HEAD + 128)?.iter().any(|c| *c > 127);
        let mut facets = vec![];
        if binary {
            if !(d.len() - HEAD).is_multiple_of(SIZE) || d.len() < 284 {
                return None;
            }
            for one in d[HEAD..].chunks_exact(SIZE) {
                let num = |k: usize| f32::from_le_bytes([one[4 * k], one[4 * k + 1], one[4 * k + 2], one[4 * k + 3]]);
                let at = |k: usize| [num(3 * k), num(3 * k + 1), num(3 * k + 2)];
                facets.push(Facet { normal: at(0), corners: [at(1), at(2), at(3)] });
            }
        } else {
            let mut lines = 1;
            let mut s = Scan(d);
            while !s.0.is_empty() {
                let l = s.line(99);
                lines += (l.len() > 4 && !l.starts_with(b"solid") && !l.starts_with(b"endsolid")) as usize;
            }
            s = Scan(d);
            for _ in 0..lines / 7 {
                if s.word("endsolid") {
                    s.rest();
                }
                if s.word("solid") {
                    s.rest();
                }
                if !(s.word("facet") && s.word("normal")) {
                    return None;
                }
                let words = [s.text(31)?, s.text(31)?, s.text(31)?];
                // Nobody asks whether that is there.
                let _ = s.word("outer") && s.word("loop");
                let corners = [s.corner()?, s.corner()?, s.corner()?];
                s.blank();
                let ended = s.ends("endloop");
                s.blank();
                if !(s.ends("endfacet") && ended) {
                    return None;
                }
                let normal = words.map(|w| number(w).map(|v| v.0));
                let normal = if let [Some(x), Some(y), Some(z)] = normal { [x, y, z] } else { [0.0; 3] };
                facets.push(Facet { normal, corners });
            }
        }
        if facets.iter().flat_map(|f| f.corners).flatten().any(|v| !v.is_finite()) {
            return None;
        }
        let first = facets.first()?.corners;
        let beside = vec![ALONE; facets.len()];
        let shortest = largest(sub(first[1], first[0]).map(f32::abs));
        Some(Stl { count: facets.len(), facets, beside, least: first[0], shortest, joined: [0; 3], degenerate: 0 })
    }
    /// Edges that are the same to the last bit
    fn join(&mut self) {
        let mut i = 0;
        while i < self.count {
            if self.facets[i].degenerate() {
                self.count -= 1;
                self.facets[i] = self.facets[self.count];
                self.facets.pop();
                self.beside.pop();
                self.degenerate += 1;
            } else {
                i += 1;
            }
        }
        self.joined = [0; 3];
        self.beside.fill(ALONE);
        let mut edges = Edges::default();
        edges.0.reserve(self.count * 2);
        for i in 0..self.count {
            let c = self.facets[i].corners;
            for j in 0..3 {
                let (a, b) = (c[j], c[(j + 1) % 3]);
                let long = largest(sub(a, b).map(f32::abs));
                if long < self.shortest {
                    self.shortest = long;
                }
                let lower = (0..3).find(|k| a[*k] != b[*k]).is_some_and(|k| a[k] < b[k]);
                let (a, b, more) = if lower { (a, b, 0) } else { (b, a, 3) };
                let bits = |v: f32| if v == 0.0 { 0 } else { v.to_bits() };
                let key = std::array::from_fn(|k| bits(if k < 3 { a[k] } else { b[k - 3] }));
                let e = Edge { facet: i as i32, which: j as i32 + more };
                if let Some(o) = edges.meet(key, e) {
                    self.record(e, o);
                }
            }
        }
    }
    /// Edges that are almost the same. Their corners move to one another.
    fn join_near(&mut self, off: f32) {
        if self.joined[2] == self.count as i32 {
            return;
        }
        let mut edges = Edges::default();
        for i in 0..self.count {
            let c = self.facets[i].corners;
            for j in 0..3 {
                if self.beside[i].facet[j] != -1 {
                    continue;
                }
                let cell = |c: V3| sub(c, self.least).map(|v| crate::geo::whole32((v / off) as f64));
                let (a, b) = (cell(c[j]), cell(c[(j + 1) % 3]));
                if a == b {
                    continue;
                }
                let (a, b, more) = if a < b { (a, b, 0) } else { (b, a, 3) };
                let key = std::array::from_fn(|k| if k < 3 { a[k] } else { b[k - 3] } as u32);
                let e = Edge { facet: i as i32, which: j as i32 + more };
                if let Some(o) = edges.meet(key, e) {
                    self.match_near(e, o);
                }
            }
        }
    }
    fn record(&mut self, a: Edge, b: Edge) {
        let same = (a.which < 3) == (b.which < 3);
        for (a, b) in [(a, b), (b, a)] {
            let to = &mut self.beside[a.facet as usize];
            to.facet[next(a.which, 0)] = b.facet;
            to.not[next(a.which, 0)] = next(b.which, 2) as i32;
        }
        for e in [a, b] {
            let to = &mut self.beside[e.facet as usize];
            if same {
                to.not[next(e.which, 0)] += 3;
            }
        }
        for e in [a, b] {
            self.joined[self.beside[e.facet as usize].count() - 1] += 1;
        }
    }
    fn match_near(&mut self, a: Edge, b: Edge) {
        self.record(a, b);
        let ends = |e: Edge| {
            let k = next(e.which, 0);
            if e.which < 3 {
                (k, (k + 1) % 3)
            } else {
                ((k + 1) % 3, k)
            }
        };
        let ((a1, a2), (b1, b2)) = (ends(a), ends(b));
        let corner = |e: Edge, k: usize| self.facets[e.facet as usize].corners[k];
        let mut moves = vec![];
        for (first, x, y) in [(true, a1, b1), (false, a2, b2)] {
            // The second is the wrong way round in the original.
            if (corner(a, x) != corner(b, y)) != first {
                continue;
            }
            let free = &self.beside[a.facet as usize].facet;
            if free[x] == -1 && free[(x + 2) % 3] == -1 {
                moves.push((a, x, corner(b, y)));
            } else {
                moves.push((b, y, corner(a, x)));
            }
        }
        for (e, corner, to) in moves {
            // Both edges can be of the same facet, and then it is the first one's.
            let of = if e.facet == a.facet { a } else { b };
            let mut not = next(of.which, 2) as i32;
            if next(not, 2) == corner {
                not += 3;
            }
            self.change(e.facet, not, to);
        }
    }
    fn change(&mut self, first: i32, mut not: i32, to: V3) {
        let mut facet = first;
        let mut way = false;
        loop {
            let (corner, edge) = pivot(not, &mut way);
            self.facets[facet as usize].corners[corner] = to;
            let b = self.beside[facet as usize];
            not = b.not[edge];
            facet = b.facet[edge];
            if facet == -1 || facet == first {
                return;
            }
        }
    }
    fn remove(&mut self, i: usize) {
        for k in 0..self.beside[i].count() {
            self.joined[k] -= 1;
        }
        self.count -= 1;
        let last = self.count;
        if i < last {
            self.facets[i] = self.facets[last];
            self.beside[i] = self.beside[last];
            let b = self.beside[i];
            for k in (0..3).filter(|k| b.facet[*k] != -1) {
                let other = &mut self.beside[b.facet[k] as usize].facet[next(b.not[k], 1)];
                if *other != last as i32 {
                    return;
                }
                *other = i as i32;
            }
        }
        self.facets.pop();
        self.beside.pop();
    }
    fn remove_degenerate(&mut self, i: usize) {
        let [a, b, c] = self.facets[i].corners;
        let own = self.beside[i];
        let gone = if a == b {
            if b == c {
                own.facet.iter().take(2).position(|n| *n == -1).unwrap_or(2)
            } else {
                0
            }
        } else if b == c {
            1
        } else {
            2
        };
        let edges = [(gone + 1) % 3, (gone + 2) % 3, gone];
        let beside = edges.map(|e| own.facet[e]);
        let mut not = edges.map(|e| own.not[e]);
        let less = |s: &mut Stl, f: i32| {
            let n = s.beside[f as usize].count();
            if n > 0 {
                s.joined[n - 1] -= 1;
            }
        };
        if beside[0] == -1 && beside[1] != -1 {
            less(self, beside[1]);
        }
        if beside[1] == -1 && beside[0] != -1 {
            less(self, beside[0]);
        }
        if beside[0] >= 0 {
            if beside[1] >= 0 {
                if not[0] > 2 {
                    if not[1] > 2 {
                        not[0] -= 3;
                        not[1] -= 3;
                    } else {
                        not[1] += 3;
                    }
                } else if not[1] > 2 {
                    not[0] += 3;
                }
            }
            let to = &mut self.beside[beside[0] as usize];
            to.facet[next(not[0], 1)] = if beside[0] == beside[1] { -1 } else { beside[1] };
            to.not[next(not[0], 1)] = not[1];
        }
        if beside[1] >= 0 {
            let to = &mut self.beside[beside[1] as usize];
            to.facet[next(not[1], 1)] = if beside[0] == beside[1] { -1 } else { beside[0] };
            to.not[next(not[1], 1)] = not[0];
        }
        if beside[2] >= 0 {
            less(self, beside[2]);
            self.beside[beside[2] as usize].facet[next(not[2], 1)] = -1;
        }
        self.remove(i);
    }
    fn remove_loose(&mut self) {
        let mut i = 0;
        while i < self.count {
            if self.facets[i].degenerate() {
                self.remove_degenerate(i);
            } else {
                i += 1;
            }
        }
        if self.joined[0] < self.count as i32 {
            let mut i = 0;
            while i < self.count {
                if self.beside[i].count() == 0 {
                    self.remove(i);
                } else {
                    i += 1;
                }
            }
        }
    }
    fn turn(&mut self, i: usize) {
        let b = self.beside[i];
        self.facets[i].corners.swap(0, 1);
        for (k, by) in [3, 4, 2].into_iter().enumerate().filter(|(k, _)| b.facet[*k] != -1) {
            let to = &mut self.beside[b.facet[k] as usize].not[next(b.not[k], 1)];
            *to = (*to + by) % 6;
        }
        let own = &mut self.beside[i];
        own.facet[1] = b.facet[2];
        own.facet[2] = b.facet[1];
        own.not[1] = b.not[2];
        own.not[2] = b.not[1];
        own.not.iter_mut().for_each(|n| *n = (*n + 3) % 6);
    }
    /// Whether a facet's normal says that it is the other way round
    fn is_turned(&mut self, i: usize, fix: bool) -> bool {
        let f = &mut self.facets[i];
        let own = f.own_normal();
        let near = |o: V3| sub(own, o).iter().all(|v| v.abs() < 0.001);
        if near(f.normal) {
            f.normal = own;
            return false;
        }
        let told = unit(f.normal);
        let turned = !near(told) && near(told.map(|v| -v));
        if fix {
            f.normal = own;
        }
        turned
    }
    fn fix_directions(&mut self) {
        if self.count == 0 {
            return;
        }
        let mut done = vec![false; self.count];
        let mut turned = vec![];
        let mut stack = vec![];
        let (mut now, mut from) = (0, 1);
        if self.is_turned(0, false) {
            self.turn(0);
            turned.push(0);
        }
        done[0] = true;
        let mut checked = 1;
        loop {
            for j in 0..3 {
                let o = self.beside[now].facet[j];
                if self.beside[now].not[j] > 2 && o != -1 {
                    if done[o as usize] {
                        // It cannot be put right. All go back.
                        while let Some(i) = turned.pop() {
                            self.turn(i);
                        }
                        return;
                    }
                    self.turn(o as usize);
                    turned.push(o as usize);
                }
                let o = self.beside[now].facet[j];
                if o != -1 && !done[o as usize] {
                    stack.push(o as usize);
                }
            }
            if let Some(i) = stack.pop() {
                now = i;
                checked += !done[i] as usize;
                done[i] = true;
            } else {
                if checked >= self.count {
                    return;
                }
                while from < self.count && done[from] {
                    from += 1;
                }
                if from < self.count {
                    now = from;
                    if self.is_turned(now, false) {
                        self.turn(now);
                        turned.push(now);
                    }
                    done[now] = true;
                    checked += 1;
                }
            }
        }
    }
    fn volume(&self) -> f32 {
        let from = self.facets[0].corners[0];
        self.facets[..self.count].iter().fold(0.0, |sum, f| {
            let high = dot(f.normal, sub(f.corners[0], from));
            let c = f.corners.map(|c| c.map(|v| v as f64));
            let part = |k: usize, a: usize, b: usize| {
                let (p, q) = (&c[k], &c[(k + 1) % 3]);
                p[a] * q[b] - p[b] * q[a]
            };
            let all = |a: usize, b: usize| (part(0, a, b) + part(1, a, b) + part(2, a, b)) as f32;
            let area = 0.5 * dot(f.own_normal(), [all(1, 2), all(2, 0), all(0, 1)]);
            sum + (area * high) / 3.0
        })
    }
    /// `trianglemesh_repair_on_import`
    fn repair(&mut self) -> [V3; 2] {
        let within = bounds(self.facets.iter().flat_map(|f| &f.corners));
        let [least, most] = within;
        self.least = least;
        let size = sub(most, self.least);
        let long = dot(size, size).sqrt();
        self.join();
        let mut off = self.shortest;
        for _ in 0..2 {
            if self.joined[2] >= self.count as i32 {
                break;
            }
            self.join_near(off);
            off += long / 10000.0;
        }
        if self.joined[2] < self.count as i32 {
            self.remove_loose();
        }
        self.fix_directions();
        for i in 0..self.count {
            self.is_turned(i, true);
        }
        if self.count > 0 && self.volume() < 0.0 {
            (0..self.count).for_each(|i| self.turn(i));
        }
        if self.count > 0 && self.degenerate > 0 {
            self.join();
        }
        within
    }
    /// `stl_generate_shared_vertices`
    fn shared(&self) -> Raw {
        let n = self.count;
        let mut faces = vec![[-1i32; 3]; n];
        let mut corners: Vec<V3> = Vec::with_capacity(n / 2 + 8);
        let mut seen = vec![0u32; n];
        let mut stamp = 0;
        for i in 0..n {
            for j in 0..3 {
                if faces[i][j] != -1 {
                    continue;
                }
                corners.push(self.facets[i].corners[j]);
                stamp += 1;
                let (mut now, mut way, mut back) = (i, false, false);
                let mut not = next(j as i32, 2) as i32;
                loop {
                    let (corner, edge) = pivot(not, &mut way);
                    faces[now][corner] = corners.len() as i32 - 1;
                    seen[now] = stamp;
                    let o = self.beside[now].facet[edge];
                    if o == -1 {
                        if back {
                            break;
                        }
                        way = true;
                        not = next(j as i32, 1) as i32;
                        back = true;
                        now = i;
                    } else if o as usize == i || o as usize >= n || seen[o as usize] == stamp {
                        break;
                    } else {
                        not = self.beside[now].not[edge];
                        now = o as usize;
                    }
                }
            }
        }
        (corners, faces)
    }
}
fn stl(d: &[u8]) -> Within {
    let mut s = Stl::read(d)?;
    let within = s.repair();
    Some((s.shared(), within))
}

/// `its_volume`
pub fn volume(corners: &[V3], faces: &[Face]) -> f32 {
    let Some(&from) = corners.first() else { return 0.0 };
    faces.iter().fold(0.0, |sum, f| {
        let [a, b, c] = f.map(|i| corners[i as usize]);
        let n = cross(sub(b, a), sub(c, a));
        let long = dot(n, n);
        let normal = if long > 0.0 { n.map(|v| v / long.sqrt()) } else { n };
        let area = (0.5 * long.sqrt() as f64) as f32;
        sum + (area * dot(normal, sub(a, from))) / 3.0
    })
}
fn obj(d: &[u8]) -> Option<Raw> {
    /// How much is read at once
    const PIECE: usize = 65535;
    let mut corners: Vec<V3> = vec![];
    // Corners of faces, with -1 after each
    let mut order: Vec<i32> = vec![];
    // What a last line without an end depends on
    let all = if d.len().is_multiple_of(PIECE) {
        d.iter().rposition(|c| matches!(c, b'\r' | b'\n')).map_or(0, |k| k + 1)
    } else {
        d.len()
    };
    let mut from = 0;
    for l in d[..all].split(|c| matches!(c, b'\r' | b'\n')) {
        // Lines that go on through more than one piece
        let to = from + l.len();
        if (to / PIECE).checked_mul(PIECE).is_some_and(|end| end > from && end - from > 65536) {
            return None;
        }
        from = to + 1;
        let _ = line(l.split(|c| *c == 0).next().unwrap_or(l), &mut corners, &mut order);
    }
    let mut faces = vec![];
    for f in order.split(|c| *c == -1).filter(|f| !f.is_empty()) {
        if !(3..=4).contains(&f.len()) || f.iter().any(|c| *c < 0 || *c as usize >= corners.len()) {
            return None;
        }
        let c = |k: usize| f[k];
        faces.push([c(0), c(1), c(2)]);
        if f.len() == 4 {
            faces.push([c(0), c(2), c(3)]);
        }
    }
    if volume(&corners, &faces) < 0.0 {
        faces.iter_mut().for_each(|f| f.swap(1, 2));
    }
    Some((corners, faces))
}
/// `obj_parseline`: nothing where it stops
fn line(l: &[u8], corners: &mut Vec<V3>, order: &mut Vec<i32>) -> Option<()> {
    let space = |c: u8| c == b' ' || c == b'\t';
    let skip = |s: &mut &[u8]| *s = &s[s.iter().take_while(|c| space(**c)).count()..];
    // Whether what comes next ends a number
    let ends = |s: &[u8], or_all: bool| s.first().map_or(or_all, |c| space(*c));
    let mut s = l;
    skip(&mut s);
    let (&kind, mut s) = s.split_first()?;
    match kind {
        b'v' => {
            if !ends(s, false) {
                return None;
            }
            let mut out = [0.0f64; 4];
            out[3] = 1.0;
            for (k, v) in out.iter_mut().enumerate() {
                skip(&mut s);
                if k == 3 && s.is_empty() {
                    break;
                }
                let (x, n) = real::<f64>(s).unwrap_or((0.0, 0));
                *v = x;
                s = &s[n..];
                if !ends(s, k > 1) {
                    return None;
                }
            }
            corners.push([out[0] as f32, out[1] as f32, out[2] as f32]);
        }
        b'f' => {
            skip(&mut s);
            if s.is_empty() {
                return None;
            }
            // `strtol`
            let whole = |s: &mut &[u8]| {
                let mut at = s.iter().take_while(|c| blank(**c)).count();
                let minus = s.get(at) == Some(&b'-');
                at += matches!(s.get(at), Some(b'-' | b'+')) as usize;
                let n = s[at..].iter().take_while(|c| c.is_ascii_digit()).count();
                if n == 0 {
                    return 0;
                }
                let digits = s[at..at + n].iter();
                let v = digits.fold(0i64, |v, c| v.saturating_mul(10).saturating_add((c - b'0') as i64));
                *s = &s[at + n..];
                (if minus { -v } else { v }) as i32
            };
            while !s.is_empty() {
                let v = whole(&mut s);
                if !ends(s, true) && s[0] != b'/' {
                    return None;
                }
                if s.first() == Some(&b'/') {
                    s = &s[1..];
                    if s.first() != Some(&b'/') {
                        whole(&mut s);
                        if !ends(s, true) && s[0] != b'/' {
                            return None;
                        }
                    }
                    if s.first() == Some(&b'/') {
                        s = &s[1..];
                        whole(&mut s);
                        if !ends(s, true) {
                            return None;
                        }
                    }
                }
                order.push(if v < 0 { v.wrapping_add(corners.len() as i32) } else { v - 1 });
                skip(&mut s);
            }
            order.push(-1);
        }
        _ => {}
    }
    Some(())
}
