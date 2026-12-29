// What `crates/prusa-fast` does for PrusaSlicer's C++, with the same results to the bit. Lists that come back stay until the
// same thread calls again.
#pragma once
#include <cstddef>
#include <cstdint>

extern "C" {
struct FastPoint { int32_t x, y; };
struct FastPath { int32_t kind, closed, preserve_collinear; uint32_t points; };
struct FastLine { int32_t corner, end; uint32_t points; };
struct FastHead { int32_t parent, open; uint32_t points; };
struct FastFound { const FastPoint *points; const FastHead *heads; uint32_t count; int32_t fine; };

FastFound fast_clip(const FastPoint *points, const FastPath *paths, size_t count, int32_t op, const int32_t *fills, int32_t preserve_collinear,
                    int32_t reverse, int32_t strict, int32_t tree);
// The same for points with a height. `fill` gives new points theirs, from the ends of the two edges that cross there.
struct FastPointZ { int32_t x, y, z; };
struct FastFoundZ { const FastPointZ *points; const FastHead *heads; uint32_t count; int32_t fine; };
FastFoundZ fast_clip_z(const FastPointZ *points, const FastPath *paths, size_t count, int32_t op, const int32_t *fills, int32_t preserve_collinear,
                       int32_t reverse, int32_t strict, void (*fill)(void *ctx, const FastPointZ *ends, FastPointZ *at), void *ctx, int32_t tree);
double    fast_area(const FastPoint *points, size_t count);
// 0 outside, 1 inside, -1 on the line
int32_t   fast_inside(const FastPoint *at, const FastPoint *points, size_t count);
void      fast_bounds(const FastPoint *points, const FastPath *paths, size_t count, int32_t *to);
FastFound fast_offset(const FastPoint *points, const FastLine *lines, size_t count, int32_t lowest, double delta, double miter, double arc, int32_t tree);

struct FastStrategy {
    int32_t outer, inner, transition_length, distribution_radius, min_feature, min_bead, outer_inset, max;
    float   transition_angle;
    double  split_middle, add_middle, min_variable_ratio;
};
struct FastWallSettings { FastStrategy beads; double small_area; int32_t filter_deviation; void (*dot)(int32_t radius, FastPoint *six); };
struct FastWallLine { uint32_t list, inset; int32_t odd, closed; uint32_t junctions; };
struct FastJunction { FastPoint p; int32_t w; uint32_t inset; };
struct FastWalls {
    const FastWallLine *lines; uint32_t count, lists;
    const FastJunction *junctions;
    const FastPoint *inner; const uint32_t *ends; uint32_t outlines;
    // 0: made, 1: there is nothing to make walls in, 2: the original has to look at it
    int32_t how;
};
FastWalls fast_walls(const FastPoint *points, const uint32_t *ends, size_t count, const FastWallSettings *settings);
}
