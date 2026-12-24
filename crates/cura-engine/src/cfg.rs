//! The settings the engine reads, looked up once and kept as numbers.

use crate::geo::{pt, Poly, Simplify, C};
use crate::walls::{radians, threshold, WallSettings};
use serde_json::{Map, Value as Json};

macro_rules! settings {
    (um { $($um:ident)* } num { $($num:ident)* } pct { $($pct:ident)* } int { $($int:ident)* }
     flag { $($flag:ident)* } word { $($word:ident)* } list { $($list:ident)* }) => {
        /// Field names are Cura's own. Lengths are in microns, percentages are fractions.
        #[derive(Clone, Debug, Default)]
        #[allow(missing_docs)]
        pub struct Cfg {
            $(pub $um: C,)* $(pub $num: f64,)* $(pub $pct: f64,)* $(pub $int: i64,)*
            $(pub $flag: bool,)* $(pub $word: String,)* $(pub $list: Vec<f64>,)*
            /// The angle between a belt and the layers, in degrees, if this printer has a belt
            pub belt: Option<f64>,
            /// See `WallSettings`
            pub wall_split_middle: f64,
            pub wall_add_middle: f64,
            pub wall_small_area: f64,
            /// Without rounding
            pub layer_height_mm: f64,
            /// Where on the bed the nozzle must not go, from its middle and with y towards the front
            pub disallowed: Vec<Poly>,
            /// Whether the topmost and the lowest skin are printed in another way than the rest
            pub roofing_differs: bool,
            pub flooring_differs: bool,
            /// Which nozzle prints what
            pub by: By,
            /// What comes from the nozzles that print it, not from these settings themselves
            pub from: FromNozzles,
        }
        impl Cfg {
            /// The settings that change what comes out
            pub const READ: &[&str] = &[
                $(stringify!($um),)* $(stringify!($num),)* $(stringify!($pct),)* $(stringify!($int),)*
                $(stringify!($flag),)* $(stringify!($word),)* $(stringify!($list),)*
                "machine_belt", "machine_belt_angle", "machine_disallowed_areas",
            ];
            pub fn new(m: &Map<String, Json>) -> Cfg {
                let mut c = Cfg {
                    $($um: crate::mesh::micron(number(m, stringify!($um))),)*
                    $($num: number(m, stringify!($num)),)*
                    $($pct: number(m, stringify!($pct)) / 100.0,)*
                    $($int: number(m, stringify!($int)) as i64,)*
                    $($flag: truth(m, stringify!($flag)),)*
                    $($word: word(m, stringify!($word)),)*
                    $($list: list(m, stringify!($list)),)*
                    belt: truth(m, "machine_belt").then(|| match number(m, "machine_belt_angle") {
                        a if a > 5.0 && a < 85.0 => a,
                        _ => 45.0,
                    }),
                    wall_split_middle: {
                        let (e, w) = (number(m, "min_even_wall_line_width"), number(m, "wall_line_width_0"));
                        threshold(|p| p * (2.0 * e - w) / w)
                    },
                    wall_add_middle: {
                        let (o, w) = (number(m, "min_odd_wall_line_width"), number(m, "wall_line_width_x"));
                        threshold(|p| p * o / w)
                    },
                    layer_height_mm: number(m, "layer_height"),
                    disallowed: areas(m, "machine_disallowed_areas"),
                    roofing_differs: differs(m, "roofing"),
                    flooring_differs: differs(m, "flooring"),
                    by: By::new(m),
                    from: Default::default(),
                    wall_small_area: (number(m, "wall_line_width_0") / 2.0).powi(2),
                };
                // What the original does not know it takes for a skirt.
                if !["skirt", "brim", "raft", "none"].contains(&c.adhesion_type.as_str()) {
                    c.adhesion_type = "skirt".into();
                }
                c
            }
        }
    };
}

macro_rules! nozzles {
    ($($name:ident: $key:literal,)*) => {
        /// The numbers of the nozzles for each kind of line. Those that are not set are the nozzle's own.
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        #[allow(missing_docs)]
        pub struct By {
            pub own: usize,
            /// None for all of them
            pub skirt: Option<usize>,
            $(pub $name: usize,)*
        }
        impl By {
            pub const READ: &[&str] = &["extruder_nr", "skirt_brim_extruder_nr", $($key,)*];
            fn new(m: &Map<String, Json>) -> By {
                let own = number(m, "extruder_nr").max(0.0) as usize;
                let of = |k| match number(m, k) as i64 {
                    n if n < 0 => own,
                    n => n as usize,
                };
                let skirt = number(m, "skirt_brim_extruder_nr") as i64;
                By { own, skirt: (skirt >= 0).then_some(skirt as usize), $($name: of($key),)* }
            }
            /// Takes the first nozzle for those beyond `n`.
            fn fit(&mut self, n: usize) {
                let all = [&mut self.own, $(&mut self.$name,)*];
                all.into_iter().chain(&mut self.skirt).filter(|s| **s >= n).for_each(|s| *s = 0);
            }
        }
    };
}
nozzles! {
    wall_0: "wall_0_extruder_nr",
    wall_x: "wall_x_extruder_nr",
    infill: "infill_extruder_nr",
    skin: "top_bottom_extruder_nr",
    roofing: "roofing_extruder_nr",
    flooring: "flooring_extruder_nr",
    support: "support_extruder_nr",
    support_infill: "support_infill_extruder_nr",
    support_0: "support_extruder_nr_layer_0",
    support_roof: "support_roof_extruder_nr",
    support_bottom: "support_bottom_extruder_nr",
    raft_base: "raft_base_extruder_nr",
    raft_middle: "raft_interface_extruder_nr",
    raft_top: "raft_surface_extruder_nr",
}

