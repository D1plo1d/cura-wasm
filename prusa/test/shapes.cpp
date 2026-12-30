// Fills random shapes with each pattern that is in Rust. Built with COMPARE, it does the same in C++ and stops where that gives
// something else: cmake --build … --target compare-shapes && compare-shapes 0 6000
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <random>

#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/Fill/FillRectilinear.hpp"
#include "libslic3r/ExtrusionEntity.hpp"
#include "libslic3r/Fill/FillAdaptive.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/PrintConfig.hpp"
#include "libslic3r/ShortestPath.hpp"
#include "libslic3r/Surface.hpp"
#include "libslic3r/TriangleMesh.hpp"
#include "../src/walls_in_rust.h"
using namespace Slic3r;

struct Dice {
    std::mt19937 g;
    int operator()(int below) { return int(g() % below); }
};
static Polygon blob(Dice &any, int size, int corners, int r, bool rough)
{
    Polygon     p;
    const Point c(any(size), any(size));
    for (int i = 0; i < corners; ++i) {
        const double a = 2 * M_PI * i / corners, q = rough ? r * (0.4 + any(100) / 100.) : r;
        p.points.emplace_back(c.x() + int(q * cos(a)), c.y() + int(q * sin(a)));
    }
    return p;
}
static ExPolygons shape(Dice &any, int size)
{
    Polygons add, cut;
    for (int k = 0, n = 1 + any(6); k < n; ++k) { const int corners = 3 + any(30); add.push_back(blob(any, size, corners, size / (1 + any(5)), true)); }
    for (int k = 0, n = any(12); k < n; ++k) {
        const int corners = 3 + any(8);
        cut.push_back(blob(any, size, corners, 100000 + any(size / 4), false));
        // Corners right on lines
        if (any(3) == 0) for (Point &q : cut.back().points) { q.x() = q.x() / 450000 * 450000; q.y() = q.y() / 450000 * 450000; }
    }
    return diff_ex(union_(add), cut);
}
// The same between straight cuts, as paint leaves them: rings, stars and strips, many ends of which are as far from each other
static ExPolygons cuts(Dice &any, int size)
{
    ExPolygons  all = any(2) ? shape(any, size) : ExPolygons{ExPolygon(blob(any, 1, 12 + any(60), size / 2, false))};
    const Point c   = any(2) ? Point(0, 0) : Point(any(size), any(size));
    for (ExPolygon &e : all) if (any(2)) e.holes.clear();
    all = union_ex(all);
    if (any(2)) all = diff_ex(all, offset_ex(all, -float(100000 + any(3000000))));
    Polygons wedges;
    for (int k = 0, n = 2 + any(16), from = any(360); k < n; ++k) {
        const double a = (from + 360. * k / n) * M_PI / 180, b = a + (0.2 + any(80) / 100.) * 2 * M_PI / n;
        wedges.emplace_back(Points{c, c + Point(int(2e8 * cos(a)), int(2e8 * sin(a))), c + Point(int(2e8 * cos(b)), int(2e8 * sin(b)))});
    }
    return any(2) ? intersection_ex(all, wedges) : diff_ex(all, wedges);
}

// Puts random lines in order, many of them the same or as far from each other.
static void order(Dice &any)
{
    const int step = any(2) ? 1 : 1000000 * (1 + any(3)), size = step == 1 ? 50000000 : 1 + any(12), n = any(4) ? any(12) : any(150);
    auto      point = [&] { return Point(any(size) * step, any(size) * step); };
    Polylines lines;
    ExtrusionPaths                               paths;
    std::vector<std::unique_ptr<ExtrusionPath>>  own;
    std::vector<ExtrusionEntity *>               entities;
    const ExtrusionAttributes                    how(ExtrusionRole::InternalInfill, ExtrusionFlow(1., 0.4f, 0.2f));
    for (int i = 0; i < n; ++i) {
        const Point a = point();
        Polyline    l{a, any(6) ? point() : a};
        if (any(3) == 0) l.points.insert(l.points.begin() + 1, point());
        lines.push_back(l);
        paths.emplace_back(l, how);
        own.push_back(any(4) ? std::make_unique<ExtrusionPath>(l, how) : std::make_unique<ExtrusionPathOriented>(l, how));
        entities.push_back(own.back().get());
    }
    const Point start = point(), *from = any(2) ? &start : nullptr;
    chain_extrusion_paths(paths, from);
    chain_extrusion_entities(entities, from, any(2));
    chain_polylines(std::move(lines));
}

