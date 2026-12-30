// The walls of a region of a layer, which are in Rust now: see crates/prusa-fast/src/perimeters.rs.
#include <array>
#include <cstring>
#include <optional>

#include "in_rust.h"
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/Geometry.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/LayerRegion.hpp"
#include "libslic3r/PerimeterGenerator.hpp"
#include "libslic3r/Print.hpp"
#include "walls_in_rust.h"

namespace Slic3r {

// Makes objects of what Rust gives.
struct Plastic {
    FastPlasticHeld *held;
    FastPlastic      all;
    size_t           part{0}, path{0}, point{0};
    explicit Plastic(FastPlasticHeld *held) : held(held), all(fast_plastic_at(held)) {}
    Plastic(const Plastic &) = delete;
    ~Plastic() { fast_plastic_free(held); }

    void check() const
    {
        if (all.failed == 1) throw FlowErrorNegativeSpacing();
        if (all.failed == 2) throw FlowErrorNegativeFlow();
    }
    template<class Path = ExtrusionPath> Path next_path()
    {
        const FastStroke   &h = all.how[path];
        ExtrusionAttributes a(ExtrusionRole(ExtrusionRoleModifiers(ExtrusionRoleModifier(0))), ExtrusionFlow(h.volume, h.width, h.height));
        static_assert(sizeof(a.role) == sizeof(h.role));
        std::memcpy(&a.role, &h.role, sizeof(h.role));
        a.maybe_self_crossing = h.crossing != 0;
        if (h.wall >= 0) a.perimeter_index = uint16_t(h.wall);
        const Point *p = reinterpret_cast<const Point *>(all.points);
        Polyline     l;
        l.points.assign(p + point, p + all.ends[path]);
        point = all.ends[path++];
        return Path(std::move(l), a);
    }
    ExtrusionPaths paths(int count)
    {
        ExtrusionPaths out;
        out.reserve(count);
        while (count-- > 0) out.emplace_back(next_path());
        return out;
    }
    ExtrusionEntity *next()
    {
        const auto &[kind, count] = all.parts[part++];
        switch (kind) {
        case 0:  return count ? new ExtrusionPath(next_path()) : new ExtrusionPathOriented(next_path<ExtrusionPathOriented>());
        case 1:  { auto *row = new ExtrusionMultiPath(); row->paths = paths(count); return row; }
        case 2:  return new ExtrusionLoop(paths(count), elrDefault);
        case 3:  return new ExtrusionLoop(paths(count), elrContourInternalPerimeter);
        default:
            auto *some    = new ExtrusionEntityCollection();
            some->no_sort = kind == 4;
            some->entities.reserve(count);
            for (int i = 0; i < count; ++i) some->entities.emplace_back(next());
            return some;
        }
    }
};
static FastFlow flat(const Flow &f) { return {f.width(), f.height(), f.spacing(), f.nozzle_diameter(), f.bridge()}; }

#ifdef COMPARE
// All there is to know about lines of plastic
static void tell(const ExtrusionEntity &e, std::vector<double> &out)
{
    const auto path = [&out](const ExtrusionPath &p) {
        const ExtrusionAttributes &a = p.attributes();
        uint16_t                   role;
        std::memcpy(&role, &a.role, sizeof(role));
        append(out, {double(p.size()), a.mm3_per_mm, a.width, a.height, double(role), double(a.maybe_self_crossing), a.perimeter_index ? *a.perimeter_index : -1.});
        for (const Point &q : p.polyline.points) append(out, {double(q.x()), double(q.y())});
    };
    if (const auto *c = dynamic_cast<const ExtrusionEntityCollection *>(&e)) {
        append(out, {4. + !c->no_sort, double(c->entities.size())});
        for (const ExtrusionEntity *one : c->entities) tell(*one, out);
    } else if (const auto *l = dynamic_cast<const ExtrusionLoop *>(&e)) {
        append(out, {2. + (l->loop_role() == elrContourInternalPerimeter), double(l->paths.size())});
        for (const ExtrusionPath &p : l->paths) path(p);
    } else if (const auto *m = dynamic_cast<const ExtrusionMultiPath *>(&e)) {
        append(out, {1., double(m->paths.size())});
        for (const ExtrusionPath &p : m->paths) path(p);
    } else {
        append(out, {0., double(e.can_reverse())});
        path(static_cast<const ExtrusionPath &>(e));
    }
}
#endif

#ifdef COMPARE
// What the original makes
static void original(const PerimeterGenerator::Parameters &params, const Surfaces &surfaces, const ExPolygons *lower, const ExPolygons *upper, Walls &out)
{
    Polygons   held;
    const bool arachne = params.object_config.perimeter_generator.value == PerimeterGeneratorType::Arachne && !params.spiral_vase;
    for (const Surface &surface : surfaces) {
        (arachne ? PerimeterGenerator::process_arachne : PerimeterGenerator::process_classic)(params, surface, lower, upper, held, out.walls, out.gaps, out.fill);
        out.ends.push_back({uint32_t(out.walls.size()), uint32_t(out.gaps.size()), uint32_t(out.fill.size())});
    }
}
#endif
FastVariable variable(const PrintObjectConfig &c, const PrintConfig &print)
{
    const float narrow  = float(*std::min_element(print.nozzle_diameter.values.begin(), print.nozzle_diameter.values.end()));
    const auto  measure = [narrow](const ConfigOptionFloatOrPercent &o) { return o.percent ? scaled<coord_t>(o.value * 0.01 * narrow) : scaled<coord_t>(o.value); };
    return {measure(c.wall_transition_length), c.wall_distribution_count.value, measure(c.min_feature_size), measure(c.min_bead_width), measure(c.wall_transition_filter_deviation),
            float(Geometry::deg2rad(c.wall_transition_angle.value))};
}
void make_walls(const PerimeterGenerator::Parameters &params, const Surfaces &surfaces, const ExPolygons *lower, const ExPolygons *upper, Walls &out)
{
    const PrintConfig       &print  = params.print_config;
    const PrintObjectConfig &object = params.object_config;
    const PrintRegionConfig &region = params.config;
    const bool  held    = (object.support_material || object.support_material_enforce_layers > 0) && object.support_material_contact_distance.value == 0;
    const bool  in_air  = region.overhangs && params.layer_id > object.raft_layers;

    const auto skin = [](const PrintRegionConfig &c) { return FastFuzzy{int32_t(c.fuzzy_skin.value), scaled<double>(c.fuzzy_skin_thickness.value), scaled<double>(c.fuzzy_skin_point_dist.value)}; };
    FastPerimeters how{};
    how.outer           = flat(params.ext_perimeter_flow);
    how.inner           = flat(params.perimeter_flow);
    how.bridge          = flat(params.overhang_flow);
    how.solid           = flat(params.solid_infill_flow);
    how.height          = params.layer_height;
    how.resolution      = params.scaled_resolution;
    how.nozzle          = print.nozzle_diameter.get_at(region.perimeter_extruder - 1);
    how.overlap         = region.infill_overlap.value;
    how.overlap_percent = region.infill_overlap.percent;
    how.layer           = params.layer_id;
    how.infill_width    = region.infill_extrusion_width.get_abs_value(params.solid_infill_flow.nozzle_diameter());
    how.fuzzy           = skin(region);
    how.walls           = region.perimeters;
    how.one_on_top      = int32_t(region.top_one_perimeter_type.value);
    how.one_on_first    = region.only_one_perimeter_first_layer;
    how.arachne         = object.perimeter_generator.value == PerimeterGeneratorType::Arachne;
    how.spiral          = params.spiral_vase;
    how.overhangs       = region.overhangs;
    how.detect          = in_air && !held;
    how.extra           = in_air && region.extra_perimeters_on_overhangs && region.perimeters > 0;
    how.gaps            = region.gap_fill_enabled.value && region.gap_fill_speed.value > 0;
    how.thin            = region.thin_walls;
    how.outer_first     = region.external_perimeters_first;
    how.brim            = object.brim_width.value > 0;
    how.hollow          = region.fill_density.value == 0;
    how.variable        = variable(object, print);

    const Flat           all(surfaces);
    std::vector<int32_t> more;
    for (const Surface &s : surfaces) more.push_back(s.extra_perimeters);
    std::optional<Flat> under, over;
    if (lower) under.emplace(*lower);
    if (upper) over.emplace(*upper);
    const FastShape shape = all.shape(), below = under ? under->shape() : FastShape{}, above = over ? over->shape() : FastShape{};

    std::vector<Flat>      parts;
    std::vector<FastShape> shapes;
    std::vector<FastFuzzy> skins;
    for (const PerimeterRegion &r : params.perimeter_regions) { parts.emplace_back(r.expolygons); skins.push_back(skin(r.region->config())); }
    for (const Flat &f : parts) shapes.push_back(f.shape());

    Plastic made(fast_perimeters(&shape, more.data(), lower ? &below : nullptr, upper ? &above : nullptr, shapes.data(), skins.data(), shapes.size(), &how));
#ifdef COMPARE
    if (std::getenv("TELL")) {
        const auto has = [&](int bit) { return std::any_of(made.all.how, made.all.how + made.all.paths, [bit](const FastStroke &h) { return h.role & bit; }); };
        std::fprintf(stderr, "KIND %s%s%s%s%s%s\n", how.arachne && !how.spiral ? "arachne" : "classic", has(512) ? " air" : "", has(4) ? " gaps" : "", how.extra && has(512) ? " extra" : "", how.fuzzy.kind ? " fuzzy" : "", params.perimeter_regions.empty() ? "" : " parts");
    }
#endif
    made.check();
    out.ends.assign(surfaces.size(), {});
    for (size_t i = 0; i < surfaces.size(); ++i) std::copy_n(made.all.counts[i], 3, out.ends[i].begin());
    const auto [walls, gaps, areas] = surfaces.empty() ? std::array<uint32_t, 3>{} : out.ends.back();
    for (uint32_t i = 0; i < walls; ++i) out.walls.entities.emplace_back(made.next());
    for (uint32_t i = 0; i < gaps; ++i) out.gaps.entities.emplace_back(made.next());
    append(out.fill, islands(made.all.fill));
#ifdef COMPARE
    Walls old;
    original(params, surfaces, lower, upper, old);
    std::vector<double> before[2], now[2];
    tell(old.walls, before[0]);
    tell(old.gaps, before[1]);
    tell(out.walls, now[0]);
    tell(out.gaps, now[1]);
    check("walls", before[0], now[0]);
    check("gaps between walls", before[1], now[1]);
    check("what walls leave to infill", old.fill, out.fill);
    check("how many walls", old.ends, out.ends);
#endif
}

void LayerRegion::make_perimeters(const SurfaceCollection &slices, const PerimeterRegions &perimeter_regions, std::vector<std::pair<ExtrusionRange, ExtrusionRange>> &ranges,
    ExPolygons &fill, std::vector<ExPolygonRange> &fill_ranges)
{
    const Layer             &layer  = *this->layer();
    const PrintConfig       &print  = layer.object()->print()->config();
    const PrintRegionConfig &region = this->region().config();
    // Which layers are part of a spiral: see PrintObject::_slice().
    const bool spiral = print.spiral_vase && layer.id() >= size_t(region.bottom_solid_layers.value) && layer.print_z >= region.bottom_solid_min_thickness - EPSILON;
    const PerimeterGenerator::Parameters params(layer.height, int(layer.id()), this->flow(frPerimeter), this->flow(frExternalPerimeter), this->bridging_flow(frPerimeter), this->flow(frSolidInfill),
        region, layer.object()->config(), print, perimeter_regions, spiral);
    Walls made;
    make_walls(params, slices.surfaces, layer.lower_layer ? &layer.lower_layer->lslices : nullptr, layer.upper_layer ? &layer.upper_layer->lslices : nullptr, made);
    m_perimeters = std::move(made.walls);
    m_thin_fills = std::move(made.gaps);
    // What there is after each surface
    const uint32_t before = uint32_t(fill.size());
    uint32_t       walls = 0, gaps = 0, areas = before;
    for (const auto &to : made.ends) {
        ranges.emplace_back(ExtrusionRange{walls, to[0]}, ExtrusionRange{gaps, to[1]});
        fill_ranges.emplace_back(ExtrusionRange{areas, before + to[2]});
        std::tie(walls, gaps, areas) = std::make_tuple(to[0], to[1], before + to[2]);
    }
    append(fill, std::move(made.fill));
}

// ---- What else there was in PerimeterGenerator.cpp

namespace PerimeterGenerator {
#ifdef COMPARE
ExtrusionMultiPath old_thick_polyline_to_multi_path(const ThickPolyline &line, ExtrusionRole role, const Flow &flow, float step, float merge, const std::optional<uint32_t> &wall);
#endif
ExtrusionMultiPath thick_polyline_to_multi_path(const ThickPolyline &line, ExtrusionRole role, const Flow &flow, float step, float merge, const std::optional<uint32_t> &wall)
{
    ExtrusionMultiPath out;
    if (line.points.size() < 2) return out;
    const uint32_t  end = uint32_t(line.points.size());
    const FastThick one{reinterpret_cast<const FastPoint *>(line.points.data()), &end, line.width.data(), nullptr, 1};
    const FastFlow  how = flat(flow);
    uint16_t        what;
    std::memcpy(&what, &role, sizeof(what));
    Plastic made(fast_pieces(&one, what, &how, step, merge, wall ? int32_t(*wall) : -1));
    made.check();
    out.paths = made.paths(int(made.all.paths));
#ifdef COMPARE
    std::vector<double> before, now;
    tell(old_thick_polyline_to_multi_path(line, role, flow, step, merge, wall), before);
    tell(out, now);
    check("thick_polyline_to_multi_path", before, now);
#endif
    return out;
}
} // namespace PerimeterGenerator

#ifndef COMPARE
PerimeterRegion::PerimeterRegion(const LayerRegion &r) : region(&r.region()), expolygons(to_expolygons(r.slices().surfaces)), bbox(get_extents(expolygons)) {}

bool PerimeterRegion::has_compatible_perimeter_regions(const PrintRegionConfig &a, const PrintRegionConfig &b)
{
    return a.fuzzy_skin == b.fuzzy_skin && a.fuzzy_skin_thickness == b.fuzzy_skin_thickness && a.fuzzy_skin_point_dist == b.fuzzy_skin_point_dist;
}
// Makes one of those that follow each other and look the same.
void PerimeterRegion::merge_compatible_perimeter_regions(PerimeterRegions &all)
{
    PerimeterRegions out;
    for (size_t i = 0, j; i < all.size(); i = j) {
        PerimeterRegion one = std::move(all[i]);
        for (j = i + 1; j < all.size() && has_compatible_perimeter_regions(all[j].region->config(), one.region->config()); ++j) {
            append(one.expolygons, std::move(all[j].expolygons));
            one.bbox.merge(all[j].bbox);
        }
        if (j > i + 1) one.expolygons = union_ex(one.expolygons);
        out.push_back(std::move(one));
    }
    all = std::move(out);
}
#endif

} // namespace Slic3r
