//! A whole G-code file: what `GCodeGenerator::do_export` and `GCodeProcessor` write of a print, with all that the user's own
//! codes can ask for

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::{Mutex, MutexGuard};

use serde_json::Value as Json;

use crate::bgcode::{self, About};
use crate::check::parameters;
use crate::codes::{process, Named, Opt, Words};
use crate::config::flavor;
use crate::cooling::{self, cool};
use crate::estimate::{self, duration, Estimate, Limit, Limits, Move};
use crate::export::{Export, Made as Layer, Pieces};
use crate::model::{sizes, Model};
use crate::options::{retract_keys, Settings, Value};
use crate::par;
use crate::pressure::Pressure;
use crate::reader::Reader;
use crate::replace::Replace;
use crate::spiral::Spiral;
use crate::text::general_to;
use crate::whole::{Told, Whole};
use crate::writing::{Host, State, Var, Vars};

type Out<T> = Result<T, String>;
pub const BY: &str = "PrusaSlicer 2.9.8";

/// Year, month, day, hour, minute and second, for all and where the user is
#[derive(Clone, Copy)]
pub struct When {
    pub utc: [i32; 6],
    pub here: [i32; 6],
}
impl When {
    /// `Utils::utc_timestamp`
    fn text(&self) -> String {
        let [y, m, d, h, min, s] = self.utc;
        format!("{y:04}-{m:02}-{d:02} at {h:02}:{min:02}:{s:02} UTC")
    }
}
/// What there is of a print in the end
#[derive(Default)]
pub struct Made {
    pub gcode: Vec<u8>,
    /// The same as text, if the printer wants it packed in binary
    pub text: Vec<u8>,
    pub time: f64,
    /// For each of the app's kinds of lines, see LINES in web/src/view.js
    pub times: [f64; 12],
    pub filament: f64,
    pub grams: f64,
    /// For each nozzle
    pub filaments: Vec<f64>,
    pub grams_each: Vec<f64>,
    pub layers: usize,
    /// To draw it: where each line goes, and what it is
    pub path: Vec<f32>,
    pub path_layers: Vec<u32>,
    pub warnings: Vec<String>,
}

fn at<T: Copy + Default>(l: &[T], i: usize) -> T {
    l.get(i).or(l.first()).copied().unwrap_or_default()
}
fn list(l: &[f64]) -> String {
    l.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(", ")
}

/// What codes know and change on the way
#[derive(Default)]
struct Known {
    known: Named,
    out: Named,
    global: Named,
    random: u64,
    failed: BTreeMap<String, String>,
}
struct Codes<'a> {
    all: &'a Settings,
    now: Mutex<Known>,
}
impl Codes<'_> {
    fn hold(&self) -> MutexGuard<'_, Known> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}
