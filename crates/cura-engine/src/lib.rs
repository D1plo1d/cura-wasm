//! CuraEngine in Rust: models and settings in, G-code out.

mod adhesion;
pub mod arachne;
pub mod areas;
mod bag;
pub mod beading;
mod bridge;
pub mod cfg;
pub mod clipper;
mod comb;
mod config;
mod connect;
mod cross;
pub mod dump;
pub mod gcode;
pub mod geo;
mod gradual;
pub mod infill;
mod layer_plan;
mod lightning;
pub mod mesh;
mod order;
mod outlines;
mod rand;
pub mod slicer;
pub mod stl;
mod support;
pub mod time;
mod tips;
mod tree;
mod volumes;
pub mod wagyu;
pub mod walls;
mod writer;

use areas::{Belt, Heights, Layer};
use cfg::Cfg;
use gcode::{Output, Writer};
use geo::*;
use mesh::{apply, compose, Mesh, Model, Transform};
use rayon::prelude::*;
use serde_json::{Map, Value as Json};

/// A model and where it stands: millimetres from the middle of the bed. On a belt printer the
/// second axis runs along the belt, from the front to where the layers grow.
pub struct Placed<'a> {
    pub model: &'a Model,
    pub place: Transform,
    pub name: String,
}

/// Tells how far along the work is, from 0 to 1. Returning false stops it.
pub type Progress<'a> = &'a (dyn Fn(f32, &str) -> bool + Sync);

struct Timer(std::time::Instant);

fn now() -> Option<Timer> {
    // The browser's clock cannot be asked this way.
    (!cfg!(target_arch = "wasm32") && std::env::var_os("CURA_TIMES").is_some())
        .then(|| Timer(std::time::Instant::now()))
}

fn lap(t: &mut Option<Timer>, what: &str) {
    if let Some(t) = t {
        eprintln!("{what:>10} {:7.1} ms", t.0.elapsed().as_secs_f64() * 1000.0);
        t.0 = std::time::Instant::now();
    }
}

