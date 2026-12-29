// Slices for several printers at once, and for each of them alone, and compares the files to the byte:
//   node prusa/test/same.mjs <program> <printers> <folder> [from-to]
// Printers, settings, models and their places are taken at random, and are the same for the same number.
import { execFile } from "node:child_process";
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { calls, dice, models, random } from "./cases.mjs";

const [program, data, folder] = process.argv.slice(2, 5).map((p) => resolve(p)), [from, to] = (process.argv[5] || "1-12").split("-").map(Number);
const all = models(join(folder, "models"));
const run = (list, at) => new Promise((ok) => {
    writeFile(join(at, "calls.json"), JSON.stringify(list)).then(() => execFile("faketime", ["-f", "2026-01-01 00:00:00", program, "run", join(at, "calls.json"), at],
        { maxBuffer: 1 << 26, env: { ...process.env, FAKETIME_DONT_FAKE_MONOTONIC: "1" } }, (error, out, err) => ok(`${out}${err}`.trim())));
});
let bad = 0, files = 0;
for (let n = from; n <= to; n++) {
    const d = dice(n + 7000), some = Array.from({ length: d.of([2, 3, 5]) }, (_, i) => random(n * 100 + i, data)[1]), [first] = some, each = d.odds(0.3);
    // Most sets have the same layers all through, as only then there is work that several of them can use.
    if (d.odds(0.7)) for (const one of some) one.changes = { ...one.changes, ...(d.odds(0.4) && first.changes), layer_height: "0.2", first_layer_height: "0.2" };
    const setup = ({ printer, choose, changes }) => ({ printer, nozzles: [choose], changes });
    // Everybody prints what the first one does, where it does.
    const with_ = (one) => ({ ...one, objects: first.objects, each });
    const at = join(folder, "together");
    await rm(at, { recursive: true, force: true });
    await mkdir(at, { recursive: true });
    const said = await run(calls(data, all, { ...with_(first), others: some.slice(1).map(setup) }), at), made = JSON.parse(await readFile(join(at, "slice.json"), "utf8").catch(() => '{"files":[]}')).files;
    const wrong = [];
    let same = 0;
    for (const [k, one] of some.entries()) {
        const alone = join(folder, "alone");
        await rm(alone, { recursive: true, force: true });
        await mkdir(alone, { recursive: true });
        await run(calls(data, all, with_(one)), alone);
        const its = JSON.parse(await readFile(join(alone, "slice.json"), "utf8").catch(() => '{"files":[]}')).files, mine = made.filter((f) => f.printer === k);
        // One that cannot be sliced stops only its own files, unless it is the first of all.
        if (!made.length) continue;
        for (const [i, f] of mine.entries()) {
            const g = its.find((o) => o.title === f.title && JSON.stringify(o.objects) === JSON.stringify(f.objects));
            if (f.error || !g || g.error) { if (!f.error !== !(g?.error || !its.length)) wrong.push(`${one.printer} ${i}: ${f.error || "made"}, alone ${g?.error || "made"}`); continue; }
            const [a, b] = await Promise.all([readFile(join(at, `${f.file}.gcode`)), readFile(join(alone, `${g.file}.gcode`))]);
            if (a.equals(b)) same++; else wrong.push(`${one.printer} ${i}: ${a.length} and ${b.length} bytes`);
        }
    }
    files += same;
    if (wrong.length) bad++;
    console.log(`${n}: ${some.map((s) => s.printer).join(", ")}${each ? ", a file for each model" : ""}: ${wrong.length ? `DIFFERENT ${wrong.join("; ")}` : same ? `${same} files the same as alone` : said.split("\n").at(-1).slice(0, 120)}`);
}
console.log(`${files} files the same as alone, ${bad} sets with a difference`);
process.exitCode = bad ? 1 : 0;
