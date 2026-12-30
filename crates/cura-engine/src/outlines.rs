//! What is done to the model and its outlines before there are walls: layers of varying height, molds, and overhangs
//! that are filled in below.

use crate::cfg::{Cfg, Cfgs};
use crate::clipper::Fill;
use crate::geo::*;
use crate::mesh::{micron, Mesh};
use crate::slicer::Tolerance;
use crate::walls::radians;
use rayon::prelude::*;

/// `AdaptiveLayerHeights`: where each layer ends and how thick it is. The flatter the surface, the thinner.
pub fn adaptive(meshes: &[&Mesh], c: &Cfg, tolerance: Tolerance) -> Vec<(C, C)> {
    let (most, step) = (c.adaptive_layer_height_variation, c.adaptive_layer_height_variation_step.max(1));
    let mut allowed = vec![];
    let mut h = c.layer_height + most;
    while h >= c.layer_height - most && h > 0 {
        allowed.push(h);
        h -= step;
    }
    let Some(&least) = allowed.last() else { return vec![] };
    let slope = |m: &Mesh, f: &[u32; 3]| {
        let p = f.map(|i| m.v[i as usize]).map(|p| [p.x, p.y, p.z].map(|v| v as f64 * 0.001));
        let z = p.map(|p| p[2]);
        let (low, high) = (z[0].min(z[1]).min(z[2]), z[0].max(z[1]).max(z[2]));
        let to = |a: [f64; 3]| [a[0] - p[0][0], a[1] - p[0][1], a[2] - p[0][2]];
        let (a, b) = (to(p[1]), to(p[2]));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let long = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let mut angle = wrapped((n[2] / long).abs().acos());
        if angle == 0.0 {
            angle = std::f64::consts::PI;
        }
        (micron(low), micron(high), angle)
    };
    let faces: Vec<(C, C, f64)> = meshes.iter().flat_map(|m| m.f.iter().map(move |f| slope(m, f))).collect();
    let top = meshes.iter().map(|m| m.max.z as C).max().unwrap_or(0);
    let mut z = c.layer_height_0;
    let mut last = z;
    let mut out = vec![(z, z)];
    let mut near: Vec<u32> = vec![];
    while z <= top || out.len() < 2 {
        let mut add = least;
        for (k, &h) in allowed.iter().enumerate() {
            let up = z + if tolerance == Tolerance::Middle { h / 2 } else { h };
            if k == 0 {
                near.clear();
                near.extend((0..faces.len() as u32).filter(|&i| {
                    let f = &faces[i as usize];
                    f.0 <= up && f.1 >= z
                }));
            } else {
                near.retain(|&i| faces[i as usize].0 <= up);
            }
            if near.is_empty() {
                break;
            }
            let flattest = near.iter().map(|&i| faces[i as usize].2).fold(f64::MAX, |a, b| if a > b { b } else { a });
            let falls = last > h && last - h > step;
            if !falls && h - last > step && h > least {
                continue;
            }
            let tan = flattest.tan();
            if tan == 0.0 || h as f64 / tan <= c.adaptive_layer_height_threshold as f64 || h == least || falls {
                add = h;
                break;
            }
        }
        z += add;
        last = add;
        out.push((z, add));
    }
    out
}

/// Layers as somebody has said how thick they are to be, and as usual above that. As with other slicers there is one more if
/// the model is there in its middle.
pub fn said(layers: &[C], c: &Cfg, top: C) -> Vec<(C, C)> {
    let mut z = c.layer_height_0;
    let mut out = vec![(z, z)];
    for h in layers.iter().copied().chain(std::iter::repeat(c.layer_height)).map(|h| h.max(10)) {
        if z + h / 2 >= top || out.len() > 100_000 {
            break;
        }
        z += h;
        out.push((z, h));
    }
    out
}

/// What becomes of an angle in `AngleRadians`
fn wrapped(a: f64) -> f64 {
    use std::f64::consts::TAU;
    (a % TAU + TAU) % TAU
}

/// `Shape::smooth`: takes out corners of small steps to the side.
fn smooth(s: &Shape, least: C) -> Shape {
    let mut out = Shape::new();
    for p in &s.0 {
        let n = p.len();
        if n < 4 {
            if n == 3 {
                out.0.push(p.clone());
            }
            continue;
        }
        let mut q = vec![p[0]];
        let mut before = sub(p[2], p[0]);
        let mut keep = false;
        for i in 1..n {
            let (a, b, c) = (p[i], p[(i + 1) % n], p[(i + 2) % n]);
            let (ab, ac) = (sub(b, a), sub(c, a));
            let (l0, l1, l2) = (before.len(), ab.len(), ac.len());
            let (d1, d2) = (before.left().dot(ab), ac.left().dot(ab));
            let step = l1 <= least && d1 < 0 && d2 <= 0 && -d1 > l0 * l1 / 2 && -d2 > l2 * l1 / 2;
            if keep || !step {
                q.push(a);
                keep = false;
            } else {
                keep = true;
            }
            before = ac;
        }
        if q.len() < 3 {
            q.pop();
        }
        out.0.push(q);
    }
    out
}

