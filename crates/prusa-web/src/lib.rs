//! What the web app calls, under the same names as in crates/cura-web, so that a page can use either slicer. What the calls do is
//! in crates/prusa-engine/src/slicer.rs.

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
mod threads;

use js_sys::{Array, Date, Float64Array, Reflect, Uint8Array};
use prusa_engine::file::{Made, When};
use prusa_engine::slicer;
use serde_json::{json, Value as Json};
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static HEAP: web_heap::Heap = web_heap::Heap;

fn parse(s: &str) -> Result<Json, JsError> {
    serde_json::from_str(s).map_err(|e| JsError::new(&e.to_string()))
}
fn wrong(e: String) -> JsError {
    JsError::new(if e.is_empty() { "Something went wrong." } else { &e })
}
/// The time here and in UTC, and something to begin dice with
fn now() -> (When, u64) {
    let d = Date::new_0();
    let utc = [d.get_utc_month() + 1, d.get_utc_date(), d.get_utc_hours(), d.get_utc_minutes(), d.get_utc_seconds()];
    let here = [d.get_month() + 1, d.get_date(), d.get_hours(), d.get_minutes(), d.get_seconds()];
    let all = |year: u32, rest: [u32; 5]| {
        let [m, d, h, min, s] = rest;
        [year, m, d, h, min, s].map(|v| v as i32)
    };
    (When { utc: all(d.get_utc_full_year(), utc), here: all(d.get_full_year(), here) }, (d.get_time() / 1000.0) as u64)
}

#[wasm_bindgen]
pub struct Slicer {
    own: slicer::Slicer,
    /// How large the picture of the model is that was made paintable last
    size: Vec<u32>,
}

impl Default for Slicer {
    fn default() -> Slicer {
        Slicer::new()
    }
}
impl Slicer {
    fn call(&mut self, name: &str, args: &Json) -> Result<Json, JsError> {
        self.own.call(name, args).map_err(wrong)
    }
    fn of<T>(&self, file: usize, f: impl Fn(&Made) -> &Vec<T>) -> Vec<T>
    where
        T: Clone,
    {
        self.own.made(file).map_or(vec![], |m| f(m).clone())
    }
    fn about(&mut self, group: usize) -> Result<Vec<(usize, [String; 2])>, JsError> {
        let all = self.call("bundle", &json!(group))?;
        let one = |j: &Json| {
            let name = j["name"].as_str().unwrap_or("").to_string();
            (j["file"].as_u64().unwrap_or(0) as usize, [name, j["about"].to_string()])
        };
        Ok(all.as_array().into_iter().flatten().map(one).collect())
    }
}

