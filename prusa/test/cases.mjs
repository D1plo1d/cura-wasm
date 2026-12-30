// What is sliced to compare G-code: some prints for each thing that PrusaSlicer can do, and any number of random ones.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { samplePart, toStl } from "../../web/src/sample.js";

/** Random numbers that are the same each time */
export function dice(seed) {
    let s = seed * 2654435761 >>> 0 || 1;
    const next = () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s / 2 ** 32; };
    for (let i = 0; i < 8; i++) next();
    return { next, of: (list) => list[Math.floor(next() * list.length)], in: (a, b, digits = 2) => (a + (b - a) * next()).toFixed(digits), odds: (p) => next() < p };
}
const quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
const stl = (corners, faces) => toStl(new Float32Array(faces.flatMap((f) => f.slice(2).flatMap((_, k) => [f[0], f[k + 1], f[k + 2]])).flatMap((i) => corners[i])));
const block = (w, d, h) => stl([0, 1, 2, 3, 4, 5, 6, 7].map((i) => [i & 1 ? w / 2 : -w / 2, i & 2 ? d / 2 : -d / 2, i & 4 ? h : 0]), quads);
/** A round body: a ring of corners for each [radius, height] */
function round(rings, n = 48, wave = 0) {
    const corners = rings.flatMap(([r, z]) => Array.from({ length: n }, (_, i) => { const a = i / n * 2 * Math.PI, k = r * (1 + wave * Math.sin(7 * a)); return [k * Math.cos(a), k * Math.sin(a), z]; }));
    const faces = [], last = (rings.length - 1) * n;
    for (let r = 0; r + 1 < rings.length; r++) for (let i = 0; i < n; i++) { const j = (i + 1) % n; faces.push([r * n + i, r * n + j, r * n + n + j, r * n + n + i]); }
    faces.push(Array.from({ length: n }, (_, i) => n - 1 - i), Array.from({ length: n }, (_, i) => last + i));
    return stl(corners, faces);
}
/** Writes the models, and says which there are and how large each is. */
export function models(folder) {
    mkdirSync(folder, { recursive: true });
    const all = {
        part: [toStl(samplePart()), 0.4], block: [block(24, 16, 12), 1], bar: [block(8, 8, 30), 1], pin: [round([[4, 0], [4, 12]], 24), 1],
        vase: [round([[12, 0], [16, 8], [10, 18], [14, 26]], 60, 0.06), 1], shroom: [round([[4, 0], [3.5, 10], [15, 13], [15, 17], [5, 21]], 40), 1],
        cone: [round([[14, 0], [1.2, 18]], 36), 1],
    };
    for (const [name, [data]] of Object.entries(all)) writeFileSync(join(folder, `${name}.stl`), Buffer.from(data));
    return Object.fromEntries(Object.entries(all).map(([name, [, size]]) => [name, { file: join(folder, `${name}.stl`), size }]));
}

/** `[model, x, y, more]`, with `more`: size, turn in degrees, z, nozzle, own, role */
const at = (x = 0, y = 0, z = 0, size = 1, turn = 0) => {
    const c = Math.cos(turn * Math.PI / 180) * size, s = Math.sin(turn * Math.PI / 180) * size;
    return [c, -s, 0, s, c, 0, 0, 0, size, x, y, z];
};
/** The page's calls for a print: `{ printer, choose, changes, nozzles, own, objects }` */
export function calls(data, all, one) {
    const names = [...new Set(one.objects.map(([m]) => m))], printer = (id) => join(data, "printers", `${id}.json`), out = [["printer", { file: printer(one.printer) }]];
    if (one.nozzles) out.push(["nozzles", one.nozzles]);
    if (one.choose) out.push(["choose", one.choose]);
    if (one.others) out.push(["others", one.others.map((o) => ({ ...o, file: printer(o.printer), printer: undefined }))]);
    out.push(["changes", one.changes || {}]);
    (one.own || []).forEach((changes, nozzle) => out.push(["nozzleChanges", { nozzle, changes }]));
    for (const n of names) out.push(["add", { name: `${n}.stl`, file: all[n].file }]);
    let id = names.length;
    const objects = one.objects.map(([m, x, y, o = {}]) => {
        let model = names.indexOf(m) + 1;
        if (o.paint) {
            out.push(["paintable", model], ["paint", { id: ++id, with: o.paint }]);
            model = id;
        }
        return { model, name: m, place: at(x, y, o.z || 0, (o.size || 1) * all[m].size, o.turn || 0), nozzle: o.nozzle || 0, own: o.own || {}, role: o.role };
    });
    out.push(["slice", { objects, each: !!one.each }]);
    return out;
}

