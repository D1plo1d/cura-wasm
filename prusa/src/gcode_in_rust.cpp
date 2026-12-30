// Stands for the files of PrusaSlicer that change G-code once it is written, which are in Rust now
#include "in_rust.h"

#include "libslic3r/GCode.hpp"
#include "libslic3r/GCode/CoolingBuffer.hpp"
#include "libslic3r/GCode/FindReplace.hpp"
#include "libslic3r/GCode/PressureEqualizer.hpp"
#include "libslic3r/GCode/SpiralVase.hpp"
#ifdef COMPARE
#include <boost/algorithm/string/predicate.hpp>
#include <boost/algorithm/string/replace.hpp>
#include <boost/log/trivial.hpp>
#include <charconv>
#include <fast_float.h>
#include <map>
#include <mutex>
#include "libslic3r/Extruder.hpp"
#include "libslic3r/Geometry/ArcWelder.hpp"
// The old ones, under other names and with nothing hidden
#define private public
#define CoolingBuffer OldCoolingBuffer
#undef slic3r_CoolingBuffer_hpp_
#include "libslic3r/GCode/CoolingBuffer.cpp"
#undef CoolingBuffer
#undef private
#define PressureEqualizer OldPressureEqualizer
#undef slic3r_GCode_PressureEqualizer_hpp_
#include "libslic3r/GCode/PressureEqualizer.cpp"
#undef PressureEqualizer
#define SpiralVase OldSpiralVase
#undef slic3r_SpiralVase_hpp_
#include "libslic3r/GCode/SpiralVase.cpp"
#undef SpiralVase
#define GCodeFindReplace OldGCodeFindReplace
#undef slic3r_FindReplace_hpp_
#include "libslic3r/GCode/FindReplace.cpp"
#undef GCodeFindReplace
#endif

