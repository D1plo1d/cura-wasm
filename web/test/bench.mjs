// Times slicing in Chrome: node web/test/bench.mjs <model.stl> <printer> [threads] [key=value ..]
import { createRequire } from "node:module";
import { readFile, writeFile } from "node:fs/promises";
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT || "/opt/npm-tools/node_modules/playwright");
process.env.PORT ||= "0";
const { server } = await import("../serve.mjs");
const [model, printer = "creality_ender3", threads = "0", ...changes] = process.argv.slice(2);
const browser = await chromium.launch({ executablePath: process.env.CHROME || "/usr/bin/google-chrome", args: ["--no-sandbox"] });
const page = await browser.newPage();
page.on("console", (m) => console.log("page:", m.text()));
page.on("pageerror", (e) => console.log("page error:", e.message));
await page.goto(`http://localhost:${server.address().port}/blank.html`);
const data = (await readFile(model)).toString("base64");
const r = await page.evaluate(async ({ data, printer, threads, changes }) => {
    const { Engine } = await import("./engine.js");
    const text = async (u) => (await fetch(u)).text();
    const t0 = performance.now();
    const e = await new Engine().start(threads);
    const started = performance.now() - t0;
    await e.call("open", { base: await text("data/base.json"), materials: await text("data/materials.json") });
    await e.call("printer", await text(`data/printers/${printer}.json`));
    await e.call("changes", changes);
    const t1 = performance.now();
    await e.call("describe");
    const describe = performance.now() - t1;
    const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
    const { id, triangles: t } = await e.call("add", { name: "m.stl", data: bytes.buffer });
    const lo = [1e9, 1e9, 1e9], hi = [-1e9, -1e9, -1e9];
    for (let i = 0; i < t.length; i++) { const k = i % 3; lo[k] = Math.min(lo[k], t[i]); hi[k] = Math.max(hi[k], t[i]); }
    const place = [1, 0, 0, 0, 1, 0, 0, 0, 1, -(lo[0] + hi[0]) / 2, -(lo[1] + hi[1]) / 2, -lo[2]];
    const runs = [];
    let s;
    for (let i = 0; i < 4; i++) { s = await e.call("slice", [[id, place]]); runs.push(Math.round(s.took)); }
    const g = await e.call("gcode");
    return { threads: e.threads, started, describe, runs, layers: s.layers, time: s.time, filament: s.filament, bytes: s.bytes, gcode: new TextDecoder().decode(g) };
}, { data, printer, threads: +threads, changes: Object.fromEntries(changes.map((c) => c.split("="))) });
if (process.env.OUT) await writeFile(process.env.OUT, r.gcode);
delete r.gcode;
console.log(JSON.stringify(r));
await browser.close();
server.close();
