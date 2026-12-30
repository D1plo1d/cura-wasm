// What the files share that stand for C++ of PrusaSlicer which is in Rust now
#pragma once
#include <atomic>
#include <cstdio>
#include <cstdlib>

#include "fast_more.h"
#include "libslic3r/ExPolygon.hpp"
#include "libslic3r/Polyline.hpp"
#include "libslic3r/Surface.hpp"
#include "libslic3r/TriangleMesh.hpp"
#include "libslic3r/TriangleMeshSlicer.hpp"
#include "tbb/all.h"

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
    explicit Flat(const Polygons &list) { for (const Polygon &p : list) add(p.points, false); }
    explicit Flat(const Polylines &list) { for (const Polyline &l : list) add(l.points, false); }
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

// A mesh, with colours if it has some
template<class Mesh> inline FastMesh fast(const Mesh &m)
{
    static_assert(sizeof(stl_vertex) == 12 && sizeof(stl_triangle_vertex_indices) == 12);
    FastMesh out{m.vertices.empty() ? nullptr : m.vertices.front().data(), m.indices.empty() ? nullptr : m.indices.front().data(), nullptr, m.vertices.size(), m.indices.size()};
    if constexpr (std::is_same_v<Mesh, indexed_triangle_set_with_color>) out.colors = m.colors.data();
    return out;
}
inline void put(const Transform3d &from, double (&to)[3][4])
{
    for (int r = 0; r < 3; ++r)
        for (int c = 0; c < 4; ++c) to[r][c] = from(r, c);
}

// Layers that come from Rust
struct Layers {
    FastLayers *all;
    explicit Layers(FastLayers *all) : all(all) {}
    Layers(const Layers &) = delete;
    ~Layers() { fast_layers_free(all); }

    // `f(outline, whether it is a hole, its number, where its points begin)`
    template<class F> void each(size_t k, const F &f) const
    {
        const FastLayer l = fast_layer(all, k);
        for (size_t i = 0, at = 0; i < l.count; at = l.ends[i], ++i) {
            const Point *p = reinterpret_cast<const Point *>(l.points);
            f(Points(p + at, p + l.ends[i]), l.holes[i] != 0, l, at);
        }
    }
    void get(size_t k, Polygons &to) const { each(k, [&](Points &&p, bool, const FastLayer &, size_t) { to.emplace_back(std::move(p)); }); }
    void get(size_t k, ColorPolygons &to) const
    {
        each(k, [&](Points &&p, bool, const FastLayer &l, size_t at) {
            ColorPolygon::Colors c(l.colors + at, l.colors + at + p.size());
            to.emplace_back(std::move(p), std::move(c));
        });
    }
    void get(size_t k, ExPolygons &to) const
    {
        each(k, [&](Points &&p, bool hole, const FastLayer &, size_t) {
            if (hole) to.back().holes.emplace_back(std::move(p)); else { to.emplace_back(); to.back().contour.points = std::move(p); }
        });
    }
    template<class T> std::vector<T> list(size_t from, size_t count) const
    {
        std::vector<T> out(count);
        tbb::parallel_for(size_t(0), count, [&](size_t k) { get(from + k, out[k]); });
        return out;
    }
};

} // namespace Slic3r
