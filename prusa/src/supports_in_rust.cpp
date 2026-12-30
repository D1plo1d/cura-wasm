// Stands for SupportMaterial.cpp of PrusaSlicer, whose work is done in crates/prusa-fast/src/supports.rs
#include "plastic_in_rust.h"

#include <array>
#include <tuple>

#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/Support/SupportCommon.hpp"
#include "libslic3r/Support/SupportMaterial.hpp"
#include "libslic3r/Support/TreeSupport.hpp"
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

// Layers of supports in C++
struct To {
    SupportGeneratorLayerStorage &storage;
    SupportGeneratorLayersPtr     lists[5];

    static void take(void *ctx, int32_t list, const FastSupportLayer *l)
    {
        To                    &to  = *static_cast<To *>(ctx);
        SupportGeneratorLayer &out = to.storage.allocate_unguarded(SupporLayerType(l->kind));
        out.print_z = l->z, out.bottom_z = l->bottom, out.height = l->height, out.bridging = l->bridging;
        out.idx_object_layer_above = size_t(l->above), out.idx_object_layer_below = size_t(l->below);
        out.polygons = outlines(l->area);
        std::unique_ptr<Polygons> *more[] = {&out.contact_polygons, &out.overhang_polygons, &out.enforcer_polygons};
        for (int i = 0; i < 3; ++i)
            if (l->more[i]) *more[i] = std::make_unique<Polygons>(outlines(*l->more[i]));
        to.lists[list].push_back(&out);
    }
};
static int32_t pattern(InfillPattern p) { return p == ipSupportBase ? 1 : p == ipHoneycomb ? 2 : p == ipConcentric ? 3 : 0; }
static FastSupportLines how(const PrintObject &object, const SupportParameters &s, const SlicingParameters &p)
{
    const PrintObjectConfig &c     = object.config();
    const SupportMaterialStyle style = c.support_material_style.value;
    return {flat(s.first_layer_flow), flat(s.support_material_flow), flat(s.support_material_interface_flow), flat(s.support_material_bottom_interface_flow), flat(s.raft_interface_flow),
        s.gap_xy, s.interface_density, s.raft_interface_density, s.support_density, c.raft_first_layer_density.value, s.tree_branch_diameter_double_wall_area_scaled, p.first_print_layer_height, p.base_raft_layer_height, p.interface_raft_layer_height,
        p.raft_interface_top_z, p.raft_contact_top_z, c.raft_first_layer_expansion.value, c.brim_width.value, c.brim_separation.value, object.has_brim() ? int32_t(c.brim_type.value) : 0,
        s.base_angle, s.interface_angle, s.raft_angle_1st_layer, s.raft_angle_base, s.raft_angle_interface,
        int32_t(s.num_top_interface_layers), int32_t(s.num_bottom_interface_layers), int32_t(s.num_top_base_interface_layers), int32_t(s.num_bottom_base_interface_layers), int32_t(p.base_raft_layers), int32_t(p.interface_raft_layers),
        pattern(s.base_fill_pattern), pattern(s.raft_interface_fill_pattern), pattern(s.contact_fill_pattern), style == smsGrid ? 0 : style == smsSnug ? 1 : style == smsOrganic ? 2 : 3,
        c.support_material_interface_layers.value != 0, c.support_material_bottom_interface_layers.value != 0, s.can_merge_support_regions, s.with_sheath, s.prefer_clockwise_movements,
        c.support_material_pattern.value == smpRectilinearGrid, c.support_material_interface_contact_loops.value};
}
// Makes all lines, and gives them to the object.
static void print(PrintObject &object, const SupportParameters &s, const SlicingParameters &p, FastSupportParts *parts, bool dense)
{
    const FastSupportLines set = how(object, s, p);
    const Flat      below(object.layers().front()->lslices);
    const FastShape first  = below.shape();
    double          spacing = s.first_line_spacing->value.load();
    std::vector<FastSupportPrinted> made;
    const int32_t failed = fast_support_parts_print(parts, &set, &first, dense, &spacing, [](void *ctx, const FastSupportPrinted *l) { static_cast<std::vector<FastSupportPrinted> *>(ctx)->push_back(*l); }, &made);
    if (failed == 1) throw FlowErrorNegativeSpacing();
    if (failed == 2) throw FlowErrorNegativeFlow();
    if (spacing != 0.) s.first_line_spacing->first(spacing);
    int id = 0;
    for (const FastSupportPrinted &l : made) object.add_support_layer(id++, int(l.id), l.height, l.z);
    tbb::parallel_for(size_t(0), made.size(), [&](size_t k) {
        SupportLayer &to = *object.support_layers()[k];
        Plastic       from(made[k].held);
        while (from.part < from.all.count) to.support_fills.entities.push_back(from.next());
        to.support_islands = islands(from.all.fill);
        for (const ExPolygon &e : to.support_islands) to.support_islands_bboxes.emplace_back(get_extents(e).inflated(SCALED_EPSILON));
    });
}

