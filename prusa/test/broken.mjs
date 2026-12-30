// Damaged models: with triangles missing, turned over, there twice, or anywhere at all. They make the parts in Rust go ways that
// good ones never do. For a program built with -DCOMPARE=ON, which stops where Rust gives something else than the C++:
//   node prusa/test/broken.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { samplePart } from "../../web/src/sample.js";

const [program, data, folder] = process.argv.slice(2, 5).map((p) => resolve(p)), [from, to] = (process.argv[5] || "1-40").split("-").map(Number);
await mkdir(folder, { recursive: true });
const part = samplePart(60, 40), printers = ["creality_ender3", "prusa_research_mk4s", "sovol_sv06"];
let wrong = 0;
for (let seed = from; seed <= to; seed++) {
    let r = seed * 7919 >>> 0;
    const any = (n) => { r = Math.imul(r, 1664525) + 1013904223 >>> 0; return Math.floor((r >>> 8) / 2 ** 24 * n); };
    const known = new Map(), corners = [], faces = [];
    const corner = (p) => { const k = p.join(" "); if (!known.has(k)) { known.set(k, corners.push(k)); } return known.get(k); };
    if (seed % 3) for (let i = 0; i < part.length; i += 9) faces.push([0, 3, 6].map((k) => corner([...part.slice(i + k, i + k + 3)].map((v) => +v.toFixed(4)))));
    const harm = [0.002, 0.02, 0.2][any(3)], out = [];
    for (const f of faces) {
        if (any(1e6) / 1e6 >= harm) { out.push(f); continue; }
        const what = any(4);
        if (what === 1) out.push([f[1], f[0], f[2]]);
        if (what === 2) out.push(f, f);
        if (what === 3) out.push([f[0], f[1], 1 + any(corners.length)]);
    }
    // Blocks that go through each other, some of them open, flat on whole layers, and triangles anywhere
    for (let k = 0; k < (seed % 3 ? any(3) : 12); k++) {
        const at = [any(40), any(40), any(8)], size = [1 + any(20), 1 + any(20), 1 + any(10)], c = [...Array(8).keys()].map((i) => corner(at.map((a, d) => a + (i >> d & 1) * size[d])));
        for (const [a, b, d, e] of [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]]) if (any(20)) out.push([c[a], c[b], c[d]], [c[a], c[d], c[e]]);
    }
    if (seed % 3 === 0) for (let k = 0; k < 30; k++) out.push([0, 0, 0].map(() => corner([any(400) / 10, any(400) / 10, any(200) / 10])));
    const model = join(folder, `${seed}.obj`), place = [1, 0, 0, 0, 1, 0, 0, 0, 1, any(9), -any(9), seed % 5 ? 0 : -1.3];
    await writeFile(model, `${corners.map((c) => `v ${c}`).join("\n")}\n${out.map((f) => `f ${f.join(" ")}`).join("\n")}\n`);
    const changes = { slicing_mode: ["regular", "even_odd", "close_holes"][any(3)], spiral_vase: any(8) === 0, slice_closing_radius: ["0.049", "0", "0.3"][any(3)], xy_size_compensation: ["0", "-0.1", "0.1"][any(3)], fill_density: "10%", enable_dynamic_overhang_speeds: false, elefant_foot_compensation: ["0", "0.2", "0.6"][any(3)],
        top_fill_pattern: ["monotonic", "monotoniclines", "rectilinear", "alignedrectilinear"][any(4)], bottom_fill_pattern: ["monotonic", "monotoniclines", "rectilinear"][any(3)],
        fill_pattern: ["grid", "rectilinear", "alignedrectilinear", "triangles", "stars", "cubic", "zigzag"][any(7)], fill_density: ["7%", "15%", "40%", "85%"][any(4)] };
    if (changes.spiral_vase) Object.assign(changes, { perimeters: 1, top_solid_layers: 0, fill_density: "0%", support_material: false });
    Object.assign(changes, { perimeter_generator: ["classic", "arachne"][any(2)], thin_walls: any(2) === 0, top_one_perimeter_type: ["none", "top", "topmost"][any(3)], fuzzy_skin: ["none", "none", "external", "all"][any(4)],
        extra_perimeters_on_overhangs: any(2) === 0, external_perimeters_first: any(2) === 0 });
    const calls = [["printer", { file: `${data}/printers/${printers[any(3)]}.json` }], ["changes", changes], ["add", { name: `${seed}.obj`, file: model }], ["slice", { objects: [{ model: 1, name: "m", place, nozzle: 0, own: {} }] }]];
    await writeFile(join(folder, "calls.json"), JSON.stringify(calls));
    const { status, signal, stderr } = spawnSync(program, ["run", join(folder, "calls.json"), folder], { env: { ...process.env, NO_PROJECTS: "1" }, encoding: "utf8" });
    const bad = !!signal || /something else/.test(stderr);
    if (bad) wrong++;
    console.log(`${seed}: ${out.length} triangles, ${bad ? `WRONG ${signal} ${stderr.trim().split("\n").pop()}` : status ? `refused, ${stderr.trim().split("\n").pop().slice(0, 120)}` : "fine"}`);
}
console.log(wrong ? `${wrong} WRONG` : "All as in the C++");
process.exit(wrong ? 1 : 0);
