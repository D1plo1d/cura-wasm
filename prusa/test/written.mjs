// Random prints with random settings of what G-code looks like. For a program built with -DCOMPARE=ON, which writes each file twice, with
// Rust and with the C++, and stops where they differ:
//   node prusa/test/written.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { calls, models, random } from "./cases.mjs";
const all = {
    gcode_flavor: ["marlin2", "marlin2", "marlin", "klipper", "reprapfirmware", "repetier", "smoothie", "teacup", "makerware", "sailfish", "mach3", "machinekit", "no-extrusion", "reprap"],
    gcode_label_objects: ["disabled", "octoprint", "firmware"],
    machine_limits_usage: ["emit_to_gcode", "time_estimate_only", "ignore"],
    gcode_comments: ["0", "1"],
    use_relative_e_distances: ["0", "1", "1"],
    use_volumetric_e: ["0", "0", "0", "1"],
    use_firmware_retraction: ["0", "0", "0", "1"],
    wipe: ["0", "1"],
    retract_before_wipe: ["0%", "70%", "100%"],
    retract_length: ["0", "0.8", "3"],
    retract_layer_change: ["0", "1"],
    retract_restart_extra: ["0", "0", "0.1"],
    deretract_speed: ["0", "25"],
    travel_speed_z: ["0", "12"],
    travel_ramping_lift: ["0", "1"],
    avoid_crossing_perimeters: ["0", "0", "1"],
    arc_fitting: ["disabled", "emit_center"],
    gcode_resolution: ["0.0125", "0", "0.1"],
    spiral_vase: ["0", "0", "0", "0", "0", "1"],
    complete_objects: ["0", "0", "0", "1"],
    infill_first: ["0", "0", "1"],
    prefer_clockwise_movements: ["0", "0", "1"],
    seam_position: ["nearest", "aligned", "random", "rear"],
    seam_gap_distance: ["15%", "0", "-0.1", "0.4"],
    scarf_seam_placement: ["nowhere", "contours", "everywhere"],
    scarf_seam_start_height: ["0%", "35%", "100%"],
    scarf_seam_entire_loop: ["0", "0", "1"],
    scarf_seam_on_inner_perimeters: ["0", "1"],
    enable_dynamic_overhang_speeds: ["0", "1"],
    enable_dynamic_fan_speeds: ["0", "1"],
    overhang_speed_0: ["15", "0", "30%"],
    perimeter_speed: ["45", "0"],
    external_perimeter_speed: ["50%", "25", "0"],
    small_perimeter_speed: ["15", "50%"],
    over_bridge_speed: ["0", "50%", "40"],
    first_layer_speed: ["20", "50%"],
    first_layer_infill_speed: ["0", "80%"],
    max_volumetric_speed: ["0", "0", "4"],
    max_volumetric_extrusion_rate_slope_positive: ["0", "0", "0", "2"],
    filament_max_volumetric_speed: ["0", "3"],
    default_acceleration: ["0", "1000"],
    perimeter_acceleration: ["0", "800"],
    travel_acceleration: ["0", "2500"],
    travel_short_distance_acceleration: ["0", "250"],
    skirts: ["0", "1", "3"],
    skirt_height: ["1", "3"],
    draft_shield: ["disabled", "disabled", "enabled"],
    brim_width: ["0", "4"],
    support_material: ["0", "0", "1"],
    raft_layers: ["0", "0", "0", "2"],
    ironing: ["0", "0", "1"],
    perimeters: ["1", "2", "4"],
    fill_density: ["0%", "15%"],
    ooze_prevention: ["0", "0", "1"],
    z_offset: ["0", "0", "0.1"],
    remaining_times: ["0", "1"],
    autoemit_temperature_commands: ["1", "1", "0"],
    chamber_temperature: ["0", "45"],
    bed_temperature_extruder: ["0", "1"],
    before_layer_gcode: ["", ";before {layer_num} {layer_z}\\nG92 E0"],
    layer_gcode: ["", ";after {layer_num} {max_layer_z} {position[0]} {extruded_volume[0]}"],
    between_objects_gcode: ["", ";next {current_object_idx}\\nM104 S200"],
    wipe_tower: ["0", "1", "1"],
    wipe_tower_no_sparse_layers: ["0", "0", "1"],
    wipe_tower_rotation_angle: ["0", "30"],
    single_extruder_multi_material_priming: ["0", "1"],
    wipe_into_infill: ["0", "1"],
    wipe_into_objects: ["0", "0", "1"],
    standby_temperature_delta: ["-5", "0"],
    toolchange_gcode: ["", ";tool {previous_extruder} {next_extruder}\\nT{next_extruder}", ";tool {toolchange_z}"],
    start_filament_gcode: [";start {filament_extruder_id} {layer_z}", ""],
    end_filament_gcode: [";end {filament_extruder_id} {e_retracted[0]}"],
    notes: ["", "one\\ntwo"],
    binary_gcode: ["0", "0", "1"],
    silent_mode: ["0", "1"],
    gcode_substitutions: ["", "", "", '"M10(\\\\d)";"M10$1 ";"r";""', '"G1 ";"G1  ";"";"";"TYPE:";"type:";"i";"b"'],
    start_gcode: ["", ";{scale[0]} {input_filename_base} {num_objects} {num_instances} {print_preset} {printer_preset} {filament_preset[0]}\n;{print_bed_min[0]} {print_bed_max[1]} {print_bed_size[0]} "
        + "{first_layer_print_min[0]} {first_layer_print_max[1]} {first_layer_print_size[0]} {first_layer_print_convex_hull[0]}\n;{initial_tool} {current_extruder} {total_layer_count} {total_toolchanges} {has_wipe_tower} "
        + "{has_single_extruder_multi_material_priming} {num_extruders} {is_extruder_used[0]} {is_extruder_used[1]} {wipe_tower_x} {wipe_tower_y} {wipe_tower_rotation_angle}\n;{retract_length[0]} {retract_lift[0]} {year} {month} "
        + "{extruded_volume_total} {extruded_weight_total} {position[2]} {zhop} {local n = 3}{n * 2} {global all = 7}", "G28\nG1 Z5 e0 F3000 ; up\nM117 x*y\n  ;last"],
    avoid_crossing_curled_overhangs: ["0", "0", "1"],
};
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
// A program that stops leaves both files where it wrote them.
const old = (pid) => readdirSync(tmpdir()).filter((f) => f.startsWith(`prusa-${pid}-`) && /^prusa-\d+-\d+\.gcode(\.new|\.tmp)*$/.test(f)).map((f) => `${tmpdir()}/${f}`);
const stl = models(`${out}/models`), only = process.env.ONLY && JSON.parse(process.env.ONLY); let bad = 0, refused = 0, same = 0, last = 0;
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); };
    const [, one] = random(seed, data);
    // About every third of these is as the profiles have it.
    for (const [k, v] of Object.entries(all)) { const c = v[any(v.length)]; if (any(3)) one.changes[k] = c; }
    // What PrusaSlicer refuses together
    const c = one.changes;
    if ((c.wipe_tower ??= "0") === "1") { c.use_relative_e_distances = "1"; c.use_volumetric_e = c.ooze_prevention = "0"; if (!/marlin|klipper|rep/.test(c.gcode_flavor)) c.gcode_flavor = "marlin2"; }
    const relative = c.use_relative_e_distances === "1";
    c.use_relative_e_distances = relative ? "1" : "0"; c.use_volumetric_e ??= "0"; c.gcode_flavor ??= "marlin2"; c.machine_limits_usage ??= "time_estimate_only";
    c.before_layer_gcode = (c.before_layer_gcode || "").replace("\\nG92 E0", ""); c.layer_gcode = (c.layer_gcode || ";after") + (relative ? "\nG92 E0" : "");
    if (c.use_firmware_retraction === "1") { c.wipe = "0"; if (/make|sail|mach3|teacup|no-ex|reprap$|marlin$/.test(c.gcode_flavor)) c.use_firmware_retraction = "0"; }
    if (c.avoid_crossing_perimeters === "1") c.avoid_crossing_curled_overhangs = "0";
    if (c.gcode_flavor === "klipper" && c.machine_limits_usage === "emit_to_gcode") c.machine_limits_usage = "ignore";
    if (c.spiral_vase === "1") Object.assign(one.changes, { perimeters: "1", top_solid_layers: "0", fill_density: "0%", support_material: "0", raft_layers: "0", thin_walls: "0", complete_objects: "1", ironing: "0" });
    // The page can only give one text for each nozzle, so these go into the printer.
    const others = c.gcode_substitutions; delete c.gcode_substitutions;
    if (only) Object.assign(one.changes, only);
    if (last) for (const f of old(last)) rmSync(f);
    const list = calls(data, stl, one);
    if (others) {
        const printer = JSON.parse(readFileSync(list[0][1].file, "utf8"));
        for (const p of printer.prints) p.config.gcode_substitutions = others;
        list[0][1].file = `${out}/printer.json`, writeFileSync(list[0][1].file, JSON.stringify(printer));
    }
    writeFileSync(`${out}/calls.json`, JSON.stringify(list));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out], { env: { ...process.env, TELL: "1", TEXT: out, ...(any(3) ? {} : { CODES: seed }) }, encoding: "utf8", maxBuffer: 1 << 29 });
    last = p.pid;
    same += [...p.stderr.matchAll(/^G-code: the same/gm)].length;
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) {
        bad++; console.log(seed, what || p.signal);
        for (const f of old(p.pid)) if (f.endsWith(".new")) {
            const [x, y] = [f.slice(0, -4), f].map((f) => readFileSync(f, "latin1").split("\n")), n = x.findIndex((l, i) => i > 0 && l !== y[i]);
            console.log(`  line ${n + 1} of ${x.length} and ${y.length}\n${[0, 1, 2].map((i) => `    ${x[n - 1 + i]}\n    ${y[n - 1 + i]}`).join("\n")}`);
        }
    } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 160)); }
}
console.log(`${b - a + 1} prints, ${same} files the same, ${bad} bad, ${refused} refused`);
process.exit(bad ? 1 : 0);
