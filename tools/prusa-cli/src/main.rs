//! PrusaSlicer's engine on the command line, for tests and for comparing it with the original

mod pack;
mod paint;

use std::fs;
use std::time::Instant;

use prusa_engine::file::{Made, When};
use prusa_engine::model::{put, reach, Model, Part, Thing};
use prusa_engine::object::Kind;
use prusa_engine::one::{prepare, Ask};
use prusa_engine::options::Settings;
use prusa_engine::setup::Setup;
use prusa_engine::slicer::Slicer;
use prusa_engine::start::Paints;
use prusa_engine::{files, par, project};
use serde_json::{json, Value as Json};

type Out<T> = Result<T, String>;

fn read(path: &str) -> Out<Vec<u8>> {
    fs::read(path).map_err(|_| format!("There is no {path}"))
}
fn write(path: &str, data: &[u8]) -> Out<()> {
    fs::write(path, data).map_err(|e| format!("{path}: {e}"))
}
fn json_of(path: &str) -> Out<Json> {
    serde_json::from_slice(&read(path)?).map_err(|e| format!("{path}: {e}"))
}
fn text<'a>(j: &'a Json, key: &str) -> Out<&'a str> {
    j[key].as_str().ok_or_else(|| format!("There is no {key}."))
}

/// The time here and in UTC, and something to begin dice with
fn now() -> (When, u64) {
    #[repr(C)]
    #[derive(Default)]
    struct Tm {
        fields: [i32; 9],
        more: [u64; 8],
    }
    extern "C" {
        fn time(to: *mut i64) -> i64;
        fn gmtime_r(at: *const i64, to: *mut Tm) -> *mut Tm;
        fn localtime_r(at: *const i64, to: *mut Tm) -> *mut Tm;
    }
    let (mut utc, mut here) = (Tm::default(), Tm::default());
    // SAFETY: `Tm` is at least as large as the C library's.
    let at = unsafe {
        let at = time(std::ptr::null_mut());
        gmtime_r(&at, &mut utc);
        localtime_r(&at, &mut here);
        at
    };
    let of = |t: Tm| {
        let [s, min, h, d, m, y, ..] = t.fields;
        [1900 + y, 1 + m, d, h, min, s]
    };
    (When { utc: of(utc), here: of(here) }, at as u64)
}

