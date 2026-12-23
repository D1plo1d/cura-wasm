//! Writes the plan down for the printer: CuraEngine's `LayerPlanBuffer`, the writing half of its `LayerPlan`, and
//! `GCodeExport`, step for step.

use crate::areas::Belt;
use crate::cfg::Cfg;
use crate::config::Feature;
use crate::geo::*;
use crate::layer_plan::{lerp, lerp_3, lerp_pt, LayerPlan, Retract, Trip, P3};
use crate::time::Clock;
use crate::writer::Raft;
use cura_settings::formula::{eval, parse, Scope};
use cura_settings::Value;
use serde_json::{Map, Value as Json};
use std::collections::VecDeque;
use std::f64::consts::PI;

/// What the app shows and tells about a finished slice.
#[derive(Default)]
pub struct Output {
    pub gcode: Vec<u8>,
    /// In seconds
    pub time: f64,
    pub time_by_feature: [f64; 12],
    /// In millimetres of filament
    pub filament: f64,
    pub layers: usize,
    /// Every place the nozzle goes to: x, y, z in millimetres from the middle of the bed, and a
    /// number whose bits are the feature (8), the line's width in 10 microns (12) and its speed
    /// in mm/s (12)
    pub path: Vec<f32>,
    /// Where each layer begins in `path`, in points, with the end last
    pub path_layers: Vec<u32>,
    pub warnings: Vec<String>,
}

/// What `ExtruderPlan` works out about a layer
#[derive(Default)]
struct Timing {
    extrude: f64,
    unretracted: f64,
    retracted: f64,
    /// Seconds to wait so that the layer can cool
    wait: f64,
    fan: f64,
    heat_factor: f64,
    slowed: bool,
}

/// A layer, and what is worked out once its neighbours are known
pub struct Planned<'a> {
    pub plan: LayerPlan<'a>,
    timing: Timing,
    /// Height of the next layer, where the last travel already goes
    next_z: C,
    /// Acceleration and jerk of the next layer's first line
    next_how: Option<(f64, f64)>,
    /// `required_start_temperature_` and `extrusion_temperature_`
    start_heat: f64,
    heat: Option<f64>,
    /// Path, seconds into it, and temperature
    inserts: VecDeque<(usize, f64, f64)>,
}

impl<'a> Planned<'a> {
    /// `from`: where the nozzle is after the layer before
    pub fn new(plan: LayerPlan<'a>, from: Pt) -> Planned<'a> {
        let next_z = plan.z;
        let mut p = Planned {
            plan,
            timing: Timing::default(),
            next_z,
            next_how: None,
            start_heat: -1.0,
            heat: None,
            inserts: VecDeque::new(),
        };
        p.time(from);
        p
    }

    /// `processFanSpeedAndMinimalLayerTime`
    fn time(&mut self, from: Pt) {
        let l = &mut self.plan;
        let c = l.c;
        let t = &mut self.timing;
        let min_speed = c.cool_min_speed;
        let speeds = l.trips.iter().filter(|t| !t.travels()).map(|t| t.config.speed * t.speed);
        let slowest = speeds.fold(f64::MAX, f64::min);
        // `computeNaiveTimeEstimates`
        let mut at = P3::from(from);
        for p in &mut l.trips {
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
                        e.at_slowest += long / slowest;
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
        let over = l.longest_overhang() > c.cool_min_layer_time_overhang_min_segment_length;
        let least = (if over { c.cool_min_layer_time_overhang } else { c.cool_min_layer_time }).max(0.0);
        // `processFanSpeedForFirstLayers`
        let on = |f: f64| if c.cool_fan_enabled { f * 100.0 } else { 0.0 };
        let (mut zero, mut min, max) = (on(c.cool_fan_speed_0), on(c.cool_fan_speed_min), on(c.cool_fan_speed_max));
        let mut raft = false;
        if let Some(r) = Raft::of(c).filter(|r| l.number < -r.filler) {
            raft = true;
            let n = l.number + r.layers();
            min = 100.0
                * if n == 0 {
                    c.raft_base_fan_speed
                } else if n <= r.middle {
                    c.raft_interface_fan_speed
                } else {
                    c.raft_surface_fan_speed
                };
            zero = min;
        }
        t.fan = min;
        // Layers are counted from one in the settings.
        let full = c.cool_fan_full_layer - 1;
        if l.number < full && full > 0 && !raft && c.belt.is_none() {
            t.fan = zero + (t.fan - zero) * l.number.max(0) as f64 / full as f64;
        }
        // `forceMinimalLayerTime`
        let travel = t.unretracted + t.retracted;
        let all = travel + t.extrude;
        if all < least - 0.01 && t.extrude > 0.0 {
            let sum = |f: fn(&Trip) -> f64| l.trips.iter().map(f).fold(0.0, |a, b| a + b);
            let (at_min, at_slowest) = (sum(|t| t.times.at_minimum), sum(|t| t.times.at_slowest));
            let aim = least - (all - t.extrude);
            let old = t.extrude;
            // Up to one speed for all, or all of them in between that and their own
            let (mut one, mut factor) = (min_speed, None);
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
                    one = min_speed * (1.0 - f) + slowest * f;
                    t.heat_factor = 1.0 - f;
                } else {
                    factor = Some((1.0 / at_slowest - 1.0 / aim) / (1.0 / at_slowest - 1.0 / old));
                }
            }
            for p in l.trips.iter_mut().filter(|p| !p.travels()) {
                let own = p.config.speed * p.speed;
                let to = factor.map_or(one, |f| slowest * (1.0 - f) + own * f);
                let slower = (to / own).min(1.0);
                p.speed *= slower;
                p.times.extrude /= slower;
            }
            t.slowed = true;
        }
        // `processFanSpeedForMinimalLayerTime`
        let all = t.extrude + t.unretracted + t.retracted;
        // Time spans below zero count as none.
        let slope = (c.cool_min_layer_time_fan_speed_max - least).max(0.0);
        let part = if slope != 0.0 { ((all - least) / slope).clamp(0.0, 1.0) } else { 1.0 };
        t.fan = lerp(max, t.fan, part);
    }
    fn total(&self) -> f64 {
        self.timing.extrude + self.timing.unretracted + self.timing.retracted
    }

