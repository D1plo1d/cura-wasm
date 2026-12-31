//! A printer with what was chosen for it, and the settings that come out of that. The data is PrusaSlicer's own vendor
//! profiles, made into one file for each printer.

use serde_json::{json, Map, Value as Json};

use crate::options::{all, def, escape, escape_all, full, profile, Def, Of, Settings, Type, Value, NOTHING_TO_PUT};

type Trouble = String;

#[derive(Clone)]
pub struct Choice {
    /// The names of the profiles: of the printer with one of its nozzles, and of the filament
    pub variant: String,
    pub material: String,
    pub own: Map<String, Json>,
}
pub struct Setup {
    pub printer: Json,
    pub quality: String,
    pub nozzles: Vec<Choice>,
    pub changes: Map<String, Json>,
}

pub fn text<'a>(j: &'a Json, key: &str) -> &'a str {
    j[key].as_str().unwrap_or("")
}
pub fn list(j: &Json) -> &[Json] {
    j.as_array().map_or(&[], |l| l)
}
/// A changed setting as `Settings::read` reads it. Text comes as it is, with its lines, and not in the form that it has in a profile.
pub fn own_text(key: &str, v: &Json) -> String {
    match v {
        Json::Bool(v) => (*v as u8).to_string(),
        Json::String(s) => match def(key) {
            Some(d) if d.kind == Type::Text && d.many => escape_all(std::slice::from_ref(s)),
            Some(d) if d.kind == Type::Text => escape(s),
            _ => s.clone(),
        },
        v => v.to_string(),
    }
}
/// In the order of their names
pub fn sorted(all: &Map<String, Json>) -> Vec<(&String, &Json)> {
    let mut out: Vec<_> = all.iter().collect();
    out.sort_by_key(|(key, _)| *key);
    out
}
/// The text of a setting becomes the setting again, with what it was before as the ground for those that have several values.
pub fn apply(to: &mut Settings, changes: &Map<String, Json>) -> Result<(), Trouble> {
    for (key, v) in sorted(changes) {
        if def(key).is_some() {
            to.read(key, &own_text(key, v))?;
        }
    }
    Ok(())
}
fn with(ground: &Settings, profile: &Json) -> Result<Settings, Trouble> {
    let mut out = ground.clone();
    for (key, v) in profile.as_object().map_or(vec![], sorted) {
        out.read(key, v.as_str().unwrap_or(""))?;
    }
    Ok(out)
}
fn named<'a>(all: &'a Json, name: &str) -> Result<&'a Json, Trouble> {
    list(all).iter().find(|v| v["name"] == name).ok_or_else(|| format!("There is no {name} for this printer."))
}

