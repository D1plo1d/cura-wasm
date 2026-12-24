// The G-code of the app in a browser against that of the command line, which has to be the same to the byte:
//   node web/test/same.mjs <cura-cli> [model.stl]
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rename, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { launch } from "./browser.mjs";
import { bench } from "./bench.mjs";
import { data, settings } from "./original.mjs";
import { samplePart, toStl } from "../src/sample.js";

process.env.PORT ||= "0";
const { server } = await import("../serve.mjs");
const cli = resolve(process.argv[2]), folder = await mkdtemp(join(tmpdir(), "same-"));
const model = process.argv[3] || join(folder, "m.stl"), out = join(folder, "out.gcode");
if (!process.argv[3]) await writeFile(model, Buffer.from(toStl(samplePart())));
const cases = [
    ["creality_ender3", {}],
    ["ultimaker_s5", { support_enable: true, support_structure: "normal", infill_pattern: "gyroid" }],
    ["creality_ender3", { support_enable: true, support_structure: "tree", infill_pattern: "cubic" }],
    ["prusa_i3", { adhesion_type: "raft", infill_pattern: "cross_3d", magic_fuzzy_skin_enabled: true }],
    ["creality_ender3", { infill_pattern: "lightning", ironing_enabled: true, adaptive_layer_height_enabled: true }],
];
const plain = (g) => g.split("\n").filter((l) => !/^;(MESH|SLICE_UUID):/.test(l));
let bad = 0;
const browser = await launch();
for (const [printer, changes] of cases) {
    const { gcode, runs } = await bench(browser, `http://localhost:${server.address().port}/`, model, printer, { changes, times: 1 });
    execFileSync(cli, ["slice", data, printer, out, model, ...Object.entries(changes).flatMap(([k, v]) => ["-s", `${k}=${v}`])]);
    const [a, b] = [plain(gcode), plain(await readFile(out, "utf8"))], at = a.findIndex((l, i) => l !== b[i]);
    const same = at < 0 && a.length === b.length;
    if (!same) bad++;
    console.log(same ? "same" : `line ${at + 1} of ${a.length}: ${a[at]} / ${b[at]}`, printer, JSON.stringify(changes), `${runs[0]} ms`);
}
await browser.close();
server.close();
// Several printers at once get what each would get alone, and all of it comes out of the small file again.
const files = [];
for (const printer of ["creality_ender3", "prusa_i3_mk3", "sovol_sv06"]) {
    files.push(join(folder, `${printer}.json`));
    await rename(await settings({ cli, folder }, model, printer, { support_enable: true }), files.at(-1));
}
for (const how of [[], ["-s", "alike=1"], ["-s", "alike=1", "-s", "unchecked=1"]]) {
    const said = execFileSync(cli, ["many", ...files, ...how], { encoding: "utf8" });
    const right = how.includes("unchecked=1") ? /3: .* 3 right/.test(said) : said.includes(", 0 with differences");
    if (!right) bad++;
    console.log(right ? "same" : "wrong", said.trim());
}
process.exit(bad ? 1 : 0);
