// The app in browsers against Cura's own engine, on the same machine with all its cores:
//   node web/test/versus.mjs <CuraEngine> <cura-cli> [models folder]
// Writes a table, also to $GITHUB_STEP_SUMMARY.
import { execFileSync, spawnSync } from "node:child_process";
import { appendFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { launchAs } from "./browser.mjs";
import { bench } from "./bench.mjs";
import { samplePart, toStl } from "../src/sample.js";

process.env.PORT ||= "0";
const { server } = await import("../serve.mjs");
const [engine, cli, folder = join(tmpdir(), "cura-models")] = process.argv.slice(2).map((p) => resolve(p));
const data = resolve(new URL("../dist/data", import.meta.url).pathname), printer = "creality_ender3";
const kinds = (process.env.BROWSERS || "chromium,webkit").split(",");
await mkdir(folder, { recursive: true });

/** A model of the common test set as STL, `height` mm tall and standing on its feet */
async function common(name, height) {
    const file = join(folder, `${name}.stl`);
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
const sample = join(folder, "sample.stl");
await writeFile(sample, Buffer.from(toStl(samplePart())));
const models = [["Sample part", sample], ["Stanford bunny, 90 mm", await common("stanford-bunny", 90)], ["Armadillo, 120 mm", await common("armadillo", 120)],
    ["Armadillo, supports", await common("armadillo", 120), { support_enable: true, support_structure: "normal" }]];

function native(model, changes) {
    const set = Object.entries(changes).flatMap(([k, v]) => ["-s", `${k}=${v}`]);
    const all = JSON.parse(execFileSync(cli, ["resolve", data, printer, ...set], { maxBuffer: 1e8 }));
    for (const k in all) all[k] ??= "";
    const json = join(folder, "settings.json"), out = join(folder, "native.gcode");
    const { mesh_rotation_matrix = "[[1,0,0],[0,1,0],[0,0,1]]" } = all;
    execFileSync("cp", [model, join(folder, "model.stl")]);
    return (async () => {
        await writeFile(json, JSON.stringify({ global: { ...all, center_object: true }, "extruder.0": all, "model.stl": { extruder_nr: 0, center_object: true, mesh_rotation_matrix: mesh_rotation_matrix || "[[1,0,0],[0,1,0],[0,0,1]]" } }));
        const times = [];
        for (let i = 0; i < 3; i++) {
            const start = performance.now(), r = spawnSync(engine, ["slice", "-r", json, "-o", out], { encoding: "utf8" });
            if (r.status) throw new Error(`CuraEngine: ${r.stderr.slice(-2000)} ${r.error}`);
            times.push(performance.now() - start);
        }
        const filament = /;Filament used: ([\d.]+)m/.exec(await readFile(out, "utf8"));
        return { best: Math.min(...times), filament: filament && +filament[1] };
    })();
}

const rows = [];
const s = (ms) => `${(ms / 1000).toFixed(2)} s`;
for (const [name, model, changes = {}] of models) {
    const n = await native(model, changes), row = [name, s(n.best)];
    for (const kind of kinds) {
        const browser = await launchAs(kind);
        const r = await bench(browser, `http://localhost:${server.address().port}/`, model, printer, { changes });
        await browser.close();
        const best = Math.min(...r.runs);
        row.push(`${s(best)} (first ${s(r.runs[0])})`, `${Math.round(n.best / best * 100)}%`);
        console.log(name, kind, JSON.stringify({ native: Math.round(n.best), nativeFilament: n.filament, threads: r.threads, runs: r.runs, filament: r.filament }));
    }
    rows.push(row);
}
const head = ["Model", "CuraEngine 5.14.0", ...kinds.flatMap((k) => [k === "webkit" ? "WebKit (Safari's engine)" : "Chrome", "speed"])];
const table = [`${cpus().length} cores: ${cpus()[0].model}. Best of three runs of CuraEngine and of five in the browser, all on every core.`, "",
    `| ${head.join(" | ")} |`, `|${head.map(() => "---").join("|")}|`, ...rows.map((r) => `| ${r.join(" | ")} |`), ""].join("\n");
console.log(`\n${table}`);
if (process.env.GITHUB_STEP_SUMMARY) await appendFile(process.env.GITHUB_STEP_SUMMARY, table);
if (process.env.OUT) await writeFile(process.env.OUT, table);
server.close();
process.exit(0);