/// Settings that are asked of the nozzle for a kind of line, even where a model has its own
#[derive(Clone, Copy, Debug, Default)]
pub struct FromNozzles {
    /// `initial_layer_line_width_factor`
    pub wide_wall_0: f64,
    pub wide_wall_x: f64,
    pub wide_skin: f64,
    pub wide_infill: f64,
    pub simplify_wall_0: Simplify,
    pub simplify_infill: Simplify,
}

/// The settings of a printer, its nozzles and what is on the bed, as `cura_settings` or Cura itself works them out
#[derive(Clone, Default)]
pub struct Settings {
    pub global: Map<String, Json>,
    /// Of each nozzle. What is not there is as in `global`.
    pub extruders: Vec<Map<String, Json>>,
    /// Some settings are those of one nozzle, except where a model or a nozzle has its own.
    pub limit: Map<String, Json>,
    /// What each model has of its own on this printer, in place of `Placed::own`. Empty if that goes for all printers
    pub objects: Vec<Map<String, Json>>,
}

impl Settings {
    /// For a printer with one nozzle
    pub fn one(global: Map<String, Json>) -> Settings {
        Settings { global, extruders: vec![Map::new()], ..Default::default() }
    }
    /// Prints the same walls, skins, infill and supports as `other`, where the nozzle is as wide. Says whether it is.
    pub fn shape_like(&mut self, other: &Settings) -> bool {
        let size = |s: &Settings| -> Vec<C> {
            let of = |n| crate::mesh::micron(number(&s.extruder(n), "machine_nozzle_size"));
            (0..s.extruders.len()).map(of).collect()
        };
        if size(self) != size(other) {
            return false;
        }
        let keys = shape_keys();
        let copy = |to: &mut Map<String, Json>, from: &Map<String, Json>| {
            for (k, v) in keys.iter().filter_map(|k| from.get_key_value(*k)) {
                to.insert(k.clone(), v.clone());
            }
        };
        copy(&mut self.global, &other.global);
        self.extruders.iter_mut().zip(&other.extruders).for_each(|(a, b)| copy(a, b));
        for (a, b) in self.objects.iter_mut().zip(&other.objects) {
            a.retain(|k, _| !keys.contains(&k.as_str()));
            copy(a, b);
        }
        true
    }
    /// All settings of a nozzle
    pub fn extruder(&self, n: usize) -> Map<String, Json> {
        let mut m = self.global.clone();
        m.extend(self.extruders[n].iter().map(|(k, v)| (k.clone(), v.clone())));
        m.insert("extruder_nr".into(), n.into());
        m
    }
    /// All settings of a model with some of its own
    fn model(&self, own: &Map<String, Json>) -> Map<String, Json> {
        let n = own.get("extruder_nr").map_or(0, |_| number(own, "extruder_nr") as usize);
        let mut m = self.limited(self.extruder(n.min(self.extruders.len() - 1)));
        m.extend(own.iter().map(|(k, v)| (k.clone(), v.clone())));
        m
    }
    fn limited(&self, mut m: Map<String, Json>) -> Map<String, Json> {
        for (k, v) in &self.limit {
            // Cura writes `extruder.1` here.
            let n = v.as_str().map_or(v.as_i64(), |s| s.rsplit('.').next()?.parse().ok());
            if let Some(e) = n.and_then(|n| self.extruders.get(usize::try_from(n).ok()?)) {
                if let Some(v) = e.get(k).or_else(|| self.global.get(k)) {
                    m.insert(k.clone(), v.clone());
                }
            }
        }
        m
    }
}

/// The settings that apply to what: `Scene::settings`, `ExtruderTrain::settings_` and `Mesh::settings_`
#[derive(Clone)]
pub struct Cfgs {
    pub all: Cfg,
    pub nozzles: Vec<Cfg>,
    pub models: Vec<Cfg>,
    /// `has_painted_support`
    pub painted_support: bool,
}

impl Cfgs {
    pub fn new(s: &Settings, models: &[&Map<String, Json>]) -> Result<Cfgs, String> {
        let count = s.extruders.len();
        let mut c = Cfgs {
            all: Cfg::new(&s.limited(s.global.clone())),
            nozzles: (0..count).map(|n| Cfg::new(&s.extruder(n))).collect(),
            models: models.iter().map(|m| Cfg::new(&s.model(m))).collect(),
            painted_support: false,
        };
        if count == 0 {
            return Err("The printer has no nozzle.".into());
        }
        // Some printers' settings name a nozzle that they do not have, which is the end of CuraEngine.
        for c in std::iter::once(&mut c.all).chain(&mut c.nozzles).chain(&mut c.models) {
            c.by.fit(count);
        }
        let plain: Vec<Cfg> = c.nozzles.clone();
        for c in std::iter::once(&mut c.all).chain(&mut c.nozzles).chain(&mut c.models) {
            c.ask(&plain);
        }
        Ok(c)
    }
    /// All that `Ground` depends on. Two printers for which it is the same can go on from the same. `roomy`: whether the
    /// models are so far from the edge of the bed that it does not matter where that is.
    pub fn ground(&self, roomy: bool) -> String {
        let all = std::iter::once(&self.all).chain(&self.nozzles).chain(&self.models);
        all.map(|c| {
            let mut c = c.clone();
            c.forget_moves();
            if roomy {
                (c.machine_width, c.machine_depth) = Default::default();
                (c.machine_center_is_zero, c.machine_shape, c.disallowed) = Default::default();
            }
            format!("{c:?}")
        })
        .collect()
    }
    /// Another model, with settings `own`
    pub fn add(&mut self, s: &Settings, own: &Map<String, Json>) -> &mut Cfg {
        let mut c = Cfg::new(&s.model(own));
        c.by.fit(self.nozzles.len());
        c.ask(&self.nozzles);
        self.models.push(c);
        self.models.last_mut().unwrap()
    }
}

