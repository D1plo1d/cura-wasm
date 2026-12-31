//! An object, from its bodies to the slices of each region of each layer: PrusaSlicer's `PrintObject` and `PrintObjectSlice`

use std::sync::Arc;

use boostvoronoi::utils::sort::sort;

use crate::beams;
use crate::clipper::Pt;
use crate::config::{Fixed, OfObject, OfRegion, Table};
use crate::cubes::Cubes;
use crate::elephant;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::hang::Curl;
use crate::heights::Heights;
use crate::inside::{Surfaces, PLAIN};
use crate::lightning::Trees;
use crate::memo::{self, Maker};
use crate::mixed::Mixed;
use crate::ops::Islands;
use crate::order;
use crate::painted;
use crate::par;
use crate::plastic::{Flow, Path, Plastic, TooThin};
use crate::print;
use crate::rows::scale;
use crate::slices::{self, Mesh, Mode, Place};
use crate::stream::Stream;
use crate::support_lines::Printed;
use crate::surfaces::{kind, with};
use crate::walls::Shape;

const EPSILON: f64 = 0.0001;

/// Why something cannot be printed
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    Flow(TooThin),
    Say(String),
}
impl From<TooThin> for Trouble {
    fn from(t: TooThin) -> Trouble {
        Trouble::Flow(t)
    }
}

impl Trouble {
    pub fn text(&self) -> String {
        let flow = |what: &str| format!("Flow::{what}. Did you set some extrusion width too small?");
        match self {
            Trouble::Say(t) => t.clone(),
            Trouble::Flow(TooThin::Spacing) => flow("spacing() produced negative spacing"),
            Trouble::Flow(TooThin::Flow) => flow("mm3_per_mm() produced negative flow"),
        }
    }
}

/// `ModelVolumeType`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Part,
    Negative,
    /// Changes the settings within it
    Modifier,
    Blocker,
    Enforcer,
}
/// `ModelVolume`
#[derive(Debug)]
pub struct Body<'a> {
    pub kind: Kind,
    /// Its place among all if they are put in the order of their numbers
    pub rank: usize,
    /// Where it is in the object, and where that is in the model
    pub place: Place,
    pub own: Place,
    pub mesh: Mesh<'a>,
}
/// Low and high corner
pub type Box3 = [[f32; 3]; 2];
/// `PrintObjectRegions::VolumeRegion`
#[derive(Debug)]
pub struct Volume {
    pub body: usize,
    /// Which of the same list it lies in, for those that change settings
    pub parent: usize,
    /// None: nothing of it is printed.
    pub region: Option<usize>,
    pub bounds: Box3,
}
/// `PaintedRegion`: what is painted within another one, by nozzle
#[derive(Clone, Copy, Debug)]
pub struct Painted {
    /// From 1
    pub nozzle: usize,
    pub parent: usize,
    pub region: usize,
}
/// `LayerRangeRegions`
#[derive(Debug)]
pub struct Range {
    pub z: [f64; 2],
    /// Which bodies there are
    pub bodies: Vec<usize>,
    pub volumes: Vec<Volume>,
    pub painted: Vec<Painted>,
    /// Parts with rough skin: the region they are within, and their own
    pub rough: Vec<(usize, usize)>,
}
/// What an object is made from
#[derive(Debug)]
pub struct Source<'a> {
    pub fixed: Arc<Fixed>,
    pub set: OfObject,
    pub regions: Vec<OfRegion>,
    /// Which mixed filament a region is printed with
    pub mixed: Vec<Option<usize>>,
    pub filaments: Vec<Mixed>,
    /// Where the object is, with its middle at zero
    pub place: Place,
    pub bodies: Vec<Body<'a>>,
    /// How they are painted with filaments, and where their skin is rough. Without any none
    pub colors: Vec<painted::Body<'a>>,
    pub fuzzy: Vec<painted::Body<'a>>,
    /// The faces that are to have supports, and those that are to have none
    pub held: Vec<painted::Body<'a>>,
    pub ranges: Vec<Range>,
    pub heights: Heights,
    pub layers: Vec<[f64; 2]>,
    /// From the middle to the outside
    pub half: Pt,
    /// Those that print it, from 0
    pub nozzles: Vec<usize>,
    pub name: String,
    pub brim: bool,
}

/// `PrintRegion::flow`'s `FlowRole`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum For {
    Outer,
    Inner,
    Sparse,
    Solid,
    Top,
}
/// `LayerRegion`
#[derive(Default, Clone)]
pub struct Part {
    /// What it was sliced to
    pub raw: Islands,
    pub slices: Surfaces,
    /// Areas that walls leave to infill, and those that belong to several regions
    pub inside: Islands,
    pub shared: Islands,
    pub fill: Surfaces,
    pub walls: Vec<Plastic>,
    pub gaps: Vec<Plastic>,
    pub fills: Vec<Plastic>,
    /// The walls once more, where it matters in pieces that each hang over by as much
    pub hung: Vec<print::Part>,
}
/// Some of a list
pub type Span = std::ops::Range<usize>;
/// `LayerIsland`
#[derive(Clone, Debug, PartialEq)]
pub struct Island {
    pub outline: Islands,
    pub region: usize,
    pub walls: Span,
    pub gaps: Span,
    pub fills: Vec<(usize, Span)>,
    /// Its areas for infill, and whose they are: None for those that belong to several regions
    pub areas: Span,
    pub whose: Option<usize>,
}
#[derive(Default, Clone)]
pub struct Layer {
    pub id: usize,
    pub slice_z: f64,
    pub z: f64,
    pub height: f64,
    pub shape: Islands,
    pub bounds: Vec<Bounds>,
    /// In which order to print its islands
    pub order: Vec<usize>,
    pub parts: Vec<Part>,
    /// In each of its islands, which of the areas with walls are there
    pub islands: Vec<Vec<Island>>,
    /// Edges that curl up
    pub curls: Vec<Curl>,
}
impl Layer {
    pub fn bottom(&self) -> f64 {
        self.z - self.height
    }
    fn is_empty(&self) -> bool {
        self.parts.iter().all(|p| p.slices.kinds.is_empty())
    }
}
pub struct Object<'a> {
    pub source: Source<'a>,
    pub layers: Vec<Layer>,
    /// For adaptive infill, and for infill that only holds up what is above
    pub cubes: [Option<Cubes>; 2],
    /// For lightning infill
    pub trees: Option<Arc<Trees>>,
    pub supports: Vec<Printed>,
    pub support_curls: Vec<Vec<Curl>>,
}

