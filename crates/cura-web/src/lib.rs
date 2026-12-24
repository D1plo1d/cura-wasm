//! What the web app calls: models, a printer's settings, and slicing on all cores.

#[cfg(any(target_arch = "wasm32", test))]
mod heap;
mod paint;
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
mod threads;
mod turns;

use cura_engine::cfg::Settings;
use cura_engine::gcode::Output;
use cura_engine::mesh::{apply, Model, Transform};
use cura_engine::paint::Paint;
use cura_engine::Placed;
use cura_settings::{Choice, Machine, Plan, Printer, Who};
use serde_json::{json, Map, Value as Json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static HEAP: heap::Heap = heap::Heap;

/// How far the slicer is, as the bits of an `f32`. The page reads it from the shared memory.
static PROGRESS: AtomicU32 = AtomicU32::new(0);
static STOP: AtomicU32 = AtomicU32::new(0);

#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), getrandom_error::Error> {
    // Only the height of a skip list in the Voronoi builder is drawn from this.
    static STATE: AtomicU32 = AtomicU32::new(0x9E37_79B9);
    for i in 0..len {
        let s = STATE.fetch_add(0x6D2B_79F5, Ordering::Relaxed);
        let s = (s ^ (s >> 15)).wrapping_mul(0x2C1B_3C6D);
        dest.add(i).write((s ^ (s >> 12)) as u8);
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
use getrandom as getrandom_error;
#[cfg(not(target_arch = "wasm32"))]
mod getrandom_error {
    pub struct Error;
}

/// A printer, and what the user chose for it
struct Setup {
    printer: Printer,
    /// For each setting whether it changes anything
    works: Vec<bool>,
    plan: Plan,
    /// What a nozzle has unless told otherwise
    usual: Choice,
}
impl Setup {
    fn new(base: &Json, materials: &Json, json: Json) -> Result<Setup, String> {
        let printer = Printer::new(base, json)?;
        let works = printer.definition.feeding(&cura_engine::cfg::read());
        let mut plan = printer.plan(None);
        plan.own.resize(plan.nozzles.len(), Map::new());
        let mut usual = printer.default_choice();
        // Colours are left out of the materials, but some printers prefer one.
        let has = |id: &str| {
            let out = printer.json["exclude_materials"].as_array();
            materials.as_array().into_iter().flatten().any(|m| m["id"] == id)
                && !out.is_some_and(|o| o.iter().any(|m| m == id))
        };
        let plain = usual.material.rsplit_once('_').map_or(String::new(), |m| m.0.to_lowercase());
        let first = materials.as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).find(|id| has(id));
        let some = [&usual.material[..], &plain, "generic_pla"].into_iter().chain(first).find(|id| has(id));
        if let Some(id) = some.map(String::from) {
            usual.material = id;
        }
        plan.nozzles.fill(usual.clone());
        Ok(Setup { printer, works, plan, usual })
    }
    /// How many nozzles are in use
    fn count(&mut self, n: usize) {
        let n = n.clamp(1, self.printer.nozzles().0);
        self.plan.nozzles.resize(n, self.usual.clone());
        self.plan.own.resize(n, Map::new());
    }
    /// Reads `{ quality, nozzles: [{ variant, material }], changes, own: [changes] }`. All of it can be left out.
    fn choose(&mut self, j: &Json) {
        let put = |to: &mut String, from: &Json| {
            if let Some(v) = from.as_str().filter(|v| !v.is_empty()) {
                *to = v.into();
            }
        };
        put(&mut self.plan.quality, &j["quality"]);
        if let Some(n) = j["nozzles"].as_array().filter(|n| !n.is_empty()) {
            self.count(n.len());
            for (to, from) in self.plan.nozzles.iter_mut().zip(n) {
                put(&mut to.variant, &from["variant"]);
                put(&mut to.material, &from["material"]);
            }
        }
        let map = |j: &Json| j.as_object().cloned().unwrap_or_default();
        if j["changes"].is_object() {
            self.plan.changes = map(&j["changes"]);
        }
        for (k, own) in j["own"].as_array().into_iter().flatten().enumerate().take(self.plan.own.len()) {
            self.plan.own[k] = map(own);
        }
    }
}

struct Thing {
    model: Model,
    name: String,
    paint: Option<Painted>,
}

/// A picture with a byte for each dot. Bits 0 and 1 are for the seam and 2 and 3 for supports, 1 for wanted and 2 for
/// unwanted; the others are one more than the number of the nozzle, or 0 for that of the model.
#[derive(Default)]
struct Painted {
    at: Vec<[f32; 2]>,
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Painted {
    /// As the engine wants it, for a model that this nozzle prints
    fn paint(&self, own: usize, nozzles: usize) -> Option<Arc<Paint>> {
        let used = self.data.iter().fold(0, |a, b| a | b);
        let mut fields = vec![];
        let mut field =
            |on: bool, name: &str, from: u32, to: u32| on.then(|| fields.push((name.to_string(), from, to)));
        field(used & 3 > 0, "seam", 0, 1);
        field(used & 12 > 0, "support", 2, 3);
        field(used >> 4 > 0 && nozzles > 1, "extruder", 4, 7);
        (!fields.is_empty()).then(|| {
            let nozzle = |b: u8| if b >> 4 == 0 { own as u8 } else { (b >> 4) - 1 };
            let data = self.data.iter().map(|&b| b & 15 | nozzle(b) << 4).collect();
            let (at, width, height) = (self.at.clone(), self.width, self.height);
            Arc::new(Paint { at, width, height, bytes: 1, data, fields })
        })
    }
}

/// A model on the bed
#[derive(Clone)]
struct Object {
    /// Which one of those that were given it is
    index: usize,
    thing: u32,
    place: Transform,
    name: String,
    nozzle: usize,
    own: Map<String, Json>,
    /// The setting that makes something else of it, if there is one
    role: Option<&'static str>,
    /// How far it reaches: the lowest and the highest corner
    reach: [[f64; 3]; 2],
}

/// What a model can be there for
const ROLES: [(&str, &str); 4] =
    [("support", "support_mesh"), ("change", "cutting_mesh"), ("fill", "infill_mesh"), ("block", "anti_overhang_mesh")];

/// A finished file
struct Made {
    setup: usize,
    /// Which print of those that were asked for it is
    group: usize,
    out: Output,
}

#[wasm_bindgen]
#[derive(Default)]
pub struct Slicer {
    base: Json,
    materials: Json,
    /// The printer that is shown, and others that get files too
    setups: Vec<Setup>,
    /// Whether the others print the same layers, walls and infill as the first
    alike: bool,
    things: BTreeMap<u32, Thing>,
    next: u32,
    /// Whether the G-code says what nozzle and material it is for, which Cura's does not
    note: bool,
    made: Vec<Made>,
    names: Vec<String>,
}

fn parse(s: &str) -> Result<Json, JsError> {
    serde_json::from_str(s).map_err(|e| JsError::new(&e.to_string()))
}
fn wrong(e: impl AsRef<str>) -> JsError {
    JsError::new(e.as_ref())
}

impl Slicer {
    fn first(&self) -> Result<&Setup, String> {
        self.setups.first().ok_or_else(|| "No printer is chosen.".into())
    }
    fn material(&self, id: &str) -> Json {
        let list = self.materials.as_array();
        list.and_then(|l| l.iter().find(|m| m["id"] == id)).cloned().unwrap_or(json!({}))
    }

    /// What to say about changed settings that this port does not know yet
    fn idle(&self, s: &Setup, objects: &[&Object], settings: &Map<String, Json>) -> Option<String> {
        let d = &s.printer.definition;
        let codes: String =
            ["machine_start_gcode", "machine_end_gcode"].iter().filter_map(|k| settings[*k].as_str()).collect();
        let changed = |k: &String| {
            let own = s.plan.own.iter().chain(objects.iter().map(|o| &o.own));
            s.plan.changes.contains_key(k) || own.into_iter().any(|m| m.contains_key(k))
        };
        let idle: Vec<&str> = d
            .settings
            .iter()
            .zip(&s.works)
            .filter(|(s, works)| !**works && changed(&s.key) && !codes.contains(&s.key))
            .map(|(s, _)| s.label.as_str())
            .collect();
        (!idle.is_empty()).then(|| format!("Not ported yet, so without effect: {}.", idle.join(", ")))
    }

    /// Everything the settings screen needs, as seen by the whole printer, a nozzle, or a model.
    fn tell(&self, nozzle: Option<usize>, object: Option<(usize, Map<String, Json>)>) -> Result<Json, String> {
        let s = self.first()?;
        let n = nozzle.unwrap_or(0).min(s.plan.nozzles.len() - 1);
        let mut plan = s.plan.clone();
        plan.objects.extend(object.clone().map(|(n, own)| (n.min(s.plan.nozzles.len() - 1), own)));
        // Without the changes that can be taken back here
        let mut before = plan.clone();
        let changes = if let Some((_, own)) = &object {
            before.objects[0].1.clear();
            own.clone()
        } else if nozzle.is_some() {
            std::mem::take(&mut before.own[n])
        } else {
            std::mem::take(&mut before.changes)
        };
        let now = s.printer.machine(&plan, &self.materials)?;
        let plain = s.printer.machine(&before, &self.materials)?;
        let (d, j) = (&s.printer.definition, &s.printer.json);
        let who = |s: &cura_settings::Setting| match (&object, s.per_extruder) {
            (Some(_), _) => Who::Object(0),
            (None, true) => Who::Nozzle(n as u8),
            _ => Who::Printer,
        };
        let value = |m: &Machine, w: Who, k: &str| m.get(w, k).map(|v| v.to_json()).unwrap_or(Json::Null);
        let settings: Vec<Json> = d
            .settings
            .iter()
            .zip(&s.works)
            .filter(|(s, _)| s.category != "command_line_settings" && s.kind != "category")
            .filter(|(s, _)| if object.is_some() { s.per_object } else { nozzle.is_none() || s.per_extruder })
            .map(|(s, works)| {
                let w = who(s);
                let mut o = json!({
                    "key": s.key, "label": s.label, "about": s.description, "kind": s.kind, "unit": s.unit,
                    "category": s.category, "depth": s.depth, "value": value(&now, w, &s.key),
                    "enabled": now.enabled(w, &s.key),
                });
                if !works {
                    o["idle"] = json!(true);
                }
                if !s.options.is_empty() {
                    o["options"] = s.options.iter().map(|(k, v)| json!([k, v])).collect();
                }
                for (k, v) in [("min", now.minimum(w, &s.key)), ("max", now.maximum(w, &s.key))] {
                    if let Some(v) = v.filter(|v| v.is_finite()) {
                        o[k] = json!(v);
                    }
                }
                if changes.contains_key(&s.key) {
                    o["original"] = value(&plain, w, &s.key);
                }
                o
            })
            .collect();
        let names = |k: &str, id: &str| -> Json {
            j[k].as_array().into_iter().flatten().map(|v| json!([v[id], v["name"]])).collect()
        };
        let choice = |c: &Choice| json!({ "variant": c.variant, "material": c.material, "quality": s.plan.quality });
        Ok(json!({
            "printer": { "id": j["id"], "name": j["name"], "maker": j["manufacturer"], "nozzles": s.printer.nozzles().0 },
            "variants": names("variants", "name"), "variants_name": j["variants_name"],
            "qualities": names("qualities", "type"),
            "exclude_materials": j["exclude_materials"],
            "choice": choice(&s.plan.nozzles[n]),
            "nozzles": s.plan.nozzles.iter().map(choice).collect::<Vec<_>>(),
            "categories": d.categories.iter().filter(|c| c.key != "command_line_settings")
                .map(|c| json!([c.key, c.label])).collect::<Vec<_>>(),
            "settings": settings,
        }))
    }

    fn objects(&self, list: &Json) -> Result<Vec<Object>, String> {
        let mut out = vec![];
        for (k, p) in list.as_array().into_iter().flatten().enumerate() {
            // Either all by name, or as before: `[model, place]`
            let (id, at) = if p.is_array() { (&p[0], &p[1]) } else { (&p["model"], &p["place"]) };
            let thing = id.as_u64().unwrap_or(0) as u32;
            let t = self.things.get(&thing).ok_or_else(|| format!("There is no model {id}."))?;
            let place: Transform = std::array::from_fn(|i| at[i].as_f64().unwrap_or(0.0));
            let mut reach = [[f64::MAX; 3], [f64::MIN; 3]];
            for c in &t.model.corners {
                let c = apply(&place, c.map(|v| v as f64));
                for i in 0..3 {
                    reach[0][i] = reach[0][i].min(c[i]);
                    reach[1][i] = reach[1][i].max(c[i]);
                }
            }
            let name = if p.is_array() { t.name.clone() } else { p["name"].as_str().unwrap_or(&t.name).to_string() };
            let role = match p["role"].as_str() {
                None | Some("" | "model") => None,
                Some(r) => {
                    let role = ROLES.iter().find(|o| o.0 == r);
                    Some(role.ok_or_else(|| format!("Object {k} cannot be there for {r}."))?.1)
                }
            };
            let nozzle = p["nozzle"].as_u64().unwrap_or(0) as usize;
            let own = p["own"].as_object().cloned().unwrap_or_default();
            out.push(Object { index: k, thing, place, name, nozzle, own, role, reach });
        }
        Ok(out)
    }

    /// Which objects are in which file: all in one, or each model alone with everything that has a say in it
    fn groups(objects: &[Object], each: bool) -> Vec<Vec<usize>> {
        let (models, rest): (Vec<usize>, Vec<usize>) = (0..objects.len()).partition(|&k| objects[k].role.is_none());
        if !each || models.is_empty() {
            return vec![(0..objects.len()).collect()];
        }
        let apart = |a: &Object, b: &Object| {
            let gap = |k: usize| (a.reach[0][k] - b.reach[1][k]).max(b.reach[0][k] - a.reach[1][k]).max(0.0);
            gap(0).hypot(gap(1))
        };
        let mut out: Vec<Vec<usize>> = models.iter().map(|&k| vec![k]).collect();
        for k in rest {
            let near = |g: &Vec<usize>| apart(&objects[g[0]], &objects[k]);
            if objects[k].role == Some("support_mesh") && !out.iter().any(|g| near(g) == 0.0) {
                // One that stands alone goes with the model next to it.
                out.iter_mut().min_by(|a, b| near(a).total_cmp(&near(b))).unwrap().push(k);
                continue;
            }
            out.iter_mut().filter(|g| near(g) == 0.0).for_each(|g| g.push(k));
        }
        out.iter_mut().for_each(|g| g.sort());
        out
    }

    /// Puts the model of each group in the middle, with all that belongs to it.
    fn center(objects: &mut Vec<Object>, groups: &mut [Vec<usize>]) {
        let mut out = vec![];
        for g in groups {
            let r = g.iter().map(|&k| &objects[k]).find(|o| o.role.is_none()).map_or([[0.0; 3]; 2], |o| o.reach);
            let by = [0, 1].map(|k| -(r[0][k] + r[1][k]) / 2.0);
            for k in g {
                // One can belong to several of them.
                let mut o = objects[*k].clone();
                for i in 0..2 {
                    o.place[9 + i] += by[i];
                    o.reach.iter_mut().for_each(|r| r[i] += by[i]);
                }
                *k = out.len();
                out.push(o);
            }
        }
        *objects = out;
    }

    /// The settings of a printer for these objects, and those that each of them has
    fn settings(&self, s: &Setup, objects: &[Object]) -> Result<Settings, String> {
        let mut plan = s.plan.clone();
        plan.objects = objects
            .iter()
            .map(|o| {
                let mut own = o.own.clone();
                own.extend(o.role.map(|r| (r.to_string(), json!(true))));
                (o.nozzle.min(plan.nozzles.len() - 1), own)
            })
            .collect();
        let sent = s.printer.machine(&plan, &self.materials)?.send();
        let limit = sent.limit.into_iter().map(|(k, n)| (k, json!(n))).collect();
        let mut all = Settings { global: sent.global, extruders: sent.nozzles, limit, objects: sent.objects };
        all.global.insert("comment_material".into(), self.note.into());
        Ok(all)
    }

    fn make(&mut self, job: &Json) -> Result<Json, String> {
        self.made.clear();
        self.first()?;
        PROGRESS.store(0, Ordering::Relaxed);
        // As it was before there was more to say
        let list = if job.is_array() { job } else { &job["objects"] };
        let mut objects = self.objects(list)?;
        let each = job["each"] == true;
        let mut groups = Slicer::groups(&objects, each);
        // Files for other printers do not end up on the same bed, and what is there is only in the way.
        let middle = each && self.setups.len() > 1;
        if middle {
            Slicer::center(&mut objects, &mut groups);
        }
        let (objects, groups) = (objects, groups);
        let mut settings = vec![];
        for s in &self.setups {
            settings.push(self.settings(s, &objects)?);
        }
        if self.alike {
            let (first, rest) = settings.split_at_mut(1);
            for s in rest {
                s.shape_like(&first[0]);
            }
        }
        let (order, clear) = turns::order(&objects, &groups, &settings[0].global);
        let clear = clear || middle;
        let count = groups.len() as f32;
        let (mut files, mut made) = (vec![], vec![]);
        let mut raw: Vec<Vec<Result<Output, String>>> = vec![];
        self.names = groups
            .iter()
            .map(|g| g.iter().find(|&&k| objects[k].role.is_none()).map_or(String::new(), |&k| objects[k].name.clone()))
            .collect();
        for (n, group) in order.iter().map(|&k| &groups[k]).enumerate() {
            let on = |p: f32, _: &str| {
                // Threads report out of order; the bar must not go back.
                PROGRESS.fetch_max(((n as f32 + p) / count).to_bits(), Ordering::Relaxed);
                STOP.load(Ordering::Relaxed) == 0
            };
            let nozzles = settings.iter().map(|s| s.extruders.len()).max().unwrap_or(1);
            let mut placed = vec![];
            for o in group.iter().map(|&k| &objects[k]) {
                let t = &self.things[&o.thing];
                let paint = t.paint.as_ref().filter(|_| o.role.is_none()).and_then(|p| p.paint(o.nozzle, nozzles));
                let name = o.name.clone();
                placed.push(Placed { model: &t.model, place: o.place, name, own: Map::new(), paint });
            }
            // Only what is said about these models
            let some: Vec<Settings> = settings
                .iter()
                .map(|s| Settings { objects: group.iter().map(|&k| s.objects[k].clone()).collect(), ..s.clone() })
                .collect();
            // Copies in the middle of the bed are the same file.
            let what = |g: &[usize]| -> Vec<_> {
                let all = g.iter().map(|&k| &objects[k]);
                all.map(|o| (o.thing, o.place, &o.name, o.nozzle, &o.own, o.role)).collect()
            };
            let before = (0..n).find(|&k| middle && what(&groups[order[k]]) == what(group));
            let outs = match &some[..] {
                _ if before.is_some() => raw[before.unwrap()].clone(),
                [one] => vec![cura_engine::slice(&placed, one, &on)],
                all => cura_engine::slice_for_all(&placed, all, &on),
            };
            raw.push(if middle { outs.clone() } else { vec![] });
            for (k, out) in outs.into_iter().enumerate() {
                let s = &self.setups[k];
                let j = &s.printer.json;
                let mut file = json!({ "printer": k, "printer_id": j["id"], "printer_name": j["name"], "group": n,
                    "title": self.names[order[n]], "objects": group.iter().map(|&k| objects[k].index).collect::<Vec<_>>() });
                let models = group.iter().map(|&k| &objects[k]).filter(|o| o.role.is_none());
                let out = out.and_then(|o| fits(models, o.moved, &settings[k].global).map(|_| o));
                match out {
                    // The one that is shown has to work, and a stop stops all.
                    Err(e) if e == "Stopped." || settings.len() * groups.len() == 1 => return Err(e),
                    Err(e) => file["error"] = json!(e),
                    Ok(out) => {
                        let some: Vec<&Object> = group.iter().map(|&k| &objects[k]).collect();
                        self.summary(&mut file, s, &some, &settings[k], &out);
                        file["file"] = json!(made.len());
                        made.push(Made { setup: k, group: n, out });
                    }
                }
                files.push(file);
            }
        }
        self.names = order.iter().map(|&k| self.names[k].clone()).collect();
        self.made = made;
        Ok(json!({ "files": files, "clear": clear }))
    }

    fn summary(&self, to: &mut Json, s: &Setup, objects: &[&Object], settings: &Settings, out: &Output) {
        let grams = out.filaments.iter().zip(&s.plan.nozzles).enumerate().map(|(n, (long, c))| {
            let density = self.material(&c.material)["density"].as_f64().unwrap_or(1.24);
            let d = settings.extruder(n)["material_diameter"].as_f64().unwrap_or(1.75) / 2.0;
            long * d * d * std::f64::consts::PI / 1000.0 * density
        });
        let grams: Vec<f64> = grams.collect();
        let mut warnings = out.warnings.clone();
        warnings.extend(self.idle(s, objects, &settings.global));
        let size = ["machine_width", "machine_depth", "machine_height"].map(|k| number(&settings.global, k));
        let more = json!({
            "time": out.time, "layers": out.layers, "filament": out.filament, "times": out.time_by_feature,
            "filaments": out.filaments, "grams": grams.iter().sum::<f64>(), "grams_each": grams,
            "bytes": out.gcode.len(), "warnings": warnings, "moved": out.moved,
            "layer_height": number(&settings.global, "layer_height"),
            "bed": {
                "size": size,
                "belt": belt(&settings.global).then(|| number(&settings.global, "machine_belt_angle")),
                "round": settings.global.get("machine_shape").is_some_and(|s| s == "elliptic"),
            },
        });
        to.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    }
}

fn number(s: &Map<String, Json>, k: &str) -> f64 {
    s.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0.0)
}
fn belt(s: &Map<String, Json>) -> bool {
    s.get("machine_belt").is_some_and(|b| *b == true || *b == "True")
}

/// Whether models that were moved like this are on the bed. Belts have room for all.
fn fits<'a>(models: impl Iterator<Item = &'a Object>, by: [f64; 2], s: &Map<String, Json>) -> Result<(), String> {
    let v = |k: &str| number(s, k);
    if belt(s) {
        return Ok(());
    }
    let most = [v("machine_width") / 2.0, v("machine_depth") / 2.0];
    for o in models {
        let out = (0..2).any(|k| o.reach[0][k] + by[k] < -most[k] - 0.05 || o.reach[1][k] + by[k] > most[k] + 0.05);
        if out || o.reach[1][2] > v("machine_height") + 0.05 {
            return Err(format!("{} is too large for this printer.", o.name));
        }
    }
    Ok(())
}