/// The first three can change, and only the last two count for all nozzles together.
const OF_NOZZLES: [&str; 5] = ["e_retracted", "e_restart_extra", "e_position", "extruded_volume", "extruded_weight"];
impl Host for Codes<'_> {
    fn code(&self, _: &str, template: &str, nozzle: usize, vars: Vars, state: &mut State) -> Out<String> {
        let one = |(name, v): &(&str, Var)| {
            let v = match *v {
                Var::Whole(v) => Opt::int(v),
                Var::Number(v) => Opt::num(v),
                Var::All(n, v) => Opt::ints(vec![v; n]),
            };
            (name.to_string(), v)
        };
        let given: Named = vars.iter().map(one).collect();
        let now = &mut *self.hold();
        let count = state.nozzles.len();
        now.out.insert("position".into(), Opt::nums(state.at.to_vec()));
        let changes = |k: usize| k < 2 || k == 2 && !self.all.yes("use_relative_e_distances");
        for (k, name) in OF_NOZZLES.iter().enumerate().filter(|_| count > 0) {
            let each: Vec<f64> = state.nozzles.iter().map(|n| n[k]).collect();
            if k > 2 {
                let sum = each.iter().fold(0.0, |s, v| s + v);
                now.known.insert(format!("{name}_total"), Opt::num(sum));
                now.known.insert(name.to_string(), Opt::nums(each));
            } else if changes(k) {
                now.out.insert(name.to_string(), Opt::nums(each));
            }
        }
        let words = Words {
            given: Some(&given),
            known: Some(&now.known),
            settings: self.all,
            out: Some(&mut now.out),
            global: Some(&mut now.global),
            nozzle,
            random: Some(&mut now.random),
        };
        let text = process(template, words)?;
        let read = |name: &str, n: usize| match now.out.get(name).map(|o| &o.value) {
            Some(Value::Nums(l)) if l.len() == n => Ok(l.clone()),
            _ => Err(format!("\"{name}\" output variable must not be resized by the script.")),
        };
        let place = read("position", 3)?;
        for k in [2, 0, 1].into_iter().filter(|k| count > 0 && changes(*k)) {
            for (n, v) in state.nozzles.iter_mut().zip(read(OF_NOZZLES[k], count)?) {
                n[k] = v;
            }
        }
        state.at = [place[0], place[1], place[2]];
        Ok(text)
    }
    fn failed(&self, name: &str, why: &str) {
        self.hold().failed.entry(name.into()).or_insert(why.into());
    }
    fn set(&self, name: &str, value: i32) {
        self.hold().known.insert(name.into(), Opt::int(value));
    }
    fn warn(&self, _: bool, _: &str) {}
}
/// `parse_custom_parameters_to_dynamic_config`
fn own_parameters(all: &Settings, to: &mut Named) {
    let one = |v: &Json| match v {
        Json::Number(n) if n.is_f64() => Opt::num(n.as_f64().unwrap_or(0.0)),
        Json::Number(n) => Opt::int(n.as_i64().unwrap_or(0) as i32),
        Json::Bool(v) => Opt::yes(*v),
        Json::String(s) => Opt::text(s),
        _ => Opt::int(i32::MAX),
    };
    for (of, key) in [("print", "custom_parameters_print"), ("printer", "custom_parameters_printer")] {
        for (name, v) in parameters(all.text(key)).unwrap_or_default() {
            to.insert(format!("custom_parameter_{of}_{name}"), one(&v));
        }
    }
    let filaments = all.texts("custom_parameters_filament");
    for (i, s) in filaments.iter().enumerate() {
        for (name, v) in parameters(s).unwrap_or_default().into_iter().filter(|p| !p.1.is_null()) {
            let v = one(&v);
            let n = filaments.len();
            let own = to.entry(format!("custom_parameter_filament_{name}")).or_insert_with(|| match &v.value {
                Value::Nums(_) => Opt::nums(vec![f64::NAN; n]),
                Value::Ints(_) => Opt::ints(vec![i32::MAX; n]),
                Value::Flags(_) => Opt { value: Value::Flags(vec![255; n]), ..Opt::flags(&[]) },
                _ => Opt::texts(vec![String::new(); n]),
            });
            match (&mut own.value, v.value) {
                (Value::Nums(l), Value::Nums(v)) => l[i] = v[0],
                (Value::Ints(l), Value::Ints(v)) => l[i] = v[0],
                (Value::Flags(l), Value::Flags(v)) => l[i] = v[0],
                (Value::Texts(l), Value::Texts(v)) => l[i].clone_from(&v[0]),
                _ => {}
            }
        }
    }
}
/// What codes can ask for besides settings
fn known(all: &Settings, model: &Model, told: &Told, hull: &[crate::clipper::Pt], when: &When) -> Named {
    let mut out = Named::new();
    for (name, key) in [
        ("print_preset", "print_settings_id"),
        ("filament_preset", "filament_settings_id"),
        ("printer_preset", "printer_settings_id"),
        ("physical_printer_preset", "physical_printer_settings_id"),
    ] {
        out.extend(all.get(key).and_then(|v| Opt::of(key, v)).map(|v| (name.to_string(), v)));
    }
    for key in retract_keys() {
        let own = all.get(&format!("filament_{key}")).filter(|o| !o.all_nil());
        if let (Some(own), Some(mut v)) = (own, all.get(key).cloned()) {
            if v.override_with(own) {
                out.extend(Opt::of(key, &v).map(|v| (key.clone(), v)));
            }
        }
    }
    own_parameters(all, &mut out);
    let mut put = |key: &str, v: Opt| drop(out.insert(key.into(), v));
    put("wipe_tower_x", Opt::num(model.tower[0]));
    put("wipe_tower_y", Opt::num(model.tower[1]));
    put("wipe_tower_rotation_angle", Opt::num(model.turn));
    let [y, m, d, h, min, s] = when.here;
    put("timestamp", Opt::text(&format!("{y}{m:02}{d:02}-{h:02}{min:02}{s:02}")));
    for (key, v) in ["year", "month", "day", "hour", "minute", "second"].iter().zip(when.here) {
        put(key, Opt::int(v));
    }
    let count = model.things.len() as i32;
    put("num_objects", Opt::int(count));
    put("num_instances", Opt::int(count));
    let scale = |t: &crate::model::Thing| {
        let [x, y, z] = sizes(&t.place).map(|v| general_to(v * 100.0, 17));
        format!("x:{x}% y:{y}% z:{z}%")
    };
    put("scale", Opt::texts(model.things.iter().map(scale).collect()));
    let name = |t: &crate::model::Thing| if t.name.is_empty() { t.file.clone() } else { t.name.clone() };
    if let Some(name) = model.things.iter().map(name).find(|n| !n.is_empty()) {
        let name = name.rsplit('/').next().unwrap_or("");
        put("input_filename_base", Opt::text(name.rfind('.').map_or(name, |i| &name[..i])));
    }
    let used = told.nozzles.last().map_or(0, |n| *n as usize + 1);
    put("extruded_volume", Opt::nums(vec![0.0; used]));
    put("extruded_weight", Opt::nums(vec![0.0; used]));
    put("extruded_volume_total", Opt::num(0.0));
    put("extruded_weight_total", Opt::num(0.0));
    put("zhop", Opt::num(0.0));
    let [first, changes] = told.runs[0].map(|v| v as i32);
    for key in ["initial_tool", "initial_extruder", "current_extruder"] {
        put(key, Opt::int(first));
    }
    put("total_layer_count", Opt::int(told.layers as i32));
    put("current_object_idx", Opt::int(0));
    put("has_wipe_tower", Opt::yes(told.tower));
    let primes = told.tower && all.yes("single_extruder_multi_material_priming");
    put("has_single_extruder_multi_material_priming", Opt::yes(primes));
    put("total_toolchanges", Opt::int(changes));
    let hull: Vec<[f64; 2]> = hull.iter().map(|p| [p.x as f64 * 0.000001, p.y as f64 * 0.000001]).collect();
    for (name, points) in [("print_bed", all.points("bed_shape")), ("first_layer_print", &hull)] {
        let of = |f: fn(f64, f64) -> f64, k: usize| points.iter().map(|p| p[k]).reduce(f).unwrap_or(0.0);
        let (low, high) = ([of(f64::min, 0), of(f64::min, 1)], [of(f64::max, 0), of(f64::max, 1)]);
        put(&format!("{name}_min"), Opt::nums(low.to_vec()));
        put(&format!("{name}_max"), Opt::nums(high.to_vec()));
        put(&format!("{name}_size"), Opt::nums(vec![high[0] - low[0], high[1] - low[1]]));
    }
    put("first_layer_print_convex_hull", Opt::points(hull));
    let nozzles = all.nums("nozzle_diameter").len();
    put("num_extruders", Opt::int(nozzles as i32));
    let used: Vec<bool> = (0..nozzles.max(255)).map(|n| told.all.contains(&(n as u32))).collect();
    put("is_extruder_used", Opt::flags(&used));
    out
}

