//! What the page calls: models, printers, and slicing for all of them. The calls and what they return are those of the Cura
//! port (crates/cura-web/src/lib.rs), so that a page can use either.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value as Json};

use crate::file::{Made, When};
use crate::files;
use crate::memo;
use crate::model::{after, back, put, reach, Model, Part, Shape, Thing};
use crate::object::Kind;
use crate::one::{prepare, Ask};
use crate::options::{def, Settings};
use crate::paint::{paintable, painted, Paint, Picture};
use crate::par;
use crate::setup::{as_json, own_text, tell, Choice, Setup};
use crate::slices::{Place, V3};
use crate::start::Paints;

type Out<T> = Result<T, String>;

/// How far it is, from 0 to 1, as bits
pub static PROGRESS: AtomicU32 = AtomicU32::new(0);
/// Not 0: stop as soon as possible.
pub static STOP: AtomicU32 = AtomicU32::new(0);

fn further(to: f32) {
    // Threads report out of order; the bar must not go back.
    let _ = PROGRESS.fetch_update(Relaxed, Relaxed, |now| (f32::from_bits(now) < to).then_some(to.to_bits()));
}
/// Something else for each thread
fn me() -> usize {
    thread_local!(static ME: u8 = const { 0 });
    ME.with(|m| m as *const u8 as usize)
}

/// A model of triangles, three corners each. Corners at the same place are one.
pub fn joined(corners: &[V3], name: &str) -> Shape {
    let mut known: HashMap<[u32; 3], i32, files::Quick> = HashMap::default();
    known.reserve(corners.len() / 5);
    let mut all = vec![];
    let mut faces = vec![];
    for t in corners.chunks_exact(3) {
        faces.push(std::array::from_fn(|k| {
            // -0 is 0
            let c = t[k].map(|v| v + 0.0);
            *known.entry(c.map(f32::to_bits)).or_insert_with(|| {
                all.push(c);
                all.len() as i32 - 1
            })
        }));
    }
    Shape::new(name.into(), all, faces)
}

#[derive(Clone)]
struct Item {
    shape: Arc<Shape>,
    name: String,
    picture: Option<Arc<Picture>>,
}
type Reach = [[f64; 3]; 2];
struct Object {
    index: usize,
    item: u32,
    /// From the middle of the bed
    place: Place,
    name: String,
    nozzle: i64,
    own: Map<String, Json>,
    kind: Kind,
    reach: Reach,
}
/// What one printer gets
struct Ready {
    objects: Vec<Object>,
    groups: Vec<Vec<usize>>,
    config: Settings,
}
struct File {
    setup: usize,
    group: usize,
    made: Made,
}
/// Sees each print before it is made
pub type Watch = Box<dyn Fn(usize, &Model, &Settings) + Send + Sync>;
#[derive(Default)]
pub struct Slicer {
    pub watch: Option<Watch>,
    /// What codes can ask for: the time, and what their dice begin with
    pub now: Option<fn() -> (When, u64)>,
    setups: Vec<Setup>,
    items: BTreeMap<u32, Item>,
    last: u32,
    made: Vec<File>,
    names: Vec<String>,
}

