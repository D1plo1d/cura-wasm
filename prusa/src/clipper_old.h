// The original Clipper, for builds with COMPARE: does the same again and stops if `found` is something else.
#pragma once
#include <fast.h>
#include <vector>
void old_clip(const FastPoint *points, const FastPath *paths, size_t count, int what, const int32_t *fills, bool preserve_collinear, bool reverse, bool strict, bool tree, const FastFound &found);
// `heights`: those that new points have got, in that order, if they get any
void old_clip_z(const FastPointZ *points, const FastPath *paths, size_t count, int what, const int32_t *fills, bool preserve_collinear, bool reverse, bool strict, const std::vector<int32_t> *heights, bool tree, const FastFoundZ &found);
void old_offset(const FastPoint *points, const FastLine *lines, size_t count, double delta, double miter, double arc, bool tree, const FastFound &found);