/// `get_extrusion_axis`
fn letter(all: &Settings) -> u8 {
    match all.int("gcode_flavor") {
        9 | 10 => b'A',
        12 => 0,
        _ => all.text("extrusion_axis").bytes().next().unwrap_or(0),
    }
}
/// `GCodeProcessor::apply_config`
fn estimate(all: &Settings) -> Estimate {
    let how = all.int("gcode_flavor");
    let firmware = [flavor::REPRAP, flavor::MARLIN_OLD, flavor::MARLIN, flavor::KLIPPER].contains(&how);
    let usage = all.int("machine_limits_usage");
    let own = firmware && usage != 2;
    let from = if own { all } else { crate::options::full() };
    let limit = |key: &str| Limit::new(from.nums(&format!("machine_{key}")));
    let each = |of: &str| ["x", "y", "z", "e"].map(|a| limit(&format!("max_{of}_{a}")));
    let mut limits = Limits {
        speed: each("feedrate"),
        acceleration: each("acceleration"),
        jerk: each("jerk"),
        junction: limit("max_junction_deviation"),
        least_print: limit("min_extruding_rate"),
        least_travel: limit("min_travel_rate"),
        print: limit("max_acceleration_extruding"),
        retract: limit("max_acceleration_retracting"),
        travel: limit("max_acceleration_travel"),
    };
    // These are in M203 of RepRapFirmware, which is not written.
    if own && how == flavor::REPRAP {
        let none = |key: &str| Limit::new(&vec![0.0; from.nums(key).len()]);
        limits.least_travel = none("machine_min_travel_rate");
        limits.least_print = none("machine_min_extruding_rate");
    }
    if ![flavor::REPETIER, flavor::MARLIN, flavor::REPRAP].contains(&how) || usage != 0 {
        limits.travel = Limit::default();
    }
    let count = all.nums("nozzle_diameter").len();
    let notes = all.text("printer_notes");
    let near = |key: &str| all.num(key) as f32;
    let one_nozzle = all.yes("single_extruder_multi_material") && count > 1 && all.yes("wipe_tower");
    let set = estimate::Settings {
        limits,
        flavor: how,
        filament: letter(all) as i32,
        relative: all.yes("use_relative_e_distances") as i32,
        silent: is_silent(all) as i32,
        xl: (notes.contains("PRINTER_VENDOR_PRUSA3D") && notes.contains("PRINTER_MODEL_XL")) as i32,
        remaining: all.yes("remaining_times") as i32,
        volumetric: all.yes("use_volumetric_e") as i32,
        parking: if one_nozzle { near("parking_pos_retraction") } else { 0.0 },
        loading: if one_nozzle { near("extra_loading_move") } else { 0.0 },
        compensation: all.num("used_filament_compensation"),
        first_height: all.share("first_layer_height").value.abs() as f32,
        z_offset: near("z_offset"),
    };
    let nozzle = |i: usize| {
        let num = |key: &str| at(all.nums(key), i) as f32;
        estimate::Nozzle {
            diameter: num("filament_diameter"),
            density: num("filament_density"),
            cost: num("filament_cost"),
            offset: at(all.points("extruder_offset"), i).map(|v| v as f32),
            temperature: at(all.ints("temperature"), i),
            first_temperature: at(all.ints("first_layer_temperature"), i),
        }
    };
    let times = |key: &str| all.nums(key).iter().map(|v| *v as f32).collect::<Vec<_>>();
    let nozzles: Vec<_> = (0..count).map(nozzle).collect();
    Estimate::new(set, &nozzles, &times("filament_load_time"), &times("filament_unload_time"))
}
fn is_silent(all: &Settings) -> bool {
    [flavor::MARLIN_OLD, flavor::MARLIN].contains(&all.int("gcode_flavor")) && all.yes("silent_mode")
}

