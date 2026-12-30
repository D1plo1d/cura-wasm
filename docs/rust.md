# PrusaSlicer in Rust: where it stands

All of PrusaSlicer's engine is to become Rust. That is some 99,000 lines of its own C++ and 70,000 of libraries, so it goes piece by piece. The slicer works all the time, and each piece gives the same files to the byte before the next one starts.

| | Piece | C++ lines | State |
|---|---|---|---|
| 1 | Clipper: cutting and offsetting outlines | 3,600 | Done: the original is no longer compiled, but to compare with |
| 2 | Arachne walls, and the Voronoi diagrams under them | 5,000 | Done: `walls.rs`, `arachne.rs`, `beading.rs`, `variable.rs`. The diagrams are in `diagram.rs` |
| 3 | From the mesh to layers (`TriangleMeshSlicer`) | 2,100 | Done: `slices.rs` |
| 4 | What is made of the layers: closing, elephant's foot, painted regions (`PrintObjectSlice`, `MultiMaterialSegmentation`, `ElephantFootCompensation`, `Feature`) | 4,500 | Mostly done: elephant's foot (`elephant.rs`), with the grid of edges that others need too (`edges.rs`), what is painted (`painted.rs`), and beams that hold two materials together (`beams.rs`). Not yet: how the slices of volumes become regions, which goes with the lists of layers and regions |
| 5 | Walls of a layer: the classic ones, thin walls, overhangs, fuzzy skin (`PerimeterGenerator`, `MedialAxis`, `FuzzySkin`, `LineSegmentation`) | 4,000 | Done: `perimeters.rs`, with lines along the middle of narrow areas (`medial.rs`), the order of Arachne's walls (`nested.rs`), fuzzy skin (`fuzzy.rs`) and what is painted with it (`pieces.rs`). `plastic.rs` is how lines of plastic are kept from here on |
| 6 | Kinds of surfaces: tops, bottoms, bridges, shells, what infill has to carry (`PrintObject`, `LayerRegion`, `BridgeDetector`) | 5,500 | Mostly done: kinds of surfaces, vertical and horizontal shells, infill of several layers, what lies on bridges (`surfaces.rs`, `inside.rs`), how tops, bottoms and bridges grow into what is around them, and which way bridges go (`grow.rs`, `external.rs`), solid infill as bridges over sparse infill (`over.rs`). What is left in `PrintObject` passes things on, or belongs to other pieces |
| 7 | Infill | 8,700 | Mostly done: everything in straight lines (`rows.rs`), which is also solid layers and supports; joining lines along the outline (`join.rs`); gyroid, both honeycombs, spirals, Hilbert's curve, zigzag lines and rings (`patterns.rs`); what keeps walls thick enough (`ensure.rs`), adaptive and support cubic (`cubes.rs`), lightning (`lightning.rs`). Not yet: `Fill.cpp`, which says what is filled how. It goes with the lists of layers and regions |
| 8 | Supports: grid, snug, trees, organic | 8,300 | Done: where supports go (`supports.rs`), with a rasteriser (`raster.rs`) and rounding of corners (`smooth.rs`); trees, with where branches may go (`tree_space.rs`), how they grow and join (`trees.rs`) and what they look like (`tree_shapes.rs`); and the lines of all of them (`support_lines.rs`) |
| 9 | Skirt, brim, wipe tower | 3,000 | Done: `brim.rs`, `tower.rs` |
| 10 | Seams, and the way from one line to the next | 7,500 | Done: the order of lines, areas and objects (`ShortestPath`, in `order.rs`), with the search tree and the queue that others need too (`near.rs`); where walls begin and end (`seams.rs`), what outer walls look like for that (`seam_points.rs`), and how much of a model can be seen from where (`sight.rs`); the way from one line to the next without crossing walls (`ways.rs`) or edges that have curled up (`curled.rs`), and how high the nozzle goes on it (`lifts.rs`) |
| 11 | G-code: writing it, cooling, pressure, and reading it again for times | 12,000 | Mostly done: writing it (`export.rs`), with what comes when (`turns.rs`), lines, travels, retractions and wiping (`writing.rs`), arcs (`arcs.rs`), loops that are opened at their seams, and scarfs (`fitted.rs`), the wipe tower (`on_tower.rs`) and the codes themselves (`writer.rs`); it gets a print as data (`print.rs`) and its settings by name (`config.rs`). Then everything that changes G-code once it is written. Slowing down for cooling and the fan (`cooling.rs`), slow changes of flow (`pressure.rs`), spirals (`spiral.rs`), the user's own replacements (`replace.rs`) with an engine for Perl's expressions (`regex.rs`), and following it as a printer would for times and filament (`estimate.rs`). Not yet: which nozzle prints when (`ToolOrdering`), how far lines hang over (`ExtrusionProcessor`), lines that meet by mistake (`ConflictChecker`), names of objects, pictures |
| 12 | Settings, profiles, and the language in start codes | 14,000 | |
| 13 | Files: STL, OBJ, 3MF, binary G-code; meshes | 9,000 | |
| 14 | What stands around it (`prusa/src`), threads, and the last of the C++ libraries | | |

## How a piece is moved

