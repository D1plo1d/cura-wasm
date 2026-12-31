//! Settings by their names, and those that writing G-code asks for

use std::collections::HashMap;

use crate::options::{def, Settings, Type, Value as Set};
use crate::stream::Stream;

/// A number, or a percentage of something else
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Share {
    pub value: f64,
    pub percent: bool,
}
impl Share {
    /// `get_abs_value`
    pub fn of(self, whole: f64) -> f64 {
        if self.percent {
            whole * self.value / 100.0
        } else {
            self.value
        }
    }
}
/// One for each nozzle
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Each<T>(pub Vec<T>);
impl<T> Each<T> {
    /// `get_at`: the first one if there is none for that nozzle
    pub fn at(&self, i: usize) -> &T {
        self.0.get(i).unwrap_or(&self.0[0])
    }
}
#[derive(Default)]
struct Value {
    numbers: Vec<Share>,
    texts: Vec<String>,
}
/// What `idle_temperature` is where there is none
pub const NOTHING: i32 = i32::MAX;

#[derive(Default)]
pub struct Table(HashMap<String, Value>);
impl Table {
    pub fn read(s: &mut Stream) -> Table {
        let mut out = HashMap::new();
        for (key, v) in s.list(|s| {
            let key = s.text();
            let numbers = s.list(|s| Share { value: s.f64(), percent: s.flag() });
            (key, Value { numbers, texts: s.list(Stream::text) })
        }) {
            out.insert(key, v);
        }
        Table(out)
    }
    pub fn of(s: &Settings) -> Table {
        let mut out = HashMap::new();
        for (key, v) in &s.0 {
            let percent = def(key).is_some_and(|d| d.kind == Type::Percent);
            let num = |value: f64| Share { value, percent };
            let mut to = Value::default();
            match v {
                Set::Nums(l) => to.numbers = l.iter().map(|v| num(*v)).collect(),
                Set::Ints(l) => to.numbers = l.iter().map(|v| num(*v as f64)).collect(),
                Set::Flags(l) => to.numbers = l.iter().map(|v| num(*v as f64)).collect(),
                Set::Points(l) => to.numbers = l.iter().flatten().map(|v| num(*v)).collect(),
                Set::Shares(l) => to.numbers.clone_from(l),
                Set::Texts(l) => to.texts.clone_from(l),
            }
            out.insert(key.clone(), to);
        }
        Table(out)
    }
    fn get(&self, key: &str) -> &[Share] {
        self.0.get(key).map_or(&[], |v| &v.numbers)
    }
    fn share(&self, key: &str) -> Share {
        self.get(key).first().copied().unwrap_or_default()
    }
    fn num(&self, key: &str) -> f64 {
        self.share(key).value
    }
    fn int(&self, key: &str) -> i32 {
        self.num(key) as i32
    }
    fn yes(&self, key: &str) -> bool {
        self.num(key) != 0.0
    }
    fn each<T: Default>(&self, key: &str, f: impl Fn(Share) -> T) -> Each<T> {
        let mut out: Vec<T> = self.get(key).iter().copied().map(f).collect();
        if out.is_empty() {
            out.push(T::default());
        }
        Each(out)
    }
    fn shares(&self, key: &str) -> Each<Share> {
        self.each(key, |v| v)
    }
    fn nums(&self, key: &str) -> Each<f64> {
        self.each(key, |v| v.value)
    }
    fn ints(&self, key: &str) -> Each<i32> {
        self.each(key, |v| v.value as i32)
    }
    fn flags(&self, key: &str) -> Each<bool> {
        self.each(key, |v| v.value != 0.0)
    }
    /// Points come as twice as many numbers.
    fn points(&self, key: &str) -> Each<[f64; 2]> {
        let out: Vec<_> = self.get(key).chunks_exact(2).map(|p| [p[0].value, p[1].value]).collect();
        Each(if out.is_empty() { vec![[0.0; 2]] } else { out })
    }
    fn texts(&self, key: &str) -> Each<String> {
        let out = self.0.get(key).map_or(vec![], |v| v.texts.clone());
        Each(if out.is_empty() { vec![String::new()] } else { out })
    }
    fn text(&self, key: &str) -> String {
        self.texts(key).0.swap_remove(0)
    }
}

