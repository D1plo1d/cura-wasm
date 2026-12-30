//! What supports are printed as: dense layers next to the object, the raft, and all lines. PrusaSlicer's `SupportCommon.cpp`

use std::collections::HashMap;
use std::sync::Mutex;

use boostvoronoi::utils::sort::sort;

use crate::brim::{rounded, Where};
use crate::clipper::{self, Clipper, Fill, Kind, Op, Outlines, Pt, Pz};
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::math::{cos, cosf, sin, sinf};
use crate::ops::Islands;
use crate::plastic::{gap2, role, Flow, How, Path, Plastic, TooThin};
use crate::rows::{self, scale, turned, Row, Sweep};
use crate::supports::{empty, first, join, kind, nm, Layer, EPSILON, NEAR};
use crate::surfaces::with;
use crate::walls::{Shape, Tools};
use crate::{join as joining, par, patterns, smooth};

const PI: f64 = std::f64::consts::PI;
const BASE: u16 = role::SUPPORT;
const DENSE: u16 = role::SUPPORT | role::EXTERNAL;

/// `InfillPattern`, those that supports have
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(i32)]
pub enum Pattern {
    Straight,
    Supporting,
    Honeycomb,
    Rings,
}
impl Pattern {
    pub fn of(v: i32) -> Pattern {
        [Pattern::Straight, Pattern::Supporting, Pattern::Honeycomb, Pattern::Rings][v.clamp(0, 3) as usize]
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Settings {
    pub first: Flow,
    pub base: Flow,
    pub dense: Flow,
    pub bottom: Flow,
    pub raft: Flow,
    pub gap_xy: f64,
    pub dense_density: f64,
    pub raft_density: f64,
    pub base_density: f64,
    pub first_density: f64,
    /// Branches with more area than that get two lines, in nm²
    pub double_from: f64,
    pub first_height: f64,
    pub raft_base_height: f64,
    pub raft_dense_height: f64,
    pub raft_dense_top: f64,
    pub raft_contact_top: f64,
    pub expansion: f64,
    pub brim_width: f64,
    pub brim_apart: f64,
    /// 0: no brim
    pub brim: i32,
    pub base_angle: f32,
    pub dense_angle: f32,
    pub raft_first_angle: f32,
    pub raft_base_angle: f32,
    pub raft_dense_angle: f32,
    /// How many dense layers there are above and below the base, without those that touch the object, and how many of them are of
    /// the base's material
    pub tops: i32,
    pub bottoms: i32,
    pub tops_of_base: i32,
    pub bottoms_of_base: i32,
    pub raft_base: i32,
    pub raft_dense: i32,
    pub base_pattern: i32,
    pub raft_pattern: i32,
    pub contact_pattern: i32,
    /// 0 grid, 1 snug, 2 organic, 3 trees
    pub style: i32,
    /// Whether dense layers were asked for
    pub any_top: i32,
    pub any_bottom: i32,
    pub merges: i32,
    pub sheath: i32,
    pub clockwise: i32,
    pub crossed: i32,
    pub loops: i32,
}
impl Settings {
    /// `connects_base_support`: whether a pattern may be the first of its kind
    pub fn connects(&self) -> bool {
        let supporting = [self.base_pattern, self.raft_pattern, self.contact_pattern];
        supporting.contains(&(Pattern::Supporting as i32)) || self.dense_density <= 0.95
    }
    fn raft_layers(&self) -> i32 {
        self.raft_base + self.raft_dense
    }
    fn raft_angle(&self, id: usize) -> f32 {
        self.raft_dense_angle + if id & 1 != 0 { (-PI / 4.0) as f32 } else { (PI / 4.0) as f32 }
    }
}

/// Layers of supports that are not lines yet. The lists say which of `all` they have, and one can be in several.
#[derive(Default)]
pub struct Parts {
    pub all: Vec<Layer>,
    pub tops: Vec<usize>,
    pub bottoms: Vec<usize>,
    pub between: Vec<usize>,
    /// Dense ones, and those of them that are of the base's material. Trees bring some along.
    pub dense: Vec<usize>,
    pub dense_base: Vec<usize>,
    raft: Vec<usize>,
}
/// A layer as it is printed
#[derive(Default)]
pub struct Printed {
    pub id: usize,
    pub height: f64,
    pub z: f64,
    pub lines: Vec<Plastic>,
    pub islands: Islands,
}

impl Parts {
    pub fn list(&mut self, k: i32) -> &mut Vec<usize> {
        match k {
            0 => &mut self.tops,
            1 => &mut self.bottoms,
            2 => &mut self.between,
            3 => &mut self.dense,
            _ => &mut self.dense_base,
        }
    }
    pub fn add(&mut self, l: Layer) -> usize {
        self.all.push(l);
        self.all.len() - 1
    }

    /// `generate_interface_layers`: makes some of the layers in between dense
    pub fn make_dense(&mut self, s: &Settings) {
        if self.between.is_empty() || s.tops + s.bottoms <= 0 {
            self.dense.clear();
            self.dense_base.clear();
            return;
        }
        let nm_wide = s.dense.spacing_nm() as f64;
        let smooth = nm_wide * 1.5;
        let least = nm_wide / s.dense_density;
        /// A dense layer: which one it goes into, if there is one already
        struct New {
            to: Option<usize>,
            layer: Layer,
        }
        let all = &self.all;
        let n = self.between.len();
        let at = |i: i64| &all[self.between[i.clamp(0, n as i64 - 1) as usize]];
        let same = |list: &[usize], z: f64| {
            let i = first(list, |k| all[*k].z > z - EPSILON);
            list.get(i).copied().filter(|k| all[*k].z < z + EPSILON)
        };
        // The dense layer out of areas from below and above. `left`: what is in between, which it takes away from
        let insert =
            |t: &mut Tools, l: &Layer, left: &mut Shape, mut new: Shape, to: Option<usize>, less: Option<&Shape>| {
                let area = if s.style != 0 {
                    let closed = t.close(&new, (smooth + least) as f32, smooth as f32);
                    smooth::outward(&closed, whole32(smooth))
                } else {
                    t.offset(&new, 10.0)
                };
                new = t.both(&area, left);
                if let Some(k) = to.filter(|k| !empty(&all[*k].area)) {
                    new = t.sum(&all[k].area, &new);
                }
                if empty(&new) {
                    return None;
                }
                *left = t.less(left, &new);
                if let Some(less) = less {
                    new = t.less(&new, less);
                }
                let old = to.map(|k| all[k].clone()).unwrap_or_default();
                Some(Layer { z: l.z, bottom: l.bottom, height: l.height, bridging: l.bridging, area: new, ..old })
            };
        let made = par::map(n, |i| {
            let l = &all[self.between[i]];
            // From above, and from below, each as dense layers and as those of the base's material
            let mut above = [Shape::default(), Shape::default()];
            let mut below = [Shape::default(), Shape::default()];
            let i = i as i64;
            if s.tops > 0 {
                let top = at(i + s.tops as i64 - 1).z;
                let only = (s.tops - s.tops_of_base) as i64;
                let dense_top = match (s.tops_of_base > 0, only) {
                    (false, _) => f64::MAX,
                    (true, 0) => -f64::MAX,
                    _ => at(i + only - 1).z,
                };
                let from = first(&self.tops, |k| all[*k].z >= l.z);
                for t in self.tops[from..].iter().map(|k| &all[*k]) {
                    if t.bottom - EPSILON > top {
                        break;
                    }
                    let area = if s.style == 1 { t.overhang.as_ref().unwrap_or(&t.area) } else { &t.area };
                    join(&mut above[(t.bottom - EPSILON > dense_top) as usize], area);
                }
            }
            if s.bottoms > 0 {
                let bottom = at(i - s.bottoms as i64 + 1).bottom;
                let only = (s.bottoms - s.bottoms_of_base) as i64;
                let dense_bottom = match (s.bottoms_of_base > 0, only) {
                    (false, _) => -f64::MAX,
                    (true, 0) => f64::MAX,
                    _ => at(i - only).bottom,
                };
                let from = first(&self.bottoms, |k| all[*k].z >= bottom - EPSILON);
                for b in self.bottoms[from..].iter().map(|k| &all[*k]) {
                    if b.z - EPSILON > l.bottom {
                        break;
                    }
                    join(&mut below[(b.z - EPSILON <= dense_bottom) as usize], &b.area);
                }
            }
            let mut left = l.area.clone();
            let mut out: [Option<New>; 2] = [None, None];
            with(|t| {
                for (k, list) in [&self.dense, &self.dense_base].into_iter().enumerate() {
                    let to = same(list, l.z);
                    let given = to.is_some_and(|k| !empty(&all[k].area));
                    if empty(&above[k]) && empty(&below[k]) && !given {
                        continue;
                    }
                    let new_kind = match (k, empty(&above[0])) {
                        (0, true) => kind::BOTTOM_INTERFACE,
                        (0, false) => kind::TOP_INTERFACE,
                        _ => kind::BASE,
                    };
                    let mut new = std::mem::take(&mut below[k]);
                    join(&mut new, &above[k]);
                    let less = if k == 1 { out[0].as_ref().map(|o| &o.layer.area).filter(|a| !empty(a)) } else { None };
                    if let Some(mut layer) = insert(t, l, &mut left, new, to, less) {
                        if to.is_none() {
                            layer.kind = new_kind;
                        }
                        out[k] = Some(New { to, layer });
                    } else if let Some(to) = to {
                        out[k] = Some(New { to: Some(to), layer: Layer { area: Shape::default(), ..all[to].clone() } });
                    }
                }
            });
            (left, out)
        });
        let mut new = [vec![], vec![]];
        for (i, (left, out)) in made.into_iter().enumerate() {
            self.all[self.between[i]].area = left;
            for (list, o) in new.iter_mut().zip(out) {
                let Some(o) = o else { continue };
                list.push(match o.to {
                    Some(k) => {
                        self.all[k] = o.layer;
                        k
                    }
                    None => self.add(o.layer),
                });
            }
        }
        let [a, b] = new;
        let (dense, dense_base) = (std::mem::take(&mut self.dense), std::mem::take(&mut self.dense_base));
        self.dense = self.merged(a, dense);
        self.dense_base = self.merged(b, dense_base);
    }
    /// Both in order of height, without those that are empty. What is in both comes twice, as in the original.
    fn merged(&self, mut a: Vec<usize>, mut b: Vec<usize>) -> Vec<usize> {
        for l in [&mut a, &mut b] {
            l.retain(|k| !empty(&self.all[*k].area));
        }
        if b.is_empty() || a.is_empty() {
            a.extend(b);
            return a;
        }
        let mut out = vec![];
        let mut b = b.into_iter().peekable();
        for i in a {
            while let Some(j) = b.next_if(|j| self.all[*j].z < self.all[i].z) {
                out.push(j);
            }
            out.push(i);
        }
        out.extend(b);
        out
    }

    /// `generate_raft_base`: what lies below the object, or else makes the first layer of supports wider. `below`: the first layer of
    /// the object
    pub fn make_raft(&mut self, s: &Settings, below: &Islands) {
        let brim = with(|t| brim(t, s, below));
        let fine = nm(if s.raft_layers() > 1 { 0.5 } else { EPSILON });
        let wide = nm(s.expansion) - fine;
        let wide = if 0.0 < wide { wide } else { 0.0 };
        let lowest = |list: &[usize]| list.first().copied();
        let top = |all: &[Layer], k: usize| all[k].print_bottom() <= s.raft_dense_top + EPSILON;
        let most = if s.first_height < s.raft_contact_top { s.raft_contact_top } else { s.first_height };
        let contacts = lowest(&self.tops).filter(|k| self.all[*k].z <= most + EPSILON);
        let dense = lowest(&self.dense).filter(|k| top(&self.all, *k));
        let dense_base = lowest(&self.dense_base).filter(|k| top(&self.all, *k));
        let columns = lowest(&self.between).filter(|k| top(&self.all, *k));
        let mut plate = Shape::default();
        with(|t| {
            for k in [contacts, dense, dense_base].into_iter().flatten().filter(|k| !empty(&self.all[*k].area)) {
                join(&mut plate, &t.square(|t| t.offset(&self.all[k].area, fine)));
            }
        });
        if s.raft_layers() > 1 {
            let (mut base, mut under, mut lowest) = (Shape::default(), Shape::default(), Shape::default());
            if let Some(k) = columns {
                let l = &self.all[k];
                if l.print_bottom() > s.raft_dense_top - EPSILON {
                    base = l.area.clone();
                    under = if empty(&plate) { base.clone() } else { with(|t| t.less(&base, &plate)) };
                } else {
                    lowest = l.area.clone();
                }
            }
            let area = with(|t| {
                if !empty(&plate) {
                    base = t.sum(&base, &plate);
                }
                lowest = t.sum(&lowest, &base);
                if wide > 0.0 {
                    t.offset(&lowest, wide)
                } else {
                    lowest.clone()
                }
            });
            let kind = if s.raft_base > 0 { kind::RAFT } else { kind::RAFT_INTERFACE };
            let (h, mut z) = (s.first_height, s.first_height);
            let mut raft = vec![Layer { kind, z, height: h, area, ..Layer::default() }];
            for _ in 1..s.raft_base {
                let (bottom, height) = (z, s.raft_base_height);
                z += height;
                raft.push(Layer { kind: kind::RAFT, z, bottom, height, area: base.clone(), ..Layer::default() });
            }
            for _ in 1..s.raft_dense {
                let (bottom, height) = (z, s.raft_dense_height);
                z += height;
                let (area, contact) = (plate.clone(), Some(under.clone()));
                raft.push(Layer { kind: kind::RAFT_INTERFACE, z, bottom, height, area, contact, ..Layer::default() });
            }
            self.raft = raft.into_iter().map(|l| self.add(l)).collect();
            return;
        }
        with(|t| {
            if let Some(k) = columns {
                let l = &mut self.all[k];
                let without = t.square(|t| t.offset_islands(below, nm(s.gap_xy)));
                if wide as f64 > NEAR {
                    let n = whole32((wide / s.first.width_nm() as f32).ceil() as f64).max(5);
                    for _ in 0..n {
                        let more = t.offset(&l.area, wide / n as f32);
                        l.area = t.less(&more, &without);
                    }
                } else {
                    l.area = t.less(&l.area, &without);
                }
                if !empty(&plate) {
                    l.area = t.less(&l.area, &plate);
                }
            }
            if !empty(&brim) {
                for k in [columns, contacts, dense, dense_base].into_iter().flatten() {
                    self.all[k].area = t.less(&self.all[k].area, &brim);
                }
            }
        });
    }

    /// `generate_support_layers`: the layers that will be printed, each with a height of its own
    fn printed(&mut self) -> Vec<Printed> {
        let lists = [&self.raft, &self.bottoms, &self.tops, &self.between, &self.dense, &self.dense_base];
        let mut order: Vec<usize> = lists.into_iter().flatten().copied().collect();
        let all = &mut self.all;
        sort(&mut order, |a, b| before(&all[*a], &all[*b]));
        let mut out: Vec<Printed> = vec![];
        let mut id = 0;
        let mut i = 0;
        while i < order.len() {
            let most = all[order[i]].z + EPSILON;
            let j = i + 1 + order[i + 1..].iter().take_while(|k| all[**k].z <= most).count();
            let z = 0.5 * (all[order[i]].z + all[order[j - 1]].z);
            let mut height = all[order[i]].height;
            let (mut some, mut dense, mut tops, mut bottom) = (false, 0, 0, 0.0);
            for &k in &order[i..j] {
                let l = &mut all[k];
                if !empty(&l.area) {
                    some = true;
                    dense += matches!(
                        l.kind,
                        kind::RAFT_INTERFACE
                            | kind::BOTTOM_CONTACT
                            | kind::BOTTOM_INTERFACE
                            | kind::TOP_CONTACT
                            | kind::TOP_INTERFACE
                    ) as usize;
                    if l.kind == kind::TOP_CONTACT {
                        tops += 1;
                        bottom = l.bottom;
                    }
                }
                l.z = z;
                height = if l.height < height { l.height } else { height };
            }
            if some {
                let only_tops = tops > 0 && tops == dense;
                let mut own = id;
                if only_tops {
                    // Its lines cross those of the layer that it lies on.
                    if let Some(o) = out.iter().find(|o| (o.z - bottom).abs() < EPSILON) {
                        own = o.id + 1;
                    }
                }
                out.push(Printed { id: own, height, z, ..Printed::default() });
                id += (dense > 0 && !only_tops) as usize;
            }
            i = j;
        }
        out
    }

    /// All of it. `spacing`: how far apart the first pattern of the print was that is made for supports, or 0
    pub fn print(mut self, s: &Settings, spacing: &Mutex<f64>) -> Result<Vec<Printed>, TooThin> {
        let mut out = self.printed();
        let raft = (s.raft_layers() - 1).max(0) as usize;
        let raft = raft.min(out.len());
        let needs = s.connects();
        let failed = Mutex::new(None);
        let fail = |e: TooThin| {
            if let Ok(mut f) = failed.lock() {
                f.get_or_insert(e);
            }
        };
        // In order until the first pattern is there, which all others follow
        let known = || spacing.lock().map_or(0.0, |v| *v) != 0.0;
        let draw = Draw { s, spacing };
        let each = |from: usize, to: usize, f: &(dyn Fn(usize) + Sync)| {
            let mut from = from;
            while needs && from < to && !known() {
                f(from);
                from += 1;
            }
            par::each(to.saturating_sub(from), |i| f(from + i));
        };
        let lines: Vec<Mutex<Vec<Plastic>>> = out.iter().map(|_| Mutex::default()).collect();
        each(0, raft, &|k| match self.raft_lines(k, &out[k], &draw) {
            Ok(l) => {
                if let Ok(mut to) = lines[k].lock() {
                    *to = l;
                }
            }
            Err(e) => fail(e),
        });
        let found: Vec<Mutex<Mixed>> = out.iter().map(|_| Mutex::default()).collect();
        each(raft, out.len(), &|k| match self.mixed(k, raft, &out[k], &draw) {
            Ok(m) => {
                if let Ok(mut to) = found[k].lock() {
                    *to = m;
                }
            }
            Err(e) => fail(e),
        });
        if let Ok(Some(e)) = failed.into_inner() {
            return Err(e);
        }
        // What was put together changes what lies in the way of others.
        let mut found: Vec<Mixed> = found.into_iter().filter_map(|m| m.into_inner().ok()).collect();
        for m in &mut found {
            m.areas.drain(..).for_each(|(k, a)| self.all[k].area = a);
        }
        let all = &self.all;
        let done = par::map(found.len(), |k| -> Result<Vec<Plastic>, TooThin> {
            let mut lines = vec![];
            for (layer, own, over) in &found[k].parts {
                let over: Vec<&Layer> = over.iter().map(|k| &all[*k]).collect();
                lines.extend(thinner(own.clone(), &all[*layer], &over)?);
            }
            Ok(lines)
        });
        for (((o, l), d), m) in out.iter_mut().zip(lines).zip(done).zip(found) {
            o.lines = l.into_inner().unwrap_or_default();
            o.lines.extend(d?);
            o.islands = m.islands;
        }
        Ok(out)
    }

    fn raft_lines(&self, k: usize, p: &Printed, draw: &Draw) -> Result<Vec<Plastic>, TooThin> {
        let s = draw.s;
        let l = &self.all[self.raft[k]];
        let tree = self.between.get(k).filter(|b| k > 0 && (self.all[**b].z - p.z).abs() < EPSILON);
        let tree = tree.map(|b| &self.all[*b].area).filter(|a| !empty(a));
        let without = |a: &Shape| match tree {
            Some(t) => with(|w| w.less(a, t)),
            None => a.clone(),
        };
        let mut out = vec![];
        if k > 0 {
            let nothing = Shape::default();
            let area = if (k as i32) < s.raft_base { &l.area } else { l.contact.as_ref().unwrap_or(&nothing) };
            let flow = Flow::new(s.base.width, l.height as f32, s.base.nozzle)?;
            if !empty(area) {
                let how = Lines { angle: s.raft_base_angle, spacing: s.base.spacing, density: s.base_density as f32 };
                draw.sheathed(
                    &mut out,
                    &without(area),
                    Pattern::of(s.base_pattern),
                    &how,
                    BASE,
                    &flow,
                    s.sheath != 0,
                    false,
                )?;
            }
            if let Some(t) = tree {
                branches(&mut out, t, &flow, s)?;
            }
        }
        let (how, flow) = if k == 0 {
            let density = (s.first_density * 0.01) as f32;
            (Lines { angle: s.raft_first_angle, spacing: s.first.spacing, density }, s.first)
        } else if k as i32 >= s.raft_base {
            let how = Lines { angle: s.raft_angle(p.id), spacing: s.base.spacing, density: s.raft_density as f32 };
            (how, Flow::new(s.raft.width, l.height as f32, s.raft.nozzle)?)
        } else {
            return Ok(out);
        };
        let role = if (k as i32) < s.raft_base { BASE } else { DENSE };
        draw.sheathed(&mut out, &without(&l.area), Pattern::of(s.raft_pattern), &how, role, &flow, k == 0, k == 0)?;
        Ok(out)
    }

    /// All that is at one height, before layers in the way are looked at
    fn mixed(&self, k: usize, raft: usize, p: &Printed, draw: &Draw) -> Result<Mixed, TooThin> {
        let (s, all) = (draw.s, &self.all);
        let angle = if s.style == 0 { s.dense_angle } else { s.raft_angle(p.id) };
        let lists = [&self.bottoms, &self.tops, &self.between, &self.dense, &self.dense_base];
        let at = lists.map(|l| first(l, |k| all[*k].z >= p.z - EPSILON));
        let part = |i: usize| {
            let layer = lists[i].get(at[i]).copied().filter(|k| all[*k].z < p.z + EPSILON);
            Part { layer, area: layer.map_or(Shape::default(), |k| all[k].area.clone()), ..Part::default() }
        };
        let [mut bottom, mut top, mut base, mut dense, mut dense_base] = [0, 1, 2, 3, 4].map(part);
        let raft_contact =
            s.raft_dense != 0 && top.layer.is_some_and(|k| (all[k].z - s.raft_contact_top).abs() < EPSILON);
        let mut areas = vec![];
        with(|t| -> Result<(), TooThin> {
            if s.any_top == 0 {
                if s.merges != 0 && !raft_contact {
                    if base.fits(&top, all) {
                        base.merge(&mut top, t, &mut areas);
                    } else if base.is_empty() {
                        base = std::mem::take(&mut top);
                    }
                }
            } else {
                if s.loops != 0 && !top.is_empty() {
                    contact_loops(t, &mut top, all, &s.dense)?;
                }
                if top.fits(&dense, all) && !raft_contact {
                    top.merge(&mut dense, t, &mut areas);
                }
            }
            if (s.any_top == 0 || s.any_bottom == 0) && s.merges != 0 {
                if base.fits(&bottom, all) {
                    base.merge(&mut bottom, t, &mut areas);
                } else if base.is_empty() && !bottom.is_empty() && bottom.layer.is_some_and(|k| !all[k].bridging) {
                    base = std::mem::take(&mut bottom);
                }
            } else if bottom.fits(&top, all) && !raft_contact {
                top.merge(&mut bottom, t, &mut areas);
            } else if bottom.fits(&dense, all) {
                bottom.merge(&mut dense, t, &mut areas);
            }
            Ok(())
        })?;
        let base_angle = if s.crossed != 0 && k % 2 == 1 { s.dense_angle } else { s.base_angle };
        let fill = |part: &mut Part, as_base: bool, raft_part: bool| -> Result<(), TooThin> {
            let Some(l) = part.layer.map(|k| &all[k]).filter(|_| !part.is_empty() && !empty(part.rest())) else {
                return Ok(());
            };
            let own = match (raft_part, as_base) {
                (true, _) => &s.raft,
                (_, true) => &s.base,
                _ => &s.dense,
            };
            let flow = if l.bridging {
                Flow::round(l.height as f32, s.bottom.nozzle)
            } else {
                own.with_height(l.height as f32)?
            };
            let how = Lines {
                angle: if as_base {
                    base_angle
                } else if raft_part {
                    s.raft_angle(p.id)
                } else {
                    angle
                },
                spacing: own.spacing,
                density: if raft_part {
                    s.raft_density
                } else if as_base {
                    s.base_density
                } else {
                    s.dense_density
                } as f32,
            };
            let own_raft = raft_part && k == raft && s.any_top == 0;
            let pattern = Pattern::of(if own_raft { s.raft_pattern } else { s.contact_pattern });
            let islands = with(|t| t.shrink_ex(part.rest(), 10.0));
            draw.fill(&mut part.lines, &islands, pattern, &how, if as_base { BASE } else { DENSE }, &flow)
        };
        fill(&mut top, !raft_contact && s.any_top == 0, raft_contact)?;
        fill(&mut bottom, s.any_top == 0 || s.any_bottom == 0, false)?;
        fill(&mut dense, s.any_top == 0, false)?;
        if let Some(l) = dense_base.layer.map(|k| &all[k]).filter(|_| !dense_base.is_empty()) {
            let flow = s.base.with_height(l.height as f32)?;
            let how = Lines { angle, spacing: s.dense.spacing, density: s.dense_density as f32 };
            let pattern = if s.dense_density > 0.95 || s.sheath != 0 { Pattern::Straight } else { Pattern::Supporting };
            let islands = with(|t| t.shrink_ex(dense_base.rest(), 10.0));
            draw.fill(&mut dense_base.lines, &islands, pattern, &how, BASE, &flow)?;
        }
        if let Some(l) = base.layer.map(|k| &all[k]).filter(|_| !base.is_empty() && !empty(base.rest())) {
            let area = base.rest().clone();
            let how = Lines { angle: base_angle, spacing: s.base.spacing, density: s.base_density as f32 };
            let flow = s.base.with_height(l.height as f32)?;
            if l.bottom < EPSILON {
                let density = (s.first_density * 0.01) as f32;
                let how = Lines { angle: s.dense_angle, spacing: s.first.spacing, density };
                draw.sheathed(&mut base.lines, &area, Pattern::Straight, &how, BASE, &s.first, true, true)?;
            } else if s.style == 2 {
                branches(&mut base.lines, &area, &flow, s)?;
            } else {
                let pattern = Pattern::of(s.base_pattern);
                draw.sheathed(&mut base.lines, &area, pattern, &how, BASE, &flow, s.sheath != 0, false)?;
            }
        }
        if !base.is_empty() && !dense_base.is_empty() && !empty(base.rest()) && base.fits(&dense_base, all) {
            with(|t| base.merge(&mut dense_base, t, &mut areas));
        }

        let mut parts: Vec<Part> =
            [bottom, top, dense, dense_base, base].into_iter().filter(|p| !p.is_empty()).collect();
        let height = |p: &Part| p.layer.map_or(0.0, |k| all[k].height);
        parts.sort_by(|a, b| height(b).total_cmp(&height(a)));
        let mut islands = Shape::default();
        let mut out = Mixed { areas, ..Mixed::default() };
        for p in parts {
            let Some(own) = p.layer else { continue };
            join(&mut islands, &p.area);
            let bottom = all[own].print_bottom() + EPSILON;
            // Those that it reaches down into
            let under = |i: usize| lists[i][..at[i]].iter().rev().copied().take_while(move |k| all[*k].z > bottom);
            let mut over: Vec<usize> = under(1).collect();
            if all[own].kind == kind::BOTTOM_CONTACT {
                [2, 3, 4].iter().for_each(|i| over.extend(under(*i)));
            }
            over.sort_by(|a, b| {
                let less = |a: &usize, b: &usize| before(&all[*a], &all[*b]);
                less(b, a).cmp(&less(a, b))
            });
            out.parts.push((own, p.lines, over));
        }
        if !empty(&islands) {
            out.islands = with(|t| t.union_ex(&islands, Fill::NonZero));
        }
        Ok(out)
    }
}
/// `SupportGeneratorLayer::operator<`
fn before(a: &Layer, b: &Layer) -> bool {
    a.z < b.z || a.z == b.z && (a.height > b.height || a.height == b.height && a.bridging && !b.bridging)
}
#[derive(Default)]
struct Mixed {
    islands: Islands,
    /// Layers, their lines, and which layers these can be in the way of
    parts: Vec<(usize, Vec<Plastic>, Vec<usize>)>,
    /// What areas are now
    areas: Vec<(usize, Shape)>,
}
/// `SupportGeneratorLayerExtruded`
#[derive(Default)]
struct Part {
    layer: Option<usize>,
    area: Shape,
    lines: Vec<Plastic>,
    /// What of the area has no lines yet, if that is less
    rest: Option<Shape>,
}
impl Part {
    fn is_empty(&self) -> bool {
        self.layer.is_none() || empty(&self.area)
    }
    fn rest(&self) -> &Shape {
        self.rest.as_ref().unwrap_or(&self.area)
    }
    /// `could_merge`
    fn fits(&self, o: &Part, all: &[Layer]) -> bool {
        match (self.layer, o.layer) {
            (Some(a), Some(b)) if !self.is_empty() && !o.is_empty() => {
                (all[a].height - all[b].height).abs() < EPSILON && all[a].bridging == all[b].bridging
            }
            _ => false,
        }
    }
    fn merge(&mut self, o: &mut Part, t: &mut Tools, areas: &mut Vec<(usize, Shape)>) {
        if self.rest.is_some() || o.rest.is_some() {
            let mut rest = self.rest().clone();
            join(&mut rest, o.rest());
            self.rest = Some(t.offset(&rest, 10.0));
            o.rest = None;
        }
        self.lines.append(&mut o.lines);
        join(&mut self.area, &o.area);
        self.area = t.offset(&self.area, 10.0);
        o.area = Shape::default();
        for (k, a) in [(self.layer, self.area.clone()), (o.layer, Shape::default())] {
            areas.extend(k.map(|k| (k, a)));
        }
    }
}

/// Where a brim is, so that no supports go there
fn brim(t: &mut Tools, s: &Settings, below: &Islands) -> Shape {
    let place = Where::of(s.brim);
    let mut out = Shape::default();
    if place == Where::None {
        return out;
    }
    let by = nm(s.brim_apart + s.brim_width);
    let (outside, inside) = (place != Where::Inside, place != Where::Outside);
    for r in below.each() {
        if outside && inside {
            join(&mut out, &t.offset_islands(&below.some(r), by));
            continue;
        }
        let outline = below.shape.get(r.start);
        if outside {
            join(&mut out, &rounded(t, outline, by));
        } else {
            out.push(outline);
        }
        let holes = r.skip(1).map(|k| below.shape.get(k));
        if inside {
            let mut raw = Shape::default();
            for h in holes {
                let h: Vec<Pt> = h.iter().rev().copied().collect();
                join(&mut raw, &rounded(t, &h, -by));
            }
            for h in t.shrunk(raw).iter() {
                let at = out.points.len();
                out.push(h);
                out.points[at..].reverse();
            }
        } else {
            holes.for_each(|h| out.push(h));
        }
    }
    t.one(&out)
}

/// How a pattern is laid
#[derive(Clone, Copy)]
struct Lines {
    angle: f32,
    spacing: f32,
    density: f32,
}
struct Draw<'a> {
    s: &'a Settings,
    spacing: &'a Mutex<f64>,
}
/// A pattern in an island. `angle`: with all that adds to it. `object`: what the pattern belongs to
pub struct Laid {
    pub angle: f32,
    pub spacing: f64,
    pub density: f32,
    pub through: Pt,
    pub object: [i32; 4],
}
fn path(points: Vec<Pt>, how: How, turns: bool) -> Option<Plastic> {
    (points.len() >= 2).then_some(Plastic::Path(Path { points, how }, turns))
}
impl Draw<'_> {
    /// `fill_expolygons_generate_paths`
    fn fill(
        &self,
        out: &mut Vec<Plastic>,
        s: &Islands,
        p: Pattern,
        l: &Lines,
        role: u16,
        flow: &Flow,
    ) -> Result<(), TooThin> {
        if s.is_empty() {
            return Ok(());
        }
        for r in s.each() {
            let lines = self.lines(&s.some(r), p, l);
            if lines.ends.is_empty() {
                continue;
            }
            let how = flow.how(role, -1)?;
            out.extend(lines.iter().filter_map(|l| path(l.to_vec(), how, true)));
        }
        Ok(())
    }
    fn lines(&self, s: &Islands, p: Pattern, l: &Lines) -> Shape {
        let mm = whole32(scale(1.0));
        let laid = Laid {
            angle: l.angle + (PI / 2.0) as f32,
            spacing: l.spacing as f64,
            density: l.density,
            through: Pt::new(0, 0),
            object: [-mm, -mm, mm, mm],
        };
        lay(s, p, &laid, self.spacing)
    }
    /// `fill_expolygons_with_sheath_generate_paths`. `keep`: the order of lines within an island
    #[allow(clippy::too_many_arguments)]
    fn sheathed(
        &self,
        out: &mut Vec<Plastic>,
        area: &Shape,
        p: Pattern,
        l: &Lines,
        role: u16,
        flow: &Flow,
        sheath: bool,
        keep: bool,
    ) -> Result<(), TooThin> {
        if empty(area) {
            return Ok(());
        }
        let near = NEAR as f32;
        let closed = |back: f32| {
            with(|t| {
                let raw = t.each_offset(area, near, true);
                let wide = t.one(&raw);
                t.shrink_ex(&wide, -back)
            })
        };
        if !sheath {
            return self.fill(out, &closed(near), p, l, role, flow);
        }
        let spacing = flow.spacing_nm() as f64;
        let islands = closed((NEAR + 0.5 * flow.width_nm() as f64) as f32);
        for r in islands.each() {
            let one = islands.some(r);
            let mut own = vec![];
            let how = flow.how(BASE, -1)?;
            own.extend(
                rings(&one, spacing * 0.15, self.s.clockwise != 0).into_iter().filter_map(|l| path(l, how, false)),
            );
            let inside = with(|t| {
                let raw = t.offset_islands(&one, (-0.4 * spacing) as f32);
                t.union_tree(&raw, Fill::EvenOdd)
            });
            self.fill(&mut own, &inside, p, l, role, flow)?;
            if !keep {
                out.append(&mut own);
            } else if !own.is_empty() {
                out.push(Plastic::All(own, false));
            }
        }
        Ok(())
    }
}
/// Lines of a pattern in an island. `first`: how far apart the first pattern for supports was, or 0
pub fn lay(s: &Islands, p: Pattern, l: &Laid, first: &Mutex<f64>) -> Shape {
    let &Laid { angle, spacing, density, through, object } = l;
    let made = match p {
        Pattern::Straight => rows::fill(
            s,
            &Row {
                angle,
                through,
                spacing,
                overlap: 0.0,
                density,
                longest: 0,
                adjust: 0,
                apart: 0,
                one_way: 0,
                steady: 0,
                object,
            },
        ),
        Pattern::Honeycomb | Pattern::Rings => {
            let how = patterns::Pattern {
                kind: if p == Pattern::Rings { 7 } else { 1 },
                angle,
                through,
                spacing,
                z: 0.0,
                resolution: 0.0125,
                open: 0.0,
                density,
                anchor: 1000.0,
                most: 1000.0,
                adjust: 0,
                odd: 0,
                clockwise: 0,
                object,
            };
            let inside = with(|t| t.offset_ex(s, scale(0.0 - 0.5 * spacing) as f32));
            let mut out = Shape::default();
            inside.each().for_each(|r| join(&mut out, &patterns::fill(&inside.some(r), &how).lines));
            return out;
        }
        Pattern::Supporting => {
            let step = whole32(scale(spacing) / density as f64);
            let back = -angle as f64;
            let through = turned(through, cos(back), sin(back));
            let sweep = Sweep { turn: 0.0, through, back: 0.0, margin: 0, spacing: step, shift: 0 };
            let made = rows::hatch(s, -angle, whole32(scale(0.0 - 0.5 * spacing) as f32 as f64), &[sweep]);
            if made.failed || made.outer.ends.is_empty() {
                return Shape::default();
            }
            let gap = scale(spacing) / density as f64;
            let start = first.lock().map_or(gap, |mut v| {
                if *v == 0.0 {
                    *v = gap;
                }
                *v
            });
            let around = Bounds::of(&made.outer.points).0;
            let mut out = joining::hold(&made.lines, &made.outer, around, spacing, gap, start).lines;
            let (c, n) = (cosf(angle) as f64, sinf(angle) as f64);
            out.points.iter_mut().for_each(|p| *p = turned(*p, c, n));
            return out;
        }
    };
    if made.failed {
        return Shape::default();
    }
    made.lines.clone()
}
/// `Polyline::clip_end`
pub fn shorten(l: &mut Vec<Pt>, mut by: f64) {
    while by > 0.0 {
        let Some(end) = l.pop() else { break };
        let Some(&p) = l.last() else { break };
        let v = (p.x as f64 - end.x as f64, p.y as f64 - end.y as f64);
        let far2 = v.0 * v.0 + v.1 * v.1;
        if far2 > by * by {
            let t = by / far2.sqrt();
            l.push(Pt::new(whole32(end.x as f64 + v.0 * t), whole32(end.y as f64 + v.1 * t)));
            return;
        }
        by -= far2.sqrt();
    }
}
/// `draw_perimeters`: the outlines of an island, not quite closed
fn rings(s: &Islands, open: f64, clockwise: bool) -> Vec<Vec<Pt>> {
    let one = |(i, p): (usize, &[Pt])| {
        let mut l = p.to_vec();
        l.push(p[0]);
        if (i == 0) == clockwise {
            l.reverse();
        }
        shorten(&mut l, open);
        l
    };
    s.shape.iter().enumerate().map(one).collect()
}

