//! How long the printer will take: CuraEngine's `TimeEstimateCalculator`, which follows the
//! motion planner of Marlin.

use crate::cfg::Cfg;
use crate::config::Feature;

const SLOWEST: f64 = 0.05;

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
    pub total: [f64; 12],
}

#[inline]
fn allowed(accel: f64, target: f64, distance: f64) -> f64 {
    (target * target + 2.0 * accel * distance).sqrt()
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
            jerk_xy: or(c.machine_max_jerk_xy, 20.0),
            jerk_z: or(c.machine_max_jerk_z, 0.4),
            jerk_e: or(c.machine_max_jerk_e, 5.0),
            min_speed: c.machine_minimum_feedrate,
            accel: or(c.machine_acceleration, 3000.0),
            at: [0.0; 4],
            speed: [0.0; 4],
            nominal: 0.0,
            blocks: vec![],
            extra: 0.0,
            total: [0.0; 12],
        }
    }
    pub fn set_accel(&mut self, a: f64) {
        self.accel = a;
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
        let mut distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if distance == 0.0 {
            distance = d[3].abs();
        }
        let mut factor = 1f64;
        let mut v = [0.0; 4];
        for i in 0..4 {
            v[i] = d[i] * nominal / distance;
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
            let xy = ((v[0] - p[0]).powi(2) + (v[1] - p[1]).powi(2)).sqrt();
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

    /// Only a change of place, as `G92` makes.
    pub fn set_e(&mut self, e: f64) {
        self.at[3] = e;
    }

    /// Finishes what was planned so far, and returns the time in all.
    pub fn finish(&mut self) -> f64 {
        let b = &mut self.blocks;
        for i in (0..b.len().saturating_sub(1)).rev() {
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
        for i in 0..b.len() {
            let c = b[i];
            let exit = b.get(i + 1).map_or(SLOWEST, |n| n.entry);
            let (a, l) = (c.accel.max(1e-6), c.distance);
            let gain = |from: f64, to: f64| (to * to - from * from) / (2.0 * a);
            let mut up = gain(c.entry, c.nominal);
            let down = gain(exit, c.nominal);
            let mut flat = l - up - down;
            if flat < 0.0 {
                up = ((2.0 * a * l - c.entry * c.entry + exit * exit) / (4.0 * a)).clamp(0.0, l);
                flat = 0.0;
            }
            let time = |v: f64, d: f64| (-v + (v * v + 2.0 * a * d).max(0.0).sqrt()) / a;
            self.total[c.feature as usize] += time(c.entry, up) + flat / c.nominal + time(exit, l - up - flat);
        }
        b.clear();
        self.total[0] += std::mem::take(&mut self.extra);
        self.total.iter().sum()
    }
}
