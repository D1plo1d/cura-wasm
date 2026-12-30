// Stands for WipeTower.cpp of PrusaSlicer, which is in Rust now: crates/prusa-fast/src/tower.rs
#include "in_rust.h"

#include <boost/algorithm/string/predicate.hpp>
#include "libslic3r/GCode/WipeTower.hpp"
#include "libslic3r/PrintConfig.hpp"
#ifdef COMPARE
#include <map>
#include <mutex>
// The old one, which has another name
#undef slic3r_GCode_WipeTower_hpp_
#define WipeTower OldWipeTower
#define WipeTowerWriter OldWipeTowerWriter
#include "libslic3r/GCode/WipeTower.hpp"
#undef WipeTower
#undef WipeTowerWriter
#endif

namespace Slic3r {

using Change = WipeTower::ToolChangeResult;
static Change change(const FastChange &c)
{
    static_assert(sizeof(WipeTower::Extrusion) == sizeof(FastTowerLine) && sizeof(Vec2f) == 8);
    Change      out;
    const auto *lines = reinterpret_cast<const WipeTower::Extrusion *>(c.lines);
    const auto *wipe  = reinterpret_cast<const Vec2f *>(c.wipe);
    out.print_z       = c.z;
    out.layer_height  = c.height;
    out.elapsed_time  = c.time;
    out.start_pos     = {c.start[0], c.start[1]};
    out.end_pos       = {c.end[0], c.end[1]};
    out.priming       = c.priming;
    out.initial_tool  = c.from;
    out.new_tool      = c.to;
    out.force_travel  = c.forced;
    out.gcode.assign(c.text, c.length);
    out.extrusions.assign(lines, lines + c.line_count);
    out.wipe_path.assign(wipe, wipe + c.wipe_count);
    return out;
}
static void take_change(void *to, size_t, const FastChange *c) { static_cast<std::vector<Change> *>(to)->push_back(change(*c)); }
static FastTower *in(const std::shared_ptr<void> &p) { return static_cast<FastTower *>(p.get()); }

#ifdef COMPARE
static std::map<const WipeTower *, std::unique_ptr<OldWipeTower>> olds;
static std::mutex lock;
static OldWipeTower &old(const WipeTower *t)
{
    std::scoped_lock hold(lock);
    return *olds.at(t);
}
// All that is in it, to the bit
template<class T> static std::string all(const T &c)
{
    std::string out;
    const auto  put = [&](const auto &v) { out.append(reinterpret_cast<const char *>(&v), sizeof v); };
    put(c.print_z), put(c.layer_height), put(c.elapsed_time), put(c.start_pos), put(c.end_pos), put(int(c.priming)), put(c.initial_tool), put(c.new_tool), put(int(c.force_travel)), put(c.extrusions.size());
    for (const auto &e : c.extrusions) put(e.pos), put(e.width), put(e.tool);
    for (const Vec2f &p : c.wipe_path) put(p);
    return out;
}
template<class T> static void same(const T &was, const Change &now)
{
    if (was.gcode != now.gcode && std::getenv("TEXT")) {
        for (const bool k : {false, true}) {
            const std::string &s = k ? now.gcode : was.gcode;
            std::FILE         *f = std::fopen((std::getenv("TEXT") + std::string(k ? "/new" : "/old")).c_str(), "w");
            std::fwrite(s.data(), 1, s.size(), f), std::fclose(f);
        }
    }
    check("tower, text", was.gcode, now.gcode);
    check("tower, lines", all(was), all(now));
}
#endif

WipeTower::WipeTower(const Vec2f &at, double turn, const PrintConfig &c, const PrintRegionConfig &region, const std::vector<std::vector<float>> &volumes, size_t tool)
    : m_wipe_tower_pos(at), m_wipe_tower_width(float(c.wipe_tower_width)), m_z_pos(std::numeric_limits<float>::quiet_NaN())
{
    const std::string &notes  = c.printer_notes.value;
    const GCodeFlavor  flavor = c.gcode_flavor;
    const FastTowerSettings set{c.wipe_tower_width, c.wipe_tower_brim_width, c.wipe_tower_cone_angle, c.wipe_tower_extra_flow.value, c.wipe_tower_extra_spacing.value, c.wipe_tower_bridging,
        c.travel_speed, region.infill_speed, region.perimeter_speed, c.get_abs_value("first_layer_speed", 60.f),
        c.cooling_tube_retraction, c.cooling_tube_length, c.parking_pos_retraction, c.extra_loading_move,
        c.single_extruder_multi_material, c.high_current_on_filament_swap, c.wipe_tower_no_sparse_layers,
        flavor == gcfRepRapSprinter || flavor == gcfRepRapFirmware ? 1 : flavor == gcfKlipper ? 2 : flavor == gcfMarlinLegacy || flavor == gcfMarlinFirmware ? 3 : 0,
        boost::icontains(notes, "RAMMING_EXTRA") || (boost::icontains(notes, "PRINTER_MODEL_MK4") && boost::icontains(notes, "MMU")), 0};
    FastTowerSettings  all = set;
    all.monitors           = set.extra_ramming || is_XL_printer(c);
    std::vector<float> flat;
    for (const std::vector<float> &v : volumes) append(flat, v);
    static_assert(sizeof(Vec2d) == 16);
    const std::vector<Vec2d> &bed = c.bed_shape.values;
    m_rust = {fast_tower_new(&all, reinterpret_cast<const double (*)[2]>(bed.data()), bed.size(), flat.data(), flat.size(), uint32_t(tool)), [](void *t) { fast_tower_free(static_cast<FastTower *>(t)); }};
    m_filpar.emplace_back().filament_area = 1.f;
#ifdef COMPARE
    std::scoped_lock hold(lock);
    olds[this] = std::make_unique<OldWipeTower>(at, turn, c, region, volumes, tool);
#endif
}

void WipeTower::set_extruder(size_t i, const PrintConfig &c)
{
    const FastMaterial m{c.filament_loading_speed.get_at(i), c.filament_loading_speed_start.get_at(i), c.filament_unloading_speed.get_at(i), c.filament_unloading_speed_start.get_at(i),
        c.filament_toolchange_delay.get_at(i), c.filament_cooling_initial_speed.get_at(i), c.filament_cooling_final_speed.get_at(i), c.filament_stamping_loading_speed.get_at(i), c.filament_stamping_distance.get_at(i),
        c.filament_diameter.get_at(i), c.nozzle_diameter.get_at(i), c.filament_max_volumetric_speed.get_at(i), c.filament_multitool_ramming_volume.get_at(i), c.filament_multitool_ramming_flow.get_at(i),
        c.filament_minimal_purge_on_wipe_tower.get_at(i), c.filament_cooling_moves.get_at(i),
        c.wipe_tower_extruder == 0 ? bool(c.filament_soluble.get_at(i)) : i != size_t(c.wipe_tower_extruder - 1),
        c.temperature.get_at(i), c.first_layer_temperature.get_at(i), c.filament_multitool_ramming.get_at(i)};
    const std::string &name = c.filament_type.get_at(i), &ramming = c.filament_ramming_parameters.get_at(i);
    fast_tower_material(in(m_rust), &m, name.data(), name.size(), ramming.data(), ramming.size());
#ifdef COMPARE
    old(this).set_extruder(i, c);
#endif
}

std::vector<Change> WipeTower::prime(float height, const std::vector<unsigned int> &tools, bool)
{
    std::vector<Change> out;
    fast_tower_prime(in(m_rust), height, tools.data(), tools.size(), take_change, &out);
#ifdef COMPARE
    const auto was = old(this).prime(height, tools, false);
    check("tower, before it", was.size(), out.size());
    for (size_t i = 0; i < was.size(); ++i) same(was[i], out[i]);
#endif
    return out;
}

void WipeTower::plan_toolchange(float z, float height, unsigned int from, unsigned int to, float volume)
{
    fast_tower_plan(in(m_rust), z, height, from, to, volume);
#ifdef COMPARE
    old(this).plan_toolchange(z, height, from, to, volume);
#endif
}

void WipeTower::generate(std::vector<std::vector<Change>> &result)
{
    struct To { std::vector<std::vector<Change>> &all; std::vector<std::pair<float, float>> depths; size_t from; } to{result, {}, result.size()};
    const FastTowerDone d = fast_tower_generate(in(m_rust), [](void *p, size_t layer, const FastChange *c) {
        To &to = *static_cast<To *>(p);
        to.all.resize(to.from + layer + 1);
        to.all.back().push_back(change(*c));
    }, [](void *p, const float (*d)[2], size_t count) { for (size_t i = 0; i < count; ++i) static_cast<To *>(p)->depths.emplace_back(d[i][0], d[i][1]); }, &to);
    m_wipe_tower_depth           = d.depth;
    m_wipe_tower_brim_width_real = d.brim;
    m_wipe_tower_height          = d.height;
    m_current_layer_finished     = d.finished;
    // It keeps them where it had its plan, for `get_z_and_depth_pairs`.
    for (const auto &[z, depth] : to.depths) m_plan.emplace_back(z, 0.f), m_plan.back().depth = depth;
    m_layer_info = m_plan.begin();
#ifdef COMPARE
    std::vector<std::vector<OldWipeTower::ToolChangeResult>> was;
    old(this).generate(was);
    check("tower, layers", was.size(), result.size() - to.from);
    for (size_t i = 0; i < was.size(); ++i) {
        check("tower, changes", was[i].size(), result[to.from + i].size());
        for (size_t k = 0; k < was[i].size(); ++k) same(was[i][k], result[to.from + i][k]);
    }
    const OldWipeTower &o = old(this);
    check("tower, its shape", std::make_tuple(o.get_z_and_depth_pairs(), o.get_depth(), o.get_brim_width(), o.get_wipe_tower_height(), o.layer_finished()),
        std::make_tuple(to.depths, d.depth, d.brim, d.height, d.finished != 0));
#endif
    // Set again by `set_layer`, if there is one more
    m_z_pos = std::numeric_limits<float>::quiet_NaN();
}
std::vector<std::pair<float, float>> WipeTower::get_z_and_depth_pairs() const
{
    std::vector<std::pair<float, float>> out;
    for (const WipeTowerInfo &l : m_plan) out.emplace_back(l.z, l.depth);
    return out;
}

// Only for the end: the changes of the layers come from `generate`.
Change WipeTower::tool_change(size_t)
{
    struct To { std::vector<Change> all; decltype(m_used_filament_length_until_layer) &used; } to{{}, m_used_filament_length_until_layer};
    const bool above = !std::isnan(m_z_pos);
    m_used_filament_length_until_layer.clear();
    const FastTowerDone d = fast_tower_end(in(m_rust), above, m_z_pos, m_layer_height, [](void *p, size_t, const FastChange *c) { static_cast<To *>(p)->all.push_back(change(*c)); },
        [](void *p, float z, const float *u, size_t count) { static_cast<To *>(p)->used.emplace_back(z, std::vector<float>(u, u + count)); }, &to);
    m_num_tool_changes = d.swaps;
#ifdef COMPARE
    OldWipeTower &o = old(this);
    if (above) o.set_layer(m_z_pos, m_layer_height, 0, false, true);
    same(o.tool_change((unsigned int)(-1)), to.all.front());
    check("tower, filament", std::make_tuple(o.get_used_filament_until_layer(), o.get_number_of_toolchanges()), std::make_tuple(m_used_filament_length_until_layer, int(d.swaps)));
#endif
    return std::move(to.all.front());
}

std::pair<double, double> WipeTower::get_wipe_tower_cone_base(double width, double height, double depth, double angle)
{
    double out[2];
    fast_tower_cone(width, height, depth, angle, out);
#ifdef COMPARE
    check("cone of the tower", OldWipeTower::get_wipe_tower_cone_base(width, height, depth, angle), std::make_pair(out[0], out[1]));
#endif
    return {out[0], out[1]};
}

std::vector<std::vector<float>> WipeTower::extract_wipe_volumes(const PrintConfig &c)
{
    const std::vector<double> &matrix = c.wiping_volumes_matrix.values;
    const size_t               n      = size_t(sqrt(double(matrix.size())) + EPSILON);
    std::vector<double>        own(n), least(n);
    for (size_t i = 0; i < n; ++i) own[i] = c.multimaterial_purging.value * c.filament_purge_multiplier.get_at(i) / 100.f, least[i] = c.filament_minimal_purge_on_wipe_tower.get_at(i);
    std::vector<float> flat(matrix.size());
    const bool         one = c.single_extruder_multi_material;
    fast_tower_volumes(matrix.data(), matrix.size(), one, one && !c.wiping_volumes_use_custom_matrix ? own.data() : nullptr, least.data(), n, flat.data());
    std::vector<std::vector<float>> out;
    for (size_t i = 0; i < n; ++i) out.emplace_back(flat.begin() + i * n, flat.begin() + (i + 1) * n);
#ifdef COMPARE
    check("what a change takes", OldWipeTower::extract_wipe_volumes(c), out);
#endif
    return out;
}

} // namespace Slic3r
