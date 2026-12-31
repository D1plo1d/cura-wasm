//! A whole print, from its objects to all that its G-code is made from: PrusaSlicer's `Print`

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use boostvoronoi::utils::sort::sort;

use crate::brim::{self, Brim, Skirt};
use crate::clipper::{Fill, Op, Pt};
use crate::config::{flavor, Fixed, OfObject, OfRegion, OfTower, Table};
use crate::geo::whole32;
use crate::holding::places;
use crate::math::{cos, sin};
use crate::nozzles::{About, Order, NONE};
use crate::object::{For, Kind, Object, Source, Trouble};
use crate::ops::{douglas_peucker, Islands};
use crate::par;
use crate::perimeters::hull;
use crate::plastic::{gap2, role, Flow, How};
use crate::print::{self, is, Copy, Custom, Label, Line, Part, Print, Region, Run, Tools};
use crate::rows::scale;
use crate::seam_points::{self, Below, Wall};
use crate::seams::{self, Placed};
use crate::sight;
use crate::slices::{self, Mesh, Place};
use crate::stream::Stream;
use crate::surfaces::{kind, with};
use crate::tower::{self, Tower};
use crate::walls::Shape;

const EPSILON: f64 = 0.0001;
const PI: f64 = std::f64::consts::PI;

/// `CustomGCode::Item`: what the user wants at some height
#[derive(Clone, Debug)]
pub struct Code {
    pub z: f64,
    /// See `print::Custom`
    pub kind: i32,
    pub nozzle: i32,
    pub color: String,
    pub text: String,
}
/// `PrintInstance`
#[derive(Debug)]
pub struct Instance {
    pub at: Pt,
    /// Which one of the model's objects it is, and which of its copies
    pub object: usize,
    pub copy: usize,
    /// Where each of the object's bodies is, if someone asks for its outline
    pub places: Vec<Place>,
}
/// An object, and what is only known about it once it is in a print
#[derive(Debug)]
pub struct Thing<'a> {
    /// Its regions' numbers in the print
    pub regions: Vec<usize>,
    pub copies: Vec<Instance>,
    /// Where seams are wanted on a body, and where not
    pub seams: Vec<(Place, [Mesh<'a>; 2])>,
}
/// All that a print is made from
#[derive(Debug)]
pub struct Job<'a> {
    pub fixed: Arc<Fixed>,
    pub tower: OfTower,
    /// What applies until there is an object or a region
    pub object: OfObject,
    pub region: OfRegion,
    /// What regions have that say nothing else, which is what the tower goes by
    pub usual: OfRegion,
    pub regions: Vec<OfRegion>,
    /// Where the tower is, and by how many degrees it is turned
    pub at: [f64; 2],
    pub turn: f64,
    pub mode: i32,
    pub codes: Vec<Code>,
    /// What all objects have that say nothing else: `elefant_foot_compensation` for seams, and `staggered_inner_seams`
    pub foot: f64,
    pub staggered: bool,
    /// What the objects are made from, and the rest of what is known about them
    pub sources: Vec<Source<'a>>,
    pub things: Vec<Thing<'a>>,
}
/// Tells how far it is, in percent, and whether to go on
pub type Tell<'a> = &'a (dyn Fn(i32) -> bool + Sync);

/// `WipeTowerData`
#[derive(Default)]
struct Built {
    priming: Vec<print::Change>,
    changes: Vec<Vec<print::Change>>,
    last: Option<print::Change>,
    used: Vec<(f32, Vec<f32>)>,
    depth: f32,
    brim: f32,
    height: f32,
}
pub struct Whole<'a> {
    pub job: Job<'a>,
    objects: Vec<Object<'a>>,
    made: Vec<print::Object>,
    /// Nozzles that print objects, and all of them
    nozzles: Vec<u32>,
    pub used: Vec<u32>,
    pub order: Order,
    tower: Built,
    skirt: Vec<Part>,
    skirt_edge: Vec<Pt>,
    brim: Vec<Part>,
    pub hull: Vec<Pt>,
    pub told: Told,
}
/// What the start of a file and those that ask about a print are told
#[derive(Default)]
pub struct Told {
    /// Those in the first run, in the order in which they are primed, and those that get filament at all
    pub all: Vec<u32>,
    pub nozzles: Vec<u32>,
    /// For each run the nozzle it begins with, and how often another one comes
    pub runs: Vec<[u32; 2]>,
    /// How many layers there are, and how many the tallest object has
    pub layers: usize,
    pub tallest: usize,
    pub tower: bool,
}

fn sorted(mut v: Vec<u32>) -> Vec<u32> {
    v.sort_unstable();
    v.dedup();
    v
}
fn hull_of(p: Vec<Pt>) -> Vec<Pt> {
    let ends = vec![p.len() as u32];
    let h = hull(&Shape { points: p, ends });
    h.points
}
fn moved(p: Pt, by: Pt) -> Pt {
    Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))
}
fn change(c: tower::Change) -> print::Change {
    print::Change {
        z: c.z,
        height: c.height,
        text: String::from_utf8_lossy(&c.text).into_owned(),
        start: c.start,
        end: c.end,
        priming: c.priming,
        forced: c.forced,
        from: c.from as u32 as usize,
        to: c.to,
        wipe: c.wipe,
        lines: c.lines.iter().map(|l| (l.to, l.width)).collect(),
    }
}
fn stopped() -> Trouble {
    Trouble::Say("Stopped.".into())
}