fn apart(a: &Reach, b: &Reach) -> f64 {
    let gap = |k: usize| (a[0][k] - b[1][k]).max(b[0][k] - a[1][k]).max(0.0);
    (gap(0) * gap(0) + gap(1) * gap(1)).sqrt()
}
/// Which objects are in which file: all in one, or each model alone with everything that has a say in it
fn groups(objects: &[Object], each: bool) -> Vec<Vec<usize>> {
    let (models, rest): (Vec<usize>, Vec<usize>) = (0..objects.len()).partition(|k| objects[*k].kind == Kind::Part);
    if !each || models.is_empty() {
        return vec![(0..objects.len()).collect()];
    }
    let near = |k: usize| rest.iter().copied().filter(move |r| apart(&objects[k].reach, &objects[*r].reach) == 0.0);
    models.iter().map(|k| std::iter::once(*k).chain(near(*k)).collect()).collect()
}
/// In which order files with one model each can be printed while the finished ones stay on the bed, and whether it has to be cleared
/// after each instead. Boxes stand for the models, so it is sooner said that it has to than in the original.
fn order(r: &Ready) -> (Vec<usize>, bool) {
    let same: Vec<usize> = (0..r.groups.len()).collect();
    if same.len() < 2 {
        return (same, false);
    }
    let s = &r.config;
    let (radius, height) = (s.num("extruder_clearance_radius"), s.num("extruder_clearance_height"));
    let mut edge = 0.0;
    if s.int("skirts") > 0 {
        edge = s.num("skirt_distance") + s.int("skirts") as f64 * 0.6;
    }
    if s.int("brim_type") != 0 {
        edge = s.num("brim_width").max(edge);
    }
    if s.yes("support_material") {
        edge += 5.0;
    }
    if s.int("raft_layers") > 0 {
        edge += s.num("raft_first_layer_expansion");
    }
    let reach = |g: usize| &r.objects[r.groups[g][0]].reach;
    let mut out = same.clone();
    out.sort_by(|a, b| reach(*a)[1][2].total_cmp(&reach(*b)[1][2]));
    let mut fine = radius > 0.0 && height > 0.0;
    for (i, a) in out.iter().enumerate() {
        // Nothing passes under the gantry that is higher.
        fine &= i + 1 == out.len() || reach(*a)[1][2] <= height;
        fine &= out[i + 1..].iter().all(|b| apart(reach(*a), reach(*b)) >= radius.max(0.0) + 2.0 * edge);
    }
    if fine {
        (out, false)
    } else {
        (same, true)
    }
}
fn object<'a>(j: &'a Json, key: &str) -> Option<&'a Map<String, Json>> {
    j.get(key).and_then(Json::as_object)
}
fn whole(j: &Json) -> Out<i64> {
    j.as_i64().or_else(|| j.as_f64().map(|v| v as i64)).ok_or_else(|| "There should be a number.".into())
}

impl Slicer {
    pub fn new() -> Slicer {
        Slicer::default()
    }
    fn first(&mut self) -> Out<&mut Setup> {
        self.setups.first_mut().ok_or_else(|| "No printer is chosen.".into())
    }
    fn item(&self, id: u32) -> Out<&Item> {
        self.items.get(&id).ok_or_else(|| format!("There is no model {id}."))
    }
    fn keep(&mut self, i: Item) -> u32 {
        self.last += 1;
        self.items.insert(self.last, i);
        self.last
    }
    pub fn add(&mut self, name: &str, data: &[u8]) -> Out<u32> {
        let shape = Arc::new(files::read(name, data)?);
        Ok(self.keep(Item { shape, name: name.into(), picture: None }))
    }
    /// One that another slicer has made paintable: its corners, three for each triangle, and where each is on the picture
    pub fn add_painted(&mut self, name: &str, corners: &[f32], places: &[f32], width: usize, height: usize) -> u32 {
        let corners: Vec<V3> = corners.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
        let at = places.chunks_exact(2).map(|p| [p[0], p[1]]).collect();
        let picture = Picture { at, width, height, dots: vec![0; width * height] };
        let shape = Arc::new(joined(&corners, name));
        self.keep(Item { shape, name: name.into(), picture: Some(Arc::new(picture)) })
    }
    /// The corners of all triangles of a model
    pub fn triangles(&self, id: u32) -> Vec<f32> {
        let shape = self.items.get(&id).map(|i| &i.shape);
        shape.into_iter().flat_map(|s| s.faces.iter().flatten().flat_map(|c| s.read[*c as usize])).collect()
    }
    /// Where they are on its picture
    pub fn places(&self, id: u32) -> Vec<f32> {
        let picture = self.items.get(&id).and_then(|i| i.picture.as_ref());
        picture.map_or(vec![], |p| p.at.iter().flatten().copied().collect())
    }
    pub fn paint(&mut self, id: u32, dots: &[u8]) {
        if let Some(p) = self.items.get_mut(&id).and_then(|i| i.picture.as_mut()) {
            let p = Arc::make_mut(p);
            p.dots = dots.to_vec();
            p.dots.resize(p.width * p.height, 0);
        }
    }
    pub fn made(&self, file: usize) -> Option<&Made> {
        self.made.get(file).map(|f| &f.made)
    }

