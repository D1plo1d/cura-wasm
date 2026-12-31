# PrusaSlicer in Rust

This is PrusaSlicer 2.9.8 from its models, settings and profiles to G-code, ported to Rust: some 99,000 lines of its own C++ and what it used of 70,000 lines of libraries have become 60,000 lines in `crates/prusa-engine`. It gives the same files to the byte. The port went piece by piece, and for each a build with both ran every call twice and stopped where the two differed. Nothing in C++ is left; that build is in the history of this repository, up to December 2026. [prusa-quirks.md](prusa-quirks.md) has what it took to be the same to the last bit.

| | |
|---|---|
| `crates/prusa-engine` | All of it, see below |
| `crates/prusa-web` | What the page calls, under the same names as in `crates/cura-web` |
| `tools/prusa-cli` | A command line, for tests, and to put printers together from Prusa's profiles |
| `prusa/get.sh` | Fetches those profiles |
| `prusa/original.sh` | Builds PrusaSlicer itself from its unchanged source, to compare with |
| `prusa/patches/same-each-time.patch` | For the comparison only: where the original gives something else each time, one of its answers, always the same (below) |
| `prusa/test` | The comparisons |

## Where things are

| | |
|---|---|
| `slicer.rs` | What the page calls: printers, models, and slicing for all of them |
| `setup.rs`, `options.rs` | A printer with what the user chose, the list of settings, and settings by name with how each is read and written. `options.json` has all of them as PrusaSlicer's own program lists them, and `pages.json` the order of its window |
| `files.rs`, `project.rs`, `zip.rs`, `xml.rs` | STL, with damaged ones repaired as admesh does it, OBJ and 3MF, and projects for the original |
| `model.rs`, `paint.rs` | Models with their places and parts, and how what is painted becomes triangles |
| `one.rs`, `start.rs`, `check.rs` | One print from start to end; which settings each part of a model has; what cannot be printed |
| `codes.rs` | The language in start codes, and in the conditions of profiles |
| `whole.rs`, `object.rs`, `print.rs` | A print from its models to all that G-code is made from, an object with its layers, and a print as those who write G-code see it |
| `slices.rs`, `heights.rs` | How high layers are, and from a mesh to their outlines: `TriangleMeshSlicer` |
| `clipper.rs`, `offset.rs`, `ops.rs`, `deep.rs` | Clipper: cutting, joining and offsetting outlines |
| `diagram.rs`, `vendor/boostvoronoi` | The Voronoi diagram of an outline, and whether it is sound. Where it is not, the outline is turned a little and tried again |
| `arachne.rs`, `beading.rs`, `walls.rs`, `variable.rs` | From an outline to walls whose width changes, and rings of those as infill: `WallToolPaths` |
| `perimeters.rs`, `nested.rs`, `medial.rs`, `fuzzy.rs`, `pieces.rs` | The walls of a layer: which there are and in which order, thin ones and gaps, those over air, and rough ones |
| `ready.rs`, `islands.rs`, `surfaces.rs`, `inside.rs`, `grow.rs`, `external.rs`, `over.rs` | From slices to what is filled: tops, bottoms and shells, how they and bridges grow into what is around them, which way bridges go, and what lies on sparse infill |
| `painted.rs`, `beams.rs`, `mixed.rs` | Which parts of a layer have which colour, beams that hold two materials together, and filaments mixed from others |
| `elephant.rs`, `edges.rs` | The first layer made smaller where it is pressed onto the bed |
| `fills.rs`, `rows.rs`, `join.rs`, `patterns.rs`, `ensure.rs`, `cubes.rs`, `lightning.rs` | Infill: what is filled how, straight lines, how they are joined along the outline, other patterns, what keeps walls thick enough, adaptive cubes, and lightning |
| `supports.rs`, `tree_space.rs`, `trees.rs`, `tree_shapes.rs`, `support_lines.rs`, `holding.rs` | Supports: grid, snug, trees and organic |
| `brim.rs`, `tower.rs`, `nozzles.rs` | Skirt and brim, the wipe tower, and which nozzle prints when |
| `seams.rs`, `seam_points.rs`, `sight.rs`, `order.rs` | Where walls begin, how much of a model can be seen from where, and in which order lines, areas and objects come |
| `export.rs`, `turns.rs`, `writing.rs`, `fitted.rs`, `arcs.rs`, `on_tower.rs`, `ways.rs`, `curled.rs`, `lifts.rs`, `writer.rs` | Writing G-code: what comes when, lines and arcs, scarfs, travels around walls and curled edges, retractions |
| `cooling.rs`, `pressure.rs`, `spiral.rs`, `replace.rs`, `regex.rs`, `hang.rs` | What changes G-code once it is written, with an engine for Perl's expressions for the user's replacements, and how far lines hang over |
| `estimate.rs` | Follows the G-code as a printer would, for times and filament |
| `file.rs`, `bgcode.rs`, `deflate.rs` | The whole file with the user's codes, and binary G-code with zlib's, heatshrink's and MeatPack's packing |
| `plastic.rs`, `lines.rs`, `rstar.rs`, `near.rs`, `raster.rs`, `smooth.rs` | Lines of plastic, and what finds things that are near |
| `glibc.rs`, `math.rs`, `text.rs`, `hashed.rs` | Sines, numbers as text and hash tables just as the original's libraries have them |
| `par.rs`, `memo.rs` | Work for all cores, and results for shapes that come up again |

## What was compared, and with what

The reference is PrusaSlicer 2.9.8 built from its unchanged source with GCC for 64-bit Linux, as `prusa/original.sh` does it. Each print goes to it as a project file. Files are compared whole, to the byte, comments and settings included, with the clock standing still because the date is in them. What the browser runs is held against the command line in the same way, by `prusa/test/wasm.mjs`, which starts it in Node with the page's own workers.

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
