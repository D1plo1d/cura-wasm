//! Makes PrusaSlicer's vendor profiles into a file for each printer: what `PresetBundle` does with them, and then only what the page
//! needs.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;

use prusa_engine::codes::{truth, Named, Opt, Words};
use prusa_engine::options::{full, profile, unescape_all, Settings, Value};
use serde_json::{json, Map, Value as Json};

type Out<T> = Result<T, String>;
/// A section of a file, with its lines in order
#[derive(Clone, Default)]
struct Section(Vec<(String, String)>);
impl Section {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|l| l.0 == key).map(|l| &l.1[..])
    }
}
type File = Vec<(String, Section)>;

fn read(path: &str) -> Out<File> {
    let s = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out: File = vec![];
    for (n, l) in s.lines().enumerate().map(|(n, l)| (n + 1, l.trim())) {
        if l.is_empty() || l.starts_with([';', '#']) {
            continue;
        }
        if let Some(l) = l.strip_prefix('[') {
            let name = l.split(']').next().unwrap_or(l).trim();
            out.push((name.into(), Section::default()));
            continue;
        }
        let (key, v) = l.split_once('=').ok_or_else(|| format!("{path}, line {n}: there is no ="))?;
        let to = &mut out.last_mut().ok_or_else(|| format!("{path}, line {n}: it is in no section"))?.1 .0;
        to.push((key.trim().into(), v.trim().into()));
    }
    Ok(out)
}
fn sorted(j: &Json) -> Json {
    match j {
        Json::Object(m) => {
            let all: BTreeMap<&String, Json> = m.iter().map(|(k, v)| (k, sorted(v))).collect();
            Json::Object(all.into_iter().map(|(k, v)| (k.clone(), v)).collect())
        }
        Json::Array(l) => Json::Array(l.iter().map(sorted).collect()),
        j => j.clone(),
    }
}
/// `merge_json`
fn merged(below: &str, above: &str) -> String {
    fn patch(to: &mut Json, with: &Json) {
        let Json::Object(with) = with else {
            *to = with.clone();
            return;
        };
        if !to.is_object() {
            *to = json!({});
        }
        if let Json::Object(to) = to {
            for (k, v) in with {
                if v.is_null() {
                    to.shift_remove(k);
                } else {
                    patch(to.entry(k.clone()).or_insert(Json::Null), v);
                }
            }
        }
    }
    if below.is_empty() || above.is_empty() {
        return format!("{below}{above}");
    }
    match (serde_json::from_str::<Json>(below), serde_json::from_str::<Json>(above)) {
        (Ok(mut a), Ok(b)) if a.is_object() && b.is_object() => {
            patch(&mut a, &b);
            sorted(&a).to_string()
        }
        _ => above.into(),
    }
}
/// `flatten_configbundle_hierarchy`: what each profile of a kind says with all that it inherits
fn flat(file: &File, kind: &str) -> BTreeMap<String, Section> {
    let named = |s: &String| s.strip_prefix(kind)?.strip_prefix(':').filter(|n| !n.is_empty()).map(String::from);
    let mut all: BTreeMap<String, Section> = BTreeMap::new();
    for (name, s) in file.iter().filter_map(|(n, s)| Some((named(n)?, s))) {
        all.entry(name).or_insert_with(|| s.clone());
    }
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, s) in &all {
        let (from, _) = unescape_all(s.get("inherits").unwrap_or(""));
        let from: Vec<String> = from.into_iter().filter(|n| all.contains_key(n)).collect();
        from.iter().for_each(|p| children.entry(p.clone()).or_default().push(name.clone()));
        parents.insert(name.clone(), from);
    }
    all.values_mut().for_each(|s| s.0.retain(|l| l.0 != "inherits"));
    let mut left: BTreeMap<&str, usize> = parents.iter().map(|(n, p)| (&n[..], p.len())).collect();
    let mut next: VecDeque<&str> = left.iter().filter(|l| *l.1 == 0).map(|l| *l.0).collect();
    while let Some(name) = next.pop_front() {
        let mut own = all[name].clone();
        for (key, v) in parents[name].iter().rev().flat_map(|p| &all[p].0).filter(|l| l.0 != "renamed_from") {
            match own.0.iter_mut().find(|l| l.0 == *key) {
                None => own.0.push((key.clone(), v.clone())),
                Some(l) if key.starts_with("custom_parameters_") => l.1 = merged(v, &l.1),
                _ => {}
            }
        }
        all.insert(name.into(), own);
        for c in children.get(name).into_iter().flatten() {
            if let Some(n) = left.get_mut(&c[..]) {
                *n -= 1;
                if *n == 0 {
                    next.push_back(c);
                }
            }
        }
    }
    all.retain(|name, _| !name.starts_with('*'));
    all
}

