// Stands for GCode.cpp of PrusaSlicer and for what it uses: Wipe, SmoothPath, ExtrusionOrder, SeamScarf and WipeTowerIntegration. The work is
// done in crates/prusa-fast/src/export.rs. What is here packs a print for it, and does what is not in Rust yet: the user's own G-code,
// pictures, the settings at the end of a file, and the threads.
#include <cstring>
#include <map>
#include <optional>
#include <set>
#include <sstream>
#include <vector>
// The names of objects and what Rust knows of their seams are asked for here.
#define private public
#include "libslic3r/GCode/LabelObjects.hpp"
#include "libslic3r/GCode/SeamPlacer.hpp"
#undef private

#include "in_rust.h"

#include <boost/filesystem/path.hpp>
#include <boost/filesystem/operations.hpp>
#include <boost/algorithm/string/predicate.hpp>
#include <boost/algorithm/string/trim.hpp>
#include <boost/nowide/cstdio.hpp>
#include <boost/nowide/cstdlib.hpp>
#include <chrono>
#include "libslic3r/ClipperUtils.hpp"
#include "libslic3r/GCode.hpp"
#include "libslic3r/GCode/PrintExtents.hpp"
#include "libslic3r/GCode/Thumbnails.hpp"
#include "libslic3r/I18N.hpp"
#include "libslic3r/Layer.hpp"
#include "LocalesUtils.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/Thread.hpp"
#include "libslic3r/Time.hpp"
#include "libslic3r/format.hpp"
#ifdef COMPARE
#define do_export old_do_export
#include "libslic3r/GCode.cpp"
#undef do_export
#endif

namespace Slic3r {

#ifndef COMPARE
const std::vector<std::string> ColorPrintColors::Colors = {"#C0392B", "#E67E22", "#F1C40F", "#27AE60", "#1ABC9C", "#2980B9", "#9B59B6"};

GCodeGenerator::GCodeGenerator(const Print *print) : m_origin(Vec2d::Zero()), m_layer(nullptr), m_silent_time_estimator_enabled(false), m_print(print) {}

void GCodeGenerator::apply_print_config(const PrintConfig &print_config)
{
    m_writer.apply_print_config(print_config);
    m_config.apply(print_config);
}
void GCodeGenerator::set_extruders(const std::vector<unsigned int> &extruder_ids) { m_writer.set_extruders(extruder_ids); }

void GCodeGenerator::encode_full_config(const Print &print, std::vector<std::pair<std::string, std::string>> &config)
{
    static const std::set<std::string> secret{"compatible_printers", "compatible_prints", "print_host", "printhost_apikey", "printhost_cafile"};
    const DynamicPrintConfig &all = print.full_print_config();
    for (const std::string &key : all.keys())
        if (!secret.count(key)) config.emplace_back(key, all.opt_serialize(key));
}
void GCodeGenerator::append_full_config(const Print &print, std::string &str)
{
    std::vector<std::pair<std::string, std::string>> config;
    encode_full_config(print, config);
    for (const auto &[key, value] : config) str += "; " + key + " = " + value + "\n";
}

std::vector<const PrintInstance *> sort_object_instances_by_model_order(const Print &print)
{
    std::map<const ModelInstance *, const PrintInstance *> all;
    for (const PrintObject *o : print.objects())
        for (const PrintInstance &i : o->instances()) all.emplace(i.model_instance, &i);
    std::vector<const PrintInstance *> out;
    for (const ModelObject *o : print.model().objects)
        for (const ModelInstance *i : o->instances)
            if (const auto it = all.find(i); it != all.end()) out.push_back(it->second);
    return out;
}

bool GCodeGenerator::GCodeOutputStream::is_error() const { return ::ferror(this->f); }
void GCodeGenerator::GCodeOutputStream::flush() { ::fflush(this->f); }
void GCodeGenerator::GCodeOutputStream::close()
{
    if (this->f) ::fclose(this->f);
    this->f = nullptr;
}
void GCodeGenerator::GCodeOutputStream::write(const char *what)
{
    if (what == nullptr) return;
    const std::string gcode(m_find_replace ? m_find_replace->process_layer(what) : what);
    fwrite(gcode.c_str(), 1, gcode.size(), this->f);
    m_processor.process_buffer(gcode);
}
void GCodeGenerator::GCodeOutputStream::writeln(const std::string &what)
{
    if (!what.empty()) this->write(what.back() == '\n' ? what : what + '\n');
}
#endif

// Packs what `Stream` in crates/prusa-fast/src/stream.rs unpacks.
struct Bytes {
    std::string s;
    template<class T> void put(T v)
    {
        if constexpr (std::is_same_v<T, bool>) s.push_back(v);
        else s.append(reinterpret_cast<const char *>(&v), sizeof(v));
    }
    void size(size_t n) { put(uint32_t(n)); }
    void text(const std::string &t) { size(t.size()), s.append(t); }
    void point(const Point &p) { put(int32_t(p.x())), put(int32_t(p.y())); }
    void points(const Points &p) { size(p.size()), s.append(reinterpret_cast<const char *>(p.data()), p.size() * sizeof(Point)); }
    void place(const Vec2f &p) { put(p.x()), put(p.y()); }
    template<class List, class F> void list(const List &l, const F &f)
    {
        size(l.size());
        for (const auto &one : l) f(one);
    }
    const uint8_t *data() const { return reinterpret_cast<const uint8_t *>(s.data()); }

