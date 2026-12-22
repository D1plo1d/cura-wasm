# boostvoronoi 0.12.1, changed for cura-wasm

This is [boostvoronoi](https://codeberg.org/eadf/boostvoronoi_rs) by eadf, a port of Boost.Polygon's Voronoi
builder by Andrii Sydorchuk, under the Boost Software License 1.0 (see LICENSE). What is different:

- `extended_scalar/double_double.rs` is new. Circle events that need more than ordinary floating point are first
  worked out with pairs of floating point numbers that carry a bound of their error. Big integers are only used
  where that bound says the answer is in doubt.
- `extended_scalar/extended_int.rs` is rewritten: no memory is allocated, limbs are 64 bits wide on 64 bit
  machines, and conversion to floating point rounds correctly.
- `frexp` and `ldexp` take a short way for ordinary numbers.
- Examples, benchmarks, optional features and most of the test data are left out.
