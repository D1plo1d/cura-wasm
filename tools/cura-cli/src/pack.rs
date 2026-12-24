//! Turns Cura's resource folder into one small file per printer.

use serde_json::{json, Map, Value as Json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::{fs, path::Path};

type Section = Vec<(String, String)>;

fn ini(text: &str) -> HashMap<String, Section> {
    let mut out: HashMap<String, Section> = HashMap::new();
    let mut now = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            now = t[1..t.len() - 1].into();
            out.entry(now.clone()).or_default();
        } else if line.starts_with(char::is_whitespace) {
            // A value that goes on over the next lines.
            if let Some(last) = out.get_mut(&now).and_then(|s| s.last_mut()) {
                last.1.push('\n');
                last.1.push_str(t);
            }
        } else if let Some((k, v)) = line.split_once('=') {
            out.entry(now.clone()).or_default().push((k.trim().into(), v.trim().into()));
        }
    }
    out
}

fn get<'a>(f: &'a HashMap<String, Section>, section: &str, key: &str) -> Option<&'a str> {
    f.get(section)?.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn values(f: &HashMap<String, Section>) -> Json {
    let mut m = Map::new();
    for (k, v) in f.get("values").into_iter().flatten() {
        // The settings' own kinds turn the text into numbers.
        m.insert(k.clone(), Json::String(v.clone()));
    }
    Json::Object(m)
}

fn files(dir: &Path, end: &str, out: &mut Vec<std::path::PathBuf>) {
    let mut list: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    list.sort();
    for p in list {
        if p.is_dir() {
            files(&p, end, out);
        } else if p.to_string_lossy().ends_with(end) {
            out.push(p);
        }
    }
}