    void islands(const ExPolygons &all)
    {
        size_t n = 0;
        for (const ExPolygon &e : all) n += 1 + e.holes.size();
        size(n);
        for (const ExPolygon &e : all) {
            put(false), points(e.contour.points);
            for (const Polygon &h : e.holes) put(true), points(h.points);
        }
    }
    void settings(const ConfigBase &c)
    {
        const auto number  = [this](double v, bool percent = false) { put(v), put(percent); };
        const auto numbers = [&](const auto *v) { list(v->values, [&](const auto &v) { number(double(v)); }); };
        list(c.keys(), [&](const std::string &key) {
            const ConfigOption *o = c.option(key);
            text(key);
            std::vector<std::string> texts;
            switch (o->type()) {
            case coFloat: case coPercent: size(1), number(o->getFloat()); break;
            case coInt: case coEnum: size(1), number(o->getInt()); break;
            case coBool: size(1), number(o->getBool()); break;
            case coFloatOrPercent: { const auto *v = static_cast<const ConfigOptionFloatOrPercent *>(o); size(1), number(v->value, v->percent); break; }
            case coFloats: case coPercents: numbers(static_cast<const ConfigOptionVector<double> *>(o)); break;
            case coInts: numbers(static_cast<const ConfigOptionVector<int> *>(o)); break;
            case coBools: numbers(static_cast<const ConfigOptionVector<unsigned char> *>(o)); break;
            case coFloatsOrPercents: list(static_cast<const ConfigOptionVector<FloatOrPercent> *>(o)->values, [&](const FloatOrPercent &v) { number(v.value, v.percent); }); break;
            case coPoints: { const auto &v = static_cast<const ConfigOptionVector<Vec2d> *>(o)->values; size(v.size() * 2); for (const Vec2d &p : v) number(p.x()), number(p.y()); break; }
            case coString: size(0), texts = {static_cast<const ConfigOptionString *>(o)->value}; break;
            case coStrings: size(0), texts = static_cast<const ConfigOptionVector<std::string> *>(o)->values; break;
            default: size(0);
            }
            list(texts, [this](const std::string &t) { text(t); });
        });
    }
    void line(const ExtrusionPath &p)
    {
        const ExtrusionAttributes &a = p.attributes();
        uint16_t                   role;
        std::memcpy(&role, &a.role, sizeof(role));
        put(a.mm3_per_mm), put(a.width), put(a.height), put(int32_t(role)), put(a.maybe_self_crossing), put(int32_t(a.perimeter_index ? *a.perimeter_index : -1));
        put(a.overhang_attributes.has_value());
        if (const auto &o = a.overhang_attributes) put(o->start_distance_from_prev_layer), put(o->end_distance_from_prev_layer), put(o->proximity_to_curled_lines);
        points(p.polyline.points);
    }
    // `over`: which nozzles print it to be cleaned, for a collection
    using Over = std::function<void(const ExtrusionEntityCollection &)>;
    void part(const ExtrusionEntity &e, const Over &over)
    {
        const auto lines = [this](const ExtrusionPaths &all) { list(all, [this](const ExtrusionPath &p) { line(p); }); };
        if (const auto *c = dynamic_cast<const ExtrusionEntityCollection *>(&e)) {
            put(int32_t(c->no_sort ? 4 : 5));
            over(*c);
            list(c->entities, [&](const ExtrusionEntity *one) { part(*one); });
        } else if (const auto *l = dynamic_cast<const ExtrusionLoop *>(&e)) put(int32_t(3)), lines(l->paths);
        else if (const auto *m = dynamic_cast<const ExtrusionMultiPath *>(&e)) put(int32_t(2)), lines(m->paths);
        else put(int32_t(e.can_reverse())), line(static_cast<const ExtrusionPath &>(e));
    }
    void part(const ExtrusionEntity &e) { part(e, [this](const ExtrusionEntityCollection &) { size(0); }); }
    void change(const WipeTower::ToolChangeResult &c)
    {
        put(c.print_z), put(c.layer_height), text(c.gcode), place(c.start_pos), place(c.end_pos), put(c.priming), put(c.force_travel), size(c.initial_tool), put(int32_t(c.new_tool));
        list(c.wipe_path, [this](const Vec2f &p) { place(p); });
        list(c.extrusions, [this](const WipeTower::Extrusion &e) { place(e.pos), put(e.width); });
    }
};

struct GCodeInRust {
    using Output = GCodeGenerator::GCodeOutputStream;
    using Warn   = std::function<void(bool, const std::string &)>;