/// `shrink_expolygon_with_contour_idx`: an island that is smaller, with the number of the outline for a height, or -1 where two cross
fn smaller(t: &mut Tools, s: &Islands, by: f32) -> Vec<Vec<Pz>> {
    let mut one = |p: &[Pt], by: f32, z: i32| -> Vec<Vec<Pz>> {
        let mut s = Shape::default();
        s.push(p);
        // It uses another limit for sharp corners.
        t.tight = true;
        let out = t.each_offset(&s, by, false);
        t.tight = false;
        out.iter().map(|p| p.iter().map(|p| p.at(z)).collect()).collect()
    };
    let outer = one(s.shape.get(0), -by, 0);
    let mut holes = vec![];
    if !outer.is_empty() {
        for (i, h) in s.shape.iter().enumerate().skip(1) {
            holes.extend(one(h, by, i as i32));
        }
    }
    if holes.is_empty() {
        return outer;
    }
    let mut c = Clipper::<i32>::new();
    c.fill = Some(Box::new(|_, _, at| at.z = -1));
    outer.iter().for_each(|p| {
        c.add_path(p, Kind::Subject, true);
    });
    holes.iter().for_each(|p| {
        c.add_path(p, Kind::Clip, true);
    });
    let mut found = Outlines::default();
    c.execute(Op::Difference, Fill::NonZero, Fill::NonZero, &mut found);
    found.iter().map(|(_, p)| p.to_vec()).collect()
}
/// `tree_supports_generate_paths`: branches are hollow, and each line begins further inside.
fn branches(out: &mut Vec<Plastic>, area: &Shape, flow: &Flow, s: &Settings) -> Result<(), TooThin> {
    let (spacing, width) = (flow.spacing_nm() as f64, flow.width_nm());
    let (open, reach) = (spacing * 0.15, spacing * 6.0);
    let islands = with(|t| {
        let raw = t.each_offset(area, NEAR as f32, true);
        let wide = t.one(&raw);
        t.shrink_ex(&wide, -((NEAR + 0.5 * width as f64) as f32))
    });
    for r in islands.each() {
        let how = flow.how(BASE, -1)?;
        let mut one = islands.some(r);
        let mut double = None;
        if s.double_from > 0.0 {
            let area = one.shape.iter().fold(0.0, |a, p| a + clipper::area(p));
            if area > s.double_from {
                let mut own: Vec<Plastic> = vec![];
                let less = with(|t| t.offset2_ex(&one, (-1.5 * width as f64) as f32, (0.5 * width as f64) as f32));
                if less.each().count() == 1 {
                    let clockwise = s.clockwise != 0;
                    own.extend(rings(&one, open, clockwise).into_iter().filter_map(|l| path(l, how, false)));
                    one = less;
                }
                double = Some(own);
            }
        }
        let mut near = with(|t| smaller(t, &one, width as f32));
        for p in &mut near {
            if (clipper::area(p) > 0.0) != (s.clockwise != 0) {
                p.reverse();
            }
        }
        let mut lines = vec![];
        for (i, p) in one.shape.iter().enumerate() {
            let mut l = p.to_vec();
            if (i == 0) != (s.clockwise != 0) {
                l.reverse();
            }
            l.push(l[0]);
            shorten(&mut l, open);
            if l.len() < 2 {
                continue;
            }
            anchor(&mut l, &near, i as i32, width, reach);
            l.reverse();
            lines.extend(path(l, how, false));
        }
        match double {
            Some(mut own) => {
                own.extend(lines);
                own.reverse();
                out.push(Plastic::All(own, false));
            }
            None => out.extend(lines),
        }
    }
    Ok(())
}
/// Has a line end on the ring that lies within it
fn anchor(l: &mut Vec<Pt>, near: &[Vec<Pz>], own: i32, width: i32, mut left: f64) {
    let real = |p: Pz| (p.x as f64, p.y as f64);
    let Some(&end) = l.last() else { return };
    let seam = (end.x as f64, end.y as f64);
    let mut best = f64::MAX;
    let mut found = None;
    for path in near {
        for i in 0..path.len() {
            let j = (i + 1) % path.len();
            if path[i].z != own && path[j].z != own {
                continue;
            }
            let (a, b) = (real(path[i]), real(path[j]));
            let (v, w) = ((b.0 - a.0, b.1 - a.1), (seam.0 - a.0, seam.1 - a.1));
            let l2 = v.0 * v.0 + v.1 * v.1;
            let t = if l2 == 0.0 { 0.0 } else { (v.0 * w.0 + v.1 * w.1) / l2 }.clamp(0.0, 1.0);
            if (path[i].z == own || t > EPSILON) && (path[j].z == own || t < 1.0 - EPSILON) {
                let p = (a.0 + v.0 * t, a.1 + v.1 * t);
                let d = (p.0 - seam.0, p.1 - seam.1);
                let d2 = d.0 * d.0 + d.1 * d.1;
                if d2 < best {
                    best = d2;
                    found = Some((path, i, t, p));
                }
            }
        }
    }
    let most = width as f64 * 3.0;
    let Some((path, start, t, p)) = found.filter(|_| best < most * most) else { return };
    let cut = |p: (f64, f64)| Pt::new(whole32(p.0), whole32(p.1));
    l.push(cut(p));
    let d = (seam.0 - p.0, seam.1 - p.1);
    left -= (d.0 * d.0 + d.1 * d.1).sqrt();
    let way = |i: usize, j: usize| {
        let (a, b) = (real(path[i]), real(path[j]));
        let v = (b.0 - a.0, b.1 - a.1);
        (a, v, (v.0 * v.0 + v.1 * v.1).sqrt())
    };
    let mut j = (start + 1) % path.len();
    let (_, v, far) = way(start, j);
    if left < (1.0 - t) * far {
        l.push(cut((p.0 + v.0 * (left / far), p.1 + v.1 * (left / far))));
        return;
    }
    l.push(path[j].flat());
    let mut i = j;
    while path[i].z == own && left > 0.0 {
        j = (i + 1) % path.len();
        let (a, v, far) = way(i, j);
        if i == start {
            break;
        }
        if left <= far {
            l.push(cut((a.0 + v.0 * (left / far), a.1 + v.1 * (left / far))));
            break;
        }
        l.push(path[j].flat());
        left -= far;
        i = j;
    }
}

