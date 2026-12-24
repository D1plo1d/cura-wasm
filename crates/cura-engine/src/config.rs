//! How each kind of line is printed on a layer: CuraEngine's `GCodePathConfig`, `MeshPathConfigs` and
//! `PathConfigStorage`.

use crate::cfg::{Cfg, Cfgs};
use crate::geo::C;

/// `PrintFeatureType`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Feature {
    OuterWall = 1,
    InnerWall = 2,
    Skin = 3,
    Support = 7,
    Skirt = 5,
    Infill = 6,
    Travel = 8,
    Retracted = 9,
    SupportInterface = 10,
    PrimeTower = 11,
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
            Feature::PrimeTower => "PRIME-TOWER",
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

/// `MeshPathConfigs`
#[derive(Clone, Debug)]
pub struct ModelConfigs {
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

/// `PathConfigStorage`
#[derive(Clone, Debug)]
pub struct Configs {
    /// By nozzle
    pub travel: Vec<Config>,
    pub skirt: Vec<Config>,
    pub tower: Vec<Config>,
    /// Base, middle and top
    pub raft: [Config; 3],
    pub support: Config,
    pub support_fractional: Config,
    pub support_roof: Config,
    pub support_roof_fractional: Config,
    pub support_bottom: Config,
    pub models: Vec<ModelConfigs>,
}

/// How the first layers differ. `layer` is below zero for a raft.
struct Start<'a> {
    all: &'a Cfgs,
    layer: C,
    thickness: C,
}

use Feature::*;

impl Start<'_> {
    fn make(&self, feature: Feature, width: C, flow: f64, how: [f64; 3]) -> Config {
        Config::new(feature, width, self.thickness, flow, how)
    }
    /// A width as it is for a nozzle on this layer
    fn on_bed(&self, w: C, nozzle: usize) -> C {
        let factor = if self.layer <= 0 { self.all.nozzles[nozzle].initial_layer_line_width_factor } else { 1.0 };
        (w as f64 * factor) as C
    }
    fn on_bed_only(&self, w: C, nozzle: usize) -> C {
        if self.all.all.adhesion_type == "raft" {
            w
        } else {
            self.on_bed(w, nozzle)
        }
    }
    /// The first layer's flow is a factor on top.
    fn flow(&self, f: f64, first: f64) -> f64 {
        f * if self.layer == 0 { first } else { 1.0 }
    }
    fn slow(&self, k: &mut Config, c: &Cfg) {
        let first = [c.speed_print_layer_0, c.acceleration_print_layer_0, c.jerk_print_layer_0];
        k.smooth(first, self.layer, self.all.all.speed_slowdown_layers);
    }

    fn model(&self, c: &Cfg) -> ModelConfigs {
        let all = c.material_flow_layer_0;
        let (w0, wx) = (self.on_bed(c.wall_line_width_0, c.by.wall_0), self.on_bed(c.wall_line_width_x, c.by.wall_x));
        let walls = |[f0, fx]: [f64; 2], how_0: [f64; 3], how_x: [f64; 3]| {
            [
                self.make(OuterWall, w0, self.flow(f0, c.wall_0_material_flow_layer_0), how_0),
                self.make(InnerWall, wx, self.flow(fx, c.wall_x_material_flow_layer_0), how_x),
            ]
        };
        let fan = |f: f64| if c.cool_fan_enabled { f * 100.0 } else { -1.0 };
        let over_air = |k: Config, f: f64| Config { bridge: true, fan: fan(f), ..k };
        let skin = |f: f64, speed: f64| {
            let how = [speed, c.acceleration_topbottom, c.jerk_topbottom];
            self.make(Skin, self.on_bed(c.skin_line_width, c.by.skin), f, how)
        };
        ModelConfigs {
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
                    self.make(OuterWall, w0, f, [v, c.acceleration_wall_0, c.jerk_wall_0]),
                    self.make(InnerWall, wx, f, [v, c.acceleration_wall_x, c.jerk_wall_x]),
                ]
                .map(|k| over_air(k, c.bridge_fan_speed))
            },
            skin: skin(self.flow(c.skin_material_flow, c.skin_material_flow_layer_0), c.speed_topbottom),
            bridge_skin: [
                over_air(skin(c.bridge_skin_material_flow, c.bridge_skin_speed), c.bridge_fan_speed),
                over_air(skin(c.bridge_skin_material_flow_2, c.bridge_skin_speed_2), c.bridge_fan_speed_2),
                over_air(skin(c.bridge_skin_material_flow_3, c.bridge_skin_speed_3), c.bridge_fan_speed_3),
            ],
            roofing: Config {
                heat: c.material_delta_temperature_roofing,
                ..self.make(
                    Skin,
                    c.roofing_line_width,
                    self.flow(c.roofing_material_flow, all),
                    [c.speed_roofing, c.acceleration_roofing, c.jerk_roofing],
                )
            },
            flooring: self.make(
                Skin,
                c.flooring_line_width,
                self.flow(c.flooring_material_flow, all),
                [c.speed_flooring, c.acceleration_flooring, c.jerk_flooring],
            ),
            ironing: self.make(
                Skin,
                c.ironing_line_spacing,
                c.ironing_flow,
                [c.speed_ironing, c.acceleration_ironing, c.jerk_ironing],
            ),
            skin_support: self.make(
                Infill,
                c.infill_line_width,
                c.skin_support_material_flow,
                [c.skin_support_speed, c.acceleration_infill, c.jerk_infill],
            ),
            infill: self.make(
                Infill,
                self.on_bed(c.infill_line_width, c.by.infill),
                self.flow(c.infill_material_flow, all),
                [c.speed_infill, c.acceleration_infill, c.jerk_infill],
            ),
        }
    }
}

