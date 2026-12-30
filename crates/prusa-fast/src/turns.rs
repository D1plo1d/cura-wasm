//! Which lines a nozzle prints in a layer, and in which order: PrusaSlicer's `ExtrusionOrder`

use crate::arcs::Seg;
use crate::clipper::Pt;
use crate::config::Share;
use crate::fitted::{self, Fitted, Known, Scarf};
use crate::geo::whole32;
use crate::order;
use crate::plastic::role;
use crate::print::{as_a, chain, is, Island, Line, Part, Tools, MIXED};
use crate::rows::scale;
use crate::seams::{Loop, ScarfHow, Seam};
use crate::writing::Gen;

/// What is printed at one height of an object: the numbers of its layer and of its layer of supports
#[derive(Clone, Copy, Debug, Default)]
pub struct Slot {
    pub object: usize,
    pub layer: Option<usize>,
    pub support: Option<usize>,
}
/// A copy of an object, and which slot is its
#[derive(Clone, Copy, Debug)]
pub struct Which {
    pub slot: usize,
    pub object: usize,
    pub copy: usize,
}
/// `InfillRange`: lines of one region
pub struct Infill {
    pub region: usize,
    pub ways: Vec<Fitted>,
}
pub struct Wall<'a> {
    pub way: Fitted,
    pub turned: bool,
    pub part: &'a Part,
    pub scarf: usize,
}
pub struct OfIsland<'a> {
    pub region: usize,
    pub walls: Vec<Wall<'a>>,
    pub fills: Vec<Infill>,
}
pub struct OfSlice<'a> {
    pub islands: Vec<OfIsland<'a>>,
    pub ironing: Vec<Infill>,
}
#[derive(Default)]
pub struct OfCopy<'a> {
    pub at: Pt,
    /// Each line, and whether it touches the object
    pub support: Vec<(Fitted, bool)>,
    pub slices: Vec<OfSlice<'a>>,
}
impl OfCopy<'_> {
    pub fn no_slices(&self) -> bool {
        let none =
            |s: &OfSlice| s.islands.iter().all(|i| i.walls.is_empty() && i.fills.is_empty()) && s.ironing.is_empty();
        self.slices.iter().all(none)
    }
}
#[derive(Default)]
pub struct OfNozzle<'a> {
    pub nozzle: usize,
    pub skirt: Vec<(usize, Fitted)>,
    /// Each line, and whether it is closed
    pub brim: Vec<(Fitted, bool)>,
    /// What it prints to get clean
    pub cleaning: Vec<OfCopy<'a>>,
    pub normal: Vec<OfCopy<'a>>,
    pub tower: Option<Pt>,
}
fn plus(p: Pt, by: Pt) -> Pt {
    Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))
}
fn minus(p: Pt, by: Pt) -> Pt {
    Pt::new(p.x.wrapping_sub(by.x), p.y.wrapping_sub(by.y))
}
/// Where the parts of a layer that are to be printed belong
#[derive(Clone, Copy)]
struct Place {
    object: usize,
    layer: usize,
    copy: usize,
    at: Pt,
    nozzle: usize,
    /// Only those that clean the nozzle, or only the others
    cleaning: bool,
}
/// What is known of the lines of this layer, and of skirt and brim
pub struct Knowns<'a> {
    pub here: &'a Known,
    pub all: &'a Known,
}
struct Turns<'a, 'g> {
    gen: &'g Gen<'a>,
    known: &'g Knowns<'g>,
    tools: &'g Tools,
    /// Where the nozzle is
    now: Option<Pt>,
}
type Out<T> = Result<T, String>;