impl Setup {
    pub fn new(printer: Json) -> Result<Setup, Trouble> {
        let all = list(&printer["variants"]);
        let usual = all.get(printer["usual"].as_u64().unwrap_or(0) as usize).ok_or("This is not a printer.")?;
        let first =
            Choice { variant: text(usual, "name").into(), material: text(usual, "filament").into(), own: Map::new() };
        let quality = text(usual, "print").into();
        let mut out = Setup { quality, nozzles: vec![first], changes: Map::new(), printer };
        out.choose(&json!({}))?;
        Ok(out)
    }
    pub fn variant(&self) -> &Json {
        let all = list(&self.printer["variants"]);
        all.iter().find(|v| v["name"] == self.nozzles[0].variant).unwrap_or(&all[0])
    }
    pub fn print(&self) -> Result<&Json, Trouble> {
        named(&self.printer["prints"], &self.quality)
    }
    pub fn filament(&self, name: &str) -> Result<&Json, Trouble> {
        named(&self.printer["filaments"], name)
    }
    /// Names of the profiles that go together with the nozzle
    pub fn qualities(&self) -> Vec<String> {
        let name = |k: &Json| text(&self.printer["prints"][k.as_u64().unwrap_or(0) as usize], "name").to_string();
        list(&self.variant()["prints"]).iter().map(name).collect()
    }
    /// The filaments that go together with the nozzle and the quality
    pub fn materials(&self) -> Vec<String> {
        // Few printers have such a list.
        let not = list(&self.variant()["not"][&self.quality]);
        let name = |k: &Json| text(&self.printer["filaments"][k.as_u64().unwrap_or(0) as usize], "name").to_string();
        list(&self.variant()["filaments"]).iter().filter(|k| !not.contains(k)).map(name).collect()
    }
    /// How many filaments it can hold. The profile says it, as for printers with a changer.
    pub fn most(&self) -> usize {
        self.variant()["nozzles"].as_u64().unwrap_or(1) as usize
    }
    pub fn count(&mut self, n: usize) {
        let more = Choice { own: Map::new(), ..self.nozzles[0].clone() };
        self.nozzles.resize(n.clamp(1, self.most().max(1)), more);
    }
    /// `{ quality, nozzles: [{ variant, material }], first: { variant, material }, changes, own: [changes] }`, all of it
    /// optional. What does not go together with the printer's nozzle any more goes back to what is usual for that.
    pub fn choose(&mut self, what: &Json) -> Result<(), Trouble> {
        let put = |to: &mut String, from: &Json, key: &str| {
            if let Some(s) = from[key].as_str().filter(|s| !s.is_empty()) {
                *to = s.into();
            }
        };
        put(&mut self.quality, what, "quality");
        let nozzles = list(&what["nozzles"]);
        if let Some(first) = nozzles.first() {
            // All extruders of a printer have the same profile.
            put(&mut self.nozzles[0].variant, first, "variant");
            self.count(nozzles.len());
            for (to, from) in self.nozzles.iter_mut().zip(nozzles) {
                put(&mut to.material, from, "material");
            }
        }
        put(&mut self.nozzles[0].variant, &what["first"], "variant");
        put(&mut self.nozzles[0].material, &what["first"], "material");
        if let Some(changes) = what["changes"].as_object() {
            self.changes = changes.clone();
        }
        for (to, own) in self.nozzles.iter_mut().zip(list(&what["own"])) {
            to.own = own.as_object().cloned().unwrap_or_default();
        }

        let v = self.variant();
        let (name, print, filament) =
            (text(v, "name").to_string(), text(v, "print").to_string(), text(v, "filament").to_string());
        let usual = |all: &[String], own: String| if all.contains(&own) { Some(own) } else { all.first().cloned() };
        let all = self.qualities();
        if !all.contains(&self.quality) {
            self.quality = usual(&all, print).ok_or("This is not a printer.")?;
        }
        // Which of these there are can depend on the quality.
        let all = self.materials();
        for c in &mut self.nozzles {
            c.variant.clone_from(&name);
            if !all.contains(&c.material) {
                c.material = usual(&all, filament.clone()).ok_or("This is not a printer.")?;
            }
        }
        Ok(())
    }

