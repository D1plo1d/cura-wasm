// Stands for parts of PrintObject.cpp of PrusaSlicer, and for ExtrusionProcessor.cpp and SupportSpotsGenerator.cpp: what curls up, and walls that
// hang over. See crates/prusa-fast/src/hang.rs.
#include "bytes_in_rust.h"
#include "libslic3r/Flow.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/LayerRegion.hpp"
#include "libslic3r/Print.hpp"

namespace Slic3r {

#ifdef COMPARE
// The members of the same name in PrintObject.cpp
void old_curled(PrintObject *) __asm__("_ZN6Slic3r11PrintObject30old_estimate_curled_extrusionsEv");
void old_overhanging(PrintObject *) __asm__("_ZN6Slic3r11PrintObject36old_calculate_overhanging_perimetersEv");
#endif

static void curls(const std::vector<Layer *> &layers, bool support, const std::function<void(Bytes &, const Layer &)> &walls)
{
    Bytes out;
    out.list(layers, [&](const Layer *l) {
        out.put(float(l->height));
        if (support || layers.back() == l) out.size(0); else out.islands(l->lslices);
        walls(out, *l);
    });
    fast_curls(out.data(), out.s.size(), support, [](void *to, size_t i, const FastCurl *c, size_t count) {
        CurledLines &lines = (*static_cast<const std::vector<Layer *> *>(to))[i]->curled_lines;
        lines.clear();
        lines.reserve(count);
        for (; count-- > 0; ++c) lines.emplace_back(Point(c->line[0].x, c->line[0].y), Point(c->line[1].x, c->line[1].y), c->height);
    }, const_cast<std::vector<Layer *> *>(&layers));
}

void PrintObject::estimate_curled_extrusions()
{
    std::vector<Layer *> all(m_layers.begin(), m_layers.end()), supports(m_support_layers.begin(), m_support_layers.end());
    const auto &regions = m_print->m_print_regions;
    const bool  wanted  = m_print->config().avoid_crossing_curled_overhangs || std::any_of(regions.begin(), regions.end(), [](const PrintRegion *r) { return r->config().enable_dynamic_overhang_speeds.getBool(); });
#ifdef COMPARE
    const auto told = [&] {
        Bytes out;
        for (const auto *some : {&supports, &all})
            for (const Layer *l : *some) out.list(l->curled_lines, [&out](const CurledLine &c) { out.point(c.a), out.point(c.b), out.put(c.curled_height); });
        return out.s;
    };
    if (this->is_step_done(posEstimateCurledExtrusions)) return;
    old_curled(this);
    const std::string old = told();
#else
    if (!this->set_started(posEstimateCurledExtrusions)) return;
#endif
    if (wanted) {
        m_print->set_status(88, "Estimating curled extrusions");
        const float width = support_material_flow(this, m_config.layer_height).width();
        curls(supports, true, [width](Bytes &out, const Layer &l) {
            const ExtrusionEntityCollection lines = static_cast<const SupportLayer &>(l).support_fills.flatten();
            out.list(lines.entities, [&](const ExtrusionEntity *e) { out.put(width), out.points(e->as_polyline().points); });
        });
        curls(all, false, [](Bytes &out, const Layer &l) {
            std::vector<std::pair<float, Points>> walls;
            for (const LayerRegion *r : l.regions())
                for (const ExtrusionEntity *e : r->perimeters().flatten().entities)
                    if (e->role().is_external_perimeter()) {
                        // Those over air count as inner ones there.
                        auto &[width, points] = walls.emplace_back(r->flow(e->role() == ExtrusionRole::ExternalPerimeter ? frExternalPerimeter : frPerimeter).width(), Points());
                        e->collect_points(points);
                    }
            out.list(walls, [&out](const auto &w) { out.put(w.first), out.points(w.second); });
        });
        m_print->throw_if_canceled();
    }
#ifdef COMPARE
    check("what curls up", old, told());
#else
    this->set_done(posEstimateCurledExtrusions);
#endif
}

// Puts the pieces where the lines were.
struct Pieces {
    const FastPoint *points;
    const uint32_t  *ends;
    const float    (*over)[3];
    const uint32_t  *counts;
    uint32_t         at{0};

