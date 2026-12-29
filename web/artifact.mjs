// Makes web/artifact from web/dist: the app as a Claude artifact, which allows no service worker and few files.
import { cp, mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises";
const dist = new URL("./dist/", import.meta.url), out = new URL("./artifact/", import.meta.url);
await rm(out, { recursive: true, force: true });
await mkdir(new URL("data/", out), { recursive: true });
for (const f of await readdir(dist)) {
    // Artifacts are not isolated, so there is only ever one thread. PrusaSlicer's printers would be too much for one.
    if (!/^(data|sw\.js|isolate\.js|blank\.html|app\.webmanifest|icon.*|cura\..*|cura_bg.*|prusa.*|pack_web.*)$/.test(f)) await cp(new URL(f, dist), new URL(f, out), { recursive: true });
}
const printers = JSON.parse(await readFile(new URL("data/printers.json", dist))), size = 40;
for (let i = 0; i * size < printers.length; i++) {
    const some = printers.slice(i * size, (i + 1) * size), file = `printers-${i}.json`, all = {};
    for (const p of some) { all[p.id] = JSON.parse(await readFile(new URL(`data/printers/${p.id}.json`, dist))); p.file = file; }
    await writeFile(new URL(`data/${file}`, out), JSON.stringify(all));
}
await writeFile(new URL("data/printers.json", out), JSON.stringify(printers));
for (const f of ["base.json", "materials.json"]) await cp(new URL(`data/${f}`, dist), new URL(`data/${f}`, out));
let page = await readFile(new URL("index.html", dist), "utf8");
page = page.replace("<html ", '<html data-slicers="cura" ').replace(/<link rel="(manifest|icon|apple-touch-icon)".*\n/g, "").replace(/<script src="isolate.js".*\n/, "")
    .replace("</title>\n", `</title>
<meta name="claude:search" content="A 3D printing slicer: UltiMaker Cura's slicing engine ported to Rust and WebAssembly. A person adds an STL, OBJ or 3MF model, picks a printer, filament and quality, slices it, looks through the layers and saves the G-code. It has a 3D view of the bed, a settings panel and a layer slider, and supports conveyor belt printers.">
`);
await writeFile(new URL("index.html", out), page);
console.log((await readdir(out, { recursive: true })).join("\n"));
