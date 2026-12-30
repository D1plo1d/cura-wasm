// Models with spots of colour anywhere. For a program built with -DCOMPARE=ON, which stops where Rust gives something else than the C++:
//   node prusa/test/paint.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { calls, models } from "./cases.mjs";
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
const all = models(`${out}/models`), counts = {}; let bad = 0, refused = 0;
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); }, of = (l) => l[any(l.length)];
    const names = Object.keys(all), n = 1 + any(2), objects = [];
    for (let i = 0; i < n; i++) objects.push([of(names), i * 40 - 20 * (n - 1), 0, { paint: any(1e6), turn: any(90), size: 0.7 + any(50) / 100, z: any(4) ? 0 : -1.3 }]);
    if (any(4) === 0) objects.push(["bar", objects[0][1], 0, { role: of(["change", "cut"]), size: 0.5, z: 3, own: { fill_density: "60%", perimeters: "4" } }]);
    const one = { printer: of(["prusa_research_xl5", "prusa_research_mk4smmu3"]), nozzles: 5, objects, changes: { layer_height: of(["0.2", "0.15", "0.25"]), top_solid_layers: of(["0", "1", "4", "7"]), bottom_solid_layers: of(["0", "2", "5"]),
        gap_fill_enabled: of(["0", "1"]), mmu_segmented_region_max_width: of(["0", "0", "1", "3"]), mmu_segmented_region_interlocking_depth: of(["0", "0", "0.8"]), interlocking_beam: of(["0", "0", "1"]), perimeter_generator: of(["classic", "arachne"]), slicing_mode: of(["regular", "even_odd"]) } };
    // PrusaSlicer itself crashes on a painted model that is sunk into the bed when there are no solid layers at the top or bottom.
    if (one.changes.top_solid_layers === "0" || one.changes.bottom_solid_layers === "0") for (const o of objects) if (o[3].z < 0) o[3].z = 0;
    writeFileSync(`${out}/calls.json`, JSON.stringify(calls(data, all, one)));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out], { env: { ...process.env, TELL: "1", ...(any(2) ? { EXTRA: seed } : {}) }, encoding: "utf8", maxBuffer: 1 << 29 });
    const last = {}; for (const m of p.stderr.matchAll(/^(.*segmentation.*|walls|interlock.*|slices.*): the same, (\d+)$/gm)) last[m[1]] = +m[2];
    for (const k in last) counts[k] = (counts[k] || 0) + last[k];
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) { bad++; console.log(seed, what || p.signal, JSON.stringify(one).slice(0, 700)); } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 200)); }
}
console.log(`${b - a + 1} prints, ${bad} bad, ${refused} refused`, JSON.stringify(counts));
process.exit(bad ? 1 : 0);
