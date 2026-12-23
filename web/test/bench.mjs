// Times slicing in a browser: node web/test/bench.mjs <model.stl> <printer> [threads] [key=value ..]
// BROWSER=webkit or chromium. OUT=file keeps the G-code.
import { readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { launch } from "./browser.mjs";

/** Slices `model` `times` times and says how many milliseconds each took. */
export async function bench(browser, url, model, printer, { threads = 0, changes = {}, times = 5 } = {}) {
    const page = await browser.newPage();
    page.on("pageerror", (e) => console.log("page error:", e.message));
    await page.goto(`${url}blank.html`);
    const data = (await readFile(model)).toString("base64");
    const r = await page.evaluate(async ({ data, printer, threads, changes, times }) => {
        const { Engine } = await import("./engine.js");
        const text = async (u) => (await fetch(u)).text();
        const t0 = performance.now();
        const e = await new Engine().start(threads);
        const started = performance.now() - t0;
        await e.call("open", { base: await text("data/base.json"), materials: await text("data/materials.json") });
        await e.call("printer", await text(`data/printers/${printer}.json`));
        await e.call("changes", changes);
        const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
        const { id, triangles: t } = await e.call("add", { name: "m.stl", data: bytes.buffer });
        const lo = [1e9, 1e9, 1e9], hi = [-1e9, -1e9, -1e9];
        for (let i = 0; i < t.length; i++) { const k = i % 3; lo[k] = Math.min(lo[k], t[i]); hi[k] = Math.max(hi[k], t[i]); }
        // In the middle, to the micron as CuraEngine does it
        const um = (v) => Math.trunc(v * 1000 + 0.5 * Math.sign(v));
        for (const box of [lo, hi]) box.forEach((v, k) => { box[k] = um(v); });
        const middle = (k) => (-lo[k] - Math.trunc((hi[k] - lo[k]) / 2)) / 1000;
        const place = [1, 0, 0, 0, 1, 0, 0, 0, 1, middle(0), middle(1), -lo[2] / 1000];
        const runs = [];
        let s;
        for (let i = 0; i < times; i++) { s = await e.call("slice", [[id, place]]); runs.push(Math.round(s.took)); }
        const g = await e.call("gcode");
        return { threads: e.threads, started: Math.round(started), runs, layers: s.layers, time: s.time, filament: s.filament, gcode: new TextDecoder().decode(g) };
    }, { data, printer, threads, changes, times });
    await page.close();
    return r;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
    process.env.PORT ||= "0";
    const { server } = await import("../serve.mjs");
    const [model, printer = "creality_ender3", threads = "0", ...changes] = process.argv.slice(2);
    const browser = await launch();
    const r = await bench(browser, `http://localhost:${server.address().port}/`, model, printer, { threads: +threads, changes: Object.fromEntries(changes.map((c) => c.split("="))) });
    if (process.env.OUT) await writeFile(process.env.OUT, r.gcode);
    delete r.gcode;
    console.log(JSON.stringify(r));
    await browser.close();
    server.close();
}
