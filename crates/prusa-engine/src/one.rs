//! One print: a model and settings in, G-code out

use crate::check::{check, too_large};
use crate::file::{write, Made, When};
use crate::model::Model;
use crate::options::{Settings, Value};
use crate::slices::Mesh;
use crate::start::{unpack, Paints};
use crate::stream::Stream;
use crate::whole::{Job, Whole};

/// What there is to know besides the model and its settings
pub struct Ask<'a> {
    pub when: When,
    /// What `random` begins with
    pub random: u64,
    /// Whether to tell what to draw
    pub drawn: bool,
    /// Is told how far it is, up to 100, and says whether to go on
    pub tell: &'a (dyn Fn(i32) -> bool + Sync),
}
/// A print with all its shapes, for which the file is still to be written
pub struct Ready<'a> {
    whole: Whole<'a>,
    all: Settings,
    warnings: Vec<String>,
}
/// `all`: a full set of settings, see `Settings::finish`. `paints`: of this model, for as many nozzles
pub fn prepare<'a>(model: &'a Model, paints: &'a Paints, all: &Settings, ask: &Ask) -> Result<Ready<'a>, String> {
    if let Some(name) = too_large(model, all) {
        return Err(format!("{name} is too large for this printer."));
    }
    // `Print::apply` does this once more.
    let mut all = all.clone();
    for key in ["print_settings_id", "filament_settings_id", "printer_settings_id", "physical_printer_settings_id"] {
        if !all.has(key) {
            all.set(key, Value::Texts(vec![String::new()]));
        }
    }
    all.normal();
    let job = Job::new(model, paints, &all);
    let warnings = check(&job, model, &all)?;
    if job.sources.is_empty() {
        return Err("Nothing to print.".into());
    }
    let whole = Whole::new(job, ask.tell).map_err(|e| e.text())?;
    Ok(Ready { whole, all, warnings })
}
impl Ready<'_> {
    pub fn write(self, model: &Model, ask: &Ask) -> Result<Made, String> {
        let all = &self.all;
        let middle = ask.drawn.then(|| {
            let bed = all.points("bed_shape");
            std::array::from_fn(|k| {
                let of = |f: fn(f64, f64) -> f64| bed.iter().map(|p| p[k]).reduce(f).unwrap_or(0.0);
                (of(f64::min) + of(f64::max)) * 0.5
            })
        });
        let goes = || (ask.tell)(90);
        let made = write(self.whole, model, all, &ask.when, ask.random, middle, &goes)?;
        Ok(Made { warnings: self.warnings, ..made })
    }
}

/// What differs between what C++ made of a model and what comes out here
pub fn compare(model: &mut Stream, made: &mut Stream, meshes: &[Mesh]) -> Option<String> {
    let (all, model) = unpack(model, meshes);
    let paints = Paints::new(&model, all.nums("nozzle_diameter").len());
    let time = |s: &mut Stream| std::array::from_fn(|_| s.i32());
    let ask = Ask { when: When { utc: time(made), here: time(made) }, random: 1, drawn: true, tell: &|_| true };
    let ours = prepare(&model, &paints, &all, &ask).and_then(|r| r.write(&model, &ask));
    if !made.flag() {
        let why = made.text();
        // C++ also tells the names of its files.
        let known = why.contains("failed due to invalid custom G-code");
        return match ours {
            Err(e) if e == why || known && e.contains("failed due to invalid custom G-code") => None,
            Err(e) => Some(format!("fails with {e} and not {why}")),
            Ok(_) => Some(format!("does not fail with {why}")),
        };
    }
    let ours = match ours {
        Ok(m) => m,
        Err(e) => return Some(format!("fails: {e}")),
    };
    let bytes = |s: &mut Stream| {
        let n = s.size();
        s.bytes(n).to_vec()
    };
    let theirs = Made {
        gcode: bytes(made),
        text: bytes(made),
        time: made.f64(),
        times: std::array::from_fn(|_| made.f64()),
        filament: made.f64(),
        grams: made.f64(),
        filaments: made.list(Stream::f64),
        grams_each: made.list(Stream::f64),
        layers: made.size(),
        path: made.list(Stream::f32),
        path_layers: made.list(|s| s.i32() as u32),
        warnings: made.list(Stream::text),
    };
    let mut wrong = vec![];
    for (name, a, b) in [("G-code", &ours.gcode, &theirs.gcode), ("text", &ours.text, &theirs.text)] {
        if a != b {
            let k = a.iter().zip(b).take_while(|(x, y)| x == y).count();
            let around = |s: &[u8]| {
                let from = s[..k].iter().rposition(|c| *c == b'\n').map_or(0, |i| i + 1);
                String::from_utf8_lossy(&s[from..s.len().min(k + 80)]).into_owned()
            };
            let line = a[..k].iter().filter(|c| **c == b'\n').count() + 1;
            wrong.push(format!(
                "{name}, byte {k} of {} and {}, line {line}: {:?} and not {:?}",
                a.len(),
                b.len(),
                around(a),
                around(b)
            ));
            if let Ok(to) = std::env::var("TEXT") {
                drop(std::fs::write(format!("{to}/new"), a));
                drop(std::fs::write(format!("{to}/old"), b));
            }
        }
    }
    let rest = |m: &Made| {
        [
            format!("{:?}", (m.time, m.times, m.filament, m.grams, m.layers)),
            format!("{:?} {:?}", m.filaments, m.grams_each),
            format!("{:?}", m.warnings),
            format!("{:?}", m.path_layers),
        ]
    };
    for (a, b) in rest(&ours).iter().zip(&rest(&theirs)).filter(|(a, b)| a != b) {
        wrong.push(format!("{a:.600} and not {b:.600}"));
    }
    let bits = |m: &Made| m.path.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    if bits(&ours) != bits(&theirs) {
        wrong.push(format!("the drawing: {} and {} numbers", ours.path.len(), theirs.path.len()));
    }
    (!wrong.is_empty()).then(|| wrong.join("\n"))
}
