// The app with PrusaSlicer's engine, slicing for five printers at once, against the original slicing for one of them, on the same
// machine with all its cores:
//   node prusa/test/versus.mjs make <prusa-cli> <folder>          the prints, as projects for the original
//   node prusa/test/versus.mjs <original> <folder>                BROWSERS=chromium,webkit OUT=table.md
import { execFileSync } from "node:child_process";
import { appendFile, mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { cpus } from "node:os";
import { join, resolve } from "node:path";
import { samplePart, toStl } from "../../web/src/sample.js";

const family = ["creality_ender3", "creality_cr10", "creality_ender5", "creality_cr6se", "creality_ender3v2"];
const makers = ["prusa_research_mk4s", "creality_ender3", "sovol_sv06", "elegoo_neptune3", "artillery_x1"];
const cases = [
    ["Five of one maker, as they come", family, {}],
    ["Five makers, all with 0.2 mm layers", makers, { layer_height: "0.2", first_layer_height: "0.2" }],
    ["Five makers, as they come", makers, {}],
];
const making = process.argv[2] === "make", program = resolve(process.argv[making ? 3 : 2]), folder = resolve(process.argv[making ? 4 : 3]), model = join(folder, "sample.stl");

if (making) {
    await mkdir(folder, { recursive: true });
    await writeFile(model, Buffer.from(toStl(samplePart())));
    const b = await readFile(model), lo = [1e9, 1e9, 1e9], hi = [-1e9, -1e9, -1e9];
    for (let i = 0; i < b.readUInt32LE(80) * 9; i++) { const v = b.readFloatLE(96 + Math.floor(i / 9) * 50 + (i % 9) * 4), k = i % 3; lo[k] = Math.min(lo[k], v); hi[k] = Math.max(hi[k], v); }
    const place = [1, 0, 0, 0, 1, 0, 0, 0, 1, -(lo[0] + hi[0]) / 2, -(lo[1] + hi[1]) / 2, -lo[2]];
    for (const [k, [, printers, changes]] of cases.entries()) {
        for (const [i, p] of printers.entries()) {
            await writeFile(join(folder, "calls.json"), JSON.stringify([["printer", { file: resolve(`web/dist/prusa/printers/${p}.json`) }], ["changes", changes],
                ["add", { name: "sample.stl", file: model }], ["slice", { objects: [{ model: 1, name: "sample", place, nozzle: 0, own: {} }] }]]));
            execFileSync(program, ["run", join(folder, "calls.json"), folder]);
            await rename(join(folder, "0.3mf"), join(folder, `${k}-${i}.3mf`));
        }
    }
    process.exit(0);
}

process.env.PORT ||= "0";
const { server } = await import("../../web/serve.mjs"), { launchAs } = await import("../../web/test/browser.mjs"), { bench } = await import("../../web/test/bench.mjs");
const s = (ms) => `${(ms / 1000).toFixed(2)} s`, best = (f, times = 3) => Math.min(...Array.from({ length: times }, f));
const clock = (args) => { const t = performance.now(); try { execFileSync(program, args, { stdio: "ignore" }); } catch (e) { if (args[0] !== "--info") throw e; } return performance.now() - t; };
const kinds = (process.env.BROWSERS || "chromium,webkit").split(","), rows = [];
for (const [k, [name, printers, changes]] of cases.entries()) {
    // The original starts anew each time and reads the project first, which is none of its slicing.
    const alone = printers.map((_, i) => { const file = join(folder, `${k}-${i}.3mf`); return best(() => clock(["-g", "--dont-arrange", "-o", join(folder, "out.gcode"), file])) - best(() => clock(["--info", file])); });
    const one = alone.reduce((a, b) => a + b) / alone.length, row = [name, s(one)];
    for (const kind of kinds) {
        const browser = await launchAs(kind), url = `http://localhost:${server.address().port}/`, how = { changes, times: 4, slicer: "prusa" };
        const single = await bench(browser, url, model, printers[0], how), five = await bench(browser, url, model, printers[0], { ...how, others: printers.slice(1) });
        await browser.close();
        const all = Math.min(...five.runs);
        row.push(s(Math.min(...single.runs)), `${s(all)} (first ${s(five.runs[0])})`, `${Math.round(one / all * 100)}%`, `${five.memory} MB`);
        console.log(name, kind, JSON.stringify({ original: alone.map(Math.round), threads: five.threads, one: single.runs, five: five.runs, memory: five.memory }));
    }
    rows.push(row);
}
const head = ["", "PrusaSlicer, one print", ...kinds.flatMap((k) => { const n = k === "webkit" ? "WebKit (Safari's engine)" : "Chrome"; return [`${n}, one`, `${n}, five at once`, "speed", "memory"]; })];
const table = [`${cpus().length} cores: ${cpus()[0].model}. ${process.env.ORIGINAL_NAME || "PrusaSlicer 2.9.8"}, the average of the five printers, best of three runs without its start and loading. "Speed" is its time for one print against the browser's for five, best of four.`, "",
    `| ${head.join(" | ")} |`, `|${head.map(() => "---").join("|")}|`, ...rows.map((r) => `| ${r.join(" | ")} |`), ""].join("\n");
console.log(`\n${table}`);
if (process.env.GITHUB_STEP_SUMMARY) await appendFile(process.env.GITHUB_STEP_SUMMARY, table);
if (process.env.OUT) await writeFile(process.env.OUT, table);
server.close();
process.exit(0);
