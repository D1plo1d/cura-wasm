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

fn slice(placed: &[cura_engine::Placed], settings: &cura_engine::cfg::Settings, out: &str) {
    let t = std::time::Instant::now();
    let o = cura_engine::slice(placed, settings, &|_, _| true).unwrap_or_else(|e| panic!("{e}"));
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

/// What CuraEngine reads from `name.uv` and `name.png` next to a model. Only for grey pictures without filters.
fn paint(model: &Path) -> Option<cura_engine::paint::Paint> {
    let four = |b: &[u8]| [b[0], b[1], b[2], b[3]];
    let uv = fs::read(model.with_extension("uv")).ok()?;
    let at = uv[4..].chunks_exact(8).map(|c| [f32::from_le_bytes(four(c)), f32::from_le_bytes(four(&c[4..]))]).collect();
    let png = fs::read(model.with_extension("png")).ok()?;
    let mut p = cura_engine::paint::Paint { at, bytes: 1, ..Default::default() };
    let (mut i, mut packed) = (8, vec![]);
    while i + 8 < png.len() {
        let n = u32::from_be_bytes(four(&png[i..])) as usize;
        let (kind, d) = (&png[i + 4..i + 8], &png[i + 8..i + 8 + n]);
        match kind {
            b"IHDR" => {
                assert_eq!(d[8..10], [8, 0], "only grey pictures");
                (p.width, p.height) =
                    (u32::from_be_bytes(four(d)) as usize, u32::from_be_bytes(four(&d[4..])) as usize);
            }
            b"IDAT" => packed.extend_from_slice(d),
            b"tEXt" => {
                let text = String::from_utf8_lossy(d);
                let (_, json) = text.split_once('\0').filter(|t| t.0 == "Description")?;
                let json: Json = serde_json::from_str(json).ok()?;
                let bit = |v: &Json, k: usize| v[k].as_u64().unwrap() as u32;
                p.fields = json.as_object()?.iter().map(|(k, v)| (k.clone(), bit(v, 0), bit(v, 1))).collect();
            }
            _ => {}
        }
        i += n + 12;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&packed).ok()?;
    p.data = raw.chunks_exact(p.width + 1).flat_map(|r| r[1..].iter().copied()).collect();
    Some(p)
}

fn run(file: &Path, out: &str) {
    use cura_engine::{mesh, Placed};
    let mut settings = cura_engine::cfg::Settings::default();
    let mut found: Vec<(String, serde_json::Map<String, Json>)> = vec![];
    for (k, v) in read(file).as_object().unwrap() {
        let v = v.as_object().unwrap().clone();
        match k.strip_prefix("extruder.") {
            _ if k == "global" => settings.global = v,
            _ if k == "limit_to_extruder" => settings.limit = v,
            Some(n) => {
                let n: usize = n.parse().unwrap();
                settings.extruders.resize(settings.extruders.len().max(n + 1), Default::default());
                settings.extruders[n] = v;
            }
            None => found.push((k.clone(), v)),
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let folder = file.parent().unwrap();
    let load = |m: &String| mesh::Model::load(m, &fs::read(folder.join(m)).expect(m)).unwrap_or_else(|e| panic!("{m}: {e}"));
    let paints: Vec<_> = found.iter().map(|m| paint(&folder.join(&m.0)).map(std::sync::Arc::new)).collect();
    let models: Vec<mesh::Model> = found.iter().map(|m| load(&m.0)).collect();
    let placed: Vec<Placed> = models
        .iter()
        .zip(found)
        .zip(paints)
        .map(|((model, (name, own)), paint)| {
            let get = |k: &str| own.get(k).or_else(|| settings.global.get(k)).cloned().unwrap_or(Json::Null);
            let text = |k: &str| get(k).as_str().map_or_else(|| get(k).to_string(), String::from);
            let mut place = mesh::IDENTITY;
            if let Ok(Json::Array(rows)) = serde_json::from_str(&text("mesh_rotation_matrix")) {
                for (i, v) in rows.iter().flat_map(|r| r.as_array().unwrap()).enumerate() {
                    place[i] = v.as_f64().unwrap();
                }
            }
            for (k, axis) in ["mesh_position_x", "mesh_position_y", "mesh_position_z"].iter().enumerate() {
                place[9 + k] = text(axis).parse().unwrap_or(0.0);
            }
            if matches!(text("center_object").as_str(), "True" | "true") {
                let (mut a, mut b) = ([C::MAX; 3], [C::MIN; 3]);
                for p in &model.corners {
                    let mut turn = place;
                    turn[9..].fill(0.0);
                    let p = mesh::apply(&turn, p.map(|c| c as f64)).map(mesh::micron);
                    (0..3).for_each(|k| (a[k], b[k]) = (a[k].min(p[k]), b[k].max(p[k])));
                }
                (0..2).for_each(|k| place[9 + k] += (-a[k] - (b[k] - a[k]) / 2) as f64 / 1000.0);
                place[11] += -a[2] as f64 / 1000.0;
            }
            let name = name.trim_end_matches(".stl").to_string();
            Placed { model, place, name, own, paint }
        })
        .collect();
    slice(&placed, &settings, out);
}
type C = i64;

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
            let works = d.feeding(&cura_engine::cfg::read());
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
                    let Some(by) = by else { return cura_engine::Placed { model: m, place, name, own: Default::default(), paint: None } };
                    // In the middle of the bed, or at the start of the belt
                    let [a, b] = [a, b].map(|p| p.map(|c| cura_engine::mesh::micron(c as f64)));
                    let middle = |k: usize| (-a[k] - (b[k] - a[k]) / 2) as f64 / 1000.0;
                    place[9] = middle(0) + by[0];
                    place[10] = if belt { -a[1] as f64 / 1000.0 + 5.0 } else { middle(1) } + by[1];
                    place[11] = -a[2] as f64 / 1000.0;
                    cura_engine::Placed { model: m, place, name, own: Default::default(), paint: None }
                })
                .collect();
            slice(&placed, &cura_engine::cfg::Settings::one(all), out);
        }
        // What `CuraEngine slice -r` reads: the settings of the printer, its extruders and each model
        (Some("run"), [file, out]) => run(Path::new(file), out),
        _ => {
            eprintln!("cura-cli slice <data> <printer> <out.gcode> <model>[@x,y].. [-s key=value]\ncura-cli run <settings.json> <out.gcode>\ncura-cli pack <Cura resources> <fdm_materials> <own printers> <out>\ncura-cli resolve <data> <printer>[,variant=..,material=..,quality=..] [-s key=value]\ncura-cli check <data>\ncura-cli idle <data>");
            std::process::exit(2);
        }
    }
}