#ifdef COMPARE
struct Printed {
    std::vector<std::vector<double>> lines;
    std::vector<ExPolygons>          islands;
    std::vector<std::array<double, 3>> at;
    double                           spacing;
};
static Printed all_of(const PrintObject &object, double spacing)
{
    Printed out;
    for (const SupportLayer *l : object.support_layers()) {
        out.lines.emplace_back();
        tell(l->support_fills, out.lines.back());
        out.islands.push_back(l->support_islands);
        out.at.push_back({double(l->interface_id()), l->height, l->print_z});
    }
    out.spacing = spacing;
    return out;
}
// What the original makes of it, which is then taken away again
static Printed original(PrintObject &object, const SupportParameters &s, const SlicingParameters &p, SupportGeneratorLayersPtr tops, SupportGeneratorLayersPtr bottoms, SupportGeneratorLayersPtr between, SupportGeneratorLayersPtr dense, SupportGeneratorLayersPtr dense_base,
    bool find, SupportGeneratorLayerStorage &storage)
{
    const double before = s.first_line_spacing->value.load();
    if (find) std::tie(dense, dense_base) = generate_interface_layers(object.config(), s, bottoms, tops, dense, dense_base, between, storage);
    const SupportGeneratorLayersPtr raft = generate_raft_base(object, s, p, tops, dense, dense_base, between, storage);
    generate_support_layers(object, raft, bottoms, tops, between, dense, dense_base);
    generate_support_toolpaths(object.support_layers(), object.config(), s, p, raft, bottoms, tops, between, dense, dense_base);
    Printed out = all_of(object, s.first_line_spacing->value.load());
    object.clear_support_layers();
    s.first_line_spacing->value = before;
    return out;
}
static void compare(const Printed &was, const PrintObject &object, const SupportParameters &s)
{
    const Printed now = all_of(object, s.first_line_spacing->value.load());
    if (std::getenv("TELL"))
        for (size_t k = 0; k < std::max(was.at.size(), now.at.size()); ++k) {
            if (k >= was.at.size() || k >= now.at.size()) { std::fprintf(stderr, "supports: %zu layers, now %zu\n", was.at.size(), now.at.size()); break; }
            if (was.at[k] != now.at[k] || was.islands[k] != now.islands[k] || was.lines[k] != now.lines[k]) {
                size_t i = 0;
                while (i < was.lines[k].size() && i < now.lines[k].size() && was.lines[k][i] == now.lines[k][i]) ++i;
                std::fprintf(stderr, "supports, layer %zu of %zu: id %g %g, height %g %g, z %.17g %.17g, islands %d, lines %zu %zu, first other at %zu:", k, was.at.size(), was.at[k][0], now.at[k][0], was.at[k][1], now.at[k][1], was.at[k][2], now.at[k][2],
                    int(was.islands[k] == now.islands[k]), was.lines[k].size(), now.lines[k].size(), i);
                const size_t more = std::getenv("MORE") ? std::atoi(std::getenv("MORE")) : 8;
                for (size_t j = i < 8 ? 0 : i - 8; j < i + more; ++j) std::fprintf(stderr, " %.10g/%.10g", j < was.lines[k].size() ? was.lines[k][j] : NAN, j < now.lines[k].size() ? now.lines[k][j] : NAN);
                std::fprintf(stderr, "\n");
            }
        }
    check("supports, layers", was.at, now.at);
    check("supports, islands", was.islands, now.islands);
    check("supports, lines", was.lines, now.lines);
    check("supports, first spacing", was.spacing, now.spacing);
}
#endif