    fn objects(&self, list: &[Json], printer: usize) -> Out<Vec<Object>> {
        let mut out = vec![];
        for (index, p) in list.iter().enumerate() {
            let named = p.is_object();
            // Beds differ, so there can be a place for each printer.
            let at = match p.get("places").and_then(|l| l.get(printer)) {
                Some(at) => at,
                None if named => &p["place"],
                None => &p[1],
            };
            let num =
                |k: usize| at.get(k).and_then(Json::as_f64).ok_or_else(|| format!("Object {index} has no place."));
            let mut place: Place = [[0.0; 4]; 3];
            for (r, row) in place.iter_mut().enumerate() {
                for (c, v) in row.iter_mut().enumerate() {
                    *v = num(if c < 3 { r * 3 + c } else { 9 + r })?;
                }
            }
            let item = whole(if named { &p["model"] } else { &p[0] })? as u32;
            let shape = self.item(item)?;
            let kind = match p.get("role").and_then(Json::as_str).unwrap_or("") {
                "" | "model" => Kind::Part,
                "change" | "fill" => Kind::Modifier,
                "support" => Kind::Enforcer,
                "block" => Kind::Blocker,
                "cut" => Kind::Negative,
                role => return Err(format!("Object {index} cannot be there for {role}.")),
            };
            let all = after(&place, &shape.shape.place());
            out.push(Object {
                index,
                item,
                name: p.get("name").and_then(Json::as_str).unwrap_or(&shape.name).into(),
                nozzle: p.get("nozzle").and_then(Json::as_i64).unwrap_or(0),
                own: object(p, "own").cloned().unwrap_or_default(),
                kind,
                reach: reach(shape.shape.corners.iter().map(|c| put(&all, *c))),
                place,
            });
        }
        Ok(out)
    }
    /// `add_object` for each model, with those that have a say in it
    fn model(&self, setup: &Setup, r: &Ready, group: usize) -> Out<Model> {
        let bed = r.config.points("bed_shape");
        let middle: [f64; 2] = std::array::from_fn(|k| {
            let of = |f: fn(f64, f64) -> f64| bed.iter().map(|p| p[k]).reduce(f).unwrap_or(0.0);
            (of(f64::min) + of(f64::max)) / 2.0
        });
        let nozzles = r.config.nums("nozzle_diameter").len();
        let place = |o: &Object| {
            let mut p = o.place;
            p[0][3] += middle[0];
            p[1][3] += middle[1];
            p[2][3] += 0.0;
            p
        };
        let own = |o: &Object| -> Out<Settings> {
            let mut out = Settings::default();
            let n = o.nozzle.min(setup.nozzles.len() as i64 - 1);
            let mut all: BTreeMap<&str, String> = o.own.iter().map(|(k, v)| (&k[..], own_text(k, v))).collect();
            // A part that changes others keeps their nozzle unless it was given one.
            if nozzles > 1 && (o.kind == Kind::Part || o.kind == Kind::Modifier && n > 0) {
                all.insert("extruder", (n + 1).to_string());
            }
            for (key, v) in all {
                out.read(key, &v)?;
            }
            Ok(out)
        };
        let group = &r.groups[group];
        let mut model = Model::default();
        for o in group.iter().map(|k| &r.objects[*k]).filter(|o| o.kind == Kind::Part) {
            let item = self.item(o.item)?;
            let n = o.nozzle.min(setup.nozzles.len() as i64 - 1).max(0) as usize;
            let mut paint: [Paint; 4] = Default::default();
            if let Some(p) = &item.picture {
                let [supports, seam, colors] = painted(p, n, nozzles);
                paint = [supports, seam, colors, Paint::default()];
            }
            let at = place(o);
            let first = Part {
                name: o.name.clone(),
                kind: o.kind,
                shape: item.shape.clone(),
                place: item.shape.place(),
                own: Settings::default(),
                paint,
            };
            let mut thing = Thing {
                name: o.name.clone(),
                file: item.shape.name.clone(),
                parts: vec![first],
                place: at,
                // What stands on the bed as a part of its own keeps the settings of the whole object.
                own: own(o)?,
                ..Thing::default()
            };
            let from = back(&at);
            let others = group.iter().map(|k| &r.objects[*k]);
            for other in others.filter(|p| p.kind != Kind::Part && apart(&o.reach, &p.reach) == 0.0) {
                let shape = &self.item(other.item)?.shape;
                thing.parts.push(Part {
                    name: other.name.clone(),
                    kind: other.kind,
                    shape: shape.clone(),
                    place: after(&after(&from, &place(other)), &shape.place()),
                    own: own(other)?,
                    paint: Default::default(),
                });
            }
            model.things.push(thing);
        }
        Ok(model)
    }