macro_rules! forget {
    ($($name:ident)*; tower $($tower:ident)*) => {
        /// The settings that only say how the printer moves, heats and talks. None of them changes what is printed where,
        /// which `cura-cli many` checks.
        pub const MOVES: &[&str] = &[$(stringify!($name),)*];
        impl Cfg {
            fn forget_moves(&mut self) {
                $(self.$name = Default::default();)*
                if !self.prime_tower_enable {
                    $(self.$tower = Default::default();)*
                }
            }
        }
    };
}
forget! {
    retraction_hop_after_extruder_switch_height machine_extruder_end_pos_x machine_extruder_end_pos_y
    small_feature_max_length scarf_joint_seam_length scarf_split_distance wall_0_speed_split_distance
    cool_min_layer_time_overhang_min_segment_length machine_height machine_extruder_start_pos_x
    machine_extruder_start_pos_y extruder_prime_pos_x extruder_prime_pos_y extruder_prime_pos_z wipe_hop_amount
    wipe_brush_pos_x wipe_move_distance wall_0_wipe_dist infill_wipe_dist meshfix_maximum_travel_resolution
    z_seam_x z_seam_y retraction_min_travel retraction_hop retraction_combing_max_distance
    retraction_combing_avoid_distance travel_avoid_distance layer_start_x layer_start_y prime_tower_min_volume
    switch_extruder_retraction_amount switch_extruder_retraction_speed switch_extruder_prime_speed
    switch_extruder_extra_prime_amount material_standby_temperature material_final_print_temperature
    machine_min_cool_heat_time_window speed_prime_tower acceleration_prime_tower jerk_prime_tower
    machine_extruder_change_duration machine_extruder_end_code_duration coasting_volume coasting_min_volume
    build_volume_temperature skin_support_speed skin_support_fan_speed wall_0_acceleration wall_0_deceleration
    cool_min_layer_time_overhang cool_min_temperature material_initial_print_temperature
    material_extrusion_cool_down_speed machine_nozzle_heat_up_speed machine_nozzle_cool_down_speed speed_flooring
    speed_wall_0_roofing speed_wall_x_roofing speed_wall_0_flooring speed_wall_x_flooring acceleration_flooring
    acceleration_wall_0_roofing acceleration_wall_x_roofing acceleration_wall_0_flooring
    acceleration_wall_x_flooring jerk_flooring jerk_wall_0_roofing jerk_wall_x_roofing jerk_wall_0_flooring
    jerk_wall_x_flooring raft_base_acceleration raft_interface_acceleration raft_surface_acceleration
    max_extrusion_before_wipe wipe_retraction_amount wipe_retraction_retract_speed wipe_retraction_prime_speed
    wipe_retraction_extra_prime_amount wipe_hop_speed wipe_pause flow_warn_limit flow_anomaly_limit
    print_temp_warn_limit print_temp_anomaly_limit bv_temp_warn_limit bv_temp_anomaly_limit
    machine_extruders_shared_nozzle_initial_retraction machine_extruder_start_code_duration max_flow_acceleration
    layer_0_max_flow_acceleration gradual_flow_discretisation_step_size reset_flow_duration raft_base_jerk
    raft_interface_jerk raft_surface_jerk flow_rate_max_extrusion_offset material_diameter
    material_print_temperature material_print_temperature_layer_0 material_bed_temperature
    material_bed_temperature_layer_0 speed_infill speed_wall_0 speed_wall_x speed_topbottom speed_support_infill
    speed_support_roof speed_support_bottom speed_travel speed_print_layer_0 speed_travel_layer_0 skirt_brim_speed
    speed_z_hop speed_ironing speed_roofing bridge_wall_speed bridge_skin_speed bridge_skin_speed_2
    bridge_skin_speed_3 raft_base_speed raft_interface_speed raft_surface_speed acceleration_infill
    acceleration_wall_0 acceleration_wall_x acceleration_topbottom acceleration_support_infill acceleration_travel
    acceleration_print_layer_0 acceleration_travel_layer_0 acceleration_skirt_brim acceleration_ironing
    acceleration_roofing acceleration_support_roof acceleration_support_bottom jerk_infill jerk_wall_0 jerk_wall_x
    jerk_topbottom jerk_support_infill jerk_travel jerk_print_layer_0 jerk_travel_layer_0 jerk_skirt_brim
    jerk_ironing jerk_roofing jerk_support_roof jerk_support_bottom retraction_amount retraction_retract_speed
    retraction_prime_speed retraction_extra_prime_amount retraction_extrusion_window cool_min_layer_time
    cool_min_layer_time_fan_speed_max cool_min_speed machine_max_feedrate_x machine_max_feedrate_y
    machine_max_feedrate_z machine_max_feedrate_e machine_max_acceleration_x machine_max_acceleration_y
    machine_max_acceleration_z machine_max_acceleration_e machine_max_jerk_xy machine_max_jerk_z machine_max_jerk_e
    machine_acceleration machine_minimum_feedrate coasting_speed build_volume_fan_speed build_volume_fan_speed_0
    wall_0_start_speed_ratio wall_0_end_speed_ratio small_feature_speed_factor small_feature_speed_factor_0
    scarf_joint_seam_start_height_ratio retraction_during_travel_ratio prime_during_travel_ratio
    raft_base_fan_speed raft_interface_fan_speed raft_surface_fan_speed flow_rate_extrusion_offset_factor
    bridge_wall_coast bridge_fan_speed bridge_fan_speed_2 bridge_fan_speed_3 cool_fan_speed_0 cool_fan_speed_min
    cool_fan_speed_max support_supported_skin_fan_speed speed_equalize_flow_width_factor build_volume_fan_nr
    build_fan_full_layer machine_extruder_cooling_fan_number wipe_repeat_count speed_slowdown_layers
    retraction_count_max cool_fan_full_layer retraction_hop_after_extruder_switch machine_extruder_start_pos_abs
    machine_extruder_end_pos_abs machine_always_write_active_tool nozzle_offsetting_for_disallowed_areas
    clean_between_layers wipe_retraction_enable wipe_hop_enable ppr_enable prime_blob_enable extruder_prime_pos_abs
    machine_extruders_share_nozzle coasting_enable gradual_flow_enabled
    machine_use_extruder_offset_to_offset_coords machine_heated_build_volume infill_enable_travel_optimization
    material_alternate_walls machine_start_gcode_first retraction_hop_only_when_collides
    machine_scale_fan_speed_zero_to_one machine_nozzle_temp_enabled machine_extruders_share_heater
    keep_retracting_during_travel comment_material machine_heated_bed relative_extrusion machine_firmware_retract
    material_bed_temp_prepend material_print_temp_prepend material_bed_temp_wait material_print_temp_wait
    z_seam_relative z_seam_on_vertex acceleration_enabled acceleration_travel_enabled jerk_enabled
    jerk_travel_enabled retraction_enable retract_at_layer_change retraction_hop_enabled travel_avoid_other_parts
    travel_avoid_supports cool_fan_enabled cool_lift_head support_fan_enable cool_during_extruder_switch
    material_guid machine_nozzle_id travel_retract_before_outer_wall machine_extruder_prestart_code
    machine_extruder_start_code machine_extruder_end_code filament_type filament_colour machine_name
    machine_gcode_flavor machine_start_gcode machine_end_gcode z_seam_type z_seam_corner retraction_combing
    wall_overhang_speed_factors skin_support_material_flow wall_0_material_flow_roofing
    wall_x_material_flow_roofing wall_0_material_flow_flooring wall_x_material_flow_flooring flooring_material_flow
    material_flow_layer_0 wall_0_material_flow wall_x_material_flow wall_0_material_flow_layer_0
    wall_x_material_flow_layer_0 skin_material_flow_layer_0 skin_material_flow roofing_material_flow
    infill_material_flow skirt_brim_material_flow support_material_flow support_roof_material_flow
    support_bottom_material_flow ironing_flow bridge_wall_material_flow bridge_skin_material_flow
    bridge_skin_material_flow_2 bridge_skin_material_flow_3 raft_base_flow raft_interface_flow raft_surface_flow
    bridge_skin_density bridge_skin_density_2 bridge_skin_density_3 bridge_wall_max_deviation
    bridge_wall_min_length bridge_skin_support_threshold bridge_enable_more_layers bridge_interlace_lines
    wall_overhang_angle seam_overhang_angle machine_nozzle_tip_outer_diameter material_adhesion_tendency
    material_delta_temperature_roofing;
    tower
    prime_tower_size prime_tower_position_x prime_tower_position_y prime_tower_base_size prime_tower_base_height
    prime_tower_line_width prime_tower_max_bridging_distance prime_tower_min_shell_thickness
    prime_tower_raft_base_line_spacing prime_tower_base_curve_magnitude prime_tower_flow prime_tower_brim_enable
    prime_tower_wipe_enabled prime_tower_mode
}