1. Its functions get a counterpart in `crates/prusa-fast`, called with plain lists: `ffi.rs` there, `prusa/src/fast_more.h` on the side of C++.
2. `prusa/src/in_rust.cpp` stands for the C++ file, which is no longer compiled. With `cmake -DCOMPARE=ON` both are, every call goes to both, and the program stops where they differ.
3. That build slices everything in `prusa/test/exact.mjs`, and damaged models with `prusa/test/broken.mjs`. For infill and walls, `compare-shapes` (`prusa/test/shapes.cpp`) also fills thousands of random areas and puts random lines in order, within minutes. Walls get random layers below and above them. `prusa/test/paint.mjs` slices models with spots of colour anywhere on them: what is left of outlines there has many ends that are as far from each other, which finds mistakes that nothing else does. `prusa/test/tower.mjs` prints with several materials and any settings for the wipe tower, `prusa/test/brim.mjs` models that stand within and on each other, `prusa/test/supports.mjs` with supports of all kinds, `prusa/test/seams.mjs` with seams of all kinds, some of them painted, `prusa/test/ways.mjs` with travels around walls, objects and curled edges, `prusa/test/written.mjs` with any settings of what G-code looks like; there whole files are compared. `compare-text` (`prusa/test/text.cpp`) makes up G-code, with all that start and end codes may hold, and replacements with random expressions.
4. Then the ordinary build is held against PrusaSlicer itself, natively and in WebAssembly, as on every change.

A function that is only part of a C++ file stays there within `#ifdef COMPARE`, under a name that begins with `old_`.

As more is in Rust, whole stages call each other there, and the lists in between go away.

## What it takes to be the same to the bit

- **`std::sort`** of GNU's library leaves equals in an order of its own, and results depend on it. `boostvoronoi::utils::sort` does the same. Where no two are equal any sort will do, which is faster.
- **`std::unordered_set`**, `hashed.rs`: outlines are joined in the order in which one goes through it.
- **`std::unordered_multimap`** gives equals last in, first out. One goes through a `std::unordered_map` in the order of its buckets (`external.rs`, `order`).
- **Heights in Clipper:** its own `==` looks at x and y alone, while that of its callers looks at the height too.
- **Eigen** adds up a turn and shift as `t + ((a + b) + c)`. A `dot` of three floats is `a + (b + c)`, one of three doubles `(a + b) + c`.
- **Numbers too large** for an `int` become the lowest one, as on x86 (`geo::whole32`).
- **Coordinates** are 32-bit nanometres and wrap around. So do squares of distances in places: the search for the nearest line (`lines.rs`) misses it now and then, always in the same way.
- **Orders that contradict themselves**, as that of the points for lightning infill: there the result depends on how `std::stable_sort` goes about it.
- **`sin`, `atan2`** and the like come from the C library of the build, which for WebAssembly is glibc's (`prusa/libm`).
- **Order in threads:** where the original leaves the order to chance, `same-each-time.patch` settles it in the original too.
- **Diagrams that are not sound:** Boost makes one now and then, mostly where lines nearly touch. The original then turns the outline by 30, 36, 25.7 and 16.4 degrees until one is sound, and so does Rust. A side of a nanometre may vanish in that, which Boost keeps as a side without a length. Where none is sound, which takes thousands of random areas to come upon, the original goes on with what it has, and its lines depend on places that are not numbers. That is not copied: narrow areas get the lines of the last diagram, and walls are left to infill.
- **Boost's expressions** have habits of their own, which `regex.rs` shares: a repetition at the front lets the search skip ahead, now and then past a match; what brackets caught in `(?>…)` stays caught; a turn of a loop that takes nothing ends it. Left out are recursion, `\X`, `(?|` and names of characters, which it refuses. `($){2}` and references to a bracket from inside it can differ.
- **Memory given back:** when the original joins lines of a brim, it looks up others by where they were in memory before. `same-each-time.patch` keeps them there.
- **What the original's viewer needs** and nobody else, such as the real speed along each move, `estimate.rs` leaves out. An arc is made of a million pieces at most: with a radius but no way to go, the original never ends.
- **Eigen** adds four products as `(a + c) + (b + d)`.
- **Stack:** Safari has little, so nothing may call itself once for each point of an outline.
- **Supports that branch** depend on the order in which threads place their tips, and on how many cores there are. The original has one here, and Rust gives the same with any number.
- **What the original meant but does not do**, Rust does not do either: branches of trees that end in the air do not go on to the ground, as an area is asked for its size before it is set, and the pattern below dense layers has the same direction in every layer.
- **Where the original stops**, Rust goes on: trees without dense layers read from an empty list there, and branches that reach above the object read past the end of its layers.
- **What a ray hits first**, for how much of a model can be seen: distances are compared as `float`, and of two that are the same the one counts that comes first in the tree. A box may only be left out by the same measure. Until this was in Rust, 0.1 % of the points on some models were a little off, and with them now and then a seam.
- **Travels between layers** look at the layer that comes next, but at walls of the one before, if there are any. If there were none, they are looked for again.
- **Without a layer below**, how far a line hangs over is endless at both ends. Two such lines count as alike, as the difference of the two is not a number, and that is not more than anything.
- **`getline`** gives one more line than there are, an empty one, where G-code of the wipe tower ends.
