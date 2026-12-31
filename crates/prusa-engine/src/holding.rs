//! What holds an object up, and what is known of its lines over air: supports, edges that curl up, and walls in pieces that each
//! hang over by as much

use std::sync::Mutex;

use crate::clipper::{Fill, Pt};
use crate::config::Share;
use crate::hang::{self, Curl, Under};
use crate::inside::Surfaces;
use crate::object::{For, Kind, Layer, Object, Part, Source, Trouble};
use crate::par;
use crate::plastic::{role, Flow, Path, Plastic, TooThin};
use crate::rows::scale;
use crate::slices::{self, Mode};
use crate::support_lines::{self, Parts, Printed};
use crate::supports::{self, empty, join, Level, Supports};
use crate::surfaces::{kind, with};
use crate::tree_space;
use crate::trees;
use crate::walls::Shape;

const EPSILON: f64 = 0.0001;
const PI: f64 = std::f64::consts::PI;
const SNUG: i32 = 1;
const TREE: i32 = 2;
pub const ORGANIC: i32 = 3;

fn less(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
fn more(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}
/// Points of lines that follow each other, as one
fn joined(paths: &[Path]) -> Vec<Pt> {
    let mut out = vec![];
    for (i, p) in paths.iter().enumerate() {
        out.extend(&p.points[(i > 0) as usize..]);
    }
    out
}
impl Plastic {
    /// `as_polylines`
    pub fn as_lines(&self, to: &mut Shape) {
        match self {
            Plastic::Path(p, _) if p.points.is_empty() => {}
            Plastic::Path(p, _) => to.push(&p.points),
            Plastic::Row(p) | Plastic::Loop(p, _) if p.is_empty() => {}
            Plastic::Row(p) | Plastic::Loop(p, _) => to.push(&joined(p)),
            Plastic::All(all, _) => all.iter().for_each(|p| p.as_lines(to)),
        }
    }
    fn loops<'a>(&'a self, f: &mut dyn FnMut(&'a [Path])) {
        match self {
            Plastic::All(all, _) => all.iter().for_each(|p| {
                if let Plastic::Loop(l, _) = p {
                    f(l);
                }
            }),
            Plastic::Loop(l, _) => f(l),
            _ => {}
        }
    }
    /// `flatten`, one by one
    pub fn single<'a>(&'a self, f: &mut dyn FnMut(&'a Plastic)) {
        match self {
            Plastic::All(all, _) => all.iter().for_each(|p| p.single(f)),
            p => f(p),
        }
    }
}
const OVERHANG: u16 = role::PERIMETER | role::BRIDGE;
const BRIDGE_INFILL: u16 = role::INFILL | role::SOLID | role::BRIDGE | role::EXTERNAL;

/// Whether any lines of a layer are bridges
fn bridges(l: &Layer) -> bool {
    l.parts.iter().any(|p| {
        let mut some = false;
        for w in &p.walls {
            w.loops(&mut |l| {
                // Only the first path over air counts.
                if let Some(p) = l.iter().find(|p| p.how.role == OVERHANG && !p.points.is_empty()) {
                    let closed = p.points[0] == p.points[p.points.len() - 1];
                    some |= p.points.len() >= if closed { 3 } else { 2 };
                }
            });
        }
        let lines = |f: &Plastic| matches!(f, Plastic::All(all, _) if all.iter().any(|p| p.role() == BRIDGE_INFILL));
        some || p.fill.kinds.contains(&kind::BOTTOM_BRIDGE) && p.fills.iter().any(lines)
    })
}

/// `SupportParameters`
struct How {
    first: Flow,
    base: Flow,
    dense: Flow,
    bottom: Flow,
    raft: Flow,
    least_height: f64,
    gap_xy: f64,
    merges: bool,
    /// With dissolving dense layers on a base that does not dissolve, some of the base's material below them
    of_base: bool,
}
impl Source<'_> {
    /// `support_material_flow` and the like. `dense`: for layers that touch the object, `width`: or else what all lines have
    fn support_flow(&self, dense: bool, width: Share, height: f64) -> Result<Flow, TooThin> {
        let o = &self.set;
        let nozzles = &self.fixed.nozzle_diameter;
        let n = if dense { o.support_material_interface_extruder } else { o.support_material_extruder };
        let nozzle = match n {
            1.. => *nozzles.at(n as usize - 1) as f32,
            _ => nozzles.0.iter().map(|v| *v as f32).fold(f32::MAX, |a, b| if b < a { b } else { a }),
        };
        let width = if width.value > 0.0 { width } else { o.extrusion_width };
        let height = height as f32;
        let wide = if !width.percent && width.value == 0.0 { nozzle } else { width.of(height as f64) as f32 };
        Flow::new(wide, height, nozzle)
    }
    /// What lines of supports are like, or of the layers of them that touch the object
    pub fn line_of_supports(&self, dense: bool) -> Result<Flow, TooThin> {
        self.support_flow(dense, self.set.support_material_extrusion_width, self.set.layer_height)
    }
    pub fn support_width(&self) -> Result<Flow, TooThin> {
        self.support_flow(false, self.set.support_material_extrusion_width, self.set.layer_height)
    }
    /// How wide the outer walls are, the widest of all regions
    fn widest(&self, height: f64) -> Result<f64, TooThin> {
        let mut out = 0.0;
        for r in 0..self.regions.len() {
            out = more(out, self.flow(r, For::Outer, height, false)?.width as f64);
        }
        Ok(out)
    }
    pub fn branches(&self) -> bool {
        self.set.has_support() && matches!(self.set.support_material_style, TREE | ORGANIC)
    }
}
impl Object<'_> {
    /// Supports, if the object needs any. `spacing`: how far apart the first lines are, which all others follow, or 0 as long as
    /// there are none. `touches`: whether an object before it has no gap below overhangs
    pub fn hold(&mut self, spacing: &Mutex<f64>, touches: bool) -> Result<(), Trouble> {
        let o = &self.source.set;
        if !(o.has_support() && self.layers.len() > 1 || o.raft_layers > 0) {
            return Ok(());
        }
        let how = self.how()?;
        let trees = self.source.branches();
        let set = self.lines_how(&how, trees);
        let parts = if trees { self.trees(&how, &set, spacing, touches)? } else { self.grid(&how)? };
        let Some((mut parts, dense)) = parts else { return Ok(()) };
        if dense {
            parts.make_dense(&set);
        }
        parts.make_raft(&set, &self.layers[0].shape);
        self.supports = parts.print(&set, spacing)?;
        Ok(())
    }
    fn how(&self) -> Result<How, TooThin> {
        let (s, h) = (&self.source, &self.source.heights);
        let (f, o) = (&s.fixed, &s.set);
        let width = o.support_material_extrusion_width;
        let first = f.first_layer_extrusion_width;
        let raft = s.support_flow(true, width, h.height)?;
        let base = s.support_flow(false, width, h.height)?;
        let dense = if o.support_material_interface_layers == 0 { base } else { raft };
        let mut ratio = 0.0;
        for r in &s.regions {
            ratio += r.bridge_flow_ratio;
        }
        ratio /= s.regions.len() as f64;
        let mut least_height = 10000.0;
        for v in f.min_layer_height.0.iter().chain(self.layers.iter().map(|l| &l.height)) {
            least_height = less(least_height, more(0.01, *v));
        }
        let dissolves = |n: i32| *f.filament_soluble.at((n as usize).wrapping_sub(1));
        let (a, b) = (o.support_material_extruder, o.support_material_interface_extruder);
        // The original compares numbers from 0 with numbers from 1 there.
        let alone = || matches!(&s.nozzles[..], [n] if *n == a.max(b) as usize);
        Ok(How {
            first: s.support_flow(false, if first.value > 0.0 { first } else { width }, h.first_print)?,
            base,
            dense,
            bottom: if h.soluble || !o.thick_bridges {
                dense.with_volume((dense.volume()? * ratio) as f32)?
            } else {
                Flow::round((ratio * dense.nozzle as f64) as f32, dense.nozzle)
            },
            raft,
            least_height,
            gap_xy: o.support_material_xy_spacing.of(s.widest(h.height)?),
            merges: a == b || (a == 0 || b == 0) && alone(),
            of_base: h.soluble && b > 0 && dissolves(b) && (a == 0 || !dissolves(a)),
        })
    }
    fn lines_how(&self, p: &How, trees: bool) -> support_lines::Settings {
        let (s, h) = (&self.source, &self.source.heights);
        let o = &s.set;
        let tops = o.support_material_interface_layers.max(0);
        let bottoms = o.support_material_bottom_interface_layers;
        let bottoms = if bottoms < 0 { tops } else { bottoms };
        let of_base = |n: i32| if p.of_base { (n / 2).min(2) } else { 0 };
        let density = |f: &Flow, gap: f64| less(1.0, f.spacing as f64 / (gap + f.spacing as f64));
        let base = density(&p.base, o.support_material_spacing);
        let gap = o.support_material_interface_spacing;
        let dense = if o.support_material_interface_layers == 0 { base } else { density(&p.dense, gap) };
        let raft = density(&p.raft, gap);
        let sheath = trees || o.support_material_with_sheath;
        // Straight lines, those that hold something up, honeycombs and rings
        let pattern = |full: bool| if full { 0 } else { 1 };
        let rad = |v: f64| PI as f32 * v as f32 / 180.0;
        let (own, across) = (rad(o.support_material_angle), rad(o.support_material_angle + 90.0));
        let quarter = (0.5 * PI) as f32;
        let (base_raft, dense_raft) = (h.base_raft, h.interface_raft);
        let [first, below, above] = match (base_raft, dense_raft) {
            (2.., n) => [across, own, if n & 1 == 0 { across + quarter } else { across }],
            (1, _) | (_, 2..) => [own, 0.0, (across as f64 + 0.5 * PI) as f32],
            (_, 1) => [quarter, 0.0, quarter],
            _ => [0.0; 3],
        };
        let brim = s.brim;
        support_lines::Settings {
            first: p.first,
            base: p.base,
            dense: p.dense,
            bottom: p.bottom,
            raft: p.raft,
            gap_xy: p.gap_xy,
            dense_density: dense,
            raft_density: raft,
            base_density: base,
            first_density: o.raft_first_layer_density,
            double_from: {
                let d = scale(o.support_tree_branch_diameter_double_wall);
                0.25 * (d * d) * PI
            },
            first_height: h.first_print,
            raft_base_height: h.base_raft_height,
            raft_dense_height: h.interface_raft_height,
            raft_dense_top: h.raft_interface_top,
            raft_contact_top: h.raft_contact_top,
            expansion: o.raft_first_layer_expansion,
            brim_width: o.brim_width,
            brim_apart: o.brim_separation,
            brim: if brim { o.brim_type } else { 0 },
            base_angle: own,
            dense_angle: across,
            raft_first_angle: first,
            raft_base_angle: below,
            raft_dense_angle: above,
            tops: (tops - 1).max(0),
            bottoms: (bottoms - 1).max(0),
            tops_of_base: of_base(tops),
            bottoms_of_base: of_base(bottoms),
            raft_base: base_raft as i32,
            raft_dense: dense_raft as i32,
            base_pattern: if o.support_material_pattern == 2 {
                2
            } else {
                pattern(base > 0.95 || o.support_material_with_sheath)
            },
            raft_pattern: pattern(raft > 0.95),
            contact_pattern: match o.support_material_interface_pattern {
                2 => 3,
                0 if h.soluble => 3,
                _ => pattern(dense > 0.95),
            },
            style: match o.support_material_style {
                ORGANIC => 2,
                TREE => 3,
                s => s.min(SNUG),
            },
            any_top: (o.support_material_interface_layers != 0) as i32,
            any_bottom: (o.support_material_bottom_interface_layers != 0) as i32,
            merges: p.merges as i32,
            sheath: sheath as i32,
            clockwise: s.fixed.prefer_clockwise_movements as i32,
            crossed: (o.support_material_pattern == 1) as i32,
            loops: o.support_material_interface_contact_loops as i32,
        }
    }
    /// `slice_support_volumes`: what the user put there to have supports, or to have none
    fn put_there(&self, kind: Kind, zs: &[f32]) -> Vec<Shape> {
        let mut out: Vec<Shape> = vec![];
        let mut twice = vec![false; zs.len()];
        for b in self.source.bodies.iter().filter(|b| b.kind == kind) {
            let how = slices::Settings {
                place: b.place,
                mode: Mode::Regular,
                mode_below: Mode::Regular,
                below: 0,
                closing: 0.0,
                extra: 0.0,
                resolution: 0.0,
            };
            let all = self.source.slice(b, zs, &how);
            if out.is_empty() {
                out = all.iter().map(|l| l.islands.shape.clone()).collect();
                continue;
            }
            for (k, l) in all.iter().enumerate().filter(|(_, l)| !l.islands.is_empty()) {
                twice[k] |= !empty(&out[k]);
                join(&mut out[k], &l.islands.shape);
            }
        }
        if twice.contains(&true) {
            par::change(&mut out, |k, s| {
                if twice[k] {
                    *s = with(|t| t.fill(s, Fill::NonZero));
                }
            });
        }
        out
    }
    /// The same with what is painted
    fn asked(&self, kind: Kind, zs: &[f32]) -> Vec<Shape> {
        let mut out = self.put_there(kind, zs);
        for b in &self.source.held {
            let mesh = &b.faces[(kind == Kind::Blocker) as usize];
            if mesh.faces.is_empty() {
                continue;
            }
            let [_, more] = slices::slabs(mesh, zs, &b.place, false, true);
            if out.is_empty() {
                out = more;
            } else {
                out.iter_mut().zip(more).for_each(|(to, s)| join(to, &s));
            }
        }
        out
    }
    /// What is known of the object where it needs supports. `thick`: whether bridges are
    fn known(&self, thick: bool) -> Result<Vec<Level>, TooThin> {
        let s = &self.source;
        let zs: Vec<f32> = self.layers.iter().map(|l| l.slice_z as f32).collect();
        let (enforced, blocked) = (self.asked(Kind::Enforcer, &zs), self.asked(Kind::Blocker, &zs));
        let nozzle = |n: i32| *s.fixed.nozzle_diameter.at((n as usize).wrapping_sub(1));
        let region = |k: usize, (i, p): (usize, &Part)| -> Result<supports::Region, TooThin> {
            let r = &s.regions[i];
            let under: Surfaces = p.fill.some(|k, _| k == kind::BOTTOM_BRIDGE);
            let mut out = supports::Region {
                slices: p.slices.islands.shape.clone(),
                tops: p.slices.of(&[kind::TOP]),
                directed: under.more.iter().map(|m| (m.bridge_angle >= 0.0) as u8).collect(),
                bridges: under.islands,
                width: self.flow(k, i, For::Outer)?.width_nm(),
                ..Default::default()
            };
            if thick {
                let nozzles =
                    nozzle(r.perimeter_extruder) + nozzle(r.infill_extruder) + nozzle(r.solid_infill_extruder);
                out.thick = nozzles / 3.0 * r.bridge_flow_ratio.sqrt();
                out.overhangs = r.overhangs;
                for w in &p.walls {
                    w.loops(&mut |l| {
                        for p in l.iter().filter(|p| p.how.role == OVERHANG && p.points.len() >= 2) {
                            out.walls.push(&p.points);
                            out.wall_width.push(p.how.width);
                        }
                    });
                }
            }
            if s.set.dont_support_bridges {
                let l = &self.layers[k];
                let bridge = s.over_air(i, For::Inner, l.height, l.id == 0, false)?;
                p.walls.iter().for_each(|w| w.as_lines(&mut out.all_walls));
                out.nozzle = 0.5 * scale(nozzle(r.perimeter_extruder)) as f32;
                let wide = bridge.width_nm().max(bridge.spacing_nm());
                out.bridge_width = (0.5 * wide as f64) as f32 + scale(0.001) as f32;
            }
            Ok(out)
        };
        let level = |k: usize| {
            let l = &self.layers[k];
            Ok(Level {
                z: l.z,
                height: l.height,
                bridging: thick && bridges(l),
                slices: l.shape.clone(),
                enforced: enforced.get(k).cloned().unwrap_or_default(),
                blocked: blocked.get(k).cloned().unwrap_or_default(),
                regions: l.parts.iter().enumerate().map(|p| region(k, p)).collect::<Result<_, _>>()?,
                ..Default::default()
            })
        };
        par::map(self.layers.len(), level).into_iter().collect()
    }
    /// `PrintObjectSupportMaterial::generate`
    fn grid(&self, p: &How) -> Result<Option<(Parts, bool)>, TooThin> {
        let (o, h) = (&self.source.set, &self.source.heights);
        let some = o.has_support();
        let set = supports::Settings {
            spacing: o.support_material_spacing + p.base.spacing as f64,
            angle: PI * o.support_material_angle / 180.0,
            closing: o.support_material_closing_radius,
            raft_expansion: o.raft_expansion,
            layer_height: h.height,
            most_height: h.most_support,
            least_height: p.least_height,
            first_height: h.first_print,
            contact_height: h.contact_raft_height,
            raft_interface_top: h.raft_interface_top,
            raft_contact_top: h.raft_contact_top,
            object_bottom: h.from,
            gap_below: h.gap_above,
            gap_above: h.gap_below,
            gap_xy: p.gap_xy,
            bottom_height: p.bottom.height as f64,
            line_width: p.base.width,
            line_spacing: p.base.spacing,
            threshold: o.support_material_threshold,
            enforce_layers: o.support_material_enforce_layers,
            raft_layers: h.rafts() as i32,
            grid: (o.support_material_style == 0) as i32,
            some: some as i32,
            auto: (o.support_material && o.support_material_auto) as i32,
            plate_only: (some && o.support_material_buildplate_only) as i32,
            soluble: h.soluble as i32,
            thick_bridges: o.thick_bridges as i32,
            skip_bridges: o.dont_support_bridges as i32,
            together: (h.soluble && o.support_material_synchronize_layers) as i32,
        };
        let levels = self.known(o.thick_bridges && !h.soluble)?;
        let mut parts = Parts::default();
        for (to, all) in (0..).zip(Supports::new(&set, &levels).make()) {
            for l in all {
                let k = parts.add(l);
                parts.list(to).push(k);
            }
        }
        Ok((!parts.tops.is_empty()).then_some((parts, true)))
    }
    /// `fff_tree_support_generate`
    fn trees(
        &self,
        p: &How,
        lines: &support_lines::Settings,
        spacing: &Mutex<f64>,
        touches: bool,
    ) -> Result<Option<(Parts, bool)>, TooThin> {
        let (s, o, h) = (&self.source, &self.source.set, &self.source.heights);
        let wall = s.widest(o.layer_height)?;
        let width = o.support_material_extrusion_width;
        let set = tree_space::Settings {
            layer_height: o.layer_height,
            resolution: s.fixed.gcode_resolution,
            min_feature: o.min_feature_size.value,
            wall,
            gap_xy: o.support_material_xy_spacing.of(wall),
            gap_above: h.gap_above,
            gap_below: h.gap_below,
            dense_spacing: o.support_material_interface_spacing,
            distance: o.support_tree_branch_distance,
            angle: o.support_tree_angle,
            angle_slow: o.support_tree_angle_slow,
            diameter: o.support_tree_branch_diameter,
            diameter_angle: o.support_tree_branch_diameter_angle,
            tip: o.support_tree_tip_diameter,
            rate: o.support_tree_top_rate,
            object_bottom: h.from,
            first_layer: h.first_object,
            print_layer: h.height,
            most_height: h.most_support,
            first_height: h.first_print,
            raft_base_height: h.base_raft_height,
            raft_dense_height: h.interface_raft_height,
            raft_contact_top: h.raft_contact_top,
            raft_expansion: o.raft_expansion,
            line: s.support_flow(false, width, o.layer_height)?.width_nm(),
            dense_line: s.support_flow(true, width, o.layer_height)?.width_nm(),
            threshold: o.support_material_threshold,
            enforce_layers: o.support_material_enforce_layers,
            automatic: (o.support_material && o.support_material_auto) as i32,
            skip_bridges: o.dont_support_bridges as i32,
            tops: o.support_material_interface_layers,
            bottoms: o.support_material_bottom_interface_layers,
            plate_only: o.support_material_buildplate_only as i32,
            touches: (touches || o.support_material_contact_distance < EPSILON) as i32,
            soluble: h.soluble as i32,
            raft_base: h.base_raft as i32,
            raft_dense: h.interface_raft as i32,
            dense_pattern: (lines.dense_density <= 0.95) as i32,
            organic: (o.support_material_style == ORGANIC) as i32,
        };
        let _ = p;
        let zs: Vec<f32> = self.layers.iter().map(|l| l.slice_z as f32).collect();
        let levels = self.known(false)?;
        Ok(trees::make(&tree_space::Set::new(set), lines, &levels, self.put_there(Kind::Blocker, &zs), spacing))
    }

    /// `estimate_curled_extrusions` and `calculate_overhanging_perimeters`. `some`: which regions need to know how far their
    /// walls hang over. `curl`: whether it matters what curls up
    pub fn hang(&mut self, curl: bool, some: &[bool]) -> Result<(), Trouble> {
        if curl {
            let width = self.source.support_width()?.width;
            let support = |l: &Printed| {
                let mut walls = vec![];
                l.lines.iter().for_each(|p| {
                    p.single(&mut |p| {
                        let mut line = Shape::default();
                        p.as_lines(&mut line);
                        walls.push((width, line.points));
                    })
                });
                hang::Layer { height: l.height as f32, shape: Shape::default(), walls }
            };
            let layers: Vec<hang::Layer> = self.supports.iter().map(support).collect();
            self.support_curls = hang::curls(&layers, true);
            let layer = |k: usize| -> Result<hang::Layer, TooThin> {
                let l = &self.layers[k];
                let mut walls = vec![];
                for (r, p) in l.parts.iter().enumerate() {
                    let outer = self.flow(k, r, For::Outer)?.width;
                    let inner = self.flow(k, r, For::Inner)?.width;
                    for w in &p.walls {
                        w.single(&mut |w| {
                            let what = w.role();
                            if what & role::PERIMETER != 0 && what & role::EXTERNAL != 0 {
                                // Those over air count as inner ones there.
                                let plain = what == role::PERIMETER | role::EXTERNAL;
                                let points = w.paths().iter().flat_map(|p| &p.points).copied().collect();
                                walls.push((if plain { outer } else { inner }, points));
                            }
                        });
                    }
                }
                Ok(hang::Layer { height: l.height as f32, shape: l.shape.shape.clone(), walls })
            };
            let layers = (0..self.layers.len()).map(layer).collect::<Result<Vec<_>, _>>()?;
            for (l, c) in self.layers.iter_mut().zip(hang::curls(&layers, false)) {
                l.curls = c;
            }
        }
        let made = par::map(self.layers.len(), |k| {
            let l = &self.layers[k];
            // Nothing hangs over in the first layer.
            let any = l.id > 0 && l.parts.iter().zip(some).any(|(p, some)| *some && !p.walls.is_empty());
            let none = Shape::default();
            let below = k.checked_sub(1).map_or(&none, |k| &self.layers[k].shape.shape);
            let under = any.then(|| Under::new(below, &l.curls));
            let part = |(p, some): (&Part, &bool)| {
                let all: Vec<_> = p.walls.iter().map(crate::print::Part::of).collect();
                match &under {
                    Some(u) if *some => u.split_all(all),
                    _ => all,
                }
            };
            l.parts.iter().zip(some).map(part).collect::<Vec<_>>()
        });
        for (l, walls) in self.layers.iter_mut().zip(made) {
            l.parts.iter_mut().zip(walls).for_each(|(p, w)| p.hung = w);
        }
        Ok(())
    }
}
/// Edges that curl up, as they are asked for elsewhere
pub fn places(c: &[Curl]) -> Vec<(Pt, Pt)> {
    c.iter().map(|c| (c.line[0], c.line[1])).collect()
}
