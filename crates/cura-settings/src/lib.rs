//! Cura's settings: the definitions of `fdmprinter.def.json`, the printers that inherit from
//! it, and the profiles stacked on top, resolved to the values the engine slices with.

pub mod formula;
pub mod value;

use formula::{eval, parse, Expr, Scope};
use serde_json::{Map, Value as Json};
use std::cell::{Cell, RefCell};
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
const FIELDS: [&str; 7] =
    ["default_value", "value", "resolve", "enabled", "minimum_value", "maximum_value", "maximum_value_warning"];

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
}

/// All settings with one printer's changes applied.
pub struct Definition {
    pub settings: Vec<Setting>,
    pub categories: Vec<Category>,
    index: HashMap<String, usize>,
    fields: Vec<Fields>,
}

fn text(j: &Json, k: &str) -> String {
    j[k].as_str().unwrap_or("").to_string()
}

impl Definition {
    pub fn new(base: &Json) -> Result<Definition, String> {
        let mut d = Definition { settings: vec![], categories: vec![], index: HashMap::new(), fields: vec![] };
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
                options: s["options"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or(k).to_string()))
                    .collect(),
            });
            self.fields.push(Fields::new());
            self.apply_one(self.settings.len() - 1, s)?;
            self.walk(&s["children"], category, depth + 1)?;
        }
        Ok(())
    }

    fn apply_one(&mut self, i: usize, j: &Json) -> Result<(), String> {
        for f in FIELDS {
            if let Some(v) = j.get(f) {
                // Only `default_value` is always plain; the others hold a formula when they are text.
                let s = source(v, f != "default_value").map_err(|e| format!("{} {f}: {e}", self.settings[i].key))?;
                self.fields[i].insert(f, s);
            }
        }
        if let Some(o) = j.get("options").and_then(Json::as_object) {
            self.settings[i].options =
                o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or(k).to_string())).collect();
        }
        Ok(())
    }

    /// Applies the `overrides` of a printer or extruder definition.
    pub fn apply(&mut self, overrides: &Json) -> Result<(), String> {
        for (key, o) in overrides.as_object().into_iter().flatten() {
            if let Some(&i) = self.index.get(key) {
                self.apply_one(i, o)?;
            }
        }
        Ok(())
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

    pub fn find(&self, key: &str) -> Option<&Setting> {
        self.index.get(key).map(|&i| &self.settings[i])
    }
}

/// A printer's definition with profiles on top. The first layer wins.
pub struct Stack<'a> {
    pub definition: &'a Definition,
    pub layers: Vec<&'a Layer>,
    known: RefCell<Vec<Option<Value>>>,
    depth: Cell<usize>,
    /// The settings whose `resolve` is being worked out
    resolving: RefCell<Vec<usize>>,
}

