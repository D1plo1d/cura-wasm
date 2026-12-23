//! How each kind of line is printed on a layer: CuraEngine's `GCodePathConfig`, `MeshPathConfigs` and
//! `PathConfigStorage`.

use crate::cfg::Cfg;
use crate::geo::C;

/// `PrintFeatureType`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Feature {
    OuterWall = 1,
    InnerWall = 2,
    Skin = 3,
    Support = 4,
    Skirt = 5,
    Infill = 6,
    Travel = 8,
    Retracted = 9,
    SupportInterface = 10,
    /// Travel while filament is pulled back or pushed forth
    Retracting = 12,
    Priming = 13,
    /// The same without going anywhere
    Still = 14,
}

impl Feature {
    pub fn name(self) -> &'static str {
        match self {
            Feature::OuterWall => "WALL-OUTER",
            Feature::InnerWall => "WALL-INNER",
            Feature::Skin => "SKIN",
            Feature::Infill => "FILL",
            Feature::Support => "SUPPORT",
            Feature::SupportInterface => "SUPPORT-INTERFACE",
            Feature::Skirt => "SKIRT",
            _ => "TRAVEL",
        }
    }
}

/// `GCodePathConfig`
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Config {
    /// Above the height of the layer
    pub z: C,
    pub feature: Feature,
    pub width: C,
    pub thickness: C,
    pub flow: f64,
    pub speed: f64,
    pub accel: f64,
    pub jerk: f64,
    pub bridge: bool,
    /// In percent, or below zero for the layer's own
    pub fan: f64,
    /// Cubic millimetres of plastic per millimetre
    pub volume: f64,
    /// Degrees more than the rest of the layer
    pub heat: f64,
}

impl Config {
    fn new(feature: Feature, width: C, thickness: C, flow: f64, [speed, accel, jerk]: [f64; 3]) -> Config {
        let volume = width as f64 / 1000.0 * (thickness as f64 / 1000.0) * flow;
        Config {
            z: 0,
            feature,
            width,
            thickness,
            flow,
            speed,
            accel,
            jerk,
            bridge: false,
            fan: -1.0,
            volume,
            heat: 0.0,
        }
    }
    pub fn travels(&self) -> bool {
        self.width == 0
    }
    /// `smoothSpeed`: from the first layer's speed up to the normal one
    fn smooth(&mut self, first: [f64; 3], layer: C, layers: C) {
        let (i, n) = (layer as f64, layers as f64);
        for (v, first) in [&mut self.speed, &mut self.accel, &mut self.jerk].into_iter().zip(first) {
            let first = v.min(first);
            *v = (*v * i) / n + (first * (n - i) / n);
        }
    }
    /// For lines that print the infill of several layers at once
    pub fn times(&self, layers: usize) -> Config {
        let flow = self.flow * layers as f64;
        Config { flow, volume: self.width as f64 / 1000.0 * (self.thickness as f64 / 1000.0) * flow, ..*self }
    }
    fn moved(&self, z: C) -> Config {
        Config { z, ..*self }
    }
}

#[derive(Clone, Debug)]
pub struct Configs {
    pub travel: Config,
    pub skirt: Config,
    /// Base, middle and top
    pub raft: [Config; 3],
    pub support: Config,
    pub support_fractional: Config,
    pub support_roof: Config,
    pub support_roof_fractional: Config,
    pub support_bottom: Config,
    /// The outer and the inner walls
    pub walls: [Config; 2],
    pub walls_roofing: [Config; 2],
    pub walls_flooring: [Config; 2],
    pub walls_bridge: [Config; 2],
    pub skin: Config,
    pub bridge_skin: [Config; 3],
    pub roofing: Config,
    pub flooring: Config,
    pub ironing: Config,
    pub skin_support: Config,
    pub infill: Config,
}

