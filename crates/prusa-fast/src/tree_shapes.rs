//! What branches look like: as areas of their own (`draw_areas` in PrusaSlicer's `TreeSupport.cpp`), or as round bodies that are bent
//! around the object (`OrganicSupport.cpp`)

use crate::clipper::{point_in, Pt};
use crate::geo::whole32;
use crate::math::{acos, cosf, sinf};
use crate::near::split;
use crate::par;
use crate::slices::{self, Mesh, Mode, V3};
use crate::smooth;
use crate::supports::{empty, join, kind, Layer};
use crate::surfaces::with;
use crate::tree_space::{size, Set, Space};
use crate::trees::{circle, far, layer_at, minus, on_outline, Element, Tree, CIRCLE};
use crate::walls::Shape;

const PI: f64 = std::f64::consts::PI;
const UNSET: Pt = Pt { x: i32::MAX, y: i32::MAX, z: () };

/// For each element the one below that it goes on to
fn children(tree: &Tree) -> Vec<Vec<Option<usize>>> {
    let mut out: Vec<Vec<Option<usize>>> = tree.iter().map(|l| vec![None; l.len()]).collect();
    for (k, l) in tree.iter().enumerate() {
        for (i, e) in l.iter().enumerate() {
            for p in e.parents.iter().map(|p| *p as usize) {
                if tree[k + 1][p].state.at.is_some() {
                    out[k + 1][p].get_or_insert(i);
                }
            }
        }
    }
    out
}
/// The outline of supports in a layer, without what is too fine
fn smoothed(s: &Set, area: &Shape) -> Shape {
    let one = with(|t| t.one(area));
    let out = smooth::outward(&one, s.line);
    let most = (s.resolution as f64).min(0.03 / 0.000001);
    with(|t| t.fewer(&out, most))
}

