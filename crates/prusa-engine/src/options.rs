//! All settings there are, and sets of them by name: PrusaSlicer's `PrintConfigDef` and `DynamicPrintConfig`.
//!
//! What is known of each is in `options.json`, which `prusa-cli options` writes from the original's own list.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::Value as Json;

use crate::config::{Share, NOTHING};
use crate::stream::Stream;
use crate::text::{general, real, whole, Whole};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Type {
    Float,
    Int,
    Text,
    Percent,
    Share,
    Point,
    Point3,
    Bool,
    Enum,
}
impl Type {
    /// By its number among `ConfigOptionType`, with or without 0x4000 for a list
    pub fn numbered(kind: usize) -> Type {
        match kind & 0x3fff {
            1 => Type::Float,
            2 => Type::Int,
            3 => Type::Text,
            4 => Type::Percent,
            5 => Type::Share,
            6 => Type::Point,
            7 => Type::Point3,
            8 => Type::Bool,
            _ => Type::Enum,
        }
    }
}
/// Whose setting it is
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Of {
    Nothing,
    Print,
    Object,
    Region,
}
/// `ConfigOptionDef`
#[derive(Debug)]
pub struct Def {
    pub key: String,
    pub kind: Type,
    /// Whether there is one for each nozzle or the like
    pub many: bool,
    /// Whether it can say nothing
    pub nil: bool,
    pub least: Option<f64>,
    pub most: Option<f64>,
    pub label: String,
    pub full: String,
    pub about: String,
    pub unit: String,
    /// What a percentage of it is a part of
    pub over: String,
    /// Names of an `Enum` and what they stand for
    pub names: Vec<(String, i32)>,
    /// Those to choose from, and what people get to read
    pub values: Vec<(String, String)>,
    pub aliases: Vec<String>,
    /// Others that get what is given to this one
    pub shortcut: Vec<String>,
    pub of: Of,
    /// Whether it is part of a full set
    pub all: bool,
    /// Only for resin printers
    pub resin: bool,
    pub usual: Value,
}
struct Known {
    defs: BTreeMap<String, Def>,
    /// Those that a filament can have an own idea of
    retract: Vec<String>,
    /// Settings of profiles that say nothing: `print`, `filament`, `printer`, and `project`
    profiles: BTreeMap<String, Settings>,
    full: Settings,
}
/// What a setting is set to. Without `Def::many` there is one.
#[derive(Clone, Debug)]
pub enum Value {
    Nums(Vec<f64>),
    Ints(Vec<i32>),
    Texts(Vec<String>),
    Shares(Vec<Share>),
    /// 255 says nothing.
    Flags(Vec<u8>),
    Points(Vec<[f64; 2]>),
}
pub const NOTHING_TO_PUT: &str = "ConfigOptionVector::set_at(): Assigning from an empty vector";
/// Nothing as a flag
const NIL: u8 = 255;

