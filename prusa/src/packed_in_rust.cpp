// What the C++ made of a print, as Rust reads it, to compare it with what Rust makes itself. Only with -DCOMPARE=ON
#include <atomic>
#include <functional>
#include <map>
#include <mutex>
#include <set>
#include <sstream>
#include <thread>
#include <vector>

#include "bytes_in_rust.h"
#include "process_in_rust.h"
#define private public
#define protected public
#include "libslic3r/GCode.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#undef private
#undef protected
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/I18N.hpp"

namespace Slic3r {

std::vector<const PrintInstance *> sort_object_instances_by_model_order(const Print &print);
static std::vector<unsigned> in_order(std::vector<unsigned> v) { std::sort(v.begin(), v.end()); return v; }

struct Packed {
    GCodeGenerator &g;
    Print          &print;
    FastExport     *e{nullptr};
    // All together, or one copy of an object after the other
    struct Run { const PrintInstance *only; unsigned first; ToolOrdering tools; };
    std::vector<Run> runs;

    // The print
    void pack(const FastHost &host)
    {
        const PrintConfig &c = print.config();
        Bytes              b;
        FullPrintConfig    all;
        all.apply(c);
        b.settings(all);
        b.size(print.num_print_regions());
        for (size_t i = 0; i < print.num_print_regions(); ++i) b.settings(print.get_print_region(i).config());
        const auto part = [&b](const ExtrusionEntity *e) { b.part(*e); };
        b.list(print.skirt().entities, part);
        b.list(print.brim().entities, part);
        const Flow f = print.skirt_flow();
        b.put(f.width()), b.put(f.height()), b.put(f.spacing()), b.put(f.nozzle_diameter()), b.put(int32_t(f.bridge()));
        const bool tower = !runs.front().only && print.has_wipe_tower() && runs.front().tools.has_wipe_tower();
        b.put(tower);
        if (tower) {
            const WipeTowerData &d      = print.wipe_tower_data();
            const auto           change = [&b](const WipeTower::ToolChangeResult &c) { b.change(c); };
            b.put(print.model().wipe_tower().position.x()), b.put(print.model().wipe_tower().position.y()), b.put(double(print.model().wipe_tower().rotation));
            b.list(d.priming ? *d.priming : std::vector<WipeTower::ToolChangeResult>(), change);
            b.list(d.tool_changes, [&](const auto &some) { b.list(some, change); });
            change(*d.final_purge);
            b.list(d.used_filament_until_layer, [&b](const auto &u) { b.put(u.first), b.list(u.second, [&b](float v) { b.put(v); }); });
        }
        std::map<const PrintInstance *, size_t> label;
        b.list(g.m_label_objects.m_label_data, [&](const auto &l) { label.emplace(l.pi, label.size()), b.text(l.name), b.text(l.center), b.text(l.polygon), b.put(int32_t(l.unique_id)); });
        const auto number = [&b](unsigned i) { b.size(i); };
        b.list(c.complete_objects ? print.extruders() : in_order(runs.front().tools.all_extruders()), number);
        // How wide lines are
        const PrintObject &first = *print.objects().front();
        const double       h = first.config().layer_height.value;
        const bool         binary = print.full_print_config().option<ConfigOptionBool>("binary_gcode")->value;
        b.size(binary ? 0 : print.num_print_regions());
        for (size_t i = 0; !binary && i < print.num_print_regions(); ++i) {
            const PrintRegion &r = print.get_print_region(i);
            b.size(7);
            for (FlowRole role : {frExternalPerimeter, frPerimeter, frInfill, frSolidInfill, frTopSolidInfill}) b.put(r.flow(first, role, h).width());
            b.put(print.has_support_material() ? support_material_flow(&first).width() : -1.f);
            b.put(c.first_layer_extrusion_width.value > 0 ? r.flow(first, frPerimeter, c.first_layer_height.value, true).width() : -1.f);
        }
        b.list(print.extruders(), number);
        b.points(get_bed_shape(c));
        std::map<const PrintObject *, size_t> place;
        for (const PrintObject *o : print.objects()) place.emplace(o, place.size());
        b.list(runs, [&](const Run &r) {
            b.put(r.only != nullptr);
            if (r.only) b.size(place.at(r.only->print_object)), b.size(r.only - r.only->print_object->instances().data());
            b.size(r.first);
            const auto &tools = const_cast<ToolOrdering &>(r.tools).layer_tools();
            b.list(tools, [&](const LayerTools &t) {
                b.put(t.print_z), b.list(t.extruders, number), b.size(t.extruder_override), b.size(t.extruder_needed_for_color_changer);
                b.put(t.has_skirt), b.put(t.has_wipe_tower), b.put(t.wiping_extrusions().is_anything_overridden()), b.put(t.custom_gcode != nullptr);
                if (const CustomGCode::Item *i = t.custom_gcode) b.put(int32_t(i->type)), b.put(int32_t(i->extruder)), b.text(i->color), b.text(i->extra);
            });
        });
        e = fast_export_new(b.data(), b.s.size(), &host);
        for (const PrintObject *o : print.objects()) {
            b.s.clear();
            b.text(o->model_object()->name), b.settings(o->config());
            b.list(o->instances(), [&](const PrintInstance &i) { b.point(i.shift), b.size(label.empty() ? 0 : label.at(&i)); });
            b.size(o->slicing_parameters().raft_layers()), b.list(o->object_extruders(), number), b.put(o->has_brim());
            b.put(uint64_t(reinterpret_cast<uintptr_t>(g.m_seam_placer.objects.at(o).get())));
            fast_export_add(e, 0, b.data(), b.s.size());
            for (const Layer *l : o->layers()) pack(*l, nullptr);
            for (const SupportLayer *l : o->support_layers()) pack(*l, l);
        }
    }
    void pack(const Layer &l, const SupportLayer *support)
    {
        const PrintConfig &c      = print.config();
        const bool         around = c.avoid_crossing_perimeters, inside = c.only_retract_when_crossing_perimeters;
        const bool         ahead  = std::any_of(c.travel_lift_before_obstacle.values.begin(), c.travel_lift_before_obstacle.values.end(), [](auto v) { return v != 0; });
        const LayerTools  *tools  = nullptr;
        if (!runs.front().only)
            if (const LayerTools &t = runs.front().tools.tools_for_layer(l.print_z); t.wiping_extrusions().is_anything_overridden()) tools = &t;
        const size_t copies = l.object()->instances().size();
        Bytes        b;
        const auto   all = [&](const ExtrusionEntityCollection &some) {
            b.put(int32_t(some.no_sort ? 4 : 5)), b.size(0);
            b.list(some.entities, [&](const ExtrusionEntity *one) {
                b.part(*one, [&](const ExtrusionEntityCollection &eec) {
                    std::vector<int32_t> over;
                    for (size_t i = 0; tools && i < copies; ++i) over.push_back(tools->wiping_extrusions().get_extruder_override(&eec, i));
                    if (std::all_of(over.begin(), over.end(), [](int v) { return v == -1; })) over.clear();
                    b.list(over, [&b](int32_t v) { b.put(v); });
                });
            });
        };
        b.size(l.id()), b.put(l.print_z), b.put(l.height);
        const auto surfaces = [&b](const Surfaces &some, bool on, const auto &which) {
            ExPolygons out;
            for (const Surface &s : some) if (on && which(s)) out.push_back(s.expolygon);
            return out;
        };
        b.list(l.regions(), [&](const LayerRegion *r) {
            b.size(r->region().print_region_id()), all(r->perimeters()), all(r->fills());
            b.islands(surfaces(r->slices().surfaces, inside, [](const Surface &s) { return s.is_internal(); }));
        });
        const auto range = [&b](const LayerExtrusionRange &r) { b.size(r.region()), b.size(*r.begin()), b.size(*r.end()); };
        b.list(support ? std::vector<size_t>() : std::vector<size_t>(l.lslice_indices_sorted_by_print_order.begin(), l.lslice_indices_sorted_by_print_order.end()), [&](size_t i) {
            b.list(l.lslices_ex[i].islands, [&](const LayerIsland &i) { b.point(i.boundary.contour.first_point()), range(i.perimeters), b.list(i.fills, range); });
        });
        b.islands(around || ahead ? l.lslices : ExPolygons());
        ExPolygons tops;
        for (const LayerRegion *r : l.regions()) append(tops, surfaces(r->fill_surfaces().surfaces, around, [](const Surface &s) { return s.is_top(); }));
        b.islands(tops);
        b.list(c.avoid_crossing_curled_overhangs ? l.curled_lines : CurledLines(), [&b](const CurledLine &c) { b.point(c.a), b.point(c.b); });
        for (const FlowRole role : {frExternalPerimeter, frPerimeter}) {
            float  sum   = 0.f;
            size_t count = 0;
            for (const LayerRegion *r : l.regions())
                if (around && !r->slices().empty()) sum += float(role == frPerimeter ? r->flow(role).scaled_spacing() : r->flow(role).scaled_width()), ++count;
            b.put(sum), b.size(count);
        }
        b.put(support != nullptr);
        if (support) all(support->support_fills), b.list(support->support_islands, [&b](const ExPolygon &e) { b.islands({e}); });
        fast_export_add(e, 1, b.data(), b.s.size());
    }