pub fn slice(models: &[Placed], settings: &Map<String, Json>, progress: Progress) -> Result<Output, String> {
    let mut timer = now();
    let mut c = Cfg::new(settings);
    let mut warnings = vec![];
    if c.layer_height < 10 || c.layer_height_0 < 10 {
        return Err("The layer height is too small.".into());
    }
    if c.wall_line_width_0 < 50 || c.infill_line_width < 50 {
        return Err("The line width is too small.".into());
    }
    tidy(&mut c, &mut warnings);
    let stop = || Err("Stopped.".to_string());

    // Where the models are, turned for a belt if there is one
    let angle = c.belt.map(f64::to_radians);
    let turn = angle.map(Belt::turn);
    let mut meshes: Vec<Mesh> = models
        .par_iter()
        .map(|m| {
            let mut t = m.place;
            // Turned and scaled first, then moved by whole microns, as CuraEngine does.
            let mut by = [t[9], t[10], t[11]].map(|c| near(c * 1000.0));
            if let Some(r) = &turn {
                t = compose(&t, r);
                by = [0; 3];
            } else {
                t[9..].fill(0.0);
                if !c.machine_center_is_zero {
                    by[0] += c.machine_width / 2;
                    by[1] += c.machine_depth / 2;
                }
            }
            let corners = m.model.corners.iter().map(|p| apply(&t, p.map(|c| c as f64)));
            // A mirrored model has its triangles inside out.
            let d = |a: usize, b: usize| t[a] * t[b];
            let det = t[0] * (d(4, 8) - d(5, 7)) - t[1] * (d(3, 8) - d(5, 6)) + t[2] * (d(3, 7) - d(4, 6));
            let mut mesh = if det < 0.0 {
                let all: Vec<[f64; 3]> = corners.collect();
                Mesh::new(all.chunks_exact(3).flat_map(|c| [c[0], c[2], c[1]]))
            } else {
                Mesh::new(corners)
            };
            mesh.shift(by[0], by[1], by[2]);
            mesh
        })
        .filter(|m| !m.f.is_empty())
        .collect();
    if meshes.is_empty() {
        return Err("There is nothing to slice.".into());
    }
    let shrink = [c.material_shrinkage_percentage_xy, c.material_shrinkage_percentage_z];
    if shrink.iter().all(|s| *s > 0.5) && shrink.iter().any(|s| *s != 1.0) {
        let edge = |f: fn(&Mesh) -> [i32; 2], g: fn(i32, i32) -> i32| {
            meshes.iter().map(f).reduce(|a, b| [g(a[0], b[0]), g(a[1], b[1])]).unwrap().map(|c| c as C)
        };
        let (a, b) = (edge(|m| [m.min.x, m.min.y], i32::min), edge(|m| [m.max.x, m.max.y], i32::max));
        meshes.iter_mut().for_each(|m| m.scale(shrink[0], shrink[1], (a[0] + b[0]) / 2, (a[1] + b[1]) / 2));
    }
    let low = meshes.iter().map(|m| m.min.z).min().unwrap();
    // On a bed, height zero is the bed. On a belt the first layer is wherever the model begins.
    let base = if angle.is_some() { low as C } else { 0 };
    let belt = angle.map(|angle| Belt { angle, start: base, flip_x: c.machine_belt_flip_x });
    lap(&mut timer, "load");
    if !progress(0.02, "Slicing") {
        return stop();
    }

    let first = if belt.is_some() { c.layer_height } else { c.layer_height_0 };
    let tolerance = match c.slicing_tolerance.as_str() {
        "exclusive" => slicer::Tolerance::Exclusive,
        "inclusive" => slicer::Tolerance::Inclusive,
        _ => slicer::Tolerance::Middle,
    };
    let count = |m: &Mesh| slicer::layer_count(m.max.z as C - base, first, c.layer_height, tolerance);
    let mut heights = Heights { first, step: c.layer_height, each: vec![] };
    let mut n = meshes.iter().map(count).max().unwrap();
    if c.adaptive_layer_height_enabled && belt.is_none() {
        heights.each = outlines::adaptive(&meshes, &c, tolerance);
        n = heights.each.len();
    }
    let n = n;
    if n == 0 {
        return Err("The model lies below the bed.".into());
    }
    if n > 100_000 {
        return Err("There are too many layers.".into());
    }
    let cutting = slicer::Settings {
        first,
        step: c.layer_height,
        at: (!heights.each.is_empty()).then(|| heights.each.iter().map(|l| l.0).collect()),
        tolerance,
        simplify: c.simplify_plain(),
        min_length: c.minimum_polygon_circumference,
        stitch: !c.has_surfaces(),
        stitch_more: c.meshfix_extensive_stitching,
        keep_open: c.meshfix_keep_open_polygons,
        xy_offset: c.xy_offset,
        xy_offset_0: if belt.is_some() { c.xy_offset } else { c.xy_offset_layer_0 },
        hole_offset: c.hole_xy_offset,
        hole_offset_max_diameter: c.hole_xy_offset_max_diameter,
    };
    type Cut = (Vec<Vec<Shape>>, Vec<Vec<Vec<Poly>>>);
    let (mut outlines, mut open): Cut = meshes.iter().map(|m| slicer::slice(m, n, base, &cutting)).unzip();
    outlines.iter().flat_map(|o| o.iter().enumerate()).for_each(|(i, s)| dump::shape("slice", i, s));
    if let Some(b) = &belt {
        // What reaches through the belt cannot be printed.
        for o in &mut outlines {
            o.par_iter_mut().enumerate().for_each(|(i, s)| {
                let f = b.floor(heights.top(i) - heights.thickness(i) / 2, areas::REACH);
                if s.bounds().hit(&f.bounds()) {
                    *s = s.difference(&f);
                }
            });
        }
    }
    if c.mold_enabled {
        outlines::mold(&mut outlines, &mut open, &c);
        // The box around a model grows with it, but only here.
        for m in &mut meshes {
            let w = c.mold_width as i32;
            (m.min.x, m.min.y, m.max.x, m.max.y) = (m.min.x - w, m.min.y - w, m.max.x + w, m.max.y + w);
        }
    }
    if c.conical_overhang_enabled {
        outlines.par_iter_mut().for_each(|o| outlines::conical(o, &c));
    }
    outlines::share(&mut outlines, &meshes, &c);
    let centers: Vec<(Pt, Box2)> = meshes
        .iter()
        .map(|m| {
            let (a, b) = (pt(m.min.x as C, m.min.y as C), pt(m.max.x as C, m.max.y as C));
            (pt((a.x as C + b.x as C) / 2, (a.y as C + b.y as C) / 2), Box2::of([&a, &b]))
        })
        .collect();
    drop(meshes);
    lap(&mut timer, "slice");
    if !progress(0.08, "Walls") {
        return stop();
    }

    let done = std::sync::atomic::AtomicUsize::new(0);
    let total = n * outlines.len();
    let step = |from: f32, to: f32, what: &str, all: usize| {
        let k = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if k.is_multiple_of(8) {
            progress(from + (to - from) * k as f32 / all as f32, what);
        }
    };
    let mut layers: Vec<Vec<Layer>> = outlines
        .iter()
        .zip(&open)
        .map(|(o, open)| {
            o.par_iter()
                .zip(open)
                .enumerate()
                .map(|(i, (s, open))| {
                    let l = areas::walls_of(s, open, i, &c);
                    step(0.08, 0.45, "Walls", total);
                    l
                })
                .collect()
        })
        .collect();
    drop((outlines, open));
    lap(&mut timer, "walls");
    if !progress(0.45, "Skin and infill") {
        return stop();
    }
    for l in layers.iter_mut().filter(|_| c.magic_mesh_surface_mode != "surface") {
        areas::skins(l, &c);
    }
    let mut n = n;
    if c.remove_empty_first_layers && !c.support_enable && belt.is_none() {
        // Slivers too thin to print would leave the rest hanging in the air.
        let empty = (0..n).take_while(|&i| layers.iter().all(|m| m[i].is_empty())).count();
        layers.iter_mut().for_each(|m| drop(m.drain(..empty)));
        n -= empty;
        if n == 0 {
            return Err("There is nothing thick enough to print.".into());
        }
        if empty > 0 {
            // With a raft the original takes off the height of the raft too, and would print the model inside of it.
            // That is the one thing not done as it does: see docs/cura-quirks.md.
            let (gone, thick) = (heights.top(empty - 1), heights.thickness(0));
            heights.each = (empty..empty + n).map(|i| (heights.top(i) - gone, heights.thickness(i))).collect();
            heights.each[0].1 = thick;
        }
    }
    if c.magic_fuzzy_skin_enabled {
        let mut r = rand::Rand::new(1);
        layers.iter_mut().for_each(|l| areas::fuzz(l, &c, &mut r));
    }
    lap(&mut timer, "skin");
    if !progress(0.6, "Support") {
        return stop();
    }
    let all: Vec<Shape> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut s = Shape::new();
            for m in &layers {
                s.push_all(&m[i].outlines());
                if c.has_surfaces() {
                    s = s.union(&offset_lines(&m[i].open, 100, MITER));
                }
            }
            s
        })
        .collect();
    let boxes: Vec<Box2> = centers.iter().map(|m| m.1).collect();
    let mut support = support::support(&layers, &all, &boxes, &heights, &c, belt);
    support::base(&mut support, &all, &c);
    let around = if belt.is_none() { adhesion::generate(&layers, &all, &mut support, &c) } else { Default::default() };
    layers.iter_mut().for_each(|l| areas::infills(l, &c));
    support::finish(&mut support, &c);
    lap(&mut timer, "support");
    if !progress(0.65, "Paths") {
        return stop();
    }

    let whole = centers.iter().fold(Box2::default(), |mut b, m| {
        b.join(&m.1);
        b
    });
    let middles: Vec<Pt> = centers.iter().map(|m| m.0).collect();
    let mut scene = writer::Scene {
        c: &c,
        layers: &layers,
        outlines: &all,
        support: &support,
        around: &around,
        heights,
        belt,
        middles: &middles,
        middle: whole.middle(),
        made: writer::Made::new(&c, &layers, &support, &centers),
    };
    scene.prepare();
    lap(&mut timer, "bridges");
    let raft = scene.raft();
    let count = scene.layer_count() as C;
    // Between a raft and the model there is only support.
    let fillers = writer::Raft::of(&c).filter(|_| support.iter().any(|s| !s.is_empty())).map_or(0, |r| r.filler);
    done.store(0, std::sync::atomic::Ordering::Relaxed);
    let mut plans: Vec<layer_plan::LayerPlan> = raft;
    plans.par_extend((-fillers..count).into_par_iter().map(|i| {
        let l = scene.layer(i);
        step(0.65, 0.95, "Paths", n);
        l
    }));
    let ends: Vec<Pt> = std::iter::once(pt(0, 0)).chain(plans.iter().map(|p| p.at())).collect();
    let mut plans: Vec<gcode::Planned> =
        plans.into_par_iter().zip(&ends[..ends.len() - 1]).map(|(p, &from)| gcode::Planned::new(p, from)).collect();
    let starts: Vec<gcode::Next> = plans.iter().skip(1).map(|p| p.begins()).collect();
    plans.par_iter_mut().zip(&starts).for_each(|(p, next)| p.join(next));
    gcode::heat(&c, &mut plans);
    lap(&mut timer, "paths");
    if !progress(0.95, "G-code") {
        return stop();
    }
    let mut w = Writer::new(&c, belt);
    w.names = models.iter().map(|m| m.name.clone()).collect();
    let fill = |s: &str| gcode::template(s, settings);
    let codes = gcode::Codes {
        start: fill(&c.machine_start_gcode),
        end: fill(&c.machine_end_gcode),
        extruder_prestart: fill(&c.machine_extruder_prestart_code),
        extruder_start: fill(&c.machine_extruder_start_code),
        extruder_end: fill(&c.machine_extruder_end_code),
    };
    w.begin(&codes, count as usize);
    if let Some(p) = plans.first() {
        w.first_heat(p);
    }
    for p in &mut plans {
        w.layer(p);
    }
    let mut out = w.finish(&codes, &c.machine_name);
    out.warnings = warnings;
    lap(&mut timer, "gcode");
    progress(1.0, "Done");
    Ok(out)
}