macro_rules! kind {
    (num) => { f64 };
    (int) => { i32 };
    (yes) => { bool };
    (share) => { Share };
    (text) => { String };
    (nums) => { Each<f64> };
    (ints) => { Each<i32> };
    (flags) => { Each<bool> };
    (shares) => { Each<Share> };
    (points) => { Each<[f64; 2]> };
    (texts) => { Each<String> };
}
macro_rules! settings {
    ($(#[$doc:meta])* $name:ident: $($kind:ident { $($key:ident)* })*) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name { $($(pub $key: kind!($kind),)*)* }
        impl $name {
            pub fn new(t: &Table) -> $name {
                $name { $($($key: t.$kind(stringify!($key)),)*)* }
            }
        }
    };
}
settings! {
    /// The same for all of a print
    Fixed:
    num {
        bridge_acceleration default_acceleration external_perimeter_acceleration first_layer_acceleration gcode_resolution
        infill_acceleration max_print_speed min_skirt_length resolution skirt_distance max_volumetric_extrusion_rate_slope_negative max_volumetric_extrusion_rate_slope_positive
        max_volumetric_speed perimeter_acceleration solid_infill_acceleration top_solid_infill_acceleration travel_acceleration
        travel_short_distance_acceleration travel_speed travel_speed_z used_filament_compensation wipe_tower_acceleration z_offset
    }
    int {
        arc_fitting bed_temperature_extruder draft_shield gcode_flavor gcode_label_objects machine_limits_usage skirt_height skirts
        standby_temperature_delta
    }
    yes {
        autoemit_temperature_commands avoid_crossing_curled_overhangs avoid_crossing_perimeters complete_objects gcode_comments
        infill_first only_retract_when_crossing_perimeters ooze_prevention prefer_clockwise_movements remaining_times
        single_extruder_multi_material single_extruder_multi_material_priming spiral_vase use_firmware_retraction
        use_relative_e_distances use_volumetric_e wipe_tower wipe_tower_no_sparse_layers
    }
    share {
        avoid_crossing_perimeters_max_detour first_layer_extrusion_width first_layer_height first_layer_infill_speed
        first_layer_speed seam_gap_distance
    }
    text {
        before_layer_gcode between_objects_gcode color_change_gcode end_gcode extrusion_axis layer_gcode notes pause_print_gcode
        printer_model printer_notes start_gcode template_custom_gcode toolchange_gcode
    }
    texts { end_filament_gcode filament_type start_filament_gcode }
    points { extruder_offset }
    nums {
        deretract_speed extrusion_multiplier filament_cost filament_density filament_diameter filament_infill_max_crossing_speed
        filament_infill_max_speed filament_load_time filament_max_volumetric_speed filament_unload_time
        machine_max_acceleration_e machine_max_acceleration_extruding machine_max_acceleration_retracting
        machine_max_acceleration_travel machine_max_acceleration_x machine_max_acceleration_y machine_max_acceleration_z
        machine_max_feedrate_e machine_max_feedrate_x machine_max_feedrate_y machine_max_feedrate_z machine_max_jerk_e
        machine_max_jerk_x machine_max_jerk_y machine_max_jerk_z machine_max_junction_deviation machine_min_extruding_rate
        machine_min_travel_rate max_layer_height min_layer_height nozzle_diameter retract_before_travel retract_before_wipe retract_length
        retract_length_toolchange retract_lift retract_lift_above retract_lift_below retract_restart_extra
        retract_restart_extra_toolchange retract_speed travel_max_lift travel_slope
    }
    ints {
        bed_temperature chamber_minimal_temperature chamber_temperature first_layer_bed_temperature first_layer_temperature
        idle_temperature overhang_fan_speed_0 overhang_fan_speed_1 overhang_fan_speed_2 overhang_fan_speed_3 temperature
    }
    flags {
        enable_dynamic_fan_speeds filament_multitool_ramming filament_soluble retract_layer_change travel_lift_before_obstacle
        travel_ramping_lift wipe
    }
    shares { filament_seam_gap_distance }
}
settings! {
    /// Of an object
    OfObject:
    num {
        brim_separation brim_width elefant_foot_compensation first_layer_acceleration_over_raft interlocking_beam_width
        interlocking_orientation layer_height mmu_segmented_region_interlocking_depth mmu_segmented_region_max_width
        raft_contact_distance raft_expansion raft_first_layer_density raft_first_layer_expansion slice_closing_radius
        support_material_angle support_material_bottom_contact_distance support_material_closing_radius
        support_material_contact_distance support_material_interface_spacing support_material_spacing support_material_speed
        support_tree_angle support_tree_angle_slow support_tree_branch_diameter support_tree_branch_diameter_angle
        support_tree_branch_diameter_double_wall support_tree_branch_distance support_tree_tip_diameter support_tree_top_rate
        wall_transition_angle xy_size_compensation
    }
    int {
        brim_type interlocking_beam_layer_count interlocking_boundary_avoidance interlocking_depth perimeter_generator raft_layers
        seam_position slicing_mode support_material_bottom_interface_layers support_material_enforce_layers support_material_extruder
        support_material_interface_extruder support_material_interface_layers support_material_interface_pattern
        support_material_pattern support_material_style support_material_threshold wall_distribution_count
    }
    yes {
        dont_support_bridges interface_shells interlocking_beam support_material support_material_auto
        support_material_buildplate_only support_material_interface_contact_loops support_material_synchronize_layers
        support_material_with_sheath thick_bridges wipe_into_objects
    }
    share {
        extrusion_width first_layer_speed_over_raft min_bead_width min_feature_size support_material_extrusion_width
        support_material_interface_speed support_material_xy_spacing wall_transition_filter_deviation wall_transition_length
    }
}
settings! {
    /// Of a region
    OfRegion:
    num {
        bottom_solid_min_thickness bridge_angle bridge_flow_ratio bridge_speed fill_angle fill_density fuzzy_skin_point_dist
        fuzzy_skin_thickness gap_fill_speed infill_speed ironing_flowrate ironing_spacing ironing_speed perimeter_speed
        scarf_seam_length scarf_seam_max_segment_length solid_infill_below_area top_solid_min_thickness
    }
    int {
        bottom_fill_pattern bottom_solid_layers ensure_vertical_shell_thickness fill_pattern fuzzy_skin infill_every_layers
        infill_extruder ironing_type perimeter_extruder perimeters scarf_seam_placement solid_infill_every_layers
        solid_infill_extruder top_fill_pattern top_one_perimeter_type top_solid_layers
    }
    yes {
        automatic_infill_combination enable_dynamic_overhang_speeds external_perimeters_first extra_perimeters
        extra_perimeters_on_overhangs gap_fill_enabled ironing only_one_perimeter_first_layer overhangs scarf_seam_entire_loop
        scarf_seam_on_inner_perimeters scarf_seam_only_on_smooth thin_walls wipe_into_infill
    }
    share {
        automatic_infill_combination_max_layer_height external_perimeter_extrusion_width external_perimeter_speed infill_anchor
        infill_anchor_max infill_extrusion_width infill_overlap over_bridge_speed overhang_speed_0 overhang_speed_1
        overhang_speed_2 overhang_speed_3 perimeter_extrusion_width scarf_seam_start_height small_perimeter_speed
        solid_infill_extrusion_width solid_infill_speed top_infill_extrusion_width top_solid_infill_speed
    }
}
settings! {
    /// Of the wipe tower, the bed and the file
    OfTower:
    num {
        cooling_tube_length cooling_tube_retraction extra_loading_move multimaterial_purging parking_pos_retraction
        wipe_tower_bridging wipe_tower_brim_width wipe_tower_cone_angle wipe_tower_extra_flow wipe_tower_extra_spacing
        wipe_tower_width
    }
    int { toolchange_ordering wipe_tower_extruder }
    yes { binary_gcode high_current_on_filament_swap wiping_volumes_use_custom_matrix }
    texts { filament_ramming_parameters }
    points { bed_shape }
    nums {
        filament_cooling_final_speed filament_cooling_initial_speed filament_loading_speed filament_loading_speed_start
        filament_minimal_purge_on_wipe_tower filament_multitool_ramming_flow filament_multitool_ramming_volume
        filament_purge_multiplier filament_stamping_distance filament_stamping_loading_speed filament_toolchange_delay
        filament_unloading_speed filament_unloading_speed_start wiping_volumes_matrix
    }
    ints { filament_cooling_moves }
}
impl OfObject {
    pub fn has_support(&self) -> bool {
        self.support_material || self.support_material_enforce_layers > 0
    }
}
impl OfRegion {
    pub fn fills_gaps(&self) -> bool {
        self.gap_fill_enabled && self.gap_fill_speed > 0.0
    }
    pub fn external_speed(&self) -> f64 {
        self.external_perimeter_speed.of(self.perimeter_speed)
    }
    pub fn small_speed(&self) -> f64 {
        self.small_perimeter_speed.of(self.perimeter_speed)
    }
    pub fn solid_speed(&self) -> f64 {
        self.solid_infill_speed.of(self.infill_speed)
    }
    pub fn top_speed(&self) -> f64 {
        self.top_solid_infill_speed.of(self.solid_speed())
    }
}
/// `GCodeFlavor`
pub mod flavor {
    pub const SPRINTER: i32 = 0;
    pub const REPRAP: i32 = 1;
    pub const REPETIER: i32 = 2;
    pub const TEACUP: i32 = 3;
    pub const MAKERWARE: i32 = 4;
    pub const MARLIN_OLD: i32 = 5;
    pub const MARLIN: i32 = 6;
    pub const KLIPPER: i32 = 7;
    pub const SAILFISH: i32 = 8;
    pub const MACH3: i32 = 9;
    pub const MACHINEKIT: i32 = 10;
    pub const SMOOTHIE: i32 = 11;
    pub const NO_EXTRUSION: i32 = 12;
}
impl Fixed {
    pub fn is(&self, flavors: &[i32]) -> bool {
        flavors.contains(&self.gcode_flavor)
    }
    /// `MachineLimitsUsage::EmitToGCode`
    pub fn emits_limits(&self) -> bool {
        self.machine_limits_usage == 0 && self.is(&[flavor::MARLIN_OLD, flavor::MARLIN, flavor::REPRAP])
    }
    /// `dsEnabled`
    pub fn endless_skirt(&self) -> bool {
        self.draft_shield == 2 && self.skirts > 0
    }
    pub fn has_skirt(&self) -> bool {
        self.skirt_height > 0 && self.skirts > 0 || self.endless_skirt()
    }
}