// Adaptive infill in a heap of boxes and balls, at several heights
static void cubes(Dice &any)
{
    indexed_triangle_set mesh;
    for (int i = 0, n = 1 + any(4); i < n; ++i) {
        indexed_triangle_set one = any(2) ? its_make_cube(5 + any(30), 5 + any(30), 5 + any(30)) : its_make_sphere(5 + any(15), PI / (4 + any(12)));
        const Vec3f          at(any(40), any(40), any(20));
        for (stl_vertex &v : one.vertices) v += at;
        its_merge(mesh, one);
    }
    std::vector<Vec3d> more;
    for (int i = 0, n = any(3) * 3; i < n; ++i) more.emplace_back(any(4000) / 100., any(4000) / 100., any(3000) / 100.);
    const Eigen::Matrix3d turn = FillAdaptive::transform_to_octree().toRotationMatrix();
    for (stl_vertex &v : mesh.vertices) v = (turn * v.cast<double>()).cast<float>();
    for (Vec3d &v : more) v = (turn * v).eval();
    const auto octree = FillAdaptive::build_octree(mesh, more, 0.7 + any(100) / 40., any(2));
    for (int i = 0; i < 4; ++i)
        for (const ExPolygon &e : shape(any, 40000000)) {
            Surface s(stInternal, e);
            s.thickness_layers = 1;
            FillParams p;
            p.density           = 0.2f;
            p.anchor_length_max = any(4) ? 20.f : any(2) ? 0.f : 3.f;
            p.anchor_length     = std::min(any(2) ? 5.f : 2.f, p.anchor_length_max);
            const std::unique_ptr<Fill> f(Fill::new_from_type(ipAdaptiveCubic));
            f->adapt_fill_octree = octree.get();
            f->layer_id          = 1;
            f->angle             = 0.f;
            f->spacing           = 0.3 + any(100) / 200.;
            f->overlap           = 0;
            f->z                 = any(3000) / 100.;
            f->set_bounding_box(BoundingBox(Point(0, 0), Point(40000000, 40000000)));
            f->fill_surface(&s, p);
        }
}

// Lines along the middle of narrow areas: rings along an outline, with a random width, or anything else
static void middles(Dice &any)
{
    const int  size = 1000000 + any(20) * 500000;
    ExPolygons list = shape(any, size);
    if (any(3)) {
        const float d = 50000.f + any(500) * 1000.f;
        ExPolygons  rings;
        for (const ExPolygon &e : list) append(rings, diff_ex(e, offset_ex(e, -d)));
        list = std::move(rings);
    }
    const double least = 50000. + any(300) * 1000.;
    for (const ExPolygon &e : list) {
        ThickPolylines out;
        e.medial_axis(least, least + 100000. + any(2000) * 1000., &out);
    }
}

// Walls, with other layers below and above, and with random settings
static void walls(Dice &any)
{
    const int                size = 5000000 + any(20) * 1000000;
    static const PrintConfig usual;
    PrintConfig              print  = usual;
    PrintObjectConfig        object = PrintObjectConfig::defaults();
    PrintRegionConfig        region = PrintRegionConfig::defaults();
    object.perimeter_generator.value               = any(2) ? PerimeterGeneratorType::Arachne : PerimeterGeneratorType::Classic;
    object.brim_width.value                        = any(2) * 3;
    object.support_material.value                  = any(2);
    object.support_material_contact_distance.value = any(6) ? 0.2 : 0;
    object.wall_distribution_count.value           = 1 + any(3);
    print.gcode_resolution.value                   = any(3) ? 0.0125 : 0.05;
    region.perimeters.value                        = any(12) ? 1 + any(4) : any(2) * 9;
    region.overhangs.value                         = any(6) != 0;
    region.extra_perimeters_on_overhangs.value     = any(4) != 0;
    region.thin_walls.value                        = any(2);
    region.gap_fill_enabled.value                  = any(3) != 0;
    region.external_perimeters_first.value         = any(2);
    region.only_one_perimeter_first_layer.value    = any(2);
    region.top_one_perimeter_type.value            = TopOnePerimeterType(any(3));
    region.fuzzy_skin.value                        = any(3) ? FuzzySkinType::None : FuzzySkinType(any(3));
    region.fill_density.value                      = any(4) * 20;
    region.infill_overlap                          = ConfigOptionFloatOrPercent(any(2) ? 25 : 0.1, false);
    if (region.infill_overlap.value > 1) region.infill_overlap.percent = true;
    const float  height = 0.1f + any(3) * 0.1f, width = 0.4f + any(5) * 0.05f;
    const Flow   inner(width, height, 0.4f), outer(any(2) ? width : 0.45f, height, 0.4f), solid(0.45f, height, 0.4f);
    const Flow   bridge = any(2) ? Flow::bridging_flow(0.4f, 0.4f) : inner;
    Surfaces     surfaces;
    for (const ExPolygon &e : any(2) ? shape(any, size) : cuts(any, size)) surfaces.emplace_back(stInternal, e).extra_perimeters = any(5) == 0;
    // Often much of them is the same as the layer next to it.
    const auto other = [&] {
        ExPolygons all = shape(any, size);
        if (any(2)) {
            ExPolygons same;
            for (const Surface &s : surfaces) same.push_back(s.expolygon);
            all = any(2) ? diff_ex(same, all) : union_ex(to_polygons(same));
        }
        return all;
    };
    const ExPolygons       lower = other(), upper = other();
    // Parts of them that are fuzzy in another way
    struct Part { const PrintRegion *region; ExPolygons expolygons; BoundingBox bbox; }; // PerimeterRegion can only be made of layers.
    std::vector<std::unique_ptr<PrintRegion>> regions;
    PerimeterRegions                          parts;
    if (any(3) == 0) {
        ExPolygons all;
        for (const Surface &s : surfaces) all.push_back(s.expolygon);
        for (int k = 0, n = 1 + any(3); k < n; ++k) {
            PrintRegionConfig own = region;
            own.fuzzy_skin.value            = FuzzySkinType(any(3));
            own.fuzzy_skin_thickness.value  = 0.1 + any(3) * 0.1;
            own.fuzzy_skin_point_dist.value = 0.4 + any(3) * 0.4;
            regions.push_back(std::make_unique<PrintRegion>(own));
            const ExPolygons cut = shape(any, size);
            const Part       part{regions.back().get(), intersection_ex(all, cut), {}};
            all = diff_ex(all, cut);
            parts.push_back(reinterpret_cast<const PerimeterRegion &>(part));
        }
    }
    const PerimeterGenerator::Parameters params(height, any(4), inner, outer, bridge, solid, region, object, print, parts, any(12) == 0);
    Walls out;
    make_walls(params, surfaces, params.layer_id == 0 ? nullptr : &lower, any(5) ? &upper : nullptr, out);
}

