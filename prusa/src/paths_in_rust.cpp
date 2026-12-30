// Stands for PrusaSlicer's ShortestPath.cpp, whose work is done in crates/prusa-fast/src/order.rs. chain_lines is not here: nothing
// uses it.
#include "in_rust.h"

#include "libslic3r/ExtrusionEntity.hpp"
#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/ShortestPath.hpp"

namespace Slic3r {

using Chain = std::vector<std::pair<size_t, bool>>;
#ifdef COMPARE
std::vector<size_t>   old_chain_points(const Points &points, const Point *start_near);
Chain                 old_chain_extrusion_entities(const std::vector<ExtrusionEntity *> &entities, const Point *start_near, const bool reversed);
Chain                 old_chain_extrusion_paths(std::vector<ExtrusionPath> &paths, const Point *start_near);
Polylines             old_chain_polylines(Polylines &&src, const Point *start_near);
ClipperLib::PolyNodes old_chain_clipper_polynodes(const Points &points, const ClipperLib::PolyNodes &items);
#endif

static Chain chain(const Points &ends, const std::vector<uint8_t> *turns, const Point *start)
{
    std::vector<uint32_t> out(ends.size() / 2);
    out.resize(fast_chain(reinterpret_cast<const FastPoint *>(ends.data()), out.size(), turns ? turns->data() : nullptr, reinterpret_cast<const FastPoint *>(start), out.data()));
    Chain all;
    all.reserve(out.size());
    for (uint32_t k : out) all.emplace_back(k / 2, k & 1);
    return all;
}

Chain chain_extrusion_entities(const std::vector<ExtrusionEntity *> &entities, const Point *start, const bool reversed)
{
    Points               ends;
    std::vector<uint8_t> turns;
    for (const ExtrusionEntity *e : entities) {
        ends.push_back(reversed ? e->last_point() : e->first_point());
        ends.push_back(reversed ? e->first_point() : e->last_point());
        turns.push_back(e->is_loop() || e->can_reverse());
    }
    Chain out = chain(ends, &turns, start);
    for (auto &[k, turned] : out)
        if (entities[k]->is_loop()) turned = false; else if (reversed) turned = !turned;
#ifdef COMPARE
    check("chain_extrusion_entities", old_chain_extrusion_entities(entities, start, reversed), out);
#endif
    return out;
}
void reorder_extrusion_entities(std::vector<ExtrusionEntity *> &entities, const Chain &chain)
{
    std::vector<ExtrusionEntity *> out;
    out.reserve(entities.size());
    for (const auto &[k, turned] : chain) {
        out.emplace_back(entities[k]);
        if (turned) out.back()->reverse();
    }
    entities.swap(out);
}
void chain_and_reorder_extrusion_entities(std::vector<ExtrusionEntity *> &entities, const Point *start)
{
    reorder_extrusion_entities(entities, chain_extrusion_entities(entities, start));
}
ExtrusionEntityReferences chain_extrusion_references(const std::vector<ExtrusionEntity *> &entities, const Point *start, const bool reversed)
{
    ExtrusionEntityReferences out;
    for (const auto &[k, turned] : chain_extrusion_entities(entities, start, reversed)) out.push_back({*entities[k], turned});
    return out;
}
ExtrusionEntityReferences chain_extrusion_references(const ExtrusionEntityCollection &all, const Point *start, const bool reversed)
{
    if (!all.no_sort) return chain_extrusion_references(all.entities, start, reversed);
    ExtrusionEntityReferences out;
    for (const ExtrusionEntity *e : all.entities) out.push_back({*e, !e->is_loop() && reversed});
    return out;
}

Chain chain_extrusion_paths(std::vector<ExtrusionPath> &paths, const Point *start)
{
    Points ends;
    for (const ExtrusionPath &p : paths) { ends.push_back(p.first_point()); ends.push_back(p.last_point()); }
    Chain out = chain(ends, nullptr, start);
#ifdef COMPARE
    check("chain_extrusion_paths", old_chain_extrusion_paths(paths, start), out);
#endif
    return out;
}
void reorder_extrusion_paths(std::vector<ExtrusionPath> &paths, const Chain &chain)
{
    std::vector<ExtrusionPath> out;
    out.reserve(paths.size());
    for (const auto &[k, turned] : chain) {
        out.emplace_back(std::move(paths[k]));
        if (turned) out.back().reverse();
    }
    paths.swap(out);
}
void chain_and_reorder_extrusion_paths(std::vector<ExtrusionPath> &paths, const Point *start) { reorder_extrusion_paths(paths, chain_extrusion_paths(paths, start)); }

std::vector<size_t> chain_points(const Points &points, const Point *start)
{
    Points ends;
    for (const Point &p : points) { ends.push_back(p); ends.push_back(p); }
    std::vector<size_t> out;
    for (const auto &[k, turned] : chain(ends, nullptr, start)) out.push_back(k);
#ifdef COMPARE
    check("chain_points", old_chain_points(points, start), out);
#endif
    return out;
}
std::vector<size_t> chain_expolygons(const ExPolygons &all)
{
    Points points;
    for (const ExPolygon &e : all) points.push_back(e.contour.first_point());
    return chain_points(points);
}
ClipperLib::PolyNodes chain_clipper_polynodes(const Points &points, const ClipperLib::PolyNodes &items)
{
    ClipperLib::PolyNodes out;
    for (size_t k : chain_points(points)) out.push_back(items[k]);
    return out;
}
std::vector<const PrintInstance *> chain_print_object_instances(const Print &print)
{
    Points                             points;
    std::vector<const PrintInstance *> all, out;
    for (const PrintObject *o : print.objects())
        for (const PrintInstance &i : o->instances()) { points.push_back(i.shift); all.push_back(&i); }
    for (size_t k : chain_points(points)) out.push_back(all[k]);
    return out;
}
std::vector<size_t> chain_layer_islands(const std::vector<std::reference_wrapper<const LayerIsland>> &islands, const Point *start)
{
    Points points;
    for (const LayerIsland &i : islands) points.push_back(i.boundary.contour.first_point());
    return chain_points(points, start);
}
void reorder_layer_islands(std::vector<std::reference_wrapper<const LayerIsland>> &islands, const std::vector<size_t> &chain)
{
    std::vector<std::reference_wrapper<const LayerIsland>> out;
    for (size_t k : chain) out.push_back(islands[k]);
    islands.swap(out);
}
void chain_and_reorder_layer_islands(std::vector<std::reference_wrapper<const LayerIsland>> &islands, const Point *start) { reorder_layer_islands(islands, chain_layer_islands(islands, start)); }

// Nothing gives it a point to start from. The original would lose lines then.
Polylines chain_polylines(Polylines &&lines, const Point *)
{
    Flat s;
    for (const Polyline &l : lines) s.add(l.points, false);
    const FastShape shape = s.shape();
    Polylines       out   = Rows(fast_order(&shape)).lines();
#ifdef COMPARE
    check("chain_polylines", old_chain_polylines(std::move(lines), nullptr), out);
#endif
    return out;
}

} // namespace Slic3r
