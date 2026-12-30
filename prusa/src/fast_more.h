// More of what `crates/prusa-fast` does, see fast.h
#pragma once
#include "fast.h"

extern "C" {
// 1 if some point in the outlines, the first around all others, is for sure farther than d from all of them. 0 says nothing.
int32_t fast_deeper(const FastPoint *points, const uint32_t *ends, size_t count, double d);

// Work for all cores: calls `run(ctx, i)` for each i below `count`.
void fast_threads(void (*each)(size_t count, const void *ctx, void (*run)(const void *, size_t)));

struct FastMesh { const float *corners; const int32_t *faces; const uint8_t *colors; size_t corner_count, face_count; };
// Modes are those of MeshSlicingParams::SlicingMode.
struct FastSlicing { double place[3][4]; int32_t mode, mode_below; size_t below; float closing, extra; double resolution; };
struct FastLayers;
// Outlines whose points stand one after the other. Holes come after what they are in.
struct FastLayer { const FastPoint *points; const uint32_t *ends; const uint8_t *holes, *colors; size_t count; };
FastLayers *fast_slice(const FastMesh *mesh, const float *zs, size_t count, const FastSlicing *how, int32_t islands, int32_t one);
FastLayers *fast_slabs(const FastMesh *mesh, const float *zs, size_t count, const double (*place)[3][4], int32_t top, int32_t bottom);
FastLayer   fast_layer(const FastLayers *all, size_t k);
void        fast_layers_free(FastLayers *all);

// Islands with holes, points one after the other. `holes` and `kinds` can be missing; there is one of the latter for each island.
struct FastShape { const FastPoint *points; const uint32_t *ends; const uint8_t *holes, *kinds; size_t count, islands; };
struct FastSurfacesHeld;
// `from`: which surface each is a copy of, or -1
struct FastSurfaces { FastShape shape; const int32_t *from; };
// See crates/prusa-fast/src/surfaces.rs and ffi.rs for these. Shapes that are not there are null.
FastSurfacesHeld *fast_kinds(const FastShape *own, const FastShape *above, const FastShape *below, const FastShape *below_own, float opening, uint8_t bottom);
FastSurfacesHeld *fast_within(const FastShape *own, const FastShape *fill);
// The first layer smaller, without kinds: see crates/prusa-fast/src/elephant.rs. Both are in mm.
FastSurfacesHeld *fast_elephant(const FastShape *s, double width, double by);
FastSurfaces      fast_surfaces(const FastSurfacesHeld *s);
void              fast_surfaces_free(FastSurfacesHeld *s);
struct FastRegion { FastShape slices, fill, inside; int32_t solid_spacing; float reach, walls, narrowest; };
struct FastLevel { double print_z, bottom_z; FastShape slices; };
struct FastSolid { int32_t top_layers, bottom_layers; double top_thickness, bottom_thickness; int32_t partial; };
struct FastShells;
FastShells *fast_shells(const FastLevel *levels, size_t level_count, const FastRegion *regions, size_t region_count, size_t count, int32_t all, const uint32_t *wanted, const FastSolid *solid, size_t wanted_count);
int32_t     fast_shell(const FastShells *s, size_t wanted, size_t layer, size_t what, FastShape *to);
void        fast_shells_free(FastShells *s);

// Surfaces of several layers with all that is known of them: see crates/prusa-fast/src/inside.rs.
struct FastMore { double thickness, bridge_angle; uint16_t layers, extra_perimeters; };
struct FastPlace { double print_z, bottom_z, height; int32_t first; float outer_width, solid_width, clearance; double least; };
struct FastHorizontal { int32_t every, every_kind, shells, top_layers, bottom_layers, hollow; double top_thickness, bottom_thickness; };
struct FastStack;
FastStack *fast_stack(const FastShape *shapes, const FastMore *const *more, size_t count);
FastShape  fast_stack_at(const FastStack *s, size_t k, const FastMore **more);
void       fast_stack_free(FastStack *s);
void       fast_horizontal(FastStack *all, const FastStack *slices, const FastPlace *levels, const FastHorizontal *how);
void       fast_combine(FastStack *all, const FastPlace *levels, double most, size_t layers);
// `solid_spacing` and the others are in nanometres, `angle` in degrees. See crates/prusa-fast/src/external.rs.
struct FastLines { int32_t outer_width, outer_spacing, inner_spacing, solid_spacing, walls; double angle; };
void       fast_external(FastStack *all, const FastLines *lines);
// Solid infill as bridges over sparse infill: see crates/prusa-fast/src/over.rs.
struct FastHow { int32_t full, lightning; double turn; int32_t solid_spacing, width, spacing; float spacing_mm, height; };
struct FastFloors;
FastFloors     *fast_floors(const FastStack *all, const FastShape *fill, const FastHow *how, const double *print_z, size_t regions);
const uint32_t *fast_floors_from(const FastFloors *f, size_t *count);
void            fast_floors_lightning(FastFloors *f, FastShape *out);
void            fast_floors_end(FastFloors *f, const FastShape *lines, FastStack *all);
void       fast_above_bridges(FastStack *all, const size_t *regions, size_t count, float by);

// Infill in straight lines: see crates/prusa-fast/src/rows.rs for what these mean.
struct FastRow { float angle; FastPoint through; double spacing, overlap; float density; int32_t longest, adjust, apart, one_way, steady, object[4]; };
struct FastSweep { float turn; FastPoint through; double back; int32_t margin, spacing, shift; };
struct FastPattern { int32_t kind; float angle; FastPoint through; double spacing, z, resolution, open; float density, anchor, most; int32_t adjust, odd, clockwise, object[4]; };
struct FastRowsHeld;
struct FastRows { const FastPoint *points; const uint32_t *ends; size_t count; const FastPoint *outer; const uint32_t *outer_ends; size_t outer_count; const uint8_t *holes; double spacing; int32_t failed; };
FastRowsHeld *fast_rows(const FastShape *s, const FastRow *how);
FastRowsHeld *fast_hatch(const FastShape *s, float angle, int32_t out, const FastSweep *sweeps, size_t count);
FastRowsHeld *fast_grid(const FastShape *s, int32_t spacing, int32_t left, int32_t right);
// Gyroid, honeycombs, spirals and so on, in one area
FastRowsHeld *fast_pattern(const FastShape *s, const FastPattern *how);
// Both halves of FillEnsuring. What the first leaves open is in `outer`, with `holes`.
struct FastThick { const FastPoint *points; const uint32_t *ends; const double *width; const uint8_t *caps; size_t count; };
FastRowsHeld *fast_ensure(const FastShape *s, double angle, int32_t width, double overlap, FastPoint *from);
void          fast_ensure_end(const FastThick *lines, const FastPoint *from, int32_t width, double angle, void (*take)(void *, const FastThick *), void *ctx);
// Lines along the middle of one area, for `take`. 0: it could not be done as in the original.
int32_t       fast_axis(const FastShape *s, double least, double most, void (*take)(void *, const FastThick *), void *ctx);
// Adaptive infill: cubes around a mesh and triangles of overhangs, and the lines along them. `up` may be null. turn: three rows
struct FastCubes;
FastCubes    *fast_cubes(const FastMesh *mesh, const double *more, size_t count, double gap, const double *up, const double *turn);
void          fast_cubes_free(FastCubes *c);
FastRowsHeld *fast_cubic(const FastCubes *c, const FastShape *s, const FastPattern *how);
// Lightning infill: trees for what is to be filled in each layer, and the lines along them
struct FastTrees;
struct FastTreeHow { int32_t reach, wall, prune, straighten; };
FastTrees    *fast_trees(const FastShape *layers, size_t count, const FastTreeHow *how);
void          fast_trees_free(FastTrees *t);
FastRowsHeld *fast_lightning(const FastTrees *t, size_t layer, const FastShape *s, double overlap, const FastPattern *how);
// Joins lines along the outlines around them, or those of the base of supports. bounds: left, top, right, bottom
FastRowsHeld *fast_join(const FastShape *lines, const FastShape *around, const int32_t *bounds, double spacing, float anchor, float most);
FastRowsHeld *fast_hold(const FastShape *lines, const FastShape *around, const int32_t *bounds, double spacing, double gap, double first);
// Lines in an order that has short ways between them
FastRowsHeld *fast_order(const FastShape *lines);
// The same for things that each begin and end at two of `ends`: gives twice their numbers, and one more if they are to be turned.
size_t        fast_chain(const FastPoint *ends, size_t count, const uint8_t *turns, const FastPoint *start, uint32_t *out);
FastRows      fast_rows_at(const FastRowsHeld *s);
void          fast_rows_free(FastRowsHeld *s);

// Keeps up to `most` bytes of results for shapes that come up again, or with 0 none. Forgets all there is.
void fast_memo(size_t most);
}