struct Profile {
    name: String,
    alias: String,
    config: Settings,
}
/// Settings that there is one of for each nozzle: `extruder_option_keys`
const OF_NOZZLES: [&str; 23] = [
    "nozzle_diameter",
    "min_layer_height",
    "max_layer_height",
    "extruder_offset",
    "retract_length",
    "retract_lift",
    "retract_lift_above",
    "retract_lift_below",
    "retract_speed",
    "deretract_speed",
    "retract_before_wipe",
    "retract_restart_extra",
    "retract_before_travel",
    "wipe",
    "travel_slope",
    "travel_max_lift",
    "travel_ramping_lift",
    "travel_lift_before_obstacle",
    "retract_layer_change",
    "retract_length_toolchange",
    "retract_restart_extra_toolchange",
    "extruder_colour",
    "nozzle_high_flow",
];
/// `Preset::normalize`
fn normal(s: &mut Settings, filament: bool) {
    let count = s.nums("nozzle_diameter").len();
    let mut fit = |key: &str, n: usize| {
        let usual =
            full().get(key).cloned().or((key == "filament_settings_id").then(|| Value::Texts(vec![String::new()])));
        if let (Some(v), Some(usual)) = (s.entry(key), usual) {
            v.fit(n, &usual);
        }
    };
    if count > 0 {
        OF_NOZZLES.iter().for_each(|k| fit(k, count));
    }
    if filament {
        let lists = profile("filament").0.keys().filter(|k| prusa_engine::options::def(k).is_some_and(|d| d.many));
        lists.filter(|k| !k.starts_with("compatible_")).for_each(|k| fit(k, 1));
    }
    if s.has("gap_fill_speed") && s.num("gap_fill_speed") <= 0.0 && s.has("gap_fill_enabled") {
        s.set("gap_fill_enabled", Value::Flags(vec![0]));
    }
    let first = s.share("first_layer_height");
    if s.has("first_layer_height") && first.percent && s.has("layer_height") {
        let value = first.of(s.num("layer_height"));
        s.set("first_layer_height", Value::Shares(vec![prusa_engine::config::Share { value, percent: false }]));
    }
}
fn profiles(file: &File, kind: &str) -> Out<Vec<Profile>> {
    let usual = profile(kind);
    let mut out = vec![];
    for (name, s) in flat(file, kind) {
        // Resin printers
        if kind == "printer" && s.get("printer_technology").is_some_and(|t| t != "FFF") {
            continue;
        }
        let mut config = usual.clone();
        for (key, v) in &s.0 {
            config.read(key, v).map_err(|e| format!("{kind} {name}: {e}"))?;
        }
        normal(&mut config, kind == "filament");
        config.0.retain(|k, _| usual.has(k));
        let short = || name.split_once('@').map_or(&name[..], |n| n.0.trim_end()).to_string();
        let alias = s.get("alias").filter(|a| !a.is_empty()).map_or_else(short, String::from);
        out.push(Profile { alias: if alias.is_empty() { name.clone() } else { alias }, name, config });
    }
    Ok(out)
}

