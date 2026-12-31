//! From a print to its G-code: PrusaSlicer's `GCodeGenerator::_do_export` and `process_layer`

use std::sync::{Mutex, OnceLock};

use crate::clipper::Pt;
use crate::config::{flavor, Fixed, NOTHING};
use crate::cooling::{set_fan, Fan};
use crate::curled::Curled;
use crate::fitted::Known;
use crate::lifts::{self, Obstacles};
use crate::ops::Islands;
use crate::order;
use crate::print::{extent, is, Custom, Extent, Object, Part, Print, Tools, MIXED};
use crate::text::general;
use crate::turns::{first, first_copy, Knowns, OfCopy, Slot, Which};
use crate::writer::EPSILON;
use crate::writing::{end_line, key, nm, Gen, Host, Kind, Var, Where};
use boostvoronoi::utils::sort::sort;

type Out<T> = Result<T, String>;
/// Pieces of G-code in the order to write them, and whether the user's own replacements are for them
pub type Pieces = Vec<(bool, String)>;
/// What is printed at one height
struct Level {
    z: f64,
    slots: Vec<Slot>,
}
struct Run {
    levels: Vec<Level>,
    /// The lines of each layer, once they are made of arcs
    known: Vec<OnceLock<Known>>,
}
/// A layer of G-code
#[derive(Default)]
pub struct Made {
    pub text: String,
    pub id: usize,
    pub spiral: bool,
    /// Whether what comes next is a layer of its own for the cooling
    pub flush: bool,
}
/// What went into a print
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Totals {
    pub filament: f64,
    pub volume: f64,
    pub weight: f64,
    pub cost: f64,
    pub tower_filament: f64,
    pub tower_weight: f64,
    pub tower_cost: f64,
    pub highest: f64,
}
pub struct Export<'a> {
    runs: Vec<Run>,
    known: Known,
    /// Which copy comes when, if all are printed together
    order: Vec<(usize, usize)>,
    gen: Mutex<Gen<'a>>,
    tolerance: f64,
    percent: f64,
    print: &'a Print,
}

/// `ObjectLayerToPrint::print_z`
fn height(o: &Object, s: &Slot) -> f64 {
    match (s.layer.map(|i| o.layers[i].z), s.support.map(|i| o.supports[i].z)) {
        (Some(a), Some(b)) => 0.5 * (a + b),
        (a, b) => a.or(b).unwrap_or(0.0),
    }
}
/// `collect_layers_to_print`, for one object
fn levels(print: &Print, object: usize, host: &dyn Host) -> Out<Vec<Slot>> {
    let o = &print.objects[object];
    let mut out: Vec<Slot> = vec![];
    let mut gaps = vec![];
    let (mut i, mut k) = (0, 0);
    let mut last: Option<f64> = None;
    while i < o.layers.len() || k < o.supports.len() {
        let mut s =
            Slot { object, layer: (i < o.layers.len()).then_some(i), support: (k < o.supports.len()).then_some(k) };
        if let (Some(a), Some(b)) = (s.layer, s.support) {
            let (a, b) = (o.layers[a].z, o.supports[b].z);
            if a < b - EPSILON {
                s.support = None;
            } else if b < a - EPSILON {
                s.layer = None;
            }
        }
        i += s.layer.is_some() as usize;
        k += s.support.is_some() as usize;
        out.push(s);
        let own = s.layer.is_some_and(|i| o.layers[i].has_plastic());
        let some = own || s.support.is_some_and(|k| o.supports[k].has_plastic());
        if out.len() == 1 && !some {
            return Err(format!("There is an object with no extrusions in the first layer.\nObject name: {}", o.name));
        }
        let z = height(o, &s);
        if some {
            let top = o.set.support_material_contact_distance;
            let bottom = o.set.support_material_bottom_contact_distance;
            let gap = if s.support.is_some() && bottom != 0.0 { bottom } else { top };
            let l = s.layer.map(|i| &o.layers[i]).or(s.support.map(|k| &o.supports[k]));
            let below = last.unwrap_or(0.0);
            let most = below + l.map_or(0.0, |l| l.height) + if 0.0 < gap { gap } else { 0.0 };
            if z > most + 2.0 * EPSILON {
                gaps.push((below, z));
            }
            last = Some(z);
        }
    }
    if !gaps.is_empty() {
        let mut s = String::new();
        for (a, b) in gaps.iter().take(3) {
            s += &format!("Empty layer between {} and {}.\n", general(*a), general(*b));
        }
        if gaps.len() > 3 {
            s.push_str("(Some lines not shown)\n");
        }
        s += &format!(
            "\nObject name: {}\n\nMake sure the object is printable. This is usually caused by negligibly small extrusions or by a faulty model. Try to repair the model or change its orientation on the bed.",
            o.name
        );
        host.warn(true, &s);
    }
    Ok(out)
}
/// The same for all objects together
fn together(print: &Print, host: &dyn Host) -> Out<Vec<Level>> {
    let mut all = vec![];
    for i in 0..print.objects.len() {
        all.extend(levels(print, i, host)?.into_iter().map(|s| (height(&print.objects[i], &s), s)));
    }
    sort(&mut all, |a, b| a.0 < b.0);
    let mut out = vec![];
    let mut i = 0;
    while i < all.len() {
        let most = all[i].0 + EPSILON;
        let n = 1 + all[i + 1..].iter().take_while(|a| a.0 <= most).count();
        let mut slots: Vec<Slot> =
            (0..print.objects.len()).map(|object| Slot { object, ..Default::default() }).collect();
        for (_, s) in &all[i..i + n] {
            slots[s.object] = *s;
        }
        out.push(Level { z: 0.5 * (all[i].0 + all[i + n - 1].0), slots });
        i += n;
    }
    Ok(out)
}
/// `autospeed_volumetric_limit`
fn volumetric(print: &Print) -> f64 {
    let mut least = f64::MAX;
    let mut any = false;
    let mut add = |v: f64| {
        if v >= 0.000001 {
            any = true;
            if v < least {
                least = v;
            }
        }
    };
    for o in &print.objects {
        for r in o.layers.iter().flat_map(|l| &l.regions) {
            let s = &print.regions[r.which];
            if [s.perimeter_speed, s.small_speed(), s.external_speed(), s.bridge_speed].contains(&0.0) {
                add(r.walls.least());
            }
            // The original asks for `over_bridge_speed` in a way that always gives 0, so this is always done.
            let some = r.fills.some().iter().filter(|p| p.role() != crate::print::as_a::IRONING);
            add(some.map(Part::least).fold(f64::MAX, f64::min));
        }
        let speed = o.set.support_material_speed;
        if speed == 0.0 || o.set.support_material_interface_speed.of(speed) == 0.0 {
            o.supports.iter().filter_map(|l| l.support.as_ref()).for_each(|s| add(s.0.least()));
        }
    }
    if !any {
        return 0.0;
    }
    let f = &print.fixed;
    let v = least * f.max_print_speed;
    if f.max_volumetric_speed > 0.0 && f.max_volumetric_speed < v {
        f.max_volumetric_speed
    } else {
        v
    }
}

