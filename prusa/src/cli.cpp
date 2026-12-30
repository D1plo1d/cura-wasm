// The engine on the command line, for tests and for comparing it with the original.
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iostream>
#include <iterator>
#include <random>
#include <thread>

#include <boost/algorithm/string/predicate.hpp>

#ifdef COMPARE
#include <cfloat>
#include <climits>
#include "libslic3r/PlaceholderParser.hpp"
#include "libslic3r/PresetBundle.hpp"
#endif
#include "one.hpp"
#include "slicer.hpp"
#include "setup.hpp"
#include "tbb/all.h"

using namespace Slic3r;

static std::string read(const std::string &path)
{
    std::ifstream f(path, std::ios::binary);
    if (!f) throw std::runtime_error("There is no " + path);
    return {std::istreambuf_iterator<char>(f), {}};
}

// Paints a model by where its dots are, in one of two ways
// `with`: colours, or a number for spots of any colour anywhere, or {"seams": number} for spots with and without seams, or something else
// for seams and supports
static void paint(prusa::Slicer &slicer, const nlohmann::json &made, const nlohmann::json &with)
{
    const bool   colours = with == "colours", seams = with.is_object(), spots = with.is_number() || seams;
    std::mt19937 any(spots ? (seams ? with["seams"] : with).get<unsigned>() : 0);
    struct Spot { double at[3]; int colour; };
    std::vector<Spot> all;
    for (unsigned i = 0, n = 2 + any() % 14; spots && i < n; ++i) {
        Spot &s = all.emplace_back();
        for (double &v : s.at) v = int(any() % 500) / 10. - 25;
        s.colour = seams ? int(any() % 3) : int(any() % 6) << 4;
    }
    const unsigned     id = made["id"];
    const size_t       w = made["width"], h = made["height"];
    const auto         corners = slicer.triangles(id), places = slicer.places(id);
    std::vector<unsigned char> dots(w * h);
    for (size_t t = 0; t < places.size() / 6; ++t) {
        const float *p = &places[t * 6], *c = &corners[t * 9];
        const auto   u = [&](int k) { return double(p[k * 2]) * w; };
        const auto   v = [&](int k) { return double(p[k * 2 + 1]) * h; };
        const double area = (u(1) - u(0)) * (v(2) - v(0)) - (u(2) - u(0)) * (v(1) - v(0));
        for (int y = int(std::min({v(0), v(1), v(2)})); y <= std::max({v(0), v(1), v(2)}) && y < int(h); ++y)
            for (int x = int(std::min({u(0), u(1), u(2)})); x <= std::max({u(0), u(1), u(2)}) && x < int(w); ++x) {
                const double b = ((x + .5 - u(0)) * (v(2) - v(0)) - (u(2) - u(0)) * (y + .5 - v(0))) / area;
                const double d = ((u(1) - u(0)) * (y + .5 - v(0)) - (x + .5 - u(0)) * (v(1) - v(0))) / area;
                if (b < -.01 || d < -.01 || b + d > 1.01) continue;
                const auto at = [&](int k) { return c[k] + b * (c[3 + k] - c[k]) + d * (c[6 + k] - c[k]); };
                if (spots) {
                    const auto far = [&](const Spot &s) { double d = 0; for (int k = 0; k < 3; ++k) d += (s.at[k] - at(k)) * (s.at[k] - at(k)); return d; };
                    dots[y * w + x] = std::min_element(all.begin(), all.end(), [&](const Spot &p, const Spot &q) { return far(p) < far(q); })->colour;
                    continue;
                }
                dots[y * w + x] = colours ? (at(2) > 12 + at(0) / 3 ? 2 : 1) << 4 : (at(0) > 2 ? 1 : at(0) < -4 ? 2 : 0) | (at(1) > 3 ? 1 : at(1) < -6 ? 2 : 0) << 2;
            }
    }
    slicer.paint(id, dots.data(), dots.size());
}

