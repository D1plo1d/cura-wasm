// Stands for PrusaSlicer's Fill/FillRectilinear.cpp, whose work is done in crates/prusa-fast/src/rows.rs.
#include <typeinfo>

#include "in_rust.h"

#ifdef COMPARE
// The original has other names here, see CMakeLists.txt.
#define FillRectilinear OldFillRectilinear
#define FillAlignedRectilinear OldFillAlignedRectilinear
#define FillMonotonic OldFillMonotonic
#define FillMonotonicLines OldFillMonotonicLines
#define FillGrid OldFillGrid
#define FillTriangles OldFillTriangles
#define FillStars OldFillStars
#define FillCubic OldFillCubic
#define FillSupportBase OldFillSupportBase
#define FillZigZag OldFillZigZag
#define sample_grid_pattern old_sample_grid_pattern
#include "libslic3r/Fill/FillRectilinear.hpp"
#undef slic3r_FillRectilinear_hpp_
#undef FillRectilinear
#undef FillAlignedRectilinear
#undef FillMonotonic
#undef FillMonotonicLines
#undef FillGrid
#undef FillTriangles
#undef FillStars
#undef FillCubic
#undef FillSupportBase
#undef FillZigZag
#undef sample_grid_pattern
#endif
#include "libslic3r/Fill/FillRectilinear.hpp"
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/ShortestPath.hpp"
#include "libslic3r/Surface.hpp"

namespace Slic3r {

struct Rows {
    FastRowsHeld *held;
    FastRows      all;
    explicit Rows(FastRowsHeld *held) : held(held), all(fast_rows_at(held)) {}
    Rows(const Rows &) = delete;
    ~Rows() { fast_rows_free(held); }