/// Whether a condition, or else a list of names, says that something goes with `other`
fn fits(own: &Profile, what: &str, other: &Profile) -> bool {
    let names = own.config.texts(what);
    let condition = own.config.text(&format!("{what}_condition"));
    if !names.is_empty() {
        return names.contains(&other.name);
    }
    if condition.is_empty() {
        return true;
    }
    let mut given = Named::new();
    if what == "compatible_printers" {
        given.insert("printer_preset".into(), Opt::text(&other.name));
        given.insert("num_extruders".into(), Opt::int(other.config.nums("nozzle_diameter").len() as i32));
    }
    let words = Words {
        given: Some(&given),
        known: None,
        settings: &other.config,
        out: None,
        global: None,
        nozzle: 0,
        random: None,
    };
    // What cannot be read goes with everything.
    truth(condition, words).unwrap_or(true)
}
/// What a profile has that is not as usual, as text that becomes the same again to the last bit
fn less(config: &Settings, usual: &Settings) -> Out<Json> {
    let mut out = Map::new();
    for (key, v) in config.0.iter().filter(|(k, v)| usual.get(k) != Some(v)) {
        let text = config.write(key);
        let mut again = Settings::default();
        if again.read_raw(key, &text) != Ok(true) || again.get(key) != Some(v) {
            return Err(format!("{key} does not survive being written: {text}"));
        }
        out.insert(key.clone(), json!(text));
    }
    Ok(Json::Object(out))
}
/// A name as the window shows it, where "&&" is a "&"
fn shown(name: &str) -> String {
    name.replace("&&", "&")
}
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.bytes() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase() as char);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_end_matches('_').into()
}
/// "0.20mm QUALITY @CREALITY" and "Generic PLA @CREALITY": who it is for is known here.
fn trimmed(name: &str) -> &str {
    name.find(" @").filter(|k| *k > 0).map_or(name, |k| &name[..k])
}
/// The one that a printer names, or something like it
fn usual(all: &[&Profile], name: &str, others: &[&str]) -> String {
    // Some makers have it in quotes.
    let name = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')).unwrap_or(name);
    if all.iter().any(|p| p.name == name) {
        return name.into();
    }
    // The named one may not fit this nozzle, but mostly one of the same name does, for another printer or nozzle.
    let mut names = std::iter::once(trimmed(name)).chain(others.iter().copied()).filter(|n| !n.is_empty());
    let found = names.find_map(|n| all.iter().find(|p| trimmed(&p.name) == n));
    found.unwrap_or(&all[0]).name.clone()
}

