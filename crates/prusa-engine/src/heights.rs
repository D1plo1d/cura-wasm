//! How high the layers of an object are: PrusaSlicer's `Slicing`

use crate::config::{Fixed, OfObject};

pub const EPSILON: f64 = 0.0001;
fn less(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
fn more(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}
/// `is_approx`
fn alike(a: f64, b: f64) -> bool {
    (a - b).abs() < EPSILON
}
/// `lerp`
fn mix(a: f64, b: f64, t: f64) -> f64 {
    (1.0 - t) * a + t * b
}

/// `SlicingParameters`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heights {
    pub base_raft: usize,
    pub interface_raft: usize,
    pub base_raft_height: f64,
    pub interface_raft_height: f64,
    pub contact_raft_height: f64,
    pub height: f64,
    pub least: f64,
    pub most: f64,
    pub most_support: f64,
    pub first_print: f64,
    pub first_object: f64,
    pub soluble: bool,
    pub gap_raft: f64,
    /// Between an object and supports on it, and between supports and what they hold
    pub gap_below: f64,
    pub gap_above: f64,
    pub raft_base_top: f64,
    pub raft_interface_top: f64,
    pub raft_contact_top: f64,
    pub from: f64,
    pub to: f64,
    /// The same if the object did not shrink
    pub to_plain: f64,
    pub shrink: f64,
}
impl Heights {
    /// `height`: of the object, `nozzles`: those that print it, `shrink`: how much larger it has to be
    pub fn new(f: &Fixed, o: &OfObject, height: f64, nozzles: &[usize], shrink: f64) -> Heights {
        let least_of = |i: usize| {
            let v = *f.min_layer_height.at(i);
            if v == 0.0 {
                0.07
            } else {
                more(0.01, v)
            }
        };
        let most_of = |i: usize| {
            let v = *f.max_layer_height.at(i);
            more(least_of(i), if v == 0.0 { 0.75 * f.nozzle_diameter.at(i) } else { v })
        };
        // 0, for the nozzle at hand, wraps around in the original, where no list is that long.
        let nozzle = |v: i32| (v as usize).wrapping_sub(1);
        let (base, dense) = (nozzle(o.support_material_extruder), nozzle(o.support_material_interface_extruder));
        let first = if f.first_layer_height.value <= 0.0 { o.layer_height } else { f.first_layer_height.value };
        let mut p = Heights {
            height: o.layer_height,
            first_print: first,
            first_object: first,
            to: height * shrink,
            to_plain: height,
            shrink,
            base_raft: o.raft_layers as usize,
            soluble: o.support_material_contact_distance == 0.0,
            least: 0.01,
            most: f64::MAX,
            ..Heights::default()
        };
        if o.support_material || p.base_raft > 0 || o.support_material_enforce_layers > 0 {
            p.least = more(least_of(base), least_of(dense));
            p.most = less(most_of(base), most_of(dense));
            p.most_support = p.most;
        }
        for i in if nozzles.is_empty() { &[0] } else { nozzles } {
            p.least = more(p.least, least_of(*i));
            p.most = less(p.most, most_of(*i));
        }
        p.least = less(p.least, p.height);
        p.most = more(p.most, p.height);
        if !p.soluble {
            p.gap_raft = o.raft_contact_distance;
            p.gap_below = o.support_material_bottom_contact_distance;
            p.gap_above = o.support_material_contact_distance;
            if p.gap_below <= 0.0 {
                p.gap_below = p.gap_above;
            }
        }
        if p.base_raft > 0 {
            let of = |i: usize| more(p.height, 0.75 * f.nozzle_diameter.at(i));
            p.interface_raft = p.base_raft.div_ceil(2);
            p.base_raft -= p.interface_raft;
            p.base_raft_height = of(base);
            p.interface_raft_height = of(dense);
            p.contact_raft_height = of(dense);
            p.first_object = p.height;
        }
        if p.rafts() > 0 {
            if p.rafts() == 1 {
                p.contact_raft_height = first;
                p.raft_contact_top = first;
            } else {
                p.raft_base_top = first + p.base_raft.wrapping_sub(1) as f64 * p.base_raft_height;
                p.raft_interface_top = p.raft_base_top + (p.interface_raft - 1) as f64 * p.interface_raft_height;
                p.raft_contact_top = p.raft_interface_top + p.contact_raft_height;
            }
            p.from = p.raft_contact_top + p.gap_raft;
            p.to += p.from;
            p.to_plain += p.from;
        }
        p
    }
    pub fn rafts(&self) -> usize {
        self.base_raft + self.interface_raft
    }
    fn tall(&self) -> f64 {
        self.to - self.from
    }
    fn tall_plain(&self) -> f64 {
        self.to_plain - self.from
    }
    /// How high layers are at which height, as pairs: `given`, if it fits the object, or from `ranges` of heights
    pub fn profile(&self, given: &[f64], ranges: &[([f64; 2], f64)]) -> Vec<f64> {
        let fits = given.len() >= 2 && given.len().is_multiple_of(2);
        if fits && (given[given.len() - 2] - self.to_plain + self.from).abs() <= 1e-3 {
            return given.to_vec();
        }
        // `layer_height_profile_from_ranges`
        let mut own: Vec<([f64; 2], f64)> = vec![];
        if self.rafts() == 0 {
            own.push(([0.0, self.first_object], self.first_object));
        }
        for ([low, high], h) in ranges {
            let high = less(*high, self.tall());
            let low = own.last().map_or(*low, |l| more(*low, l.0[1]));
            if low + EPSILON < high {
                own.push(([low, high], *h));
            }
        }
        let mut out: Vec<f64> = vec![];
        fn add(out: &mut Vec<f64>, z: f64, h: f64) {
            let n = out.len();
            if n > 0 && alike(out[n - 1], h) {
                if alike(out[n - 2], z) {
                    return;
                }
                if n >= 4 && alike(out[n - 3], h) {
                    out[n - 2] = z;
                    return;
                }
            }
            out.extend([z, h]);
        }
        let last = |out: &Vec<f64>| if out.is_empty() { 0.0 } else { out[out.len() - 2] };
        for ([low, high], h) in own {
            let z = last(&out);
            if low > z + EPSILON {
                add(&mut out, z, self.height);
                add(&mut out, low, self.height);
            }
            add(&mut out, low, h);
            add(&mut out, high, h);
        }
        let z = last(&out);
        if z < self.tall_plain() {
            add(&mut out, z, self.height);
            add(&mut out, self.tall_plain(), self.height);
        }
        out
    }
    /// `generate_object_layers`: where each layer begins and ends
    pub fn layers(&self, profile: &[f64]) -> Vec<[f64; 2]> {
        let (mut z, mut at) = (0.0, 0);
        let mut out = vec![];
        if self.rafts() == 0 {
            z = self.first_object;
            out.push([0.0, z]);
        }
        let mut middle = z + 0.5 * self.least;
        while middle < self.tall() {
            let mut height = self.least;
            if at < profile.len() {
                let mut next = at + 2;
                while next < profile.len() && middle >= profile[next] * self.shrink {
                    at = next;
                    next += 2;
                }
                let z1 = profile[at] * self.shrink;
                height = profile[at + 1];
                if next < profile.len() {
                    height = mix(height, profile[next + 1], (middle - z1) / (profile[next] * self.shrink - z1));
                }
            }
            middle = z + 0.5 * height;
            if middle >= self.tall() {
                break;
            }
            out.push([z, z + height]);
            z += height;
            middle = z + 0.5 * self.least;
        }
        out
    }
}
