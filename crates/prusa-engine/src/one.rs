//! One print: a model and settings in, G-code out

use crate::check::{check, too_large};
use crate::file::{write, Made, When};
use crate::model::Model;
use crate::options::{Settings, Value};
use crate::start::Paints;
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