fn plain(s: Islands) -> Surfaces {
    let mut out = Surfaces::default();
    out.add(&s, kind::INTERNAL, PLAIN);
    out
}
fn nm(v: f64) -> f32 {
    scale(v) as f32
}
fn overlap(a: &Box3, b: &Box3) -> bool {
    !(a[1][0] < b[0][0] || a[0][0] > b[1][0] || a[1][1] < b[0][1] || a[0][1] > b[1][1])
}
/// Islands and whether several were put together
#[derive(Default)]
struct Heap(Islands, bool);
impl Heap {
    fn add(&mut self, o: &Islands) {
        self.1 |= !self.0.is_empty();
        self.0.append(o);
    }
}

fn nozzle_of(r: &OfRegion, what: For) -> i32 {
    match what {
        For::Outer | For::Inner => r.perimeter_extruder,
        For::Sparse => r.infill_extruder,
        For::Solid | For::Top => r.solid_infill_extruder,
    }
}
impl Source<'_> {
    pub fn read<'a>(s: &mut Stream, meshes: &[Mesh<'a>]) -> Source<'a> {
        let fixed = Arc::new(Fixed::new(&Table::read(s)));
        let set = OfObject::new(&Table::read(s));
        let (regions, mixed) =
            s.list(|s| (OfRegion::new(&Table::read(s)), s.flag().then(|| s.size()))).into_iter().unzip();
        let filaments = s.list(Mixed::read);
        let mut mesh = |s: &mut Stream| meshes[s.size()];
        let place = |s: &mut Stream| -> Place { std::array::from_fn(|_| std::array::from_fn(|_| s.f64())) };
        let whole = place(s);
        let bodies = s.list(|s| {
            let kind = [Kind::Part, Kind::Negative, Kind::Modifier, Kind::Blocker, Kind::Enforcer][s.size()];
            Body { kind, rank: s.size(), place: place(s), own: place(s), mesh: mesh(s) }
        });
        let mut paint =
            |s: &mut Stream| s.list(|s| painted::Body { place: place(s), mesh: mesh(s), faces: s.list(&mut mesh) });
        let (colors, fuzzy, held) = (paint(s), paint(s), paint(s));
        let ranges = s.list(|s| Range {
            z: [s.f64(), s.f64()],
            bodies: s.list(Stream::size),
            volumes: s.list(|s| Volume {
                body: s.size(),
                parent: s.size(),
                region: s.flag().then(|| s.size()),
                bounds: std::array::from_fn(|_| std::array::from_fn(|_| s.f32())),
            }),
            painted: s.list(|s| Painted { nozzle: s.size(), parent: s.size(), region: s.size() }),
            rough: s.list(|s| (s.size(), s.size())),
        });
        let nozzles = s.list(Stream::size);
        let (height, shrink) = (s.f64(), s.f64());
        let given = s.list(Stream::f64);
        let steps = s.list(|s| ([s.f64(), s.f64()], s.f64()));
        let heights = Heights::new(&fixed, &set, height, &nozzles, shrink);
        let layers = heights.layers(&heights.profile(&given, &steps));
        let (half, name, brim) = (s.point(), s.text(), s.flag());
        Source {
            fixed,
            set,
            regions,
            mixed,
            filaments,
            place: whole,
            bodies,
            colors,
            fuzzy,
            held,
            nozzles,
            ranges,
            heights,
            layers,
            half,
            name,
            brim,
        }
    }
    /// `PrintRegion::extruder`, from 1
    pub fn nozzle(&self, region: usize, what: For) -> i32 {
        nozzle_of(&self.regions[region], what)
    }
    /// `collect_object_printing_extruders`: which nozzles print a region, from 0
    pub fn nozzles_of(&self, region: usize, brim: bool) -> Vec<usize> {
        let r = &self.regions[region];
        let count = self.fixed.nozzle_diameter.0.len();
        let mut out = vec![];
        for (yes, n) in [
            (r.perimeters > 0 || brim, r.perimeter_extruder),
            (r.fill_density > 0.0, r.infill_extruder),
            (r.top_solid_layers > 0 || r.bottom_solid_layers > 0, r.solid_infill_extruder),
        ] {
            let n = n.max(0) as usize;
            match self.filaments.iter().find(|m| m.id == n && n > count) {
                _ if !yes => {}
                Some(m) => out.extend(m.used().map(|n| n - 1)),
                None => out.push(Some(n.saturating_sub(1)).filter(|n| *n < count).unwrap_or(0)),
            }
        }
        out
    }
    pub fn flow(&self, region: usize, what: For, height: f64, first: bool) -> Result<Flow, TooThin> {
        self.flow_of(&self.regions[region], what, height, first)
    }
    /// `PrintRegion::flow`
    pub fn flow_of(&self, r: &OfRegion, what: For, height: f64, first: bool) -> Result<Flow, TooThin> {
        let f = &self.fixed;
        let mut width = match what {
            _ if first && f.first_layer_extrusion_width.value > 0.0 => f.first_layer_extrusion_width,
            For::Outer => r.external_perimeter_extrusion_width,
            For::Inner => r.perimeter_extrusion_width,
            For::Sparse => r.infill_extrusion_width,
            For::Solid => r.solid_infill_extrusion_width,
            For::Top => r.top_infill_extrusion_width,
        };
        if width.value == 0.0 {
            width = self.set.extrusion_width;
        }
        let nozzle = *f.nozzle_diameter.at((nozzle_of(r, what) as usize).wrapping_sub(1)) as f32;
        let height = height as f32;
        let wide = if !width.percent && width.value == 0.0 {
            if what == For::Top {
                nozzle
            } else {
                1.125 * nozzle
            }
        } else {
            width.of(height as f64) as f32
        };
        Flow::new(wide, height, nozzle)
    }
    fn painted_by_nozzle(&self) -> bool {
        self.fixed.nozzle_diameter.0.len() > 1 && !self.colors.is_empty()
    }
    /// `slice_volume`: the slices of one body
    pub fn slice(&self, b: &Body, zs: &[f32], s: &slices::Settings) -> Arc<Vec<slices::Layer>> {
        if zs.is_empty() || b.mesh.faces.is_empty() {
            return Arc::default();
        }
        let key = || {
            let mut k = Maker::new(23);
            k.word(b.mesh.corners.len() as u64);
            b.mesh.corners.iter().flatten().for_each(|v| k.float(*v));
            b.mesh.faces.iter().for_each(|f| {
                k.word((f[0] as u32 as u64) << 32 | f[1] as u32 as u64);
                k.word(f[2] as u32 as u64);
            });
            k.word(zs.len() as u64);
            zs.iter().for_each(|z| k.float(*z));
            s.place.iter().flatten().for_each(|v| k.word(v.to_bits()));
            [s.mode as u64, s.mode_below as u64, s.below as u64, s.resolution.to_bits()]
                .iter()
                .for_each(|v| k.word(*v));
            [s.closing, s.extra].iter().for_each(|v| k.float(*v));
            k.done()
        };
        let size = |all: &Vec<slices::Layer>| all.iter().map(|l| memo::size_of_shape(&l.islands.shape) + 64).sum();
        memo::known(key, size, || slices::islands_of(&b.mesh, zs, s))
    }
    /// `slice_volumes_inner`: the slices of each body, at all heights where they matter
    fn slice_all(&self, zs: &[f32]) -> Vec<Vec<Islands>> {
        let f = &self.fixed;
        let mode = [Mode::Regular, Mode::EvenOdd, Mode::Positive][self.set.slicing_mode as usize];
        let bigger = self.set.xy_size_compensation as f32;
        let extra = if self.painted_by_nozzle() || bigger <= 0.0 { 0.0 } else { bigger };
        let mut out: Vec<Vec<Islands>> = self.bodies.iter().map(|_| vec![Islands::default(); zs.len()]).collect();
        for (i, b) in self.bodies.iter().enumerate() {
            if matches!(b.kind, Kind::Blocker | Kind::Enforcer) {
                continue;
            }
            let mut how = slices::Settings {
                place: b.place,
                mode,
                mode_below: mode,
                below: 0,
                closing: self.set.slice_closing_radius as f32,
                extra: if b.kind == Kind::Negative { 0.0 } else { extra },
                resolution: f.resolution,
            };
            let here: Vec<&Range> = self.ranges.iter().filter(|r| r.bodies.contains(&i)).collect();
            // At which heights
            let mut at: Vec<usize> = vec![];
            if let [one] = &self.ranges[..] {
                if here.is_empty() {
                    continue;
                }
                if b.kind == Kind::Part && f.spiral_vase {
                    let region = one.volumes.iter().find(|v| v.body == i).and_then(|v| v.region);
                    let Some(r) = region.map(|r| &self.regions[r]) else { continue };
                    how.mode = Mode::PositiveLargest;
                    how.below = r.bottom_solid_layers as usize;
                    while how.below < zs.len() && (zs[how.below] as f64) < r.bottom_solid_min_thickness - EPSILON {
                        how.below += 1;
                    }
                }
                at.extend(0..zs.len());
            } else {
                let mut k = 0;
                for r in here {
                    while k < zs.len() && (zs[k] as f64) < r.z[0] {
                        k += 1;
                    }
                    while k < zs.len() && (zs[k] as f64) < r.z[1] {
                        at.push(k);
                        k += 1;
                    }
                }
            }
            let some: Vec<f32> = at.iter().map(|k| zs[*k]).collect();
            for (k, l) in at.iter().zip(self.slice(b, &some, &how).iter()) {
                out[i][*k] = l.islands.clone();
            }
        }
        out
    }
    /// `slices_to_regions`: what of each region there is in each layer
    fn regions_of(&self, zs: &[f32], mut bodies: Vec<Vec<Islands>>) -> Vec<Vec<Islands>> {
        let mut out = vec![vec![Islands::default(); self.regions.len()]; zs.len()];
        let mut mixed = vec![];
        let mut k = 0;
        for (r, range) in self.ranges.iter().enumerate() {
            while k < zs.len() && (zs[k] as f64) < range.z[0] {
                k += 1;
            }
            if range.volumes.is_empty() || range.volumes.len() == 1 && self.kind(&range.volumes[0]) != Kind::Part {
                continue;
            }
            while k < zs.len() && (zs[k] as f64) < range.z[1] {
                let z = zs[k];
                let has = |v: &Volume| v.bounds[0][2] <= z && v.bounds[1][2] >= z;
                let mut first = None;
                let mut meet = false;
                for (i, v) in range.volumes.iter().enumerate().filter(|_| range.volumes.len() > 1) {
                    if has(v) {
                        match first {
                            None if self.kind(v) == Kind::Part => first = Some(i),
                            None => {}
                            Some(f) => {
                                meet |= range.volumes[f..i].iter().any(|o| has(o) && overlap(&v.bounds, &o.bounds))
                            }
                        }
                    }
                }
                if range.volumes.len() == 1 {
                    first = Some(0);
                }
                if meet {
                    mixed.push((r, k));
                } else if let Some(v) = first.map(|i| &range.volumes[i]) {
                    if let Some(region) = v.region {
                        out[k][region] = std::mem::take(&mut bodies[v.body][k]);
                    }
                }
                k += 1;
            }
        }
        let made = par::map(mixed.len(), |i| {
            let (r, k) = mixed[i];
            self.apart(&self.ranges[r], &bodies, k)
        });
        for ((_, k), all) in mixed.into_iter().zip(made) {
            for (region, s) in all {
                out[k][region] = s;
            }
        }
        out
    }
    fn kind(&self, v: &Volume) -> Kind {
        self.bodies[v.body].kind
    }
    /// Which region gets what where bodies meet in layer `k`
    fn apart(&self, range: &Range, bodies: &[Vec<Islands>], k: usize) -> Vec<(usize, Islands)> {
        let all = &range.volumes;
        // Only the first one of a body has its slices.
        let mut own: Vec<(Option<usize>, Islands)> = (0..all.len())
            .map(|i| {
                let again = all[..i].iter().any(|v| v.body == all[i].body);
                (all[i].region, if again { Islands::default() } else { bodies[all[i].body][k].clone() })
            })
            .collect();
        for (i, v) in all.iter().enumerate() {
            if own[i].1.is_empty() {
                continue;
            }
            if self.kind(v) == Kind::Modifier {
                let source = std::mem::take(&mut own[i].1);
                let parent = std::mem::take(&mut own[v.parent].1);
                if !parent.is_empty() {
                    own[i].1 = with(|t| t.common_ex(&parent.shape, &source.shape));
                    own[v.parent].1 = with(|t| t.diff_ex(&parent.shape, &source.shape));
                }
                if all.get(i + 1).is_some_and(|n| n.body == v.body) {
                    own[i + 1].1 = source;
                }
            } else {
                for j in 0..i {
                    let o = &all[j];
                    if !own[j].1.is_empty() && self.kind(o) != Kind::Negative && overlap(&v.bounds, &o.bounds) {
                        own[j].1 = with(|t| t.diff_ex(&own[j].1.shape, &own[i].1.shape));
                    }
                }
            }
        }
        let gone = |s: &(Option<usize>, Islands)| s.0.is_none() || s.1.is_empty();
        let mut order: Vec<_> = own.iter().map(|s| s.0.filter(|_| !gone(s))).enumerate().collect();
        sort(&mut order, |a, b| a.1.is_some() && (b.1.is_none() || a.1 < b.1));
        let mut out: Vec<(usize, Heap)> = vec![];
        for (i, region) in order {
            let Some(region) = region else { break };
            let s = std::mem::take(&mut own[i].1);
            match out.last_mut() {
                Some((r, heap)) if *r == region => heap.add(&s),
                _ => out.push((region, Heap(s, false))),
            }
        }
        let close = |Heap(s, many)| if many { with(|t| t.offset2_ex(&s, nm(EPSILON), -nm(EPSILON))) } else { s };
        out.into_iter().map(|(r, h)| (r, close(h))).collect()
    }
}

