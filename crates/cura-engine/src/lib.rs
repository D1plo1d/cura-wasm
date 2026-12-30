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
mod heat;
pub mod infill;
mod interlock;
mod layer_plan;
mod lightning;
mod memo;
pub mod mesh;
mod order;
mod outlines;
pub mod paint;
mod rand;
pub mod slicer;
pub mod stl;
mod support;
pub mod time;
mod tips;
mod tower;
mod tree;
mod volumes;
pub mod wagyu;
pub mod walls;
mod writer;

use areas::{Belt, Heights, Layer};
use cfg::{Cfg, Cfgs};
use gcode::{Output, Writer};
use geo::*;
use mesh::{apply, compose, Mesh, Model, Transform};
use rayon::prelude::*;
use serde_json::{Map, Value as Json};
use std::sync::atomic::{AtomicU32, Ordering};

/// A model and where it stands: millimetres from the middle of the bed. On a belt printer the
/// second axis runs along the belt, from the front to where the layers grow.
#[derive(Clone)]
pub struct Placed<'a> {
    pub model: &'a Model,
    pub place: Transform,
    pub name: String,
    /// Settings that this model has of its own, with `extruder_nr` for the nozzle that prints it. They may make it
    /// something else than a model: see `Cfg::printed`.
    pub own: Map<String, Json>,
    /// What is painted on it, for all its corners
    pub paint: Option<std::sync::Arc<paint::Paint>>,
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

/// What each model has of its own on this printer
fn own<'a>(models: &'a [Placed], settings: &'a cfg::Settings) -> Vec<&'a Map<String, Json>> {
    models.iter().enumerate().map(|(k, m)| settings.objects.get(k).unwrap_or(&m.own)).collect()
}

/// Slices models for one printer.
pub fn slice(models: &[Placed], settings: &cfg::Settings, progress: Progress) -> Result<Output, String> {
    let mut timer = now();
    let cs = Cfgs::new(settings, &own(models, settings))?;
    print(&ground(models, settings, cs, &[], progress, &mut timer)?, models, settings, progress, &mut timer)
}

/// What one printer is to print
pub struct Job<'a> {
    pub models: Vec<Placed<'a>>,
    pub settings: &'a cfg::Settings,
}