    template<class Path, class F> void next(const ExtrusionPath &from, const F &f)
    {
        for (uint32_t n = *counts++; n-- > 0; at = *ends++, ++over) {
            ExtrusionAttributes a = from.attributes();
            a.overhang_attributes = OverhangAttributes{(*over)[0], (*over)[1], (*over)[2]};
            const Point *p = reinterpret_cast<const Point *>(points);
            Polyline     l;
            l.points.assign(p + at, p + *ends);
            f(Path(std::move(l), a));
        }
    }
    void put(ExtrusionPaths &paths)
    {
        ExtrusionPaths out;
        for (const ExtrusionPath &p : paths) next<ExtrusionPath>(p, [&out](ExtrusionPath &&p) { out.emplace_back(std::move(p)); });
        paths = std::move(out);
    }
    void put(ExtrusionEntityCollection &all)
    {
        ExtrusionEntitiesPtr out;
        const auto           add = [&out](auto &&p) { out.push_back(new std::decay_t<decltype(p)>(std::move(p))); };
        for (ExtrusionEntity *e : all.entities) {
            if (auto *c = dynamic_cast<ExtrusionEntityCollection *>(e)) put(*c);
            else if (auto *l = dynamic_cast<ExtrusionLoop *>(e)) put(l->paths);
            else if (auto *m = dynamic_cast<ExtrusionMultiPath *>(e)) put(m->paths);
            else {
                auto &p = static_cast<ExtrusionPath &>(*e);
                if (dynamic_cast<ExtrusionPathOriented *>(e)) next<ExtrusionPathOriented>(p, add); else next<ExtrusionPath>(p, add);
                delete e;
                continue;
            }
            out.push_back(e);
        }
        all.entities = std::move(out);
    }
};

void PrintObject::calculate_overhanging_perimeters()
{
#ifdef COMPARE
    const auto told = [this] {
        Bytes out;
        for (const Layer *l : m_layers)
            for (const LayerRegion *r : l->regions()) out.part(r->m_perimeters);
        return out.s;
    };
    if (this->is_step_done(posCalculateOverhangingPerimeters)) return;
    std::vector<ExtrusionEntityCollection> before;
    for (const Layer *l : m_layers)
        for (const LayerRegion *r : l->regions()) before.push_back(r->m_perimeters);
    old_overhanging(this);
    const std::string old = told();
    size_t            k   = 0;
    for (Layer *l : m_layers)
        for (LayerRegion *r : l->regions()) r->m_perimeters = std::move(before[k++]);
#else
    if (!this->set_started(posCalculateOverhangingPerimeters)) return;
#endif
    m_print->set_status(89, "Calculating overhanging perimeters");
    std::set<const PrintRegion *> some;
    for (const PrintRegion *r : m_print->m_print_regions) {
        std::vector<unsigned int> nozzles;
        r->collect_object_printing_extruders(*m_print, nozzles);
        const auto &fans = m_print->config().enable_dynamic_fan_speeds;
        if (r->config().enable_dynamic_overhang_speeds.getBool() || std::any_of(nozzles.begin(), nozzles.end(), [&fans](unsigned n) { return fans.get_at(n); })) some.insert(r);
    }
    if (!some.empty()) tbb::parallel_for(size_t(0), m_layers.size(), [&](size_t i) {
        Layer                                   *l = m_layers[i];
        std::vector<ExtrusionEntityCollection *> walls;
        for (LayerRegion *r : l->regions())
            if (some.count(r->m_region) && !r->m_perimeters.empty()) walls.push_back(&r->m_perimeters);
        // Nothing hangs over in the first layer.
        if (l->id() == 0 || walls.empty()) return;
        Bytes out;
        out.islands(l->lower_layer ? l->lower_layer->lslices : ExPolygons());
        out.list(l->curled_lines, [&out](const CurledLine &c) { out.point(c.a), out.point(c.b), out.put(c.curled_height); });
        out.list(walls, [&out](const ExtrusionEntityCollection *w) { out.part(*w); });
        fast_split(out.data(), out.s.size(), [](void *walls, const FastPoint *points, const uint32_t *ends, const float (*over)[3], const uint32_t *counts) {
            Pieces p{points, ends, over, counts};
            for (ExtrusionEntityCollection *w : *static_cast<std::vector<ExtrusionEntityCollection *> *>(walls)) p.put(*w);
        }, &walls);
    });
    m_print->throw_if_canceled();
#ifdef COMPARE
    check("walls that hang over", old, told());
#else
    this->set_done(posCalculateOverhangingPerimeters);
#endif
}

} // namespace Slic3r
