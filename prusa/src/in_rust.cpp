// PrusaSlicer's functions that `crates/prusa-fast` has whole. With COMPARE the C++ that they stand for is there too, under names
// that begin with old_, and has to give the same.
#include <cstdio>
#include <cstdlib>

#include "in_rust.h"
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/ElephantFootCompensation.hpp"
#include "libslic3r/Flow.hpp"
#include "libslic3r/InfillAboveBridges.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/TriangleMesh.hpp"
#include "libslic3r/TriangleMeshSlicer.hpp"
#include "libslic3r/Utils.hpp"
#include "tbb/all.h"

namespace Slic3r {

#ifdef COMPARE
#include "in_rust_old.h"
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

// ---- Kinds of surfaces

static Surfaces surfaces(FastSurfacesHeld *held, const Surfaces &before)
{
    const FastSurfaces s = fast_surfaces(held);
    ExPolygons         all = islands(s.shape);
    Surfaces           out;
    out.reserve(all.size());
    for (size_t i = 0; i < all.size(); ++i) {
        if (s.from[i] < 0) out.emplace_back(SurfaceType(s.shape.kinds[i]), std::move(all[i]));
        else { out.push_back(before[s.from[i]]); out.back().surface_type = SurfaceType(s.shape.kinds[i]); }
    }
    fast_surfaces_free(held);
    return out;
}
#ifdef COMPARE
struct AllSurfaces {
    std::vector<Surfaces> list;
    bool operator==(const AllSurfaces &o) const
    {
        const auto one = [](const Surface &a, const Surface &b) {
            return a.surface_type == b.surface_type && a.expolygon == b.expolygon && a.thickness == b.thickness && a.thickness_layers == b.thickness_layers &&
                   a.bridge_angle == b.bridge_angle && a.extra_perimeters == b.extra_perimeters;
        };
        return std::equal(list.begin(), list.end(), o.list.begin(), o.list.end(), [&](const Surfaces &a, const Surfaces &b) { return std::equal(a.begin(), a.end(), b.begin(), b.end(), one); });
    }
};
#endif

ExPolygons elephant_foot_compensation(const ExPolygons &input, const Flow &external_perimeter_flow, const double compensation)
{
    const Flat        all(input);
    const FastShape   s    = all.shape();
    FastSurfacesHeld *held = fast_elephant(&s, double(external_perimeter_flow.width() + external_perimeter_flow.spacing()), compensation);
    ExPolygons        out  = islands(fast_surfaces(held).shape);
    fast_surfaces_free(held);
#ifdef COMPARE
    check("elephant_foot_compensation", old_elephant_foot_compensation(input, external_perimeter_flow, compensation), out);
#endif
    return out;
}

void LayerRegion::slices_to_fill_surfaces_clipped()
{
    const Flat      own(this->slices().surfaces), fill(this->fill_expolygons());
    const FastShape a = own.shape(), b = fill.shape();
    m_fill_surfaces.surfaces = surfaces(fast_within(&a, &b), {});
#ifdef COMPARE
    const AllSurfaces now{{m_fill_surfaces.surfaces}};
    old_slices_to_fill_surfaces_clipped();
    check("slices_to_fill_surfaces_clipped", AllSurfaces{{m_fill_surfaces.surfaces}}, now);
#endif
}

void PrintObject::detect_surfaces_type()
{
#ifdef COMPARE
    const auto get = [this] { AllSurfaces all; for (const Layer *l : m_layers) for (const LayerRegion *r : l->m_regions) { all.list.push_back(r->m_slices.surfaces); all.list.push_back(r->m_fill_surfaces.surfaces); } return all; };
    const auto before = get();
#endif
    const bool   spiral_vase      = this->print()->config().spiral_vase.value;
    const bool   interface_shells = !spiral_vase && m_config.interface_shells.value;
    // In a vase only the bottom layers have a top, on the last of them.
    const size_t num_layers  = spiral_vase ? std::min(size_t(this->printing_region(0).config().bottom_solid_layers), m_layers.size()) : m_layers.size();
    const size_t to_do       = spiral_vase && num_layers > 1 ? num_layers - 1 : num_layers;
    const auto   bottom_kind = uint8_t(this->has_support() && m_config.support_material_contact_distance.value == 0 ? stBottom : stBottomBridge);
    std::vector<Flat> below(m_layers.size());
    tbb::parallel_for(size_t(0), m_layers.size(), [&](size_t k) { below[k] = Flat(m_layers[k]->lslices); });
    for (size_t region_id = 0; region_id < this->num_printing_regions(); ++region_id) {
        std::vector<Flat> own(m_layers.size());
        tbb::parallel_for(size_t(0), m_layers.size(), [&](size_t k) { own[k] = Flat(m_layers[k]->m_regions[region_id]->slices().surfaces); });
        tbb::parallel_for(tbb::blocked_range<size_t>(0, to_do), [&](const tbb::blocked_range<size_t> &range) {
            for (size_t k = range.begin(); k < range.end(); ++k) {
                m_print->throw_if_canceled();
                LayerRegion    *layerm = m_layers[k]->m_regions[region_id];
                const FastShape me = own[k].shape();
                FastShape       up{}, down{}, down_own{};
                const bool      has_up = k + 1 < m_layers.size(), has_down = k > 0;
                if (has_up) up = (interface_shells ? own : below)[k + 1].shape();
                if (has_down) { down = below[k - 1].shape(); down_own = own[k - 1].shape(); }
                FastSurfacesHeld *made = fast_kinds(&me, has_up ? &up : nullptr, has_down ? &down : nullptr, has_down && interface_shells ? &down_own : nullptr,
                                                    layerm->flow(frExternalPerimeter).scaled_width() / 10.f, bottom_kind);
                layerm->m_slices.surfaces = surfaces(made, layerm->m_slices.surfaces);
            }
        });
        m_print->throw_if_canceled();
        if (spiral_vase) {
            if (num_layers > 1) m_layers[num_layers - 1]->m_regions[region_id]->m_slices.set_type(stTop);
            for (size_t k = num_layers; k < m_layers.size(); ++k) m_layers[k]->m_regions[region_id]->m_slices.set_type(stInternal);
        }
        tbb::parallel_for(tbb::blocked_range<size_t>(0, m_layers.size()), [&](const tbb::blocked_range<size_t> &range) {
            for (size_t k = range.begin(); k < range.end(); ++k) {
                m_print->throw_if_canceled();
                m_layers[k]->m_regions[region_id]->slices_to_fill_surfaces_clipped();
            }
        });
        m_print->throw_if_canceled();
    }
#ifdef COMPARE
    const auto now = get();
    size_t     i = 0;
    for (Layer *l : m_layers) for (LayerRegion *r : l->m_regions) { r->m_slices.surfaces = before.list[i++]; r->m_fill_surfaces.surfaces = before.list[i++]; }
    old_detect_surfaces_type();
    check("detect_surfaces_type", get(), now);
#endif
    m_typed_slices = true;
}

void PrintObject::discover_vertical_shells()
{
    const bool   spiral_vase = this->print()->config().spiral_vase.value;
    const size_t num_layers  = spiral_vase ? std::min(size_t(this->printing_region(0).config().bottom_solid_layers), m_layers.size()) : m_layers.size();
    const size_t num_regions = this->num_printing_regions();
    // Of each layer the tops and bottoms of all regions together, unless their shells are to be apart
    const bool   all = num_regions > 1 && !m_config.interface_shells.value;
    std::vector<uint32_t>  wanted;
    std::vector<FastSolid> solid;
    for (size_t r = 0; r < num_regions; ++r) {
        const PrintRegionConfig &c = this->printing_region(r).config();
        const auto               way = c.ensure_vertical_shell_thickness.value;
        if (way != EnsureVerticalShellThickness::Enabled && way != EnsureVerticalShellThickness::Partial) continue;
        wanted.push_back(uint32_t(r));
        solid.push_back({c.top_solid_layers.value, c.bottom_solid_layers.value, c.top_solid_min_thickness, c.bottom_solid_min_thickness, way == EnsureVerticalShellThickness::Partial});
    }
    if (wanted.empty()) return;
#ifdef COMPARE
    const auto get = [this] { AllSurfaces all; for (const Layer *l : m_layers) for (const LayerRegion *r : l->m_regions) all.list.push_back(r->m_fill_surfaces.surfaces); return all; };
    const auto before = get();
#endif
    struct Own { Flat slices, fill, inside; };
    std::vector<Flat>       slices(m_layers.size());
    std::vector<FastLevel>  levels(m_layers.size());
    std::vector<Own>        own(num_layers * num_regions);
    std::vector<FastRegion> regions(own.size());
    tbb::parallel_for(size_t(0), m_layers.size(), [&](size_t k) {
        const Layer &layer = *m_layers[k];
        slices[k] = Flat(layer.lslices);
        levels[k] = {layer.print_z, layer.bottom_z(), slices[k].shape()};
        if (k >= num_layers) return;
        for (size_t r = 0; r < num_regions; ++r) {
            const LayerRegion &m = *layer.m_regions[r];
            Own               &o = own[k * num_regions + r];
            o.slices = Flat(m.slices().surfaces);
            o.fill   = Flat(m.fill_expolygons());
            o.inside = Flat(m.fill_surfaces().filter_by_types({stInternal, stInternalVoid, stInternalSolid}));
            const Flow outer = m.flow(frExternalPerimeter), inner = m.flow(frPerimeter);
            unsigned   perimeters = 0;
            for (const Surface &s : m.slices()) perimeters = std::max<unsigned>(perimeters, s.extra_perimeters);
            perimeters += m.region().config().perimeters.value;
            float walls = 0.f, narrowest = FLT_MAX;
            if (perimeters > 0) {
                walls     = 0.5f * float(outer.scaled_width() + outer.scaled_spacing()) + (float(perimeters) - 1.f) * inner.scaled_spacing();
                narrowest = float(std::min(outer.scaled_spacing(), inner.scaled_spacing()));
            }
            regions[k * num_regions + r] = {o.slices.shape(), o.fill.shape(), o.inside.shape(), int32_t(m.flow(frSolidInfill).scaled_spacing()), float(outer.scaled_spacing()), walls, narrowest};
        }
    });
    m_print->throw_if_canceled();
    FastShells *made = fast_shells(levels.data(), levels.size(), regions.data(), num_regions, num_layers, all, wanted.data(), solid.data(), wanted.size());
    for (size_t w = 0; w < wanted.size(); ++w)
        tbb::parallel_for(size_t(0), num_layers, [&](size_t k) {
            FastShape s[3];
            for (size_t i = 0; i < 3; ++i) if (!fast_shell(made, w, k, i, &s[i])) return;
            SurfaceCollection &to = m_layers[k]->m_regions[wanted[w]]->m_fill_surfaces;
            to.keep_types({stTop, stBottom, stBottomBridge});
            to.append(islands(s[0]), stInternal);
            to.append(islands(s[1]), stInternalVoid);
            to.append(islands(s[2]), stInternalSolid);
        });
    fast_shells_free(made);
    m_print->throw_if_canceled();
#ifdef COMPARE
    const auto now = get();
    size_t     i = 0;
    for (Layer *l : m_layers) for (LayerRegion *r : l->m_regions) r->m_fill_surfaces.surfaces = before.list[i++];
    old_discover_vertical_shells();
    check("discover_vertical_shells", get(), now);
#endif
}

// ---- Lines along the middle

#ifdef COMPARE
void old_medial_axis(const ExPolygon &e, double min_width, double max_width, ThickPolylines *polylines);
#endif
void ExPolygon::medial_axis(double min_width, double max_width, ThickPolylines *polylines) const
{
    Flat s;
    s.add(*this);
    const FastShape shape = s.shape();
    ThickPolylines  made;
    [[maybe_unused]] const bool sound = fast_axis(&shape, min_width, max_width, take_thick, &made);
#ifdef COMPARE
    if (sound) {
        ThickPolylines old;
        old_medial_axis(*this, min_width, max_width, &old);
        const auto part = [](const ThickPolylines &all, auto get) { std::vector<decltype(get(all.front()))> out; for (const ThickPolyline &l : all) out.push_back(get(l)); return out; };
        check("medial_axis, points", part(old, [](const ThickPolyline &l) { return l.points; }), part(made, [](const ThickPolyline &l) { return l.points; }));
        check("medial_axis, widths", part(old, [](const ThickPolyline &l) { return l.width; }), part(made, [](const ThickPolyline &l) { return l.width; }));
        check("medial_axis, ends", part(old, [](const ThickPolyline &l) { return l.endpoints; }), part(made, [](const ThickPolyline &l) { return l.endpoints; }));
    }
#endif
    append(*polylines, std::move(made));
}

// ---- What is done to the inside of layers

struct Stack {
    FastStack *all;
    size_t     count;
    explicit Stack(const std::vector<const Surfaces *> &list) : count(list.size())
    {
        std::vector<Flat>                  flat(count);
        std::vector<std::vector<FastMore>> more(count);
        std::vector<FastShape>             shapes(count);
        std::vector<const FastMore *>      first(count);
        tbb::parallel_for(size_t(0), count, [&](size_t k) {
            flat[k] = Flat(*list[k]);
            for (const Surface &s : *list[k]) more[k].push_back({s.thickness, s.bridge_angle, s.thickness_layers, s.extra_perimeters});
            shapes[k] = flat[k].shape();
            first[k]  = more[k].data();
        });
        all = fast_stack(shapes.data(), first.data(), count);
    }
    Stack(const Stack &) = delete;
    ~Stack() { fast_stack_free(all); }
    void get(size_t k, Surfaces &to) const
    {
        const FastMore *more;
        const FastShape s    = fast_stack_at(all, k, &more);
        ExPolygons      list = islands(s);
        to.clear();
        for (size_t i = 0; i < list.size(); ++i) {
            to.emplace_back(SurfaceType(s.kinds[i]), std::move(list[i]));
            Surface &t = to.back();
            t.thickness = more[i].thickness; t.bridge_angle = more[i].bridge_angle; t.thickness_layers = more[i].layers; t.extra_perimeters = more[i].extra_perimeters;
        }
    }
};
static std::vector<const Surfaces *> each(const LayerPtrs &layers, size_t region, bool slices)
{
    std::vector<const Surfaces *> out;
    for (const Layer *l : layers) out.push_back(slices ? &l->regions()[region]->slices().surfaces : &l->regions()[region]->fill_surfaces().surfaces);
    return out;
}
static std::vector<FastPlace> places(const LayerPtrs &layers, size_t region)
{
    std::vector<FastPlace> out;
    for (const Layer *l : layers) {
        const LayerRegion &m = *l->regions()[region];
        const auto         p = m.region().config().fill_pattern.value;
        const float        w = m.flow(frSolidInfill).scaled_width();
        const bool         wide = p == ipRectilinear || p == ipMonotonic || p == ipGrid || p == ipLine || p == ipHoneycomb;
        out.push_back({l->print_z, l->bottom_z(), l->height, l->id() == 0, float(m.flow(frExternalPerimeter).scaled_width()), w,
                       0.5f * m.flow(frPerimeter).scaled_width() + (wide ? 1.5f : 0.5f) * m.flow(frSolidInfill).scaled_width(), m.infill_area_threshold()});
    }
    return out;
}
#ifdef COMPARE
// Has the C++ do the same again, from what there was before
#define COMPARE_FILL(name) \
    struct Compare { \
        LayerPtrs &layers; std::function<void()> old; AllSurfaces before = get(); \
        AllSurfaces get() const { AllSurfaces all; for (const Layer *l : layers) for (const LayerRegion *r : l->regions()) all.list.push_back(r->fill_surfaces().surfaces); return all; } \
        ~Compare() \
        { \
            const auto now = get(); \
            size_t     i = 0; \
            for (Layer *l : layers) for (LayerRegion *r : l->regions()) const_cast<Surfaces &>(r->fill_surfaces().surfaces) = before.list[i++]; \
            old(); \
            check(#name, get(), now); \
        } \
    } compare{m_layers, [this] { old_##name(); }};
#else
#define COMPARE_FILL(name)
#endif

void PrintObject::process_external_surfaces()
{
    COMPARE_FILL(process_external_surfaces)
    for (size_t r = 0; r < this->num_printing_regions(); ++r) {
        m_print->throw_if_canceled();
        const PrintRegionConfig &c = this->printing_region(r).config();
        std::vector<FastLines>   lines;
        for (const Layer *l : m_layers) {
            const LayerRegion &m = *l->regions()[r];
            const Flow         outer = m.flow(frExternalPerimeter);
            lines.push_back({int32_t(outer.scaled_width()), int32_t(outer.scaled_spacing()), int32_t(m.flow(frPerimeter).scaled_spacing()), int32_t(m.flow(frSolidInfill).scaled_spacing()), c.perimeters.value, c.bridge_angle.value});
        }
        const Stack all(each(m_layers, r, false));
        fast_external(all.all, lines.data());
        tbb::parallel_for(size_t(0), m_layers.size(), [&](size_t k) { all.get(k, m_layers[k]->m_regions[r]->m_fill_surfaces.surfaces); });
    }
    if (this->has_raft() && !m_layers.empty())
        for (LayerRegion *m : m_layers.front()->m_regions)
            for (Surface &s : m->m_fill_surfaces) s.bridge_angle = -1;
}

void PrintObject::discover_horizontal_shells()
{
    COMPARE_FILL(discover_horizontal_shells)
    for (size_t r = 0; r < this->num_printing_regions(); ++r) {
        m_print->throw_if_canceled();
        const PrintRegionConfig &c = this->printing_region(r).config();
        const int  every  = c.fill_density.value > 0 ? c.solid_infill_every_layers.value : 0;
        const bool shells = c.ensure_vertical_shell_thickness.value == EnsureVerticalShellThickness::Disabled;
        if (every <= 0 && !shells) continue;
        const FastHorizontal how{every, c.fill_density == 100 || every == 1 ? stInternalSolid : stInternalBridge, shells, c.top_solid_layers.value, c.bottom_solid_layers.value,
                                 c.fill_density.value == 0, c.top_solid_min_thickness.value, c.bottom_solid_min_thickness.value};
        const Stack all(each(m_layers, r, false)), slices(each(m_layers, r, true));
        const std::vector<FastPlace> levels = places(m_layers, r);
        fast_horizontal(all.all, slices.all, levels.data(), &how);
        for (size_t k = 0; k < m_layers.size(); ++k) all.get(k, m_layers[k]->m_regions[r]->m_fill_surfaces.surfaces);
    }
}

void PrintObject::combine_infill()
{
    COMPARE_FILL(combine_infill)
    for (size_t r = 0; r < this->num_printing_regions(); ++r) {
        m_print->throw_if_canceled();
        const PrintRegionConfig &c    = this->printing_region(r).config();
        const bool               any  = c.automatic_infill_combination;
        const int                most = c.infill_every_layers.value;
        if ((!any && most < 2) || c.fill_density == 0. || m_layers.empty()) continue;
        const auto  &nozzles = this->print()->config().nozzle_diameter;
        const double nozzle  = std::min(nozzles.get_at(c.infill_extruder.value - 1), nozzles.get_at(c.solid_infill_extruder.value - 1));
        const Stack  all(each(m_layers, r, false));
        const std::vector<FastPlace> levels = places(m_layers, r);
        fast_combine(all.all, levels.data(), any ? std::min(c.automatic_infill_combination_max_layer_height.get_abs_value(nozzle), nozzle) : nozzle, any ? 0 : size_t(most));
        for (size_t k = 0; k < m_layers.size(); ++k) all.get(k, m_layers[k]->m_regions[r]->m_fill_surfaces.surfaces);
    }
}

namespace FillLightning { GeneratorPtr build_generator(const PrintObject &object, coordf_t density, const std::vector<FastShape> &areas); }

void PrintObject::bridge_over_infill()
{
    COMPARE_FILL(bridge_over_infill)
    const size_t                  regions = this->num_printing_regions(), count = m_layers.size();
    std::vector<const Surfaces *> list(count * regions);
    std::vector<Flat>             fill(list.size());
    std::vector<FastShape>        fills(list.size());
    std::vector<FastHow>          how(list.size());
    std::vector<double>           print_z(count);
    double                        density = 0.;
    size_t                        lightning = 0;
    bool                          lit = false;
    for (size_t r = 0; r < regions; ++r) {
        const PrintRegionConfig &c = this->printing_region(r).config();
        if (c.fill_pattern != ipLightning) continue;
        lit = true;
        if (c.fill_density > 0) { density += c.fill_density; ++lightning; }
    }
    tbb::parallel_for(size_t(0), count, [&](size_t k) {
        print_z[k] = m_layers[k]->print_z;
        for (size_t r = 0; r < regions; ++r) {
            const LayerRegion       &m = *m_layers[k]->m_regions[r];
            const PrintRegionConfig &c = m.region().config();
            const size_t             i = k * regions + r;
            const Flow               over = m.bridging_flow(frSolidInfill, true);
            const auto               p = c.fill_pattern.value;
            list[i]  = &m.fill_surfaces().surfaces;
            fill[i]  = Flat(m.fill_expolygons());
            fills[i] = fill[i].shape();
            how[i]   = {c.fill_density.value == 100, p == ipLightning, p == ipHilbertCurve ? 0.25 : p == ipOctagramSpiral ? 1. / 16. : 0., int32_t(m.flow(frSolidInfill).scaled_spacing()),
                        int32_t(over.scaled_width()), int32_t(over.scaled_spacing()), over.spacing(), over.height()};
        }
    });
    const Stack all(list);
    FastFloors *floors = fast_floors(all.all, fills.data(), how.data(), print_z.data(), regions);
    m_print->throw_if_canceled();
    if (lit) {
        std::vector<FastShape> areas(count);
        fast_floors_lightning(floors, areas.data());
        m_lightning_generator = lightning ? FillLightning::build_generator(*this, density / coordf_t(lightning), areas) : FillLightning::GeneratorPtr();
    }
    // Sparse infill below, for the bridges to lie on
    size_t          bridges;
    const uint32_t *from = fast_floors_from(floors, &bridges);
    std::vector<std::pair<const Surface *, float>> surfaces;
    std::vector<size_t>                            below;
    for (size_t i = 0; i < bridges; ++i) {
        const size_t k = from[i * 3];
        surfaces.emplace_back(&(*list[k * regions + from[i * 3 + 1]])[from[i * 3 + 2]], m_layers[k]->bottom_z());
        if (below.empty() || below.back() != k - 1) below.push_back(k - 1);
    }
    m_adaptive_fill_octrees = this->prepare_adaptive_infill_data(surfaces);
    std::vector<Flat>      lines(count);
    std::vector<FastShape> shapes(count);
    tbb::parallel_for(size_t(0), below.size(), [&](size_t i) {
        for (const Polyline &l : m_layers[below[i]]->generate_sparse_infill_polylines_for_anchoring(m_adaptive_fill_octrees.first.get(), m_adaptive_fill_octrees.second.get(), m_lightning_generator.get()))
            lines[below[i]].add(l.points, false);
    });
    for (size_t k = 0; k < count; ++k) shapes[k] = lines[k].shape();
    m_print->throw_if_canceled();
    fast_floors_end(floors, shapes.data(), all.all);
    tbb::parallel_for(size_t(0), list.size(), [&](size_t i) { all.get(i, m_layers[i / regions]->m_regions[i % regions]->m_fill_surfaces.surfaces); });
}

namespace PrepareInfill {
#ifdef COMPARE
void old_separate_infill_above_bridges(const SurfaceRefs &surfaces, double expand_offset);
#endif
void separate_infill_above_bridges(const SurfaceRefs &surfaces, const double expand_offset)
{
    std::vector<const Surfaces *> list;
    std::vector<size_t>           count;
    bool                          bridges = false;
    for (const SurfaceRefsByRegion &layer : surfaces) {
        count.push_back(layer.size());
        for (const SurfaceCollectionRef &s : layer) { list.push_back(&s.get().surfaces); bridges |= s.get().has(stBottomBridge); }
    }
    if (!bridges) return;
#ifdef COMPARE
    AllSurfaces before, old, now;
    for (const Surfaces *s : list) before.list.push_back(*s);
#endif
    const Stack all(list);
    fast_above_bridges(all.all, count.data(), count.size(), scale_(expand_offset));
    size_t k = 0;
    for (const SurfaceRefsByRegion &layer : surfaces) for (const SurfaceCollectionRef &s : layer) all.get(k++, s.get().surfaces);
#ifdef COMPARE
    for (k = 0; k < list.size(); ++k) { now.list.push_back(*list[k]); const_cast<Surfaces &>(*list[k]) = before.list[k]; }
    old_separate_infill_above_bridges(surfaces, expand_offset);
    for (const Surfaces *s : list) old.list.push_back(*s);
    check("separate_infill_above_bridges", old, now);
#endif
}
} // namespace PrepareInfill

} // namespace Slic3r
