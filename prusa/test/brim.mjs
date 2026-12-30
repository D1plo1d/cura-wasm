// Brims and skirts of models that stand close, within and on each other. For a program built with -DCOMPARE=ON, which stops where Rust
// gives something else than the C++:
//   node prusa/test/brim.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { calls, models } from "./cases.mjs";
import { toStl } from "../../web/src/sample.js";
const [program, data, out] = process.argv.slice(2, 5).map((p) => resolve(p)), [a, b] = (process.argv[5] || "1-20").split("-").map(Number); mkdirSync(out, { recursive: true });
const all = models(`${out}/models`), counts = {}; let bad = 0, refused = 0;
/** A low plate with holes in it: rings of corners, the outer one first */
function plate(rings, h) {
    const t = [];
    for (const [r, inner, n] of rings) for (let i = 0; i < n; i++) {
        const at = (k, r) => [r * Math.cos(k / n * 2 * Math.PI), r * Math.sin(k / n * 2 * Math.PI)], [p, q, s, u] = [at(i, r), at(i + 1, r), at(i, inner), at(i + 1, inner)];
        const put = (...c) => t.push(...c.flat());
        put([...p, 0], [...q, 0], [...q, h]); put([...p, 0], [...q, h], [...p, h]); put([...s, 0], [...u, h], [...u, 0]); put([...s, 0], [...s, h], [...u, h]);
        put([...p, h], [...q, h], [...u, h]); put([...p, h], [...u, h], [...s, h]); put([...p, 0], [...u, 0], [...q, 0]); put([...p, 0], [...s, 0], [...u, 0]);
    }
    return Buffer.from(toStl(new Float32Array(t)));
}
for (const [name, rings] of [["ring", [[14, 11, 40]]], ["wide", [[30, 24, 60]]], ["rings", [[30, 27, 7], [22, 16, 5], [9, 7, 24]]]]) { writeFileSync(`${out}/models/${name}.stl`, plate(rings, 1.5)); all[name] = { file: `${out}/models/${name}.stl`, size: 1 }; }
for (let seed = a; seed <= b; seed++) {
    let r = seed * 7919 >>> 0; const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); }, of = (l) => l[any(l.length)];
    const brim = () => ({ brim_type: of(["no_brim", "outer_only", "inner_only", "outer_and_inner", "outer_and_inner"]), brim_width: of(["0", "0.5", "3", "7.3", "20"]), brim_separation: of(["0", "0", "0.1", "0.6"]) }), objects = [];
    for (let i = 0, n = 1 + any(5); i < n; i++) objects.push([of(["ring", "ring", "wide", "wide", "rings", "pin", "bar", "block", "part"]), any(3) ? any(60) - 30 : 0, any(3) ? any(60) - 30 : 0, { turn: any(90), size: 0.3 + any(90) / 100, own: any(3) ? brim() : {} }]);
    const changes = { ...brim(), skirts: of(["0", "1", "2"]), skirt_distance: of(["0", "1", "5"]), min_skirt_length: of(["0", "20"]), draft_shield: of(["disabled", "limited", "enabled"]), skirt_height: of(["1", "3"]), gcode_resolution: of(["0.0125", "0.1"]), first_layer_extrusion_width: of(["0.42", "0.6", "0"]), first_layer_height: of(["0.2", "0.3"]), layer_height: "0.3", fill_density: "0%", perimeters: "1", top_solid_layers: "0", bottom_solid_layers: "1" };
    writeFileSync(`${out}/calls.json`, JSON.stringify(calls(data, all, { printer: of(["prusa_research_mk4", "creality_ender3", "prusa_research_xl5"]), objects, changes })));
    const p = spawnSync(program, ["run", `${out}/calls.json`, out], { env: { ...process.env, TELL: "1" }, encoding: "utf8", maxBuffer: 1 << 29 });
    const last = {}; for (const m of p.stderr.matchAll(/^(.*brim.*|skirt.*): the same, (\d+)$/gm)) last[m[1]] = +m[2];
    for (const k in last) counts[k] = (counts[k] || 0) + last[k];
    const what = p.stderr.split("\n").filter((l) => /something else|panick/.test(l))[0];
    if (what || p.signal) { bad++; console.log(seed, what || p.signal, JSON.stringify({ objects, changes }).slice(0, 1200)); } else if (p.status) { refused++; console.log(seed, "refused", p.stderr.split("\n").filter((l) => l && !/the same|^KIND/.test(l)).pop()?.slice(0, 200)); }
}
console.log(`${b - a + 1} prints, ${bad} bad, ${refused} refused`, JSON.stringify(counts));
process.exit(bad ? 1 : 0);
