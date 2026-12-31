#include "one.hpp"

#include <unistd.h>
#include <atomic>
#include <cstdio>
#include <mutex>
#include <random>
#include <stdexcept>

#include <boost/algorithm/string/predicate.hpp>

#include <LibBGCode/convert/convert.hpp>

#include "libslic3r/BuildVolume.hpp"
#include "libslic3r/CustomGCode.hpp"
#include "libslic3r/Format/3mf.hpp"
#include "libslic3r/Format/OBJ.hpp"
#include "libslic3r/Print.hpp"
#include "process_in_rust.h"
#ifdef COMPARE
#include "bytes_in_rust.h"
#include <ctime>
#endif
#include "setup.hpp"

namespace prusa {
using namespace Slic3r;

static std::string read_file(const std::string &path)
{
    std::string text;
    if (FILE *f = std::fopen(path.c_str(), "rb")) {
        std::fseek(f, 0, SEEK_END);
        text.resize(std::ftell(f));
        std::fseek(f, 0, SEEK_SET);
        text.resize(std::fread(text.data(), 1, text.size(), f));
        std::fclose(f);
    }
    return text;
}

static std::string own_path(const std::string &end)
{
    static std::atomic<unsigned> count{0};
    return "/tmp/prusa-" + std::to_string(getpid()) + "-" + std::to_string(count++) + end;
}

// Packed G-code as lines, as a print queue feeds them to a printer
static std::string as_text(const std::string &packed)
{
    const std::string from = own_path(".bgcode"), to = own_path(".gcode");
    std::string       text;
    FILE             *a = std::fopen(from.c_str(), "wb");
    if (a) { std::fwrite(packed.data(), 1, packed.size(), a); std::fclose(a); }
    a = std::fopen(from.c_str(), "rb");
    if (FILE *b = std::fopen(to.c_str(), "wb"); a && b) {
        const bool fine = bgcode::convert::from_binary_to_ascii(*a, *b, true) == bgcode::core::EResult::Success;
        std::fclose(b);
        if (fine) text = read_file(to);
    }
    if (a) std::fclose(a);
    std::remove(from.c_str());
    std::remove(to.c_str());
    return text;
}

void Shape::put(const std::string &name, const std::string &path, TriangleMesh &&mesh)
{
    corners = mesh.its.vertices;
    model   = std::make_shared<Model>();
    model->add_object(name.c_str(), path.c_str(), std::move(mesh));
}

#ifdef COMPARE
extern "C" void fast_file_differs(FastText name, const char *data, size_t length, const Vec3f *corners, size_t corner_count, const Vec3f *centred, const double *middle, const Vec3i *faces, size_t face_count, FastTakeText take, void *ctx);
static void compare_file(const std::string &name, const char *data, size_t size, const Shape *s)
{
    std::string wrong;
    const ModelVolume *v = s ? s->model->objects.front()->volumes.front() : nullptr;
    const auto *faces = v ? &v->mesh().its.indices : nullptr;
    const Vec3d middle = v ? v->get_offset() : Vec3d::Zero();
    fast_file_differs({name.data(), name.size()}, data, size, s ? s->corners.data() : nullptr, s ? s->corners.size() : 0, v ? v->mesh().its.vertices.data() : nullptr, middle.data(), faces ? faces->data() : nullptr, faces ? faces->size() : 0,
        [](void *to, const char *text, size_t length) { static_cast<std::string *>(to)->append(text, length); }, &wrong);
    if (!wrong.empty()) std::fprintf(stderr, "%s: something else\n%s\n", name.c_str(), wrong.c_str());
}
#endif
std::shared_ptr<Shape> load(const std::string &name, const char *data, size_t size)
{
    auto       shape = std::make_shared<Shape>();
    const char *end = nullptr;
    for (const char *e : {".stl", ".obj", ".3mf"})
        if (boost::iends_with(name, e)) end = e;
    if (!end)
        throw std::runtime_error("Only STL, OBJ and 3MF files can be read.");
    const std::string path = own_path(end);
    FILE             *f    = std::fopen(path.c_str(), "wb");
    if (!f || std::fwrite(data, 1, size, f) != size)
        throw std::runtime_error("There is not enough room for this model.");
    std::fclose(f);
    TriangleMesh mesh;
    bool         ok = false;
    try {
        if (end[1] == 's') ok = mesh.ReadSTLFile(path.c_str());
        if (end[1] == 'o') ok = load_obj(path.c_str(), &mesh);
        if (end[1] == '3') {
            Model              all;
            DynamicPrintConfig config;
            load_project(path, all, config);
            for (const ModelObject *o : all.objects) mesh.merge(o->mesh());
            ok = true;
        }
    } catch (const std::exception &) { ok = false; }
    std::remove(path.c_str());
#ifdef COMPARE
    if (!ok || mesh.empty()) compare_file(name, data, size, nullptr);
#endif
    if (!ok || mesh.empty())
        throw std::runtime_error(name + " could not be read.");
    shape->put(name, end[1] == '3' ? "" : path, std::move(mesh));
    ModelObject &o = *shape->model->objects.front();
    o.input_file   = name;
#ifdef COMPARE
    compare_file(name, data, size, shape.get());
#endif
    return shape;
}

struct Renewed : ObjectBase { static void renew(ObjectBase &o) { (o.*&Renewed::set_new_unique_id)(); } };
void add_object(Model &to, const std::vector<const Part *> &parts)
{
    const Part  &first  = *parts.front();
    ModelObject *object = to.add_object(first.shape->object());
    object->name        = first.name;
    ModelInstance *instance = object->add_instance();
    instance->set_transformation(Geometry::Transformation(first.place));
    // What stands on the bed as a part of its own keeps the settings of the whole object.
    for (const auto &[key, value] : first.own)
        object->config.set_deserialize_strict(key, value);
    const Transform3d back = first.place.inverse();
    for (size_t i = 0; i < parts.size(); ++i) {
        const Part  &p = *parts[i];
        ModelVolume *v = i == 0 ? object->volumes.front() : object->add_volume(p.shape->volume(), p.type);
        v->name        = p.name;
        if (i > 0) {
            // Parts count in the order in which they come, as if they were read from a project. A copy has the number of what it was
            // copied from, and two copies the same.
            Renewed::renew(*v);
            v->set_transformation(Geometry::Transformation(back * p.place * p.shape->volume().get_matrix()));
            for (const auto &[key, value] : p.own)
                v->config.set_deserialize_strict(key, value);
        } else {
            FacetsAnnotation *to_paint[] = {&v->supported_facets, &v->seam_facets, &v->mm_segmentation_facets};
            for (size_t k = 0; k < 3; ++k) {
                const auto &from = p.shape->paint[k];
                to_paint[k]->reserve(int(from.size()));
                for (size_t t = 0; t < from.size(); ++t)
                    if (!from[t].empty())
                        to_paint[k]->set_triangle_from_string(int(t), from[t]);
                to_paint[k]->shrink_to_fit();
            }
        }
    }
    object->invalidate_bounding_box();
}

void save_project(const std::string &path, Model &model, const DynamicPrintConfig &config)
{
    if (!store_3mf(path.c_str(), &model, &config, false))
        throw std::runtime_error(path + " could not be written.");
}

void load_project(const std::string &path, Model &model, DynamicPrintConfig &config)
{
    ConfigSubstitutionContext way(ForwardCompatibilitySubstitutionRule::EnableSilent);
    boost::optional<Semver>   made_by;
    if (!load_3mf(path.c_str(), config, way, &model, false, made_by) || model.objects.empty())
        throw std::runtime_error(path + " could not be read.");
    for (ModelObject *o : model.objects) o->input_file = path;
    model.add_default_instances();
    for (CustomGCode::Info &info : model.get_custom_gcode_per_print_z_vector()) {
        CustomGCode::update_custom_gcode_per_print_z_from_config(info, &config);
        CustomGCode::check_mode_for_custom_gcode_per_print_z(info);
    }
}

#ifdef COMPARE
static void finish_old(DynamicPrintConfig &config);
void finish(DynamicPrintConfig &config)
{
    const nlohmann::json with = {{"config", texts(config)}};
    try {
        finish_old(config);
        compare("finish", with, texts(config));
    } catch (const std::exception &e) { compare("finish", with, {{"error", e.what()}}); throw; }
}
#define finish finish_old
static
#endif
void finish(DynamicPrintConfig &config)
{
    config.normalize_fdm();
    config.option<ConfigOptionEnum<PrinterTechnology>>("printer_technology", true)->value = ptFFF;
    FullPrintConfig all;
    all.apply(config, true);
    config.apply(all, true);
    if (const std::string wrong = config.validate(); !wrong.empty())
        throw std::runtime_error(wrong);
}

// The app's kinds of lines: see LINES in web/src/view.js
static unsigned kind(GCodeProcessorResult::MoveVertex const &m)
{
    if (m.type == EMoveType::Travel)
        return 8;
    if (m.type != EMoveType::Extrude)
        return 9;
    switch (m.extrusion_role) {
    case GCodeExtrusionRole::ExternalPerimeter:
    case GCodeExtrusionRole::OverhangPerimeter: return 1;
    case GCodeExtrusionRole::Perimeter:
    case GCodeExtrusionRole::GapFill: return 2;
    case GCodeExtrusionRole::SolidInfill:
    case GCodeExtrusionRole::TopSolidInfill:
    case GCodeExtrusionRole::Ironing:
    case GCodeExtrusionRole::BridgeInfill: return 3;
    case GCodeExtrusionRole::InternalInfill: return 6;
    case GCodeExtrusionRole::SupportMaterial: return 7;
    case GCodeExtrusionRole::SupportMaterialInterface: return 10;
    case GCodeExtrusionRole::WipeTower: return 11;
    default: return 5;
    }
}

static void preview(Made &made, const GCodeProcessorResult &result, const Vec2d &middle)
{
    made.path.reserve(result.moves.size() * 4);
    size_t layer = 0;
    made.path_layers.push_back(0);
    float at = 0;
    for (const auto &m : result.moves) {
        const unsigned k = kind(m);
        const float    t = m.time[0];
        made.times[k] += std::max(0.f, t);
        at += t;
        // The layers begin with the first line that is part of the print.
        for (; layer < m.layer_id; ++layer)
            made.path_layers.push_back(unsigned(made.path.size() / 4));
        const unsigned width = std::min(4095u, unsigned(std::lround(m.width * 100))), speed = std::min(4095u, unsigned(std::lround(m.feedrate)));
        const unsigned bits  = k | (m.type == EMoveType::Extrude ? width : 0) << 8 | speed << 20;
        float          as;
        std::memcpy(&as, &bits, 4);
        made.path.insert(made.path.end(), {float(m.position.x() - middle.x()), float(m.position.y() - middle.y()), m.position.z(), as});
    }
    made.path_layers.push_back(unsigned(made.path.size() / 4));
}

#ifdef COMPARE
// Colour changes, pauses and G-code at some heights, to test them
static void codes_at_heights(Model &model, const DynamicPrintConfig &config, unsigned seed)
{
    std::mt19937       any(seed);
    CustomGCode::Info &all     = model.custom_gcode_per_print_z();
    const int          nozzles = int(config.option<ConfigOptionFloats>("nozzle_diameter")->values.size());
    all.mode = nozzles == 1 ? CustomGCode::SingleExtruder : any() % 2 ? CustomGCode::MultiAsSingle : CustomGCode::MultiExtruder;
    all.gcodes.clear();
    double z = 0.3;
    for (unsigned n = 1 + any() % 5; n > 0; --n) {
        z += 0.2 + (any() % 400) / 100.;
        const auto type = CustomGCode::Type(any() % 5);
        all.gcodes.push_back({z, type, 1 + int(any() % nozzles), "#112233", type == CustomGCode::PausePrint ? "Look" : type == CustomGCode::Custom ? "M117 own\nG92 E0" : ""});
    }
}
// What the page has no way to ask for: layers of other heights, skin painted rough, and filaments that are mixed from others
static void more_of_it(Model &model, const DynamicPrintConfig &config, unsigned seed)
{
    std::mt19937 any(seed);
    const auto   part    = [&any](double a, double b) { return a + (b - a) * (any() % 1000) / 1000.; };
    const size_t nozzles = config.option<ConfigOptionFloats>("nozzle_diameter")->values.size();
    const double height  = config.opt_float("layer_height");
    if (nozzles > 1 && any() % 2 == 0) {
        for (unsigned n = 1 + any() % 2; n > 0; --n) {
            FullSpectrum::VirtualExtruder v{unsigned(nozzles + model.virtual_extruders.size() + 1), {}, {}, {}};
            const bool                    fade = any() % 2;
            if (fade) v.gradient.emplace();
            for (unsigned k = 0, count = 2 + any() % 2; k < count; ++k) {
                const unsigned from = unsigned(1 + k % nozzles);
                if (fade) v.gradient->stops.push_back({from, double(k) / (count - 1)}); else v.components.push_back({from, part(0.1, 1)});
            }
            model.virtual_extruders.push_back(v);
        }
        for (ModelObject *o : model.objects)
            if (any() % 2) o->config.set("extruder", int(model.virtual_extruders[any() % model.virtual_extruders.size()].id));
    }
    for (ModelObject *o : model.objects) {
        if (any() % 2) {
            double z = part(0, 4);
            for (unsigned n = 1 + any() % 3; n > 0; --n) {
                const double to = z + part(0.3, 5);
                DynamicPrintConfig own;
                own.set_key_value("layer_height", new ConfigOptionFloat(any() % 2 ? height : std::min(height * part(0.5, 1.2), 0.28)));
                if (any() % 2) own.set_key_value("perimeters", new ConfigOptionInt(int(1 + any() % 4)));
                if (any() % 2) own.set_key_value("fill_density", new ConfigOptionPercent(40));
                if (any() % 3 == 0) own.set_key_value("perimeter_extruder", new ConfigOptionInt(int(1 + any() % nozzles)));
                o->layer_config_ranges[{z, to}].assign_config(own);
                z = to + (any() % 2 ? 0. : part(0.2, 2));
            }
        } else if (any() % 2) {
            const double top = o->max_z();
            o->layer_height_profile.set({0., 0.2, 0.2, 0.2, 0.2, part(0.1, 0.28), top / 2, part(0.1, 0.28), top, part(0.1, 0.28)});
        }
        if (any() % 2)
            for (ModelVolume *v : o->volumes)
                if (v->is_model_part())
                    for (int t = 0; t < int(v->mesh().its.indices.size()); ++t)
                        if (any() % 2) v->fuzzy_skin_facets.set_triangle_from_string(t, "4");
    }
}
#endif

#ifdef COMPARE
static Made slice_old(Model &model, const DynamicPrintConfig &config, const std::function<bool(float)> &progress, bool with_preview,
           const std::function<void(const std::function<void()> &)> &shapes_done);
// The same again, all in Rust
Made slice(Model &model, const DynamicPrintConfig &config, const std::function<bool(float)> &progress, bool with_preview,
           const std::function<void(const std::function<void()> &)> &shapes_done)
{
    const auto times = [](Bytes &out, const std::string &text) {
        int         t[6] = {};
        const auto  at   = text.find(" on ");
        std::time_t now  = std::time(nullptr);
        if (at != std::string::npos) std::sscanf(text.c_str() + at, " on %d-%d-%d at %d:%d:%d", t, t + 1, t + 2, t + 3, t + 4, t + 5);
        for (int v : t) out.put(int32_t(v));
        const std::tm *l = std::localtime(&now);
        for (int v : {1900 + l->tm_year, 1 + l->tm_mon, l->tm_mday, l->tm_hour, l->tm_min, l->tm_sec}) out.put(int32_t(v));
    };
    try {
        Made made = slice_old(model, config, progress, true, shapes_done);
        compare_slice(model, config, [&](Bytes &out) {
            const auto num = [&out](auto v) { out.put(v); };
            times(out, (made.text.empty() ? made.gcode : made.text).substr(0, 200)), out.put(true);
            out.text(made.gcode), out.text(made.text), num(made.time);
            for (double v : made.times) num(v);
            num(made.filament), num(made.grams), out.list(made.filaments, num), out.list(made.grams_each, num), out.size(made.layers);
            out.list(made.path, num), out.list(made.path_layers, num), out.list(made.warnings, [&out](const std::string &s) { out.text(s); });
        });
        if (!with_preview) made.path.clear(), made.path_layers.clear();
        return made;
    } catch (const std::runtime_error &e) {
        const std::string why = e.what();
        if (!std::getenv("START") && why != "Stopped.") compare_slice(model, config, [&](Bytes &out) { times(out, ""), out.put(false), out.text(why); });
        throw;
    }
}
#define slice slice_old
static
#endif
Made slice(Model &model, const DynamicPrintConfig &config, const std::function<bool(float)> &progress, bool with_preview,
           const std::function<void(const std::function<void()> &)> &shapes_done)
{
    Made made;
    const Pointfs     &bed = config.option<ConfigOptionPoints>("bed_shape")->values;
    const BuildVolume  room(bed, config.opt_float("max_print_height"));
    {
        // It also notes the models' beds in a list that there is only one of.
        static std::mutex           lock;
        std::lock_guard<std::mutex> l(lock);
        model.update_print_volume_state(room);
    }
    for (const ModelObject *o : model.objects)
        for (const ModelInstance *i : o->instances)
            if (i->print_volume_state != ModelInstancePVS_Inside)
                throw std::runtime_error(o->name + " is too large for this printer.");

    // Gone as soon as its file is written, whatever `shapes_done` does then
    auto   owned = std::make_unique<Print>();
    Print &print = *owned;
    print.set_status_callback([&](const PrintBase::SlicingStatus &s) {
        if (!progress(s.percent < 0 ? 0.f : s.percent / 100.f))
            print.cancel();
    });
    for (ModelObject *o : model.objects)
        print.auto_assign_extruders(o);
#ifdef COMPARE
    if (const char *seed = std::getenv("CODES")) codes_at_heights(model, config, std::atoi(seed));
    if (const char *seed = std::getenv("EXTRA")) more_of_it(model, config, std::atoi(seed));
#endif
    print.apply(model, config);
    const std::string wrong = print.validate(&made.warnings);
#ifdef COMPARE
    compare_start(print, model, config, wrong, made.warnings);
#endif
    if (!wrong.empty())
        throw std::runtime_error(wrong);
    if (print.empty())
        throw std::runtime_error("Nothing to print.");

#ifndef COMPARE
    std::unique_ptr<WholeInRust> whole;
#endif
    try {
#ifdef COMPARE
        print.process();
#else
        whole = std::make_unique<WholeInRust>(print);
#endif
    } catch (const CanceledException &) { throw std::runtime_error("Stopped."); }
    const auto write = [&] {
        GCodeProcessorResult result;
        const std::string    path = own_path(".gcode");
        try {
#ifdef COMPARE
            print.export_gcode(path, &result, [](const ThumbnailsParams &) { return ThumbnailsList(); });
            for (const auto &object : print.objects()) made.layers = std::max(made.layers, object->layer_count());
#else
            export_in_rust(print, *whole, path, result);
            made.layers = fast_whole_told(whole->held).tallest;
            whole.reset();
#endif
        } catch (const CanceledException &) {
            std::remove(path.c_str());
            throw std::runtime_error("Stopped.");
        }
        made.gcode = read_file(path);
        std::remove(path.c_str());

        if (made.gcode.compare(0, 4, "GCDE") == 0) made.text = as_text(made.gcode);

        const PrintStatistics &all = print.print_statistics();
        // What each nozzle takes, as volumes
        const auto &wide = config.option<ConfigOptionFloats>("filament_diameter")->values, &heavy = config.option<ConfigOptionFloats>("filament_density")->values;
        made.filaments.assign(wide.size(), 0.);
        made.grams_each.assign(wide.size(), 0.);
        for (const auto &[k, volume] : result.print_statistics.volumes_per_extruder)
            if (k < wide.size() && wide[k] > 0) {
                made.filaments[k]  = volume / (0.25 * PI * wide[k] * wide[k]);
                made.grams_each[k] = volume * heavy[std::min(k, heavy.size() - 1)] * 0.001;
            }
        made.time     = result.print_statistics.modes[0].time;
        made.filament = all.total_used_filament;
        made.grams    = all.total_weight;
        if (with_preview)
            preview(made, result, room.bed_center());
        owned.reset();
    };
    if (shapes_done) shapes_done(write); else write();
    return made;
}

} // namespace prusa
