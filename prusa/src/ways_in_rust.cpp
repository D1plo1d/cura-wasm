// Stands for AvoidCrossingPerimeters.cpp, RetractWhenCrossingPerimeters.cpp, JumpPointSearch.cpp and Travels.cpp of PrusaSlicer, whose
// work is done in crates/prusa-fast/src/ways.rs, curled.rs and lifts.rs
#include "in_rust.h"

#include "libslic3r/GCode.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#ifdef COMPARE
// The old ones, under other names
#define AvoidCrossingPerimeters OldAvoidCrossingPerimeters
#undef slic3r_AvoidCrossingPerimeters_hpp_
#include "libslic3r/GCode/AvoidCrossingPerimeters.cpp"
#undef AvoidCrossingPerimeters
#define RetractWhenCrossingPerimeters OldRetractWhenCrossingPerimeters
#undef slic3r_RetractWhenCrossingPerimeters_hpp_
#include "libslic3r/GCode/RetractWhenCrossingPerimeters.cpp"
#undef RetractWhenCrossingPerimeters
#define JPSPathFinder OldJPSPathFinder
#undef SRC_LIBSLIC3R_JUMPPOINTSEARCH_HPP_
#include "libslic3r/JumpPointSearch.cpp"
#undef JPSPathFinder
#define Travels OldTravels
#define TravelObstacleTracker OldTravelObstacleTracker
#define ObjectOrExtrusionLinef OldObjectOrExtrusionLinef
#define ExtrudedExtrusionEntity OldExtrudedExtrusionEntity
#define ExtrudedExtrusionEntityHash OldExtrudedExtrusionEntityHash
#undef slic3r_GCode_Travels_hpp_
#include "libslic3r/GCode/Travels.cpp"
#undef Travels
#undef TravelObstacleTracker
#undef ObjectOrExtrusionLinef
#undef ExtrudedExtrusionEntity
#undef ExtrudedExtrusionEntityHash
#endif