/// `LayerTools::extruder`
fn nozzle_of(p: &Part, tools: &Tools, r: &crate::config::OfRegion) -> usize {
    let n = if tools.instead != 0 {
        tools.instead as i32
    } else if is::infill(p.role()) {
        if is::solid(p.some()[0].role()) {
            r.solid_infill_extruder
        } else {
            r.infill_extruder
        }
    } else {
        r.perimeter_extruder
    };
    (n.max(1) - 1) as usize
}
impl<'a> Turns<'a, '_> {
    /// Whether that part is to be printed now
    fn wants(&self, p: &Part, region: usize, at: &Place) -> bool {
        let Part::All(all, _, over) = p else { return false };
        if all.is_empty() {
            return false;
        }
        let over = over.get(at.copy).copied().unwrap_or(-1);
        if (over > -1) != at.cleaning {
            return false;
        }
        let n = if over > -1 {
            over as usize
        } else {
            let n = nozzle_of(p, self.tools, &self.gen.print.regions[region]);
            if self.tools.nozzles.contains(&n) {
                n
            } else {
                self.tools.nozzles[self.tools.nozzles.len() - 1]
            }
        };
        n == at.nozzle
    }
    /// `SmoothPathGenerator`, for something that is moved by `by`. `of`: the object and layer, and the region
    fn smooth(
        &mut self,
        p: &Part,
        turned: bool,
        nozzle: usize,
        by: Pt,
        of: Option<(&Place, usize)>,
    ) -> Out<(Fitted, usize)> {
        let g = self.gen;
        let last = self.now.map(|p| minus(p, by));
        let mut scarf = 0;
        let out = match p {
            Part::Loop(l) => {
                let wall = is::wall(p.role());
                let known = if wall { self.known.here } else { self.known.all };
                let last = last.unwrap_or(Pt::new(0, 0));
                let mut out = match of.filter(|_| wall && !g.fixed.spiral_vase) {
                    Some((at, region)) => {
                        let (seam, how) = self.seam(l, p.role(), turned, last, at, region);
                        let (out, n) = fitted::with_seam(l, seam, &how, turned, known, g.resolution)?;
                        scarf = n;
                        out
                    }
                    None => known.opened(l, turned, g.resolution, last),
                };
                let gap = g.seam_gap(nozzle);
                if g.clipping && gap > 0.0 {
                    fitted::clip(&mut out, scale(gap));
                } else if g.clipping && gap < 0.0 {
                    let mut more = out.clone();
                    fitted::clip(&mut more, fitted::length(&out) - -scale(gap));
                    out.extend(more);
                }
                out
            }
            Part::Row(l) => self.known.here.row(l, turned, g.resolution),
            Part::One(l, _) => vec![self.known.here.piece(l, turned, g.resolution)],
            Part::All(..) => vec![],
        };
        if let Some(s) = out.iter().rev().find_map(|e| e.way.last()) {
            self.now = Some(plus(s.at, by));
        } else {
            self.now = last.map(|p| plus(p, by));
        }
        Ok((out, scarf))
    }
    fn seam(&self, l: &[Line], role: u16, flipped: bool, last: Pt, at: &Place, region: usize) -> (Seam, Scarf) {
        let g = self.gen;
        let r = &g.print.regions[region];
        let paths = l.iter().map(|l| &l.points[..]).collect();
        let own = Loop { paths, role, width: l.first().map_or(0.0, |l| l.how.width), flipped };
        let start = r.scarf_seam_start_height.of(1.0);
        let how = ScarfHow {
            length: r.scarf_seam_length,
            longest_piece: r.scarf_seam_max_segment_length,
            start_height: if 1.0 < start { 1.0 } else { start },
            place: r.scarf_seam_placement,
            only_smooth: r.scarf_seam_only_on_smooth as i32,
            whole_loop: r.scarf_seam_entire_loop as i32,
            inner: r.scarf_seam_on_inner_perimeters as i32,
            outer_first: r.external_perimeters_first as i32,
        };
        let o = &g.print.objects[at.object];
        let seam =
            o.seams.as_ref().map_or(Seam::At(last), |s| s.place(o.layers[at.layer].id - o.rafts, &own, &how, last));
        let scarf =
            Scarf { longest_piece: how.longest_piece, start_height: how.start_height, whole_loop: how.whole_loop != 0 };
        (seam, scarf)
    }
    fn turned(&self, l: &[Line]) -> bool {
        fitted::clockwise(l) != self.gen.fixed.prefer_clockwise_movements
    }
    fn walls(&mut self, i: &Island, at: &Place) -> Out<Vec<Wall<'a>>> {
        let print = self.gen.print;
        let region = &print.objects[at.object].layers[at.layer].regions[i.walls.0];
        let mut out = vec![];
        for p in &region.walls.some()[i.walls.1.clone()] {
            if !self.wants(p, region.which, at) {
                continue;
            }
            for part in p.some() {
                let turned = if let Part::Loop(l) = part { self.turned(l) } else { false };
                let (way, scarf) = self.smooth(part, turned, at.nozzle, at.at, Some((at, region.which)))?;
                if !way.is_empty() {
                    out.push(Wall { way, turned, part, scarf });
                }
            }
        }
        Ok(out)
    }
    fn fills(&mut self, i: &Island, at: &Place, ironing: bool) -> Out<Vec<Infill>> {
        let print = self.gen.print;
        let layer = &print.objects[at.object].layers[at.layer];
        let mut out = vec![];
        for same in i.fills.chunk_by(|a, b| a.0 == b.0) {
            let region = &layer.regions[same[0].0];
            let mut all: Vec<&Part> = vec![];
            for p in same.iter().flat_map(|r| &region.fills.some()[r.1.clone()]) {
                if self.wants(p, region.which, at) && (p.role() == as_a::IRONING) == ironing {
                    if p.turns() {
                        all.extend(p.some());
                    } else {
                        all.push(p);
                    }
                }
            }
            let start = self.now.map(|p| minus(p, at.at));
            let mut ways = vec![];
            for (p, turned) in sorted(&all, start) {
                let (way, _) = self.smooth(p, turned, at.nozzle, at.at, Some((at, region.which)))?;
                if !way.is_empty() {
                    ways.push(way);
                }
            }
            if !ways.is_empty() {
                out.push(Infill { region: region.which, ways });
            }
        }
        Ok(out)
    }
    fn slices(&mut self, at: &Place) -> Out<Vec<OfSlice<'a>>> {
        let print = self.gen.print;
        let layer = &print.objects[at.object].layers[at.layer];
        let first = self.gen.fixed.infill_first;
        let mut out = vec![];
        for s in &layer.slices {
            let starts: Vec<Pt> = s.iter().map(|i| i.start).collect();
            let mut islands = vec![];
            for k in order::points(&starts, self.now) {
                let i = &s[k as usize];
                let region = layer.regions[i.walls.0].which;
                let (walls, fills);
                if first {
                    fills = self.fills(i, at, false)?;
                    walls = self.walls(i, at)?;
                } else {
                    walls = self.walls(i, at)?;
                    fills = self.fills(i, at, false)?;
                }
                islands.push(OfIsland { region, walls, fills });
            }
            let mut ironing = vec![];
            for k in order::points(&starts, self.now) {
                ironing.extend(self.fills(&s[k as usize], at, true)?);
            }
            if !islands.is_empty() || !ironing.is_empty() {
                out.push(OfSlice { islands, ironing });
            }
        }
        Ok(out)
    }
    /// `translate_support_extruder`
    fn for_support(&self, which: i32) -> usize {
        if which > 0 {
            return which as usize - 1;
        }
        let all = &self.tools.nozzles;
        *all.iter().find(|n| !self.gen.fixed.filament_soluble.at(**n)).unwrap_or(&all[0])
    }
    fn support(&mut self, object: usize, layer: usize, nozzle: usize) -> Out<Vec<(Fitted, bool)>> {
        let o = &self.gen.print.objects[object];
        let Some((all, _)) = &o.supports[layer].support else { return Ok(vec![]) };
        let r = all.role();
        let is = |inner: bool| r & MIXED != 0 || r & role::SUPPORT != 0 && (r & role::EXTERNAL != 0) == inner;
        let base = is(false) && self.for_support(o.set.support_material_extruder) == nozzle;
        let inner = is(true) && self.for_support(o.set.support_material_interface_extruder) == nozzle;
        let mut out = vec![];
        if all.some().is_empty() || !base && !inner {
            return Ok(out);
        }
        let only = if base { as_a::SUPPORT } else { as_a::INTERFACE };
        let some: Vec<&Part> = all.some().iter().filter(|p| base && inner || p.role() == only).collect();
        let zero = Pt::new(0, 0);
        for (p, turned) in chain(&some, None, false) {
            let touches = p.role() != as_a::SUPPORT;
            let each = if let Part::All(all, ..) = p { &all[..] } else { std::slice::from_ref(p) };
            for p in each {
                let (way, _) = self.smooth(p, turned, nozzle, zero, None)?;
                if !way.is_empty() {
                    out.push((way, touches));
                }
            }
        }
        Ok(out)
    }
}
/// `sort_fill_extrusions`
fn sorted<'a>(all: &[&'a Part], start: Option<Pt>) -> Vec<(&'a Part, bool)> {
    if all.is_empty() {
        return vec![];
    }
    let mut out = vec![];
    for (p, turned) in chain(all, start, false) {
        match p {
            Part::All(some, false, _) => out.extend(some.iter().map(|p| (p, !p.is_loop() && turned))),
            Part::All(some, true, _) => out.extend(chain(&some.iter().collect::<Vec<_>>(), start, turned)),
            _ => out.push((p, turned)),
        }
    }
    out
}

