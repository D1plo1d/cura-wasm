//! What has to be known of an object before it can be filled: which surfaces are tops, bottoms and bridges, and what is solid inside.
//! PrusaSlicer's `PrintObject::prepare_infill`

use std::f64::consts::PI;

use crate::clipper::Pt;
use crate::cubes::Cubes;
use crate::external;
use crate::fills::pattern;
use crate::geo::whole32;
use crate::inside::{self, Horizontal, Level, Surfaces, PLAIN};
use crate::lightning::{self, Trees};
use crate::math::tan;
use crate::object::{For, Kind, Layer, Object, Trouble};
use crate::ops::{area, Islands};
use crate::over;
use crate::par;
use crate::plastic::TooThin;
use crate::rows::scale;
use crate::slices::{Face, Mesh, Place, V3 as Corner};
use crate::surfaces::{self, kind, Around, Solid};
use crate::walls::Shape;

type V3 = [f64; 3];
/// How the cubes of adaptive infill stand on a corner: from the printer to them. The other way is the same turned over.
const TURN: [V3; 3] = [
    [-0.7071101817937469, -0.40825025380534485, 0.5773447159812637],
    [0.7071033805548169, -0.4082502538195085, 0.5773530457737769],
    [-3.4006317304879907e-06, 0.816494617572081, 0.577353045773777],
];
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
/// One turn after another, with where it moves to
fn after(turn: &[V3; 3], p: &Place) -> Place {
    let column = |k: usize| [p[0][k], p[1][k], p[2][k]];
    std::array::from_fn(|r| std::array::from_fn(|k| dot(turn[r], column(k))))
}
fn put(p: &Place, c: Corner) -> Corner {
    let c = c.map(|v| v as f64);
    std::array::from_fn(|r| (p[r][3] + ((p[r][0] * c[0] + p[r][1] * c[1]) + p[r][2] * c[2])) as f32)
}
fn left_handed(p: &Place) -> bool {
    let c = |a: usize, b: usize| p[1][a] * p[2][b] - p[1][b] * p[2][a];
    p[0][0] * c(1, 2) - p[0][1] * c(0, 2) + p[0][2] * c(0, 1) < 0.0
}
/// Triangles that make up an island at some height: pieces between two outlines, from one corner's height to another's
fn triangles(s: &Islands, z: f64) -> Vec<V3> {
    // Sides from low to high
    let mut sides: Vec<[Pt; 2]> = vec![];
    for p in s.shape.iter() {
        for (i, a) in p.iter().enumerate() {
            let b = p[(i + 1) % p.len()];
            if a.y != b.y {
                sides.push(if a.y < b.y { [*a, b] } else { [b, *a] });
            }
        }
    }
    sides.sort_by_key(|s| s[0].y);
    let mut at: Vec<i32> = s.shape.points.iter().map(|p| p.y).collect();
    at.sort_unstable();
    at.dedup();
    let x_at = |s: &[Pt; 2], y: i32| {
        let t = (y as f64 - s[0].y as f64) / (s[1].y as f64 - s[0].y as f64);
        s[0].x as f64 + t * (s[1].x as f64 - s[0].x as f64)
    };
    let mut out = vec![];
    let mut close = |(l, r, from): (usize, usize, i32), to: i32| {
        let mm = |s: usize, y: i32| [x_at(&sides[s], y) * 0.000001, y as f64 * 0.000001, z];
        let [a, b, c, d] = [mm(l, from), mm(r, from), mm(r, to), mm(l, to)];
        out.extend([a, b, c, a, c, d]);
    };
    // Pieces that go on: left and right side, and where they began
    let mut open: Vec<(usize, usize, i32)> = vec![];
    let mut here: Vec<usize> = vec![];
    let mut next = 0;
    for w in at.windows(2) {
        here.retain(|s| sides[*s][1].y > w[0]);
        while next < sides.len() && sides[next][0].y <= w[0] {
            here.push(next);
            next += 1;
        }
        let middle = |s: usize| x_at(&sides[s], w[0]) + x_at(&sides[s], w[1]);
        here.sort_by(|a, b| middle(*a).total_cmp(&middle(*b)));
        let mut now = vec![];
        for p in here.chunks_exact(2) {
            let old = open.iter().position(|o| o.0 == p[0] && o.1 == p[1]).map(|i| open.swap_remove(i));
            now.push(old.unwrap_or((p[0], p[1], w[0])));
        }
        open.drain(..).for_each(|o| close(o, w[0]));
        open = now;
    }
    if let Some(end) = at.last() {
        open.drain(..).for_each(|o| close(o, *end));
    }
    out
}

