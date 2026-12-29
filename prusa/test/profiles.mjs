// Holds the settings that a printer comes with, put together from its profiles, against what PrusaSlicer makes of them:
//   node prusa/test/profiles.mjs <original prusa-slicer> <resources/profiles> <our prusa-cli> <printers> [part of a name]
import { execFile } from "node:child_process";
import { copyFile, mkdir, mkdtemp, readdir, readFile, writeFile } from "node:fs/promises";
import { cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [original, profiles, ours, data] = process.argv.slice(2, 6).map((p) => resolve(p)), only = process.argv[6] || "";
const folder = await mkdtemp(join(tmpdir(), "profiles-")), run = (p, a) => new Promise((ok) => { execFile(p, a, { maxBuffer: 1 << 26 }, (e, out, err) => ok(`${out}${err}`)); });
// A folder of settings for each maker, as the original reads all that are in it each time
const homes = new Map();
for (const f of await readdir(profiles)) {
    if (!f.endsWith(".ini")) continue;
    const home = join(folder, f.slice(0, -4)), text = await readFile(join(profiles, f), "utf8"), name = /^name *= *(.*)$/m.exec(text)?.[1].trim();
    await mkdir(join(home, "vendor"), { recursive: true });
    // Only printers and filaments that somebody has picked in the window can be used, so all of them are.
    const models = [...text.matchAll(/^\[printer_model:(.*?)\]([^[]*)/gm)].map(([, id, body]) => `model:${id} = ${/^variants *= *(.*)$/m.exec(body)[1].split(";").map((v) => `"${v.trim()}"`).join(";")}`);
    const filaments = [...text.matchAll(/^\[filament:([^*].*?)\]/gm)].map(([, n]) => `${n} = 1`);
    await writeFile(join(home, "PrusaSlicer.ini"), `version = 2.9.8\nno_defaults = 1\n\n[filaments]\n${filaments.join("\n")}\n\n[vendor:${f.slice(0, -4)}]\n${models.join("\n")}\n`);
    await copyFile(join(profiles, f), join(home, "vendor", f));
    homes.set(name, home);
}
const settings = async (file) => new Map((await readFile(file, "utf8").catch(() => "")).split("\n").filter((l) => l.includes(" = ") && !l.startsWith("#")).map((l) => [l.slice(0, l.indexOf(" = ")), l.slice(l.indexOf(" = ") + 3)]));
const printers = JSON.parse(await readFile(join(data, "printers.json"), "utf8")).filter((p) => p.id.includes(only)), left = [...printers];
let same = 0, bad = 0, other = 0;
await Promise.all(Array.from({ length: cpus().length }, async (_, lane) => {
    for (let p; (p = left.shift());) {
        const file = join(data, "printers", `${p.id}.json`), printer = JSON.parse(await readFile(file, "utf8")), v = printer.variants[printer.usual || 0];
        const theirs = join(folder, `${lane}.ini`), mine = join(folder, `${lane}-ours.ini`);
        await Promise.all([writeFile(theirs, ""), writeFile(mine, "")]);
        const said = await run(original, ["--datadir", homes.get(p.maker) || "", "--printer-profile", v.name, "--print-profile", v.print, "--material-profile", v.filament, "--save", theirs]);
        const says = await run(ours, ["resolve", file, mine, v.name, v.print, v.filament]);
        const [a, b] = await Promise.all([settings(theirs), settings(mine)]);
        if (!a.size) { other++; console.log(`${p.id}: the original says ${said.trim().split("\n").at(-1).slice(0, 200)}`); continue; }
        // Its command line leaves the volumes to purge as they were for the printer that it had before. The window works them out anew.
        const wrong = [...a].filter(([k, x]) => k !== "wiping_volumes_matrix" && b.get(k) !== x);
        if (!wrong.length) { same++; continue; }
        bad++;
        console.log(`${p.id}: ${b.size ? wrong.slice(0, 6).map(([k, x]) => `${k} ${x.slice(0, 40)} / ${b.get(k)?.slice(0, 40)}`).join("; ") : says.trim()}`);
    }
}));
console.log(`${same} printers with the same settings, ${bad} with others, ${other} that the original does not put together`);
process.exitCode = bad ? 1 : 0;