/// `CoolingBuffer`
struct Cools<'a> {
    nozzles: Vec<cooling::Nozzle>,
    used: &'a [u32],
    change: &'static str,
    filament: u8,
    relative: bool,
    remarks: bool,
    fan: cooling::Fan,
    speed: f32,
    now: cooling::State,
    text: Vec<u8>,
}
impl<'a> Cools<'a> {
    fn new(all: &Settings, used: &'a [u32], first: u32, change: &'static str) -> Cools<'a> {
        let nozzle = |i: usize| {
            let num = |key: &str| at(all.nums(key), i);
            let int = |key: &str| at(all.ints(key), i);
            let yes = |key: &str| at(all.flags(key), i) as i32;
            cooling::Nozzle {
                least_speed: num("min_print_speed") as f32,
                slow_below: int("slowdown_below_layer_time") as f32,
                fan_below: int("fan_below_layer_time") as f32,
                transition: num("cooling_perimeter_transition_distance"),
                cools: yes("cooling"),
                logic: match int("cooling_slowdown_logic") {
                    0 => cooling::Logic::Uniform,
                    1 => cooling::Logic::Steady,
                    _ => cooling::Logic::Proportional,
                },
                least_fan: int("min_fan_speed"),
                most_fan: int("max_fan_speed"),
                bridge_fan: int("bridge_fan_speed"),
                full_from: int("full_fan_speed_layer"),
                off_until: int("disable_fan_first_layers"),
                always: yes("fan_always_on"),
            }
        };
        let speed = all.num("travel_speed") as f32;
        Cools {
            nozzles: (0..used.iter().max().map_or(1, |n| *n as usize + 1)).map(nozzle).collect(),
            used,
            change,
            filament: letter(all),
            relative: all.yes("use_relative_e_distances"),
            remarks: all.yes("gcode_comments"),
            fan: match all.int("gcode_flavor") {
                3 => cooling::Fan::Teacup,
                flavor::MAKERWARE | flavor::SAILFISH => cooling::Fan::MakerWare,
                9 | 10 => cooling::Fan::Mach3,
                _ => cooling::Fan::Usual,
            },
            speed,
            now: cooling::State { at: [0.0, 0.0, 0.0, 0.0, speed], fan: -1, nozzle: first },
            text: vec![],
        }
    }
    fn reset(&mut self, at: [f64; 3], nozzle: u32) {
        let [x, y, z] = at.map(|v| v as f32);
        self.now = cooling::State { at: [x, y, z, 0.0, self.speed], fan: -1, nozzle };
    }
    fn layer(&mut self, text: Vec<u8>, id: usize, flush: bool) -> Vec<u8> {
        if self.text.is_empty() {
            self.text = text;
        } else {
            self.text.extend(text);
        }
        if !flush {
            return vec![];
        }
        let how = cooling::How {
            nozzles: &self.nozzles,
            used: self.used,
            change: self.change,
            filament: self.filament,
            relative: self.relative,
            remarks: self.remarks,
            fan: self.fan,
        };
        cool(&std::mem::take(&mut self.text), &how, &mut self.now, id as i32)
    }
}

