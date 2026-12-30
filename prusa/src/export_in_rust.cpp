// Stands for GCode.cpp of PrusaSlicer and for what it uses: Wipe, SmoothPath, ExtrusionOrder, SeamScarf and WipeTowerIntegration. The work is
// done in crates/prusa-fast/src/export.rs. What is here does what is not in Rust yet: the user's own G-code,
// pictures, the settings at the end of a file, and the threads.
#include <cstring>
#include <map>
#include <optional>
#include <set>
#include <sstream>
#include <vector>
#include <atomic>
#include <functional>
#include <mutex>
#include <set>
#include <thread>
// What the user's own G-code can ask for is only told to PrusaSlicer's own classes.
#define private public
#define protected public
#include "libslic3r/Print.hpp"
#undef private
#undef protected

#include "bytes_in_rust.h"
#include "process_in_rust.h"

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

#ifdef COMPARE
// Runs the same code in Rust, and says what differs.
extern "C" void fast_code_differs(const uint8_t *data, size_t length, FastTakeText take, void *ctx);
bool compare_code(const PlaceholderParser &p, const std::string &text, unsigned nozzle, const DynamicConfig &given, DynamicConfig out, const DynamicConfig &global, const std::function<std::string()> &run, const DynamicConfig &out_now, const DynamicConfig &global_now)
{
    Bytes all;
    all.text(text), all.size(nozzle), all.settings(given, true), all.settings(p.config(), true);
    if (p.external_config()) all.settings(*p.external_config()); else all.size(0);
    all.settings(out, true), all.settings(global, true);
    const auto finish = [&](bool fine, const std::string &made) {
        all.put(fine), all.text(made), all.settings(out_now, true), all.settings(global_now, true);
        std::string wrong;
        fast_code_differs(all.data(), all.s.size(), [](void *to, const char *t, size_t n) { static_cast<std::string *>(to)->append(t, n); }, &wrong);
        if (!wrong.empty()) std::fprintf(stderr, "code: something else\n%s\n%s\n", text.c_str(), wrong.c_str());
        return wrong.empty();
    };
    try { return finish(true, run()); } catch (const std::runtime_error &e) { finish(false, e.what()); throw; }
    // It goes wrong while it writes down what is wrong.
    catch (const std::logic_error &e) { throw std::runtime_error(e.what()); }
}
#endif

struct GCodeInRust {
    using Output = GCodeGenerator::GCodeOutputStream;
    using Warn   = std::function<void(bool, const std::string &)>;

    GCodeGenerator &g;
    Print          &print;
    const Warn     &warn;
    WholeInRust    &whole;
    FastExport     *e{nullptr};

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
            std::string out;
#ifdef COMPARE
            compare_code(p.parser, str(text), nozzle, config, p.output_config, *p.context.global_config, [&] { return out = p.parser.process(str(text), nozzle, &config, &p.output_config, &p.context); }, p.output_config, *p.context.global_config);
#else
            out = p.parser.process(str(text), nozzle, &config, &p.output_config, &p.context);
#endif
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
        const FastHost host{this, code, failed, set, tell};
        std::string    wrong;
        e = fast_whole_export(whole.held, &host, take, &wrong);
        if (!e) throw Slic3r::SlicingError(wrong);
        const FastTold              told  = fast_whole_told(whole.held);
        const bool                  tower = told.tower != 0;
        const unsigned              count = unsigned(told.layers);
        const std::vector<unsigned> tools(told.all, told.all + told.all_count);
        g.set_extruders(std::vector<unsigned>(told.nozzles, told.nozzles + told.nozzle_count));
        g.m_cooling_buffer = make_unique<CoolingBuffer>(g);
        g.m_cooling_buffer->set_current_extruder(told.runs[0][0]);

        // What the user's own G-code can ask for
        auto &p  = integration();
        p.parser = print.placeholder_parser();
        p.parser.update_timestamp();
        p.context.rng           = std::mt19937(std::chrono::high_resolution_clock::now().time_since_epoch().count());
        p.context.global_config = std::make_unique<DynamicConfig>();
        placeholders(p.parser.config_writable());
        init_code(g.m_writer.extruders());
        for (const char *key : {"initial_tool", "initial_extruder", "current_extruder"}) p.parser.set(key, told.runs[0][0]);
        p.parser.set("total_layer_count", count);
        p.parser.set("current_object_idx", 0);
        p.parser.set("has_wipe_tower", tower);
        p.parser.set("has_single_extruder_multi_material_priming", tower && c.single_extruder_multi_material_priming);
        p.parser.set("total_toolchanges", int(told.runs[0][1]));
        const auto box = [&p](const std::string &name, BoundingBoxf b, bool zero) {
            if (zero && !b.defined) b.min = b.max = Vec2d::Zero();
            const Vec2d size = b.size();
            p.parser.set(name + "_min", new ConfigOptionFloats({b.min.x(), b.min.y()}));
            p.parser.set(name + "_max", new ConfigOptionFloats({b.max.x(), b.max.y()}));
            p.parser.set(name + "_size", new ConfigOptionFloats({size.x(), size.y()}));
        };
        box("print_bed", BoundingBoxf(c.bed_shape.values), true);
        auto hull = std::make_unique<ConfigOptionPoints>();
        for (size_t i = 0; i < told.hull_count; ++i) hull->values.emplace_back(unscale(told.hull[i].x, told.hull[i].y));
        box("first_layer_print", BoundingBoxf(hull->values), false);
        p.parser.set("first_layer_print_convex_hull", hull.release());
        p.parser.set("num_extruders", int(c.nozzle_diameter.values.size()));
        std::vector<unsigned char> used(std::max(size_t(255), c.nozzle_diameter.size()), 0);
        for (unsigned i : tools) used[i] = true;
        p.parser.set("is_extruder_used", new ConfigOptionBools(used));