#[wasm_bindgen]
impl Slicer {
    #[wasm_bindgen(constructor)]
    pub fn new(base: &str, materials: &str) -> Result<Slicer, JsError> {
        Ok(Slicer { base: parse(base)?, materials: parse(materials)?, next: 1, ..Default::default() })
    }

    /// Where to find the progress and the stop flag in memory
    pub fn progress_address() -> u32 {
        &raw const PROGRESS as u32
    }
    pub fn stop_address() -> u32 {
        &raw const STOP as u32
    }

    /// The printer that is shown. Others that get files too stay.
    pub fn set_printer(&mut self, json: &str) -> Result<(), JsError> {
        let s = Setup::new(&self.base, &self.materials, parse(json)?).map_err(wrong)?;
        self.setups.splice(..self.setups.len().min(1), [s]);
        Ok(())
    }
    /// Printers that get files too: `[{ printer, quality, nozzles, changes, own }]`, see `Setup::choose`. With `alike`
    /// they print the same layers, walls and infill as the one that is shown, if their nozzles are as wide.
    pub fn set_others(&mut self, json: &str, alike: bool) -> Result<(), JsError> {
        let list = parse(json)?;
        let mut others = vec![];
        for j in list.as_array().into_iter().flatten() {
            let mut s = Setup::new(&self.base, &self.materials, j["printer"].clone()).map_err(wrong)?;
            s.choose(j);
            others.push(s);
        }
        self.setups.truncate(1);
        self.setups.extend(others);
        self.alike = alike;
        Ok(())
    }
    /// Empty text keeps what was chosen. All nozzles print with the same quality.
    pub fn choose(&mut self, nozzle: usize, variant: &str, material: &str, quality: &str) {
        let Some(s) = self.setups.first_mut() else { return };
        let mut list = vec![json!({}); s.plan.nozzles.len()];
        if let Some(n) = list.get_mut(nozzle) {
            *n = json!({ "variant": variant, "material": material });
        }
        s.choose(&json!({ "quality": quality, "nozzles": list }));
    }
    /// How many nozzles are in use
    pub fn set_nozzles(&mut self, n: usize) {
        self.setups.iter_mut().take(1).for_each(|s| s.count(n));
    }
    /// The user's own changes for the printer and all its nozzles: `{ setting: value }`
    pub fn set_changes(&mut self, json: &str) -> Result<(), JsError> {
        let j = parse(json)?;
        self.setups.iter_mut().take(1).for_each(|s| s.choose(&json!({ "changes": j })));
        Ok(())
    }
    /// Those for one of its nozzles
    pub fn set_nozzle_changes(&mut self, nozzle: usize, json: &str) -> Result<(), JsError> {
        let changes = parse(json)?.as_object().cloned().unwrap_or_default();
        if let Some(own) = self.setups.first_mut().and_then(|s| s.plan.own.get_mut(nozzle)) {
            *own = changes;
        }
        Ok(())
    }