// What the C library makes of a million numbers each: the same lines have to come out everywhere.
static void maths()
{
    uint64_t   s    = 88172645463325252ull;
    const auto unit = [&] { s ^= s << 13; s ^= s >> 7; s ^= s << 17; return double(s >> 11) / 9007199254740992. * 2 - 1; };
    const auto sum  = [&](const char *name, double wide, auto f) {
        uint64_t h = 0;
        for (int i = 0; i < 1000000; ++i) {
            const double x = unit() * wide, y = unit() * wide;
            const auto   r = f(decltype(f(x, y))(x), decltype(f(x, y))(y));
            unsigned char bytes[8] = {};
            std::memcpy(bytes, &r, sizeof r);
            uint64_t b;
            std::memcpy(&b, bytes, 8);
            h = h * 1000003 + (r == r ? b : 1);
        }
        std::printf("%s %016llx\n", name, (unsigned long long)h);
    };
#define F(name, wide) sum(#name, wide, [](double x, double) { return ::name(x); }); sum(#name "f", wide, [](float x, float) { return ::name##f(x); });
    F(sin, 7) F(cos, 7) F(tan, 7) F(asin, 1) F(acos, 1)
#undef F
#define F(name, wide) sum(#name, wide, [](double x, double) { return ::name(x); });
    F(atan, 5) F(exp, 20) F(exp2, 20) F(log, 20) F(log2, 20) F(cbrt, 50) F(sqrt, 50) F(floor, 50) F(round, 50)
#undef F
#define F(name, wide) sum(#name, wide, [](double x, double y) { return ::name(x, y); }); sum(#name "f", wide, [](float x, float y) { return ::name##f(x, y); });
    F(atan2, 200) F(pow, 6) F(hypot, 200) F(fmod, 50)
#undef F
}

#ifdef COMPARE
// All that PrusaSlicer knows of its settings, for crates/prusa-fast/src/options.json
static void options(const std::string &to)
{
    using nlohmann::json;
    const auto has = [](const std::vector<std::string> &keys, const std::string &key) { return std::find(keys.begin(), keys.end(), key) != keys.end(); };
    const auto print = PrintConfig::defaults().keys(), object = PrintObjectConfig::defaults().keys(), region = PrintRegionConfig::defaults().keys(), full = FullPrintConfig::defaults().keys();
    json       all   = json::array();
    for (const auto &[key, d] : print_config_def.options) {
        if (d.printer_technology == ptSLA && !has(full, key)) continue;
        json o = {{"key", key}, {"type", int(d.type)}};
        const auto text = [&o](const char *name, const std::string &s) { if (!s.empty()) o[name] = s; };
        text("label", d.label), text("full", d.full_label), text("about", d.tooltip), text("unit", d.sidetext), text("over", d.ratio_over);
        if (d.nullable) o["nil"] = true;
        if (d.min > -FLT_MAX / 2 && d.min != INT_MIN) o["min"] = d.min;
        if (d.max < FLT_MAX / 2 && d.max != INT_MAX) o["max"] = d.max;
        if (d.printer_technology == ptSLA) o["resin"] = true;
        if (d.enum_def) {
            const std::unique_ptr<ConfigOption> empty(d.create_empty_option());
            const t_config_enum_values         *names = d.type == coEnum ? static_cast<ConfigOptionEnumGeneric *>(empty.get())->keys_map : d.type == coEnums ? static_cast<ConfigOptionEnumsGeneric *>(empty.get())->keys_map : nullptr;
            if (names) for (const auto &[name, value] : *names) o["names"][name] = value;
            for (size_t k = 0; k < d.enum_def->values().size(); ++k) o["values"].push_back({d.enum_def->value(int(k)), d.enum_def->label(int(k))});
        }
        if (!d.aliases.empty()) o["aliases"] = d.aliases;
        if (!d.shortcut.empty()) o["shortcut"] = d.shortcut;
        const std::unique_ptr<ConfigOption> usual(d.create_default_option());
        o["default"] = usual->serialize();
        if (has(print, key)) o["of"] = "print";
        if (has(object, key)) o["of"] = "object";
        if (has(region, key)) o["of"] = "region";
        if (has(full, key)) o["all"] = true;
        all.push_back(std::move(o));
    }
    const PresetBundle d;
    json               profiles;
    const auto         profile = [&](const char *name, const DynamicPrintConfig &c) { for (const std::string &key : c.keys()) profiles[name][key] = c.opt_serialize(key); };
    profile("print", d.prints.default_preset().config), profile("filament", d.filaments.default_preset().config), profile("printer", d.printers.default_preset().config), profile("project", d.project_config);
    json fixed;
    for (const std::string &key : full) if (const std::string s = FullPrintConfig::defaults().opt_serialize(key); s != print_config_def.get(key)->create_default_option()->serialize()) fixed[key] = s;
    std::ofstream f(to);
    f << "{\"options\": [\n";
    for (size_t i = 0; i < all.size(); ++i) f << all[i].dump() << (i + 1 < all.size() ? ",\n" : "\n");
    f << "], \"differ\": " << fixed.dump() << ",\n\"retract\": " << json(print_config_def.extruder_retract_keys()).dump() << ",\n\"profiles\": " << profiles.dump() << "}\n";
}
#endif

