// Random prints with supports of all kinds, some of them with places where the user wants supports or none. For a program built with
// -DCOMPARE=ON, which stops where Rust gives something else than the C++:
//   node prusa/test/supports.mjs <prusa-cli> <prusa data> <folder> [from-to]
// It has one core, since branches in the original depend on the order in which threads happen to place their tips.
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { calls, models, random } from "./cases.mjs";
const all = {
    support_material: ["1", "1", "1", "0"],
    support_material_auto: ["1", "1", "0"],
    support_material_buildplate_only: ["0", "1"],
    support_material_threshold: ["0", "20", "45", "60"],
    support_material_contact_distance: ["0", "0.1", "0.25"],
    support_material_bottom_contact_distance: ["0", "0.2"],
    support_material_enforce_layers: ["0", "0", "0", "12"],
    support_material_spacing: ["1", "2.5", "4"],
    support_material_angle: ["0", "0", "30", "90"],
    support_material_xy_spacing: ["60%", "0.2", "1"],
    dont_support_bridges: ["0", "1"],
    thick_bridges: ["0", "1"],
    raft_layers: ["0", "0", "1", "2", "5"],
    raft_expansion: ["0", "1.5"],
    support_material_interface_layers: ["0", "1", "3", "4"],
    support_material_bottom_interface_layers: ["-1", "0", "2"],
    layer_height: ["0.1", "0.2", "0.3"],
    support_material_interface_contact_loops: ["0", "0", "1"],
    support_material_interface_spacing: ["0", "0.2", "1"],
    support_material_with_sheath: ["0", "1"],
    support_material_pattern: ["rectilinear", "rectilinear-grid", "honeycomb"],
}, plain = {
    support_material_style: ["grid", "snug"],
    support_material_closing_radius: ["0", "2", "4"],
    support_material_synchronize_layers: ["0", "1"],
}, branching = {
    support_material_style: ["organic", "organic", "tree"],
    support_tree_angle: ["40", "30", "55"],
    support_tree_angle_slow: ["25", "15"],
    support_tree_tip_diameter: ["0.8", "0.6", "1.5"],
    support_tree_branch_diameter: ["2", "3", "5"],
    support_tree_branch_diameter_angle: ["5", "0", "10"],
    support_tree_branch_diameter_double_wall: ["3", "0", "5"],
    support_tree_branch_distance: ["1", "2"],
    support_tree_top_rate: ["15%", "30%", "5%"],
    brim_type: ["no_brim", "outer_only", "outer_and_inner"],
    brim_width: ["0", "4"],
};
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
const stl = models(`${out}/models`), counts = {}; let bad = 0, refused = 0;
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); };
    const [, one] = random(seed, data);
    for (const [k, v] of Object.entries({ ...all, ...(any(2) ? plain : branching) })) one.changes[k] = v[any(v.length)];
    // Without dense layers the original reads what is not there.
    if (one.changes.support_material_style === "tree" && one.changes.support_material_interface_layers === "0") one.changes.support_material_interface_layers = "1";
    if (!any(3)) { const o = one.objects[0]; one.objects.push([["bar", "block", "cone"][any(3)], o[1], o[2], { role: any(4) ? "support" : "block", size: 0.8, z: any(9), turn: any(50) }]); }
    writeFileSync(`${out}/calls.json`, JSON.stringify(calls(data, stl, one)));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out, "-j", "1"], { env: { ...process.env, TELL: "1" }, encoding: "utf8", maxBuffer: 1 << 29 });
    const last = {}; for (const m of p.stderr.matchAll(/^((?:supports|trees),.*): the same, (\d+)$/gm)) last[m[1]] = +m[2];
    for (const k in last) counts[k] = (counts[k] || 0) + last[k];
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) { bad++; console.log(seed, what || p.signal, JSON.stringify(one).slice(0, 1200)); } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 200)); }
}
console.log(`${b - a + 1} prints, ${bad} bad, ${refused} refused`, JSON.stringify(counts));
process.exit(bad ? 1 : 0);
