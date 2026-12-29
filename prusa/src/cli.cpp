// The engine on the command line, for tests and for comparing it with the original.
#include <chrono>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iostream>
#include <iterator>
#include <thread>

#include "one.hpp"
#include "setup.hpp"
#include "tbb/all.h"

using namespace Slic3r;

static std::string read(const std::string &path)
{
    std::ifstream f(path, std::ios::binary);
    if (!f) throw std::runtime_error("There is no " + path);
    return {std::istreambuf_iterator<char>(f), {}};
}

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
            DynamicPrintConfig config;
            config.load_from_ini(plain[0], ForwardCompatibilitySubstitutionRule::EnableSilent);
            for (const std::string &s : set) {
                const size_t eq = s.find('=');
                config.set_deserialize_strict(s.substr(0, eq), s.substr(eq + 1));
            }
            prusa::finish(config);
            const BoundingBoxf bed(config.option<ConfigOptionPoints>("bed_shape")->values);
            const auto         start = std::chrono::steady_clock::now();
            Model              model;
            for (size_t i = 2; i < plain.size(); ++i) {
                const std::string data = read(plain[i]);
                prusa::Part       part;
                part.name  = plain[i].substr(plain[i].rfind('/') + 1);
                part.shape = prusa::load(part.name, data.data(), data.size());
                prusa::add_object(model, {&part});
            }
            // As the original does with --center and --dont-arrange
            model.center_instances_around_point(bed.center());
            for (ModelObject *o : model.objects) {
                const double low = o->instance_bounding_box(0, false).min.z();
                o->instances.front()->set_offset(Z, o->instances.front()->get_offset(Z) - low);
            }
            const prusa::Made made = prusa::slice(model, config, [](float) { return true; });
            const double      took = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
            std::ofstream(plain[1], std::ios::binary) << made.gcode;
            std::printf("%.3f s, %zu layers, %.0f s to print, %.0f mm, %zu bytes\n", took, made.layers, made.time, made.filament, made.gcode.size());
            for (const auto &w : made.warnings) std::printf("! %s\n", w.c_str());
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
            std::puts("prusa-cli pack resources/profiles to\nprusa-cli resolve printer.json settings.ini [nozzle [quality [filament ..]]]\nprusa-cli slice settings.ini out.gcode model.stl .. [-s key=value] [-j threads]");
        }
    } catch (...) { done(); throw; }
    done();
    return 0;
} catch (const std::exception &e) {
    std::fprintf(stderr, "%s\n", e.what());
    return 1;
}
