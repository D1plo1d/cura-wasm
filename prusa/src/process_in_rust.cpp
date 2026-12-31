// Hands a print over to Rust, which makes everything of it: crates/prusa-fast/src/whole.rs
#include <deque>
#include <map>
#include <set>
#include <sstream>
#include <thread>
#include <unordered_set>

#include "bytes_in_rust.h"
#include "process_in_rust.h"
#include "libslic3r/Geometry.hpp"
#include "libslic3r/Model.hpp"
#define private public
#define protected public
#include "libslic3r/Layer.hpp"
#include "libslic3r/LayerRegion.hpp"
#include "libslic3r/Print.hpp"
#undef private
#undef protected
#include "tbb/all.h"

namespace Slic3r {

// Rust works with the same threads as what is left of the C++.
static const bool threads = [] {
    fast_threads([](size_t count, const void *ctx, void (*run)(const void *, size_t)) { tbb::own_each(count, [&](size_t i) { run(ctx, i); }); });
    return true;
}();

static void take(void *to, const char *text, size_t length) { static_cast<std::string *>(to)->append(text, length); }

// Meshes that Rust reads while it needs them
struct Meshes {
    std::deque<indexed_triangle_set_with_color> colored;
    std::deque<indexed_triangle_set>            plain;
    std::vector<FastMesh>                       meshes;
    template<class Mesh> void mesh(Bytes &out, const Mesh &m) { out.size(meshes.size()), meshes.push_back(fast(m)); }
    void pack(Bytes &out, const PrintObject &o);
};
static void place(Bytes &out, const Transform3d &t)
{
    double to[3][4];
    put(t, to);
    for (const auto &row : to) for (double x : row) out.put(x);
}
static void filaments(Bytes &out, const FullSpectrum::VirtualExtruders &all)
{
    out.list(all, [&out](const FullSpectrum::VirtualExtruder &v) {
        const auto maybe = [&out](const std::optional<double> &x) { out.put(x.has_value()); if (x) out.put(*x); };
        out.size(v.id);
        out.list(v.components, [&out](const auto &c) { out.size(c.extruder_id), out.put(c.ratio); });
        out.put(v.gradient.has_value());
        if (v.gradient) maybe(v.gradient->z_min), maybe(v.gradient->z_max), out.list(v.gradient->stops, [&out](const auto &s) { out.size(s.extruder_id), out.put(s.position); });
    });
}
void Meshes::pack(Bytes &out, const PrintObject &o)
{
    const Print       &print = *o.print();
    const ModelObject &model = *o.model_object();
    const Transform3d  whole = o.trafo_centered();
    out.settings(print.config());
    out.settings(o.config());
    out.list(o.shared_regions()->all_regions, [&out](const std::unique_ptr<PrintRegion> &r) {
        const auto mixed = r->source_virtual_extruder_id();
        out.settings(r->config()), out.put(mixed.has_value());
        if (mixed) out.size(*mixed);
    });
    filaments(out, print.virtual_extruders());
    place(out, whole);
    ModelVolumePtrs sorted = model.volumes;
    model_volumes_sort_by_id(sorted);
    out.list(model.volumes, [&](const ModelVolume *v) {
        out.size(size_t(v->type())), out.size(std::find(sorted.begin(), sorted.end(), v) - sorted.begin());
        place(out, whole * v->get_matrix()), place(out, v->get_matrix()), mesh(out, v->mesh().its);
    });
    const auto paint = [&](FacetsAnnotation ModelVolume::*with, bool any, size_t colors) {
        out.list(any ? model.volumes : ModelVolumePtrs(), [&](const ModelVolume *v) {
            place(out, whole * v->get_matrix()), mesh(out, colored.emplace_back((v->*with).get_all_facets_strict_with_colors(*v)));
            out.size(v->is_model_part() ? colors : 0);
            for (size_t k = 0; v->is_model_part() && k < colors; ++k) mesh(out, plain.emplace_back((v->*with).get_facets_strict(*v, TriangleStateType(k))));
        });
    };
    size_t nozzles = print.config().nozzle_diameter.size();
    for (const FullSpectrum::VirtualExtruder &v : print.virtual_extruders()) nozzles = std::max(nozzles, size_t(v.id));
    paint(&ModelVolume::mm_segmentation_facets, model.is_mm_painted(), nozzles + 1);
    paint(&ModelVolume::fuzzy_skin_facets, model.is_fuzzy_skin_painted(), 0);
    ModelVolumePtrs asked;
    for (ModelVolume *v : model.volumes) if (v->is_model_part() && !v->supported_facets.empty()) asked.push_back(v);
    out.list(asked, [&](const ModelVolume *v) {
        place(out, whole * v->get_matrix()), mesh(out, indexed_triangle_set()), out.size(2);
        for (const auto what : {TriangleStateType::ENFORCER, TriangleStateType::BLOCKER}) mesh(out, plain.emplace_back(v->supported_facets.get_facets_strict(*v, what)));
    });
    const auto number = [&model](const ModelVolume *v) { return std::find(model.volumes.begin(), model.volumes.end(), v) - model.volumes.begin(); };
    out.list(o.shared_regions()->layer_ranges, [&](const PrintObjectRegions::LayerRangeRegions &r) {
        out.put(r.layer_height_range.first), out.put(r.layer_height_range.second);
        out.list(r.volumes, [&](const auto &e) { out.size(std::find_if(model.volumes.begin(), model.volumes.end(), [&e](const ModelVolume *v) { return v->id() == e.volume_id; }) - model.volumes.begin()); });
        out.list(r.volume_regions, [&](const auto &v) {
            out.size(number(v.model_volume)), out.size(size_t(std::max(v.parent, 0))), out.put(v.region != nullptr);
            if (v.region) out.size(v.region->print_object_region_id());
            for (int i = 0; i < 3; ++i) out.put(v.bbox->min()[i]);
            for (int i = 0; i < 3; ++i) out.put(v.bbox->max()[i]);
        });
        out.list(r.painted_regions, [&](const auto &p) { out.size(p.extruder_id), out.size(p.parent), out.size(p.region->print_object_region_id()); });
        out.list(r.fuzzy_skin_painted_regions, [&](const auto &p) { out.size(p.parent_print_object_region_id(r)), out.size(p.region->print_object_region_id()); });
    });
    out.list(o.object_extruders(), [&out](unsigned n) { out.size(n); });
    out.put(model.max_z()), out.put(print.shrinkage_compensation().z());
    out.list(model.layer_height_profile.get(), [&out](double v) { out.put(v); });
    out.list(model.layer_config_ranges, [&out](const auto &r) { out.put(r.first.first), out.put(r.first.second), out.put(r.second.option("layer_height")->getFloat()); });
    out.point(o.bounding_box().max), out.text(model.name), out.put(o.has_brim());
}

static Bytes pack(const Print &print, Meshes &m)
{
    const Model    &model = print.model();
    const auto     &codes = model.custom_gcode_per_print_z();
    FullPrintConfig all;
    Bytes           out;
    all.apply(print.config());
    out.settings(all), out.settings(print.default_region_config());
    out.size(print.num_print_regions());
    for (size_t i = 0; i < print.num_print_regions(); ++i) out.settings(print.get_print_region(i).config());
    out.put(model.wipe_tower().position.x()), out.put(model.wipe_tower().position.y()), out.put(double(model.wipe_tower().rotation));
    out.put(int32_t(codes.mode));
    out.list(codes.gcodes, [&out](const CustomGCode::Item &i) { out.put(i.print_z), out.put(int32_t(i.type)), out.put(int32_t(i.extruder)), out.text(i.color), out.text(i.extra); });
    // For seams: what the objects' own settings do not change
    const DynamicPrintConfig &whole = print.full_print_config();
    out.put(whole.opt_int("raft_layers") > 0 ? 0. : whole.opt_float("elefant_foot_compensation")), out.put(whole.opt_bool("staggered_inner_seams"));
    out.list(print.objects(), [&](const PrintObject *o) {
        const ModelObject &of = *o->model_object();
        m.pack(out, *o);
        out.list(o->shared_regions()->all_regions, [&out](const std::unique_ptr<PrintRegion> &r) { out.size(r->print_region_id()); });
        out.list(o->instances(), [&](const PrintInstance &i) {
            out.point(i.shift);
            out.size(std::find(model.objects.begin(), model.objects.end(), &of) - model.objects.begin());
            out.size(std::find(of.instances.begin(), of.instances.end(), i.model_instance) - of.instances.begin());
            const bool named = print.config().gcode_label_objects != LabelObjectsStyle::Disabled;
            out.list(named ? of.volumes : ModelVolumePtrs(), [&](const ModelVolume *v) { place(out, i.model_instance->get_matrix() * v->get_matrix()); });
        });
        ModelVolumePtrs painted;
        for (ModelVolume *v : of.volumes) if (v->is_seam_painted()) painted.push_back(v);
        out.list(painted, [&](const ModelVolume *v) {
            place(out, o->trafo_centered() * v->get_matrix());
            for (const auto what : {TriangleStateType::ENFORCER, TriangleStateType::BLOCKER}) m.mesh(out, m.plain.emplace_back(v->seam_facets.get_facets(*v, what)));
        });
    });
    return out;
}

#ifdef COMPARE
// A model and its settings, for `start::unpack`
static void pack_model(Meshes &m, Bytes &out, const Model &model, const DynamicPrintConfig &config)
{
    out.settings(config);
    out.list(model.objects, [&](const ModelObject *o) {
        out.text(o->name), out.text(o->input_file), place(out, o->instances.front()->get_matrix()), out.settings(o->config.get());
        out.list(o->volumes, [&](const ModelVolume *v) {
            out.size(size_t(v->type())), out.text(v->name), place(out, v->get_matrix()), m.mesh(out, v->mesh().its), out.settings(v->config.get());
            for (const FacetsAnnotation *f : {&v->supported_facets, &v->seam_facets, &v->mm_segmentation_facets, &v->fuzzy_skin_facets}) {
                std::vector<std::pair<size_t, std::string>> texts;
                for (size_t i = 0; i < v->mesh().its.indices.size() && !f->empty(); ++i)
                    if (std::string s = f->get_triangle_as_string(int(i)); !s.empty()) texts.emplace_back(i, s);
                out.list(texts, [&out](const auto &t) { out.size(t.first), out.text(t.second); });
            }
        });
        out.list(o->layer_config_ranges, [&out](const auto &r) { out.put(r.first.first), out.put(r.first.second), out.settings(r.second.get()); });
        out.list(o->layer_height_profile.get(), [&out](double v) { out.put(v); });
    });
    filaments(out, model.virtual_extruders);
    const auto &codes = model.custom_gcode_per_print_z();
    out.put(model.wipe_tower().position.x()), out.put(model.wipe_tower().position.y()), out.put(double(model.wipe_tower().rotation)), out.put(int32_t(codes.mode));
    out.list(codes.gcodes, [&out](const CustomGCode::Item &i) { out.put(i.print_z), out.put(int32_t(i.type)), out.put(int32_t(i.extruder)), out.text(i.color), out.text(i.extra); });
}
extern "C" void fast_start_differs(const uint8_t *model, size_t length, const uint8_t *data, size_t size, const FastMesh *meshes, size_t count, FastTakeText take, void *ctx);
void compare_start(const Print &print, const Model &model, const DynamicPrintConfig &config, const std::string &why, const std::vector<std::string> &odd)
{
    Meshes      m;
    const Bytes theirs = pack(print, m);
    Bytes       out;
    out.text(why), out.list(odd, [&out](const std::string &s) { out.text(s); });
    pack_model(m, out, model, config);
    std::string wrong;
    fast_start_differs(out.data(), out.s.size(), theirs.data(), theirs.s.size(), m.meshes.data(), m.meshes.size(), take, &wrong);
    if (!wrong.empty()) std::fprintf(stderr, "start: something else\n%s\n", wrong.c_str());
    if (std::getenv("START")) throw Slic3r::SlicingError("Only the start");
}
extern "C" void fast_slice_differs(const uint8_t *model, size_t length, const uint8_t *made, size_t size, const FastMesh *meshes, size_t count, FastTakeText take, void *ctx);
void compare_slice(const Model &model, const DynamicPrintConfig &config, const std::function<void(Bytes &)> &made)
{
    Meshes      m;
    Bytes       out, theirs;
    std::string wrong;
    pack_model(m, out, model, config), made(theirs);
    fast_slice_differs(out.data(), out.s.size(), theirs.data(), theirs.s.size(), m.meshes.data(), m.meshes.size(), take, &wrong);
    if (!wrong.empty()) std::fprintf(stderr, "all in Rust: something else\n%s\n", wrong.c_str());
}
#endif

WholeInRust::WholeInRust(Print &print) : own(std::make_unique<Meshes>())
{
    Meshes     &m   = *own;
    const Bytes out = pack(print, m);
    const auto tell = [](const void *ctx, int32_t percent) -> int32_t {
        Print &print = *static_cast<Print *>(const_cast<void *>(ctx));
        print.set_status(percent, "");
        return !print.canceled();
    };
    std::string wrong;
    held = fast_whole_new(out.data(), out.s.size(), m.meshes.data(), m.meshes.size(), tell, &print, take, &wrong);
    print.throw_if_canceled();
    if (!held) throw Slic3r::SlicingError(wrong);
}
WholeInRust::~WholeInRust() { if (held) fast_whole_free(held); }

#ifdef COMPARE
// An object alone, to compare it step by step
struct ObjectInRust : Meshes {
    FastObject *held{nullptr};

