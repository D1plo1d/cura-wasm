// Stands for SeamPlacer.cpp of PrusaSlicer, whose work is done in crates/prusa-fast/src/seams.rs
#include "plastic_in_rust.h"

#include "libslic3r/GCode/SeamPlacer.hpp"
#include "libslic3r/Layer.hpp"
#ifdef COMPARE
// The old one, under another name
namespace Slic3r::Seams {
class OldPlacer
{
public:
    static Params get_params(const DynamicPrintConfig &config);
    void init(SpanOfConstPtrs<PrintObject> objects, const Params &params, const std::function<void(void)> &throw_if_canceled);
    boost::variant<Point, Scarf::Scarf> place_seam(const Layer *layer, const PrintRegion *region, const ExtrusionLoop &loop, const bool flipped, const Point &last_pos) const;

    Params params;
    ObjectSeams seams_per_object;
    std::unordered_map<const PrintObject *, Perimeters::LayerPerimeters> perimeters_per_layer;
};
} // namespace Slic3r::Seams
#define Placer OldPlacer
#include "libslic3r/GCode/SeamPlacer.cpp"
#undef Placer
#endif

namespace Slic3r::Seams {

Params Placer::get_params(const DynamicPrintConfig &config)
{
    Params out{};
    out.perimeter.elephant_foot_compensation = config.opt_int("raft_layers") > 0 ? 0. : config.opt_float("elefant_foot_compensation");
    out.staggered_inner_seams                = config.opt_bool("staggered_inner_seams");
    return out;
}

// Paths, one after the other
struct Paths {
    Points                points;
    std::vector<uint32_t> ends;
    std::vector<uint8_t>  bridges;
    void add(const ExtrusionPath &p)
    {
        append(points, p.polyline.points);
        ends.push_back(uint32_t(points.size()));
        bridges.push_back(p.role().is_bridge());
    }
    FastSpans all() const { return {reinterpret_cast<const FastPoint *>(points.data()), ends.data(), ends.size()}; }
};
static void give(FastSeams *to, const Layer &layer, const Layer *last)
{
    Flat                  islands;
    Paths                 paths;
    std::vector<FastWall> walls;
    uint32_t              island = 0, count = 0;
    for (const LayerSlice &slice : layer.lslices_ex)
        for (const LayerIsland &i : slice.islands) {
            const LayerRegion &region = *layer.get_region(i.perimeters.region());
            islands.add(i.boundary);
            for (uint32_t k : i.perimeters)
                for (const ExtrusionEntity *e : *static_cast<const ExtrusionEntityCollection *>(region.perimeters().entities[k])) {
                    if (!e->role().is_external_perimeter()) continue;
                    const size_t before = paths.ends.size();
                    int32_t      kind   = 0;
                    if (const auto *p = dynamic_cast<const ExtrusionPath *>(e)) paths.add(*p);
                    else if (const auto *p = dynamic_cast<const ExtrusionMultiPath *>(e)) { for (const ExtrusionPath &q : p->paths) paths.add(q); kind = 1; }
                    else if (const auto *p = dynamic_cast<const ExtrusionLoop *>(e)) { for (const ExtrusionPath &q : p->paths) paths.add(q); kind = 2; }
                    else throw std::runtime_error{"Unknown extrusion entity!"};
                    walls.push_back({region.flow(FlowRole::frExternalPerimeter).width(), uint32_t(paths.ends.size() - before), island, kind});
                }
            ++island;
        }
    for (const LayerRegion *r : layer.regions())
        for (const ExtrusionEntity *e : r->perimeters()) count += e->is_collection() ? uint32_t(static_cast<const ExtrusionEntityCollection *>(e)->entities.size()) : 1;
    const Layer *lower = layer.lower_layer;
    const Flat   slices(layer.lslices), below(lower != nullptr && lower != last ? lower->lslices : ExPolygons());
    const FastWalls l{layer.height, layer.slice_z, lower == nullptr ? 0 : lower == last ? 1 : 2, count, below.shape(), slices.shape(), islands.shape(), walls.data(), walls.size(), paths.all(), paths.bridges.data()};
    fast_seams_layer(to, &l);
}

#ifdef COMPARE
static std::map<const Placer *, OldPlacer> olds;
static std::vector<double> numbers(const Perimeters::Perimeter &p, const SeamChoice *c)
{
    std::vector<double> out;
    if (c) append(out, {double(c->previous_index), double(c->next_index), c->position.x(), c->position.y()});
    out.push_back(p.is_hole);
    for (size_t i = 0; i < p.positions.size(); ++i)
        append(out, {p.positions[i].x(), p.positions[i].y(), p.angles[i], double(Perimeters::get_point_value(p.point_types[i], p.point_classifications[i]) * 3 + int(p.angle_types[i]))});
    return out;
}
static void compare(const FastSeams *now, const PrintObject *o, const OldPlacer &old)
{
    std::vector<std::vector<std::vector<double>>> was(o->layer_count()), is(o->layer_count());
    if (const auto it = old.perimeters_per_layer.find(o); it != old.perimeters_per_layer.end()) {
        for (size_t i = 0; i < it->second.size(); ++i)
            for (const auto &p : it->second[i]) was[i].push_back(numbers(p.perimeter, nullptr));
    } else {
        const auto &seams = old.seams_per_object.at(o);
        for (size_t i = 0; i < seams.size(); ++i)
            for (const SeamPerimeterChoice &c : seams[i]) was[i].push_back(numbers(c.perimeter, &c.choice));
    }
    for (size_t i = 0; i < is.size(); ++i)
        fast_seams_chosen(now, i, [](void *ctx, const double *v, size_t n) { static_cast<std::vector<std::vector<double>> *>(ctx)->emplace_back(v, v + n); }, &is[i]);
    if (std::getenv("WHERE"))
        for (size_t i = 0; i < is.size(); ++i)
            if (is[i].size() != was[i].size()) std::fprintf(stderr, "layer %zu: %zu walls, now %zu\n", i, was[i].size(), is[i].size());
            else for (size_t k = 0; k < is[i].size(); ++k)
                if (is[i][k] != was[i][k]) {
                    size_t n = 0;
                    while (n < is[i][k].size() && n < was[i][k].size() && is[i][k][n] == was[i][k][n]) ++n;
                    std::fprintf(stderr, "layer %zu, wall %zu: number %zu of %zu and %zu: %.17g, now %.17g\n", i, k, n, was[i][k].size(), is[i][k].size(), n < was[i][k].size() ? was[i][k][n] : 0., n < is[i][k].size() ? is[i][k][n] : 0.);
                }
    check("seams", was, is);
}
static std::vector<double> numbers(const boost::variant<Point, Scarf::Scarf> &seam)
{
    if (const Point *p = boost::get<Point>(&seam)) return {double(p->x()), double(p->y())};
    const auto &s = boost::get<Scarf::Scarf>(seam);
    return {double(s.start_point.x()), double(s.start_point.y()), double(s.end_point.x()), double(s.end_point.y()), double(s.end_point_previous_index), s.max_segment_length, double(s.entire_loop), s.start_height};
}
#endif

void Placer::init(SpanOfConstPtrs<PrintObject> objects, const Params &params, const std::function<void(void)> &throw_if_canceled)
{
    static_assert(spRandom == 0 && spNearest == 1 && spAligned == 2 && spRear == 3);
    for (const PrintObject *o : objects) {
        const SeamPosition place = o->config().seam_position.value;
        FastSeamsHow       how{{}, params.perimeter.elephant_foot_compensation, int32_t(place), params.staggered_inner_seams, o->config().thick_bridges.value};
        const Transform3d  turn = o->trafo_centered();
        put(turn, how.turn);
        std::shared_ptr<void> held(fast_seams_new(&how), [](void *s) { fast_seams_free(static_cast<FastSeams *>(s)); });
        FastSeams            *s = static_cast<FastSeams *>(held.get());
        const auto body = [s](int32_t kind, const Transform3d &at, const indexed_triangle_set &its) {
            double place[3][4];
            put(at, place);
            const FastMesh mesh = fast(its);
            fast_seams_body(s, kind, place, &mesh);
        };
        for (const ModelVolume *v : o->model_object()->volumes) {
            if (place == spAligned && (v->type() == ModelVolumeType::MODEL_PART || v->type() == ModelVolumeType::NEGATIVE_VOLUME))
                body(v->type() == ModelVolumeType::NEGATIVE_VOLUME, v->get_matrix(), v->mesh().its);
            if (v->is_seam_painted()) {
                body(2, turn * v->get_matrix(), v->seam_facets.get_facets(*v, TriangleStateType::ENFORCER));
                body(3, turn * v->get_matrix(), v->seam_facets.get_facets(*v, TriangleStateType::BLOCKER));
            }
        }
        const Layer *last = nullptr;
        for (const Layer *layer : o->layers()) {
            give(s, *layer, last);
            last = layer;
        }
        throw_if_canceled();
        fast_seams_make(s);
        throw_if_canceled();
        this->objects[o] = std::move(held);
    }
#ifdef COMPARE
    OldPlacer old;
    old.init(objects, OldPlacer::get_params(objects.front()->print()->full_print_config()), throw_if_canceled);
    for (const PrintObject *o : objects) compare(static_cast<const FastSeams *>(this->objects.at(o).get()), o, old);
    olds[this] = std::move(old);
#endif
}

boost::variant<Point, Scarf::Scarf> Placer::place_seam(const Layer *layer, const PrintRegion *region, const ExtrusionLoop &loop, const bool flipped, const Point &last_pos) const
{
    const PrintObject       *o = layer->object();
    const PrintRegionConfig &c = region->config();
    Paths                    paths;
    for (const ExtrusionPath &p : loop.paths) paths.add(p);
    FastLoop l{paths.all(), fast(last_pos), loop.paths.empty() ? 0.f : loop.paths.front().width(), 0, flipped};
    const ExtrusionRole role = loop.role();
    std::memcpy(&l.role, &role, sizeof(l.role));
    const FastScarf how{c.scarf_seam_length.value, c.scarf_seam_max_segment_length.value, std::min(c.scarf_seam_start_height.get_abs_value(1.0), 1.0), int32_t(c.scarf_seam_placement.value),
        c.scarf_seam_only_on_smooth.value, c.scarf_seam_entire_loop.value, c.scarf_seam_on_inner_perimeters.value, c.external_perimeters_first.value};
    const FastSeam s = fast_seams_place(static_cast<const FastSeams *>(this->objects.at(o).get()), layer->id() - o->slicing_parameters().raft_layers(), &l, &how);
    boost::variant<Point, Scarf::Scarf> out{Point(s.to.x, s.to.y)};
    if (s.scarf) out = Scarf::Scarf{Point(s.from.x, s.from.y), Point(s.to.x, s.to.y), s.before_to, how.longest_piece, how.whole_loop != 0, how.start_height};
#ifdef COMPARE
    check("seam of a loop", numbers(olds.at(this).place_seam(layer, region, loop, flipped, last_pos)), numbers(out));
#endif
    return out;
}

} // namespace Slic3r::Seams