int main(int argc, char **argv)
{
    if (argc < 3) return 1;
    size_t n = 0, failed = 0;
    for (int seed = std::atoi(argv[1]); seed < std::atoi(argv[2]); ++seed) {
        Dice      any{std::mt19937(seed)};
        if (std::getenv("TELL")) std::fprintf(stderr, "seed %d\n", seed);
        order(any);
        middles(any);
        walls(any);
        if (seed % 4 == 0) cubes(any);
        const int size = 2000000 + any(20) * 1000000;
        for (const ExPolygon &e : shape(any, size)) {
            Surface s(stInternal, e);
            s.bridge_angle     = any(4) ? -1 : any(628) / 100.;
            s.thickness_layers = 1;
            FillParams  p;
            const float densities[] = {1.f, 1.f, 0.5f, 0.2f, 0.07f};
            p.density           = densities[any(5)];
            p.dont_adjust       = any(2);
            p.prefer_clockwise_movements = any(2);
            p.anchor_length_max = any(4) ? 1000.f : any(2) ? 0.f : 3.f;
            p.anchor_length     = std::min(1000.f, p.anchor_length_max);
            const InfillPattern all[] = {ipRectilinear, ipMonotonic, ipMonotonic, ipMonotonic, ipMonotonicLines, ipZigZag, ipGrid, ipCubic, ipStars, ipTriangles, ipAlignedRectilinear, ipSupportBase,
                                          ipGyroid, ipHoneycomb, ip3DHoneycomb, ipArchimedeanChords, ipHilbertCurve, ipOctagramSpiral, ipLine, ipConcentric, ipEnsuring};
            const InfillPattern         pattern = all[any(21)];
            const std::unique_ptr<Fill> f(Fill::new_from_type(pattern));
            f->layer_id        = any(5);
            f->angle           = any(3) * 0.785398f;
            f->spacing         = 0.2 + any(100) / 150.;
            f->overlap         = any(3) ? 0 : 0.05;
            f->z               = 0.2 * any(100);
            f->link_max_length = any(2) ? 0 : coord_t(scale_(3 * f->spacing));
            f->loop_clipping   = 100000;
            f->set_bounding_box(BoundingBox(Point(0, 0), Point(any(3) ? size : size / 2, size)));
            ++n;
            f->print_config        = &PrintConfig::defaults();
            f->print_object_config = &PrintObjectConfig::defaults();
            p.layer_height         = 0.2;
            if (pattern == ipEnsuring || (pattern == ipConcentric && any(2))) {
                f->spacing = 0.3 + any(100) / 300.;
                f->fill_surface_arachne(&s, p);
                continue;
            }
            try { f->fill_surface(&s, p); } catch (InfillFailedException &) { ++failed; }
        }
    }
    std::printf("%zu areas, all as in the C++, %zu of them cannot be filled\n", n, failed);
}