/// Puts right what this engine or a belt cannot do, and says so.
fn tidy(c: &mut Cfg, warnings: &mut Vec<String>) {
    if c.support_enable && c.support_structure == "tree" && c.belt.is_some() {
        warnings.push("Tree support does not know belts yet. Normal support is used instead.".into());
    }
    if c.belt.is_some() {
        if c.magic_spiralize {
            warnings.push("A vase cannot be printed in one spiral on a belt.".into());
            c.magic_spiralize = false;
        }
        // Lifting the nozzle off a tilted layer would move the belt back and forth.
        c.retraction_hop_enabled = false;
        if matches!(c.adhesion_type.as_str(), "raft" | "skirt") {
            c.adhesion_type = "none".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model comes back from the tilted frame as it was, not mirrored.
    #[test]
    fn belt_frame() {
        let angle = 35f64.to_radians();
        let t = Belt::turn(angle);
        let b = Belt { angle, start: 12_345, flip_x: false };
        for p in [[10.0, 0.0, 0.0], [0.0, 50.0, 0.0], [-7.0, 20.0, 13.0]] {
            let q = apply(&t, p);
            let (at, z) = (pt((q[0] * 1000.0) as C, (q[1] * 1000.0) as C), (q[2] * 1000.0) as C - b.start);
            let (x, y, h) = b.model(at, z);
            for (a, b) in [x, y, h].iter().zip(p) {
                assert!((a - b).abs() < 0.01, "{p:?} came back as {x} {y} {h}");
            }
            // On the belt itself the gantry is all the way down.
            let up = b.machine(at, z).1;
            assert!((up - p[2] / angle.sin()).abs() < 0.01, "{p:?}: {up}");
        }
        let d = t[0] * (t[4] * t[8] - t[5] * t[7]);
        assert!((d - 1.0).abs() < 1e-9);
    }
}