/// A print with the models as the original reads them from a project. It writes one setting anew there: `handle_legacy_composite`.
fn as_read(model: &Model, all: &Settings) -> Out<Made> {
    let mut all = all.clone();
    let kind = all.write("thumbnails_format");
    let picture = |p: &str| {
        let (size, kind) = p.trim().split_once('/').unwrap_or((p.trim(), &kind));
        format!("{size}/{}", kind.to_ascii_uppercase())
    };
    let pictures: Vec<String> = all.text("thumbnails").split_terminator(',').map(picture).collect();
    if !pictures.is_empty() {
        all.read("thumbnails", &pictures.join(", "))?;
    }
    let (model, all) = (project::again(model), &all);
    let paints = Paints::new(&model, all.nums("nozzle_diameter").len());
    let (when, random) = now();
    let ask = Ask { when, random, drawn: true, tell: &|_| true };
    prepare(&model, &paints, all, &ask)?.write(&model, &ask)
}
/// What the page does: a list of calls, `[name, arguments]`. A `file` is read, for a model, a printer or a picture. Then each file
/// as G-code and as a project, and what each call gives. With READ=1 also the G-code of that project.
fn run(calls: &str, to: &str) -> Out<()> {
    let mut slicer = Slicer::new();
    slicer.now = Some(now);
    if std::env::var_os("NO_PROJECTS").is_none() {
        let to = to.to_string();
        slicer.watch = Some(Box::new(move |i: usize, model: &Model, all: &Settings| {
            if let Err(e) = write(&format!("{to}/{i}.3mf"), &project::write(model, all)) {
                eprintln!("{e}");
            }
            if std::env::var_os("READ").is_some() {
                let made = as_read(model, all).and_then(|m| write(&format!("{to}/{i}.read.gcode"), &m.gcode));
                made.unwrap_or_else(|e| eprintln!("As a project: {e}"));
            }
        }));
    }
    let mut made = Json::Null;
    for c in json_of(calls)?.as_array().into_iter().flatten() {
        let name = c[0].as_str().unwrap_or("");
        let mut a = c[1].clone();
        match name {
            "add" => {
                slicer.add(text(&a, "name")?, &read(text(&a, "file")?)?)?;
                continue;
            }
            "paint" => {
                let id = made["id"].as_u64().unwrap_or(0) as u32;
                let size = ["width", "height"].map(|k| made[k].as_u64().unwrap_or(0) as usize);
                let dots = paint::dots(&slicer.triangles(id), &slicer.places(id), size, &a["with"]);
                slicer.paint(id, &dots);
                continue;
            }
            "picture" => {
                slicer.paint(a["id"].as_u64().unwrap_or(0) as u32, &read(text(&a, "file")?)?);
                continue;
            }
            "printer" if a.get("file").is_some() => a = json_of(text(&a, "file")?)?,
            "others" => {
                for o in a.as_array_mut().into_iter().flatten().filter(|o| o.get("file").is_some()) {
                    o["printer"] = json_of(text(o, "file")?)?;
                }
            }
            _ => {}
        }
        let start = Instant::now();
        let r = slicer.call(name, &a)?;
        if name == "paintable" {
            made = r.clone();
        }
        if name == "slice" {
            for f in r["files"].as_array().into_iter().flatten() {
                if let Some(e) = f["error"].as_str() {
                    println!("{}: {e}", f["printer_name"].as_str().unwrap_or(""));
                } else if let Some(m) = f["file"].as_u64().and_then(|k| slicer.made(k as usize)) {
                    write(&format!("{to}/{}.gcode", f["file"]), &m.gcode)?;
                }
            }
            println!("{:.3} s", start.elapsed().as_secs_f64());
        }
        write(&format!("{to}/{name}.json"), format!("{r:#}").as_bytes())?;
    }
    Ok(())
}
/// The settings of a printer: its file, then the names of the nozzle, the quality and the filaments
fn resolve(plain: &[String], set: &[(String, String)]) -> Out<Settings> {
    let mut setup = Setup::new(json_of(&plain[0])?)?;
    let at = |k: usize| plain.get(k).map_or("", |s| s);
    setup.choose(&json!({"nozzles": [{"variant": at(1)}], "quality": at(2)}))?;
    for (k, name) in plain.iter().skip(3).enumerate() {
        setup.count((k + 1).max(setup.nozzles.len()));
        if let Some(n) = setup.nozzles.get_mut(k) {
            n.material.clone_from(name);
        }
    }
    for (key, v) in set {
        setup.changes.insert(key.clone(), json!(v));
    }
    let mut config = setup.config(true, None)?;
    config.finish()?;
    Ok(config)
}
fn ini(s: &Settings) -> String {
    let lines = s.0.keys().map(|k| format!("{k} = {}\n", s.write(k)));
    format!("# generated by {} on 2026-01-01 at 00:00:00 UTC\n{}", prusa_engine::file::BY, lines.collect::<String>())
}
/// Models next to each other in the middle of the bed, as the original does with --center and --dont-arrange
fn slice(plain: &[String], set: &[(String, String)]) -> Out<Made> {
    let mut all = Settings::default();
    let given = String::from_utf8_lossy(&read(&plain[0])?).into_owned();
    let lines = given.lines().filter(|l| !l.starts_with(['#', ';'])).filter_map(|l| l.split_once('='));
    let given = lines.map(|(k, v)| (k.trim().to_string(), v.trim().to_string()));
    for (key, v) in given.chain(set.iter().cloned()) {
        all.read(&key, &v)?;
    }
    all.finish()?;
    let mut model = Model::default();
    for path in &plain[2..] {
        let name = path.rsplit('/').next().unwrap_or(path);
        let shape = std::sync::Arc::new(files::read(name, &read(path)?)?);
        let part = Part {
            name: name.into(),
            kind: Kind::Part,
            place: shape.place(),
            shape,
            own: Settings::default(),
            paint: Default::default(),
        };
        let place = prusa_engine::model::HERE;
        model.things.push(Thing { name: name.into(), file: name.into(), parts: vec![part], place, ..Thing::default() });
    }
    let bounds =
        |t: &Thing| reach(t.printed(&t.place).flat_map(|(p, m)| p.shape.corners.iter().map(move |c| put(&m, *c))));
    let whole = reach(model.things.iter().flat_map(&bounds));
    let bed = all.points("bed_shape");
    let ends = |k: usize| bed.iter().map(|p| p[k]).fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
    for t in &mut model.things {
        let low = bounds(t)[0][2];
        for k in 0..2 {
            let (a, b) = ends(k);
            t.place[k][3] += (a + b) / 2.0 - (whole[0][k] + whole[1][k]) / 2.0;
        }
        t.place[2][3] -= low;
    }
    let paints = Paints::new(&model, all.nums("nozzle_diameter").len());
    let (when, random) = now();
    let ask = Ask { when, random, drawn: true, tell: &|_| true };
    prepare(&model, &paints, &all, &ask)?.write(&model, &ask)
}