    /// `addConnectingTravelMove`: the travel at the end of the layer to where the next one starts
    pub fn join(&mut self, next: &Next) {
        let c = self.plan.c;
        let l = &mut self.plan;
        let Some(to) = next.to else { return };
        if l.last.is_none_or(|p| p.p != to) {
            l.set_inside(next.inside);
            let mut force = c.retract_at_layer_change;
            if !force && next.has_mesh && c.travel_retract_before_outer_wall == "force_retracted" {
                force = c.inset_direction == "outside_in" || c.wall_line_count == 1;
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
        Next {
            to: l.first_to,
            inside: l.first_inside,
            z: l.z,
            how: l.first_how,
            has_mesh: l.trips.iter().any(|t| t.mesh.is_some()),
        }
    }
}

pub struct Next {
    to: Option<Pt>,
    inside: bool,
    z: C,
    how: Option<(f64, f64)>,
    has_mesh: bool,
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

/// `insertTempCommands`, for one nozzle
pub fn heat(c: &Cfg, all: &mut [Planned]) {
    for i in 0..all.len() {
        if all[i].plan.trips.is_empty() {
            continue;
        }
        let first = i == 0;
        let mut print = if first && c.material_print_temperature_layer_0 != 0.0 {
            c.material_print_temperature_layer_0
        } else {
            c.material_print_temperature
        };
        let mut start = c.material_initial_print_temperature;
        let f = all[i].timing.heat_factor;
        if f > 0.0 {
            print = print * (1.0 - f) + f * c.cool_min_temperature;
            start = start.min(print);
        }
        let warm = start == 0.0
            || c.machine_extruders_share_heater
            || (i > 0 && {
                let t = &all[i - 1].timing;
                t.extrude + t.unretracted > 0.0
            });
        (all[i].start_heat, all[i].heat) = if warm { (print, None) } else { (start, Some(print)) };
        // `insertInLayerTempCommands`
        let normal = all[i].heat.unwrap_or(all[i].start_heat);
        let mut now = normal;
        let p = &mut all[i];
        for (k, t) in p.plan.trips.iter().enumerate().filter(|(_, t)| !t.travels()) {
            let to = normal + t.config.heat;
            if (to - now).abs() > 0.1 {
                p.inserts.push_back((k, 0.0, to));
                now = to;
            }
        }
        if first || !c.machine_nozzle_temp_enabled {
            continue;
        }
        // `insertPreheatCommand_singleExtrusion`
        let to = all[i].start_heat;
        let p = &mut all[i - 1];
        let was = p.heat.unwrap_or(p.start_heat);
        let time = if to > was {
            (to - was) / (c.machine_nozzle_heat_up_speed - c.material_extrusion_cool_down_speed)
        } else {
            (was - to) / (c.machine_nozzle_cool_down_speed + c.material_extrusion_cool_down_speed)
        };
        let before_end = p.total().min(0.5 * time.max(0.0));
        let mut seen = 0.0;
        let mut at = (0, 0.0);
        for (k, t) in p.plan.trips.iter().enumerate().rev() {
            seen += t.times.extrude + t.times.unretracted + t.times.retracted;
            if seen >= before_end {
                at = (k, seen - before_end);
                break;
            }
        }
        p.inserts.push_back((at.0, at.1, to));
    }
    for p in all.iter_mut().filter(|p| p.inserts.len() > 1) {
        p.inserts.make_contiguous().sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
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

/// The printer's own G-code, with its settings filled in
#[derive(Default)]
pub struct Codes {
    pub start: String,
    pub end: String,
    pub extruder_prestart: String,
    pub extruder_start: String,
    pub extruder_end: String,
}

pub struct Writer<'a> {
    c: &'a Cfg,
    pub out: Output,
    clock: Clock,
    belt: Option<Belt>,
    /// Where the middle of the bed is
    shift: (C, C),
    /// Where the nozzle is on the head
    nozzle: [C; 3],
    hop_speed: f64,
    /// How much was extruded since the nozzle was wiped
    unwiped: f64,
    /// Where the nozzle is, and what was written for it
    at: P3,
    height: C,
    axes: [C; 3],
    /// Of the layer that is written
    z: C,
    hop: C,
    e: f64,
    e_offset: f64,
    /// Square millimetres of filament
    area: f64,
    /// What the filament is called, after a space
    e_axis: &'static str,
    /// `retraction_e_amount_current_` and `retraction_e_amount_at_e_start_`
    pulled: f64,
    pulled_at_start: f64,
    prime_volume: f64,
    prime_speed: f64,
    /// Extruded volumes at the last retractions
    recent: VecDeque<f64>,
    /// Volume extruded before the last reset
    before: f64,
    speed: f64,
    /// Of each fan, by its number
    fans: Vec<(i64, f64, String)>,
    accel: (f64, f64),
    jerk: f64,
    heat: f64,
    waited: bool,
    initial_heat: f64,
    bed: f64,
    relative: bool,
    flavor: Flavor,
    min: [C; 3],
    max: [C; 3],
    /// `z_hop_prime_leftover_`
    leftover: Option<(f64, f64)>,
    /// Of the models
    pub names: Vec<String>,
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
    pub fn new(c: &'a Cfg, belt: Option<Belt>) -> Writer<'a> {
        let area = PI * (c.material_diameter / 2.0) * (c.material_diameter / 2.0);
        Writer {
            c,
            out: Output::default(),
            clock: Clock::new(c),
            belt,
            hop_speed: c.speed_z_hop,
            unwiped: 0.0,
            nozzle: if c.machine_use_extruder_offset_to_offset_coords {
                [c.machine_nozzle_offset_x, c.machine_nozzle_offset_y, 0]
            } else {
                [0; 3]
            },
            shift: if c.machine_center_is_zero { (0, 0) } else { (c.machine_width / 2, c.machine_depth / 2) },
            at: P3::default(),
            height: 20_000,
            axes: [0, 0, 20_000],
            z: 0,
            hop: 0,
            e: 0.0,
            e_offset: 0.0,
            area: if area > 0.0 { area } else { 1.0 },
            e_axis: if Flavor::of(&c.machine_gcode_flavor) == Flavor::Mach3 { " A" } else { " E" },
            pulled: 0.0,
            pulled_at_start: 0.0,
            prime_volume: 0.0,
            prime_speed: c.retraction_prime_speed,
            recent: VecDeque::new(),
            before: 0.0,
            speed: 1.0,
            fans: vec![],
            accel: (-1.0, -1.0),
            jerk: -1.0,
            heat: 0.0,
            waited: false,
            initial_heat: 0.0,
            bed: 0.0,
            relative: c.relative_extrusion,
            flavor: Flavor::of(&c.machine_gcode_flavor),
            min: [i32::MAX as C; 3],
            max: [i32::MIN as C; 3],
            leftover: None,
            names: vec![],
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
            v / self.area
        }
    }
    fn e_of_length(&self, l: f64) -> f64 {
        if self.volumetric() {
            l * self.area
        } else {
            l
        }
    }
    fn length_of_e(&self, e: f64) -> f64 {
        if self.volumetric() {
            e / self.area
        } else {
            e
        }
    }
    /// `getCurrentExtrudedVolume`
    fn volume(&self) -> f64 {
        let mut e = self.e;
        if !self.c.machine_firmware_retract {
            e -= self.pulled_at_start;
            e += self.pulled;
        }
        if self.volumetric() {
            e
        } else {
            e * self.area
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
            let v = v - self.nozzle[i];
            self.min[i] = self.min[i].min(v);
            self.max[i] = self.max[i].max(v);
        }
        if to[0] != self.axes[0] || to[1] != self.axes[1] {
            any = true;
            self.put(" X");
            microns(&mut self.out.gcode, to[0] - self.nozzle[0]);
            self.put(" Y");
            microns(&mut self.out.gcode, to[1] - self.nozzle[1]);
        }
        if to[2] != self.axes[2] {
            any = true;
            self.put(" Z");
            microns(&mut self.out.gcode, to[2]);
        }
        if let Some(new) = pull {
            let diff = self.pulled - new;
            if diff.abs() >= 1e-6 {
                any = true;
                self.pull(diff, new);
            }
        } else if e + self.e_offset != self.e {
            any = true;
            let v = if self.relative { e + self.e_offset - self.e } else { e + self.e_offset };
            self.put(self.e_axis);
            number(&mut self.out.gcode, v, 5);
            self.e = e;
        }
        if !any {
            self.put(" X");
            microns(&mut self.out.gcode, to[0] - self.nozzle[0]);
            self.put(" Y");
            microns(&mut self.out.gcode, to[1] - self.nozzle[1]);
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
        self.put(self.e_axis);
        let v = if self.relative { diff } else { self.e };
        number(&mut self.out.gcode, v, 5);
        self.pulled = new;
    }
    fn travel_kind(&self, pull: Option<f64>) -> Feature {
        let diff = pull.map_or(0.0, |new| self.pulled - new);
        if diff.abs() >= 1e-6 {
            if diff < 0.0 {
                Feature::Retracting
            } else {
                Feature::Priming
            }
        } else if self.pulled > 0.0 {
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
        let still = pull.is_none_or(|new| (self.pulled - new).abs() < 1e-6);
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
            let c = self.c;
            let mut offset = if long != 0.0 { speed * volume * c.flow_rate_extrusion_offset_factor } else { 0.0 };
            offset = offset.min(if long != 0.0 { c.flow_rate_max_extrusion_offset } else { 0.0 });
            if offset != self.e_offset {
                self.e_offset = offset;
                self.text(&format!(";FLOW_RATE_COMPENSATED_OFFSET = {offset:.6}"));
            }
        }
        self.unwiped += per_mm * long;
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
            if self.pulled != 0.0 {
                if self.speed != turns {
                    self.command("M108", &[("S", turns, 1)]);
                    self.speed = turns;
                }
                self.text("M101");
                self.pulled = 0.0;
            }
            fast *= turns / ((turns * 100.0) as f32).round() as f64 * 100.0;
            let to = |p: Pt, z: C| P3 { p, z: z as i32 };
            self.e += per_mm * to(self.at.p, self.height).mm(to(p, z));
        } else if self.pulled == 0.0 {
            self.text("M103");
            self.pulled = 1.0;
        }
        let to = self.machine(p, z);
        self.put("G1");
        for (i, axis) in [" X", " Y", " Z"].iter().enumerate() {
            self.put(axis);
            microns(&mut self.out.gcode, to[i] - self.nozzle[i]);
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
        let extra = self.e_of_volume(self.prime_volume);
        self.e += extra;
        let speed = self.prime_speed;
        if self.pulled != 0.0 && self.c.machine_firmware_retract {
            self.text("G11");
            if self.prime_volume != 0.0 {
                let v = if self.relative { extra } else { self.e };
                self.command("G1", &[("F", speed * 60.0, 1), (self.e_axis.trim_start(), v, 5)]);
                self.speed = speed;
            }
            self.tick(self.e, 25.0, Feature::Still);
        } else if self.pulled != 0.0 || self.prime_volume != 0.0 {
            self.e += self.pulled;
            let v = if self.relative { self.pulled + extra } else { self.e };
            self.command("G1", &[("F", speed * 60.0, 1), (self.e_axis.trim_start(), v, 5)]);
            self.speed = speed;
            self.tick(self.e, speed, Feature::Still);
        }
        self.prime_volume = 0.0;
        if self.volume() > 10_000.0 && !matches!(self.flavor, Flavor::Bfb | Flavor::MakerBot) {
            self.reset_e();
        }
        self.pulled = 0.0;
    }
    /// `resetExtrusionValue`
    fn reset_e(&mut self) {
        if !self.relative {
            self.text(&format!("G92{}0", self.e_axis));
        }
        let v = self.volume();
        self.before += v;
        self.recent.iter_mut().for_each(|r| *r -= v);
        self.e = 0.0;
        self.pulled_at_start = self.pulled;
    }

    /// `writeRetraction`
    fn retract(&mut self, force: bool, by: Option<f64>) -> bool {
        let c = self.c;
        let pull = Pull {
            distance: distance(c),
            speed: c.retraction_retract_speed,
            prime_speed: c.retraction_prime_speed,
            extra: c.retraction_extra_prime_amount,
            count: c.retraction_count_max.max(0) as usize,
            window: c.retraction_extrusion_window,
        };
        self.retract_as(&pull, force, by)
    }
    fn retract_as(&mut self, r: &Pull, force: bool, by: Option<f64>) -> bool {
        if self.flavor == Flavor::Bfb {
            return true;
        }
        let c = self.c;
        // Grinding the same bit of filament back and forth wears it down.
        let most = r.count;
        let volume = self.volume();
        self.recent.truncate(most);
        if !force && most == 0 {
            return false;
        }
        let window = r.window * self.area;
        if !force && self.recent.len() == most && volume < self.recent.back().unwrap() + window {
            return false;
        }
        self.recent.push_front(volume);
        self.recent.truncate(most.max(if force && most == 0 { 0 } else { most }));
        let new = self.e_of_length(by.unwrap_or(r.distance));
        let diff = self.pulled - new;
        if diff.abs() < 1e-6 {
            return true;
        }
        if c.machine_firmware_retract {
            self.text("G10");
            self.tick(self.e + diff, 25.0, Feature::Still);
            self.pulled = new;
        } else {
            let speed = if diff < 0.0 { r.speed } else { self.prime_speed };
            self.put("G1 F");
            number(&mut self.out.gcode, speed * 60.0, 1);
            self.pull(diff, new);
            self.out.gcode.push(b'\n');
            self.speed = speed;
            self.tick(self.e, speed, Feature::Still);
            self.prime_speed = r.prime_speed;
        }
        self.prime_volume += r.extra;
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
                self.hop_end((self.hop as f64 * ratio) as C, Some(self.pulled), 0.0);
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
        let new = pull.map_or(self.pulled, |d| self.e_of_length(d));
        let kind = self.travel_kind(Some(new));
        self.put("G1");
        let speed = self.hop_speed;
        // Without an amount nothing is pulled, but it still counts as given.
        self.go(self.at.p, z, speed, self.e, Some(new), kind);
        self.trace(self.at.p, z, kind, 0.0, speed);
    }

    /// `insertWipeScript`
    fn wipe(&mut self) {
        let c = self.c;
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
            self.retract_as(&pull, false, None);
        }
        if c.wipe_hop_enable {
            self.hop_speed = c.wipe_hop_speed;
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
            self.hop_speed = c.speed_z_hop;
        }
        if c.wipe_retraction_enable {
            self.prime();
        }
        if c.wipe_pause > 0.0 {
            self.text(&format!("G4 P{}", (c.wipe_pause * 1000.0) as i32));
            self.clock.wait(c.wipe_pause);
        }
        self.text(";WIPE_SCRIPT_END");
        self.unwiped = 0.0;
    }

    /// `writeFanCommand`
    fn fan(&mut self, percent: f64) {
        self.fan_of(self.c.machine_extruder_cooling_fan_number, percent);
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
            let whole = self.c.machine_scale_fan_speed_zero_to_one;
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
    fn heat(&mut self, t: f64, wait: bool, force: bool) {
        if !self.c.machine_nozzle_temp_enabled || ((!wait || self.waited) && !force && self.heat == t) {
            return;
        }
        self.waited = wait && self.flavor != Flavor::MakerBot;
        if wait && self.flavor != Flavor::MakerBot {
            if self.flavor == Flavor::Marlin {
                self.text("M105");
            }
            self.command("M109", &[("S", t, 1)]);
        } else {
            self.command("M104", &[("S", t, 1)]);
            if wait {
                self.text("M116");
            }
        }
        self.heat = t;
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
    /// `setInitialTemp`: what the first layer is printed at
    pub fn first_heat(&mut self, p: &Planned) {
        self.initial_heat = p.heat.unwrap_or(p.start_heat);
        if matches!(self.flavor, Flavor::Ulti | Flavor::Griffin | Flavor::Cheetah) {
            self.heat = self.initial_heat;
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
        let c = self.c;
        let l = &p.plan;
        self.out.path_layers.push((self.out.path.len() / 4) as u32);
        self.text(&format!(";LAYER:{}", l.number));
        if p.timing.slowed {
            self.text(";note -- min layer time used");
        }
        let second = 1 - Raft::of(c).map_or(0, |r| r.layers());
        if l.number == second && c.machine_heated_bed {
            self.heat_bed(c.material_bed_temperature, false);
        }
        if c.build_volume_fan_nr != 0 && l.number == c.build_fan_full_layer {
            self.fan_of(c.build_volume_fan_nr, c.build_volume_fan_speed * 100.0);
        }
        self.z = l.z;
        if c.clean_between_layers
            && self.unwiped * if self.volumetric() { 1.0 } else { self.area } > c.max_extrusion_before_wipe
        {
            self.wipe();
        } else if l.number != 0 && c.retract_at_layer_change && !c.magic_spiralize {
            self.retract(false, None);
        }
        let trips = &l.trips;
        if trips.first().is_some_and(|t| t.fan == -1.0) {
            self.fan(p.timing.fan);
        }
        let coasting = self.coasting(trips);
        let mut last: Option<Feature> = None;
        let mut mesh = None;
        let mut spent = 0.0;
        let mut i = 0;
        // Everything of a vase that is still ahead is written at once.
        while i < trips.len() {
            let t = &trips[i];
            // This still is the time that the piece before took, as in the original.
            self.inserts(&mut p.inserts, i, spent);
            spent = 0.0;
            if !t.travels() || t.fan >= 0.0 {
                let own = t.fan();
                self.fan(if own != -1.0 { own } else { p.timing.fan });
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
            if c.acceleration_enabled {
                if !travels {
                    self.accel(t.config.accel);
                } else if c.acceleration_travel_enabled {
                    self.accel_travel(t.config.accel);
                } else if let Some(a) = next().or(p.next_how) {
                    self.accel_travel(a.0);
                }
            }
            if c.jerk_enabled {
                // Without a jerk of their own for travels, lines get that of the next one, as in the original.
                if c.jerk_travel_enabled {
                    self.jerk(t.config.jerk);
                } else if let Some(j) = next().or(p.next_how) {
                    self.jerk(j.1);
                }
            }
            let mut ooze: Option<(Ooze, Ooze)> = None;
            if t.retract {
                ooze = Some(self.ooze(t));
                if !self.retract(false, ooze.as_ref().map(|o| o.0.still)) {
                    ooze = None;
                }
                spent += distance(c) / c.retraction_retract_speed;
                self.inserts(&mut p.inserts, i, spent);
                if t.hop {
                    let o = ooze.as_ref().map(|o| (o.0.hop, o.0.hop_ratio));
                    self.hop_start(c.retraction_hop, o.map(|o| o.0), o.map_or(0.0, |o| o.1));
                } else {
                    self.hop_end(0, None, 0.0);
                    if l.z > 0 && t.z != 0 {
                        self.z = l.z + t.z;
                    }
                }
            }
            let mut offset = false;
            if !travels && last != Some(t.config.feature) {
                self.text(&format!(";TYPE:{}", t.config.feature.name()));
                if t.config.bridge {
                    self.text(";BRIDGE");
                }
                last = Some(t.config.feature);
                offset = true;
            }
            let speed = t.config.speed * t.speed;
            if t.mesh != mesh {
                mesh = t.mesh;
                let name = mesh.map_or("NONMESH", |m| self.names.get(m).map_or("", |s| s.as_str())).to_string();
                self.text(&format!(";MESH:{name}"));
            }
            let first_z = l.z + t.z + t.points[0].z as C;
            if !t.spiral && t.travel_to_z && !(t.retract && t.hop) && first_z != self.height && (i > 0 || l.number > 0)
            {
                self.travel(self.at.p, first_z, speed, None);
            }
            if travels {
                let mut z = t.z;
                if !t.hop && p.next_z != l.z && i + 1 == trips.len() {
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
                        self.inserts(&mut p.inserts, i, spent);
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
                    self.inserts(&mut p.inserts, i, spent);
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
        if c.cool_lift_head && p.timing.wait > 0.0 {
            self.text(";Small layer, adding delay");
            self.retract(false, None);
            self.hop_start(3000, None, 0.0);
            self.text(&format!("G4 P{}", (p.timing.wait * 1000.0) as i64));
            self.clock.extra += p.timing.wait;
        }
        while let Some((_, _, t)) = p.inserts.pop_front() {
            self.heat(t, false, false);
        }
        let t = self.clock.finish();
        self.text(&format!(";TIME_ELAPSED:{t:.6}"));
    }

    /// `calculatePathsCoasting`: where walls are printed without pushing out more, as much comes out by itself.
    fn coasting(&self, trips: &[Trip]) -> Vec<Coast> {
        let c = self.c;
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
    fn inserts(&mut self, all: &mut VecDeque<(usize, f64, f64)>, i: usize, spent: f64) {
        while let Some(&(at, after, t)) = all.front() {
            if at > i || at == i && after > spent {
                break;
            }
            self.heat(t, false, false);
            all.pop_front();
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
    fn ooze(&self, t: &Trip) -> (Ooze, Ooze) {
        let c = self.c;
        let mut hop_time = 0.0;
        if t.hop && c.retraction_hop > 0 {
            hop_time = c.retraction_hop as f64 / c.speed_z_hop / 1000.0;
        }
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
            let ratio = if c.machine_firmware_retract || self.flavor == Flavor::Bfb { 0.0 } else { ratio };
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

    /// Everything before the first layer
    pub fn begin(&mut self, code: &Codes, layers: usize) {
        let c = self.c;
        if !c.material_bed_temp_prepend {
            self.bed = c.material_bed_temperature_layer_0;
        }
        if c.machine_start_gcode_first {
            self.code(&code.start);
        }
        if matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah) {
            self.text("T0");
        } else if self.flavor != Flavor::Ulti {
            if self.flavor == Flavor::RepRap {
                self.text("T0");
            }
            self.warm_up();
        }
        if !c.machine_start_gcode_first {
            self.code(&code.start);
        }
        self.text("M82 ;absolute extrusion mode");
        if c.machine_extruders_share_nozzle {
            self.pulled = c.machine_extruders_shared_nozzle_initial_retraction;
        }
        if c.machine_heated_build_volume {
            self.heat_volume(c.build_volume_temperature);
        }
        self.absolute_code(&code.extruder_prestart);
        self.clock.wait(c.machine_extruder_start_code_duration);
        self.reset_e();
        self.absolute_code(&code.extruder_start);
        self.set_height(self.height + 1);
        if self.flavor == Flavor::Bfb {
            let steps = crate::mesh::micron(c.retraction_amount) * 2560 / 1000;
            self.text(&format!(";enable auto-retraction\nM227 S{steps} P{steps}"));
        } else if matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah) {
            self.warm_up();
            // `writePrimeTrain`
            if !c.prime_blob_enable {
                self.text("G280 S1");
                self.put("G0 Z");
                microns(&mut self.out.gcode, self.height);
                self.text("");
            } else if !c.machine_extruders_share_nozzle {
                let mut p = pt(c.extruder_prime_pos_x, c.extruder_prime_pos_y);
                if !c.extruder_prime_pos_abs {
                    p = add(p, sub(self.at.p, Pt { x: 0, y: 0 }));
                }
                self.travel(p, c.extruder_prime_pos_z, c.speed_travel, None);
                self.text("G280");
            }
            self.retract(false, None);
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
        if !matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah) && c.retraction_enable {
            self.reset_e();
            self.retract(false, None);
        }
        self.text(&format!(";LAYER_COUNT:{layers}"));
        self.out.layers = layers;
        if self.belt.is_none() && !c.prime_blob_enable {
            let to = pt(c.machine_extruder_start_pos_x, c.machine_extruder_start_pos_y);
            self.travel(to, self.height, c.speed_travel, None);
        }
    }
    /// `writeCodeWithAbsoluteExtrusion`
    fn absolute_code(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if self.relative {
            self.text("M82 ;absolute extrusion mode");
        }
        self.code(s);
        if self.relative {
            self.text("M83 ;relative extrusion mode");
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
    fn warm_up(&mut self) {
        let c = self.c;
        if c.build_volume_fan_nr != 0 {
            self.fan_of(c.build_volume_fan_nr, c.build_volume_fan_speed_0 * 100.0);
        }
        if c.machine_heated_bed && c.material_bed_temperature_layer_0 != 0.0 {
            self.heat_bed(c.material_bed_temperature_layer_0, c.material_bed_temp_wait);
        }
        if c.material_print_temp_prepend {
            let t = if c.material_print_temperature_layer_0 != 0.0 {
                c.material_print_temperature_layer_0
            } else {
                c.material_print_temperature
            };
            self.heat(t, false, true);
            if c.material_print_temp_wait || matches!(self.flavor, Flavor::Griffin | Flavor::Cheetah) {
                self.heat(t, true, true);
            }
        }
    }

    pub fn finish(mut self, code: &Codes, name: &str) -> Output {
        self.out.path_layers.push((self.out.path.len() / 4) as u32);
        let c = self.c;
        self.retract(true, None);
        if self.belt.is_some() && c.machine_belt_advance_after > 0.0 {
            let z = self.axes[2] as f64 / 1000.0 + c.machine_belt_advance_after;
            self.text(&format!("G0 F1200 Z{z:.3} ;bring the finished part to the front"));
        }
        if !code.extruder_end.is_empty() {
            if self.relative {
                self.text("M82 ;absolute extrusion mode");
            }
            self.code(&code.extruder_end);
            if self.relative {
                self.text("M83 ;relative extrusion mode");
            }
        }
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
        if !code.end.is_empty() && self.relative {
            self.text("M82 ;absolute extrusion mode");
        }
        self.fan(0.0);
        self.code(&code.end);
        self.text(if self.flavor == Flavor::RepRap {
            "M83 ;relative extrusion mode"
        } else {
            "M82 ;absolute extrusion mode"
        });
        self.heat(0.0, false, false);
        self.text(";End of Gcode");
        self.out.time = self.clock.total.iter().sum();
        let t = &self.clock.total;
        self.out.time_by_feature.copy_from_slice(&t[..12]);
        self.out.time_by_feature[Feature::Retracted as usize] += t[12] + t[13] + t[14];
        let volume = (self.before + self.volume()) as f32 as f64;
        self.out.filament = volume / self.area;
        // What only now is known goes on top.
        let mut head = String::new();
        let nozzle = short(c.machine_nozzle_size as f64 / 1000.0);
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
            let one = ";EXTRUDER_TRAIN.0";
            head += &format!("{one}.INITIAL_TEMPERATURE:{}\n", short(self.initial_heat));
            head += &format!("{one}.MATERIAL.VOLUME_USED:{}\n", volume as i64);
            if !c.material_guid.is_empty() {
                head += &format!("{one}.MATERIAL.GUID:{}\n", c.material_guid);
            }
            head += &format!("{one}.NOZZLE.DIAMETER:{nozzle}\n{one}.NOZZLE.NAME:{}\n", c.machine_nozzle_id);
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
                for (n, v) in [
                    ("EXTRUDER_TRAIN.0.PPR_FLOW_WARNING", c.flow_warn_limit),
                    ("EXTRUDER_TRAIN.0.PPR_FLOW_LIMIT", c.flow_anomaly_limit),
                    ("EXTRUDER_TRAIN.0.PPR_PRINTING_TEMPERATURE_WARNING", c.print_temp_warn_limit),
                    ("EXTRUDER_TRAIN.0.PPR_PRINTING_TEMPERATURE_LIMIT", c.print_temp_anomaly_limit),
                    ("PPR_BUILD_VOLUME_TEMPERATURE_WARNING", c.bv_temp_warn_limit),
                    ("PPR_BUILD_VOLUME_TEMPERATURE_LIMIT", c.bv_temp_anomaly_limit),
                ] {
                    head += &format!(";{n}:{}\n", short(v));
                }
            }
            head += ";END_OF_HEADER\n";
        } else {
            head += &format!(";FLAVOR:{}\n;TIME:{}\n", self.flavor.name(), self.out.time as i64);
            match self.flavor {
                Flavor::Ulti => {
                    head += &format!(";MATERIAL:{}\n;MATERIAL2:0\n;NOZZLE_DIAMETER:{nozzle}\n", volume as i64);
                }
                Flavor::RepRap | Flavor::Marlin | Flavor::Volumetric => {
                    let used = if self.flavor == Flavor::Volumetric {
                        short(volume) + "mm3"
                    } else {
                        short(volume / (1000.0 * self.area)) + "m"
                    };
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
            for (key, value) in [("filament_type", &c.filament_type), ("filament_colour", &c.filament_colour)] {
                if !value.is_empty() {
                    head += &format!(";{key} = {}\n", value.replace(['\n', '\r'], " "));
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

struct Settings<'a>(&'a Map<String, Json>);

impl Scope for Settings<'_> {
    fn setting(&self, key: &str) -> Result<Value, String> {
        match key {
            "initial_extruder_nr" => return Ok(Value::Num(0.0)),
            "print_bed_temperature" => return self.setting("material_bed_temperature"),
            "print_temperature" => return self.setting("material_print_temperature"),
            _ => {}
        }
        self.0.get(key).map(Value::from_json).ok_or_else(|| format!("no setting {key}"))
    }
}

/// Fills in `{settings}`, formulas and `{if}` in a printer's own G-code.
pub fn template(text: &str, settings: &Map<String, Json>) -> String {
    let text = text.replace("\\n", "\n");
    let scope = Settings(settings);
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
        // `{value, extruder}` names an extruder; there is only one.
        let value = |s: &str| {
            let s = match s.rsplit_once(',') {
                Some((a, b)) if b.trim().parse::<i32>().is_ok() || b.trim() == "initial_extruder_nr" => a,
                _ => s,
            };
            parse(s).and_then(|e| eval(&e, &scope))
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
        let m = m.as_object().unwrap();
        assert_eq!(template("M104 S{material_print_temperature}", m), "M104 S200");
        assert_eq!(template("Y{machine_depth / 2} {what}", m), "Y117.5 {what}");
        assert_eq!(template("S{material_print_temperature, 0}", m), "S200");
        assert_eq!(template("{if on}\nA\n{else}\nB\n{endif}\nC", m), "A\nC");
        assert_eq!(template("{if not on}\nA\n{else}\nB\n{endif}\nC", m), "B\nC");
    }
}