        stop();
        if (!fast_export_ready(e, take, &wrong)) throw Slic3r::SlicingError(wrong);
        Writes to{file};
        fast_export_begin(e, count, write, &to);
        for (size_t i = 0; i < told.run_count; ++i) {
            stop();
            const int32_t n = fast_export_start(e, i, write, &to, take, &wrong);
            if (n < 0) throw Slic3r::RuntimeError(wrong);
            if (c.complete_objects) {
                double at[3];
                fast_export_at(e, at);
                g.m_cooling_buffer->reset(Vec3d(at[0], at[1], at[2]));
                g.m_cooling_buffer->set_current_extruder(told.runs[i][0]);
            } else if (tower && n > 0 && c.single_extruder_multi_material_priming)
                g.m_cooling_buffer->set_current_extruder(tools.back());
            layers(i, n, file);
        }
        FastTotals sum;
        if (!fast_export_end(e, !binary, &sum, write, &to, take, &wrong)) throw Slic3r::RuntimeError(wrong);
        file.find_replace_supress();

        // `update_print_stats_and_format_filament_stats`
        PrintStatistics &s = const_cast<PrintStatistics &>(print.print_statistics());
        s.clear();
        s.total_toolchanges   = int(told.runs[told.run_count - 1][1]);
        s.initial_extruder_id = told.runs[told.run_count - 1][0];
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
    static void make(GCodeGenerator &g, Print &print, WholeInRust &whole, const std::string &path, GCodeProcessorResult *result, ThumbnailsGeneratorCallback thumbnail_cb, const Warn &warn, const std::function<void(DynamicConfig &)> &placeholders, const std::function<void()> &stop)
    {
        CNumericLocalesSetter locales_setter;
        GCodeInRust           r{g, print, warn, whole};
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

static void nothing(bool, const std::string &) {}
static void export_in_rust(GCodeGenerator &g, Print &print, WholeInRust &whole, const std::string &path, GCodeProcessorResult *result, ThumbnailsGeneratorCallback thumbnail_cb)
{
    GCodeInRust::make(g, print, whole, path, result, thumbnail_cb, nothing, [&print](DynamicConfig &c) { print.update_object_placeholders(c, ".gcode"); }, [&print] { print.throw_if_canceled(); });
}

#ifdef COMPARE
FastExport *packed(GCodeGenerator &old, Print &print, const FastHost &host);

void GCodeGenerator::do_export(Print *print, const char *path, GCodeProcessorResult *result, ThumbnailsGeneratorCallback thumbnail_cb)
{
    this->old_do_export(print, path, result, thumbnail_cb);
    // This step is done, so it takes no more warnings.
    const std::string other = std::string(path) + ".new";
    for (const auto &[key, value] : m_processor.get_binary_data().file_metadata.raw_data)
        if (key == "Produced on") GCodeInRust::when = value;
    {
        // What both are to write
        GCodeInRust::Warn warn = nothing;
        WholeInRust       whole(*print);
        GCodeInRust       r{*this, *print, warn, whole};
        const FastHost    host{&r, GCodeInRust::code, GCodeInRust::failed, GCodeInRust::set, GCodeInRust::tell};
        FastExport       *was = packed(*this, *print, host), *now = nullptr;
        std::string       where;
        now = fast_whole_export(whole.held, &host, GCodeInRust::take, &where);
        if (!now) throw Slic3r::SlicingError(where);
        const int32_t     not_same = fast_export_differs(was, now, GCodeInRust::take, &where);
        if (not_same && std::getenv("TELL")) std::fprintf(stderr, "%s\n", where.c_str());
        check("whole print", 0, not_same);
        fast_export_free(was), fast_export_free(now);
    }
    GCodeGenerator now(print);
    WholeInRust    whole(*print);
    export_in_rust(now, *print, whole, other, nullptr, thumbnail_cb);
    const std::string a = read(path), b = read(other);
    if (a == b || !std::getenv("TEXT")) boost::nowide::remove(other.c_str());
    check("G-code", a, b);
}
#endif

void export_in_rust(Print &print, WholeInRust &whole, const std::string &path, GCodeProcessorResult &result)
{
    print.set_status(90, "");
    GCodeGenerator g(&print);
    export_in_rust(g, print, whole, path, &result, [](const ThumbnailsParams &) { return ThumbnailsList(); });
}

} // namespace Slic3r