const E = "creality_ender3", MK4 = "prusa_research_mk4", MMU = "prusa_research_mk4smmu3", XL = "prusa_research_xl5";
const part = [["part", 0, 0]], more = [["part", -14, 0], ["shroom", 18, 4, { turn: 20 }]], tall = [["shroom", 0, 0], ["cone", 30, 0]];
const fills = ["rectilinear", "alignedrectilinear", "grid", "triangles", "stars", "cubic", "line", "concentric", "honeycomb", "3dhoneycomb", "gyroid", "hilbertcurve",
    "archimedeanchords", "octagramspiral", "adaptivecubic", "supportcubic", "lightning", "zigzag"];
export const cases = [
    ["As it comes", { printer: E, objects: part }],
    ["Prusa MK4 as it comes", { printer: MK4, objects: more }],
    ["Classic perimeters", { printer: E, changes: { perimeter_generator: "classic", gap_fill_enabled: "1", extra_perimeters_on_overhangs: "1" }, objects: more }],
    ["Supports, grid", { printer: E, changes: { support_material: "1", support_material_style: "grid" }, objects: tall }],
    ["Supports, snug", { printer: E, changes: { support_material: "1", support_material_style: "snug", support_material_interface_layers: "3" }, objects: tall }],
    ["Supports, organic", { printer: E, changes: { support_material: "1", support_material_style: "organic" }, objects: tall }],
    ["Supports from the bed only, no gap", { printer: MK4, changes: { support_material: "1", support_material_buildplate_only: "1", support_material_contact_distance: "0" }, objects: [["shroom", 0, 0], ["bar", 0, 26]] }],
    ["Raft", { printer: E, changes: { raft_layers: "3" }, objects: more }],
    ["Vase", { printer: E, changes: { spiral_vase: "1", perimeters: "1", fill_density: "0%", top_solid_layers: "0", support_material: "0" }, objects: [["vase", 0, 0]] }],
    ["Ironing", { printer: E, changes: { ironing: "1", ironing_type: "topmost" }, objects: more }],
    ["Fuzzy skin", { printer: E, changes: { fuzzy_skin: "external" }, objects: part }],
    ["Brim and draft shield", { printer: E, changes: { brim_width: "5", brim_type: "outer_and_inner", draft_shield: "enabled", skirts: "2" }, objects: more }],
    ["One after the other", { printer: E, changes: { complete_objects: "1", extruder_clearance_radius: "20" }, objects: [["pin", -40, 0], ["block", 40, 0], ["cone", 0, 50]] }],
    ["Around walls, and arcs", { printer: MK4, changes: { avoid_crossing_perimeters: "1", arc_fitting: "emit_center", gcode_label_objects: "octoprint" }, objects: more }],
    ["Infill first, each other layer", { printer: E, changes: { infill_first: "1", infill_every_layers: "2", fill_density: "30%", external_perimeters_first: "1" }, objects: more }],
    ["Random seams", { printer: E, changes: { seam_position: "random" }, objects: more }],
    ["Seams at the back, slanted", { printer: E, changes: { seam_position: "rear", scarf_seam_placement: "everywhere" }, objects: more }],
    ["Thick lines, thin layers", { printer: E, changes: { layer_height: "0.08", first_layer_height: "0.3", extrusion_width: "0.6", perimeter_extrusion_width: "0.45" }, objects: [["cone", 0, 0]] }],
    ["Volumetric E, other flavour", { printer: E, changes: { use_volumetric_e: "1", use_relative_e_distances: "0", gcode_flavor: "smoothie", before_layer_gcode: "" }, objects: part }],
    ["Firmware retraction, Klipper", { printer: E, changes: { use_firmware_retraction: "1", wipe: "0", gcode_flavor: "klipper", machine_limits_usage: "time_estimate_only", gcode_comments: "1" }, objects: part }],
    ["A block that changes its inside", { printer: E, objects: [["part", 0, 0], ["bar", 4, 0, { role: "change", size: 0.6, z: 3, own: { fill_density: "80%", perimeters: "5", fill_pattern: "gyroid" } }]] }],
    ["A cut, a support blocker and one that asks for it", { printer: E, changes: { support_material: "1" }, objects: [["shroom", 0, 0], ["bar", 12, 0, { role: "block", z: 5 }], ["pin", 0, 0, { role: "cut", size: 0.5, z: 8 }], ["shroom", 40, 0], ["bar", 28, 0, { role: "support" }]] }],
    ["Models with settings of their own", { printer: MK4, objects: [["part", -20, 0, { own: { perimeters: "4", layer_height: "0.1" } }], ["block", 20, 0, { own: { fill_pattern: "honeycomb", brim_width: "4", support_material: "1" } }]] }],
    ["Several nozzles", { printer: XL, nozzles: 3, objects: [["block", -20, 0], ["shroom", 20, 0, { nozzle: 1 }], ["pin", -20, 0, { nozzle: 2, role: "change", z: 4 }]] }],
    ["MMU", { printer: MMU, nozzles: 3, objects: [["block", -20, 0], ["cone", 20, 0, { nozzle: 1 }], ["pin", 0, 30, { nozzle: 2 }]] }],
    ["Painted seams and supports", { printer: E, changes: { support_material: "1" }, objects: [["shroom", 0, 0, { paint: "sides" }]] }],
    ["Painted in two colours", { printer: XL, nozzles: 2, objects: [["part", 0, 0, { paint: "colours" }]] }],
    ["Spots of five colours", { printer: XL, nozzles: 5, changes: { mmu_segmented_region_max_width: "1", gap_fill_enabled: "1", perimeter_generator: "arachne", layer_height: "0.15", slicing_mode: "even_odd" },
        objects: [["cone", -20, 0, { paint: 48385, turn: 41, size: 1.13 }], ["vase", 20, 0, { paint: 731861, turn: 53, size: 0.79, z: -1.3 }]] }],
    ["Spots held together by beams", { printer: MMU, nozzles: 5, changes: { interlocking_beam: "1", perimeter_generator: "classic", top_one_perimeter_type: "top" }, objects: [["shroom", 0, 0, { paint: 1234 }], ["bar", 0, 0, { role: "change", size: 0.5, z: 3, own: { perimeters: "4" } }]] }],
    ["Shells layer by layer", { printer: E, changes: { ensure_vertical_shell_thickness: "disabled", top_solid_layers: "5", bottom_solid_layers: "4", solid_infill_every_layers: "7" }, objects: [...more, ["vase", 0, 34]] }],
    ["Shells layer by layer, hollow", { printer: E, changes: { ensure_vertical_shell_thickness: "disabled", fill_density: "0%", top_solid_min_thickness: "1.5" }, objects: tall }],
    ["Infill of several layers", { printer: E, changes: { automatic_infill_combination: "1", layer_height: "0.1", fill_density: "25%", ensure_vertical_shell_thickness: "partial" }, objects: more }],
    ["Shells of each nozzle apart", { printer: XL, nozzles: 2, changes: { interface_shells: "1" }, objects: [["block", 0, 0], ["shroom", 0, 0, { nozzle: 1, role: "change", z: -4 }]] }],
    ["Many small ones", { printer: E, objects: Array.from({ length: 9 }, (_, i) => ["pin", i % 3 * 14 - 14, Math.floor(i / 3) * 14 - 14, { size: 0.7 }]) }],
    ...fills.map((f) => [`Fill ${f}`, { printer: E, changes: { fill_pattern: f, fill_density: "17%" }, objects: [["shroom", 0, 0]] }]),
    ...["rectilinear", "monotonic", "monotoniclines", "alignedrectilinear", "concentric", "hilbertcurve", "archimedeanchords", "octagramspiral"]
        .map((f) => [`Top and bottom ${f}`, { printer: MK4, changes: { top_fill_pattern: f, bottom_fill_pattern: f }, objects: [["cone", 0, 0]] }]),
];