    /// Whether to add comments for a print queue: the nozzle, and the material with its colour
    pub fn note_material(&mut self, on: bool) {
        self.note = on;
    }

    /// Everything the settings screen needs, as JSON. `about`: `{}`, `{ nozzle }`, or `{ object: { nozzle, own } }`
    pub fn describe(&self, about: &str) -> Result<String, JsError> {
        let about = parse(about)?;
        let number = |j: &Json| j.as_u64().map(|n| n as usize);
        let o = &about["object"];
        let own = || o["own"].as_object().cloned().unwrap_or_default();
        let object = o.is_object().then(|| (number(&o["nozzle"]).unwrap_or(0), own()));
        self.tell(number(&about["nozzle"]), object).map(|j| j.to_string()).map_err(wrong)
    }

    fn put(&mut self, t: Thing) -> u32 {
        self.next += 1;
        self.things.insert(self.next - 1, t);
        self.next - 1
    }
    pub fn add_model(&mut self, name: &str, data: &[u8]) -> Result<u32, JsError> {
        let model = Model::load(name, data).map_err(wrong)?;
        Ok(self.put(Thing { model, name: name.into(), paint: None }))
    }
    pub fn remove_model(&mut self, id: u32) {
        self.things.remove(&id);
    }
    /// A model's triangles, nine numbers each
    pub fn triangles(&self, id: u32) -> Vec<f32> {
        self.things.get(&id).map_or(vec![], |m| m.model.corners.iter().flatten().copied().collect())
    }