#ifdef COMPARE
namespace Slic3r {
bool compare_code(const PlaceholderParser &p, const std::string &text, unsigned nozzle, const DynamicConfig &given, DynamicConfig out, const DynamicConfig &global, const std::function<std::string()> &run, const DynamicConfig &out_now, const DynamicConfig &global_now);
}
// Codes as users could write them, each by itself, with the C++ and with Rust
static void codes(const nlohmann::json &all)
{
    size_t bad = 0, fine = 0, count = 0;
    for (const auto &one : all) {
        DynamicPrintConfig config = DynamicPrintConfig::full_print_config();
        for (const auto &[key, v] : one["settings"].items()) config.set_deserialize_strict(key, v.get<std::string>());
        PlaceholderParser p(&config);
        p.set("num_objects", 3), p.set("scale", new ConfigOptionStrings({"x:100%", "y"})), p.set("print_bed_max", new ConfigOptionFloats({250, 210.5})), p.set("has_wipe_tower", true);
        p.set("input_filename", "a b.stl"), p.set("layer_num_total", 12), p.set("hull", new ConfigOptionPoints({Vec2d(1.5, 2), Vec2d(3, 4.25)}));
        DynamicConfig given, out;
        given.set_key_value("layer_num", new ConfigOptionInt(7)), given.set_key_value("layer_z", new ConfigOptionFloat(1.65)), given.set_key_value("temps", new ConfigOptionInts({200, 215, 0}));
        out.set_key_value("position", new ConfigOptionFloats({1, 2.5, 3})), out.set_key_value("e_retracted", new ConfigOptionFloats({0, 0.8}));
        PlaceholderParser::ContextData context;
        context.global_config = std::make_unique<DynamicConfig>();
        for (const auto &t : one["codes"]) {
            const std::string text = t;
            ++count;
            try {
                if (!compare_code(p, text, one["nozzle"], given, out, *context.global_config, [&] { return p.process(text, one["nozzle"], &given, &out, &context); }, out, *context.global_config)) ++bad;
                ++fine;
            } catch (const std::runtime_error &e) { if (std::getenv("TELL")) std::printf("%s\n%s\n", text.c_str(), e.what()); }
        }
    }
    std::printf("%zu codes, %zu fine, %zu bad\n", count, fine, bad);
}
#endif