/// The settings that say what is printed where, apart from the size of the printer and which nozzle does it. Printers
/// that share these can share most of the work.
pub fn shape_keys() -> Vec<&'static str> {
    let own = |k: &&str| k.starts_with("machine_") || *k == "ppr_enable";
    Cfg::READ.iter().copied().filter(|k| !MOVES.contains(k) && !own(k)).collect()
}

impl Cfg {
    /// Looks up what comes from the nozzles.
    fn ask(&mut self, plain: &[Cfg]) {
        {
            let c = self;
            let wide = |n: usize| plain[n].initial_layer_line_width_factor;
            c.from = FromNozzles {
                wide_wall_0: wide(c.by.wall_0),
                wide_wall_x: wide(c.by.wall_x),
                wide_skin: wide(c.by.skin),
                wide_infill: wide(c.by.infill),
                simplify_wall_0: plain[c.by.wall_0].simplify(),
                simplify_infill: plain[c.by.infill].simplify(),
            };
        }
    }
}

/// All settings that change what comes out
pub fn read() -> Vec<&'static str> {
    Cfg::READ.iter().chain(By::READ).copied().collect()
}

/// Outlines given in millimetres
fn areas(m: &Map<String, Json>, k: &str) -> Vec<Poly> {
    let own;
    let v = match m.get(k) {
        Some(Json::String(s)) => {
            own = serde_json::from_str(s).unwrap_or(Json::Null);
            &own
        }
        Some(v) => v,
        None => return vec![],
    };
    let at = |p: &Json| {
        let um = |i| p.get(i).and_then(Json::as_f64).map(crate::mesh::micron);
        Some(pt(um(0)?, um(1)?))
    };
    let one = |p: &Json| p.as_array().into_iter().flatten().filter_map(at).collect();
    v.as_array().into_iter().flatten().map(one).collect()
}

