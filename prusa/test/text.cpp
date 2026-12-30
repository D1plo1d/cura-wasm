// Random replacements and random G-code. With -DCOMPARE=ON it stops where Rust gives something else than the C++: compare-text <from> <to>
#include <cstdio>
#include <random>

#include "libslic3r/GCode.hpp"
#include "libslic3r/GCode/FindReplace.hpp"
#include "libslic3r/GCode/GCodeProcessor.hpp"
#include "libslic3r/GCode/PressureEqualizer.hpp"
#include "libslic3r/GCode/SpiralVase.hpp"
#include "libslic3r/Print.hpp"

using namespace Slic3r;

struct Dice {
    std::mt19937 r;
    int          operator()(int n) { return int(r() % unsigned(n)); }
    const char  *of(std::initializer_list<const char *> l) { return *(l.begin() + (*this)(int(l.size()))); }
};

static std::string word(Dice &any, int parts, int &groups)
{
    std::string out;
    for (int i = 0; i < parts; ++i) {
        std::string s;
        bool        place = false;
        switch (any(14)) {
        case 0: s = any.of({"a", "b", "A", "G", "1", " ", ";", "\\.", "\\n", "\\x41", "_"}); break;
        case 1: s = any.of({"[ab]", "[^a]", "[A-G]", "[^\\n]", "[[:digit:].]", "[\\w-]", "[]a]", "[^[:alpha:]]", "[1\\s]"}); break;
        case 2: s = any.of({"\\d", "\\w", "\\s", "\\D", "\\W", "\\S", "\\h", "\\v", "\\l", "\\u", "\\R", "\\C"}); break;
        case 3: s = "."; break;
        case 4: s = any.of({"^", "$", "\\b", "\\B", "\\<", "\\>", "\\A", "\\z", "\\Z", "\\`", "\\'"}), place = true; break;
        case 5: if (parts > 1) { ++groups; const int in = parts / 2; s = "(" + word(any, in, groups) + ")"; place = s == "($)"; break; } [[fallthrough]];
        case 6: if (parts > 1) { s = any.of({"(?:", "(?:", "(?>", "(?i:", "(?-i:", "(?s:"}) + word(any, parts / 2, groups) + ")"; break; } [[fallthrough]];
        case 7: if (parts > 1) { s = any.of({"(?=", "(?!"}) + word(any, parts / 2, groups) + ")", place = true; break; } [[fallthrough]];
        case 8: if (parts > 1) { s = "(?:" + word(any, parts / 2, groups) + "|" + word(any, parts / 2, groups) + ")"; break; } [[fallthrough]];
        case 9: if (groups && any(2)) { s = "\\" + std::to_string(1 + any(std::min(9, groups))); break; } [[fallthrough]];
        case 10: s = any.of({"(?<=a)", "(?<!1)", "(?<=\\n)", "(?<![ab])"}), place = true; break;
        default: s = any.of({"a", "b", "G1", "X", "Y1"});
        }
        if (!place && any(3) == 0) s += any.of({"*", "+", "?", "*?", "+?", "??", "{2}", "{1,3}", "{2,}", "*+", "++"});
        out += s;
    }
    return out;
}
static std::string text(Dice &any, int n)
{
    std::string out;
    for (int i = 0; i < n; ++i) out += any.of({"a", "b", "A", "B", "1", "2", " ", "\n", "\n", "G1", "X", "Y1", ".", ";", "_", "\r\n", "aa", "ab"});
    return out;
}
static void replacements(Dice &any)
{
    std::vector<std::string> list;
    for (int i = 1 + any(2); i > 0; --i) {
        int         groups = 0;
        const bool  regex  = any(4);
        std::string what   = regex ? word(any, 1 + any(6), groups) : text(any, 1 + any(3)), by;
        for (int k = any(5); k > 0; --k)
            by += any.of({"a", "-", "$&", "$1", "\\2", "$2x", "(b)", "?1y:n", "?2(yes):no", "\\U$&\\E", "\\u$1", "\\l$&", "\\n", "$$", "$`", "$'", "${1}", "&", "\\L$1", "(?1a)", "$+", "\\x41", "\\\\", "?3:", ")", ":"});
        list.insert(list.end(), {what, by, std::string(regex ? "r" : "") + any.of({"", "", "i", "s", "w", "iw", "is"}), ""});
    }
    std::unique_ptr<GCodeFindReplace> r;
    if (std::getenv("TELL")) for (const std::string &s : list) std::fprintf(stderr, "[%s] ", s.c_str());
    try { r = std::make_unique<GCodeFindReplace>(list); } catch (const std::exception &) { return; }
    for (int i = 0; i < 4; ++i) {
        const std::string in = text(any, any(40));
        if (std::getenv("TELL")) std::fprintf(stderr, "in: %s\n", in.c_str());
        try { r->process_layer(in); } catch (const std::exception &e) { if (std::getenv("TELL")) std::fprintf(stderr, "%s\n", e.what()); }
    }
}