/// Slices for several printers at once. Each gets just what `slice` makes for it alone: work is only shared where all
/// that goes into it is the same, and nothing about one job changes another.
pub fn slice_for_all(jobs: &[Job], progress: Progress) -> Vec<Result<Output, String>> {
    let all: Vec<Result<(Cfgs, String), String>> = jobs
        .iter()
        .map(|j| {
            let cs = Cfgs::new(j.settings, &own(&j.models, j.settings))?;
            let spot = spot(j);
            let key = cs.ground(spot.is_some());
            let models: Vec<_> = j
                .models
                .iter()
                .map(|m| {
                    (
                        m.model as *const Model,
                        m.place.map(f64::to_bits),
                        &m.name,
                        m.paint.as_ref().map(|p| memo::Key::new(0).any(p)),
                    )
                })
                .collect();
            Ok((cs, format!("{spot:?} {models:?} {key}")))
        })
        .collect();
    // Those that can go on from the same
    let mut groups: Vec<Vec<usize>> = vec![];
    for k in 0..jobs.len() {
        let same = |g: &&mut Vec<usize>| matches!((&all[g[0]], &all[k]), (Ok(a), Ok(b)) if a.1 == b.1);
        match groups.iter_mut().find(same) {
            Some(g) => g.push(k),
            None => groups.push(vec![k]),
        }
    }
    // Nothing is the same for models at other places.
    let places: Vec<_> = all.iter().zip(jobs).filter_map(|(a, j)| a.as_ref().ok().map(|_| spot(j))).collect();
    let near = (1..places.len()).any(|k| places[k].is_some() && places[..k].contains(&places[k]));
    let _memo = near.then(memo::share);
    let bodies = bodies(jobs, &all.iter().map(|a| a.as_ref().ok().map(|a| &a.0)).collect::<Vec<_>>());
    let far: Vec<AtomicU32> = jobs.iter().map(|_| AtomicU32::new(0)).collect();
    let tell = |k: usize, p: f32, what: &str| {
        far[k].store(p.to_bits(), Ordering::Relaxed);
        progress(far.iter().map(|f| f32::from_bits(f.load(Ordering::Relaxed))).sum::<f32>() / jobs.len() as f32, what)
    };
    let work = |group: &Vec<usize>| -> Vec<(usize, Result<Output, String>)> {
        let mut timer = now();
        let k = group[0];
        let (cs, _) = match &all[k] {
            Ok(v) => v,
            Err(e) => return vec![(k, Err(e.clone()))],
        };
        let g = ground(&jobs[k].models, jobs[k].settings, cs.clone(), &bodies, &|p, what| tell(k, p, what), &mut timer);
        let one = |&j: &usize| {
            let g = g.as_ref().map_err(String::clone)?;
            print(g, &jobs[j].models, jobs[j].settings, &|p, what| tell(j, p, what), &mut now())
        };
        group.iter().map(|j| (*j, one(j))).collect()
    };
    // A printer has stretches with work for only one core, which others can fill. Each needs memory, so not all at once.
    let threads = rayon::current_num_threads();
    let most = if cfg!(target_arch = "wasm32") { threads.div_ceil(2).min(4) } else { threads.min(8) }.max(1);
    let next = AtomicU32::new(0);
    let done: Vec<Vec<_>> = (0..most)
        .into_par_iter()
        .with_max_len(1)
        .map(|_| {
            let mine = std::iter::from_fn(|| groups.get(next.fetch_add(1, Ordering::Relaxed) as usize));
            mine.flat_map(work).collect()
        })
        .collect();
    let mut done: Vec<_> = done.into_iter().flatten().collect();
    done.sort_by_key(|d| d.0);
    done.into_iter().map(|d| d.1).collect()
}

/// How a model is turned and scaled first, and by how many whole microns it is moved then, as CuraEngine does it. On a
/// belt all of that is one.
fn stand(m: &Placed, c: &cfg::Cfg) -> (mesh::Transform, [C; 3]) {
    let mut t = m.place;
    if let Some(angle) = c.belt {
        return (compose(&t, &Belt::turn(angle.to_radians())), [0; 3]);
    }
    let mut by = [t[9], t[10], t[11]].map(|c| near(c * 1000.0));
    t[9..].fill(0.0);
    if !c.machine_center_is_zero {
        by[0] += c.machine_width / 2;
        by[1] += c.machine_depth / 2;
    }
    (t, by)
}

/// A model turned and scaled, but not moved yet
fn body(m: &Placed, t: &mesh::Transform) -> Mesh {
    let on = m.paint.as_ref().filter(|p| p.at.len() == m.model.corners.len()).map_or(&[][..], |p| &p.at);
    let corners = m.model.corners.iter().map(|p| apply(t, p.map(|c| c as f64)));
    // A mirrored model has its triangles inside out.
    let d = |a: usize, b: usize| t[a] * t[b];
    let det = t[0] * (d(4, 8) - d(5, 7)) - t[1] * (d(3, 8) - d(5, 6)) + t[2] * (d(3, 7) - d(4, 6));
    if det < 0.0 {
        let all: Vec<[f64; 3]> = corners.collect();
        let on: Vec<[f32; 2]> = on.chunks_exact(3).flat_map(|c| [c[0], c[2], c[1]]).collect();
        return Mesh::painted(all.chunks_exact(3).flat_map(|c| [c[0], c[2], c[1]]), &on);
    }
    Mesh::painted(corners, on)
}