/// `LoopInterfaceProcessor`: a line around what touches the object, with gaps, which leaves less for the pattern
fn contact_loops(t: &mut Tools, top: &mut Part, all: &[Layer], flow: &Flow) -> Result<(), TooThin> {
    let Some(l) = top.layer.map(|k| &all[k]) else { return Ok(()) };
    let radius = 1.5 * flow.width_nm() as f64;
    let apart = radius * 3.0;
    let flow = flow.with_height(l.height as f32)?;
    let half = 0.5 * flow.width_nm() as f32;
    let circle: Vec<Pt> = (0..6)
        .map(|i| {
            let a = i as f64 * PI / 3.0;
            Pt::new(whole32((radius * cos(a)).round()), whole32((radius * sin(a)).round()))
        })
        .collect();
    let over = l.overhang.clone().unwrap_or_default();
    let own = t.union_ex(&top.area, Fill::NonZero);
    let own = t.offset_ex(&own, -half);
    let wide = t.union_ex(&over, Fill::NonZero);
    let wide = t.offset_islands(&wide, half);
    let near = whole32(apart - NEAR) as f64;
    let (mut loops, mut circles) = (Shape::default(), Shape::default());
    for r in own.each() {
        let mut centers: Vec<Pt> = vec![];
        let mut last = Pt::new(0, 0);
        for p in r.map(|k| own.shape.get(k)) {
            let mut ring = Shape::default();
            ring.points.extend(p);
            ring.push(&p[..1]);
            if empty(&t.cut_open(Op::Intersection, &ring, &wide)) {
                continue;
            }
            // On which side the last one is, and how far along
            let mut now: Option<(usize, f64)> = None;
            if centers.is_empty() {
                now = Some((0, 0.0));
                last = p[0];
                centers.push(last);
            }
            let mut i = 0;
            while i + 1 < p.len() {
                let (a, b) = (p[i], p[i + 1]);
                let v = (b.x as f64 - a.x as f64, b.y as f64 - a.y as f64);
                let w = (a.x.wrapping_sub(last.x) as f64, a.y.wrapping_sub(last.y) as f64);
                let qa = v.0 * v.0 + v.1 * v.1;
                let qb = 2.0 * (v.0 * w.0 + v.1 * w.1);
                let qc = w.0 * w.0 + w.1 * w.1 - apart * apart;
                let disc = qb * qb - 4.0 * qa * qc;
                if disc > 0.0 {
                    let (t1, t2) = ((-qb - disc.sqrt()) / (2.0 * qa), (-qb + disc.sqrt()) / (2.0 * qa));
                    let t0 = now.filter(|n| n.0 == i).map_or(0.0, |n| n.1);
                    let t = if t0 <= t1 {
                        t0
                    } else if t2 <= 1.0 {
                        t2
                    } else {
                        now = None;
                        i += 1;
                        continue;
                    };
                    now = Some((i, t));
                    last = Pt::new(a.x.wrapping_add(whole32(v.0 * t)), a.y.wrapping_add(whole32(v.1 * t)));
                    if centers.iter().any(|c| gap2(last, *c) < near * near) {
                        continue;
                    }
                } else {
                    now = Some((i, 0.0));
                    last = a;
                }
                centers.push(last);
                i += 1;
            }
            loops.push(p);
            for c in &centers {
                let to: Vec<Pt> =
                    circle.iter().map(|p| Pt::new(p.x.wrapping_add(c.x), p.y.wrapping_add(c.y))).collect();
                circles.push(&to);
            }
        }
    }
    let loops = t.less(&loops, &circles);
    let mut ends: HashMap<(i32, i32), i32> = HashMap::new();
    let mut open = Shape::default();
    for p in loops.iter() {
        ends.insert((p[0].x, p[0].y), -1);
        open.points.extend(p);
        open.push(&p[..1]);
    }
    let reach = t.offset(&over, nm(1.5));
    let mut lines: Vec<Vec<Pt>> = t.cut_open(Op::Intersection, &open, &reach).iter().map(<[Pt]>::to_vec).collect();
    for i in 0..lines.len() {
        let of = |p: Pt| (p.x, p.y);
        let (first, end) = (of(lines[i][0]), of(lines[i][lines[i].len() - 1]));
        let (at, turned) = if ends.contains_key(&first) { (first, false) } else { (end, true) };
        let Some(k) = ends.get_mut(&at) else { continue };
        if *k < 0 {
            *k = i as i32;
            continue;
        }
        let mut l = std::mem::take(&mut lines[i]);
        if turned {
            l.reverse();
        }
        let to = &mut lines[*k as usize];
        if to.first().map(|p| of(*p)) == Some(at) {
            to.reverse();
        }
        to.append(&mut l);
        *k = -2;
    }
    lines.retain(|l| l.len() >= 2);
    let mut shape = Shape::default();
    lines.iter().for_each(|l| shape.push(l));
    let covered = t.thick(&shape, (radius * 1.1) as f32);
    top.rest = Some(t.less(&top.area, &covered));
    let how = flow.how(DENSE, -1)?;
    top.lines.extend(lines.into_iter().filter_map(|l| path(l, how, true)));
    Ok(())
}