/// `ConicalOverhang`: makes overhangs printable by filling in what is below them.
pub fn conical(layers: &mut [Shape], c: &Cfg) {
    let out = (radians(c.conical_overhang_angle).tan() * c.layer_height as f64).round() as C;
    for i in (0..layers.len().saturating_sub(1)).rev() {
        let mut above = layers[i + 1].clone();
        let s = &layers[i];
        layers[i] = if out.abs() < 5 {
            let s = s.union(&above.difference(&s.offset(-20)));
            smooth(&s, 20).simplify(&Simplify { resolution: 20, deviation: 10, area_deviation: 0 })
        } else {
            let most = c.conical_overhang_hole_size;
            for part in s.parts(false) {
                for hole in part.0.into_iter().skip(1) {
                    let hole = Shape(vec![hole]);
                    if most > 0.0 && hole.area().abs() / 1e6 < most {
                        let covered = hole.intersection(&above);
                        if !covered.is_empty() && hole.xor(&covered).is_empty() {
                            above = above.difference(&hole);
                        }
                    }
                }
            }
            s.union(&above.offset(-out))
        };
    }
}

/// `AABB3D::hit`, with one of them `d` wider and `up` higher on each side
pub fn hit(a: &Mesh, b: &Mesh, d: C, up: C) -> bool {
    let near = |a0: i32, a1: i32, b0: i32, b1: i32, d: C| a1 as C + d >= b0 as C && a0 as C - d <= b1 as C;
    near(a.min.x, a.max.x, b.min.x, b.max.x, d)
        && near(a.min.y, a.max.y, b.min.y, b.max.y, d)
        && near(a.min.z, a.max.z, b.min.z, b.max.z, up)
}
/// `AABB3D::hit` for two models
pub fn touch(a: &Mesh, b: &Mesh) -> bool {
    hit(a, b, 0, 0)
}

/// `carveCuttingMeshes`: where one of these lies in others, it gets that part of them, to be printed with its settings.
pub fn cut(models: &mut [Vec<Shape>], open: &mut [Vec<Vec<Poly>>], cs: &mut [Cfg]) {
    if !cs.iter().any(|c| c.cutting_mesh) {
        return;
    }
    let n = models.first().map_or(0, Vec::len);
    // The original looks at what was there before any of these took its part.
    let all: Vec<Shape> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut each = models.iter().zip(&*cs).filter(|m| m.1.printed()).map(|m| &m.0[i]);
            let first = each.next().cloned().unwrap_or_default();
            each.fold(first, |a, b| a.union(b))
        })
        .collect();
    for k in 0..models.len() {
        if !cs[k].cutting_mesh {
            continue;
        }
        let c = &cs[k];
        let (width, lines) = (c.wall_line_width_0, c.has_surfaces());
        let mut own = std::mem::take(&mut models[k]);
        let mut loose = std::mem::take(&mut open[k]);
        // By layer, all at once
        let mut others: Vec<Vec<&mut Shape>> = (0..n).map(|_| vec![]).collect();
        for (_, m) in models.iter_mut().zip(&*cs).enumerate().filter(|(_, m)| m.1.printed() && !m.1.support_mesh) {
            for (o, s) in others.iter_mut().zip(m.0.iter_mut()) {
                o.push(s);
            }
        }
        own.par_iter_mut().zip(&mut loose).zip(others).zip(&all).for_each(|(((s, loose), others), all)| {
            let area = if !lines {
                *s = s.intersection(all);
                None
            } else {
                if c.magic_mesh_surface_mode == "surface" {
                    loose.extend(std::mem::take(s).0.into_iter().map(|mut p| {
                        p.push(p[0]);
                        p
                    }));
                }
                Some(s.union(&offset_lines(loose, width / 2, MITER)).intersection(all))
            };
            let (mut new, mut new_lines) = (Shape::new(), vec![]);
            for o in others {
                new.push_all(&s.intersection(o));
                if lines {
                    new_lines.extend(o.keep_lines(loose));
                }
                *o = o.difference(area.as_ref().unwrap_or(s));
            }
            *s = new.merged();
            if lines {
                let (left, rings) = stitch_lines(&new_lines, width, 10);
                *loose = left;
                s.0.extend(rings);
            }
        });
        (models[k], open[k]) = (own, loose);
        // From now on it is a model like the others.
        cs[k].cutting_mesh = false;
    }
}