impl<'a> Export<'a> {
    pub fn new(print: &'a Print, host: &'a dyn Host) -> Out<Export<'a>> {
        let f = &print.fixed;
        let mut runs = vec![];
        for r in &print.runs {
            let levels = match r.only {
                None => together(print, host)?,
                Some((o, _)) => {
                    let one = |s: Slot| Level { z: height(&print.objects[o], &s), slots: vec![s] };
                    levels(print, o, host)?.into_iter().map(one).collect()
                }
            };
            runs.push(Run { known: levels.iter().map(|_| OnceLock::new()).collect(), levels });
        }
        let arcs = f.arc_fitting != 0
            && !f.spiral_vase
            && f.max_volumetric_extrusion_rate_slope_negative == 0.0
            && f.max_volumetric_extrusion_rate_slope_positive == 0.0;
        let copies: Vec<(usize, usize)> =
            print.objects.iter().enumerate().flat_map(|(i, o)| (0..o.copies.len()).map(move |k| (i, k))).collect();
        let places: Vec<Pt> = copies.iter().map(|c| print.objects[c.0].copies[c.1].at).collect();
        let mut gen = Gen::new(print, host);
        gen.volumetric = volumetric(print);
        gen.set_nozzles(&print.nozzles);
        let mut out = Export {
            runs,
            known: Known::default(),
            order: order::points(&places, None).into_iter().map(|i| copies[i as usize]).collect(),
            tolerance: gen.resolution,
            percent: if arcs { 0.05 } else { 0.0 },
            gen: Mutex::new(gen),
            print,
        };
        let edges = print.skirt.iter().chain(&print.brim).flat_map(Part::all);
        out.known.add(edges, out.tolerance, out.percent);
        Ok(out)
    }
    pub fn count(&self, run: usize) -> usize {
        self.runs[run].levels.len()
    }
    fn gen(&self) -> std::sync::MutexGuard<'_, Gen<'a>> {
        self.gen.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// What changes the nozzle, up to its number
    pub fn change(&self) -> &'static str {
        self.gen().w.change_prefix()
    }
    /// Where the nozzle is
    pub fn at(&self) -> [f64; 3] {
        self.gen().w.at
    }
    /// Makes arcs of the lines of a layer. That can be done for several at once.
    pub fn fit(&self, run: usize, k: usize) {
        let r = &self.runs[run];
        r.known[k].get_or_init(|| {
            let mut out = Known::default();
            for s in &r.levels[k].slots {
                let o = &self.print.objects[s.object];
                let layer = s.layer.map(|i| &o.layers[i]);
                let parts = layer.into_iter().flat_map(|l| &l.regions).flat_map(|r| [&r.walls, &r.fills]);
                out.add(parts.flat_map(Part::all), self.tolerance, self.percent);
                let support = s.support.and_then(|i| o.supports[i].support.as_ref());
                out.add(support.into_iter().flat_map(|s| s.0.all()), self.tolerance, self.percent);
            }
            out
        });
    }
    /// All before the first layer
    pub fn begin(&self, layer_count: u32) -> Pieces {
        let mut out: Pieces = vec![];
        let g = &mut *self.gen();
        let f = g.fixed.clone();
        g.layer_count = layer_count;
        for l in f.notes.split('\n') {
            out.push((false, format!("; {}\n", l.strip_suffix('\r').unwrap_or(l))));
        }
        out.push((false, "\n".into()));
        const NAMES: [&str; 7] = [
            "external perimeters",
            "perimeters",
            "infill",
            "solid infill",
            "top infill",
            "support material",
            "first layer",
        ];
        for w in &self.print.widths {
            for (name, w) in NAMES.iter().zip(w).filter(|w| *w.1 >= 0.0) {
                out.push((false, format!("; {name} extrusion width = {w:.2}mm\n")));
            }
            out.push((false, "\n".into()));
        }
        if f.remaining_times {
            out.push((false, ";_GP_FIRST_LINE_M73_PLACEHOLDER\n".into()));
        }
        let mut put = |s: String| out.push((true, s));
        limits(g, &mut put);
        put(self.header(g));
        let first = self.print.runs[0].first;
        let own = f.bed_temperature_extruder;
        let n = f.nozzle_diameter.0.len();
        let vars = [("first_layer_bed_temperature", {
            Var::All(n, if own > 0 { *f.first_layer_bed_temperature.at(own as usize - 1) } else { 0 })
        })];
        let vars = if own > 0 && own as usize <= n { &vars[..] } else { &[] };
        let start = g.code("start_gcode", &f.start_gcode, first, vars);
        heat_chamber(g, &start, *f.chamber_temperature.at(first), false, &mut put);
        heat_bed(g, &start, first, true, &mut put);
        heat_nozzles(g, &start, first, false, &mut put);
        put(";TYPE:Custom\n".into());
        put_line(start.clone(), &mut put);
        heat_nozzles(g, &start, first, true, &mut put);
        heat_chamber(g, &start, *f.chamber_minimal_temperature.at(first), true, &mut put);
        heat_chamber(g, &start, *f.chamber_temperature.at(first), false, &mut put);
        let mut s = String::new();
        g.w.preamble(&mut s);
        g.w.to_z(f.z_offset, "", &mut String::new());
        put(s);
        if self.print.tower.is_none() || !f.single_extruder_multi_material_priming {
            let mut s = String::new();
            g.change(first, 0.0, &mut s);
            put(s);
        }
        out
    }
    /// `all_objects_header`
    fn header(&self, g: &Gen) -> String {
        let mut out = String::new();
        if g.fixed.gcode_label_objects == 0 {
            return out;
        }
        out.push('\n');
        for l in &self.print.labels {
            if g.fixed.gcode_label_objects == 2 && g.fixed.is(&[flavor::KLIPPER]) {
                out += &format!("EXCLUDE_OBJECT_DEFINE NAME='{}' CENTER={} POLYGON={}\n", l.name, l.center, l.polygon);
            } else {
                g.start_label(l, true, &mut out);
                g.stop_label(l, &mut out);
            }
        }
        out.push('\n');
        out
    }
    /// What comes before the first layer of a run
    pub fn start(&self, run: usize) -> Out<Pieces> {
        let mut out: Pieces = vec![];
        let mut put = |s: String| out.push((true, s));
        let g = &mut *self.gen();
        let f = g.fixed.clone();
        let own = &self.print.runs[run];
        if let Some((o, c)) = own.only {
            g.origin_at(self.print.objects[o].copies[c].at);
            if run > 0 {
                g.second_done = false;
                g.marks = false;
                g.outside_once = true;
                let mut one = |f: &mut dyn FnMut(&mut String)| {
                    let mut s = String::new();
                    f(&mut s);
                    put(s);
                };
                one(&mut |s| g.retract_and_wipe(false, s));
                one(&mut |s| g.stop(s));
                let z = g.w.at[2];
                one(&mut |s| g.w.to_z_always(z, "ensure z position", s));
                let high = g.highest as f64;
                let high = if z < high { high } else { z };
                one(&mut |s| g.w.to_z_always(high, "ensure z position to clear all already printed objects", s));
                if let Some(l) = g.last {
                    let remark = "move to origin position for next object";
                    one(&mut |s| g.travel([l.x, l.y, nm(high)], [0, 0, nm(high)], 0, remark, false, false, s));
                }
                g.marks = true;
                g.straight_once = true;
                g.host.set("current_object_idx", run as i32);
                let code = g.code("between_objects_gcode", &f.between_objects_gcode, own.first, &[]);
                heat_bed(g, &code, own.first, false, &mut put);
                heat_nozzles(g, &code, own.first, false, &mut put);
                put_line(code, &mut put);
            }
            return Ok(out);
        }
        let levels = &self.runs[run].levels;
        if self.print.tower.is_some() && !levels.is_empty() {
            g.start_tower();
            g.w.at[2] = f.first_layer_height.value;
            if f.single_extruder_multi_material_priming {
                let mut s = String::new();
                g.prime(&mut s)?;
                put(s);
                let close = self.close_to_priming(levels[levels.len().min(2) - 1].z + EPSILON);
                if f.is(&[flavor::MARLIN_OLD, flavor::MARLIN]) {
                    let mut s = String::new();
                    g.retract_and_wipe(false, &mut s);
                    put(s);
                    put("M300 S800 P500\n".into());
                    put(if close { "M1 Remove priming towers and click button.\n" } else { "M1 S10\n" }.into());
                } else if close {
                    g.host.warn(
                        true,
                        "Your print is very close to the priming regions. Make sure there is no collision.",
                    );
                }
            }
        }
        Ok(out)
    }
    /// Whether the print, up to that height, is where the nozzles are primed
    fn close_to_priming(&self, z: f64) -> bool {
        let print = self.print;
        let mut all = Extent::default();
        print.brim.iter().chain(&print.skirt).for_each(|p| all.merge(extent(p)));
        for o in &print.objects {
            for l in o.layers.iter().take_while(|l| l.z <= z) {
                let mut own = Extent::default();
                l.regions.iter().flat_map(|r| [&r.walls, &r.fills]).for_each(|p| own.merge(extent(p)));
                if let Some(b) = own.0 {
                    for c in &o.copies {
                        let (x, y) = (c.at.x as f64 * 0.000001, c.at.y as f64 * 0.000001);
                        all.add([b[0] + x, b[1] + y, b[2] + x, b[3] + y]);
                    }
                }
            }
        }
        let Some(t) = &print.tower else { return false };
        let a = t.turn * std::f64::consts::PI / 180.0;
        let (s, c) = (crate::math::sin(a), crate::math::cos(a));
        let place = |p: [f32; 2]| {
            let (x, y) = (p[0] as f64, p[1] as f64);
            [c * x + -s * y + t.at[0], s * x + c * y + t.at[1]]
        };
        let around = |a: [f64; 2], b: [f64; 2], r: f64| {
            [a[0].min(b[0]) - r, a[1].min(b[1]) - r, a[0].max(b[0]) + r, a[1].max(b[1]) + r]
        };
        let lines = |c: &crate::print::Change, out: &mut Extent, place: &dyn Fn([f32; 2]) -> [f64; 2]| {
            for w in c.lines.windows(2).filter(|w| w[1].1 > 0.0) {
                out.add(around(place(w[0].0), place(w[1].0), 0.5 * w[1].1 as f64));
            }
        };
        for some in &t.changes {
            if some.first().is_some_and(|c| c.z as f64 > z) {
                break;
            }
            some.iter().for_each(|c| lines(c, &mut all, &place));
        }
        let mut prime = Extent::default();
        t.priming.iter().for_each(|c| lines(c, &mut prime, &|p| p.map(|v| v as f64)));
        let b = prime.0.unwrap_or_default();
        Extent(Some([b[0] - 0.5, b[1] - 0.5, b[2] + 0.5, b[3] + 0.5])).overlaps(&all)
    }
    /// `process_layer`, one after the other
    pub fn layer(&self, run: usize, k: usize) -> Out<Made> {
        self.fit(run, k);
        let r = &self.runs[run];
        let only = self.print.runs[run].only;
        let level = &r.levels[k];
        let tools = tools_at(&self.print.runs[run].layers, level.z);
        let empty = Known::default();
        let here = r.known[k].get().unwrap_or(&empty);
        let which: Vec<Which> = match only {
            Some((object, copy)) => vec![Which { slot: 0, object, copy }],
            None => {
                let some = |s: &Slot| s.layer.is_some() || s.support.is_some();
                let all = self.order.iter().filter(|c| some(&level.slots[c.0]));
                all.map(|&(object, copy)| Which { slot: object, object, copy }).collect()
            }
        };
        let known = Knowns { here, all: &self.known };
        let g = &mut *self.gen();
        if only.is_none() && tools.tower {
            g.next_tower_layer();
        }
        g.whole_layer(&level.slots, tools, &which, &known, k + 1 == r.levels.len(), only.is_some())
    }
    /// All after the last layer, up to what it cost
    pub fn end(&self, plain: bool) -> Out<(Pieces, Totals)> {
        let g = &mut *self.gen();
        let f = g.fixed.clone();
        let mut out: Pieces = vec![];
        let mut put = |s: String| out.push((true, s));
        let mut s = String::new();
        g.stop(&mut s);
        put(std::mem::take(&mut s));
        if g.tower.is_some() {
            g.end_tower(&mut s)?;
            put(std::mem::take(&mut s));
        }
        g.retract_and_wipe(false, &mut s);
        put(std::mem::take(&mut s));
        let fan = match f.gcode_flavor {
            flavor::TEACUP => Fan::Teacup,
            flavor::MAKERWARE | flavor::SAILFISH => Fan::MakerWare,
            _ => Fan::Mach3,
        };
        set_fan(fan, f.gcode_comments, 0, &mut s);
        put(std::mem::take(&mut s));
        put(";TYPE:Custom\n".into());
        let vars = |id: usize| {
            [
                ("layer_num", Var::Whole(g.layer_index)),
                ("layer_z", Var::Number(g.w.at[2] - f.z_offset)),
                ("max_layer_z", Var::Number(g.highest as f64)),
                ("filament_extruder_id", Var::Whole(id as i32)),
            ]
        };
        let now = g.w.id().unwrap_or(0);
        let ids = if f.single_extruder_multi_material { now..now + 1 } else { 0..f.end_filament_gcode.0.len() };
        // They are what they were before the first of these.
        let all: Vec<_> = ids.clone().map(vars).collect();
        let last = vars(ids.end - 1);
        for (id, v) in ids.zip(all) {
            let code = g.code("end_filament_gcode", f.end_filament_gcode.at(id), id, &v);
            put_line(code, &mut put);
        }
        let code = g.code("end_gcode", &f.end_gcode, now, &last);
        put_line(code, &mut put);
        g.w.progress(g.layer_count, g.layer_count, true, &mut s);
        put(std::mem::take(&mut s));
        g.w.postamble(&mut s);
        put(std::mem::take(&mut s));
        if f.remaining_times {
            out.push((false, ";_GP_LAST_LINE_M73_PLACEHOLDER\n".into()));
        }
        let (text, totals) = self.totals(g);
        if plain {
            out.push((false, format!("; objects_info = {}\n", self.json())));
            out.push((false, text));
        }
        Ok((out, totals))
    }
    /// `all_objects_header_singleline_json`
    pub fn json(&self) -> String {
        let one = |l: &crate::print::Label| format!("{{\"name\":\"{}\",\"polygon\":{}}}", l.name, l.polygon);
        format!("{{\"objects\":[{}]}}", self.print.labels.iter().map(one).collect::<Vec<_>>().join(","))
    }
    /// `update_print_stats_and_format_filament_stats`
    fn totals(&self, g: &Gen) -> (String, Totals) {
        let share = g.fixed.used_filament_compensation;
        let used = self.print.tower.as_ref().and_then(|t| t.used.last());
        let mut t = Totals { highest: g.highest as f64, ..Totals::default() };
        // The text, and for how many nozzles it is
        let mut lines = ["mm", "cm3", "g"].map(|u| (format!("; filament used [{u}] = "), 0));
        let mut cost = ("; filament cost = ".to_string(), 0);
        let add = |to: &mut (String, usize), id: usize, v: f64| {
            while to.1 < id {
                to.0.push_str(if to.1 > 0 { ", 0" } else { "0" });
                to.1 += 1;
            }
            if to.1 > 0 {
                to.0.push_str(", ");
            }
            to.0 += &format!("{v:.2}");
            to.1 += 1;
        };
        for n in &g.w.nozzles {
            let more = used.map_or(0.0, |u| u.1[n.id]);
            let filament = n.used() + more as f64;
            let volume = n.volume() + if used.is_some() { more as f64 * n.section() } else { 0.0 };
            let weight = volume * n.density() * 0.001;
            let price = weight * n.cost() * 0.001;
            add(&mut lines[0], n.id, filament);
            add(&mut lines[1], n.id, volume * 0.001);
            if weight > 0.0 {
                t.weight += weight;
                add(&mut lines[2], n.id, weight);
                if price > 0.0 {
                    t.cost += price;
                    add(&mut cost, n.id, price);
                }
            }
            t.filament += filament;
            t.volume += volume;
            if used.is_some() {
                let own = volume - n.volume();
                t.tower_filament += (filament - n.used()) * share;
                t.tower_weight += own * n.density() * 0.001 * share;
                t.tower_cost += own * n.density() * 0.001 * n.cost() * 0.001 * share;
            }
        }
        if g.w.nozzles.is_empty() {
            return (String::new(), t);
        }
        let [a, b, c] = lines;
        let mut out = format!("{}\n{}", a.0, b.0);
        for l in [c, cost].iter().filter(|l| l.1 > 0) {
            out.push('\n');
            out.push_str(&l.0);
        }
        (out, t)
    }
}
/// `ToolOrdering::tools_for_layer`
fn tools_at(all: &[Tools], z: f64) -> &Tools {
    let far = |i: usize| (all[i].z - z).abs();
    let mut k = all.partition_point(|t| t.z < z - EPSILON).min(all.len() - 1);
    while k + 1 < all.len() && far(k + 1) < far(k) {
        k += 1;
    }
    &all[k]
}
fn put_line(mut s: String, put: &mut dyn FnMut(String)) {
    if !s.is_empty() {
        end_line(&mut s);
        put(s);
    }
}
/// `print_machine_envelope`
fn limits(g: &Gen, put: &mut dyn FnMut(String)) {
    let f = &g.fixed;
    if !f.emits_limits() {
        return;
    }
    let old = f.is(&[flavor::REPRAP]);
    let by = if old { 60.0 } else { 1.0 };
    let whole = |v: &crate::config::Each<f64>, by: f64| (v.0[0] * by + 0.5) as i32;
    put(format!(
        "M201 X{} Y{} Z{} E{} ; sets maximum accelerations, mm/sec^2\n",
        whole(&f.machine_max_acceleration_x, 1.0),
        whole(&f.machine_max_acceleration_y, 1.0),
        whole(&f.machine_max_acceleration_z, 1.0),
        whole(&f.machine_max_acceleration_e, 1.0)
    ));
    put(format!(
        "M203 X{} Y{} Z{} E{} ; sets maximum feedrates, {}\n",
        whole(&f.machine_max_feedrate_x, by),
        whole(&f.machine_max_feedrate_y, by),
        whole(&f.machine_max_feedrate_z, by),
        whole(&f.machine_max_feedrate_e, by),
        if old { "mm / min" } else { "mm / sec" }
    ));
    let prints = whole(&f.machine_max_acceleration_extruding, 1.0);
    let travels = whole(&f.machine_max_acceleration_travel, 1.0);
    let retracts = whole(&f.machine_max_acceleration_retracting, 1.0);
    put(match f.gcode_flavor {
        flavor::REPRAP => format!("M204 P{prints} T{travels} ; sets acceleration (P, T), mm/sec^2\n"),
        flavor::MARLIN_OLD => {
            format!("M204 S{prints} T{retracts} ; sets acceleration (S) and retract acceleration (R), mm/sec^2\n")
        }
        _ => format!(
            "M204 P{prints} R{retracts} T{travels} ; sets acceleration (P, T) and retract acceleration (R), mm/sec^2\n"
        ),
    });
    let jerk = [&f.machine_max_jerk_x, &f.machine_max_jerk_y, &f.machine_max_jerk_z, &f.machine_max_jerk_e]
        .map(|v| v.0[0] * by);
    let [x, y, z, e] = jerk;
    let (code, unit) = if old { ("M566", "mm/min") } else { ("M205", "mm/sec") };
    put(format!("{code} X{x:.2} Y{y:.2} Z{z:.2} E{e:.2} ; sets the jerk limits, {unit}\n"));
    if f.is(&[flavor::MARLIN]) {
        let mut s = String::new();
        g.w.deviation(f.machine_max_junction_deviation.0[0], &mut s);
        put(s);
    }
    if !old {
        put(format!(
            "M205 S{} T{} ; sets the minimum extruding and travel feed rate, mm/sec\n",
            whole(&f.machine_min_extruding_rate, 1.0),
            whole(&f.machine_min_travel_rate, 1.0)
        ));
    }
}
/// `strtol`: a number, and where it ends, or where it began if there is none
fn number(s: &[u8], at: usize) -> (i64, usize) {
    let c = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut i = at;
    while matches!(c(i), b' ' | 9..=13) {
        i += 1;
    }
    let minus = c(i) == b'-';
    if matches!(c(i), b'-' | b'+') {
        i += 1;
    }
    let from = i;
    let mut v = 0i64;
    while c(i).is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((c(i) - b'0') as i64);
        i += 1;
    }
    if i == from {
        (0, at)
    } else {
        (if minus { -v } else { v }, i)
    }
}
/// `custom_gcode_sets_temperature`: whether there is a code that sets it, and to what. -1 if that is not said
fn sets(code: &str, codes: [i64; 2], g10: bool) -> (bool, i32) {
    let s = code.as_bytes();
    let c = |i: usize| s.get(i).copied().unwrap_or(0);
    let blank = |mut i: usize| {
        while matches!(c(i), b' ' | b'\t') {
            i += 1;
        }
        i
    };
    let (mut found, mut to) = (false, -1);
    let mut i = 0;
    while c(i) != 0 {
        i = blank(i);
        if c(i) == b'M' || c(i) == b'G' && g10 {
            let is_g = c(i) == b'G';
            i += 1;
            let (n, end) = number(s, i);
            if if end != i && is_g { n == 10 } else { codes.contains(&n) } {
                i = end;
                found |= !is_g;
                while !matches!(c(i), b';' | b'\r' | b'\n' | 0) {
                    i = blank(i);
                    if c(i) == b'S' {
                        i = blank(i + 1);
                        let (v, end) = number(s, i);
                        if end > i {
                            (i, to, found) = (end, v as i32, true);
                        }
                    } else {
                        while !matches!(c(i), b' ' | b'\t' | b';' | b'\r' | b'\n' | 0) {
                            i += 1;
                        }
                    }
                }
            }
        }
        while !matches!(c(i), 0 | b'\r' | b'\n') {
            i += 1;
        }
        while matches!(c(i), b'\r' | b'\n') {
            i += 1;
        }
    }
    (found, to)
}
/// What a user's own G-code says, if it does
fn or(f: &Fixed, to: i32, by_code: i32) -> i32 {
    if f.autoemit_temperature_commands && (0..1000).contains(&by_code) {
        by_code
    } else {
        to
    }
}
fn heat_chamber(g: &Gen, code: &str, to: i32, wait: bool, put: &mut dyn FnMut(String)) {
    if to == 0 {
        return;
    }
    let (found, own) = sets(code, [141, 191], false);
    if g.fixed.autoemit_temperature_commands && !found {
        let mut s = String::new();
        g.w.heat_chamber(or(&g.fixed, to, own), wait, &mut s);
        put(s);
    }
}
fn heat_bed(g: &mut Gen, code: &str, first: usize, wait: bool, put: &mut dyn FnMut(String)) {
    let f = g.fixed.clone();
    let own = f.bed_temperature_extruder;
    let all = f.nozzle_diameter.0.len() as i32;
    let id = if own <= 0 || own > all { first } else { own as usize - 1 };
    let to = *f.first_layer_bed_temperature.at(id);
    let (found, by_code) = sets(code, [140, 190], false);
    let mut s = String::new();
    g.w.heat_bed(or(&f, to, by_code), wait, &mut s);
    if f.autoemit_temperature_commands && !found {
        put(s);
    }
}
fn heat_nozzles(g: &Gen, code: &str, first: usize, wait: bool, put: &mut dyn FnMut(String)) {
    let f = &g.fixed;
    if !f.autoemit_temperature_commands || sets(code, [104, 109], f.is(&[flavor::REPRAP])).0 {
        return;
    }
    let mut one = |id: usize, to: i32| {
        if to > 0 {
            let mut s = String::new();
            g.w.heat(to, wait, Some(id), &mut s);
            put(s);
        }
    };
    if f.single_extruder_multi_material {
        return one(first, *f.first_layer_temperature.at(first));
    }
    for &id in &g.print.used {
        let mut to = *f.first_layer_temperature.at(id);
        if f.ooze_prevention && id != first {
            let idle = *f.idle_temperature.at(id);
            to = if idle == NOTHING { to + f.standby_temperature_delta } else { idle };
        }
        one(id, to);
    }
}

