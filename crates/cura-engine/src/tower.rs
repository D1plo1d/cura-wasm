//! The tower beside the print where a nozzle gets going before it goes on with the model: CuraEngine's `PrimeTower`,
//! step for step.

use crate::adhesion::exclude;
use crate::areas::{disc, on_circle, Belt, Heights};
use crate::cfg::Cfgs;
use crate::geo::*;
use crate::layer_plan::{Fill, LayerPlan, Lines};
use crate::support::{sloped, Ends, Loose, SupportLayer};
use crate::walls::wrap;
use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

/// `circle_definition_`, `arc_definition_` and `number_of_prime_tower_start_locations_`
const CORNERS: usize = 32;
const ARC: usize = 4;
const STARTS: usize = 21;

/// `ExtruderPrime`: what a nozzle does on the tower
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Prime {
    No,
    /// Only enough to hold what is above
    Support,
    Yes,
}

/// `ExtruderUse`
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Use {
    pub nozzle: usize,
    pub prime: Prime,
}

/// `ExtruderToolPaths`
#[derive(Clone, Default)]
struct Ring {
    nozzle: usize,
    lines: Vec<Loose>,
    outer: C,
    inner: C,
}

pub struct Tower {
    middle: Pt,
    radius: C,
    circle: Poly,
    /// How many layers a raft has
    raft: C,
    /// `PrimeTowerInterleaved`
    interleaved: bool,
    /// Which nozzles print, the best to stick to the bed last
    nozzles: Vec<usize>,
    /// The highest layer but one nozzle's
    top: C,
    /// By layer from the bed up: what the foot may take up, and what it does
    room: Vec<(Poly, C)>,
    foot: Vec<Poly>,
    rings: BTreeMap<C, Vec<Ring>>,
    /// On a belt, for each layer: see `Heap`
    heaps: Vec<Heap>,
}

/// What of a tower is on one layer over a belt, which Cura has none for. It is half round there and lies along the belt,
/// beside the models, as one that stands would have to grow out of a slope. Layers go along it as they do through a
/// model, so it begins with a point and gets as much wider with each layer as that is thick.
#[derive(Clone)]
struct Heap {
    middle: Pt,
    radius: C,
    outline: Poly,
}

/// Half a circle that stands on the belt
fn arch(middle: Pt, r: C) -> Loose {
    let half = CORNERS / 2;
    let p = (0..=half).map(|k| on_circle(middle, r, PI * k as f64 / half as f64)).collect();
    Loose { p, ends: Ends::Open }
}
/// How many layers one of that size needs until it has its full width
pub fn lead(c: &crate::cfg::Cfg) -> C {
    (c.prime_tower_size / 2 + c.layer_height - 1) / c.layer_height.max(1)
}

fn circle(middle: Pt, r: C) -> Loose {
    Loose { p: disc(middle, r, CORNERS).0.remove(0), ends: Ends::Polygon }
}

impl Tower {
    /// `createPrimeTower`. `top`: `max_print_height_second_to_last_extruder`
    pub fn new(cs: &Cfgs, used: &[bool], top: C, raft: C, belt: Option<(Belt, &Heights)>) -> Option<Tower> {
        let c = &cs.all;
        let nozzles: Vec<usize> = (0..used.len()).filter(|&n| used[n]).collect();
        let enough = crate::mesh::micron(c.prime_tower_min_volume) > 10 && c.prime_tower_size > 10;
        if nozzles.len() < 2 || !c.prime_tower_enable || !enough || top < -raft {
            return None;
        }
        let radius = c.prime_tower_size / 2;
        let middle = pt(c.prime_tower_position_x - radius, c.prime_tower_position_y + radius);
        let mut room = vec![];
        let heap = |(belt, heights): (Belt, &Heights), i: usize| {
            // Its lines end where they touch the belt.
            let y = belt.line(heights.top(i)) + c.prime_tower_line_width / 2;
            let middle = pt(c.prime_tower_position_x - radius, y);
            let radius = radius.min((i as C + 1) * c.layer_height);
            Heap { middle, radius, outline: arch(middle, radius).p }
        };
        // The layer after the last but one nozzle is done begins with a change if that was the last to print.
        let heaps = belt.map_or(vec![], |b| (0..=top.max(0) as usize + 1).map(|i| heap(b, i)).collect());
        if belt.is_none() && c.prime_tower_brim_enable && c.prime_tower_base_size > 0 {
            for z in (0..c.prime_tower_base_height).step_by(c.layer_height as usize) {
                let power = c.prime_tower_base_curve_magnitude;
                let r = radius + sloped(c.prime_tower_base_size, c.prime_tower_base_height, power, z);
                room.push((disc(middle, r, CORNERS).0.remove(0), r));
            }
        }
        Some(Tower {
            middle,
            radius,
            circle: disc(middle, radius, CORNERS).0.remove(0),
            raft,
            interleaved: belt.is_some() || c.prime_tower_mode == "interleaved",
            nozzles,
            top,
            room,
            foot: vec![],
            rings: BTreeMap::new(),
            heaps,
        })
    }