namespace Slic3r {

// `old`: what does the same in C++, to compare with
template<class T, void (*FREE)(T *), class OLD> struct Held {
    T *fast;
#ifdef COMPARE
    OLD old{};
#endif
    explicit Held(T *fast) : fast(fast) {}
    Held(const Held &) = delete;
    ~Held() { FREE(fast); }
};
#ifndef COMPARE
struct OldAvoidCrossingPerimeters;
struct OldRetractWhenCrossingPerimeters;
struct OldJPSPathFinder;
namespace GCode { struct OldTravelObstacleTracker; }
#endif
using HeldWays = Held<FastWays, fast_ways_free, OldAvoidCrossingPerimeters>;
using HeldCurled = Held<FastCurled, fast_curled_free, OldJPSPathFinder>;
using HeldObstacles = Held<FastObstacles, fast_obstacles_free, GCode::OldTravelObstacleTracker>;
struct HeldInner : Held<FastInner, fast_inner_free, OldRetractWhenCrossingPerimeters> {
    const Layer *layer;
    HeldInner(FastInner *fast, const Layer *layer) : Held(fast), layer(layer) {}
};

struct Way {
    Polyline line;
    bool     smooth{false};
    static void take(void *ctx, const FastPoint *points, size_t count, int32_t smooth)
    {
        Way         &to = *static_cast<Way *>(ctx);
        const Point *p  = reinterpret_cast<const Point *>(points);
        to.line.points.assign(p, p + count);
        to.smooth = smooth != 0;
    }
};

// The average over all regions that there are, or that of the nozzles
template<class F> static void add(const Layer &layer, const F &f, float &sum, size_t &count)
{
    for (const LayerRegion *r : layer.regions())
        if (r != nullptr && !r->slices().empty()) sum += f(*r), ++count;
}
static float mean(const Layer &layer, float sum, size_t count)
{
    if (count != 0) return sum / float(count);
    const std::vector<unsigned int> nozzles = layer.object()->object_extruders();
    float all = 0;
    for (unsigned int n : nozzles) all += float(scale_(layer.object()->print()->config().nozzle_diameter.get_at(n)));
    return all / nozzles.size();
}
static float spacing(const Layer &layer)
{
    float  sum   = 0.f;
    size_t count = 0;
    add(layer, [](const LayerRegion &r) { return r.flow(frPerimeter).scaled_spacing(); }, sum, count);
    return mean(layer, sum, count);
}

void AvoidCrossingPerimeters::init_layer(const Layer &layer)
{
    float  sum   = 0.f;
    size_t count = 0;
    add(layer, [](const LayerRegion &r) { return float(r.flow(frExternalPerimeter).scaled_width()); }, sum, count);
    auto held = std::static_pointer_cast<HeldWays>(fast);
    if (!held) fast = held = std::make_shared<HeldWays>(fast_ways_new());
    const Flat      slices(layer.lslices);
    const FastShape s = slices.shape();
    fast_ways_layer(held->fast, &s, mean(layer, sum, count));
#ifdef COMPARE
    held->old.init_layer(layer);
#endif
}
static void inside(FastWays *to, const Layer &layer)
{
    const bool   support = dynamic_cast<const SupportLayer *>(&layer) != nullptr;
    const Layer *below   = support ? layer.object()->get_first_layer_bellow_printz(layer.print_z, EPSILON) : nullptr;
    Flat         tops;
    for (const LayerRegion *r : layer.regions())
        for (const Surface &s : r->fill_surfaces())
            if (s.is_top()) tops.add(s.expolygon);
    const Flat      slices(layer.lslices), other(below ? below->lslices : ExPolygons());
    const FastShape s = slices.shape(), o = other.shape(), t = tops.shape();
    fast_ways_inside(to, &s, below ? &o : nullptr, &t, spacing(layer));
}
static void outside(FastWays *to, const Layer &layer)
{
    const bool support = dynamic_cast<const SupportLayer *>(&layer) != nullptr;
    float      sum     = 0.f;
    size_t     count   = 0;
    Polygons   all;
    for (const PrintObject *o : layer.object()->print()->objects()) {
        const Layer *l = o->get_layer_at_printz(layer.print_z, EPSILON), *below = support ? o->get_first_layer_bellow_printz(layer.print_z, EPSILON) : nullptr;
        if (l) add(*l, [](const LayerRegion &r) { return r.flow(frPerimeter).scaled_spacing(); }, sum, count);
        Polygons holes;
        for (const Layer *from : {l, below})
            if (from)
                for (const ExPolygon &e : from->lslices) append(holes, e.holes);
        polygons_reverse(holes);
        for (const PrintInstance &i : o->instances())
            for (const Polygon &h : holes) all.emplace_back(h).translate(i.shift);
    }
    const Flat      holes(all);
    const FastShape h = holes.shape();
    fast_ways_outside(to, &h, mean(layer, sum, count));
}
Polyline AvoidCrossingPerimeters::travel_to(const GCodeGenerator &gcodegen, const Point &point, bool *could_be_wipe_disabled)
{
    const bool  external = m_use_external_mp || use_external_mp_once;
    const Point origin   = external ? Point::new_scale(gcodegen.origin()(0), gcodegen.origin()(1)) : Point(0, 0);
    const Layer &layer   = *gcodegen.layer();
    const ConfigOptionFloatOrPercent &detour = gcodegen.config().avoid_crossing_perimeters_max_detour;
    if (!fast) fast = std::make_shared<HeldWays>(fast_ways_new());
    HeldWays        &held = *static_cast<HeldWays *>(fast.get());
    const FastTravel t{Slic3r::fast(Point(*gcodegen.last_position + origin)), Slic3r::fast(Point(point + origin)), detour.value, spacing(layer), detour.percent, external,
        dynamic_cast<const SupportLayer *>(&layer) != nullptr, gcodegen.config().travel_max_lift.get_at(gcodegen.writer().extruder()->id()) > 0.};
    Way out;
    if (!fast_ways_go(held.fast, &t, 0, Way::take, &out)) {
        if (external) outside(held.fast, layer); else inside(held.fast, layer);
        fast_ways_go(held.fast, &t, 1, Way::take, &out);
    }
    if (external) out.line.translate(-origin);
    *could_be_wipe_disabled = out.smooth;
#ifdef COMPARE
    held.old.use_external_mp(m_use_external_mp);
    held.old.use_external_mp_once = use_external_mp_once;
    bool           smooth;
    const Polyline old = held.old.travel_to(gcodegen, point, &smooth);
    if (std::getenv("WHERE") && (old != out.line || smooth != out.smooth)) {
        std::fprintf(stderr, "z %g, %d->%d, external %d support %d\n", layer.print_z, int(smooth), int(out.smooth), int(external), t.support);
        for (const Polyline *l : {&old, const_cast<const Polyline *>(&out.line)}) {
            for (const Point &p : l->points) std::fprintf(stderr, " %d,%d", p.x(), p.y());
            std::fprintf(stderr, "\n");
        }
    }
    check(external ? "way between objects" : "way around walls", std::make_pair(old.points, smooth), std::make_pair(out.line.points, out.smooth));
#endif
    return out.line;
}

bool RetractWhenCrossingPerimeters::travel_inside_internal_regions(const Layer &layer, const Polyline &travel)
{
    auto held = std::static_pointer_cast<HeldInner>(fast);
    if (!held || held->layer != &layer) {
        Flat islands;
        for (const LayerRegion *r : layer.regions())
            for (const Surface &s : r->slices().surfaces)
                if (s.is_internal()) islands.add(s.expolygon);
        const FastShape s = islands.shape();
        fast = held = std::make_shared<HeldInner>(fast_inner_new(&s), &layer);
    }
    const bool out = fast_inner_holds(held->fast, reinterpret_cast<const FastPoint *>(travel.points.data()), travel.size()) != 0;
#ifdef COMPARE
    check("way over infill", held->old.travel_inside_internal_regions(layer, travel), out);
#endif
    return out;
}

void JPSPathFinder::clear()
{
    auto held = std::make_shared<HeldCurled>(fast_curled_new());
    fast = held;
    for (const Line &l : bed_shape) fast_curled_add(held->fast, Slic3r::fast(l.a), Slic3r::fast(l.b));
#ifdef COMPARE
    Points bed;
    for (const Line &l : bed_shape) bed.push_back(l.a);
    held->old.init_bed_shape(bed);
    held->old.clear();
#endif
}
void JPSPathFinder::add_obstacles(const Layer *layer, const Point &global_origin)
{
    if (layer == nullptr) return;
    if (!fast) clear();
    HeldCurled &held = *static_cast<HeldCurled *>(fast.get());
    for (const Line &l : layer->curled_lines) fast_curled_add(held.fast, Slic3r::fast(Point(l.a + global_origin)), Slic3r::fast(Point(l.b + global_origin)));
#ifdef COMPARE
    held.old.add_obstacles(layer, global_origin);
#endif
}
Polyline JPSPathFinder::find_path(const Point &start, const Point &end)
{
    if (!fast) return {start, end};
    HeldCurled &held = *static_cast<HeldCurled *>(fast.get());
    Way         out;
    fast_curled_go(held.fast, Slic3r::fast(start), Slic3r::fast(end), Way::take, &out);
#ifdef COMPARE
    check("way around curled edges", held.old.find_path(start, end).points, out.line.points);
#endif
    return out.line;
}

namespace GCode {
void TravelObstacleTracker::init_layer(const Layer &layer, const ObjectsLayerToPrint &objects_to_print)
{
    std::vector<Flat>       slices(objects_to_print.size());
    std::vector<Points>     copies(objects_to_print.size());
    std::vector<FastCopies> objects;
    Points                  points;
    std::vector<uint32_t>   ends;
    std::vector<FastOuter>  walls;
    for (size_t i = 0; i < objects_to_print.size(); ++i) {
        const ObjectLayerToPrint &o = objects_to_print[i];
        if (o.layer() != nullptr) {
            slices[i] = Flat(o.layer()->lslices);
            for (const PrintInstance &c : o.object()->instances()) copies[i].push_back(c.shift);
        }
        objects.push_back({slices[i].shape(), reinterpret_cast<const FastPoint *>(copies[i].data()), copies[i].size()});
        if (o.object_layer == nullptr) continue;
        for (const LayerSlice &slice : o.object_layer->lslices_ex)
            for (const LayerIsland &island : slice.islands)
                for (uint32_t k : island.perimeters)
                    for (const ExtrusionEntity *e : *static_cast<const ExtrusionEntityCollection *>(o.object_layer->get_region(island.perimeters.region())->perimeters().entities[k]))
                        if (e->role().is_external_perimeter()) {
                            append(points, e->as_polyline().points);
                            ends.push_back(uint32_t(points.size()));
                            walls.push_back({uint64_t(reinterpret_cast<uintptr_t>(e)), int32_t(i)});
                        }
    }
    const Flat      below(layer.lower_layer->lslices);
    const FastShape b = below.shape();
    const FastSpans paths{reinterpret_cast<const FastPoint *>(points.data()), ends.data(), ends.size()};
    auto held = std::make_shared<HeldObstacles>(fast_obstacles_new(objects.data(), objects.size(), &b, walls.data(), &paths));
    fast      = held;
#ifdef COMPARE
    held->old.init_layer(layer, objects_to_print);
#endif
}
void TravelObstacleTracker::mark_extruded(const ExtrusionEntity *extrusion_entity, size_t object_layer_idx, size_t instance_idx)
{
    if (!fast || !extrusion_entity->role().is_external_perimeter()) return;
    HeldObstacles &held = *static_cast<HeldObstacles *>(fast.get());
    fast_obstacles_done(held.fast, int32_t(object_layer_idx), int32_t(instance_idx), uint64_t(reinterpret_cast<uintptr_t>(extrusion_entity)));
#ifdef COMPARE
    held.old.mark_extruded(extrusion_entity, object_layer_idx, instance_idx);
#endif
}
} // namespace GCode
} // namespace Slic3r

