//! Which nozzles print at which height, and in which order: PrusaSlicer's `ToolOrdering`

use crate::config::{Fixed, OfObject, OfRegion, OfTower};
use crate::print::{is, Object, Part, MIXED};
use crate::whole::Code;

const EPSILON: f64 = 0.0001;
/// No nozzle
pub const NONE: u32 = u32::MAX;

/// `LayerTools`
#[derive(Clone, Default, Debug)]
pub struct Level {
    pub z: f64,
    /// Whether something of an object or of its supports is there
    pub object: bool,
    pub support: bool,
    pub nozzles: Vec<u32>,
    /// One for all that is there, from 1, or 0
    pub instead: u32,
    pub for_color: u32,
    pub skirt: bool,
    pub tower: bool,
    /// How many changes there are to be room for on the tower, and how high the tower's layer is
    pub changes: usize,
    pub tower_height: f64,
    /// Which of the user's own
    pub code: Option<usize>,
    /// Whether there is something that another nozzle may print to be cleaned, and whether one does
    pub may_clean: bool,
    pub cleans: bool,
}
#[derive(Clone, Debug)]
pub struct Order {
    pub levels: Vec<Level>,
    pub first: u32,
    pub last: u32,
    pub all: Vec<u32>,
}
/// What is known of a print
pub struct About<'a> {
    pub fixed: &'a Fixed,
    pub tower: &'a OfTower,
    pub regions: &'a [OfRegion],
    pub codes: &'a [Code],
    /// `CustomGCode::Mode`: 1 one nozzle, 2 several as one, 3 several
    pub mode: i32,
    /// Those that print objects
    pub nozzles: &'a [u32],
}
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
fn sorted(v: &mut Vec<u32>) {
    v.sort_unstable();
    v.dedup();
}
impl Level {
    fn new(z: f64) -> Level {
        Level { z, ..Level::default() }
    }
    pub fn wall_nozzle(&self, r: &OfRegion) -> u32 {
        (if self.instead == 0 { r.perimeter_extruder as u32 } else { self.instead }).wrapping_sub(1)
    }
    pub fn infill_nozzle(&self, r: &OfRegion) -> u32 {
        (if self.instead == 0 { r.infill_extruder as u32 } else { self.instead }).wrapping_sub(1)
    }
    fn nozzle(&self, p: &Part, r: &OfRegion) -> u32 {
        let own = if self.instead != 0 {
            self.instead
        } else if !is::infill(p.role()) {
            r.perimeter_extruder as u32
        } else if p.some().first().is_some_and(|p| is::solid(p.role())) {
            r.solid_infill_extruder as u32
        } else {
            r.infill_extruder as u32
        };
        own.saturating_sub(1)
    }
    /// `is_overriddable`: whether a nozzle may print it to be cleaned
    pub fn may(&self, p: &Part, fixed: &Fixed, o: &OfObject, r: &OfRegion) -> bool {
        if *fixed.filament_soluble.at(self.nozzle(p, r) as usize) {
            return false;
        }
        o.wipe_into_objects || r.wipe_into_infill && p.role() == crate::print::as_a::SPARSE
    }
    /// `is_extruder_order`
    pub fn before(&self, a: u32, b: u32) -> bool {
        a != b && self.nozzles.iter().find(|n| **n == a || **n == b) == Some(&a)
    }
}
/// `calc_max_layer_height`
fn most_height(f: &Fixed, height: f64) -> f64 {
    let mut out = f64::MAX;
    for (i, d) in f.nozzle_diameter.0.iter().enumerate() {
        let h = *f.max_layer_height.at(i);
        out = less(out, if h == 0.0 { 0.75 * d } else { h });
    }
    more(out, height)
}
fn heights(o: &Object) -> impl Iterator<Item = f64> + '_ {
    o.layers.iter().chain(&o.supports).map(|l| l.z)
}
impl Order {
    fn new(mut zs: Vec<f64>) -> Order {
        zs.sort_by(f64::total_cmp);
        zs.dedup();
        let mut levels = vec![];
        let mut i = 0;
        while i < zs.len() {
            let most = zs[i] + EPSILON;
            let n = zs[i..].iter().take_while(|z| **z <= most).count().max(1);
            levels.push(Level::new(0.5 * (zs[i] + zs[i + n - 1])));
            i += n;
        }
        Order { levels, first: NONE, last: NONE, all: vec![] }
    }
    /// For one object alone
    pub fn of_object(a: &About, o: &Object, first: u32) -> Order {
        let Some(bottom) = o.layers.first() else { return Order::new(vec![]) };
        let mut out = Order::new(heights(o).collect());
        let most = most_height(a.fixed, o.set.layer_height);
        out.collect(a, o, &[], &[], false);
        out.reorder(a, first, false);
        out.partitions(bottom.z - bottom.height, most);
        out.statistics(false);
        out.skirts(most);
        out
    }
    /// For all together. `prime`: whether all nozzles but the first one are primed before the print
    pub fn of_print(a: &About, objects: &[Object], first: u32, prime: bool) -> Order {
        let mut out = Order::new(objects.iter().flat_map(heights).collect());
        let (mut bottom, mut most) = (0.0, 0.0);
        for o in objects {
            if let Some(l) = o.layers.iter().find(|l| l.has_plastic()) {
                bottom = l.z - l.height;
            }
            most = more(most, o.set.layer_height);
        }
        let most = most_height(a.fixed, most);
        let count = a.fixed.nozzle_diameter.0.len();
        let some = |kind: i32| a.codes.iter().filter(move |c| c.kind == kind);
        let (mut changes, mut colors) = (vec![], vec![]);
        if count > 1 && a.nozzles.len() == 1 && a.mode == 2 {
            let nozzle = |n: i32| if n as usize > count { 1 } else { n as u32 };
            changes.extend(some(2).map(|c| (c.z, nozzle(c.nozzle))));
        }
        if count > 1 && a.mode == 3 && !a.fixed.single_extruder_multi_material {
            colors.extend(some(0).filter(|c| c.nozzle as usize <= count).map(|c| (c.z, c.nozzle as u32)));
        }
        for o in objects {
            out.collect(a, o, &changes, &colors, true);
        }
        out.reorder(a, first, true);
        out.partitions(bottom, most);
        if out.tower_nozzle(a) {
            out.levels.iter_mut().flat_map(|l| &mut l.nozzles).for_each(|n| *n += 1);
            out.reorder(a, first, true);
            out.partitions(bottom, most);
        }
        out.statistics(prime);
        out.skirts(most);
        out
    }
    /// `tools_for_layer`
    pub fn at(&self, z: f64) -> usize {
        let from = self.levels.partition_point(|l| l.z < z - EPSILON).min(self.levels.len() - 1);
        let mut near = (self.levels[from].z - z).abs();
        let mut out = from;
        for (i, l) in self.levels.iter().enumerate().skip(from + 1) {
            let d = (l.z - z).abs();
            if d >= near {
                break;
            }
            (near, out) = (d, i);
        }
        out
    }
    /// `collect_extruders`. `clean`: whether nozzles may be cleaned in objects
    fn collect(&mut self, a: &About, o: &Object, changes: &[(f64, u32)], colors: &[(f64, u32)], clean: bool) {
        for l in &o.supports {
            let k = self.at(l.z);
            let level = &mut self.levels[k];
            let role = l.support.as_ref().map_or(0, |s| s.0.role());
            let base = role == MIXED || role == crate::print::as_a::SUPPORT;
            let dense = role == MIXED || role == crate::print::as_a::INTERFACE;
            level.nozzles.extend(base.then_some(o.set.support_material_extruder as u32));
            level.nozzles.extend(dense.then_some(o.set.support_material_interface_extruder as u32));
            level.support |= base || dense;
        }
        let (mut next, mut color, mut instead) = (0, 0, 0);
        for l in &o.layers {
            let k = self.at(l.z);
            let level = &mut self.levels[k];
            while let Some(c) = changes.get(next).filter(|c| c.0 < l.z + EPSILON) {
                instead = c.1;
                next += 1;
            }
            level.instead = instead;
            while let Some(c) = colors.get(color).filter(|c| c.0 < l.z + EPSILON) {
                if (c.0 - l.z).abs() < EPSILON {
                    level.for_color = c.1;
                    level.nozzles.push(c.1);
                }
                color += 1;
            }
            for r in &l.regions {
                let set = &a.regions[r.which];
                let own = |level: &mut Level, all: &[Part]| {
                    let mut out = !clean;
                    for p in all.iter().filter(|_| clean) {
                        if level.may(p, a.fixed, &o.set, set) {
                            level.may_clean = true;
                        } else {
                            out = true;
                        }
                    }
                    out
                };
                let walls = r.walls.some();
                if !walls.is_empty() {
                    if own(level, walls) {
                        level.nozzles.push(if instead == 0 { set.perimeter_extruder as u32 } else { instead });
                    }
                    level.object = true;
                }
                let (mut sparse, mut solid) = (false, false);
                for p in r.fills.some() {
                    let role = p.some().first().map_or(0, Part::role);
                    if is::solid(role) {
                        solid = true;
                    } else if role != 0 {
                        sparse = true;
                    }
                }
                if own(level, r.fills.some()) {
                    if instead == 0 {
                        level.nozzles.extend(solid.then_some(set.solid_infill_extruder as u32));
                        level.nozzles.extend(sparse.then_some(set.infill_extruder as u32));
                    } else if solid || sparse {
                        level.nozzles.push(instead);
                    }
                }
                level.object |= solid || sparse;
            }
        }
        for l in &mut self.levels {
            sorted(&mut l.nozzles);
            if l.nozzles.is_empty() && l.object {
                l.nozzles.push(0);
            }
        }
    }
    /// `reorder_extruders`: from 1 before it, from 0 after it
    fn reorder(&mut self, a: &About, first: u32, whole: bool) {
        let Some(bottom) = self.levels.first().map(|l| l.z) else { return };
        let mut last = first.wrapping_add(1);
        if first == NONE {
            let Some(n) = self.levels.iter().flat_map(|l| &l.nozzles).find(|n| **n > 0) else { return };
            last = *n;
        }
        for l in &mut self.levels {
            let all = &mut l.nozzles;
            if all.is_empty() {
                continue;
            }
            if all[..] == [0] {
                all[0] = last;
            } else {
                if all[0] == 0 {
                    all.remove(0);
                }
                if !whole || a.tower.toolchange_ordering == 0 {
                    if let Some(i) = all.iter().position(|n| *n == last) {
                        all[..=i].rotate_right(1);
                    }
                }
                if l.z == bottom && whole && a.fixed.wipe_tower {
                    // One that dissolves sticks to the bed best.
                    let dissolves = |n: &u32| *a.fixed.filament_soluble.at((*n as usize).wrapping_sub(1));
                    if let Some(i) = all.iter().position(dissolves) {
                        all.swap(0, i);
                    }
                } else if l.for_color != 0 {
                    if let Some(i) = all.iter().position(|n| *n == l.for_color) {
                        all[..=i].rotate_right(1);
                    }
                }
            }
            last = all[all.len() - 1];
        }
        self.levels.iter_mut().flat_map(|l| &mut l.nozzles).for_each(|n| *n = n.wrapping_sub(1));
    }
    /// `fill_wipe_tower_partitions`: how much room each layer needs on the tower, and which layers it has
    fn partitions(&mut self, bottom: f64, most: f64) {
        let all = &mut self.levels;
        if all.is_empty() {
            return;
        }
        let mut last = None;
        for l in all.iter_mut() {
            l.changes = l.nozzles.len();
            if let [a, .., b] | [a @ b] = l.nozzles[..] {
                if last.is_none_or(|n| n == a) {
                    l.changes -= 1;
                }
                last = Some(b);
            }
        }
        for i in (0..all.len() - 1).rev() {
            all[i].changes = all[i].changes.max(all[i + 1].changes);
        }
        for l in all.iter_mut() {
            l.tower = l.object && l.changes > 0 || l.z < bottom + EPSILON;
        }
        // The gap between a raft and the object, which the tower has not
        let gap = |i: &usize| all[*i].z < bottom + EPSILON && all[i + 1].z >= bottom + EPSILON;
        if let Some(i) = (0..all.len() - 1).find(gap) {
            if let Some(j) = (i + 1..all.len()).find(|j| all[*j].tower) {
                if all[j].z - all[i].z > most + EPSILON {
                    let mut new = Level::new(0.5 * (all[i].z + all[j].z));
                    let j = (i + 1..all.len()).find(|j| all[*j].z >= new.z - EPSILON).unwrap_or(j);
                    if (all[j].z - new.z).abs() < EPSILON {
                        all[j].tower = true;
                    } else {
                        new.tower = true;
                        new.nozzles.extend(all[j].nozzles.first());
                        new.changes = all[j].changes;
                        all.insert(j, new);
                    }
                }
            }
        }
        for i in 0..all.len() - 1 {
            let (Some(back), Some(front)) = (all[i].nozzles.last(), all[i + 1].nozzles.first()) else { break };
            if !all[i + 1].tower && (front != back || all[i + 1].nozzles.len() > 1) {
                all[i + 1].tower = true;
            }
            let mut last = all[i + 1].z;
            let mut j = i + 2;
            while j < all.len() - 1 && !all[j].tower {
                if all[j + 1].z - last > most + EPSILON {
                    all[j].tower = true;
                    last = all[j].z;
                }
                j += 1;
            }
        }
        let mut last = 0.0;
        for l in all.iter_mut().filter(|l| l.tower) {
            l.tower_height = l.z - last;
            last = l.z;
        }
    }
    /// `insert_wipe_tower_extruder`
    fn tower_nozzle(&mut self, a: &About) -> bool {
        let own = a.tower.wipe_tower_extruder;
        if !a.fixed.wipe_tower || own == 0 {
            return false;
        }
        let mut changed = false;
        for l in self.levels.iter_mut().filter(|l| l.changes > 0) {
            l.nozzles.push(own as u32 - 1);
            sorted(&mut l.nozzles);
            changed = true;
        }
        changed
    }
    /// `collect_extruder_statistics`
    fn statistics(&mut self, prime: bool) {
        let some = || self.levels.iter().flat_map(|l| &l.nozzles);
        (self.first, self.last) = (*some().next().unwrap_or(&NONE), *some().next_back().unwrap_or(&NONE));
        self.all = some().copied().collect();
        sorted(&mut self.all);
        if prime && !self.all.is_empty() {
            // The one that prints first is primed last.
            self.all.retain(|n| *n != self.first);
            self.all.push(self.first);
            self.first = self.all[0];
        }
    }
    /// `mark_skirt_layers`
    fn skirts(&mut self, most: f64) {
        let all = &mut self.levels;
        if all.first().is_none_or(|l| l.nozzles.is_empty()) {
            return;
        }
        let mut i = 0;
        loop {
            all[i].skirt = true;
            let Some(j) = (i + 1..all.len()).find(|j| all[*j].object) else { return };
            let mut last = all[i].z;
            let mut k = i + 1;
            while k < j {
                if all[k + 1].z - last > most + EPSILON {
                    while all[k].nozzles.is_empty() {
                        k -= 1;
                    }
                    if all[k].skirt {
                        break;
                    }
                    all[k].skirt = true;
                    last = all[k].z;
                }
                k += 1;
            }
            i = j;
        }
    }
    /// `assign_custom_gcodes`: pauses, changes of colour and what else the user wants at some heights
    pub fn codes(&mut self, a: &About) {
        let count = a.fixed.nozzle_diameter.0.len();
        let mode = match (count, a.nozzles.len()) {
            (1, _) => 1,
            (_, 1) => 2,
            _ => 3,
        };
        let skip = (mode == 3) != (a.mode == 3);
        let as_colors = mode == 1 && a.mode == 2;
        let mut above = vec![false; count];
        let mut next = a.codes.len();
        for i in (0..self.levels.len()).rev() {
            let below = i.checked_sub(1).map_or(0.0, |i| self.levels[i].z);
            let l = &mut self.levels[i];
            l.nozzles.iter().filter_map(|n| above.get_mut(*n as usize).map(|a| *a = true)).count();
            while next > 0 && (a.codes[next - 1].z > l.z + EPSILON || a.codes[next - 1].kind == 2) {
                next -= 1;
            }
            if next == 0 {
                break;
            }
            let c = &a.codes[next - 1];
            if c.z > below + 0.5 * EPSILON {
                let there = || c.nozzle as usize <= count && above[(c.nozzle - 1) as usize];
                let applies = match c.kind {
                    0 => !skip && (mode == 1 || there()),
                    2 => !skip && as_colors,
                    _ => true,
                };
                if applies {
                    l.code = Some(next - 1);
                }
                next -= 1;
            }
        }
    }
    pub fn has_tower(&self) -> bool {
        self.first != NONE && self.levels.first().is_some_and(|l| l.changes > 0)
    }
    /// `toolchanges_count`
    pub fn swaps(&self) -> usize {
        let mut all: Vec<u32> = self.levels.iter().flat_map(|l| &l.nozzles).copied().collect();
        all.dedup();
        all.len().saturating_sub(1)
    }
}
