// The app in browsers against Cura's own engine, on the same machine with all its cores:
//   node web/test/versus.mjs <CuraEngine> <cura-cli> [models folder]
// Writes a table, also to $GITHUB_STEP_SUMMARY.
import { appendFile, mkdir, writeFile } from "node:fs/promises";
import { cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { launchAs } from "./browser.mjs";
import { bench } from "./bench.mjs";
import { common, original } from "./original.mjs";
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
const table = [`${cpus().length} cores: ${cpus()[0].model}. Best of three runs of CuraEngine and of five in the browser, all on every core.`, "",
    `| ${head.join(" | ")} |`, `|${head.map(() => "---").join("|")}|`, ...rows.map((r) => `| ${r.join(" | ")} |`), ""].join("\n");
console.log(`\n${table}`);
if (process.env.GITHUB_STEP_SUMMARY) await appendFile(process.env.GITHUB_STEP_SUMMARY, table);
if (process.env.OUT) await writeFile(process.env.OUT, table);
server.close();
process.exit(0);