/// `roofFloorSettingsEqual`, the other way round
fn differs(m: &Map<String, Json>, kind: &str) -> bool {
    let other = |a: &str, b: &str| (number(m, a) - number(m, b)).abs() >= f64::EPSILON;
    let mut any = other(&format!("{kind}_line_width"), "line_width");
    any |= other(&format!("{kind}_material_flow"), "skin_material_flow");
    for of in ["speed", "acceleration", "jerk"] {
        any |= other(&format!("{of}_{kind}"), &format!("{of}_topbottom"));
    }
    for of in ["wall_0_material_flow", "wall_x_material_flow", "speed_wall_0", "speed_wall_x"] {
        any |= other(&format!("{of}_{kind}"), of);
    }
    for of in ["acceleration_wall_0", "acceleration_wall_x", "jerk_wall_0", "jerk_wall_x"] {
        any |= other(&format!("{of}_{kind}"), of);
    }
    let nozzle = number(m, &format!("{kind}_extruder_nr")) as i64;
    any |= nozzle >= 0 && nozzle != number(m, "extruder_nr") as i64;
    any |= kind == "roofing" && number(m, "material_delta_temperature_roofing") != 0.0;
    any |= word(m, &format!("{kind}_pattern")) != word(m, "top_bottom_pattern");
    any |= truth(m, &format!("{kind}_monotonic")) != truth(m, "skin_monotonic");
    let (a, b) = (list(m, &format!("{kind}_angles")), list(m, "skin_angles"));
    any || a.len() != b.len() || a.iter().zip(&b).any(|(a, b)| (a - b).abs() >= f64::EPSILON)
}