impl<'a> Gen<'a> {
    /// `get_seam_gap_distance_value`
    fn seam_gap(&self, nozzle: usize) -> f64 {
        let wide = *self.fixed.nozzle_diameter.at(nozzle);
        let own: Share = *self.fixed.filament_seam_gap_distance.at(nozzle);
        if own.value.is_nan() { self.fixed.seam_gap_distance } else { own }.of(wide)
    }
    /// `get_sorted_extrusions`
    pub fn sorted(
        &mut self,
        slots: &[Slot],
        tools: &Tools,
        which: &[Which],
        known: &Knowns,
        first_layer: bool,
    ) -> Out<Vec<OfNozzle<'a>>> {
        let skirt = self.skirts(tools, first_layer);
        let now = self.last.map(|p| {
            let p = self.place(p);
            Pt::new(whole32(scale(p[0])), whole32(scale(p[1])))
        });
        let mut brim = !self.brim_done;
        self.brim_done = true;
        let mut nozzle = self.w.id().unwrap_or(0);
        let print = self.print;
        let mut t = Turns { gen: self, known, tools, now };
        let mut changes = 0;
        let mut out = vec![];
        let zero = Pt::new(0, 0);
        let last_nozzle = tools.nozzles[tools.nozzles.len() - 1];
        for &n in &tools.nozzles {
            let mut own = OfNozzle { nozzle: n, ..Default::default() };
            if tools.tower && t.gen.tower.is_some() && (n == last_nozzle || n != nozzle) {
                if let Some(c) = t.gen.tower_change(changes) {
                    changes += 1;
                    t.now = Some(t.gen.on_tower(c.end));
                    nozzle = c.to as usize;
                    own.tower = Some(t.gen.on_tower(c.start));
                }
            }
            let some = skirt.iter().rev().find(|s| s.0 == n).map_or(0..0, |s| s.1.clone());
            for i in some {
                let p = &print.skirt[i];
                let turned = if let Part::Loop(l) = p { t.turned(l) } else { false };
                own.skirt.push((i, t.smooth(p, turned, n, zero, None)?.0));
            }
            if std::mem::take(&mut brim) {
                for p in &print.brim {
                    let turned = if let Part::Loop(l) = p { t.turned(l) } else { false };
                    own.brim.push((t.smooth(p, turned, n, zero, None)?.0, p.is_loop()));
                }
            }
            for cleaning in [true, false] {
                if cleaning && !tools.cleans {
                    continue;
                }
                for w in which {
                    let slot = &slots[w.slot];
                    let at = print.objects[w.object].copies[w.copy].at;
                    let mut copy = OfCopy { at, ..Default::default() };
                    if let Some(k) = slot.support.filter(|_| !cleaning) {
                        copy.support = t.support(w.object, k, n)?;
                    }
                    if let Some(layer) = slot.layer {
                        copy.slices =
                            t.slices(&Place { object: w.object, layer, copy: w.copy, at, nozzle: n, cleaning })?;
                    } else if cleaning {
                        continue;
                    }
                    if cleaning { &mut own.cleaning } else { &mut own.normal }.push(copy);
                }
            }
            out.push(own);
        }
        Ok(out)
    }
    /// `make_skirt_loops_per_extruder_…`: which loops of the skirt each nozzle prints
    fn skirts(&mut self, tools: &Tools, first: bool) -> Vec<(usize, std::ops::Range<usize>)> {
        let n = self.print.skirt.len();
        let f = &self.fixed;
        let mut on = f.has_skirt() && n > 0 && tools.skirt;
        on &= if first {
            self.skirt_done.is_empty()
        } else {
            (self.skirt_done.len() < f.skirt_height as usize || f.endless_skirt())
                && self.skirt_done.last().is_some_and(|z| *z < tools.z - 1e-4)
        };
        if !on {
            return vec![];
        }
        self.skirt_done.push(tools.z);
        let each = n.div_ceil(tools.nozzles.len());
        (0..n).step_by(each).map(|i| (tools.nozzles[i / each], i..n.min(i + each))).collect()
    }
}