    // Which nozzles print when
    void plan()
    {
        constexpr unsigned none = unsigned(-1);
        if (!print.config().complete_objects) {
            ToolOrdering t = print.tool_ordering();
            t.assign_custom_gcodes(print);
            if (t.all_extruders().empty()) throw Slic3r::SlicingError(_u8L("No extrusions were generated for objects."));
            const bool back = print.has_wipe_tower() && t.has_wipe_tower() && !print.config().single_extruder_multi_material_priming;
            unsigned   first = back ? t.all_extruders().back() : t.first_extruder();
            runs.push_back({nullptr, first == none ? 0 : first, std::move(t)});
            return;
        }
        const auto   all = sort_object_instances_by_model_order(print);
        ToolOrdering t;
        auto         it = all.begin();
        for (; it != all.end(); ++it)
            if (t = ToolOrdering(*(*it)->print_object, none); t.first_extruder() != none) break;
        if (it == all.end()) throw Slic3r::SlicingError(_u8L("No extrusions were generated for objects."));
        unsigned           first = t.first_extruder(), last = t.last_extruder();
        const PrintObject *before = (*it)->print_object;
        for (; it != all.end(); ++it) {
            const PrintObject *o = (*it)->print_object;
            if (o != before || t.first_extruder() != last) {
                t = ToolOrdering(*o, last);
                if (t.first_extruder() == none) continue;
                first = t.first_extruder(), last = t.last_extruder();
            }
            runs.push_back({*it, first, t});
            before = o;
        }
    }
};
// `old`: one that is done with the print, and knows its names and seams
FastExport *packed(GCodeGenerator &old, Print &print, const FastHost &host)
{
    Packed p{old, print};
    p.plan();
    p.pack(host);
    return p.e;
}

} // namespace Slic3r
