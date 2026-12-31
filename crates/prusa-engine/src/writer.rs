//! Writes lines of G-code, and knows where the nozzle is and how much filament went in: PrusaSlicer's `GCodeWriter` and `Extruder`

use std::fmt::Write;
use std::sync::Arc;

use crate::config::{flavor, Fixed};
use crate::text::{axis, FILAMENT, PLACE};
use std::f64::consts::PI;

pub type P2 = [f64; 2];
pub type P3 = [f64; 3];
pub const EPSILON: f64 = 1e-4;
/// As close as numbers in G-code can be
pub const CLOSE: f64 = 1.0 / 1000.0;

/// `quantize_xyzf`, `quantize_e`
pub fn rounded(v: f64) -> f64 {
    (v * 1000.0).round() * (1.0 / 1000.0)
}
pub fn rounded_e(v: f64) -> f64 {
    (v * 100000.0).round() * (1.0 / 100000.0)
}
pub fn rounded2(p: P2) -> P2 {
    p.map(rounded)
}
/// `is_approx`
pub fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < EPSILON
}

/// `Extruder`: what a nozzle did
#[derive(Clone, Debug)]
pub struct Nozzle {
    pub id: usize,
    set: Arc<Fixed>,
    /// Where its filament is, and how much of it went in
    pub e: f64,
    all: f64,
    pub retracted: f64,
    /// How much more goes in after that
    pub extra: f64,
    pub per_mm3: f64,
}
impl Nozzle {
    fn new(id: usize, set: &Arc<Fixed>) -> Nozzle {
        let mut out = Nozzle { id, set: set.clone(), e: 0.0, all: 0.0, retracted: 0.0, extra: 0.0, per_mm3: 0.0 };
        out.per_mm3 = *set.extrusion_multiplier.at(id);
        if !set.use_volumetric_e {
            out.per_mm3 /= out.section();
        }
        out
    }
    pub fn extrude(&mut self, more: f64) -> (f64, f64) {
        if self.set.use_relative_e_distances {
            self.e = 0.0;
        }
        let more = rounded_e(more);
        self.e += more;
        self.all += more;
        if more < 0.0 {
            self.retracted -= more;
        }
        (more, self.e)
    }
    fn retract(&mut self, length: f64, extra: f64) -> (f64, f64) {
        if self.set.use_relative_e_distances {
            self.e = 0.0;
        }
        let back = self.to_go(length);
        if back > 0.0 {
            self.e -= back;
            self.all -= back;
            self.retracted += back;
            self.extra = extra;
        }
        (back, self.e)
    }
    /// `retract_to_go`
    pub fn to_go(&self, length: f64) -> f64 {
        let v = rounded_e(length - self.retracted);
        if 0.0 < v {
            v
        } else {
            0.0
        }
    }
    fn unretract(&mut self) -> (f64, f64) {
        let out = self.extrude(self.retracted + self.extra);
        (self.retracted, self.extra) = (0.0, 0.0);
        out
    }
    /// `reset_E`
    fn reset(&mut self) -> bool {
        let some = self.e != 0.0;
        self.e = 0.0;
        some
    }
    /// `set_retracted`: what a user's own G-code says
    pub fn set_retracted(&mut self, retracted: f64, extra: f64) -> Result<(), String> {
        if retracted < -EPSILON {
            return Err("Custom G-code reports negative z_retracted.".into());
        }
        if extra < -EPSILON {
            return Err("Custom G-code reports negative z_restart_extra.".into());
        }
        (self.retracted, self.extra) =
            if retracted > EPSILON { (retracted, if extra < EPSILON { 0.0 } else { extra }) } else { (0.0, 0.0) };
        Ok(())
    }
    pub fn diameter(&self) -> f64 {
        *self.set.filament_diameter.at(self.id)
    }
    /// `filament_crossection`
    pub fn section(&self) -> f64 {
        self.diameter() * self.diameter() * 0.25 * PI
    }
    /// `extruded_volume`
    pub fn volume(&self) -> f64 {
        if self.set.use_volumetric_e {
            self.all + self.retracted
        } else {
            self.used() * self.section()
        }
    }
    /// `used_filament`
    pub fn used(&self) -> f64 {
        if self.set.use_volumetric_e {
            self.volume() / self.section()
        } else {
            self.all + self.retracted
        }
    }
    pub fn density(&self) -> f64 {
        *self.set.filament_density.at(self.id)
    }
    pub fn cost(&self) -> f64 {
        *self.set.filament_cost.at(self.id)
    }
    /// The share of a retraction that comes before the nozzle is wiped
    fn before_wipe(&self) -> f64 {
        let v = self.set.retract_before_wipe.at(self.id) * 0.01;
        let v = if 0.0 < v { v } else { 0.0 };
        if v < 1.0 {
            v
        } else {
            1.0
        }
    }
    fn speed(&self) -> i32 {
        (self.set.retract_speed.at(self.id) + 0.5).floor() as i32
    }
    fn speed_back(&self) -> i32 {
        let v = (self.set.deretract_speed.at(self.id) + 0.5).floor() as i32;
        if v > 0 {
            v
        } else {
            self.speed()
        }
    }
    /// How much is retracted, and how much more comes after: before a travel, or before another nozzle
    pub fn length(&self, change: bool) -> f64 {
        let s = &self.set;
        *if change { &s.retract_length_toolchange } else { &s.retract_length }.at(self.id)
    }
    fn restart(&self, change: bool) -> f64 {
        let s = &self.set;
        *if change { &s.retract_restart_extra_toolchange } else { &s.retract_restart_extra }.at(self.id)
    }
}