    /// Makes another model like this one that can be painted.
    pub fn paintable(&mut self, id: u32) -> Result<u32, JsError> {
        let t = self.things.get(&id).ok_or_else(|| wrong("There is no such model."))?;
        if let Some(p) = &t.paint {
            let paint = Painted { at: p.at.clone(), data: p.data.clone(), ..*p };
            let (model, name) = (t.model.clone(), t.name.clone());
            return Ok(self.put(Thing { model, name, paint: Some(paint) }));
        }
        let corners = paint::split(&t.model.corners);
        let p = paint::unwrap(&corners).ok_or_else(|| wrong("This model has too many triangles to paint it."))?;
        let data = vec![0; p.width * p.height];
        let paint = Painted { at: p.at, width: p.width, height: p.height, data };
        let name = t.name.clone();
        Ok(self.put(Thing { model: Model { corners }, name, paint: Some(paint) }))
    }
    /// How wide and high its picture is
    pub fn picture_size(&self, id: u32) -> Vec<u32> {
        let p = self.things.get(&id).and_then(|t| t.paint.as_ref());
        p.map_or(vec![0, 0], |p| vec![p.width as u32, p.height as u32])
    }
    /// Where each corner of each triangle is on it, from 0 to 1
    pub fn picture_places(&self, id: u32) -> Vec<f32> {
        let p = self.things.get(&id).and_then(|t| t.paint.as_ref());
        p.map_or(vec![], |p| p.at.iter().flatten().copied().collect())
    }
    /// The painted picture: see `Painted`
    pub fn set_picture(&mut self, id: u32, data: &[u8]) {
        if let Some(p) = self.things.get_mut(&id).and_then(|t| t.paint.as_mut()) {
            p.data.clear();
            p.data.extend_from_slice(data);
            p.data.resize(p.width * p.height, 0);
        }
    }

