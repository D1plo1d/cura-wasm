//! Writes the plan down for the printer: CuraEngine's `GCodeExport`.

use crate::areas::Belt;
use crate::cfg::Cfg;
use crate::geo::*;
use crate::plan::{Feature, LayerPlan, S};
use crate::time::Clock;
use cura_settings::formula::{eval, parse, Scope};
use cura_settings::Value;
use serde_json::{Map, Value as Json};
use std::collections::VecDeque;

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

pub struct Writer<'a> {
    c: &'a Cfg,
    pub out: Output,
    clock: Clock,
    belt: Option<Belt>,
    shift: (C, C),
    pos: [f64; 3],
    here: Pt,
    z: C,
    e: f64,
    /// Filament length per cubic millimetre
    per_mm3: f64,
    retracted: bool,
    hopped: bool,
    feed: f64,
    fan: f64,
    accel: f64,
    jerk: f64,
    recent: VecDeque<f64>,
    feature: Option<Feature>,
    relative: bool,
    volumetric: bool,
    flavor: Flavor,
    first: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Flavor {
    Marlin,
    RepRap,
    Repetier,
    Other,
}

/// `value` with so many decimals, without needless zeros.
fn number(out: &mut Vec<u8>, value: f64, decimals: u32) {
    let scale = 10i64.pow(decimals);
    let mut n = (value * scale as f64).round() as i64;
    if n < 0 {
        out.push(b'-');
        n = -n;
    }
    let mut buf = [0u8; 24];
    let mut i = buf.len();
    let mut frac = n % scale;
    let mut whole = n / scale;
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

impl<'a> Writer<'a> {
    pub fn new(c: &'a Cfg, belt: Option<Belt>) -> Writer<'a> {
        let area = (c.material_diameter / 2.0).powi(2) * std::f64::consts::PI;
        let f = c.machine_gcode_flavor.to_lowercase();
        let volumetric = f.contains("ultigcode") || f.contains("volumetric");
        Writer {
            c,
            out: Output::default(),
            clock: Clock::new(c),
            belt,
            shift: if c.machine_center_is_zero { (0, 0) } else { (c.machine_width / 2, c.machine_depth / 2) },
            pos: [0.0; 3],
            here: Pt { x: 0, y: 0 },
            z: 0,
            e: 0.0,
            per_mm3: if volumetric || area <= 0.0 { 1.0 } else { 1.0 / area },
            retracted: false,
            hopped: false,
            feed: 0.0,
            fan: -1.0,
            accel: -1.0,
            jerk: -1.0,
            recent: VecDeque::new(),
            feature: None,
            relative: c.relative_extrusion,
            volumetric,
            flavor: if f.contains("reprap (reprap)") || f.contains("reprap (volumatric)") {
                if f.contains("marlin") {
                    Flavor::Marlin
                } else {
                    Flavor::RepRap
                }
            } else if f.contains("marlin") {
                Flavor::Marlin
            } else if f.contains("repetier") {
                Flavor::Repetier
            } else if f.contains("reprap") {
                Flavor::RepRap
            } else {
                Flavor::Other
            },
            first: true,
        }
    }

    pub fn text(&mut self, s: &str) {
        self.out.gcode.extend_from_slice(s.as_bytes());
        self.out.gcode.push(b'\n');
    }
    fn value(&mut self, letter: u8, v: f64, decimals: u32) {
        self.out.gcode.extend_from_slice(&[b' ', letter]);
        number(&mut self.out.gcode, v, decimals);
    }

    fn machine(&self, p: Pt, z: C) -> [f64; 3] {
        match &self.belt {
            Some(b) => {
                let (x, y, z) = b.machine(p, z);
                [x + self.shift.0 as f64 / 1000.0, y, z]
            }
            None => [p.x as f64 / 1000.0, p.y as f64 / 1000.0, z as f64 / 1000.0],
        }
    }
    fn trace(&mut self, p: Pt, z: C, feature: u32, width: f64, speed: f64) {
        let (x, y, h) = match &self.belt {
            Some(b) => b.model(p, z),
            // The view has its origin in the middle of the bed.
            None => {
                let (x, y) = (p.x as C - self.shift.0, p.y as C - self.shift.1);
                (x as f64 / 1000.0, y as f64 / 1000.0, z as f64 / 1000.0)
            }
        };
        let bits = feature | ((width / 10.0).round() as u32).min(4095) << 8 | (speed.round() as u32).min(4095) << 20;
        self.out.path.extend([x as f32, y as f32, h as f32, f32::from_bits(bits)]);
    }

    fn feed(&mut self, speed: f64) {
        let f = (speed * 60.0 * 10.0).round() / 10.0;
        if f != self.feed {
            self.value(b'F', f, 1);
            self.feed = f;
        }
    }
    fn go(&mut self, p: Pt, z: C, speed: f64, e: Option<f64>, feature: Feature) {
        let to = self.machine(p, z);
        self.out.gcode.extend_from_slice(if e.is_some() { b"G1" } else { b"G0" });
        self.feed(speed);
        let mut any = false;
        for (i, l) in (*b"XYZ").into_iter().enumerate() {
            let same = (to[i] - self.pos[i]).abs() < 0.0005;
            // X and Y always, as Cura does; the third only when it changes.
            if (i < 2 && !(self.belt.is_none() && same && z != self.z)) || !same || self.first {
                self.value(l, to[i], 3);
                any = true;
            }
        }
        let _ = any;
        self.first = false;
        if let Some(de) = e {
            self.extrude(de);
        }
        self.out.gcode.push(b'\n');
        self.pos = to;
        self.here = p;
        self.z = z;
        self.clock.go([to[0], to[1], to[2], self.e], speed, feature);
    }
    fn extrude(&mut self, de: f64) {
        self.e += de;
        let e = if self.relative { de } else { self.e };
        self.value(b'E', e, 5);
    }
    fn only_e(&mut self, de: f64, speed: f64, feature: Feature) {
        self.out.gcode.extend_from_slice(b"G1");
        self.feed(speed);
        self.extrude(de);
        self.out.gcode.push(b'\n');
        self.clock.go([self.pos[0], self.pos[1], self.pos[2], self.e], speed, feature);
    }

    fn retract(&mut self) -> bool {
        if self.retracted || !self.c.retraction_enable {
            return self.retracted;
        }
        // Grinding the same bit of filament back and forth wears it down.
        let max = self.c.retraction_count_max.max(0) as usize;
        if max == 0 {
            return false;
        }
        while self.recent.len() > max {
            self.recent.pop_back();
        }
        let used = self.out.filament;
        if self.recent.len() == max && used < self.recent.back().unwrap() + self.c.retraction_extrusion_window {
            return false;
        }
        self.recent.push_front(used);
        if self.recent.len() > max {
            self.recent.pop_back();
        }
        if self.c.machine_firmware_retract {
            self.text("G10");
            self.clock.extra += self.c.retraction_amount / self.c.retraction_retract_speed.max(0.1);
        } else {
            let mut d = self.c.retraction_amount;
            if self.volumetric {
                d *= (self.c.material_diameter / 2.0).powi(2) * std::f64::consts::PI;
            }
            self.only_e(-d, self.c.retraction_retract_speed.max(0.1), Feature::Retracted);
        }
        self.retracted = true;
        true
    }
    fn prime(&mut self) {
        if !self.retracted {
            return;
        }
        self.retracted = false;
        let speed = self.c.retraction_prime_speed.max(0.1);
        let extra = self.c.retraction_extra_prime_amount * self.per_mm3;
        if self.c.machine_firmware_retract {
            self.text("G11");
            self.clock.extra += self.c.retraction_amount / speed;
            if extra > 0.0 {
                self.only_e(extra, speed, Feature::Retracted);
            }
            return;
        }
        let mut d = self.c.retraction_amount;
        if self.volumetric {
            d *= (self.c.material_diameter / 2.0).powi(2) * std::f64::consts::PI;
        }
        self.only_e(d + extra, speed, Feature::Retracted);
    }

    fn fan(&mut self, percent: f64) {
        let v = (percent * 2.55).round().clamp(0.0, 255.0);
        if v == self.fan {
            return;
        }
        self.fan = v;
        if v > 0.0 {
            self.text(&format!("M106 S{v}"));
        } else {
            self.text("M107");
        }
    }
    fn accel(&mut self, a: f64, travel: bool) {
        if a == self.accel || a <= 0.0 {
            return;
        }
        self.accel = a;
        self.clock.set_accel(a);
        let a = a.round();
        match (self.flavor, travel) {
            (Flavor::Repetier, true) => self.text(&format!("M202 X{a} Y{a}")),
            (Flavor::Repetier, false) => self.text(&format!("M201 X{a} Y{a}")),
            (Flavor::RepRap, true) => self.text(&format!("M204 T{a}")),
            (Flavor::RepRap, false) => self.text(&format!("M204 P{a}")),
            _ => self.text(&format!("M204 S{a}")),
        }
    }
    fn jerk(&mut self, j: f64) {
        if j == self.jerk || j <= 0.0 {
            return;
        }
        self.jerk = j;
        self.clock.set_jerk(j);
        match self.flavor {
            Flavor::RepRap => self.text(&format!("M566 X{} Y{}", (j * 60.0).round(), (j * 60.0).round())),
            Flavor::Repetier => self.text(&format!("M207 X{j}")),
            _ => self.text(&format!("M205 X{j} Y{j}")),
        }
    }

    pub fn layer(&mut self, l: &LayerPlan) {
        let c = self.c;
        self.out.path_layers.push((self.out.path.len() / 4) as u32);
        self.text(&format!(";LAYER:{}", l.number));
        if l.slowed {
            self.text(";note -- min layer time used");
        }
        if l.number == 1 && c.machine_heated_bed && c.material_bed_temperature != c.material_bed_temperature_layer_0 {
            self.text(&format!("M140 S{}", c.material_bed_temperature));
        }
        if l.number == 1 && c.material_print_temperature != c.material_print_temperature_layer_0 {
            self.text(&format!("M104 S{}", c.material_print_temperature));
        }
        self.fan(l.fan);
        let hop_speed = if c.speed_z_hop > 0.0 { c.speed_z_hop } else { 10.0 };
        for (k, p) in l.paths.iter().enumerate() {
            let st = &l.styles[p.style as usize];
            let points = &l.points[p.from as usize..p.to as usize];
            let next = l.paths[k + 1..].iter().find(|p| p.style != S::Travel).map(|p| &l.styles[p.style as usize]);
            if c.acceleration_enabled {
                let travel = p.style == S::Travel;
                match next.filter(|_| travel && !c.acceleration_travel_enabled) {
                    Some(n) => self.accel(n.accel, true),
                    None if travel && !c.acceleration_travel_enabled => {}
                    None => self.accel(st.accel, travel),
                }
            }
            if c.jerk_enabled {
                let travel = p.style == S::Travel;
                match next.filter(|_| travel && !c.jerk_travel_enabled) {
                    Some(n) => self.jerk(n.jerk),
                    None if travel && !c.jerk_travel_enabled => {}
                    None => self.jerk(st.jerk),
                }
            }
            if p.style == S::Travel {
                let mut z = l.z;
                if p.retract {
                    self.retract();
                    if p.hop && c.retraction_hop > 0 {
                        z += c.retraction_hop;
                        if !self.hopped {
                            self.go(self.here, z, hop_speed, None, Feature::Retracted);
                            self.hopped = true;
                        }
                    }
                }
                if self.hopped {
                    z = l.z + c.retraction_hop;
                }
                let f = if self.retracted { Feature::Retracted } else { Feature::Travel };
                for &q in points {
                    if q == self.here && z == self.z && !self.first {
                        continue;
                    }
                    self.go(q, z, st.speed, None, f);
                    self.trace(q, z, f as u32, 0.0, st.speed);
                }
                continue;
            }
            if self.hopped {
                self.go(self.here, l.z, hop_speed, None, Feature::Retracted);
                self.hopped = false;
            } else if self.z != l.z && !p.spiral {
                self.go(self.here, l.z, hop_speed, None, Feature::Travel);
            }
            let fan = if p.fan >= 0.0 && c.cool_fan_enabled { p.fan as f64 } else { l.fan };
            self.fan(fan);
            if self.feature != Some(st.feature) {
                self.feature = Some(st.feature);
                self.text(&format!(";TYPE:{}", st.feature.name()));
            }
            let volume = st.volume() * p.flow as f64 * p.width as f64;
            if volume > 0.0 {
                self.prime();
            }
            // Wider lines slower and thinner ones faster keep the pressure in the nozzle even.
            let mut speed = st.speed * p.speed as f64;
            if p.width > 0.0 && !st.bridge && p.width != 1.0 {
                speed *= 1.0 + (1.0 / p.width as f64 - 1.0) * self.equalize();
            }
            let total: f64 = if p.spiral { length(points, false).max(1) as f64 } else { 0.0 };
            let mut done = 0.0;
            for &q in points {
                let d = (dist2(q, self.here) as f64).sqrt() / 1000.0;
                let mut z = l.z;
                if p.spiral {
                    done += dist(q, self.here) as f64;
                    z += (l.height as f64 * (done / total).min(1.0)) as C;
                }
                if volume > 0.0 {
                    let e = d * volume * self.per_mm3;
                    self.go(q, z, speed, Some(e), st.feature);
                    self.out.filament += if self.volumetric {
                        e / ((c.material_diameter / 2.0).powi(2) * std::f64::consts::PI)
                    } else {
                        e
                    };
                    self.trace(q, z, st.feature as u32, st.width as f64 * p.width as f64, speed);
                } else {
                    self.go(q, z, speed, None, Feature::Travel);
                    self.trace(q, z, Feature::Travel as u32, 0.0, speed);
                }
            }
        }
        if l.wait > 0.0 {
            self.text(";Small layer, adding delay");
            self.retract();
            let up = self.z + 3000;
            if self.belt.is_none() {
                self.go(self.here, up, hop_speed, None, Feature::Retracted);
            }
            self.text(&format!("G4 P{}", (l.wait * 1000.0).round()));
            self.clock.extra += l.wait;
        }
        // Long absolute numbers lose their last digits in some firmware.
        if !self.relative && self.e > 10_000.0 {
            self.text("G92 E0");
            self.e = 0.0;
            self.clock.set_e(0.0);
        }
        let t = self.clock.finish();
        self.text(&format!(";TIME_ELAPSED:{t:.6}"));
    }

    fn equalize(&self) -> f64 {
        self.c.speed_equalize_flow_width_factor
    }

    /// Everything before the first layer
    pub fn begin(&mut self, start: &str, layers: usize) {
        let c = self.c;
        let flavor = c.machine_gcode_flavor.to_lowercase();
        let heats = |codes: &[&str]| codes.iter().any(|c| start.contains(c));
        if !flavor.contains("ultigcode") {
            if c.material_bed_temp_prepend && c.machine_heated_bed && !heats(&["M140", "M190"]) {
                let t = c.material_bed_temperature_layer_0;
                self.text(&format!("M140 S{t}\nM105"));
                if c.material_bed_temp_wait {
                    self.text(&format!("M190 S{t}"));
                }
            }
            if c.material_print_temp_prepend && !heats(&["M104", "M109"]) {
                let t = c.material_print_temperature_layer_0;
                self.text(&format!("M104 S{t}\nM105"));
                if c.material_print_temp_wait {
                    self.text(&format!("M109 S{t}"));
                }
            }
        }
        self.text(start);
        self.text(if self.relative { "M83 ;relative extrusion mode" } else { "M82 ;absolute extrusion mode" });
        self.text("G92 E0");
        if let Some(b) = &self.belt {
            // The belt goes on from where it is: this spot becomes the start of the job.
            let z = b.machine(Pt { x: 0, y: 0 }, 0).2;
            self.text(&format!("G92 Z{z:.3} ;the belt starts here"));
            self.pos[2] = z;
        }
        // The nozzle leaked while it warmed up, so it starts out empty.
        if c.retraction_enable {
            self.retract();
            self.recent.clear();
        }
        self.text(&format!(";LAYER_COUNT:{layers}"));
        self.out.layers = layers;
    }

    pub fn finish(mut self, end: &str, name: &str) -> Output {
        self.out.path_layers.push((self.out.path.len() / 4) as u32);
        let c = self.c;
        if self.belt.is_some() && c.machine_belt_advance_after > 0.0 {
            self.retract();
            let z = self.pos[2] + c.machine_belt_advance_after;
            self.text(&format!("G0 F1200 Z{z:.3} ;bring the finished part to the front"));
        }
        self.text("M107");
        self.text(end);
        self.text(if self.relative { "M83 ;relative extrusion mode" } else { "M82 ;absolute extrusion mode" });
        self.text("M104 S0");
        self.text(";End of Gcode");
        self.out.time = self.clock.finish();
        self.out.time_by_feature = self.clock.total;
        // What only now is known goes on top.
        let mut head = format!(
            ";FLAVOR:{}\n;TIME:{}\n;Filament used: {:.5}m\n;Layer height: {}\n",
            match self.flavor {
                Flavor::Marlin => "Marlin",
                Flavor::RepRap => "RepRap",
                Flavor::Repetier => "Repetier",
                Flavor::Other => c.machine_gcode_flavor.as_str(),
            },
            self.out.time as u64,
            self.out.filament / 1000.0,
            c.layer_height as f64 / 1000.0,
        );
        head += &format!(
            ";TARGET_MACHINE.NAME:{name}\n;Generated with cura-wasm {} (a port of CuraEngine 5.14)\n",
            env!("CARGO_PKG_VERSION")
        );
        // For print queues, which match a file with a printer that can make it, as other slicers write it
        head += &format!(";nozzle_diameter = {}\n", c.machine_nozzle_size as f64 / 1000.0);
        for (key, value) in [("filament_type", &c.filament_type), ("filament_colour", &c.filament_colour)] {
            if !value.is_empty() {
                head += &format!(";{key} = {}\n", value.replace(['\n', '\r'], " "));
            }
        }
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