impl Configs {
    /// `layer` is below zero for a raft.
    pub fn new(c: &Cfg, layer: C, thickness: C) -> Configs {
        use Feature::*;
        let first = layer == 0;
        let raft = c.adhesion_type == "raft";
        let factor = if layer <= 0 { c.initial_layer_line_width_factor } else { 1.0 };
        let on_bed = |w: C| (w as f64 * factor) as C;
        let on_bed_only = |w: C| if raft { w } else { on_bed(w) };
        // The first layer's flow is a factor on top.
        let flow = |f: f64, first_flow: f64| f * if first { first_flow } else { 1.0 };
        let all = c.material_flow_layer_0;
        let make = |feature, width, flow, how| Config::new(feature, width, thickness, flow, how);
        let (w0, wx) = (on_bed(c.wall_line_width_0), on_bed(c.wall_line_width_x));
        let walls = |[f0, fx]: [f64; 2], how_0: [f64; 3], how_x: [f64; 3]| {
            [
                make(OuterWall, w0, flow(f0, c.wall_0_material_flow_layer_0), how_0),
                make(InnerWall, wx, flow(fx, c.wall_x_material_flow_layer_0), how_x),
            ]
        };
        let fan = |f: f64| if c.cool_fan_enabled { f * 100.0 } else { -1.0 };
        let over_air = |k: Config, f: f64| Config { bridge: true, fan: fan(f), ..k };
        let skin = |f: f64, speed: f64| {
            let how = [speed, c.acceleration_topbottom, c.jerk_topbottom];
            make(Skin, on_bed(c.skin_line_width), f, how)
        };
        let raft_layer = |feature, width, height, flow, how| Config::new(feature, width, height, flow, how);
        let mut s = Configs {
            travel: Config::new(Travel, 0, 0, 0.0, [c.speed_travel, c.acceleration_travel, c.jerk_travel]),
            skirt: make(
                Skirt,
                on_bed_only(c.skirt_brim_line_width),
                flow(c.skirt_brim_material_flow, all),
                [c.skirt_brim_speed, c.acceleration_skirt_brim, c.jerk_skirt_brim],
            ),
            raft: [
                raft_layer(
                    SupportInterface,
                    c.raft_base_line_width,
                    c.raft_base_thickness,
                    c.raft_base_flow,
                    [c.raft_base_speed, c.raft_base_acceleration, c.raft_base_jerk],
                ),
                raft_layer(
                    Support,
                    c.raft_interface_line_width,
                    c.raft_interface_thickness,
                    c.raft_interface_flow,
                    [c.raft_interface_speed, c.raft_interface_acceleration, c.raft_interface_jerk],
                ),
                raft_layer(
                    SupportInterface,
                    c.raft_surface_line_width,
                    c.raft_surface_thickness,
                    c.raft_surface_flow,
                    [c.raft_surface_speed, c.raft_surface_acceleration, c.raft_surface_jerk],
                ),
            ],
            support: make(
                Support,
                on_bed_only(c.support_line_width),
                flow(c.support_material_flow, all),
                [c.speed_support_infill, c.acceleration_support_infill, c.jerk_support_infill],
            ),
            support_roof: make(
                SupportInterface,
                on_bed(c.support_roof_line_width),
                flow(c.support_roof_material_flow, all),
                [c.speed_support_roof, c.acceleration_support_roof, c.jerk_support_roof],
            ),
            support_bottom: make(
                SupportInterface,
                on_bed(c.support_bottom_line_width),
                flow(c.support_bottom_material_flow, all),
                [c.speed_support_bottom, c.acceleration_support_bottom, c.jerk_support_bottom],
            ),
            support_fractional: Config::new(Support, 0, 0, 0.0, [0.0; 3]),
            support_roof_fractional: Config::new(Support, 0, 0, 0.0, [0.0; 3]),
            walls: walls(
                [c.wall_0_material_flow, c.wall_x_material_flow],
                [c.speed_wall_0, c.acceleration_wall_0, c.jerk_wall_0],
                [c.speed_wall_x, c.acceleration_wall_x, c.jerk_wall_x],
            ),
            walls_roofing: walls(
                [c.wall_0_material_flow_roofing, c.wall_x_material_flow_roofing],
                [c.speed_wall_0_roofing, c.acceleration_wall_0_roofing, c.jerk_wall_0_roofing],
                [c.speed_wall_x_roofing, c.acceleration_wall_x_roofing, c.jerk_wall_x_roofing],
            ),
            walls_flooring: walls(
                [c.wall_0_material_flow_flooring, c.wall_x_material_flow_flooring],
                [c.speed_wall_0_flooring, c.acceleration_wall_0_flooring, c.jerk_wall_0_flooring],
                [c.speed_wall_x_flooring, c.acceleration_wall_x_flooring, c.jerk_wall_x_flooring],
            ),
            walls_bridge: {
                let (f, v) = (c.bridge_wall_material_flow, c.bridge_wall_speed);
                [
                    make(OuterWall, w0, f, [v, c.acceleration_wall_0, c.jerk_wall_0]),
                    make(InnerWall, wx, f, [v, c.acceleration_wall_x, c.jerk_wall_x]),
                ]
                .map(|k| over_air(k, c.bridge_fan_speed))
            },
            skin: skin(flow(c.skin_material_flow, c.skin_material_flow_layer_0), c.speed_topbottom),
            bridge_skin: [
                over_air(skin(c.bridge_skin_material_flow, c.bridge_skin_speed), c.bridge_fan_speed),
                over_air(skin(c.bridge_skin_material_flow_2, c.bridge_skin_speed_2), c.bridge_fan_speed_2),
                over_air(skin(c.bridge_skin_material_flow_3, c.bridge_skin_speed_3), c.bridge_fan_speed_3),
            ],
            roofing: Config {
                heat: c.material_delta_temperature_roofing,
                ..make(
                    Skin,
                    c.roofing_line_width,
                    flow(c.roofing_material_flow, all),
                    [c.speed_roofing, c.acceleration_roofing, c.jerk_roofing],
                )
            },
            flooring: make(
                Skin,
                c.flooring_line_width,
                flow(c.flooring_material_flow, all),
                [c.speed_flooring, c.acceleration_flooring, c.jerk_flooring],
            ),
            ironing: make(
                Skin,
                c.ironing_line_spacing,
                c.ironing_flow,
                [c.speed_ironing, c.acceleration_ironing, c.jerk_ironing],
            ),
            skin_support: make(
                Infill,
                c.infill_line_width,
                c.skin_support_material_flow,
                [c.skin_support_speed, c.acceleration_infill, c.jerk_infill],
            ),
            infill: make(
                Infill,
                on_bed(c.infill_line_width),
                flow(c.infill_material_flow, all),
                [c.speed_infill, c.acceleration_infill, c.jerk_infill],
            ),
        };
        if (0..c.speed_slowdown_layers).contains(&layer) {
            let n = c.speed_slowdown_layers;
            let slow = [c.speed_print_layer_0, c.acceleration_print_layer_0, c.jerk_print_layer_0];
            let [w0, wx] = &mut s.walls;
            let slowed = [&mut s.support, &mut s.support_roof, &mut s.support_bottom, w0, wx, &mut s.skin];
            slowed
                .into_iter()
                .chain([&mut s.ironing, &mut s.infill, &mut s.roofing])
                .for_each(|k| k.smooth(slow, layer, n));
            s.travel.smooth([c.speed_travel_layer_0, c.acceleration_travel_layer_0, c.jerk_travel_layer_0], layer, n);
        }
        let left_over = -(c.support_top_distance % c.layer_height);
        s.support_fractional = s.support.moved(left_over);
        s.support_roof_fractional = s.support_roof.moved(left_over);
        s
    }
}
