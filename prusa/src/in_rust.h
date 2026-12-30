// What the files share that stand for C++ of PrusaSlicer which is in Rust now
#pragma once
#include <atomic>
#include <cstdio>
#include <cstdlib>

#include "fast_more.h"
#include "libslic3r/ExPolygon.hpp"
#include "libslic3r/Polyline.hpp"
#include "libslic3r/Surface.hpp"

namespace Slic3r {

#ifdef COMPARE
template<class T> inline void check(const char *what, const T &old, const T &now)
{
    static std::atomic<size_t> count{0};
    if (!(old == now)) { std::fprintf(stderr, "%s: Rust gives something else\n", what); std::abort(); }
    if (std::getenv("TELL")) std::fprintf(stderr, "%s: the same, %zu\n", what, ++count);
}
#endif

// Shapes as Rust takes them
struct Flat {
    Points                points;
    std::vector<uint32_t> ends;
    std::vector<uint8_t>  holes, kinds;

    Flat() = default;
    explicit Flat(const ExPolygons &list) { for (const ExPolygon &e : list) add(e); }
    explicit Flat(const Surfaces &list) { for (const Surface &s : list) add(s); }
    explicit Flat(const SurfacesPtr &list) { for (const Surface *s : list) add(*s); }
    void add(const Points &p, bool hole) { append(points, p); ends.push_back(uint32_t(points.size())); holes.push_back(hole); }
    void add(const ExPolygon &e)
    {
        add(e.contour.points, false);
        for (const Polygon &h : e.holes) add(h.points, true);
    }
    void add(const Surface &s) { add(s.expolygon); kinds.push_back(uint8_t(s.surface_type)); }
    FastShape shape() const { return {reinterpret_cast<const FastPoint *>(points.data()), ends.data(), holes.data(), kinds.empty() ? nullptr : kinds.data(), ends.size(), kinds.size()}; }
};
inline ExPolygons islands(const FastShape &s)
{
    ExPolygons   out;
    const Point *p = reinterpret_cast<const Point *>(s.points);
    for (size_t i = 0, at = 0; i < s.count; at = s.ends[i], ++i) {
        Points some(p + at, p + s.ends[i]);
        if (s.holes[i]) out.back().holes.emplace_back(std::move(some)); else { out.emplace_back(); out.back().contour.points = std::move(some); }
    }
    return out;
}

// Lines that come from Rust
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
// Lines whose width changes, for ThickPolylines
inline void take_thick(void *to, const FastThick *all)
{
    const auto  *p = reinterpret_cast<const Point *>(all->points);
    const double *w = all->width;
    for (size_t i = 0, at = 0; i < all->count; at = all->ends[i], ++i) {
        ThickPolyline &t = static_cast<ThickPolylines *>(to)->emplace_back();
        t.points.assign(p + at, p + all->ends[i]);
        t.width.assign(w, w + (t.points.size() - 1) * 2);
        w += t.width.size();
        t.endpoints = {all->caps[i * 2] != 0, all->caps[i * 2 + 1] != 0};
    }
}
inline FastPoint fast(const Point &p) { return {p.x(), p.y()}; }

} // namespace Slic3r
