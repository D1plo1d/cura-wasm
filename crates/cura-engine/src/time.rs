//! How long the printer will take: CuraEngine's `TimeEstimateCalculator`, which follows the
//! motion planner of Marlin.

use crate::cfg::Cfg;
use crate::config::Feature;

const SLOWEST: f64 = 0.05;
/// `NumPrintFeatureTypes`
pub const FEATURES: usize = 15;

#[derive(Clone, Copy)]
struct Block {
    distance: f64,
    nominal: f64,
    accel: f64,
    entry: f64,
    max_entry: f64,
    long: bool,
    feature: u8,
}

pub struct Clock {
    max_speed: [f64; 4],
    max_accel: [f64; 4],
    jerk_xy: f64,
    jerk_z: f64,
    jerk_e: f64,
    min_speed: f64,
    accel: f64,
    at: [f64; 4],
    speed: [f64; 4],
    nominal: f64,
    blocks: Vec<Block>,
    pub extra: f64,
    /// Seconds by feature
    pub total: [f64; FEATURES],
}

/// `maxAllowableSpeed`, for a deceleration
#[inline]
fn allowed(accel: f64, target: f64, distance: f64) -> f64 {
    (target * target - 2.0 * -accel * distance).sqrt()
}

impl Clock {
    pub fn new(c: &Cfg) -> Clock {
        let or = |v: f64, d: f64| if v > 0.0 { v } else { d };
        Clock {
            max_speed: [
                or(c.machine_max_feedrate_x, 600.0),
                or(c.machine_max_feedrate_y, 600.0),
                or(c.machine_max_feedrate_z, 40.0),
                or(c.machine_max_feedrate_e, 25.0),
            ],
            max_accel: [
                or(c.machine_max_acceleration_x, 9000.0),
                or(c.machine_max_acceleration_y, 9000.0),
                or(c.machine_max_acceleration_z, 100.0),
                or(c.machine_max_acceleration_e, 10000.0),
            ],
            jerk_xy: c.machine_max_jerk_xy,
            jerk_z: c.machine_max_jerk_z,
            jerk_e: c.machine_max_jerk_e,
            min_speed: c.machine_minimum_feedrate,
            accel: or(c.machine_acceleration, 3000.0),
            at: [0.0; 4],
            speed: [0.0; 4],
            nominal: 0.0,
            blocks: vec![],
            extra: 0.0,
            total: [0.0; FEATURES],
        }
    }
    pub fn set_accel(&mut self, a: f64) {
        self.accel = a;
    }
    /// `addTime`
    pub fn wait(&mut self, seconds: f64) {
        self.extra += seconds;
    }
    pub fn set_jerk(&mut self, j: f64) {
        self.jerk_xy = j;
    }

    pub fn go(&mut self, to: [f64; 4], speed: f64, feature: Feature) {
        let mut d = [0.0; 4];
        let mut most = 0f64;
        for i in 0..4 {
            d[i] = to[i] - self.at[i];
            most = most.max(d[i].abs());
        }
        if most <= 0.0 {
            return;
        }
        let mut nominal = speed.max(self.min_speed);
        // In single precision, as in the original
        let mut distance = ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) as f32).sqrt() as f64;
        if distance == 0.0 {
            distance = d[3].abs();
        }
        let mut factor = 1f64;
        let mut v = [0.0; 4];
        for i in 0..4 {
            v[i] = (d[i] * nominal) / distance;
            if v[i].abs() > self.max_speed[i] {
                factor = factor.min(self.max_speed[i] / v[i].abs());
            }
        }
        if factor < 1.0 {
            v.iter_mut().for_each(|v| *v *= factor);
            nominal *= factor;
        }
        let mut accel = self.accel;
        for i in 0..4 {
            if accel * (d[i].abs() / distance) > self.max_accel[i] {
                accel = self.max_accel[i];
            }
        }
        let mut junction = self.jerk_xy / 2.0;
        if v[2].abs() > self.jerk_z / 2.0 {
            junction = junction.min(self.jerk_z / 2.0);
        }
        if v[3].abs() > self.jerk_e / 2.0 {
            junction = junction.min(self.jerk_e / 2.0);
        }
        junction = junction.min(nominal);
        if !self.blocks.is_empty() && self.nominal > 0.0001 {
            let p = &self.speed;
            let xy = ((v[0] - p[0]) * (v[0] - p[0]) + (v[1] - p[1]) * (v[1] - p[1])).sqrt();
            let mut f = 1f64;
            if xy > self.jerk_xy {
                f = self.jerk_xy / xy;
            }
            let (z, e) = ((v[2] - p[2]).abs(), (v[3] - p[3]).abs());
            if z > self.jerk_z {
                f = f.min(self.jerk_z / z);
            }
            if e > self.jerk_e {
                f = f.min(self.jerk_e / e);
            }
            junction = self.nominal.min(nominal * f);
        }
        let v_max = allowed(accel, SLOWEST, distance);
        self.blocks.push(Block {
            distance,
            nominal,
            accel,
            entry: junction.min(v_max),
            max_entry: junction,
            long: nominal <= v_max,
            feature: feature as u8,
        });
        self.speed = v;
        self.nominal = nominal;
        self.at = to;
    }

    /// Finishes what was planned so far, and returns the time in all.
    pub fn finish(&mut self) -> f64 {
        let b = &mut self.blocks;
        // The very first one is passed over, as in the original.
        for i in (1..b.len().saturating_sub(1)).rev() {
            let next = b[i + 1].entry;
            let c = &mut b[i];
            if c.entry != c.max_entry {
                c.entry = if !c.long && c.max_entry > next {
                    c.max_entry.min(allowed(c.accel, next, c.distance))
                } else {
                    c.max_entry
                };
            }
        }
        for i in 1..b.len() {
            let p = b[i - 1];
            if !p.long && p.entry < b[i].entry {
                b[i].entry = b[i].entry.min(allowed(p.accel, p.entry, p.distance));
            }
        }
        let mut sums = [0.0; FEATURES];
        for i in 0..b.len() {
            let c = b[i];
            let exit = b.get(i + 1).map_or(SLOWEST, |n| n.entry);
            // `calculateTrapezoidForBlock`, by way of the ratios to the nominal speed
            let (from, to) = (c.nominal * (c.entry / c.nominal), c.nominal * (exit / c.nominal));
            let a = c.accel;
            let mut up = if a == 0.0 { 0.0 } else { (c.nominal * c.nominal - from * from) / (2.0 * a) };
            let down = if a == 0.0 { 0.0 } else { (to * to - c.nominal * c.nominal) / (2.0 * -a) };
            let mut flat = c.distance - up - down;
            if flat < 0.0 {
                let l = c.distance;
                let cross = if a == 0.0 { 0.0 } else { (2.0 * a * l - from * from + to * to) / (4.0 * a) };
                up = cross.max(0.0).min(l);
                flat = 0.0;
            }
            let after = up + flat;
            let time = |v: f64, d: f64| (-v + (v * v - 2.0 * a * -d).max(0.0).sqrt()) / a;
            let sum = &mut sums[c.feature as usize];
            // `Duration` counts time spans below zero as none.
            for t in [time(from, up), (after - up) / c.nominal, time(to, c.distance - after)] {
                *sum += t.max(0.0);
            }
        }
        b.clear();
        sums[0] = std::mem::take(&mut self.extra);
        self.total.iter_mut().zip(sums).for_each(|(t, s)| *t += s);
        self.total.iter().sum()
    }
}