/// `GCodeWriter`
pub struct Writer {
    pub set: Arc<Fixed>,
    pub nozzles: Vec<Nozzle>,
    now: Option<usize>,
    /// Whether there is more than one nozzle
    pub many: bool,
    /// The letter for the filament, if any
    pub letter: Option<char>,
    acceleration: [u32; 2],
    most: [u32; 2],
    most_deviation: f64,
    bed: (u32, bool),
    pub at: P3,
}
fn separate(set: &Fixed) -> bool {
    set.is(&[flavor::REPETIER, flavor::MARLIN, flavor::REPRAP])
}
impl Writer {
    pub fn new(set: Arc<Fixed>) -> Writer {
        let emits = set.emits_limits();
        let most = |on: bool, v: f64| if on { v.round() as u32 } else { 0 };
        let letter = if set.is(&[flavor::MACH3, flavor::MACHINEKIT]) {
            Some('A')
        } else if set.is(&[flavor::NO_EXTRUSION]) {
            None
        } else {
            set.extrusion_axis.chars().next()
        };
        Writer {
            nozzles: vec![],
            now: None,
            many: false,
            letter,
            acceleration: [0, u32::MAX],
            most: [
                most(emits, set.machine_max_acceleration_extruding.0[0]),
                most(emits && separate(&set), set.machine_max_acceleration_travel.0[0]),
            ],
            most_deviation: if emits { set.machine_max_junction_deviation.0[0] } else { 0.0 },
            bed: (0, true),
            at: [0.0; 3],
            set,
        }
    }
    pub fn set_nozzles(&mut self, ids: &[usize]) {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        self.many = ids.last().is_some_and(|i| *i > 0);
        self.nozzles = ids.into_iter().map(|i| Nozzle::new(i, &self.set)).collect();
    }
    pub fn nozzle(&self) -> Option<&Nozzle> {
        self.now.map(|i| &self.nozzles[i])
    }
    pub fn id(&self) -> Option<usize> {
        self.nozzle().map(|n| n.id)
    }
    pub fn needs_change(&self, to: usize) -> bool {
        self.id() != Some(to)
    }
    fn is(&self, flavors: &[i32]) -> bool {
        self.set.is(flavors)
    }
    pub fn preamble(&mut self, out: &mut String) {
        if !self.is(&[flavor::MAKERWARE]) {
            out.push_str("G21 ; set units to millimeters\nG90 ; use absolute coordinates\n");
        }
        use flavor::{KLIPPER, MARLIN, MARLIN_OLD, REPETIER, REPRAP, SMOOTHIE, SPRINTER, TEACUP};
        if self.is(&[SPRINTER, REPRAP, MARLIN_OLD, MARLIN, KLIPPER, TEACUP, REPETIER, SMOOTHIE]) {
            out.push_str(if self.set.use_relative_e_distances {
                "M83 ; use relative distances for extrusion\n"
            } else {
                "M82 ; use absolute distances for extrusion\n"
            });
            self.reset_e(true, out);
        }
    }
    pub fn postamble(&self, out: &mut String) {
        if self.is(&[flavor::MACHINEKIT]) {
            out.push_str("M2 ; end of program\n");
        }
    }
    fn letter_of_heat(&self) -> char {
        if self.is(&[flavor::MACH3, flavor::MACHINEKIT]) {
            'P'
        } else {
            'S'
        }
    }
    /// `set_temperature`. `tool`: which nozzle, or none if it need not be said
    pub fn heat(&self, to: i32, wait: bool, tool: Option<usize>, out: &mut String) {
        use flavor::{MAKERWARE, REPRAP, SAILFISH, TEACUP};
        if wait && self.is(&[MAKERWARE, SAILFISH]) {
            return;
        }
        let (code, remark) = if wait && !self.is(&[TEACUP, REPRAP]) {
            ("M109", "set temperature and wait for it to be reached")
        } else {
            (if self.is(&[REPRAP]) { "G10" } else { "M104" }, "set temperature")
        };
        let _ = write!(out, "{code} {}{}", self.letter_of_heat(), to as u32);
        let some = self.many && !self.set.single_extruder_multi_material;
        if let Some(t) = tool.filter(|_| some || self.is(&[MAKERWARE, SAILFISH, REPRAP])) {
            let _ = write!(out, " {}{t}", if self.is(&[REPRAP]) { 'P' } else { 'T' });
        }
        let _ = writeln!(out, " ; {remark}");
        if wait && self.is(&[TEACUP, REPRAP]) {
            out.push_str("M116 ; wait for temperature to be reached\n");
        }
    }
    /// `set_bed_temperature`
    pub fn heat_bed(&mut self, to: i32, wait: bool, out: &mut String) {
        use flavor::{MAKERWARE, SAILFISH, TEACUP};
        let to = to as u32;
        if to == self.bed.0 && (!wait || self.bed.1) {
            return;
        }
        self.bed = (to, wait);
        let (code, remark) = if wait && !self.is(&[TEACUP]) {
            let code = if self.is(&[MAKERWARE, SAILFISH]) { "M109" } else { "M190" };
            (code, "set bed temperature and wait for it to be reached")
        } else {
            ("M140", "set bed temperature")
        };
        let _ = writeln!(out, "{code} {}{to} ; {remark}", self.letter_of_heat());
        if wait && self.is(&[TEACUP]) {
            out.push_str("M116 ; wait for bed temperature to be reached\n");
        }
    }
    /// `set_chamber_temperature`
    pub fn heat_chamber(&self, to: i32, wait: bool, out: &mut String) {
        let (code, remark) = if wait {
            ("M191", "set chamber temperature and wait for it to be reached")
        } else {
            ("M141", "set chamber temperature")
        };
        let _ = writeln!(out, "{code} S{} ; {remark}", to as u32);
    }
    /// `set_print_acceleration` and `set_travel_acceleration`
    pub fn accelerate(&mut self, travel: bool, to: u32, out: &mut String) {
        let most = self.most[travel as usize];
        let to = if most > 0 && to > most { most } else { to };
        let apart = travel && separate(&self.set);
        let last = &mut self.acceleration[apart as usize];
        if to == 0 || to == *last {
            return;
        }
        *last = to;
        let _ = if self.is(&[flavor::REPETIER]) {
            write!(out, "{} X{to} Y{to}", if apart { "M202" } else { "M201" })
        } else if self.is(&[flavor::REPRAP, flavor::MARLIN]) {
            write!(out, "M204 {}{to}", if apart { 'T' } else { 'P' })
        } else {
            write!(out, "M204 S{to}")
        };
        out.push_str(if self.set.gcode_comments { " ; adjust acceleration\n" } else { "\n" });
    }
    pub fn separate_travel(&self) -> bool {
        separate(&self.set)
    }
    /// `set_junction_deviation`
    pub fn deviation(&self, v: f64, out: &mut String) {
        if self.is(&[flavor::MARLIN]) && v > 0.0 && self.most_deviation > 0.0 {
            let v = if v <= self.most_deviation { v } else { self.most_deviation };
            let _ = writeln!(out, "M205 J{v:.3} ; sets the junction deviation, mm");
        }
    }
    pub fn reset_e(&mut self, force: bool, out: &mut String) {
        if self.is(&[flavor::MACH3, flavor::MAKERWARE, flavor::SAILFISH]) || self.set.use_relative_e_distances {
            return;
        }
        if let Some(i) = self.now {
            if !self.nozzles[i].reset() && !force {
                return;
            }
        }
        if let Some(e) = self.letter {
            let remark = if self.set.gcode_comments { " ; reset extrusion distance" } else { "" };
            let _ = writeln!(out, "G92 {e}0{remark}");
        }
    }
    /// `update_progress`
    pub fn progress(&self, done: u32, all: u32, whole: bool, out: &mut String) {
        if !self.is(&[flavor::MAKERWARE, flavor::SAILFISH]) {
            return;
        }
        let part = (100.0 * done as f64 / all as f64 + 0.5).floor() as u32;
        let part = if whole { part } else { part.min(99) };
        let remark = if self.set.gcode_comments { " ; update progress" } else { "" };
        let _ = writeln!(out, "M73 P{part}{remark}");
    }
    /// `toolchange_prefix`
    pub fn change_prefix(&self) -> &'static str {
        match self.set.gcode_flavor {
            flavor::MAKERWARE => "M135 T",
            flavor::SAILFISH => "M108 T",
            _ => "T",
        }
    }
    pub fn change(&mut self, to: usize, out: &mut String) {
        self.now = Some(self.nozzles.iter().position(|n| n.id >= to).unwrap_or(0));
        if self.many {
            let remark = if self.set.gcode_comments { " ; change extruder" } else { "" };
            let _ = writeln!(out, "{}{to}{remark}", self.change_prefix());
            self.reset_e(true, out);
        }
    }
    fn remark(&self, s: &str, out: &mut String) {
        if self.set.gcode_comments && !s.is_empty() {
            out.push_str(" ; ");
            out.push_str(s);
        }
    }
    /// `emit_e`
    fn e(&self, v: f64, out: &mut String) {
        let least = 1e-5;
        let v = if v.abs() < least {
            if v < 0.0 {
                -least
            } else {
                least
            }
        } else {
            v
        };
        if let Some(c) = self.letter {
            axis(out, c, v, FILAMENT);
        }
    }
    fn xy(p: &[f64], out: &mut String) {
        axis(out, 'X', p[0], PLACE);
        axis(out, 'Y', p[1], PLACE);
    }
    pub fn speed(&self, f: f64, mark: &str, out: &mut String) {
        out.push_str("G1");
        axis(out, 'F', f, PLACE);
        out.push_str(mark);
        out.push('\n');
    }
    fn flat(&mut self, p: P2) {
        [self.at[0], self.at[1]] = p;
    }
    /// `travel_to_xy_force`
    pub fn go_xy_always(&mut self, p: P2, remark: &str, out: &mut String) {
        out.push_str("G1");
        Writer::xy(&p, out);
        axis(out, 'F', self.set.travel_speed * 60.0, PLACE);
        self.remark(remark, out);
        out.push('\n');
        self.flat(p);
    }
    fn is_there(&self, p: P2) -> bool {
        (p[0] - self.at[0]).abs() < CLOSE && (p[1] - self.at[1]).abs() < CLOSE
    }
    pub fn go_xy(&mut self, p: P2, remark: &str, out: &mut String) {
        if !self.is_there(p) {
            self.go_xy_always(p, remark, out);
        }
    }
    /// `travel_to_xyz`
    pub fn go_xyz(&mut self, p: P3, remark: &str, out: &mut String) {
        let level = (p[2] - self.at[2]).abs() < CLOSE;
        match (self.is_there([p[0], p[1]]), level) {
            (true, true) => {}
            (true, false) => self.go_z_always(p[2], remark, out),
            (false, true) => self.go_xy_always([p[0], p[1]], remark, out),
            (false, false) => self.go_xyz_always(p, remark, out),
        }
    }
    pub fn go_xyz_always(&mut self, p: P3, remark: &str, out: &mut String) {
        out.push_str("G1");
        Writer::xy(&p, out);
        axis(out, 'Z', p[2], PLACE);
        let mut speed = self.set.travel_speed;
        let most = self.set.travel_speed_z;
        if most != 0.0 {
            let v = [p[0] - self.at[0], p[1] - self.at[1], p[2] - self.at[2]];
            let far = ((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2]).sqrt();
            let up = v[2].abs() / far;
            if up * speed > most {
                speed = most / up;
            }
        }
        axis(out, 'F', speed * 60.0, PLACE);
        self.remark(remark, out);
        out.push('\n');
        self.at = p;
    }
    pub fn go_z(&mut self, z: f64, remark: &str, out: &mut String) {
        if (self.at[2] - z).abs() >= CLOSE {
            self.go_z_always(z, remark, out);
        }
    }
    pub fn go_z_always(&mut self, z: f64, remark: &str, out: &mut String) {
        let v = self.set.travel_speed_z;
        out.push_str("G1");
        axis(out, 'Z', z, PLACE);
        axis(out, 'F', if v == 0.0 { self.set.travel_speed } else { v } * 60.0, PLACE);
        self.remark(remark, out);
        out.push('\n');
        self.at[2] = z;
    }
    /// How far the filament is once that much more went in
    fn more(&mut self, e: f64) -> f64 {
        self.now.map_or(0.0, |i| self.nozzles[i].extrude(e).1)
    }
    fn end(&mut self, e: f64, remark: &str, out: &mut String) {
        let e = self.more(e);
        self.e(e, out);
        self.remark(remark, out);
        out.push('\n');
    }
    /// `extrude_to_xy`
    pub fn line(&mut self, p: P2, e: f64, remark: &str, out: &mut String) {
        self.flat(p);
        out.push_str("G1");
        Writer::xy(&p, out);
        self.end(e, remark, out);
    }
    /// `extrude_to_xyz`
    pub fn slope(&mut self, p: P3, e: f64, out: &mut String) {
        self.at = p;
        out.push_str("G1");
        Writer::xy(&p, out);
        axis(out, 'Z', p[2], PLACE);
        self.end(e, "", out);
    }
    /// `extrude_to_xy_G2G3IJ`. `center`: from where it begins
    pub fn arc(&mut self, p: P2, center: P2, ccw: bool, e: f64, remark: &str, out: &mut String) {
        self.flat(p);
        out.push_str(if ccw { "G3" } else { "G2" });
        Writer::xy(&p, out);
        for (c, v) in ['I', 'J'].into_iter().zip(center) {
            if v != 0.0 {
                axis(out, c, v, PLACE);
            }
        }
        self.end(e, remark, out);
    }
    /// `retract` and `retract_for_toolchange`. `part`: only what comes before wiping
    pub fn retract(&mut self, change: bool, part: bool, out: &mut String) {
        let Some(i) = self.now else { return };
        let n = &self.nozzles[i];
        let share = if part { n.before_wipe() } else { 1.0 };
        let (mut length, mut extra) = (share * n.length(change), n.restart(change));
        if self.set.use_firmware_retraction {
            length = 1.0;
        }
        if self.set.use_volumetric_e {
            let area = n.diameter() * n.diameter() * PI / 4.0;
            length *= area;
            extra *= area;
        }
        let (by, e) = self.nozzles[i].retract(length, extra);
        if by != 0.0 {
            if self.set.use_firmware_retraction {
                out.push_str(if self.is(&[flavor::MACHINEKIT]) { "G22 ; retract\n" } else { "G10 ; retract\n" });
            } else if self.letter.is_some() {
                let remark = if change { "retract for toolchange" } else { "retract" };
                self.move_e(e, self.nozzles[i].speed(), remark, out);
            }
        }
        if self.is(&[flavor::MAKERWARE]) {
            out.push_str("M103 ; extruder off\n");
        }
    }
    fn move_e(&self, e: f64, speed: i32, remark: &str, out: &mut String) {
        out.push_str("G1");
        self.e(e, out);
        axis(out, 'F', speed as f64 * 60.0, PLACE);
        self.remark(remark, out);
        out.push('\n');
    }
    pub fn unretract(&mut self, out: &mut String) {
        if self.is(&[flavor::MAKERWARE]) {
            out.push_str("M101 ; extruder on\n");
        }
        let Some(i) = self.now else { return };
        let (by, e) = self.nozzles[i].unretract();
        if by != 0.0 {
            if self.set.use_firmware_retraction {
                out.push_str(if self.is(&[flavor::MACHINEKIT]) { "G23 ; unretract\n" } else { "G11 ; unretract\n" });
                self.reset_e(false, out);
            } else if self.letter.is_some() {
                self.move_e(e, self.nozzles[i].speed_back(), " ; unretract", out);
            }
        }
    }
}