impl Gen<'_> {
    fn spirals(&self, w: Where) -> bool {
        let (f, l) = (&self.fixed, self.at(w));
        let brim = self.print.objects.iter().any(|o| o.brim);
        (l.id > 0 || !brim)
            && l.id as i64 >= f.skirt_height as i64
            && !f.endless_skirt()
            && !l.regions.iter().any(|r| {
                self.print.regions[r.which].bottom_solid_layers as usize > l.id
                    || r.walls.count() > 1
                    || r.fills.count() > 0
            })
    }
    /// `process_layer`
    fn whole_layer(
        &mut self,
        slots: &[Slot],
        tools: &Tools,
        which: &[Which],
        known: &Knowns,
        last: bool,
        single: bool,
    ) -> Out<Made> {
        let f = self.fixed.clone();
        let own = slots.iter().find_map(|s| s.layer.map(|layer| Where { object: s.object, support: false, layer }));
        let supports =
            slots.iter().find_map(|s| s.support.map(|layer| Where { object: s.object, support: true, layer }));
        let raft = supports.is_some_and(|w| self.at(w).id < self.print.objects[w.object].rafts);
        let Some(w) = own.or(supports) else { return Err("A layer without anything".into()) };
        let layer = self.at(w);
        let mut made = Made { id: layer.id, flush: last, ..Made::default() };
        if tools.nozzles.is_empty() {
            return Ok(made);
        }
        let print_z = layer.z + f.z_offset;
        let first_layer = layer.id == 0;
        self.object = self.print.objects[w.object].set.clone();
        self.clipping = true;
        if f.spiral_vase && slots.len() == 1 && supports.is_none() {
            made.spiral = self.spirals(w);
            self.clipping = !made.spiral;
        }
        let height = if first_layer { print_z as f32 } else { print_z as f32 - self.z };
        let turns = self.sorted(slots, tools, which, known, first_layer)?;
        let Some(start) = first(&turns, f.infill_first) else { return Ok(made) };
        let start_z = print_z + (start.height as f64 - 1.0) * height as f64;
        let start = [start.at.x, start.at.y, nm(start_z)];
        let Some(one) = first_copy(&turns, which) else { return Err("A layer without an object".into()) };
        let shift = self.print.objects[one.0].copies[one.1].at;
        self.label[1] = Some(one);
        let out = &mut made.text;
        *out += &format!(";LAYER_CHANGE\n;Z:{}\n;HEIGHT:{}\n", general(print_z), general(height as f64));
        let before = self.z as f64;
        self.z = print_z as f32;
        if self.highest < self.z {
            self.highest = self.z;
        }
        self.height = height;
        let heights = |g: &Gen, more: i32| {
            [
                ("layer_num", Var::Whole(g.layer_index + more)),
                ("layer_z", Var::Number(print_z)),
                ("max_layer_z", Var::Number(g.highest as f64)),
            ]
        };
        if !first_layer && !f.before_layer_gcode.is_empty() {
            let vars = heights(self, 1);
            let id = self.w.id().unwrap_or(0);
            *out += &self.code("before_layer_gcode", &f.before_layer_gcode, id, &vars);
            out.push('\n');
        }
        let of = |s: &Slot| {
            let some = s.layer.map(|l| (false, l)).or(s.support.map(|l| (true, l)));
            some.map(|(support, layer)| Where { object: s.object, support, layer })
        };
        let next = (which[0].object, which[0].copy);
        if f.avoid_crossing_perimeters {
            if let Some(w) = of(&slots[which[0].slot]) {
                self.ways_layer(w);
            }
            self.origin_at(shift);
            if self.copy != Some(next) {
                self.outside_once = true;
            }
        }
        self.change_layer(before, print_z, made.spiral, Pt::new(start[0], start[1]), first_layer, out);
        self.layer = Some(w);
        if !w.support && w.layer > 0 && tools.nozzles.iter().any(|n| self.looks_ahead(*n)) {
            self.look_ahead(slots, w);
        }
        self.over_raft = false;
        if !first_layer && !f.layer_gcode.is_empty() {
            let vars = heights(self, 0);
            let id = self.w.id().unwrap_or(0);
            *out += &self.code("layer_gcode", &f.layer_gcode, id, &vars);
            out.push('\n');
        }
        let first_nozzle = tools.nozzles[0];
        if !first_layer && !self.second_done {
            let now = self.w.id();
            for id in self.w.nozzles.iter().map(|n| n.id).collect::<Vec<_>>() {
                if (f.single_extruder_multi_material || f.ooze_prevention) && Some(id) != now {
                    continue;
                }
                let to = *f.temperature.at(id);
                if to > 0 && to != *f.first_layer_temperature.at(id) {
                    self.w.heat(to, false, Some(id), out);
                }
            }
            let own = f.bed_temperature_extruder;
            let of_first = own <= 0 || own > f.nozzle_diameter.0.len() as i32;
            let id = if of_first { first_nozzle } else { own as usize - 1 };
            self.w.heat_bed(*f.bed_temperature.at(id), false, out);
            self.second_done = true;
        }
        if f.avoid_crossing_curled_overhangs {
            let mut all = Curled::default();
            let bed = &self.print.bed;
            bed.iter().zip(bed.iter().cycle().skip(1)).for_each(|(a, b)| all.add(*a, *b));
            for s in slots.iter().filter(|s| s.layer.is_some() || s.support.is_some()) {
                let o = &self.print.objects[s.object];
                for c in &o.copies {
                    let layers = [s.layer.map(|i| &o.layers[i]), s.support.map(|i| &o.supports[i])];
                    for (a, b) in layers.into_iter().flatten().flat_map(|l| &l.curled) {
                        all.add(moved(*a, c.at), moved(*b, c.at));
                    }
                }
            }
            self.curled = Some(all);
        }
        let custom = tools.custom.as_ref().filter(|_| !single);
        if let Some(c) = custom.filter(|_| tools.for_color == 0) {
            let code = self.custom(c, first_nozzle);
            if c.kind == 0 {
                self.pending = code;
            } else {
                out.push_str(&code);
            }
        }
        self.set_origin([0.0; 2]);
        self.moved = false;
        for n in &turns {
            if tools.tower && self.tower.is_some() {
                self.change_on_tower(n.nozzle, Some(&n.nozzle) == tools.nozzles.last(), out)?;
                self.written = Kind::Tower;
            } else {
                self.change(n.nozzle, print_z, out);
            }
            if let Some(c) = custom.filter(|_| tools.for_color == n.nozzle + 1) {
                *out += &self.custom(c, first_nozzle);
            }
            if !n.skirt.is_empty() || !n.brim.is_empty() {
                self.stop(out);
                self.label[1] = None;
            }
            if !self.moved {
                self.origin_at(shift);
                if self.copy != Some(next) {
                    self.outside_once = true;
                }
                let z = self.w.at[2];
                let z = if z <= f64::EPSILON { print_z } else { z };
                let to = [start[0].wrapping_sub(shift.x), start[1].wrapping_sub(shift.y), start[2]];
                self.first_travel(to, z, MIXED, true, out);
                self.set_origin([0.0; 2]);
            }
            if !n.skirt.is_empty() {
                self.label[1] = None;
                self.outside = true;
                let done = &self.skirt_done;
                let below = if done.len() == 1 { 0.0 } else { done[done.len() - 2] };
                let high = (done[done.len() - 1] - below) as f32;
                let flow = self.print.skirt_flow.with_height(high).map_err(|_| "The skirt is too thin".to_string())?;
                let volume = flow.volume().map_err(|_| "The skirt is too thin".to_string())?;
                for (_, l) in &n.skirt {
                    let mut l = l.clone();
                    for e in &mut l {
                        (e.how.volume, e.how.height) = (volume, flow.height);
                    }
                    self.line(&l, true, "skirt", self.object.support_material_speed, 0, out)?;
                }
                self.outside = false;
                if first_layer && n.skirt[0].0 == 0 {
                    self.straight_once = true;
                }
            }
            if !n.brim.is_empty() {
                self.outside = true;
                for (l, closed) in &n.brim {
                    self.line(l, *closed, "brim", self.object.support_material_speed, 0, out)?;
                }
                self.outside = false;
                self.straight_once = true;
            }
            self.label[1] = Some(one);
            if !n.cleaning.is_empty() {
                let before = out.len();
                for (i, w) in which.iter().enumerate() {
                    let Some(c) = n.cleaning.get(i).filter(|c| !c.no_slices()) else { continue };
                    self.enter(w, of(&slots[w.slot]), i == 0);
                    self.slices(w, &slots[w.slot], c, out)?;
                }
                if before < out.len() {
                    out.push_str("; PURGING FINISHED\n");
                }
            }
            for (i, (w, c)) in which.iter().zip(&n.normal).enumerate() {
                if c.support.is_empty() && c.no_slices() {
                    continue;
                }
                let slot = &slots[w.slot];
                self.enter(w, of(slot), i == 0);
                if !c.support.is_empty() {
                    self.layer = slot.support.map(|layer| Where { object: w.object, support: true, layer });
                    self.over_raft = false;
                    let speed = self.object.support_material_speed;
                    let touching = self.object.support_material_interface_speed.of(speed);
                    for (l, touches) in &c.support {
                        let (name, speed) = if *touches {
                            ("support material interface", touching)
                        } else {
                            ("support material", speed)
                        };
                        self.line(l, false, name, speed, 0, out)?;
                    }
                }
                self.slices(w, slot, c, out)?;
            }
            self.set_origin([0.0; 2]);
        }
        made.flush = own.is_some() || raft || last;
        Ok(made)
    }
    /// `initialize_instance`
    fn enter(&mut self, w: &Which, layer: Option<Where>, first: bool) {
        self.object = self.print.objects[w.object].set.clone();
        self.layer = layer;
        let next = (w.object, w.copy);
        if self.fixed.avoid_crossing_perimeters && !first {
            if let Some(l) = layer {
                self.ways_layer(l);
            }
            if self.copy != Some(next) {
                self.outside_once = true;
            }
        }
        self.copy = Some(next);
        self.origin_at(self.print.objects[w.object].copies[w.copy].at);
        self.label[1] = Some(next);
    }
    /// `extrude_slices`
    fn slices(&mut self, w: &Which, slot: &Slot, c: &OfCopy, out: &mut String) -> Out<()> {
        let o = &self.print.objects[w.object];
        let own = slot.layer.map(|layer| Where { object: w.object, support: false, layer });
        self.layer = own.or(slot.support.map(|layer| Where { object: w.object, support: true, layer }));
        self.over_raft = slot.layer.is_some_and(|i| o.layers[i].id > 0 && o.layers[i].id == o.rafts);
        let first = self.fixed.infill_first;
        for s in &c.slices {
            for i in &s.islands {
                if first {
                    self.fills(&i.fills, "infill", out)?;
                }
                if !i.walls.is_empty() {
                    self.region = self.print.regions[i.region].clone();
                }
                for l in &i.walls {
                    self.wall_line(l, w.slot, w.copy, out)?;
                }
                if !first {
                    self.fills(&i.fills, "infill", out)?;
                }
            }
            self.fills(&s.ironing, "ironing", out)?;
        }
        Ok(())
    }
    fn fills(&mut self, all: &[crate::turns::Infill], name: &str, out: &mut String) -> Out<()> {
        for f in all {
            self.region = self.print.regions[f.region].clone();
            for l in &f.ways {
                self.line(l, false, name, -1.0, 0, out)?;
            }
        }
        Ok(())
    }
    fn change_layer(&mut self, before: f64, z: f64, spiral: bool, start: Pt, first: bool, out: &mut String) {
        let f = self.fixed.clone();
        if self.layer_count > 0 {
            self.layer_index += 1;
            self.w.progress(self.layer_index as u32, self.layer_count, false, out);
        }
        if self.w.many {
            self.relabel(out);
        }
        let id = self.w.id().unwrap_or(0);
        let slope = *f.travel_slope.at(id);
        let to = [start.x as f64 * 0.000001, start.y as f64 * 0.000001, z];
        let ramps = self.last.is_some()
            && !spiral
            && z > before
            && *f.travel_ramping_lift.at(id)
            && slope > 0.0
            && slope < 90.0;
        if let Some(l) = self.last.filter(|_| z > before && !f.retract_layer_change.at(id)) {
            let way = self.layer_way(self.place(l), [to[0], to[1]]);
            if self.needs_retraction(&way, MIXED) {
                self.retract_and_wipe(false, out);
            }
        } else {
            self.retract_and_wipe(false, out);
        }
        if let Some(l) = self.last.filter(|_| ramps) {
            let [x, y] = self.place(l);
            self.ramp([x, y, before], to, id, out);
            self.w.at = to;
            self.last = Some(self.point([to[0], to[1]]));
        } else if !first {
            self.w.to_z_always(z, "simple layer change", out);
        } else {
            self.w.at[2] += f.z_offset;
        }
        self.wipe.forget();
    }
    /// `line_distancer_is_required`
    fn looks_ahead(&self, id: usize) -> bool {
        let f = &self.fixed;
        let slope = *f.travel_slope.at(id);
        *f.travel_lift_before_obstacle.at(id) && *f.travel_max_lift.at(id) > 0.0 && slope > 0.0 && slope < 90.0
    }
    /// `TravelObstacleTracker::init_layer`
    fn look_ahead(&mut self, slots: &[Slot], w: Where) {
        let mut objects = vec![];
        let mut walls: Vec<(i32, u64, Vec<Pt>)> = vec![];
        for (i, s) in slots.iter().enumerate() {
            let o = &self.print.objects[s.object];
            let layer = s.layer.map(|i| &o.layers[i]);
            let some = layer.or(s.support.map(|i| &o.supports[i]));
            objects.push(lifts::Object {
                slices: some.map_or_else(Islands::default, |l| l.shape.clone()),
                copies: if some.is_some() { o.copies.iter().map(|c| c.at).collect() } else { vec![] },
            });
            let Some(l) = layer else { continue };
            for island in l.slices.iter().flatten() {
                for p in &l.regions[island.walls.0].walls.some()[island.walls.1.clone()] {
                    for p in p.some().iter().filter(|p| is::outer_wall(p.role())) {
                        walls.push((i as i32, key(p), polyline(p)));
                    }
                }
            }
        }
        let below = &self.print.objects[w.object].layers[w.layer - 1].shape;
        let walls: Vec<(i32, u64, &[Pt])> = walls.iter().map(|w| (w.0, w.1, &w.2[..])).collect();
        self.obstacles = Obstacles::new(objects, below, &walls);
    }
    /// `emit_custom_gcode_per_print_z`
    fn custom(&mut self, c: &Custom, first: usize) -> String {
        let f = self.fixed.clone();
        let now = self.w.id().unwrap_or(0);
        let mut out = String::new();
        if c.kind == 0 || c.kind == 2 {
            let one = f.nozzle_diameter.0.len() == 1;
            let which = if c.kind != 0 || c.nozzle <= 0 {
                -1
            } else if one {
                0
            } else {
                c.nozzle - 1
            };
            out += &format!(";COLOR_CHANGE,T{which},{}\n", c.color);
            let vars = [("color_change_extruder", Var::Whole(which))];
            if f.single_extruder_multi_material && !one && which >= 0 && first as i32 != which {
                out += &self.code("pause_print_gcode", &f.pause_print_gcode, now, &vars);
                out += &format!("\nM117 Change filament for Extruder {which}\n");
            } else {
                out += &self.code("color_change_gcode", &f.color_change_gcode, now, &vars);
                out.push('\n');
                // What it writes is left out, as in the original.
                self.w.unretract(&mut String::new());
            }
            return out;
        }
        if c.kind == 1 {
            out.push_str(";PAUSE_PRINT\n");
            if !c.text.is_empty() {
                out += &format!("M117 {}\n", c.text);
            }
            let vars = [("color_change_extruder", Var::Whole(now as i32))];
            out += &self.code("pause_print_gcode", &f.pause_print_gcode, now, &vars);
        } else {
            out.push_str(";CUSTOM_GCODE\n");
            if c.kind == 3 {
                out += &self.code("template_custom_gcode", &f.template_custom_gcode, now, &[]);
            } else {
                out.push_str(&c.text);
            }
        }
        out.push('\n');
        out
    }
}
fn moved(p: Pt, by: Pt) -> Pt {
    Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))
}
/// `as_polyline`
fn polyline(p: &Part) -> Vec<Pt> {
    let mut out: Vec<Pt> = vec![];
    for l in p.all() {
        out.extend_from_slice(&l.points[(!out.is_empty()) as usize..]);
    }
    out
}