    /// The settings as the original puts them together from the three profiles (`PresetBundle::full_fff_config`), with the
    /// changes on top, but not those of the nozzle `without`
    pub fn config(&self, changes: bool, without: Option<usize>) -> Result<Settings, Trouble> {
        let machine = with(profile("printer"), &self.variant()["config"])?;
        let way = with(profile("print"), &self.print()?["config"])?;
        let usual = profile("filament");
        let count = machine.nums("nozzle_diameter").len();
        // Those that are not in use have the first one's.
        let names: Vec<String> =
            (0..count).map(|k| self.nozzles.get(k).unwrap_or(&self.nozzles[0]).material.clone()).collect();
        let mut filaments = vec![];
        for name in &names {
            filaments.push(with(usual, &self.filament(name)?["config"])?);
        }

        let mut out = full().clone();
        for o in [&way, usual, &machine, profile("project")] {
            out.apply(o);
        }
        let own = |s: &Settings, key: &str| s.text(key).to_string();
        let mut for_printers = vec![own(&way, "compatible_printers_condition")];
        let mut for_prints = vec![];
        let mut inherits = vec![own(&way, "inherits")];
        for f in &filaments {
            for_printers.push(own(f, "compatible_printers_condition"));
            for_prints.push(own(f, "compatible_prints_condition"));
            inherits.push(own(f, "inherits"));
        }
        inherits.push(own(&machine, "inherits"));
        // `PresetBundle::update_multi_material_filament_presets`: as many volumes to purge as there are pairs of filaments
        let volumes = out.nums("wiping_volumes_matrix");
        let had = ((volumes.len() as f64).sqrt() + 1e-4) as usize;
        if count != had {
            let mut now = vec![];
            for (i, j) in (0..count).flat_map(|i| (0..count).map(move |j| (i, j))) {
                now.push(if i < had && j < had {
                    volumes[i * had + j]
                } else if i == j {
                    0.0
                } else {
                    machine.num("multimaterial_purging") * filaments[j].num("filament_purge_multiplier") / 100.0
                });
            }
            out.set("wiping_volumes_matrix", Value::Nums(now));
        }
        if let [one] = &filaments[..] {
            out.apply(one);
        } else {
            for key in usual.0.keys().filter(|k| !["compatible_prints", "compatible_printers"].contains(&&k[..])) {
                let Some(first) = filaments.first().and_then(|f| f.get(key)) else { continue };
                let mut to = first.clone();
                if def(key).is_some_and(|d| d.many) {
                    to = to.only(0);
                    for (k, f) in filaments.iter().enumerate() {
                        f.get(key).map_or(Ok(()), |v| to.put(k, v))?;
                    }
                }
                out.set(key, to);
            }
        }
        for key in [
            "compatible_prints",
            "compatible_prints_condition",
            "compatible_printers",
            "compatible_printers_condition",
            "inherits",
        ] {
            out.erase(key);
        }
        for key in [
            "perimeter_extruder",
            "infill_extruder",
            "solid_infill_extruder",
            "support_material_extruder",
            "support_material_interface_extruder",
        ] {
            // A few makers have 0 where there has to be a number. For supports it stands for whichever is in use.
            let least = !key.starts_with("support") as i32;
            let n = out.int(key).max(least).min(count as i32);
            out.set(key, Value::Ints(vec![n]));
        }
        let one = |s: &str| Value::Texts(vec![s.into()]);
        out.set("print_settings_id", one(&self.quality));
        out.set("filament_settings_id", Value::Texts(names));
        out.set("printer_settings_id", one(text(self.variant(), "name")));
        out.set("physical_printer_settings_id", one(""));
        for (key, all) in [
            ("compatible_printers_condition_cummulative", for_printers),
            ("compatible_prints_condition_cummulative", for_prints),
            ("inherits_cummulative", inherits),
        ] {
            if all.iter().any(|s| !s.is_empty()) {
                out.set(key, Value::Texts(all));
            }
        }
        out.set("printer_technology", Value::Ints(vec![0]));

        if changes {
            apply(&mut out, &self.changes)?;
        }
        // Those of one nozzle stand at its place in the list.
        for (k, c) in self.nozzles.iter().enumerate().filter(|(k, _)| Some(*k) != without) {
            for (key, v) in sorted(&c.own) {
                let Some(d) = def(key).filter(|d| d.many) else { continue };
                let one = d.read(&own_text(key, v))?;
                let Some(to) = out.entry(key) else { continue };
                to.grow(count)?;
                to.put(k, &one.ok_or(NOTHING_TO_PUT)?)?;
            }
        }
        Ok(out)
    }
}

/// A setting as the page shows it: number `k` of those that have several values
pub fn as_json(d: &Def, v: &Value, k: usize) -> Json {
    if v.len() == 0 {
        return json!("");
    }
    let k = if k < v.len() { k } else { 0 };
    if d.many && d.nil && v.is_nil(k) {
        return json!("nil");
    }
    match v {
        Value::Points(_) => json!(d.write(v)),
        Value::Nums(l) if l[k].is_finite() => json!(l[k]),
        Value::Nums(_) => json!("nil"),
        Value::Ints(l) if d.kind == Type::Int => json!(l[k]),
        Value::Flags(l) => json!(l[k] != 0),
        Value::Texts(l) => json!(l[k]),
        v => json!(d.each(v)[k]),
    }
}

