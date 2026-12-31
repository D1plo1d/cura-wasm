//! Whether a print can be made: PrusaSlicer's `Print::validate`, and `BuildVolume` for whether a model fits

use crate::config::{flavor, Share};
use crate::heights::{Heights, EPSILON};
use crate::holding::ORGANIC;
use crate::model::{near, put_near, Model, SUPPORTS};
use crate::object::{Kind, Trouble};
use crate::options::Settings;
use crate::start::used;
use crate::text::general;
use crate::whole::Job;
use serde_json::Value as Json;

type V2 = [f64; 2];

/// The shape of a bed, as far as it matters for what is on it
enum Bed {
    Box(V2, V2),
    Round(V2, f64),
    /// Around it, against the clock
    Hull(Vec<V2>),
}
fn minus(a: V2, b: V2) -> V2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn far(a: V2, b: V2) -> f64 {
    let d = minus(a, b);
    (d[0] * d[0] + d[1] * d[1]).sqrt()
}
fn cross(a: V2, b: V2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
/// The middle of the circle through three points
fn middle(a: V2, b: V2, c: V2) -> Option<V2> {
    let (p, q) = (minus(b, a), minus(c, a));
    let twice = 2.0 * cross(p, q);
    let [m, n] = [p, q].map(|v| v[0] * v[0] + v[1] * v[1]);
    (twice.abs() > EPSILON).then(|| [a[0] + (m * q[1] - n * p[1]) / twice, a[1] + (n * p[0] - m * q[0]) / twice])
}
impl Bed {
    fn new(shape: &[V2]) -> Option<Bed> {
        let count = shape.len();
        let next = |i: usize| shape[(i + 1) % count];
        let (mut low, mut high) = ([f64::MAX; 2], [-f64::MAX; 2]);
        for p in shape {
            for k in 0..2 {
                low[k] = low[k].min(p[k]);
                high[k] = high[k].max(p[k]);
            }
        }
        let area = (0..count).map(|i| cross(shape[i], next(i))).sum::<f64>() / 2.0;
        if count >= 4 && (area - (high[0] - low[0]) * (high[1] - low[1])).abs() < 1e-8 {
            return Some(Bed::Box(low, high));
        }
        if count < 3 {
            return None;
        }
        if let Some(c) = middle(shape[0], shape[count / 3], shape[count * 2 / 3]).filter(|_| count > 3) {
            let radius = shape.iter().map(|p| far(*p, c)).sum::<f64>() / count as f64;
            let half = |i: usize| [0.5 * (shape[i][0] + next(i)[0]), 0.5 * (shape[i][1] + next(i)[1])];
            if (0..count).all(|i| (far(shape[i], c) - radius).abs() <= 0.005 && radius - far(half(i), c) <= 3.0) {
                return Some(Bed::Round(c, radius));
            }
        }
        // Against the clock, and without what bends in
        let mut all = shape.to_vec();
        all.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        let mut out: Vec<V2> = vec![];
        for turn in 0..2 {
            let from = out.len();
            for p in &all {
                while out.len() >= from + 2 {
                    let [a, b] = [out[out.len() - 2], out[out.len() - 1]];
                    if cross(minus(b, a), minus(*p, a)) > 0.0 {
                        break;
                    }
                    out.pop();
                }
                out.push(*p);
            }
            out.pop();
            if turn == 0 {
                all.reverse();
            }
        }
        Some(Bed::Hull(out))
    }
    fn holds(&self, c: [f32; 3]) -> bool {
        let p = [c[0] as f64, c[1] as f64];
        match self {
            Bed::Box(low, high) => {
                (0..2).all(|k| c[k] >= (low[k] - EPSILON) as f32 && c[k] <= (high[k] + EPSILON) as f32)
            }
            Bed::Round(m, radius) => far(p, *m) < radius + EPSILON,
            Bed::Hull(all) => (0..all.len()).all(|i| {
                let (a, b) = (all[i], all[(i + 1) % all.len()]);
                cross(minus(b, a), minus(p, a)) >= -EPSILON * far(a, b)
            }),
        }
    }
}
/// The first thing that is not all on the bed, or higher than the printer. What is below the bed does not count.
pub fn too_large<'a>(model: &'a Model, all: &Settings) -> Option<&'a str> {
    let bed = Bed::new(all.points("bed_shape"))?;
    let most = all.num("max_print_height");
    let ground = -EPSILON as f32;
    let holds = |c: [f32; 3]| (most == 0.0 || c[2] as f64 <= most + EPSILON) && bed.holds(c);
    let fits = |t: &crate::model::Thing| {
        let mut some = false;
        for (p, m) in t.printed(&t.place) {
            let m = near(&m);
            let corners: Vec<[f32; 3]> = p.shape.corners.iter().map(|c| put_near(&m, *c)).collect();
            let above = |c: &&[f32; 3]| c[2] >= ground;
            some |= corners.iter().any(|c| above(&c));
            if !corners.iter().filter(above).all(|c| holds(*c)) {
                return false;
            }
            // Where it goes through the bed
            for f in &p.shape.faces {
                let c = f.map(|i| corners[i as usize]);
                for e in 0..3 {
                    let (a, b) = (c[(e + 2) % 3], c[e]);
                    if (a[2] < ground) != (b[2] < ground) {
                        let t = (ground - a[2]) / (b[2] - a[2]);
                        if !holds([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, ground]) {
                            return false;
                        }
                    }
                }
            }
        }
        some
    };
    model.things.iter().find(|t| !fits(t)).map(|t| &t.name[..])
}

