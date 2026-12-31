//! What a print is made from, out of models and settings: PrusaSlicer's `Print::apply`, for one that is new

use std::sync::Arc;

use boostvoronoi::utils::sort::sort;

use crate::check::{check, too_large};
use crate::clipper::Pt;
use crate::config::{Fixed, OfObject, OfRegion, OfTower, Table};
use crate::geo::whole32;
use crate::heights::{Heights, EPSILON};
use crate::mixed::Mixed;
use crate::model::Shape;
use crate::model::{
    after, near, put, put_near, reach, Model, Part, Thing as Item, COLORS, HERE, ROUGH, SEAM, SUPPORTS,
};
use crate::object::{Body, Box3, Kind, Painted, Range, Source, Volume};
use crate::options::{full, retract_keys, Of, Settings, Value};
use crate::paint::{Own, Paint, Painted as Cut};
use crate::painted;
use crate::par;
use crate::rows::scale;
use crate::slices::{Mesh, Place};
use crate::stream::Stream;
use crate::whole::{Code, Instance, Job, Thing};

/// Triangles that come out of what is painted on a part: all with their colours, and those of each colour
#[derive(Default)]
struct Colored {
    all: Own,
    each: Vec<Own>,
}
#[derive(Default)]
struct Facets {
    colors: Vec<Colored>,
    rough: Vec<Colored>,
    /// Those with supports, and with seams
    held: Vec<(usize, [Own; 2])>,
    seams: Vec<(usize, [Own; 2])>,
}
/// All that is painted in a model
pub struct Paints(Vec<Facets>);
impl Paints {
    pub fn new(model: &Model, nozzles: usize) -> Paints {
        let most = usable(&model.filaments, nozzles).map(|m| m.id).fold(nozzles, usize::max);
        Paints(par::map(model.things.len(), |i| {
            let t = &model.things[i];
            let cut = |p: &Part, what: usize| Cut::new(&p.shape.corners, &p.shape.faces, &p.paint[what]);
            let all = |what: usize, colors: usize| {
                let one = |p: &Part| {
                    let c = cut(p, what);
                    let count = if p.kind == Kind::Part { colors } else { 0 };
                    Colored { all: c.strict(None), each: (0..count).map(|k| c.strict(Some(k as u8))).collect() }
                };
                if t.is_painted(what) {
                    par::map(t.parts.len(), |k| one(&t.parts[k]))
                } else {
                    vec![]
                }
            };
            let some = |what: usize, of: &dyn Fn(&Cut, u8) -> Own| {
                let there =
                    |(_, p): &(usize, &Part)| !p.paint[what].is_empty() && (what == SEAM || p.kind == Kind::Part);
                let one = |(k, p): (usize, &Part)| {
                    let c = cut(p, what);
                    (k, [of(&c, 1), of(&c, 2)])
                };
                t.parts.iter().enumerate().filter(there).map(one).collect()
            };
            Facets {
                colors: all(COLORS, most + 1),
                rough: all(ROUGH, 0),
                held: some(SUPPORTS, &|c, color| c.strict(Some(color))),
                seams: some(SEAM, &Cut::some),
            }
        }))
    }
}
/// `filter_virtual_extruders_for_physical_count`: mixed filaments of which there are all parts
fn usable(all: &[Mixed], nozzles: usize) -> impl Iterator<Item = &Mixed> {
    all.iter().filter(move |m| m.used().all(|n| (1..=nozzles).contains(&n)))
}

/// `LayerRanges`: from the bed up, with the settings that are only for there
fn ranges(all: &[([f64; 2], Settings)]) -> Vec<([f64; 2], Option<&Settings>)> {
    let mut out: Vec<([f64; 2], Option<&Settings>)> = vec![];
    let mut last = 0.0;
    for ([from, to], own) in all.iter().filter(|r| r.0[1] > 0.0) {
        if *to <= last {
            continue;
        }
        let low = from.max(0.0);
        if low > last + EPSILON {
            out.push(([last, low], None));
            last = low;
        }
        if *to > last + EPSILON {
            out.push(([last, *to], Some(own)));
            last = *to;
        }
    }
    match out.last_mut() {
        Some((z, None)) => z[1] = f64::MAX,
        Some((z, _)) => {
            let from = z[1];
            out.push(([from, f64::MAX], None));
        }
        None => out.push(([0.0, f64::MAX], None)),
    }
    out
}

