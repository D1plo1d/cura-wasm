mod compare;
mod pack;

use cura_settings::{Printer, Sent};
use serde_json::{json, Value as Json};
use std::{fs, path::Path};

fn read(p: &Path) -> Json {
    let text = fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Works out all settings of a printer: `printer[,variant=..][,material=..][,quality=..][,nozzles=2][,material1=..]`.
/// Changes are for all nozzles, or with `1:setting=value` for one of them.
fn resolve(data: &Path, spec: &str, changes: &[(String, String)]) -> Sent {
    let mut parts = spec.split(',');
    let id = parts.next().unwrap();
    let base = read(&data.join("base.json"));
    let p = Printer::new(&base, read(&data.join("printers").join(format!("{id}.json")))).unwrap();
    let parts: Vec<(&str, &str)> = parts.map(|x| x.split_once('=').unwrap_or_else(|| panic!("what is {x}?"))).collect();
    let materials = read(&data.join("materials.json"));
    let mut plan = p.plan(parts.iter().find(|p| p.0 == "nozzles").map(|p| p.1.parse().unwrap()), &materials);
    for (k, v) in parts {
        let name = k.trim_end_matches(|c: char| c.is_ascii_digit());
        let one: Option<usize> = k[name.len()..].parse().ok();
        let which = plan.nozzles.iter_mut().enumerate().filter(|n| one.is_none_or(|o| o == n.0)).map(|n| n.1);
        match name {
            "variant" => which.for_each(|c| c.variant = v.into()),
            "material" => which.for_each(|c| c.material = v.into()),
            "quality" => plan.quality = v.into(),
            "nozzles" => {}
            _ => panic!("what is {k}?"),
        }
    }
    plan.own.resize(plan.nozzles.len(), Default::default());
    for (k, v) in changes {
        match k.split_once(':') {
            // `m0:setting=value` is for the first model.
            Some((m, k)) if m.starts_with('m') => {
                let m: usize = m[1..].parse().unwrap();
                plan.objects.resize(plan.objects.len().max(m + 1), Default::default());
                if k == "extruder_nr" {
                    plan.objects[m].0 = v.parse().unwrap();
                    None
                } else {
                    plan.objects[m].1.insert(k.into(), json!(v))
                }
            }
            Some((n, k)) => plan.own[n.parse::<usize>().unwrap()].insert(k.into(), json!(v)),
            None => plan.changes.insert(k.clone(), json!(v)),
        };
    }
    let sent = p.machine(&plan, &materials).unwrap().send();
    sent
}

/// As `CuraEngine slice -r` reads it
fn file(s: Sent) -> Json {
    let mut out = serde_json::Map::new();
    out.insert("global".into(), s.global.into());
    for (n, m) in s.nozzles.into_iter().enumerate() {
        out.insert(format!("extruder.{n}"), m.into());
    }
    for (n, m) in s.objects.into_iter().enumerate() {
        out.insert(format!("object.{n}"), m.into());
    }
    let limit = s.limit.into_iter().map(|(k, n)| (k, json!(format!("extruder.{n}")))).collect();
    out.insert("limit_to_extruder".into(), Json::Object(limit));
    out.into()
}
fn engine(s: Sent) -> cura_engine::cfg::Settings {
    let limit = s.limit.into_iter().map(|(k, n)| (k, json!(n))).collect();
    cura_engine::cfg::Settings { global: s.global, extruders: s.nozzles, limit, ..Default::default() }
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
    let at =
        uv[4..].chunks_exact(8).map(|c| [f32::from_le_bytes(four(c)), f32::from_le_bytes(four(&c[4..]))]).collect();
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
    let (models, found, settings, paints) = read_run(file);
    slice(&place(&models, found, &settings, paints), &settings, out);
}

type Found = Vec<(String, serde_json::Map<String, Json>)>;
type Paints = Vec<Option<std::sync::Arc<cura_engine::paint::Paint>>>;
fn read_run(file: &Path) -> (Vec<cura_engine::mesh::Model>, Found, cura_engine::cfg::Settings, Paints) {
    use cura_engine::mesh;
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
    let load =
        |m: &String| mesh::Model::load(m, &fs::read(folder.join(m)).expect(m)).unwrap_or_else(|e| panic!("{m}: {e}"));
    let paints: Vec<_> = found.iter().map(|m| paint(&folder.join(&m.0)).map(std::sync::Arc::new)).collect();
    let models: Vec<mesh::Model> = found.iter().map(|m| load(&m.0)).collect();
    (models, found, settings, paints)
}

fn place<'a>(
    models: &'a [cura_engine::mesh::Model],
    found: Found,
    settings: &cura_engine::cfg::Settings,
    paints: Paints,
) -> Vec<cura_engine::Placed<'a>> {
    use cura_engine::{mesh, Placed};
    models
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
        .collect()
}