type Layers = Vec<Option<Layer>>;
/// `draw_areas`
pub fn plain(
    s: &Set,
    space: &Space,
    over: &[Shape],
    mut tree: Tree,
    contacts: &mut Layers,
    bottoms: &mut Layers,
    between: &mut Layers,
) {
    let below = children(&tree);
    let round = circle(s.radius as f64, CIRCLE);
    let ids: Vec<(usize, usize)> =
        tree.iter().enumerate().flat_map(|(k, l)| (0..l.len()).map(move |i| (k, i))).collect();
    let made = par::map(ids.len(), |n| {
        let (k, i) = ids[n];
        branch(s, space, &tree, &round, k, i, below[k][i])
    });
    let mut areas: Vec<Vec<Shape>> = tree.iter().map(|_| vec![]).collect();
    ids.iter().zip(made).for_each(|((k, _), a)| areas[*k].push(a));
    even_out(s, &mut tree, &mut areas);

    // The original would let supports that cannot stand well go on to the ground, but that part never does anything.
    let count = tree.len();
    let made = par::map(count, |k| {
        let (mut roofs, mut base) = (Shape::default(), Shape::default());
        for (e, a) in tree[k].iter().zip(&areas[k]) {
            join(if e.state.roofs > e.state.down { &mut roofs } else { &mut base }, a);
        }
        let mut contact = contacts[k].clone();
        if let Some(own) = contact.as_mut().map(|c| std::mem::take(&mut c.area)) {
            if empty(&roofs) {
                roofs = own;
            } else if !empty(&own) {
                roofs = with(|t| t.sum(&roofs, &own));
            }
        }
        if !empty(&base) {
            base = smoothed(s, &base);
        }
        if !empty(&roofs) && !empty(&base) {
            base = with(|t| t.less(&base, &roofs));
        }
        let mut bottom = None;
        if s.bottom_layers > 0 && !empty(&base) {
            let wall = space.wall(0, k as i32, false);
            let mut floor = Shape::default();
            with(|t| {
                let area = t.less_near(&base, &wall);
                for down in 0..=s.bottom_layers {
                    let at = k.saturating_sub(down).saturating_sub(s.gap_below);
                    join(&mut floor, &t.both(&area, &over[at]));
                }
                if !empty(&floor) {
                    let area = t.sum(&floor, &Shape::default());
                    let wide = t.blunt(|t| t.offset(&area, 10000.0));
                    base = t.less_near(&base, &wide);
                    bottom = Some(Layer { area, ..layer_at(s, kind::BOTTOM_CONTACT, k) });
                }
            });
        }
        if !empty(&roofs) {
            let c = contact.get_or_insert_with(|| layer_at(s, kind::TOP_CONTACT, k));
            c.area = with(|t| t.one(&roofs));
        }
        let own = (!empty(&base)).then(|| Layer { area: with(|t| t.one(&base)), ..layer_at(s, kind::BASE, k) });
        (contact, bottom, own)
    });
    for (k, (c, b, own)) in made.into_iter().enumerate() {
        contacts[k] = c;
        bottoms[k] = b;
        between[k] = own;
    }
}
/// `generate_branch_areas` for one element
fn branch(s: &Set, space: &Space, tree: &Tree, round: &[Pt], k: usize, i: usize, below: Option<usize>) -> Shape {
    let e = &tree[k][i];
    let at = e.state.at.unwrap_or(UNSET);
    let radius = e.state.radius(s);
    let mut ways = vec![(Pt::new(0, 0), radius)];
    let mut least = e.state.least_gap;
    if !e.state.plain {
        if let Some(b) = below {
            ways.push((minus(tree[k - 1][b].state.at.unwrap_or(UNSET), at), radius));
        }
        for p in &e.parents {
            let up = &tree[k + 1][*p as usize].state;
            ways.push((minus(up.at.unwrap_or(UNSET), at), up.radius(s).max(s.line)));
            least |= up.least_gap;
        }
    }
    let wall = space.wall(0, k as i32, least);
    let full = s.radius as f64;
    let zero = Pt::new(0, 0);
    let draw = |more: i32| {
        let mut all = Shape::default();
        for &(m, r) in &ways {
            let k = (r + more) as f64 / (1.0 * full);
            let center = (at.x.wrapping_add(m.x / 2), at.y.wrapping_add(m.y / 2));
            let (x, y) = (m.x as f64 / (k * full), m.y as f64 / (k * full));
            let v = 0.5 / (0.01 + (x * x + y * y).sqrt());
            let t = [k * (1.0 + x * x * v), k * (0.0 + x * y * v), k * (0.0 + x * y * v), k * (1.0 + y * y * v)];
            let own: Vec<Pt> = round
                .iter()
                .map(|p| {
                    let (px, py) = (p.x as f64, p.y as f64);
                    let to = ((t[0] * px + t[1] * py).round(), (t[2] * px + t[3] * py).round());
                    Pt::new(center.0.wrapping_add(whole32(to.0)), center.1.wrapping_add(whole32(to.1)))
                })
                .collect();
            all.push(&own);
        }
        with(|t| {
            let all = t.one(&all);
            let all = t.blunt(|t| t.offset(&all, (s.line / 4).min(50) as f32));
            t.less_near(&all, &wall)
        })
    };
    let speed = ways.iter().map(|w| far(w.0, zero)).fold(0.0, |a: f64, d| if a < d { d } else { a });
    let out = draw(0);
    if speed <= radius as f64 * 0.75 && radius - e.state.own_radius(s) <= s.line {
        return out;
    }
    // Whether the nozzle can go around it in one go
    let half = s.line / 2;
    if with(|t| t.shrink_ex(&out, -half as f32)).each().count() <= 1 {
        return out;
    }
    let out = draw(half);
    let parts = with(|t| t.shrink_ex(&out, -half as f32));
    if parts.each().count() <= 1 {
        return out;
    }
    let mut good = crate::ops::Islands::default();
    for r in parts.each() {
        let one = parts.some(r);
        let mut l = one.shape.iter();
        let within = l.next().is_some_and(|l| point_in(at, l) != 0) && l.all(|h| point_in(at, h) != 1);
        if within || far(at, on_outline(&one.shape, at)) < 0.025 / 0.000001 {
            good.append(&one);
        }
    }
    with(|t| {
        let wide = t.blunt(|t| t.offset_islands(&good, half as f32));
        t.less_near(&wide, &wall)
    })
}
/// `smooth_branch_areas`: no area is much larger than the one above or below it.
fn even_out(s: &Set, tree: &mut Tree, areas: &mut [Vec<Shape>]) {
    let most = 1 + s.line / 2;
    let odd = |e: &Element| e.state.radius(s) != e.state.own_radius(s);
    let at = |e: &Element| e.state.at.unwrap_or(UNSET);
    for k in 0..tree.len().saturating_sub(1) {
        let (own, above) = (&tree[k], &tree[k + 1]);
        let (low, high) = areas.split_at(k + 1);
        let made = par::map(own.len(), |i| {
            let e = &own[i];
            let mut wide = 0.0;
            let odd: Vec<usize> = e.parents.iter().map(|p| *p as usize).filter(|p| odd(&above[*p])).collect();
            for p in &odd {
                let d = far(at(e), at(&above[*p])) - (e.state.radius(s) - above[*p].state.radius(s)) as f64;
                wide = if wide < d { d } else { wide };
            }
            if odd.is_empty() {
                return vec![];
            }
            let wide = (wide + most as f64) as f32;
            with(|t| {
                let area = t.blunt(|t| t.offset(&low[k][i], wide));
                let own = odd.into_iter().filter(|p| !empty(&high[0][*p]));
                own.map(|p| (p, t.both(&high[0][p], &area))).collect()
            })
        });
        made.into_iter().flatten().for_each(|(p, a)| areas[k + 1][p] = a);
    }
    if let Some(l) = tree.last_mut() {
        l.iter_mut().for_each(|e| e.state.marked = false);
    }
    for k in (0..tree.len().saturating_sub(1)).rev() {
        let (own, above) = (&tree[k], &tree[k + 1]);
        let (low, high) = areas.split_at(k + 1);
        let made = par::map(own.len(), |i| {
            let e = &own[i];
            let mut some = false;
            let mut area = Shape::default();
            for p in e.parents.iter().map(|p| *p as usize) {
                let mut wide = with(|t| t.blunt(|t| t.offset(&high[0][p], most as f32)));
                let by = minus(at(e), at(&above[p]));
                for q in &mut wide.points {
                    *q = Pt::new(q.x.wrapping_add(by.x), q.y.wrapping_add(by.y));
                }
                join(&mut area, &wide);
                some |= above[p].state.marked || odd(&above[p]);
            }
            let out = some.then(|| with(|t| t.both(&area, &low[k][i])))?;
            (size(&out) < size(&low[k][i])).then_some(out)
        });
        for (i, a) in made.into_iter().enumerate() {
            if let Some(a) = a {
                areas[k][i] = a;
                tree[k][i].state.marked = true;
            }
        }
    }
}

