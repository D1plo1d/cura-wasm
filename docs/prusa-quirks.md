# What it takes to be the same as PrusaSlicer to the bit

Notes for whoever changes something in `crates/prusa-engine`.

- **`std::sort`** of GNU's library leaves equals in an order of its own, and results depend on it. `boostvoronoi::utils::sort` does the same. Where no two are equal any sort will do, which is faster.
- **`std::unordered_set`**, `hashed.rs`: outlines are joined in the order in which one goes through it.
- **`std::unordered_multimap`** gives equals last in, first out. One goes through a `std::unordered_map` in the order of its buckets (`external.rs`, `order`).
- **Heights in Clipper:** its own `==` looks at x and y alone, while that of its callers looks at the height too.
- **Eigen** adds up a turn and shift as `t + ((a + b) + c)`. A `dot` of three floats is `a + (b + c)`, one of three doubles `(a + b) + c`.
- **Numbers too large** for an `int` become the lowest one, as on x86 (`geo::whole32`).
- **Coordinates** are 32-bit nanometres and wrap around. So do squares of distances in places: the search for the nearest line (`lines.rs`) misses it now and then, always in the same way.
- **Orders that contradict themselves**, as that of the points for lightning infill: there the result depends on how `std::stable_sort` goes about it.
- **`sin`, `atan2`** and the like differ in the last digit from library to library, and a corner then goes to another micron. `glibc.rs` has glibc's, in the variant for processors that multiply and add in one step.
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
- **What a ray hits first**, for how much of a model can be seen: distances are compared as `float`, and of two that are the same the one counts that comes first in the tree. A box may only be left out by the same measure. 
- **Travels between layers** look at the layer that comes next, but at walls of the one before, if there are any. If there were none, they are looked for again.
- **Without a layer below**, how far a line hangs over is endless at both ends. Two such lines count as alike, as the difference of the two is not a number, and that is not more than anything.
- **`getline`** gives one more line than there are, an empty one, where G-code of the wipe tower ends.
- **Eigen's sums of three** depend on what they are for: a matrix by a vector is `(a + b) + c`, a length `a + (b + c)`, and a product of two matrices has the first two rows one way and the last the other, as it works on two numbers at once.
- **3MF files** have oddities of their own that the reader shares: damaged links are not looked at, bounds are those of all corners, also of ones that nothing uses, and places of parts in other files are only set at the end of the first.
- **zlib** decides what it packs how by tables and limits of its own. `deflate.rs` has those of level 6, as binary G-code is compared to the byte too.