fn number(m: &Map<String, Json>, k: &str) -> f64 {
    match m.get(k) {
        Some(Json::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Json::Bool(b)) => *b as u8 as f64,
        Some(Json::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}
fn truth(m: &Map<String, Json>, k: &str) -> bool {
    match m.get(k) {
        Some(Json::String(s)) => matches!(s.as_str(), "True" | "true" | "1"),
        Some(Json::Bool(b)) => *b,
        _ => number(m, k) != 0.0,
    }
}
fn word(m: &Map<String, Json>, k: &str) -> String {
    match m.get(k) {
        Some(Json::String(s)) => s.clone(),
        Some(Json::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}
fn list(m: &Map<String, Json>, k: &str) -> Vec<f64> {
    let own;
    let v = match m.get(k) {
        Some(Json::String(s)) => {
            own = serde_json::from_str(s).unwrap_or(Json::Null);
            &own
        }
        Some(v) => v,
        None => return vec![],
    };
    v.as_array().into_iter().flatten().filter_map(Json::as_f64).collect()
}

settings! {
    um {
        prime_tower_size prime_tower_position_x prime_tower_position_y prime_tower_base_size prime_tower_base_height
        prime_tower_line_width prime_tower_max_bridging_distance prime_tower_min_shell_thickness
        prime_tower_raft_base_line_spacing ooze_shield_dist retraction_hop_after_extruder_switch_height
        machine_extruder_end_pos_x machine_extruder_end_pos_y interlocking_beam_width
        multiple_mesh_overlap multi_material_paint_resolution multi_material_paint_depth support_paint_resolution
        cross_infill_pocket_size
        flooring_line_width support_z_seam_min_distance small_feature_max_length scarf_joint_seam_length scarf_split_distance
        wall_0_speed_split_distance cool_min_layer_time_overhang_min_segment_length bridge_wall_max_deviation
        raft_interface_z_offset raft_surface_z_offset raft_base_infill_overlap_mm raft_interface_infill_overlap_mm
        raft_surface_infill_overlap_mm machine_height sub_div_rad_add machine_extruder_start_pos_x
        machine_extruder_start_pos_y extruder_prime_pos_x extruder_prime_pos_y extruder_prime_pos_z
        wipe_hop_amount wipe_brush_pos_x wipe_move_distance
        draft_shield_dist draft_shield_height brim_inside_margin
        raft_base_smoothing raft_interface_smoothing raft_surface_smoothing
        support_bottom_stair_step_width support_conical_min_width support_wall_thickness
        gradual_support_infill_step_height support_infill_sparse_thickness
        support_base_outside_width support_outside_base_height support_base_inside_width support_inside_base_height
        brim_width raft_base_margin raft_interface_margin raft_surface_margin
        machine_nozzle_offset_x machine_nozzle_offset_y
        support_tower_diameter support_tower_maximum_supported_diameter
        support_tree_tip_diameter support_tree_branch_diameter support_tree_max_diameter support_tree_bp_diameter
        support_tree_branch_reach_limit support_tree_min_height_to_model support_enlarged_wall_thickness
        support_tree_max_diameter_increase_by_merges_when_support_to_model
        machine_width machine_depth machine_nozzle_size machine_nozzle_tip_outer_diameter
        layer_height layer_height_0 layer_0_z_overlap wall_line_width_0 wall_line_width_x skin_line_width
        infill_line_width skirt_brim_line_width support_line_width support_roof_line_width support_bottom_line_width
        mold_width mold_roof_height adaptive_layer_height_variation adaptive_layer_height_variation_step
        adaptive_layer_height_threshold
        line_width infill_start_move_inwards_length infill_end_move_inwards_length roofing_line_width ironing_line_spacing ironing_inset
        xy_offset xy_offset_layer_0 hole_xy_offset hole_xy_offset_max_diameter wall_0_inset wall_x_inset wall_0_wipe_dist infill_wipe_dist
        min_feature_size min_bead_width wall_transition_length min_even_wall_line_width min_odd_wall_line_width
        min_wall_line_width wall_transition_filter_distance wall_transition_filter_deviation
        meshfix_fluid_motion_shift_distance meshfix_fluid_motion_small_distance
        meshfix_maximum_resolution meshfix_maximum_deviation meshfix_maximum_travel_resolution
        minimum_polygon_circumference z_seam_x z_seam_y
        top_skin_preshrink bottom_skin_preshrink top_skin_expand_distance bottom_skin_expand_distance
        min_skin_width_for_expansion skin_overlap_mm small_skin_width roofing_expansion top_bottom_skin_merge_distance infill_sparse_thickness
        infill_line_distance infill_overlap_mm infill_offset_x infill_offset_y gradual_infill_step_height
        minimum_infill_line_length
        retraction_min_travel retraction_hop retraction_combing_max_distance retraction_combing_avoid_distance
        travel_avoid_distance layer_start_x layer_start_y
        bridge_wall_min_length
        support_offset support_xy_distance support_xy_distance_overhang support_top_distance support_bottom_distance
        support_bottom_stair_step_height support_join_distance
        support_roof_height support_bottom_height support_line_distance support_initial_layer_line_distance
        support_roof_line_distance support_bottom_line_distance support_roof_offset support_bottom_offset
        skirt_gap brim_gap skirt_brim_minimal_length
        raft_margin raft_airgap raft_base_thickness raft_base_line_width raft_base_line_spacing
        raft_interface_thickness raft_interface_line_width raft_interface_line_spacing
        raft_surface_thickness raft_surface_line_width raft_surface_line_spacing raft_smoothing
        magic_fuzzy_skin_thickness magic_fuzzy_skin_point_dist
    }
    num {
        prime_tower_base_curve_magnitude prime_tower_min_volume switch_extruder_retraction_amount
        switch_extruder_retraction_speed switch_extruder_prime_speed switch_extruder_extra_prime_amount
        material_standby_temperature material_final_print_temperature machine_min_cool_heat_time_window ooze_shield_angle
        speed_prime_tower acceleration_prime_tower jerk_prime_tower machine_extruder_change_duration
        machine_extruder_end_code_duration interlocking_orientation
        lightning_infill_overhang_angle lightning_infill_prune_angle lightning_infill_straightening_angle
        support_lightning_overhang_angle support_lightning_prune_angle support_lightning_straightening_angle
        material_delta_temperature_roofing
        coasting_volume coasting_min_volume
        mold_angle conical_overhang_angle conical_overhang_hole_size
        build_volume_temperature skin_support_speed skin_support_fan_speed wall_0_acceleration wall_0_deceleration seam_overhang_angle
        cool_min_layer_time_overhang cool_min_temperature material_initial_print_temperature
        material_extrusion_cool_down_speed machine_nozzle_heat_up_speed machine_nozzle_cool_down_speed
        speed_flooring speed_wall_0_roofing speed_wall_x_roofing speed_wall_0_flooring speed_wall_x_flooring
        acceleration_flooring acceleration_wall_0_roofing acceleration_wall_x_roofing acceleration_wall_0_flooring
        acceleration_wall_x_flooring jerk_flooring jerk_wall_0_roofing jerk_wall_x_roofing jerk_wall_0_flooring
        jerk_wall_x_flooring raft_base_acceleration raft_interface_acceleration raft_surface_acceleration
        max_extrusion_before_wipe wipe_retraction_amount wipe_retraction_retract_speed wipe_retraction_prime_speed
        wipe_retraction_extra_prime_amount wipe_hop_speed wipe_pause
        flow_warn_limit flow_anomaly_limit print_temp_warn_limit print_temp_anomaly_limit bv_temp_warn_limit
        bv_temp_anomaly_limit machine_extruders_shared_nozzle_initial_retraction machine_extruder_start_code_duration
        max_flow_acceleration layer_0_max_flow_acceleration gradual_flow_discretisation_step_size
        reset_flow_duration raft_base_jerk raft_interface_jerk raft_surface_jerk flow_rate_max_extrusion_offset
        support_bottom_stair_step_min_slope support_conical_angle
        support_outside_base_curve_magnitude support_inside_base_curve_magnitude
        infill_support_angle
        support_tower_roof_angle
        support_tree_angle support_tree_angle_slow support_tree_branch_diameter_angle support_tree_top_rate
        support_brim_minimum_hole_area
        meshfix_fluid_motion_angle wall_transition_angle min_infill_area minimum_support_area minimum_roof_area minimum_bottom_area
        meshfix_maximum_extrusion_area_deviation support_angle
        material_diameter material_print_temperature material_print_temperature_layer_0
        material_bed_temperature material_bed_temperature_layer_0
        speed_infill speed_wall_0 speed_wall_x speed_topbottom speed_support_infill speed_support_roof
        speed_support_bottom speed_travel speed_print_layer_0 speed_travel_layer_0 skirt_brim_speed speed_z_hop
        speed_ironing speed_roofing bridge_wall_speed bridge_skin_speed bridge_skin_speed_2
        bridge_skin_speed_3 raft_base_speed raft_interface_speed raft_surface_speed
        acceleration_infill acceleration_wall_0 acceleration_wall_x acceleration_topbottom acceleration_support_infill
        acceleration_travel acceleration_print_layer_0 acceleration_travel_layer_0
        acceleration_skirt_brim acceleration_ironing acceleration_roofing
        acceleration_support_roof acceleration_support_bottom
        jerk_infill jerk_wall_0 jerk_wall_x jerk_topbottom jerk_support_infill jerk_travel
        jerk_print_layer_0 jerk_travel_layer_0 jerk_skirt_brim jerk_ironing jerk_roofing
        jerk_support_roof jerk_support_bottom
        retraction_amount retraction_retract_speed retraction_prime_speed retraction_extra_prime_amount
        retraction_extrusion_window
        cool_min_layer_time cool_min_layer_time_fan_speed_max cool_min_speed
        machine_max_feedrate_x machine_max_feedrate_y machine_max_feedrate_z machine_max_feedrate_e
        machine_max_acceleration_x machine_max_acceleration_y machine_max_acceleration_z machine_max_acceleration_e
        machine_max_jerk_xy machine_max_jerk_z machine_max_jerk_e machine_acceleration machine_minimum_feedrate
        wall_overhang_angle bridge_skin_support_threshold machine_belt_advance_after
    }
    pct {
        prime_tower_flow material_adhesion_tendency
        coasting_speed
        build_volume_fan_speed build_volume_fan_speed_0 skin_support_density skin_support_material_flow wall_0_start_speed_ratio wall_0_end_speed_ratio
        small_feature_speed_factor small_feature_speed_factor_0 scarf_joint_seam_start_height_ratio
        wall_0_material_flow_roofing wall_x_material_flow_roofing wall_0_material_flow_flooring
        wall_x_material_flow_flooring flooring_material_flow retraction_during_travel_ratio prime_during_travel_ratio
        raft_base_fan_speed raft_interface_fan_speed raft_surface_fan_speed flow_rate_extrusion_offset_factor
        bridge_wall_coast
        initial_layer_line_width_factor material_flow_layer_0 wall_0_material_flow wall_x_material_flow
        wall_0_material_flow_layer_0 wall_x_material_flow_layer_0 skin_material_flow_layer_0
        skin_material_flow roofing_material_flow infill_material_flow
        skirt_brim_material_flow support_material_flow support_roof_material_flow support_bottom_material_flow
        ironing_flow bridge_wall_material_flow bridge_skin_material_flow bridge_skin_material_flow_2
        bridge_skin_material_flow_3 bridge_skin_density bridge_skin_density_2 bridge_skin_density_3
        bridge_fan_speed bridge_fan_speed_2 bridge_fan_speed_3 raft_base_flow raft_interface_flow raft_surface_flow
        cool_fan_speed_0 cool_fan_speed_min cool_fan_speed_max support_supported_skin_fan_speed
        material_shrinkage_percentage_xy material_shrinkage_percentage_z speed_equalize_flow_width_factor
    }
    int {
        infill_mesh_order interlocking_beam_layer_count interlocking_depth interlocking_boundary_avoidance
        infill_multiplier support_infill_multiplier         build_volume_fan_nr build_fan_full_layer support_zag_skip_count support_infill_density_multiplier_initial_layer raft_base_wall_count
        raft_interface_wall_count raft_surface_wall_count machine_extruder_cooling_fan_number
        gradual_support_infill_steps wipe_repeat_count
        wall_line_count bottom_layers top_layers initial_bottom_layers roofing_layer_count flooring_layer_count
        skin_outline_count infill_wall_line_count gradual_infill_steps
        wall_distribution_count speed_slowdown_layers retraction_count_max cool_fan_full_layer
        skirt_line_count brim_line_count raft_interface_layers raft_surface_layers skirt_height
        support_tree_smooth_layers support_wall_thickness_bottom_layers support_wall_thickness_top_layers
        support_wall_thickness_layer_smooth support_brim_line_count support_wall_count support_roof_wall_count support_bottom_wall_count
    }
    flag {
        cutting_mesh anti_overhang_mesh force_support_overhang_mesh support_mesh support_mesh_drop_down infill_mesh
        prime_tower_enable prime_tower_brim_enable prime_tower_wipe_enabled ooze_shield_enabled
        retraction_hop_after_extruder_switch machine_extruder_start_pos_abs machine_extruder_end_pos_abs interlocking_enable
        machine_always_write_active_tool nozzle_offsetting_for_disallowed_areas
        clean_between_layers wipe_retraction_enable wipe_hop_enable ppr_enable
        prime_blob_enable extruder_prime_pos_abs machine_extruders_share_nozzle
        coasting_enable gradual_flow_enabled machine_use_extruder_offset_to_offset_coords
        connect_infill_polygons connect_skin_polygons carve_multiple_volumes alternate_carve_order
        mold_enabled conical_overhang_enabled adaptive_layer_height_enabled
        machine_heated_build_volume infill_enable_travel_optimization skin_support_interlace_lines material_alternate_walls
        machine_start_gcode_first ironing_monotonic support_z_seam_away_from_model support_skip_some_zags
        smooth_spiralized_contours retraction_hop_only_when_collides raft_surface_monotonic
        machine_scale_fan_speed_zero_to_one machine_nozzle_temp_enabled machine_extruders_share_heater
        keep_retracting_during_travel group_outer_walls flooring_monotonic comment_material brim_smart_ordering
        bridge_interlace_lines
        draft_shield_enabled brim_replaces_support
        raft_base_remove_inside_corners raft_interface_remove_inside_corners raft_surface_remove_inside_corners
        support_conical_enabled support_outer_brim_enable
        infill_support_enabled
        support_use_towers
        support_tree_limit_branch_reach
        machine_center_is_zero machine_heated_bed relative_extrusion machine_firmware_retract
        material_bed_temp_prepend material_print_temp_prepend material_bed_temp_wait material_print_temp_wait
        meshfix_union_all meshfix_fluid_motion_enabled meshfix_union_all_remove_holes meshfix_extensive_stitching meshfix_keep_open_polygons
        alternate_extra_perimeter fill_outline_gaps optimize_wall_printing_order z_seam_relative z_seam_on_vertex
        infill_before_walls zig_zaggify_infill skin_no_small_gaps_heuristic small_skin_on_surface
        skin_monotonic roofing_monotonic ironing_enabled ironing_only_highest_layer
        acceleration_enabled acceleration_travel_enabled jerk_enabled jerk_travel_enabled
        retraction_enable retract_at_layer_change retraction_hop_enabled
        travel_avoid_other_parts travel_avoid_supports
        cool_fan_enabled cool_lift_head bridge_settings_enabled bridge_enable_more_layers
        support_enable support_roof_enable support_bottom_enable support_connect_zigzags zig_zaggify_support
        support_brim_enable support_fan_enable
        brim_outside_only magic_spiralize magic_fuzzy_skin_enabled magic_fuzzy_skin_outside_only
        skin_support remove_empty_first_layers machine_belt_flip_x
    }
    word {
        prime_tower_mode cool_during_extruder_switch
        material_guid machine_nozzle_id infill_start_end_preference travel_retract_before_outer_wall machine_extruder_prestart_code
        machine_extruder_start_code machine_extruder_end_code flooring_pattern
        draft_shield_height_limitation
        machine_shape
        filament_type filament_colour
        machine_name machine_gcode_flavor machine_start_gcode machine_end_gcode
        magic_mesh_surface_mode slicing_tolerance adhesion_type z_seam_type z_seam_corner inset_direction initial_layer_inset_direction
        infill_pattern top_bottom_pattern top_bottom_pattern_0 roofing_pattern ironing_pattern
        retraction_combing support_type support_structure support_pattern support_roof_pattern support_bottom_pattern
        support_tree_rest_preference support_interface_priority support_xy_overrides_z brim_location
    }
    list {
        flooring_angles
        wall_overhang_speed_factors
        infill_angles skin_angles roofing_angles support_infill_angles support_roof_angles
        support_bottom_angles
    }
}

impl Cfg {
    /// `isPrinted`
    pub fn printed(&self) -> bool {
        !self.cutting_mesh && !self.anti_overhang_mesh && !self.force_support_overhang_mesh
    }
    /// `isModelMesh`
    pub fn is_model(&self) -> bool {
        self.printed() && !self.infill_mesh
    }
    pub fn skin_support(&self) -> bool {
        self.skin_support && self.infill_line_distance > 0
    }
    pub fn simplify(&self) -> Simplify {
        Simplify {
            resolution: self.meshfix_maximum_resolution,
            deviation: self.meshfix_maximum_deviation,
            area_deviation: self.meshfix_maximum_extrusion_area_deviation as C,
        }
    }
    /// The same without regard to line width, for outlines and fill.
    pub fn simplify_plain(&self) -> Simplify {
        Simplify { area_deviation: 0, ..self.simplify() }
    }
    pub fn walls(&self, first_layer: bool) -> WallSettings {
        // Lines on the bed may be wider. A belt has no layer that lies on it as a whole.
        let wide = |w: C, f: f64| {
            let f = if first_layer && self.belt.is_none() { f } else { 1.0 };
            ((w as f64 * f) as C).max(10)
        };
        WallSettings {
            width_0: wide(self.wall_line_width_0, self.from.wide_wall_0),
            width_x: wide(self.wall_line_width_x, self.from.wide_wall_x),
            thin_walls: self.fill_outline_gaps,
            min_feature: self.min_feature_size,
            mend_feature: self.min_feature_size,
            min_bead: self.min_bead_width,
            transition_angle: radians(self.wall_transition_angle),
            transition_length: self.wall_transition_length,
            split_middle: self.wall_split_middle,
            add_middle: self.wall_add_middle,
            distribution: self.wall_distribution_count as i32,
            filter_distance: self.wall_transition_filter_distance,
            filter_deviation: self.wall_transition_filter_deviation,
            stitch: self.wall_line_width_x - 1,
            min_wall: self.min_wall_line_width,
            small_area: self.wall_small_area,
            simplify: self.simplify(),
            fluid: self.meshfix_fluid_motion_enabled.then(|| {
                let max = radians(self.meshfix_fluid_motion_angle).cos();
                (self.meshfix_fluid_motion_shift_distance, self.meshfix_fluid_motion_small_distance, max)
            }),
        }
    }
    /// Whether lines that enclose nothing are printed as well
    pub fn has_surfaces(&self) -> bool {
        matches!(self.magic_mesh_surface_mode.as_str(), "surface" | "both")
    }
    /// `factor`: how much wider the lines on the bed are
    pub fn first_width(&self, w: C, layer: usize, factor: f64) -> C {
        if layer == 0 && self.belt.is_none() {
            (w as f64 * factor) as C
        } else {
            w
        }
    }
}