    fn slice(&mut self, job: &Json) -> Out<Json> {
        self.made.clear();
        self.first()?;
        PROGRESS.store(0, Relaxed);
        let list = job.as_array().or_else(|| job["objects"].as_array()).ok_or("There is nothing to print.")?;
        let each = job.get("each").and_then(Json::as_bool).unwrap_or(false);
        // Nothing in here knows of the other printers.
        let mut all = vec![];
        for (k, setup) in self.setups.iter().enumerate() {
            let objects = self.objects(list, k)?;
            let mut config = setup.config(true, None)?;
            config.finish()?;
            all.push(Ready { groups: groups(&objects, each), objects, config });
        }
        let (turns, clear) = order(&all[0]);
        let title = |g: &usize| {
            let of = all[0].groups[*g].iter().map(|k| &all[0].objects[*k]);
            of.filter(|o| o.kind == Kind::Part).map(|o| o.name.clone()).next().unwrap_or_default()
        };
        self.names = turns.iter().map(title).collect();

        let made = Tasks::new(self, &all, &turns).go();

        let mut files = vec![];
        let single = made.len() == 1;
        for ((turn, k), made) in made {
            let (s, r) = (&self.setups[k], &all[k]);
            let objects: Vec<usize> = r.groups[turns[turn]].iter().map(|k| r.objects[*k].index).collect();
            let mut file = json!({"printer": k, "printer_id": s.printer["id"], "printer_name": s.printer["name"], "group": turn,
                "title": self.names[turn], "objects": objects});
            match made {
                // The one that is shown has to work, and a stop stops all.
                Err(e) if single || e == "Stopped." => return Err(e),
                Err(e) => file["error"] = json!(e),
                Ok(made) => {
                    if let (Some(to), Json::Object(more)) = (file.as_object_mut(), summary(&r.config, &made)) {
                        to.extend(more);
                    }
                    file["file"] = json!(self.made.len());
                    self.made.push(File { setup: k, group: turn, made });
                }
            }
            files.push(file);
        }
        PROGRESS.store(1f32.to_bits(), Relaxed);
        // Files for several printers do not end up on the same bed.
        Ok(json!({"files": files, "clear": clear || self.setups.len() > 1}))
    }
    fn about(&self, keys: &[Json]) -> Out<Json> {
        let mut out = vec![];
        for s in &self.setups {
            let config = s.config(true, None)?;
            let value = |k: &str| match (def(k), config.get(k)) {
                (Some(d), Some(v)) => as_json(d, v, 0),
                _ => Json::Null,
            };
            let values: Map<String, Json> =
                keys.iter().filter_map(Json::as_str).map(|k| (k.to_string(), value(k))).collect();
            let changed = s.changes.len() + s.nozzles.iter().map(|c| c.own.len()).sum::<usize>();
            out.push(json!({"id": s.printer["id"], "name": s.printer["name"], "quality": s.print()?["label"],
                "nozzles": nozzles(s), "changed": changed, "values": values}));
        }
        Ok(json!(out))
    }
    /// What the `.printpack` says about each file of a print. The worker puts them together with crates/gcode-pack.
    fn bundle(&self, group: usize) -> Json {
        let of = self.made.iter().enumerate().filter(|f| f.1.group == group);
        let one = |(k, f): (usize, &File)| {
            let s = &self.setups[f.setup];
            json!({"file": k, "name": s.printer["name"], "about": {"printer": s.printer["id"], "print": self.names[group],
                "quality": s.quality, "nozzles": nozzles(s), "time": f.made.time.round(), "filament": f.made.filament.round(),
                "slicer": "PrusaSlicer"}})
        };
        json!(of.map(one).collect::<Vec<_>>())
    }

