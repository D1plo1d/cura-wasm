# Cura in the browser

[UltiMaker Cura](https://github.com/Ultimaker/Cura)'s slicer, ported to Rust and running as WebAssembly on all the cores of a phone or a computer. Models stay on the device: there is no server.

![The app on a desktop and on a phone](docs/app.jpg)

![Painting a second filament, a block with other settings in it, and one print for four printers](docs/more.jpg)

- **Cura's settings.** The 615 printers, 223 materials, quality profiles and formulas of Cura 5.14.0 are read from Cura's own files. The settings of a print are worked out as Cura does.
- **The same G-code as CuraEngine 5.14.0**, down to the byte: walls, seams, skins, infill, supports (trees too), brims, rafts, bridging, travel, speeds, cooling and temperatures. See [below](#the-same-g-code).
- **Several extruders, settings for single models, blocks that change a part of a model, and painting** seams, supports and filaments onto it. The same G-code as Cura's here too.
- **A file for each model**, to be printed one after the other or on several printers at once.
- **Files for several kinds of printers at once**, for a queue that only later knows which one prints it. All of them fit into [one small file](#g-code-for-several-printers).
- **Conveyor belt printers**, which Cura does not have: Creality CR-30, IdeaFormer IR3 V2, and a general one to adjust.
- **Phones and desktops**, light and dark, and without a network once it has been opened.

## The same G-code

Each stage was ported line by line and held against CuraEngine 5.14.0 built from its source:

- All 618 printers with their default settings, on one model. The three belt printers have nothing to compare with, and on one more, the SV02, the original crashes.
- More than 250 other slices with other settings and models, covering every kind of infill, support and adhesion, broken models, several models at once and all of the G-code dialects.
- More than 2,500 slices with settings picked at random: up to four extruders, several models with settings of their own, models that change others, molds, interlocking, and painted seams, supports and filaments.

Every line of every one is the same, apart from the date of the build and the names of the models.

The program that UltiMaker releases doesn't always agree with itself: when it uses more than one core, some loops start at another corner from one run to the next. CI slices ten examples with it on every change. This is how many parts of the G-code (the start and each layer) were the same:

| Model | Printer | Changes | ours and CuraEngine's | two runs of CuraEngine |
|---|---|---|---|---|
| Sample part | creality_ender3 | | 296 of 301 | 290 |
| Sample part | ultimaker_s5 | supports | 299 of 301 | 297 |
| Stanford bunny | prusa_i3 | gyroid infill, brim | 396 of 399 | 387 |
| Stanford bunny | creality_ender3 | raft, cubic subdivision | 202 of 205 | 199 |
| Stanford bunny | creality_ender3 | spiral vase | 200 of 200 | 199 |
| Armadillo | creality_ender3 | supports with an interface | 247 of 251 | 243 |
| Two boxes | ultimaker_s5 | an extruder each, prime tower, gyroid infill for one | 71 of 71 | 71 |
| Bunny with a box in it | creality_ender3 | denser infill in the box | 198 of 200 | 196 |
| Bunny and a cutting box | creality_ender3 | more walls in the box | 196 of 200 | 193 |
| Sample part, painted | creality_ender3 | seam and supports, on one thread | 295 of 301 | 288 |

To get there the port also repeats the original's mistakes, which [docs/cura-quirks.md](docs/cura-quirks.md) lists. One is left out on purpose, because it can drive the nozzle into the raft.

The settings themselves were held against Cura's own Python code: all 615 printers as they come, and some 1,000 with random changes, extruders, materials and models with settings of their own. They come out the same. Cura also writes its profiles into comments at the end of a file, which this does not.

## Speed

CuraEngine is Cura's own engine, running natively. The app ran on the same machine, and both used all four cores (Intel Xeon Platinum 8573C). More than 100% means that the browser is faster.

| Model | CuraEngine 5.14.0 | Chrome | speed | WebKit (Safari's engine) | speed |
|---|---|---|---|---|---|
| Sample part | 2.64 s | 1.52 s (first 2.37 s) | 173% | 1.62 s (first 3.35 s) | 163% |
| Stanford bunny, 90 mm | 5.47 s | 3.22 s (first 4.20 s) | 170% | 3.32 s (first 5.43 s) | 165% |
| Armadillo, 120 mm | 8.51 s | 5.14 s (first 6.08 s) | 166% | 5.36 s (first 7.35 s) | 159% |
| Armadillo, supports | 27.69 s | 19.71 s (first 20.79 s) | 140% | 19.27 s (first 21.55 s) | 144% |

The first time a page slices, the browser is still compiling. In Safari that takes longer with several threads, because each gets a copy of the slicer of its own: its compiler crashes now and then when they share one. Every change is timed like this in CI, on Linux and on an Apple M1; the tables are in the summaries of the "Check" runs.

The app has a speed test under "⋯" that slices the same sample part, so any device can be compared. It compares with the four-core server above. Before the G-code was made the same as Cura's, an iPhone 16e sliced the part in 1.7 s on one core, 121% of that server's speed. One core takes about 13% longer since then. With all of its cores it has not been measured.

## Build and run

It needs Rust 1.97 with `rust-src` and the `wasm32-unknown-unknown` target, `wasm-bindgen-cli` 0.2.130, Node 22, and optionally `wasm-opt`.

```sh
git clone --depth 1 --branch 5.14.0 https://github.com/Ultimaker/Cura.git ../cura-source
git clone --depth 1 --branch 5.14.0 https://github.com/Ultimaker/fdm_materials.git ../fdm_materials
./build.sh ../cura-source/resources ../fdm_materials   # makes web/dist
node web/serve.mjs                                     # http://localhost:8080
```

`web/dist` is a static site. Threads need the headers `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp`. Where a host cannot send them, as on GitHub Pages, a service worker adds them. Without either, the app slices on one core.

`node web/artifact.mjs` turns that into `web/artifact`, for a Claude artifact. Those are not isolated, so it slices on one core there.

Tests: `cargo test --workspace --release` and, after a build, `node web/test/app.mjs`. With a CuraEngine that you give them, `web/test/exact.mjs` compares the G-code and `web/test/versus.mjs` the speed.

There is also a command line: `cargo run --release -p cura-cli -- slice web/dist/data creality_ender3 out.gcode model.stl -s infill_sparse_density=30`.

## G-code for several printers

Printers differ in speeds, start code, seams and travels, but mostly draw the same lines. With "Print alike" on, all of them use the layers, walls and infill chosen for the first, as long as their nozzles are as wide. Each gets exactly what it would get if it was sliced for alone, but the work they have in common is done once:

| Model | CuraEngine 5.14.0, one printer | This, one printer | This, five printers alike | Five with their own profiles |
|---|---|---|---|---|
| Benchy | 1.95 s | 0.90 s | 1.46 s | 4.38 s |
| Benchy, supports | 4.24 s | 2.13 s | 3.02 s | 13.76 s |
| Stanford bunny, 90 mm | 7.70 s | 4.19 s | 5.94 s | 18.76 s |
| Stanford bunny, supports | 16.24 s | 9.53 s | 12.13 s | 41.66 s |

Creality Ender-3 and CR-10, Prusa i3 MK3, Anycubic Kobra and Sovol SV06, natively on two cores of a server. Alike, G-code for five printers takes about three quarters of the time that CuraEngine needs for one. With each printer's own profile there is little in common: those have other layer heights, line widths and infill, so nearly everything has to be worked out for each.

`crates/gcode-pack` puts the G-code of a print for all printers into one file (`.gcodes`). It keeps each line that several of them draw once, and works out how far the extruder turns instead of storing it. Any of them comes out again to the byte.

| Five printers | as G-code | in a ZIP | with zstd, looking back 128 MB | in one `.gcodes` | one printer alone in it |
|---|---|---|---|---|---|
| Benchy, alike | 15.3 MB | 4.4 MB | 1.8 MB | **0.64 MB** | 0.31 MB |
| Benchy, own profiles | 18.2 MB | 5.3 MB | 3.4 MB | **1.5 MB** | |
| Stanford bunny, alike | 59.7 MB | 19.7 MB | 8.9 MB | **2.1 MB** | 1.2 MB |
| Stanford bunny, own profiles | 69.0 MB | 22.7 MB | 14.5 MB | **5.5 MB** | |

Binary G-code as some printers read it compresses each file by itself, much as a ZIP does.

Sending the model and its settings, and slicing once the printer is known, would take about as much room (3.7 MB for Benchy, 0.8 MB for the bunny), but needs a browser or a computer at that moment. A printer can read its own part from such a file by itself: the reader needs no operating system and about 600 kB of memory, goes from start to end, and can begin at any of the parts, which are a few layers each. `cura-cli split` takes a file apart again.

## Use the slicer in another app

`engine.js` is the whole interface. It starts its own workers and needs the five `cura*` files and `data/` beside it.

```js
import { Engine } from "./engine.js";

const text = async (url) => (await fetch(url)).text();
const e = await new Engine().start();
await e.call("open", { base: await text("data/base.json"), materials: await text("data/materials.json") });
await e.call("printer", await text("data/printers/creality_ender3.json"));
await e.call("choose", { material: "generic_petg", quality: "standard" });   // names from `describe`
await e.call("changes", { infill_sparse_density: 30, support_enable: true });
const { id } = await e.call("add", { name: "part.stl", data: await file.arrayBuffer() });
// A turn (three rows of three) and a shift in mm, from the middle of the bed
const about = await e.call("slice", [[id, [1, 0, 0,  0, 1, 0,  0, 0, 1,  0, 0, 0]]]);
const gcode = await e.call("gcode");   // Uint8Array
```

With more to say about the models, or for several files, `slice` takes an object:

```js
await e.call("nozzles", 2);                                             // extruders in use, on printers that have several
await e.call("choose", { nozzle: 1, material: "generic_pva" });
await e.call("nozzleChanges", { nozzle: 1, changes: { speed_print: 30 } });
const place = [1, 0, 0,  0, 1, 0,  0, 0, 1,  0, 0, 0];
const { files, clear } = await e.call("slice", {
    each: true,                                                         // a file for each model
    objects: [
        { model: id, place, name: "part", nozzle: 0, own: { wall_line_count: 4 } },
        { model: block, place, name: "inside", role: "change", own: { infill_sparse_density: 90 } },
    ],
});
for (const f of files) if (!f.error) await e.call("gcode", f.file);     // f.title, f.time, f.grams, f.printer_name ..
```

`role` says what a model is there for if it is not to be printed: `change` for other settings inside it, `fill` for other infill, `support` to be printed as a support, `block` to keep supports out. `clear` says whether the bed has to be cleared after each file, or whether the head stays away from the models that are done, in the order of the list. Every file still homes the printer first.

`await e.call("others", { list: [{ printer, quality, nozzles: [{ material }], changes }], alike: true })` adds printers, each with its definition from `data/printers`. The files then come for each of them, and `await e.call("bundle", group)` gives those of one print (`f.group`) as one `.gcodes`. `paintable` and `picture` are for painted models: see `worker.js` and `paint.js`.

`about` has the print's `time` in seconds, `grams`, `filament` in mm, `layers`, `warnings`, and the path for a preview. `await e.call("note", true)` before slicing adds comments with the nozzle and the material for a print queue, which Cura's own G-code does not have. `e.progress` goes from 0 to 1 while it slices, and `e.stop()` stops it. `describe` gives the printer's nozzles, qualities and every setting with its value, limits and whether it applies. `data/printers.json` lists the printers.

A page that embeds it has to be isolated (the two headers above) for more than one core. The licence of the engine is AGPL-3.0: an app that includes it has to offer its source under compatible terms.

## Conveyor belt printers

The layers are tilted, by 45° unless "Gantry Angle" says otherwise, and grow along the belt, which has no end. In the G-code, Y goes up the gantry and Z moves the belt, which only ever goes forward. The first line of each layer lies on the belt, so it is printed slowly and with more plastic, as a first layer. A brim is a strip along the belt. Copies line up along the belt.

Lifting the nozzle, rafts, skirts and spiral vases make no sense on a belt and are left out.

**No belt printer has printed this G-code yet.** The start codes and the direction of X follow what is documented for these printers. Watch the first print, and turn on "Reverse Belt Printer's X" if it comes out mirrored.

## What is not ported

A setting that is not there yet says so in the app, and again after slicing if it was changed.

- "Print Sequence: One at a Time" as one file. Every model gets a file of its own instead.
- Pictures that set the density of cross infill, and intent profiles.
- On a belt: tree supports (ordinary ones are made instead), and supports that end between two layers (the gap is rounded up).
- Output other than G-code, such as UltiMaker's `.ufp`; and Cura's plugins, marketplace and printer connections.

## How it is made

| | |
|---|---|
| `crates/cura-settings` | Printer definitions, profiles, and the formulas in them |
| `crates/cura-engine` | The slicer: meshes, outlines, walls, skins, supports, paths, G-code |
| `crates/gcode-pack` | The G-code of a print for several printers in one file |
| `crates/cura-web` | What the page calls, threads, and the memory allocator (the only `unsafe` in the slicer) |
| `tools/cura-cli` | Packs Cura's files for the web, and slices on the command line |
| `web` | The app: plain JavaScript and WebGL 2, with no dependencies |
| `printers` | The belt printers and their settings |
| `vendor/boostvoronoi` | The Voronoi builder, made faster and to give what Boost's gives (see its `CHANGES.md`) |

## Licence

The same as Cura's. What comes from Cura is under the [LGPL-3.0](LICENSE-LGPL-3.0): the settings, the app and the printers. What comes from CuraEngine is under the [AGPL-3.0](LICENSE-AGPL-3.0): the engine, its web and command line parts. [LICENSE.md](LICENSE.md) has the details. As a whole, the app is AGPL-3.0.

This is not an UltiMaker product. Cura and UltiMaker are their trademarks.