/// `modulate_extrusion_by_overlapping_layers`: lines are thinner where another layer is in the way.
fn thinner(lines: Vec<Plastic>, own: &Layer, over: &[&Layer]) -> Result<Vec<Plastic>, TooThin> {
    let how = match lines.first() {
        Some(Plastic::Path(p, _)) if !over.is_empty() => p.how,
        _ => return Ok(lines),
    };
    // The lines of each height, and what they are like. The last ones are as they were.
    let mut parts: Vec<(How, Vec<Vec<Pt>>)> = vec![(how, vec![]); over.len() + 1];
    let paths: Vec<Vec<Pt>> =
        lines.into_iter().filter_map(|l| if let Plastic::Path(p, _) = l { Some(p.points) } else { None }).collect();
    let ends: Vec<(Pt, Pt)> = paths.iter().map(|p| (p[0], p[p.len() - 1])).collect();
    let mut left = Shape::default();
    paths.iter().for_each(|p| left.push(p));
    for (i, o) in over.iter().enumerate().rev() {
        let (taken, rest) = with(|t| {
            let area = t.union_ex(&o.area, Fill::NonZero);
            let area = t.offset_islands(&area, nm(0.5 * how.width as f64));
            (t.cut_open(Op::Intersection, &left, &area), t.cut_open(Op::Difference, &left, &area))
        });
        left = rest;
        let height = (own.z - o.z) as f32;
        let volume = Flow::new(how.width, height, -1.0)?.volume()?;
        parts[i] = (How { height, volume, ..how }, taken.iter().map(<[Pt]>::to_vec).collect());
    }
    parts[over.len()].1 = left.iter().map(<[Pt]>::to_vec).collect();

    // `ClosestPointInRadiusLookup`
    const REACH: i32 = 7;
    const SHIFT: i32 = 5;
    let mut places: HashMap<(i32, i32), Vec<(usize, usize, bool)>> = HashMap::new();
    for (i, p) in parts.iter().enumerate() {
        for (k, l) in p.1.iter().enumerate().filter(|l| l.1.len() >= 2) {
            for (p, start) in [(l[0], true), (l[l.len() - 1], false)] {
                places.entry((p.x >> SHIFT, p.y >> SHIFT)).or_default().push((i, k, start));
            }
        }
    }
    let find = |parts: &[(How, Vec<Vec<Pt>>)], at: Pt| {
        let corner = |v: i32| v.wrapping_add(1 << (SHIFT - 1)) >> SHIFT;
        let (x, y) = (corner(at.x), corner(at.y));
        let mut best = (f64::MAX, None);
        for place in [(x - 1, y - 1), (x, y - 1), (x - 1, y), (x, y)] {
            // What went in last comes out first.
            for &(i, k, start) in places.get(&place).into_iter().flatten().rev() {
                let l = &parts[i].1[k];
                let Some(&p) = (if start { l.first() } else { l.last() }) else { continue };
                let d = gap2(at, p);
                if d < best.0 {
                    best = (d, Some((i, k, start)));
                }
            }
        }
        best.1.filter(|_| best.0 < (REACH * REACH) as f64)
    };
    let mut out = vec![];
    for (start, end) in ends {
        let mut at = start;
        let mut row: Vec<Path> = vec![];
        while let Some((i, k, forward)) = find(&parts, at) {
            let mut l = std::mem::take(&mut parts[i].1[k]);
            let how = parts[i].0;
            if !forward {
                l.reverse();
            }
            l[0] = at;
            match row.last_mut().filter(|p| p.how.height == how.height && p.how.volume == how.volume) {
                Some(p) => {
                    p.points.pop();
                    p.points.append(&mut l);
                }
                None => row.push(Path { points: l, how }),
            }
            at = row[row.len() - 1].last();
            if at == end {
                break;
            }
        }
        if row.len() == 1 {
            out.extend(row.pop().map(|p| Plastic::Path(p, true)));
        } else if !row.is_empty() {
            out.push(Plastic::Row(row));
        }
    }
    for (how, lines) in parts {
        out.extend(lines.into_iter().filter_map(|l| path(l, how, true)));
    }
    Ok(out)
}