/// Models that are the same for several printers until they are moved to their places
struct Body<'a> {
    of: &'a Placed<'a>,
    turned: mesh::Transform,
    mesh: Mesh,
}
impl Body<'_> {
    fn fits(&self, m: &Placed, t: &mesh::Transform) -> bool {
        same_body((self.of, &self.turned), (m, t))
    }
}
fn same_body(a: (&Placed, &mesh::Transform), b: (&Placed, &mesh::Transform)) -> bool {
    let paint = |m: &Placed| m.paint.as_ref().map(std::sync::Arc::as_ptr);
    std::ptr::eq(a.0.model, b.0.model) && a.1.map(f64::to_bits) == b.1.map(f64::to_bits) && paint(a.0) == paint(b.0)
}
fn bodies<'a>(jobs: &'a [Job], all: &[Option<&Cfgs>]) -> Vec<Body<'a>> {
    let mut each: Vec<(&Placed, mesh::Transform, usize)> = vec![];
    for (j, cs) in jobs.iter().zip(all) {
        let Some(cs) = cs else { continue };
        for m in &j.models {
            let t = stand(m, &cs.all).0;
            match each.iter_mut().find(|e| same_body((e.0, &e.1), (m, &t))) {
                Some(e) => e.2 += 1,
                None => each.push((m, t, 1)),
            }
        }
    }
    each.retain(|e| e.2 > 1);
    each.into_par_iter().map(|(of, turned, _)| Body { of, turned, mesh: body(of, &turned) }).collect()
}

/// Where the middle of the bed is as the engine counts it, if the models are so far from its edge and from all that is
/// in the way there that nothing else about the bed matters
fn spot(j: &Job) -> Option<[C; 2]> {
    let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
    for m in &j.models {
        for p in &m.model.corners {
            let q = apply(&m.place, p.map(|c| c as f64));
            (0..2).for_each(|k| (low[k], high[k]) = (low[k].min(q[k]), high[k].max(q[k])));
        }
    }
    let s = j.settings;
    let c = Cfg::new(&s.global);
    if c.belt.is_some() || c.machine_center_is_zero {
        return None;
    }
    let half = [c.machine_width as f64 / 2000.0, c.machine_depth as f64 / 2000.0];
    // Trees reach out further than anything else.
    let wide = c.support_enable || s.extruders.iter().any(|e| Cfg::new(e).support_enable);
    let room = if wide { 40.0 } else { 10.0 };
    let far = if c.machine_shape == "elliptic" { half[0].min(half[1]) / 2f64.sqrt() } else { f64::MAX };
    let inside = (0..2).all(|k| low[k] + half[k].min(far) > room && half[k].min(far) - high[k] > room);
    // Clips and the like, as x and y from the middle
    let clear = c.disallowed.iter().filter(|p| !p.is_empty()).all(|p| {
        let of = |f: fn(&Pt) -> i32| {
            let v = p.iter().map(|p| f(p) as f64 / 1000.0);
            v.fold((f64::MAX, f64::MIN), |r, v| (r.0.min(v), r.1.max(v)))
        };
        let b = [of(|p| p.x), of(|p| -p.y)];
        (0..2).any(|k| b[k].0 > high[k] + room || b[k].1 < low[k] - room)
    });
    (inside && clear).then(|| half.map(mesh::micron))
}

/// Where the settings come from that a model has of its own
#[derive(Clone, Copy)]
enum From {
    Model(usize),
    /// Painted for this nozzle
    Nozzle(usize),
    /// Painted on a model to have supports, or none
    Held(usize, bool),
}
impl From {
    fn own(self, settings: &cfg::Settings, own: &[&Map<String, Json>]) -> Map<String, Json> {
        match self {
            From::Model(k) => own[k].clone(),
            From::Nozzle(n) => {
                let mut o = settings.extruders[n].clone();
                o.insert("cutting_mesh".into(), true.into());
                o.insert("extruder_nr".into(), n.into());
                o
            }
            From::Held(k, wanted) => {
                let mut o = own[k].clone();
                let what = if wanted { "force_support_overhang_mesh" } else { "anti_overhang_mesh" };
                o.insert(what.into(), true.into());
                o
            }
        }
    }
}