fn merge(into: &mut Map<String, Json>, from: &Json) {
    for (k, v) in from.as_object().into_iter().flatten() {
        match (into.get_mut(k), v) {
            (Some(Json::Object(a)), Json::Object(_)) => merge(a, v),
            _ => {
                into.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Follows `inherits` up to `stop`, and returns the merged file.
fn inherited(all: &HashMap<String, Json>, id: &str, stop: &str) -> Json {
    let mut chain = vec![];
    let mut now = id.to_string();
    while now != stop {
        let Some(d) = all.get(&now) else { break };
        chain.push(d);
        match d["inherits"].as_str() {
            Some(p) => now = p.into(),
            None => break,
        }
    }
    let mut out = Map::new();
    for d in chain.into_iter().rev() {
        merge(&mut out, d);
    }
    Json::Object(out)
}

fn definitions(dir: &Path) -> HashMap<String, Json> {
    let mut list = vec![];
    files(dir, ".def.json", &mut list);
    list.iter()
        .filter_map(|p| {
            let id = p.file_name()?.to_str()?.strip_suffix(".def.json")?.to_string();
            match serde_json::from_str(&fs::read_to_string(p).ok()?) {
                Ok(j) => Some((id, j)),
                Err(e) => {
                    eprintln!("{id}: {e}");
                    None
                }
            }
        })
        .collect()
}

const MATERIAL: [(&str, &str); 24] = [
    ("print temperature", "default_material_print_temperature"),
    ("heated bed temperature", "default_material_bed_temperature"),
    ("standby temperature", "material_standby_temperature"),
    ("processing temperature graph", "material_flow_temp_graph"),
    ("print cooling", "cool_fan_speed"),
    ("retraction amount", "retraction_amount"),
    ("retraction speed", "retraction_speed"),
    ("adhesion tendency", "material_adhesion_tendency"),
    ("surface energy", "material_surface_energy"),
    ("build volume temperature", "build_volume_temperature"),
    ("anti ooze retract position", "material_anti_ooze_retracted_position"),
    ("anti ooze retract speed", "material_anti_ooze_retraction_speed"),
    ("break preparation position", "material_break_preparation_retracted_position"),
    ("break preparation speed", "material_break_preparation_speed"),
    ("break preparation temperature", "material_break_preparation_temperature"),
    ("break position", "material_break_retracted_position"),
    ("flush purge speed", "material_flush_purge_speed"),
    ("flush purge length", "material_flush_purge_length"),
    ("end of filament purge speed", "material_end_of_filament_purge_speed"),
    ("end of filament purge length", "material_end_of_filament_purge_length"),
    ("maximum park duration", "material_maximum_park_duration"),
    ("no load move factor", "material_no_load_move_factor"),
    ("break speed", "material_break_speed"),
    ("break temperature", "material_break_temperature"),
];

fn material_values(node: roxmltree::Node) -> Json {
    let mut m = Map::new();
    for s in node.children().filter(|n| n.has_tag_name("setting") || n.tag_name().name() == "setting") {
        let key = s.attribute("key").unwrap_or("");
        // `cura:setting` names one of Cura's own settings.
        let own = s.tag_name().namespace().is_some_and(|n| n.ends_with("/cura"));
        let name = if own { Some(key) } else { MATERIAL.iter().find(|(k, _)| *k == key).map(|(_, v)| *v) };
        if let (Some(name), Some(text)) = (name, s.text()) {
            m.insert(name.into(), Json::String(text.trim().into()));
        }
    }
    Json::Object(m)
}

fn materials(dir: &Path, names: &HashMap<String, String>) -> Vec<Json> {
    let mut list = vec![];
    files(dir, ".xml.fdm_material", &mut list);
    let mut seen = HashSet::new();
    let mut out = vec![];
    // Generic ones first, so that a list starts with them.
    list.sort_by_key(|p| !p.file_name().unwrap().to_string_lossy().starts_with("generic_"));
    for p in list {
        let id = p.file_name().unwrap().to_string_lossy().replace(".xml.fdm_material", "");
        let text = fs::read_to_string(&p).unwrap_or_default();
        let Ok(doc) = roxmltree::Document::parse(&text) else {
            continue;
        };
        let find = |n: &str| {
            doc.descendants().find(|x| x.tag_name().name() == n).and_then(|x| x.text()).unwrap_or("").trim().to_string()
        };
        let Some(settings) = doc.root_element().children().find(|n| n.tag_name().name() == "settings") else {
            continue;
        };
        let v = material_values(settings);
        let mut machines = Map::new();
        for m in settings.children().filter(|n| n.tag_name().name() == "machine") {
            let own = material_values(m);
            if own.as_object().unwrap().is_empty() {
                continue;
            }
            for i in m.children().filter(|n| n.tag_name().name() == "machine_identifier") {
                if let Some(id) = i.attribute("product").and_then(|p| names.get(p)) {
                    machines.insert(id.clone(), own.clone());
                }
            }
        }
        let (brand, kind, label) = (find("brand"), find("material"), find("label"));
        // The same plastic in another color prints the same.
        if !seen.insert(format!("{brand}|{kind}|{label}|{v}")) {
            continue;
        }
        let name = if label.is_empty() { format!("{brand} {kind}") } else { format!("{brand} {label}") };
        out.push(json!({
            "id": id, "name": name, "brand": brand, "type": kind, "color": find("color_code"),
            "density": find("density").parse::<f64>().unwrap_or(1.24),
            "values": v, "machines": machines,
        }));
    }
    out
}

pub fn pack(resources: &Path, material_dir: &Path, own: Option<&Path>, out: &Path) {
    let mut defs = definitions(&resources.join("definitions"));
    let mut extruders = definitions(&resources.join("extruders"));
    if let Some(own) = own {
        defs.extend(definitions(&own.join("definitions")));
        extruders.extend(definitions(&own.join("extruders")));
    }
    let mut base = defs["fdmprinter"].clone();
    // An extruder has settings of its own, and its own idea of some that the printer has too.
    let mut plain = Map::new();
    for (category, c) in
        extruders.get("fdmextruder").or(defs.get("fdmextruder")).unwrap()["settings"].as_object().unwrap()
    {
        for (k, v) in c["children"].as_object().unwrap() {
            let mut known = false;
            each(&base["settings"], &mut |key| known |= key == k);
            if !known {
                let mut own = v.clone();
                own["extruders_only"] = json!(true);
                base["settings"][category]["children"][k] = own;
            }
            let mut own = v.clone();
            own.as_object_mut().unwrap().retain(|k, _| !["label", "description", "type", "unit"].contains(&k.as_str()));
            plain.insert(k.clone(), own);
        }
    }
    let mut plain = Json::Object(plain);
    strip(&mut plain);
    base["extruder"] = plain;
    // Settings that Cura itself does not have
    if let Some(more) = own.and_then(|o| fs::read_to_string(o.join("settings.json")).ok()) {
        let more: Json = serde_json::from_str(&more).expect("settings.json");
        for (category, s) in more.as_object().unwrap() {
            merge(base["settings"][category]["children"].as_object_mut().unwrap(), s);
        }
    }
    strip(&mut base["settings"]);
    let mut profiles = vec![];
    for root in std::iter::once(resources).chain(own) {
        for d in ["quality", "variants"] {
            files(&root.join(d), ".inst.cfg", &mut profiles);
        }
    }
    // By definition: (kind, file)
    let mut by: HashMap<String, Vec<HashMap<String, Section>>> = HashMap::new();
    for p in &profiles {
        let f = ini(&fs::read_to_string(p).unwrap_or_default());
        if let Some(d) = get(&f, "general", "definition") {
            by.entry(d.into()).or_default().push(f);
        }
    }
    let names: HashMap<String, String> = defs
        .iter()
        .filter(|(_, d)| d["metadata"]["visible"] == true)
        .map(|(id, d)| (d["name"].as_str().unwrap_or(id).to_string(), id.clone()))
        .collect();
    fs::create_dir_all(out.join("printers")).unwrap();
    fs::write(out.join("base.json"), base.to_string()).unwrap();
    fs::write(out.join("materials.json"), Json::Array(materials(material_dir, &names)).to_string()).unwrap();
    let mut index = vec![];
    for id in defs.keys() {
        let d = inherited(&defs, id, "fdmprinter");
        let own_meta = &defs[id]["metadata"];
        if own_meta["visible"].as_bool() != Some(true) && id != "custom" {
            continue;
        }
        let m = &d["metadata"];
        let trains = m["machine_extruder_trains"].as_object();
        let mut own: Vec<Json> = vec![];
        for n in 0..trains.map_or(1, |t| t.len()) {
            let id = trains.and_then(|t| t.get(&n.to_string())).and_then(|v| v.as_str()).unwrap_or("fdmextruder");
            let mut o = inherited(&extruders, id, "fdmextruder")["overrides"].take();
            strip(&mut o);
            own.push(if o.is_null() { json!({}) } else { o });
        }
        let of = |key: &str| m[key].as_str().unwrap_or(id).to_string();
        let mut variants = vec![];
        if m["has_variants"].as_bool().unwrap_or(false) {
            for f in by.get(&of("variant_definition")).into_iter().flatten() {
                if get(f, "metadata", "type") == Some("variant")
                    && get(f, "metadata", "hardware_type").unwrap_or("nozzle") == "nozzle"
                {
                    variants.push(json!({ "name": get(f, "general", "name").unwrap_or(""), "values": values(f) }));
                }
            }
        }
        variants.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_string());
        let quality = if m["has_machine_quality"].as_bool().unwrap_or(false) {
            of("quality_definition")
        } else {
            "fdmprinter".into()
        };
        let mut kinds: BTreeMap<String, Json> = BTreeMap::new();
        for global in [true, false] {
            for f in by.get(&quality).into_iter().flatten() {
                if get(f, "metadata", "type") != Some("quality") {
                    continue;
                }
                let kind = get(f, "metadata", "quality_type").unwrap_or("").to_string();
                let is_global = get(f, "metadata", "global_quality").is_some_and(|g| g.eq_ignore_ascii_case("true"));
                if is_global != global {
                    continue;
                }
                if global {
                    kinds.insert(
                        kind.clone(),
                        json!({ "type": kind, "name": get(f, "general", "name").unwrap_or(""),
                            "weight": get(f, "metadata", "weight").and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0),
                            "values": values(f), "for": [] }),
                    );
                } else if let Some(k) = kinds.get_mut(&kind) {
                    let v = values(f);
                    k["for"].as_array_mut().unwrap().push(json!({
                        "variant": get(f, "metadata", "variant"), "material": get(f, "metadata", "material"), "values": v }));
                }
            }
        }
        let mut qualities: Vec<Json> = kinds.into_values().collect();
        qualities.sort_by(|a, b| b["weight"].as_f64().partial_cmp(&a["weight"].as_f64()).unwrap());
        let maker = m["manufacturer"].as_str().unwrap_or("Other");
        let name = d["name"].as_str().unwrap_or(id);
        let mut overrides = d["overrides"].clone();
        strip(&mut overrides);
        let printer = json!({
            "id": id, "name": name, "manufacturer": maker,
            "preferred_variant": m["preferred_variant_name"], "variants_name": m["variants_name"],
            "preferred_material": m["preferred_material"], "preferred_quality": m["preferred_quality_type"],
            "exclude_materials": m["exclude_materials"], "nozzle_offsetting": m["nozzle_offsetting_for_disallowed_areas"],
            "belt": m["belt"], "overrides": overrides, "trains": own, "variants": variants, "qualities": qualities,
        });
        fs::write(out.join("printers").join(format!("{id}.json")), printer.to_string()).unwrap();
        index.push(json!({ "id": id, "name": name, "maker": maker, "belt": m["belt"].is_object() }));
    }
    index.sort_by_key(|p| (p["maker"].as_str().unwrap().to_lowercase(), p["name"].as_str().unwrap().to_lowercase()));
    println!("{} printers", index.len());
    fs::write(out.join("printers.json"), Json::Array(index).to_string()).unwrap();
}

fn each(j: &Json, f: &mut impl FnMut(&str)) {
    for (k, v) in j.as_object().into_iter().flatten() {
        f(k);
        each(&v["children"], f);
    }
}

/// Drops what neither the app nor the engine reads.
fn strip(j: &mut Json) {
    if let Json::Object(m) = j {
        for k in [
            "comments",
            "settable_globally",
            "settable_per_mesh",
            "settable_per_meshgroup",
            "icon",
            "warning_value",
            "minimum_value_warning",
        ] {
            m.shift_remove(k);
        }
        m.values_mut().for_each(strip);
    }
}
