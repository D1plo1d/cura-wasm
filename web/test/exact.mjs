// Holds our G-code against that of Cura's own engine, line by line:
//   node web/test/exact.mjs <CuraEngine> <cura-cli> [models folder]
// The original starts some loops at another corner from run to run (see docs/cura-quirks.md), so a few layers may differ.
import { execFileSync } from "node:child_process";
import { appendFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { samplePart, toStl } from "../src/sample.js";
import { common, data, original } from "./original.mjs";

const [engine, cli, folder = join(tmpdir(), "cura-models")] = process.argv.slice(2).map((p) => resolve(p));
await mkdir(folder, { recursive: true });
const sample = join(folder, "sample.stl");
await writeFile(sample, Buffer.from(toStl(samplePart())));
const [bunny, armadillo] = [await common(folder, "stanford-bunny", 40), await common(folder, "armadillo", 50)];
const cases = [
    ["Sample part", sample, "creality_ender3"],
    ["Sample part", sample, "ultimaker_s5", { support_enable: true }],
    ["Stanford bunny", bunny, "prusa_i3", { infill_pattern: "gyroid", adhesion_type: "brim" }],
    ["Stanford bunny", bunny, "creality_ender3", { adhesion_type: "raft", infill_pattern: "cubicsubdiv", remove_empty_first_layers: false }],
    ["Stanford bunny", bunny, "creality_ender3", { magic_spiralize: true }],
    ["Armadillo", armadillo, "creality_ender3", { support_enable: true, support_interface_enable: true }],
];

/** Lines of the header and of each layer, with E as what each line adds */
function layers(gcode) {
    const all = [[]];
    let e = 0;
    for (const l of gcode.split("\n")) {
        if (l.startsWith(";LAYER:")) all.push([]);
        if (/^;(TIME|MESH|SLICE_UUID|Filament used|Generated)|BUILD_DATE/.test(l)) continue;
        const m = /^G[01] .*?E(-?[\d.]+)/.exec(l), reset = /^G92 E(-?[\d.]+)/.exec(l);
        all.at(-1).push([m ? l.replace(/E-?[\d.]+/, "E") : l, m ? +m[1] - e : 0]);
        if (m || reset) e = +(m || reset)[1];
    }
    return all;
}
/** How many layers are the same. The last digit of E depends on all that came before. */
const same = (a, b) => a.filter((x, i) => x.length === b[i]?.length && x.every(([l, e], j) => l === b[i][j][0] && Math.abs(e - b[i][j][1]) < 3e-5)).length;

const rows = [];
let bad = 0;
for (const [name, model, printer, changes = {}] of cases) {
    const set = Object.entries(changes).flatMap(([k, v]) => ["-s", `${k}=${v}`]), out = join(folder, "ours.gcode");
    const [a, b] = (await original({ engine, cli, folder }, model, printer, changes, { times: 2 })).gcodes.map(layers);
    execFileSync(cli, ["slice", data, printer, out, model, ...set]);
    const ours = layers(await readFile(out, "utf8"));
    const [us, itself] = [Math.max(same(a, ours), same(b, ours)), same(a, b)];
    if (ours.length !== a.length || us < 0.9 * a.length) bad++;
    rows.push(`| ${name} | ${printer} | ${set.filter((s) => s !== "-s").join(", ")} | ${us} of ${a.length} | ${itself} |`);
    console.log(rows.at(-1));
}
const table = ["Parts of the G-code (the start and each layer) that are the same, line by line:", "",
    "| Model | Printer | Changes | ours and CuraEngine's | two runs of CuraEngine |", "|---|---|---|---|---|", ...rows, ""].join("\n");
if (process.env.GITHUB_STEP_SUMMARY) await appendFile(process.env.GITHUB_STEP_SUMMARY, table);
if (process.env.OUT) await writeFile(process.env.OUT, table);
if (bad) throw new Error(`${bad} of ${cases.length} differ from the original in more than a tenth of their layers.`);
