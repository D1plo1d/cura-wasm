// Cura's own engine, and models to slice with it
import { execFileSync, spawnSync } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { toStl } from "../src/sample.js";

export const data = resolve(new URL("../dist/data", import.meta.url).pathname);

/** A model of the common test set as STL, `height` mm tall and standing on its feet */
export async function common(folder, name, height) {
    await mkdir(folder, { recursive: true });
    const file = join(folder, `${name}-${height}.stl`);
    try { await readFile(file); return file; } catch { /* Not there yet */ }
    const r = await fetch(`https://raw.githubusercontent.com/alecjacobson/common-3d-test-models/master/data/${name}.obj`);
    if (!r.ok) throw new Error(`${name}: ${r.status}`);
    const v = [], f = [];
    for (const l of (await r.text()).split("\n")) {
        const [k, ...a] = l.trim().split(/\s+/);
        if (k === "v") v.push([+a[0], -a[2], +a[1]]);
        if (k === "f") for (let i = 2; i < a.length; i++) f.push([a[0], a[i - 1], a[i]].map((s) => v[parseInt(s) - 1]));
    }
    let [low, high] = [Infinity, -Infinity];
    for (const p of v) { low = Math.min(low, p[2]); high = Math.max(high, p[2]); }
    const k = height / (high - low);
    await writeFile(file, Buffer.from(toStl(Float32Array.from(f.flat(2), (c, i) => (i % 3 === 2 ? c - low : c) * k))));
    return file;
}

/** How long CuraEngine takes at best, and the G-code of each run */
export async function original({ engine, cli, folder }, model, printer, changes = {}, { times = 3, args = [] } = {}) {
    const set = Object.entries(changes).flatMap(([k, v]) => ["-s", `${k}=${v}`]);
    const all = JSON.parse(execFileSync(cli, ["resolve", data, printer, ...set], { maxBuffer: 1e8 }));
    // The engine cuts numbers to six decimals unless they come as text.
    for (const k in all) all[k] = typeof all[k] === "number" ? String(all[k]) : all[k] ?? "";
    all.center_object = true;
    const mesh_rotation_matrix = all.mesh_rotation_matrix || "[[1,0,0],[0,1,0],[0,0,1]]";
    const json = join(folder, "settings.json"), out = join(folder, "original.gcode");
    execFileSync("cp", [model, join(folder, "model.stl")]);
    await writeFile(json, JSON.stringify({ global: all, "extruder.0": all, "model.stl": { extruder_nr: 0, mesh_rotation_matrix } }));
    const took = [], gcodes = [];
    for (let i = 0; i < times; i++) {
        const start = performance.now(), r = spawnSync(engine, ["slice", ...args, "-r", json, "-o", out], { encoding: "utf8" });
        if (r.status) throw new Error(`CuraEngine: ${r.stderr.slice(-2000)} ${r.error}`);
        took.push(performance.now() - start);
        gcodes.push(await readFile(out, "utf8"));
    }
    return { best: Math.min(...took), gcodes };
}