fn bounds_of(s: &Islands) -> Option<Bounds> {
    let all = s.each().map(|r| Bounds::of(s.shape.get(r.start)));
    all.reduce(Bounds::with)
}
fn touch(a: Option<Bounds>, b: Option<Bounds>) -> bool {
    a.zip(b).is_some_and(|(a, b)| a.overlap(&b))
}
/// `apply_mm_segmentation` and `apply_fuzzy_skin_segmentation`, once it is known what goes where
struct Shares(Vec<Heap>);
impl Shares {
    fn new(regions: usize) -> Shares {
        Shares((0..regions).map(|_| Heap::default()).collect())
    }
    fn add(&mut self, region: usize, s: &Islands) {
        if !s.is_empty() {
            self.0[region].add(s);
        }
    }
    /// What is left of a region, without specks
    fn rest(&mut self, region: usize, s: &Shape, specks: bool) {
        if s.ends.is_empty() {
            return;
        }
        let s = with(|t| {
            let clean = specks.then(|| {
                let one = t.union_ex(s, crate::clipper::Fill::NonZero);
                t.opening(&one.shape, nm(5.0 * EPSILON), nm(5.0 * EPSILON))
            });
            t.union_ex(clean.as_ref().unwrap_or(s), crate::clipper::Fill::NonZero)
        });
        self.add(region, &s);
    }
    fn give(self, to: &mut [Part]) {
        for (to, Heap(s, many)) in to.iter_mut().zip(self.0) {
            let by = nm(10.0 * EPSILON);
            to.slices = plain(if many { with(|t| t.offset2_ex(&s, by, -by)) } else { s });
        }
    }
}

