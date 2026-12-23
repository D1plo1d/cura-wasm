mod compare;
mod pack;

use cura_settings::{Choice, Layer, Printer, Stack};
use serde_json::{json, Value as Json};
use std::{fs, path::Path};

fn read(p: &Path) -> Json {
    let text = fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Works out all settings of a printer: `printer[,variant=..][,material=..][,quality=..]`.
fn resolve(data: &Path, spec: &str, changes: &[(String, String)]) -> (serde_json::Map<String, Json>, Vec<String>) {
    let mut parts = spec.split(',');
    let id = parts.next().unwrap();
    let base = read(&data.join("base.json"));
    let p = Printer::new(&base, read(&data.join("printers").join(format!("{id}.json")))).unwrap();
    let mut c: Choice = p.default_choice();
    for x in parts {
        match x.split_once('=') {
            Some(("variant", v)) => c.variant = v.into(),
            Some(("material", v)) => c.material = v.into(),
            Some(("quality", v)) => c.quality = v.into(),
            _ => panic!("what is {x}?"),
        }
    }
    let list = read(&data.join("materials.json"));
    let m = list.as_array().unwrap().iter().find(|m| m["id"] == c.material.as_str()).cloned().unwrap_or(json!({}));
    let profiles = p.profiles(&c, &m).unwrap();
    let user: serde_json::Map<_, _> = changes.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let user = Layer::from_json(&Json::Object(user)).unwrap();
    let stack = Stack::new(&p.definition, std::iter::once(&user).chain(&profiles).collect());
    stack.all()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut files = vec![];
    let mut changes = vec![];
    let mut i = 1;
    while i < args.len() {
        if args[i] == "-s" {
            let (k, v) = args[i + 1].split_once('=').expect("-s setting=value");
            changes.push((k.to_string(), v.to_string()));
            i += 1;
        } else {
            files.push(args[i].as_str());
        }
        i += 1;
    }
    match (args.first().map(String::as_str), files.as_slice()) {
        (Some("compare"), [a, b]) => {
            let tolerance = changes.iter().find(|c| c.0 == "tolerance").map_or(0.001, |c| c.1.parse().unwrap());
            let text = |f: &str| String::from_utf8_lossy(&fs::read(f).unwrap()).into_owned();
            compare::compare(&text(a), &text(b), tolerance, true);
        }
        (Some("pack"), [resources, materials, own, out]) => {
            pack::pack(Path::new(resources), Path::new(materials), Some(Path::new(own)), Path::new(out))
        }
        (Some("resolve"), [data, printer]) => {
            let (all, bad) = resolve(Path::new(data), printer, &changes);
            bad.iter().for_each(|b| eprintln!("{b}"));
            println!("{}", Json::Object(all));
        }
        // The settings that the engine never looks at
        (Some("idle"), [data]) => {
            let data = Path::new(data);
            let printer = read(&data.join("printers/creality_ender3.json"));
            let d = Printer::new(&read(&data.join("base.json")), printer).unwrap().definition;
            let works = d.feeding(cura_engine::cfg::Cfg::READ);
            d.settings.iter().zip(works).filter(|(_, w)| !w).for_each(|(s, _)| println!("{}: {}", s.key, s.label));
        }
        (Some("check"), [data]) => {
            let mut n = 0;
            for p in read(&Path::new(data).join("printers.json")).as_array().unwrap() {
                let id = p["id"].as_str().unwrap();
                match std::panic::catch_unwind(|| resolve(Path::new(data), id, &[]).1) {
                    Ok(bad) => bad.iter().for_each(|b| println!("{id}: {b}")),
                    Err(_) => println!("{id}: failed"),
                }
                n += 1;
            }
            println!("{n} printers resolved");
        }
        (Some("slice"), [data, printer, out, models @ ..]) if !models.is_empty() => {
            let (all, _) = resolve(Path::new(data), printer, &changes);
            // A model may be moved from the middle: `file@x,y`, or stay where it is: `file@`
            let (models, moves): (Vec<&str>, Vec<Option<[f64; 2]>>) = models
                .iter()
                .map(|m| match m.rsplit_once('@') {
                    None => (*m, Some([0.0; 2])),
                    Some((m, at)) => (m, at.split_once(',').map(|(x, y)| [x, y].map(|v| v.parse().expect("file@x,y")))),
                })
                .unzip();
            let names: Vec<String> = models
                .iter()
                .map(|m| Path::new(m).file_stem().map_or(String::new(), |s| s.to_string_lossy().into()))
                .collect();
            let models: Vec<cura_engine::mesh::Model> = models
                .iter()
                .map(|m| {
                    cura_engine::mesh::Model::load(m, &fs::read(m).expect(m)).unwrap_or_else(|e| panic!("{m}: {e}"))
                })
                .collect();
            let belt = all.get("machine_belt") == Some(&json!(true));
            let placed: Vec<_> = models
                .iter()
                .zip(names)
                .zip(moves)
                .map(|((m, name), by)| {
                    let (a, b) = m.bounds();
                    let mut place = cura_engine::mesh::IDENTITY;
                    let Some(by) = by else { return cura_engine::Placed { model: m, place, name } };
                    // In the middle of the bed, or at the start of the belt
                    let [a, b] = [a, b].map(|p| p.map(|c| cura_engine::mesh::micron(c as f64)));
                    let middle = |k: usize| (-a[k] - (b[k] - a[k]) / 2) as f64 / 1000.0;
                    place[9] = middle(0) + by[0];
                    place[10] = if belt { -a[1] as f64 / 1000.0 + 5.0 } else { middle(1) } + by[1];
                    place[11] = -a[2] as f64 / 1000.0;
                    cura_engine::Placed { model: m, place, name }
                })
                .collect();
            let t = std::time::Instant::now();
            let o = cura_engine::slice(&placed, &all, &|_, _| true).unwrap_or_else(|e| panic!("{e}"));
            println!(
                "{:.3} s, {} layers, print {:.0} s, filament {:.3} m, {} kB",
                t.elapsed().as_secs_f64(),
                o.layers,
                o.time,
                o.filament / 1000.0,
                o.gcode.len() / 1024
            );
            o.warnings.iter().for_each(|w| println!("{w}"));
            fs::write(out, &o.gcode).unwrap();
        }
        _ => {
            eprintln!("cura-cli slice <data> <printer> <out.gcode> <model>[@x,y].. [-s key=value]\ncura-cli pack <Cura resources> <fdm_materials> <own printers> <out>\ncura-cli resolve <data> <printer>[,variant=..,material=..,quality=..] [-s key=value]\ncura-cli check <data>\ncura-cli idle <data>");
            std::process::exit(2);
        }
    }
}