/// Whether some G-code sets the extruder back to zero in a line of its own: `G92 E0`
fn resets(code: &str) -> bool {
    let line = |l: &str| -> Option<bool> {
        let blank = |c: char| c == ' ' || c == '\t';
        let l = l.trim_start_matches(blank).strip_prefix(['g', 'G'])?.strip_prefix("92")?;
        let l = l.trim_start_matches(blank).strip_prefix(['e', 'E'])?;
        let zeros = |s: &str| s.len() - s.trim_start_matches('0').len();
        let l = match l.strip_prefix('0') {
            Some(l) => l.strip_prefix('.').map_or(l, |l| l.trim_start_matches('0')),
            None => {
                let l = l.strip_prefix('.').filter(|l| zeros(l) > 0)?;
                l.trim_start_matches('0')
            }
        };
        let l = l.trim_start_matches(blank);
        Some(l.is_empty() || l.starts_with(';'))
    };
    code.split(['\n', '\r', '\u{c}']).any(|l| line(l) == Some(true))
}
/// `parse_custom_parameters`
pub fn parameters(s: &str) -> Option<Vec<(String, Json)>> {
    if s.is_empty() {
        return Some(vec![]);
    }
    let Ok(Json::Object(all)) = serde_json::from_str(s) else { return None };
    let mut out: Vec<_> = all.into_iter().collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.iter().all(|(_, v)| !v.is_array() && !v.is_object()).then_some(out)
}
/// `check_custom_parameters`
fn parameters_wrong(all: &Settings) -> Option<&'static str> {
    let of = |key: &str| parameters(all.text(key));
    if of("custom_parameters_print").and(of("custom_parameters_printer")).is_none() {
        return Some("print or printer JSON issue");
    }
    let kind = |v: &Json| match v {
        Json::Number(n) if n.is_f64() => 1,
        Json::Number(_) => 0,
        Json::Bool(_) => 2,
        _ => 3,
    };
    let mut kinds = std::collections::BTreeMap::new();
    for s in all.texts("custom_parameters_filament") {
        let Some(l) = parameters(s) else { return Some("filament JSON issue") };
        for (key, v) in l.into_iter().filter(|(_, v)| !v.is_null()) {
            if *kinds.entry(key).or_insert(kind(&v)) != kind(&v) {
                return Some("type mismatch for different filaments");
            }
        }
    }
    None
}
/// `check_object_layers_fixed`: whether all layers but the first have the same height
fn even(h: &Heights, p: &[f64]) -> bool {
    let alike = |a: f64, b: f64| (a - b).abs() < EPSILON;
    let n = p.len();
    if n != 4 && n != 8 || !alike(p[1], p[3]) || n == 8 && !(p[2] == p[4] && alike(p[5], p[7])) {
        return false;
    }
    if p[2] < 0.5 * h.first_object + EPSILON || !alike(p[3], h.first_object) {
        return false;
    }
    let second = h.first_object + 0.5 * h.height;
    second > p[n - 2] || second >= p[n - 4] + EPSILON && alike(p[n - 1], h.height)
}

