//! Writes the plan down for the printer: CuraEngine's `LayerPlanBuffer`, the writing half of its `LayerPlan`, and
//! `GCodeExport`, step for step.

use crate::areas::Belt;
use crate::cfg::{Cfg, Cfgs, Settings};
use crate::config::Feature;
use crate::geo::*;
use crate::layer_plan::{lerp, lerp_3, lerp_pt, LayerPlan, Retract, Trip, P3};
use crate::time::Clock;
use crate::writer::Raft;
use cura_settings::formula::{eval, parse, Scope};
use cura_settings::Value;
use std::collections::VecDeque;
use std::f64::consts::PI;

/// What the app shows and tells about a finished slice.
#[derive(Default)]
pub struct Output {
    pub gcode: Vec<u8>,
    /// In seconds
    pub time: f64,
    pub time_by_feature: [f64; 12],
    /// In millimetres of filament, all of it and that of each nozzle
    pub filament: f64,
    pub filaments: Vec<f64>,
    pub layers: usize,
    /// Every place the nozzle goes to: x, y, z in millimetres from the middle of the bed, and a
    /// number whose bits are the feature (8), the line's width in 10 microns (12) and its speed
    /// in mm/s (12)
    pub path: Vec<f32>,
    /// Where each layer begins in `path`, in points, with the end last
    pub path_layers: Vec<u32>,
    pub warnings: Vec<String>,
    /// How far the models were moved to be at the same spot for several printers, in millimetres
    pub moved: [f64; 2],
}

/// What `ExtruderPlan` works out about a layer
#[derive(Default)]
pub struct Timing {
    extrude: f64,
    unretracted: f64,
    retracted: f64,
    /// Of what is printed: in mm/s
    slowest: f64,
    /// Seconds to wait so that the layer can cool
    wait: f64,
    fan: f64,
    pub heat_factor: f64,
}

/// `NozzleTempInsert`: a temperature that is set while a tool is at work
pub struct Insert {
    pub path: usize,
    /// Seconds into the path
    pub after: f64,
    pub nozzle: usize,
    pub heat: f64,
    pub id: u32,
}

/// `ExtruderPlan`: what a nozzle does on a layer until the next one takes over
#[derive(Default)]
pub struct Tool {
    pub nozzle: usize,
    pub timing: Timing,
    /// `required_start_temperature_` and `extrusion_temperature_`
    pub start_heat: f64,
    pub heat: Option<f64>,
    pub inserts: Vec<Insert>,
    /// What the nozzle before cools down to
    pub standby: Option<f64>,
    /// `heated_pre_travel_time_`
    pub lead: f64,
    /// `extrusion_temperature_command_`
    pub command: Option<u32>,
    ids: u32,
}

impl Tool {
    pub fn total(&self) -> f64 {
        self.timing.extrude + self.timing.unretracted + self.timing.retracted
    }
    /// `getTotalUnretractedTime`
    pub fn busy(&self) -> f64 {
        self.timing.extrude + self.timing.unretracted
    }
    /// `insertCommand`
    pub fn insert(&mut self, i: Insert) {
        self.ids += 1;
        self.inserts.push(Insert { id: self.ids, ..i });
    }

    /// `computeNaiveTimeEstimates`
    fn estimate(&mut self, c: &Cfg, trips: &mut [Trip], from: Pt) {
        let t = &mut self.timing;
        let min_speed = c.cool_min_speed;
        let speeds = trips.iter().filter(|t| !t.travels()).map(|t| t.config.speed * t.speed);
        t.slowest = speeds.fold(f64::MAX, f64::min);
        let mut at = P3::from(from);
        for p in trips {
            let e = &mut p.times;
            let travels = p.config.travels();
            if travels && p.retract {
                let time = 0.5 * (distance(c) / c.retraction_retract_speed);
                e.retracted += time;
                e.unretracted += time;
            }
            for &q in &p.points {
                let long = at.mm(q);
                let time = long / (p.config.speed * p.speed);
                if !travels {
                    if long > 0.0 {
                        e.at_minimum += long / min_speed;
                        e.at_slowest += long / t.slowest;
                    }
                    e.extrude += time;
                } else if p.retract {
                    e.retracted += time;
                } else {
                    e.unretracted += time;
                }
                at = q;
            }
            t.extrude += e.extrude;
            t.unretracted += e.unretracted;
            t.retracted += e.retracted;
        }
    }

    /// `processFanSpeedForFirstLayers`
    fn first_fan(&mut self, cs: &Cfgs, number: C) {
        let c = &cs.nozzles[self.nozzle];
        let on = |f: f64| if c.cool_fan_enabled { f * 100.0 } else { 0.0 };
        let (mut zero, mut min) = (on(c.cool_fan_speed_0), on(c.cool_fan_speed_min));
        let mut raft = false;
        if let Some(r) = Raft::of(cs).filter(|r| number < -r.filler) {
            raft = true;
            let n = number + r.layers();
            min = 100.0
                * if n == 0 {
                    cs.nozzles[cs.all.by.raft_base].raft_base_fan_speed
                } else if n <= r.middle {
                    cs.nozzles[cs.all.by.raft_middle].raft_interface_fan_speed
                } else {
                    cs.nozzles[cs.all.by.raft_top].raft_surface_fan_speed
                };
            zero = min;
        }
        let t = &mut self.timing;
        t.fan = min;
        // Layers are counted from one in the settings.
        let full = c.cool_fan_full_layer - 1;
        if number < full && full > 0 && !raft && c.belt.is_none() {
            t.fan = zero + (t.fan - zero) * number.max(0) as f64 / full as f64;
        }
    }

    /// `forceMinimalLayerTime`. `others`: the time that other nozzles take
    fn slow_down(&mut self, c: &Cfg, trips: &mut [Trip], least: f64, others: f64) -> bool {
        let t = &mut self.timing;
        let travel = t.unretracted + t.retracted;
        let all = travel + t.extrude + others;
        if all >= least - 0.01 || t.extrude <= 0.0 {
            return false;
        }
        let sum = |f: fn(&Trip) -> f64| trips.iter().map(f).fold(0.0, |a, b| a + b);
        let (at_min, at_slowest) = (sum(|t| t.times.at_minimum), sum(|t| t.times.at_slowest));
        let aim = least - (all - t.extrude);
        let old = t.extrude;
        // Up to one speed for all, or all of them in between that and their own
        let (mut one, mut factor) = (c.cool_min_speed, None);
        if aim >= at_min {
            t.heat_factor = 1.0;
            t.extrude = at_min;
            if least - at_min - travel > 0.01 {
                t.wait = least - at_min - travel;
            }
        } else {
            t.extrude = aim;
            if aim >= at_slowest && (at_min - at_slowest).abs() >= 0.01 {
                let f = (1.0 / at_min - 1.0 / aim) / (1.0 / at_min - 1.0 / at_slowest);
                one = c.cool_min_speed * (1.0 - f) + t.slowest * f;
                t.heat_factor = 1.0 - f;
            } else {
                factor = Some((1.0 / at_slowest - 1.0 / aim) / (1.0 / at_slowest - 1.0 / old));
            }
        }
        for p in trips.iter_mut().filter(|p| !p.travels()) {
            let own = p.config.speed * p.speed;
            let to = factor.map_or(one, |f| t.slowest * (1.0 - f) + own * f);
            let slower = (to / own).min(1.0);
            p.speed *= slower;
            p.times.extrude /= slower;
        }
        true
    }

    /// `processFanSpeedForMinimalLayerTime`
    fn last_fan(&mut self, c: &Cfg, least: f64, others: f64) {
        let all = self.total() + others;
        // Time spans below zero count as none.
        let slope = (c.cool_min_layer_time_fan_speed_max - least).max(0.0);
        let part = if slope != 0.0 { ((all - least) / slope).clamp(0.0, 1.0) } else { 1.0 };
        let max = if c.cool_fan_enabled { c.cool_fan_speed_max * 100.0 } else { 0.0 };
        self.timing.fan = lerp(max, self.timing.fan, part);
    }
}

/// A layer, and what is worked out once its neighbours are known
pub struct Planned<'a> {
    pub plan: LayerPlan<'a>,
    pub tools: Vec<Tool>,
    slowed: bool,
    /// How many trips there were before that to the next layer was added
    pub own: usize,
    /// Height of the next layer, where the last travel already goes
    next_z: C,
    /// Acceleration and jerk of the next layer's first line
    next_how: Option<(f64, f64)>,
}