// Something like G-code, with a word here and there that does not belong
static std::string moves(Dice &any, bool relative, double &e, double &z)
{
    std::string out;
    double      x = any(200), y = any(200);
    const auto  add = [&](const char *f, auto... v) { char s[200]; std::snprintf(s, 200, f, v...); out += s; };
    add(any(30) ? "G1 Z%.3f F600\n" : "G1 Z%.3f\n", z += 0.2);
    for (int parts = 1 + any(12); parts > 0; --parts) {
        const int role = any(8) ? 1 + any(9) : any(15);
        add("G1 X%.3f Y%.3f F7800\n", x += any(9) * .7, y += any(9) * .7);
        add(";_EXTRUSION_ROLE:%d\n", role);
        const bool open = any(9);
        if (open) add("G1 F%d ;_EXTRUDE_SET_SPEED%s\n", 300 + any(100) * 60, role == 2 ? ";_EXTERNAL_PERIMETER" : role == 1 && any(4) ? ";_INTERNAL_PERIMETER2" : "");
        for (int n = 1 + any(20); n > 0; --n) {
            const double far = any(5) ? 1 + any(20) : 20 + any(90), a = any(628) / 100., flow = far * (0.01 + any(30) * 0.002);
            x += far * std::cos(a), y += far * std::sin(a), e = relative ? flow : e + flow;
            if (any(40) == 0) add("G1 X%.3f Y%.3f\n", x, y); else add("G1 X%.3f Y%.3f E%.5f%s\n", x, y, e, any(20) ? "" : " ; infill");
            if (any(60) == 0) out += any.of({"M106 S255\n", "T1\n", "T0\n", "M73 P1\n", "; remark\n", "\n", "G4 P3\n", "G1\n", "  G1  X3 Y4 E1\n", "g1 x5 y5\n", "G92 E0\n", "TIMELAPSE\n", "G28 X\n", "G1 X1 Y2 Q3\n", "G2 X1 Y1 I1 J1 E1\n", "G10\n"});
        }
        if (open) out += ";_EXTRUDE_END\n";
        if (any(3) == 0) add("G1 E%.5f F2400\nG1 E%.5f F2400\n", relative ? -0.8 : e - 0.8, relative ? 0.8 : e);
    }
    return out;
}
static void layers(Dice &any)
{
    PrintConfig c;
    c.use_relative_e_distances.value                       = any(2);
    c.filament_diameter.values                             = {1.75, 2.85};
    c.max_volumetric_extrusion_rate_slope_positive.value   = any(4) ? 0.5 + any(100) / 5. : 0;
    c.max_volumetric_extrusion_rate_slope_negative.value   = any(4) ? 0.5 + any(100) / 5. : 0;
    c.nozzle_diameter.values                               = {0.4, 0.6};
    PressureEqualizer p(c);
    SpiralVase        s(c);
    double            e = 0, z = 0;
    const int         count = 1 + any(5), from = any(3);
    try {
        for (int i = 0; i < count; ++i) {
            s.enable(i >= from);
            const std::string in = moves(any, c.use_relative_e_distances.value, e, z);
            p.process_layer(LayerResult{s.process_layer(in, i + 1 == count), size_t(i), false, false, false});
        }
        p.process_layer(LayerResult::make_nop_layer_result());
        PressureEqualizer q(c);
        for (int i = 0; i < count; ++i) q.process_layer(LayerResult{moves(any, c.use_relative_e_distances.value, e, z), size_t(i), false, false, false});
        q.process_layer(LayerResult::make_nop_layer_result());
    } catch (const Slic3r::RuntimeError &) {}
}

