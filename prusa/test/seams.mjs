// Random prints with seams of all kinds, some of them painted. For a program built with -DCOMPARE=ON, which stops where Rust gives
// something else than the C++:
//   node prusa/test/seams.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { calls, models, random } from "./cases.mjs";
const all = {
    seam_position: ["aligned", "aligned", "nearest", "random", "rear"],
    staggered_inner_seams: ["0", "1"],
    scarf_seam_placement: ["nowhere", "contours", "everywhere", "everywhere"],
    scarf_seam_only_on_smooth: ["0", "0", "1"],
    scarf_seam_start_height: ["0%", "35%"],
    scarf_seam_entire_loop: ["0", "0", "0", "1"],
    scarf_seam_length: ["20", "5", "3"],
    scarf_seam_max_segment_length: ["1", "0.3"],
    scarf_seam_on_inner_perimeters: ["0", "1"],
    external_perimeters_first: ["0", "0", "1"],
    thick_bridges: ["0", "1"],
    elefant_foot_compensation: ["0", "0.2"],
    perimeters: ["1", "2", "3", "4"],
    perimeter_generator: ["arachne", "classic"],
};
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
const stl = models(`${out}/models`), counts = {}; let bad = 0, refused = 0;
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); };
    const [, one] = random(seed, data), first = one.objects[0];
    for (const [k, v] of Object.entries(all)) one.changes[k] = v[any(v.length)];
    if (!any(3)) first[3] = { ...first[3], paint: { seams: any(1e6) } };
    // Something taken away makes the original look through walls in another way.
    if (!any(4)) one.objects.push([["bar", "block", "cone"][any(3)], first[1], first[2], { role: "cut", size: 0.6, z: any(9), turn: any(50) }]);
    writeFileSync(`${out}/calls.json`, JSON.stringify(calls(data, stl, one)));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out], { env: { ...process.env, TELL: "1" }, encoding: "utf8", maxBuffer: 1 << 29 });
    const last = {}; for (const m of p.stderr.matchAll(/^(seam.*): the same, (\d+)$/gm)) last[m[1]] = +m[2];
    for (const k in last) counts[k] = (counts[k] || 0) + last[k];
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) { bad++; console.log(seed, what || p.signal, JSON.stringify(one).slice(0, 1200)); } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 200)); }
}
console.log(`${b - a + 1} prints, ${bad} bad, ${refused} refused`, JSON.stringify(counts));
process.exit(bad ? 1 : 0);
