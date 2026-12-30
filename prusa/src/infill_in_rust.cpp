// Stands for the files in PrusaSlicer's Fill that are in Rust: crates/prusa-fast/src/rows.rs, join.rs and patterns.rs.
#include <typeinfo>

#include "in_rust.h"

#ifdef COMPARE
// The original has other names here, see CMakeLists.txt.
#include "libslic3r/Fill/FillBase.hpp"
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
#define FillGyroid OldFillGyroid
#define FillHoneycomb OldFillHoneycomb
#define Fill3DHoneycomb OldFill3DHoneycomb
#define FillPlanePath OldFillPlanePath
#define FillArchimedeanChords OldFillArchimedeanChords
#define FillHilbertCurve OldFillHilbertCurve
#define FillOctagramSpiral OldFillOctagramSpiral
#define FillLine OldFillLine
#define FillConcentric OldFillConcentric
#define sample_grid_pattern old_sample_grid_pattern
#include "libslic3r/Fill/FillRectilinear.hpp"
#undef slic3r_FillRectilinear_hpp_
#include "libslic3r/Fill/FillGyroid.hpp"
#undef slic3r_FillGyroid_hpp_
#include "libslic3r/Fill/FillHoneycomb.hpp"
#undef slic3r_FillHoneycomb_hpp_
#include "libslic3r/Fill/Fill3DHoneycomb.hpp"
#undef slic3r_Fill3DHoneycomb_hpp_
#include "libslic3r/Fill/FillPlanePath.hpp"
#undef slic3r_FillPlanePath_hpp_
#include "libslic3r/Fill/FillLine.hpp"
#undef slic3r_FillLine_hpp_
#include "libslic3r/Fill/FillConcentric.hpp"
#undef slic3r_FillConcentric_hpp_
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
#undef FillGyroid
#undef FillHoneycomb
#undef Fill3DHoneycomb
#undef FillPlanePath
#undef FillArchimedeanChords
#undef FillHilbertCurve
#undef FillOctagramSpiral
#undef FillLine
#undef FillConcentric
#undef sample_grid_pattern
#endif
#include "libslic3r/Fill/FillRectilinear.hpp"
#include "libslic3r/Fill/FillGyroid.hpp"
#include "libslic3r/Fill/FillHoneycomb.hpp"
#include "libslic3r/Fill/Fill3DHoneycomb.hpp"
#include "libslic3r/Fill/FillPlanePath.hpp"
#include "libslic3r/Fill/FillLine.hpp"
#include "libslic3r/Fill/FillConcentric.hpp"
#include "libslic3r/Arachne/WallToolPaths.hpp"
#include "libslic3r/Arachne/utils/ExtrusionLine.hpp"
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/PrintConfig.hpp"
#include "libslic3r/ShortestPath.hpp"
#include "libslic3r/Surface.hpp"

