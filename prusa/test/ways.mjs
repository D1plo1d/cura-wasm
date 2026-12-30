// Random prints whose ways from one line to the next go around walls, objects or curled edges, or up and down. For a program built with
// -DCOMPARE=ON, which stops where Rust gives something else than the C++:
//   node prusa/test/ways.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { calls, models, random } from "./cases.mjs";
const all = {
    avoid_crossing_perimeters_max_detour: ["0", "0", "50%", "5", "300%"],
    only_retract_when_crossing_perimeters: ["0", "1"],
    retract_before_travel: ["0", "1", "2"],
    retract_lift: ["0", "0.2", "0.6"],
    retract_lift_above: ["0", "0", "0", "1"],
    retract_lift_below: ["0", "0", "0", "8"],
    travel_ramping_lift: ["0", "1", "1"],
    travel_max_lift: ["0.3", "1", "3"],
    travel_slope: ["2", "10", "45", "90"],
    travel_lift_before_obstacle: ["0", "1"],
    support_material: ["0", "0", "1"],
    raft_layers: ["0", "0", "0", "2"],
    perimeters: ["1", "2", "3"],
    fill_density: ["0%", "10%", "30%"],
    top_solid_layers: ["0", "3"],
};
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
const stl = models(`${out}/models`), counts = {}; let bad = 0, refused = 0;
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); };
    const [, one] = random(seed, data);
    for (const [k, v] of Object.entries(all)) one.changes[k] = v[any(v.length)];
    const curled = any(3) === 0;
    one.changes.avoid_crossing_perimeters = curled ? "0" : "1";
    one.changes.avoid_crossing_curled_overhangs = curled ? "1" : "0";
    writeFileSync(`${out}/calls.json`, JSON.stringify(calls(data, stl, one)));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out], { env: { ...process.env, TELL: "1" }, encoding: "utf8", maxBuffer: 1 << 29 });
    const last = {}; for (const m of p.stderr.matchAll(/^(way.*|how high.*): the same, (\d+)$/gm)) last[m[1]] = +m[2];
    for (const k in last) counts[k] = (counts[k] || 0) + last[k];
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) { bad++; console.log(seed, what || p.signal, JSON.stringify(one).slice(0, 1200)); } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 200)); }
}
console.log(`${b - a + 1} prints, ${bad} bad, ${refused} refused`, JSON.stringify(counts));
process.exit(bad ? 1 : 0);
