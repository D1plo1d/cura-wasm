// PrusaSlicer's functions that `crates/prusa-fast` has whole. With COMPARE the C++ that they stand for is there too, under names
// that begin with old_, and has to give the same.
#include <cstdio>
#include <cstdlib>

#include "fast_more.h"
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/TriangleMesh.hpp"
#include "libslic3r/TriangleMeshSlicer.hpp"
#include "libslic3r/Utils.hpp"
#include "tbb/all.h"

namespace Slic3r {

#ifdef COMPARE
#include "in_rust_old.h"
template<class T> static void check(const char *what, const T &old, const T &now)
{
    static std::atomic<size_t> count{0};
    if (!(old == now)) { std::fprintf(stderr, "%s: Rust gives something else\n", what); std::abort(); }
    if (std::getenv("TELL")) std::fprintf(stderr, "%s: the same, %zu\n", what, ++count);
}
#endif

static const bool threads = [] {
    fast_threads([](size_t count, const void *ctx, void (*run)(const void *, size_t)) { tbb::own_each(count, [&](size_t i) { run(ctx, i); }); });
    return true;
}();

template<class Mesh> static FastMesh fast(const Mesh &m)
{
    static_assert(sizeof(stl_vertex) == 12 && sizeof(stl_triangle_vertex_indices) == 12);
    FastMesh out{m.vertices.empty() ? nullptr : m.vertices.front().data(), m.indices.empty() ? nullptr : m.indices.front().data(), nullptr, m.vertices.size(), m.indices.size()};
    if constexpr (std::is_same_v<Mesh, indexed_triangle_set_with_color>) out.colors = m.colors.data();
    return out;
}
static void put(const Transform3d &from, double (&to)[3][4])
{
    for (int r = 0; r < 3; ++r)
        for (int c = 0; c < 4; ++c) to[r][c] = from(r, c);
}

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

template<class T, class Mesh>
static std::vector<T> slice(const Mesh &mesh, const std::vector<float> &zs, const MeshSlicingParams &p, const MeshSlicingParamsEx *ex, bool one, const std::function<void()> &stop)
{
    FastSlicing how{{}, int32_t(p.mode), int32_t(p.mode_below), p.slicing_mode_normal_below_layer, ex ? ex->closing_radius : 0, ex ? ex->extra_offset : 0, ex ? ex->resolution : 0};
    put(p.trafo, how.place);
    const FastMesh m = fast(mesh);
    stop();
    const Layers all(fast_slice(&m, zs.data(), zs.size(), &how, ex != nullptr, one));
    stop();
    return all.list<T>(0, zs.size());
}

std::vector<Polygons> slice_mesh(const indexed_triangle_set &mesh, const std::vector<float> &zs, const MeshSlicingParams &params, std::function<void()> stop)
{
    auto out = slice<Polygons>(mesh, zs, params, nullptr, false, stop);
#ifdef COMPARE
    check("slice_mesh", old_slice_mesh(mesh, zs, params, stop), out);
#endif
    return out;
}
std::vector<ColorPolygons> slice_mesh(const indexed_triangle_set_with_color &mesh, const std::vector<float> &zs, const MeshSlicingParams &params, std::function<void()> stop)
{
    auto out = slice<ColorPolygons>(mesh, zs, params, nullptr, false, stop);
#ifdef COMPARE
    const auto old = old_slice_mesh(mesh, zs, params, stop);
    bool       same = old.size() == out.size();
    for (size_t k = 0; same && k < old.size(); ++k) {
        same = old[k].size() == out[k].size();
        for (size_t i = 0; same && i < old[k].size(); ++i) same = old[k][i].points == out[k][i].points && old[k][i].colors == out[k][i].colors;
    }
    check("slice_mesh with colours", true, same);
#endif
    return out;
}
Polygons slice_mesh(const indexed_triangle_set &mesh, const float z, const MeshSlicingParams &params)
{
    auto out = slice<Polygons>(mesh, {z}, params, nullptr, true, [] {}).front();
#ifdef COMPARE
    check("slice_mesh for one", old_slice_mesh(mesh, z, params), out);
#endif
    return out;
}
std::vector<ExPolygons> slice_mesh_ex(const indexed_triangle_set &mesh, const std::vector<float> &zs, const MeshSlicingParamsEx &params, std::function<void()> stop)
{
    auto out = slice<ExPolygons>(mesh, zs, params, &params, false, stop);
#ifdef COMPARE
    check("slice_mesh_ex", old_slice_mesh_ex(mesh, zs, params, stop), out);
#endif
    return out;
}
void slice_mesh_slabs(const indexed_triangle_set &mesh, const std::vector<float> &zs, const Transform3d &trafo, std::vector<Polygons> *top, std::vector<Polygons> *bottom, std::function<void()> stop)
{
    double place[3][4];
    put(trafo, place);
    const FastMesh m = fast(mesh);
    {
        const Layers all(fast_slabs(&m, zs.data(), zs.size(), &place, top != nullptr, bottom != nullptr));
        stop();
        if (top) *top = all.list<Polygons>(0, zs.size());
        if (bottom) *bottom = all.list<Polygons>(top ? zs.size() : 0, zs.size());
    }
#ifdef COMPARE
    std::vector<Polygons> a, b;
    old_slice_mesh_slabs(mesh, zs, trafo, top ? &a : nullptr, bottom ? &b : nullptr, stop);
    if (top) check("slice_mesh_slabs, top", a, *top);
    if (bottom) check("slice_mesh_slabs, bottom", b, *bottom);
#endif
}

void project_mesh(const indexed_triangle_set &mesh, const Transform3d &trafo, Polygons *out_top, Polygons *out_bottom, std::function<void()> stop)
{
    std::vector<Polygons> top, bottom;
    slice_mesh_slabs(mesh, {-1e10, 1e10}, trafo, out_top ? &top : nullptr, out_bottom ? &bottom : nullptr, stop);
    if (out_top) *out_top = std::move(top.front());
    if (out_bottom) *out_bottom = std::move(bottom.back());
}
Polygons project_mesh(const indexed_triangle_set &mesh, const Transform3d &trafo, std::function<void()> stop)
{
    std::vector<Polygons> top, bottom;
    slice_mesh_slabs(mesh, {-1e10, 1e10}, trafo, &top, &bottom, stop);
    return union_(union_parallel_reduce(top.front()), union_parallel_reduce(bottom.back()));
}

} // namespace Slic3r