impl Configs {
    /// `layer` is below zero for a raft.
    pub fn new(cs: &Cfgs, layer: C, thickness: C) -> Configs {
        let s = Start { all: cs, layer, thickness };
        let by = &cs.all.by;
        let of = |n: usize| &cs.nozzles[n];
        let raft_layer = |feature, width, height, flow, how| Config::new(feature, width, height, flow, how);
        let each = |f: &dyn Fn(usize, &Cfg) -> Config| -> Vec<Config> {
            cs.nozzles.iter().enumerate().map(|(n, c)| f(n, c)).collect()
        };
        // Where the original asks the wrong nozzle, so does this.
        let (base, middle, top) = (of(by.raft_base), of(by.raft_middle), of(by.raft_top));
        let (infill, roof, bottom) = (of(by.support_infill), of(by.support_roof), of(by.support_bottom));
        let mut out = Configs {
            travel: each(&|_, c| {
                Config::new(Travel, 0, 0, 0.0, [c.speed_travel, c.acceleration_travel, c.jerk_travel])
            }),
            skirt: each(&|n, c| {
                s.make(
                    Skirt,
                    s.on_bed_only(c.skirt_brim_line_width, n),
                    s.flow(c.skirt_brim_material_flow, c.material_flow_layer_0),
                    [c.skirt_brim_speed, c.acceleration_skirt_brim, c.jerk_skirt_brim],
                )
            }),
            tower: each(&|n, c| {
                s.make(
                    PrimeTower,
                    s.on_bed_only(c.prime_tower_line_width, n),
                    s.flow(c.prime_tower_flow, c.material_flow_layer_0),
                    [c.speed_prime_tower, c.acceleration_prime_tower, c.jerk_prime_tower],
                )
            }),
            raft: [
                raft_layer(
                    SupportInterface,
                    base.raft_base_line_width,
                    base.raft_base_thickness,
                    base.raft_base_flow,
                    [base.raft_base_speed, base.raft_base_acceleration, base.raft_base_jerk],
                ),
                raft_layer(
                    Support,
                    middle.raft_interface_line_width,
                    middle.raft_interface_thickness,
                    base.raft_interface_flow,
                    [middle.raft_interface_speed, middle.raft_interface_acceleration, middle.raft_interface_jerk],
                ),
                raft_layer(
                    SupportInterface,
                    top.raft_surface_line_width,
                    top.raft_surface_thickness,
                    base.raft_surface_flow,
                    [top.raft_surface_speed, top.raft_surface_acceleration, top.raft_surface_jerk],
                ),
            ],
            support: s.make(
                Support,
                s.on_bed_only(infill.support_line_width, by.support_infill),
                s.flow(infill.support_material_flow, infill.material_flow_layer_0),
                [infill.speed_support_infill, infill.acceleration_support_infill, infill.jerk_support_infill],
            ),
            support_roof: s.make(
                SupportInterface,
                s.on_bed(roof.support_roof_line_width, by.support_roof),
                s.flow(roof.support_roof_material_flow, roof.material_flow_layer_0),
                [roof.speed_support_roof, roof.acceleration_support_roof, roof.jerk_support_roof],
            ),
            support_bottom: s.make(
                SupportInterface,
                s.on_bed(bottom.support_bottom_line_width, by.support_bottom),
                s.flow(roof.support_bottom_material_flow, roof.material_flow_layer_0),
                [bottom.speed_support_bottom, bottom.acceleration_support_bottom, bottom.jerk_support_bottom],
            ),
            support_fractional: Config::new(Support, 0, 0, 0.0, [0.0; 3]),
            support_roof_fractional: Config::new(Support, 0, 0, 0.0, [0.0; 3]),
            models: cs.models.iter().map(|c| s.model(c)).collect(),
        };
        if (0..cs.all.speed_slowdown_layers).contains(&layer) {
            let n = cs.all.speed_slowdown_layers;
            s.slow(&mut out.support, of(if layer == 0 { by.support_0 } else { by.support_infill }));
            s.slow(&mut out.support_roof, roof);
            s.slow(&mut out.support_bottom, bottom);
            for ((travel, tower), c) in out.travel.iter_mut().zip(&mut out.tower).zip(&cs.nozzles) {
                let first = [c.speed_travel_layer_0, c.acceleration_travel_layer_0, c.jerk_travel_layer_0];
                travel.smooth(first, layer, n);
                s.slow(tower, c);
            }
            for (k, c) in out.models.iter_mut().zip(&cs.models) {
                let [w0, wx] = &mut k.walls;
                for k in [w0, wx, &mut k.skin, &mut k.ironing, &mut k.infill, &mut k.roofing] {
                    s.slow(k, c);
                }
            }
        }
        let left_over = -(cs.all.support_top_distance % cs.all.layer_height);
        out.support_fractional = out.support.moved(left_over);
        out.support_roof_fractional = out.support_roof.moved(left_over);
        out
    }
}
