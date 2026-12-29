// More of what `crates/prusa-fast` does, see fast.h
#pragma once
#include "fast.h"

extern "C" {
// 1 if some point in the outlines, the first around all others, is for sure farther than d from all of them. 0 says nothing.
int32_t fast_deeper(const FastPoint *points, const uint32_t *ends, size_t count, double d);
}