/// `get_first_point`: where a layer begins
pub fn first(all: &[OfNozzle], infill_first: bool) -> Option<Seg> {
    fn of(f: &Fitted) -> Option<Seg> {
        f.iter().find_map(|e| e.way.first().copied())
    }
    fn fills(f: &[Infill]) -> Option<Seg> {
        f.iter().flat_map(|f| &f.ways).find_map(of)
    }
    fn walls(i: &OfIsland) -> Option<Seg> {
        i.walls.iter().find_map(|w| of(&w.way))
    }
    if let Some(p) = all.first()?.tower {
        return Some(Seg::to(p));
    }
    let slices = |c: &OfCopy| {
        c.slices.iter().flat_map(|s| &s.islands).find_map(|i| {
            if infill_first {
                fills(&i.fills).or_else(|| walls(i))
            } else {
                walls(i).or_else(|| fills(&i.fills))
            }
        })
    };
    all.iter().find_map(|n| {
        let edge = n.skirt.iter().map(|s| &s.1).chain(n.brim.iter().map(|b| &b.0)).find_map(of);
        let moved = |c: &OfCopy, s: Seg| Seg { at: plus(s.at, c.at), ..s };
        edge.or_else(|| n.cleaning.iter().find_map(|c| slices(c).map(|s| moved(c, s)))).or_else(|| {
            n.normal
                .iter()
                .find_map(|c| c.support.iter().find_map(|s| of(&s.0)).or_else(|| slices(c)).map(|s| moved(c, s)))
        })
    })
}
/// `get_first_instance`
pub fn first_copy(all: &[OfNozzle], which: &[Which]) -> Option<(usize, usize)> {
    let of = |w: &Which| (w.object, w.copy);
    let found = all.iter().find_map(|n| {
        let some = |list: &[OfCopy]| {
            let any = |(_, c): &(&Which, &OfCopy)| !c.support.is_empty() || !c.no_slices();
            which.iter().zip(list).find(any).map(|(w, _)| of(w))
        };
        some(&n.cleaning).or_else(|| some(&n.normal))
    });
    found.or_else(|| which.first().map(of))
}