impl<'a> Planned<'a> {
    /// `from`: where the nozzle is after the layer before
    pub fn new(plan: LayerPlan<'a>, from: Pt) -> Planned<'a> {
        let next_z = plan.z;
        let own = plan.trips.len();
        let mut p = Planned { plan, tools: vec![], slowed: false, own, next_z, next_how: None };
        p.time(from);
        p
    }

    /// `processFanSpeedAndMinimalLayerTime`
    fn time(&mut self, mut from: Pt) {
        let l = &mut self.plan;
        let cs = l.cs;
        let overhang = l.longest_overhang();
        // The one that can still slow down is the last with the highest number.
        let highest = l.done.iter().map(|d| d.0).chain([l.nozzle]).max().unwrap();
        let (mut last, mut least, mut others) = (0, 0f64, 0.0);
        for k in 0..=l.done.len() {
            let (nozzle, trips) = l.tool_mut(k);
            let c = &cs.nozzles[nozzle];
            let mut t = Tool { nozzle, start_heat: -1.0, ..Default::default() };
            t.estimate(c, trips, from);
            if let Some(p) = trips.last().and_then(|t| t.points.last()) {
                from = p.p;
            }
            if nozzle == highest {
                last = k;
            } else {
                others += t.total();
            }
            let c = l.done.get(k).map_or(c, |d| &cs.nozzles[d.2]);
            let over = overhang > c.cool_min_layer_time_overhang_min_segment_length;
            least = least.max(if over { c.cool_min_layer_time_overhang } else { c.cool_min_layer_time });
            t.first_fan(cs, l.number);
            self.tools.push(t);
        }
        let (nozzle, trips) = l.tool_mut(last);
        let c = &cs.nozzles[nozzle];
        self.slowed = self.tools[last].slow_down(c, trips, least, others);
        self.tools[last].last_fan(c, least, others);
    }

    /// `addConnectingTravelMove`: the travel at the end of the layer to where the next one starts
    pub fn join(&mut self, next: &Next) {
        let l = &mut self.plan;
        let Some(to) = next.to else { return };
        if l.last.is_none_or(|p| p.p != to) {
            l.set_inside(next.inside);
            let mut force = l.tool().retract_at_layer_change;
            if let Some(m) = next.model.filter(|_| !force) {
                if l.cs.all.travel_retract_before_outer_wall == "force_retracted" {
                    let c = &l.cs.models[m];
                    force = c.inset_direction == "outside_in" || c.wall_line_count == 1;
                }
            }
            self.next_z = next.z;
            l.travel_with(to, if force { Retract::Yes } else { Retract::Auto }, 0, None);
            if force {
                l.trips.last_mut().unwrap().retract = true;
            }
        }
        self.next_how = next.how;
    }

    /// What the layer before has to know of this one
    pub fn begins(&self) -> Next {
        let l = &self.plan;
        let all = || l.done.iter().flat_map(|d| &d.1).chain(&l.trips);
        Next { to: l.first_to, inside: l.first_inside, z: l.z, how: l.first_how, model: all().find_map(|t| t.mesh) }
    }
}

pub struct Next {
    to: Option<Pt>,
    inside: bool,
    z: C,
    how: Option<(f64, f64)>,
    /// The first one that is printed
    model: Option<usize>,
}

/// `retraction_config.distance`
fn distance(c: &Cfg) -> f64 {
    if c.retraction_enable {
        c.retraction_amount
    } else {
        0.0
    }
}

/// `RetractionConfig`
struct Pull {
    distance: f64,
    speed: f64,
    prime_speed: f64,
    extra: f64,
    count: usize,
    window: f64,
}

impl Pull {
    fn plain(c: &Cfg) -> Pull {
        Pull {
            distance: distance(c),
            speed: c.retraction_retract_speed,
            prime_speed: c.retraction_prime_speed,
            extra: c.retraction_extra_prime_amount,
            count: c.retraction_count_max.max(0) as usize,
            window: c.retraction_extrusion_window,
        }
    }
    /// `extruder_switch_retraction_config`
    fn change(c: &Cfg) -> Pull {
        Pull {
            distance: c.switch_extruder_retraction_amount,
            speed: c.switch_extruder_retraction_speed,
            prime_speed: c.switch_extruder_prime_speed,
            extra: 0.0,
            count: 9_999_999,
            window: 99_999.9,
        }
    }
}

/// Whose G-code this is, to the byte
const VERSION: &str = "5.14.0";

/// `PathCoasting`
#[derive(Clone, Copy, PartialEq)]
enum Coast {
    No,
    All,
    /// From somewhere before a corner
    From(usize, P3),
}

/// `EGCodeFlavor`
#[derive(Clone, Copy, PartialEq)]
enum Flavor {
    Marlin,
    Volumetric,
    RepRap,
    Repetier,
    Griffin,
    Cheetah,
    Ulti,
    MakerBot,
    Bfb,
    Mach3,
}

impl Flavor {
    fn of(name: &str) -> Flavor {
        match name {
            "Griffin" => Flavor::Griffin,
            "UltiGCode" => Flavor::Ulti,
            "Makerbot" => Flavor::MakerBot,
            "BFB" => Flavor::Bfb,
            "MACH3" => Flavor::Mach3,
            "RepRap (Volumetric)" => Flavor::Volumetric,
            "Repetier" => Flavor::Repetier,
            "RepRap (RepRap)" => Flavor::RepRap,
            "Cheetah" => Flavor::Cheetah,
            _ => Flavor::Marlin,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Flavor::Marlin => "Marlin",
            Flavor::Volumetric => "Marlin(Volumetric)",
            Flavor::RepRap => "RepRap",
            Flavor::Repetier => "Repetier",
            Flavor::Griffin => "Griffin",
            Flavor::Cheetah => "Cheetah",
            Flavor::Ulti => "UltiGCode",
            Flavor::MakerBot => "Makerbot",
            Flavor::Bfb => "BFB",
            Flavor::Mach3 => "Mach3",
        }
    }
}

/// `ExtruderTrainAttributes`
#[derive(Default)]
struct Nozzle {
    /// Whether it prints anything, and whether it is ready to
    used: bool,
    primed: bool,
    /// Where it is on the head
    offset: [C; 3],
    /// Square millimetres of filament
    area: f64,
    /// `retraction_e_amount_current_` and `retraction_e_amount_at_e_start_`
    pulled: f64,
    pulled_at_start: f64,
    prime_volume: f64,
    prime_speed: f64,
    /// Extruded volumes at the last retractions
    recent: VecDeque<f64>,
    /// Volume extruded before the last reset
    before: f64,
    heat: f64,
    waited: bool,
    initial_heat: f64,
    /// How much was extruded since the nozzle was wiped
    unwiped: f64,
}

pub struct Writer<'a> {
    cs: &'a Cfgs,
    settings: &'a Settings,
    pub out: Output,
    clock: Clock,
    belt: Option<Belt>,
    /// Where the middle of the bed is
    shift: (C, C),
    /// The number of the nozzle in use, and that one
    n: usize,
    t: Nozzle,
    /// All of them. What is there for the one in use does not count.
    others: Vec<Nozzle>,
    first: usize,
    /// If the hop is that of a wipe
    hop_speed: Option<f64>,
    /// Where the nozzle is, and what was written for it
    at: P3,
    height: C,
    axes: [C; 3],
    /// Of the layer that is written
    z: C,
    hop: C,
    e: f64,
    e_offset: f64,
    speed: f64,
    /// Of each fan, by its number
    fans: Vec<(i64, f64, String)>,
    accel: (f64, f64),
    jerk: f64,
    bed: f64,
    relative: bool,
    flavor: Flavor,
    min: [C; 3],
    max: [C; 3],
    /// `z_hop_prime_leftover_`
    leftover: Option<(f64, f64)>,
    /// Of the models
    pub names: Vec<String>,
    /// The highest layer that each nozzle prints
    pub tops: Vec<C>,
}

