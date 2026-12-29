// Two filaments through one nozzle on a belt: the tower that cleans it there is our own, as Cura knows no belts. Reads the
// G-code and checks that enough comes out on it after each change, and that every line lies on the belt or on another:
//   node web/test/belt.mjs <cura-cli>
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { toStl } from "../src/sample.js";
import { data } from "./original.mjs";

const cli = resolve(process.argv[2]), folder = await mkdtemp(join(tmpdir(), "belt-")), own = join(folder, "data");
// The printer with as many nozzles as there are filaments, as an app has it that knows of a changer
await mkdir(join(own, "printers"), { recursive: true });
for (const f of ["base.json", "materials.json"]) await writeFile(join(own, f), await readFile(join(data, f)));
const printer = JSON.parse(await readFile(join(data, "printers/belt_base.json")));
while (printer.trains.length < 4) printer.trains.push({ ...printer.trains[0], extruder_nr: { default_value: printer.trains.length } });
await writeFile(join(own, "printers/belt_base.json"), JSON.stringify(printer));
const corner = (x, deep) => (i) => [i & 1 ? x + 20 : x, i & 2 ? deep : 0, i & 4 ? 10 : 0];
const box = (x, deep) => Buffer.from(toStl(new Float32Array([[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]].flatMap(([a, b, c, d]) => [a, b, c, a, c, d]).flatMap(corner(x, deep)))));

const LAYER = 0.2, VOLUME = 140, STEP = 0.15;
/** All that is laid down, by layer, in the layer's own place: across, and up from the belt */
function read(gcode) {
    const layers = [];
    let [x, y, e, tool, type] = [0, 0, 0, 0, ""];
    for (const l of gcode.split("\n")) {
        if (l.startsWith(";LAYER:")) layers.push([]);
        else if (l.startsWith(";TYPE:")) type = l.slice(6);
        else if (/^T\d/.test(l)) tool = +l.slice(1);
        const words = /^G(?:0|1|92) ([^;]*)/.exec(l)?.[1].split(" ").map((w) => [w[0], +w.slice(1)]);
        if (!words) continue;
        const to = Object.fromEntries(words), was = [x, y, e];
        if (l.startsWith("G92")) { e = to.E ?? e; continue; }
        [x, y, e] = [to.X ?? x, to.Y ?? y, to.E ?? e];
        if (layers.length && e > was[2] && (x !== was[0] || y !== was[1])) layers.at(-1).push({ from: [was[0], was[1]], to: [x, y], volume: (e - was[2]) * Math.PI * (1.75 / 2) ** 2, tool, tower: type === "PRIME-TOWER" });
    }
    return layers;
}
const spots = ({ from, to }) => {
    const n = Math.max(1, Math.ceil(Math.hypot(to[0] - from[0], to[1] - from[1]) / STEP));
    return Array.from({ length: n + 1 }, (_, i) => [0, 1].map((k) => from[k] + (to[k] - from[k]) * i / n));
};
function check(gcode) {
    const layers = read(gcode);
    let [tool, given, fresh, least, longest, changes] = [null, 0, false, Infinity, 0, 0];
    let below = new Set();
    const cell = ([x, y]) => [Math.round(x / STEP), Math.round(y / STEP)];
    for (const lines of layers) {
        for (const l of lines) {
            if (l.tool !== tool) { if (tool !== null) { fresh = true; changes += 1; } tool = l.tool; given = 0; }
            if (!fresh) continue;
            if (l.tower) given += l.volume; else { least = Math.min(least, given); fresh = false; }
        }
        // Lines that go on are one. In between they may be bridges.
        let way = 0, end = null;
        for (const l of lines.filter((l) => l.tower)) {
            if (end && Math.hypot(l.from[0] - end[0], l.from[1] - end[1]) > 0.01) way = 0;
            end = l.to;
            for (const p of spots(l)) {
                const [x, y] = cell(p);
                let held = p[1] < 0.45;
                for (let i = -2; i <= 2 && !held; i++) for (let j = -2; j <= 2 && !held; j++) held = below.has(`${x + i} ${y + j}`);
                way = held ? 0 : way + STEP;
                longest = Math.max(longest, way);
            }
        }
        // The belt lies as much lower on the next layer as that is thick, at 45°.
        if (lines.length) below = new Set(lines.flatMap(spots).map(([x, y]) => cell([x, y + LAYER]).join(" ")));
    }
    return { layers: layers.length, changes, least, longest };
}

let bad = 0;
// The second box may end where its filament is the last of a layer, and then the next one begins with a change.
for (const [count, deep] of [[2, 30], [2, 20], [2, 20.3], [4, 30]]) {
    const size = Math.ceil(Math.sqrt(8 * count * VOLUME / Math.PI / LAYER));
    const changes = { "m0:extruder_nr": 0, "m1:extruder_nr": count - 1, layer_height: LAYER, prime_tower_enable: true, prime_tower_size: size, prime_tower_min_volume: VOLUME, prime_tower_position_x: size + 10,
        machine_extruders_share_nozzle: true, machine_extruders_share_heater: true, switch_extruder_retraction_amount: 0 };
    const sent = JSON.parse(execFileSync(cli, ["resolve", own, `belt_base,nozzles=${count}`, ...Object.entries(changes).flatMap(([k, v]) => ["-s", `${k}=${v}`])], { encoding: "utf8", maxBuffer: 1 << 28 })), job = {};
    for (const [k, v] of Object.entries(sent)) if (!k.startsWith("object.")) job[k] = v;
    for (const k of [0, 1]) {
        await writeFile(join(folder, `${k}.stl`), box(20 * k, k ? deep : 30));
        job[`${k}.stl`] = { ...sent[`object.${k}`], mesh_position_x: 0, mesh_position_y: 80, mesh_position_z: 0 };
    }
    await writeFile(join(folder, "job.json"), JSON.stringify(job));
    execFileSync(cli, ["run", join(folder, "job.json"), join(folder, "out.gcode")]);
    const { layers, changes: times, least, longest } = check(await readFile(join(folder, "out.gcode"), "utf8"));
    const good = times > 100 && least >= VOLUME && longest < 6;
    if (!good) bad++;
    console.log(good ? "good" : "wrong", `${count} filaments, ${deep} mm of the last, tower ${size} mm: ${layers} layers, ${times} changes, at least ${least.toFixed(1)} mm³ after each, no line further than ${longest.toFixed(1)} mm through the air`);
}
process.exit(bad ? 1 : 0);
