//! Tree supports: branches that start under what hangs over, lean together and run down around the model.
//!
//! This takes CuraEngine's settings and its rules for how thick a branch is and how far it may lean, but finds the
//! way of each branch in a simpler manner of its own: as a point that moves from layer to layer, instead of an area of
//! all the places where the branch could be.

use crate::areas::Heights;
use crate::cfg::Cfg;
use crate::geo::*;
use rayon::prelude::*;

/// Where a branch goes through a layer
#[derive(Clone, Copy)]
struct Node {
    p: Pt,
    /// Layers down from the tip
    depth: C,
    /// It can get to the bed.
    bed: bool,
    /// Which of the radii it has room for
    size: usize,
    /// How thick it is made: that, without a jump from one layer to the next
    r: C,
}

struct Trunk {
    tip: C,
    branch: C,
    max: C,
    tip_layers: C,
    /// How much a branch grows with each layer below its tip
    grow: f64,
}
impl Trunk {
    fn radius(&self, depth: C) -> C {
        if depth < self.tip_layers {
            self.tip + (self.branch - self.tip) * depth / self.tip_layers
        } else {
            (self.branch + ((depth - self.tip_layers) as f64 * self.grow) as C).min(self.max)
        }
    }
}

/// The areas of the branches on each layer. `overhang` is what each layer has to have carried.
pub fn grow(outlines: &[Shape], overhang: &[Shape], keep_off: &[Shape], h: &Heights, c: &Cfg) -> Vec<Shape> {
    let n = outlines.len();
    let lh = c.layer_height.max(1);
    let mut out = vec![Shape::new(); n];
    let Some(top) = overhang.iter().rposition(|o| !o.is_empty()) else { return out };

    let reach = |angle: f64| ((angle.clamp(1.0, 85.0).to_radians().tan() * lh as f64) as C).max(20);
    let (fast, slow) = (reach(c.support_tree_angle), reach(c.support_tree_angle_slow));
    let tip = (c.support_tree_tip_diameter / 2).max(c.support_line_width / 2).max(100);
    let branch = (c.support_tree_branch_diameter / 2).max(tip);
    let trunk = Trunk {
        tip,
        branch,
        max: (c.support_tree_max_diameter / 2).max(branch),
        tip_layers: ((branch - tip) / (c.support_line_width / 3).max(1)).max(branch / lh).max(1),
        grow: c.support_tree_branch_diameter_angle.to_radians().sin() * lh as f64,
    };

    // The radii that ways are worked out for: close together where branches are thin
    let mut sizes = vec![tip, (tip + branch) / 2, branch];
    sizes.dedup();
    let widest = trunk.radius(top as C);
    while *sizes.last().unwrap() < widest {
        let r = *sizes.last().unwrap();
        sizes.push((r + (r / 4).max(500)).min(trunk.max));
    }

    // From where a branch of that size cannot get to the bed any more, for each layer
    // Tips start right under the model, so they may be closer to it.
    let near = c.support_xy_distance_overhang.max(c.support_xy_distance / 2).max(100);
    let gap = |k: usize| if k == 0 { near } else { near.max(c.support_xy_distance) };
    let rough = Simplify { resolution: 800, deviation: 40, area_deviation: 0 };
    let coarse: Vec<Shape> = outlines[..=top].par_iter().map(|o| o.simplify(&rough)).collect();
    let solid: Vec<Vec<Shape>> = sizes
        .par_iter()
        .enumerate()
        .map(|(k, r)| coarse.par_iter().map(|o| o.offset_with(r + gap(k), Join::Round).simplify(&rough)).collect())
        .collect();
    let blocked: Vec<Vec<Shape>> = solid
        .par_iter()
        .map(|solid| {
            let mut all: Vec<Shape> = Vec::with_capacity(solid.len());
            for s in solid {
                let b = match all.last() {
                    // Leaning at the slower angle leaves some room to get out of the way.
                    Some(below) if !below.is_empty() => s.union(&below.offset(-slow)).simplify(&rough),
                    _ => s.clone(),
                };
                all.push(b);
            }
            all
        })
        .collect();
    // How much a line may hang over the one below as a branch gets thinner upwards
    let fatter = (c.support_line_width / 3).max(20);
    let rests = c.support_type != "buildplate";

    // Tips: about as much of the overhang is held as the setting asks for.
    let apart = ((2 * tip) as f64 * 1.15 / (c.support_tree_top_rate.clamp(1.0, 100.0) / 100.0).sqrt()) as C;
    let fresh_for = (apart * 3 / 2 / lh).max(1);
    let mut nodes: Vec<Node> = vec![];
    let mut layers: Vec<Vec<(Pt, C)>> = vec![vec![]; n];
    for i in (0..=top).rev() {
        if !overhang[i].is_empty() {
            let mut held = Grid::new(apart);
            for v in nodes.iter().filter(|v| v.depth < fresh_for) {
                held.insert(v.p, ());
            }
            for p in tips(&overhang[i], tip, apart) {
                let mut near = false;
                let least = apart * 4 / 5;
                held.near(p, least, |q, _| {
                    near = dist2(p, q) < least * least;
                    !near
                });
                if near || solid[0][i].inside(p) && outlines[i].inside(p) {
                    continue;
                }
                let bed = !blocked[0][i].inside(p);
                if bed || rests {
                    held.insert(p, ());
                    nodes.push(Node { p, depth: 0, bed, size: 0, r: tip });
                }
            }
        }
        // As thick as it is, or thicker where it stands on the bed
        let foot = c.support_tree_bp_diameter / 2 - (h.top(i) as f64 * 0.7f64.sin()) as C;
        layers[i] = nodes.iter().map(|v| (v.p, if v.bed { v.r.max(foot) } else { v.r })).collect();
        if i == 0 {
            break;
        }

        // On to the next layer: towards the nearest other branch, around the model
        let mut near = Grid::new(6000);
        nodes.iter().enumerate().for_each(|(k, v)| near.insert(v.p, k));
        let limit = if c.support_tree_limit_branch_reach { c.support_tree_branch_reach_limit } else { 100_000 };
        let far = limit.min(2 * slow * i as C);
        let moved: Vec<Option<Node>> = nodes
            .par_iter()
            .enumerate()
            .map(|(k, v)| {
                let mut to = (C::MAX, v.p);
                // Looking further and further, since most have company close by
                let mut r = 3000.min(far);
                while r > 0 {
                    near.near(v.p, r, |q, o| {
                        let d = dist2(q, v.p);
                        if o != k && nodes[o].bed == v.bed && (d, q.x, q.y) < (to.0, to.1.x, to.1.y) {
                            to = (d, q);
                        }
                        true
                    });
                    if to.0 <= r * r || r >= far {
                        break;
                    }
                    r = (r * 3).min(far);
                }
                let depth = v.depth + 1;
                // It grows only where there is room for it.
                let want = sizes.iter().rposition(|s| *s <= trunk.radius(depth)).unwrap_or(0).max(v.size);
                let room = if v.bed { &blocked[want][i - 1] } else { &solid[want][i - 1] };
                let lean = if let Some(q) = room.inside(v.p).then(|| outside(room, v.p)).flatten() {
                    // Away from the model first, to have room to grow
                    add(v.p, sub(q, v.p).normal(dist(q, v.p).min(slow)))
                } else if to.0 < C::MAX {
                    let half = (to.0 as f64).sqrt() as C / 2;
                    add(v.p, sub(to.1, v.p).normal(half.min(slow)))
                } else {
                    v.p
                };
                for (bed, wall) in [(true, &blocked), (false, &solid)] {
                    if bed && !v.bed {
                        continue;
                    }
                    for size in (0..=want).rev() {
                        let w = &wall[size][i - 1];
                        for (from, room) in [(lean, slow), (v.p, fast)] {
                            let p = if w.inside(from) { outside(w, from) } else { Some(from) };
                            if let Some(p) = p.filter(|p| dist2(*p, v.p) <= room * room + 100) {
                                let r = trunk.radius(depth).min(sizes[size]).clamp(v.r - lh / 4, v.r + fatter);
                                return Some(Node { p, depth, bed, size, r });
                            }
                        }
                    }
                    if !rests {
                        break;
                    }
                }
                // It has come down on the model.
                None
            })
            .collect();
        nodes = merge(moved.into_iter().flatten().collect(), slow, &sizes, &trunk);
    }

    out[..=top].par_iter_mut().enumerate().for_each(|(i, s)| {
        let circles = layers[i].iter().map(|&(p, r)| circle(p, r)).collect();
        *s = Shape(circles).merged();
        if !s.is_empty() {
            *s = s.difference(&keep_off[i]);
            s.remove_small(0.05, false);
        }
    });
    out
}