impl PartialEq for Value {
    fn eq(&self, o: &Value) -> bool {
        let same = |a: f64, b: f64| a == b || a.is_nan() && b.is_nan();
        match (self, o) {
            (Value::Nums(a), Value::Nums(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(*a, *b)),
            (Value::Shares(a), Value::Shares(b)) => {
                let one = |(a, b): (&Share, &Share)| {
                    a.value.is_nan() && b.value.is_nan() || a.value == b.value && a.percent == b.percent
                };
                a.len() == b.len() && a.iter().zip(b).all(one)
            }
            (Value::Ints(a), Value::Ints(b)) => a == b,
            (Value::Texts(a), Value::Texts(b)) => a == b,
            (Value::Flags(a), Value::Flags(b)) => a == b,
            (Value::Points(a), Value::Points(b)) => a == b,
            _ => false,
        }
    }
}
macro_rules! each {
    ($v:expr, $l:ident => $e:expr) => {
        match $v {
            Value::Nums($l) => $e,
            Value::Ints($l) => $e,
            Value::Texts($l) => $e,
            Value::Shares($l) => $e,
            Value::Flags($l) => $e,
            Value::Points($l) => $e,
        }
    };
}
impl Value {
    pub fn len(&self) -> usize {
        each!(self, l => l.len())
    }
    /// Whether the one for a nozzle says nothing
    pub fn is_nil(&self, i: usize) -> bool {
        fn at<T>(l: &[T], i: usize) -> Option<&T> {
            l.get(i).or(l.first())
        }
        match self {
            Value::Nums(l) => at(l, i).is_some_and(|v| v.is_nan()),
            Value::Ints(l) => at(l, i) == Some(&NOTHING),
            Value::Shares(l) => at(l, i).is_some_and(|v| v.value.is_nan()),
            Value::Flags(l) => at(l, i) == Some(&NIL),
            _ => false,
        }
    }
    pub fn all_nil(&self) -> bool {
        (0..self.len()).all(|i| self.is_nil(i))
    }
    /// Only the one for a nozzle
    pub fn only(&self, i: usize) -> Value {
        macro_rules! one {
            ($($kind:ident)*) => {
                match self {
                    $(Value::$kind(l) => Value::$kind(l.get(i).or(l.first()).cloned().into_iter().collect()),)*
                }
            };
        }
        one!(Nums Ints Texts Shares Flags Points)
    }
    /// `set_at` and `resize`: puts the first of `o` at a place. Places before it that there are not get what is first here.
    pub fn put(&mut self, i: usize, o: &Value) -> Result<(), String> {
        fn put<T: Clone>(to: &mut Vec<T>, i: usize, from: &[T]) -> Result<(), String> {
            let v = from.first().ok_or(NOTHING_TO_PUT)?;
            if to.len() <= i {
                let first = to.first().unwrap_or(v).clone();
                to.resize(i + 1, first);
            }
            to[i] = v.clone();
            Ok(())
        }
        macro_rules! both {
            ($($kind:ident)*) => {
                match (self, o) {
                    $((Value::$kind(a), Value::$kind(b)) => put(a, i, b),)*
                    _ => Err("ConfigOptionVector::set_at(): Assigning an incompatible type".into()),
                }
            };
        }
        both!(Nums Ints Texts Shares Flags Points)
    }
    /// Has at least that many, with the first one for those that are new
    pub fn grow(&mut self, n: usize) -> Result<(), String> {
        fn grow<T: Clone>(l: &mut Vec<T>, n: usize) -> Result<(), String> {
            if l.len() < n {
                let first = l.first().ok_or("ConfigOptionVector::resize(): No default value provided.")?.clone();
                l.resize(n, first);
            }
            Ok(())
        }
        each!(self, l => grow(l, n))
    }
    /// `resize`: exactly that many. New ones are like the first one, or the first of `o` if there is none.
    pub fn fit(&mut self, n: usize, o: &Value) {
        if self.len() == 0 && n > 0 && o.len() > 0 {
            *self = o.only(0);
        }
        each!(self, l => l.truncate(n));
        let _ = self.grow(n);
    }
    /// `apply_override`: what a filament says, where it says something. Whether that changes anything
    pub fn override_with(&mut self, o: &Value) -> bool {
        let mut changed = false;
        for i in (0..o.len()).filter(|i| !o.is_nil(*i)) {
            let one = o.only(i);
            if i >= self.len() || self.only(i) != one {
                changed |= self.put(i, &one).and_then(|()| self.grow(o.len())).is_ok();
            }
        }
        changed
    }
}

/// `getline` with commas
fn parts(s: &str) -> impl Iterator<Item = &str> {
    let mut all: Vec<&str> = s.split(',').collect();
    if all.last() == Some(&"") {
        all.pop();
    }
    all.into_iter()
}
fn trimmed(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\u{b}')
}
/// `>>` of a stream: the number that a text begins with, after spaces
fn number(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{b}');
    let s = s.strip_prefix('+').unwrap_or(s);
    let fine = s.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    fine.then(|| real::<f64>(s.as_bytes())).flatten().map(|r| r.0)
}
fn integer(s: &str) -> Option<i32> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{b}');
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    match whole(s.strip_prefix('+').unwrap_or(s).as_bytes(), i32::MIN as i64, i32::MAX as i64) {
        Whole::Is(v) => Some(v as i32),
        _ => None,
    }
}
pub fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\r', "\\r").replace('\n', "\\n")
}
pub fn unescape(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut all = s.chars();
    while let Some(c) = all.next() {
        out.push(if c == '\\' {
            match all.next()? {
                'r' => '\r',
                'n' => '\n',
                c => c,
            }
        } else {
            c
        });
    }
    Some(out)
}
/// `escape_strings_cstyle`
pub fn escape_all(all: &[String]) -> String {
    let mut out = String::new();
    for (i, s) in all.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        if all.len() == 1 && s.is_empty() || s.contains([' ', ';', '\t', '\\', '"', '\r', '\n']) {
            out.push('"');
            out += &escape(s).replace('"', "\\\"");
            out.push('"');
        } else {
            out += s;
        }
    }
    out
}
/// `unescape_strings_cstyle`. None: something is wrong with it, and what was there before that
pub fn unescape_all(s: &str) -> (Vec<String>, bool) {
    let mut out = vec![];
    let all: Vec<char> = s.chars().collect();
    if all.is_empty() {
        return (out, true);
    }
    let mut i = 0;
    let blank = |c: char| c == ' ' || c == '\t';
    loop {
        while blank(all[i]) {
            i += 1;
            if i == all.len() {
                return (out, true);
            }
        }
        let mut one = String::new();
        if all[i] == '"' {
            i += 1;
            while i < all.len() && all[i] != '"' {
                let mut c = all[i];
                if c == '\\' {
                    i += 1;
                    let Some(next) = all.get(i) else { return (out, false) };
                    c = match next {
                        'r' => '\r',
                        'n' => '\n',
                        c => *c,
                    };
                }
                one.push(c);
                i += 1;
            }
            if i == all.len() {
                return (out, false);
            }
            i += 1;
        } else {
            while i < all.len() && all[i] != ';' {
                one.push(all[i]);
                i += 1;
            }
        }
        out.push(one);
        if i == all.len() {
            return (out, true);
        }
        while blank(all[i]) {
            i += 1;
            if i == all.len() {
                return (out, true);
            }
        }
        if all[i] != ';' {
            return (out, false);
        }
        i += 1;
        if i == all.len() {
            out.push(String::new());
            return (out, true);
        }
    }
}
const NOT_NIL: &str = "Deserializing nil into a non-nullable object";