    GCodeGenerator &g;
    Print          &print;
    const Warn     &warn;
    FastExport     *e{nullptr};
    // All together, or one copy of an object after the other
    struct Run { const PrintInstance *only; unsigned first; ToolOrdering tools; };
    std::vector<Run> runs;

    ~GCodeInRust() { if (e) fast_export_free(e); }

    static std::string str(FastText t) { return {t.text, t.length}; }
    static void take(void *to, const char *text, size_t length) { static_cast<std::string *>(to)->append(text, length); }

    // The user's own G-code: what `PlaceholderParserIntegration` does
    auto &integration() { return g.m_placeholder_parser_integration; }
    void init_code(const std::vector<Extruder> &nozzles)
    {
        auto        &p = integration();
        const size_t n = p.num_extruders = nozzles.empty() ? 0 : nozzles.back().id() + 1;
        p.output_config.clear();
        const auto out = [&p](const char *key, size_t n) { auto *v = new ConfigOptionFloats(n, 0.); p.output_config.set_key_value(key, v); return v; };
        const auto in  = [&p](const char *key, auto *v) { p.parser.set(key, v); return v; };
        p.opt_e_position = nullptr;
        if (n > 0) {
            p.opt_e_retracted     = out("e_retracted", n);
            p.opt_e_restart_extra = out("e_restart_extra", n);
            if (!print.config().use_relative_e_distances) p.opt_e_position = out("e_position", n);
        }
        p.opt_extruded_volume       = in("extruded_volume", new ConfigOptionFloats(n, 0.));
        p.opt_extruded_weight       = in("extruded_weight", new ConfigOptionFloats(n, 0.));
        p.opt_extruded_volume_total = in("extruded_volume_total", new ConfigOptionFloat(0.));
        p.opt_extruded_weight_total = in("extruded_weight_total", new ConfigOptionFloat(0.));
        p.opt_position              = out("position", 3);
        in("zhop", new ConfigOptionFloat(0.));
    }
    static int32_t code(void *ctx, FastText, FastText text, uint32_t nozzle, const FastVar *vars, size_t count, FastState *s, void *to)
    {
        auto &p = static_cast<GCodeInRust *>(ctx)->integration();
        try {
            DynamicConfig config;
            for (const FastVar *v = vars; v != vars + count; ++v)
                config.set_key_value(str(v->name), v->kind == 0 ? static_cast<ConfigOption *>(new ConfigOptionInt(int(v->value))) : v->kind == 1 ? static_cast<ConfigOption *>(new ConfigOptionFloat(v->value)) : new ConfigOptionInts(v->count, int(v->value)));
            p.opt_position->values.assign(s->at, s->at + 3);
            ConfigOptionFloats *each[5] = {p.opt_e_retracted, p.opt_e_restart_extra, p.opt_e_position, p.opt_extruded_volume, p.opt_extruded_weight};
            double              all[2]  = {};
            for (size_t k = 0; k < 5; ++k)
                if (each[k] && s->count > 0) {
                    each[k]->values.resize(s->count);
                    for (size_t i = 0; i < s->count; ++i) {
                        each[k]->values[i] = s->nozzles[i][k];
                        if (k > 2) all[k - 3] += s->nozzles[i][k];
                    }
                }
            p.opt_extruded_volume_total->value = all[0], p.opt_extruded_weight_total->value = all[1];
            const std::string out = p.parser.process(str(text), nozzle, &config, &p.output_config, &p.context);
            const auto check = [](const char *name, const ConfigOptionFloats *v, size_t n) {
                if (v && v->values.size() != n) throw Slic3r::RuntimeError(std::string("\"") + name + "\" output variable must not be resized by the script.");
            };
            check("position", p.opt_position, 3);
            if (s->count > 0) {
                const char *names[3] = {"e_retracted", "e_restart_extra", "e_position"};
                for (int k : {2, 0, 1}) check(names[k], each[k], s->count);
                for (size_t k = 0; k < 3; ++k)
                    for (size_t i = 0; each[k] && i < s->count; ++i) s->nozzles[i][k] = each[k]->values[i];
            }
            std::copy(p.opt_position->values.begin(), p.opt_position->values.end(), s->at);
            fast_give(to, out.data(), out.size());
            return 1;
        } catch (std::runtime_error &err) {
            fast_give(to, err.what(), std::strlen(err.what()));
            return 0;
        }
    }
    static void failed(void *ctx, FastText name, FastText why) { static_cast<GCodeInRust *>(ctx)->integration().failed_templates.emplace(str(name), str(why)); }
    static void set(void *ctx, FastText name, int32_t value) { static_cast<GCodeInRust *>(ctx)->integration().parser.set(str(name), value); }
    static void tell(void *ctx, int32_t critical, FastText text) { static_cast<GCodeInRust *>(ctx)->warn(critical != 0, str(text)); }