// What Rust has to know about an object. `thick`: whether bridges are
using Known = std::unique_ptr<FastSupported, void (*)(FastSupported *)>;
static Known known(PrintObject &object, bool thick)
{
    const PrintObjectConfig &c     = object.config();
    const PrintConfig       &print = object.print()->config();
    // What the user painted or put there to have supports, or to have none
    std::vector<Polygons> enforced = object.slice_support_enforcers(), blocked = object.slice_support_blockers();
    object.project_and_append_custom_facets(false, TriangleStateType::ENFORCER, enforced);
    object.project_and_append_custom_facets(false, TriangleStateType::BLOCKER, blocked);

    Known all(fast_supports_new(), fast_supports_free);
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
                region.thick     = r->region().bridging_height_avg(print);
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
                region.nozzle       = 0.5f * float(scale_(print.nozzle_diameter.get_at(r->region().config().perimeter_extruder - 1)));
                region.bridge_width = float(0.5 * std::max(bridge.scaled_width(), bridge.scaled_spacing())) + scaled<float>(0.001);
            }
            region.slices = own.shape(), region.tops = tops.shape(), region.bridges = bottoms.shape(), region.walls = walls.shape(), region.all_walls = lines.shape(), region.loose = loose.shape();
            region.directed = directed.data(), region.directed_count = directed.size(), region.wall_width = width.data();
            fast_supports_region(all.get(), &region);
        }
    }
    return all;
}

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
    const Known all = known(object, c.thick_bridges.value && !p.soluble_interface);
    std::unique_ptr<FastSupportParts, void (*)(FastSupportParts *)> parts(fast_supports_make(all.get(), &set), fast_support_parts_free);
#ifdef COMPARE
    SupportGeneratorLayerStorage storage;
    To                           to{storage, {}};
    fast_support_parts_each(parts.get(), To::take, &to);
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
    if (fast_support_parts_count(parts.get(), 0) == 0) return;
#ifdef COMPARE
    const Printed was = original(object, s, p, to.lists[0], to.lists[1], to.lists[2], to.lists[3], to.lists[4], true, storage);
#endif
    print(object, s, p, parts.release(), true);
#ifdef COMPARE
    compare(was, object, s);
#endif
}

#ifdef COMPARE
// The layers that the old one finds before it makes lines of them
static thread_local std::vector<std::vector<SupportGeneratorLayer>> *seen = nullptr;
static void see(std::initializer_list<const SupportGeneratorLayersPtr *> lists)
{
    if (seen == nullptr || !seen->empty()) return;
    for (const SupportGeneratorLayersPtr *list : lists) {
        seen->emplace_back();
        for (const SupportGeneratorLayer *l : *list) {
            SupportGeneratorLayer &to = seen->back().emplace_back();
            to.layer_type = l->layer_type, to.print_z = l->print_z, to.bottom_z = l->bottom_z, to.height = l->height, to.polygons = l->polygons;
        }
    }
}
namespace FFFSupport {
std::pair<SupportGeneratorLayersPtr, SupportGeneratorLayersPtr> seen_interface_layers(const PrintObjectConfig &c, const SupportParameters &s, const SupportGeneratorLayersPtr &bottoms, const SupportGeneratorLayersPtr &tops, SupportGeneratorLayersPtr &dense,
    SupportGeneratorLayersPtr &dense_base, SupportGeneratorLayersPtr &between, SupportGeneratorLayerStorage &storage)
{
    see({&tops, &bottoms, &between, &dense, &dense_base});
    return generate_interface_layers(c, s, bottoms, tops, dense, dense_base, between, storage);
}
SupportGeneratorLayersPtr seen_raft_base(const PrintObject &object, const SupportParameters &s, const SlicingParameters &p, const SupportGeneratorLayersPtr &tops, const SupportGeneratorLayersPtr &dense, const SupportGeneratorLayersPtr &dense_base,
    const SupportGeneratorLayersPtr &between, SupportGeneratorLayerStorage &storage)
{
    const SupportGeneratorLayersPtr none;
    see({&tops, &none, &between, &dense, &dense_base});
    return generate_raft_base(object, s, p, tops, dense, dense_base, between, storage);
}
}
void old_fff_tree_support_generate(PrintObject &object, std::function<void()> stop);
#endif