/// Slices the models of the first file for the printers of all of them, first together and then each alone, and says
/// whether that made a difference.
/// How small the files get in one, and whether they come out of it as they were
fn pack_sizes(made: &[cura_engine::gcode::Output]) {
    let files: Vec<gcode_pack::File> = made
        .iter()
        .map(|o| gcode_pack::File { name: "", about: "", gcode: &o.gcode, flow: &o.flow, areas: &o.areas })
        .collect();
    for n in [1, made.len()] {
        let files = &files[..n];
        let t = std::time::Instant::now();
        let p = gcode_pack::pack(files);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let read = gcode_pack::Pack::new(&p).unwrap();
        let good = files.iter().enumerate().filter(|f| read.unpack(&p, f.0).is_ok_and(|g| g == f.1.gcode)).count();
        let raw: usize = files.iter().map(|f| f.gcode.len()).sum();
        // What a printer holds in memory of the largest part, all but the index
        let part = |p: &gcode_pack::Part| p.shared.unpacked + p.own.iter().map(|o| o.block.unpacked).max().unwrap_or(0);
        let needs = read.parts.iter().map(part).max().unwrap_or(0);
        println!(
            "{n}: {} kB to {} kB in {ms:.0} ms, {good} right, needs {} kB",
            raw / 1000,
            p.len() / 1000,
            needs / 1000
        );
    }
}

