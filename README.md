# Cura and PrusaSlicer in the browser

[UltiMaker Cura](https://github.com/Ultimaker/Cura)'s slicer, ported to Rust and running as WebAssembly on all the cores of a phone or a computer. Models stay on the device: there is no server. [PrusaSlicer's engine](#prusaslicer) is there too, to choose where the printers are.

![The app on a desktop and on a phone](docs/app.jpg)

![Painting a second filament, a block with other settings in it, and one print for four printers](docs/more.jpg)

- **Cura's settings.** The 615 printers, 223 materials, quality profiles and formulas of Cura 5.14.0 are read from Cura's own files. The settings of a print are worked out as Cura does.
- **The same G-code as CuraEngine 5.14.0**, down to the byte: walls, seams, skins, infill, supports (trees too), brims, rafts, bridging, travel, speeds, cooling and temperatures. See [below](#the-same-g-code).
- **Several extruders, settings for single models, blocks that change a part of a model, and painting** seams, supports and filaments onto it. The same G-code as Cura's here too.
- **A file for each model**, to be printed one after the other or on several printers at once.
- **Files for several kinds of printers at once**, for a queue that only later knows which one prints it. Some can be sliced with Cura and others with PrusaSlicer. All of them fit into [one small file](#g-code-for-several-printers).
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

CuraEngine is Cura's own engine, running natively. The app ran on the same machine, and both used all four cores (AMD EPYC 9V74). 200% means that the browser takes half the time.

| Model | CuraEngine 5.14.0 | Chrome | speed | WebKit (Safari's engine) | speed |
|---|---|---|---|---|---|
| Sample part | 2.67 s | 0.93 s (first 1.65 s) | 289% | 1.00 s (first 3.07 s) | 267% |
| Stanford bunny, 90 mm | 5.42 s | 2.17 s (first 2.78 s) | 250% | 2.11 s (first 5.21 s) | 257% |
| Armadillo, 120 mm | 8.49 s | 2.98 s (first 3.79 s) | 285% | 3.15 s (first 6.12 s) | 270% |
| Armadillo, supports | 27.30 s | 10.04 s (first 11.06 s) | 272% | 10.15 s (first 13.28 s) | 269% |

The first time a page slices, the browser is still compiling. In Safari that takes longer with several threads, because each gets a copy of the slicer of its own: its compiler crashes now and then when they share one. Every change is timed like this in CI, on Linux and on an Apple M1; the tables are in the summaries of the "Check" runs.

The app has a speed test under "⋯" that slices the same sample part, so any device can be compared. It compares with the four-core server above. Before the G-code was made the same as Cura's, an iPhone 16e sliced the part in 1.7 s on one core, 121% of that server's speed. The slicer has become faster since then, but has not been timed on a phone again.

## PrusaSlicer

The app also slices with PrusaSlicer 2.9.8: 249 printers with their nozzles, filaments and print profiles, all settings, painting, a file for each model, files for several printers at once and the same `.printpack`. It is being ported to Rust piece by piece. Outlines, walls, cutting the model into layers, and finding tops, bottoms and shells are Rust now ([docs/rust.md](docs/rust.md)), and the rest is still Prusa's own C++, compiled for the browser with a few patches. [docs/prusa.md](docs/prusa.md) says which, and what is left out.

**The same G-code as PrusaSlicer 2.9.8**, down to the byte, comments included. The reference is its unchanged source built for 64-bit Linux:

- 54 prints chosen to use every kind of wall, infill, support, seam and wipe tower, and 120 with printers, settings and models picked at random. All that can be sliced are the same, natively and in WebAssembly. In one of six the original does not agree with itself from run to run, as with fuzzy skin or the numbers of its labels. Those are held against the original with only that settled.
- The settings of 243 printers as they come. The original's command line refuses the other six.
- In sets of printers, each file is the same as for that printer alone.

The builds for Windows and Mac were not compared.

One print takes about as long in Chrome as with PrusaSlicer itself. How long five take depends on how much their profiles have in common, as each has to get just what it gets alone. The sample part, "speed" being PrusaSlicer's time for one print against the browser's for five:

| Five printers at once | PrusaSlicer, one print | Chrome, five | speed | WebKit (Safari's engine), five | speed |
|---|---|---|---|---|---|
| Four cores (EPYC 9V45): of one maker | 2.53 s | 2.36 s | 107% | 2.62 s | 97% |
| Of five makers, all with 0.2 mm layers | 2.56 s | 5.63 s | 46% | 6.24 s | 41% |
| Of five makers, as they come | 2.63 s | 6.22 s | 42% | 7.15 s | 37% |
| Three cores (Apple M1): of one maker | 3.81 s | 2.64 s | 144% | 3.49 s | 109% |
| Of five makers, all with 0.2 mm layers | 2.91 s | 6.83 s | 43% | 7.71 s | 38% |
| Of five makers, as they come | 3.19 s | 8.35 s | 38% | 7.79 s | 41% |

One of them alone takes 1.30 to 2.53 s in Chrome there. Memory stays below 650 MB. It has not been timed on a phone.

## Build and run

It needs Rust 1.97 with `rust-src` and the `wasm32-unknown-unknown` target, `wasm-bindgen-cli` 0.2.130, Node 22, and optionally `wasm-opt`.

```sh
git clone --depth 1 --branch 5.14.0 https://github.com/Ultimaker/Cura.git ../cura-source
git clone --depth 1 --branch 5.14.0 https://github.com/Ultimaker/fdm_materials.git ../fdm_materials
./build.sh ../cura-source/resources ../fdm_materials   # makes web/dist
node web/serve.mjs                                     # http://localhost:8080
```

`web/dist` is a static site. Threads need the headers `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp`. Where a host cannot send them, as on GitHub Pages, a service worker adds them. Without either, the app slices on one core.

PrusaSlicer's part is optional, and needs [Emscripten](https://emscripten.org) 4.0.9, [Binaryen](https://github.com/WebAssembly/binaryen/releases) 134.a in `EM_BINARYEN_ROOT`, CMake, Ninja and Clang. It takes a while the first time:

```sh
prusa/get.sh     # PrusaSlicer's source and its libraries, into target/prusa
prusa/build.sh   # adds its files to web/dist
```

`node web/artifact.mjs` turns that into `web/artifact`, for a Claude artifact. Those are not isolated, so it slices on one core there.

Tests: `cargo test --workspace --release` and, after a build, `node web/test/app.mjs`. With a CuraEngine that you give them, `web/test/exact.mjs` compares the G-code and `web/test/versus.mjs` the speed.

There is also a command line: `cargo run --release -p cura-cli -- slice web/dist/data creality_ender3 out.gcode model.stl -s infill_sparse_density=30`.

## G-code for several printers

For a queue that does not know yet which printer will take a job, one slice makes G-code for all of them. **Each file is, to the byte, what that printer gets alone**, with its own profile, on its own bed. No setting goes over from one printer to another, and no file depends on what else is in the set. The tests compare the two, with ordinary printers, a belt and one that prints supports with a second nozzle together.

| Five at once, natively | CuraEngine 5.14.0, Ender-3 only | CuraEngine, all five in turn | This, all five |
|---|---|---|---|
| Four cores (EPYC): sample part, supports | 7.42 s | 33.5 s | **7.31 s** |
| Sample part | 2.67 s | 12.8 s | 3.33 s |
| Stanford bunny, 90 mm | 5.41 s | 28.2 s | 8.30 s |
| Three cores (Apple M1): sample part, supports | 4.69 s | 21.4 s | 4.92 s |
| Sample part | 1.68 s | 8.1 s | 2.17 s |
| Stanford bunny, 90 mm | 3.47 s | 18.1 s | 5.51 s |

Creality Ender-3 and CR-10, Prusa i3 MK3, Anycubic Kobra and Sovol SV06 with the profiles that Cura has for them. Those have little in common: the Prusa's layers are half as high, and beds of other sizes put the model at other coordinates, which is enough for a corner to be rounded to another micron. Work is shared only where everything that goes into it is the same. That is so for printers of one model, or with beds of one size, that differ in speeds, temperatures, retraction or start code: five of those take 1.5 times as long as one of them.

`crates/gcode-pack` puts the G-code of a print for all printers into one file (`.printpack`). It keeps each line that several of them draw once, and works out how far the extruder turns instead of storing it. Any of them comes out again to the byte. The format is Protocol Buffers and LZMA, with a checksum for every part: [docs/printpack.md](docs/printpack.md) describes it.

| Five printers | as G-code | in one `.printpack` | one printer alone in it |
|---|---|---|---|
| Benchy | 18.1 MB | **1.7 MB** | 0.29 MB |
| Benchy, supports | 26.1 MB | **2.2 MB** | 0.40 MB |
| Stanford bunny | 68.8 MB | **6.9 MB** | 1.2 MB |
| Benchy, supports, with other speeds and temperatures only | 22.5 MB | **0.63 MB** | 0.40 MB |

Binary G-code as some printers read it compresses each file by itself, much as a ZIP does.

Sending the model and its settings, and slicing once the printer is known, would take about as much room (3.7 MB for Benchy, 0.8 MB for the bunny), but needs a browser or a computer at that moment. A printer can read its own part from such a file by itself: the reader needs no operating system and 120 to 230 kB of memory for the prints above, goes from start to end, and can begin at any of the parts, which are a few layers each. A damaged part is refused before a line of it is printed. `cura-cli split` takes a file apart again.

**A set can have printers of both slicers in it.** Each printer keeps its slicer, with that slicer's profile and settings. The app slices with one engine after the other and puts all files into one `.printpack`. They are the same as from either slicer alone: `web/test/app.mjs` compares them, painted models included. Files from the two have hardly a line in common, and PrusaSlicer writes its numbers in another way than the format is made for, so these are not as small: 1.1 MB for 5.3 MB of G-code from two printers of each. A setting that a single model has in one slicer does not exist for the other, and the list of printers says so.

## Use the slicer in another app

`engine.js` is the whole interface. It starts its own workers and needs the five `cura*` files and `data/` beside it. `new Engine("prusa")` is PrusaSlicer, with the same calls: it needs the five `prusa*` files, `pack_web.wasm` and `prusa/`, `open` takes `{}`, and settings and profiles have PrusaSlicer's names.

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

`role` says what a model is there for if it is not to be printed: `change` for other settings inside it, `fill` for other infill, `support` to be printed as a support, `block` to keep supports out. `clear` says whether the bed has to be cleared after each file, or whether the head stays away from the models that are done, in the order of the list. Every file still homes the printer first. `layers`, beside `objects`, is a list of how thick each layer after the first is, in millimetres, for whoever wants them of different height; above it they are as usual. Cura only does that by a rule of its own. It does not go for belts. `free`, there too, is how many millimetres further than in Cura what is painted to have no supports reaches: without it a thin rim of them stays along the edges of a model. And with `seams` a seam goes to where one is painted even if the wall has no corner there, at the sharpest one if there are any, or else in the middle.

`await e.call("others", [{ printer, quality, nozzles: [{ material }], changes }])` adds printers, each with its definition from `data/printers`. An object can have `places` instead of `place`, one for each printer. The files then come for each of them, and `await e.call("bundle", group)` gives those of one print (`f.group`) as one `.printpack`. For one with files of both slicers, `await e.call("parts", group)` gives what goes in from each, and `await prusa.call("pack", [...a, ...b])` puts it together. `side.js` is how the app keeps two engines. `paintable` and `picture` are for painted models: see `worker.js` and `paint.js`.

`about` has the print's `time` in seconds, `grams`, `filament` in mm, `layers`, `warnings`, and the path for a preview. `await e.call("note", true)` before slicing adds comments with the nozzle and the material for a print queue, which Cura's own G-code does not have. `e.progress` goes from 0 to 1 while it slices, and `e.stop()` stops it. `describe` gives the printer's nozzles, qualities and every setting with its value, limits and whether it applies. `data/printers.json` lists the printers.

A page that embeds it has to be isolated (the two headers above) for more than one core. The licence of the engine is AGPL-3.0: an app that includes it has to offer its source under compatible terms.

## Conveyor belt printers

The layers are tilted, by 45° unless "Gantry Angle" says otherwise, and grow along the belt, which has no end. In the G-code, Y goes up the gantry and Z moves the belt, which only ever goes forward. The first line of each layer lies on the belt, so it is printed slowly and with more plastic, as a first layer. A brim is a strip along the belt. Copies line up along the belt.

Lifting the nozzle, rafts, skirts and spiral vases make no sense on a belt and are left out.

**With several extruders** the prime tower lies along the belt, beside the models, half as round as "Prime Tower Size" says and starting ahead of them: Cura's round one would have to grow out of a slope. It is placed by its X alone. Where one nozzle prints everything it takes a lot of room, as each filament has to push the last one out: two at 0.2 mm need 60 mm of the belt's width for 140 mm³ each.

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
| `prusa` | PrusaSlicer's engine: how it is fetched, patched and compiled, what stands around it, and its tests |
| `crates/prusa-engine` | The parts of PrusaSlicer that are in Rust: Clipper, Voronoi diagrams, walls, layers of a mesh, kinds of surfaces |
| `crates/pack-web` | Makes `.printpack` files from PrusaSlicer's G-code |
| `tools/cura-cli` | Packs Cura's files for the web, and slices on the command line |
| `web` | The app: plain JavaScript and WebGL 2, with no dependencies |
| `printers` | The belt printers and their settings |
| `vendor/boostvoronoi` | The Voronoi builder, made faster and to give what Boost's gives (see its `CHANGES.md`) |

## Licence

The same as Cura's. What comes from Cura is under the [LGPL-3.0](LICENSE-LGPL-3.0): the settings, the app and the printers. What comes from CuraEngine is under the [AGPL-3.0](LICENSE-AGPL-3.0): the engine, its web and command line parts. PrusaSlicer's engine is under the AGPL-3.0 too. [LICENSE.md](LICENSE.md) has the details. As a whole, the app is AGPL-3.0.

This is not a product of UltiMaker or Prusa Research. Cura, UltiMaker and PrusaSlicer are their trademarks.