fn go(what: &str, plain: &[String], set: &[(String, String)]) -> Out<()> {
    match (what, plain.len()) {
        ("run", 2) => run(&plain[0], &plain[1]),
        ("resolve", 2..) => {
            let names: Vec<String> = plain[..1].iter().chain(&plain[2..]).cloned().collect();
            write(&plain[1], ini(&resolve(&names, set)?).as_bytes())
        }
        ("slice", 3..) => {
            let start = Instant::now();
            let made = slice(plain, set)?;
            write(&plain[1], &made.gcode)?;
            println!(
                "{:.3} s, {} layers, {:.0} s to print, {:.0} mm, {} bytes",
                start.elapsed().as_secs_f64(),
                made.layers,
                made.time,
                made.filament,
                made.gcode.len()
            );
            made.warnings.iter().for_each(|w| println!("! {w}"));
            Ok(())
        }
        ("pack", 2) => pack::pack(&plain[0], &plain[1]),
        _ => {
            println!(
                "prusa-cli pack resources/profiles to\nprusa-cli resolve printer.json settings.ini [nozzle [quality [filament ..]]]\nprusa-cli run calls.json to\nprusa-cli slice settings.ini out.gcode model.stl .. [-s key=value] [-j threads]"
            );
            Ok(())
        }
    }
}
fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    let what = args.next().unwrap_or_default();
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (mut plain, mut set) = (vec![], vec![]);
    while let Some(a) = args.next() {
        match &a[..] {
            "-s" => {
                let s = args.next().unwrap_or_default();
                let (key, v) = s.split_once('=').unwrap_or((&s, ""));
                set.push((key.to_string(), v.to_string()));
            }
            "-j" => threads = args.next().and_then(|n| n.parse().ok()).unwrap_or(threads),
            _ => plain.push(a),
        }
    }
    par::expect(threads.saturating_sub(1));
    let done = std::thread::scope(|s| {
        // As much stack as the threads of the page have
        let thread = || std::thread::Builder::new().stack_size(4 << 20);
        (1..threads).for_each(|_| drop(thread().spawn_scoped(s, par::work)));
        let done = go(&what, &plain, &set);
        par::finish();
        done
    });
    match done {
        Ok(()) => 0.into(),
        Err(e) => {
            eprintln!("{e}");
            1.into()
        }
    }
}
