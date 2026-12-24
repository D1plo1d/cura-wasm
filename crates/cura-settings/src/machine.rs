//! The settings of a printer with all its nozzles and models, worked out the way Cura does: `GlobalStack`,
//! `ExtruderStack`, `PerObjectContainerStack`, `CuraFormulaFunctions` and `StartSliceJob`.

use crate::formula::{eval, Scope};
use crate::{Layer, Printer, Source, Value};
use serde_json::{Map, Value as Json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Whose value is asked for
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Who {
    /// The whole printer's
    Printer,
    Nozzle(u8),
    /// One of the models
    Object(u16),
}

/// The profiles of one nozzle, the user's changes first
#[derive(Default, Clone)]
pub struct Nozzle {
    pub user: Layer,
    pub quality: Layer,
    pub material: Layer,
    pub variant: Layer,
    /// What start code can name besides settings
    pub notes: Map<String, Json>,
}

/// The settings that a model has of its own, and the nozzle that prints it
#[derive(Default, Clone)]
pub struct Object {
    pub nozzle: usize,
    pub changes: Layer,
}

pub struct Machine<'a> {
    pub printer: &'a Printer,
    /// The user's changes and the quality profile, as far as they are for the whole printer
    pub user: Layer,
    pub general: Layer,
    pub nozzles: Vec<Nozzle>,
    pub objects: Vec<Object>,
    known: RefCell<HashMap<Node, Value>>,
    missing: RefCell<Vec<Node>>,
    /// The settings of the printer that are being worked out from those of its nozzles
    resolving: RefCell<HashSet<u16>>,
}

