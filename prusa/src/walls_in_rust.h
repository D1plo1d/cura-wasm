// The walls of a region of a layer: see walls_in_rust.cpp
#pragma once
#include <array>

#include "fast_more.h"
#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/PerimeterGenerator.hpp"

namespace Slic3r {
// How Arachne is set up
FastVariable variable(const PrintObjectConfig &object, const PrintConfig &print);
struct Walls {
    ExtrusionEntityCollection            walls, gaps;
    ExPolygons                           fill;
    // How many of each there are after each surface
    std::vector<std::array<uint32_t, 3>> ends;
};
void make_walls(const PerimeterGenerator::Parameters &params, const Surfaces &surfaces, const ExPolygons *lower, const ExPolygons *upper, Walls &out);
} // namespace Slic3r
