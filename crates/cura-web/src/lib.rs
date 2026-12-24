//! What the web app calls: models, a printer's settings, and slicing on all cores.

#[cfg(any(target_arch = "wasm32", test))]
mod heap;
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
mod threads;

use cura_engine::gcode::Output;
use cura_engine::mesh::{Model, Transform};
use cura_engine::Placed;
use cura_settings::{Choice, Layer, Printer, Stack};
use serde_json::{json, Map, Value as Json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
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

#[wasm_bindgen]
#[derive(Default)]
pub struct Slicer {
    base: Json,
    materials: Json,
    printer: Option<Printer>,
    /// For each setting of the printer whether it changes anything
    works: Vec<bool>,
    choice: Choice,
    changes: Map<String, Json>,
    models: BTreeMap<u32, (Model, String)>,
    next: u32,
    /// Whether the G-code says what nozzle and material it is for, which Cura's does not
    note: bool,
    out: Option<Output>,
    error: String,
}

fn parse(s: &str) -> Result<Json, JsError> {
    serde_json::from_str(s).map_err(|e| JsError::new(&e.to_string()))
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

    pub fn set_printer(&mut self, json: &str) -> Result<(), JsError> {
        let p = Printer::new(&self.base, parse(json)?).map_err(|e| JsError::new(&e))?;
        self.works = p.definition.feeding(&cura_engine::cfg::read());
        self.choice = p.default_choice();
        self.printer = Some(p);
        Ok(())
    }
    /// Empty text keeps what was chosen.
    pub fn choose(&mut self, variant: &str, material: &str, quality: &str) {
        for (to, from) in [
            (&mut self.choice.variant, variant),
            (&mut self.choice.material, material),
            (&mut self.choice.quality, quality),
        ] {
            if !from.is_empty() {
                *to = from.into();
            }
        }
    }
    /// The user's own changes: `{ setting: value }`
    pub fn set_changes(&mut self, json: &str) -> Result<(), JsError> {
        self.changes = parse(json)?.as_object().cloned().unwrap_or_default();
        Ok(())
    }

    /// Whether to add comments for a print queue: the nozzle, and the material with its colour
    pub fn note_material(&mut self, on: bool) {
        self.note = on;
    }

    /// What to say about changed settings that this port does not know yet
    fn idle(&self, settings: &Map<String, Json>) -> Option<String> {
        let d = &self.printer.as_ref()?.definition;
        let codes: String =
            ["machine_start_gcode", "machine_end_gcode"].iter().filter_map(|k| settings[*k].as_str()).collect();
        let idle: Vec<&str> = d
            .settings
            .iter()
            .zip(&self.works)
            .filter(|(s, works)| !**works && self.changes.contains_key(&s.key) && !codes.contains(&s.key))
            .map(|(s, _)| s.label.as_str())
            .collect();
        (!idle.is_empty()).then(|| format!("Not ported yet, so without effect: {}.", idle.join(", ")))
    }

    fn material(&self) -> Json {
        let list = self.materials.as_array();
        list.and_then(|l| l.iter().find(|m| m["id"] == self.choice.material.as_str())).cloned().unwrap_or(json!({}))
    }
    fn with_stack<T>(&self, f: impl FnOnce(&Printer, &Stack, &Stack) -> T) -> Result<T, String> {
        let p = self.printer.as_ref().ok_or("No printer is chosen.")?;
        let profiles = p.profiles(&self.choice, &self.material())?;
        let user = Layer::from_json(&Json::Object(self.changes.clone()))?;
        let plain = Stack::new(&p.definition, profiles.iter().collect());
        let stack = Stack::new(&p.definition, std::iter::once(&user).chain(&profiles).collect());
        Ok(f(p, &stack, &plain))
    }

    /// Everything the settings screen needs, as JSON.
    pub fn describe(&self) -> Result<String, JsError> {
        self.with_stack(|p, stack, plain| {
            let d = &p.definition;
            let settings: Vec<Json> = d
                .settings
                .iter()
                .zip(&self.works)
                .filter(|(s, _)| s.category != "command_line_settings" && s.kind != "category")
                .map(|(s, works)| {
                    let value = stack.get(&s.key).map(|v| v.to_json()).unwrap_or(Json::Null);
                    let mut o = json!({
                        "key": s.key, "label": s.label, "about": s.description, "kind": s.kind, "unit": s.unit,
                        "category": s.category, "depth": s.depth, "value": value, "enabled": stack.enabled(&s.key),
                    });
                    if !works {
                        o["idle"] = json!(true);
                    }
                    if !s.options.is_empty() {
                        o["options"] = s.options.iter().map(|(k, v)| json!([k, v])).collect();
                    }
                    for (k, v) in [("min", stack.minimum(&s.key)), ("max", stack.maximum(&s.key))] {
                        if let Some(v) = v.filter(|v| v.is_finite()) {
                            o[k] = json!(v);
                        }
                    }
                    if self.changes.contains_key(&s.key) {
                        o["original"] = plain.get(&s.key).map(|v| v.to_json()).unwrap_or(Json::Null);
                    }
                    o
                })
                .collect();
            let j = &p.json;
            let names = |k: &str, id: &str| -> Json {
                j[k].as_array().into_iter().flatten().map(|v| json!([v[id], v["name"]])).collect()
            };
            json!({
                "printer": { "id": j["id"], "name": j["name"], "maker": j["manufacturer"], "extruders": j["extruders"] },
                "variants": names("variants", "name"), "variants_name": j["variants_name"],
                "qualities": names("qualities", "type"),
                "exclude_materials": j["exclude_materials"],
                "choice": { "variant": self.choice.variant, "material": self.choice.material, "quality": self.choice.quality },
                "categories": d.categories.iter().filter(|c| c.key != "command_line_settings")
                    .map(|c| json!([c.key, c.label])).collect::<Vec<_>>(),
                "settings": settings,
            })
            .to_string()
        })
        .map_err(|e| JsError::new(&e))
    }

    pub fn add_model(&mut self, name: &str, data: &[u8]) -> Result<u32, JsError> {
        let m = Model::load(name, data).map_err(|e| JsError::new(&e))?;
        let id = self.next;
        self.next += 1;
        self.models.insert(id, (m, name.into()));
        Ok(id)
    }
    pub fn remove_model(&mut self, id: u32) {
        self.models.remove(&id);
    }
    /// A model's triangles, nine numbers each
    pub fn triangles(&self, id: u32) -> Vec<f32> {
        self.models.get(&id).map_or(vec![], |m| m.0.corners.iter().flatten().copied().collect())
    }

    /// Slices `placed`, `[[model, 12 numbers of its transform], ..]`. Returns a summary as JSON.
    pub fn slice(&mut self, placed: &str) -> Result<String, JsError> {
        self.out = None;
        PROGRESS.store(0, Ordering::Relaxed);
        let placed = parse(placed)?;
        let mut models = vec![];
        for p in placed.as_array().into_iter().flatten() {
            let id = p[0].as_u64().unwrap_or(0) as u32;
            let mut place: Transform = [0.0; 12];
            for (i, v) in place.iter_mut().enumerate() {
                *v = p[1][i].as_f64().unwrap_or(0.0);
            }
            if let Some((model, name)) = self.models.get(&id) {
                models.push(Placed { model, place, name: name.clone(), own: Map::new(), paint: None });
            }
        }
        let (mut settings, _) = self.with_stack(|_, s, _| s.all()).map_err(|e| JsError::new(&e))?;
        settings.insert("comment_material".into(), self.note.into());
        for (to, from) in [("filament_type", "type"), ("filament_colour", "color")] {
            settings.insert(to.into(), self.material()[from].clone());
        }
        let all = cura_engine::cfg::Settings::one(settings.clone());
        let out = cura_engine::slice(&models, &all, &|p, _| {
            // Threads report out of order; the bar must not go back.
            PROGRESS.fetch_max(p.to_bits(), Ordering::Relaxed);
            STOP.load(Ordering::Relaxed) == 0
        })
        .map_err(|e| JsError::new(&e))?;
        let mut warnings = out.warnings.clone();
        warnings.extend(self.idle(&settings));
        let density = self.material()["density"].as_f64().unwrap_or(1.24);
        let d = settings["material_diameter"].as_f64().unwrap_or(1.75) / 2.0;
        let summary = json!({
            "time": out.time, "layers": out.layers, "filament": out.filament, "times": out.time_by_feature,
            "grams": out.filament * d * d * std::f64::consts::PI / 1000.0 * density,
            "bytes": out.gcode.len(), "warnings": warnings,
        });
        self.out = Some(out);
        Ok(summary.to_string())
    }
    pub fn gcode(&self) -> Vec<u8> {
        self.out.as_ref().map_or(vec![], |o| o.gcode.clone())
    }
    /// Every place the nozzle goes to, four numbers each: see `Output::path`
    pub fn path(&self) -> Vec<f32> {
        self.out.as_ref().map_or(vec![], |o| o.path.clone())
    }
    pub fn path_layers(&self) -> Vec<u32> {
        self.out.as_ref().map_or(vec![], |o| o.path_layers.clone())
    }
    pub fn last_error(&self) -> String {
        self.error.clone()
    }
}