/// `vserialize` of anything: `name` is what a number of an `Enum` is called.
pub fn texts(kind: Type, v: &Value, name: impl Fn(i32) -> String) -> Vec<String> {
    let nil = || "nil".to_string();
    let num = |v: &f64| match kind {
        _ if v.is_nan() => nil(),
        Type::Percent => general(*v) + "%",
        _ => general(*v),
    };
    let share = |v: &Share| {
        if v.value.is_nan() {
            nil()
        } else {
            general(v.value) + if v.percent { "%" } else { "" }
        }
    };
    let int = |v: &i32| match kind {
        _ if *v == NOTHING => nil(),
        Type::Enum => name(*v),
        _ => v.to_string(),
    };
    match v {
        Value::Nums(l) => l.iter().map(num).collect(),
        Value::Ints(l) => l.iter().map(int).collect(),
        Value::Texts(l) => l.clone(),
        Value::Shares(l) => l.iter().map(share).collect(),
        Value::Flags(l) => l.iter().map(|v| if *v == NIL { nil() } else { ((*v != 0) as u8).to_string() }).collect(),
        Value::Points(l) => l.iter().map(|p| format!("{},{}", general(p[0]), general(p[1]))).collect(),
    }
}
impl Def {
    /// `deserialize`. None: it is nothing that can be read
    pub fn read(&self, s: &str) -> Result<Option<Value>, String> {
        let nil = |s: &str| {
            if s != "nil" {
                Ok(false)
            } else if self.nil {
                Ok(true)
            } else {
                Err(NOT_NIL.to_string())
            }
        };
        let share = |s: &str| Share { value: number(s).unwrap_or(0.0), percent: s.contains('%') };
        if !self.many {
            return Ok(match self.kind {
                Type::Float | Type::Percent if nil(s)? => Some(Value::Nums(vec![f64::NAN])),
                Type::Float | Type::Percent => number(s).map(|v| Value::Nums(vec![v])),
                Type::Int if nil(s)? => Some(Value::Ints(vec![NOTHING])),
                Type::Int => integer(s).map(|v| Value::Ints(vec![v])),
                Type::Text => unescape(s).map(|s| Value::Texts(vec![s])),
                Type::Share => number(s).map(|_| Value::Shares(vec![share(s)])),
                Type::Bool => match s {
                    "1" => Some(Value::Flags(vec![1])),
                    "0" => Some(Value::Flags(vec![0])),
                    _ => None,
                },
                Type::Enum => self.names.iter().find(|n| n.0 == s).map(|n| Value::Ints(vec![n.1])),
                Type::Point | Type::Point3 => {
                    let all: Vec<_> = s.split([',', 'x']).map(|s| s.trim().parse::<f64>().ok()).collect();
                    let [Some(x), Some(y)] = all[..] else { return Ok(None) };
                    Some(Value::Points(vec![[x, y]]))
                }
            });
        }
        let each = parts(s).map(trimmed);
        Ok(Some(match self.kind {
            Type::Float | Type::Percent => Value::Nums(
                each.map(|s| Ok(if nil(s)? { f64::NAN } else { number(s).unwrap_or(0.0) }))
                    .collect::<Result<_, String>>()?,
            ),
            Type::Int => Value::Ints(
                each.map(|s| Ok(if nil(s)? { NOTHING } else { integer(s).unwrap_or(0) }))
                    .collect::<Result<_, String>>()?,
            ),
            Type::Share => {
                let none = Share { value: f64::NAN, percent: false };
                Value::Shares(each.map(|s| Ok(if nil(s)? { none } else { share(s) })).collect::<Result<_, String>>()?)
            }
            Type::Bool => {
                let mut out = vec![];
                for s in each {
                    out.push(match s {
                        "1" => 1,
                        "0" => 0,
                        s if nil(s)? => NIL,
                        _ => return Ok(None),
                    });
                }
                Value::Flags(out)
            }
            Type::Text => {
                let (all, fine) = unescape_all(s);
                if !fine {
                    return Ok(None);
                }
                Value::Texts(all)
            }
            Type::Enum => {
                let mut out = vec![];
                for s in each {
                    let Some(n) = self.names.iter().find(|n| n.0 == s) else {
                        if nil(s)? {
                            out.push(NOTHING);
                            continue;
                        }
                        return Ok(None);
                    };
                    out.push(n.1);
                }
                Value::Ints(out)
            }
            Type::Point | Type::Point3 => {
                let one = |s: &str| {
                    let mut p = s.split('x').map(|s| number(s).unwrap_or(0.0));
                    [p.next().unwrap_or(0.0), p.next().unwrap_or(0.0)]
                };
                Value::Points(parts(s).map(one).collect())
            }
        }))
    }
    fn name(&self, v: i32) -> String {
        self.names.iter().find(|n| n.1 == v).map_or(String::new(), |n| n.0.clone())
    }
    /// `vserialize`: each of them by itself
    pub fn each(&self, v: &Value) -> Vec<String> {
        texts(self.kind, v, |v| self.name(v))
    }
    /// `serialize`
    pub fn write(&self, v: &Value) -> String {
        match v {
            Value::Texts(l) if self.many => escape_all(l),
            Value::Texts(l) => escape(l.first().map_or("", |s| s)),
            Value::Points(_) if self.many => self.each(v).join(";").replace(',', "x").replace(';', ","),
            _ => self.each(v).join(","),
        }
    }
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let all: Json = serde_json::from_str(include_str!("options.json")).expect("options.json");
        let text = |j: &Json, key: &str| j[key].as_str().unwrap_or("").to_string();
        let texts = |j: &Json| -> Vec<String> {
            j.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect()
        };
        let mut defs = BTreeMap::new();
        for j in all["options"].as_array().into_iter().flatten() {
            let kind = j["type"].as_i64().unwrap_or(0);
            let mut names: Vec<(String, i32)> = vec![];
            for (name, v) in j["names"].as_object().into_iter().flatten() {
                names.push((name.clone(), v.as_i64().unwrap_or(0) as i32));
            }
            names.sort();
            let pair = |j: &Json| (j[0].as_str().unwrap_or("").to_string(), j[1].as_str().unwrap_or("").to_string());
            let mut d = Def {
                key: text(j, "key"),
                kind: Type::numbered(kind as usize),
                many: kind & 0x4000 != 0,
                nil: j["nil"] == true,
                least: j["min"].as_f64(),
                most: j["max"].as_f64(),
                label: text(j, "label"),
                full: text(j, "full"),
                about: text(j, "about"),
                unit: text(j, "unit"),
                over: text(j, "over"),
                names,
                values: j["values"].as_array().into_iter().flatten().map(pair).collect(),
                aliases: texts(&j["aliases"]),
                shortcut: texts(&j["shortcut"]),
                of: match j["of"].as_str() {
                    Some("print") => Of::Print,
                    Some("object") => Of::Object,
                    Some("region") => Of::Region,
                    _ => Of::Nothing,
                },
                all: j["all"] == true,
                resin: j["resin"] == true,
                usual: Value::Nums(vec![]),
            };
            if let Ok(Some(v)) = d.read(&text(j, "default")) {
                d.usual = v;
            }
            defs.insert(d.key.clone(), d);
        }
        let set = |j: &Json| {
            let mut out = Settings::default();
            for (key, v) in j.as_object().into_iter().flatten() {
                if let Some((key, d)) = defs.get_key_value(key) {
                    if let Ok(Some(v)) = d.read(v.as_str().unwrap_or("")) {
                        out.0.insert(key.clone(), v);
                    }
                }
            }
            out
        };
        let mut full = Settings::default();
        for d in defs.values().filter(|d| d.all) {
            full.0.insert(d.key.clone(), d.usual.clone());
        }
        full.apply(&set(&all["differ"]));
        let profiles = all["profiles"].as_object().into_iter().flatten().map(|(name, j)| (name.clone(), set(j)));
        Known { profiles: profiles.collect(), retract: texts(&all["retract"]), full, defs }
    })
}
/// All that are known, by name
pub fn all() -> impl Iterator<Item = &'static Def> {
    known().defs.values()
}
pub fn def(key: &str) -> Option<&'static Def> {
    known().defs.get(key)
}
/// `extruder_retract_keys`
pub fn retract_keys() -> &'static [String] {
    &known().retract
}
/// `FullPrintConfig::defaults`
pub fn full() -> &'static Settings {
    &known().full
}
/// What a profile has that says nothing: `print`, `filament` or `printer`, and `project` for what belongs to none
pub fn profile(name: &str) -> &'static Settings {
    &known().profiles[name]
}

