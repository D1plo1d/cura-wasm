//! Cura's settings: the definitions of `fdmprinter.def.json`, the printers that inherit from
//! it, and the profiles stacked on top, resolved to the values the engine slices with.

pub mod formula;
mod machine;
pub mod value;

use formula::{parse, Expr};
pub use machine::{Machine, Nozzle, Object, Sent, Who};
use serde_json::{Map, Value as Json};
use std::collections::HashMap;
pub use value::Value;

/// One setting, as `fdmprinter.def.json` describes it.
pub struct Setting {
    pub key: String,
    pub label: String,
    pub description: String,
    pub kind: String,
    pub unit: String,
    pub category: String,
    pub depth: usize,
    pub per_extruder: bool,
    pub per_object: bool,
    pub options: Vec<(String, String)>,
}

pub struct Category {
    pub key: String,
    pub label: String,
}

#[derive(Clone, Debug)]
enum Source {
    Value(Value),
    Formula(std::rc::Rc<Expr>),
}

type Fields = HashMap<&'static str, Source>;

/// The attributes of a setting that can be a formula.
const FIELDS: [&str; 8] = [
    "default_value",
    "value",
    "resolve",
    "enabled",
    "minimum_value",
    "maximum_value",
    "maximum_value_warning",
    "limit_to_extruder",
];

/// A profile: some settings' values or formulas, by key.
#[derive(Default, Clone)]
pub struct Layer(HashMap<String, Source>);

fn source(j: &Json, formula: bool) -> Result<Source, String> {
    Ok(match j {
        Json::String(s) if formula => Source::Formula(std::rc::Rc::new(parse(s)?)),
        j => Source::Value(Value::from_json(j)),
    })
}

impl Layer {
    /// Reads `[values]` of a Cura profile, where a formula starts with `=`.
    pub fn from_json(j: &Json) -> Result<Layer, String> {
        let mut l = Layer::default();
        for (k, v) in j.as_object().into_iter().flatten() {
            l.set_text(k, v)?;
        }
        Ok(l)
    }

    fn set_text(&mut self, k: &str, v: &Json) -> Result<(), String> {
        let s = match v {
            Json::String(s) if s.starts_with('=') => {
                source(&Json::String(s[1..].trim().into()), true).map_err(|e| format!("{k}: {e}"))?
            }
            v => Source::Value(Value::from_json(v)),
        };
        self.0.insert(k.into(), s);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn has(&self, k: &str) -> bool {
        self.0.contains_key(k)
    }
}

/// All settings with one printer's changes applied.
pub struct Definition {
    pub settings: Vec<Setting>,
    pub categories: Vec<Category>,
    index: HashMap<String, usize>,
    fields: Vec<Fields>,
    /// Whether the printer knows it, or only its extruders
    global: Vec<bool>,
}

/// What an extruder defines itself. That comes before all that the printer says.
#[derive(Default)]
pub struct Train {
    fields: HashMap<usize, Fields>,
    /// Those that an extruder cannot have a value of its own for
    shared: Vec<usize>,
}

fn read_fields(to: &mut Fields, j: &Json) -> Result<(), String> {
    for f in FIELDS {
        if let Some(v) = j.get(f) {
            // Only `default_value` is always plain; the others hold a formula when they are text.
            to.insert(f, source(v, f != "default_value").map_err(|e| format!("{f}: {e}"))?);
        }
    }
    Ok(())
}

fn text(j: &Json, k: &str) -> String {
    j[k].as_str().unwrap_or("").to_string()
}

impl Definition {
    pub fn new(base: &Json) -> Result<Definition, String> {
        let mut d =
            Definition { settings: vec![], categories: vec![], index: HashMap::new(), fields: vec![], global: vec![] };
        for (key, c) in base["settings"].as_object().ok_or("no settings")? {
            d.categories.push(Category { key: key.clone(), label: text(c, "label") });
            d.walk(&c["children"], key, 0)?;
        }
        Ok(d)
    }

