// Stands for SupportMaterial.cpp of PrusaSlicer, whose work is done in crates/prusa-fast/src/supports.rs
#include "in_rust.h"

#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/Support/SupportCommon.hpp"
#include "libslic3r/Support/SupportMaterial.hpp"
#ifdef COMPARE
// The old one, under another name and with nothing hidden
#define private public
#define PrintObjectSupportMaterial OldPrintObjectSupportMaterial
#define collect_region_slices_by_type old_collect_region_slices_by_type
#define collect_slices_outer old_collect_slices_outer
#undef slic3r_SupportMaterial_hpp_
#include "libslic3r/Support/SupportMaterial.cpp"
#undef PrintObjectSupportMaterial
#undef private
#endif

namespace Slic3r {
using namespace FFFSupport;

// Loops of walls, also those that are put together
template<class F> static void each_loop(const ExtrusionEntityCollection &all, const F &f)
{
    for (const ExtrusionEntity *e : all.entities)
        if (e->is_collection()) {
            for (const ExtrusionEntity *o : static_cast<const ExtrusionEntityCollection *>(e)->entities)
                if (o->is_loop()) f(*static_cast<const ExtrusionLoop *>(o));
        } else if (e->is_loop())
            f(*static_cast<const ExtrusionLoop *>(e));
}
static bool bridges(const Layer &layer)
{
    for (const LayerRegion *r : layer.regions()) {
        bool some = false;
        each_loop(r->perimeters(), [&](const ExtrusionLoop &l) {
            // Only the first path over air counts.
            for (const ExtrusionPath &p : l.paths)
                if (p.role() == ExtrusionRole::OverhangPerimeter && !p.polyline.empty()) {
                    some |= int(p.size()) >= (p.is_closed() ? 3 : 2);
                    break;
                }
        });
        if (some) return true;
        if (r->fill_surfaces().has(stBottomBridge))
            for (const ExtrusionEntity *e : r->fills().entities)
                for (const ExtrusionEntity *o : static_cast<const ExtrusionEntityCollection *>(e)->entities)
                    if (o->role() == ExtrusionRole::BridgeInfill) return true;
    }
    return false;
}

static Polygons outlines(const FastSpans &l) { return Rows::list<Polygon>(l.points, l.ends, l.count); }

PrintObjectSupportMaterial::PrintObjectSupportMaterial(const PrintObject *object, const SlicingParameters &how)
    : m_print_config(&object->print()->config()), m_object_config(&object->config()), m_slicing_params(how), m_support_params(*object)
{}

void PrintObjectSupportMaterial::generate(PrintObject &object)
{
    const PrintObjectConfig  &c = *m_object_config;
    const SlicingParameters  &p = m_slicing_params;
    const SupportParameters  &s = m_support_params;
    const FastSupportSettings set{c.support_material_spacing.value + s.support_material_flow.spacing(), Geometry::deg2rad(c.support_material_angle.value), c.support_material_closing_radius.value, c.raft_expansion.value,
        p.layer_height, p.max_suport_layer_height, s.support_layer_height_min, p.first_print_layer_height, p.contact_raft_layer_height, p.raft_interface_top_z, p.raft_contact_top_z, p.object_print_z_min, p.gap_support_object, p.gap_object_support,
        s.gap_xy, s.support_material_bottom_interface_flow.height(), s.support_material_flow.width(), s.support_material_flow.spacing(), c.support_material_threshold.value, c.support_material_enforce_layers.value, int32_t(p.raft_layers()),
        c.support_material_style.value == smsGrid, this->has_support(), c.support_material.value && c.support_material_auto.value, this->build_plate_only(), p.soluble_interface, c.thick_bridges.value, c.dont_support_bridges.value, this->synchronize_layers()};
    // What the user painted or put there to have supports, or to have none
    std::vector<Polygons> enforced = object.slice_support_enforcers(), blocked = object.slice_support_blockers();
    object.project_and_append_custom_facets(false, TriangleStateType::ENFORCER, enforced);
    object.project_and_append_custom_facets(false, TriangleStateType::BLOCKER, blocked);

    const std::unique_ptr<FastSupported, void (*)(FastSupported *)> all(fast_supports_new(), fast_supports_free);
    const bool thick = c.thick_bridges.value && !p.soluble_interface;
    for (size_t k = 0; k < object.layers().size(); ++k) {
        const Layer    &l = *object.layers()[k];
        const Flat      slices(l.lslices), on(k < enforced.size() ? enforced[k] : Polygons()), off(k < blocked.size() ? blocked[k] : Polygons());
        const FastShape a = slices.shape(), b = on.shape(), o = off.shape();
        fast_supports_level(all.get(), l.print_z, l.height, thick && bridges(l), &a, &b, &o);
        for (const LayerRegion *r : l.regions()) {
            Flat                 own, tops, bottoms, walls, lines, loose;
            std::vector<uint8_t> directed;
            std::vector<float>   width;
            for (const Surface &f : r->slices()) {
                own.add(f.expolygon);
                if (f.surface_type == stTop) tops.add(f.expolygon);
            }
            for (const Surface &f : r->fill_surfaces())
                if (f.surface_type == stBottomBridge) bottoms.add(f.expolygon), directed.push_back(f.bridge_angle >= 0.);
            FastSupportRegion region{};
            region.width = r->flow(frExternalPerimeter).scaled_width();
            if (thick) {
                region.thick     = r->region().bridging_height_avg(*m_print_config);
                region.overhangs = r->region().config().overhangs.value;
                each_loop(r->perimeters(), [&](const ExtrusionLoop &l) {
                    for (const ExtrusionPath &p : l.paths)
                        if (p.role() == ExtrusionRole::OverhangPerimeter && p.polyline.size() >= 2) walls.add(p.polyline.points, false), width.push_back(p.width());
                });
            }
            if (c.dont_support_bridges) {
                const Flow bridge   = r->bridging_flow(frPerimeter);
                lines               = Flat(r->perimeters().as_polylines());
                loose               = Flat(r->unsupported_bridge_edges());
                region.nozzle       = 0.5f * float(scale_(m_print_config->nozzle_diameter.get_at(r->region().config().perimeter_extruder - 1)));
                region.bridge_width = float(0.5 * std::max(bridge.scaled_width(), bridge.scaled_spacing())) + scaled<float>(0.001);
            }
            region.slices = own.shape(), region.tops = tops.shape(), region.bridges = bottoms.shape(), region.walls = walls.shape(), region.all_walls = lines.shape(), region.loose = loose.shape();
            region.directed = directed.data(), region.directed_count = directed.size(), region.wall_width = width.data();
            fast_supports_region(all.get(), &region);
        }
    }

    // The rest of it is C++ still.
    SupportGeneratorLayerStorage storage;
    struct To { SupportGeneratorLayerStorage &storage; SupportGeneratorLayersPtr lists[3]; } to{storage, {}};
    fast_supports_make(all.get(), &set, [](void *ctx, int32_t list, const FastSupportLayer *l) {
        To                    &to  = *static_cast<To *>(ctx);
        SupportGeneratorLayer &out = to.storage.allocate_unguarded(SupporLayerType(l->kind));
        out.print_z = l->z, out.bottom_z = l->bottom, out.height = l->height, out.bridging = l->bridging;
        out.idx_object_layer_above = size_t(l->above), out.idx_object_layer_below = size_t(l->below);
        out.polygons = outlines(l->area);
        std::unique_ptr<Polygons> *more[] = {&out.contact_polygons, &out.overhang_polygons, &out.enforcer_polygons};
        for (int i = 0; i < 3; ++i)
            if (l->more[i]) *more[i] = std::make_unique<Polygons>(outlines(*l->more[i]));
        to.lists[list].push_back(&out);
    }, &to);
    auto &[tops, bottoms, between] = to.lists;
#ifdef COMPARE
    {
        OldPrintObjectSupportMaterial old(&object, p);
        SupportGeneratorLayerStorage  its;
        std::vector<Polygons>         covered = old.buildplate_covered(object), areas;
        SupportGeneratorLayersPtr     was[3];
        was[0] = old.top_contact_layers(object, covered, its);
        if (!was[0].empty()) {
            was[1] = old.bottom_contact_layers_and_layer_support_areas(object, was[0], covered, its, areas);
            was[2] = old.raft_and_intermediate_support_layers(object, was[1], was[0], its);
            old.trim_support_layers_by_object(object, was[0], p.gap_support_object, p.gap_object_support, s.gap_xy);
            old.generate_base_layers(object, was[1], was[0], was[2], areas);
            old.trim_top_contacts_by_bottom_contacts(object, was[1], was[0]);
        }
        const char *names[] = {"supports, tops", "supports, bottoms", "supports, between"};
        for (int i = 0; i < 3; ++i) {
            check(names[i], was[i].size(), to.lists[i].size());
            for (size_t k = 0; k < was[i].size(); ++k) {
                const auto of = [](const SupportGeneratorLayer &l) {
                    const auto some = [](const std::unique_ptr<Polygons> &p) { return p ? *p : Polygons(); };
                    return std::make_tuple(int(l.layer_type), l.print_z, l.bottom_z, l.height, l.bridging, l.idx_object_layer_above, l.idx_object_layer_below, l.polygons, some(l.overhang_polygons));
                };
                const auto a = of(*was[i][k]), b = of(*to.lists[i][k]);
                if (a != b && std::getenv("TELL"))
                    std::fprintf(stderr, "%s %zu of %zu: kind %d %d, z %.17g %.17g, bottom %g %g, height %g %g, areas %d, overhangs %d\n", names[i], k, was[i].size(), std::get<0>(a), std::get<0>(b), std::get<1>(a), std::get<1>(b), std::get<2>(a), std::get<2>(b),
                        std::get<3>(a), std::get<3>(b), int(std::get<7>(a) == std::get<7>(b)), int(std::get<8>(a) == std::get<8>(b)));
                check(names[i], a, b);
            }
        }
    }
#endif
    if (tops.empty()) return;

    SupportGeneratorLayersPtr none;
    auto [interfaces, base_interfaces] = generate_interface_layers(c, s, bottoms, tops, none, none, between, storage);
    const SupportGeneratorLayersPtr raft = generate_raft_base(object, s, p, tops, interfaces, base_interfaces, between, storage);
    generate_support_layers(object, raft, bottoms, tops, between, interfaces, base_interfaces);
    generate_support_toolpaths(object.support_layers(), c, s, p, raft, bottoms, tops, between, interfaces, base_interfaces);
}

} // namespace Slic3r
