// Cura's own engine, and models to slice with it
import { execFileSync, spawnSync } from "node:child_process";
import { copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import { toStl } from "../src/sample.js";

export const data = resolve(new URL("../dist/data", import.meta.url).pathname);

/** A model of the common test set as STL, `height` mm tall and standing on its feet */
export async function common(folder, name, height) {
    await mkdir(folder, { recursive: true });
    const file = join(folder, `${name}-${height}.stl`);
    try { await readFile(file); return file; } catch { /* Not there yet */ }
    let r;
    for (const wait of [0, 5, 15, 30, 60]) {
        // "Too many requests" goes away after a while.
        await new Promise((ok) => setTimeout(ok, wait * 1000));
        r = await fetch(`https://raw.githubusercontent.com/alecjacobson/common-3d-test-models/master/data/${name}.obj`);
        if (r.ok) break;
    }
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

/** Paints an STL file as Cura does: a picture beside it, on which each triangle has a square of its own.
 *  `value(x, y, z)`: the byte for a spot. `fields`: the first and the last bit that `seam`, `support` or `extruder` has */
export async function paint(file, fields, value) {
    const b = await readFile(file), n = b.readUInt32LE(80), row = Math.ceil(Math.sqrt(n)), size = Math.max(8, Math.min(256, Math.floor(4096 / row))), width = row * size;
    const uv = Buffer.alloc(4 + n * 24), dots = Buffer.alloc((width + 1) * width), long = size - 4;
    uv.writeUInt32LE(n * 3, 0);
    for (let t = 0; t < n; t++) {
        const [x, y] = [(t % row) * size, Math.floor(t / row) * size];
        [[2, 2], [2 + long, 2], [2, 2 + long]].forEach(([u, v], k) => { uv.writeFloatLE((x + u) / width, 4 + t * 24 + k * 8); uv.writeFloatLE((y + v) / width, 8 + t * 24 + k * 8); });
        const p = [0, 1, 2].map((k) => [0, 4, 8].map((c) => b.readFloatLE(96 + t * 50 + k * 12 + c)));
        for (let v = 0; v < size; v++) {
            for (let u = 0; u < size; u++) {
                const [r, s] = [(u - 1.5) / long, (v - 1.5) / long], at = [0, 1, 2].map((c) => p[0][c] * (1 - r - s) + p[1][c] * r + p[2][c] * s);
                dots[(y + v) * (width + 1) + 1 + x + u] = value(...at);
            }
        }
    }
    const chunk = (name, data) => {
        const all = Buffer.concat([Buffer.from(name), data]), out = Buffer.alloc(all.length + 8);
        out.writeUInt32BE(data.length, 0);
        all.copy(out, 4);
        out.writeUInt32BE(crc32(all), out.length - 4);
        return out;
    };
    const head = Buffer.alloc(13);
    head.writeUInt32BE(width, 0);
    head.writeUInt32BE(width, 4);
    head[8] = 8;
    const about = Buffer.from(`Description\0${JSON.stringify(fields)}`);
    await writeFile(file.replace(/stl$/, "uv"), uv);
    await writeFile(file.replace(/stl$/, "png"), Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "latin1"), chunk("IHDR", head), chunk("tEXt", about), chunk("IDAT", deflateSync(dots)), chunk("IEND", Buffer.alloc(0))]));
}

/** What `CuraEngine slice -r` reads. `models`: a file, or `[{ file, x, y }]`. Changes are for the printer, for an extruder
 *  (`1:setting`) or for a model (`m0:setting`), and the printer can say how many extruders it has: `name,nozzles=2`.
 *  `order`: the numbers of the models as the engine is to find them */
export async function settings({ cli, folder }, models, printer, changes = {}, order) {
    const set = Object.entries(changes).flatMap(([k, v]) => ["-s", `${k}=${v}`]), list = Array.isArray(models) ? models : [{ file: models }];
    const all = JSON.parse(execFileSync(cli, ["resolve", data, printer, ...set], { maxBuffer: 1e8 })), out = {};
    // The engine cuts numbers to six decimals unless they come as text.
    const text = (m) => Object.fromEntries(Object.entries(m || {}).map(([k, v]) => [k, typeof v === "number" ? String(v) : v ?? ""]));
    for (const k in all) if (!k.startsWith("object.")) out[k] = text(all[k]);
    // A model asks its extruder first.
    for (const k in out) if (k !== "limit_to_extruder") out[k].center_object = true;
    const mesh_rotation_matrix = "[[1,0,0],[0,1,0],[0,0,1]]";
    for (const [i, { file, x = 0, y = 0, z = 0 }] of list.entries()) {
        const name = `m${order ? order[i] : i}`;
        for (const end of ["stl", "uv", "png"]) {
            const [from, to] = [file.replace(/stl$/, end), join(folder, `${name}.${end}`)];
            await rm(to, { force: true });
            await copyFile(from, to).catch((e) => { if (end === "stl") throw e; });
        }
        out[`${name}.stl`] = { extruder_nr: "0", ...text(all[`object.${i}`]), mesh_rotation_matrix, center_object: true, mesh_position_x: String(x), mesh_position_y: String(y), mesh_position_z: String(z) };
    }
    const json = join(folder, "settings.json");
    await writeFile(json, JSON.stringify(out));
    return json;
}

/** How long CuraEngine takes at best, and the G-code of each run */
export async function original({ engine, cli, folder }, model, printer, changes = {}, { times = 3, args = [] } = {}) {
    const json = await settings({ cli, folder }, model, printer, changes), out = join(folder, "original.gcode");
    let what = ["-r", json];
    const { global, limit_to_extruder: _, ...rest } = JSON.parse(await readFile(json)), names = Object.keys(rest).filter((k) => k.endsWith(".stl"));
    if (names.length > 1) {
        // From such a file it takes the settings of the last model for all of them, but not from the command line.
        const say = (m) => Object.entries(m).flatMap(([k, v]) => ["-s", `${k}=${v === true ? "True" : v === false ? "False" : typeof v === "string" ? v : JSON.stringify(v)}`]);
        what = say(global);
        for (const k in rest) if (!names.includes(k)) what.push(`-e${k.split(".")[1]}`, ...say(rest[k]));
        for (const n of names) what.push(`-e${rest[n].extruder_nr}`, "-l", join(folder, n), ...say(rest[n]));
    }
    // It looks for the paint of a model in the folder that it is started from.
    const took = [], gcodes = [];
    for (let i = 0; i < times; i++) {
        const start = performance.now(), r = spawnSync(engine, ["slice", ...args, ...what, "-o", out], { encoding: "utf8", cwd: folder });
        if (r.status) throw new Error(`CuraEngine: ${r.stderr.slice(-2000)} ${r.error}`);
        took.push(performance.now() - start);
        gcodes.push(await readFile(out, "utf8"));
    }
    return { best: Math.min(...took), gcodes };
}