/// Places to hold `area` up at: first along its edge, then inside it
fn tips(area: &Shape, tip: C, apart: C) -> Vec<Pt> {
    let mut out = vec![];
    let mut taken = Grid::new(apart);
    let mut put = |p: Pt, least: C, out: &mut Vec<Pt>| {
        let mut free = true;
        taken.near(p, least, |q, _| {
            free = dist2(p, q) >= least * least;
            free
        });
        if free {
            taken.insert(p, ());
            out.push(p);
        }
        free
    };
    for part in area.parts(true) {
        let mut edge = part.offset(-tip);
        if edge.is_empty() {
            edge = part.offset(-tip / 4);
        }
        if edge.is_empty() {
            edge = part;
        }
        for q in edge.iter() {
            let mut left = 0;
            for k in 0..q.len() {
                let (a, b) = (q[k], q[(k + 1) % q.len()]);
                let d = dist(a, b);
                while left <= d {
                    let p = if d > 0 { add(a, sub(b, a).mul(left, d)) } else { a };
                    left += if put(p, apart * 4 / 5, &mut out) { apart } else { apart / 4 };
                }
                left -= d;
            }
        }
        // Evenly first, then whatever still fits between
        for step in [apart, apart / 3] {
            let b = edge.bounds();
            let row = step * 866 / 1000;
            let (x0, y0) = ((b.min.x as C).div_euclid(step), (b.min.y as C).div_euclid(row));
            for y in y0..=(b.max.y as C).div_euclid(row) + 1 {
                for x in x0..=(b.max.x as C).div_euclid(step) + 1 {
                    let p = pt(x * step + if y & 1 == 0 { 0 } else { step / 2 }, y * row);
                    if edge.inside(p) {
                        put(p, apart * 4 / 5, &mut out);
                    }
                }
            }
        }
    }
    out
}

