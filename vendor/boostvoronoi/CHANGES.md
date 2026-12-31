# boostvoronoi 0.12.1, changed for cura-wasm

This is [boostvoronoi](https://codeberg.org/eadf/boostvoronoi_rs) by eadf, a port of Boost.Polygon's Voronoi
builder by Andrii Sydorchuk, under the Boost Software License 1.0 (see LICENSE). What is different:

- `extended_scalar/double_double.rs` is new. Circle events that need more than ordinary floating point are first
  worked out with pairs of floating point numbers that carry a bound of their error. Big integers are only used
  where that bound says the answer is in doubt, or where the last bits decide which whole unit a vertex falls on.
- `extended_scalar/extended_int.rs` is rewritten: no memory is allocated, limbs are 64 bits wide on 64 bit
  machines, and conversion to floating point takes the same steps as Boost's.
- `frexp` and `ldexp` take a short way for ordinary numbers.
- Examples, benchmarks, optional features and most of the test data are left out.
- `Builder::whole` builds diagrams the way CuraEngine has Boost build them: vertices are
  cut to whole units, and an edge between two that fall on the same unit is left out.
- A check that throws away wrong point-point-segment events is gone, since Boost lacks it. `tests/pps_problem.rs` has
  seven diagrams with such events, and what Boost gives for them.
- Circle events wait in a heap like that of GNU's `std::priority_queue`, so that events at the very same spot come up
  in the same order.
- A circle event is worked out only as well as it has to be (`How`). First with ordinary floating point and a bound of
  how far off that may be. If that bound leaves open which of two events comes first, on which side of a site one is,
  or on which whole unit its vertex falls, then with pairs of floating point numbers, and in the end in the same steps
  as Boost, so that the last bits are those of Boost. Most events go away or are far from all others.
- `Builder::build_quick` leaves the vertices as they were first worked out, each with a bound of how far off it may be,
  and gives the events along, so that the last bits of any one can be had later. `crates/prusa-engine` uses it.
- `utils/sort.rs` sorts like GNU's `std::sort` and has the heap of its `std::priority_queue`: both leave equals in an
  order of their own, and results depend on it.
- The beach line (`beach_line.rs`) is a linked list whose nodes also stand in a sorted row, in place of the skip list
  of `cpp_map`. It is asked in the same way as Boost asks its `std::map`, and answers the same.
