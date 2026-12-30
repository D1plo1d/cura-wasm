// Random replacements and random G-code. With -DCOMPARE=ON it stops where Rust gives something else than the C++: compare-text <from> <to>
#include <cstdio>
#include <random>

#include "libslic3r/GCode.hpp"
#include "libslic3r/GCode/FindReplace.hpp"
#include "libslic3r/GCode/PressureEqualizer.hpp"
#include "libslic3r/GCode/SpiralVase.hpp"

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

int main(int argc, char **argv)
{
    if (argc < 3) return 1;
    for (int seed = std::atoi(argv[1]); seed < std::atoi(argv[2]); ++seed) {
        Dice any{std::mt19937(seed)};
        if (std::getenv("TELL")) std::fprintf(stderr, "seed %d\n", seed);
        for (int i = 0; i < 20; ++i) replacements(any);
        layers(any);
    }
    std::printf("all as in the C++\n");
}