impl<'a> Job<'a> {
    pub fn read(s: &mut Stream, meshes: &[Mesh<'a>]) -> Job<'a> {
        let t = Table::read(s);
        let (fixed, tower) = (Arc::new(Fixed::new(&t)), OfTower::new(&t));
        let place = |s: &mut Stream| -> Place { std::array::from_fn(|_| std::array::from_fn(|_| s.f64())) };
        let mut out = Job {
            fixed,
            tower,
            object: OfObject::new(&t),
            region: OfRegion::new(&t),
            usual: OfRegion::new(&Table::read(s)),
            regions: s.list(|s| OfRegion::new(&Table::read(s))),
            at: [s.f64(), s.f64()],
            turn: s.f64(),
            mode: s.i32(),
            codes: s.list(|s| Code { z: s.f64(), kind: s.i32(), nozzle: s.i32(), color: s.text(), text: s.text() }),
            foot: s.f64(),
            staggered: s.flag(),
            sources: vec![],
            things: vec![],
        };
        for _ in 0..s.size() {
            out.sources.push(Source::read(s, meshes));
            out.things.push(Thing {
                regions: s.list(Stream::size),
                copies: s.list(|s| Instance { at: s.point(), object: s.size(), copy: s.size(), places: s.list(place) }),
                seams: s.list(|s| (place(s), [meshes[s.size()], meshes[s.size()]])),
            });
        }
        out
    }
    /// `first_merging_eps`
    fn joint(&self) -> f32 {
        let joint = |s: &&Source| {
            let o = &s.set;
            let painted = self.fixed.nozzle_diameter.0.len() > 1 && !s.colors.is_empty();
            let smaller = !painted && o.xy_size_compensation < 0.0;
            let foot = o.raft_layers == 0 && o.elefant_foot_compensation > 0.0;
            s.regions.len() > 1 && (smaller || foot)
        };
        let first = self.sources.iter().find(joint);
        first.map_or(0.0, |s| (scale(s.set.slice_closing_radius) * 1.5) as f32)
    }
    fn has_tower(&self) -> bool {
        !self.fixed.spiral_vase && self.fixed.wipe_tower && self.fixed.nozzle_diameter.0.len() > 1
    }
}
/// For each part of a list on all cores. The first one that goes wrong counts.
fn all<T: Send>(list: &mut [T], f: impl Fn(&mut T) -> Result<(), Trouble> + Sync) -> Result<(), Trouble> {
    let wrong = Mutex::new(None::<(usize, Trouble)>);
    par::change(list, |i, t| {
        if let Err(e) = f(t) {
            let mut w = wrong.lock().unwrap_or_else(|e| e.into_inner());
            if w.as_ref().is_none_or(|w| i < w.0) {
                *w = Some((i, e));
            }
        }
    });
    wrong.into_inner().unwrap_or_default().map_or(Ok(()), |(_, e)| Err(e))
}

impl<'a> Whole<'a> {
    /// `Print::process`
    pub fn new(mut job: Job<'a>, tell: Tell) -> Result<Whole<'a>, Trouble> {
        let joint = job.joint();
        let go = |p: i32| if tell(p) { Ok(()) } else { Err(stopped()) };
        let nozzles = sorted(job.sources.iter().flat_map(|s| &s.nozzles).map(|n| *n as u32).collect());
        let mut some: Vec<(Option<Source>, Option<Object>)> =
            std::mem::take(&mut job.sources).into_iter().map(|s| (Some(s), None)).collect();
        all(&mut some, |(source, to)| {
            let Some(source) = source.take() else { return Ok(()) };
            go(10)?;
            let mut o = Object::new(source, joint)?;
            go(20)?;
            o.walls()?;
            go(30)?;
            o.ready()?;
            go(45)?;
            o.fill()?;
            *to = Some(o);
            Ok(())
        })?;
        let mut out = Whole {
            objects: some.into_iter().filter_map(|s| s.1).collect(),
            made: vec![],
            nozzles,
            used: vec![],
            order: Order { levels: vec![], first: NONE, last: NONE, all: vec![] },
            tower: Built::default(),
            skirt: vec![],
            skirt_edge: vec![],
            brim: vec![],
            hull: vec![],
            told: Told::default(),
            job,
        };
        go(70)?;
        out.hold(&go)?;
        out.used = out.all_nozzles();
        out.made = out.made()?;
        if out.job.has_tower() {
            out.build()?;
        } else if !out.job.fixed.complete_objects {
            out.order = Order::of_print(&out.about(), &out.made, NONE, false);
            if out.order.last == NONE {
                let text = "The print is empty. The model is not printable with current print settings.";
                return Err(Trouble::Say(text.into()));
            }
        }
        go(88)?;
        out.around()?;
        Ok(out)
    }
    /// Supports, and what hangs over
    fn hold(&mut self, go: &(dyn Fn(i32) -> Result<(), Trouble> + Sync)) -> Result<(), Trouble> {
        let f = &self.job.fixed;
        let regions = &self.job.regions;
        let curl = f.avoid_crossing_curled_overhangs || regions.iter().any(|r| r.enable_dynamic_overhang_speeds);
        let brim = self.objects.iter().any(|o| o.source.brim);
        let mut touches = false;
        let mut todo = vec![];
        for o in &mut self.objects {
            let s = &o.source;
            touches |= s.branches() && s.set.support_material_contact_distance < EPSILON;
            let some: Vec<bool> = (0..s.regions.len())
                .map(|r| {
                    let slower = |n: &usize| *f.enable_dynamic_fan_speeds.at(*n);
                    s.regions[r].enable_dynamic_overhang_speeds || s.nozzles_of(r, brim).iter().any(slower)
                })
                .collect();
            todo.push((o, touches, some));
        }
        // The first supports say how far apart the first lines of all are, so those come one after the other.
        let spacing = Mutex::new(0.0);
        let one = |(o, touches, some): &mut (&mut Object, bool, Vec<bool>)| {
            go(75)?;
            o.hold(&spacing, *touches)?;
            go(80)?;
            o.hang(curl, some)
        };
        let known = || spacing.lock().is_ok_and(|s| *s != 0.0);
        let held = todo.iter().any(|(o, ..)| o.source.set.has_support() || o.source.set.raft_layers > 0);
        let mut from = 0;
        while held && from < todo.len() && !known() {
            one(&mut todo[from])?;
            from += 1;
        }
        all(&mut todo[from..], one)
    }
    /// `Print::extruders`
    fn all_nozzles(&self) -> Vec<u32> {
        let count = self.job.fixed.nozzle_diameter.0.len() as u32;
        let mut out = self.nozzles.clone();
        for o in self.objects.iter().filter(|o| o.source.set.has_support() || o.source.set.raft_layers > 0) {
            let s = &o.source.set;
            for n in [s.support_material_extruder, s.support_material_interface_extruder] {
                // 0 is the one that prints anyway.
                out.extend((n != 0).then(|| (n - 1) as u32).map(|n| if n >= count { 0 } else { n }));
            }
        }
        let mut out = sorted(out);
        let own = self.job.tower.wipe_tower_extruder;
        if self.job.has_tower() && own != 0 && out.len() > 1 {
            out.push(own as u32 - 1);
            out = sorted(out);
        }
        out
    }
    fn about(&self) -> About<'_> {
        let j = &self.job;
        About {
            fixed: &j.fixed,
            tower: &j.tower,
            regions: &j.regions,
            codes: &j.codes,
            mode: j.mode,
            nozzles: &self.nozzles,
        }
    }
    /// Objects as they are needed for G-code
    fn made(&mut self) -> Result<Vec<print::Object>, Trouble> {
        let f = &self.job.fixed;
        let around = f.avoid_crossing_perimeters;
        let shapes = around || f.travel_lift_before_obstacle.0.contains(&true);
        let mut out = vec![];
        for (o, t) in self.objects.iter_mut().zip(&self.job.things) {
            let mut layers = vec![];
            for k in 0..o.layers.len() {
                let mut wide = [(0.0, 0); 2];
                for (to, what) in wide.iter_mut().zip([For::Outer, For::Inner]) {
                    for r in 0..o.layers[k].parts.len() {
                        if around && !o.layers[k].parts[r].slices.kinds.is_empty() {
                            let f = o.flow(k, r, what)?;
                            to.0 += if what == For::Outer { f.width_nm() } else { f.spacing_nm() } as f32;
                            to.1 += 1;
                        }
                    }
                }
                let l = &mut o.layers[k];
                let island = |i: &crate::object::Island| print::Island {
                    start: i.outline.shape.points[0],
                    walls: (i.region, i.walls.clone()),
                    fills: i.fills.clone(),
                };
                let mut tops = Islands::default();
                let regions = l.parts.iter_mut().zip(&t.regions).map(|(p, which)| {
                    if around {
                        tops.append(&p.fill.some(|k, _| k == kind::TOP).islands);
                    }
                    let outer = [kind::TOP, kind::BOTTOM, kind::BOTTOM_BRIDGE];
                    let inside = f.only_retract_when_crossing_perimeters;
                    Region {
                        which: *which,
                        walls: Part::All(std::mem::take(&mut p.hung), true, vec![]),
                        fills: Part::All(
                            std::mem::take(&mut p.fills).into_iter().map(Part::from).collect(),
                            true,
                            vec![],
                        ),
                        inside: p.slices.some(|k, _| inside && !outer.contains(&k)).islands,
                    }
                });
                layers.push(print::Layer {
                    id: l.id,
                    z: l.z,
                    height: l.height,
                    regions: regions.collect(),
                    slices: l.order.iter().map(|i| l.islands[*i].iter().map(island).collect()).collect(),
                    shape: if shapes { l.shape.clone() } else { Islands::default() },
                    tops,
                    curled: if f.avoid_crossing_curled_overhangs { places(&l.curls) } else { vec![] },
                    wide,
                    support: None,
                });
                for p in &mut l.parts {
                    (p.walls, p.gaps, p.fill, p.raw) = Default::default();
                }
            }
            let curls = std::mem::take(&mut o.support_curls);
            let supports = std::mem::take(&mut o.supports).into_iter().enumerate().map(|(i, l)| print::Layer {
                id: i,
                z: l.z,
                height: l.height,
                curled: match curls.get(i) {
                    Some(c) if f.avoid_crossing_curled_overhangs => places(c),
                    _ => vec![],
                },
                support: Some((
                    Part::All(l.lines.into_iter().map(Part::from).collect(), true, vec![]),
                    l.islands.each().map(|r| l.islands.some(r)).collect(),
                )),
                ..Default::default()
            });
            out.push(print::Object {
                name: o.source.name.clone(),
                set: o.source.set.clone(),
                copies: t.copies.iter().map(|c| Copy { at: c.at, label: 0 }).collect(),
                layers,
                supports: supports.collect(),
                rafts: o.source.heights.rafts(),
                nozzles: o.source.nozzles.clone(),
                brim: o.source.brim,
                seams: None,
            });
        }
        Ok(out)
    }

    /// `_make_wipe_tower`
    fn build(&mut self) -> Result<(), Trouble> {
        let mut order = Order::of_print(&self.about(), &self.made, NONE, true);
        if !order.has_tower() {
            self.order = order;
            return Ok(());
        }
        let count = self.job.fixed.nozzle_diameter.0.len() as u32;
        if order.all.iter().any(|n| *n >= count) {
            // Mixed filaments that nothing was found for. The original reads what is in memory behind its list.
            return Err(Trouble::Say("A mixed filament cannot be printed with a wipe tower here.".into()));
        }
        // Layers that only the tower has are layers of supports with nothing in them.
        let alone = |l: &crate::nozzles::Level| l.tower && !l.object && !l.support;
        if let Some(first) = order.levels.iter().position(alone) {
            let all = &mut self.made[0].supports;
            let at = all.partition_point(|l| l.z - EPSILON < order.levels[first].z);
            let mut new = vec![];
            for i in first..order.levels.len() {
                if !alone(&order.levels[i]) {
                    break;
                }
                let z = order.levels[i].z;
                order.levels[i].support = true;
                new.push(print::Layer {
                    id: NONE as usize,
                    z,
                    height: z - i.checked_sub(1).map_or(0.0, |i| order.levels[i].z),
                    support: Some((Part::All(vec![], true, vec![]), vec![])),
                    ..Default::default()
                });
            }
            all.splice(at..at, new);
        }
        let (f, t) = (self.job.fixed.clone(), self.job.tower.clone());
        let volumes = self.volumes();
        let materials = (volumes.len() as f64).sqrt() as usize;
        let of = |from: u32, to: u32| volumes[from as usize * materials + to as usize];
        let mut tower = self.tower_of(&volumes, order.first);
        let height = f.first_layer_height.value;
        let priming = tower.prime(height as f32, &order.all);
        let last = order.all[order.all.len() - 1];
        let mut now = last;
        for i in 0..order.levels.len() {
            if !order.levels[i].tower {
                continue;
            }
            let (z, high) = (order.levels[i].z as f32, order.levels[i].tower_height as f32);
            tower.plan(z, high, now as usize, now as usize, 0.0);
            for to in order.levels[i].nozzles.clone() {
                if i == 0 && to == last || to != now {
                    let least = *t.filament_minimal_purge_on_wipe_tower.at(to as usize) as f32;
                    let rest = self.clean(&mut order.levels[i], [now, to], of(now, to) - least);
                    tower.plan(z, high, now as usize, to as usize, rest + least);
                    now = to;
                }
            }
            self.clean_rest(&mut order.levels[i]);
            if order.levels.get(i + 1).is_none_or(|l| l.changes == 0) {
                break;
            }
        }
        let changes = tower.generate();
        let (depth, brim, tall) = (tower.depth, tower.real_brim, tower.tall);
        let high = self.made[0].set.layer_height;
        let top = &order.levels[order.levels.len() - 1];
        if top.changes == 0 {
            tower.set_layer(top.z as f32, high as f32);
        } else if tower.finished {
            tower.set_layer((top.z + high) as f32, high as f32);
        }
        let end = tower.tool_change(None);
        self.tower = Built {
            priming: priming.into_iter().map(change).collect(),
            changes: changes.into_iter().map(|l| l.into_iter().map(change).collect()).collect(),
            last: Some(change(end)),
            used: std::mem::take(&mut tower.used_until),
            depth,
            brim,
            height: tall,
        };
        self.order = order;
        Ok(())
    }
    /// `extract_wipe_volumes`
    fn volumes(&self) -> Vec<f32> {
        let (f, t) = (&self.job.fixed, &self.job.tower);
        let matrix = &t.wiping_volumes_matrix.0;
        let one = f.single_extruder_multi_material;
        let n = ((matrix.len() as f64).sqrt() + EPSILON) as usize;
        let own: Vec<f64> =
            (0..n).map(|i| t.multimaterial_purging * t.filament_purge_multiplier.at(i) / 100.0).collect();
        let least: Vec<f64> = (0..n).map(|i| *t.filament_minimal_purge_on_wipe_tower.at(i)).collect();
        tower::volumes(matrix, one, (one && !t.wiping_volumes_use_custom_matrix).then_some(&own), &least)
    }
    fn tower_of(&self, volumes: &[f32], first: u32) -> Tower {
        let (f, t, r) = (&self.job.fixed, &self.job.tower, &self.job.usual);
        let notes = f.printer_notes.to_ascii_uppercase();
        let has = |s: &str| notes.contains(s);
        let xl = f.printer_notes.contains("PRINTER_VENDOR_PRUSA3D") && f.printer_notes.contains("PRINTER_MODEL_XL");
        let ramming = has("RAMMING_EXTRA") || has("PRINTER_MODEL_MK4") && has("MMU");
        let set = tower::Settings {
            width: t.wipe_tower_width,
            brim: t.wipe_tower_brim_width,
            cone: t.wipe_tower_cone_angle,
            flow: t.wipe_tower_extra_flow,
            spacing: t.wipe_tower_extra_spacing,
            bridging: t.wipe_tower_bridging,
            travel: f.travel_speed,
            infill: r.infill_speed,
            perimeter: r.perimeter_speed,
            first: f.first_layer_speed.of(60.0),
            tube_retraction: t.cooling_tube_retraction,
            tube_length: t.cooling_tube_length,
            parking: t.parking_pos_retraction,
            loading: t.extra_loading_move,
            one_nozzle: f.single_extruder_multi_material as i32,
            high_current: t.high_current_on_filament_swap as i32,
            no_sparse: f.wipe_tower_no_sparse_layers as i32,
            flavor: match f.gcode_flavor {
                flavor::SPRINTER | flavor::REPRAP => 1,
                flavor::KLIPPER => 2,
                flavor::MARLIN_OLD | flavor::MARLIN => 3,
                _ => 0,
            },
            extra_ramming: ramming as i32,
            monitors: (ramming || xl) as i32,
        };
        let mut out = Tower::new(set, &t.bed_shape.0, volumes, first as usize);
        for i in 0..f.nozzle_diameter.0.len() {
            let own = t.wipe_tower_extruder;
            let m = tower::Material {
                load: *t.filament_loading_speed.at(i),
                load_first: *t.filament_loading_speed_start.at(i),
                unload: *t.filament_unloading_speed.at(i),
                unload_first: *t.filament_unloading_speed_start.at(i),
                delay: *t.filament_toolchange_delay.at(i),
                cool_first: *t.filament_cooling_initial_speed.at(i),
                cool_last: *t.filament_cooling_final_speed.at(i),
                stamp_speed: *t.filament_stamping_loading_speed.at(i),
                stamp: *t.filament_stamping_distance.at(i),
                diameter: *f.filament_diameter.at(i),
                nozzle: *f.nozzle_diameter.at(i),
                volumetric: *f.filament_max_volumetric_speed.at(i),
                ram_volume: *t.filament_multitool_ramming_volume.at(i),
                ram_flow: *t.filament_multitool_ramming_flow.at(i),
                purge: *t.filament_minimal_purge_on_wipe_tower.at(i),
                cools: *t.filament_cooling_moves.at(i),
                soluble: if own == 0 { *f.filament_soluble.at(i) } else { i != own as usize - 1 } as i32,
                temperature: *f.temperature.at(i),
                first_temperature: *f.first_layer_temperature.at(i),
                rams: *f.filament_multitool_ramming.at(i) as i32,
            };
            out.material(&m, f.filament_type.at(i).as_bytes(), t.filament_ramming_parameters.at(i).as_bytes());
        }
        out
    }
    /// `mark_wiping_extrusions`: has the new nozzle print infill and objects to be cleaned, and gives what is left to clean
    fn clean(&mut self, level: &mut crate::nozzles::Level, [from, to]: [u32; 2], volume: f32) -> f32 {
        let f = &self.job.fixed;
        let dissolves = |n: u32| *f.filament_soluble.at(n as usize);
        if !level.may_clean || volume <= 0.0 || dissolves(from) || dissolves(to) {
            return if 0.0 < volume { volume } else { 0.0 };
        }
        let mut left = volume;
        let mut objects: Vec<usize> = (0..self.made.len()).collect();
        let whole = |o: &print::Object| o.set.wipe_into_objects;
        sort(&mut objects, |a, b| whole(&self.made[*a]) && !whole(&self.made[*b]));
        // Those that are only there to clean nozzles come first, then infill that comes after walls.
        for second in [false, true] {
            for i in &objects {
                let o = &mut self.made[*i];
                if !second && !o.set.wipe_into_objects {
                    break;
                }
                let copies = o.copies.len();
                let Some(k) = o.layer_at(level.z) else { continue };
                for copy in 0..copies {
                    for r in &mut o.layers[k].regions {
                        let set = &self.job.regions[r.which];
                        if !set.wipe_into_infill && !o.set.wipe_into_objects {
                            continue;
                        }
                        let infill = !o.set.wipe_into_objects && set.wipe_into_infill;
                        let after = infill && !f.infill_first && !level.before(level.wall_nozzle(set), to);
                        let fills = (f.infill_first != second || infill) && !after;
                        let walls = o.set.wipe_into_objects && f.infill_first == second;
                        for (yes, all) in [(fills, &mut r.fills), (walls, &mut r.walls)] {
                            let Part::All(all, ..) = all else { continue };
                            for p in all.iter_mut().filter(|_| yes) {
                                let some = volume_of(p);
                                if level.may(p, f, &o.set, set) && some > 0.0 && give(p, copy, copies, to) {
                                    level.cleans = true;
                                    left -= some as f32;
                                    if left <= 0.0 {
                                        return 0.0;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        left
    }
    /// `ensure_perimeters_infills_order`: what could have cleaned a nozzle but did not is printed by one that is there anyway
    fn clean_rest(&mut self, level: &mut crate::nozzles::Level) {
        if !level.may_clean {
            return;
        }
        let f = &self.job.fixed;
        let firm = |n: &&u32| !*f.filament_soluble.at(**n as usize);
        let first = level.nozzles.iter().find(firm).map_or(NONE, |n| *n);
        let last = level.nozzles.iter().rev().find(firm).map_or(NONE, |n| *n);
        for o in &mut self.made {
            let copies = o.copies.len();
            let Some(k) = o.layer_at(level.z) else { continue };
            for copy in 0..copies {
                for r in &mut o.layers[k].regions {
                    let set = &self.job.regions[r.which];
                    if !set.wipe_into_infill && !o.set.wipe_into_objects {
                        continue;
                    }
                    let fills = f.infill_first
                        || o.set.wipe_into_objects
                        || level.before(level.wall_nozzle(set), last)
                        || !level.nozzles.contains(&level.infill_nozzle(set));
                    let (a, b) = if f.infill_first { (first, last) } else { (last, first) };
                    for (yes, all, to) in [(fills, &mut r.fills, a), (true, &mut r.walls, b)] {
                        let Part::All(all, ..) = all else { continue };
                        for p in all.iter_mut().filter(|_| yes) {
                            if level.may(p, f, &o.set, set) && give(p, copy, copies, to) {
                                level.cleans = true;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Skirt and brim, and the outline of all that is on the first layer
    fn around(&mut self) -> Result<(), Trouble> {
        let f = self.job.fixed.clone();
        if f.has_skirt() && f.draft_shield != 0 {
            self.make_skirt()?;
        }
        if self.objects.iter().any(|o| o.source.brim) {
            let area = self.make_brim()?;
            let mut all = self.islands()?;
            area.iter().for_each(|p| all.push(p));
            self.hull = with(|t| t.fill(&all, Fill::NonZero)).points;
        }
        if f.has_skirt() && f.draft_shield == 0 {
            self.make_skirt()?;
        }
        self.hull.extend(&self.skirt_edge);
        if self.hull.is_empty() {
            self.hull = self.islands()?.points;
        }
        self.hull.extend(self.corners());
        self.hull = hull_of(std::mem::take(&mut self.hull));
        Ok(())
    }
    /// `brim_flow` and `skirt_flow`
    fn flow_around(&self, nozzle: i32) -> Result<Flow, Trouble> {
        let f = &self.job.fixed;
        let mut width = f.first_layer_extrusion_width;
        for w in [self.job.regions[0].perimeter_extrusion_width, self.made[0].set.extrusion_width] {
            if width.value == 0.0 {
                width = w;
            }
        }
        let height = f.first_layer_height.value as f32;
        let nozzle = *f.nozzle_diameter.at((nozzle as usize).wrapping_sub(1)) as f32;
        let wide = if !width.percent && width.value == 0.0 { 1.125 * nozzle } else { width.of(height as f64) as f32 };
        Ok(Flow::new(wide, height, nozzle)?)
    }
    fn skirt_flow(&self) -> Result<Flow, Trouble> {
        self.flow_around(self.made[0].set.support_material_extruder)
    }
    /// `_make_skirt`
    fn make_skirt(&mut self) -> Result<(), Trouble> {
        let f = self.job.fixed.clone();
        let mut top = 0.0;
        for o in &self.made {
            let n = if f.endless_skirt() { o.layers.len() } else { o.layers.len().min(f.skirt_height as usize) };
            let z = o.layers[n - 1].z;
            top = if top < z { z } else { top };
        }
        let mut points = vec![];
        for (o, made) in self.objects.iter().zip(&self.made) {
            let mut own = vec![];
            for l in o.layers.iter().take_while(|l| l.z <= top) {
                l.shape.each().for_each(|r| own.extend(l.shape.shape.get(r.start)));
            }
            for l in made.supports.iter().take_while(|l| l.z <= top) {
                l.support.iter().for_each(|s| s.0.lines(&mut |l| own.extend(&l.points)));
            }
            made.copies.iter().for_each(|c| points.extend(own.iter().map(|p| moved(*p, c.at))));
        }
        points.extend(self.corners());
        if f.draft_shield == 0 {
            points.extend(&self.hull);
        }
        if points.len() < 3 {
            return Ok(());
        }
        let flow = self.skirt_flow()?;
        let volume = flow.volume()?;
        let per_mm = |n: &u32| {
            let n = *n as usize;
            let d = *f.filament_diameter.at(n);
            let each = *f.extrusion_multiplier.at(n);
            volume * if f.use_volumetric_e { each } else { each / (d * d * 0.25 * PI) }
        };
        let each: Vec<f64> = self.used.iter().map(per_mm).collect();
        let how = Skirt {
            count: f.skirts as usize,
            apart: f.skirt_distance,
            spacing: flow.spacing,
            least: f.min_skirt_length,
            flow: &each,
        };
        let (rings, edge) = brim::skirt(&points, &how);
        let how = self.first_line(&flow)?;
        self.skirt.extend(rings.iter().map(|r| ring(r, how)));
        self.skirt_edge.extend(edge.points);
        Ok(())
    }
    fn first_line(&self, flow: &Flow) -> Result<How, Trouble> {
        let height = self.job.fixed.first_layer_height.value as f32;
        Ok(How { height, ..flow.how(print::SKIRT, -1)? })
    }
    /// The brim, and where it is
    fn make_brim(&mut self) -> Result<Shape, Trouble> {
        let f = self.job.fixed.clone();
        let flow = self.flow_around(self.job.regions[0].perimeter_extruder)?;
        let mut near = false;
        let mut objects = vec![];
        for (o, made) in self.objects.iter().zip(&self.made) {
            let s = &made.set;
            near |= matches!(s.brim_type, 1 | 3) && f.skirt_distance < s.brim_width;
            let first: Vec<Shape> = o.layers[0].parts.iter().map(|p| p.slices.islands.shape.clone()).collect();
            objects.push(brim::Object {
                place: brim::Where::of(s.brim_type),
                width: s.brim_width,
                apart: s.brim_separation,
                some: made.brim,
                at: made.copies.iter().map(|c| c.at).collect(),
                layer: brim::bottom(&first),
            });
        }
        let ring_of = |p: &Part| match p {
            Part::Loop(l) => l.iter().flat_map(|l| &l.points[..l.points.len() - 1]).copied().collect(),
            _ => vec![],
        };
        let skirt = match &self.skirt[..] {
            [first, .., last] | [first @ last] if near && f.draft_shield != 0 => {
                Some(([ring_of(last), ring_of(first)], self.skirt_flow()?.spacing))
            }
            _ => None,
        };
        let how = Brim {
            spacing: flow.spacing,
            spacing_nm: whole32(scale(flow.spacing as f64)),
            resolution: scale(f.gcode_resolution),
            skirt,
        };
        let made = brim::brim(&objects, &how);
        let how = self.first_line(&flow)?;
        self.brim = made
            .lines
            .iter()
            .zip(&made.rings)
            .map(|(p, r)| {
                let line = Line { points: p.to_vec(), id: 0, how, over: None };
                if *r != 0 {
                    Part::Loop(vec![line])
                } else {
                    Part::One(line, true)
                }
            })
            .collect();
        Ok(made.area)
    }
    /// `first_layer_islands`: where objects and their supports are on the bed
    fn islands(&self) -> Result<Shape, Trouble> {
        let mut out = Shape::default();
        for (o, made) in self.objects.iter().zip(&self.made) {
            let l = &o.layers[0].shape;
            let mut own = Shape::default();
            l.each().for_each(|r| own.push(l.shape.get(r.start)));
            if let Some((p, _)) = made.supports.first().and_then(|l| l.support.as_ref()) {
                for l in p.all() {
                    let how = l.how;
                    let flow = if how.role & role::BRIDGE != 0 {
                        Flow::round(how.width, 0.0)
                    } else {
                        Flow::new(how.width, how.height, 0.0)?
                    };
                    let by = 0.5f32 * flow.spacing_nm() as f32 + (EPSILON / 0.000001) as f32;
                    with(|t| t.around(&l.points, by)).iter().for_each(|p| own.push(p));
                }
            }
            for c in &made.copies {
                for p in own.iter() {
                    out.push(&p.iter().map(|p| moved(*p, c.at)).collect::<Vec<_>>());
                }
            }
        }
        Ok(out)
    }
    /// `first_layer_wipe_tower_corners`
    fn corners(&self) -> Vec<Pt> {
        let (j, t) = (&self.job, &self.tower);
        if !j.has_tower() || t.changes.is_empty() {
            return vec![];
        }
        let brim = t.brim as f64;
        let width = j.tower.wipe_tower_width;
        let (w, d) = (width + (2.0 * t.brim) as f64, (t.depth + 2.0 * t.brim) as f64);
        let (x, y) = (-brim, -brim);
        let mut all = vec![[x, y], [x + w, y], [x + w, y + d], [x, y + d]];
        let middle = [(all[0][0] + all[2][0]) / 2.0, (all[0][1] + all[2][1]) / 2.0];
        let (r, wide) = tower::cone(width, t.height as f64, t.depth as f64, j.tower.wipe_tower_cone_angle);
        let r = r + brim;
        let mut turn = 0.0;
        while turn < 2.0 * PI {
            all.push([middle[0] + r * (cos(turn) / wide), middle[1] + r * sin(turn)]);
            turn += PI / 20.0;
        }
        let by = PI * j.turn / 180.0;
        let (s, c) = (sin(by), cos(by));
        let at = |p: [f64; 2]| {
            let (x, y) = (c * p[0] - s * p[1] + j.at[0], s * p[0] + c * p[1] + j.at[1]);
            Pt::new(whole32(scale(x).round()), whole32(scale(y).round()))
        };
        all.into_iter().map(at).collect()
    }

    /// All that its G-code is made from. What is wrong if there is nothing to print
    pub fn print(&mut self) -> Result<Print, Trouble> {
        let f = self.job.fixed.clone();
        let runs = self.runs()?;
        let labels = self.labels();
        for i in 0..self.made.len() {
            let seams = self.seams(i)?;
            self.made[i].seams = Some(seams);
        }
        let tower = (runs[0].1.only.is_none() && self.job.has_tower() && self.order.has_tower())
            .then(|| std::mem::take(&mut self.tower))
            .and_then(|t| {
                Some(print::Tower {
                    at: self.job.at,
                    turn: self.job.turn,
                    priming: t.priming,
                    changes: t.changes,
                    last: t.last?,
                    used: t.used,
                })
            });
        let of = |n: &[u32]| n.iter().map(|n| *n as usize).collect::<Vec<_>>();
        let nozzles = if f.complete_objects { self.used.clone() } else { sorted(runs[0].0.all.clone()) };
        self.told = Told {
            all: runs[0].0.all.clone(),
            nozzles: nozzles.clone(),
            runs: runs.iter().map(|r| [r.1.first as u32, r.0.swaps() as u32]).collect(),
            layers: self.count(),
            tallest: self.made.iter().map(|o| o.layers.len()).max().unwrap_or(0),
            tower: tower.is_some(),
        };
        let widths = if self.job.tower.binary_gcode { vec![] } else { self.widths()? };
        let skirt_flow = self.skirt_flow()?;
        let bed = self.job.tower.bed_shape.0.iter().map(|p| Pt::new(whole32(scale(p[0])), whole32(scale(p[1]))));
        let mut out = Print {
            fixed: f,
            object: self.job.object.clone(),
            region: self.job.region.clone(),
            regions: self.job.regions.clone(),
            objects: std::mem::take(&mut self.made),
            skirt: std::mem::take(&mut self.skirt),
            brim: std::mem::take(&mut self.brim),
            skirt_flow,
            tower,
            labels,
            runs: runs.into_iter().map(|r| r.1).collect(),
            nozzles: of(&nozzles),
            widths,
            used: of(&self.used),
            bed: bed.collect(),
            lines: 0,
        };
        out.number();
        self.objects.clear();
        Ok(out)
    }
    /// What is printed in one go, with the nozzles for it
    fn runs(&mut self) -> Result<Vec<(Order, Run)>, Trouble> {
        let empty = || Trouble::Say("No extrusions were generated for objects.".into());
        let run = |o: &Order, only, first: u32| {
            let tools = |l: &crate::nozzles::Level| Tools {
                z: l.z,
                nozzles: l.nozzles.iter().map(|n| *n as usize).collect(),
                instead: l.instead as usize,
                for_color: l.for_color as usize,
                skirt: l.skirt,
                tower: l.tower,
                cleans: l.cleans,
                custom: l.code.map(|k| {
                    let c = &self.job.codes[k];
                    Custom { kind: c.kind, nozzle: c.nozzle, color: c.color.clone(), text: c.text.clone() }
                }),
            };
            Run { layers: o.levels.iter().map(tools).collect(), only, first: first as usize }
        };
        if !self.job.fixed.complete_objects {
            let mut o = self.order.clone();
            o.codes(&self.about());
            let Some(last) = o.all.last() else { return Err(empty()) };
            let back = self.job.has_tower() && o.has_tower() && !self.job.fixed.single_extruder_multi_material_priming;
            let first = if back { *last } else { o.first };
            let made = run(&o, None, if first == NONE { 0 } else { first });
            self.order = o.clone();
            return Ok(vec![(o, made)]);
        }
        // `sort_object_instances_by_model_order`
        let mut all: Vec<(usize, usize)> = vec![];
        for (i, t) in self.job.things.iter().enumerate() {
            all.extend((0..t.copies.len()).map(|k| (i, k)));
        }
        all.sort_by_key(|(i, k)| {
            let c = &self.job.things[*i].copies[*k];
            (c.object, c.copy)
        });
        let about = self.about();
        let of = |i: usize, first: u32| Order::of_object(&about, &self.made[i], first);
        let mut from = 0;
        let mut now = loop {
            let Some(c) = all.get(from) else { return Err(empty()) };
            let o = of(c.0, NONE);
            if o.first != NONE {
                break o;
            }
            from += 1;
        };
        let (mut first, mut last, mut before) = (now.first, now.last, all[from].0);
        let mut out = vec![];
        for (i, k) in &all[from..] {
            if *i != before || now.first != last {
                now = of(*i, last);
                if now.first == NONE {
                    continue;
                }
                (first, last) = (now.first, now.last);
            }
            out.push((now.clone(), run(&now, Some((*i, *k)), first)));
            before = *i;
        }
        self.order = out[0].0.clone();
        Ok(out)
    }
    /// How many layers a display on the printer is told
    fn count(&self) -> usize {
        if !self.job.fixed.complete_objects {
            return self.order.levels.len();
        }
        let heights = |o: &print::Object| {
            let zs: BTreeSet<u64> = o.layers.iter().chain(&o.supports).map(|l| l.z.to_bits()).collect();
            zs.len() * o.copies.len()
        };
        self.made.iter().map(heights).sum()
    }
    /// How wide lines are in each region, for the start of the file
    fn widths(&self) -> Result<Vec<Vec<f32>>, Trouble> {
        let f = &self.job.fixed;
        let first = &self.objects[0].source;
        let height = first.set.layer_height;
        let held = self.objects.iter().any(|o| o.source.set.has_support() || o.source.set.raft_layers > 0);
        let one = |r: &OfRegion| {
            let mut out = vec![];
            for what in [For::Outer, For::Inner, For::Sparse, For::Solid, For::Top] {
                out.push(first.flow_of(r, what, height, false)?.width);
            }
            out.push(if held { first.support_width()?.width } else { -1.0 });
            let wide = f.first_layer_extrusion_width.value > 0.0;
            out.push(if wide { first.flow_of(r, For::Inner, f.first_layer_height.value, true)?.width } else { -1.0 });
            Ok(out)
        };
        self.job.regions.iter().map(one).collect()
    }
    /// `Placer::init` for one object
    fn seams(&self, i: usize) -> Result<Arc<Placed>, Trouble> {
        use seams::Where::*;
        let (o, made, job) = (&self.objects[i], &self.made[i], &self.job);
        let place = [Random, Nearest, Aligned, Rear][made.set.seam_position as usize];
        let body = |m: &Mesh| sight::Body { corners: m.corners.to_vec(), faces: m.faces.to_vec() };
        let volume = |b: &crate::object::Body| sight::Volume {
            body: body(&b.mesh),
            place: b.own,
            cuts: b.kind == Kind::Negative,
        };
        let solid = |b: &&crate::object::Body| matches!(b.kind, Kind::Part | Kind::Negative);
        let paint =
            |k: usize| seams::paint(job.things[i].seams.iter().map(|(p, m)| body(&m[k]).moved(p)).collect::<Vec<_>>());
        let mut layers = vec![];
        let mut counts = vec![];
        for (k, (l, m)) in o.layers.iter().zip(&made.layers).enumerate() {
            let (mut islands, mut walls) = (Islands::default(), vec![]);
            for (n, i) in l.islands.iter().flatten().enumerate() {
                islands.append(&i.outline);
                let width = o.flow(k, i.region, For::Outer)?.width as f64;
                for p in m.regions[i.region].walls.some()[i.walls.clone()].iter().flat_map(Part::some) {
                    if !is::outer_wall(p.role()) {
                        continue;
                    }
                    let all: Vec<_> = p.all().iter().map(|l| (&l.points[..], is::bridge(l.how.role))).collect();
                    let kind = match p {
                        Part::Loop(_) => seam_points::Kind::Loop,
                        Part::Row(_) => seam_points::Kind::Row,
                        _ => seam_points::Kind::Path,
                    };
                    walls.push(Wall::new(n as u32, width, kind, &all));
                }
            }
            let count = |p: &Part| if let Part::All(all, ..) = p { all.len() } else { 1 };
            counts.push(m.regions.iter().flat_map(|r| r.walls.some()).map(count).sum::<usize>() as u32);
            layers.push(seam_points::Layer {
                height: l.height,
                z: l.slice_z,
                below: if k == 0 { Below::Nothing } else { Below::Last },
                slices: l.shape.shape.clone(),
                islands,
                walls,
            });
        }
        let object = seams::Object {
            place,
            turn: o.source.place,
            volumes: if place == Aligned { o.source.bodies.iter().filter(solid).map(volume).collect() } else { vec![] },
            painted: seam_points::Painted { wanted: paint(0), unwanted: paint(1) },
            layers,
            counts,
            foot: job.foot,
            staggered: job.staggered,
            thick_bridges: made.set.thick_bridges,
        };
        Ok(Arc::new(Placed::new(object)))
    }
    /// `LabelObjects::init`: names of all copies, and where they are
    fn labels(&mut self) -> Vec<Label> {
        let f = self.job.fixed.clone();
        if f.gcode_label_objects == 0 {
            return vec![];
        }
        let mut all: Vec<(usize, usize, usize)> = vec![];
        for (i, t) in self.job.things.iter().enumerate() {
            all.extend(t.copies.iter().enumerate().map(|(k, c)| (c.object, i, k)));
        }
        all.sort_by_key(|a| a.0);
        let mut out: Vec<Label> = vec![];
        for (id, (object, i, k)) in all.iter().enumerate() {
            let c = &self.job.things[*i].copies[*k];
            let many = all.iter().filter(|a| a.0 == *object).count() > 1;
            let mut name = self.made[*i].name.clone();
            if name.len() > 60 {
                name.truncate((0..=60).rev().find(|n| name.is_char_boundary(*n)).unwrap_or(0));
                name.push_str("...");
            }
            if f.gcode_label_objects == 1 {
                name += &format!(" id:{object} copy {}", c.copy);
            } else {
                if many {
                    name += &format!(" (Instance {})", c.copy + 1);
                }
                if f.gcode_flavor == flavor::KLIPPER {
                    let banned = "\u{8}\t\n\u{b}\u{c}\r \"#%&'*-./:;<>\\";
                    name = name.chars().map(|c| if banned.contains(c) { '_' } else { c }).collect();
                }
            }
            let mut p = shadow(&self.objects[*i].source, &c.places);
            p.extend(p.first().copied());
            let mut p = douglas_peucker(&p, 50000.0);
            p.pop();
            let mm = |v: i32| (v as f32 * 0.000001f32) as f64;
            let m = middle(&p);
            let each: Vec<String> = p.iter().map(|p| format!("[{:.3},{:.3}]", mm(p.x), mm(p.y))).collect();
            out.push(Label {
                name,
                center: format!("{:.3},{:.3}", mm(m.x), mm(m.y)),
                polygon: format!("[{}]", each.join(",")),
                id: id as i32,
            });
            self.made[*i].copies[*k].label = id;
        }
        out
    }
}
/// `ExtrusionEntity::total_volume`
fn volume_of(p: &Part) -> f64 {
    let of = |l: &Line| l.how.volume * (l.points.windows(2).fold(0.0, |a, w| a + gap2(w[1], w[0]).sqrt()) * 0.000001);
    match p {
        Part::One(l, _) => of(l),
        Part::Row(l) | Part::Loop(l) => l.iter().fold(0.0, |a, l| a + of(l)),
        Part::All(all, ..) => all.iter().fold(0.0, |a, p| a + volume_of(p)),
    }
}
/// Has a nozzle print a part of one copy, unless another one does already
fn give(p: &mut Part, copy: usize, copies: usize, nozzle: u32) -> bool {
    let Part::All(.., over) = p else { return false };
    if over.get(copy).is_some_and(|n| *n != -1) {
        return false;
    }
    over.resize(copies, -1);
    over[copy] = nozzle as i32;
    true
}
fn ring(p: &[Pt], how: How) -> Part {
    let mut points = p.to_vec();
    points.extend(p.first());
    Part::Loop(vec![Line { points, id: 0, how, over: None }])
}
/// `instance_outline`: the outline of the shadow of a copy, or a hull around it if that is in several pieces
fn shadow(s: &Source, places: &[Place]) -> Vec<Pt> {
    let mut all = Islands::default();
    for (b, place) in s.bodies.iter().zip(places) {
        if !matches!(b.kind, Kind::Part | Kind::Negative) {
            continue;
        }
        let [top, bottom] = slices::slabs(&b.mesh, &[-1e10, 1e10], place, true, true);
        with(|t| {
            let mut one = |s: &Shape| {
                let each = s.iter().map(|p| Shape { points: p.to_vec(), ends: vec![p.len() as u32] });
                each.fold(Shape::default(), |a, p| t.cut(Op::Union, &a, &p, Fill::NonZero))
            };
            let (top, bottom) = (one(&top[0]), one(&bottom[1]));
            let own = t.cut(Op::Union, &top, &bottom, Fill::NonZero);
            if b.kind == Kind::Part {
                all = t.cut_ex(Op::Union, &all.shape, &own, Fill::NonZero);
            } else {
                all = t.diff_ex(&all.shape, &own);
            }
        });
    }
    let mut each = all.each();
    if let (Some(r), None) = (each.next(), each.next()) {
        return all.shape.get(r.start).to_vec();
    }
    let mut points = vec![];
    for (b, place) in s.bodies.iter().zip(places).filter(|b| b.0.kind == Kind::Part) {
        let m = place.map(|r| r.map(|v| v as f32));
        let to = |i: i32| {
            let v = b.mesh.corners[i as usize];
            m.map(|r| r[3] + ((r[0] * v[0] + r[1] * v[1]) + r[2] * v[2]))
        };
        let mut add =
            |x: f32, y: f32| points.push(Pt::new(whole32((x / 0.000001f32) as f64), whole32((y / 0.000001f32) as f64)));
        for face in b.mesh.faces {
            let [a, b, c] = face.map(to);
            for [p, q] in [[c, a], [a, b], [b, c]] {
                if p[2] < 0.0 && q[2] > 0.0 || q[2] < 0.0 && p[2] > 0.0 {
                    let t = (0.0 - p[2]) / (q[2] - p[2]);
                    add(p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t);
                }
                if q[2] >= 0.0 {
                    add(q[0], q[1]);
                }
            }
        }
    }
    hull_of(points)
}
/// `Polygon::centroid`
fn middle(p: &[Pt]) -> Pt {
    let (mut area, mut x, mut y) = (0.0, 0.0, 0.0);
    if p.len() >= 3 {
        let mut a = p[p.len() - 1];
        for b in p {
            let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
            let v = ax * by - ay * bx;
            area += v;
            x += (ax + bx) * v;
            y += (ay + by) * v;
            a = *b;
        }
    }
    Pt::new(whole32((x / (3.0 * area)).round()), whole32((y / (3.0 * area)).round()))
}
