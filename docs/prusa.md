# PrusaSlicer's engine in the browser

This is PrusaSlicer 2.9.8 on its way to Rust. What has been moved is in `crates/prusa-engine`; the rest is its own C++, compiled to WebAssembly. `prusa/get.sh` fetches the source from Prusa's repository and applies `prusa/patches`; nothing of it is kept in this repository. Around it stand small replacements for what a browser has no use for or does otherwise.

| | |
|---|---|
| `prusa/patches/hashes-of-64-bits.patch` | Hash tables have the same order as on a 64-bit computer |
| `prusa/patches/nothing-kept.patch` | A print keeps nothing for the next one: PrusaSlicer has values that stay as the first print of the program had them |
| `prusa/patches/same-each-time.patch` | Where the original gives something else each time, one of its answers, always the same (below) |
| `prusa/patches/faster.patch`, `patches/boost` | Calls to the parts in Rust, and the same results sooner: what nothing asks for is left out, and results that come up again are looked up |
| `crates/prusa-engine` | The parts in Rust, see below. `prusa/src/fast.h` and `fast_more.h` are how C++ calls them. `process_in_rust.cpp` hands a print over, `export_in_rust.cpp` has its G-code written |
| `prusa/shim/tbb*` | One pool of threads for all prints in place of oneTBB |
| `prusa/shim/clipper` | Clipper's names for C++, with the work done in Rust |
| `prusa/shim/wasm` | GCC's sorting, hash tables and random numbers, whose order ends up in the G-code |
| `prusa/libm` | glibc's sine, power and so on, taken from its source: other libraries differ in the last digit, and a corner then goes to another micron |
| `prusa/src` | What the page calls: printers and profiles, models, painting, several printers at once, the list of settings |

## The parts in Rust

All of it is to become Rust, one piece after the other: [rust.md](rust.md) has the plan. Each has to give the same files to the byte before the next one starts, so that the slicer works all the time and a mistake shows in the piece that made it.

| | |
|---|---|
| `clipper.rs`, `offset.rs` | Clipper: cutting, joining and offsetting outlines. `prusa/shim/clipper` gives the C++ that is left what it used to get from the original |
| `whole.rs`, `object.rs`, `print.rs` | A print from its models to all that G-code is made from, an object with its layers, and a print as those who write G-code see it |
| `diagram.rs`, `vendor/boostvoronoi` | The Voronoi diagram of an outline, and whether it is sound. Where it is not, the outline is turned a little and tried again |
| `arachne.rs`, `beading.rs`, `walls.rs`, `variable.rs` | From an outline to walls whose width changes, and rings of those as infill: PrusaSlicer's `WallToolPaths` |
| `perimeters.rs`, `nested.rs`, `medial.rs`, `fuzzy.rs`, `pieces.rs` | The walls of a layer: which there are and in which order, thin ones and gaps, those over air, and rough ones |
| `plastic.rs` | Lines of plastic, with how wide and high they are and what they are for |
| `slices.rs` | From a mesh to the outlines of its layers: `TriangleMeshSlicer` |
| `surfaces.rs`, `inside.rs` | Which parts of a layer are tops, bottoms and inside, and what has to be solid |
| `grow.rs`, `external.rs` | How tops, bottoms and bridges grow into what is around them, and which way bridges go |
| `painted.rs`, `beams.rs` | Which parts of a layer have which colour, and beams that hold two materials together |
| `elephant.rs`, `edges.rs` | The first layer made smaller where it is pressed onto the bed |
| `rows.rs`, `join.rs`, `patterns.rs` | Infill: in straight lines, also for solid layers and supports, how lines are joined along the outline, and other patterns |
| `ensure.rs`, `cubes.rs`, `lightning.rs` | Infill that keeps walls thick enough, adaptive cubes, and lightning. `lines.rs` and `rstar.rs` find what is near |
| `over.rs` | Solid infill as bridges over sparse infill |
| `order.rs`, `near.rs` | In which order lines are drawn, so that the ways between them are short |
| `memo.rs` | Keeps results for shapes that come up again |
| `ops.rs` | `ClipperUtils`: joining, cutting and growing islands with holes in them |
| `par.rs` | Work for all cores, on the threads that C++ has |
| `deep.rs` | Whether anything is left of an area if it gets smaller, without making it smaller |

## What was compared, and with what

The reference is PrusaSlicer 2.9.8 built from its unchanged source with GCC for 64-bit Linux, as `prusa/original.sh` does it. Each print goes to it as a project file. Files are compared whole, to the byte, comments and settings included, with the clock standing still because the date is in them.

Builds for Windows and Mac use other compilers and other maths libraries. They were not compared, and may differ from the Linux build in last digits.

## Where the original does not agree with itself

It gives other G-code from one run to the next in these cases. There is no single right answer to be equal to, so this always gives the same one, and it is held against the original with only `same-each-time.patch`:

- **Fuzzy skin** takes its random numbers from the computer. *Here:* from the place on the outline.
- **Lightning infill** shares `rand()` between threads, and reads a point that may never have been written.
- **Lines in one direction** (monotonic) in an outline that pinches itself off, in about 2 of 10,000 random shapes: it reads what is in memory in front of a list, and may crash. *Here:* it takes the line next to it that overlaps. This has not come up in a print.
- **Labels of objects** (for skipping one of them on the printer) are numbered in the order of memory addresses. *Here:* in the order of the models.
- **With more than one thread**: the order of the lines a mesh is cut into, of inner brims, and the spacing of the first line of supports, which stays as the first thread to get there had it. The reference runs on one thread, where these are always the same.
- `random()` in custom G-code stays random.

## What is different on purpose

- A few profiles (QIDI's) have extruder 0 for walls and infill, which PrusaSlicer's command line refuses to print. *Here* it is the first extruder.
- A model that does not fit on the bed is refused, as in PrusaSlicer's window. Its command line prints it.
- No warnings that a model would do better with supports, and no pictures of the print in the file.

## What is not in it

Resin printers, STEP files, cutting models, text and drawings on models, layer heights drawn by hand, G-code scripts to run afterwards, and sending to a printer.

## Several printers at once

They are sliced one after the other, each with all cores, and the next begins while the file of the last is written. An outline that was offset, cut or filled before with the very same numbers is not worked out again, whichever printer it was for. The key is 128 bits over everything that goes in. What a printer gets does not depend on the others: `prusa/test/same.mjs` compares sets picked at random with each printer alone.

How much that saves depends on the profiles. Printers of one family mostly differ in bed, speeds and start code, so nearly everything is found again. Printers of different makers usually differ in layer height or line widths, and then only what depends on the model alone is.