/// All that is known before it matters how a printer moves: which parts there are on each layer, their walls, skins and
/// infill areas, and their supports
struct Ground {
    /// Where the settings of each model that is left come from
    from: Vec<From>,
    painted_support: bool,
    names: Vec<String>,
    belt: Option<Belt>,
    heights: Heights,
    layers: Vec<Vec<Layer>>,
    /// The outlines of all models together
    all: Vec<Shape>,
    /// The middle and the box of each model
    places: Vec<(Pt, Box2)>,
    wrong_places: Vec<Pt>,
    support: Vec<support::SupportLayer>,
    support_top: C,
    /// Another one for each
    id: u64,
}

fn ground(
    models: &[Placed],
    settings: &cfg::Settings,
    mut cs: Cfgs,
    bodies: &[Body],
    progress: Progress,
    timer: &mut Option<Timer>,
) -> Result<Ground, String> {
    tidy(&mut cs, &mut vec![]);
    let c = &cs.all;
    if c.layer_height < 10 || c.layer_height_0 < 10 {
        return Err("The layer height is too small.".into());
    }
    if cs.nozzles.iter().chain(&cs.models).any(|c| c.wall_line_width_0 < 50 || c.infill_line_width < 50) {
        return Err("The line width is too small.".into());
    }
    let stop = || Err("Stopped.".to_string());

    // Where the models are, turned for a belt if there is one
    let angle = c.belt.map(f64::to_radians);
    let mut meshes: Vec<Mesh> = models
        .par_iter()
        .map(|m| {
            let (t, by) = stand(m, c);
            let mut mesh = bodies.iter().find(|b| b.fits(m, &t)).map_or_else(|| body(m, &t), |b| b.mesh.clone());
            mesh.shift(by[0], by[1], by[2]);
            mesh
        })
        .collect();
    let mut names: Vec<String> = models.iter().map(|m| m.name.clone()).collect();
    let mut paints: Vec<_> = models.iter().map(|m| m.paint.clone()).collect();
    let whole: Vec<bool> = meshes.iter().map(|m| !m.f.is_empty()).collect();
    for k in (0..meshes.len()).rev() {
        if !whole[k] {
            meshes.remove(k);
            names.remove(k);
            paints.remove(k);
            cs.models.remove(k);
        }
    }
    let c = &cs.all;
    // `isModelMesh`: what is not only there to change others
    let real = |meshes: &'_ [Mesh], f: fn(&Mesh) -> [i32; 3], g: fn(i32, i32) -> i32| {
        let all = meshes.iter().zip(&cs.models).filter(|m| m.1.is_model()).map(|m| f(m.0));
        all.reduce(|a, b| [g(a[0], b[0]), g(a[1], b[1]), g(a[2], b[2])])
    };
    let shrink = [c.material_shrinkage_percentage_xy, c.material_shrinkage_percentage_z];
    if shrink.iter().all(|s| *s > 0.5) && shrink.iter().any(|s| *s != 1.0) {
        let a = real(&meshes, |m| [m.min.x, m.min.y, m.min.z], i32::min);
        let b = real(&meshes, |m| [m.max.x, m.max.y, m.max.z], i32::max);
        if let (Some(a), Some(b)) = (a, b) {
            let mid = |k: usize| (a[k] as C + b[k] as C) / 2;
            meshes.iter_mut().for_each(|m| m.scale(shrink[0], shrink[1], mid(0), mid(1)));
        }
    }
    let Some([_, _, low]) = real(&meshes, |m| [m.min.x, m.min.y, m.min.z], i32::min) else {
        return Err("There is nothing to slice.".into());
    };
    let high = real(&meshes, |m| [m.max.x, m.max.y, m.max.z], i32::max).unwrap()[2] as C;
    let own = own(models, settings);
    let mut from: Vec<From> = (0..models.len()).filter(|&k| whole[k]).map(From::Model).collect();
    for (k, p) in paints.clone().iter().enumerate() {
        let Some(p) = p else { continue };
        let (material, held) = paint::bodies(&meshes[k], &cs.models[k], p, cs.nozzles.len());
        for (n, m) in material {
            let f = From::Nozzle(n as usize);
            tame(cs.add(settings, &f.own(settings, &own)));
            from.push(f);
            meshes.push(m);
        }
        for (what, m) in held {
            let From::Model(k) = from[k] else { continue };
            let f = From::Held(k, what == 1);
            tame(cs.add(settings, &f.own(settings, &own)));
            from.push(f);
            meshes.push(m);
            cs.painted_support = true;
        }
    }
    names.resize(meshes.len(), String::new());
    paints.resize(meshes.len(), None);
    let c = &cs.all;
    // On a bed, height zero is the bed. On a belt the first layer is wherever the model begins.
    // Its tower takes some layers to get as wide as it has to be, so it begins before the model, as far as there is belt.
    let several = c.prime_tower_enable && adhesion::used(&cs, &[]).iter().filter(|u| **u).count() > 1;
    let lead = if several { tower::lead(c).min(low as C / c.layer_height).max(0) } else { 0 };
    let base = if angle.is_some() { low as C - lead * c.layer_height } else { 0 };
    let belt = angle.map(|angle| Belt { angle, start: base, flip_x: c.machine_belt_flip_x });
    lap(timer, "load");
    if !progress(0.02, "Slicing") {
        return stop();
    }

    let first = if belt.is_some() { c.layer_height } else { c.layer_height_0 };
    let tolerance = |c: &Cfg| match c.slicing_tolerance.as_str() {
        "exclusive" => slicer::Tolerance::Exclusive,
        "inclusive" => slicer::Tolerance::Inclusive,
        _ => slicer::Tolerance::Middle,
    };
    let count = |(m, o): (&Mesh, &Cfg)| {
        slicer::layer_count(m.max.z as C - base, high - base, first, c.layer_height, tolerance(o))
    };
    let mut heights = Heights { first, step: c.layer_height, each: vec![] };
    let mut n = meshes.iter().zip(&cs.models).filter(|m| m.1.printed()).map(count).max().unwrap_or(0);
    if c.adaptive_layer_height_enabled && belt.is_none() {
        let real: Vec<&Mesh> = meshes.iter().zip(&cs.models).filter(|m| m.1.is_model()).map(|m| m.0).collect();
        heights.each = outlines::adaptive(&real, c, tolerance(c));
        n = heights.each.len();
    }
    if !cs.layers.is_empty() && belt.is_none() && n > 0 {
        let real = meshes.iter().zip(&cs.models).filter(|m| m.1.printed());
        let top = real.map(|m| m.0.max.z as C).max().unwrap_or(0);
        heights.each = outlines::said(&cs.layers, c, top);
        n = heights.each.len();
    }
    if n == 0 {
        return Err("The model lies below the bed.".into());
    }
    if n > 100_000 {
        return Err("There are too many layers.".into());
    }
    // Cura cuts layers that it has made of different height at their top, others in their middle.
    let cut = |l: &(C, C)| if cs.layers.is_empty() { l.0 } else { l.0 - l.1 / 2 };
    let at: Option<Vec<C>> = (!heights.each.is_empty()).then(|| heights.each.iter().map(cut).collect());
    let (mut outlines, mut open, mut sights) = (vec![], vec![], vec![]);
    for ((m, c), p) in meshes.iter().zip(&cs.models).zip(paints) {
        let cutting =
            slicer::Settings { at: at.clone(), ..slicer::Settings::new(c, first, cs.all.layer_height, tolerance(c)) };
        let (o, l, seen) = slicer::slice(m, n, base, &cutting);
        outlines.push(o);
        open.push(l);
        sights.push(p.map_or(vec![], |p| {
            seen.into_par_iter()
                .map(|s| std::sync::Arc::new(paint::Sight::new(p.clone(), s, cs.seams)))
                .collect::<Vec<_>>()
        }));
    }
    meshes.iter_mut().for_each(Mesh::empty);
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
    outlines::mold(&mut outlines, &mut open, &cs);
    for (m, c) in meshes.iter_mut().zip(&cs.models) {
        // The box around a model grows with it, but only here.
        m.grow(c.xy_offset as i32);
        if c.mold_enabled {
            m.grow(c.mold_width as i32);
        }
    }
    let cone = |c: &Cfg| c.conical_overhang_enabled && !c.anti_overhang_mesh && !c.force_support_overhang_mesh;
    outlines.par_iter_mut().zip(&cs.models).filter(|m| cone(m.1)).for_each(|(o, c)| outlines::conical(o, c));
    outlines::cut(&mut outlines, &mut open, &mut cs.models);
    outlines::share(&mut outlines, &meshes, &cs);
    interlock::interlock(&mut outlines, &meshes, &cs);

    // What only says where supports go is no model any more. The original still looks some things up by the number that
    // a model had before that, so those that follow get the box of another one.
    let mut mods = support::Modifiers::default();
    let mut kept = vec![];
    for k in 0..outlines.len() {
        if cs.free > 0 && matches!(from[k], From::Held(_, false)) {
            outlines[k].par_iter_mut().for_each(|s| *s = s.offset(cs.free));
        }
        if mods.take(&cs.models[k], &outlines[k]) {
            if !cs.models[k].support_mesh {
                continue;
            }
            outlines[k].fill(Shape::new());
            open[k].fill(vec![]);
        }
        kept.push(k);
    }
    let mut at = 0..kept.len();
    if kept.len() < outlines.len() {
        (outlines, open) =
            kept.iter().map(|&k| (std::mem::take(&mut outlines[k]), std::mem::take(&mut open[k]))).unzip();
        sights = kept.iter().map(|&k| std::mem::take(&mut sights[k])).collect();
        names = kept.iter().map(|&k| std::mem::take(&mut names[k])).collect();
        from = kept.iter().map(|&k| from[k]).collect();
        at.end = kept.len();
        let mut k = 0;
        cs.models.retain(|_| (kept.contains(&k), k += 1).0);
    }
    let cs = cs;
    let c = &cs.all;
    let place = |m: &Mesh| {
        let (a, b) = (pt(m.min.x as C, m.min.y as C), pt(m.max.x as C, m.max.y as C));
        (pt((a.x as C + b.x as C) / 2, (a.y as C + b.y as C) / 2), Box2::of([&a, &b]))
    };
    let places: Vec<(Pt, Box2)> = kept.iter().map(|&k| place(&meshes[k])).collect();
    let wrong_places: Vec<Pt> = at.map(|k| place(&meshes[k]).0).collect();
    lap(timer, "slice");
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
    // `slices2polygons`
    let mut order: Vec<usize> = (0..outlines.len()).collect();
    order.sort_by_key(|&k| cs.models[k].infill_mesh_order);
    let mut layers: Vec<Vec<Layer>> = outlines
        .iter()
        .zip(&open)
        .zip(&cs.models)
        .map(|((o, open), c)| o.par_iter().zip(open).map(|(s, open)| areas::parts_of(s, open, c)).collect())
        .collect();
    drop((outlines, open));
    for (rank, &k) in order.iter().enumerate() {
        let c = &cs.models[k];
        if c.infill_mesh {
            areas::take_infill(&mut layers, k, &order[..rank], c);
        }
        layers[k].par_iter_mut().enumerate().for_each(|(i, l)| {
            *l = areas::walls_of(std::mem::take(l), i, c);
            step(0.08, 0.6, "Walls, skin and infill", total);
        });
        let later = |&&o: &&usize| cs.models[o].infill_mesh && outlines::touch(&meshes[k], &meshes[o]);
        let fill = c.infill_line_distance > 0 || order[rank + 1..].iter().any(|o| later(&o));
        if c.magic_mesh_surface_mode != "surface" {
            areas::skins(&mut layers[k], c, fill);
        }
        layers[k].iter_mut().zip(std::mem::take(&mut sights[k])).for_each(|(l, s)| l.sight = Some(s));
        if !progress(0.08 + 0.52 * (rank + 1) as f32 / order.len() as f32, "Walls, skin and infill") {
            return stop();
        }
    }
    if c.remove_empty_first_layers && !c.support_enable && !c.support_mesh && !cs.painted_support && belt.is_none() {
        // Slivers too thin to print would leave the rest hanging in the air.
        let empty = (0..n).take_while(|&i| layers.iter().all(|m| m[i].is_empty())).count();
        layers.iter_mut().for_each(|m| drop(m.drain(..empty)));
        mods.skip(empty);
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
    let n = n;
    lap(timer, "areas");
    if !progress(0.6, "Support") {
        return stop();
    }
    let all: Vec<Shape> = (0..n).into_par_iter().map(|i| adhesion::outlines_of(&cs, &layers, i, None)).collect();
    let boxes: Vec<Box2> = places.iter().map(|m| m.1).collect();
    let (support, support_top) = support::support(&cs, &layers, &all, &boxes, mods, &heights, belt);
    let mut r = rand::Rand::new(1);
    for (l, c) in layers.iter_mut().zip(&cs.models) {
        areas::infills(l, c);
        if c.magic_fuzzy_skin_enabled && !c.interlocking_enable {
            areas::fuzz(l, c, &mut r);
        }
    }
    lap(timer, "support");
    let painted_support = cs.painted_support;
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(Ground {
        from,
        painted_support,
        names,
        belt,
        heights,
        layers,
        all,
        places,
        wrong_places,
        support,
        support_top,
        id,
    })
}

