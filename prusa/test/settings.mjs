// All printers with random choices and changes, and what the settings screen shows of them. For a program built with -DCOMPARE=ON,
// which makes the settings with Rust and with the C++, and says where they differ:
//   node prusa/test/settings.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { samplePart, toStl } from "../../web/src/sample.js";
import { dice } from "./cases.mjs";
const [program, data, to] = process.argv.slice(2, 5).map((p) => resolve(p)), [from, last] = (process.argv[5] || "1-300").split("-").map(Number);
const known = JSON.parse(readFileSync(new URL("../../crates/prusa-fast/src/options.json", import.meta.url), "utf8")).options.filter((o) => o.all && !o.resin);
const files = readdirSync(`${data}/printers`).filter((f) => f.endsWith(".json")).sort();
mkdirSync(to, { recursive: true });
writeFileSync(`${to}/a.stl`, Buffer.from(toStl(samplePart())));
const odd = ["", "nil", " 7", "1.50", "+3", "1e3", "-0", "50%", "0.4,0.6", "abc", "1x2,3x4", "a;b", "\"q\" ; c", "back\\slash\nline", "partial", "0,", "-1", "99999", ".5", "0.0000123", "1234567.8"];
let bad = 0, calls = 0;
for (let seed = from; seed <= last; seed++) {
    const any = dice(seed).next, pick = (l) => l[Math.floor(any() * l.length)], file = `${data}/printers/${files[(seed - 1) % files.length]}`;
    const printer = JSON.parse(readFileSync(file, "utf8")), named = (l) => pick(l).name;
    const change = (o) => {
        const way = any();
        if (way < 0.1) return pick(odd);
        if (o.names && way < 0.8) return pick(Object.keys(o.names));
        const kind = o.type & 0x3fff, n = Math.round((any() ** 3) * 1000) / pick([1, 10, 100, 1000]);
        if (kind === 8) return pick([true, false, "1", "0"]);
        if (kind === 3) return pick(["G28 ; home\nG1 Z5", "plain", "", "a b", "x;y"]);
        const one = kind === 2 ? Math.round(n) : kind === 5 && any() < 0.5 ? `${n}%` : n;
        return o.type & 0x4000 && any() < 0.4 ? `${one},${one}` : pick([one, String(one)]);
    };
    const changes = (count) => Object.fromEntries(Array.from({ length: Math.floor(any() * count) }, () => pick(known)).map((o) => [o.key, change(o)]));
    const list = [["printer", { file }], ["describe", {}]], variant = pick(printer.variants), n = 1 + Math.floor(any() * Math.min(5, variant.nozzles || 1));
    list.push(["choose", { variant: variant.name }], ["nozzles", n]);
    for (let k = 0; k < n; k++) list.push(["choose", { nozzle: k, quality: named(printer.prints), material: named(printer.filaments) }], ["nozzleChanges", { nozzle: k, changes: changes(4) }]);
    list.push(["changes", changes(6)], ["describe", {}], ["describe", { nozzle: Math.floor(any() * n) }], ["describe", { object: { nozzle: 0, own: changes(5) } }], ["printers", ["layer_height"]]);
    // With START=1 the program only starts a print, which is enough to see whether it would be refused for the same reasons.
    if (process.env.START) list.push(["add", { name: "a.stl", file: `${to}/a.stl` }], ["slice", { objects: [{ model: 1, name: "a", place: [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], nozzle: Math.floor(any() * n), own: changes(3) }] }]);
    // One that cannot be is the end of a run, so each has its own.
    const until = list.map((c, i) => ["describe", "printers", "slice"].includes(c[0]) ? i : -1).filter((i) => i > 0);
    for (const i of until) {
        writeFileSync(`${to}/calls.json`, JSON.stringify([...list.slice(0, i).filter((c) => c[0] !== "describe"), list[i]]));
        const r = spawnSync(program, ["run", `${to}/calls.json`, to], { encoding: "utf8", maxBuffer: 1 << 28 });
        calls++;
        if (r.status > 1 || r.status === null || /something else|panick/.test(r.stderr)) { bad++; console.log(`${seed} ${files[(seed - 1) % files.length]} ${JSON.stringify(list[i]).slice(0, 200)}\n${(r.stdout + r.stderr).slice(0, 1500)}`); }
        else if (process.env.TELL && r.status) console.log(seed, r.stderr.trim().slice(0, 200));
    }
}
console.log(`${calls} calls, ${bad} bad`);
process.exit(bad ? 1 : 0);