namespace Slic3r::GCode::Impl::Travels {
static FastLift lift(const FullPrintConfig &c, unsigned n)
{
    return {c.retract_lift.get_at(n), c.travel_max_lift.get_at(n), c.travel_slope.get_at(n), c.retract_lift_below.get_at(n), c.retract_lift_above.get_at(n),
        {c.machine_max_feedrate_x.get_at(n), c.machine_max_feedrate_y.get_at(n), c.machine_max_feedrate_z.get_at(n)}, c.machine_max_acceleration_travel.get_at(n), c.machine_max_acceleration_z.get_at(n),
        c.machine_max_jerk_z.get_at(n), c.travel_ramping_lift.get_at(n), c.gcode_flavor == gcfMarlinFirmware};
}
static const FastPoint *points(tcb::span<const Point> way) { return reinterpret_cast<const FastPoint *>(way.data()); }
static const HeldObstacles *held(const TravelObstacleTracker &t) { return static_cast<const HeldObstacles *>(t.fast.get()); }

ElevatedTravelFormula::ElevatedTravelFormula(const ElevatedTravelParams &p) : smoothing_from(0), smoothing_to(0), blend_width(p.blend_width), lift_height(p.lift_height), slope_end(p.slope_end) {}
double ElevatedTravelFormula::operator()(const double distance_from_start) const
{
    const FastRise r{lift_height, slope_end, blend_width, 0};
    return fast_rise_at(&r, distance_from_start);
}
Points3 generate_flat_travel(tcb::span<const Point> xy_path, const float elevation)
{
    Points3 out;
    for (const Point &p : xy_path) out.emplace_back(p.x(), p.y(), scaled(elevation));
    return out;
}
std::vector<double> linspace(const double from, const double to, const unsigned count)
{
    if (count == 0) return {};
    if (count == 1) return {(from + to) / 2.0};
    std::vector<double> out;
    const double        step = (to - from) / count;
    for (unsigned i = 0; i < count - 1; ++i) out.push_back(from + i * step);
    out.push_back(to);
    return out;
}
Points3 generate_elevated_travel(const tcb::span<const Point> xy_path, const std::vector<double> &ensure_points_at_distances, const double initial_elevation, const std::function<double(double)> &elevation)
{
    struct To { double z; const std::function<double(double)> &rise; Points3 out; } to{initial_elevation, elevation, {}};
    fast_sliced(points(xy_path), xy_path.size(), ensure_points_at_distances.data(), ensure_points_at_distances.size(), [](void *ctx, FastPoint p, double far) {
        To &to = *static_cast<To *>(ctx);
        to.out.emplace_back(p.x, p.y, scaled(to.z + to.rise(far)));
    }, &to);
#ifdef COMPARE
    check("way that rises", OldTravels::generate_elevated_travel(xy_path, ensure_points_at_distances, initial_elevation, elevation), to.out);
#endif
    return to.out;
}
ElevatedTravelParams get_elevated_traval_params(const Polyline &xy_path, const FullPrintConfig &config, const unsigned extruder_id, const GCode::TravelObstacleTracker &obstacle_tracker)
{
    const HeldObstacles *h   = held(obstacle_tracker);
    const FastLift       set = lift(config, extruder_id);
    const FastRise       r   = fast_rise(h ? h->fast : nullptr, points(xy_path.points), xy_path.size(), &set);
#ifdef COMPARE
    const auto o = OldTravels::get_elevated_traval_params(xy_path, config, extruder_id, h ? h->old : OldTravelObstacleTracker());
    check("how high a way goes", std::array<double, 4>{o.lift_height, o.slope_end, o.blend_width, double(o.parabola_points_count)}, std::array<double, 4>{r.height, r.end, r.blend, double(r.steps)});
#endif
    return {r.height, r.end, r.blend, r.steps};
}
Points3 generate_travel_to_extrusion(const Polyline &xy_path, const FullPrintConfig &config, const unsigned extruder_id, const double initial_elevation, const GCode::TravelObstacleTracker &obstacle_tracker, const Point &xy_path_coord_origin)
{
    const HeldObstacles *h   = held(obstacle_tracker);
    const FastLift       set = lift(config, extruder_id);
    Points3              out;
    fast_lifted(h ? h->fast : nullptr, points(xy_path.points), xy_path.size(), initial_elevation, Slic3r::fast(xy_path_coord_origin), &set, [](void *ctx, const int32_t (*p)[3], size_t n) {
        for (size_t i = 0; i < n; ++i) static_cast<Points3 *>(ctx)->emplace_back(p[i][0], p[i][1], p[i][2]);
    }, &out);
#ifdef COMPARE
    check("way with heights", OldTravels::generate_travel_to_extrusion(xy_path, config, extruder_id, initial_elevation, h ? h->old : OldTravelObstacleTracker(), xy_path_coord_origin), out);
#endif
    return out;
}
} // namespace Slic3r::GCode::Impl::Travels