/// Where the window has a setting: whose it is, on which page, in which group
#[derive(Clone)]
struct Place {
    kind: String,
    page: String,
    group: String,
    key: String,
}
/// What the window adds in ways of its own, a button for the bed and loops over names
const RETRACT: [&str; 18] = [
    "retract_length",
    "retract_lift",
    "travel_ramping_lift",
    "travel_max_lift",
    "travel_slope",
    "travel_lift_before_obstacle",
    "retract_lift_above",
    "retract_lift_below",
    "retract_speed",
    "deretract_speed",
    "retract_restart_extra",
    "retract_before_travel",
    "retract_layer_change",
    "wipe",
    "retract_before_wipe",
    "retract_length_toolchange",
    "retract_restart_extra_toolchange",
    "seam_gap_distance",
];
const LIMITS: [&str; 18] = [
    "max_feedrate_x",
    "max_feedrate_y",
    "max_feedrate_z",
    "max_feedrate_e",
    "max_acceleration_x",
    "max_acceleration_y",
    "max_acceleration_z",
    "max_acceleration_e",
    "max_acceleration_extruding",
    "max_acceleration_retracting",
    "max_acceleration_travel",
    "max_jerk_x",
    "max_jerk_y",
    "max_jerk_z",
    "max_jerk_e",
    "max_junction_deviation",
    "min_extruding_rate",
    "min_travel_rate",
];
const CHANGER: [&str; 6] = [
    "cooling_tube_retraction",
    "cooling_tube_length",
    "parking_pos_retraction",
    "extra_loading_move",
    "high_current_on_filament_swap",
    "multimaterial_purging",
];
/// All places in the order of the page, a printer's own last. `pages.json` has them from the source of PrusaSlicer's window.
fn places() -> &'static [Place] {
    static PLACES: std::sync::OnceLock<Vec<Place>> = std::sync::OnceLock::new();
    PLACES.get_or_init(|| {
        let place = |kind: &str, page: &str, group: &str, key: String| {
            let [kind, page, group] = [kind, page, group].map(str::to_string);
            Place { kind, page, group, key }
        };
        let read: Vec<[String; 4]> = serde_json::from_str(include_str!("pages.json")).expect("pages.json");
        let mut all = vec![place("printer", "General", "Size and coordinates", "bed_shape".into())];
        all.extend(read.into_iter().map(|[kind, page, group, key]| Place { kind, page, group, key }));
        all.extend(RETRACT.map(|k| place("filament", "Filament Overrides", "", format!("filament_{k}"))));
        all.push(place("filament", "Temperature", "", "idle_temperature".into()));
        all.extend(LIMITS.map(|k| place("printer", "Machine limits", "", format!("machine_{k}"))));
        all.extend(CHANGER.map(|k| place("printer", "Single extruder MM setup", "", k.into())));
        let mut there = std::collections::HashSet::new();
        all.retain(|p| there.insert(p.key.clone()));
        let (last, mut out): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| p.kind == "printer");
        out.extend(last);
        out
    })
}