// Stands for TreeSupport.cpp, OrganicSupport.cpp and TreeModelVolumes.cpp: see crates/prusa-fast/src/trees.rs.
void fff_tree_support_generate(PrintObject &object, std::function<void()> stop)
{
    const PrintConfig       &print = object.print()->config();
    const PrintObjectConfig &c     = object.config();
    const SlicingParameters &p     = object.slicing_parameters();
    SupportParameters        s(object);
    s.with_sheath = true;
#ifdef COMPARE
    std::vector<std::vector<SupportGeneratorLayer>> lists;
    seen                = &lists;
    const double before = s.first_line_spacing->value.load();
    old_fff_tree_support_generate(object, stop);
    seen              = nullptr;
    const Printed was = all_of(object, s.first_line_spacing->value.load());
    object.clear_support_layers();
    s.first_line_spacing->value = before;
#endif
    double wall = 0.;
    for (size_t k = 0; k < object.num_printing_regions(); ++k) wall = std::max(wall, double(object.printing_region(k).flow(object, frExternalPerimeter, c.layer_height).width()));
    // Once an object has no gap below overhangs, the original takes it that those after it have none either.
    bool touches = false;
    for (const PrintObject *o : object.print()->objects()) {
        const SupportMaterialStyle style = o->config().support_material_style.value;
        touches |= o->has_support() && (style == smsTree || style == smsOrganic) && o->config().support_material_contact_distance < EPSILON;
        if (o == &object) break;
    }
    const FastTrees set{c.layer_height.value, print.gcode_resolution.value, c.min_feature_size.value, wall, c.support_material_xy_spacing.get_abs_value(wall), p.gap_support_object, p.gap_object_support, c.support_material_interface_spacing.value,
        c.support_tree_branch_distance.value, c.support_tree_angle.value, c.support_tree_angle_slow.value, c.support_tree_branch_diameter.value, c.support_tree_branch_diameter_angle.value, c.support_tree_tip_diameter.value, c.support_tree_top_rate.value,
        p.object_print_z_min, p.first_object_layer_height, p.layer_height, p.max_suport_layer_height, p.first_print_layer_height, p.base_raft_layer_height, p.interface_raft_layer_height, p.raft_contact_top_z, c.raft_expansion.value,
        support_material_flow(&object, c.layer_height).scaled_width(), support_material_interface_flow(&object, c.layer_height).scaled_width(), c.support_material_threshold.value, c.support_material_enforce_layers.value,
        c.support_material.value && c.support_material_auto.value, c.dont_support_bridges.value, c.support_material_interface_layers.value, c.support_material_bottom_interface_layers.value, c.support_material_buildplate_only.value, touches, s.soluble_interface,
        int32_t(p.base_raft_layers), int32_t(p.interface_raft_layers), pattern(s.interface_fill_pattern), c.support_material_style.value == smsOrganic};
    const Known             all   = known(object, false);
    const FastSupportLines  lines = how(object, s, p);
    std::vector<Flat>       off;
    std::vector<FastShape>  blocked;
    for (const Polygons &b : object.slice_support_blockers()) off.emplace_back(b);
    for (const Flat &b : off) blocked.push_back(b.shape());
    stop();
    double  spacing = s.first_line_spacing->value.load();
    int32_t dense   = 0;
    std::unique_ptr<FastSupportParts, void (*)(FastSupportParts *)> parts(fast_supports_grow(all.get(), &set, &lines, blocked.data(), blocked.size(), &spacing, &dense), fast_support_parts_free);
    if (spacing != 0.) s.first_line_spacing->first(spacing);
    stop();
#ifdef COMPARE
    SupportGeneratorLayerStorage storage;
    To                           to{storage, {}};
    if (parts) fast_support_parts_each(parts.get(), To::take, &to);
    const char *names[] = {"trees, tops", "trees, bottoms", "trees, between", "trees, dense", "trees, dense of the base"};
    for (size_t i = 0; i < lists.size(); ++i) {
        const auto of = [](const SupportGeneratorLayer &l) { return std::make_tuple(int(l.layer_type), l.print_z, l.bottom_z, l.height, l.polygons); };
        if (std::getenv("TELL"))
            for (size_t k = 0; k < std::max(lists[i].size(), to.lists[i].size()); ++k) {
                if (k >= lists[i].size() || k >= to.lists[i].size()) { std::fprintf(stderr, "%s: %zu layers, now %zu\n", names[i], lists[i].size(), to.lists[i].size()); break; }
                const SupportGeneratorLayer &a = lists[i][k], &b = *to.lists[i][k];
                if (of(a) != of(b)) std::fprintf(stderr, "%s, layer %zu of %zu: kind %d %d, z %.10g %.10g, areas %d: %zu %zu, %.12g %.12g\n", names[i], k, lists[i].size(), int(a.layer_type), int(b.layer_type), a.print_z, b.print_z, int(a.polygons == b.polygons), a.polygons.size(), b.polygons.size(), area(a.polygons), area(b.polygons));
            }
        check(names[i], lists[i].size(), to.lists[i].size());
        for (size_t k = 0; k < lists[i].size(); ++k) check(names[i], of(lists[i][k]), of(*to.lists[i][k]));
    }
#endif
    if (parts) Slic3r::print(object, s, p, parts.release(), dense != 0);
#ifdef COMPARE
    compare(was, object, s);
#endif
}

} // namespace Slic3r