/// The rest: what holds the print to the bed, the order of everything, and the G-code
fn print(
    g: &Ground,
    models: &[Placed],
    settings: &cfg::Settings,
    progress: Progress,
    timer: &mut Option<Timer>,
) -> Result<Output, String> {
    let own = own(models, settings);
    let own: Vec<Map<String, Json>> = g.from.iter().map(|f| f.own(settings, &own)).collect();
    let mut cs = Cfgs::new(settings, &own.iter().collect::<Vec<_>>())?;
    cs.painted_support = g.painted_support;
    // As `outlines::cut` leaves them
    cs.models.iter_mut().for_each(|c| c.cutting_mesh = false);
    let mut warnings = vec![];
    tidy(&mut cs, &mut warnings);
    // `precomputeCrossInfillTree` replaces the settings of models that are supports.
    let s = cs.nozzles[cs.all.by.support_infill].clone();
    if matches!(s.support_pattern.as_str(), "cross" | "cross_3d") && s.support_line_distance > 0 {
        cs.models.iter_mut().filter(|c| c.is_model() && c.support_mesh).for_each(|c| *c = s.clone());
    }
    let cs = cs;
    let c = &cs.all;
    let Ground { layers, all, places, belt, support_top, .. } = g;
    let (belt, support_top, n) = (*belt, *support_top, all.len());
    let mut support = g.support.clone();
    let stop = || Err("Stopped.".to_string());

    // `computePrintHeightStatistics`: how far up each nozzle is needed
    let raft = writer::Raft::of(&cs).map_or(0, |r| r.layers());
    let mut tops = vec![-(raft + 1); cs.nozzles.len()];
    for (nozzle, top) in tops.iter_mut().enumerate() {
        for (m, c) in layers.iter().zip(&cs.models) {
            if let Some(i) = m.iter().rposition(|l| areas::prints(c, l, nozzle)) {
                *top = (*top).max(i as C);
            }
        }
    }
    let by = &c.by;
    for n in [by.support_infill, by.support_roof, by.support_bottom] {
        tops[n] = tops[n].max(support_top);
    }
    match c.adhesion_type.as_str() {
        "skirt" | "brim" => {
            tops.iter_mut()
                .enumerate()
                .filter(|t| by.skirt.is_none_or(|s| s == t.0))
                .for_each(|t| *t.1 = (*t.1).max(0));
        }
        "raft" => {
            for (n, least) in [(by.raft_base, -raft), (by.raft_middle, 1 - raft), (by.raft_top, -1)] {
                tops[n] = tops[n].max(least);
            }
        }
        _ => {}
    }
    let mut sorted = tops.clone();
    sorted.sort_unstable();
    let second = if sorted.len() > 1 { sorted[sorted.len() - 2] } else { -(raft + 1) };

    let used = adhesion::used(&cs, &[]);
    let mut tower = tower::Tower::new(&cs, &used, second, raft, belt.map(|b| (b, &g.heights)));
    if let Some(t) = &tower {
        t.clear(&mut support);
    }
    support::base(&mut support, all, &cs, tower.as_ref(), &used);
    let around = if belt.is_none() {
        let print = adhesion::Print { cs: &cs, layers, all, tower: tower.as_ref() };
        adhesion::generate(print, &mut support, second)
    } else {
        Default::default()
    };
    support::finish(&mut support, &cs);
    lap(timer, "bed");
    if !progress(0.65, "Paths") {
        return stop();
    }

    let whole = places.iter().fold(Box2::default(), |mut b, m| {
        b.join(&m.1);
        b
    });
    let middles: Vec<Pt> = places.iter().map(|m| m.0).collect();
    let tools = writer::Tools::new(&cs, layers, &support, &around, tower.as_mut(), n);
    let mut scene = writer::Scene {
        cs: &cs,
        layers,
        outlines: all,
        support: &support,
        support_top,
        around: &around,
        tower: tower.as_ref(),
        tools: &tools,
        heights: g.heights.clone(),
        belt,
        middles: &middles,
        middle: whole.middle(),
        made: writer::Made::new(&cs, layers, &support, places, &g.wrong_places, &tools),
        id: g.id,
    };
    scene.prepare();
    lap(timer, "bridges");
    let below = scene.raft();
    let count = scene.layer_count() as C;
    // Between a raft and the model there is only support.
    let fillers = writer::Raft::of(&cs).filter(|_| !support[0].is_empty()).map_or(0, |r| r.filler);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let step = |total: usize| {
        let k = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if k.is_multiple_of(8) {
            progress(0.65 + 0.3 * k as f32 / total as f32, "Paths");
        }
    };
    let mut plans: Vec<layer_plan::LayerPlan> = below;
    plans.par_extend((-fillers..count).into_par_iter().map(|i| {
        let l = scene.layer(i);
        step(n);
        l
    }));
    let ends: Vec<Pt> = std::iter::once(pt(0, 0)).chain(plans.iter().map(|p| p.at())).collect();
    let mut plans: Vec<gcode::Planned> =
        plans.into_par_iter().zip(&ends[..ends.len() - 1]).map(|(p, &from)| gcode::Planned::new(p, from)).collect();
    let starts: Vec<gcode::Next> = plans.iter().skip(1).map(|p| p.begins()).collect();
    plans.par_iter_mut().zip(&starts).for_each(|(p, next)| p.join(next));
    let heat = heat::heat(&mut plans);
    lap(timer, "paths");
    if !progress(0.95, "G-code") {
        return stop();
    }
    let mut w = Writer::new(&cs, settings, belt, tools.first);
    w.names = g.names.clone();
    w.tops = tops;
    w.begin(&tools.used, count as usize);
    if let Some(h) = heat {
        w.first_heat(&h);
    }
    for p in &mut plans {
        w.layer(p);
    }
    let mut out = w.finish();
    out.warnings = warnings;
    lap(timer, "gcode");
    progress(1.0, "Done");
    Ok(out)
}

/// Puts right what this engine or a belt cannot do, and says so.
fn tidy(cs: &mut Cfgs, warnings: &mut Vec<String>) {
    if cs.all.belt.is_none() {
        return;
    }
    if cs.models.iter().any(|c| c.support_enable && c.support_structure == "tree") {
        warnings.push("Tree support does not know belts yet. Normal support is used instead.".into());
    }
    if cs.all.magic_spiralize {
        warnings.push("A vase cannot be printed in one spiral on a belt.".into());
    }
    let Cfgs { all, nozzles, models, .. } = cs;
    std::iter::once(all).chain(nozzles).chain(models).for_each(tame);
}
fn tame(c: &mut Cfg) {
    if c.belt.is_none() {
        return;
    }
    c.magic_spiralize = false;
    // Lifting the nozzle off a tilted layer would move the belt back and forth.
    c.retraction_hop_enabled = false;
    if matches!(c.adhesion_type.as_str(), "raft" | "skirt") {
        c.adhesion_type = "none".into();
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