/// `ConfigManipulation::toggle_print_fff_options`: which settings have no say with the others as they are
fn idle(s: &Settings) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let mut set = |keys: &str, on: bool| {
        for key in keys.split_whitespace() {
            if on {
                out.remove(key);
            } else {
                out.insert(key.to_string());
            }
        }
    };
    let is = |key: &str, name: &str| s.write(key) == name;
    let walls = s.int("perimeters") > 0;
    set(
        "extra_perimeters extra_perimeters_on_overhangs thin_walls overhangs seam_position staggered_inner_seams
        external_perimeters_first external_perimeter_extrusion_width perimeter_speed small_perimeter_speed
        external_perimeter_speed enable_dynamic_overhang_speeds",
        walls,
    );
    set("overhang_speed_0 overhang_speed_1 overhang_speed_2 overhang_speed_3", s.yes("enable_dynamic_overhang_speeds"));
    let infill = s.num("fill_density") > 0.0;
    let combined = s.yes("automatic_infill_combination");
    set(
        "fill_pattern solid_infill_every_layers solid_infill_below_area infill_extruder infill_anchor_max
        automatic_infill_combination",
        infill,
    );
    set("infill_every_layers", infill && !combined);
    set("automatic_infill_combination_max_layer_height", infill && combined);
    set("infill_anchor", infill && s.num("infill_anchor_max") > 0.0);
    let vase = s.yes("spiral_vase");
    let (top, bottom) = (s.int("top_solid_layers") > 0, s.int("bottom_solid_layers") > 0);
    set(
        "top_fill_pattern bottom_fill_pattern infill_first solid_infill_extruder solid_infill_extrusion_width solid_infill_speed",
        top || bottom,
    );
    set(
        "fill_angle bridge_angle infill_extrusion_width infill_speed bridge_speed over_bridge_speed",
        infill || top || bottom,
    );
    let shells = !is("ensure_vertical_shell_thickness", "disabled");
    set("top_solid_min_thickness", !vase && top && shells);
    set("bottom_solid_min_thickness", !vase && bottom && shells);
    set("gap_fill_speed", walls);
    set("top_infill_extrusion_width top_solid_infill_speed", top || vase && bottom);
    set(
        "perimeter_acceleration infill_acceleration top_solid_infill_acceleration solid_infill_acceleration
        external_perimeter_acceleration bridge_acceleration first_layer_acceleration wipe_tower_acceleration",
        s.num("default_acceleration") > 0.0,
    );
    let skirt = s.int("skirts") > 0;
    set("skirt_height", skirt && !is("draft_shield", "enabled"));
    set("skirt_distance draft_shield min_skirt_length", skirt);
    let brim = !is("brim_type", "no_brim");
    set("brim_width brim_separation", brim);
    set("perimeter_extruder", walls || brim);
    let raft = s.int("raft_layers") > 0;
    let supports = s.yes("support_material") || raft;
    let between = s.int("support_material_interface_layers") > 0;
    let soluble = supports && s.num("support_material_contact_distance") == 0.0;
    set(
        "support_material_style support_material_pattern support_material_with_sheath support_material_spacing
        support_material_angle support_material_interface_pattern support_material_interface_layers dont_support_bridges
        support_material_extrusion_width support_material_contact_distance support_material_xy_spacing",
        supports,
    );
    set("support_material_threshold", supports && s.yes("support_material_auto"));
    set("support_material_bottom_contact_distance", supports && !soluble);
    set("support_material_closing_radius", supports && is("support_material_style", "snug"));
    set(
        "support_tree_angle support_tree_angle_slow support_tree_branch_diameter support_tree_branch_diameter_angle
        support_tree_branch_diameter_double_wall support_tree_tip_diameter support_tree_branch_distance support_tree_top_rate",
        is("support_material_style", "organic")
            && (s.yes("support_material") || s.int("support_material_enforce_layers") > 0),
    );
    set(
        "support_material_bottom_interface_layers support_material_interface_spacing support_material_interface_extruder
        support_material_interface_speed support_material_interface_contact_loops",
        supports && between,
    );
    set("support_material_synchronize_layers", soluble);
    set("perimeter_extrusion_width", walls || skirt || brim);
    set("support_material_extruder", supports || skirt);
    set("support_material_speed", supports || brim || skirt);
    set("raft_contact_distance", raft && !soluble);
    set("raft_expansion first_layer_acceleration_over_raft first_layer_speed_over_raft", raft);
    set("ironing_type ironing_flowrate ironing_spacing ironing_speed", s.yes("ironing"));
    set("standby_temperature_delta", s.yes("ooze_prevention"));
    set(
        "wipe_tower_width wipe_tower_brim_width wipe_tower_cone_angle wipe_tower_extra_spacing wipe_tower_extra_flow
        wipe_tower_bridging wipe_tower_no_sparse_layers single_extruder_multi_material_priming",
        s.yes("wipe_tower"),
    );
    set("avoid_crossing_curled_overhangs", !s.yes("avoid_crossing_perimeters"));
    set("avoid_crossing_perimeters", !s.yes("avoid_crossing_curled_overhangs"));
    set("avoid_crossing_perimeters_max_detour", s.yes("avoid_crossing_perimeters"));
    let arachne = is("perimeter_generator", "arachne");
    set(
        "wall_transition_length wall_transition_filter_deviation wall_transition_angle wall_distribution_count
        min_feature_size min_bead_width",
        arachne,
    );
    set("thin_walls", !arachne);
    set("scarf_seam_placement", !vase);
    set(
        "scarf_seam_only_on_smooth scarf_seam_start_height scarf_seam_entire_loop scarf_seam_length
        scarf_seam_max_segment_length scarf_seam_on_inner_perimeters",
        !vase && !is("scarf_seam_placement", "nowhere"),
    );
    let beams = s.yes("interlocking_beam");
    set(
        "interlocking_beam_width interlocking_orientation interlocking_beam_layer_count interlocking_depth
        interlocking_boundary_avoidance",
        beams,
    );
    set("mmu_segmented_region_max_width", !beams);
    set("mmu_segmented_region_interlocking_depth", !beams && s.num("mmu_segmented_region_max_width") > 0.0);
    out
}