impl<'a> Object<'a> {
    /// An object with the slices of all its layers. `joint`: see `Print::first_merging_eps`
    pub fn new(source: Source<'a>, joint: f32) -> Result<Object<'a>, Trouble> {
        let h = &source.heights;
        let layer = |(i, [low, high]): (usize, &[f64; 2])| Layer {
            id: h.rafts() + i,
            height: high - low,
            z: high + h.from,
            slice_z: 0.5 * (low + high),
            ..Layer::default()
        };
        let layers: Vec<Layer> = source.layers.iter().enumerate().map(layer).collect();
        let mut out =
            Object { source, layers, cubes: [None, None], trees: None, supports: vec![], support_curls: vec![] };
        out.cut()?;
        out.trim(joint)?;
        if out.layers.is_empty() {
            let text = "No layers were detected. You might want to repair your STL file(s) or check their size or thickness and retry.\n";
            return Err(Trouble::Say(text.into()));
        }
        Ok(out)
    }
    pub fn flow(&self, layer: usize, region: usize, what: For) -> Result<Flow, TooThin> {
        let l = &self.layers[layer];
        self.source.flow(region, what, l.height, l.id == 0)
    }
    /// `slice_volumes`, before anything is taken off
    fn cut(&mut self) -> Result<(), Trouble> {
        let s = &self.source;
        let zs: Vec<f32> = self.layers.iter().map(|l| l.slice_z as f32).collect();
        for (l, parts) in self.layers.iter_mut().zip(s.regions_of(&zs, s.slice_all(&zs))) {
            l.parts = parts.into_iter().map(|p| Part { slices: plain(p), ..Part::default() }).collect();
        }
        while self.layers.last().is_some_and(Layer::is_empty) {
            self.layers.pop();
        }
        let nozzles = s.fixed.nozzle_diameter.0.len();
        if s.painted_by_nozzle() {
            let colors = s.filaments.iter().map(|m| m.id).fold(nozzles, usize::max) + 1;
            let mut paint = self.painted(
                &self.source.colors,
                painted::Settings {
                    colors,
                    depth: s.set.mmu_segmented_region_max_width as f32,
                    interlock: s.set.mmu_segmented_region_interlocking_depth as f32,
                    beam: s.set.interlocking_beam as i32,
                    flat: 1,
                    tops: 0,
                    bottoms: 0,
                },
            )?;
            self.unmix(&mut paint, nozzles);
            self.color(&paint, nozzles);
        }
        if !self.source.fuzzy.is_empty() {
            // Only outer walls are rough, so it need not go deeper.
            let mut depth = 0.0f32;
            for r in 0..self.source.regions.len() {
                let width = self.source.flow(r, For::Outer, self.source.set.layer_height, false)?.width;
                depth = if depth < width { width } else { depth };
            }
            let how = painted::Settings { colors: 2, depth, interlock: 0.0, beam: 0, flat: 0, tops: 0, bottoms: 0 };
            let paint = self.painted(&self.source.fuzzy, how)?;
            self.roughen(&paint);
        }
        if !self.source.filaments.is_empty() {
            self.unmix_regions();
        }
        if self.source.set.interlocking_beam {
            self.beams()?;
        }
        Ok(())
    }
    /// For each layer the parts that are painted with each color but the first
    fn painted(&self, bodies: &[painted::Body], mut how: painted::Settings) -> Result<Vec<Vec<Islands>>, TooThin> {
        let regions = &self.source.regions;
        for r in regions {
            how.tops = how.tops.max(r.top_solid_layers);
            how.bottoms = how.bottoms.max(r.bottom_solid_layers);
        }
        let (mut all, mut lines, mut zs) = (vec![], vec![], vec![]);
        for (k, l) in self.layers.iter().enumerate() {
            let mut one = Islands::default();
            let mut here = vec![];
            for (i, (p, r)) in l.parts.iter().zip(regions).enumerate() {
                one.append(&p.slices.islands);
                let f = self.flow(k, i, For::Inner)?;
                here.push(painted::Region {
                    nozzle: r.perimeter_extruder,
                    top: r.top_solid_layers,
                    bottom: r.bottom_solid_layers,
                    gaps: r.fills_gaps() as i32,
                    width: f.width,
                    spacing: f.spacing,
                });
            }
            all.push(one);
            lines.push(here);
            zs.push(l.slice_z as f32);
        }
        let lines: Vec<&[painted::Region]> = lines.iter().map(|l| &l[..]).collect();
        Ok(painted::parts(&all, &lines, &zs, bodies, &how))
    }
    fn heights(&self) -> Vec<f64> {
        self.layers.iter().map(|l| l.z).collect()
    }
    /// `remap_virtual_extruders_to_physical`: what is painted with a mixed filament goes to those it is mixed from.
    fn unmix(&self, paint: &mut [Vec<Islands>], nozzles: usize) {
        let z = self.heights();
        for m in &self.source.filaments {
            let slot = m.id - 1;
            let ways = m.layers(&z, |k| paint[k].get(slot).is_some_and(|s| !s.is_empty()));
            for (all, to) in paint.iter_mut().zip(ways) {
                if slot >= nozzles && slot < all.len() && (1..=nozzles).contains(&to) {
                    let s = std::mem::take(&mut all[slot]);
                    all[to - 1].append(&s);
                }
            }
        }
    }
    fn range_at(&self, layer: usize) -> Option<&Range> {
        self.source.ranges.iter().find(|r| r.z[1] > self.layers[layer].slice_z)
    }
    fn change_layers(&mut self, f: impl Fn(&Object, usize) -> Option<Shares> + Sync) {
        let made = par::map(self.layers.len(), |k| f(self, k));
        for (l, shares) in self.layers.iter_mut().zip(made) {
            if let Some(s) = shares {
                s.give(&mut l.parts);
            }
        }
    }
    /// `apply_mm_segmentation`
    fn color(&mut self, paint: &[Vec<Islands>], nozzles: usize) {
        self.change_layers(|o, k| {
            let range = o.range_at(k)?;
            let paint = &paint[k][..nozzles];
            let bounds: Vec<Option<Bounds>> = paint.iter().map(bounds_of).collect();
            if bounds.iter().all(Option::is_none) {
                return None;
            }
            let parts = &o.layers[k].parts;
            let mut out = Shares::new(parts.len());
            let mut at = 0;
            for (r, part) in parts.iter().enumerate() {
                let own = &part.slices.islands;
                if own.is_empty() {
                    continue;
                }
                let of = |p: &Painted| range.volumes[p.parent].region == Some(r);
                let Some(first) = range.painted[at..].iter().position(of) else { continue };
                at += first;
                let here = bounds_of(own);
                let mut same = None;
                for n in (0..nozzles).filter(|n| touch(here, bounds[*n])) {
                    let Some(i) = range.painted[at..].iter().position(|p| p.nozzle > n) else { break };
                    at += i;
                    let to = range.painted[at].region;
                    if to == r {
                        same = Some(n);
                    } else {
                        out.add(to, &with(|t| t.common_ex(&own.shape, &paint[n].shape)));
                    }
                }
                let mut mine = own.shape.clone();
                for n in (0..nozzles).filter(|n| Some(*n) != same && touch(here, bounds[*n])) {
                    if !mine.ends.is_empty() {
                        mine = with(|t| t.diff(&mine, &paint[n].shape));
                    }
                }
                out.rest(r, &mine, true);
            }
            Some(out)
        });
    }
    /// `apply_fuzzy_skin_segmentation`
    fn roughen(&mut self, paint: &[Vec<Islands>]) {
        self.change_layers(|o, k| {
            let range = o.range_at(k)?;
            let rough = &paint[k][0];
            let bounds = bounds_of(rough);
            bounds?;
            let parts = &o.layers[k].parts;
            let mut out = Shares::new(parts.len());
            let mut at = 0;
            for (r, part) in parts.iter().enumerate() {
                let own = &part.slices.islands;
                if own.is_empty() {
                    continue;
                }
                let Some(i) = range.rough[at..].iter().position(|p| p.0 == r) else { continue };
                let to = range.rough[at + i].1;
                at += i + 1;
                if to != r && touch(bounds_of(own), bounds) {
                    out.add(to, &with(|t| t.common_ex(&own.shape, &rough.shape)));
                    let rest = with(|t| t.diff(&own.shape, &rough.shape));
                    out.rest(r, &rest, true);
                } else {
                    out.rest(r, &own.shape, false);
                }
            }
            Some(out)
        });
    }
    /// `remap_virtual_region_slices_to_physical`: the same for whole regions
    fn unmix_regions(&mut self) {
        // Which region goes where, by nozzle
        let mut from: Vec<(usize, usize, Vec<(usize, usize)>)> = vec![];
        for range in &self.source.ranges {
            for (i, v) in range.volumes.iter().enumerate() {
                let Some((region, mixed)) = v.region.and_then(|r| Some((r, self.source.mixed[r]?))) else { continue };
                let to =
                    range.painted.iter().filter(|p| p.parent == i).map(|p| (p.nozzle, p.region)).collect::<Vec<_>>();
                if !to.is_empty() {
                    from.push((region, mixed, to));
                }
            }
        }
        let z = self.heights();
        let way = |id: usize| {
            let used = |k: usize| {
                let of = |f: &(usize, usize, Vec<_>)| f.1 == id && !self.layers[k].parts[f.0].slices.kinds.is_empty();
                from.iter().any(of)
            };
            self.source.filaments.iter().find(|m| m.id == id).map_or(vec![0; z.len()], |m| m.layers(&z, used))
        };
        let ways: Vec<Vec<usize>> = from.iter().map(|f| way(f.1)).collect();
        for (k, l) in self.layers.iter_mut().enumerate() {
            for ((region, _, to), way) in from.iter().zip(&ways) {
                // The last one counts.
                let Some((_, to)) = to.iter().rfind(|t| t.0 == way[k]) else { continue };
                if l.parts[*region].slices.kinds.is_empty() {
                    continue;
                }
                let own = std::mem::take(&mut l.parts[*region].slices);
                let there = &mut l.parts[*to].slices;
                if there.kinds.is_empty() {
                    *there = own;
                } else {
                    there.islands.append(&own.islands);
                    let by = nm(10.0 * EPSILON);
                    *there = plain(with(|t| t.offset2_ex(&there.islands, by, -by)));
                }
            }
        }
    }
    /// `InterlockingGenerator`
    fn beams(&mut self) -> Result<(), TooThin> {
        let s = &self.source;
        let regions = (0..s.regions.len())
            .map(|r| {
                let wall = s.flow(r, For::Outer, 0.1, false)?.width_nm();
                Ok(beams::Region { nozzle: s.nozzle(r, For::Outer), wall })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let least = s.fixed.nozzle_diameter.0.iter().copied().fold(f64::INFINITY, |a, b| if b < a { b } else { a });
        let o = &s.set;
        let width = if least < o.interlocking_beam_width { o.interlocking_beam_width } else { least };
        let how = beams::Settings {
            regions: regions.len(),
            turn: o.interlocking_orientation,
            layers: o.interlocking_beam_layer_count,
            depth: o.interlocking_depth,
            margin: o.interlocking_boundary_avoidance,
            width: whole32(scale(width)),
        };
        let parts = || self.layers.iter().flat_map(|l| &l.parts);
        let mut all: Vec<Islands> = parts().map(|p| p.slices.islands.clone()).collect();
        beams::beams(&mut all, &regions, &how);
        for (p, s) in self.layers.iter_mut().flat_map(|l| &mut l.parts).zip(all) {
            p.slices = plain(s);
        }
        Ok(())
    }
    /// `Layer::merged`
    fn merged(&self, layer: usize, by: f32) -> Islands {
        with(|t| {
            let mut all = Shape::default();
            for (p, r) in self.layers[layer].parts.iter().zip(&self.source.regions) {
                if r.bottom_solid_layers > 0 || r.top_solid_layers > 0 || r.fill_density > 0.0 || r.perimeters > 0 {
                    // Without anything to add, a little is, which is taken off again.
                    let by = if by == 0.0 { EPSILON as f32 } else { by };
                    t.offset_islands(&p.slices.islands, by).iter().for_each(|p| all.push(p));
                }
            }
            let out = t.union_ex(&all, crate::clipper::Fill::NonZero);
            if by == 0.0 {
                t.offset_ex(&out, -EPSILON as f32)
            } else {
                out
            }
        })
    }
    /// The rest of `slice_volumes`: takes off what the user wants to have smaller, and puts together what each layer is.
    fn trim(&mut self, joint: f32) -> Result<(), Trouble> {
        let o = &self.source.set;
        let less = if self.source.painted_by_nozzle() || o.xy_size_compensation >= 0.0 {
            0.0
        } else {
            nm(o.xy_size_compensation)
        };
        let foot = if o.raft_layers == 0 { nm(o.elefant_foot_compensation) } else { 0.0 };
        const SAFE: f32 = 100.0;
        let made = par::map(self.layers.len(), |k| -> Result<_, TooThin> {
            let l = &self.layers[k];
            let mut parts: Vec<Surfaces> = l.parts.iter().map(|p| p.slices.clone()).collect();
            let foot = if k == 0 { foot } else { 0.0 };
            let mut first = None;
            let less_foot = |s: &Islands| -> Result<Islands, TooThin> {
                let f = self.flow(k, 0, For::Outer)?;
                let by = foot as f64 * 0.000001;
                Ok(elephant::compensate(s, (f.width + f.spacing) as f64, by).islands.clone())
            };
            if let [one] = &mut parts[..] {
                if foot > 0.0 {
                    let all = &one.islands;
                    let small = if less == 0.0 { all.clone() } else { with(|t| t.offset_ex(all, less)) };
                    let small = less_foot(&small)?;
                    first = Some(if less < 0.0 { with(|t| t.offset_ex(all, less)) } else { all.clone() });
                    *one = plain(with(|t| t.union_ex(&small.shape, crate::clipper::Fill::NonZero)));
                } else if less < 0.0 {
                    *one = plain(with(|t| t.offset_ex(&one.islands, less)));
                }
            } else if less < 0.0 || foot > 0.0 {
                let within = if foot > 0.0 {
                    let all = self.merged(k, joint);
                    let all = with(|t| t.offset_ex(&all, less - joint));
                    let small = less_foot(&all)?.shape;
                    first = Some(all);
                    small
                } else {
                    let all = self.merged(k, SAFE);
                    with(|t| t.offset_islands(&all, less - SAFE))
                };
                for p in &mut parts {
                    *p = plain(with(|t| t.common_ex(&p.islands.shape, &within)));
                }
            }
            // `make_slices`
            let shape = match (first, &parts[..]) {
                (Some(s), _) => s,
                (None, [one]) => one.islands.clone(),
                (None, many) => {
                    let mut all = Shape::default();
                    many.iter().flat_map(|p| p.islands.shape.iter()).for_each(|p| all.push(p));
                    with(|t| t.shrink_ex(&all, 10.0))
                }
            };
            Ok((parts, shape))
        });
        for (l, made) in self.layers.iter_mut().zip(made) {
            let (parts, shape) = made?;
            for (p, s) in l.parts.iter_mut().zip(parts) {
                p.slices = s;
            }
            let starts: Vec<Pt> = shape.each().map(|r| shape.shape.get(r.start)[0]).collect();
            l.order = order::points(&starts, None).into_iter().map(|k| k as usize).collect();
            l.bounds = shape.each().map(|r| Bounds::of(shape.shape.get(r.start))).collect();
            l.shape = shape;
        }
        Ok(())
    }
}

/// All there is to know, for comparing it with what the original has
#[derive(Default)]
pub struct Told(pub Vec<u8>);
impl Told {
    pub fn size(&mut self, n: usize) {
        self.0.extend((n as u32).to_ne_bytes());
    }
    pub fn num(&mut self, v: f64) {
        self.0.extend(v.to_ne_bytes());
    }
    pub fn point(&mut self, p: Pt) {
        self.0.extend(p.x.to_ne_bytes());
        self.0.extend(p.y.to_ne_bytes());
    }
    pub fn points(&mut self, p: &[Pt]) {
        self.size(p.len());
        p.iter().for_each(|p| self.point(*p));
    }
    pub fn islands(&mut self, s: &Islands) {
        self.size(s.hole.len());
        for (p, h) in s.shape.iter().zip(&s.hole) {
            self.0.push(*h);
            self.points(p);
        }
    }
    fn span(&mut self, s: &Span) {
        self.size(s.start);
        self.size(s.end);
    }
    fn path(&mut self, p: &Path) {
        self.num(p.how.volume);
        self.0.extend(p.how.width.to_ne_bytes());
        self.0.extend(p.how.height.to_ne_bytes());
        self.size(p.how.role as usize);
        self.0.push(p.how.crossing as u8);
        self.0.extend(p.how.wall.to_ne_bytes());
        self.0.push(0);
        self.points(&p.points);
    }
    pub fn curls(&mut self, all: &[Curl]) {
        self.size(all.len());
        for c in all {
            self.point(c.line[0]);
            self.point(c.line[1]);
            self.0.extend(c.height.to_ne_bytes());
        }
    }
    fn line(&mut self, l: &print::Line) {
        self.path(&Path { points: vec![], how: l.how });
        self.0.truncate(self.0.len() - 5);
        self.0.push(l.over.is_some() as u8);
        l.over.iter().flatten().for_each(|v| self.0.extend(v.to_ne_bytes()));
        self.points(&l.points);
    }
    fn parts(&mut self, all: &[print::Part]) {
        use print::Part;
        self.size(all.len());
        for p in all {
            match p {
                Part::One(l, turns) => {
                    self.size(*turns as usize);
                    self.line(l);
                }
                Part::Row(l) | Part::Loop(l) => {
                    self.size(if p.is_loop() { 3 } else { 2 });
                    self.size(l.len());
                    l.iter().for_each(|l| self.line(l));
                }
                Part::All(all, turns, _) => {
                    self.size(4 + *turns as usize);
                    self.size(0);
                    self.parts(all);
                }
            }
        }
    }
    /// As `Part::read` reads it
    pub fn plastic(&mut self, all: &[Plastic]) {
        self.size(all.len());
        for p in all {
            match p {
                Plastic::Path(p, turns) => {
                    self.size(*turns as usize);
                    self.path(p);
                }
                Plastic::Row(l) | Plastic::Loop(l, _) => {
                    self.size(if matches!(p, Plastic::Row(_)) { 2 } else { 3 });
                    self.size(l.len());
                    l.iter().for_each(|p| self.path(p));
                }
                Plastic::All(all, turns) => {
                    self.size(4 + *turns as usize);
                    self.size(0);
                    self.plastic(all);
                }
            }
        }
    }
    pub fn surfaces(&mut self, s: &Surfaces) {
        self.islands(&s.islands);
        for (k, m) in s.kinds.iter().zip(&s.more) {
            self.0.push(*k);
            self.num(m.thickness);
            self.num(m.bridge_angle);
            self.size(m.layers as usize);
            self.size(m.extra_perimeters as usize);
        }
    }
}
impl Object<'_> {
    pub fn go(&mut self, step: i32) -> Result<(), Trouble> {
        match step {
            1 => self.walls(),
            2 => self.ready(),
            3 => self.fill(),
            _ => Ok(()),
        }
    }
    pub fn tell(&self, what: i32) -> Vec<Vec<u8>> {
        let one = |l: &Layer| {
            let mut out = Told::default();
            if what == 0 {
                out.size(l.id);
                [l.slice_z, l.z, l.height].iter().for_each(|v| out.num(*v));
                out.islands(&l.shape);
                l.order.iter().for_each(|k| out.size(*k));
                l.parts.iter().for_each(|p| out.surfaces(&p.slices));
            }
            if what == 1 {
                for p in &l.parts {
                    out.plastic(&p.walls);
                    out.plastic(&p.gaps);
                    out.islands(&p.inside);
                    out.islands(&p.shared);
                }
                for i in l.islands.iter().flatten() {
                    out.point(i.outline.shape.points[0]);
                    out.size(i.region);
                    out.span(&i.walls);
                    out.span(&i.gaps);
                    out.span(&i.areas);
                    out.size(i.whose.unwrap_or(99));
                }
            }
            if what == 2 {
                l.parts.iter().for_each(|p| out.surfaces(&p.slices));
                l.parts.iter().for_each(|p| out.surfaces(&p.fill));
            }
            if what == 5 {
                out.curls(&l.curls);
                for p in &l.parts {
                    out.parts(&p.hung);
                }
            }
            if what == 3 {
                l.parts.iter().for_each(|p| out.plastic(&p.fills));
                for i in l.islands.iter().flatten() {
                    out.size(i.fills.len());
                    for (r, s) in &i.fills {
                        out.size(*r);
                        out.span(s);
                    }
                }
            }
            out.0
        };
        if what == 4 {
            return self.supports.iter().map(support).collect();
        }
        if what == 6 {
            let curls = |c: &Vec<Curl>| {
                let mut out = Told::default();
                out.curls(c);
                out.0
            };
            return self.support_curls.iter().map(curls).collect();
        }
        self.layers.iter().map(one).collect()
    }
}
fn support(l: &Printed) -> Vec<u8> {
    let mut out = Told::default();
    out.size(l.id);
    [l.height, l.z].iter().for_each(|v| out.num(*v));
    out.plastic(&l.lines);
    out.islands(&l.islands);
    out.0
}