/// `carveMultipleVolumes` and `generateMultipleVolumesOverlap`: what is done where models lie in one another
pub fn share(models: &mut [Vec<Shape>], meshes: &[Mesh], cs: &Cfgs) {
    let plain = |k: usize| cs.models[k].is_model() && !cs.models[k].support_mesh;
    if cs.all.carve_multiple_volumes {
        let mut order: Vec<usize> = (0..models.len()).collect();
        let rank = |k: usize| cs.models[k].infill_mesh_order;
        order.sort_by_key(|&k| rank(k));
        order.retain(|&k| plain(k) && cs.models[k].magic_mesh_surface_mode != "surface");
        for (n, &i) in order.iter().enumerate() {
            for &j in order[..n].iter().filter(|&&j| hit(&meshes[i], &meshes[j], 0, 0)) {
                let turns = cs.all.alternate_carve_order && rank(i) == rank(j);
                let mut a = std::mem::take(&mut models[i]);
                a.par_iter_mut().zip(&mut models[j]).enumerate().for_each(|(layer, (a, b))| {
                    if turns && layer % 2 == 0 {
                        *b = b.difference(a);
                    } else {
                        *a = a.difference(b);
                    }
                });
                models[i] = a;
            }
        }
    }
    if models.len() < 2 {
        return;
    }
    for i in 0..models.len() {
        let c = &cs.models[i];
        let overlap = c.multiple_mesh_overlap;
        if !plain(i) || overlap == 0 {
            continue;
        }
        let fill = if c.meshfix_union_all { Fill::NonZero } else { Fill::EvenOdd };
        let others: Vec<usize> =
            (0..models.len()).filter(|&j| j != i && plain(j) && hit(&meshes[i], &meshes[j], overlap, 0)).collect();
        let new: Vec<Shape> = (0..models[i].len())
            .into_par_iter()
            .map(|layer| {
                let other = |all: Shape, j: &usize| all.union_with(&models[*j][layer].offset(20), fill);
                let own = &models[i][layer];
                own.union_with(&others.iter().fold(Shape::new(), other).intersection(&own.offset(overlap / 2)), fill)
            })
            .collect();
        models[i] = new;
    }
}

/// `Mold`: turns models into what is around them.
pub fn mold(models: &mut [Vec<Shape>], open: &mut [Vec<Vec<Poly>>], cs: &Cfgs) {
    let h = cs.all.layer_height;
    let n = models.iter().map(Vec::len).max().unwrap_or(0);
    let round = Join::Round;
    struct One {
        model: usize,
        inset: C,
        roof: usize,
        steep: bool,
        /// Roofs are only for what encloses something.
        roofs: Vec<Shape>,
        wide: Vec<Shape>,
        above: Shape,
    }
    // What only depends on one layer can be done for all at once.
    let mut all: Vec<One> = vec![];
    for (k, c) in cs.models.iter().enumerate().filter(|m| m.1.mold_enabled) {
        let (m, width) = (&mut models[k], c.mold_width);
        let roof = (c.mold_roof_height / h).max(0) as usize;
        let roofs = if roof > 0 { m.par_iter().map(|s| s.offset_with(width, round)).collect() } else { vec![] };
        // Surfaces become as thick as a line.
        for (i, s) in m.iter_mut().enumerate() {
            let o = open[k].get_mut(i).map(std::mem::take).unwrap_or_default();
            let w = c.first_width(c.wall_line_width_0, i, c.from.wide_wall_0);
            *s = if o.is_empty() { s.merged() } else { s.union(&offset_lines(&o, w / 2, MITER)) };
        }
        all.push(One {
            model: k,
            inset: ((c.mold_angle / 180.0 * std::f64::consts::PI).tan() * h as f64) as C,
            roof,
            steep: c.mold_angle >= 90.0,
            roofs,
            wide: m.par_iter().map(|s| s.offset_with(width, round)).collect(),
            above: Shape::new(),
        });
    }
    for i in (0..n).rev() {
        let mut own = Shape::new();
        for o in &mut all {
            let m = &mut models[o.model];
            own.push_all(&m[i]);
            let mut s = if o.steep { o.wide[i].clone() } else { o.above.offset(-o.inset).union(&o.wide[i]) };
            if o.roof > 0 && i > 0 {
                s = s.union(&o.roofs[i.saturating_sub(o.roof)]);
            }
            m[i] = s.clone();
            o.above = s;
        }
        let own = own.merged();
        for o in &all {
            let s = &mut models[o.model][i];
            *s = s.difference(&own);
        }
    }
}