/// `writeDoubleToStream`: as `printf` rounds it, without zeros at the end
fn number(out: &mut Vec<u8>, value: f64, decimals: u32) {
    let scale = 10f64.powi(decimals as i32);
    let scaled = (value * scale).abs();
    let part = scaled - scaled.floor();
    if scaled > 1e15 || (part - 0.5).abs() < 1e-3 {
        // Too close to call: this looks at all digits.
        let s = format!("{value:.*}", decimals as usize);
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
        out.extend_from_slice(s.as_bytes());
        return;
    }
    if value.is_sign_negative() {
        out.push(b'-');
    }
    decimal(out, scaled.round() as u64, decimals);
}
fn decimal(out: &mut Vec<u8>, n: u64, decimals: u32) {
    let scale = 10u64.pow(decimals);
    let mut buf = [0u8; 28];
    let mut i = buf.len();
    let (mut whole, mut frac) = (n / scale, n % scale);
    if frac != 0 {
        let mut d = decimals;
        while frac % 10 == 0 {
            frac /= 10;
            d -= 1;
        }
        for _ in 0..d {
            i -= 1;
            buf[i] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        i -= 1;
        buf[i] = b'.';
    }
    loop {
        i -= 1;
        buf[i] = b'0' + (whole % 10) as u8;
        whole /= 10;
        if whole == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}
/// `writeInt2mm`
fn microns(out: &mut Vec<u8>, v: C) {
    if v == 0 {
        // Two of the three digits are left, as in the original.
        return out.extend_from_slice(b"0.00");
    }
    if v < 0 {
        out.push(b'-');
    }
    let from = out.len();
    decimal(out, v.unsigned_abs(), 3);
    if (-999..=-100).contains(&v) {
        // The original takes the sign for a digit here, and leaves the zero out.
        out.remove(from);
    }
}
/// Six digits, as C++ writes numbers unless told otherwise
fn short(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let size = v.abs().log10().floor() as i32;
    if !(-5..6).contains(&size) {
        // As in C++: at least two digits for the power of ten
        let s = format!("{v:.5e}");
        let (digits, power) = s.split_once('e').unwrap();
        let digits = if digits.contains('.') { digits.trim_end_matches('0').trim_end_matches('.') } else { digits };
        let (sign, power) = if let Some(p) = power.strip_prefix('-') { ('-', p) } else { ('+', power) };
        return format!("{digits}e{sign}{power:0>2}");
    }
    let s = format!("{v:.*}", (5 - size).max(0) as usize);
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        s
    }
}

/// `TravelAntiOozing`: how much filament is pulled back by when during a travel
#[derive(Default, Clone)]
struct Ooze {
    still: f64,
    hop: f64,
    hop_ratio: f64,
    moving: f64,
    split: Pt,
    by_segment: Vec<f64>,
}

impl<'a> Writer<'a> {
    /// `preSetup`. `first`: the nozzle to start with
    pub fn new(cs: &'a Cfgs, settings: &'a Settings, belt: Option<Belt>, first: usize) -> Writer<'a> {
        let c = &cs.all;
        let nozzle = |c: &Cfg| {
            let area = PI * (c.material_diameter / 2.0) * (c.material_diameter / 2.0);
            Nozzle {
                area: if area > 0.0 { area } else { 1.0 },
                prime_speed: c.retraction_prime_speed,
                offset: if cs.all.machine_use_extruder_offset_to_offset_coords {
                    [c.machine_nozzle_offset_x, c.machine_nozzle_offset_y, 0]
                } else {
                    [0; 3]
                },
                ..Default::default()
            }
        };
        let mut others: Vec<Nozzle> = cs.nozzles.iter().map(nozzle).collect();
        Writer {
            cs,
            settings,
            out: Output::default(),
            clock: Clock::new(c),
            belt,
            n: first,
            first,
            t: std::mem::take(&mut others[first]),
            others,
            hop_speed: None,
            shift: if c.machine_center_is_zero { (0, 0) } else { (c.machine_width / 2, c.machine_depth / 2) },
            at: P3::default(),
            height: 20_000,
            axes: [0, 0, 20_000],
            z: 0,
            hop: 0,
            e: 0.0,
            e_offset: 0.0,
            speed: 1.0,
            fans: vec![],
            accel: (-1.0, -1.0),
            jerk: -1.0,
            bed: 0.0,
            relative: c.relative_extrusion,
            flavor: Flavor::of(&c.machine_gcode_flavor),
            min: [i32::MAX as C; 3],
            max: [i32::MIN as C; 3],
            leftover: None,
            names: vec![],
            tops: vec![],
        }
    }
    /// The settings of the nozzle in use
    fn c(&self) -> &'a Cfg {
        &self.cs.nozzles[self.n]
    }
    fn nozzle(&mut self, n: usize) -> &mut Nozzle {
        if n == self.n {
            &mut self.t
        } else {
            &mut self.others[n]
        }
    }
    /// What the filament is called, after a space
    fn e_axis(&self) -> &'static str {
        match (self.flavor, self.n) {
            (Flavor::Mach3, n) => [" A", " B", " C", " D", " E", " F", " G", " H", " I", " J"][n.min(9)],
            _ => " E",
        }
    }

    pub fn text(&mut self, s: &str) {
        self.put(s);
        self.out.gcode.push(b'\n');
    }
    fn put(&mut self, s: &str) {
        self.out.gcode.extend_from_slice(s.as_bytes());
    }
    /// A command with values: letter, value and its decimals
    fn command(&mut self, name: &str, values: &[(&str, f64, u32)]) {
        self.put(name);
        for (letter, v, d) in values {
            self.out.gcode.push(b' ');
            self.put(letter);
            number(&mut self.out.gcode, *v, *d);
        }
        self.out.gcode.push(b'\n');
    }
    fn volumetric(&self) -> bool {
        matches!(self.flavor, Flavor::Volumetric | Flavor::Ulti)
    }
    /// `mm3ToE`, `mmToE` and `eToMm`
    fn e_of_volume(&self, v: f64) -> f64 {
        if self.volumetric() {
            v
        } else {
            v / self.t.area
        }
    }
    fn e_of_length(&self, l: f64) -> f64 {
        if self.volumetric() {
            l * self.t.area
        } else {
            l
        }
    }
    fn length_of_e(&self, e: f64) -> f64 {
        if self.volumetric() {
            e / self.t.area
        } else {
            e
        }
    }
    /// `getCurrentExtrudedVolume`
    fn volume(&self) -> f64 {
        let mut e = self.e;
        if !self.c().machine_firmware_retract {
            e -= self.t.pulled_at_start;
            e += self.t.pulled;
        }
        if self.volumetric() {
            e
        } else {
            e * self.t.area
        }
    }

    /// What the printer is told for a spot, in microns
    fn machine(&self, p: Pt, z: C) -> [C; 3] {
        match &self.belt {
            Some(b) => {
                let (x, y, z) = b.machine(p, z);
                let um = |v: f64| (v * 1000.0).round() as C;
                [um(x) + self.shift.0, um(y), um(z)]
            }
            None => [p.x as C, p.y as C, z],
        }
    }
    fn trace(&mut self, p: Pt, z: C, feature: Feature, width: f64, speed: f64) {
        let (x, y, h) = match &self.belt {
            Some(b) => b.model(p, z),
            // The view has its origin in the middle of the bed.
            None => {
                let (x, y) = (p.x as C - self.shift.0, p.y as C - self.shift.1);
                (x as f64 / 1000.0, y as f64 / 1000.0, z as f64 / 1000.0)
            }
        };
        let (width, speed) = (((width / 10.0).round() as u32).min(4095), (speed.round() as u32).min(4095));
        // The view does not know those that pull filament on the way.
        let kind = if feature as u32 > 11 { Feature::Retracted } else { feature };
        let bits = kind as u32 | width << 8 | speed << 20;
        self.out.path.extend([x as f32, y as f32, h as f32, f32::from_bits(bits)]);
    }
    /// Tells the clock where everything is now
    fn tick(&mut self, e: f64, speed: f64, feature: Feature) {
        let mm = |v: C| v as f64 / 1000.0;
        let a = self.axes;
        self.clock.go([mm(a[0]), mm(a[1]), mm(a[2]), self.length_of_e(e)], speed, feature);
    }

    /// `writeFXYZE`
    fn go(&mut self, p: Pt, z: C, speed: f64, e: f64, pull: Option<f64>, feature: Feature) {
        let mut any = false;
        if self.speed != speed {
            any = true;
            self.put(" F");
            number(&mut self.out.gcode, speed * 60.0, 1);
            self.speed = speed;
        }
        let to = self.machine(p, z);
        for (i, v) in to.iter().enumerate() {
            let v = v - self.t.offset[i];
            self.min[i] = self.min[i].min(v);
            self.max[i] = self.max[i].max(v);
        }
        if to[0] != self.axes[0] || to[1] != self.axes[1] {
            any = true;
            self.put(" X");
            microns(&mut self.out.gcode, to[0] - self.t.offset[0]);
            self.put(" Y");
            microns(&mut self.out.gcode, to[1] - self.t.offset[1]);
        }
        if to[2] != self.axes[2] {
            any = true;
            self.put(" Z");
            microns(&mut self.out.gcode, to[2]);
        }
        if let Some(new) = pull {
            let diff = self.t.pulled - new;
            if diff.abs() >= 1e-6 {
                any = true;
                self.pull(diff, new);
            }
        } else if e + self.e_offset != self.e {
            any = true;
            let v = if self.relative { e + self.e_offset - self.e } else { e + self.e_offset };
            self.put(self.e_axis());
            number(&mut self.out.gcode, v, 5);
            self.e = e;
        }
        if !any {
            self.put(" X");
            microns(&mut self.out.gcode, to[0] - self.t.offset[0]);
            self.put(" Y");
            microns(&mut self.out.gcode, to[1] - self.t.offset[1]);
        }
        self.out.gcode.push(b'\n');
        self.axes = to;
        self.at = p.into();
        self.height = z;
        self.tick(e, speed, feature);
    }
    /// `writeRawRetract`
    fn pull(&mut self, diff: f64, new: f64) {
        self.e += diff;
        self.put(self.e_axis());
        let v = if self.relative { diff } else { self.e };
        number(&mut self.out.gcode, v, 5);
        self.t.pulled = new;
    }
    fn travel_kind(&self, pull: Option<f64>) -> Feature {
        let diff = pull.map_or(0.0, |new| self.t.pulled - new);
        if diff.abs() >= 1e-6 {
            if diff < 0.0 {
                Feature::Retracting
            } else {
                Feature::Priming
            }
        } else if self.t.pulled > 0.0 {
            Feature::Retracted
        } else {
            Feature::Travel
        }
    }

    /// `writeTravel`. `pull`: how much filament is to be pulled back at the end of it
    fn travel(&mut self, p: Pt, z: C, speed: f64, pull: Option<f64>) {
        let z = z + self.hop;
        if self.flavor == Flavor::Bfb {
            return self.go_bfb(p, z, speed, 0.0, Feature::Travel);
        }
        let pull = pull.map(|d| self.e_of_length(d));
        let still = pull.is_none_or(|new| (self.t.pulled - new).abs() < 1e-6);
        if self.at.p == p && self.height == z && still {
            return;
        }
        let kind = self.travel_kind(pull);
        self.put("G0");
        self.go(p, z, speed, self.e, pull, kind);
        self.trace(p, z, kind, 0.0, speed);
    }

    /// `writeExtrusion`. `volume`: cubic millimetres per millimetre
    fn extrude(&mut self, p: Pt, z: C, speed: f64, volume: f64, feature: Feature, width: f64, new_offset: bool) {
        if self.flavor == Flavor::Bfb {
            return self.go_bfb(p, z, speed, volume, feature);
        }
        if self.at.p == p && self.height == z {
            return;
        }
        let per_mm = self.e_of_volume(volume);
        if self.hop > 0 {
            self.hop_end(0, None, 0.0);
        }
        let to = |p: Pt, z: C| P3 { p, z: z as i32 };
        let long = to(self.at.p, self.height).mm(to(p, z));
        self.prime();
        if new_offset {
            let c = &self.cs.all;
            let mut offset = if long != 0.0 { speed * volume * c.flow_rate_extrusion_offset_factor } else { 0.0 };
            offset = offset.min(if long != 0.0 { c.flow_rate_max_extrusion_offset } else { 0.0 });
            if offset != self.e_offset {
                self.e_offset = offset;
                self.text(&format!(";FLOW_RATE_COMPENSATED_OFFSET = {offset:.6}"));
            }
        }
        self.t.unwiped += per_mm * long;
        let e = self.e + per_mm * long;
        self.put("G1");
        self.go(p, z, speed, e, None, feature);
        self.trace(p, z, if volume > 0.0 { feature } else { Feature::Travel }, width, speed);
    }

    /// `writeMoveBFB`: tells how fast the extruder turns instead of how far.
    fn go_bfb(&mut self, p: Pt, z: C, speed: f64, volume: f64, feature: Feature) {
        let per_mm = self.e_of_volume(volume);
        let mut fast = speed * 60.0;
        let turns = per_mm * speed * 60.0 / 4.0;
        if turns > 0.0 {
            if self.t.pulled != 0.0 {
                if self.speed != turns {
                    self.command("M108", &[("S", turns, 1)]);
                    self.speed = turns;
                }
                self.text("M101");
                self.t.pulled = 0.0;
            }
            fast *= turns / ((turns * 100.0) as f32).round() as f64 * 100.0;
            let to = |p: Pt, z: C| P3 { p, z: z as i32 };
            self.e += per_mm * to(self.at.p, self.height).mm(to(p, z));
        } else if self.t.pulled == 0.0 {
            self.text("M103");
            self.t.pulled = 1.0;
        }
        let to = self.machine(p, z);
        self.put("G1");
        for (i, axis) in [" X", " Y", " Z"].iter().enumerate() {
            self.put(axis);
            microns(&mut self.out.gcode, to[i] - self.t.offset[i]);
        }
        self.put(" F");
        number(&mut self.out.gcode, fast, 1);
        self.text("");
        self.axes = to;
        self.at = p.into();
        self.height = z;
        self.tick(self.e, speed, feature);
        self.trace(p, z, feature, 0.0, speed);
    }

    /// `writeUnretractionAndPrime`
    fn prime(&mut self) {
        let extra = self.e_of_volume(self.t.prime_volume);
        self.e += extra;
        let speed = self.t.prime_speed;
        if self.t.pulled != 0.0 && self.c().machine_firmware_retract {
            self.text("G11");
            if self.t.prime_volume != 0.0 {
                let v = if self.relative { extra } else { self.e };
                self.command("G1", &[("F", speed * 60.0, 1), (self.e_axis().trim_start(), v, 5)]);
                self.speed = speed;
            }
            self.tick(self.e, 25.0, Feature::Still);
        } else if self.t.pulled != 0.0 || self.t.prime_volume != 0.0 {
            self.e += self.t.pulled;
            let v = if self.relative { self.t.pulled + extra } else { self.e };
            self.command("G1", &[("F", speed * 60.0, 1), (self.e_axis().trim_start(), v, 5)]);
            self.speed = speed;
            self.tick(self.e, speed, Feature::Still);
        }
        self.t.prime_volume = 0.0;
        if self.volume() > 10_000.0 && !matches!(self.flavor, Flavor::Bfb | Flavor::MakerBot) {
            self.reset_e();
        }
        self.t.pulled = 0.0;
    }
    /// `resetExtrusionValue`
    fn reset_e(&mut self) {
        if !self.relative {
            self.text(&format!("G92{}0", self.e_axis()));
        }
        let v = self.volume();
        self.t.before += v;
        self.t.recent.iter_mut().for_each(|r| *r -= v);
        self.e = 0.0;
        self.t.pulled_at_start = self.t.pulled;
    }

    /// `writeRetraction`. `change`: right before another nozzle takes over
    fn retract(&mut self, r: &Pull, force: bool, change: bool, by: Option<f64>) -> bool {
        if self.flavor == Flavor::Bfb {
            if change {
                if self.t.pulled == 0.0 {
                    self.text("M103");
                }
                self.t.pulled = 1.0;
            }
            return true;
        }
        // Grinding the same bit of filament back and forth wears it down.
        let most = r.count;
        let volume = self.volume();
        self.t.recent.truncate(most);
        if !force && most == 0 {
            return false;
        }
        let window = r.window * self.t.area;
        if !force && self.t.recent.len() == most && volume < self.t.recent.back().unwrap() + window {
            return false;
        }
        self.t.recent.push_front(volume);
        self.t.recent.truncate(most.max(if force && most == 0 { 0 } else { most }));
        let new = self.e_of_length(by.unwrap_or(r.distance));
        let diff = self.t.pulled - new;
        if diff.abs() < 1e-6 {
            return true;
        }
        if self.c().machine_firmware_retract {
            if change && self.t.pulled != 0.0 {
                return true;
            }
            self.text(if change && self.flavor == Flavor::Repetier { "G10 S1" } else { "G10" });
            self.tick(self.e + diff, 25.0, Feature::Still);
            self.t.pulled = new;
        } else {
            let speed = if diff < 0.0 { r.speed } else { self.t.prime_speed };
            self.put("G1 F");
            number(&mut self.out.gcode, speed * 60.0, 1);
            self.pull(diff, new);
            self.out.gcode.push(b'\n');
            self.speed = speed;
            self.tick(self.e, speed, Feature::Still);
            self.t.prime_speed = r.prime_speed;
        }
        self.t.prime_volume += r.extra;
        true
    }

    /// `writeZhopStart`
    fn hop_start(&mut self, height: C, pull: Option<f64>, ratio: f64) {
        if pull.is_some() && ratio > 0.0 && ratio < 1.0 {
            self.hop_start((height as f64 * ratio) as C, pull, 0.0);
            self.hop_start(height, pull, 0.0);
        } else if height > 0 {
            self.hop_to(height, pull);
        }
    }
    /// `writeZhopEnd`
    fn hop_end(&mut self, height: C, prime: Option<f64>, ratio: f64) {
        if let Some((amount, ratio)) = self.leftover.take() {
            self.hop_end(height, Some(amount), ratio);
        }
        if self.hop != 0 {
            if prime.is_some() && ratio > 0.0 && ratio < 1.0 {
                self.hop_end((self.hop as f64 * ratio) as C, Some(self.t.pulled), 0.0);
                self.hop_end(0, prime, 0.0);
                return;
            }
            self.hop_to(height, prime);
            self.set_height(self.z);
        }
    }
    fn set_height(&mut self, z: C) {
        self.height = z;
        self.axes = self.machine(self.at.p, z);
    }
    /// `writeZhop`
    fn hop_to(&mut self, height: C, pull: Option<f64>) {
        self.hop = height;
        let z = self.z + height;
        let new = pull.map_or(self.t.pulled, |d| self.e_of_length(d));
        let kind = self.travel_kind(Some(new));
        self.put("G1");
        let speed = self.hop_speed.unwrap_or(self.c().speed_z_hop);
        // Without an amount nothing is pulled, but it still counts as given.
        self.go(self.at.p, z, speed, self.e, Some(new), kind);
        self.trace(self.at.p, z, kind, 0.0, speed);
    }

    /// `insertWipeScript`
    fn wipe(&mut self) {
        let c = self.c();
        let (from, z) = (self.at.p, self.height);
        self.text(";WIPE_SCRIPT_BEGIN");
        if c.wipe_retraction_enable {
            let pull = Pull {
                distance: c.wipe_retraction_amount,
                speed: c.wipe_retraction_retract_speed,
                prime_speed: c.wipe_retraction_prime_speed,
                extra: c.wipe_retraction_extra_prime_amount,
                count: usize::MAX - 1,
                window: f64::MAX,
            };
            self.retract(&pull, false, false, None);
        }
        if c.wipe_hop_enable {
            self.hop_speed = Some(c.wipe_hop_speed);
            self.hop_start(c.wipe_hop_amount, None, 0.0);
        }
        self.travel(pt(c.wipe_brush_pos_x, self.at.p.y as C), self.z, c.speed_travel, None);
        for i in 0..c.wipe_repeat_count {
            let d = if i % 2 == 1 { -c.wipe_move_distance } else { c.wipe_move_distance };
            self.travel(pt(self.at.p.x as C + d, self.at.p.y as C), self.z, c.speed_travel, None);
        }
        self.travel(from, z, c.speed_travel, None);
        if c.wipe_hop_enable {
            self.hop_end(0, None, 0.0);
            self.hop_speed = None;
        }
        if c.wipe_retraction_enable {
            self.prime();
        }
        if c.wipe_pause > 0.0 {
            self.text(&format!("G4 P{}", (c.wipe_pause * 1000.0) as i32));
            self.clock.wait(c.wipe_pause);
        }
        self.text(";WIPE_SCRIPT_END");
        self.t.unwiped = 0.0;
    }

    /// `writeFanCommand`
    fn fan(&mut self, percent: f64) {
        self.fan_of(self.c().machine_extruder_cooling_fan_number, percent);
    }
    /// `writePrepareFansForNozzleSwitch` and `writePrepareFansForExtrusion`: all fans, not just that of the nozzle
    fn fans_for(&mut self, own: f64, change: bool) {
        let mode = self.cs.all.cool_during_extruder_switch.as_str();
        let still = !matches!(mode, "all_fans" | "only_last_extruder");
        if still && change {
            return;
        }
        let number = |c: &Cfg| c.machine_extruder_cooling_fan_number;
        let mine = number(self.c());
        for n in 0..=self.cs.nozzles.iter().map(number).max().unwrap_or(0) {
            if n == mine {
                self.fan_of(n, own);
            } else if !still {
                self.fan_of(n, if change && mode == "all_fans" { 100.0 } else { 0.0 });
            }
        }
    }
    /// `writeSpecificFanCommand`
    fn fan_of(&mut self, n: i64, percent: f64) {
        let old = self.fans.iter().position(|f| f.0 == n);
        let was = old.map(|i| self.fans.swap_remove(i));
        let mut s = vec![];
        if self.flavor == Flavor::MakerBot {
            let on = percent >= 50.0;
            if was.is_none_or(|f| (f.1 >= 50.0) != on) {
                self.text(if on { "M126 T0" } else { "M127 T0" });
            }
        } else {
            let whole = self.cs.all.machine_scale_fan_speed_zero_to_one;
            let v = if whole { percent } else { percent * 255.0 } / 100.0;
            number(&mut s, v, if whole { 2 } else { 1 });
            if was.is_none_or(|f| f.2.as_bytes() != s) {
                if v.abs() * if whole { 100.0 } else { 10.0 } < 1.0 {
                    self.put("M107");
                } else {
                    self.put("M106 S");
                    self.out.gcode.extend_from_slice(&s);
                }
                if n != 0 {
                    self.put(&format!(" P{n}"));
                }
                self.text("");
            }
        }
        self.fans.push((n, percent, String::from_utf8(s).unwrap()));
    }
    /// `writeTemperatureCommand`
    fn heat(&mut self, n: usize, t: f64, wait: bool, force: bool) {
        let c = &self.cs.nozzles[n];
        if !c.machine_nozzle_temp_enabled {
            return;
        }
        if c.machine_extruders_share_heater {
            if n != self.n {
                return;
            }
            for (_, o) in self.others.iter_mut().enumerate().filter(|(k, _)| *k != n) {
                if wait || t > o.heat {
                    o.waited = wait;
                }
                o.heat = t;
            }
        }
        let was = self.nozzle(n);
        if (!wait || was.waited) && !force && was.heat == t {
            return;
        }
        let waits = wait && self.flavor != Flavor::MakerBot;
        self.nozzle(n).waited = waits;
        if waits && self.flavor == Flavor::Marlin {
            self.text("M105");
        }
        self.put(if waits { "M109" } else { "M104" });
        if n != self.n {
            self.put(&format!(" T{n}"));
        }
        self.command("", &[("S", t, 1)]);
        if n != self.n && self.cs.all.machine_always_write_active_tool {
            self.text(&format!("T{}", self.n));
        }
        if wait && !waits {
            self.text("M116");
        }
        self.nozzle(n).heat = t;
    }
    /// `writeBedTemperatureCommand`
    fn heat_bed(&mut self, t: f64, wait: bool) {
        if self.flavor == Flavor::Ulti || self.bed == t {
            return;
        }
        if wait && self.flavor == Flavor::Marlin {
            self.command("M140", &[("S", t, 1)]);
            self.text("M105");
        }
        self.command(if wait { "M190" } else { "M140" }, &[("S", t, 1)]);
        self.bed = t;
    }
    /// `writeBuildVolumeTemperatureCommand`
    fn heat_volume(&mut self, t: f64) {
        if !matches!(self.flavor, Flavor::Ulti | Flavor::Griffin | Flavor::Cheetah) {
            self.command("M141", &[("S", t, 1)]);
        }
    }
    /// `setInitialTemp`: what each nozzle has at the start
    pub fn first_heat(&mut self, heat: &[f64]) {
        let set = matches!(self.flavor, Flavor::Ulti | Flavor::Griffin | Flavor::Cheetah);
        for (n, &heat) in heat.iter().enumerate() {
            let t = self.nozzle(n);
            t.initial_heat = heat;
            if set {
                t.heat = heat;
            }
        }
    }

    /// The G-code of a printer or a nozzle, with settings filled in
    fn own_code(&mut self, text: &str, nozzle: Option<usize>, change: Option<(i64, i64)>) {
        if text.is_empty() {
            return;
        }
        let fill = Filler { settings: self.settings, nozzle: nozzle.unwrap_or(self.first), first: self.first, change };
        let s = template(text, &fill);
        self.code(&s);
    }
    /// `writeCodeWithAbsoluteExtrusion`, for one of the pieces that belong to a nozzle
    fn nozzle_code(&mut self, text: &str, nozzle: usize, change: (i64, i64)) {
        if text.is_empty() {
            return;
        }
        if self.relative {
            self.text("M82 ;absolute extrusion mode");
        }
        self.own_code(text, Some(nozzle), Some(change));
        if self.relative {
            self.text("M83 ;relative extrusion mode");
        }
    }

    /// `startExtruder`
    fn start_nozzle(&mut self, n: usize) {
        let c = &self.cs.nozzles[n];
        let change = (self.n as i64, n as i64);
        self.nozzle_code(&c.machine_extruder_prestart_code, n, change);
        if n != self.n {
            self.text(&format!("{}T{n}", if self.flavor == Flavor::MakerBot { "M135 " } else { "" }));
            self.clock.wait(c.machine_extruder_change_duration);
            let (a, b) = (self.t.offset, self.others[n].offset);
            self.at.p = add(self.at.p, V { x: b[0] - a[0], y: b[1] - a[1] });
            std::mem::swap(&mut self.t, &mut self.others[self.n]);
            std::mem::swap(&mut self.t, &mut self.others[n]);
            self.n = n;
        }
        self.t.used = true;
        self.clock.wait(c.machine_extruder_start_code_duration);
        self.reset_e();
        self.nozzle_code(&c.machine_extruder_start_code, n, change);
        self.set_height(self.height + 1);
    }
    /// `switchExtruder`
    fn change_nozzle(&mut self, n: usize, hop: C) {
        let c = self.c();
        if c.retraction_enable {
            self.retract(&Pull::change(c), true, true, None);
        }
        if hop > 0 {
            self.hop_start(hop, None, 0.0);
        }
        self.reset_e();
        self.nozzle_code(&c.machine_extruder_end_code, self.n, (self.n as i64, n as i64));
        self.clock.wait(c.machine_extruder_end_code_duration);
        self.start_nozzle(n);
    }
    /// `writePrimeTrain`
    fn prime_blob(&mut self, speed: f64) {
        if std::mem::replace(&mut self.t.primed, true) {
            return;
        }
        let c = self.c();
        if c.prime_blob_enable {
            let mut p = pt(c.extruder_prime_pos_x, c.extruder_prime_pos_y);
            let mut z = c.extruder_prime_pos_z;
            if !c.extruder_prime_pos_abs {
                p = add(p, sub(self.at.p, Pt { x: 0, y: 0 }));
                z += self.z;
            }
            self.travel(p, z, speed, None);
        }
        if matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah) {
            self.text(if c.prime_blob_enable { "G280" } else { "G280 S1" });
            if !c.prime_blob_enable {
                self.put("G0 Z");
                microns(&mut self.out.gcode, self.height);
                self.text("");
            }
        }
    }
    /// `writePrintAcceleration`
    fn accel(&mut self, a: f64) {
        if self.accel.0 != a {
            match self.flavor {
                Flavor::Repetier => self.command("M201", &[("X", a, 0), ("Y", a, 0)]),
                Flavor::RepRap => self.command("M204", &[("P", a, 0)]),
                _ => self.command("M204", &[("S", a, 0)]),
            }
        }
        self.accel.0 = a;
        self.clock.set_accel(a);
    }
    /// `writeTravelAcceleration`
    fn accel_travel(&mut self, a: f64) {
        match self.flavor {
            Flavor::Repetier if self.accel.1 != a => self.command("M202", &[("X", a, 0), ("Y", a, 0)]),
            Flavor::RepRap if self.accel.1 != a => self.command("M204", &[("T", a, 0)]),
            Flavor::Repetier | Flavor::RepRap => {}
            _ => self.accel(a),
        }
        self.accel.1 = a;
        self.clock.set_accel(a);
    }
    /// `writeJerk`
    fn jerk(&mut self, j: f64) {
        if self.jerk == j {
            return;
        }
        match self.flavor {
            Flavor::Repetier => self.command("M207", &[("X", j, 2)]),
            Flavor::RepRap => self.command("M566", &[("X", j * 60.0, 2), ("Y", j * 60.0, 2)]),
            Flavor::Cheetah => self.command("M215", &[("X", j * 1000.0, 2), ("Y", j * 1000.0, 2)]),
            _ => self.command("M205", &[("X", j, 2), ("Y", j, 2)]),
        }
        self.jerk = j;
        self.clock.set_jerk(if self.flavor == Flavor::Cheetah { j / 200.0 } else { j });
    }

    /// The writing half of `writeGCode`
    pub fn layer(&mut self, p: &mut Planned) {
        let c = &self.cs.all;
        let l = &p.plan;
        self.out.path_layers.push((self.out.path.len() / 4) as u32);
        self.text(&format!(";LAYER:{}", l.number));
        if p.slowed {
            self.text(";note -- min layer time used");
        }
        let second = 1 - Raft::of(self.cs).map_or(0, |r| r.layers());
        if l.number == second && c.machine_heated_bed {
            self.heat_bed(c.material_bed_temperature, false);
        }
        if c.build_volume_fan_nr != 0 && l.number == c.build_fan_full_layer {
            self.fan_of(c.build_volume_fan_nr, c.build_volume_fan_speed * 100.0);
        }
        self.z = l.z;
        let mut now = Now { feature: None, model: None };
        let count = p.tools.len();
        for k in 0..count {
            self.tool(p, k, k + 1 == count, &mut now);
        }
        let t = self.clock.finish();
        self.text(&format!(";TIME_ELAPSED:{t:.6}"));
    }

    /// How to pull back filament: as the model says if this is its nozzle
    fn pull_for(&self, model: usize) -> &'a Cfg {
        let c = &self.cs.models[model];
        if c.by.own == self.n {
            c
        } else {
            self.c()
        }
    }

    /// What one nozzle does on a layer
    fn tool(&mut self, p: &mut Planned, k: usize, last_tool: bool, now: &mut Now) {
        let all = &self.cs.all;
        let l = &p.plan;
        let tool = &mut p.tools[k];
        let trips = l.trips_of(k);
        let c = &self.cs.nozzles[tool.nozzle];
        let mut how = now.model.map_or(c, |m| self.pull_for(m));
        // Only the first hop after a tool change differs.
        let mut hop = how.retraction_hop;
        if self.n != tool.nozzle {
            let before = self.n;
            let b = self.c();
            self.t.unwiped = 0.0;
            self.fans_for(100.0, true);
            let mut up = 0;
            if b.retraction_hop_after_extruder_switch {
                hop = b.retraction_hop_after_extruder_switch_height;
                up = hop;
            }
            self.change_nozzle(tool.nozzle, up);
            self.heat(self.n, tool.start_heat, true, false);
            if let Some(t) = tool.standby {
                // One that is done gets cold.
                let layer = if k == 0 { l.number - 1 } else { l.number };
                let t = if self.tops.get(before) == Some(&layer) { 0.0 } else { t };
                self.heat(before, t, false, false);
            }
            self.heat(self.n, tool.start_heat, true, false);
            self.t.prime_volume += if distance(how) != 0.0 { how.switch_extruder_extra_prime_amount } else { 0.0 };
        } else if k == 0 {
            if c.clean_between_layers
                && self.t.unwiped * if self.volumetric() { 1.0 } else { self.t.area } > c.max_extrusion_before_wipe
            {
                self.wipe();
            } else if l.number != 0 && c.retract_at_layer_change && !all.magic_spiralize {
                self.retract(&Pull::plain(how), false, false, None);
            }
        }
        if trips.first().is_some_and(|t| t.fan == -1.0) {
            self.fans_for(tool.timing.fan, false);
        }
        let coasting = self.coasting(trips);
        let mut inserts: VecDeque<Insert> = std::mem::take(&mut tool.inserts).into();
        let mut spent = 0.0;
        let mut i = 0;
        // Everything of a vase that is still ahead is written at once.
        while i < trips.len() {
            let t = &trips[i];
            // This still is the time that the piece before took, as in the original.
            self.inserts(&mut inserts, i, spent);
            spent = 0.0;
            if !t.travels() || t.fan >= 0.0 {
                let own = t.fan();
                self.fan(if own != -1.0 { own } else { tool.timing.fan });
            }
            if t.prime {
                self.prime_blob(c.speed_travel);
                self.retract(&Pull::plain(how), false, false, None);
            }
            if l.z > 0 {
                self.z = l.z + t.z;
            }
            let travels = t.travels();
            let here = P3 { p: self.at.p, z: 0 };
            if !t.retract && travels && t.points.len() == 1 && t.points[0] == here && l.z + t.z == self.height {
                i += 1;
                continue;
            }
            let next = || trips[i + 1..].iter().find(|t| !t.travels()).map(|t| (t.config.accel, t.config.jerk));
            if all.acceleration_enabled {
                if !travels {
                    self.accel(t.config.accel);
                } else if all.acceleration_travel_enabled {
                    self.accel_travel(t.config.accel);
                } else if let Some(a) = next().or(p.next_how) {
                    self.accel_travel(a.0);
                }
            }
            if all.jerk_enabled {
                // Without a jerk of their own for travels, lines get that of the next one, as in the original.
                if all.jerk_travel_enabled {
                    self.jerk(t.config.jerk);
                } else if let Some(j) = next().or(p.next_how) {
                    self.jerk(j.1);
                }
            }
            let mut ooze: Option<(Ooze, Ooze)> = None;
            if t.retract {
                how = t.mesh.map_or(how, |m| self.pull_for(m));
                if !t.switch {
                    ooze = Some(self.ooze(t, how, hop));
                }
                if !self.retract(&Pull::plain(how), false, false, ooze.as_ref().map(|o| o.0.still)) {
                    ooze = None;
                }
                if t.switch {
                    self.retract(&Pull::change(how), true, true, None);
                }
                spent += distance(c) / c.retraction_retract_speed;
                self.inserts(&mut inserts, i, spent);
                if t.hop {
                    let o = ooze.as_ref().map(|o| (o.0.hop, o.0.hop_ratio));
                    self.hop_start(hop, o.map(|o| o.0), o.map_or(0.0, |o| o.1));
                    hop = how.retraction_hop;
                } else {
                    self.hop_end(0, None, 0.0);
                    if l.z > 0 && t.z != 0 {
                        self.z = l.z + t.z;
                    }
                }
            }
            let mut offset = false;
            if !travels && now.feature != Some(t.config.feature) {
                self.text(&format!(";TYPE:{}", t.config.feature.name()));
                if t.config.bridge {
                    self.text(";BRIDGE");
                }
                now.feature = Some(t.config.feature);
                offset = true;
            }
            let speed = t.config.speed * t.speed;
            if t.mesh != now.model {
                now.model = t.mesh;
                let name = t.mesh.map_or("NONMESH", |m| self.names.get(m).map_or("", |s| s.as_str())).to_string();
                self.text(&format!(";MESH:{name}"));
            }
            let first_z = l.z + t.z + t.points[0].z as C;
            if !t.spiral && t.travel_to_z && !(t.retract && t.hop) && first_z != self.height && (i > 0 || l.number > 0)
            {
                self.travel(self.at.p, first_z, speed, None);
            }
            if travels {
                let mut z = t.z;
                if !t.hop && p.next_z != l.z && last_tool && i + 1 == trips.len() {
                    self.travel(self.at.p, p.next_z, c.speed_z_hop, None);
                    z = p.next_z - l.z;
                    self.z = p.next_z;
                }
                self.travel_along(t, l.z + z, speed, ooze, t.unretract_early && p.next_z == l.z);
                i += 1;
                continue;
            }
            let fast = |t: &Trip| speed * t.pressure;
            let wide = |t: &Trip| t.config.width as f64 * t.width * t.flow * t.config.flow;
            if !t.spiral {
                // The height is taken as it is written, but for the first line only, as in the original.
                let mut at = P3 { p: self.at.p, z: self.height as i32 };
                let coast = coasting.get(i).copied().unwrap_or(Coast::No);
                let from = if let Coast::From(k, _) = coast { k } else { 0 };
                if coast != Coast::No {
                    // What is still in the nozzle is enough for the rest.
                    for (k, &q) in t.points.iter().enumerate() {
                        if let (true, Coast::From(_, p)) = (k == from, coast) {
                            self.line(l, p, fast(t), t.z, t.volume(), t.config.feature, wide(t), false);
                        }
                        spent += at.mm(q) / (t.config.speed * t.speed);
                        self.inserts(&mut inserts, i, spent);
                        if k < from {
                            self.line(l, q, fast(t), t.z, t.volume(), t.config.feature, wide(t), false);
                        } else {
                            self.travel(q.p, l.z + q.z as C + t.z, c.coasting_speed * t.config.speed, None);
                        }
                        at = q;
                    }
                    i += 1;
                    continue;
                }
                for &q in &t.points {
                    spent += at.mm(q) / (t.config.speed * t.speed);
                    self.inserts(&mut inserts, i, spent);
                    self.line(l, q, fast(t), t.z, t.volume(), t.config.feature, wide(t), offset);
                    at = q;
                }
                i += 1;
                continue;
            }
            let mm = |a: Pt, b: Pt| P3::from(a).mm(b.into());
            let mut total = 0.0;
            let mut at = self.at.p;
            for q in trips[i..].iter().take_while(|t| !t.travels()).flat_map(|t| &t.points) {
                total += mm(at, q.p);
                at = q.p;
            }
            let mut long = 0.0;
            at = self.at.p;
            let mut ending = false;
            while i < trips.len() {
                if !trips[i].spiral {
                    ending = true;
                }
                let s = &trips[i];
                for &q in &s.points {
                    long += mm(at, q.p);
                    at = q.p;
                    let up = if ending { l.thickness / 2 } else { (l.thickness as f64 * long / total).round() as C };
                    self.line(l, q, fast(s), t.z + up, s.volume(), s.config.feature, wide(s), offset);
                }
                i += 1;
            }
        }
        let wait = tool.timing.wait;
        if c.cool_lift_head && wait > 0.0 {
            self.text(";Small layer, adding delay");
            let how = now.model.map_or(self.c(), |m| &self.cs.models[m]);
            self.retract(&Pull::plain(how), false, false, None);
            if last_tool || !c.machine_extruder_end_pos_abs {
                self.hop_start(3000, None, 0.0);
            }
            self.text(&format!("G4 P{}", (wait * 1000.0) as i64));
            self.clock.extra += wait;
        }
        for i in inserts {
            self.heat(i.nozzle, i.heat, false, false);
        }
    }

    /// `calculatePathsCoasting`: where walls are printed without pushing out more, as much comes out by itself.
    fn coasting(&self, trips: &[Trip]) -> Vec<Coast> {
        let c = self.c();
        if !c.coasting_enable {
            return vec![];
        }
        let mut out = vec![Coast::No; trips.len()];
        let mut end = trips.len();
        while end > 0 {
            // Backwards over what is printed in one go, with the travel before it
            let mut from = end - 1;
            while from > 0 && (!trips[from].travels() || trips[from - 1].travels()) {
                from -= 1;
            }
            let (chunk, last) = (from..end, end - 1);
            end = from;
            if !matches!(trips[last].config.feature, Feature::OuterWall | Feature::InnerWall) {
                continue;
            }
            let (mut sum, mut found, mut enough) = (0.0, false, false);
            'all: for i in chunk.clone().rev().filter(|&i| !trips[i].travels()) {
                let t = &trips[i];
                let per_mm = t.config.volume * t.flow;
                for k in (0..t.points.len()).rev() {
                    let b = t.points[k];
                    let a = match (k, i) {
                        (0, 0) => P3 { p: self.at.p, z: self.height as i32 },
                        (0, _) => *trips[i - 1].points.last().unwrap(),
                        _ => t.points[k - 1],
                    };
                    let volume = a.dist(b) as f64 / 1000.0 * per_mm;
                    sum += volume;
                    if !found && out[i] == Coast::No {
                        if sum >= c.coasting_volume {
                            out[i] = Coast::From(k, lerp_3(a, b, (sum - c.coasting_volume) / volume));
                            found = true;
                        } else if k == 0 {
                            out[i] = Coast::All;
                        }
                    }
                    enough |= sum >= c.coasting_min_volume;
                    if enough && found {
                        break 'all;
                    }
                }
            }
            if !enough {
                out[chunk].fill(Coast::No);
            }
        }
        out
    }

    /// `handleInserts`
    fn inserts(&mut self, all: &mut VecDeque<Insert>, path: usize, spent: f64) {
        while let Some(i) = all.pop_front_if(|i| i.path < path || i.path == path && i.after <= spent) {
            self.heat(i.nozzle, i.heat, false, false);
        }
    }

    /// `writeExtrusionRelativeZ`: thinner where the layer is
    #[allow(clippy::too_many_arguments)]
    fn line(&mut self, l: &LayerPlan, q: P3, speed: f64, up: C, volume: f64, f: Feature, width: f64, offset: bool) {
        let from = self.height - l.z;
        let mut k = 1.0;
        if from != 0 || up != 0 {
            let part = |z: C| (1.0 + z as f64 / l.thickness as f64).clamp(0.0, 1.0);
            k = (part(from) + part(up)) / 2.0;
        }
        self.extrude(q.p, l.z + up + q.z as C, speed, volume * k, f, width, offset);
    }

    /// `writeTravelSegment` for all of a travel
    fn travel_along(&mut self, t: &Trip, z: C, speed: f64, ooze: Option<(Ooze, Ooze)>, early: bool) {
        #[derive(PartialEq)]
        enum State {
            None,
            Retracting,
            Moving,
            Priming,
        }
        let mut state = State::None;
        if ooze.as_ref().is_some_and(|o| o.0.moving > 0.0) {
            state = State::Retracting;
        }
        let n = t.points.len();
        for (i, q) in t.points.iter().enumerate() {
            if i + 1 == n && early {
                self.prime();
            }
            let height = z + q.z as C;
            let Some((back, forth)) = &ooze else {
                self.travel(q.p, height, speed, None);
                continue;
            };
            if state == State::None {
                self.travel(q.p, height, speed, None);
            }
            if state == State::Retracting {
                if i + 1 == back.by_segment.len() {
                    state = State::Moving;
                    self.travel(back.split, z, speed, Some(back.by_segment[i]));
                } else if i < back.by_segment.len() {
                    self.travel(q.p, height, speed, Some(back.by_segment[i]));
                    continue;
                }
            }
            let from_end = n - 1 - i;
            if state == State::Moving {
                if from_end + 1 == forth.by_segment.len() {
                    state = State::Priming;
                    self.travel(forth.split, z, speed, None);
                } else {
                    self.travel(q.p, height, speed, None);
                    continue;
                }
            }
            if state == State::Priming && from_end < forth.by_segment.len() {
                self.travel(q.p, height, speed, Some(forth.by_segment[from_end]));
            }
        }
        if let Some((_, forth)) = ooze.filter(|o| o.1.hop > 0.0) {
            self.leftover = Some((forth.still, forth.hop_ratio));
        }
    }

    /// `computeAntiOozeAmounts`: how much is pulled back and pushed forth while standing still, hopping and moving
    fn ooze(&self, t: &Trip, c: &Cfg, hop: C) -> (Ooze, Ooze) {
        let mut hop_time = 0.0;
        if t.hop && hop > 0 {
            hop_time = hop as f64 / self.c().speed_z_hop / 1000.0;
        }
        let by_itself = self.cs.nozzles[0].machine_firmware_retract || self.flavor == Flavor::Bfb;
        let mut at = self.at.p;
        let mut far = 0;
        for q in &t.points {
            far += dist(q.p, at);
            at = q.p;
        }
        let travel_time = far as f64 / t.config.speed / 1000.0;
        let d = distance(c);
        struct Side {
            distance: f64,
            speed: f64,
            time: f64,
            wanted: f64,
            moving: f64,
        }
        let side = |distance: f64, speed: f64, ratio: f64| {
            let ratio = if by_itself { 0.0 } else { ratio };
            let time = (distance / speed * ratio - hop_time).max(0.0);
            let mut o = Ooze { still: distance - distance * ratio, ..Default::default() };
            let mut hopping = 0.0;
            if hop_time > 0.0 {
                let can = speed * hop_time;
                hopping = (distance * ratio).min(can);
                o.hop_ratio = hopping / can;
            }
            o.hop = o.still + hopping;
            (o, Side { distance, speed, time, wanted: time * speed, moving: 0.0 })
        };
        let (mut back, mut b) = side(d, c.retraction_retract_speed, c.retraction_during_travel_ratio);
        let extra = self.e_of_volume(c.retraction_extra_prime_amount);
        let (mut forth, mut f) = side(d + extra, c.retraction_prime_speed, c.prime_during_travel_ratio);
        let busy = b.time + f.time;
        let free = travel_time - busy;
        let mut speed = b.speed;
        if free < 0.0 {
            let less = -(free / busy);
            let (cut_b, cut_f) = (b.wanted * less, f.wanted * less);
            b.moving = b.wanted - cut_b;
            f.moving = f.wanted - cut_f;
            let ratio = f.distance / b.distance;
            let (left_b, left_f) = (b.distance - cut_b, f.distance - cut_f);
            if left_f / left_b < ratio {
                let less = left_b - left_f / ratio;
                back.still -= less;
                back.hop -= less;
            } else if left_f / left_b > ratio {
                let less = left_f - left_b * ratio;
                forth.still -= less;
                forth.hop -= less;
            }
        } else {
            b.moving = b.wanted;
            f.moving = f.wanted;
            if c.keep_retracting_during_travel && free > 0.0 {
                speed = b.moving / (b.time + free);
            }
        }
        back.moving = back.hop + b.moving;
        forth.moving = forth.hop + f.moving;
        self.split(t, speed, b.moving, false, &mut back);
        self.split(t, f.speed, f.moving, true, &mut forth);
        let more = back.moving - forth.moving;
        forth.moving += more;
        forth.hop += more;
        forth.still += more;
        forth.by_segment.iter_mut().for_each(|a| *a += more);
        (back, forth)
    }

    /// `computeAntiOozeTravelSplit`
    fn split(&self, t: &Trip, speed: f64, amount: f64, reversed: bool, o: &mut Ooze) {
        let mut points: Vec<Pt> = std::iter::once(self.at.p).chain(t.points.iter().map(|p| p.p)).collect();
        if reversed {
            points.reverse();
        }
        let during = amount / speed;
        let mut time = 0.0;
        for (i, w) in points.windows(2).enumerate() {
            let own = dist(w[1], w[0]) as f64 / t.config.speed / 1000.0;
            if time + own >= during - 0.001 || i + 2 == points.len() {
                o.split = if own > 0.001 { lerp_pt(w[0], w[1], (during - time) / own) } else { w[0] };
                if reversed {
                    o.by_segment.insert(0, o.hop);
                } else {
                    o.by_segment.push(o.moving);
                }
                return;
            }
            o.by_segment.push(lerp(o.hop, o.moving, (time + own) / during));
            time += own;
        }
    }

    /// Everything before the first layer. `used`: the nozzles that print something
    pub fn begin(&mut self, used: &[bool], layers: usize) {
        let c = &self.cs.all;
        let own = self.c();
        let griffin = matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah);
        if !c.material_bed_temp_prepend {
            self.bed = c.material_bed_temperature_layer_0;
        }
        if c.machine_start_gcode_first {
            self.own_code(&c.machine_start_gcode, None, None);
        }
        if griffin {
            self.text(&format!("T{}", self.n));
        } else {
            self.warm_up(used);
        }
        if !c.machine_start_gcode_first {
            self.own_code(&c.machine_start_gcode, None, None);
        }
        self.text("M82 ;absolute extrusion mode");
        if c.machine_extruders_share_nozzle {
            for (n, x) in self.cs.nozzles.iter().enumerate() {
                let t = self.nozzle(n);
                (t.primed, t.pulled) = (true, x.machine_extruders_shared_nozzle_initial_retraction);
            }
        }
        if c.machine_heated_build_volume {
            self.heat_volume(c.build_volume_temperature);
        }
        self.start_nozzle(self.n);
        if self.flavor == Flavor::Bfb {
            let steps = crate::mesh::micron(c.retraction_amount) * 2560 / 1000;
            self.text(&format!(";enable auto-retraction\nM227 S{steps} P{steps}"));
        } else if griffin {
            self.warm_up(used);
            self.prime_blob(own.speed_travel);
            self.retract(&Pull::plain(own), false, false, None);
        }
        if self.relative {
            self.text("M83 ;relative extrusion mode");
        }
        if let Some(b) = &self.belt {
            // The belt goes on from where it is: this spot becomes the start of the job.
            let z = b.machine(Pt { x: 0, y: 0 }, 0).2;
            self.text(&format!("G92 Z{z:.3} ;the belt starts here"));
            self.axes[2] = (z * 1000.0).round() as C;
        }
        // The nozzle leaked while it warmed up, so it starts out empty.
        if !griffin && c.retraction_enable {
            self.reset_e();
            self.retract(&Pull::plain(own), false, false, None);
        }
        self.text(&format!(";LAYER_COUNT:{layers}"));
        self.out.layers = layers;
        if self.belt.is_none() && !own.prime_blob_enable {
            let to = pt(own.machine_extruder_start_pos_x, own.machine_extruder_start_pos_y);
            self.travel(to, self.height, own.speed_travel, None);
        }
    }
    fn code(&mut self, s: &str) {
        if !s.is_empty() {
            self.put(s);
            if !s.ends_with('\n') {
                self.text("");
            }
        }
    }
    /// `processInitialLayerTemperature`
    fn warm_up(&mut self, used: &[bool]) {
        let c = &self.cs.all;
        if self.flavor == Flavor::Ulti {
            return;
        }
        let griffin = matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah);
        let several = used.iter().filter(|u| **u).count() > 1;
        if !griffin && (several || self.flavor == Flavor::RepRap || !used[0]) {
            self.text(&format!("T{}", self.n));
        }
        if c.build_volume_fan_nr != 0 {
            self.fan_of(c.build_volume_fan_nr, c.build_volume_fan_speed_0 * 100.0);
        }
        if c.machine_heated_bed && c.material_bed_temperature_layer_0 != 0.0 {
            self.heat_bed(c.material_bed_temperature_layer_0, c.material_bed_temp_wait);
        }
        if !c.material_print_temp_prepend {
            return;
        }
        let first = self.n;
        let heat = |(n, c): (usize, &Cfg)| match c.material_print_temperature_layer_0 {
            _ if n != first => (n, c.material_standby_temperature),
            0.0 => (n, c.material_print_temperature),
            t => (n, t),
        };
        let all: Vec<_> = self.cs.nozzles.iter().enumerate().filter(|(n, _)| used[*n]).map(heat).collect();
        all.iter().for_each(|&(n, t)| self.heat(n, t, false, true));
        for (n, t) in all {
            if c.material_print_temp_wait || (griffin && n == first) {
                self.heat(n, t, true, true);
            }
        }
    }

    pub fn finish(mut self) -> Output {
        self.out.path_layers.push((self.out.path.len() / 4) as u32);
        let c = &self.cs.all;
        let own = self.c();
        self.retract(&Pull::plain(own), true, false, None);
        if self.belt.is_some() && c.machine_belt_advance_after > 0.0 {
            let z = self.axes[2] as f64 / 1000.0 + c.machine_belt_advance_after;
            self.text(&format!("G0 F1200 Z{z:.3} ;bring the finished part to the front"));
        }
        self.nozzle_code(&own.machine_extruder_end_code, self.n, (self.n as i64, -1));
        if c.machine_heated_bed {
            self.heat_bed(0.0, false);
        }
        if c.machine_heated_build_volume && c.build_volume_temperature != 0.0 {
            self.heat_volume(0.0);
        }
        if c.acceleration_enabled {
            self.accel(c.machine_acceleration);
            self.accel_travel(c.machine_acceleration);
        }
        if c.jerk_enabled {
            self.jerk(c.machine_max_jerk_xy);
        }
        if !c.machine_end_gcode.is_empty() && self.relative {
            self.text("M82 ;absolute extrusion mode");
        }
        self.fan(0.0);
        self.own_code(&c.machine_end_gcode, None, None);
        self.text(if self.flavor == Flavor::RepRap {
            "M83 ;relative extrusion mode"
        } else {
            "M82 ;absolute extrusion mode"
        });
        (0..self.cs.nozzles.len()).for_each(|n| self.heat(n, 0.0, false, false));
        self.text(";End of Gcode");
        self.out.time = self.clock.total.iter().sum();
        let t = &self.clock.total;
        self.out.time_by_feature.copy_from_slice(&t[..12]);
        self.out.time_by_feature[Feature::Retracted as usize] += t[12] + t[13] + t[14];
        // Cubic millimetres of each filament
        let mine = self.t.before + self.volume();
        let volumes: Vec<f64> = (0..self.cs.nozzles.len())
            .map(|n| if n == self.n { (mine, self.t.used) } else { (self.others[n].before, self.others[n].used) })
            .map(|(v, used)| if used { v as f32 as f64 } else { 0.0 })
            .collect();
        let areas: Vec<f64> = (0..volumes.len()).map(|n| self.nozzle(n).area).collect();
        self.out.filaments = volumes.iter().zip(&areas).map(|(v, a)| v / a).collect();
        self.out.filament = self.out.filaments.iter().sum();
        let name = &c.machine_name;
        // What only now is known goes on top.
        let mut head = String::new();
        let nozzle = short(self.cs.nozzles[0].machine_nozzle_size as f64 / 1000.0);
        let corners: Vec<(&str, &str, String)> = [("MIN", self.min), ("MAX", self.max)]
            .iter()
            .flat_map(|(n, v)| [("X", v[0]), ("Y", v[1]), ("Z", v[2])].map(|(a, v)| (*n, a, short(v as f64 / 1000.0))))
            .collect();
        let name: String =
            name.chars().map(|c| if c.is_ascii() { c.into() } else { "?".repeat(c.len_utf8()) }).collect();
        if matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah) {
            head += ";START_OF_HEADER\n;HEADER_VERSION:0.1\n";
            head += &format!(";FLAVOR:{}\n;GENERATOR.NAME:Cura_SteamEngine\n", self.flavor.name());
            head += &format!(";GENERATOR.VERSION:{VERSION}\n;GENERATOR.BUILD_DATE:2026-11-05\n");
            head += &format!(";TARGET_MACHINE.NAME:{name}\n");
            for (n, x) in self.cs.nozzles.iter().enumerate() {
                if !self.nozzle(n).used {
                    continue;
                }
                let one = format!(";EXTRUDER_TRAIN.{n}");
                head += &format!("{one}.INITIAL_TEMPERATURE:{}\n", short(self.nozzle(n).initial_heat));
                head += &format!("{one}.MATERIAL.VOLUME_USED:{}\n", volumes[n] as i64);
                if !x.material_guid.is_empty() {
                    head += &format!("{one}.MATERIAL.GUID:{}\n", x.material_guid);
                }
                let size = short(x.machine_nozzle_size as f64 / 1000.0);
                head += &format!("{one}.NOZZLE.DIAMETER:{size}\n{one}.NOZZLE.NAME:{}\n", x.machine_nozzle_id);
            }
            head += &format!(";BUILD_PLATE.INITIAL_TEMPERATURE:{}\n", short(c.material_bed_temperature_layer_0));
            if c.machine_heated_build_volume {
                head += &format!(";BUILD_VOLUME.TEMPERATURE:{}\n", short(c.build_volume_temperature));
            }
            head += &format!(";PRINT.TIME:{}\n;PRINT.GROUPS:1\n", self.out.time as i64);
            corners.iter().for_each(|(n, a, v)| head += &format!(";PRINT.SIZE.{n}.{a}:{v}\n"));
            // Any number will do, as long as it is another one for another print.
            let id = self.out.gcode.iter().fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58du128, |h, b| {
                (h ^ *b as u128).wrapping_mul(0x0100_0000_0000_0000_013b)
            });
            let id = format!("{:032x}", id & !(0xf000 << 64 | 0xc << 60) | 0x4000 << 64 | 0x8 << 60);
            let id = [&id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]].join("-");
            head += &format!(";SLICE_UUID:{id}\n");
            if c.ppr_enable {
                head += ";PPR_ENABLE:TRUE\n";
                for (n, x) in self.cs.nozzles.iter().enumerate() {
                    if !self.nozzle(n).used {
                        continue;
                    }
                    for (what, v) in [
                        ("FLOW_WARNING", x.flow_warn_limit),
                        ("FLOW_LIMIT", x.flow_anomaly_limit),
                        ("PRINTING_TEMPERATURE_WARNING", x.print_temp_warn_limit),
                        ("PRINTING_TEMPERATURE_LIMIT", x.print_temp_anomaly_limit),
                    ] {
                        head += &format!(";EXTRUDER_TRAIN.{n}.PPR_{what}:{}\n", short(v));
                    }
                }
                let x = &self.cs.nozzles[0];
                for (what, v) in [("WARNING", x.bv_temp_warn_limit), ("LIMIT", x.bv_temp_anomaly_limit)] {
                    head += &format!(";PPR_BUILD_VOLUME_TEMPERATURE_{what}:{}\n", short(v));
                }
            }
            head += ";END_OF_HEADER\n";
        } else {
            head += &format!(";FLAVOR:{}\n;TIME:{}\n", self.flavor.name(), self.out.time as i64);
            match self.flavor {
                Flavor::Ulti => {
                    let of = |n: usize| volumes.get(n).map_or(0, |v| *v as i64);
                    head += &format!(";MATERIAL:{}\n;MATERIAL2:{}\n;NOZZLE_DIAMETER:{nozzle}\n", of(0), of(1));
                }
                Flavor::RepRap | Flavor::Marlin | Flavor::Volumetric => {
                    let one = |(v, a): (&f64, &f64)| {
                        if self.flavor == Flavor::Volumetric {
                            short(*v) + "mm3"
                        } else {
                            short(v / (1000.0 * a)) + "m"
                        }
                    };
                    let used = volumes.iter().zip(&areas).map(one).collect::<Vec<_>>().join(", ");
                    let height = short(c.layer_height_mm);
                    head += &format!(";Filament used: {used}\n;Layer height: {height}\n");
                }
                _ => {}
            }
            corners.iter().for_each(|(n, a, v)| head += &format!(";{n}{a}:{v}\n"));
            head += &format!(";TARGET_MACHINE.NAME:{name}\n");
        }
        if c.comment_material {
            // For print queues, which match a file with a printer that can make it, as other slicers write it
            head += &format!(";nozzle_diameter = {nozzle}\n");
            let each = |f: fn(&Cfg) -> &String| {
                let all: Vec<String> =
                    self.cs.nozzles.iter().map(|c| f(c).replace(['\n', '\r', ';'], " ")).collect();
                all.join(";")
            };
            for (key, value) in
                [("filament_type", each(|c| &c.filament_type)), ("filament_colour", each(|c| &c.filament_colour))]
            {
                if !value.trim_matches(';').is_empty() {
                    head += &format!(";{key} = {value}\n");
                }
            }
        }
        head += &format!(";Generated with Cura_SteamEngine {VERSION}\n");
        let mut g = head.into_bytes();
        g.append(&mut self.out.gcode);
        self.out.gcode = g;
        self.out
    }
}