/// `DynamicPrintConfig`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings(pub BTreeMap<String, Value>);
impl Settings {
    /// From C++, to compare: `Bytes::settings`
    pub fn unpack(s: &mut Stream) -> Settings {
        let mut out = Settings::default();
        s.list(|s| {
            let key = s.text();
            let nums = s.list(|s| Share { value: s.f64(), percent: s.flag() });
            let texts = s.list(Stream::text);
            let Some(d) = def(&key) else { return };
            let v = match d.kind {
                Type::Float | Type::Percent => Value::Nums(nums.iter().map(|n| n.value).collect()),
                Type::Int | Type::Enum => Value::Ints(nums.iter().map(|n| n.value as i32).collect()),
                Type::Text => Value::Texts(texts),
                Type::Share => Value::Shares(nums),
                Type::Point | Type::Point3 => {
                    Value::Points(nums.chunks_exact(2).map(|p| [p[0].value, p[1].value]).collect())
                }
                Type::Bool => Value::Flags(nums.iter().map(|n| n.value as u8).collect()),
            };
            out.0.insert(key, v);
        });
        out
    }
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
    /// The one there is, or what it usually is
    pub fn entry(&mut self, key: &str) -> Option<&mut Value> {
        let d = def(key)?;
        Some(self.0.entry(key.to_string()).or_insert_with(|| d.usual.clone()))
    }
    pub fn set(&mut self, key: &str, v: Value) {
        self.0.insert(key.to_string(), v);
    }
    pub fn erase(&mut self, key: &str) {
        self.0.remove(key);
    }
    pub fn apply(&mut self, o: &Settings) {
        self.0.extend(o.0.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    /// The same, but only for those there are
    pub fn apply_known(&mut self, o: &Settings) {
        for (k, v) in &mut self.0 {
            if let Some(o) = o.0.get(k) {
                v.clone_from(o);
            }
        }
    }
    pub fn some(&self, of: Of) -> Settings {
        let wanted = |k: &str| def(k).is_some_and(|d| d.of == of);
        Settings(self.0.iter().filter(|(k, _)| wanted(k)).map(|(k, v)| (k.clone(), v.clone())).collect())
    }
    pub fn nums(&self, key: &str) -> &[f64] {
        match self.0.get(key) {
            Some(Value::Nums(l)) => l,
            _ => &[],
        }
    }
    pub fn ints(&self, key: &str) -> &[i32] {
        match self.0.get(key) {
            Some(Value::Ints(l)) => l,
            _ => &[],
        }
    }
    pub fn flags(&self, key: &str) -> &[u8] {
        match self.0.get(key) {
            Some(Value::Flags(l)) => l,
            _ => &[],
        }
    }
    pub fn texts(&self, key: &str) -> &[String] {
        match self.0.get(key) {
            Some(Value::Texts(l)) => l,
            _ => &[],
        }
    }
    pub fn points(&self, key: &str) -> &[[f64; 2]] {
        match self.0.get(key) {
            Some(Value::Points(l)) => l,
            _ => &[],
        }
    }
    pub fn share(&self, key: &str) -> Share {
        match self.0.get(key) {
            Some(Value::Shares(l)) => l.first().copied().unwrap_or_default(),
            Some(Value::Nums(l)) => Share { value: l.first().copied().unwrap_or(0.0), percent: false },
            _ => Share::default(),
        }
    }
    pub fn num(&self, key: &str) -> f64 {
        self.share(key).value
    }
    pub fn int(&self, key: &str) -> i32 {
        self.ints(key).first().copied().unwrap_or(0)
    }
    pub fn yes(&self, key: &str) -> bool {
        self.flags(key).first().is_some_and(|v| *v != 0)
    }
    pub fn text(&self, key: &str) -> &str {
        self.texts(key).first().map_or("", |s| s)
    }
    /// `opt_serialize`
    pub fn write(&self, key: &str) -> String {
        self.0.get(key).zip(def(key)).map_or(String::new(), |(v, d)| d.write(v))
    }
    /// `get_abs_value`
    pub fn whole(&self, key: &str) -> f64 {
        let s = self.share(key);
        let over = def(key).map_or("", |d| &d.over);
        if !s.percent {
            s.value
        } else if over.is_empty() {
            0.0
        } else {
            s.of(self.whole(over))
        }
    }
    /// `set_deserialize_strict`
    pub fn read(&mut self, key: &str, text: &str) -> Result<(), String> {
        let Some((key, value)) = legacy(key, text) else { return Ok(()) };
        if self.read_raw(&key, &value)? {
            Ok(())
        } else {
            Err(format!("Invalid value provided for parameter {key}: {value}"))
        }
    }
    /// `set_deserialize_raw`: whether it can be read
    pub fn read_raw(&mut self, key: &str, text: &str) -> Result<bool, String> {
        let named = |key: &str| all().find(|d| d.aliases.iter().any(|a| a == key));
        let d = def(key).or_else(|| named(key)).ok_or_else(|| format!("Unknown option exception: {key}"))?;
        for other in &d.shortcut {
            if !self.read_raw(other, text)? {
                return Ok(false);
            }
        }
        if d.shortcut.is_empty() {
            let Some(v) = d.read(text)? else { return Ok(false) };
            self.0.insert(d.key.clone(), v);
        }
        Ok(true)
    }
}
/// What `lexical_cast` makes of a number that is a hundred times as large
fn percent(v: f32) -> String {
    // Nine digits, as many as a `float` can need
    let s = format!("{:.8e}", v * 100.0);
    let (digits, power) = s.split_once('e').unwrap_or((&s, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    let trim = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    let out = if (-4..9).contains(&power) {
        trim(format!("{:.*}", (8 - power).max(0) as usize, v * 100.0))
    } else {
        format!("{}e{}{:02}", trim(digits.to_string()), if power < 0 { '-' } else { '+' }, power.abs())
    };
    out + "%"
}
/// `handle_legacy`: what old profiles call something else. None: nothing that is known
fn legacy(key: &str, value: &str) -> Option<(String, String)> {
    const GONE: [&str; 35] = [
        "clip_multipart_objects",
        "duplicate_x",
        "duplicate_y",
        "gcode_arcs",
        "multiply_x",
        "multiply_y",
        "support_material_tool",
        "acceleration",
        "adjust_overhang_flow",
        "standby_temperature",
        "scale",
        "rotate",
        "duplicate",
        "duplicate_grid",
        "start_perimeters_at_concave_points",
        "start_perimeters_at_non_overhang",
        "randomize_start",
        "seal_position",
        "vibration_limit",
        "bed_size",
        "print_center",
        "g0",
        "threads",
        "pressure_advance",
        "wipe_tower_per_color_wipe",
        "serial_port",
        "serial_speed",
        "fuzzy_skin_perimeter_mode",
        "fuzzy_skin_shape",
        "wall_add_middle_threshold",
        "wall_split_middle_threshold",
        "infill_only_where_needed",
        "gcode_binary",
        "wiping_volumes_extruders",
        "support_points_minimal_distance",
    ];
    let (mut key, mut value) = (key.to_string(), value.to_string());
    let float = |s: &str| s.parse::<f32>().ok().filter(|_| !s.starts_with(char::is_whitespace));
    match &key[..] {
        "extrusion_width_ratio" | "bottom_layer_speed_ratio" | "first_layer_height_ratio" => {
            key = key.replacen("_ratio", "", 1);
            if key == "bottom_layer_speed" {
                key = "first_layer_speed".into();
            }
            match float(&value) {
                Some(v) if v != 0.0 => value = percent(v),
                Some(_) => {}
                None => value = "0".into(),
            }
        }
        "gcode_flavor" if value == "makerbot" => value = "makerware".into(),
        "gcode_flavor" if value == "marlinfirmware" => value = "marlin2".into(),
        "host_type" if value == "mainsail" => value = "moonraker".into(),
        "fill_density" if !value.contains('%') => {
            if let Some(v) = float(&value) {
                value = percent(v);
            }
        }
        "randomize_start" if value == "1" => {
            key = "seam_position".into();
            value = "random".into();
        }
        "bed_size" if !value.is_empty() => {
            key = "bed_shape".into();
            let mut p = value.split([',', 'x']).map(|s| s.trim().parse::<f64>().unwrap_or(0.0));
            let (x, y) = (general(p.next().unwrap_or(0.0)), general(p.next().unwrap_or(0.0)));
            value = format!("0x0,{x}x0,{x}x{y},0x{y}");
        }
        "perimeter_acceleration" if value == "25" => value = "0".into(),
        "infill_acceleration" if value == "50" => value = "0".into(),
        "support_material_pattern" if value == "pillars" => value = "rectilinear".into(),
        "skirt_height" if value == "-1" => {
            key = "draft_shield".into();
            value = "enabled".into();
        }
        "draft_shield" if value == "1" => value = "enabled".into(),
        "draft_shield" if value == "0" => value = "disabled".into(),
        "gcode_label_objects" if value == "1" => value = "octoprint".into(),
        "gcode_label_objects" if value == "0" => value = "disabled".into(),
        "octoprint_host" => key = "print_host".into(),
        "octoprint_cafile" => key = "printhost_cafile".into(),
        "octoprint_apikey" => key = "printhost_apikey".into(),
        "preset_name" => key = "preset_names".into(),
        "ensure_vertical_shell_thickness" => {
            if value == "1" {
                value = "enabled".into();
            } else if def(&key).is_none_or(|d| d.names.iter().all(|n| n.0 != value)) {
                value = "partial".into();
            }
        }
        _ => {}
    }
    if value == "monotonous" && ["top_fill_pattern", "bottom_fill_pattern", "fill_pattern"].contains(&&key[..]) {
        value = "monotonic".into();
    }
    (!GONE.contains(&&key[..]) && def(&key).is_some()).then_some((key, value))
}

impl Settings {
    /// `normalize_fdm`
    pub fn normal(&mut self) {
        let nozzles = self.nums("nozzle_diameter").len() as i32;
        if self.has("extruder") {
            let n = self.int("extruder");
            self.erase("extruder");
            for key in ["infill_extruder", "perimeter_extruder"].iter().filter(|_| n != 0) {
                self.0.entry(key.to_string()).or_insert(Value::Ints(vec![n]));
            }
        }
        let within = |s: &mut Settings, key: &str| {
            if s.has(key) && !(0..=nozzles).contains(&s.int(key)) {
                s.set(key, Value::Ints(vec![0]));
            }
        };
        within(self, "wipe_tower_extruder");
        if !self.has("solid_infill_extruder") && self.has("infill_extruder") {
            let n = self.int("infill_extruder");
            self.set("solid_infill_extruder", Value::Ints(vec![n]));
        }
        within(self, "bed_temperature_extruder");
        if self.yes("spiral_vase") {
            for key in ["retract_layer_change", "filament_retract_layer_change"] {
                if let Some(Value::Flags(l)) = self.entry(key) {
                    l.fill(0);
                }
            }
            self.set("perimeters", Value::Ints(vec![1]));
            self.set("top_solid_layers", Value::Ints(vec![0]));
            self.set("fill_density", Value::Nums(vec![0.0]));
        }
        for key in ["gcode_resolution", "min_bead_width", "wall_transition_length"] {
            match self.0.get_mut(key) {
                Some(Value::Nums(l)) => l.iter_mut().for_each(|v| *v = if *v < 0.001 { 0.001 } else { *v }),
                Some(Value::Shares(l)) => {
                    l.iter_mut().for_each(|v| v.value = if v.value < 0.001 { 0.001 } else { v.value })
                }
                _ => {}
            }
        }
    }
    /// A full set of settings that a print can be made with, or why not
    pub fn finish(&mut self) -> Result<(), String> {
        self.normal();
        self.set("printer_technology", Value::Ints(vec![0]));
        let mut all = full().clone();
        all.apply_known(self);
        self.apply(&all);
        all.wrong().map_or(Ok(()), Err)
    }
    /// `validate`: what is wrong with a full set
    fn wrong(&self) -> Option<String> {
        let bad = |what: &str| Some(format!("Invalid value for --{what}"));
        let say = |s: &str| Some(s.to_string());
        let any = |key: &str, f: &dyn Fn(f64) -> bool| self.nums(key).iter().any(|v| f(*v));
        let height = self.whole("layer_height");
        let few = |key: &str, least: i32| self.int(key) < least;
        if height <= 0.0 {
            return bad("layer-height");
        }
        if (height % 0.000001).abs() > 1e-4 {
            return say("--layer-height must be a multiple of print resolution");
        }
        if self.num("first_layer_height") <= 0.0 {
            return bad("first-layer-height");
        }
        if any("filament_diameter", &|v| v < 1.0) {
            return bad("filament-diameter");
        }
        if any("nozzle_diameter", &|v| v < 0.005) {
            return bad("nozzle-diameter");
        }
        for (key, name) in [
            ("perimeters", "perimeters"),
            ("top_solid_layers", "top-solid-layers"),
            ("bottom_solid_layers", "bottom-solid-layers"),
        ] {
            if few(key, 0) {
                return bad(name);
            }
        }
        if self.yes("use_firmware_retraction") {
            use crate::config::flavor::*;
            let fine = [SMOOTHIE, SPRINTER, REPRAP, MARLIN_OLD, MARLIN, MACHINEKIT, REPETIER, KLIPPER];
            if !fine.contains(&self.int("gcode_flavor")) {
                return say("--use-firmware-retraction is only supported by Marlin, Klipper, Smoothie, RepRapFirmware, Repetier and Machinekit firmware");
            }
            if self.flags("wipe").iter().any(|v| *v != 0) {
                return say("--use-firmware-retraction is not compatible with --wipe");
            }
        }
        let known = |of: &str, key: &str| {
            let name = self.write(key);
            def(of).is_some_and(|d| d.values.iter().any(|v| v.0 == name))
        };
        for (key, name) in [
            ("gcode_flavor", "gcode-flavor"),
            ("fill_pattern", "fill-pattern"),
            ("top_fill_pattern", "top-fill-pattern"),
            ("bottom_fill_pattern", "bottom-fill-pattern"),
        ] {
            if !known(key, key) {
                return bad(name);
            }
        }
        let density = self.num("fill_density");
        if (density - 100.0).abs() < 1e-4 && !known("top_fill_pattern", "fill_pattern") {
            return say("The selected fill pattern is not supposed to work at 100% density");
        }
        if few("infill_every_layers", 1) {
            return bad("infill-every-layers");
        }
        if few("skirt_height", 0) {
            return bad("skirt-height");
        }
        for (key, name) in [
            ("bridge_flow_ratio", "bridge-flow-ratio"),
            ("extruder_clearance_radius", "extruder-clearance-radius"),
            ("extruder_clearance_height", "extruder-clearance-height"),
        ] {
            if self.num(key) <= 0.0 {
                return bad(name);
            }
        }
        if any("extrusion_multiplier", &|v| v <= 0.0) {
            return bad("extrusion-multiplier");
        }
        if self.yes("spiral_vase") {
            if self.int("perimeters") > 1 {
                return say("Can't make more than one perimeter when spiral vase mode is enabled");
            }
            if few("perimeters", 1) {
                return say("Can't make less than one perimeter when spiral vase mode is enabled");
            }
            if density > 0.0 {
                return say("Spiral vase mode can only print hollow objects, so you need to set Fill density to 0");
            }
            if self.int("top_solid_layers") > 0 {
                return say("Spiral vase mode is not compatible with top solid layers");
            }
            if self.yes("support_material") || self.int("support_material_enforce_layers") > 0 {
                return say("Spiral vase mode is not compatible with support material");
            }
        }
        let widest = self.nums("nozzle_diameter").iter().fold(0.0, |a, b| if a < *b { *b } else { a });
        for what in [
            "external_perimeter",
            "perimeter",
            "infill",
            "solid_infill",
            "top_infill",
            "support_material",
            "first_layer",
        ] {
            let key = format!("{what}_extrusion_width");
            if self.share(&key).of(widest) > 10.0 * widest {
                return Some(format!("Invalid extrusion width (too large): {key}"));
            }
        }
        for (key, v) in &self.0 {
            let Some(d) = def(key) else { continue };
            if d.nil && v.all_nil() {
                continue;
            }
            let out = |v: f64| d.least.is_some_and(|l| v < l) || d.most.is_some_and(|m| v > m);
            let wrong = match v {
                Value::Nums(l) => l.iter().any(|v| out(*v)),
                Value::Ints(l) if d.kind == Type::Int => l.iter().any(|v| *v != NOTHING && out(*v as f64)),
                Value::Shares(l) if !d.many => l.iter().any(|v| out(v.value)),
                _ => false,
            };
            if wrong {
                return Some(format!("Value out of range: {key}"));
            }
        }
        None
    }
}
