// Holds our G-code against that of PrusaSlicer itself, byte by byte:
//   node prusa/test/exact.mjs <original prusa-slicer> <printers> <folder> [--ours program ..] [--steady program] [--random from-to] [--only text]
// The clock stands still for all of them (faketime), as the G-code says when it was made. A few things come out differently
// each time in the original, most of them only with several threads, so it has one here. `--steady` is the original with only
// prusa/patches/same-each-time.patch, to compare those too.
// Each print goes to the original as a project file that the first program of ours has written. In that, corners of models lose a
// little of their last digit, so the same program slices the project's models too, and that is what has to be the same. Further
// programs, such as prusa/test/wasm.mjs, get the calls of the page like the first, and are held against that one.
// ORIGINAL= is where the original's files are kept, to take them from there the next time. OUT=file.md gets a table.
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFile, copyFile, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { join, resolve } from "node:path";
import { calls, cases, models, random } from "./cases.mjs";

const args = process.argv.slice(2), plain = [], ours = [];
let from = 0, to = -1, only = "", steady = "";
for (let i = 0; i < args.length; i++) {
    if (args[i] === "--ours") ours.push(args[++i].split(" "));
    else if (args[i] === "--random") [from, to] = args[++i].split("-").map(Number);
    else if (args[i] === "--steady") steady = resolve(args[++i]);
    else if (args[i] === "--only") only = args[++i];
    else plain.push(resolve(args[i]));
}
const [original, data, folder] = plain, kept = process.env.ORIGINAL && resolve(process.env.ORIGINAL);
const all = models(join(folder, "models"));
if (kept) await mkdir(kept, { recursive: true });

const run = (program, args) => new Promise((ok) => {
    execFile("faketime", ["-f", "2026-01-01 00:00:00", program, ...args], { env: { ...process.env, READ: "1", FAKETIME_DONT_FAKE_MONOTONIC: "1" }, maxBuffer: 1 << 28, timeout: 900000 }, (error, out, err) => ok({ bad: !!error, said: `${out}${err}`.trim() }));
});
const body = (file) => readFile(file).catch(() => null);
/** What is different, in a few words */
function difference(a, b) {
    if (!a || !b) return a ? "ours made nothing" : "only ours made something";
    if (a.equals(b)) return "";
    if (a.subarray(0, 4).toString() === "GCDE") return "different";
    const [x, y] = [a, b].map((t) => t.toString().split("\n"));
    let other = 0, first = -1;
    for (let i = 0; i < Math.max(x.length, y.length); i++) if (x[i] !== y[i]) { other++; if (first < 0) first = i; }
    return `${other} of ${x.length} lines, first ${first + 1}: ${String(x[first]).slice(0, 60)} / ${String(y[first]).slice(0, 60)}`;
}

const list = [...cases, ...Array.from({ length: to - from + 1 }, (_, i) => random(from + i, data))].filter(([name]) => name.includes(only));
const rows = [];
let bad = 0, same = 0, steadied = 0, refused = 0;
for (const [i, [name, one]] of list.entries()) {
    const at = join(folder, "work");
    await rm(at, { recursive: true, force: true });
    await mkdir(at, { recursive: true });
    await writeFile(join(at, "calls.json"), JSON.stringify(calls(data, all, one)));
    const made = await run(ours[0][0], [...ours[0].slice(1), "run", join(at, "calls.json"), at]);
    if (!existsSync(join(at, "0.3mf"))) {
        // Settings that contradict each other never get as far as a project.
        refused++;
        console.log(`${i + 1}/${list.length} ${name}: refused, ${made.said.split("\n").at(-1).slice(0, 160)}`);
        continue;
    }
    const project = join(at, "0.3mf"), name0 = createHash("md5").update(await readFile(project)).digest("hex");
    /** What the original makes of it, and what it says */
    const ask = async (program, kind) => {
        const theirs = join(at, `${kind}.gcode`), key = kept && join(kept, `${name0}.${kind}`);
        if (key && existsSync(key)) { await copyFile(key, theirs); return [await body(key), ""]; }
        if (key && existsSync(`${key}.no`)) return [null, await readFile(`${key}.no`, "utf8")];
        const said = (await run(program, ["-g", "--threads", "1", "--dont-arrange", "--no-ensure-on-bed", "-o", theirs, project])).said.split("\n").slice(-4).join(" ").slice(0, 300), a = await body(theirs);
        if (key) await (a ? writeFile(key, a) : writeFile(`${key}.no`, said));
        return [a, said];
    };
    const [a, said] = await ask(original, "original"), results = [];
    let again, varies = false, outside = 0;
    for (const [k, [program, ...more]] of ours.entries()) {
        const to = join(at, `ours${k}`);
        if (k) await mkdir(to);
        const r = k ? await run(program, [...more, "run", join(at, "calls.json"), to]) : made, b = await body(k ? join(to, "0.gcode") : join(at, "0.read.gcode"));
        if (k) {
            const mine = await body(join(at, "0.gcode"));
            results.push(mine || b ? difference(mine, b) + (b ? "" : `: ${r.said.slice(-160)}`) : "");
            continue;
        }
        // The original's command line prints beside the bed too. Its window does not, and nor do we.
        if (!b && r.said.includes("too large for this printer")) { outside++; results.push(""); continue; }
        let what = a || b ? difference(a, b) + (b ? "" : `: ${r.said.slice(-160)}`) : "";
        if (what && a && b && steady) {
            again ??= (await ask(steady, "steady"))[0];
            if (!difference(again, b)) what = "", varies = true;
        }
        results.push(what);
    }
    const wrong = results.some(Boolean);
    if (wrong) bad++; else if (outside) refused++; else if (varies) steadied++; else if (a) same++; else refused++;
    const what = wrong ? results.map((r) => r || "same").join(" | ") : outside ? "beside the bed" : varies ? "same as the steady original" : a ? "same" : `both refuse: ${said.slice(0, 100)}`;
    rows.push(`| ${name} | ${one.printer} | ${a ? `${(a.length / 1e6).toFixed(1)} MB` : ""} | ${what} |`);
    console.log(`${i + 1}/${list.length} ${name}, ${one.printer}: ${what}`);
}
const end = `${same} the same to the byte, ${steadied} the same once the original is the same each time, ${bad} different, ${refused} that cannot be sliced`;
console.log(end);
if (process.env.OUT) await appendFile(process.env.OUT, ["| Print | Printer | | |", "|---|---|---|---|", ...rows, "", end, ""].join("\n"));
process.exitCode = bad ? 1 : 0;