/// `GCodeOutputStream`: the file so far
struct Text<'a> {
    text: Vec<u8>,
    estimate: Estimate,
    replace: Option<&'a Replace>,
}
impl Text<'_> {
    fn put(&mut self, s: &[u8]) {
        self.text.extend_from_slice(s);
        self.estimate.feed(s);
    }
    /// With the user's own replacements, for those that they are for
    fn pieces(&mut self, all: Pieces) -> Out<()> {
        for (own, s) in all {
            match self.replace.filter(|_| own) {
                Some(r) => {
                    let s = r.layer(s.as_bytes())?;
                    self.put(&s);
                }
                None => self.put(s.as_bytes()),
            }
        }
        Ok(())
    }
}
/// A layer on its way
#[derive(Default)]
struct Item {
    /// Nothing for what is not a layer
    of: Option<Layer>,
    text: Vec<u8>,
}
/// `make_and_check_thumbnail_list`: what is wrong with the pictures that a printer wants. There are none here.
fn pictures(s: &str) -> Out<()> {
    let number = |s: &str| crate::text::real::<f64>(s.trim_start().as_bytes()).map_or(0.0, |v| v.0);
    let (mut odd, mut far, mut ends) = (false, false, false);
    for one in s.split_terminator(',') {
        let Some((x, rest)) =
            one.split_once('x').filter(|p| !p.0.is_empty() && !p.1.is_empty() && !p.1.starts_with('/'))
        else {
            odd = true;
            continue;
        };
        let (y, end) = rest.split_once('/').unwrap_or((rest, ""));
        if ![number(x), number(y)].iter().all(|v| 0.0 < *v && *v < 1000.0) {
            far = true;
            continue;
        }
        let end = end.split('/').next().unwrap_or("").to_ascii_uppercase();
        ends |= !["", "PNG", "JPG", "QOI"].contains(&&end[..]);
    }
    let mut out = String::new();
    if odd {
        out += "\n - Invalid input format. Expected vector of dimensions in the following format: \"XxY/EXT, XxY/EXT, ...\"";
    }
    if far {
        out += "\n - Input value is out of range";
    }
    if ends {
        out += "\n - Some extension in the input is invalid";
    }
    if out.is_empty() {
        Ok(())
    } else {
        Err(format!("Invalid thumbnails value:{out}"))
    }
}
/// `encode_full_config`
fn settings(all: &Settings) -> Vec<(String, String)> {
    let secret = ["compatible_printers", "compatible_prints", "print_host", "printhost_apikey", "printhost_cafile"];
    all.0.keys().filter(|k| !secret.contains(&&k[..])).map(|k| (k.clone(), all.write(k))).collect()
}