// G-code with everything that a printer's own start and end code may have in it
static std::string commands(Dice &any, bool relative, int nozzles)
{
    std::string out = "; start\n;_GP_FIRST_LINE_M73_PLACEHOLDER\n";
    double      x = 0, y = 0, z = 0.2, e = 0;
    const auto  add = [&](const char *f, auto... v) { char s[300]; std::snprintf(s, 300, f, v...); out += s; };
    const auto  num = [&](int most) { return any(most * 100) / 100.; };
    out += relative ? "M83\n" : "M82\n";
    for (int n = 200 + any(1500); n > 0; --n) {
        const int what = any(200);
        if (what < 150) {
            const double far = any(6) ? num(12) : num(150), a = any(628) / 100., flow = any(5) ? far * num(1) * 0.1 : 0;
            x += far * std::cos(a), y += far * std::sin(a), e = relative ? flow : e + flow;
            if (any(12) == 0) add("G1 F%d\n", 300 + any(200) * 60);
            if (flow > 0) add("G%d X%.3f Y%.3f E%.5f\n", any(9) ? 1 : 0, x, y, e); else add("G1 X%.3f Y%.3f F%d\n", x, y, any(3) ? 7800 : any(12000));
        } else if (what < 160) {
            const double r = 1 + num(30), a = any(628) / 100., b = any(628) / 100., cx = x - r * std::cos(a), cy = y - r * std::sin(a);
            e = relative ? num(2) : e + num(2);
            const double tx = cx + r * std::cos(b), ty = cy + r * std::sin(b);
            // With a radius and no way to go, the original does not end.
            const bool center = any(4) || std::hypot(tx - x, ty - y) < 0.1;
            if (center) add("G%d X%.3f Y%.3f I%.3f J%.3f E%.5f%s\n", 2 + any(2), tx, ty, cx - x, cy - y, e, any(4) ? "" : " F1800"); else add("G%d X%.3f Y%.3f R%.3f E%.5f\n", 2 + any(2), tx, ty, any(3) ? r + 1 : -r - 1, e);
            x = tx, y = ty;
        } else if (what < 168) add("G1 E%.5f F2400\n", relative ? (any(2) ? -0.8 : 0.8) : e += any(2) ? -0.8 : 0.8);
        else if (what < 174) add(";LAYER_CHANGE\n;Z:%.2f\n%sG1 Z%.3f F600\n", z, any(2) ? ";HEIGHT:0.2\n" : "", z += 0.2);
        else if (what < 182) add(";TYPE:%s\n%s", any.of({"Perimeter", "External perimeter", "External perimeter", "Overhang perimeter", "Internal infill", "Bridge infill", "Wipe tower", "Skirt/Brim", "Skirt", "Custom", "Nothing"}), any(2) ? ";WIDTH:0.45\n" : any(3) ? "" : ";WIDTH:0\n");
        else if (what < 185) add("T%d\n", any(nozzles + 1));
        else if (what < 188) add("M204 %s%d %s%d\n", any.of({"S", "P", "T", "R"}), 100 + any(4000), any.of({"T", "R", "X"}), 100 + any(4000));
        else if (what < 190) add("M205 %s%d S%d T%d\n", any.of({"X", "Y", "Z", "E"}), 1 + any(30), any(5), any(5));
        else if (what < 192) add("M20%d X%d Y%d Z%d E%d\n", any(2) ? 1 : 3, 100 + any(9000), 100 + any(9000), 10 + any(900), 100 + any(9000));
        else if (what < 194) out += any.of({";WIPE_START\n", ";WIPE_END\n", ";WIPE_END\n", ";FLUSH_START\n", ";FLUSH_END\n", ";FLUSH_END\n", ";EXCLUDE_E_START\n", ";EXCLUDE_E_END\n", ";EXCLUDE_E_END\n"});
        else if (what < 196) out += any.of({";COLOR_CHANGE,T0,#FF0000\nM600\n", ";COLOR_CHANGE,T1\n", ";PAUSE_PRINT\nM601\n", ";CUSTOM_GCODE\nM117 x\n", ";PAUSE_PRINT\n", ";COLOR_CHANGE\n", ";COLOR_CHANGE,,Tx\n"});
        else if (what < 197) out += any.of({"G20\nG1 X1 Y1 F100\nG2 X2 Y2 I1 J0 E1\nG21\n", "G20\nG92 E1\nG1 X3 E2\nM201 X100\nG21\n", "G91\nG1 X1 Y1\nG90\n", "G91\nG2 X4 Y4 I2 J2 E1\nG90\n", "G92 X0\n", "G92\n", "G28\n", "G28 X\n", "G60\nG1 X4\nG61\n", "G61 X Y F3000\n", "G10\n", "G11\n", "G22\n", "G23\n", "G10 S200 P1\n"});
        else if (what < 198) out += any.of({"M220 S80\n", "M220 B\nM220 S150\nM220 R\n", "M221 S95\n", "M221 S90 T0\n", "M401\nG1 X5 F900\nM402\n", "M402 X\n", "M566 X600 Y600\n", "M702 C\n", "M1\n", "M108 T1\n", "M135 T1\n", "M132 X Y\n", "M109 S200\n"});
        else out += any.of({"g1 x4 y4\n", "  G1 X7 Y7 E1\n", "; filament used [mm] = 0\n", "; filament used [g] = 1\n", "; total filament used [g] =\n", "; filament cost = 0\n", "G92 E0\n", "\r\n", "M104 T0 S0 ;cooldown\n", "M104 T1 S50 ; cooldown\n", "TIMELAPSE\n", "T?\n", "Tx\n", "G1 X 5 Y5\n", "G1 Xa\n", "\n", " ;PAUSE_PRINT\n", "G29\n"});
        if (out.size() > 7 && out.compare(out.size() - 7, 7, "G92 E0\n") == 0) e = 0;
    }
    return out + ";_GP_LAST_LINE_M73_PLACEHOLDER\n; filament used [cm3] = 1\n; total filament cost = 1\n;_GP_ESTIMATED_PRINTING_TIME_PLACEHOLDER\n";
}
static void estimates(Dice &any)
{
    // One that is being written, so that it takes warnings
    static struct Running : Print { Running() { set_started(psGCodeExport); } } print;
    PrintConfig  c;
    const int    nozzles = 1 + any(4);
    for (ConfigOptionFloats *o : {&c.nozzle_diameter, &c.filament_diameter, &c.filament_density, &c.filament_cost, &c.filament_load_time, &c.filament_unload_time}) {
        o->values.clear();
        for (int i = 0; i < nozzles; ++i) o->values.push_back(0.4 + any(30) / 10.);
    }
    c.temperature.values = {215, 0, 230, 240}, c.first_layer_temperature.values = {225, 220, 235, 0};
    c.use_relative_e_distances.value = any(2), c.remaining_times.value = any(5) != 0, c.use_volumetric_e.value = any(12) == 0;
    c.gcode_flavor.value           = GCodeFlavor(any(4) ? (any(2) ? gcfMarlinFirmware : gcfMarlinLegacy) : any(13));
    c.machine_limits_usage.value   = MachineLimitsUsage(any(3));
    c.used_filament_compensation.value = any(3) ? 1 : 1.07;
    c.single_extruder_multi_material.value = any(2), c.wipe_tower.value = any(2);
    if (any(3) == 0) c.printer_notes.value = "PRINTER_VENDOR_PRUSA3D PRINTER_MODEL_XL";
    if (any(3) == 0) c.machine_max_junction_deviation.values = {0.005 + any(20) / 100., 0.02};
    if (any(2)) c.machine_max_jerk_x.values = {double(1 + any(20)), 5}, c.machine_max_jerk_e.values = {0.5 + any(5)};
    if (any(2)) c.machine_max_acceleration_extruding.values = {double(200 + any(5000)), 800}, c.machine_max_acceleration_travel.values = {double(any(3) * 900), 900};
    if (any(2)) c.machine_max_feedrate_x.values = {double(20 + any(300)), 100}, c.machine_min_extruding_rate.values = {double(any(10)), 0};
    GCodeProcessor p;
    const std::string file = "/tmp/compare-text-" + std::to_string(getpid()), text = commands(any, c.use_relative_e_distances.value, nozzles);
    { std::FILE *f = std::fopen(file.c_str(), "wb"); std::fwrite(text.data(), 1, text.size(), f), std::fclose(f); }
    p.initialize(file);
    p.set_print(&print);
    p.reset();
    p.initialize_result_moves();
    p.apply_config(c);
    p.enable_stealth_time_estimator(any(2));
    for (size_t at = 0; at < text.size();) {
        // By whole lines, as the generator does it
        const size_t end = std::min(text.size(), text.find('\n', std::min(text.size() - 1, at + any(20000))) + 1);
        p.process_buffer(text.substr(at, end - at));
        at = end;
    }
    p.finalize(true);
    std::remove(file.c_str());
}

int main(int argc, char **argv)
{
    if (argc < 3) return 1;
    for (int seed = std::atoi(argv[1]); seed < std::atoi(argv[2]); ++seed) {
        Dice any{std::mt19937(seed)};
        if (std::getenv("TELL")) std::fprintf(stderr, "seed %d\n", seed);
        for (int i = 0; i < 20; ++i) replacements(any);
        layers(any);
        estimates(any);
    }
    std::printf("all as in the C++\n");
}
