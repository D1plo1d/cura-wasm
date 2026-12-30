// Layers as thick as somebody has said: each ends where it should, and as much is laid down as the model holds.
//   node web/test/layers.mjs <cura-cli>
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { toStl } from "../src/sample.js";

const cli = resolve(process.argv[2]), data = resolve("web/dist/data"), folder = await mkdtemp(join(tmpdir(), "layers-"));
const corner = (i) => [i & 1 ? 20 : 0, i & 2 ? 20 : 0, i & 4 ? 6 : 0];
const box = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]].flatMap(([a, b, c, d]) => [a, b, c, a, c, d]).flatMap(corner);
const model = join(folder, "box.stl"), out = join(folder, "out.gcode");
await writeFile(model, Buffer.from(toStl(Float32Array.from(box))));
const slice = async (...more) => {
    execFileSync(cli, ["slice", data, "creality_ender3", out, model, "-s", "adhesion_type=none", "-s", "layer_height=0.2", "-s", "layer_height_0=0.2", "-s", "infill_sparse_density=100", ...more]);
    const tops = new Map();
    let [z, e, kind, much, layer] = [0, 0, "", 0, -1];
    for (const l of (await readFile(out, "utf8")).split("\n")) {
        if (l.startsWith(";LAYER:")) layer = Number(l.slice(7));
        if (l.startsWith(";TYPE:")) kind = l.slice(6);
        const at = (a) => { const m = new RegExp(`^G[01] .*${a}(-?[\\d.]+)`).exec(l); return m && Number(m[1]); };
        if (l.startsWith("G92 E")) e = Number(l.slice(5));
        z = at("Z") ?? z;
        const to = at("E");
        if (to !== null) {
            if (to > e && /X|Y/.test(l) && /WALL|SKIN|FILL/.test(kind)) { much += to - e; tops.set(layer, z); }
            e = to;
        }
    }
    return { tops: [...tops.values()], much: much * Math.PI * 0.875 ** 2 };
};
const want = [0.08, 0.08, 0.12, 0.28, 0.28, 0.2, 0.1, 0.1], usual = await slice(), own = await slice("-l", want.join());
let bad = 0;
const check = (ok, what) => { if (!ok) bad++; console.log(ok ? "good" : "BAD ", what); };
let z = 0.2;
const tops = [z, ...want.map((h) => (z += h))];
while (z + 0.1 < 6) tops.push(z += 0.2);
check(own.tops.length === tops.length && own.tops.every((v, i) => Math.abs(v - tops[i]) < 0.0011), `${own.tops.length} layers end where they should: ${own.tops.slice(0, 11).join(" ")}`);
check(Math.abs(own.much / usual.much - 1) < 0.02, `as much is laid down as with even layers: ${own.much.toFixed(0)} and ${usual.much.toFixed(0)} mm³`);
process.exit(bad ? 1 : 0);
