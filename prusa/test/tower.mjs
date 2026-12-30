// Prints with several materials and a wipe tower, with any settings for it. For a program built with -DCOMPARE=ON, which stops where
// Rust gives something else than the C++:
//   node prusa/test/tower.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { calls, models } from "./cases.mjs";
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
const all = models(`${out}/models`), counts = {}; let bad = 0, refused = 0;
const printers = JSON.parse(readFileSync(join(data, "printers.json"), "utf8")).map((p) => p.id).filter((p) => /mmu|xl[2-5]/.test(p));
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); }, of = (l) => l[any(l.length)];
    const printer = of(printers), tools = /xl2/.test(printer) ? 2 : 5, each = (f) => Array.from({ length: tools }, f).join(","), names = ["block", "bar", "pin", "part", "cone"], objects = [];
    for (let i = 0, n = 1 + any(3); i < n; i++) objects.push([of(names), i * 34 - 17 * (n - 1), 30, { turn: any(90), size: 0.4 + any(40) / 100, own: { extruder: String(1 + any(tools)), ...(any(2) ? { infill_extruder: String(1 + any(tools)), solid_infill_extruder: String(1 + any(tools)) } : {}), ...(any(4) ? {} : { wipe_into_infill: "1" }) } }]);
    const some = {
        wipe_tower_width: () => of([40, 60, 80, 22.5]), wipe_tower_brim_width: () => of([0, 2, 5]), wipe_tower_cone_angle: () => of([0, 10, 25, 45]), wipe_tower_extra_flow: () => `${of([100, 150, 220])}%`, wipe_tower_extra_spacing: () => `${of([100, 130, 250])}%`,
        wipe_tower_bridging: () => of([5, 10, 25]), wipe_tower_no_sparse_layers: () => any(2), wipe_tower_extruder: () => any(tools + 1), single_extruder_multi_material_priming: () => any(2), high_current_on_filament_swap: () => any(2),
        gcode_flavor: () => of(["marlin", "marlin2", "klipper", "reprapfirmware", "repetier"]), filament_soluble: () => each(() => any(2)), filament_minimal_purge_on_wipe_tower: () => each(() => of([0, 15, 60])), filament_toolchange_delay: () => each(() => of([0, 1.25])),
        filament_cooling_moves: () => each(() => any(6)), filament_stamping_distance: () => each(() => of([0, 3, 20])), filament_stamping_loading_speed: () => each(() => of([10, 40])), filament_ramming_parameters: () => each(() => of(['"120 100 6.6 6.8 7.2 7.6 7.9 8.2 8.7 9.4 9.9 10.0| 0.05 6.6 0.45 6.8"', '"130 120 2.7 2.7 40.5| 0.05"', '"100 100|"'])),
        filament_multitool_ramming: () => each(() => any(2)), filament_multitool_ramming_volume: () => each(() => of([2, 10, 35])), filament_multitool_ramming_flow: () => each(() => of([5, 10, 30])), cooling_tube_length: () => of([0, 5, 12]), cooling_tube_retraction: () => of([0, 30, 91.5]),
        parking_pos_retraction: () => of([0, 50, 92]), extra_loading_move: () => of([-2, 0, 5]), first_layer_speed: () => of(["20", "50%"]), wiping_volumes_use_custom_matrix: () => any(2), multimaterial_purging: () => of([40, 140, 300]), layer_height: () => of([0.1, 0.2, 0.25]),
        printer_notes: () => of(["", "RAMMING_EXTRA", "PRINTER_MODEL_MK4 MMU", "PRINTER_VENDOR_PRUSA3D PRINTER_MODEL_XL"]), travel_speed: () => of([80, 300]), draft_shield: () => of(["disabled", "enabled"]), skirts: () => any(3), brim_width: () => of([0, 4, 9]), brim_type: () => of(["no_brim", "outer_only", "inner_only", "outer_and_inner"]),
    };
    const changes = { wipe_tower: "1", machine_limits_usage: "time_estimate_only", ...Object.fromEntries(Object.entries(some).filter(() => any(10) < 3).map(([k, f]) => [k, String(f())])) };
    const one = { printer, nozzles: tools, objects, changes };
    writeFileSync(`${out}/calls.json`, JSON.stringify(calls(data, all, one)));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out], { env: { ...process.env, TELL: "1" }, encoding: "utf8", maxBuffer: 1 << 29 });
    const last = {}; for (const m of p.stderr.matchAll(/^(.*tower.*|.*brim.*|skirt.*): the same, (\d+)$/gm)) last[m[1]] = +m[2];
    for (const k in last) counts[k] = (counts[k] || 0) + last[k];
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) { bad++; console.log(seed, what || p.signal, JSON.stringify(one).slice(0, 1500)); } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 200)); }
}
console.log(`${b - a + 1} prints, ${bad} bad, ${refused} refused`, JSON.stringify(counts));
process.exit(bad ? 1 : 0);