/// `all`: a full set of settings, as `one::slice` has it. `middle`: where the bed's middle is, to get what to draw. `goes`: whether to go on
pub fn write(
    mut whole: Whole,
    model: &Model,
    all: &Settings,
    when: &When,
    random: u64,
    middle: Option<[f64; 2]>,
    goes: &(dyn Fn() -> bool + Sync),
) -> Out<Made> {
    let goes = || if goes() { Ok(()) } else { Err("Stopped.".to_string()) };
    let binary = all.yes("binary_gcode");
    pictures(all.text("thumbnails"))?;
    let secretless = settings(all);
    let list_of = all.texts("gcode_substitutions");
    let replace = if list_of.is_empty() {
        None
    } else {
        Some(Replace::new(&list_of.iter().map(|s| s.as_bytes()).collect::<Vec<_>>())?)
    };
    goes()?;
    let mut out = Text { text: vec![], estimate: estimate(all), replace: replace.as_ref() };
    if !binary {
        out.put(format!("; generated by {BY} on {}\n", when.text()).as_bytes());
        out.put(b"\n");
    }

    let print = whole.print().map_err(|e| e.text())?;
    let (told, hull) = (std::mem::take(&mut whole.told), std::mem::take(&mut whole.hull));
    drop(whole);
    let codes = Codes {
        all,
        now: Mutex::new(Known { known: known(all, model, &told, &hull, when), random, ..Known::default() }),
    };
    let together = !all.yes("complete_objects");
    let primes = told.tower && all.yes("single_extruder_multi_material_priming");
    let export = Export::new(&print, &codes)?;
    let cools = Mutex::new(Cools::new(all, &told.nozzles, told.runs[0][0], export.change()));
    let hold_cools = || cools.lock().unwrap_or_else(|e| e.into_inner());
    let relative = all.yes("use_relative_e_distances");
    let spiral = all.yes("spiral_vase").then(|| {
        let reader = Reader { at: [0.0, 0.0, all.num("z_offset") as f32, 0.0, 0.0], filament: letter(all), relative };
        let widest = all.nums("nozzle_diameter").iter().copied().fold(0.0, f64::max);
        Mutex::new((Spiral::new(reader, (2.0 * widest) as f32), false))
    });
    let (rise, fall) = (
        all.num("max_volumetric_extrusion_rate_slope_positive"),
        all.num("max_volumetric_extrusion_rate_slope_negative"),
    );
    let pressure = (rise > 0.0 || fall > 0.0).then(|| {
        let p = Pressure::new(rise, fall, all.nums("filament_diameter"), relative);
        Mutex::new((p, None::<Option<Layer>>))
    });

    goes()?;
    out.pieces(export.begin(told.layers as u32))?;
    for (run, [first, _]) in told.runs.iter().enumerate() {
        goes()?;
        out.pieces(export.start(run)?)?;
        let count = export.count(run);
        if !together {
            hold_cools().reset(export.at(), *first);
        } else if primes && count > 0 {
            if let Some(last) = told.all.last() {
                hold_cools().now.nozzle = *last;
            }
        }
        let file = Mutex::new(&mut out);
        let fit = |k: usize, _: &mut Item| {
            if k < count {
                goes()?;
                export.fit(run, k);
            }
            Ok(())
        };
        let make = |k: usize, i: &mut Item| {
            if k < count {
                goes()?;
                let mut made = export.layer(run, k)?;
                i.text = std::mem::take(&mut made.text).into_bytes();
                i.of = Some(made);
            }
            Ok(())
        };
        let turn = |_: usize, i: &mut Item| {
            if let (Some(l), Some(s)) = (&i.of, &spiral) {
                let (s, was) = &mut *s.lock().unwrap_or_else(|e| e.into_inner());
                i.text = s.layer(&i.text, l.spiral, l.spiral && !*was, l.id == count.wrapping_sub(1));
                *was = l.spiral;
            }
            Ok(())
        };
        // It gives each layer once it knows the next one.
        let even = |_: usize, i: &mut Item| {
            if let Some(p) = &pressure {
                let (p, before) = &mut *p.lock().unwrap_or_else(|e| e.into_inner());
                let made = p.layer(i.of.is_some().then_some(&i.text[..]), before.is_some());
                let text = made.map_err(|_| "PressureEqualizer: Error parsing a float".to_string())?;
                i.text = text;
                let now = i.of.take();
                i.of = before.take().flatten();
                *before = now.map(Some);
            }
            Ok(())
        };
        let calm = |_: usize, i: &mut Item| {
            if let Some(l) = &i.of {
                i.text = hold_cools().layer(std::mem::take(&mut i.text), l.id, l.flush);
            }
            Ok(())
        };
        let change = |_: usize, i: &mut Item| {
            if let Some(r) = &replace {
                i.text = r.layer(&i.text)?;
            }
            Ok(())
        };
        let end = |_: usize, i: &mut Item| {
            file.lock().unwrap_or_else(|e| e.into_inner()).put(&std::mem::take(&mut i.text));
            Ok(())
        };
        let mut steps: Vec<par::Step<Item, String>> = vec![&fit, &make];
        if spiral.is_some() {
            steps.push(&turn);
        }
        if pressure.is_some() {
            steps.push(&even);
        }
        steps.push(&calm);
        if replace.is_some() {
            steps.push(&change);
        }
        steps.push(&end);
        par::line(count + pressure.is_some() as usize, 12, &steps)?;
    }
    let (pieces, sum) = export.end(!binary)?;
    out.pieces(pieces)?;
    let changes = told.runs.last().map_or(0, |r| r[1]);

    let mut about = About::default();
    if binary {
        about.file = vec![("Producer".into(), BY.into()), ("Produced on".into(), when.text())];
        const SHORT: [&str; 13] = [
            "printer_model",
            "filament_type",
            "filament_abrasive",
            "nozzle_diameter",
            "nozzle_high_flow",
            "bed_temperature",
            "brim_width",
            "fill_density",
            "layer_height",
            "temperature",
            "ironing",
            "support_material",
            "extruder_colour",
        ];
        about.printer = SHORT.iter().filter_map(|k| secretless.iter().find(|l| l.0 == *k).cloned()).collect();
        about.printer.push(("max_layer_z".into(), format!("{:.2}", sum.highest)));
        about.printer.push(("objects_info".into(), export.json()));
    } else {
        out.put(b"\n");
        out.put(format!("; total filament used [g] = {:.2}\n", sum.weight).as_bytes());
        out.put(format!("; total filament cost = {:.2}\n", sum.cost).as_bytes());
        out.put(format!("; total filament used for wipe tower [g] = {:.2}\n", sum.tower_weight).as_bytes());
        if changes > 0 {
            out.put(format!("; total toolchanges = {changes}\n").as_bytes());
        }
        out.put(b";_GP_ESTIMATED_PRINTING_TIME_PLACEHOLDER\n");
        let lines: String = secretless.iter().map(|(k, v)| format!("; {k} = {v}\n")).collect();
        out.put(format!("\n; prusaslicer_config = begin\n{lines}; prusaslicer_config = end\n").as_bytes());
        // MK2 and MK3, but not MK3.5
        let printer = all.text("printer_model");
        if printer.starts_with("MK2") || printer.starts_with("MK3") && !printer.starts_with("MK3.") {
            let own = all.text("end_gcode").split_terminator('\n').map(str::trim_ascii);
            let mut stops = own.filter(|l| *l == "M84" || l.starts_with("M84 ") || l.starts_with("M84;"));
            if let Some(l) = stops.next() {
                out.put(format!("{l}\n").as_bytes());
            }
        }
    }
    goes()?;
    drop(export);
    drop(print);
    let failed = codes.now.into_inner().unwrap_or_else(|e| e.into_inner()).failed;
    if !failed.is_empty() {
        let all: String = failed.iter().map(|(name, why)| format!("{name}\n{why}\n")).collect();
        return Err(format!("G-code export failed due to invalid custom G-code sections:\n\n{all}"));
    }

    // `GCodeProcessor::finalize`
    let Text { text, mut estimate, .. } = out;
    let done = estimate.finish(&text);
    drop(text);
    let mut made = Made { time: done.times[0] as f32 as f64, layers: told.tallest, ..Made::default() };
    if binary {
        let [mm, cm3, g, cost] = std::array::from_fn(|k| list(&done.filament[k]));
        let tower = format!("{:.2}", sum.tower_weight);
        let put = |to: &mut Vec<_>, key: &str, v: &str| to.push((key.to_string(), v.to_string()));
        let (one, two) = (&mut about.print, &mut about.printer);
        put(one, "filament used [mm]", &mm);
        put(one, "filament used [cm3]", &cm3);
        put(one, "filament used [g]", &g);
        put(one, "filament cost", &cost);
        put(one, "total filament used [g]", &format!("{:.2}", done.grams));
        put(one, "total filament cost", &format!("{:.2}", done.cost));
        put(one, "total filament used for wipe tower [g]", &tower);
        put(two, "filament used [mm]", &mm);
        put(two, "filament used [g]", &g);
        put(two, "filament cost", &cost);
        put(two, "filament used [cm3]", &cm3);
        put(two, "total filament used for wipe tower [g]", &tower);
        if changes > 0 {
            put(one, "total toolchanges", &changes.to_string());
            put(two, "total toolchanges", &changes.to_string());
        }
        for (k, mode) in ["normal", "silent"].iter().enumerate().take(1 + is_silent(all) as usize) {
            let time = duration(done.times[k] as f32);
            put(one, &format!("estimated printing time ({mode} mode)"), &time);
            let first = duration(done.first_layers[k]);
            put(one, &format!("estimated first layer printing time ({mode} mode)"), &first);
            put(two, &format!("estimated printing time ({mode} mode)"), &time);
        }
        about.settings = secretless;
        (made.gcode, made.text) = bgcode::write(&about, &done.text)
            .ok_or("GCode processor post process export failed.\nIs the disk full?")?;
    } else {
        made.gcode = done.text;
    }
    // `update_print_estimated_stats`
    let (wide, heavy) = (all.nums("filament_diameter"), all.nums("filament_density"));
    made.filaments = vec![0.0; wide.len()];
    made.grams_each = vec![0.0; wide.len()];
    for (k, &volume) in done.used.iter().enumerate().filter(|u| *u.1 >= 0.0) {
        if told.nozzles.contains(&(k as u32)) {
            let r = 0.5 * at(wide, k);
            made.filament += volume / (PI * (r * r));
            made.grams += volume * at(heavy, k) * 0.001;
        }
        if k < wide.len() && wide[k] > 0.0 {
            made.filaments[k] = volume / (0.25 * PI * wide[k] * wide[k]);
            made.grams_each[k] = volume * heavy[k.min(heavy.len() - 1)] * 0.001;
        }
    }
    if let Some(middle) = middle {
        draw(&mut made, estimate.moves(), middle);
    }
    Ok(made)
}