    fn walk(&mut self, j: &Json, category: &str, depth: usize) -> Result<(), String> {
        for (key, s) in j.as_object().into_iter().flatten() {
            self.index.insert(key.clone(), self.settings.len());
            self.settings.push(Setting {
                key: key.clone(),
                label: text(s, "label"),
                description: text(s, "description"),
                kind: text(s, "type"),
                unit: text(s, "unit"),
                category: category.into(),
                depth,
                per_extruder: s["settable_per_extruder"].as_bool().unwrap_or(true),
                per_object: s["settable_per_mesh"].as_bool().unwrap_or(true),
                options: s["options"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or(k).to_string()))
                    .collect(),
            });
            self.fields.push(Fields::new());
            let global = s["extruders_only"] != true;
            self.global.push(global);
            if global {
                self.apply_one(self.settings.len() - 1, s)?;
            } else {
                self.fields.last_mut().unwrap().insert("default_value", Source::Value(Value::None));
            }
            self.walk(&s["children"], category, depth + 1)?;
        }
        Ok(())
    }

    fn apply_one(&mut self, i: usize, j: &Json) -> Result<(), String> {
        read_fields(&mut self.fields[i], j).map_err(|e| format!("{} {e}", self.settings[i].key))?;
        if let Some(p) = j["settable_per_extruder"].as_bool() {
            self.settings[i].per_extruder = p;
        }
        if let Some(p) = j["settable_per_mesh"].as_bool() {
            self.settings[i].per_object = p;
        }
        if let Some(o) = j.get("options").and_then(Json::as_object) {
            self.settings[i].options =
                o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or(k).to_string())).collect();
        }
        Ok(())
    }

    /// Applies the `overrides` of a printer's definition.
    pub fn apply(&mut self, overrides: &Json) -> Result<(), String> {
        for (key, o) in overrides.as_object().into_iter().flatten() {
            match self.index.get(key) {
                Some(&i) if self.global[i] => self.apply_one(i, o)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// An extruder: what `fdmextruder.def.json` says, and the changes of the one at hand
    pub fn train(&self, plain: &Json, overrides: &Json) -> Result<Train, String> {
        let mut t = Train::default();
        for (key, o) in [plain, overrides].into_iter().filter_map(Json::as_object).flatten() {
            // Changes to anything else are passed over, as in the original.
            let Some(&i) = self.index.get(key).filter(|_| plain.get(key).is_some()) else { continue };
            read_fields(t.fields.entry(i).or_default(), o).map_err(|e| format!("{key} {e}"))?;
            if let Some(per) = o["settable_per_extruder"].as_bool() {
                t.shared.retain(|&k| k != i);
                if !per {
                    t.shared.push(i);
                }
            }
        }
        Ok(t)
    }

    /// Which settings have a say in the ones of `read`: those themselves, and what their formulas look up.
    pub fn feeding(&self, read: &[&str]) -> Vec<bool> {
        let mut fed = vec![false; self.settings.len()];
        let mut next: Vec<usize> = read.iter().filter_map(|k| self.index.get(*k).copied()).collect();
        while let Some(i) = next.pop() {
            if std::mem::replace(&mut fed[i], true) {
                continue;
            }
            for f in ["value", "resolve"] {
                if let Some(Source::Formula(e)) = self.fields[i].get(f) {
                    e.names(&mut |n| next.extend(self.index.get(n).copied()));
                }
            }
        }
        fed
    }

    /// Those of `keys` and all whose value or nozzle follows from them: `_addRelations`
    fn depending<'k>(&self, keys: impl Iterator<Item = &'k str>) -> Vec<usize> {
        let mut out: Vec<usize> = keys.filter_map(|k| self.index.get(k).copied()).collect();
        if out.is_empty() {
            return out;
        }
        let mut used: Vec<Vec<usize>> = vec![vec![]; self.settings.len()];
        for (i, f) in self.fields.iter().enumerate() {
            for s in ["value", "limit_to_extruder"].iter().filter_map(|k| f.get(k)) {
                if let Source::Formula(e) = s {
                    e.names(&mut |n| self.index.get(n).into_iter().for_each(|&k| used[k].push(i)));
                }
            }
        }
        let mut k = 0;
        while k < out.len() {
            for &i in &used[out[k]] {
                if !out.contains(&i) {
                    out.push(i);
                }
            }
            k += 1;
        }
        out.sort();
        out
    }

    pub fn find(&self, key: &str) -> Option<&Setting> {
        self.index.get(key).map(|&i| &self.settings[i])
    }
}

/// A printer as packed by `cura-cli pack`, with everything that can be chosen for it.
pub struct Printer {
    pub definition: Definition,
    trains: Vec<Train>,
    pub json: Json,
}

/// What the user chose for a nozzle. All of them print with the same quality.
#[derive(Default, Clone, Debug)]
pub struct Choice {
    pub variant: String,
    pub material: String,
}

/// Everything the user chose: what goes for the whole printer and all nozzles, for one of them, and for one model.
#[derive(Default, Clone, Debug)]
pub struct Plan {
    pub quality: String,
    pub nozzles: Vec<Choice>,
    pub changes: Map<String, Json>,
    /// By nozzle
    pub own: Vec<Map<String, Json>>,
    /// The nozzle that prints a model, and what is different for it
    pub objects: Vec<(usize, Map<String, Json>)>,
}

impl Printer {
    /// The printer as it comes, with this many nozzles or its usual number of them
    pub fn plan(&self, nozzles: Option<usize>, materials: &Json) -> Plan {
        let (most, usual) = self.nozzles();
        let n = nozzles.map_or(usual, |n| n.clamp(1, most));
        Plan { quality: self.default_quality(), nozzles: vec![self.default_choice(materials); n], ..Default::default() }
    }

    pub fn machine(&self, plan: &Plan, materials: &Json) -> Result<Machine<'_>, String> {
        let none = Json::Null;
        let find = |id: &str| materials.as_array().and_then(|l| l.iter().find(|m| m["id"] == id)).unwrap_or(&none);
        let mut nozzles = vec![];
        for c in &plan.nozzles {
            nozzles.push(self.profiles(c, &plan.quality, find(&c.material))?);
        }
        let mut user = Layer::default();
        for (k, v) in &plan.changes {
            if self.definition.find(k).is_some_and(|s| s.per_extruder) {
                nozzles.iter_mut().try_for_each(|n| n.user.set_text(k, v))?;
            } else {
                user.set_text(k, v)?;
            }
        }
        for (n, own) in nozzles.iter_mut().zip(&plan.own) {
            own.iter().try_for_each(|(k, v)| n.user.set_text(k, v))?;
        }
        let mut general = self.general(&plan.quality)?;
        for k in ["machine_extruder_count", "extruders_enabled_count"] {
            general.0.entry(k.into()).or_insert(Source::Value(Value::Num(nozzles.len() as f64)));
        }
        let objects = plan.objects.iter().map(|(n, own)| {
            let nozzle = (*n).min(nozzles.len() - 1);
            Layer::from_json(&Json::Object(own.clone())).map(|changes| Object { nozzle, changes })
        });
        let objects = objects.collect::<Result<_, _>>()?;
        Ok(Machine::new(self, user, general, nozzles).with_objects(objects))
    }

    pub fn new(base: &Json, json: Json) -> Result<Printer, String> {
        let mut definition = Definition::new(base)?;
        definition.apply(&json["overrides"])?;
        let list = json["trains"].as_array().map_or(&[Json::Null][..], |v| v);
        let trains = list.iter().map(|t| definition.train(&base["extruder"], t)).collect::<Result<_, _>>()?;
        Ok(Printer { definition, trains, json })
    }

    /// How many nozzles it can have, and how many it has unless told otherwise
    pub fn nozzles(&self) -> (usize, usize) {
        let i = self.definition.index.get("machine_extruder_count");
        let n = match i.and_then(|&i| {
            let f = &self.definition.fields[i];
            f.get("value").or(f.get("default_value"))
        }) {
            Some(Source::Value(v)) => v.num().unwrap_or(1.0) as usize,
            _ => 1,
        };
        (self.trains.len(), n.clamp(1, self.trains.len()))
    }

    pub fn default_choice(&self, materials: &Json) -> Choice {
        let j = &self.json;
        let list = || materials.as_array().into_iter().flatten().filter_map(|m| m["id"].as_str());
        let out = j["exclude_materials"].as_array();
        let good = |id: &str| list().any(|m| m == id) && !out.is_some_and(|o| o.iter().any(|m| m == id));
        // Colours are left out of the materials, but some printers prefer one.
        let material = j["preferred_material"].as_str().unwrap_or("generic_pla");
        let plain = material.rsplit_once('_').map_or(String::new(), |m| m.0.to_lowercase());
        let some = [material, &plain, "generic_pla"].into_iter().chain(list()).find(|id| good(id));
        let material = some.unwrap_or(material).to_string();
        let first = |k: &str| j[k].as_array().and_then(|a| a.first()).map_or(String::new(), |v| text(v, "name"));
        let has = |k: &str, n: &str| j[k].as_array().is_some_and(|a| a.iter().any(|v| v["name"] == n));
        let variant = text(j, "preferred_variant");
        Choice { variant: if has("variants", &variant) { variant } else { first("variants") }, material }
    }
    pub fn default_quality(&self) -> String {
        self.json["preferred_quality"].as_str().unwrap_or("normal").into()
    }

    fn quality(&self, quality: &str) -> Option<&Json> {
        self.json["qualities"].as_array().into_iter().flatten().rfind(|q| q["type"] == quality)
    }

    /// The part of a quality profile that is for the whole printer
    pub fn general(&self, quality: &str) -> Result<Layer, String> {
        self.quality(quality).map_or(Ok(Layer::default()), |q| Layer::from_json(&q["values"]))
    }

    /// The profiles for one nozzle under the user's own changes. `material` is its entry in the materials file.
    pub fn profiles(&self, c: &Choice, quality: &str, material: &Json) -> Result<Nozzle, String> {
        let j = &self.json;
        let mut out = Nozzle::default();
        let kind = format!("generic_{}", text(material, "type").to_lowercase());
        if let Some(q) = self.quality(quality) {
            let fits = |p: &&Json, m: &str| {
                (p["variant"].is_null() || p["variant"] == c.variant.as_str())
                    && (p["material"].is_null() || p["material"] == m)
            };
            let list = q["for"].as_array().map_or(&[][..], |v| v);
            // The material's own profile, or else the generic one of its kind.
            if let Some(p) = list.iter().find(|p| fits(p, &c.material)).or_else(|| list.iter().find(|p| fits(p, &kind)))
            {
                out.quality = Layer::from_json(&p["values"])?;
            }
        }
        out.material = Layer::from_json(&material["values"])?;
        if let Some(own) = j["id"].as_str().and_then(|id| material["machines"].get(id)) {
            for (k, v) in own.as_object().into_iter().flatten() {
                out.material.set_text(k, v)?;
            }
        }
        if let Some(v) = j["variants"].as_array().into_iter().flatten().find(|v| v["name"] == c.variant.as_str()) {
            out.variant = Layer::from_json(&v["values"])?;
        }
        for (k, from) in [
            ("material_type", "type"),
            ("material_brand", "brand"),
            ("filament_type", "type"),
            ("filament_colour", "color"),
        ] {
            out.notes.insert(k.into(), material[from].clone());
        }
        Ok(out)
    }
}
