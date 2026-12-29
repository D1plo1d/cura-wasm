// Times slicing in a browser: node web/test/bench.mjs <model.stl> <printer,more printers ..> [threads] [key=value ..]
// BROWSER=webkit or chromium. OUT=file keeps the G-code. SLICER=prusa takes PrusaSlicer's engine and its printers.
import { readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { launch } from "./browser.mjs";

/** Slices `model` `times` times and says how many milliseconds each took. */
export async function bench(browser, url, model, printer, { threads = 0, changes = {}, times = 5, slicer = "cura", others = [] } = {}) {
    const page = await browser.newPage();
    page.on("pageerror", (e) => console.log("page error:", e.message));
    await page.goto(`${url}blank.html`);
    const data = (await readFile(model)).toString("base64");
    const r = await page.evaluate(async ({ data, printer, threads, changes, times, slicer, others }) => {
        const { Engine } = await import("./engine.js");
        const text = async (u) => (await fetch(u)).text();
        const t0 = performance.now();
        const e = await new Engine(slicer).start(threads);
        const started = performance.now() - t0;
        const prusa = slicer === "prusa", one = (id) => text(`${prusa ? "prusa" : "data"}/printers/${id}.json`);
        await e.call("open", prusa ? {} : { base: await text("data/base.json"), materials: await text("data/materials.json") });
        await e.call("printer", await one(printer));
        if (others.length) await e.call("others", await Promise.all(others.map(async (id) => ({ printer: JSON.parse(await one(id)), changes }))));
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
        for (let i = 0; i < times; i++) { s = await e.call("slice", { objects: [{ model: id, place }] }); runs.push(Math.round(s.took)); }
        const gcodes = [];
        for (const f of s.files) gcodes.push(f.error || new TextDecoder().decode(await e.call("gcode", f.file)));
        const packed = others.length ? (await e.call("bundle", 0)).length : 0, memory = Math.round((e.memory || 0) / 1e6);
        Object.assign(s, s.files[0]);
        return { memory, packed, threads: e.threads, started: Math.round(started), runs, layers: s.layers, time: s.time, filament: s.filament, gcode: gcodes[0], gcodes };
    }, { data, printer, threads, changes, times, slicer, others });
    await page.close();
    return r;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
    process.env.PORT ||= "0";
    const { server } = await import("../serve.mjs");
    const [model, printer = "creality_ender3", threads = "0", ...changes] = process.argv.slice(2);
    const browser = await launch();
    const [first, ...others] = printer.split(",");
    const r = await bench(browser, `http://localhost:${server.address().port}/`, model, first, { others, slicer: process.env.SLICER || "cura", times: +(process.env.TIMES || 5), threads: +threads, changes: Object.fromEntries(changes.map((c) => c.split("="))) });
    if (process.env.OUT) for (const [i, g] of r.gcodes.entries()) await writeFile(i ? `${process.env.OUT}.${i}` : process.env.OUT, g);
    delete r.gcode;
    delete r.gcodes;
    console.log(JSON.stringify(r));
    await browser.close();
    server.close();
}
