# Cura in the browser

[UltiMaker Cura](https://github.com/Ultimaker/Cura)'s slicer, ported to Rust and running as WebAssembly on all the cores of a phone or a computer. Models stay on the device: there is no server.

![The app on a desktop and on a phone](docs/app.jpg)

- **Cura's settings.** The 615 printers, 223 materials, quality profiles and formulas of Cura 5.14.0 are read from Cura's own files. The settings of a print are worked out as Cura does.
- **CuraEngine's paths.** Arachne walls, skins, infill, supports, brims, rafts, bridging, combing, seams and cooling follow CuraEngine 5.14.0. On our test models the plastic comes out within 1% for walls, skin and infill.
- **Tree supports**, with Cura's settings and branch shapes, but with a simpler way of our own to find each branch's path.
- **Conveyor belt printers**, which Cura does not have: Creality CR-30, IdeaFormer IR3 V2, and a general one to adjust.
- **Phones and desktops**, light and dark, and without a network once it has been opened.

## Speed

CuraEngine is Cura's own engine, running natively. The app ran on the same machine, and both used all four cores (AMD EPYC 9V45). More than 100% means that the browser is faster.

| Model | CuraEngine 5.14.0 | Chrome | speed | WebKit (Safari's engine) | speed |
|---|---|---|---|---|---|
| Sample part | 2.06 s | 0.83 s (first 1.24 s) | 249% | 0.82 s (first 1.22 s) | 250% |
| Stanford bunny, 90 mm | 3.31 s | 1.65 s (first 2.15 s) | 200% | 1.66 s (first 2.62 s) | 200% |
| Armadillo, 120 mm | 5.20 s | 2.58 s (first 3.01 s) | 202% | 2.62 s (first 2.96 s) | 199% |
| Armadillo, supports | 17.18 s | 6.24 s (first 6.59 s) | 275% | 6.17 s (first 6.67 s) | 279% |

On a Mac with an Apple M1, limited to three cores:

| Model | CuraEngine 5.14.0 | Chrome | speed | WebKit (Safari's engine) | speed |
|---|---|---|---|---|---|
| Sample part | 1.80 s | 0.87 s (first 1.27 s) | 208% | 0.83 s (first 1.27 s) | 217% |
| Stanford bunny, 90 mm | 3.62 s | 1.73 s (first 2.83 s) | 209% | 1.67 s (first 2.07 s) | 217% |
| Armadillo, 120 mm | 5.56 s | 2.80 s (first 3.22 s) | 199% | 2.72 s (first 3.12 s) | 205% |
| Armadillo, supports | 17.93 s | 7.61 s (first 8.08 s) | 236% | 6.82 s (first 7.43 s) | 263% |

The first time a page slices, the browser is still compiling. Every change is timed like this in CI, on Linux and on an Apple M1; the tables are in the summaries of the "Check" runs.

The app has a speed test under "⋯" that slices the same sample part, so any device can be compared. It compares with the four-core server above. An iPhone 16e slices the part in 1.7 s on one core, which is 121% of that server's speed. With all of its cores it has not been measured.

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

Tests: `cargo test --workspace --release` and, after a build, `node web/test/app.mjs`. `web/test/versus.mjs` compares with a CuraEngine that you give it.

There is also a command line: `cargo run --release -p cura-cli -- slice web/dist/data creality_ender3 out.gcode model.stl -s infill_sparse_density=30`.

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

`about` has the print's `time` in seconds, `grams`, `filament` in mm, `layers`, `warnings`, and the path for a preview. `e.progress` goes from 0 to 1 while it slices, and `e.stop()` stops it. `describe` gives the printer's nozzles, qualities and every setting with its value, limits and whether it applies. `data/printers.json` lists the printers.

A page that embeds it has to be isolated (the two headers above) for more than one core. The licence of the engine is AGPL-3.0: an app that includes it has to offer its source under compatible terms.

## Conveyor belt printers

The layers are tilted, by 45° unless "Gantry Angle" says otherwise, and grow along the belt, which has no end. In the G-code, Y goes up the gantry and Z moves the belt, which only ever goes forward. The first line of each layer lies on the belt, so it is printed slowly and with more plastic, as a first layer. A brim is a strip along the belt. Copies line up along the belt.

Lifting the nozzle, rafts, skirts and spiral vases make no sense on a belt and are left out.

**No belt printer has printed this G-code yet.** The start codes and the direction of X follow what is documented for these printers. Watch the first print, and turn on "Reverse Belt Printer's X" if it comes out mirrored.

## What is not ported

A setting that is not there yet says so in the app, and again after slicing if it was changed.

- More than one extruder: prime towers, ooze shields, and everything else for them. Printers with several print with the first.
- Tree supports on a belt (ordinary ones are made instead), support towers, conical supports.
- Lightning, cross and cubic subdivision infill.
- Settings for one model only, printing one model after the other, and intent profiles.
- Scarf seams, coasting, and a separate style for the lowest skins ("flooring").
- Output other than G-code, such as UltiMaker's `.ufp`; and Cura's plugins, marketplace and printer connections.

## How it is made

| | |
|---|---|
| `crates/cura-settings` | Printer definitions, profiles, and the formulas in them |
| `crates/cura-engine` | The slicer: meshes, outlines, walls, skins, supports, paths, G-code |
| `crates/cura-web` | What the page calls, threads, and the memory allocator (the only `unsafe` in the slicer) |
| `tools/cura-cli` | Packs Cura's files for the web, and slices on the command line |
| `web` | The app: plain JavaScript and WebGL 2, with no dependencies |
| `printers` | The belt printers and their settings |
| `vendor/boostvoronoi` | The Voronoi builder, made faster (see its `CHANGES.md`) |

## Licence

The same as Cura's. What comes from Cura is under the [LGPL-3.0](LICENSE-LGPL-3.0): the settings, the app and the printers. What comes from CuraEngine is under the [AGPL-3.0](LICENSE-AGPL-3.0): the engine, its web and command line parts. [LICENSE.md](LICENSE.md) has the details. As a whole, the app is AGPL-3.0.

This is not an UltiMaker product. Cura and UltiMaker are their trademarks.