/// What stands still from one nozzle to the next while a layer is written
struct Now {
    feature: Option<Feature>,
    model: Option<usize>,
}

/// Where the settings in a printer's own G-code come from
pub struct Filler<'a> {
    pub settings: &'a Settings,
    /// Whose settings, unless told otherwise, and the one that the print starts with
    pub nozzle: usize,
    pub first: usize,
    /// Which nozzle follows which, if that is what the code is for
    pub change: Option<(i64, i64)>,
}

impl Scope for Filler<'_> {
    fn setting(&self, key: &str) -> Result<Value, String> {
        match (key, self.change) {
            ("initial_extruder_nr", _) => return Ok(Value::Num(self.first as f64)),
            ("previous_extruder_nr", Some((n, _))) | ("next_extruder_nr", Some((_, n))) => {
                return Ok(Value::Num(n as f64))
            }
            ("print_bed_temperature", _) => return self.setting("material_bed_temperature"),
            ("print_temperature", _) => return self.setting("material_print_temperature"),
            _ => {}
        }
        let own = self.settings.extruders.get(self.nozzle).and_then(|e| e.get(key));
        let v = own.or_else(|| self.settings.global.get(key));
        v.map(Value::from_json).ok_or_else(|| format!("no setting {key}"))
    }
}

/// Fills in `{settings}`, formulas and `{if}` in a printer's own G-code.
pub fn template(text: &str, scope: &Filler) -> String {
    let text = text.replace("\\n", "\n");
    let mut out = String::with_capacity(text.len());
    // For each open {if}: whether this branch counts, and whether one already did
    let mut open: Vec<(bool, bool)> = vec![];
    let mut rest = text.as_str();
    while let Some(i) = rest.find('{') {
        let on = open.iter().all(|o| o.0);
        if on {
            out.push_str(&rest[..i]);
        }
        let Some(j) = rest[i..].find('}') else {
            rest = &rest[i..];
            break;
        };
        let body = rest[i + 1..i + j].trim();
        let raw = &rest[i..=i + j];
        rest = &rest[i + j + 1..];
        // `{value, extruder}` names an extruder, by its number or by a setting that is one.
        let value = |s: &str| {
            let named = s.rsplit_once(',').and_then(|(a, b)| {
                let n = match b.trim() {
                    b if b.parse::<usize>().is_ok() => b.parse().ok()?,
                    b if b.ends_with("extruder_nr") => scope.setting(b).ok()?.num().unwrap_or(0.0).max(0.0) as usize,
                    _ => return None,
                };
                Some((a, n))
            });
            let (s, nozzle) = named.unwrap_or((s, scope.nozzle));
            parse(s).and_then(|e| eval(&e, &Filler { nozzle, ..*scope }))
        };
        let skip_line = |rest: &mut &str| {
            if let Some(r) = rest.strip_prefix('\n') {
                *rest = r;
            }
        };
        if let Some(cond) = body.strip_prefix("if ") {
            let yes = value(cond).is_ok_and(|v| v.truthy());
            open.push((yes, yes));
            skip_line(&mut rest);
        } else if let Some(cond) = body.strip_prefix("elif ").or(body.strip_prefix("elsif ")) {
            if let Some(o) = open.last_mut() {
                let yes = !o.1 && value(cond).is_ok_and(|v| v.truthy());
                *o = (yes, o.1 || yes);
            }
            skip_line(&mut rest);
        } else if body == "else" {
            if let Some(o) = open.last_mut() {
                *o = (!o.1, true);
            }
            skip_line(&mut rest);
        } else if body == "endif" {
            open.pop();
            skip_line(&mut rest);
        } else if on {
            match value(body) {
                Ok(v) => out.push_str(&v.to_string()),
                Err(_) => out.push_str(raw),
            }
        }
    }
    if open.iter().all(|o| o.0) {
        out.push_str(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        let s = |v, d| {
            let mut o = vec![];
            number(&mut o, v, d);
            String::from_utf8(o).unwrap()
        };
        assert_eq!(s(1.5, 3), "1.5");
        assert_eq!(s(-0.05, 3), "-0.05");
        assert_eq!(s(200.0, 3), "200");
        assert_eq!(s(12.34567, 5), "12.34567");
        assert_eq!(s(0.0004, 3), "0");
    }

    #[test]
    fn templates() {
        let m = serde_json::json!({ "material_print_temperature": 200, "machine_depth": 235, "on": true });
        let settings = Settings::one(m.as_object().unwrap().clone());
        let m = &Filler { settings: &settings, nozzle: 0, first: 0, change: None };
        assert_eq!(template("M104 S{material_print_temperature}", m), "M104 S200");
        assert_eq!(template("Y{machine_depth / 2} {what}", m), "Y117.5 {what}");
        assert_eq!(template("S{material_print_temperature, 0}", m), "S200");
        assert_eq!(template("{if on}\nA\n{else}\nB\n{endif}\nC", m), "A\nC");
        assert_eq!(template("{if not on}\nA\n{else}\nB\n{endif}\nC", m), "B\nC");
    }
}