    /// By name, with everything as JSON
    pub fn call(&mut self, name: &str, a: &Json) -> Out<Json> {
        match name {
            "printer" => {
                let s = Setup::new(a.clone())?;
                match self.setups.first_mut() {
                    Some(first) => *first = s,
                    None => self.setups.push(s),
                }
            }
            "others" => {
                let mut others = vec![];
                for j in a.as_array().into_iter().flatten() {
                    let mut s = Setup::new(j.get("printer").cloned().unwrap_or_default())?;
                    s.choose(j)?;
                    others.push(s);
                }
                self.first()?;
                self.setups.truncate(1);
                self.setups.extend(others);
            }
            "nozzles" => self.first()?.count(whole(a)?.max(0) as usize),
            "choose" => {
                let s = self.first()?;
                let n = a.get("nozzle").and_then(Json::as_u64).unwrap_or(0) as usize;
                let mut nozzles = vec![json!({}); s.nozzles.len()];
                let text = |key: &str| a.get(key).filter(|v| v.is_string());
                if let Some(one) = nozzles.get_mut(n) {
                    one["material"] = text("material").cloned().unwrap_or(json!(""));
                }
                // The nozzle's size is that of the whole printer.
                if let (Some(v), Some(one)) = (text("variant"), nozzles.first_mut()) {
                    one["variant"] = v.clone();
                }
                s.choose(&json!({"quality": a.get("quality").cloned().unwrap_or(json!("")), "nozzles": nozzles}))?;
            }
            "changes" => self.first()?.choose(&json!({"changes": a}))?,
            "nozzleChanges" => {
                let n = whole(&a["nozzle"])? as usize;
                if let Some(c) = self.first()?.nozzles.get_mut(n) {
                    c.own = object(a, "changes").cloned().unwrap_or_default();
                }
            }
            "printers" => return self.about(a.as_array().map_or(&[], |l| l)),
            "describe" => {
                let s = self.first()?;
                let n = |j: &Json| j.get("nozzle").and_then(Json::as_i64);
                if let Some(o) = a.get("object").filter(|o| o.is_object()) {
                    let own = object(o, "own").cloned().unwrap_or_default();
                    return tell(s, usize::try_from(n(o).unwrap_or(0)).ok(), Some(&own));
                }
                return tell(s, n(a).and_then(|n| usize::try_from(n).ok()), None);
            }
            "remove" => drop(self.items.remove(&(whole(a)? as u32))),
            "paintable" => {
                let i = self.item(whole(a)? as u32)?;
                let new = if i.picture.is_some() {
                    i.clone()
                } else {
                    let s = &i.shape;
                    let all = s.faces.iter().map(|f| f.map(|c| s.read[c as usize]));
                    let (corners, picture) = paintable(all)?;
                    let shape = Arc::new(joined(&corners, &s.name));
                    Item { shape, name: i.name.clone(), picture: Some(Arc::new(picture)) }
                };
                let size = new.picture.as_ref().map_or((0, 0), |p| (p.width, p.height));
                return Ok(json!({"id": self.keep(new), "width": size.0, "height": size.1}));
            }
            "slice" => return self.slice(a),
            "bundle" => return Ok(self.bundle(whole(a)?.max(0) as usize)),
            _ => return Err(format!("There is no {name}.")),
        }
        Ok(Json::Null)
    }
}
fn nozzles(s: &Setup) -> Vec<Json> {
    s.nozzles.iter().map(|c: &Choice| json!({"variant": c.variant, "material": c.material})).collect()
}
fn summary(s: &Settings, made: &Made) -> Json {
    let bed = s.points("bed_shape");
    let size = |k: usize| {
        let of = |f: fn(f64, f64) -> f64| bed.iter().map(|p| p[k]).reduce(f).unwrap_or(0.0);
        of(f64::max) - of(f64::min)
    };
    json!({"time": made.time, "layers": made.layers, "filament": made.filament, "times": made.times, "filaments": made.filaments,
        "grams": made.grams, "grams_each": made.grams_each, "bytes": made.gcode.len(),
        "ending": if made.text.is_empty() { "gcode" } else { "bgcode" }, "warnings": made.warnings, "layer_height": s.num("layer_height"),
        "bed": {"size": [size(0), size(1), s.num("max_print_height")], "belt": null, "round": bed.len() > 8}})
}

