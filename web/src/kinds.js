// What the page has to know of each slicer: where its printers are, and which settings its few large buttons change.

const on = (v) => v === true || /^(true|1)$/i.test(v), n = (v) => Number.parseFloat(v) || 0;

export const KINDS = {
    cura: {
        name: "Cura",
        about: "UltiMaker Cura's slicer, ported to Rust. It also prints on conveyor belts.",
        data: "data/",
        usual: "creality_ender3",
        nozzles: "machine_extruder_count",
        infill: { get: (v) => v("infill_sparse_density"), set: (x) => ({ infill_sparse_density: x }) },
        support: { get: (v) => on(v("support_enable")), set: (x) => ({ support_enable: x }) },
        hold: {
            get: (v) => v("adhesion_type"),
            set: (x) => ({ adhesion_type: x }),
            ways: (v) => (on(v("machine_belt")) ? ["none", "brim"] : ["none", "skirt", "brim", "raft"]),
        },
        /** From how flat on a surface needs support, in degrees from the vertical */
        steep: (v) => v("support_angle") ?? 50,
        room: ["machine_width", "machine_depth", "machine_height", "machine_belt", "machine_belt_angle", "machine_shape", "machine_head_with_fans_polygon",
            "adhesion_type", "brim_width", "raft_margin", "skirt_gap", "skirt_line_count", "skirt_brim_line_width", "support_enable"],
        /** The bed, how far the head reaches from the nozzle, and how far a model's skirt or the like goes */
        bed: (v) => ({ size: ["machine_width", "machine_depth", "machine_height"].map((k) => n(v(k))), belt: on(v("machine_belt")) && n(v("machine_belt_angle")), round: v("machine_shape") === "elliptic" }),
        head(v) {
            try {
                const p = v("machine_head_with_fans_polygon");
                return Math.max(...(typeof p === "string" ? JSON.parse(p) : p).flat().map(Math.abs));
            } catch { return 0; /* Not known */ }
        },
        edge: (v) => ({ brim: n(v("brim_width")), raft: n(v("raft_margin")), skirt: n(v("skirt_gap")) + n(v("skirt_line_count")) * n(v("skirt_brim_line_width")) })[v("adhesion_type")] || 0,
    },
    prusa: {
        name: "PrusaSlicer",
        about: "PrusaSlicer 2.9.8's own engine, compiled for the browser. Its G-code is that of the original.",
        data: "prusa/",
        usual: "prusa_research_mk4s",
        infill: { get: (v) => n(v("fill_density")), set: (x) => ({ fill_density: `${x}%` }) },
        // With only the second one off there are supports where a part or paint asks for them.
        support: { get: (v) => on(v("support_material")) && on(v("support_material_auto")), set: (x) => (x ? { support_material: true, support_material_auto: true } : { support_material_auto: false }) },
        hold: {
            get: (v) => (n(v("raft_layers")) ? "raft" : n(v("brim_width")) && v("brim_type") !== "no_brim" ? "brim" : n(v("skirts")) ? "skirt" : "none"),
            set(x, v) {
                const all = {
                    raft_layers: x === "raft" ? n(v("raft_layers")) || 3 : 0,
                    brim_width: x === "brim" ? n(v("brim_width")) || 5 : 0,
                    skirts: x === "skirt" ? n(v("skirts")) || 1 : 0,
                };
                const changed = Object.entries(all).filter(([k, a]) => a !== n(v(k)));
                return { ...Object.fromEntries(changed), ...(x === "brim" && v("brim_type") === "no_brim" && { brim_type: "outer_only" }) };
            },
            ways: () => ["none", "skirt", "brim", "raft"],
        },
        steep: (v) => (n(v("support_material_threshold")) ? 90 - n(v("support_material_threshold")) : 50),
        room: ["bed_shape", "max_print_height", "extruder_clearance_radius", "raft_layers", "brim_width", "brim_type", "skirts", "skirt_distance", "support_material"],
        bed(v) {
            const p = String(v("bed_shape")).split(",").map((c) => c.split("x").map(Number)), size = [0, 1].map((k) => Math.max(...p.map((c) => c[k])) - Math.min(...p.map((c) => c[k])));
            return { size: [...size, n(v("max_print_height"))], belt: 0, round: p.length > 8 };
        },
        head: (v) => n(v("extruder_clearance_radius")),
        edge: (v) => Math.max(n(v("raft_layers")) ? 3 : 0, v("brim_type") === "no_brim" ? 0 : n(v("brim_width")), n(v("skirts")) ? n(v("skirt_distance")) + n(v("skirts")) * 0.6 : 0),
    },
};
export const HOLD = { none: "None", skirt: "Skirt", brim: "Brim", raft: "Raft" };