#[wasm_bindgen]
impl Slicer {
    /// Its settings and materials are part of it, so what is given is left alone.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Slicer {
        let mut own = slicer::Slicer::new();
        own.now = Some(now);
        Slicer { own, size: vec![0, 0] }
    }

    /// Where to find the progress and the stop flag in memory
    pub fn progress_address() -> u32 {
        &raw const slicer::PROGRESS as u32
    }
    pub fn stop_address() -> u32 {
        &raw const slicer::STOP as u32
    }

    pub fn set_printer(&mut self, json: &str) -> Result<(), JsError> {
        self.call("printer", &parse(json)?).map(drop)
    }
    pub fn set_others(&mut self, json: &str) -> Result<(), JsError> {
        self.call("others", &parse(json)?).map(drop)
    }
    pub fn choose(&mut self, nozzle: usize, variant: &str, material: &str, quality: &str) -> Result<(), JsError> {
        let all = json!({"nozzle": nozzle, "variant": variant, "material": material, "quality": quality});
        self.call("choose", &all).map(drop)
    }
    pub fn printers(&mut self, keys: &str) -> Result<String, JsError> {
        self.call("printers", &parse(keys)?).map(|j| j.to_string())
    }
    pub fn set_nozzles(&mut self, n: usize) -> Result<(), JsError> {
        self.call("nozzles", &json!(n)).map(drop)
    }
    pub fn set_changes(&mut self, json: &str) -> Result<(), JsError> {
        self.call("changes", &parse(json)?).map(drop)
    }
    pub fn set_nozzle_changes(&mut self, nozzle: usize, json: &str) -> Result<(), JsError> {
        let all = json!({"nozzle": nozzle, "changes": parse(json)?});
        self.call("nozzleChanges", &all).map(drop)
    }
    /// Its G-code says so already.
    pub fn note_material(&mut self, _on: bool) {}
    pub fn describe(&mut self, about: &str) -> Result<String, JsError> {
        self.call("describe", &parse(about)?).map(|j| j.to_string())
    }

    pub fn add_model(&mut self, name: &str, data: &[u8]) -> Result<u32, JsError> {
        self.own.add(name, data).map_err(wrong)
    }
    pub fn add_painted(&mut self, name: &str, corners: &[f32], places: &[f32], width: usize, height: usize) -> u32 {
        self.own.add_painted(name, corners, places, width, height)
    }
    pub fn remove_model(&mut self, id: u32) -> Result<(), JsError> {
        self.call("remove", &json!(id)).map(drop)
    }
    pub fn triangles(&self, id: u32) -> Vec<f32> {
        self.own.triangles(id)
    }
    pub fn paintable(&mut self, id: u32) -> Result<u32, JsError> {
        let made = self.call("paintable", &json!(id))?;
        let [id, width, height] = ["id", "width", "height"].map(|k| made[k].as_u64().unwrap_or(0) as u32);
        self.size = vec![width, height];
        Ok(id)
    }
    pub fn picture_size(&self, _id: u32) -> Vec<u32> {
        self.size.clone()
    }
    pub fn picture_places(&self, id: u32) -> Vec<f32> {
        self.own.places(id)
    }
    pub fn set_picture(&mut self, id: u32, data: &[u8]) {
        self.own.paint(id, data);
    }

    pub fn slice(&mut self, job: &str) -> Result<String, JsError> {
        self.call("slice", &parse(job)?).map(|j| j.to_string())
    }
    pub fn gcode(&self, file: usize) -> Vec<u8> {
        self.of(file, |m| &m.gcode)
    }
    /// The G-code as text, also where the file is a binary one
    pub fn text(&self, file: usize) -> Vec<u8> {
        self.of(file, |m| if m.text.is_empty() { &m.gcode } else { &m.text })
    }
    pub fn path(&self, file: usize) -> Vec<f32> {
        self.of(file, |m| &m.path)
    }
    pub fn path_layers(&self, file: usize) -> Vec<u32> {
        self.of(file, |m| &m.path_layers)
    }
    pub fn parts(&mut self, group: usize) -> Result<String, JsError> {
        let all = self.about(group)?.into_iter();
        let list = all.map(|(k, [name, about])| json!({"file": k, "name": name, "about": about}));
        Ok(json!(list.collect::<Vec<_>>()).to_string())
    }
    /// Only the Cura port knows these. Packs get smaller with them.
    pub fn flow(&self, _file: usize) -> Vec<f64> {
        vec![]
    }
    pub fn areas(&self, _file: usize) -> Vec<f64> {
        vec![]
    }
    pub fn bundle(&mut self, group: usize) -> Result<Vec<u8>, JsError> {
        let all = self.about(group)?;
        let gcode = |k: usize| self.own.made(k).map_or(&[][..], |m| if m.text.is_empty() { &m.gcode } else { &m.text });
        let files: Vec<gcode_pack::File> = all
            .iter()
            .map(|(k, [name, about])| gcode_pack::File { name, about, gcode: gcode(*k), flow: &[], areas: &[] })
            .collect();
        Ok(gcode_pack::pack(&files))
    }
    /// Files of any slicer in one: a list of `{ name, about, gcode, flow, areas }`
    pub fn pack(parts: &Array) -> Vec<u8> {
        struct Part {
            text: [String; 2],
            gcode: Vec<u8>,
            flow: Vec<(usize, f64)>,
            areas: Vec<f64>,
        }
        let part = |p: JsValue| {
            let get = |k: &str| Reflect::get(&p, &k.into()).unwrap_or(JsValue::UNDEFINED);
            let numbers = |k: &str| Float64Array::new(&get(k)).to_vec();
            Part {
                text: ["name", "about"].map(|k| get(k).as_string().unwrap_or_default()),
                gcode: Uint8Array::new(&get("gcode")).to_vec(),
                flow: numbers("flow").as_chunks().0.iter().map(|[at, v]| (*at as usize, *v)).collect(),
                areas: numbers("areas"),
            }
        };
        let all: Vec<Part> = parts.iter().map(part).collect();
        let files: Vec<gcode_pack::File> = all
            .iter()
            .map(|p| gcode_pack::File {
                name: &p.text[0],
                about: &p.text[1],
                gcode: &p.gcode,
                flow: &p.flow,
                areas: &p.areas,
            })
            .collect();
        gcode_pack::pack(&files)
    }
}