/// Lines in a tree of boxes, in millimetres: `AABBTreeLines` for `Linef`
struct Near {
    lines: Vec<[f64; 4]>,
    nodes: Vec<(u32, [f64; 4])>,
}
const INNER: u32 = u32::MAX;
type V2 = (f64, f64);
impl Near {
    fn new(s: &Shape) -> Near {
        let mm = |v: i32| v as f64 * 0.000001;
        let mut lines = vec![];
        for p in s.iter() {
            for (i, a) in p.iter().enumerate() {
                let b = p[(i + 1) % p.len()];
                lines.push([mm(a.x), mm(a.y), mm(b.x), mm(b.y)]);
            }
        }
        let mut out = Near { nodes: vec![], lines };
        if !out.lines.is_empty() {
            out.nodes = vec![(INNER, [0.0; 4]); out.lines.len().next_power_of_two() * 2 - 1];
            let mut list: Vec<(u32, [f64; 2])> =
                (0..).zip(out.lines.iter().map(|l| [(l[0] + l[2]) * 0.5, (l[1] + l[3]) * 0.5])).collect();
            out.build(&mut list, 0);
        }
        out
    }
    fn build(&mut self, list: &mut [(u32, [f64; 2])], at: usize) {
        let of = |i: u32| {
            let l = self.lines[i as usize];
            [l[0].min(l[2]), l[1].min(l[3]), l[0].max(l[2]), l[1].max(l[3])]
        };
        if let [one] = list {
            self.nodes[at] = (one.0, of(one.0));
            return;
        }
        let b = list[1..]
            .iter()
            .map(|l| of(l.0))
            .fold(of(list[0].0), |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
        self.nodes[at] = (INNER, b);
        let axis = (b[3] - b[1] > b[2] - b[0]) as usize;
        let mid = (list.len() - 1) / 2;
        split(list, mid, |l| l.1[axis]);
        let (a, b) = list.split_at_mut(mid + 1);
        self.build(a, at * 2 + 1);
        self.build(b, at * 2 + 2);
    }
    /// The square of how far away the nearest one is, and the point on it, if that is less than `most`
    fn find(&self, p: V2, most: f64) -> (f64, V2) {
        let mut best = (most, (0.0, 0.0));
        self.look(p, 0, &mut best);
        best
    }
    fn look(&self, p: V2, at: usize, best: &mut (f64, V2)) {
        let i = self.nodes[at].0;
        if i != INNER {
            let found = foot(self.lines[i as usize], p);
            if found.0 < best.0 {
                *best = found;
            }
            return;
        }
        let away = |k: usize| {
            let b = self.nodes[k].1;
            let out = |v: f64, low: f64, high: f64| {
                if low > v {
                    low - v
                } else if v > high {
                    v - high
                } else {
                    0.0
                }
            };
            let (x, y) = (out(p.0, b[0], b[2]), out(p.1, b[1], b[3]));
            let within = b[0] <= p.0 && b[1] <= p.1 && p.0 <= b[2] && p.1 <= b[3];
            (within, x * x + y * y)
        };
        let (a, b) = (at * 2 + 1, at * 2 + 2);
        let ((in_a, da), (in_b, db)) = (away(a), away(b));
        for (k, within) in [(a, in_a), (b, in_b)] {
            if within {
                self.look(p, k, best);
            }
        }
        for (k, within, d) in if da < db { [(a, in_a, da), (b, in_b, db)] } else { [(b, in_b, db), (a, in_a, da)] } {
            if !within && d < best.0 {
                self.look(p, k, best);
            }
        }
    }
}
/// `line_alg::distance_to_squared`
fn foot(l: [f64; 4], p: V2) -> (f64, V2) {
    let len2 = |v: V2| v.0 * v.0 + v.1 * v.1;
    let (a, b) = ((l[0], l[1]), (l[2], l[3]));
    let (v, w) = ((b.0 - a.0, b.1 - a.1), (p.0 - a.0, p.1 - a.1));
    let l2 = len2(v);
    let t = w.0 * v.0 + w.1 * v.1;
    if l2 == 0.0 || t <= 0.0 {
        return (len2(w), a);
    }
    if t >= l2 {
        return (len2((p.0 - b.0, p.1 - b.1)), b);
    }
    let k = t / l2;
    let to = (k * v.0, k * v.1);
    (len2((to.0 - w.0, to.1 - w.1)), (a.0 + to.0, a.1 + to.1))
}

/// A branch in a layer, as a ball
#[derive(Clone)]
struct Ball {
    layer: usize,
    below: Option<usize>,
    above: Vec<usize>,
    fixed: bool,
    radius: f32,
    at: [f32; 2],
    z: f32,
    low: f32,
    high: f32,
    /// The layers that it reaches into
    layers: (i32, i32),
}
fn unit(v: V2) -> V2 {
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 > 0.0 {
        (v.0 / l2.sqrt(), v.1 / l2.sqrt())
    } else {
        v
    }
}
fn lower(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
/// `organic_smooth_branches_avoid_collisions`: bends branches around the object, and makes them straighter where there is room.
fn bend(s: &Set, space: &Space, tree: &mut Tree) {
    let below = children(tree);
    let mut first = vec![0];
    tree.iter().for_each(|l| first.push(first[first.len() - 1] + l.len()));
    let mm = |v: i32| v as f32 * 0.000001f64 as f32;
    let mut balls: Vec<Ball> = vec![];
    for (k, l) in tree.iter().enumerate() {
        for (i, e) in l.iter().enumerate() {
            let under = below[k][i].map(|b| first[k - 1] + b);
            let at = e.state.at.unwrap_or(UNSET);
            let z = s.z(k) as f32;
            balls.push(Ball {
                layer: k,
                below: under,
                above: e.parents.iter().map(|p| first[k + 1] + *p as usize).collect(),
                fixed: e.parents.is_empty() || under.is_none() && k > 0,
                radius: mm(e.state.radius(s)),
                at: [mm(at.x), mm(at.y)],
                z,
                low: under.map_or(z, |b| balls[b].low),
                high: f32::MAX,
                layers: (0, 0),
            });
        }
    }
    for i in (0..balls.len()).rev() {
        let b = &balls[i];
        let high = b.above.iter().map(|a| balls[*a].high).fold(f32::MAX, |a, h| if h < a { h } else { a });
        balls[i].high = if b.above.is_empty() { b.z } else { high };
    }
    let count = tree.iter().rposition(|l| !l.is_empty()).map_or(0, |k| k + 1);
    for b in &mut balls {
        let (low, high) = (b.z - b.radius, b.z + b.radius);
        b.low = if b.low < low { low } else { b.low };
        b.high = if high < b.high { high } else { b.high };
        let own = b.layer as i32;
        b.layers = (own.min(s.above(b.low as f64)), (count as i32).min(own.max(s.below(b.high as f64)) + 1));
    }
    let walls = par::map(count, |k| {
        let wall = if tree[k].is_empty() { Default::default() } else { space.wall(0, k as i32, true) };
        Near::new(&wall)
    });
    for _ in 0..100 {
        let before: Vec<[f32; 2]> = balls.iter().map(|b| b.at).collect();
        // Whether it was in the way of the object
        const SOME: usize = 64;
        let mut parts: Vec<(&mut [Ball], bool)> = balls.chunks_mut(SOME).map(|c| (c, false)).collect();
        par::change(&mut parts, |_, (balls, moved)| {
            balls.iter_mut().filter(|b| !b.fixed).for_each(|b| *moved |= nudge(s, &walls, &before, b));
        });
        if !parts.iter().any(|p| p.1) {
            break;
        }
    }
    let nm = |v: f32| whole32((v / 0.000001f64 as f32) as f64);
    for (e, b) in tree.iter_mut().flatten().zip(&balls) {
        e.state.at = Some(Pt::new(nm(b.at[0]), nm(b.at[1])));
    }
}
fn nudge(s: &Set, walls: &[Near], before: &[[f32; 2]], b: &mut Ball) -> bool {
    let wide = |p: [f32; 2]| (p[0] as f64, p[1] as f64);
    let r2 = (b.radius * b.radius) as f64;
    let (mut deepest, mut hit) = (-f64::MAX, [0f32; 2]);
    for k in b.layers.0..b.layers.1 {
        // Without a sign, so layers below its own do not count.
        let dz = (k as u32).wrapping_sub(b.layer as u32) as f64 * s.all.print_layer;
        let r2 = r2 - dz * dz;
        let near = &walls[k as usize];
        if r2 > 0.0 && !near.nodes.is_empty() {
            let (d2, p) = near.find(wide(b.at), r2);
            let depth = r2.sqrt() - d2.sqrt();
            if depth > deepest {
                (deepest, hit) = (depth, [p.0 as f32, p.1 as f32]);
            }
        }
    }
    let mut moved = false;
    if deepest > 0.0 {
        moved = deepest > 1e-4;
        let far = lower(if 0.0 < deepest + 0.1 { deepest + 0.1 } else { 0.0 }, 0.5);
        let v = unit(wide([b.at[0] - hit[0], b.at[1] - hit[1]]));
        b.at[0] += (v.0 * far * far) as f32;
        b.at[1] += (v.1 * far * far) as f32;
    }
    let (mut sum, mut weight) = ((0.0, 0.0), 0.0);
    let mut add = |i: usize, w: f64, weight: &mut f64| {
        let p = wide(before[i]);
        sum = (sum.0 + w * p.0, sum.1 + w * p.1);
        *weight += w;
    };
    b.above.iter().for_each(|a| add(*a, b.radius as f64, &mut weight));
    if let Some(under) = b.below {
        let w = weight;
        add(under, w, &mut weight);
    }
    let old = wide(b.at);
    let new = (0.5 * old.0 + 0.5 * (sum.0 / weight), 0.5 * old.1 + 0.5 * (sum.1 / weight));
    let shift = (new.0 - old.0, new.1 - old.1);
    let far = (shift.0 * shift.0 + shift.1 * shift.1).sqrt();
    let far = lower(if 0.0 < far { far } else { 0.0 }, 0.2);
    let v = unit(shift);
    b.at[0] += (v.0 * far) as f32;
    b.at[1] += (v.1 * far) as f32;
    moved
}

/// `Branch`: elements from one fork to the next
struct Branch {
    path: Vec<(usize, usize)>,
    root: bool,
    tip: bool,
}
/// `TreeVisitor::visit_recursive`: all branches from an element on
fn branches(tree: &mut Tree, start: (usize, usize)) -> Vec<Branch> {
    let mut out: Vec<Branch> = vec![];
    // Elements where it forks, and how many of their parents are done
    let mut stack = vec![(start, 0, true)];
    tree[start.0][start.1].state.marked = true;
    while let Some((at, done, root)) = stack.last_mut() {
        let Some(&p) = tree[at.0][at.1].parents.get(*done) else {
            stack.pop();
            continue;
        };
        *done += 1;
        let mut path = vec![*at];
        let mut now = (at.0 + 1, p as usize);
        let root = *root;
        let fork = loop {
            path.push(now);
            let e = &mut tree[now.0][now.1];
            match e.parents[..] {
                [] => {
                    e.state.marked = true;
                    break false;
                }
                [one] => {
                    e.state.marked = true;
                    now = (now.0 + 1, one as usize);
                }
                _ => break true,
            }
        };
        out.push(Branch { path, root, tip: !fork });
        if fork {
            tree[now.0][now.1].state.marked = true;
            stack.push((now, 0, false));
        }
    }
    out
}

type D3 = [f64; 3];
fn each3<T: Copy>(f: impl Fn(usize) -> T) -> [T; 3] {
    [f(0), f(1), f(2)]
}
/// Eigen adds the squares of doubles in another order than those of floats.
fn to_unit(v: D3) -> D3 {
    let l2 = (v[0] * v[0] + v[1] * v[1]) + v[2] * v[2];
    if l2 > 0.0 {
        each3(|i| v[i] / l2.sqrt())
    } else {
        v
    }
}
fn to_unit_f(v: V3) -> V3 {
    let l2 = v[0] * v[0] + (v[1] * v[1] + v[2] * v[2]);
    if l2 > 0.0 {
        each3(|i| v[i] / l2.sqrt())
    } else {
        v
    }
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn short(v: D3) -> V3 {
    each3(|i| v[i] as f32)
}
const ERROR: f32 = 0.015;
/// The turn from one corner to the next where a circle is not off by more than that
fn turn(radius: f32) -> f32 {
    (2.0 * acos(1.0 - (ERROR / radius) as f64)) as f32
}
#[derive(Default)]
struct Body {
    corners: Vec<V3>,
    faces: Vec<slices::Face>,
}
type Strip = (usize, usize);
impl Body {
    /// `discretize_circle`
    fn ring(&mut self, center: V3, normal: V3, radius: f32) -> Strip {
        let n = whole32((2.0 * PI / turn(radius) as f64).ceil());
        let step = (2.0 * PI / n as f64) as f32;
        let x = to_unit_f(cross(normal, [0.0, -1.0, 0.0]));
        let y = to_unit_f(cross(normal, x));
        let (x, y) = (x.map(|v| v * radius), y.map(|v| v * radius));
        let from = self.corners.len();
        let mut angle = 0f32;
        for _ in 0..n {
            let (c, s) = (cosf(angle), sinf(angle));
            self.corners.push(each3(|i| center[i] + x[i] * c + y[i] * s));
            angle += step;
        }
        (from, self.corners.len())
    }
    /// `triangulate_fan`
    fn fan(&mut self, top: usize, (from, to): Strip, flip: bool) {
        let mut u = to - 1;
        for v in from..to {
            let (a, b) = if flip { (u, v) } else { (v, u) };
            self.faces.push([top as i32, a as i32, b as i32]);
            u = v;
        }
    }
    /// `triangulate_strip`
    fn strip(&mut self, a: Strip, b: Strip) {
        let p = &self.corners;
        let gap = |i: usize, j: usize| {
            let v: V3 = each3(|k| p[i][k] - p[j][k]);
            v[0] * v[0] + (v[1] * v[1] + v[2] * v[2])
        };
        let mut least = f32::MAX;
        let mut v = b.0;
        for i in b.0..b.1 {
            let d = gap(i, a.0);
            if d < least {
                (least, v) = (d, i);
            }
        }
        let mut u = a.0;
        let (mut n, mut m) = (a.1 - a.0, b.1 - b.0);
        let next = |i: usize, s: Strip| if i + 1 == s.1 { s.0 } else { i + 1 };
        while n > 0 || m > 0 {
            let (u2, v2) = (next(u, a), next(v, b));
            if m == 0 || n > 0 && gap(u2, v) < gap(v2, u) {
                self.faces.push([u as i32, u2 as i32, v as i32]);
                n -= 1;
                u = u2;
            } else {
                self.faces.push([u as i32, v2 as i32, v as i32]);
                m -= 1;
                v = v2;
            }
        }
    }
}
/// `extrude_branch`: a round body along a branch, with half a ball at each end, and from where to where it reaches
fn body(s: &Set, tree: &Tree, path: &[(usize, usize)]) -> (Body, f32, f32) {
    let mut out = Body::default();
    let at = |(k, i): (usize, usize)| -> (D3, f32) {
        let e = &tree[k][i].state;
        let p = e.at.unwrap_or(UNSET);
        ([p.x as f64 * 0.000001, p.y as f64 * 0.000001, s.z(k)], e.radius(s) as f32 * 0.000001f64 as f32)
    };
    let half = |radius: f32| {
        let n = whole32((PI / (2.0 * turn(radius) as f64)).ceil());
        (n, (PI / (2.0 * n as f64)) as f32)
    };
    let mut last = (0, 0);
    let (mut low, mut high) = (0.0, 0.0);
    for i in 1..path.len() {
        let ((p1, r1), (p2, r2)) = (at(path[i - 1]), at(path[i]));
        let v1 = to_unit(each3(|k| p2[k] - p1[k]));
        if i == 1 {
            let (n, step) = half(r1);
            let top = out.corners.len();
            out.corners.push(short(each3(|k| p1[k] - v1[k] * r1 as f64)));
            low = out.corners[top][2];
            let mut angle = step;
            for j in 1..n {
                let c = cosf(angle) as f64;
                let ring = out.ring(short(each3(|k| p1[k] - v1[k] * r1 as f64 * c)), short(v1), r1 * sinf(angle));
                if j == 1 {
                    out.fan(top, ring, false);
                } else {
                    out.strip(last, ring);
                }
                last = ring;
                angle += step;
            }
        }
        if i + 1 == path.len() {
            let (n, step) = half(r2);
            let mut angle = (PI / 2.0) as f32;
            for _ in 0..n {
                let c = cosf(angle) as f64;
                let ring = out.ring(short(each3(|k| p2[k] + v1[k] * r2 as f64 * c)), short(v1), r2 * sinf(angle));
                out.strip(last, ring);
                last = ring;
                angle -= step;
            }
            let top = out.corners.len();
            out.corners.push(short(each3(|k| p2[k] + v1[k] * r2 as f64)));
            high = out.corners[top][2];
            out.fan(top, last, true);
        } else {
            let (p3, _) = at(path[i + 1]);
            let v2 = to_unit(each3(|k| p3[k] - p2[k]));
            let normal = to_unit(each3(|k| v1[k] + v2[k]));
            let ring = out.ring(short(p2), short(normal), r2);
            out.strip(last, ring);
            last = ring;
        }
    }
    (out, low, high)
}

/// `Slice`: what a layer has of a tree
#[derive(Default)]
struct Slice {
    area: Shape,
    floor: Shape,
    branches: usize,
}
impl Slice {
    fn add(&mut self, area: Shape, floor: Shape) {
        self.branches += 1;
        if self.branches > 1 {
            join(&mut self.area, &area);
            join(&mut self.floor, &floor);
        } else {
            (self.area, self.floor) = (area, floor);
        }
    }
    fn unite(&mut self) {
        if self.branches > 1 {
            (self.area, self.floor) = with(|t| (t.one(&self.area), t.one(&self.floor)));
            self.branches = 1;
        }
    }
}
/// The layers that a branch is in, from which one on, and where it has a floor
fn cut(s: &Set, space: &Space, tree: &Tree, b: &Branch) -> (i32, Vec<Shape>, Vec<Shape>) {
    let (body, low, high) = body(s, tree, &b.path);
    let (first, last) = (b.path[0], b.path[b.path.len() - 1]);
    let mut begin = first.0 as i32;
    let mut end = last.0 as i32;
    if !b.root {
        begin = begin.min(s.above(low as f64));
    }
    if !b.tip {
        end = end.max(s.below(high as f64));
    }
    let middle = |k: i32| {
        let under = if k > 0 { s.z(k as usize - 1) } else { 0.0 };
        (0.5 * (under + s.z(k as usize))) as f32
    };
    let zs: Vec<f32> = (begin..=end).map(middle).collect();
    let how = slices::Settings {
        place: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        mode: Mode::Positive,
        mode_below: Mode::Positive,
        below: 0,
        closing: 0.0,
        extra: 0.0,
        resolution: 0.0,
    };
    let mesh = Mesh { corners: &body.corners, faces: &body.faces, colors: &[] };
    let mut areas: Vec<Shape> = slices::outlines_of(&mesh, &zs, &how).into_iter().map(|l| l.islands.shape).collect();
    for (k, a) in (begin..).zip(&mut areas) {
        let wall = space.wall(0, k, true);
        *a = with(|t| t.less_near(a, &wall));
    }
    let mut floors = vec![];
    let floor = s.all.tops > 0 && s.all.bottoms > 0;
    if areas.first().is_none_or(empty) || !b.root {
        return (begin, areas, floors);
    }
    let e = &tree[first.0][first.1].state;
    let mut stand = |area: &Shape, layer: i32| {
        let place = space.place(0, layer);
        floors.push(with(|t| t.both_near(area, &place)));
    };
    if e.gracious {
        if floor {
            stand(&areas[0], begin);
        }
        return (begin, areas, floors);
    }
    if begin <= 0 {
        return (begin, areas, floors);
    }
    // It stands on nothing flat, so it goes on down along the object for a while.
    let radius = e.radius(s);
    let lowest = if e.lost { 0 } else { (begin - 5 * radius / s.layer).max(0) };
    let square = |r: i32| PI * (r as f64 * r as f64);
    let (own, half) = (0.2 * PI * (radius as f64 * radius as f64), 0.5 * square(s.radius));
    let least = if own < half { half } else { own };
    let mut more: Vec<Shape> = vec![];
    for k in (lowest..begin).rev() {
        let wall = space.wall(0, k, false);
        let area = with(|t| t.less_near(more.last().filter(|m| !empty(m)).unwrap_or(&areas[0]), &wall));
        if size(&area) < least {
            break;
        }
        more.push(area);
    }
    if floor {
        for i in (0..more.len().saturating_sub(1)).rev() {
            stand(&more[i], begin - i as i32 - 1);
        }
    }
    begin -= more.len() as i32;
    more.reverse();
    more.append(&mut areas);
    (begin, more, floors)
}

/// `organic_draw_branches`
pub fn organic(
    s: &Set,
    space: &mut Space,
    mut tree: Tree,
    contacts: &mut Layers,
    bottoms: &mut Layers,
    between: &mut Layers,
) {
    bend(s, space, &mut tree);
    space.forget();
    tree.iter_mut().flatten().for_each(|e| e.state.marked = false);
    let mut trees = vec![];
    for k in 0..tree.len().saturating_sub(1) {
        for i in 0..tree[k].len() {
            if !tree[k][i].state.marked && !tree[k][i].parents.is_empty() {
                trees.push(branches(&mut tree, (k, i)));
            }
        }
    }
    let all: Vec<(usize, &Branch)> =
        trees.iter().enumerate().flat_map(|(i, t)| t.iter().map(move |b| (i, b))).collect();
    let space = &*space;
    let cuts = par::map(all.len(), |i| cut(s, space, &tree, all[i].1));
    // Branches of a tree are put together first.
    let mut layers: Vec<Vec<Slice>> = (0..tree.len()).map(|_| vec![]).collect();
    let mut of: Vec<usize> = vec![usize::MAX; tree.len()];
    for ((t, _), (begin, areas, floors)) in all.iter().zip(cuts) {
        let mut floors = floors.into_iter();
        for (k, area) in (begin as usize..).zip(areas) {
            let floor = floors.next().unwrap_or_default();
            if empty(&area) || k >= layers.len() {
                continue;
            }
            if of[k] != *t {
                of[k] = *t;
                layers[k].push(Slice::default());
            }
            if let Some(l) = layers[k].last_mut() {
                l.add(area, floor);
            }
        }
    }
    let made = par::map(layers.len(), |k| {
        let mut all = Slice::default();
        for one in &layers[k] {
            let mut one = Slice { area: one.area.clone(), floor: one.floor.clone(), branches: one.branches };
            one.unite();
            if !empty(&one.area) {
                all.add(one.area, one.floor);
            }
        }
        all.unite();
        let Slice { mut area, mut floor, .. } = all;
        if !empty(&area) {
            area = smoothed(s, &area);
        }
        if let Some(c) = contacts[k].as_ref().map(|c| &c.area).filter(|c| !empty(c) && !empty(&area)) {
            area = with(|t| t.less(&area, c));
            if !empty(&floor) {
                floor = with(|t| t.less(&floor, c));
            }
        }
        let mut bottom = None;
        if !empty(&floor) {
            area = with(|t| t.less(&area, &floor));
            bottom = Some(Layer { area: floor, ..layer_at(s, kind::BOTTOM_CONTACT, k) });
        }
        let own = (!empty(&area)).then(|| Layer { area: with(|t| t.one(&area)), ..layer_at(s, kind::BASE, k) });
        (bottom, own)
    });
    for (k, (b, own)) in made.into_iter().enumerate() {
        bottoms[k] = b;
        between[k] = own;
    }
}