/** A print that nobody would think of */
export function random(seed, data) {
    const d = dice(seed), maybe = (p, o) => (d.odds(p) ? o() : {});
    const printers = JSON.parse(readFileSync(join(data, "printers.json"), "utf8")), printer = d.of(printers).id;
    const about = JSON.parse(readFileSync(join(data, "printers", `${printer}.json`), "utf8")), variants = about.variants.map((v) => v.name);
    const yes = (p) => (d.odds(p) ? "1" : "0");
    const some = {
        perimeters: () => d.of([1, 2, 3, 4, 6]), layer_height: () => d.of([0.08, 0.12, 0.15, 0.2, 0.25]), first_layer_height: () => d.of([0.2, 0.25]), top_solid_layers: () => d.of([0, 1, 4, 7]),
        bottom_solid_layers: () => d.of([0, 2, 5]), perimeter_generator: () => d.of(["classic", "arachne"]), fill_density: () => `${d.of([0, 5, 12, 25, 45, 80, 100])}%`, fill_pattern: () => d.of(fills),
        top_fill_pattern: () => d.of(["rectilinear", "monotonic", "monotoniclines", "concentric"]), bottom_fill_pattern: () => d.of(["rectilinear", "monotonic", "concentric"]), fill_angle: () => d.in(0, 90, 0),
        support_material: () => yes(0.8), support_material_auto: () => yes(0.8), support_material_style: () => d.of(["grid", "snug", "organic"]), support_material_threshold: () => d.of([0, 20, 45, 60]),
        support_material_with_sheath: () => yes(0.5), support_material_pattern: () => d.of(["rectilinear", "rectilinear-grid", "honeycomb"]), support_material_interface_layers: () => d.of([0, 1, 3]),
        support_material_contact_distance: () => d.of([0, 0.1, 0.25]), support_material_spacing: () => d.in(1, 4, 1), raft_layers: () => d.of([0, 0, 1, 4]), brim_width: () => d.of([0, 3, 8]),
        brim_type: () => d.of(["no_brim", "outer_only", "inner_only", "outer_and_inner"]), skirts: () => d.of([0, 1, 3]), skirt_distance: () => d.in(1, 8, 1), seam_position: () => d.of(["random", "nearest", "aligned", "rear"]),
        staggered_inner_seams: () => yes(0.5), external_perimeters_first: () => yes(0.5), extra_perimeters: () => yes(0.5), extra_perimeters_on_overhangs: () => yes(0.5), thin_walls: () => yes(0.5),
        thick_bridges: () => yes(0.5), overhangs: () => yes(0.7), avoid_crossing_perimeters: () => yes(0.6), avoid_crossing_curled_overhangs: () => yes(0.5), gap_fill_enabled: () => yes(0.5), infill_first: () => yes(0.5),
        infill_every_layers: () => d.of([1, 2, 3]), solid_infill_below_area: () => d.of([0, 20, 70]), infill_overlap: () => `${d.of([10, 25, 40])}%`, infill_anchor: () => d.of(["0", "2", "600%"]), ironing: () => yes(0.6),
        ironing_type: () => d.of(["top", "topmost", "solid"]), fuzzy_skin: () => d.of(["none", "external", "all"]), elefant_foot_compensation: () => d.of([0, 0.2]), xy_size_compensation: () => d.of([0, 0.1, -0.1]),
        extrusion_width: () => d.of([0, 0.45, 0.6]), external_perimeter_extrusion_width: () => d.of([0, 0.4, 0.5]), infill_extrusion_width: () => d.of([0, 0.5]), gcode_resolution: () => d.of([0.0125, 0.05]),
        resolution: () => d.of([0, 0.05]), arc_fitting: () => d.of(["disabled", "emit_center"]), slicing_mode: () => d.of(["regular", "even_odd", "close_holes"]), slice_closing_radius: () => d.of([0.049, 0.2]),
        enable_dynamic_overhang_speeds: () => yes(0.6), gcode_comments: () => yes(0.5), gcode_label_objects: () => d.of(["disabled", "octoprint", "firmware"]), dont_support_bridges: () => yes(0.5),
        only_one_perimeter_first_layer: () => yes(0.5), top_one_perimeter_type: () => d.of(["none", "top", "topmost"]), interface_shells: () => yes(0.5), ensure_vertical_shell_thickness: () => d.of(["disabled", "partial", "enabled"]),
        scarf_seam_placement: () => d.of(["nowhere", "contours", "everywhere"]), max_volumetric_speed: () => d.of([0, 6]), complete_objects: () => yes(0.2), automatic_infill_combination: () => yes(0.4),
        perimeter_speed: () => d.of([30, 60, 150]), small_perimeter_speed: () => d.of(["15", "50%"]), infill_acceleration: () => d.of([0, 900]), interlocking_beam: () => yes(0.3), support_tree_branch_diameter: () => d.of([1.5, 3]),
    };
    const changes = Object.fromEntries(Object.entries(some).filter(() => d.odds(0.22)).map(([k, f]) => [k, String(f())]));
    const names = ["part", "block", "bar", "pin", "vase", "shroom", "cone"], n = d.of([1, 1, 2, 3]);
    const objects = Array.from({ length: n }, (_, i) => [d.of(names), (i - (n - 1) / 2) * 36, 0, { turn: d.in(0, 90, 0), size: +d.in(0.7, 1.1), ...maybe(0.2, () => ({ own: { perimeters: String(d.of([1, 4])), fill_pattern: d.of(fills) } })) }]);
    if (d.odds(0.25)) objects.push(["bar", objects[0][1], 0, { role: d.of(["change", "support", "block", "cut"]), size: 0.5, z: 3, own: { fill_density: "60%" } }]);
    return [`Random ${seed}`, { printer, choose: { variant: d.of(variants) }, changes, objects }];
}