/// `PropertyEvaluationContext`: who asked first, and which nozzle that led to
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Context {
    root: Who,
    position: Option<i8>,
    original: Option<i8>,
    /// `evaluate_from_container_index`: as if the user had changed nothing
    default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum How {
    /// `getProperty`
    Full,
    /// The same without `resolve`
    Unresolved,
    /// `getRawProperty`, worked out
    Raw,
    /// And without the user's changes
    Default,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Node {
    who: Who,
    key: u16,
    context: Option<Context>,
    how: How,
}

/// Something else has to be worked out first: it is in `missing`.
struct Later;
type Now<T> = Result<T, Later>;

/// All that the engine gets
#[derive(Default, Debug, Clone)]
pub struct Sent {
    pub global: Map<String, Json>,
    pub nozzles: Vec<Map<String, Json>>,
    /// Settings that are looked up at a certain nozzle
    pub limit: Vec<(String, usize)>,
    pub objects: Vec<Map<String, Json>>,
}

/// Where a formula looks up its names
struct View<'m, 'a> {
    machine: &'m Machine<'a>,
    owner: Who,
    context: Option<Context>,
}

/// `createContextForDefaultValueEvaluation`
fn plain(root: Who) -> Context {
    Context { root, position: None, original: None, default: true }
}

impl View<'_, '_> {
    fn node(&self, key: usize) -> Node {
        let who = self.context.map_or(self.owner, |c| c.root);
        Node { who, key: key as u16, context: self.context, how: How::Full }
    }
    fn wait<T>(&self, v: Now<T>) -> Result<T, String> {
        v.map_err(|_| String::new())
    }
    fn default(&self) -> bool {
        self.context.is_some_and(|c| c.default)
    }
    fn index(&self, key: &str) -> Result<usize, String> {
        self.machine.printer.definition.index.get(key).copied().ok_or_else(|| format!("no setting {key}"))
    }
}

impl Scope for View<'_, '_> {
    fn setting(&self, key: &str) -> Result<Value, String> {
        match self.wait(self.machine.need(self.node(self.index(key)?)))? {
            Value::None => Err(format!("{key} has no value")),
            v => Ok(v),
        }
    }
    fn nozzle(&self, n: &Value, key: &str, default: bool) -> Result<Value, String> {
        let k = self.index(key)?;
        let count = self.machine.nozzles.len() as i64;
        let n = match (n.num().ok_or("not a number")? as i64, n) {
            // -1 as a word counts from the end, as a number it is the first: as in the original.
            (i, Value::Str(_)) if i < 0 => i + count,
            (i, _) => i,
        };
        let n = if (0..count).contains(&n) { n } else { 0 };
        let how = if default || self.default() { How::Default } else { How::Raw };
        let v = self.wait(self.machine.need(Node { who: Who::Nozzle(n as u8), key: k as u16, context: None, how }))?;
        Ok(match v {
            Value::Str(s) => Value::Str(s.to_lowercase()),
            v => v,
        })
    }
    fn nozzles(&self, key: &str) -> Result<Vec<Value>, String> {
        let key = self.index(key)? as u16;
        let how = if self.default() { How::Default } else { How::Raw };
        let all = (0..self.machine.nozzles.len()).map(|n| Node { who: Who::Nozzle(n as u8), key, context: None, how });
        let all: Vec<_> = all.map(|n| self.machine.need(n)).collect();
        let mut out = vec![];
        for v in all {
            match self.wait(v)? {
                Value::None => {}
                v => out.push(v),
            }
        }
        if out.is_empty() {
            out.push(self.resolved(&self.machine.printer.definition.settings[key as usize].key)?);
        }
        Ok(out)
    }
    fn resolved(&self, key: &str) -> Result<Value, String> {
        let key = self.index(key)? as u16;
        let context = self.default().then_some(plain(Who::Printer));
        self.wait(self.machine.need(Node { who: Who::Printer, key, context, how: How::Full }))
    }
    fn first_with(&self, key: &str, in_material: bool) -> Option<usize> {
        let all = &self.machine.nozzles;
        if in_material {
            return all.iter().position(|n| n.material.has(key)).or(Some(0));
        }
        let i = self.index(key).ok()?;
        (0..all.len()).find(|&n| match self.machine.raw(Who::Nozzle(n as u8), i, false) {
            Some((Source::Value(Value::Str(s)), true)) => {
                Value::read(s, &self.machine.printer.definition.settings[i].kind).truthy()
            }
            Some((Source::Value(v), _)) => v.truthy(),
            other => other.is_some(),
        })
    }
}

impl<'a> Machine<'a> {
    pub fn new(printer: &'a Printer, user: Layer, general: Layer, nozzles: Vec<Nozzle>) -> Machine<'a> {
        Machine {
            printer,
            user,
            general,
            nozzles,
            objects: vec![],
            known: Default::default(),
            missing: Default::default(),
            resolving: Default::default(),
        }
    }
    pub fn with_objects(self, objects: Vec<Object>) -> Machine<'a> {
        Machine { objects, ..self }
    }

    /// `getRawProperty` for a value, and whether it comes from a profile. Those only have text.
    fn raw(&self, who: Who, i: usize, default: bool) -> Option<(&Source, bool)> {
        let d = &self.printer.definition;
        let key = &d.settings[i].key;
        let own = |f: &'a crate::Fields| f.get("value").or(f.get("default_value")).map(|s| (s, false));
        let of = |l: &'_ Layer| l.0.contains_key(key);
        match who {
            Who::Object(o) => {
                let o = &self.objects[o as usize];
                o.changes.0.get(key).map(|s| (s, true)).or_else(|| self.raw(Who::Nozzle(o.nozzle as u8), i, default))
            }
            Who::Nozzle(n) => {
                let l = &self.nozzles[n as usize];
                let user = (!default).then_some(&l.user);
                let found = user
                    .into_iter()
                    .chain([&l.quality, &l.material, &l.variant])
                    .find(|l| of(l))
                    .map(|l| (&l.0[key], true));
                let train = self.printer.trains.get(n as usize).and_then(|t| t.fields.get(&i));
                found.or_else(|| train.and_then(own)).or_else(|| self.raw(Who::Printer, i, default))
            }
            Who::Printer => {
                if !d.global[i] {
                    return None;
                }
                let user = (!default).then_some(&self.user);
                let found = user.into_iter().chain([&self.general]).find(|l| of(l)).map(|l| (&l.0[key], true));
                found.or_else(|| own(&d.fields[i]))
            }
        }
    }

    /// `settable_per_extruder`
    fn per_nozzle(&self, who: Who, i: usize) -> bool {
        let d = &self.printer.definition;
        let n = match who {
            Who::Printer => return d.settings[i].per_extruder,
            Who::Nozzle(n) => n as usize,
            Who::Object(o) => self.objects[o as usize].nozzle,
        };
        match self.printer.trains.get(n) {
            Some(t) if t.fields.contains_key(&i) => !t.shared.contains(&i),
            _ => d.settings[i].per_extruder,
        }
    }

    /// `limit_to_extruder`, -1 for none
    fn limit(&self, who: Who, i: usize, context: Option<Context>) -> Now<i8> {
        let n = match who {
            Who::Printer => None,
            Who::Nozzle(n) => Some(n as usize),
            Who::Object(o) => Some(self.objects[o as usize].nozzle),
        };
        let own = n.and_then(|n| self.printer.trains.get(n)).and_then(|t| t.fields.get(&i));
        match own.unwrap_or(&self.printer.definition.fields[i]).get("limit_to_extruder") {
            Some(s) => Ok(self.run(s, who, context)?.num().unwrap_or(-1.0) as i8),
            None => Ok(-1),
        }
    }

    /// `SettingFunction.__call__`
    fn run(&self, s: &Source, owner: Who, context: Option<Context>) -> Now<Value> {
        let e = match s {
            Source::Value(v) => return Ok(v.clone()),
            Source::Formula(e) => e,
        };
        let view = View { machine: self, owner, context };
        let index = &self.printer.definition.index;
        let mut all = true;
        e.lookups(&mut |n| {
            if let Some(&i) = index.get(n) {
                all &= self.need(view.node(i)).is_ok();
            }
        });
        if !all {
            return Err(Later);
        }
        let v = eval(e, &view);
        if !self.missing.borrow().is_empty() {
            return Err(Later);
        }
        // What cannot be worked out is zero, also where a profile only left out the quotes around a word.
        Ok(v.unwrap_or(Value::Num(0.0)))
    }

    fn need(&self, mut n: Node) -> Now<Value> {
        if n.who == Who::Printer && n.how == How::Full && self.resolving.borrow().contains(&n.key) {
            n.how = How::Unresolved;
        }
        if let Some(v) = self.known.borrow().get(&n) {
            return Ok(v.clone());
        }
        self.missing.borrow_mut().push(n);
        Err(Later)
    }

    fn step(&self, n: Node) -> Now<Value> {
        let d = &self.printer.definition;
        let i = n.key as usize;
        let default = n.how == How::Default || n.context.is_some_and(|c| c.default);
        let raw = |who: Who, context: Option<Context>| match self.raw(who, i, default) {
            Some((Source::Value(Value::Str(s)), true)) => Ok(Value::read(s, &d.settings[i].kind)),
            Some((s, _)) => self.run(s, who, context),
            None => Ok(Value::None),
        };
        if matches!(n.how, How::Raw | How::Default) {
            return raw(n.who, default.then(|| plain(n.who)));
        }
        let ask = |who: Who, context: Option<Context>| self.need(Node { who, key: n.key, context, how: How::Full });
        let there = |p: i8| p >= 0 && (p as usize) < self.nozzles.len();
        match n.who {
            Who::Printer => {
                if !d.global[i] {
                    return Ok(Value::None);
                }
                if n.how == How::Full && !self.user.has(&d.settings[i].key) {
                    if let Some(r) = d.fields[i].get("resolve") {
                        match self.run(r, n.who, n.context)? {
                            Value::None => {}
                            v => return Ok(v),
                        }
                    }
                }
                let p = self.limit(n.who, i, n.context)?;
                if there(p) && d.settings[i].per_extruder {
                    match ask(Who::Nozzle(p as u8), n.context)? {
                        Value::None => {}
                        v => return Ok(v),
                    }
                }
                raw(n.who, n.context)
            }
            Who::Nozzle(k) => {
                if !self.per_nozzle(n.who, i) {
                    return ask(Who::Printer, n.context);
                }
                let mut c =
                    n.context.unwrap_or(Context { root: n.who, position: None, original: None, default: false });
                let p = match c.position {
                    Some(p) => p,
                    None => self.limit(n.who, i, Some(c))?,
                };
                c.position = Some(p);
                if there(p) && p as u8 != k {
                    match ask(Who::Nozzle(p as u8), Some(c))? {
                        Value::None => {}
                        v => return Ok(v),
                    }
                }
                if n.context != Some(c) {
                    return ask(n.who, Some(c));
                }
                raw(n.who, Some(c))
            }
            Who::Object(o) => {
                let mut c =
                    n.context.unwrap_or(Context { root: n.who, position: None, original: None, default: false });
                if !self.objects[o as usize].changes.has(&d.settings[i].key) {
                    let mut p = self.limit(n.who, i, Some(c))?;
                    if p == -1 {
                        p = c.original.unwrap_or(-1);
                    }
                    if there(p) {
                        c.original.get_or_insert(p);
                        if self.per_nozzle(n.who, i) {
                            match ask(Who::Nozzle(p as u8), Some(c))? {
                                Value::None => {}
                                v => return Ok(v),
                            }
                        }
                    }
                }
                raw(n.who, Some(c))
            }
        }
    }

    /// Works out a value and whatever its formula looks up, the innermost first. Formulas lead from one to the next up
    /// to forty times, and simply following them takes more stack than an iPhone gives a worker.
    fn find(&self, first: Node) -> Value {
        let mut todo = vec![first];
        let mut begun: HashSet<Node> = HashSet::new();
        while let Some(&n) = todo.last() {
            if self.known.borrow().contains_key(&n) {
                todo.pop();
                continue;
            }
            begun.insert(n);
            let resolves = n.who == Who::Printer && n.how == How::Full;
            let marked = resolves && self.resolving.borrow_mut().insert(n.key);
            match self.step(n) {
                Ok(v) => {
                    self.known.borrow_mut().insert(n, v);
                    todo.pop();
                    if resolves {
                        self.resolving.borrow_mut().remove(&n.key);
                    }
                }
                Err(Later) => {
                    for m in std::mem::take(&mut *self.missing.borrow_mut()) {
                        // What needs itself comes to nothing.
                        if begun.contains(&m) && todo.contains(&m) {
                            self.known.borrow_mut().insert(m, Value::Num(0.0));
                        } else {
                            todo.push(m);
                        }
                    }
                }
            }
            let _ = marked;
        }
        self.known.borrow()[&first].clone()
    }

    /// The value as Cura has it, without looking at what kind it should be
    fn value(&self, who: Who, i: usize) -> Value {
        self.find(Node { who, key: i as u16, context: None, how: How::Full })
    }

    pub fn get(&self, who: Who, key: &str) -> Result<Value, String> {
        let d = &self.printer.definition;
        let i = *d.index.get(key).ok_or_else(|| format!("no setting {key}"))?;
        Ok(self.value(who, i).coerce(&d.settings[i].kind))
    }

    fn field(&self, who: Who, key: &str, field: &str) -> Option<Value> {
        let i = *self.printer.definition.index.get(key)?;
        let own = match who {
            Who::Nozzle(n) => self.printer.trains.get(n as usize).and_then(|t| t.fields.get(&i)),
            _ => None,
        };
        let s = own.unwrap_or(&self.printer.definition.fields[i]).get(field)?;
        loop {
            match self.run(s, who, None) {
                Ok(v) => return Some(v),
                Err(Later) => {
                    let all = std::mem::take(&mut *self.missing.borrow_mut());
                    all.into_iter().for_each(|n| {
                        self.find(n);
                    });
                }
            }
        }
    }
    pub fn enabled(&self, who: Who, key: &str) -> bool {
        self.field(who, key, "enabled").is_none_or(|v| v.truthy())
    }
    pub fn minimum(&self, who: Who, key: &str) -> Option<f64> {
        self.field(who, key, "minimum_value")?.num()
    }
    pub fn maximum(&self, who: Who, key: &str) -> Option<f64> {
        self.field(who, key, "maximum_value")?.num()
    }

    /// `StartSliceJob`: what the engine gets to know
    pub fn send(&self) -> Sent {
        let d = &self.printer.definition;
        let mut out = Sent::default();
        let json = |who: Who, i: usize| self.value(who, i).coerce(&d.settings[i].kind).to_json();
        let all = 0..d.settings.len();
        for i in all.clone().filter(|&i| d.global[i] && d.settings[i].kind != "category") {
            out.global.insert(d.settings[i].key.clone(), json(Who::Printer, i));
            if d.fields[i].contains_key("limit_to_extruder") {
                let v = loop {
                    match self.limit(Who::Printer, i, None) {
                        Ok(v) => break v,
                        Err(Later) => {
                            let all = std::mem::take(&mut *self.missing.borrow_mut());
                            all.into_iter().for_each(|n| {
                                self.find(n);
                            });
                        }
                    }
                };
                if v >= 0 {
                    out.limit.push((d.settings[i].key.clone(), v as usize));
                }
            }
        }
        // Printers whose own G-code heats them up do not need more of that.
        let code = out.global.get("machine_start_gcode").and_then(Json::as_str).unwrap_or("").to_string();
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
            if out.global.contains_key(key) && names.iter().any(|n| mentions(&code, n)) {
                out.global.insert(key.into(), false.into());
            }
        }
        let rename = |m: &mut Map<String, Json>, to: &str, from: &str| {
            if let Some(v) = m.get(from).cloned() {
                m.insert(to.into(), v);
            }
        };
        rename(&mut out.global, "print_bed_temperature", "material_bed_temperature");
        let whole = self.printer.json["nozzle_offsetting"].as_bool().unwrap_or(true);
        out.global.insert("nozzle_offsetting_for_disallowed_areas".into(), whole.into());
        for (n, own) in self.nozzles.iter().enumerate() {
            let who = Who::Nozzle(n as u8);
            let mut m = Map::new();
            for i in all.clone().filter(|&i| d.settings[i].kind != "category") {
                let train = self.printer.trains.get(n).is_some_and(|t| t.fields.contains_key(&i));
                if (train || d.global[i]) && (self.per_nozzle(who, i) || d.global[i] && d.settings[i].per_extruder) {
                    m.insert(d.settings[i].key.clone(), json(who, i));
                }
            }
            rename(&mut m, "print_temperature", "material_print_temperature");
            rename(&mut m, "travel_speed", "speed_travel");
            m.extend(own.notes.clone());
            out.nozzles.push(m);
        }
        for (n, o) in self.objects.iter().enumerate() {
            let mut m = Map::new();
            for i in d.depending(o.changes.0.keys().map(String::as_str)) {
                m.insert(d.settings[i].key.clone(), json(Who::Object(n as u16), i));
            }
            m.insert("extruder_nr".into(), o.nozzle.into());
            out.objects.push(m);
        }
        out
    }
}

/// Whether G-code uses a setting, as `{name}` or `{name, extruder}`, outside of comments
fn mentions(code: &str, name: &str) -> bool {
    code.lines().map(|l| l.split(';').next().unwrap_or("")).any(|l| {
        l.split('{').skip(1).filter_map(|p| p.split_once('}')).any(|(p, _)| {
            p.strip_prefix(name).is_some_and(|rest| {
                rest.is_empty()
                    || rest.strip_prefix(',').is_some_and(|r| {
                        let r = r.strip_prefix(char::is_whitespace).unwrap_or(r);
                        !r.is_empty() && r.chars().all(|c| c.is_alphanumeric() || c == '_')
                    })
            })
        })
    })
}