    fn at<T>(&self, all: &[T], layer: C) -> Option<usize> {
        usize::try_from(layer + self.raft).ok().filter(|&i| i < all.len())
    }
    fn heap(&self, layer: C) -> Option<&Heap> {
        self.heaps.get(usize::try_from(layer).ok()?.min(self.heaps.len().max(1) - 1))
    }
    /// `getOccupiedOutline`
    pub fn outline(&self, layer: C) -> &Poly {
        if let Some(h) = self.heap(layer) {
            return &h.outline;
        }
        self.at(&self.room, layer).map_or(&self.circle, |i| &self.room[i].0)
    }
    /// `getExtrusionOutline`
    pub fn printed(&self, layer: C) -> &Poly {
        self.at(&self.foot, layer).map_or(&self.circle, |i| &self.foot[i])
    }

    /// `subtractFromSupport`
    pub fn clear(&self, supports: &mut [SupportLayer]) {
        for (i, l) in supports.iter_mut().enumerate().take((self.top + 2).max(0) as usize) {
            exclude(l, &Shape(vec![self.outline(i as C).clone()]));
        }
    }

    /// `getExtruderPrime`. `last`: the nozzle before
    pub fn prime(&self, used: &[bool], nozzle: usize, last: usize, layer: C) -> Prime {
        if used[nozzle] && nozzle != last {
            Prime::Yes
        } else if !self.interleaved && layer <= self.top {
            Prime::Support
        } else {
            Prime::No
        }
    }

    /// `processExtrudersUse`. `uses`: the nozzles of each layer from the lowest of the raft up
    pub fn plan(&mut self, cs: &Cfgs, uses: &mut [Vec<Use>], first: usize) {
        if self.interleaved {
            // `polishExtrudersUses`: there is something on every layer.
            let mut last = first;
            for l in uses.iter_mut() {
                if l.is_empty() {
                    l.push(Use { nozzle: last, prime: Prime::Support });
                } else if l.iter().all(|u| u.prime == Prime::No) {
                    l.last_mut().unwrap().prime = Prime::Support;
                }
                last = l.last().unwrap().nozzle;
            }
            self.interleave(cs, uses);
        } else {
            self.stack(cs, uses);
        }
        if !self.heaps.is_empty() {
            return;
        }
        // `generateBase`
        let line = |n: usize| cs.nozzles[n].prime_tower_line_width;
        if !self.room.is_empty() {
            for (rings, room) in self.rings.values_mut().zip(&self.room) {
                let Some(ring) = rings.first_mut() else { continue };
                let w = line(ring.nozzle);
                let mut r = ring.outer + w / 2;
                while r + w / 2 <= room.1 {
                    ring.lines.push(circle(self.middle, r));
                    r += w.max(1);
                }
                self.foot.push(disc(self.middle, r - w / 2, CORNERS).0.remove(0));
            }
        }
        // `generateFirtLayerInset`
        if let Some(ring) = self.rings.values_mut().next().and_then(|r| r.last_mut()) {
            let w = line(ring.nozzle).max(1);
            let mut r = ring.inner - w / 2;
            while r - w / 2 >= w {
                ring.lines.push(circle(self.middle, r));
                r -= w;
            }
        }
    }

