// How long a print takes and what it uses, which is in Rust now: see crates/prusa-fast/src/estimate.rs. This stands for GCodeProcessor.
#include "in_rust.h"

#include <cstdio>

#include "libslic3r/GCode/GCodeProcessor.hpp"
#include "libslic3r/GCode/GCodeWriter.hpp"
#include "libslic3r/I18N.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/Utils.hpp"
#include "libslic3r/format.hpp"
#ifdef COMPARE
#include "estimate_old.h"
#endif

namespace Slic3r {

const std::vector<std::string> GCodeProcessor::Reserved_Tags = {"TYPE:", "WIPE_START", "WIPE_END", "HEIGHT:", "WIDTH:", "LAYER_CHANGE", "COLOR_CHANGE", "PAUSE_PRINT", "CUSTOM_GCODE",
    "_GP_FIRST_LINE_M73_PLACEHOLDER", "_GP_LAST_LINE_M73_PLACEHOLDER", "_GP_ESTIMATED_PRINTING_TIME_PLACEHOLDER"};
const std::vector<std::string> GCodeProcessor::Custom_Tags = {"FLUSH_START", "FLUSH_END", "EXCLUDE_E_START", "EXCLUDE_E_END"};
const float                    GCodeProcessor::Wipe_Width = 0.05f, GCodeProcessor::Wipe_Height = 0.05f;
unsigned int                   GCodeProcessor::s_result_id = 0;
bgcode::binarize::BinarizerConfig GCodeProcessor::s_binarizer_config{
    {bgcode::core::ECompressionType::None, bgcode::core::ECompressionType::None, bgcode::core::ECompressionType::Deflate, bgcode::core::ECompressionType::Deflate, bgcode::core::ECompressionType::Heatshrink_12_4},
    bgcode::core::EGCodeEncodingType::MeatPackComments, bgcode::core::EMetadataEncodingType::INI, bgcode::core::EChecksumType::CRC32};

GCodeProcessor::GCodeProcessor() : m_options_z_corrector(m_result) {}
void GCodeProcessorResult::reset()
{
    const std::string file = filename;
    *this                  = GCodeProcessorResult();
    filename               = file;
}
void GCodeProcessor::reset()
{
    m_rust.reset();
    m_result.reset();
}
void GCodeProcessor::initialize(const std::string &file) { m_result.filename = file; }

namespace {
struct Rust {
    FastEstimating            how{};
    std::vector<FastFilament> nozzles;
    std::vector<float>        loads, unloads;
    FastEstimate             *all = nullptr;
#ifdef COMPARE
    const PrintConfig    *config;
    std::shared_ptr<void> old;
#endif
    ~Rust() { if (all) fast_estimate_free(all); }
};
}

void GCodeProcessor::apply_config(const PrintConfig &c)
{
    auto rust = std::make_shared<Rust>();
    m_rust    = rust;
    m_binarizer.set_enabled(c.binary_gcode);
    m_result.is_binary_file   = c.binary_gcode;
    m_result.extruders_count  = c.nozzle_diameter.values.size();
    m_flavor                  = c.gcode_flavor;
    const bool xl             = is_XL_printer(c);
    m_result.backtrace_enabled = xl;
    for (size_t i = 0; i < m_result.extruders_count; ++i) {
        const Vec2f offset = c.extruder_offset.get_at(i).cast<float>();
        rust->nozzles.push_back({float(c.filament_diameter.get_at(i)), float(c.filament_density.get_at(i)), float(c.filament_cost.get_at(i)), {offset.x(), offset.y()},
            c.temperature.get_at(i), c.first_layer_temperature.get_at(i)});
    }
    for (double v : c.filament_load_time.values) rust->loads.push_back(float(v));
    for (double v : c.filament_unload_time.values) rust->unloads.push_back(float(v));

    MachineEnvelopeConfig m;
    if ((m_flavor == gcfMarlinLegacy || m_flavor == gcfMarlinFirmware || m_flavor == gcfRepRapFirmware || m_flavor == gcfKlipper) && c.machine_limits_usage.value != MachineLimitsUsage::Ignore) {
        m = reinterpret_cast<const MachineEnvelopeConfig &>(c);
        // Legacy Marlin and Klipper know no acceleration of their own for travel.
        if (m_flavor == gcfMarlinLegacy || m_flavor == gcfKlipper) m.machine_max_acceleration_travel = m.machine_max_acceleration_extruding;
        // These are in M203 of RepRapFirmware, which is not written.
        if (m_flavor == gcfRepRapFirmware)
            for (ConfigOptionFloats *o : {&m.machine_min_travel_rate, &m.machine_min_extruding_rate}) o->values.assign(o->size(), 0.);
    }
    const auto limit = [](const ConfigOptionFloats &o) {
        FastLimit l{{}, int32_t(std::min<size_t>(2, o.values.size()))};
        for (int i = 0; i < l.count; ++i) l.v[i] = float(o.values[i]);
        return l;
    };
    FastEstimating &how = rust->how;
    how.limits          = {{limit(m.machine_max_feedrate_x), limit(m.machine_max_feedrate_y), limit(m.machine_max_feedrate_z), limit(m.machine_max_feedrate_e)},
        {limit(m.machine_max_acceleration_x), limit(m.machine_max_acceleration_y), limit(m.machine_max_acceleration_z), limit(m.machine_max_acceleration_e)},
        {limit(m.machine_max_jerk_x), limit(m.machine_max_jerk_y), limit(m.machine_max_jerk_z), limit(m.machine_max_jerk_e)},
        limit(m.machine_max_junction_deviation), limit(m.machine_min_extruding_rate), limit(m.machine_min_travel_rate),
        limit(m.machine_max_acceleration_extruding), limit(m.machine_max_acceleration_retracting), limit(m.machine_max_acceleration_travel)};
    if (!GCodeWriter::supports_separate_travel_acceleration(c.gcode_flavor.value) || c.machine_limits_usage.value != MachineLimitsUsage::EmitToGCode) how.limits.travel.count = 0;
    how.flavor       = m_flavor;
    const std::string axis = get_extrusion_axis(c);
    how.filament     = axis.empty() ? 0 : axis[0];
    how.relative     = c.use_relative_e_distances.value;
    how.xl           = xl;
    how.remaining    = c.remaining_times.value;
    how.volumetric   = c.use_volumetric_e.value;
    if (c.single_extruder_multi_material && m_result.extruders_count > 1 && c.wipe_tower) {
        how.parking = float(c.parking_pos_retraction.value);
        how.loading = float(c.extra_loading_move.value);
    }
    how.compensation = c.used_filament_compensation.value;
    if (const auto *o = c.option<ConfigOptionFloatOrPercent>("first_layer_height")) how.first_height = std::abs(o->value);
    if (const auto *o = c.option<ConfigOptionFloat>("z_offset")) how.z_offset = o->value;
#ifdef COMPARE
    rust->config = &c;
#endif
}

void GCodeProcessor::enable_stealth_time_estimator(bool enabled)
{
    m_time_processor.machines[size_t(PrintEstimatedStatistics::ETimeMode::Stealth)].enabled = enabled;
    Rust &r      = *static_cast<Rust *>(m_rust.get());
    r.how.silent = enabled;
    r.all        = fast_estimate_new(&r.how, r.nozzles.data(), r.nozzles.size(), r.loads.data(), r.loads.size(), r.unloads.data(), r.unloads.size());
#ifdef COMPARE
    r.old = old_estimate(*r.config, enabled);
#endif
}

void GCodeProcessor::process_buffer(const std::string &text)
{
    Rust &r = *static_cast<Rust *>(m_rust.get());
    fast_estimate(r.all, text.data(), text.size());
#ifdef COMPARE
    old_estimate_feed(r.old.get(), text);
#endif
}

static std::string content(const std::string &path)
{
    std::string out;
    std::FILE  *f = std::fopen(path.c_str(), "rb");
    if (!f) throw RuntimeError("GCode processor post process export failed.\nCannot open file for reading.\n");
    char buffer[1 << 16];
    for (size_t n; (n = std::fread(buffer, 1, sizeof buffer, f)) > 0;) out.append(buffer, n);
    std::fclose(f);
    return out;
}

void GCodeProcessor::finalize(bool)
{
    Rust &r = *static_cast<Rust *>(m_rust.get());
    struct End {
        std::string           text, wrong;
        GCodeProcessorResult *to;
        double                first_layers[2];
        std::vector<double>   filament[4];
        double                grams, cost;
    } end{.to = &m_result};
    std::string was = content(m_result.filename);
#ifdef COMPARE
    const std::string file = m_result.filename + ".old";
    { std::FILE *f = std::fopen(file.c_str(), "wb"); std::fwrite(was.data(), 1, was.size(), f), std::fclose(f); }
    const OldDone     done = old_estimate_end(r.old.get(), file, m_print, get_binary_data());
    const std::string old  = content(file);
    std::remove(file.c_str());
#endif
    const auto take  = [](void *to, const char *text, size_t length) { static_cast<End *>(to)->text.append(text, length); };
    const auto wrong = [](void *to, const char *text, size_t length) { static_cast<End *>(to)->wrong.append(text, length); };
    const auto rest  = [](void *to, const FastDone *d) {
        End                      &e = *static_cast<End *>(to);
        PrintEstimatedStatistics &s = e.to->print_statistics;
        const size_t              n = e.to->extruders_count;
        for (int k = 0; k < 2; ++k) s.modes[k].time = float(d->times[k]), e.first_layers[k] = d->first_layers[k];
        for (size_t k = 0; k < n; ++k) {
            if (d->used[k] >= 0) s.volumes_per_extruder[k] = d->used[k];
            if (d->tower[k] >= 0) s.wipe_tower_per_extruder[k] = d->tower[k];
            if (d->flush[k] >= 0) s.flush_per_extruder[k] = d->flush[k];
        }
        for (int i = 0; i < 4; ++i) e.filament[i].assign(d->filament[i], d->filament[i] + n);
        e.grams = d->grams, e.cost = d->cost;
        e.to->moves.reserve(d->move_count);
        for (const FastMove *m = d->moves; m != d->moves + d->move_count; ++m) {
            GCodeProcessorResult::MoveVertex &v = e.to->moves.emplace_back();
            v.type = EMoveType(m->kind), v.extrusion_role = GCodeExtrusionRole(m->role), v.extruder_id = m->nozzle;
            v.position = Vec3f(m->to[0], m->to[1], m->to[2]), v.width = m->width, v.height = m->height, v.feedrate = m->speed, v.time[0] = m->time, v.layer_id = m->layer;
        }
    };
    m_result.moves.clear();
    fast_estimate_end(r.all, was.data(), was.size(), take, wrong, rest, &end);
    std::string().swap(was);
    if (!end.wrong.empty() && m_print)
        m_print->active_step_add_warning(PrintStateBase::WarningLevel::CRITICAL,
            _u8L("GCode Post-Processor encountered an invalid toolchange, maybe from a custom gcode:") + "\n> " + end.wrong + _u8L("Generated M104 lines may be incorrect."));

    const std::string path = m_result.filename;
    std::FILE        *f    = std::fopen(path.c_str(), "wb");
    if (!f) throw RuntimeError("GCode processor post process export failed.\nCannot open file for writing.\n");
    bool fine = true;
    if (m_binarizer.is_enabled()) {
        const auto list = [](const std::vector<double> &values) {
            std::string out;
            char        buffer[1024];
            for (size_t i = 0; i < values.size(); ++i) std::snprintf(buffer, sizeof buffer, i + 1 < values.size() ? "%.2lf, " : "%.2lf", values[i]), out += buffer;
            return out;
        };
        const PrintStatistics &s   = m_print->print_statistics();
        auto                  &one = m_binarizer.get_binary_data().print_metadata.raw_data, &two = m_binarizer.get_binary_data().printer_metadata.raw_data;
        const std::string      mm = list(end.filament[0]), cm3 = list(end.filament[1]), g = list(end.filament[2]), cost = list(end.filament[3]), tower = list({s.total_wipe_tower_filament_weight});
        one.insert(one.end(), {{PrintStatistics::FilamentUsedMm, mm}, {PrintStatistics::FilamentUsedCm3, cm3}, {PrintStatistics::FilamentUsedG, g}, {PrintStatistics::FilamentCost, cost},
            {PrintStatistics::TotalFilamentUsedG, list({end.grams})}, {PrintStatistics::TotalFilamentCost, list({end.cost})}, {PrintStatistics::TotalFilamentUsedWipeTower, tower}});
        two.insert(two.end(), {{PrintStatistics::FilamentUsedMm, mm}, {PrintStatistics::FilamentUsedG, g}, {PrintStatistics::FilamentCost, cost}, {PrintStatistics::FilamentUsedCm3, cm3},
            {PrintStatistics::TotalFilamentUsedWipeTower, tower}});
        if (s.total_toolchanges > 0)
            for (auto *to : {&one, &two}) to->emplace_back(PrintStatistics::TotalToolchanges, std::to_string(s.total_toolchanges));
        for (int k = 0; k < (is_stealth_time_estimator_enabled() ? 2 : 1); ++k) {
            const std::string mode = k ? "(silent mode)" : "(normal mode)", time = get_time_dhms(m_result.print_statistics.modes[k].time);
            one.emplace_back("estimated printing time " + mode, time);
            one.emplace_back("estimated first layer printing time " + mode, get_time_dhms(float(end.first_layers[k])));
            two.emplace_back("estimated printing time " + mode, time);
        }
        const auto good = bgcode::core::EResult::Success;
        fine            = m_binarizer.initialize(*f, s_binarizer_config) == good && m_binarizer.append_gcode(end.text) == good && m_binarizer.finalize() == good;
    } else
        fine = std::fwrite(end.text.data(), 1, end.text.size(), f) == end.text.size();
    if (std::fclose(f) || !fine) throw RuntimeError("GCode processor post process export failed.\nIs the disk full?");
#ifdef COMPARE
    const std::string now = content(path);
    if (now != old && std::getenv("TEXT")) {
        for (int i = 0; i < 2; ++i) { std::FILE *o = std::fopen((std::getenv("TEXT") + std::string(i ? "/new" : "/old")).c_str(), "wb"); std::fwrite((i ? now : old).data(), 1, (i ? now : old).size(), o), std::fclose(o); }
    }
    check("times and filament in the G-code", old, now);
    // It reads a binary file again, and knows less after it.
    if (!m_binarizer.is_enabled()) {
        const PrintEstimatedStatistics &s = m_result.print_statistics;
        check("times and filament", std::make_tuple(done.times[0], done.times[1], done.used, done.tower, done.flush),
            std::make_tuple(double(s.modes[0].time), is_stealth_time_estimator_enabled() ? double(s.modes[1].time) : 0., s.volumes_per_extruder, s.wipe_tower_per_extruder, s.flush_per_extruder));
    }
#endif
}

bool GCodeProcessor::contains_reserved_tags(const std::string &gcode, unsigned int most, std::vector<std::string> &found)
{
    size_t before = found.size();
    for (size_t at = 0; at < gcode.size() && found.size() - before < std::max(most, 1u);) {
        const size_t      end  = std::min(gcode.find_first_of("\r\n", at), gcode.size());
        const std::string line = gcode.substr(at, end - at);
        at                     = end + 1;
        if (line.size() > 2 && line[0] == ';')
            for (const std::string &tag : Reserved_Tags)
                if (line.compare(1, tag.size(), tag) == 0) { found.push_back(line.substr(1)); break; }
    }
    return found.size() > before;
}

} // namespace Slic3r