    ObjectInRust(const ObjectInRust &) = delete;
    ~ObjectInRust() { if (held) fast_object_free(held); }
    void go(int32_t step) const
    {
        std::string wrong;
        if (!fast_object_go(held, step, take, &wrong)) throw Slic3r::SlicingError(wrong);
    }
    void hold(double &spacing, bool touches) const
    {
        std::string wrong;
        if (!fast_object_hold(held, &spacing, touches, take, &wrong)) throw Slic3r::SlicingError(wrong);
    }
    void hang(bool curl, const std::vector<uint8_t> &regions) const
    {
        std::string wrong;
        if (!fast_object_hang(held, curl, regions.data(), take, &wrong)) throw Slic3r::SlicingError(wrong);
    }
    explicit ObjectInRust(const PrintObject &o)
    {
        Bytes out;
        pack(out, o);
        std::string wrong;
        held = fast_object_new(out.data(), out.s.size(), meshes.data(), meshes.size(), o.print()->first_merging_eps(), take, &wrong);
        if (!held) throw Slic3r::SlicingError(wrong);
    }
};
static void put(Bytes &out, const Surfaces &all)
{
    ExPolygons islands;
    for (const Surface &s : all) islands.push_back(s.expolygon);
    out.islands(islands);
    for (const Surface &s : all) out.put(uint8_t(s.surface_type)), out.put(s.thickness), out.put(s.bridge_angle), out.size(s.thickness_layers), out.size(s.extra_perimeters);
}
static void compare_layers(const char *name, int32_t what, const PrintObject &o, const ObjectInRust &r, const std::function<void(Bytes &, const Layer &)> &tell, bool supports = false)
{
    std::vector<const Layer *> layers(o.m_layers.begin(), o.m_layers.end());
    if (supports) layers.assign(o.m_support_layers.begin(), o.m_support_layers.end());
    struct To { const char *name; const std::vector<const Layer *> &layers; const std::function<void(Bytes &, const Layer &)> &tell; } to{name, layers, tell};
    const size_t count = fast_object_tell(r.held, what, [](void *ctx, size_t k, const uint8_t *data, size_t length) {
        const To &t = *static_cast<To *>(ctx);
        if (k >= t.layers.size()) return;
        Bytes was;
        t.tell(was, *t.layers[k]);
        const std::string now(reinterpret_cast<const char *>(data), length);
        if (was.s != now && std::getenv("TELL")) std::fprintf(stderr, "%s: layer %zu of %zu, at byte %zu of %zu and %zu\n", t.name, k, t.layers.size(), size_t(std::mismatch(was.s.begin(), was.s.begin() + std::min(was.s.size(), now.size()), now.begin()).first - was.s.begin()), was.s.size(), now.size());
        check(t.name, was.s, now);
    }, &to);
    check(name, layers.size(), count);
}
void compare_objects(Print &print)
{
    if (!std::getenv("STEPS")) return;
    bool touches = false;
    for (PrintObject *o : print.m_objects) {
        o->update_slicing_parameters();
        const ObjectInRust r(*o);
        o->slice();
        compare_layers("slices of an object", 0, *o, r, [](Bytes &out, const Layer &l) {
            out.size(l.id()), out.put(l.slice_z), out.put(l.print_z), out.put(l.height), out.islands(l.lslices);
            for (size_t k : l.lslice_indices_sorted_by_print_order) out.size(k);
            for (const LayerRegion *m : l.regions()) put(out, m->slices().surfaces);
        });
        o->make_perimeters();
        r.go(1);
        compare_layers("walls of an object", 1, *o, r, [](Bytes &out, const Layer &l) {
            const auto part = [&out](const ExtrusionEntity *e) { out.part(*e); };
            const auto span = [&out](const auto &s) { out.size(*s.begin()), out.size(*s.end()); };
            for (const LayerRegion *m : l.regions()) out.list(m->perimeters().entities, part), out.list(m->thin_fills().entities, part), out.islands(m->fill_expolygons()), out.islands(m->fill_expolygons_composite());
            for (const LayerSlice &s : l.lslices_ex)
                for (const LayerIsland &i : s.islands) {
                    out.point(i.boundary.contour.first_point()), out.size(i.perimeters.region());
                    span(i.perimeters), span(i.thin_fills), span(i.fill_expolygons);
                    out.size(i.fill_expolygons.empty() ? 0 : i.fill_expolygons_composite() ? 99 : i.fill_region_id);
                }
        });
        o->prepare_infill();
        r.go(2);
        compare_layers("surfaces to fill", 2, *o, r, [](Bytes &out, const Layer &l) {
            for (const LayerRegion *m : l.regions()) put(out, m->slices().surfaces);
            for (const LayerRegion *m : l.regions()) put(out, m->fill_surfaces().surfaces);
        });
        o->infill();
        o->ironing();
        r.go(3);
        compare_layers("infill of an object", 3, *o, r, [](Bytes &out, const Layer &l) {
            for (const LayerRegion *m : l.regions()) out.list(m->fills().entities, [&out](const ExtrusionEntity *e) { out.part(*e); });
            for (const LayerSlice &s : l.lslices_ex)
                for (const LayerIsland &i : s.islands) out.list(i.fills, [&out](const LayerExtrusionRange &f) { out.size(f.region()), out.size(*f.begin()), out.size(*f.end()); });
        });
        const double before = print.m_first_line_spacing.value.load();
        double       now    = before;
        o->generate_support_material();
        r.hold(now, touches);
        const PrintObjectConfig &c = o->config();
        touches |= o->has_support() && (c.support_material_style == smsTree || c.support_material_style == smsOrganic) && c.support_material_contact_distance < EPSILON;
        compare_layers("supports of an object", 4, *o, r, [](Bytes &out, const Layer &l) {
            const SupportLayer &s = static_cast<const SupportLayer &>(l);
            out.size(s.interface_id()), out.put(l.height), out.put(l.print_z);
            out.list(s.support_fills.entities, [&out](const ExtrusionEntity *e) { out.part(*e); }), out.islands(s.support_islands);
        }, true);
        check("supports, first spacing", print.m_first_line_spacing.value.load(), now);
        o->estimate_curled_extrusions();
        o->calculate_overhanging_perimeters();
        bool                 curl = print.config().avoid_crossing_curled_overhangs;
        std::vector<uint8_t> some;
        for (const PrintRegion *p : print.m_print_regions) curl |= p->config().enable_dynamic_overhang_speeds.getBool();
        for (const auto &p : o->shared_regions()->all_regions) {
            std::vector<unsigned> nozzles;
            p->collect_object_printing_extruders(print, nozzles);
            some.push_back(p->config().enable_dynamic_overhang_speeds.getBool() || std::any_of(nozzles.begin(), nozzles.end(), [&print](unsigned n) { return print.config().enable_dynamic_fan_speeds.get_at(n); }));
        }
        r.hang(curl, some);
        const auto curls = [](Bytes &out, const Layer &l) { out.list(l.curled_lines, [&out](const CurledLine &c) { out.point(c.a), out.point(c.b), out.put(c.curled_height); }); };
        if (curl) compare_layers("what of supports curls up", 6, *o, r, curls, true);
        compare_layers("walls over air", 5, *o, r, [&curls](Bytes &out, const Layer &l) {
            curls(out, l);
            for (const LayerRegion *m : l.regions()) out.list(m->perimeters().entities, [&out](const ExtrusionEntity *e) { out.part(*e); });
        });
    }
}
#endif

} // namespace Slic3r