    /// Slices `{ objects: [{ model, place, name, nozzle, own, role }], each }`, or as before only
    /// `[[model, 12 numbers of its transform], ..]`. With `each` every model gets a file of its own. Returns what is
    /// known of each file as JSON.
    pub fn slice(&mut self, job: &str) -> Result<String, JsError> {
        self.make(&parse(job)?).map(|j| j.to_string()).map_err(wrong)
    }
    pub fn gcode(&self, file: usize) -> Vec<u8> {
        self.made.get(file).map_or(vec![], |m| m.out.gcode.clone())
    }
    /// Every place the nozzle goes to, four numbers each: see `Output::path`
    pub fn path(&self, file: usize) -> Vec<f32> {
        self.made.get(file).map_or(vec![], |m| m.out.path.clone())
    }
    pub fn path_layers(&self, file: usize) -> Vec<u32> {
        self.made.get(file).map_or(vec![], |m| m.out.path_layers.clone())
    }
    /// One small file with the G-code of a print for all printers: see `gcode-pack`
    pub fn bundle(&self, group: usize) -> Vec<u8> {
        let made: Vec<&Made> = self.made.iter().filter(|m| m.group == group).collect();
        let texts: Vec<[String; 2]> = made
            .iter()
            .map(|m| {
                let s = &self.setups[m.setup];
                let nozzles: Vec<Json> =
                    s.plan.nozzles.iter().map(|c| json!({ "variant": c.variant, "material": c.material })).collect();
                let about = json!({ "printer": s.printer.json["id"], "print": self.names[group],
                    "quality": s.plan.quality, "nozzles": nozzles, "time": m.out.time.round(),
                    "filament": m.out.filament.round() });
                [s.printer.json["name"].as_str().unwrap_or("").to_string(), about.to_string()]
            })
            .collect();
        let files: Vec<gcode_pack::File> = made
            .iter()
            .zip(&texts)
            .map(|(m, [name, about])| {
                let o = &m.out;
                gcode_pack::File { name, about, gcode: &o.gcode, flow: &o.flow, areas: &o.areas }
            })
            .collect();
        gcode_pack::pack(&files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(w: f32, d: f32, h: f32) -> Vec<u8> {
        let c = |i: usize| [(i & 1) as f32 * w, (i >> 1 & 1) as f32 * d, (i >> 2) as f32 * h];
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let mut out = vec![0; 80];
        out.extend(12u32.to_le_bytes());
        for t in quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]) {
            out.extend([0; 12]);
            t.iter().flat_map(|&i| c(i)).for_each(|v| out.extend(v.to_le_bytes()));
            out.extend([0; 2]);
        }
        out
    }

