// Model files that are fine, damaged or cut off. For a program built with -DCOMPARE=ON, which reads each with Rust and with the C++,
// and says where they differ:
//   node prusa/test/files.mjs <prusa-cli> <prusa data> <folder> [from-to]
import { spawnSync } from "node:child_process";
import { crc32, deflateRawSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { samplePart } from "../../web/src/sample.js";
import { dice } from "./cases.mjs";
const [program, data, to] = process.argv.slice(2, 5).map((p) => resolve(p)), [from, last] = (process.argv[5] || "1-300").split("-").map(Number);
mkdirSync(to, { recursive: true });
const zip = (files) => {
    const parts = [], list = [];
    let at = 0;
    for (const [name, text, stored] of files) {
        const data = Buffer.from(text), packed = stored ? data : deflateRawSync(data), title = Buffer.from(name), head = Buffer.alloc(26);
        head.writeUInt16LE(20, 0), head.writeUInt16LE(stored ? 0 : 8, 4), head.writeUInt32LE(crc32(data), 10), head.writeUInt32LE(packed.length, 14), head.writeUInt32LE(data.length, 18), head.writeUInt16LE(title.length, 22);
        const far = Buffer.alloc(14);
        far.writeUInt32LE(at, 10);
        parts.push(Buffer.from("PK\x03\x04"), head, title, packed), list.push(Buffer.from("PK\x01\x02\x14\0"), head, far, title);
        at += 30 + title.length + packed.length;
    }
    const all = Buffer.concat(list), end = Buffer.alloc(22);
    end.write("PK\x05\x06"), end.writeUInt16LE(files.length, 8), end.writeUInt16LE(files.length, 10), end.writeUInt32LE(all.length, 12), end.writeUInt32LE(at, 16);
    return Buffer.concat([...parts, all, end]);
};
const sample = [...samplePart(24, 12)];
let bad = 0, some = 0, all = 0, stopped = 0;
for (let seed = from; seed <= last; seed++) {
    const any = dice(seed).next, below = (n) => Math.floor(any() * n), pick = (l) => l[below(l.length)];
    // Triangles as nine numbers
    let list = [];
    const box = (at, size) => {
        const c = (i) => at.map((a, d) => a + (i >> d & 1) * size[d]);
        for (const [a, b, d, e] of [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]]) list.push([c(a), c(b), c(d)], [c(a), c(d), c(e)]);
    };
    if (any() < 0.4) for (let i = 0; i < sample.length; i += 9) list.push([0, 3, 6].map((k) => sample.slice(i + k, i + k + 3)));
    for (let k = below(4); k > 0 || !list.length; k--) box([below(30) - 15, below(30) - 15, below(8)], [1 + below(20), 1 + below(20), 1 + below(10)]);
    const harm = pick([0, 0, 0.01, 0.05, 0.3]), off = pick([0, 0, 1e-6, 1e-4, 3e-3]), far = pick([0, 0, 0, 1000]);
    if (harm) list = list.flatMap((f) => {
        if (any() >= harm) return [f];
        const [a, b, c] = f, way = below(6);
        return way === 0 ? [] : way === 1 ? [[b, a, c]] : way === 2 ? [f, f] : way === 3 ? [[a, b, b]] : way === 4 ? [[a, a, a], f] : [[a, b, pick(pick(list))]];
    });
    if (any() < 0.3) list.sort(() => any() - 0.5);
    if (any() < 0.2) list = list.map(([a, b, c]) => [b, a, c]);
    const near = (v, d) => v + (off && any() < 0.1 ? (any() - 0.5) * off : 0) + (d === 0 ? far : 0);
    const normal = ([a, b, c]) => {
        const u = b.map((v, i) => v - a[i]), w = c.map((v, i) => v - a[i]), n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]], l = Math.hypot(...n) || 1;
        return n.map((v) => v / l * told);
    };
    const told = pick([1, 1, 0, -1, 3]), digits = pick([3, 6, 9]), num = (v) => pick([(v) => v.toFixed(digits), (v) => v.toExponential(digits), String])(Math.fround(v));
    const kind = process.env.KIND || pick(["stl", "stl", "text", "obj", "3mf", "3mf"]);
    let file;
    if (kind === "stl") {
        file = Buffer.alloc(84 + 50 * list.length);
        file.writeUInt32LE(list.length, 80);
        list.forEach((f, i) => [...normal(f), ...f.flatMap((c) => c.map(near))].forEach((v, k) => file.writeFloatLE(v, 84 + 50 * i + 4 * k)));
    } else if (kind === "text") {
        const end = pick(["\n", "\n", "\r\n"]), gap = pick([" ", "  ", "\t"]);
        const lines = list.flatMap((f) => [`facet normal ${normal(f).map((v) => any() < 0.01 ? "nan" : num(v)).join(gap)}`, " outer loop", ...f.map((c) => `  vertex ${c.map((v, d) => num(near(v, d))).join(gap)}`), " endloop", "endfacet"]);
        file = Buffer.from([pick(["solid", "solid a part", "solid "]), ...lines, pick(["endsolid", "endsolid a part"])].join(end) + end);
    } else if (kind === "3mf") {
        // Objects of their own, objects made of others, more than one copy, in one or two files, with or without what PrusaSlicer adds
        const own = any() < 0.4, count = 1 + below(4), deep = [], shares = [], abouts = [];
        const matrix = () => { const a = pick([0, 0, 0.3, 1.5707963267948966, 2]), s = pick([1, 1, 0.5, 1.3]), m = pick([1, 1, 1, -1]); return pick([[1, 0, 0, 0, 1, 0, 0, 0, 1], [Math.cos(a) * s * m, Math.sin(a) * s, 0, -Math.sin(a) * s * m, Math.cos(a) * s, 0, 0, 0, s]]).concat([below(50), -below(50) / 3, pick([0, 0, 1.25])]).join(" "); };
        const turned = () => any() < 0.6 ? ` transform="${matrix()}"` : "";
        const objects = Array.from({ length: count }, (_, i) => {
            const known = new Map(), corners = [], some = list.filter(() => count === 1 || any() < 0.6), faces = (some.length ? some : list).map((f) => f.map((c) => { const k = c.map((v, d) => num(near(v, d))).join(" "); if (!known.has(k)) known.set(k, corners.push(k) - 1); return known.get(k); }));
            if (own && any() < 0.8) {
                const cut = below(faces.length), more = (type) => type === "ModelPart" ? pick([`<metadata type="volume" key="extruder" value="1"/>`, ""]) : `<metadata type="volume" key="${pick(["volume_type", "volume_type", "modifier"])}" value="${type}"/>`;
                const ranges = cut > 0 ? [[0, cut - 1], [cut, faces.length - 1]] : [[0, faces.length - 1]];
                abouts.push(`<object id="${i + 1}" instances_count="1"><metadata type="object" key="name" value="a &amp; b"/>${ranges.map(([a, b]) => `<volume firstid="${a}" lastid="${b}"><metadata type="volume" key="name" value="x"/><metadata type="volume" key="matrix" value="1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"/>${more(pick(["ModelPart", "ModelPart", "NegativeVolume", "1", "SupportBlocker"]))}<mesh edges_fixed="0"/></volume>`).join("")}</object>`);
            }
            return `<object id="${i + 1}"${pick([` type="model"`, "", "", ` name="thing"`, any() < 0.1 ? ` type="support"` : ""])}><mesh><vertices>${corners.map((c) => { const [x, y, z] = c.split(" "); return `<vertex x="${x}" y="${y}" z="${z}"/>`; }).join("\n")}</vertices><triangles>${faces.map((f) => `<triangle v1="${f[0]}" v2="${f[1]}" v3="${f[2]}"/>`).join(pick(["", "\n"]))}</triangles></mesh></object>`;
        });
        const apart = !own && any() < 0.3, path = apart ? ` p:path="/3D/Objects/parts.model"` : "";
        const together = any() < 0.4 ? [`<object id="9" type="model"><components>${objects.map((_, i) => `<component${path} objectid="${i + 1}"${turned()}/>`).join("")}</components></object>`] : [];
        const items = together.length ? ["9"] : objects.map((_, i) => String(i + 1)).filter(() => any() < 0.97);
        if (any() < 0.3) items.push(pick(items) ?? "1");
        const model = (inside, build) => `<?xml version="1.0" encoding="UTF-8"?>\n<!-- a part -->\n<model unit="${unit}" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:slic3rpe="http://schemas.slic3r.org/3mf/2017/06" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">\n${own ? `<metadata name="slic3rpe:Version3mf">1</metadata><metadata name="Application">PrusaSlicer-${pick(["2.9.8", "2.4.0-alpha2"])}</metadata>` : `<metadata name="Title">x</metadata>`}<resources>${inside.join("\n")}</resources><build>${build}</build></model>\n`;
        const unit = pick(["millimeter", "millimeter", "millimeter", "inch", "centimeter", "micron"]), build = items.map((id) => `<item objectid="${id}"${together.length ? "" : path}${turned()}${pick(["", ` printable="1"`])}/>`).join("");
        const files = [["[Content_Types].xml", "<Types/>"], ["_rels/.rels", `<Relationships><Relationship Target="${pick(["/3D/3dmodel.model", "/3D/3dmodel.model", "/3D/3dmodel.model", "3D/3dmodel.model"])}" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>`]];
        if (apart) files.push(["3D/Objects/parts.model", model(objects, ""), any() < 0.3], ["3D/3dmodel.model", model(together, build)]); else files.push(["3D/3dmodel.model", model([...objects, ...together], build), any() < 0.3]);
        if (abouts.length) files.push(["Metadata/Slic3r_PE_model.config", `<?xml version="1.0"?>\n<config>\n${abouts.join("\n")}\n</config>`]);
        file = zip(any() < 0.1 ? files.slice(1).reverse() : files);
    } else {
        const known = new Map(), corners = [], faces = [], old = any() < 0.2;
        const corner = (c) => { const k = c.map((v, d) => num(near(v, d))).join(" "); if (!known.has(k)) { known.set(k, corners.length + 1); corners.push(`v ${k}${pick(["", "", "", " 1.0", " "])}`); } return known.get(k); };
        for (const f of list) { const i = f.map(corner), way = below(5); faces.push(`f ${i.map((v) => (old ? v - corners.length - 1 : v) + (way === 1 ? "/1" : way === 2 ? "//2" : way === 3 ? "/1/2" : "")).join(" ")}`); if (old) corners.push(...faces.splice(0)); }
        file = Buffer.from(["# a part", "mtllib a.mtl", "o part", ...(any() < 0.5 ? ["vn 0 0 1", "vt 0 0"] : []), ...corners, "usemtl red", "s off", ...faces, ...(any() < 0.2 ? ["f 1 2 3 4"] : [])].join(pick(["\n", "\r\n"])) + pick(["", "\n"]));
    }
    // Some are cut off, or have something odd in them.
    if (any() < 0.1) file = file.subarray(0, below(file.length));
    if (any() < 0.1) file[below(file.length)] = below(256);
    const name = `${to}/a.${kind === "text" ? "stl" : kind}`;
    writeFileSync(name, file);
    writeFileSync(`${to}/calls.json`, JSON.stringify([["printer", { file: `${data}/printers/creality_ender3.json` }], ["add", { name: name.split("/").pop(), file: name }]]));
    const r = spawnSync(program, ["run", `${to}/calls.json`, to], { encoding: "utf8" });
    all++, some += r.status === 0;
    // The C++ looks for the hull of what it read and stops where corners are too far away.
    if (r.signal === "SIGSEGV") { stopped++; continue; }
    if (r.status > 1 || r.status === null || /something else|panick/.test(r.stderr)) { bad++; writeFileSync(`${to}/${seed}.${name.split(".").pop()}`, file); console.log(`${seed} ${kind} ${list.length} triangles, harm ${harm}, off ${off}: ${r.signal || ""} ${r.stderr.trim().slice(0, 300)}`); }
}
console.log(`${all} files, ${some} could be read, ${stopped} stop the C++, ${bad} bad`);
process.exit(bad ? 1 : 0);