    template<class T> static std::vector<T> list(const FastPoint *points, const uint32_t *ends, size_t count)
    {
        std::vector<T> out(count);
        const Point   *p = reinterpret_cast<const Point *>(points);
        for (size_t i = 0, at = 0; i < count; at = ends[i], ++i) out[i].points.assign(p + at, p + ends[i]);
        return out;
    }
    Polylines lines() const { return list<Polyline>(all.points, all.ends, all.count); }
    Polygons  outer() const { return list<Polygon>(all.outer, all.outer_ends, all.outer_count); }
};
static FastPoint fast(const Point &p) { return {p.x(), p.y()}; }

#ifdef COMPARE
void old_connect_infill(Polylines &&lines, const std::vector<const Polygon *> &around, const BoundingBox &box, Polylines &out, const double spacing, const FillParams &params);
void old_connect_base_support(Polylines &&lines, const std::vector<const Polygon *> &around, const BoundingBox &box, Polylines &out, const double spacing, const FillParams &params, FirstLineSpacing *first);
#endif
struct Joined {
    Flat    lines, around;
    int32_t bounds[4];
    Joined(const Polylines &all, const std::vector<const Polygon *> &outer, const BoundingBox &box) : bounds{box.min.x(), box.min.y(), box.max.x(), box.max.y()}
    {
        for (const Polyline &l : all) lines.add(l.points, false);
        for (const Polygon *p : outer) around.add(p->points, false);
    }
};
void Fill::connect_infill(Polylines &&lines, const std::vector<const Polygon *> &around, const BoundingBox &box, Polylines &out, const double spacing, const FillParams &params)
{
    const Joined    j(lines, around, box);
    const FastShape l = j.lines.shape(), a = j.around.shape();
    Polylines       now = Rows(fast_join(&l, &a, j.bounds, spacing, params.anchor_length, params.anchor_length_max)).lines();
#ifdef COMPARE
    Polylines old;
    old_connect_infill(std::move(lines), around, box, old, spacing, params);
    check("connect_infill", old, now);
#endif
    append(out, std::move(now));
}
void Fill::connect_base_support(Polylines &&lines, const std::vector<const Polygon *> &around, const BoundingBox &box, Polylines &out, const double spacing, const FillParams &params, FirstLineSpacing *first)
{
    const Joined    j(lines, around, box);
    const FastShape l = j.lines.shape(), a = j.around.shape();
    const double    gap = scale_(spacing) / params.density;
    Polylines       now = Rows(fast_hold(&l, &a, j.bounds, spacing, gap, first ? first->first(gap) : gap)).lines();
#ifdef COMPARE
    Polylines old;
    old_connect_base_support(std::move(lines), around, box, old, spacing, params, first);
    check("connect_base_support", old, now);
#endif
    append(out, std::move(now));
}

#ifdef COMPARE
template<class Old> static void compare(const char *what, const Fill &before, const Surface *surface, const FillParams &params, const Polylines &now, double spacing, bool failed)
{
    Old               old;
    FirstLineSpacing  first;
    static_cast<Fill &>(old) = before;
    if (before.first_line_spacing) { first.value = before.first_line_spacing->value.load(); old.first_line_spacing = &first; }
    Polylines lines;
    bool      bad = false;
    try { lines = old.fill_surface(surface, params); } catch (InfillFailedException &) { bad = true; }
    check(what, bad, failed);
    if (bad) return;
    check(what, lines, now);
    check(what, old.spacing, spacing);
}
#define COMPARE_ALL(Name, ...) \
    { \
        Fill *before = this->clone(); \
        FirstLineSpacing first; \
        if (first_line_spacing) { first.value = first_line_spacing->value.load(); before->first_line_spacing = &first; } \
        Polylines now; \
        bool failed = false; \
        try { now = [&]() -> Polylines { __VA_ARGS__ }(); } catch (InfillFailedException &) { failed = true; } \
        compare<Old##Name>(#Name, *before, surface, params, now, this->spacing, failed); \
        delete before; \
        if (failed) throw InfillFailedException(); \
        return now; \
    }
#else
#define COMPARE_ALL(Name, ...) { __VA_ARGS__ }
#endif

bool FillRectilinear::fill_surface_by_lines(const Surface *surface, const FillParams &params, float angle, float, Polylines &out)
{
    const auto [direction, through] = this->_infill_direction(surface);
    Flat s;
    s.add(surface->expolygon);
    const FastShape shape = s.shape();
    const FastRow   how{direction + angle, fast(through), this->spacing, this->overlap, params.density, link_max_length, !params.dont_adjust, params.dont_connect(), params.monotonic, this->has_consistent_pattern(),
                      {bounding_box.min.x(), bounding_box.min.y(), bounding_box.max.x(), bounding_box.max.y()}};
    const Rows made(fast_rows(&shape, &how));
    if (made.all.failed) throw InfillFailedException();
    this->spacing = made.all.spacing;
    out = made.lines();
    return true;
}

bool FillRectilinear::fill_surface_by_multilines(const Surface *surface, FillParams params, const std::initializer_list<SweepParams> &sweeps, Polylines &out)
{
    params.density /= double(sweeps.size());
    const auto    width   = coord_t(scale_(this->spacing));
    const auto    spacing = coord_t(scale_(this->spacing) / params.density);
    const auto [direction, through] = this->_infill_direction(surface);
    std::vector<FastSweep> all;
    for (const SweepParams &s : sweeps) {
        const float angle = direction + s.angle_base;
        all.push_back({-angle, fast(through.rotated(-angle)), angle, width + coord_t(SCALED_EPSILON), spacing, coord_t(scale_(s.pattern_shift))});
    }
    Flat s;
    s.add(surface->expolygon);
    const FastShape shape = s.shape();
    const Rows      made(fast_hatch(&shape, 0, coord_t(float(scale_(this->overlap - 0.5 * this->spacing))), all.data(), all.size()));
    if (made.all.failed) throw InfillFailedException();
    if (made.all.outer_count == 0) return true;
    Polylines lines = made.lines();
    if (params.dont_connect() || lines.size() <= 1) {
        if (lines.size() > 1) lines = chain_polylines(std::move(lines));
        append(out, std::move(lines));
    } else
        connect_infill(std::move(lines), made.outer(), get_extents(surface->expolygon.contour), out, this->spacing, params);
    return true;
}

static FillParams one_way(FillParams p) { p.monotonic = true; return p; }
#define LINES(...) Polylines out; this->fill_surface_by_lines(surface, __VA_ARGS__, 0.f, 0.f, out); return out;
#define SWEEPS(...) Polylines out; this->fill_surface_by_multilines(surface, params, {__VA_ARGS__}, out); return out;

Polylines FillRectilinear::fill_surface(const Surface *surface, const FillParams &params)
{
#ifdef COMPARE
    if (typeid(*this) == typeid(FillAlignedRectilinear)) COMPARE_ALL(FillAlignedRectilinear, LINES(params))
    if (typeid(*this) == typeid(FillZigZag)) COMPARE_ALL(FillZigZag, LINES(params))
#endif
    COMPARE_ALL(FillRectilinear, LINES(params))
}
Polylines FillMonotonic::fill_surface(const Surface *surface, const FillParams &params) COMPARE_ALL(FillMonotonic, LINES(one_way(params)))
Polylines FillMonotonicLines::fill_surface(const Surface *surface, const FillParams &params)
    COMPARE_ALL(FillMonotonicLines, FillParams p = one_way(params); p.anchor_length_max = 0.f; LINES(p))
Polylines FillGrid::fill_surface(const Surface *surface, const FillParams &params) COMPARE_ALL(FillGrid, SWEEPS({0.f, 0.f}, {float(M_PI / 2.), 0.f}))
Polylines FillTriangles::fill_surface(const Surface *surface, const FillParams &params)
    COMPARE_ALL(FillTriangles, SWEEPS({0.f, 0.f}, {float(M_PI / 3.), 0.f}, {float(2. * M_PI / 3.), 0.f}))
Polylines FillStars::fill_surface(const Surface *surface, const FillParams &params)
    COMPARE_ALL(FillStars, SWEEPS({0.f, 0.f}, {float(M_PI / 3.), 0.f}, {float(2. * M_PI / 3.), float((3. / 2.) * this->spacing / params.density)}))
Polylines FillCubic::fill_surface(const Surface *surface, const FillParams &params)
    COMPARE_ALL(FillCubic, const coordf_t dx = sqrt(0.5) * z; SWEEPS({0.f, float(dx)}, {float(M_PI / 3.), -float(dx)}, {float(M_PI * 2. / 3.), float(dx)}))

Polylines FillSupportBase::fill_surface(const Surface *surface, const FillParams &params)
    COMPARE_ALL(FillSupportBase,
        const auto [direction, through] = this->_infill_direction(surface);
        Flat s;
        s.add(surface->expolygon);
        const FastShape shape = s.shape();
        const FastSweep sweep{0.f, fast(through.rotated(-direction)), 0., 0, coord_t(scale_(this->spacing) / params.density), 0};
        const Rows      made(fast_hatch(&shape, -direction, coord_t(float(scale_(this->overlap - 0.5 * this->spacing))), &sweep, 1));
        if (made.all.failed) throw InfillFailedException();
        Polylines out;
        if (made.all.outer_count == 0) return out;
        const Polygons outer = made.outer();
        connect_base_support(made.lines(), outer, get_extents(outer), out, this->spacing, params, this->first_line_spacing);
        const double c = cos(direction);
        const double n = sin(direction);
        for (Polyline &pl : out)
            for (Point &p : pl.points) p.rotate(c, n);
        return out;)

static Points grid(const Flat &s, coord_t spacing, const BoundingBox &box)
{
    const FastShape shape = s.shape();
    const Rows      made(fast_grid(&shape, spacing, box.min.x(), box.max.x()));
    if (made.all.failed) throw InfillFailedException();
    return made.all.count ? std::move(made.lines().front().points) : Points();
}
Points sample_grid_pattern(const ExPolygons &islands, coord_t spacing, const BoundingBox &box)
{
    Points out = grid(Flat(islands), spacing, box);
#ifdef COMPARE
    check("sample_grid_pattern", old_sample_grid_pattern(islands, spacing, box), out);
#endif
    return out;
}
Points sample_grid_pattern(const ExPolygon &island, coord_t spacing, const BoundingBox &box) { return sample_grid_pattern(ExPolygons{island}, spacing, box); }
Points sample_grid_pattern(const Polygons &polygons, coord_t spacing, const BoundingBox &box) { return sample_grid_pattern(union_ex(polygons), spacing, box); }

} // namespace Slic3r