    /// `generatePrimeToolpaths`: circles until enough has gone through the nozzle, and how far in they get
    fn full(&self, cs: &Cfgs, n: usize, outer: C, heap: Option<&Heap>) -> (Vec<Loose>, C) {
        let c = &cs.nozzles[n];
        let w = c.prime_tower_line_width.max(1);
        let need = c.prime_tower_min_volume * 1e9;
        let mut volume = 0.0;
        let mut r = outer - w / 2;
        let mut out = vec![];
        while volume < need && r >= w / 2 {
            let ring = heap.map_or_else(|| circle(self.middle, r), |h| arch(h.middle, r));
            volume += (length(&ring.p, heap.is_none()) * w * cs.all.layer_height) as f64 * c.prime_tower_flow;
            out.push(ring);
            r -= w;
        }
        (out, r + w / 2)
    }

    /// `generateSupportToolpaths`: wheels with spokes
    fn sparse(&self, cs: &Cfgs, n: usize, outer: C, inner: C, heap: Option<&Heap>) -> Vec<Loose> {
        let c = &cs.nozzles[n];
        let w = c.prime_tower_line_width.max(1);
        let far = c.prime_tower_max_bridging_distance.max(w) as f64;
        let wide = outer - inner;
        if let Some(h) = heap {
            // Half of each, from the belt over and down to it again. They keep their distance from the outside, and have as
            // many spokes as with the full width, so that each has its own from the layer before under it.
            let step = (far as C).max(3 * w);
            let spokes = ((PI / 2.0 * self.radius as f64) / far).ceil() as usize * 2;
            let wheel = |i: C| {
                let (out, into) = (outer - i * step, (outer - (i + 1) * step).max(inner));
                let (a, b) = (into + w / 2, out - w / 2);
                if PI * a as f64 / (spokes as f64) < 3.0 * w as f64 || out - into < 3 * w {
                    return (0..(out - into) / w).map(|k| arch(h.middle, b - k * w)).collect::<Vec<_>>();
                }
                let corner = |s: usize| {
                    let (from, to) = if s.is_multiple_of(2) { (b, a) } else { (a, b) };
                    [from, to].map(|r| on_circle(h.middle, r, PI * s as f64 / spokes as f64))
                };
                vec![Loose { p: (0..=spokes).flat_map(corner).collect(), ends: Ends::Open }]
            };
            return (0..(wide + step - 1) / step).flat_map(wheel).collect();
        }
        let wheels = (wide as f64 / far).ceil() as C;
        let circles = wide / w;
        if circles <= wheels {
            return (0..circles).map(|i| circle(self.middle, outer - w / 2 - i * w)).collect();
        }
        let wheel = |i: C| {
            let step = wide / wheels;
            let (a, b) = (inner + i * step + w / 2, inner + (i + 1) * step - w / 2);
            let spokes = ((PI * b as f64) / far).ceil() as usize * 2;
            let step = TAU / spokes as f64;
            let part = step / ARC as f64;
            let corner = |s: usize, k: usize| {
                let angle = wrap(s as f64 * step + k as f64 * part);
                on_circle(self.middle, if s.is_multiple_of(2) { a } else { b }, angle)
            };
            let p = (0..spokes).flat_map(|s| (0..=ARC).map(move |k| (s, k))).map(|(s, k)| corner(s, k)).collect();
            Loose { p, ends: Ends::Polygon }
        };
        (0..wheels.max(0)).map(wheel).collect()
    }

    /// `PrimeTowerNormal::generateToolPaths`: each nozzle has its own ring all the way up.
    fn stack(&mut self, cs: &Cfgs, uses: &[Vec<Use>]) {
        let mut order = self.nozzles.clone();
        let tendency = |n: &usize| cs.nozzles[*n].material_adhesion_tendency;
        order.sort_by(|a, b| tendency(a).total_cmp(&tendency(b)));
        let mut r = self.radius;
        let mut both: Vec<[Ring; 2]> = vec![];
        for &nozzle in &order {
            let (lines, inner) = self.full(cs, nozzle, r, None);
            let full = Ring { nozzle, lines, outer: r, inner };
            let sparse = Ring { lines: self.sparse(cs, nozzle, r, inner, None), ..full.clone() };
            both.push([full, sparse]);
            r = inner;
        }
        for (i, l) in uses.iter().enumerate() {
            let mut rings: Vec<(usize, Prime)> = l
                .iter()
                .filter(|u| u.prime != Prime::No)
                .map(|u| (order.iter().position(|&n| n == u.nozzle).unwrap_or(order.len()), u.prime))
                .collect();
            rings.sort_by_key(|r| r.0);
            let of = |(k, prime): (usize, Prime)| both.get(k).map(|b| b[(prime == Prime::Support) as usize].clone());
            self.rings.insert(i as C - self.raft, rings.into_iter().filter_map(of).collect());
        }
    }