    // The print
    void pack()
    {
        const PrintConfig &c = print.config();
        Bytes              b;
        b.settings(g.config());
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
        b.list(g.m_writer.extruder_ids(), number);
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
        const FastHost host{this, code, failed, set, tell};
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
        std::string wrong;
        if (!fast_export_ready(e, take, &wrong)) throw Slic3r::SlicingError(wrong);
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

    // `replace`: once the user's replacements are for it
    struct Writes { Output &file; };
    static void write(void *ctx, int32_t replace, const char *text, size_t length)
    {
        Output &file = static_cast<Writes *>(ctx)->file;
        if (replace) file.find_replace_enable(); else file.find_replace_supress();
        file.write(std::string(text, length));
    }
    void layers(size_t run, size_t count, Output &file)
    {
        const bool ahead = g.m_pressure_equalizer != nullptr;
        size_t     next  = 0;
        const auto mode  = tbb::filter_mode::serial_in_order;
        const auto fit   = tbb::make_filter<void, size_t>(tbb::filter_mode::serial_in_order, [&](tbb::flow_control &fc) -> size_t {
            // With pressure there is one more, to get the last layer out.
            if (next == count + ahead) { fc.stop(); return 0; }
            if (next < count) {
                stop();
                fast_export_fit(e, run, next);
            }
            return next++;
        });
        const auto generate = tbb::make_filter<size_t, LayerResult>(mode, [&](size_t k) -> LayerResult {
            if (k == count) return LayerResult::make_nop_layer_result();
            stop();
            FastMade    made;
            std::string text;
            if (!fast_export_layer(e, run, k, &made, take, &text)) throw Slic3r::RuntimeError(text);
            return {std::move(text), made.id, made.spiral != 0, made.flush != 0, false};
        });
        const auto spiral = tbb::make_filter<LayerResult, LayerResult>(mode, [&](LayerResult in) -> LayerResult {
            if (in.nop_layer_result) return in;
            g.m_spiral_vase->enable(in.spiral_vase_enable);
            const bool last = in.layer_id == count - 1;
            return {g.m_spiral_vase->process_layer(std::move(in.gcode), last), in.layer_id, in.spiral_vase_enable, in.cooling_buffer_flush};
        });
        const auto pressure = tbb::make_filter<LayerResult, LayerResult>(mode, [&](LayerResult in) -> LayerResult { return g.m_pressure_equalizer->process_layer(std::move(in)); });
        const auto cooling  = tbb::make_filter<LayerResult, std::string>(mode, [&](LayerResult in) -> std::string {
            return in.nop_layer_result ? in.gcode : g.m_cooling_buffer->process_layer(std::move(in.gcode), in.layer_id, in.cooling_buffer_flush);
        });
        const auto replace = tbb::make_filter<std::string, std::string>(mode, [&](std::string s) -> std::string { return g.m_find_replace->process_layer(std::move(s)); });
        const auto output  = tbb::make_filter<std::string, void>(mode, [&](std::string s) { file.write(s); });
        tbb::filter<void, LayerResult> first = fit & generate;
        if (g.m_spiral_vase) first = first & spiral;
        if (g.m_pressure_equalizer) first = first & pressure;
        tbb::filter<LayerResult, std::string> then = cooling;
        if (g.m_find_replace) then = then & replace;
        TBBLocalesSetter locales_setter;
        file.find_replace_supress();
        tbb::parallel_pipeline(12, first & then & output);
    }

    static const std::string &tag(GCodeProcessor::ETags t) { return GCodeProcessor::reserved_tag(t); }
    static std::string price(const std::string &mask, double v)
    {
        char buf[256];
        std::snprintf(buf, sizeof(buf), mask.c_str(), v);
        return buf;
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
    void go(Output &file, ThumbnailsGeneratorCallback thumbnail_cb)
    {
        const PrintConfig &c      = print.config();
        const bool         binary = print.full_print_config().option<ConfigOptionBool>("binary_gcode")->value;
        auto              &data   = g.m_processor.get_binary_data();
        std::string        by;
        if (const char *extras = boost::nowide::getenv("SLIC3R_PREPARED_BY_INFO")) by = extras;
        const auto pictures = [&](const auto &make) {
            auto [thumbnails, errors] = GCodeThumbnails::make_and_check_thumbnail_list(print.full_print_config());
            if (errors != enum_bitmask<ThumbnailError>()) throw Slic3r::ExportError(format("Invalid thumbnails value:") + GCodeThumbnails::get_error_string(errors));
            if (!thumbnails.empty()) make(thumbnails);
        };
        if (binary) {
            pictures([&](auto &list) { GCodeThumbnails::generate_binary_thumbnails(thumbnail_cb, data.thumbnails, list, stop); });
            auto &about = data.file_metadata.raw_data;
            about.emplace_back("Producer", std::string(SLIC3R_APP_NAME) + " " + std::string(SLIC3R_VERSION));
            about.emplace_back("Produced on", when.empty() ? Utils::utc_timestamp() : when);
            if (!by.empty()) about.emplace_back("Prepared by", by);
            auto &all = data.slicer_metadata.raw_data;
            GCodeGenerator::encode_full_config(print, all);
            for (const std::string key : {"printer_model", "filament_type", "filament_abrasive", "nozzle_diameter", "nozzle_high_flow", "bed_temperature", "brim_width", "fill_density", "layer_height", "temperature", "ironing", "support_material", "extruder_colour"})
                if (const auto it = std::lower_bound(all.begin(), all.end(), key, [](const auto &a, const std::string &k) { return a.first < k; }); it != all.end() && it->first == key)
                    data.printer_metadata.raw_data.emplace_back(*it);
        }
        // `init_gcode_processor`
        g.m_silent_time_estimator_enabled = (c.gcode_flavor == gcfMarlinLegacy || c.gcode_flavor == gcfMarlinFirmware) && c.silent_mode;
        g.m_processor.reset();
        g.m_processor.initialize_result_moves();
        g.m_processor.apply_config(c);
        g.m_processor.enable_stealth_time_estimator(g.m_silent_time_estimator_enabled);
        if (!c.gcode_substitutions.values.empty()) {
            g.m_find_replace = make_unique<GCodeFindReplace>(c);
            file.set_find_replace(g.m_find_replace.get(), false);
        }
        stop();
        g.apply_print_config(c);
        if (c.spiral_vase.value) g.m_spiral_vase = make_unique<SpiralVase>(c);
        if (c.max_volumetric_extrusion_rate_slope_positive.value > 0 || c.max_volumetric_extrusion_rate_slope_negative.value > 0) g.m_pressure_equalizer = make_unique<PressureEqualizer>(c);
        if (!binary) {
            file.write("; " + Slic3r::header_slic3r_generated() + "\n");
            if (!by.empty()) file.write("; prepared by " + by + "\n");
            file.write("\n");
            pictures([&](auto &list) { GCodeThumbnails::export_thumbnails_to_file(thumbnail_cb, list, [&file](const char *sz) { file.write(sz); }, stop); });
        }
        plan();
        const ToolOrdering &tools = runs.front().tools;
        const bool          tower = !runs.front().only && print.has_wipe_tower() && tools.has_wipe_tower();
        unsigned            count = unsigned(const_cast<ToolOrdering &>(tools).layer_tools().size());
        if (c.complete_objects) {
            count = 0;
            for (const PrintObject *o : print.objects()) {
                std::set<coordf_t> zs;
                for (const Layer *l : o->layers()) zs.insert(l->print_z);
                for (const Layer *l : o->support_layers()) zs.insert(l->print_z);
                count += unsigned(o->instances().size() * zs.size());
            }
        }
        g.set_extruders(c.complete_objects ? print.extruders() : tools.all_extruders());
        g.m_cooling_buffer = make_unique<CoolingBuffer>(g);
        g.m_cooling_buffer->set_current_extruder(runs.front().first);
        g.m_label_objects.init(print.objects(), c.gcode_label_objects, c.gcode_flavor);

        // What the user's own G-code can ask for
        auto &p  = integration();
        p.parser = print.placeholder_parser();
        p.parser.update_timestamp();
        p.context.rng           = std::mt19937(std::chrono::high_resolution_clock::now().time_since_epoch().count());
        p.context.global_config = std::make_unique<DynamicConfig>();
        placeholders(p.parser.config_writable());
        init_code(g.m_writer.extruders());
        for (const char *key : {"initial_tool", "initial_extruder", "current_extruder"}) p.parser.set(key, runs.front().first);
        p.parser.set("total_layer_count", count);
        p.parser.set("current_object_idx", 0);
        p.parser.set("has_wipe_tower", tower);
        p.parser.set("has_single_extruder_multi_material_priming", tower && c.single_extruder_multi_material_priming);
        p.parser.set("total_toolchanges", tools.toolchanges_count());
        const auto box = [&p](const std::string &name, BoundingBoxf b, bool zero) {
            if (zero && !b.defined) b.min = b.max = Vec2d::Zero();
            const Vec2d size = b.size();
            p.parser.set(name + "_min", new ConfigOptionFloats({b.min.x(), b.min.y()}));
            p.parser.set(name + "_max", new ConfigOptionFloats({b.max.x(), b.max.y()}));
            p.parser.set(name + "_size", new ConfigOptionFloats({size.x(), size.y()}));
        };
        box("print_bed", BoundingBoxf(c.bed_shape.values), true);
        auto hull = std::make_unique<ConfigOptionPoints>();
        for (const Point &pt : print.first_layer_convex_hull().points) hull->values.emplace_back(unscale(pt));
        box("first_layer_print", BoundingBoxf(hull->values), false);
        p.parser.set("first_layer_print_convex_hull", hull.release());
        p.parser.set("num_extruders", int(c.nozzle_diameter.values.size()));
        std::vector<unsigned char> used(std::max(size_t(255), c.nozzle_diameter.size()), 0);
        for (unsigned i : tools.all_extruders()) used[i] = true;
        p.parser.set("is_extruder_used", new ConfigOptionBools(used));

        g.m_seam_placer.init(print.objects(), Seams::Placer::get_params(print.full_print_config()), stop);
        stop();
        pack();
        Writes to{file};
        fast_export_begin(e, count, write, &to);
        std::string wrong;
        for (size_t i = 0; i < runs.size(); ++i) {
            stop();
            const int32_t n = fast_export_start(e, i, write, &to, take, &wrong);
            if (n < 0) throw Slic3r::RuntimeError(wrong);
            if (runs[i].only) {
                double at[3];
                fast_export_at(e, at);
                g.m_cooling_buffer->reset(Vec3d(at[0], at[1], at[2]));
                g.m_cooling_buffer->set_current_extruder(runs[i].first);
            } else if (tower && n > 0 && c.single_extruder_multi_material_priming)
                g.m_cooling_buffer->set_current_extruder(tools.all_extruders().back());
            layers(i, n, file);
        }
        FastTotals sum;
        if (!fast_export_end(e, !binary, &sum, write, &to, take, &wrong)) throw Slic3r::RuntimeError(wrong);
        file.find_replace_supress();

        // `update_print_stats_and_format_filament_stats`
        PrintStatistics &s = const_cast<PrintStatistics &>(print.print_statistics());
        s.clear();
        s.total_toolchanges   = runs.back().tools.toolchanges_count();
        s.initial_extruder_id = runs.back().first;
        s.total_used_filament = sum.filament, s.total_extruded_volume = sum.volume, s.total_weight = sum.weight, s.total_cost = sum.cost;
        s.total_wipe_tower_filament = sum.tower_filament, s.total_wipe_tower_filament_weight = sum.tower_weight, s.total_wipe_tower_cost = sum.tower_cost;
        std::vector<std::string> types;
        for (const Extruder &x : g.m_writer.extruders()) s.printing_extruders.emplace_back(x.id()), types.emplace_back(c.filament_type.get_at(x.id()));
        s.initial_filament_type = c.filament_type.get_at(s.initial_extruder_id);
        std::sort(types.begin(), types.end());
        for (const std::string &t : types) s.printing_filament_types += (&t == types.data() ? "" : ",") + t;

        if (binary) {
            std::string json;
            fast_export_json(e, take, &json);
            data.printer_metadata.raw_data.emplace_back("max_layer_z", price("%.2lf", sum.highest));
            data.printer_metadata.raw_data.emplace_back("objects_info", json);
        } else {
            file.write("\n");
            file.write(price(PrintStatistics::TotalFilamentUsedGValueMask, s.total_weight));
            file.write(price(PrintStatistics::TotalFilamentCostValueMask, s.total_cost));
            file.write(price(PrintStatistics::TotalFilamentUsedWipeTowerValueMask, s.total_wipe_tower_filament_weight));
            if (s.total_toolchanges > 0) file.write("; total toolchanges = " + std::to_string(s.total_toolchanges) + "\n");
            file.write(";" + tag(GCodeProcessor::ETags::Estimated_Printing_Time_Placeholder) + "\n");
            std::string config = "\n; prusaslicer_config = begin\n";
            GCodeGenerator::append_full_config(print, config);
            file.write(config + "; prusaslicer_config = end\n");
            // MK2 and MK3, but not MK3.5
            const std::string &model = c.printer_model;
            if (boost::starts_with(model, "MK2") || (boost::starts_with(model, "MK3") && (model.size() == 3 || model[3] != '.'))) {
                std::istringstream lines(c.end_gcode.value);
                for (std::string l; std::getline(lines, l);) {
                    boost::trim(l);
                    if (l == "M84" || boost::starts_with(l, "M84 ") || boost::starts_with(l, "M84;")) { file.write(l + "\n"); break; }
                }
            }
        }
        stop();
    }
    // What only PrusaSlicer's own classes may call
    std::function<void(DynamicConfig &)> placeholders;
    std::function<void()>                stop;
    // To compare with a file from another second
    static inline std::string when;

    // `update_print_estimated_stats`
    static void estimated(const GCodeProcessor &processor, const std::vector<Extruder> &nozzles, PrintStatistics &s)
    {
        const auto &r = processor.get_result().print_statistics;
        s.normal_print_time_seconds   = r.modes[size_t(PrintEstimatedStatistics::ETimeMode::Normal)].time;
        s.silent_print_time_seconds   = r.modes[size_t(PrintEstimatedStatistics::ETimeMode::Stealth)].time;
        s.estimated_normal_print_time = get_time_dhms(s.normal_print_time_seconds);
        s.estimated_silent_print_time = processor.is_stealth_time_estimator_enabled() ? get_time_dhms(s.silent_print_time_seconds) : "N/A";
        // How long, how heavy and how dear that much of each filament is
        const auto sum = [&nozzles](const auto &volumes, double &length, double &weight, double &cost) {
            length = weight = cost = 0.;
            for (const auto &[id, volume] : volumes)
                for (const Extruder &x : nozzles)
                    if (x.id() == id) {
                        const double w = volume * x.filament_density() * 0.001;
                        length += volume / (PI * sqr(0.5 * x.filament_diameter()));
                        weight += w;
                        cost += w * x.filament_cost() * 0.001;
                    }
        };
        sum(r.volumes_per_extruder, s.total_used_filament, s.total_weight, s.total_cost);
        sum(r.flush_per_extruder, s.total_flush_filament, s.total_flush_filament_weight, s.total_flush_cost);
        s.total_extruded_volume = 0.;
        for (const auto &v : r.volumes_per_extruder) s.total_extruded_volume += v.second;
        s.filament_stats = r.volumes_per_extruder, s.flush_stats = r.flush_per_extruder, s.wipe_tower_stats = r.wipe_tower_per_extruder;
    }
    // `validate_custom_gcode`
    void look_for_tags() const
    {
        constexpr size_t   most = 5;
        const GCodeConfig &c    = print.config();
        std::vector<std::pair<std::string, std::string>> all{{_u8L("Start G-code"), c.start_gcode.value}, {_u8L("End G-code"), c.end_gcode.value},
            {_u8L("Before layer change G-code"), c.before_layer_gcode.value}, {_u8L("After layer change G-code"), c.layer_gcode.value}, {_u8L("Tool change G-code"), c.toolchange_gcode.value},
            {_u8L("Between objects G-code (for sequential printing)"), c.between_objects_gcode.value}, {_u8L("Color Change G-code"), c.color_change_gcode.value},
            {_u8L("Pause Print G-code"), c.pause_print_gcode.value}, {_u8L("Template Custom G-code"), c.template_custom_gcode.value}};
        for (const std::string &s : c.start_filament_gcode.values) all.emplace_back(_u8L("Filament Start G-code"), s);
        for (const std::string &s : c.end_filament_gcode.values) all.emplace_back(_u8L("Filament End G-code"), s);
        for (const CustomGCode::Item &i : print.model().custom_gcode_per_print_z().gcodes) all.emplace_back(_u8L("Custom G-code"), i.extra);
        std::string report;
        size_t      count = 0;
        for (const auto &[name, code] : all) {
            std::vector<std::string> tags;
            if (count == most || !GCodeProcessor::contains_reserved_tags(code, most, tags)) continue;
            for (const std::string &t : tags)
                if (count < most) report += name + ": \"" + t + "\"\n", ++count;
        }
        if (count > 0) warn(false, _u8L("In the custom G-code were found reserved keywords:") + "\n" + report + _u8L("This may cause problems in g-code visualization and printing time estimation."));
    }
    static void whole(GCodeGenerator &g, Print &print, const std::string &path, GCodeProcessorResult *result, ThumbnailsGeneratorCallback thumbnail_cb, const Warn &warn, const std::function<void(DynamicConfig &)> &placeholders, const std::function<void()> &stop)
    {
        CNumericLocalesSetter locales_setter;
        GCodeInRust           r{g, print, warn};
        r.placeholders = placeholders, r.stop = stop;
        r.look_for_tags();
        boost::nowide::remove(path.c_str());
        const std::string tmp = path + ".tmp";
        g.m_processor.initialize(tmp);
        g.m_processor.set_print(&print);
        g.m_processor.get_binary_data() = bgcode::binarize::BinaryData();
        Output file(boost::nowide::fopen(tmp.c_str(), "wb"), g.m_processor);
        if (!file.is_open()) throw Slic3r::RuntimeError("G-code export to " + path + " failed.\nCannot open the file for writing.\n");
        try {
            r.go(file, thumbnail_cb);
            file.flush();
            if (file.is_error()) throw Slic3r::RuntimeError("G-code export to " + path + " failed\nIs the disk full?\n");
        } catch (std::exception &) {
            file.close();
            boost::nowide::remove(tmp.c_str());
            throw;
        }
        file.close();
        if (const auto &failed = r.integration().failed_templates; !failed.empty()) {
            std::string msg = "G-code export to " + path + " failed due to invalid custom G-code sections:\n\n";
            for (const auto &[name, why] : failed) msg += name + "\n" + why + "\n";
            throw Slic3r::PlaceholderParserError(msg + "\nPlease inspect the file " + tmp + " for error messages enclosed between\n        !!!!! Failed to process the custom G-code template ...\nand\n"
                "        !!!!! End of an error report for the custom G-code template ...\nfor all macro processing errors.");
        }
        g.m_processor.finalize(true);
        estimated(g.m_processor, g.m_writer.extruders(), const_cast<PrintStatistics &>(print.print_statistics()));
        if (result != nullptr) {
            *result          = std::move(g.m_processor.extract_result());
            result->filename = path;
        }
        if (rename_file(tmp, path)) throw Slic3r::RuntimeError("Failed to rename the output G-code file from " + tmp + " to " + path + "\nIs " + tmp + " locked?\n");
    }
};

#ifdef COMPARE
// A file without the line that says when it was made
static std::string read(const std::string &path)
{
    std::string out;
    std::FILE  *f = boost::nowide::fopen(path.c_str(), "rb");
    char        buf[65536];
    while (const size_t n = std::fread(buf, 1, sizeof(buf), f)) out.append(buf, n);
    std::fclose(f);
    return boost::starts_with(out, "; generated by") ? out.substr(out.find('\n')) : out;
}
#endif

void GCodeGenerator::do_export(Print *print, const char *path, GCodeProcessorResult *result, ThumbnailsGeneratorCallback thumbnail_cb)
{
    const auto placeholders = [print](DynamicConfig &c) { print->update_object_placeholders(c, ".gcode"); };
    const auto stop = [print] { print->throw_if_canceled(); };
#ifdef COMPARE
    this->old_do_export(print, path, result, thumbnail_cb);
    // This step is done, so it takes no more warnings.
    const std::string other = std::string(path) + ".new";
    for (const auto &[key, value] : m_processor.get_binary_data().file_metadata.raw_data)
        if (key == "Produced on") GCodeInRust::when = value;
    GCodeGenerator    now(print);
    GCodeInRust::whole(now, *print, other, nullptr, thumbnail_cb, [](bool, const std::string &) {}, placeholders, stop);
    const std::string a = read(path), b = read(other);
    if (a == b || !std::getenv("TEXT")) boost::nowide::remove(other.c_str());
    check("G-code", a, b);
#else
    {
        const PrintStateBase::StateWithTimeStamp state = print->step_state_with_timestamp(psGCodeExport);
        if (!state.enabled || (state.is_done() && boost::filesystem::exists(boost::filesystem::path(path)))) return;
    }
    print->set_started(psGCodeExport);
    const auto warn = [print](bool critical, const std::string &text) { print->active_step_add_warning(critical ? PrintStateBase::WarningLevel::CRITICAL : PrintStateBase::WarningLevel::NON_CRITICAL, text); };
    GCodeInRust::whole(*this, *print, path, result, thumbnail_cb, warn, placeholders, stop);
    print->set_done(psGCodeExport);
#endif
}

} // namespace Slic3r