/// What is odd about a print, by the names that the original has for it, or why it cannot be made
pub fn check(job: &Job, model: &Model, all: &Settings) -> Result<Vec<String>, String> {
    let f = &*job.fixed;
    let mut odd: Vec<String> = vec![];
    let mut note = |what: &str| odd.push(what.into());
    let no = |why: &str| Err(why.to_string());
    let nozzles = used(&job.sources, f, &job.tower);
    if f.bed_temperature_extruder == 0 {
        let differ = |a: usize, b: usize| {
            [&f.bed_temperature, &f.first_layer_bed_temperature].iter().any(|t| (t.at(a) - t.at(b)).abs() > 15)
        };
        if nozzles.iter().enumerate().any(|(i, a)| nozzles[i + 1..].iter().any(|b| differ(*a, *b))) {
            note("_BED_TEMPS_DIFFER");
        }
    }
    let shrinks = |key: &str| {
        let l = all.nums(key);
        let at = |n: usize| l.get(n).or(l.first());
        nozzles.iter().any(|n| at(*n) != at(nozzles[0]))
    };
    if nozzles.is_empty()
        || shrinks("filament_shrinkage_compensation_xy")
        || shrinks("filament_shrinkage_compensation_z")
    {
        note("_FILAMENT_SHRINKAGE_DIFFER");
    }
    if job.sources.is_empty() {
        return no("All objects are outside of the print volume.");
    }
    if nozzles.is_empty() {
        return no("The supplied settings will cause an empty print.");
    }
    if f.avoid_crossing_perimeters && f.avoid_crossing_curled_overhangs {
        return no("Avoid crossing perimeters option and avoid crossing curled overhangs option cannot be both enabled together.");
    }
    if f.spiral_vase {
        if job.sources.len() > 1 && !f.complete_objects {
            return no("Only a single object may be printed at a time in Spiral Vase mode. Either remove all but the last object, or enable sequential mode by \"complete_objects\".");
        }
        if job.sources[0].regions.len() > 1 {
            return no("The Spiral Vase option can only be used when printing single material objects.");
        }
    }
    if f.machine_limits_usage == 0 && f.gcode_flavor == flavor::KLIPPER {
        return no("Machine limits cannot be emitted to G-Code when Klipper firmware flavor is used. Change the value of machine_limits_usage.");
    }
    let most = all.num("max_print_height");
    for s in &job.sources {
        let Some(top) = s.layers.last().filter(|l| l[1] > most + EPSILON) else { continue };
        let name = &s.name;
        let shrink = s.heights.shrink;
        return Err(if shrink != 1.0 && top[1] > most / shrink + EPSILON {
            format!("While the object {name} itself fits the build volume, it exceeds the maximum build volume height because of material shrinkage compensation.")
        } else if 0.5 * (top[0] + top[1]) > most + EPSILON {
            format!("The object {name} exceeds the maximum build volume height.")
        } else {
            format!("While the object {name} itself fits the build volume, its last layer exceeds the maximum build volume height. You might want to reduce the size of your model or change current print settings and retry.")
        });
    }
    let custom = |i: usize| !model.things[i].ranges.is_empty() || !model.things[i].profile.is_empty();
    let profile = |i: usize| {
        let steps: Vec<_> = model.things[i].ranges.iter().map(|(z, own)| (*z, own.num("layer_height"))).collect();
        job.sources[i].heights.profile(&model.things[i].profile, &steps)
    };
    let organic = |i: usize| job.sources[i].set.support_material_style == ORGANIC;
    let supported = |i: usize| job.sources[i].set.has_support() || job.sources[i].set.raft_layers > 0;
    for i in (0..job.sources.len()).filter(|i| supported(*i) && organic(*i) && custom(*i)) {
        let p = profile(i);
        if !p.is_empty() && !even(&job.sources[i].heights, &p) {
            return no("Variable layer height is not supported with Organic supports.");
        }
    }
    let size = |n: usize| *f.nozzle_diameter.at(n);
    let has_tower = !f.spiral_vase && f.wipe_tower && f.nozzle_diameter.0.len() > 1;
    if has_tower {
        let filament = |n: usize| *f.filament_diameter.at(n);
        let first = nozzles[0];
        let mut differs = false;
        for n in &nozzles {
            if !differs && (size(*n) - EPSILON > size(first) || size(*n) + EPSILON < size(first)) {
                differs = true;
                note("_WIPE_TOWER_NOZZLE_DIAMETER_DIFFER");
            } else if ((filament(*n) - filament(first)) / filament(first)).abs() > 0.1 {
                return no("The wipe tower is only supported if all extruders use filaments of the same diameter.");
            }
        }
        use flavor::*;
        if !f.is(&[SPRINTER, REPRAP, REPETIER, MARLIN_OLD, MARLIN, KLIPPER]) {
            return no("The Wipe Tower is currently only supported for the Marlin, Klipper, RepRap/Sprinter, RepRapFirmware and Repetier G-code flavors.");
        }
        if !f.use_relative_e_distances {
            return no("The Wipe Tower is currently only supported with the relative extruder addressing (use_relative_e_distances=1).");
        }
        if f.ooze_prevention && f.single_extruder_multi_material {
            return no(
                "Ooze prevention is only supported with the wipe tower when 'single_extruder_multi_material' is off.",
            );
        }
        if f.use_volumetric_e {
            return no("The Wipe Tower currently does not support volumetric E (use_volumetric_e=0).");
        }
        if f.complete_objects && nozzles.len() > 1 {
            return no("The Wipe Tower is currently not supported for multimaterial sequential prints.");
        }
        let count = job.sources.len();
        let any_custom = (0..count).any(custom);
        let first = &job.sources[0].heights;
        let mut tallest = 0;
        let tall = |p: &[f64]| p[p.len() - 2];
        for i in 1..count {
            let h = &job.sources[i].heights;
            if (h.first_print - first.first_print).abs() > EPSILON || (h.height - first.height).abs() > EPSILON {
                return no("The Wipe Tower is only supported for multiple objects if they have equal layer heights");
            }
            if h.rafts() != first.rafts() {
                return no("The Wipe Tower is only supported for multiple objects if they are printed over an equal number of raft layers");
            }
            if h.gap_below != first.gap_below || h.gap_above != first.gap_above {
                return no("The Wipe Tower is only supported for multiple objects if they are printed with the same support_material_contact_distance");
            }
            // `equal_layering`
            let same = Heights {
                most_support: h.most_support,
                to: h.to,
                to_plain: h.to_plain,
                shrink: h.shrink,
                ..first.clone()
            };
            if *h != same {
                return no("The Wipe Tower is only supported for multiple objects if they are sliced equally.");
            }
            if any_custom && tall(&profile(i)) > tall(&profile(tallest)) {
                tallest = i;
            }
        }
        if any_custom && count > 1 {
            let top = profile(tallest);
            for p in (0..count).filter(|i| *i != tallest).map(profile) {
                for (k, (a, b)) in p.iter().zip(&top).enumerate() {
                    if k % 2 == 0 && *b > tall(&p) {
                        break;
                    }
                    if (a - b).abs() > 0.5 * EPSILON {
                        return no(
                            "The Wipe tower is only supported if all objects have the same variable layer height",
                        );
                    }
                }
            }
        }
    }

    let least = nozzles.iter().map(|n| size(*n)).fold(f64::MAX, f64::min);
    let widest = nozzles.iter().map(|n| size(*n)).fold(0.0, f64::max);
    let width = |key: &str, w: Share, height: f64| {
        let v = w.of(height);
        if v == 0.0 {
            Ok(())
        } else if v <= height {
            Err(format!("{key}={} mm is too low to be printable at a layer height {} mm", general(v), general(height)))
        } else if v >= widest * 3.0 {
            Err(format!(
                "Excessive {key}={} mm to be printable with a nozzle diameter {} mm",
                general(v),
                general(widest)
            ))
        } else {
            Ok(())
        }
    };
    for (i, s) in job.sources.iter().enumerate() {
        let o = &s.set;
        if supported(i) {
            let either = o.support_material_extruder == 0 || o.support_material_interface_extruder == 0;
            if either && widest - least > EPSILON {
                note("_SUPPORT_NOZZLE_DIAMETER_DIFFER");
            }
            if has_tower && !organic(i) {
                if o.support_material_contact_distance == 0.0 {
                    if !o.support_material_synchronize_layers {
                        return no("For the Wipe Tower to work with the soluble supports, the support layers need to be synchronized with the object layers.");
                    }
                } else if o.support_material_extruder != 0 || o.support_material_interface_extruder != 0 {
                    return no("The Wipe Tower currently supports the non-soluble supports only if they are printed with the current extruder without triggering a tool change. (both support_material_extruder and support_material_interface_extruder need to be set to 0).");
                }
            }
            if organic(i) {
                let wide = |dense: bool| s.line_of_supports(dense).map(|f| f.width as f64);
                let [a, b] = [wide(false), wide(true)].map(|w| w.map_err(|e| Trouble::from(e).text()));
                let (a, b) = (a?, b?);
                let w = if b < a { b } else { a };
                if o.support_tree_tip_diameter < w - EPSILON {
                    return no(
                        "Organic support tree tip diameter must not be smaller than support material extrusion width.",
                    );
                }
                if o.support_tree_branch_diameter < 2.0 * w - EPSILON {
                    return no(
                        "Organic support branch diameter must not be smaller than 2x support material extrusion width.",
                    );
                }
                if o.support_tree_branch_diameter < o.support_tree_tip_diameter {
                    return no("Organic support branch diameter must not be smaller than support tree tip diameter.");
                }
            }
        }
        if !o.has_support() {
            let asks = |p: &crate::model::Part| {
                p.kind == Kind::Enforcer || p.kind == Kind::Part && p.paint[SUPPORTS].used()[1]
            };
            if model.things[i].parts.iter().any(asks) {
                note("_SUPPORTS_OFF");
            }
        }
        let own = match (o.raft_layers, o.support_material_interface_extruder, o.support_material_extruder) {
            (1, n, _) => n,
            (r, _, n) if r > 1 => n,
            _ => 0,
        };
        let first_nozzle = if own == 0 { least } else { size(own as usize - 1) };
        if f.first_layer_height.value > first_nozzle {
            return no("First layer height can't be greater than nozzle diameter");
        }
        let height = o.layer_height;
        if height > least {
            return no("Layer height can't be greater than nozzle diameter");
        }
        width("extrusion_width", o.extrusion_width, height)?;
        if supported(i) {
            width("support_material_extrusion_width", o.support_material_extrusion_width, height)?;
        }
        for r in &s.regions {
            width("perimeter_extrusion_width", r.perimeter_extrusion_width, height)?;
        }
        for r in &s.regions {
            width("external_perimeter_extrusion_width", r.external_perimeter_extrusion_width, height)?;
        }
        for r in &s.regions {
            width("infill_extrusion_width", r.infill_extrusion_width, height)?;
        }
        for r in &s.regions {
            width("solid_infill_extrusion_width", r.solid_infill_extrusion_width, height)?;
        }
        for r in &s.regions {
            width("top_infill_extrusion_width", r.top_infill_extrusion_width, height)?;
        }
    }

    let (before, after) = (resets(&f.before_layer_gcode), resets(&f.layer_gcode));
    if f.use_relative_e_distances {
        if f.is(&[flavor::MARLIN_OLD, flavor::MARLIN]) && !before && !after {
            return no("Relative extruder addressing requires resetting the extruder position at each layer to prevent loss of floating point accuracy. Add \"G92 E0\" to layer_gcode.");
        }
    } else if before || after {
        let what = if before { "before_layer_gcode" } else { "layer_gcode" };
        return Err(format!(
            "\"G92 E0\" was found in {what}, which is incompatible with absolute extruder addressing."
        ));
    }
    match parameters_wrong(all) {
        Some(why) => Err(format!("Unable to parse custom parameters: {why}")),
        None => Ok(odd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn beds() {
        let round: Vec<V2> =
            (0..72).map(|i| (i as f64 * 5.0).to_radians()).map(|a| [100.0 * a.cos(), 100.0 * a.sin()]).collect();
        let cut = [[0.0, 0.0], [200.0, 0.0], [200.0, 150.0], [150.0, 200.0], [0.0, 200.0]];
        let square = [[0.0, 0.0], [200.0, 0.0], [200.0, 200.0], [0.0, 200.0]];
        let holds = |shape: &[V2], x: f32, y: f32| Bed::new(shape).is_some_and(|b| b.holds([x, y, 0.0]));
        assert!(matches!(Bed::new(&round), Some(Bed::Round(..))));
        assert!(holds(&round, 70.0, 70.0) && !holds(&round, 75.0, 75.0));
        assert!(matches!(Bed::new(&cut), Some(Bed::Hull(..))));
        assert!(holds(&cut, 170.0, 170.0) && !holds(&cut, 190.0, 190.0) && !holds(&cut, -1.0, 20.0));
        assert!(holds(&square, 200.0, 200.0) && !holds(&square, 200.1, 100.0));
    }
    #[test]
    fn zeros() {
        assert!(resets("G1 X2\nG92 E0 ; again") && resets(" g92 e.00") && resets("G92E0.0"));
        assert!(!resets("G92 E1") && !resets("G92 E0 X0") && !resets("; G92 E0"));
    }
}