impl<'a> Stack<'a> {
    pub fn new(definition: &'a Definition, layers: Vec<&'a Layer>) -> Stack<'a> {
        let known = RefCell::new(vec![None; definition.settings.len()]);
        Stack { definition, layers, known, depth: Cell::new(0), resolving: Default::default() }
    }

    fn resolve(&self, s: &Source) -> Result<Value, String> {
        match s {
            Source::Value(v) => Ok(v.clone()),
            // Some profiles leave out the quotes around a plain word.
            Source::Formula(e) => match &**e {
                Expr::Name(n) if !self.definition.index.contains_key(n) && !n.starts_with("math.") => {
                    Ok(Value::Str(n.clone()))
                }
                e => eval(e, self),
            },
        }
    }

    pub fn get(&self, key: &str) -> Result<Value, String> {
        let i = *self.definition.index.get(key).ok_or_else(|| format!("no setting {key}"))?;
        if let Some(v) = &self.known.borrow()[i] {
            return Ok(v.clone());
        }
        if self.depth.get() == 0 {
            self.prepare(vec![i]);
        }
        self.work_out(i)
    }

    fn work_out(&self, i: usize) -> Result<Value, String> {
        if let Some(v) = &self.known.borrow()[i] {
            return Ok(v.clone());
        }
        let s = &self.definition.settings[i];
        if self.depth.get() > 30 {
            return Err(format!("{} depends on itself", s.key));
        }
        self.depth.set(self.depth.get() + 1);
        let v = self.compute(i, &s.key);
        self.depth.set(self.depth.get() - 1);
        let v = v?.coerce(&s.kind);
        if !self.resolving.borrow().contains(&i) {
            self.known.borrow_mut()[i] = Some(v.clone());
        }
        Ok(v)
    }

    /// Works out `todo` and whatever their formulas look up, the innermost first. Formulas lead from one to the next
    /// up to forty times, and simply following them takes more stack than an iPhone gives a worker.
    fn prepare(&self, mut todo: Vec<usize>) {
        let d = self.definition;
        let mut seen = vec![false; d.settings.len()];
        while let Some(&i) = todo.last() {
            if self.known.borrow()[i].is_some() {
                todo.pop();
            } else if std::mem::replace(&mut seen[i], true) {
                todo.pop();
                // What fails here fails again when it is asked for, and says why then.
                let _ = self.work_out(i);
            } else if let Some(s) = self.layers.iter().find_map(|l| l.0.get(&d.settings[i].key)) {
                self.sources(s, &seen, &mut todo);
            } else {
                let f = &d.fields[i];
                for s in ["resolve", "value"].iter().filter_map(|k| f.get(k)) {
                    self.sources(s, &seen, &mut todo);
                }
            }
        }
    }

    /// Adds the settings that a formula looks up, and that nobody has looked at yet.
    fn sources(&self, s: &Source, seen: &[bool], todo: &mut Vec<usize>) {
        if let Source::Formula(e) = s {
            e.names(&mut |n| todo.extend(self.definition.index.get(n).filter(|&&k| !seen[k])));
        }
    }

    fn compute(&self, i: usize, key: &str) -> Result<Value, String> {
        if let Some(s) = self.layers.iter().find_map(|l| l.0.get(key)) {
            return self.resolve(s);
        }
        let f = &self.definition.fields[i];
        let main = f.get("value").or(f.get("default_value"));
        // A setting of the whole printer is worked out from its extruders' values.
        // Where the formula for that asks for the setting itself, it means those.
        let within = self.resolving.borrow().contains(&i);
        if let (false, false, Some(r)) = (within, self.definition.settings[i].per_extruder, f.get("resolve")) {
            self.resolving.borrow_mut().push(i);
            let v = self.resolve(r);
            self.resolving.borrow_mut().pop();
            if v.is_ok() {
                return v;
            }
        }
        match main {
            Some(s) => self.resolve(s),
            None => Ok(Value::None),
        }
    }

    fn field(&self, key: &str, field: &str) -> Option<Value> {
        let i = *self.definition.index.get(key)?;
        let s = self.definition.fields[i].get(field)?;
        let mut todo = vec![];
        self.sources(s, &vec![false; self.definition.settings.len()], &mut todo);
        self.prepare(todo);
        self.resolve(s).ok()
    }

    pub fn enabled(&self, key: &str) -> bool {
        self.field(key, "enabled").is_none_or(|v| v.truthy())
    }

    pub fn minimum(&self, key: &str) -> Option<f64> {
        self.field(key, "minimum_value")?.num()
    }

    pub fn maximum(&self, key: &str) -> Option<f64> {
        self.field(key, "maximum_value")?.num()
    }

    /// Every setting's value; those that cannot be worked out are listed with the reason.
    pub fn all(&self) -> (Map<String, Json>, Vec<String>) {
        let mut out = Map::new();
        let mut bad = vec![];
        for s in &self.definition.settings {
            match self.get(&s.key) {
                Ok(v) => {
                    out.insert(s.key.clone(), v.to_json());
                }
                Err(e) => bad.push(format!("{}: {e}", s.key)),
            }
        }
        // Printers whose own G-code heats them up do not need more of that: `StartSliceJob`.
        let code = out.get("machine_start_gcode").and_then(Json::as_str).unwrap_or("").to_string();
        let bed = ["material_bed_temperature", "material_bed_temperature_layer_0"];
        let nozzle = [
            "material_print_temperature",
            "material_print_temperature_layer_0",
            "default_material_print_temperature",
            "material_initial_print_temperature",
            "material_final_print_temperature",
            "material_standby_temperature",
            "print_temperature",
        ];
        for (key, names) in [("material_bed_temp_prepend", &bed[..]), ("material_print_temp_prepend", &nozzle[..])] {
            if out.contains_key(key) && names.iter().any(|n| mentions(&code, n)) {
                out.insert(key.into(), false.into());
            }
        }
        (out, bad)
    }
}