/// Everything that the settings screen shows. `nozzle`: None for the whole printer. `own`: the settings of a model, if it is about one
pub fn tell(setup: &Setup, nozzle: Option<usize>, own: Option<&Map<String, Json>>) -> Result<Json, Trouble> {
    let n = nozzle.filter(|n| *n < setup.nozzles.len()).unwrap_or(0);
    let mut now = setup.config(true, None)?;
    // Without the changes that can be taken back here
    let plain = match (own, nozzle) {
        (Some(_), _) => now.clone(),
        (_, None) => setup.config(false, None)?,
        _ => setup.config(true, Some(n))?,
    };
    if let Some(own) = own {
        apply(&mut now, own)?;
    }
    let changed = own.unwrap_or(if nozzle.is_none() { &setup.changes } else { &setup.nozzles[n].own });
    now.normal();
    let off = idle(&now);

    let (mut categories, mut settings): (Vec<Json>, Vec<Json>) = (vec![], vec![]);
    let mut there = std::collections::HashSet::new();
    for p in places() {
        let Some((d, v)) = def(&p.key).zip(now.get(&p.key)) else { continue };
        if d.resin || p.page == "Dependencies" {
            continue;
        }
        let filament = p.kind == "filament";
        let shown = match own {
            Some(_) => d.of == Of::Object || d.of == Of::Region,
            None => nozzle.is_none() || filament && d.many,
        };
        if !shown {
            continue;
        }
        // A printer's own settings come last, as they are set once if ever.
        let (category, label) = match &p.page[..] {
            "Custom G-code" if p.kind == "printer" => ("machine_gcode".into(), "Printer: custom G-code".into()),
            _ if p.kind == "printer" => ("machine_settings".into(), "Printer".into()),
            page if filament && page != "Filament" => (format!("filament/{page}"), format!("Filament: {page}")),
            page => (format!("{}/{page}", p.kind), page.to_string()),
        };
        if there.insert(category.clone()) {
            categories.push(json!([category, label]));
        }
        let mut name = if d.full.is_empty() { d.label.clone() } else { d.full.clone() };
        // In the window some only have a name together with what they stand next to, as "Min" after "Layer height limits".
        if d.full.is_empty() && !name.contains(' ') && !p.group.is_empty() {
            name = format!("{}: {name}", p.group);
        }
        // One for normal and one for quiet printing
        let both = p.key.starts_with("machine_m") && d.many;
        let shown = |v: &Value| if both { json!(d.write(v)) } else { as_json(d, v, n) };
        let kind = match d.kind {
            _ if both => "str",
            Type::Enum => "enum",
            _ if d.nil => "str",
            Type::Float | Type::Percent => "float",
            Type::Int if d.values.is_empty() => "int",
            Type::Bool => "bool",
            _ => "str",
        };
        let mut about = d.about.clone();
        if d.nil {
            about += if about.is_empty() { "" } else { "\n\n" };
            about += "\"nil\" leaves it to the printer.";
        }
        let unit = if d.unit.len() > 12 { "" } else { &d.unit };
        let mut s = json!({"key": p.key, "label": name, "about": about, "unit": unit, "category": category, "depth": 0,
            "value": shown(v), "enabled": !off.contains(&p.key), "kind": kind});
        if d.kind == Type::Enum {
            s["options"] = d.values.iter().map(|(v, label)| json!([v, label])).collect();
        }
        if !d.nil && matches!(d.kind, Type::Float | Type::Percent) || d.kind == Type::Int && (kind == "int" || both) {
            for (key, v) in [("min", d.least), ("max", d.most)] {
                if let Some(v) = v {
                    s[key] = json!(v);
                }
            }
        }
        if changed.contains_key(&p.key) {
            if let Some(was) = plain.get(&p.key) {
                s["original"] = shown(was);
            }
        }
        settings.push(s);
    }

    let choice = |c: &Choice| json!({"variant": c.variant, "material": c.material, "quality": setup.quality});
    let mut materials = vec![];
    for name in setup.materials() {
        let f = setup.filament(&name)?;
        materials.push(json!({"id": name, "name": f["label"], "brand": f["brand"], "type": f["type"], "color": f["color"], "density": f["density"]}));
    }
    let mut qualities = vec![];
    for name in setup.qualities() {
        qualities.push(json!([name, named(&setup.printer["prints"], &name)?["label"]]));
    }
    let variants: Vec<Json> = list(&setup.printer["variants"]).iter().map(|v| json!([v["name"], v["label"]])).collect();
    let p = &setup.printer;
    Ok(json!({"slicer": "prusa",
        "printer": {"id": p["id"], "name": p["name"], "maker": p["maker"], "nozzles": setup.most()},
        "variants": variants, "variants_name": "Nozzle size", "qualities": qualities, "exclude_materials": [],
        "materials": materials, "choice": choice(&setup.nozzles[n]),
        "nozzles": setup.nozzles.iter().map(choice).collect::<Vec<_>>(), "categories": categories, "settings": settings}))
}
/// Names of all settings that a model can have of its own
pub fn per_object() -> impl Iterator<Item = &'static str> {
    all().filter(|d| d.of == Of::Object || d.of == Of::Region).map(|d| &d.key[..])
}