const EXTRUDERS: [&str; 3] = ["infill_extruder", "solid_infill_extruder", "perimeter_extruder"];
fn set_int(to: &mut Settings, key: &str, v: i32) {
    to.set(key, Value::Ints(vec![v]));
}
/// `apply_to_print_region_config`
fn put_on(to: &mut Settings, own: &Settings) {
    let n = own.int("extruder");
    if n != 0 {
        EXTRUDERS.iter().for_each(|key| set_int(to, key, n));
    }
    for (key, v) in &own.0 {
        if to.has(key) && (!EXTRUDERS.contains(&&key[..]) || own.int(key) > 0) {
            to.set(key, v.clone());
        }
    }
}
struct Regions<'a> {
    nozzles: usize,
    filaments: &'a [Mixed],
    all: Vec<(Settings, Option<usize>)>,
}
impl Regions<'_> {
    /// `region_config_from_model_volume`
    fn made(&self, ground: &Settings, item: &Item, range: Option<&Settings>, p: &Part) -> (Settings, Option<usize>) {
        let mut out = ground.clone();
        if p.kind == Kind::Part {
            put_on(&mut out, &item.own);
        }
        if let Some(own) = range {
            put_on(&mut out, own);
        }
        put_on(&mut out, &p.own);
        let mixed = |n: i32| self.filaments.iter().map(|m| m.id).find(|id| *id as i32 == n);
        let source = mixed(out.int("perimeter_extruder"));
        for key in EXTRUDERS {
            let n = out.int(key);
            if n > self.nozzles as i32 && mixed(n).is_none() {
                set_int(&mut out, key, 1);
            }
        }
        let density = out.num("fill_density");
        let density = if density < 0.00011f32 as f64 { 0.0 } else { density.min(100.0) };
        out.set("fill_density", Value::Nums(vec![density]));
        if out.num("fuzzy_skin_point_dist") < 0.01 || out.num("fuzzy_skin_thickness") < 0.001 {
            set_int(&mut out, "fuzzy_skin", 0);
        }
        (out, source)
    }
    fn number(&mut self, one: (Settings, Option<usize>)) -> usize {
        self.all.iter().position(|r| *r == one).unwrap_or_else(|| {
            self.all.push(one);
            self.all.len() - 1
        })
    }
    /// The same region with another nozzle
    fn colored(&mut self, region: usize, nozzle: usize) -> usize {
        let mut own = self.all[region].0.clone();
        EXTRUDERS.iter().for_each(|key| set_int(&mut own, key, nozzle as i32));
        self.number((own, None))
    }
    fn rough(&mut self, region: usize) -> usize {
        let mut own = self.all[region].0.clone();
        let all = crate::options::def("fuzzy_skin").and_then(|d| d.names.iter().find(|n| n.0 == "all"));
        set_int(&mut own, "fuzzy_skin", all.map_or(2, |n| n.1));
        self.number((own, None))
    }
    /// `expand_virtual_extruders_1based`
    fn plain(&self, all: impl Iterator<Item = usize>) -> Vec<usize> {
        let mut out = vec![];
        for n in all {
            match self.filaments.iter().find(|m| m.id == n) {
                Some(m) => out.extend(m.used()),
                None => out.push(n),
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// How far a part reaches between two heights, at the bed's place: `transformed_its_bboxes_in_z_ranges`
fn bounds(mesh: &Mesh, m: &[[f32; 4]; 3], z: Option<[f64; 2]>) -> Option<Box3> {
    let mut out: Option<Box3> = None;
    let mut add = |c: [f32; 3]| {
        let b = out.get_or_insert([c, c]);
        for k in 0..3 {
            b[0][k] = b[0][k].min(c[k]);
            b[1][k] = b[1][k].max(c[k]);
        }
    };
    for f in mesh.faces {
        let c = f.map(|i| put_near(m, mesh.corners[i as usize]));
        let Some([from, to]) = z else {
            c.into_iter().for_each(&mut add);
            continue;
        };
        for e in 0..3 {
            let (mut a, mut b) = (c[(e + 2) % 3], c[e]);
            if a[2] > b[2] {
                (a, b) = (b, a);
            }
            let (low, high) = (a[2] as f64, b[2] as f64);
            // On the edge at some height
            let at = |z: f64| {
                let t = ((z - low) / (b[2] - a[2]) as f64) as f32;
                [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, z as f32]
            };
            if high <= from || low >= to {
            } else if low < from {
                add(at(from));
                add(b);
            } else if high > to {
                add(at(to));
                add(a);
            } else {
                add(a);
                add(b);
            }
        }
    }
    out
}
/// `BoundingBox::intersects`
fn meet(a: &Box3, b: &Box3) -> bool {
    (0..3).all(|k| a[0][k] <= b[1][k] && b[0][k] <= a[1][k])
}
/// `find_modifier_volume_extents`: how far a part reaches within those that it changes
fn within(volumes: &[Volume], kinds: &[Kind], i: usize) -> Box3 {
    let v = &volumes[i];
    let mut out = v.bounds;
    if kinds[v.body] != Kind::Part {
        let mut parent = v.parent;
        loop {
            let p = &volumes[parent];
            for k in 0..3 {
                out[0][k] = out[0][k].max(p.bounds[0][k]);
                out[1][k] = out[1][k].min(p.bounds[1][k]);
            }
            if kinds[p.body] == Kind::Part {
                break;
            }
            parent = p.parent;
        }
    }
    out
}

/// Where a thing is, without how far it is moved along the bed. The original means to make it larger by as much as filament
/// shrinks, but does not know yet which filaments there are.
fn place(item: &Item) -> Place {
    let mut p = item.place;
    p[0][3] = 0.0;
    p[1][3] = 0.0;
    after(&HERE, &p)
}
/// What all of it is printed with
struct Common<'a> {
    fixed: &'a Arc<Fixed>,
    object: Settings,
    region: Settings,
    filaments: Vec<Mixed>,
}
impl Common<'_> {
    /// `generate_print_object_regions`
    fn regions(&self, item: &Item, set: &OfObject, colors: &[usize]) -> (Vec<Range>, Vec<(Settings, Option<usize>)>) {
        let nozzles = self.fixed.nozzle_diameter.0.len();
        let mut regions = Regions { nozzles, filaments: &self.filaments, all: vec![] };
        let kinds: Vec<Kind> = item.parts.iter().map(|p| p.kind).collect();
        let more = if item.is_painted(COLORS) { 0.0 } else { (set.xy_size_compensation as f32).max(0.0) };
        let place = place(item);
        let ranges = ranges(&item.ranges);
        let many = ranges.len() > 1;
        let mut out: Vec<Range> = vec![];
        let mut owns = vec![];
        for (z, own) in ranges {
            out.push(Range { z, bodies: vec![], volumes: vec![], painted: vec![], rough: vec![] });
            owns.push(own);
        }
        // How far each part reaches in each of the ranges
        let mut reaches: Vec<Vec<Option<Box3>>> = vec![];
        for (i, p) in item.parts.iter().enumerate() {
            let mut m = after(&place, &p.place);
            m[0][3] = 0.0;
            m[1][3] = 0.0;
            let m = near(&m);
            let mut all = vec![];
            for r in &mut out {
                let z = many.then(|| [r.z[0] - EPSILON, r.z[1] + EPSILON]);
                let there = p.is_body() || p.kind == Kind::Negative;
                let mut b = if there { bounds(&p.shape.mesh(), &m, z) } else { None };
                if let Some([low, high]) = &mut b {
                    for (k, by) in [more, more, EPSILON as f32].into_iter().enumerate() {
                        low[k] -= by;
                        high[k] += by;
                    }
                    r.bodies.push(i);
                }
                all.push(b);
            }
            reaches.push(all);
        }
        for (i, p) in item.parts.iter().enumerate() {
            for ((r, own), bounds) in out.iter_mut().zip(&owns).zip(&reaches[i]) {
                let Some(bounds) = *bounds else { continue };
                match p.kind {
                    Kind::Part => {
                        let one = regions.made(&self.region, item, *own, p);
                        let region = Some(regions.number(one));
                        r.volumes.push(Volume { body: i, parent: 0, region, bounds });
                    }
                    Kind::Negative => r.volumes.push(Volume { body: i, parent: 0, region: None, bounds }),
                    _ => {
                        let mut added = false;
                        let mut part = None;
                        for parent in (0..r.volumes.len()).rev() {
                            let v = &r.volumes[parent];
                            let Some(region) = v.region.filter(|_| meet(&within(&r.volumes, &kinds, parent), &bounds))
                            else {
                                continue;
                            };
                            let ground = regions.all[region].0.clone();
                            let one = regions.made(&ground, item, None, p);
                            if one.0 != ground {
                                added = true;
                                let region = Some(regions.number(one));
                                r.volumes.push(Volume { body: i, parent, region, bounds });
                            } else if part.is_none() && kinds[v.body] == Kind::Part {
                                part = Some((parent, region));
                            }
                        }
                        if let Some((parent, region)) = part.filter(|_| !added) {
                            r.volumes.push(Volume { body: i, parent, region: Some(region), bounds });
                        }
                    }
                }
            }
        }
        // Parts of a mixed filament
        for r in &mut out {
            for parent in 0..r.volumes.len() {
                let Some(region) = r.volumes[parent].region else { continue };
                let Some(m) = regions.all[region].1.and_then(|id| self.filaments.iter().find(|m| m.id == id)) else {
                    continue;
                };
                let mut parts: Vec<usize> = m.used().collect();
                parts.sort_unstable();
                parts.dedup();
                for nozzle in parts {
                    r.painted.push(Painted { nozzle, parent, region: regions.colored(region, nozzle) });
                }
            }
        }
        for r in &mut out {
            for &nozzle in colors {
                for parent in 0..r.volumes.len() {
                    if let Some(region) = r.volumes[parent].region {
                        r.painted.push(Painted { nozzle, parent, region: regions.colored(region, nozzle) });
                    }
                }
            }
            let Range { volumes, painted, .. } = r;
            let key = |p: &Painted| (volumes[p.parent].region, p.nozzle);
            sort(painted, |a, b| key(a) < key(b));
        }
        if item.is_painted(ROUGH) {
            for r in &mut out {
                let inner = r.volumes.iter().filter_map(|v| v.region).chain(r.painted.iter().map(|p| p.region));
                r.rough = inner.collect::<Vec<_>>().into_iter().map(|region| (region, regions.rough(region))).collect();
                sort(&mut r.rough, |a, b| a.0 < b.0);
            }
        }
        (out, regions.all)
    }
    /// An object without its layers, what its regions are made with, and where its middle is
    fn source<'a>(&self, item: &'a Item, paint: &'a Facets) -> (Source<'a>, Pt) {
        let nozzles = self.fixed.nozzle_diameter.0.len();
        let mut own = item.own.clone();
        own.normal();
        let mut object = self.object.clone();
        object.apply_known(&own);
        for key in ["support_material_extruder", "support_material_interface_extruder"] {
            if object.int(key) > nozzles as i32 {
                set_int(&mut object, key, 1);
            }
        }
        let set = OfObject::new(&Table::of(&object));
        let place = place(item);
        let mut colors = vec![];
        if nozzles > 1 && item.is_painted(COLORS) {
            let mut used = [false; 256];
            for p in &item.parts {
                p.paint[COLORS].used().iter().zip(&mut used).for_each(|(u, all)| *all |= u);
            }
            let regions = Regions { nozzles, filaments: &self.filaments, all: vec![] };
            colors = regions.plain((1..256).filter(|c| used[*c]));
        }
        let (ranges, regions) = self.regions(item, &set, &colors);

        // Without how far it is moved at all, as the original has it
        let mut still = item.place;
        (0..3).for_each(|k| still[k][3] = 0.0);
        let [low, high] =
            reach(item.printed(&still).flat_map(|(p, m)| p.shape.corners.iter().map(move |c| put(&m, *c))));
        let middle = |k: usize| whole32(scale((low[k] + high[k]) / 2.0));
        let middle = Pt::new(middle(0), middle(1));
        let half = |k: usize| whole32((high[k] - low[k]) * (1.0 / 0.000001)) / 2;
        let mut whole = place;
        whole[0][3] += -(middle.x as f64 * 0.000001);
        whole[1][3] += -(middle.y as f64 * 0.000001);

        let body = |(rank, p): (usize, &'a Part)| Body {
            kind: p.kind,
            rank,
            place: after(&whole, &p.place),
            own: p.place,
            mesh: p.shape.mesh(),
        };
        let colored = |all: &'a [Colored]| -> Vec<painted::Body<'a>> {
            let one = |(p, c): (&Part, &'a Colored)| painted::Body {
                place: after(&whole, &p.place),
                mesh: c.all.mesh(),
                faces: c.each.iter().map(Own::mesh).collect(),
            };
            item.parts.iter().zip(all).map(one).collect()
        };
        let held = |(k, faces): &'a (usize, [Own; 2])| painted::Body {
            place: after(&whole, &item.parts[*k].place),
            mesh: Mesh { corners: &[], faces: &[], colors: &[] },
            faces: faces.iter().map(Own::mesh).collect(),
        };
        let out = Source {
            fixed: self.fixed.clone(),
            brim: set.brim_type != 0 && set.brim_width > 0.0 && set.raft_layers == 0,
            set,
            regions: regions.iter().map(|r| OfRegion::new(&Table::of(&r.0))).collect(),
            mixed: regions.iter().map(|r| r.1).collect(),
            filaments: self.filaments.clone(),
            place: whole,
            bodies: item.parts.iter().enumerate().map(body).collect(),
            colors: colored(&paint.colors),
            fuzzy: colored(&paint.rough),
            held: paint.held.iter().map(held).collect(),
            ranges,
            heights: Heights::default(),
            layers: vec![],
            half: Pt::new(half(0), half(1)),
            nozzles: vec![],
            name: item.name.clone(),
        };
        (out, middle)
    }
}
/// `Print::object_extruders` and those for supports, from 0, and `Print::extruders`
pub fn used(sources: &[Source], fixed: &Fixed, tower: &OfTower) -> Vec<usize> {
    let count = fixed.nozzle_diameter.0.len();
    let brim = sources.iter().any(|s| s.brim);
    let mut objects: Vec<usize> =
        sources.iter().flat_map(|s| (0..s.regions.len()).flat_map(move |r| s.nozzles_of(r, brim))).collect();
    objects.sort_unstable();
    objects.dedup();
    let mut out = objects.clone();
    for s in sources.iter().filter(|s| s.set.has_support() || s.set.raft_layers > 0) {
        for n in [s.set.support_material_extruder, s.set.support_material_interface_extruder] {
            if n > 0 {
                out.push(Some(n as usize - 1).filter(|n| *n < count).unwrap_or(0));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    let has_tower = !fixed.spiral_vase && fixed.wipe_tower && count > 1;
    if has_tower && tower.wipe_tower_extruder != 0 && out.len() > 1 {
        out.push(tower.wipe_tower_extruder as usize - 1);
        out.sort_unstable();
        out.dedup();
    }
    out
}

impl<'a> Job<'a> {
    /// `all`: a full set of settings, see `Settings::finish`
    pub fn new(model: &'a Model, paints: &'a Paints, all: &Settings) -> Job<'a> {
        // What a filament says about how it is drawn back goes before what the printer says.
        let mut print = full().clone();
        for (key, v) in &mut print.0 {
            let of_print = crate::options::def(key).is_some_and(|d| d.of == Of::Print);
            let Some(now) = all.get(key).filter(|_| of_print) else { continue };
            // -0 is the same as 0, which then stays.
            if v != now {
                v.clone_from(now);
            }
            if retract_keys().contains(key) {
                if let Some(own) = all.get(&format!("filament_{key}")).filter(|o| !o.all_nil()) {
                    v.override_with(own);
                }
            }
        }
        let t = Table::of(&print);
        let fixed = Arc::new(Fixed::new(&t));
        let tower = OfTower::new(&t);
        let nozzles = fixed.nozzle_diameter.0.len();
        let region = all.some(Of::Region);
        let usual = OfRegion::new(&Table::of(&region));
        let common = Common {
            fixed: &fixed,
            object: all.some(Of::Object),
            region,
            filaments: usable(&model.filaments, nozzles).cloned().collect(),
        };
        let made = par::map(model.things.len(), |i| common.source(&model.things[i], &paints.0[i]));
        let (mut sources, middles): (Vec<_>, Vec<_>) = made.into_iter().unzip();
        let brim = sources.iter().any(|s| s.brim);
        let shrink = shrink(all, &used(&sources, &fixed, &tower));
        for (s, item) in sources.iter_mut().zip(&model.things) {
            s.nozzles = (0..s.regions.len()).flat_map(|r| s.nozzles_of(r, brim)).collect();
            s.nozzles.sort_unstable();
            s.nozzles.dedup();
            let steps: Vec<_> = item.ranges.iter().map(|(z, own)| (*z, own.num("layer_height"))).collect();
            s.heights = Heights::new(&fixed, &s.set, item.top(), &s.nozzles, shrink);
            s.layers = s.heights.layers(&s.heights.profile(&item.profile, &steps));
        }
        let mut count = 0;
        let mut things = vec![];
        for (i, (s, middle)) in sources.iter().zip(middles).enumerate() {
            let item = &model.things[i];
            let place = |p: &Part| after(&item.place, &p.place);
            let named = fixed.gcode_label_objects != 0;
            let at = |k: usize| whole32(scale(item.place[k][3]));
            let copy = Instance {
                at: Pt::new(at(0).wrapping_add(middle.x), at(1).wrapping_add(middle.y)),
                object: i,
                copy: 0,
                places: item.parts.iter().filter(|_| named).map(place).collect(),
            };
            let seams = paints.0[i]
                .seams
                .iter()
                .map(|(k, own)| (after(&s.place, &item.parts[*k].place), std::array::from_fn(|c| own[c].mesh())));
            things.push(Thing {
                regions: (count..count + s.regions.len()).collect(),
                copies: vec![copy],
                seams: seams.collect(),
            });
            count += s.regions.len();
        }
        Job {
            tower,
            object: OfObject::new(&t),
            region: OfRegion::new(&t),
            usual,
            regions: sources.iter().flat_map(|s| s.regions.iter().cloned()).collect(),
            at: model.tower,
            turn: model.turn,
            mode: model.mode,
            codes: model.codes.clone(),
            foot: if all.int("raft_layers") > 0 { 0.0 } else { all.num("elefant_foot_compensation") },
            staggered: all.yes("staggered_inner_seams"),
            sources,
            things,
            fixed,
        }
    }
}
/// `Print::shrinkage_compensation`: how much higher it has to be. Nothing if filaments differ in it
fn shrink(all: &Settings, used: &[usize]) -> f64 {
    let of = |key: &str| {
        let l = all.nums(key);
        let at = |n: &usize| l.get(*n).or(l.first()).copied().unwrap_or(0.0);
        let first = used.first().map(at)?;
        used.iter().all(|n| at(n) == first).then_some(first)
    };
    match of("filament_shrinkage_compensation_xy").and(of("filament_shrinkage_compensation_z")) {
        Some(v) => 100.0 / (100.0 - v.clamp(-99.0, 99.0)),
        None => 1.0,
    }
}

/// Settings and a model from C++, to compare
pub fn unpack(model: &mut Stream, meshes: &[Mesh]) -> (Settings, Model) {
    let place = |s: &mut Stream| -> Place { std::array::from_fn(|_| std::array::from_fn(|_| s.f64())) };
    let all = Settings::unpack(model);
    let things = model.list(|s| Item {
        name: s.text(),
        file: s.text(),
        place: place(s),
        own: Settings::unpack(s),
        parts: s.list(|s| {
            let kind = [Kind::Part, Kind::Negative, Kind::Modifier, Kind::Blocker, Kind::Enforcer][s.size()];
            let (name, place, mesh) = (s.text(), place(s), meshes[s.size()]);
            let (corners, faces) = (mesh.corners.to_vec(), mesh.faces.to_vec());
            let shape = Shape { corners, faces, ..Shape::default() };
            let own = Settings::unpack(s);
            let paint = std::array::from_fn(|_| Paint::read(s.list(|s| (s.size(), s.text())).into_iter()));
            Part { name, kind, shape: Arc::new(shape), place, own, paint }
        }),
        ranges: s.list(|s| ([s.f64(), s.f64()], Settings::unpack(s))),
        profile: s.list(Stream::f64),
    });
    let model = Model {
        things,
        filaments: model.list(Mixed::read),
        tower: [model.f64(), model.f64()],
        turn: model.f64(),
        mode: model.i32(),
        codes: model.list(|s| Code { z: s.f64(), kind: s.i32(), nozzle: s.i32(), color: s.text(), text: s.text() }),
    };
    (all, model)
}
/// What differs between a job made here and what C++ made of the same model
pub fn compare(model: &mut Stream, theirs: &mut Stream, meshes: &[Mesh]) -> Option<String> {
    let said = (model.text(), model.list(Stream::text));
    let (all, model) = unpack(model, meshes);
    let theirs = format!("{:#?}", Job::read(theirs, meshes));
    let paints = Paints::new(&model, all.nums("nozzle_diameter").len());
    let ours = Job::new(&model, &paints, &all);
    let now = match check(&ours, &model, &all) {
        Ok(odd) => (String::new(), odd),
        Err(why) => (why, said.1.clone()),
    };
    if said != now {
        return Some(format!("{said:?} and not {now:?}"));
    }
    if let Some(name) = too_large(&model, &all) {
        return Some(format!("{name} is too large"));
    }
    let ours = format!("{ours:#?}");
    if ours == theirs {
        return None;
    }
    let mut out = String::new();
    let (a, b): (Vec<&str>, Vec<&str>) = (ours.lines().collect(), theirs.lines().collect());
    for (i, (x, y)) in a.iter().zip(&b).enumerate().filter(|(_, (x, y))| x != y).take(12) {
        // What it is in
        let deep = |s: &str| s.len() - s.trim_start().len();
        let mut names = vec![];
        let mut now = deep(x);
        for l in a[..i].iter().rev() {
            if deep(l) < now {
                now = deep(l);
                names.push(l.trim().trim_end_matches([' ', '{', '[', '(']).to_string());
            }
        }
        names.reverse();
        out += &format!("{}: {} and not {}\n", names.join(" "), x.trim(), y.trim());
    }
    Some(format!("{out}{} and {} lines", a.len(), b.len()))
}
