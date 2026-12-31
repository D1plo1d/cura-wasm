#!/usr/bin/env node
// Does what `prusa-cli run calls.json to` does, but with what the page runs: web/dist, its workers and its threads.
//   node prusa/test/wasm.mjs run calls.json to          THREADS=1 for one, STACK=1 for that many MB of stack for each
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { Worker as Thread } from "node:worker_threads";
import { cpus } from "node:os";

// As much of a browser as the page's side of the slicer needs
const bridge = `const { parentPort, workerData } = require("node:worker_threads");
globalThis.self = globalThis;
self.postMessage = (m, t) => parentPort.postMessage(m, t);
parentPort.on("message", (data) => self.onmessage({ data }));
require("node:vm").runInThisContext(require("node:fs").readFileSync(workerData, "utf8"), workerData);`;
globalThis.self = globalThis;
self.crossOriginIsolated = true;
self.fetch = async (url) => new Response(await readFile(url), { headers: { "Content-Type": "application/wasm" } });
self.Worker = class {
    #thread;
    constructor(url) {
        const stack = +process.env.STACK;
        this.#thread = new Thread(bridge, { eval: true, workerData: fileURLToPath(url), ...(stack && { resourceLimits: { stackSizeMb: stack } }) });
        this.#thread.on("message", (data) => this.onmessage?.({ data }));
        this.#thread.on("error", (e) => this.onerror?.(e));
    }
    postMessage(message, transfer) { this.#thread.postMessage(message, transfer); }
    terminate() { this.#thread.terminate(); }
};
const { Engine } = await import("../../web/dist/engine.js");

/** `std::mt19937` */
function dice(seed) {
    const s = new Uint32Array(624); let at = 624;
    s[0] = seed;
    for (let i = 1; i < 624; i++) s[i] = Math.imul(s[i - 1] ^ s[i - 1] >>> 30, 1812433253) + i;
    return () => {
        if (at === 624) {
            for (let i = 0; i < 624; i++) { const y = s[i] & 0x80000000 | s[(i + 1) % 624] & 0x7fffffff; s[i] = s[(i + 397) % 624] ^ y >>> 1 ^ (y & 1 ? 0x9908b0df : 0); }
            at = 0;
        }
        let y = s[at++];
        y ^= y >>> 11; y ^= y << 7 & 0x9d2c5680; y ^= y << 15 & 0xefc60000;
        return (y ^ y >>> 18) >>> 0;
    };
}
/** The same picture as tools/prusa-cli/src/paint.rs */
function dots({ triangles: c, places, width: w, height: h }, how) {
    const seams = typeof how === "object", seed = seams ? how.seams : typeof how === "number" ? how : undefined, spots = [], out = new Uint8Array(w * h), { min, max, trunc, fround } = Math;
    if (seed !== undefined) {
        const any = dice(seed);
        for (let i = 2 + any() % 14; i > 0; i--) { const at = [0, 0, 0].map(() => any() % 500 / 10 - 25); spots.push([at, seams ? any() % 3 : any() % 6 << 4]); }
    }
    for (let t = 0; t * 9 < c.length; t++) {
        const u = (k) => places[t * 6 + k * 2] * w, v = (k) => places[t * 6 + k * 2 + 1] * h, area = (u(1) - u(0)) * (v(2) - v(0)) - (u(2) - u(0)) * (v(1) - v(0));
        const x1 = max(u(0), u(1), u(2)), y1 = max(v(0), v(1), v(2));
        for (let y = trunc(min(v(0), v(1), v(2))); y < h && y <= y1; y++) {
            for (let x = trunc(min(u(0), u(1), u(2))); x < w && x <= x1; x++) {
                const px = x + 0.5 - u(0), py = y + 0.5 - v(0), b = (px * (v(2) - v(0)) - (u(2) - u(0)) * py) / area, d = ((u(1) - u(0)) * py - px * (v(1) - v(0))) / area;
                if (b < -0.01 || d < -0.01 || b + d > 1.01) continue;
                const o = t * 9, p = [0, 1, 2].map((k) => c[o + k] + b * fround(c[o + 3 + k] - c[o + k]) + d * fround(c[o + 6 + k] - c[o + k]));
                const far = ([s]) => (s[0] - p[0]) * (s[0] - p[0]) + (s[1] - p[1]) * (s[1] - p[1]) + (s[2] - p[2]) * (s[2] - p[2]), side = (v, a, b) => v > a ? 1 : v < b ? 2 : 0;
                out[y * w + x] = spots.length ? spots.reduce((a, b) => far(b) < far(a) ? b : a)[1]
                    : how === "colours" ? (p[2] > 12 + p[0] / 3 ? 2 : 1) << 4 : side(p[0], 2, -4) | side(p[1], 3, -6) << 2;
            }
        }
    }
    return out;
}

const [what, calls, to] = process.argv.slice(2), text = (file) => readFile(file, "utf8");
if (what !== "run" || !to) { console.log("wasm.mjs run calls.json to"); process.exit(1); }
const engine = await new Engine("prusa").start(+process.env.THREADS || cpus().length);
let code = 0;
try {
    await engine.call("open", {});
    let made;
    for (const [name, a] of JSON.parse(await text(calls))) {
        if (name === "add") await engine.call("add", { name: a.name, data: new Uint8Array(await readFile(a.file)) });
        else if (name === "printer") await engine.call("printer", a.file ? await text(a.file) : JSON.stringify(a));
        else if (name === "others") await engine.call("others", await Promise.all(a.map(async (o) => o.file ? { ...o, printer: JSON.parse(await text(o.file)) } : o)));
        else if (name === "paintable") made = await engine.call("paintable", a);
        else if (name === "paint") await engine.call("picture", { id: a.id, data: dots(made, a.with) });
        else if (name === "slice") {
            const r = await engine.call("slice", a);
            for (const f of r.files) if (f.error) console.log(`${f.printer_name}: ${f.error}`); else await writeFile(join(to, `${f.file}.gcode`), await engine.call("gcode", f.file));
            await writeFile(join(to, "slice.json"), JSON.stringify(r, null, 2));
            console.log(`${(r.took / 1000).toFixed(3)} s`);
        } else await engine.call(name, a);
    }
} catch (e) {
    console.error(e.message);
    code = 1;
}
process.exit(code);
