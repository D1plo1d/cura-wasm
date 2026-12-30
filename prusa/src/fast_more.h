// More of what `crates/prusa-fast` does, see fast.h
#pragma once
#include "fast.h"

extern "C" {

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
// Lines whose width changes. ends: where the points of each end. width: two for each part of a line. caps: two for each line
struct FastThick { const FastPoint *points; const uint32_t *ends; const double *width; const uint8_t *caps; size_t count; };
// Rings that fill an area, for `take`: with `ensure` straight lines first, and rings where those do not fit. The settings are
// in nanometres, and those of Arachne. See crates/prusa-fast/src/variable.rs.
struct FastVariable { int32_t transition_length, distribution, min_feature, min_bead, transition_deviation; float transition_angle; };
struct FastRings { int32_t width, ensure, clockwise; double height, open, angle, overlap; };
void          fast_rings(const FastShape *s, const FastRings *how, const FastVariable *variable, void (*take)(void *, const FastThick *), void *ctx);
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

// Lines of plastic. For each part what it is and how many follow: 0 a path (1 if it can be turned), 1 paths in a row, 2 a loop of
// them, 3 one with no contour in it, 4 parts that stay in this order, 5 others. `counts`: how many walls, gaps and areas there are
// after each surface. failed: 1 too little space, 2 too little plastic. See crates/prusa-fast/src/plastic.rs.
struct FastFlow { float width, height, spacing, nozzle; int32_t bridge; };
struct FastStroke { double volume; float width, height; uint16_t role, crossing; int32_t wall; };
struct FastPlastic { const int32_t (*parts)[2]; size_t count; const FastStroke *how; const uint32_t *ends; size_t paths; const FastPoint *points; const uint32_t (*counts)[3]; FastShape fill; int32_t failed; };
struct FastPlasticHeld;
FastPlastic fast_plastic_at(const FastPlasticHeld *p);
void        fast_plastic_free(FastPlasticHeld *p);
// One line whose width changes, in pieces
FastPlasticHeld *fast_pieces(const FastThick *line, uint16_t role, const FastFlow *flow, float step, float merge, int32_t wall);
// The walls in a region of a layer: see crates/prusa-fast/src/perimeters.rs.
struct FastFuzzy { int32_t kind; double thickness, distance; };
struct FastPerimeters {
    FastFlow  outer, inner, bridge, solid;
    double    height, resolution, nozzle, overlap;
    int32_t   overlap_percent, layer;
    double    infill_width;
    FastFuzzy fuzzy;
    int32_t   walls, one_on_top, one_on_first, arachne, spiral, overhangs, detect, extra, gaps, thin, outer_first, brim, hollow;
    FastVariable variable;
};
FastPlasticHeld *fast_perimeters(const FastShape *surfaces, const int32_t *more, const FastShape *lower, const FastShape *upper,
                                  const FastShape *regions, const FastFuzzy *fuzzy, size_t count, const FastPerimeters *how);

// Painted parts of layers: see crates/prusa-fast/src/painted.rs. `faces`: a mesh for each colour, or null. `regions`: those of all
// layers, with `region_ends`. Gives the layers one after the other, with an entry for each colour but the first.
struct FastBody { double place[3][4]; FastMesh mesh; const FastMesh *faces; };
struct FastPaintRegion { int32_t nozzle, top, bottom, gaps; float width, spacing; };
struct FastPainting { size_t colors; float depth, interlock; int32_t beam, flat, tops, bottoms; };
FastLayers *fast_painted(const FastShape *layers, const float *zs, size_t count, const FastPaintRegion *regions, const uint32_t *region_ends, const FastBody *bodies, size_t body_count, const FastPainting *how);
// Beams that hold materials together: see crates/prusa-fast/src/beams.rs. `slices`: those of all regions of all layers. `wall`: how wide
// outer walls are. Gives the slices back, changed.
struct FastBeamRegion { int32_t nozzle, wall; };
struct FastBeams { size_t regions; double turn; int32_t layers, depth, margin, width; };
FastLayers *fast_beams(const FastShape *slices, size_t count, const FastBeamRegion *regions, const FastBeams *how);

// G-code. `take` gets what comes out.
typedef void (*FastTake)(void *, const char *, size_t);
// Slows a layer down so that it can cool, and sets the fan: see crates/prusa-fast/src/cooling.rs. `nozzles`: for each number that
// one can have. `used`: those that print
struct FastNozzle { float least_speed, slow_below, fan_below; double transition; int32_t cools, logic, least_fan, most_fan, bridge_fan, full_from, off_until, always; };
struct FastCooling { const FastNozzle *nozzles; size_t nozzle_count; const uint32_t *used; size_t used_count; const char *change; size_t change_length; int32_t filament, relative, remarks, fan, layer; };
struct FastCoolingState { float at[5]; int32_t fan; uint32_t nozzle; };
void fast_cooling(const char *text, size_t length, const FastCooling *how, FastCoolingState *state, FastTake take, void *ctx);
// Changes the flow of plastic slowly: see crates/prusa-fast/src/pressure.rs. Takes a layer, or null, and gives the one before if `give`.
// 0: a number in it could not be read.
struct FastPressure;
FastPressure *fast_pressure_new(double rise, double fall, const double *filaments, size_t count, int32_t relative);
void          fast_pressure_free(FastPressure *p);
int32_t       fast_pressure(FastPressure *p, const char *text, size_t length, int32_t give, FastTake take, void *ctx);
// Makes one spiral of the rings of layers: see crates/prusa-fast/src/spiral.rs. filament: the letter for it, or 0
struct FastSpiral;
FastSpiral *fast_spiral_new(float z, int32_t filament, int32_t relative, float reach);
void        fast_spiral_free(FastSpiral *s);
void        fast_spiral(FastSpiral *s, const char *text, size_t length, int32_t on, int32_t first, int32_t last, FastTake take, void *ctx);
// The user's own replacements: see crates/prusa-fast/src/replace.rs. Four texts for each. If there is a mistake, `take` gets what it is,
// and it gives null or 0.
struct FastReplace;
FastReplace *fast_replace_new(const char *const *texts, const size_t *lengths, size_t count, FastTake take, void *ctx);
void         fast_replace_free(FastReplace *r);
int32_t      fast_replace(const FastReplace *r, const char *text, size_t length, FastTake take, void *ctx);
// Follows G-code as a printer would, to know how long it takes and what it uses: see crates/prusa-fast/src/estimate.rs
struct FastLimit { float v[2]; int32_t count; };
struct FastLimits { FastLimit speed[4], acceleration[4], jerk[4], junction, least_print, least_travel, print, retract, travel; };
struct FastFilament { float diameter, density, cost, offset[2]; int32_t temperature, first_temperature; };
struct FastEstimating { FastLimits limits; int32_t flavor, filament, relative, silent, xl, remaining, volumetric; float parking, loading; double compensation; float first_height, z_offset; };
struct FastMove { float to[3], width, height, speed, time; uint32_t layer; uint8_t kind, role, nozzle; };
struct FastDone { double times[2]; float first_layers[2]; const double *used, *tower, *flush, *filament[4]; double grams, cost; const FastMove *moves; size_t move_count; };
struct FastEstimate;
FastEstimate *fast_estimate_new(const FastEstimating *how, const FastFilament *nozzles, size_t count, const float *loads, size_t load_count, const float *unloads, size_t unload_count);
void          fast_estimate_free(FastEstimate *e);
void          fast_estimate(FastEstimate *e, const char *text, size_t length);
// The end: `take` gets the G-code with times in it, `wrong` lines that change to tools that there are not, and `done` the rest.
void          fast_estimate_end(FastEstimate *e, const char *text, size_t length, FastTake take, FastTake wrong, void (*done)(void *, const FastDone *), void *ctx);
// The tower on which materials change: see crates/prusa-fast/src/tower.rs. flavor: 1 RepRap, 2 Klipper, 3 Marlin
struct FastTowerSettings { double width, brim, cone, flow, spacing, bridging, travel, infill, perimeter, first, tube_retraction, tube_length, parking, loading; int32_t one_nozzle, high_current, no_sparse, flavor, extra_ramming, monitors; };
struct FastMaterial { double load, load_first, unload, unload_first, delay, cool_first, cool_last, stamp_speed, stamp, diameter, nozzle, volumetric, ram_volume, ram_flow, purge; int32_t cools, soluble, temperature, first_temperature, rams; };
struct FastTowerLine { float to[2], width; uint32_t tool; };
struct FastChange { float z, height, time, start[2], end[2]; int32_t priming, from, to, forced; const char *text; size_t length; const FastTowerLine *lines; size_t line_count; const float (*wipe)[2]; size_t wipe_count; };
struct FastTowerDone { float depth, brim, height; int32_t swaps, finished; };
typedef void (*FastTakeChange)(void *, size_t layer, const FastChange *);
struct FastTower;
FastTower    *fast_tower_new(const FastTowerSettings *set, const double (*bed)[2], size_t bed_count, const float *volumes, size_t volume_count, uint32_t tool);
void          fast_tower_free(FastTower *t);
void          fast_tower_material(FastTower *t, const FastMaterial *m, const char *name, size_t name_length, const char *ramming, size_t ramming_length);
void          fast_tower_prime(FastTower *t, float height, const uint32_t *tools, size_t count, FastTakeChange take, void *ctx);
void          fast_tower_plan(FastTower *t, float z, float height, uint32_t from, uint32_t to, float volume);
FastTowerDone fast_tower_generate(FastTower *t, FastTakeChange take, void (*depths)(void *, const float (*)[2], size_t), void *ctx);
FastTowerDone fast_tower_end(FastTower *t, int32_t above, float z, float height, FastTakeChange take, void (*used)(void *, float z, const float *, size_t), void *ctx);
void          fast_tower_cone(double width, double height, double depth, double angle, double *out);
size_t        fast_tower_volumes(const double *matrix, size_t count, int32_t one_nozzle, const double *own, const double *least, size_t materials, float *out);
// Brim and skirt: see crates/prusa-fast/src/brim.rs. In what comes back `holes` says what is a ring. `outer`: where the brim is, and the
// outline of the whole skirt. `skirt`: two outlines, or null
struct FastBrimObject { const FastShape *regions; size_t region_count; const FastPoint *copies; size_t copy_count; double width, apart; int32_t place, some; };
FastRowsHeld *fast_brim(const FastBrimObject *objects, size_t count, float spacing, double resolution, const FastShape *skirt, float skirt_spacing);
FastRowsHeld *fast_skirt(const FastPoint *points, size_t count, size_t rings, double apart, float spacing, double least, const double *flow, size_t nozzles);

// Where supports go, on a grid or snug: see crates/prusa-fast/src/supports.rs. First come the layers of the object, each with its regions.
struct FastSpans { const FastPoint *points; const uint32_t *ends; size_t count; };
struct FastSupportSettings { double spacing, angle, closing, raft_expansion, layer_height, most_height, least_height, first_height, contact_height, raft_interface_top, raft_contact_top, object_bottom, gap_below, gap_above, gap_xy, bottom_height;
    float line_width, line_spacing; int32_t threshold, enforce_layers, raft_layers, grid, some, automatic, plate_only, soluble, thick_bridges, skip_bridges, together; };
struct FastSupportRegion { FastShape slices, tops, bridges; const uint8_t *directed; size_t directed_count; FastShape walls; const float *wall_width; FastShape all_walls, loose; double thick; float nozzle, bridge_width; int32_t width, overhangs; };
struct FastSupportLayer { double z, bottom, height; int32_t kind, above, below, bridging; FastSpans area; const FastSpans *more[3]; };
struct FastSupported;
FastSupported *fast_supports_new();
void           fast_supports_free(FastSupported *s);
void           fast_supports_level(FastSupported *s, double z, double height, int32_t bridging, const FastShape *slices, const FastShape *enforced, const FastShape *blocked);
void           fast_supports_region(FastSupported *s, const FastSupportRegion *r);
struct FastSupportParts;
FastSupportParts *fast_supports_make(const FastSupported *s, const FastSupportSettings *set);
// The layers that supports are made of, and the lines that they are printed as: see crates/prusa-fast/src/support_lines.rs.
// Lists: 0 what touches overhangs from below, 1 what stands on the object, 2 what is in between, 3 dense layers, 4 those of the base's material
void   fast_support_parts_free(FastSupportParts *p);
size_t fast_support_parts_count(FastSupportParts *p, int32_t of);
void   fast_support_parts_each(FastSupportParts *p, void (*take)(void *, int32_t list, const FastSupportLayer *), void *ctx);
struct FastSupportLines {
    FastFlow first, base, dense, bottom, raft;
    double   gap_xy, dense_density, raft_density, base_density, first_density, double_from, first_height, raft_base_height, raft_dense_height, raft_dense_top, raft_contact_top, expansion, brim_width, brim_apart;
    int32_t  brim;
    float    base_angle, dense_angle, raft_first_angle, raft_base_angle, raft_dense_angle;
    int32_t  tops, bottoms, tops_of_base, bottoms_of_base, raft_base, raft_dense, base_pattern, raft_pattern, contact_pattern, style, any_top, any_bottom, merges, sheath, clockwise, crossed, loops;
};
// Supports that branch: see crates/prusa-fast/src/tree_space.rs for what these mean.
struct FastTrees {
    double  layer_height, resolution, min_feature, wall, gap_xy, gap_above, gap_below, dense_spacing, distance, angle, angle_slow, diameter, diameter_angle, tip, rate,
        object_bottom, first_layer, print_layer, most_height, first_height, raft_base_height, raft_dense_height, raft_contact_top, raft_expansion;
    int32_t line, dense_line, threshold, enforce_layers, automatic, skip_bridges, tops, bottoms, plate_only, touches, soluble, raft_base, raft_dense, dense_pattern, organic;
};
FastSupportParts *fast_supports_grow(const FastSupported *s, const FastTrees *set, const FastSupportLines *lines, const FastShape *blocked, size_t count, double *spacing, int32_t *dense);
struct FastSupportPrinted { size_t id; double height, z; FastPlasticHeld *held; };
int32_t fast_support_parts_print(FastSupportParts *p, const FastSupportLines *set, const FastShape *below, int32_t dense, double *spacing, void (*take)(void *, const FastSupportPrinted *), void *ctx);

// Where walls begin and end, for one object: see crates/prusa-fast/src/seams.rs. First its bodies and layers, then `fast_seams_make`, then
// `fast_seams_place` for each loop, also by several threads at once.
struct FastSeams;
struct FastSeamsHow { double turn[3][4], foot; int32_t place, staggered, thick_bridges; };
struct FastWall { double width; uint32_t paths, island; int32_t kind; };
struct FastWalls { double height, z; int32_t on; uint32_t count; FastShape below, slices, islands; const FastWall *walls; size_t wall_count; FastSpans paths; const uint8_t *bridges; };
struct FastLoop { FastSpans paths; FastPoint last; float width; uint16_t role, flipped; };
struct FastScarf { double length, longest_piece, start_height; int32_t place, only_smooth, whole_loop, inner, outer_first; };
struct FastSeam { FastPoint from, to; size_t before_to; int32_t scarf; };
FastSeams *fast_seams_new(const FastSeamsHow *how);
void       fast_seams_free(FastSeams *s);
void       fast_seams_body(FastSeams *s, int32_t kind, const double (*place)[4], const FastMesh *mesh);
void       fast_seams_layer(FastSeams *s, const FastWalls *l);
void       fast_seams_make(FastSeams *s);
FastSeam   fast_seams_place(const FastSeams *s, size_t layer, const FastLoop *l, const FastScarf *how);
void       fast_seams_chosen(const FastSeams *s, size_t layer, void (*take)(void *, const double *, size_t), void *ctx);

// The way from one line to the next without crossing walls: see crates/prusa-fast/src/ways.rs. `fast_ways_go` says 0 if what is around it,
// inside or outside, has to be set first. `set`: that is done.
struct FastWays;
struct FastTravel { FastPoint from, to; double detour; float spacing; int32_t percent, outside, support, lifts; };
typedef void (*FastTakeWay)(void *, const FastPoint *, size_t, int32_t smooth);
FastWays *fast_ways_new();
void      fast_ways_free(FastWays *w);
void      fast_ways_layer(FastWays *w, const FastShape *slices, float width);
void      fast_ways_inside(FastWays *w, const FastShape *slices, const FastShape *below, const FastShape *tops, float spacing);
void      fast_ways_outside(FastWays *w, const FastShape *holes, float spacing);
int32_t   fast_ways_go(const FastWays *w, const FastTravel *t, int32_t set, FastTakeWay take, void *ctx);
// Islands, to ask whether a way stays on one of them
struct FastInner;
FastInner *fast_inner_new(const FastShape *s);
void       fast_inner_free(FastInner *s);
int32_t    fast_inner_holds(const FastInner *s, const FastPoint *way, size_t count);
// The way around edges that have curled up: see crates/prusa-fast/src/curled.rs
struct FastCurled;
FastCurled *fast_curled_new();
void        fast_curled_free(FastCurled *c);
void        fast_curled_add(FastCurled *c, FastPoint a, FastPoint b);
void        fast_curled_go(const FastCurled *c, FastPoint a, FastPoint b, FastTakeWay take, void *ctx);
// How high the nozzle goes, and what it may run into: see crates/prusa-fast/src/lifts.rs
struct FastObstacles;
struct FastCopies { FastShape slices; const FastPoint *copies; size_t count; };
struct FastOuter { uint64_t key; int32_t object; };
struct FastLift { double lift, most_lift, slope, below, above, speed[3], acceleration, acceleration_z, jerk_z; int32_t ramps, marlin; };
struct FastRise { double height, end, blend; uint32_t steps; };
FastObstacles *fast_obstacles_new(const FastCopies *objects, size_t count, const FastShape *below, const FastOuter *walls, const FastSpans *paths);
void           fast_obstacles_free(FastObstacles *o);
void           fast_obstacles_done(FastObstacles *o, int32_t object, int32_t copy, uint64_t key);
FastRise       fast_rise(const FastObstacles *o, const FastPoint *way, size_t count, const FastLift *set);
double         fast_rise_at(const FastRise *r, double far);
void           fast_sliced(const FastPoint *way, size_t count, const double *places, size_t more, void (*take)(void *, FastPoint, double), void *ctx);
void           fast_lifted(const FastObstacles *o, const FastPoint *way, size_t count, double z, FastPoint origin, const FastLift *set, void (*take)(void *, const int32_t (*)[3], size_t), void *ctx);

// Writes G-code: see crates/prusa-fast/src/export.rs. First a print, its objects and their layers, packed as print.rs reads them, then
// `fast_export_ready`. `fast_export_fit` can be called by several threads at once, all else by one at a time.
struct FastExport;
struct FastText { const char *text; size_t length; };
struct FastVar { FastText name; int32_t kind, count; double value; };
struct FastState { double at[3], (*nozzles)[5]; size_t count; };
struct FastHost {
    void *ctx;
    int32_t (*code)(void *ctx, FastText name, FastText text, uint32_t nozzle, const FastVar *vars, size_t count, FastState *state, void *to);
    void (*failed)(void *ctx, FastText name, FastText why);
    void (*set)(void *ctx, FastText name, int32_t value);
    void (*warn)(void *ctx, int32_t critical, FastText text);
};
struct FastMade { size_t id; int32_t spiral, flush; };
struct FastTotals { double filament, volume, weight, cost, tower_filament, tower_weight, tower_cost, highest; };
typedef void (*FastTakeText)(void *, const char *, size_t);
typedef void (*FastTakePiece)(void *, int32_t replace, const char *, size_t);
void        fast_give(void *to, const char *text, size_t length);
FastExport *fast_export_new(const uint8_t *data, size_t length, const FastHost *host);
void        fast_export_free(FastExport *e);
void        fast_export_add(FastExport *e, int32_t layer, const uint8_t *data, size_t length);
int32_t     fast_export_ready(FastExport *e, FastTakeText wrong, void *why);
void        fast_export_begin(const FastExport *e, uint32_t layers, FastTakePiece take, void *ctx);
int32_t     fast_export_start(const FastExport *e, size_t run, FastTakePiece take, void *ctx, FastTakeText wrong, void *why);
void        fast_export_at(const FastExport *e, double *at);
void        fast_export_fit(const FastExport *e, size_t run, size_t layer);
int32_t     fast_export_layer(const FastExport *e, size_t run, size_t layer, FastMade *made, FastTakeText take, void *ctx);
int32_t     fast_export_end(const FastExport *e, int32_t plain, FastTotals *totals, FastTakePiece take, void *ctx, FastTakeText wrong, void *why);
void        fast_export_json(const FastExport *e, FastTakeText take, void *ctx);

// What curls up in each layer, and walls in pieces that each hang over by as much: see crates/prusa-fast/src/hang.rs
struct FastCurl { FastPoint line[2]; float height; };
void fast_curls(const uint8_t *data, size_t length, int32_t support, void (*take)(void *, size_t, const FastCurl *, size_t), void *ctx);
void fast_split(const uint8_t *data, size_t length, void (*take)(void *, const FastPoint *, const uint32_t *ends, const float (*over)[3], const uint32_t *counts), void *ctx);

// An object, from its bodies to all its lines: see crates/prusa-fast/src/object.rs. `joint`: see `Print::first_merging_eps`. The meshes have
// to stay as long as the object. Nothing if it cannot be printed, and why
struct FastObject;
FastObject *fast_object_new(const uint8_t *data, size_t length, const FastMesh *meshes, size_t count, float joint, FastTakeText wrong, void *why);
void        fast_object_free(FastObject *o);
// The next step: 1 walls. Whether that went well, or why not
int32_t     fast_object_go(FastObject *o, int32_t step, FastTakeText wrong, void *why);
// Supports, and what curls up or hangs over
int32_t     fast_object_hold(FastObject *o, double *spacing, int32_t touches, FastTakeText wrong, void *why);
int32_t     fast_object_hang(FastObject *o, int32_t curl, const uint8_t *regions, FastTakeText wrong, void *why);
// A whole print, from what `PrintInRust` packs. `tell`: how many percent are done, on any thread; 0 to stop
typedef struct FastWhole FastWhole;
FastWhole  *fast_whole_new(const uint8_t *data, size_t length, const FastMesh *meshes, size_t count, int32_t (*tell)(const void *, int32_t), const void *ctx, FastTakeText wrong, void *why);
void        fast_whole_free(FastWhole *w);
// What writes its G-code, as from `fast_export_new`. Only once
FastExport *fast_whole_export(FastWhole *w, const FastHost *host, FastTakeText wrong, void *why);
// What the start of a file is told, once there is what writes it: the nozzles of the first run in the order in which they are primed, those that
// get filament at all, for each run the nozzle it begins with and how often another one comes, and how many layers there are
struct FastTold { const uint32_t *all; size_t all_count; const uint32_t *nozzles; size_t nozzle_count; const uint32_t (*runs)[2]; size_t run_count; const FastPoint *hull; size_t hull_count, layers, tallest; int32_t tower; };
FastTold    fast_whole_told(const FastWhole *w);
// Where two prints are not the same, to compare. 0 if they are
int32_t     fast_export_differs(const FastExport *a, const FastExport *b, FastTakeText take, void *ctx);
// All there is to know of each layer, and how many there are
size_t      fast_object_tell(const FastObject *o, int32_t what, void (*take)(void *, size_t, const uint8_t *, size_t), void *ctx);

// Keeps up to `most` bytes of results for shapes that come up again, or with 0 none. Forgets all there is.
void fast_memo(size_t most);
// The same for what all printers of a set have in common
void fast_memo_lasting(size_t most);
}
