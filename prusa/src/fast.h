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
}