/// A list by layer, for one region or for all
fn collect<T>(all: Vec<Result<T, TooThin>>) -> Result<Vec<T>, TooThin> {
    all.into_iter().collect()
}
impl Layer {
    fn change(&mut self, region: usize, f: impl Fn(u8, f64) -> u8) {
        let s = &mut self.parts[region].fill;
        for (r, k) in s.islands.each().zip(&mut s.kinds) {
            *k = f(*k, r.fold(0.0, |a, i| a + area(s.islands.shape.get(i))));
        }
    }
}
impl Object<'_> {
    pub fn ready(&mut self) -> Result<(), Trouble> {
        self.kinds()?;
        self.settle();
        self.vertical()?;
        self.external()?;
        self.horizontal()?;
        self.over_infill()?;
        self.combine()?;
        self.above_bridges();
        Ok(())
    }
    fn fills(&self, region: usize) -> Vec<Surfaces> {
        self.layers.iter().map(|l| l.parts[region].fill.clone()).collect()
    }
    fn set_fills(&mut self, region: usize, all: Vec<Surfaces>) {
        self.layers.iter_mut().zip(all).for_each(|(l, s)| l.parts[region].fill = s);
    }
    /// How many layers have tops and bottoms: in a vase only those at the bottom
    fn solid_layers(&self) -> usize {
        let n = self.layers.len();
        if self.source.fixed.spiral_vase {
            n.min(self.source.regions[0].bottom_solid_layers as usize)
        } else {
            n
        }
    }
    /// `detect_surfaces_type`
    fn kinds(&mut self) -> Result<(), TooThin> {
        let set = &self.source.set;
        let vase = self.source.fixed.spiral_vase;
        let shells = !vase && set.interface_shells;
        let count = self.solid_layers();
        let some = if vase && count > 1 { count - 1 } else { count };
        let touches = set.has_support() && set.support_material_contact_distance == 0.0;
        let bottom = if touches { kind::BOTTOM } else { kind::BOTTOM_BRIDGE };
        for r in 0..self.source.regions.len() {
            let own = |k: usize| &self.layers[k].parts[r].slices.islands;
            let made = par::map(self.layers.len(), |k| -> Result<_, TooThin> {
                let l = &self.layers[k];
                let before = &l.parts[r].slices;
                let mut out = before.clone();
                if k < some {
                    let opening = self.flow(k, r, For::Outer)?.width_nm() as f32 / 10.0;
                    let up = (k + 1 < self.layers.len()).then_some(k + 1);
                    let down = k.checked_sub(1);
                    let around = Around {
                        above: up.map(|u| if shells { &own(u).shape } else { &self.layers[u].shape.shape }),
                        below: down.map(|d| &self.layers[d].shape.shape),
                        below_own: down.filter(|_| shells).map(|d| &own(d).shape),
                        opening,
                        bottom,
                    };
                    let s = surfaces::kinds(&before.islands, &around);
                    let more = s.from.iter().map(|f| if *f < 0 { PLAIN } else { before.more[*f as usize] }).collect();
                    out = Surfaces { islands: s.islands.clone(), kinds: s.kinds.clone(), more };
                } else if vase {
                    let kind = if count > 1 && k + 1 == count { kind::TOP } else { kind::INTERNAL };
                    out.kinds.fill(kind);
                }
                let all = surfaces::Surfaces { islands: out.islands.clone(), kinds: out.kinds.clone(), from: vec![] };
                let fill = surfaces::within(&all, &l.parts[r].inside.shape);
                let more = vec![PLAIN; fill.kinds.len()];
                Ok((out, Surfaces { islands: fill.islands.clone(), kinds: fill.kinds.clone(), more }))
            });
            for (l, (slices, fill)) in self.layers.iter_mut().zip(collect(made)?) {
                l.parts[r].slices = slices;
                l.parts[r].fill = fill;
            }
        }
        Ok(())
    }
    /// `prepare_fill_surfaces`: tops and bottoms that are not wanted, and small areas that are to be solid
    fn settle(&mut self) {
        let vase = self.source.fixed.spiral_vase;
        for (i, r) in self.source.regions.iter().enumerate() {
            let least = scale(scale(r.solid_infill_below_area));
            for l in &mut self.layers {
                l.change(i, |mut k, size| {
                    let top = !vase && r.top_solid_layers == 0 && k == kind::TOP;
                    let bottom = r.bottom_solid_layers == 0 && matches!(k, kind::BOTTOM | kind::BOTTOM_BRIDGE);
                    if top || bottom {
                        k = kind::INTERNAL;
                    }
                    if !vase && r.fill_density > 0.0 && k == kind::INTERNAL && size <= least {
                        k = kind::INTERNAL_SOLID;
                    }
                    k
                });
            }
        }
    }
    /// `discover_vertical_shells`
    fn vertical(&mut self) -> Result<(), TooThin> {
        let regions = &self.source.regions;
        let wanted: Vec<usize> =
            (0..regions.len()).filter(|r| regions[*r].ensure_vertical_shell_thickness != 0).collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let count = self.solid_layers();
        let levels = par::map(self.layers.len(), |k| -> Result<_, TooThin> {
            let l = &self.layers[k];
            let part = |(r, p): (usize, &crate::object::Part)| -> Result<_, TooThin> {
                let (outer, inner) = (self.flow(k, r, For::Outer)?, self.flow(k, r, For::Inner)?);
                let more = p.slices.more.iter().map(|m| m.extra_perimeters).max().unwrap_or(0);
                let count = more as i32 + regions[r].perimeters;
                let (mut walls, mut narrowest) = (0.0, f32::MAX);
                if count > 0 {
                    walls = 0.5 * outer.width_nm().wrapping_add(outer.spacing_nm()) as f32
                        + (count as f32 - 1.0) * inner.spacing_nm() as f32;
                    narrowest = outer.spacing_nm().min(inner.spacing_nm()) as f32;
                }
                let s = &p.slices;
                Ok(surfaces::Region {
                    slices: surfaces::Surfaces { islands: s.islands.clone(), kinds: s.kinds.clone(), from: vec![] },
                    fill: p.inside.shape.clone(),
                    solid_spacing: self.flow(k, r, For::Solid)?.spacing_nm(),
                    reach: outer.spacing_nm() as f32,
                    walls,
                    narrowest,
                })
            };
            let regions =
                if k < count { l.parts.iter().enumerate().map(part).collect::<Result<_, _>>()? } else { vec![] };
            Ok(surfaces::Level { print_z: l.z, bottom_z: l.bottom(), slices: l.shape.clone(), regions })
        });
        let levels = collect(levels)?;
        let inner = [kind::INTERNAL, kind::INTERNAL_VOID, kind::INTERNAL_SOLID];
        let ask = |r: &usize| {
            let s = &regions[*r];
            let solid = Solid {
                top_layers: s.top_solid_layers,
                bottom_layers: s.bottom_solid_layers,
                top_thickness: s.top_solid_min_thickness,
                bottom_thickness: s.bottom_solid_min_thickness,
                partial: (s.ensure_vertical_shell_thickness == 1) as i32,
            };
            let inside = self.layers[..count].iter().map(|l| {
                let s = l.parts[*r].fill.some(|k, _| inner.contains(&k));
                surfaces::Surfaces { islands: s.islands, kinds: s.kinds, from: vec![] }
            });
            (*r, solid, inside.collect())
        };
        let wanted: Vec<_> = wanted.iter().map(ask).collect();
        let all = regions.len() > 1 && !self.source.set.interface_shells;
        let made = surfaces::shells(&levels, count, all, &wanted);
        for ((r, ..), made) in wanted.iter().zip(made) {
            for (l, inside) in self.layers.iter_mut().zip(made) {
                let Some(inside) = &*inside else { continue };
                let to = &mut l.parts[*r].fill;
                *to = to.some(|k, _| matches!(k, kind::TOP | kind::BOTTOM | kind::BOTTOM_BRIDGE));
                for (s, k) in inside.iter().zip(inner) {
                    to.add(s, k, PLAIN);
                }
            }
        }
        Ok(())
    }
    /// `process_external_surfaces`
    fn external(&mut self) -> Result<(), TooThin> {
        for r in 0..self.source.regions.len() {
            let s = &self.source.regions[r];
            let line = |k: usize| -> Result<_, TooThin> {
                let outer = self.flow(k, r, For::Outer)?;
                Ok(external::Lines {
                    outer_width: outer.width_nm(),
                    outer_spacing: outer.spacing_nm(),
                    inner_spacing: self.flow(k, r, For::Inner)?.spacing_nm(),
                    solid_spacing: self.flow(k, r, For::Solid)?.spacing_nm(),
                    walls: s.perimeters,
                    angle: s.bridge_angle,
                })
            };
            let lines = (0..self.layers.len()).map(line).collect::<Result<Vec<_>, _>>()?;
            let mut all = self.fills(r);
            external::external(&mut all, &lines);
            self.set_fills(r, all);
        }
        if self.source.set.raft_layers > 0 {
            for p in &mut self.layers[0].parts {
                p.fill.more.iter_mut().for_each(|m| m.bridge_angle = -1.0);
            }
        }
        Ok(())
    }
    fn levels(&self, r: usize) -> Result<Vec<Level>, TooThin> {
        use pattern::*;
        let wide = matches!(self.source.regions[r].fill_pattern, ROWS | MONOTONIC | GRID | LINE | HONEYCOMB);
        let level = |(k, l): (usize, &Layer)| {
            let solid = self.flow(k, r, For::Solid)?;
            let inner = self.flow(k, r, For::Inner)?;
            let spacing = solid.spacing_nm() as f64;
            Ok(Level {
                print_z: l.z,
                bottom_z: l.bottom(),
                height: l.height,
                first: (l.id == 0) as i32,
                outer_width: self.flow(k, r, For::Outer)?.width_nm() as f32,
                solid_width: solid.width_nm() as f32,
                clearance: 0.5 * inner.width_nm() as f32 + if wide { 1.5 } else { 0.5 } * solid.width_nm() as f32,
                least: spacing * spacing,
            })
        };
        self.layers.iter().enumerate().map(level).collect()
    }
    /// `discover_horizontal_shells`
    fn horizontal(&mut self) -> Result<(), TooThin> {
        for r in 0..self.source.regions.len() {
            let s = &self.source.regions[r];
            let every = if s.fill_density > 0.0 { s.solid_infill_every_layers } else { 0 };
            let shells = s.ensure_vertical_shell_thickness == 0;
            if every <= 0 && !shells {
                continue;
            }
            let solid = s.fill_density == 100.0 || every == 1;
            let how = Horizontal {
                every,
                every_kind: if solid { kind::INTERNAL_SOLID } else { kind::INTERNAL_BRIDGE } as i32,
                shells: shells as i32,
                top_layers: s.top_solid_layers,
                bottom_layers: s.bottom_solid_layers,
                hollow: (s.fill_density == 0.0) as i32,
                top_thickness: s.top_solid_min_thickness,
                bottom_thickness: s.bottom_solid_min_thickness,
            };
            let slices: Vec<Surfaces> = self.layers.iter().map(|l| l.parts[r].slices.clone()).collect();
            let levels = self.levels(r)?;
            let mut all = self.fills(r);
            inside::horizontal(&mut all, &slices, &levels, &how);
            self.set_fills(r, all);
        }
        Ok(())
    }
    /// `combine_infill`
    fn combine(&mut self) -> Result<(), TooThin> {
        for r in 0..self.source.regions.len() {
            let s = &self.source.regions[r];
            let (any, most) = (s.automatic_infill_combination, s.infill_every_layers);
            if !any && most < 2 || s.fill_density == 0.0 {
                continue;
            }
            let of = |n: i32| *self.source.fixed.nozzle_diameter.at((n as usize).wrapping_sub(1));
            let less = |a: f64, b: f64| if b < a { b } else { a };
            let nozzle = less(of(s.infill_extruder), of(s.solid_infill_extruder));
            let (high, count) = if any {
                (less(s.automatic_infill_combination_max_layer_height.of(nozzle), nozzle), None)
            } else {
                (nozzle, Some(most as usize))
            };
            let levels = self.levels(r)?;
            let mut all = self.fills(r);
            inside::combine(&mut all, &levels, high, count);
            self.set_fills(r, all);
        }
        Ok(())
    }
    /// `separate_infill_above_bridges`
    fn above_bridges(&mut self) {
        let slow = |r: usize| self.source.regions[r].over_bridge_speed.value > 0.0;
        let mut all = vec![];
        let mut count = vec![];
        for l in &mut self.layers {
            let some = l.parts.iter_mut().enumerate().filter(|(r, p)| slow(*r) && !p.fill.kinds.is_empty());
            let before = all.len();
            all.extend(some.map(|(_, p)| &mut p.fill));
            count.push(all.len() - before);
        }
        if all.iter().any(|s| s.kinds.contains(&kind::BOTTOM_BRIDGE)) {
            let mut own: Vec<Surfaces> = all.iter_mut().map(|s| std::mem::take(*s)).collect();
            inside::above_bridges(&mut own, &count, scale(1.0) as f32);
            all.into_iter().zip(own).for_each(|(to, s)| *to = s);
        }
    }
    /// `bridge_over_infill`, and what adaptive and lightning infill are made from
    fn over_infill(&mut self) -> Result<(), Trouble> {
        let source = &self.source;
        let regions = &source.regions;
        let level = |k: usize| -> Result<_, TooThin> {
            let l = &self.layers[k];
            let part = |(r, p): (usize, &crate::object::Part)| -> Result<_, TooThin> {
                let s = &regions[r];
                let over = source.over_air(r, For::Solid, l.height, l.id == 0, true)?;
                let turn = match s.fill_pattern {
                    pattern::HILBERT => 0.25,
                    pattern::OCTAGRAM => 1.0 / 16.0,
                    _ => 0.0,
                };
                let how = over::How {
                    full: (s.fill_density == 100.0) as i32,
                    lightning: (s.fill_pattern == pattern::LIGHTNING) as i32,
                    turn,
                    solid_spacing: self.flow(k, r, For::Solid)?.spacing_nm(),
                    width: over.width_nm(),
                    spacing: over.spacing_nm(),
                    spacing_mm: over.spacing,
                    height: over.height,
                };
                Ok(over::Part { fill: p.inside.shape.clone(), inside: p.fill.clone(), how })
            };
            Ok(over::Level { print_z: l.z, parts: l.parts.iter().enumerate().map(part).collect::<Result<_, _>>()? })
        };
        let levels = collect(par::map(self.layers.len(), level))?;
        let bridges = over::open(&levels);
        let lit: Vec<f64> =
            regions.iter().filter(|r| r.fill_pattern == pattern::LIGHTNING).map(|r| r.fill_density).collect();
        let trees = (!lit.is_empty()).then(|| over::under_lightning(&levels, &bridges)).and_then(|areas| {
            let some = lit.iter().filter(|d| **d > 0.0);
            let (sum, n) = some.fold((0.0, 0), |(a, n), d| (a + d, n + 1));
            (n > 0).then(|| Trees::new(&areas, &self.trees_how(sum / n as f64)))
        });
        // Sparse infill below, for the bridges to lie on
        let mut below: Vec<usize> = vec![];
        let mut ends: Vec<(Islands, f64)> = vec![];
        for (k, all) in bridges.iter().enumerate() {
            for b in all {
                let s = &self.layers[k].parts[b.region].fill.islands;
                if let Some(r) = s.each().nth(b.from) {
                    ends.push((s.some(r), self.layers[k].bottom()));
                }
                if below.last().is_none_or(|l| *l != k - 1) {
                    below.push(k - 1);
                }
            }
        }
        self.trees = trees;
        self.cubes = self.cubes(&ends);
        let made = par::map(below.len(), |i| self.sparse(below[i])).into_iter().collect::<Result<Vec<_>, _>>()?;
        let mut lines = vec![Shape::default(); self.layers.len()];
        below.into_iter().zip(made).for_each(|(k, s)| lines[k] = s);
        let all = over::finish(&levels, &bridges, &lines);
        let count = self.source.regions.len();
        for (l, some) in self.layers.iter_mut().zip(all.chunks(count)) {
            l.parts.iter_mut().zip(some).for_each(|(p, s)| p.fill = s.clone());
        }
        Ok(())
    }
    /// How wide lines of infill usually are, for a region that does not say
    fn usual(&self, r: usize) -> f64 {
        let nozzles = &self.source.fixed.nozzle_diameter.0;
        let widest = nozzles.iter().copied().fold(0.0, |a, b| if a < b { b } else { a });
        let usual = (1.125 * widest as f32) as f64;
        let w = self.source.regions[r].infill_extrusion_width;
        let w = if w.percent { usual * 0.01 * w.value } else { w.value };
        if w != 0.0 {
            w
        } else {
            usual
        }
    }
    fn trees_how(&self, density: f64) -> lightning::Settings {
        let width = scale(self.usual(0)) as f32;
        // What is held up spreads at 45 degrees.
        let side = whole32(scale(self.source.set.layer_height) * tan(PI / 4.0));
        lightning::Settings {
            reach: whole32(width as f64 * 100.0 / density),
            wall: side,
            prune: side,
            straighten: side,
        }
    }
    /// `prepare_adaptive_infill_data`: cubes for adaptive infill, and those for infill that only holds up what is above. `ends`:
    /// surfaces that have to be bridges, and how high they are
    fn cubes(&self, ends: &[(Islands, f64)]) -> [Option<Cubes>; 2] {
        // `adaptive_fill_line_spacing`
        let gap = |pattern: i32| {
            let used = |r: &usize| self.layers.iter().any(|l| !l.parts[*r].fill.kinds.is_empty());
            let regions = &self.source.regions;
            let some =
                (0..regions.len()).filter(|r| regions[*r].fill_density > 0.0 && regions[*r].fill_pattern == pattern);
            let (mut density, mut width, mut n) = (0.0, 0.0, 0);
            for r in some.filter(used) {
                density += regions[r].fill_density;
                width += self.usual(r);
                n += 1;
            }
            (n > 0).then(|| width / n as f64 / ((density / n as f64 / 100.0) * (1.0f32 / 3.0) as f64))
        };
        let gaps = [gap(pattern::ADAPTIVE), gap(pattern::SUPPORT_CUBIC)];
        if gaps.iter().all(Option::is_none) {
            return [None, None];
        }
        let (mut corners, mut faces): (Vec<Corner>, Vec<Face>) = (vec![], vec![]);
        for b in self.source.bodies.iter().filter(|b| b.kind == Kind::Part) {
            let from = corners.len() as i32;
            corners.extend(b.mesh.corners.iter().map(|c| put(&b.own, *c)));
            let turned = left_handed(&b.own);
            faces.extend(b.mesh.faces.iter().map(|f| {
                let f = f.map(|i| i + from);
                if turned {
                    [f[1], f[0], f[2]]
                } else {
                    f
                }
            }));
        }
        let place = after(&TURN, &self.source.place);
        corners.iter_mut().for_each(|c| *c = put(&place, *c));
        if left_handed(&place) {
            faces.iter_mut().for_each(|f| f.swap(0, 1));
        }
        let mesh = Mesh { corners: &corners, faces: &faces, colors: &[] };
        let more: Vec<V3> = par::map(ends.len(), |i| triangles(&ends[i].0, ends[i].1)).concat();
        let more: Vec<V3> = more.into_iter().map(|p| TURN.map(|r| dot(r, p))).collect();
        let back = std::array::from_fn(|r| std::array::from_fn(|k| TURN[k][r]));
        let up = TURN.map(|r| r[2]);
        let make = |gap: f64, up: Option<V3>| Cubes::new(&mesh, &more, gap, up, &back);
        [gaps[0].map(|g| make(g, None)), gaps[1].map(|g| make(g, Some(up)))]
    }
}