pub fn pack(from: &str, to: &str) -> Out<()> {
    let said = |e: std::io::Error| e.to_string();
    fs::create_dir_all(format!("{to}/printers")).map_err(said)?;
    let mut files: Vec<String> = vec![];
    for f in fs::read_dir(from).map_err(said)? {
        let name = f.map_err(said)?.file_name().to_string_lossy().into_owned();
        files.extend(name.strip_suffix(".ini").filter(|n| *n != "Templates").map(String::from));
    }
    files.sort();
    let (mut list, mut ids, mut variants) = (vec![], BTreeSet::new(), 0);
    for file in files {
        let file = read(&format!("{from}/{file}.ini"))?;
        let vendor =
            file.iter().find(|s| s.0 == "vendor").and_then(|s| s.1.get("name")).ok_or("A file has no vendor.")?;
        let all_prints = profiles(&file, "print")?;
        let all_filaments = profiles(&file, "filament")?;
        let printers = profiles(&file, "printer")?;
        for (model, s) in file.iter().filter_map(|(n, s)| Some((n.strip_prefix("printer_model:")?, s))) {
            let resin = if model.starts_with("SL") { "SLA" } else { "FFF" };
            let (sizes, _) = unescape_all(s.get("variants").unwrap_or(""));
            if s.get("technology").unwrap_or(resin) == "SLA" || model.is_empty() || sizes.is_empty() {
                continue;
            }
            let name = s.get("name").unwrap_or(model);
            let (mut own, mut prints, mut filaments) = (vec![], vec![], vec![]);
            let mut known: [BTreeMap<String, usize>; 2] = Default::default();
            let mut put = |to: &mut Vec<Json>, p: &Profile, filament: bool| -> Out<usize> {
                if let Some(k) = known[filament as usize].get(&p.name) {
                    return Ok(*k);
                }
                let usual = profile(if filament { "filament" } else { "print" });
                let label = if p.alias.is_empty() { trimmed(&p.name) } else { &p.alias };
                let mut one = json!({"name": p.name, "label": label, "config": less(&p.config, usual)?});
                if filament {
                    one["type"] = json!(p.config.text("filament_type"));
                    one["brand"] = json!(p.config.text("filament_vendor"));
                    one["color"] = json!(p.config.text("filament_colour"));
                    one["density"] = json!(p.config.num("filament_density"));
                }
                known[filament as usize].insert(p.name.clone(), to.len());
                to.push(one);
                Ok(to.len() - 1)
            };
            for p in printers.iter().filter(|p| p.config.text("printer_model") == model) {
                let size = p.config.text("printer_variant");
                if !sizes.iter().any(|s| s == size) {
                    continue;
                }
                let of = |all: &'_ [Profile]| -> Vec<usize> {
                    (0..all.len()).filter(|k| fits(&all[*k], "compatible_printers", p)).collect()
                };
                let ways: Vec<&Profile> = of(&all_prints).into_iter().map(|k| &all_prints[k]).collect();
                let stuffs: Vec<&Profile> = of(&all_filaments).into_iter().map(|k| &all_filaments[k]).collect();
                if ways.is_empty() || stuffs.is_empty() {
                    continue;
                }
                let ways_at: Vec<usize> = ways.iter().map(|q| put(&mut prints, q, false)).collect::<Out<_>>()?;
                let stuffs_at: Vec<usize> = stuffs.iter().map(|q| put(&mut filaments, q, true)).collect::<Out<_>>()?;
                let mut no = Map::new();
                for w in &ways {
                    let not = stuffs.iter().zip(&stuffs_at).filter(|(s, _)| !fits(s, "compatible_prints", w));
                    let not: Vec<usize> = not.map(|s| *s.1).collect();
                    if !not.is_empty() {
                        no.insert(w.name.clone(), json!(not));
                    }
                }
                let of_filament = p.config.text("default_filament_profile");
                let mut v = json!({"name": p.name, "label": size, "config": less(&p.config, profile("printer"))?,
                    "nozzles": p.config.nums("nozzle_diameter").len(), "prints": ways_at, "filaments": stuffs_at,
                    "print": usual(&ways, p.config.text("default_print_profile"), &[]),
                    "filament": usual(&stuffs, of_filament, &["Prusament PLA", "Generic PLA", "PLA"])});
                if !no.is_empty() {
                    v["not"] = Json::Object(no);
                }
                own.push(v);
                variants += 1;
            }
            if own.is_empty() {
                eprintln!("Left out: {name}");
                continue;
            }
            let id = slug(&format!("{vendor} {model}"));
            // The nozzle that most printers have
            let first = own.iter().position(|v| v["label"] == "0.4");
            let mut printer = json!({"id": id, "name": shown(name), "maker": vendor, "variants": own, "prints": prints,
                "filaments": filaments});
            if let Some(k) = first {
                printer["usual"] = json!(k);
            }
            if !ids.insert(id.clone()) {
                return Err(format!("Two printers are called {id}"));
            }
            fs::write(format!("{to}/printers/{id}.json"), sorted(&printer).to_string()).map_err(said)?;
            list.push(json!({"id": id, "name": shown(name), "maker": vendor}));
        }
    }
    let key = |p: &Json| ["maker", "name"].map(|k| p[k].as_str().unwrap_or("").to_ascii_lowercase());
    list.sort_by_key(key);
    let count = list.len();
    fs::write(format!("{to}/printers.json"), sorted(&json!(list)).to_string()).map_err(said)?;
    println!("{count} printers with {variants} nozzles");
    Ok(())
}