    /// Needs the printers, which `cura-cli pack` puts together: see README.md.
    #[test]
    fn a_file_for_each_model_and_printer() {
        let read = |n: &str| std::fs::read_to_string(format!("../../web/data/{n}.json"));
        let Ok(base) = read("base") else { return };
        let mut s = Slicer { base: serde_json::from_str(&base).unwrap(), next: 1, ..Default::default() };
        s.materials = serde_json::from_str(&read("materials").unwrap()).unwrap();
        let printer = |n: &str| -> Json { serde_json::from_str(&read(&format!("printers/{n}")).unwrap()).unwrap() };
        s.setups.push(Setup::new(&s.base, &s.materials, printer("ultimaker_s5")).unwrap());
        assert_eq!(s.setups[0].plan.nozzles.len(), 2);
        let add = |s: &mut Slicer, d: Vec<u8>| {
            s.put(Thing { model: Model::load("a.stl", &d).unwrap(), name: "a".into(), paint: None })
        };
        let (a, b) = (add(&mut s, block(20.0, 20.0, 4.0)), add(&mut s, block(8.0, 8.0, 8.0)));
        let at = |x: f64| json!([1, 0, 0, 0, 1, 0, 0, 0, 1, x, 0, 0]);
        // As before: one file with all, the same as the engine makes of it
        let all = s.make(&json!([[a, at(-60.0)], [b, at(40.0)]])).unwrap();
        assert_eq!(all["files"].as_array().unwrap().len(), 1);
        assert_eq!(all["files"][0]["filaments"][1], 0.0);
        // Two of them, one for the second nozzle, one of them with a block that has walls of its own in it
        let job = json!({ "each": true, "objects": [
            { "model": a, "place": at(-60.0), "name": "one", "own": { "top_layers": "0" } },
            { "model": b, "place": at(-54.0), "name": "inside", "role": "change", "own": { "wall_line_count": "9" } },
            { "model": b, "place": at(60.0), "name": "two", "nozzle": 1 },
        ] });
        let r = s.make(&job).unwrap();
        let files = r["files"].as_array().unwrap();
        assert_eq!(files.iter().map(|f| f["title"].as_str().unwrap()).collect::<Vec<_>>(), ["one", "two"], "{r}");
        assert_eq!((&files[0]["filaments"][1], &files[1]["filaments"][0]), (&json!(0.0), &json!(0.0)));
        assert_eq!(files[0]["objects"], json!([0, 1]));
        assert_eq!(r["clear"], false);
        let text = |s: &Slicer, k: usize| String::from_utf8(s.gcode(k)).unwrap();
        assert!(text(&s, 1).contains(";MESH:two") && !text(&s, 1).contains(";MESH:one"));
        let with = files[0]["filaments"][0].as_f64().unwrap();
        // For other printers too, one of them too small
        s.setups.push(Setup::new(&s.base, &s.materials, printer("creality_ender3")).unwrap());
        s.setups.push(Setup::new(&s.base, &s.materials, printer("monoprice_select_mini_v2")).unwrap());
        s.setups[2]
            .choose(&json!({ "nozzles": [{ "material": "generic_abs" }], "changes": { "layer_height": "0.3" } }));
        s.alike = true;
        let r = s.make(&job).unwrap();
        let files = r["files"].as_array().unwrap();
        assert_eq!(files.len(), 6);
        assert!((files[0]["filaments"][0].as_f64().unwrap() - with).abs() < 1.0);
        assert_eq!(files.iter().filter(|f| !f["error"].is_null()).count(), 0, "{r}");
        for g in 0..2 {
            let p = s.bundle(g);
            let read = gcode_pack::Pack::new(&p).unwrap();
            let mine: Vec<&Made> = s.made.iter().filter(|m| m.group == g).collect();
            assert_eq!(read.files.len(), 3);
            for (k, m) in mine.iter().enumerate() {
                assert!(read.unpack(&p, k).unwrap() == m.out.gcode);
            }
        }
        // Painted: a seam, and a side of another colour
        s.setups.truncate(1);
        let p = s.paintable(a).unwrap();
        let t = s.things.get_mut(&p).unwrap().paint.as_mut().unwrap();
        t.data.fill(1);
        let half = t.data.len() / 2;
        t.data[half..].fill(2 << 4);
        let r = s.make(&json!({ "objects": [{ "model": p, "place": at(0.0) }] })).unwrap();
        let used = &r["files"][0]["filaments"];
        assert!(used[0].as_f64().unwrap() > 10.0 && used[1].as_f64().unwrap() > 10.0, "{r}");
        // What the settings screen shows
        let j = s.tell(None, Some((1, json!({ "wall_line_count": "9" }).as_object().unwrap().clone()))).unwrap();
        let of = |j: &Json, k: &str| j["settings"].as_array().unwrap().iter().find(|s| s["key"] == k).cloned();
        assert_eq!(of(&j, "wall_line_count").unwrap()["value"], 9);
        assert!(of(&j, "wall_line_count").unwrap()["original"].is_number());
        assert!(of(&j, "layer_height").is_none() && of(&j, "machine_width").is_none());
        s.setups[0].choose(&json!({ "own": [{}, { "wall_line_count": "5" }] }));
        let j = s.tell(Some(1), None).unwrap();
        assert_eq!(of(&j, "wall_line_count").unwrap()["value"], 5);
        assert_eq!(j["nozzles"].as_array().unwrap().len(), 2);
    }
}