fn many(files: &[&str], check: bool) {
    let mut all: Vec<_> = files.iter().map(|f| read_run(Path::new(f))).collect();
    // The same model is read once.
    let first = std::mem::take(&mut all[0].0);
    let some: Vec<_> = all.iter_mut().map(|r| (std::mem::take(&mut r.1), std::mem::take(&mut r.3), &r.2)).collect();
    let jobs: Vec<cura_engine::Job> = some
        .into_iter()
        .map(|(found, paints, settings)| cura_engine::Job { models: place(&first, found, settings, paints), settings })
        .collect();
    let t = std::time::Instant::now();
    let made = cura_engine::slice_for_all(&jobs, &|_, _| true);
    let together = t.elapsed().as_secs_f64();
    let (mut each, mut bad) = (vec![], 0);
    if !check {
        // Kept for a look at them
        for (k, made) in made.iter().enumerate() {
            let made = made.as_ref().unwrap_or_else(|e| panic!("{e}"));
            fs::write(format!("/tmp/many.{k}.together"), &made.gcode).unwrap();
        }
        println!("{} printers, {together:.2} s together", files.len());
        let made: Vec<_> = made.into_iter().map(Result::unwrap).collect();
        return pack_sizes(&made);
    }
    for (k, (job, made)) in jobs.iter().zip(made).enumerate() {
        let made = made.unwrap_or_else(|e| panic!("{e}"));
        let t = std::time::Instant::now();
        let alone = cura_engine::slice(&job.models, job.settings, &|_, _| true).unwrap_or_else(|e| panic!("{e}"));
        each.push(format!("{:.2}", t.elapsed().as_secs_f64()));
        if alone.gcode != made.gcode {
            bad += 1;
            fs::write(format!("/tmp/many.{k}.together"), &made.gcode).unwrap();
            fs::write(format!("/tmp/many.{k}.alone"), &alone.gcode).unwrap();
        }
    }
    println!(
        "{} printers, {bad} with differences; {together:.2} s together, alone {} s",
        files.len(),
        each.join(" + ")
    );
}
type C = i64;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut files = vec![];
    let mut changes = vec![];
    // How thick each layer after the first is
    let mut layers = vec![];
    let mut i = 1;
    while i < args.len() {
        if args[i] == "-s" {
            let (k, v) = args[i + 1].split_once('=').expect("-s setting=value");
            changes.push((k.to_string(), v.to_string()));
            i += 1;
        } else if args[i] == "-l" {
            layers = args[i + 1].split(',').map(|h| (h.parse::<f64>().expect("-l 0.1,0.2") * 1000.0) as C).collect();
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
            println!("{}", file(resolve(Path::new(data), printer, &changes)));
        }
        // The settings that only say how the printer moves, for `many`
        (Some("moves"), []) => cura_engine::cfg::MOVES.iter().for_each(|k| println!("{k}")),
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
                if std::panic::catch_unwind(|| resolve(Path::new(data), id, &[])).is_err() {
                    println!("{id}: failed");
                }
                n += 1;
            }
            println!("{n} printers resolved");
        }
        (Some("slice"), [data, printer, out, models @ ..]) if !models.is_empty() => {
            let all = resolve(Path::new(data), printer, &changes);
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
            let belt = all.global.get("machine_belt") == Some(&json!(true));
            let placed: Vec<_> = models
                .iter()
                .zip(names)
                .zip(moves)
                .map(|((m, name), by)| {
                    let (a, b) = m.bounds();
                    let mut place = cura_engine::mesh::IDENTITY;
                    let Some(by) = by else {
                        return cura_engine::Placed { model: m, place, name, own: Default::default(), paint: None };
                    };
                    // In the middle of the bed, or at the start of the belt
                    let [a, b] = [a, b].map(|p| p.map(|c| cura_engine::mesh::micron(c as f64)));
                    let middle = |k: usize| (-a[k] - (b[k] - a[k]) / 2) as f64 / 1000.0;
                    place[9] = middle(0) + by[0];
                    place[10] = if belt { -a[1] as f64 / 1000.0 + 5.0 } else { middle(1) } + by[1];
                    place[11] = -a[2] as f64 / 1000.0;
                    cura_engine::Placed { model: m, place, name, own: Default::default(), paint: None }
                })
                .collect();
            slice(&placed, &cura_engine::cfg::Settings { layers, ..engine(all) }, out);
        }
        // What `CuraEngine slice -r` reads: the settings of the printer, its extruders and each model
        (Some("run"), [file, out]) => run(Path::new(file), out),
        (Some("join"), [out, files @ ..]) if !files.is_empty() => {
            let all: Vec<Vec<u8>> = files.iter().map(|f| fs::read(f).unwrap()).collect();
            let name = |f| Path::new(f).file_stem().and_then(|n| n.to_str()).unwrap_or("");
            let mut list = vec![];
            for (f, g) in files.iter().zip(&all) {
                list.push(gcode_pack::File { name: name(*f), about: "", gcode: g, flow: &[], areas: &[] });
            }
            fs::write(out, gcode_pack::pack(&list)).unwrap();
        }
        (Some("split"), [file, folder]) => {
            let data = fs::read(file).unwrap();
            let read = gcode_pack::Pack::new(&data).unwrap_or_else(|e| panic!("{file}: {e:?}"));
            for (k, f) in read.files.iter().enumerate() {
                let g = read.unpack(&data, k).unwrap_or_else(|e| panic!("{file}: {e:?}"));
                fs::write(Path::new(folder).join(f.name.replace(['/', '\\'], "-") + ".gcode"), g).unwrap();
            }
        }
        (Some("many"), files) if !files.is_empty() => {
            let has = |k: &str| changes.iter().any(|c| c.0 == k);
            many(files, !has("unchecked"))
        }
        _ => {
            eprintln!("cura-cli slice <data> <printer> <out.gcode> <model>[@x,y].. [-s key=value]\ncura-cli run <settings.json> <out.gcode>\ncura-cli pack <Cura resources> <fdm_materials> <own printers> <out>\ncura-cli resolve <data> <printer>[,variant=..,material=..,quality=..] [-s key=value]\ncura-cli check <data>\ncura-cli idle <data>\ncura-cli join <out.printpack> <in.gcode>..\ncura-cli split <in.printpack> <folder>");
            std::process::exit(2);
        }
    }
}