/// The nearest place just outside `s`
fn outside(s: &Shape, p: Pt) -> Option<Pt> {
    let mut best = (C::MAX, p, V { x: 0, y: 0 });
    for q in s.iter() {
        for k in 0..q.len() {
            let (a, b) = (q[k], q[(k + 1) % q.len()]);
            let c = closest_on_segment(p, a, b);
            let d = dist2(c, p);
            if d < best.0 {
                best = (d, c, sub(b, a));
            }
        }
    }
    // Outlines have their inside on the left, holes too.
    let (_, c, along) = best;
    [sub(c, p).normal(15), along.left().normal(-15)].into_iter().map(|v| add(c, v)).find(|q| !s.inside(*q))
}

/// Branches that have come together go on as one.
fn merge(mut nodes: Vec<Node>, slow: C, sizes: &[C], trunk: &Trunk) -> Vec<Node> {
    nodes.sort_by_key(|v| (std::cmp::Reverse(v.depth), v.p.x, v.p.y));
    let mut near = Grid::new(4000);
    let mut out: Vec<Node> = vec![];
    'next: for v in nodes {
        let mut found = None;
        near.near(v.p, 4000, |q, k: usize| {
            let close = slow.max(sizes[out[k].size].min(trunk.radius(v.depth)) / 4);
            if out[k].bed == v.bed && dist2(q, v.p) <= close * close {
                found = Some(k);
            }
            found.is_none()
        });
        if let Some(k) = found {
            // It carries more, so it is a little thicker.
            let o = &mut out[k];
            o.depth += (v.depth / 8).min(2);
            o.r = o.r.max(v.r);
            continue 'next;
        }
        near.insert(v.p, out.len());
        out.push(v);
    }
    out
}

fn circle(p: Pt, r: C) -> Poly {
    let n = ((r as f64 / 40.0).sqrt() * 4.0).clamp(10.0, 48.0) as usize;
    (0..n)
        .map(|i| {
            let (s, c) = (i as f64 / n as f64 * std::f64::consts::TAU).sin_cos();
            pt(p.x as C + (c * r as f64).round() as C, p.y as C + (s * r as f64).round() as C)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: C, y: C, r: C) -> Poly {
        vec![pt(x - r, y - r), pt(x + r, y - r), pt(x + r, y + r), pt(x - r, y + r)]
    }

    /// A plate on a post, over a block that is in the way
    #[test]
    fn branches_hold() {
        let n = 150;
        let mut outlines = vec![Shape(vec![square(0, 0, 3000)]); n];
        for o in &mut outlines[30..60] {
            o.0.push(square(12_000, 0, 5000));
        }
        for o in &mut outlines[140..] {
            *o = Shape(vec![square(0, 0, 20_000)]);
        }
        let mut overhang = vec![Shape::new(); n];
        overhang[138] = Shape(vec![square(0, 0, 20_000)]).difference(&outlines[0].offset(500));
        let keep: Vec<Shape> = outlines.iter().map(|o| o.offset(700)).collect();
        let c = Cfg {
            layer_height: 200,
            support_type: "buildplate".into(),
            support_line_width: 400,
            support_xy_distance: 700,
            support_xy_distance_overhang: 200,
            support_tree_angle: 50.0,
            support_tree_angle_slow: 33.0,
            support_tree_tip_diameter: 800,
            support_tree_branch_diameter: 5000,
            support_tree_max_diameter: 25_000,
            support_tree_bp_diameter: 7500,
            support_tree_branch_diameter_angle: 7.0,
            support_tree_top_rate: 10.0,
            ..Default::default()
        };
        let t = grow(&outlines, &overhang, &keep, &Heights { first: 200, step: 200, each: vec![] }, &c);
        let tips = t[138].parts(true).len();
        assert!(tips > 60, "{tips} tips");
        assert!((1..20).contains(&t[0].parts(true).len()), "Branches come together.");
        assert!(t[139].is_empty());
        for i in 0..139 {
            assert!(t[i].intersection(&outlines[i]).is_empty(), "Layer {i} goes through the model.");
            for p in t[i].parts(true).iter().filter(|_| i > 0) {
                let held = p.intersection(&t[i - 1]).area() / p.area();
                assert!(held > 0.5, "Layer {i}: {held} of a branch lies on something.");
            }
        }
        // Nothing of the plate is far from a tip.
        let bare = overhang[138].difference(&t[138].offset(3000));
        assert!(bare.is_empty(), "{bare:?}");
    }
}