    /// `PrimeTowerInterleaved::generateToolPaths`: only as much as each layer needs, on just enough to hold it
    fn interleave(&mut self, cs: &Cfgs, uses: &[Vec<Use>]) {
        let mut shell = 0;
        for (i, l) in uses.iter().enumerate().rev() {
            let mut rings: Vec<Ring> = vec![];
            let mut holder = 0;
            let heap = self.heap(i as C).filter(|_| i < self.heaps.len());
            if heap.is_none() && !self.heaps.is_empty() {
                continue;
            }
            let radius = heap.map_or(self.radius, |h| h.radius);
            let mut r = radius;
            for u in l {
                if u.prime == Prime::Yes {
                    let (lines, inner) = self.full(cs, u.nozzle, r, heap);
                    rings.push(Ring { nozzle: u.nozzle, lines, outer: r, inner });
                    r = inner;
                } else if u.prime == Prime::Support {
                    holder = u.nozzle;
                }
            }
            shell = shell.max(radius - r);
            if shell <= 0 {
                continue;
            }
            shell = shell.max(cs.all.prime_tower_min_shell_thickness);
            // On a belt a line more, as what comes next is a little further along.
            let more = heap.map_or(0, |_| cs.all.prime_tower_line_width);
            let inner = (radius - shell - more).max(if heap.is_some() { 0 } else { C::MIN });
            if inner < r {
                if rings.is_empty() {
                    rings.push(Ring { nozzle: holder, lines: vec![], outer: r, inner });
                }
                let last = rings.last_mut().unwrap();
                last.lines.extend(self.sparse(cs, last.nozzle, r, inner, heap));
                (last.outer, last.inner) = (r, inner);
            }
            self.rings.insert(i as C - self.raft, rings);
        }
    }

    /// `addToGcode`. `before`: the nozzle that was in use
    pub fn print(&self, l: &mut LayerPlan, uses: &[Use], before: usize) {
        let n = l.nozzle;
        let number = if self.heaps.is_empty() { l.number } else { l.number - crate::writer::BELT };
        if l.primed[n] || number > self.top + 1 || !uses.iter().any(|u| u.nozzle == n) {
            return;
        }
        let ring = self.rings.get(&number).and_then(|r| r.iter().find(|r| r.nozzle == n));
        if let Some(ring) = ring.filter(|r| !r.lines.is_empty()) {
            if self.heaps.is_empty() {
                self.go_there(l);
            }
            let config = l.configs.tower[n];
            l.loose(&ring.lines.iter().collect::<Vec<_>>(), &config, &Lines::new(Fill::PolyLines));
        }
        l.primed[n] = true;
        let (a, b) = (&l.cs.nozzles[before], &l.cs.nozzles[n]);
        if a.prime_tower_wipe_enabled && before != n && number != 0 {
            // On a belt halfway up, off the belt.
            let middle = self.heap(number).map_or(self.middle, |h| pt(h.middle.x as C, h.middle.y as C + h.radius / 2));
            l.travel(pt(
                middle.x as C - a.machine_nozzle_offset_x + b.machine_nozzle_offset_x,
                middle.y as C - a.machine_nozzle_offset_y + b.machine_nozzle_offset_y,
            ));
        }
    }

    /// `gotoStartLocation`: somewhere else on each layer
    fn go_there(&self, l: &mut LayerPlan) {
        if l.number == -self.raft {
            return;
        }
        let r = self.at(&self.room, l.number).map_or(self.radius, |i| self.room[i].1);
        let r = r + l.tool().machine_nozzle_size * 2;
        let mut i = l.number;
        while i < 0 {
            i += STARTS as C;
        }
        let k = (l.nozzle + 1) * i as usize % STARTS;
        l.travel(on_circle(self.middle, r, wrap(wrap(TAU / STARTS as f64) * k as f64)));
    }
}
