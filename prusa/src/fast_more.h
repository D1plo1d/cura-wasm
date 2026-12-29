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
}