int main(int argc, char **argv)
try {
    std::vector<std::string> plain, set;
    int                      threads = int(std::thread::hardware_concurrency());
    for (int i = 2; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "-s" && i + 1 < argc) set.push_back(argv[++i]);
        else if (a == "-j" && i + 1 < argc) threads = std::atoi(argv[++i]);
        else plain.push_back(a);
    }
    std::vector<std::thread> all;
    tbb::own::expect(threads - 1);
    for (int i = 1; i < threads; ++i) all.emplace_back(tbb::own::work);
    const auto done = [&] { tbb::own::finish(); for (auto &t : all) t.join(); };

    const std::string what = argc > 1 ? argv[1] : "";
    try {
        if (what == "slice" && plain.size() >= 3) {
            // The settings of a project, unless others are given: "-" stands for none.
            const bool         project = boost::iends_with(plain[2], ".3mf");
            DynamicPrintConfig config, given;
            Model              model;
            if (project) prusa::load_project(plain[2], model, config);
            if (plain[0] != "-") given.load_from_ini(plain[0], ForwardCompatibilitySubstitutionRule::EnableSilent);
            config += given;
            for (const std::string &s : set) {
                const size_t eq = s.find('=');
                config.set_deserialize_strict(s.substr(0, eq), s.substr(eq + 1));
            }
            prusa::finish(config);
            const BoundingBoxf bed(config.option<ConfigOptionPoints>("bed_shape")->values);
            const auto         start = std::chrono::steady_clock::now();
            for (size_t i = 2; i < plain.size() && !project; ++i) {
                const std::string data = read(plain[i]);
                prusa::Part       part;
                part.name  = plain[i].substr(plain[i].rfind('/') + 1);
                part.shape = prusa::load(part.name, data.data(), data.size());
                prusa::add_object(model, {&part});
            }
            if (!project) {
                // As the original does with --center and --dont-arrange
                model.center_instances_around_point(bed.center());
                for (ModelObject *o : model.objects) {
                    const double low = o->instance_bounding_box(0, false).min.z();
                    o->instances.front()->set_offset(Z, o->instances.front()->get_offset(Z) - low);
                }
            }
            const prusa::Made made = prusa::slice(model, config, [](float) { return true; });
            const double      took = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
            std::ofstream(plain[1], std::ios::binary) << made.gcode;
            std::printf("%.3f s, %zu layers, %.0f s to print, %.0f mm, %zu bytes\n", took, made.layers, made.time, made.filament, made.gcode.size());
            for (const auto &w : made.warnings) std::printf("! %s\n", w.c_str());
        } else if (what == "run" && plain.size() == 2) {
            // What the page does: a list of calls, `[name, arguments]`. A `file` is read, for a model, a printer or a picture.
            // Then each file as G-code and as a project, and the first print as a `.printpack`'s parts.
            prusa::Slicer slicer;
            const std::string to = plain[1] + "/";
            if (!std::getenv("NO_PROJECTS")) slicer.watch = [&](size_t i, Model &model, const DynamicPrintConfig &config) { prusa::save_project(to + std::to_string(i) + ".3mf", model, config); };
            nlohmann::json made;
            for (const auto &c : nlohmann::json::parse(read(plain[0]))) {
                const std::string name = c[0];
                nlohmann::json    a    = c.size() > 1 ? c[1] : nlohmann::json();
                if (name == "add") {
                    const std::string data = read(a["file"]);
                    slicer.add(a["name"], data.data(), data.size());
                    continue;
                }
                if (name == "paint") {
                    paint(slicer, made, a["with"]);
                    continue;
                }
                if (name == "picture") {
                    const std::string data = read(a["file"]);
                    slicer.paint(a["id"], reinterpret_cast<const unsigned char *>(data.data()), data.size());
                    continue;
                }
                if (name == "printer" && a.contains("file")) a = nlohmann::json::parse(read(a["file"]));
                if (name == "others")
                    for (auto &o : a)
                        if (o.contains("file")) o["printer"] = nlohmann::json::parse(read(o["file"]));
                const auto start = std::chrono::steady_clock::now();
                const nlohmann::json r = slicer.call(name, a);
                if (name == "paintable") made = r;
                if (name == "slice") {
                    for (const auto &f : r["files"]) {
                        if (f.contains("error")) { std::printf("%s: %s\n", f["printer_name"].get<std::string>().c_str(), f["error"].get<std::string>().c_str()); continue; }
                        std::ofstream(to + std::to_string(f["file"].get<size_t>()) + ".gcode", std::ios::binary) << slicer.made(f["file"]).gcode;
                    }
#ifdef __EMSCRIPTEN__
                    std::fprintf(stderr, "%zu MB\n", __builtin_wasm_memory_size(0) / 16);
#endif
                    std::printf("%.3f s\n", std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count());
                }
                std::ofstream(to + name + ".json") << r.dump(1);
            }
#ifdef COMPARE
        } else if (what == "codes" && plain.size() == 1) {
            codes(nlohmann::json::parse(read(plain[0])));
        } else if (what == "options" && plain.size() == 1) {
            options(plain[0]);
#endif
        } else if (what == "maths") {
            maths();
        } else if (what == "pack" && plain.size() == 2) {
            prusa::pack(plain[0], plain[1]);
        } else if (what == "resolve" && plain.size() >= 2) {
            // The settings of a printer: its file, where they go, then the names of the nozzle, the quality and the filaments
            prusa::Setup setup(nlohmann::json::parse(read(plain[0])));
            nlohmann::json way = {{"nozzles", nlohmann::json::array({{{"variant", plain.size() > 2 ? plain[2] : ""}}})}, {"quality", plain.size() > 3 ? plain[3] : ""}};
            setup.choose(way);
            for (size_t k = 4; k < plain.size(); ++k) {
                if (k > 4) setup.count(k - 3);
                setup.nozzles[k - 4].material = plain[k];
            }
            for (const std::string &s : set) setup.changes[s.substr(0, s.find('='))] = s.substr(s.find('=') + 1);
            DynamicPrintConfig config = setup.config();
            prusa::finish(config);
            config.save(plain[1]);
        } else {
            std::puts("prusa-cli pack resources/profiles to\nprusa-cli resolve printer.json settings.ini [nozzle [quality [filament ..]]]\nprusa-cli run calls.json to\nprusa-cli slice settings.ini out.gcode model.stl .. [-s key=value] [-j threads]");
        }
    } catch (...) { done(); throw; }
    done();
    return 0;
} catch (const std::exception &e) {
    std::fprintf(stderr, "%s\n", e.what());
    return 1;
}