/// Bytes of results to keep for other printers
const MOST_KEPT: usize = 200_000_000;
/// What becomes of one file: which print and which printer, and what came out
type Done = ((usize, usize), Out<Made>);
struct Tasks<'a> {
    slicer: &'a Slicer,
    all: &'a [Ready],
    turns: &'a [usize],
    /// Prints and printers
    list: Vec<(usize, usize)>,
    /// In which order they are made, and what each is: 2 for the first of some with the same layers, 1 for one more of them, and 0
    /// for one of its own kind
    line: Vec<usize>,
    group: Vec<u8>,
    far: Vec<AtomicU32>,
    made: Vec<Mutex<Option<Out<Made>>>>,
}
impl<'a> Tasks<'a> {
    fn new(slicer: &'a Slicer, all: &'a [Ready], turns: &'a [usize]) -> Tasks<'a> {
        let list: Vec<_> = (0..turns.len()).flat_map(|n| (0..all.len()).map(move |k| (n, k))).collect();
        // Those with the same layers have much in common, others nothing, so they go after each other.
        let alike = |keys: &[&str]| -> Vec<String> {
            let one = |t: &(usize, usize)| {
                let values = keys.iter().map(|k| "/".to_string() + &all[t.1].config.write(k));
                t.0.to_string() + &values.collect::<String>()
            };
            list.iter().map(one).collect()
        };
        let layers = alike(&["nozzle_diameter", "first_layer_height", "layer_height", "raft_layers"]);
        let more = alike(&["perimeter_extrusion_width", "external_perimeter_extrusion_width"]);
        let mut line: Vec<usize> = (0..list.len()).collect();
        line.sort_by(|a, b| (&layers[*a], &more[*a]).cmp(&(&layers[*b], &more[*b])));
        let same = |a: usize, b: usize| b < line.len() && layers[line[a]] == layers[line[b]];
        let kind = |at: usize| if at > 0 && same(at - 1, at) { 1 } else { 2 * same(at, at + 1) as u8 };
        Tasks {
            slicer,
            all,
            turns,
            group: (0..line.len()).map(kind).collect(),
            far: list.iter().map(|_| AtomicU32::new(0)).collect(),
            made: list.iter().map(|_| Mutex::new(None)).collect(),
            list,
            line,
        }
    }
    fn go(self) -> Vec<Done> {
        if self.list.len() > 1 {
            memo::fast_memo_lasting(MOST_KEPT / 4);
        }
        self.from(0);
        memo::fast_memo(0);
        memo::fast_memo_lasting(0);
        let made = self.made.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()));
        let odd = || Err("This could not be sliced.".into());
        self.list.into_iter().zip(made.map(|m| m.unwrap_or_else(odd))).collect()
    }
    /// One print after the other has all cores for its shapes, and finds those that the ones before it had too. The next one starts
    /// while the file of the last is written, on another thread: one print within the other would take more stack than Safari has.
    fn from(&self, start: usize) {
        for at in start..self.line.len() {
            match self.group[at] {
                2 => memo::fast_memo(MOST_KEPT / 2),
                0 => memo::fast_memo(0),
                _ => {}
            }
            let next = AtomicBool::new(false);
            let i = self.line[at];
            let made = self.one(at, &next);
            if made.is_ok() {
                self.far(i, 100);
            }
            *self.made[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(made);
            if next.load(Relaxed) {
                return;
            }
        }
    }
    fn far(&self, i: usize, percent: i32) {
        self.far[i].store((percent as f32 / 100.0).to_bits(), Relaxed);
        let sum: f32 = self.far.iter().map(|f| f32::from_bits(f.load(Relaxed))).sum();
        further(sum / self.far.len() as f32);
    }
    fn one(&self, at: usize, next: &AtomicBool) -> Out<Made> {
        let i = self.line[at];
        let (turn, k) = self.list[i];
        let r = &self.all[k];
        let model = self.slicer.model(&self.slicer.setups[k], r, self.turns[turn])?;
        if let Some(w) = &self.slicer.watch {
            w(i, &model, &r.config);
        }
        let paints = Paints::new(&model, r.config.nums("nozzle_diameter").len());
        let tell = |percent: i32| {
            self.far(i, percent);
            STOP.load(Relaxed) == 0
        };
        let (when, random) = self.slicer.now.map_or((When { utc: [0; 6], here: [0; 6] }, 1), |f| f());
        let ask = Ask { when, random, drawn: true, tell: &tell };
        let ready = Mutex::new(Some(prepare(&model, &paints, &r.config, &ask)?));
        let made = Mutex::new(None);
        let own = me();
        par::each_large(2, |k| {
            if k == 0 {
                let whole = ready.lock().unwrap_or_else(|e| e.into_inner()).take();
                let out = whole.map(|w| w.write(&model, &ask));
                *made.lock().unwrap_or_else(|e| e.into_inner()) = out;
            } else if me() != own {
                next.store(true, Relaxed);
                self.from(at + 1);
            }
        });
        let made = made.into_inner().unwrap_or_else(|e| e.into_inner());
        made.unwrap_or_else(|| Err("This could not be sliced.".into()))
    }
}
