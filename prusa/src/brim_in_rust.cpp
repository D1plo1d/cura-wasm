// Stands for Brim.cpp of PrusaSlicer, and what its Print.cpp did for skirts: crates/prusa-fast/src/brim.rs
#include "in_rust.h"
#include <deque>

#include "libslic3r/ExtrusionEntity.hpp"
#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/LayerRegion.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/Brim.hpp"

namespace Slic3r {

#ifdef COMPARE
ExtrusionEntityCollection old_make_brim(const Print &print, PrintTryCancel try_cancel, Polygons &islands_area);
#endif

void compare_brims(const char *what, const ExtrusionEntityCollection &old, const ExtrusionEntityCollection &now, const Points &old_outline, const Points &outline)
{
#ifdef COMPARE
    check(what, old_outline, outline);
    check(what, old.entities.size(), now.entities.size());
    for (size_t i = 0; i < old.entities.size(); ++i) {
        const auto of = [](const ExtrusionEntity *e) {
            const auto          *loop = dynamic_cast<const ExtrusionLoop *>(e);
            const ExtrusionPath &p    = loop ? loop->paths.front() : dynamic_cast<const ExtrusionPath &>(*e);
            return std::make_tuple(loop ? int(loop->loop_role()) : -1, loop ? loop->paths.size() : 0, p.polyline.points, p.role(), p.mm3_per_mm(), p.width(), p.height());
        };
        check(what, of(old.entities[i]), of(now.entities[i]));
    }
#endif
}

ExtrusionEntityCollection make_brim(const Print &print, PrintTryCancel try_cancel, Polygons &islands_area)
{
    const Flow                  flow = print.brim_flow();
    std::vector<FastBrimObject> objects;
    std::vector<FastShape>      shapes;
    std::deque<Flat>            flat;
    std::deque<Points>          copies;
    for (const PrintObject *o : print.objects()) {
        const PrintObjectConfig &c     = o->config();
        const size_t             count = o->layers().front()->regions().size();
        for (const LayerRegion *r : o->layers().front()->regions()) shapes.push_back(flat.emplace_back(r->slices().surfaces).shape());
        Points &at = copies.emplace_back();
        for (const PrintInstance &i : o->instances()) at.push_back(i.shift);
        objects.push_back({nullptr, count, reinterpret_cast<const FastPoint *>(at.data()), at.size(), c.brim_width.value, c.brim_separation.value, int32_t(c.brim_type.value), o->has_brim()});
    }
    size_t from = 0;
    bool   near = false;
    for (size_t i = 0; i < objects.size(); from += objects[i++].region_count) {
        objects[i].regions = shapes.data() + from;
        const PrintObjectConfig &c = print.objects()[i]->config();
        near |= (c.brim_type == btOuterOnly || c.brim_type == btOuterAndInner) && print.config().skirt_distance.value < c.brim_width;
    }
    Flat skirt;
    near = near && print.config().draft_shield != dsDisabled && !print.skirt().empty();
    if (near)
        for (const ExtrusionEntity *e : {print.skirt().entities.back(), print.skirt().entities.front()}) skirt.add(dynamic_cast<const ExtrusionLoop *>(e)->polygon().points, false);
    const FastShape around = skirt.shape();
    const Rows      made(fast_brim(objects.data(), objects.size(), flow.spacing(), scaled<double>(print.config().gcode_resolution.value), near ? &around : nullptr, near ? print.skirt_flow().spacing() : 0.f));

    ExtrusionEntityCollection out;
    const ExtrusionAttributes how{ExtrusionRole::Skirt, ExtrusionFlow{float(flow.mm3_per_mm()), float(flow.width()), float(print.skirt_first_layer_height())}};
    size_t                    k = 0;
    for (Polyline &l : made.lines()) {
        ExtrusionPath path(std::move(l), how);
        out.entities.push_back(made.all.holes[k++] ? static_cast<ExtrusionEntity *>(new ExtrusionLoop(std::move(path))) : new ExtrusionPath(std::move(path)));
    }
    islands_area = made.outer();
#ifdef COMPARE
    Polygons                        area;
    const ExtrusionEntityCollection old = old_make_brim(print, try_cancel, area);
    check("where the brim is", area, islands_area);
    compare_brims("brim", old, out, {}, {});
#endif
    return out;
}

void make_skirt(const Points &points, size_t count, const PrintConfig &c, const Flow &flow, float height, const std::vector<double> &filament, ExtrusionEntityCollection &skirt, Points &outline)
{
    const Rows                made(fast_skirt(reinterpret_cast<const FastPoint *>(points.data()), points.size(), count, c.skirt_distance.value, flow.spacing(), c.min_skirt_length.value, filament.data(), filament.size()));
    const ExtrusionAttributes how{ExtrusionRole::Skirt, ExtrusionFlow{float(flow.mm3_per_mm()), flow.width(), height}};
    for (Polygon &p : made.outer()) append(outline, std::move(p.points));
    for (Polyline &l : made.lines()) {
        ExtrusionLoop loop(elrSkirt);
        l.points.push_back(l.points.front());
        loop.paths.emplace_back(how).polyline = std::move(l);
        skirt.append(loop);
    }
}

} // namespace Slic3r