namespace Slic3r {

static void take(void *to, const char *text, size_t length) { static_cast<std::string *>(to)->append(text, length); }

#ifdef COMPARE
// The old one that belongs to a new one
template<class Old, class New> inline std::map<const New *, std::unique_ptr<Old>> olds;
static std::mutex lock;
template<class Old, class New, class... From> static Old &old(const New *b, const From &...from)
{
    std::scoped_lock  hold(lock);
    auto             &all = olds<Old, New>;
    if constexpr (sizeof...(From) > 0) all[b] = std::make_unique<Old>(const_cast<From &>(from)...);
    return *all.at(b);
}
static void same(const char *what, const std::string &in, const std::string &was, const std::string &now)
{
    if (was != now && std::getenv("TEXT")) {
        const std::string *s[3] = {&in, &was, &now};
        for (int i = 0; i < 3; ++i) {
            std::FILE *f = std::fopen((std::getenv("TEXT") + std::string(i == 0 ? "/in" : i == 1 ? "/old" : "/new")).c_str(), "w");
            std::fwrite(s[i]->data(), 1, s[i]->size(), f), std::fclose(f);
        }
    }
    check(what, was, now);
}
#endif

CoolingBuffer::CoolingBuffer(GCodeGenerator &generator) : m_toolchange_prefix(generator.writer().toolchange_prefix()), m_config(generator.config()), m_current_extruder(0)
{
    this->reset(generator.writer().get_position());
    for (const Extruder &e : generator.writer().extruders()) {
        m_num_extruders = std::max(e.id() + 1, m_num_extruders);
        m_extruder_ids.push_back(e.id());
    }
#ifdef COMPARE
    old<OldCoolingBuffer>(this, generator);
#endif
}

void CoolingBuffer::reset(const Vec3d &at)
{
    m_current_pos = {float(at.x()), float(at.y()), float(at.z()), 0.f, float(m_config.travel_speed.value)};
    m_fan_speed   = -1;
}

std::string CoolingBuffer::process_layer(std::string &&gcode, size_t layer, bool flush)
{
    if (m_gcode.empty()) m_gcode = std::move(gcode); else m_gcode += gcode;
    if (!flush) return {};
    const PrintConfig      &c = m_config;
    std::vector<FastNozzle> nozzles;
    for (unsigned i = 0; i < std::max(m_num_extruders, 1u); ++i)
        nozzles.push_back({float(c.min_print_speed.get_at(i)), float(c.slowdown_below_layer_time.get_at(i)), float(c.fan_below_layer_time.get_at(i)), c.cooling_perimeter_transition_distance.get_at(i),
            c.cooling.get_at(i), int32_t(c.cooling_slowdown_logic.get_at(i)), c.min_fan_speed.get_at(i), c.max_fan_speed.get_at(i), c.bridge_fan_speed.get_at(i),
            c.full_fan_speed_layer.get_at(i), c.disable_fan_first_layers.get_at(i), c.fan_always_on.get_at(i)});
    const GCodeFlavor flavor = c.gcode_flavor;
    const int32_t     fan    = flavor == gcfTeacup ? 1 : flavor == gcfMakerWare || flavor == gcfSailfish ? 2 : flavor == gcfMach3 || flavor == gcfMachinekit ? 3 : 0;
    FastCooling       how{nozzles.data(), nozzles.size(), m_extruder_ids.data(), m_extruder_ids.size(), m_toolchange_prefix.data(), m_toolchange_prefix.size(),
        get_extrusion_axis(c)[0], c.use_relative_e_distances.value, c.gcode_comments.value, fan, int32_t(layer)};
    FastCoolingState  state{{}, m_fan_speed, m_current_extruder};
    std::copy(m_current_pos.begin(), m_current_pos.end(), state.at);
    std::string out;
    fast_cooling(m_gcode.data(), m_gcode.size(), &how, &state, take, &out);
#ifdef COMPARE
    OldCoolingBuffer &before = old<OldCoolingBuffer>(this);
    before.m_current_pos = m_current_pos, before.m_fan_speed = m_fan_speed, before.m_current_extruder = m_current_extruder, before.m_gcode.clear();
    const std::string was = before.process_layer(m_gcode, layer, true);
    same("cooling", m_gcode, was, out);
    std::array<float, 5> at;
    std::copy(state.at, state.at + 5, at.begin());
    check("cooling, what stays", std::make_tuple(before.m_current_pos, before.m_fan_speed, before.m_current_extruder), std::make_tuple(at, int(state.fan), unsigned(state.nozzle)));
#endif
    std::copy(state.at, state.at + 5, m_current_pos.begin());
    m_fan_speed        = state.fan;
    m_current_extruder = state.nozzle;
    m_gcode.clear();
    return out;
}

PressureEqualizer::PressureEqualizer(const GCodeConfig &c) : m_use_relative_e_distances(c.use_relative_e_distances.value)
{
    const std::vector<double> &filaments = c.filament_diameter.values;
    m_rust = {fast_pressure_new(c.max_volumetric_extrusion_rate_slope_positive.value, c.max_volumetric_extrusion_rate_slope_negative.value, filaments.data(), filaments.size(), m_use_relative_e_distances),
        [](void *p) { fast_pressure_free(static_cast<FastPressure *>(p)); }};
#ifdef COMPARE
    old<OldPressureEqualizer>(this, c);
#endif
}

LayerResult PressureEqualizer::process_layer(LayerResult &&input)
{
    // It gives each layer once it knows the next one.
    const bool  first = m_layer_results.empty(), some = !input.nop_layer_result;
    std::string out;
    const bool  fine = fast_pressure(static_cast<FastPressure *>(m_rust.get()), some ? input.gcode.data() : nullptr, input.gcode.size(), !first, take, &out);
#ifdef COMPARE
    std::string was;
    bool        was_fine = true;
    try {
        was = old<OldPressureEqualizer>(this).process_layer(LayerResult(input)).gcode;
    } catch (const Slic3r::RuntimeError &) {
        was_fine = false;
    }
    check("pressure, whether it can be read", was_fine, fine);
    if (fine) same("pressure", input.gcode, was, out);
#endif
    if (!fine) throw Slic3r::RuntimeError("PressureEqualizer: Error parsing a float");
    if (some) {
        input.gcode.clear();
        m_layer_results.emplace(new LayerResult(input));
    }
    if (first) return LayerResult::make_nop_layer_result();
    const std::unique_ptr<LayerResult> before(m_layer_results.front());
    m_layer_results.pop();
    before->gcode = std::move(out);
    return *before;
}

std::string SpiralVase::process_layer(const std::string &gcode, bool last)
{
    if (!m_rust) {
        m_rust = {fast_spiral_new(m_reader.z(), m_reader.extrusion_axis(), m_config.use_relative_e_distances.value, m_max_xy_smoothing), [](void *p) { fast_spiral_free(static_cast<FastSpiral *>(p)); }};
#ifdef COMPARE
        old<OldSpiralVase>(this, m_config);
#endif
    }
    std::string out;
    fast_spiral(static_cast<FastSpiral *>(m_rust.get()), gcode.data(), gcode.size(), m_enabled, m_transition_layer, last, take, &out);
#ifdef COMPARE
    OldSpiralVase &before = old<OldSpiralVase>(this);
    // As with the calls of `enable` that led here
    before.enable(m_enabled && !m_transition_layer);
    before.enable(m_enabled);
    same(m_enabled ? "spiral" : "spiral, not yet", gcode, before.process_layer(gcode, last), out);
#endif
    return out;
}

GCodeFindReplace::GCodeFindReplace(const std::vector<std::string> &list)
{
    std::vector<const char *> texts;
    std::vector<size_t>       lengths;
    std::string               wrong;
    for (const std::string &s : list) texts.push_back(s.data()), lengths.push_back(s.size());
    FastReplace *r = fast_replace_new(texts.data(), lengths.data(), texts.size(), take, &wrong);
#ifdef COMPARE
    bool was_fine = true;
    try {
        old<OldGCodeFindReplace>(this, list);
    } catch (const Slic3r::RuntimeError &e) {
        was_fine = false;
    }
    if (was_fine && !r && std::getenv("TELL")) std::fprintf(stderr, "%s\n", wrong.c_str());
    if (wrong.find("not supported") == std::string::npos) check("replacements, whether they can be read", was_fine, r != nullptr);
#endif
    if (!r) throw Slic3r::RuntimeError(wrong);
    m_rust = {r, [](void *p) { fast_replace_free(static_cast<FastReplace *>(p)); }};
}

std::string GCodeFindReplace::process_layer(const std::string &gcode)
{
    std::string out;
    if (!fast_replace(static_cast<const FastReplace *>(m_rust.get()), gcode.data(), gcode.size(), take, &out)) throw Slic3r::RuntimeError(out);
#ifdef COMPARE
    same("replacements", gcode, old<OldGCodeFindReplace>(this).process_layer(gcode), out);
#endif
    return out;
}

} // namespace Slic3r