/// The app's kinds of lines: see LINES in web/src/view.js
fn kind(m: &Move) -> u32 {
    match (m.kind, m.role) {
        (estimate::Kind::Travel, _) => 8,
        (estimate::Kind::Extrude, role) => match role {
            2 | 3 => 1,
            1 | 9 => 2,
            5..=8 => 3,
            4 => 6,
            11 => 7,
            12 => 10,
            13 => 11,
            _ => 5,
        },
        _ => 9,
    }
}
fn draw(made: &mut Made, moves: &[Move], middle: [f64; 2]) {
    made.path.reserve(moves.len() * 4);
    let mut layer = 0;
    made.path_layers.push(0);
    for m in moves {
        let k = kind(m);
        made.times[k as usize] += (if 0.0 < m.time { m.time } else { 0.0 }) as f64;
        // The layers begin with the first line that is part of the print.
        while layer < m.layer {
            made.path_layers.push((made.path.len() / 4) as u32);
            layer += 1;
        }
        let small = |v: f32| (v.round() as i64 as u32).min(4095);
        let width = if m.kind == estimate::Kind::Extrude { small(m.width * 100.0) } else { 0 };
        let bits = k | width << 8 | small(m.speed) << 20;
        let near = |k: usize| (m.to[k] as f64 - middle[k]) as f32;
        made.path.extend([near(0), near(1), m.to[2], f32::from_bits(bits)]);
    }
    made.path_layers.push((made.path.len() / 4) as u32);
}