namespace Slic3r {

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

// The patterns that work on one area after the other
struct Drawn {
    Polylines lines;
    double    spacing;
};
static Drawn draw(int32_t kind, const Fill &f, float angle, const Point &through, int32_t odd, const ExPolygon &area, const FillParams &p)
{
    Flat s;
    s.add(area);
    const FastShape   shape = s.shape();
    const BoundingBox &b     = f.bounding_box;
    const FastPattern how{kind, angle, fast(through), f.spacing, f.z, p.resolution, double(f.loop_clipping), p.density, p.anchor_length, p.anchor_length_max, !p.dont_adjust, odd, p.prefer_clockwise_movements, {b.min.x(), b.min.y(), b.max.x(), b.max.y()}};
    const Rows made(fast_pattern(&shape, &how));
    return {made.lines(), made.all.spacing};
}
#ifdef COMPARE
template<class Old> static void compare_area(const char *what, const Fill &now, double spacing, const FillParams &p, unsigned int layers, const std::pair<float, Point> &direction, const ExPolygon &area, const Polylines &lines)
{
    struct Open : Old { using Old::_fill_surface_single; } old;
    static_cast<Fill &>(old) = now;
    old.spacing              = spacing;
    Polylines all;
    old._fill_surface_single(p, layers, direction, area, all);
    check(what, all, lines);
    check(what, old.spacing, now.spacing);
}
#define COMPARE_AREA(Name) compare_area<OldFill##Name>("Fill" #Name, *this, spacing, params, layers, direction, area, made.lines);
#else
#define COMPARE_AREA(Name)
#endif
#define PATTERN(Name, kind, angle, odd) \
    void Fill##Name::_fill_surface_single(const FillParams &params, unsigned int layers, const std::pair<float, Point> &direction, ExPolygon area, Polylines &out) \
    { \
        [[maybe_unused]] const double spacing = this->spacing; \
        Drawn made = draw(kind, *this, angle, direction.second, odd, area, params); \
        this->spacing = made.spacing; \
        COMPARE_AREA(Name) \
        append(out, std::move(made.lines)); \
    }
PATTERN(Gyroid, 0, this->angle, 0)
PATTERN(Honeycomb, 1, direction.first, 0)
PATTERN(3DHoneycomb, 2, direction.first, (this->layer_id / layers) % 2)
PATTERN(Line, 6, direction.first, 0)
PATTERN(Concentric, 7, direction.first, 0)
// Walls of any width that fill an area, each beginning near `last`. That goes on to the end of each, if `move`.
static void rings(const Polygons &outline, const Point &size, coord_t width, double open, const Fill &f, const FillParams &params, Point last, bool move, ThickPolylines &out)
{
    Arachne::WallToolPaths paths(outline, width, width, (std::max(size.x(), size.y()) + (move ? width : width - 1)) / width, 0, params.layer_height, *f.print_object_config, *f.print_config);
    for (const Arachne::VariableWidthLines &loop : paths.getToolPaths())
        for (const Arachne::ExtrusionLine &wall : loop) {
            if (wall.size() < 2) continue;
            ThickPolyline line = Arachne::to_thick_polyline(wall);
            if (wall.is_closed) {
                if (wall.is_contour() != params.prefer_clockwise_movements) line.reverse();
                line.start_at_index(nearest_point_index(line.points, last));
            }
            if (move) last = line.last_point();
            if (move || wall.is_closed) line.clip_end(open);
            if (line.is_valid() && (move || line.length() > 0)) out.emplace_back(std::move(line));
        }
}
// Rings of any width, which Arachne makes
void FillConcentric::_fill_surface_single(const FillParams &params, unsigned int layers, const std::pair<float, Point> &direction, ExPolygon area, ThickPolylines &out)
{
    const coord_t width = scaled<coord_t>(this->spacing);
    if (!(params.density > 0.9999f && !params.dont_adjust)) {
        Polylines lines;
        this->_fill_surface_single(params, layers, direction, std::move(area), lines);
        append(out, to_thick_polylines(std::move(lines), width));
        return;
    }
    rings(offset(area, float(width) / 2.f), area.contour.bounding_box().size(), width, this->loop_clipping, *this, params, Point(0, 0), true, out);
}
#ifdef COMPARE
ThickPolylines old_make_fill_polylines(const Fill *f, const Surface *surface, const FillParams &params, bool, bool, bool);
#endif
// FillEnsuring always asks for all three.
ThickPolylines make_fill_polylines(const Fill *f, const Surface *surface, const FillParams &params, bool, bool, bool)
{
    const auto   width = scaled<coord_t>(f->spacing);
    const double angle = -f->_infill_direction(surface).first + PI;
    Flat         s;
    s.add(surface->expolygon);
    const FastShape shape = s.shape();
    FastPoint       from;
    ThickPolylines  lines;
    {
        const Rows begun(fast_ensure(&shape, angle, width, f->overlap, &from));
        for (Polyline &l : begun.lines()) {
            ThickPolyline &t = lines.emplace_back();
            t.points = std::move(l.points);
            t.width.assign(2, width);
            t.endpoints = {true, true};
        }
        for (const ExPolygon &open : islands({begun.all.outer, begun.all.outer_ends, begun.all.holes, nullptr, begun.all.outer_count, 0})) {
            const BoundingBox box = open.contour.bounding_box();
            rings(to_polygons(open), box.size(), width, width * 0.5, *f, params, box.min, false, lines);
        }
    }
    Flat                 all;
    std::vector<double>  widths;
    std::vector<uint8_t> caps;
    for (const ThickPolyline &l : lines) {
        all.add(l.points, false);
        append(widths, l.width);
        caps.push_back(l.endpoints.first);
        caps.push_back(l.endpoints.second);
    }
    const FastThick in{reinterpret_cast<const FastPoint *>(all.points.data()), all.ends.data(), widths.data(), caps.data(), lines.size()};
    ThickPolylines  out;
    fast_ensure_end(&in, &from, width, angle, [](void *to, const FastThick *all) {
        const auto  *p = reinterpret_cast<const Point *>(all->points);
        const double *w = all->width;
        for (size_t i = 0, at = 0; i < all->count; at = all->ends[i], ++i) {
            ThickPolyline &t = static_cast<ThickPolylines *>(to)->emplace_back();
            t.points.assign(p + at, p + all->ends[i]);
            t.width.assign(w, w + (t.points.size() - 1) * 2);
            w += t.width.size();
            t.endpoints = {all->caps[i * 2] != 0, all->caps[i * 2 + 1] != 0};
        }
    }, &out);
#ifdef COMPARE
    const ThickPolylines old = old_make_fill_polylines(f, surface, params, true, true, true);
    check("FillEnsuring", old.size(), out.size());
    for (size_t i = 0; i < old.size(); ++i) {
        check("FillEnsuring, points", old[i].points, out[i].points);
        check("FillEnsuring, widths", old[i].width, out[i].width);
        check("FillEnsuring, ends", old[i].endpoints, out[i].endpoints);
    }
#endif
    return out;
}
void FillPlanePath::_fill_surface_single(const FillParams &params, unsigned int layers, const std::pair<float, Point> &direction, ExPolygon area, Polylines &out)
{
    const int kind = dynamic_cast<FillArchimedeanChords *>(this) ? 3 : dynamic_cast<FillHilbertCurve *>(this) ? 4 : 5;
    Drawn     made = draw(kind, *this, direction.first, direction.second, 0, area, params);
#ifdef COMPARE
    if (kind == 3) COMPARE_AREA(ArchimedeanChords)
    if (kind == 4) COMPARE_AREA(HilbertCurve)
    if (kind == 5) COMPARE_AREA(OctagramSpiral)
#endif
    append(out, std::move(made.lines));
}
// Only the class of all three uses these.
void FillArchimedeanChords::generate(coord_t, coord_t, coord_t, coord_t, const double, InfillPolylineOutput &) {}
void FillHilbertCurve::generate(coord_t, coord_t, coord_t, coord_t, const double, InfillPolylineOutput &) {}
void FillOctagramSpiral::generate(coord_t, coord_t, coord_t, coord_t, const double, InfillPolylineOutput &) {}

} // namespace Slic3r
