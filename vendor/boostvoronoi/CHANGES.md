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
- The feature `whole`, which the slicer uses, builds diagrams the way CuraEngine has Boost build them: vertices are
  cut to whole units, an edge between two that fall on the same unit is left out, and a check that throws away wrong
  point-point-segment events is off, since Boost lacks it.
- Circle events wait in a heap like that of GNU's `std::priority_queue`, so that events at the very same spot come up
  in the same order. Events that are nearly at one spot
  are worked out again with big integers before they are compared, so that their last bits are those of Boost.