/// Whether G-code uses a setting, as `{name}` or `{name, extruder}`, outside of comments
fn mentions(code: &str, name: &str) -> bool {
    code.lines().map(|l| l.split(';').next().unwrap_or("")).any(|l| {
        l.split('{').skip(1).filter_map(|p| p.split_once('}')).any(|(p, _)| {
            p.strip_prefix(name).is_some_and(|rest| {
                rest.is_empty() || rest.strip_prefix(',').is_some_and(|r| !r.trim_start().contains(char::is_whitespace))
            })
        })
    })
}

impl Scope for Stack<'_> {
    fn setting(&self, key: &str) -> Result<Value, String> {
        self.get(key)
    }
}

/// A printer as packed by `cura-cli pack`, with everything that can be chosen for it.
pub struct Printer {
    pub definition: Definition,
    pub json: Json,
}

/// What the user chose.
#[derive(Default, Clone)]
pub struct Choice {
    pub variant: String,
    pub material: String,
    pub quality: String,
}

impl Printer {
    pub fn new(base: &Json, json: Json) -> Result<Printer, String> {
        let mut definition = Definition::new(base)?;
        definition.apply(&json["overrides"])?;
        definition.apply(&json["extruder"])?;
        Ok(Printer { definition, json })
    }

    pub fn default_choice(&self) -> Choice {
        let j = &self.json;
        let first = |k: &str| j[k].as_array().and_then(|a| a.first()).map_or(String::new(), |v| text(v, "name"));
        let has = |k: &str, n: &str| j[k].as_array().is_some_and(|a| a.iter().any(|v| v["name"] == n));
        let variant = text(j, "preferred_variant");
        Choice {
            variant: if has("variants", &variant) { variant } else { first("variants") },
            material: j["preferred_material"].as_str().unwrap_or("generic_pla").into(),
            quality: j["preferred_quality"].as_str().unwrap_or("normal").into(),
        }
    }

    /// The profiles under the user's own changes, first wins. `material` is its entry in the
    /// materials file.
    pub fn profiles(&self, c: &Choice, material: &Json) -> Result<Vec<Layer>, String> {
        let j = &self.json;
        let mut out = vec![];
        let kind = format!("generic_{}", text(material, "type").to_lowercase());
        let mut general = None;
        for q in j["qualities"].as_array().into_iter().flatten().filter(|q| q["type"] == c.quality.as_str()) {
            general = q.get("values");
            let fits = |p: &&Json, m: &str| {
                (p["variant"].is_null() || p["variant"] == c.variant.as_str())
                    && (p["material"].is_null() || p["material"] == m)
            };
            let list = q["for"].as_array().map_or(&[][..], |v| v);
            // The material's own profile, or else the generic one of its kind.
            if let Some(p) = list.iter().find(|p| fits(p, &c.material)).or_else(|| list.iter().find(|p| fits(p, &kind)))
            {
                out.push(Layer::from_json(&p["values"])?);
            }
        }
        let mut m = Layer::from_json(&material["values"])?;
        if let Some(own) = j["id"].as_str().and_then(|id| material["machines"].get(id)) {
            for (k, v) in own.as_object().into_iter().flatten() {
                m.set_text(k, v)?;
            }
        }
        m.0.insert("material_type".into(), Source::Value(Value::Str(text(material, "type"))));
        m.0.insert("material_brand".into(), Source::Value(Value::Str(text(material, "brand"))));
        out.push(m);
        if let Some(v) = j["variants"].as_array().into_iter().flatten().find(|v| v["name"] == c.variant.as_str()) {
            out.push(Layer::from_json(&v["values"])?);
        }
        if let Some(g) = general {
            out.push(Layer::from_json(g)?);
        }
        Ok(out)
    }
}
