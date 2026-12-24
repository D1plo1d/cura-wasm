// The app in browsers against Cura's own engine, on the same machine with all its cores:
//   node web/test/versus.mjs <CuraEngine> <cura-cli> [models folder]
// Writes a table, also to $GITHUB_STEP_SUMMARY.
import { execFileSync } from "node:child_process";
import { appendFile, mkdir, rename, writeFile } from "node:fs/promises";
import { cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { launchAs } from "./browser.mjs";
import { bench } from "./bench.mjs";
import { common, original, settings } from "./original.mjs";
import { samplePart, toStl } from "../src/sample.js";

process.env.PORT ||= "0";
const { server } = await import("../serve.mjs");
const [engine, cli, folder = join(tmpdir(), "cura-models")] = process.argv.slice(2).map((p) => resolve(p));
const printer = "creality_ender3";
const kinds = (process.env.BROWSERS || "chromium,webkit").split(",");
await mkdir(folder, { recursive: true });

const sample = join(folder, "sample.stl");
await writeFile(sample, Buffer.from(toStl(samplePart())));
const models = [["Sample part", sample], ["Stanford bunny, 90 mm", await common(folder, "stanford-bunny", 90)], ["Armadillo, 120 mm", await common(folder, "armadillo", 120)],
    ["Armadillo, supports", await common(folder, "armadillo", 120), { support_enable: true, support_structure: "normal" }]];

const rows = [];
const s = (ms) => `${(ms / 1000).toFixed(2)} s`;
for (const [name, model, changes = {}] of models) {
    const n = await original({ engine, cli, folder }, model, printer, changes), row = [name, s(n.best)];
    for (const kind of kinds) {
        const browser = await launchAs(kind);
        const r = await bench(browser, `http://localhost:${server.address().port}/`, model, printer, { changes });
        await browser.close();
        const best = Math.min(...r.runs);
        row.push(`${s(best)} (first ${s(r.runs[0])})`, `${Math.round(n.best / best * 100)}%`);
        console.log(name, kind, JSON.stringify({ native: Math.round(n.best), threads: r.threads, runs: r.runs }));
    }
    rows.push(row);
}
const head = ["Model", "CuraEngine 5.14.0", ...kinds.flatMap((k) => [k === "webkit" ? "WebKit (Safari's engine)" : "Chrome", "speed"])];
let table = [`${cpus().length} cores: ${cpus()[0].model}. Best of three runs of CuraEngine and of five in the browser, all on every core.`, "",
    `| ${head.join(" | ")} |`, `|${head.map(() => "---").join("|")}|`, ...rows.map((r) => `| ${r.join(" | ")} |`), ""].join("\n");
// Files for five printers at once, natively. Each has its own profile, and each file is what that printer gets alone.
const five = ["creality_ender3", "creality_cr10", "prusa_i3_mk3", "anycubic_kobra", "sovol_sv06"], more = [];
for (const [name, model, changes = {}] of [models[0], [`${models[0][0]}, supports`, models[0][1], { support_enable: true }], models[1]]) {
    const files = [], times = [];
    for (const p of five) {
        times.push((await original({ engine, cli, folder }, model, p, changes, { times: 2 })).best);
        files.push(join(folder, `${p}.json`));
        await rename(await settings({ cli, folder }, model, p, changes), files.at(-1));
    }
    const runs = [1, 2, 3].map(() => /, (\d+) with .*; ([\d.]+) s together, alone ([\d. +]+) s/.exec(execFileSync(cli, ["many", ...files], { encoding: "utf8" })));
    if (runs.some((r) => r[1] !== "0")) throw new Error("A printer gets another file among others than alone.");
    const size = execFileSync(cli, ["many", ...files, "-s", "unchecked=1"], { encoding: "utf8" }).match(/5: (\d+) kB to (\d+) kB/);
    const alone = Math.min(...runs.map((r) => r[3].split("+").reduce((a, b) => a + Number(b), 0)));
    more.push([name, s(times[0]), s(times.reduce((a, b) => a + b)), s(Math.min(...runs.map((r) => Number(r[2]))) * 1000), s(alone * 1000), `${size[1]} kB to ${size[2]} kB`]);
}
const top = ["Model", "CuraEngine, Ender-3 only", "CuraEngine, five in turn", "This, five at once", "This, five in turn", "In one file"];
table += ["", "Five printers with their own profiles, natively:", "", `| ${top.join(" | ")} |`, `|${top.map(() => "---").join("|")}|`, ...more.map((r) => `| ${r.join(" | ")} |`), ""].join("\n");
console.log(`\n${table}`);
if (process.env.GITHUB_STEP_SUMMARY) await appendFile(process.env.GITHUB_STEP_SUMMARY, table);
if (process.env.OUT) await writeFile(process.env.OUT, table);
server.close();
process.exit(0);