/// Compares what comes out here with what the C++ made of the same, and says what differs.
pub fn compare(what: &Json) -> Vec<String> {
    let texts = |s: &Settings| -> Json {
        s.0.iter()
            .map(|(key, v)| (key.clone(), json!(def(key).map_or(String::new(), |d| d.write(v)))))
            .collect::<Map<_, _>>()
            .into()
    };
    let make = || -> Result<Json, Trouble> {
        if what["what"] == "finish" {
            let mut s = Settings::default();
            for (key, v) in what["config"].as_object().into_iter().flatten() {
                s.read_raw(key, v.as_str().unwrap_or(""))?;
            }
            s.finish()?;
            return Ok(texts(&s));
        }
        let mut setup = Setup::new(what["printer"].clone())?;
        setup.choose(&what["choice"])?;
        let n = what["nozzle"].as_i64().unwrap_or(-1);
        let n = (n >= 0).then_some(n as usize);
        if what["what"] == "tell" {
            tell(&setup, n, what["own"].as_object())
        } else {
            Ok(texts(&setup.config(what["changes"] == true, n)?))
        }
    };
    fn differ(at: &str, a: &Json, b: &Json, out: &mut Vec<String>) {
        match (a, b) {
            (Json::Object(a), Json::Object(b)) if a.contains_key("error") == b.contains_key("error") => {
                for key in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                    let nothing = Json::Null;
                    differ(&format!("{at}/{key}"), a.get(key).unwrap_or(&nothing), b.get(key).unwrap_or(&nothing), out);
                }
            }
            (Json::Array(a), Json::Array(b)) if a.len() == b.len() => {
                for (i, (a, b)) in a.iter().zip(b).enumerate() {
                    differ(&format!("{at}/{i}"), a, b, out);
                }
            }
            (Json::Number(a), Json::Number(b)) if a.as_f64() == b.as_f64() => {}
            _ if a == b => {}
            _ => {
                let short = |j: &Json| j.to_string().chars().take(300).collect::<String>();
                out.push(format!("{at}: {} and not {}", short(a), short(b)));
            }
        }
    }
    let mut out = vec![];
    let ours = make().unwrap_or_else(|e| json!({ "error": e }));
    differ(text(what, "what"), &ours, &what["result"], &mut out);
    out
}
