// Makes PrusaSlicer's vendor profiles into a file for each printer.
#include <algorithm>
#include <cctype>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <set>

#include <boost/algorithm/string/case_conv.hpp>
#include <boost/algorithm/string/replace.hpp>

#include "libslic3r/PresetBundle.hpp"
#include "setup.hpp"

namespace prusa {
using namespace Slic3r;
namespace fs = std::filesystem;

// What a profile has that is not as usual, as text that becomes the same again to the last bit
static json less(const DynamicPrintConfig &config, const DynamicPrintConfig &usual)
{
    json out = json::object();
    for (const std::string &key : config.keys()) {
        const ConfigOption *now = config.option(key), *was = usual.option(key);
        if (was && *was == *now) continue;
        const std::string text = now->serialize();
        std::unique_ptr<ConfigOption> again(now->clone());
        if (!again->deserialize(text) || !(*again == *now))
            throw std::runtime_error(key + " does not survive being written: " + text);
        out[key] = text;
    }
    return out;
}

/// A name as the window shows it, where "&&" is a "&"
static std::string shown(const std::string &name) { return boost::replace_all_copy(name, "&&", "&"); }
static std::string slug(const std::string &name)
{
    std::string out;
    for (char c : name) {
        if (std::isalnum((unsigned char) c)) out += char(std::tolower((unsigned char) c));
        else if (!out.empty() && out.back() != '_') out += '_';
    }
    while (!out.empty() && out.back() == '_') out.pop_back();
    return out;
}

static std::string trimmed(std::string name, const std::string &printer)
{
    // "0.20mm QUALITY @CREALITY" and "Generic PLA @CREALITY": who it is for is known here.
    if (const size_t at = name.find(" @"); at != std::string::npos && at > 0) name.resize(at);
    return name;
}

void pack(const std::string &from, const std::string &to)
{
    fs::create_directories(to + "/printers");
    std::vector<fs::path> files;
    for (const auto &e : fs::directory_iterator(from))
        if (e.path().extension() == ".ini") files.push_back(e.path());
    std::sort(files.begin(), files.end());
    json   list = json::array();
    size_t variants = 0;
    std::set<std::string> ids;
    for (const fs::path &file : files) {
        if (file.stem() == "Templates") continue;
        PresetBundle all;
        all.load_configbundle(file.string(), PresetBundle::LoadSystem, ForwardCompatibilitySubstitutionRule::Disable);
        if (all.vendors.empty()) continue;
        const VendorProfile &vendor = all.vendors.begin()->second;
        // Filaments for printers whose maker has none in it
        for (const VendorProfile::PrinterModel &model : vendor.models) {
            if (model.technology != ptFFF) continue;
            json printer = {{"id", slug(vendor.name + " " + model.id)}, {"name", shown(model.name)}, {"maker", vendor.name},
                            {"variants", json::array()}, {"prints", json::array()}, {"filaments", json::array()}};
            std::map<std::string, size_t> prints, filaments;
            const auto put = [](json &to, std::map<std::string, size_t> &known, const Preset &p, const DynamicPrintConfig &usual, const std::string &printer) {
                const auto [it, added] = known.emplace(p.name, to.size());
                if (added) {
                    json one = {{"name", p.name}, {"label", p.alias.empty() ? trimmed(p.name, printer) : p.alias}, {"config", less(p.config, usual)}};
                    if (p.type == Preset::TYPE_FILAMENT) {
                        one["type"]    = p.config.opt_string("filament_type", 0u);
                        one["brand"]   = p.config.opt_string("filament_vendor");
                        one["color"]   = p.config.opt_string("filament_colour", 0u);
                        one["density"] = p.config.opt_float("filament_density", 0);
                    }
                    to.push_back(std::move(one));
                }
                return it->second;
            };
            for (const Preset &p : all.printers) {
                if (p.is_default || p.printer_technology() != ptFFF || p.config.opt_string("printer_model") != model.id) continue;
                const PresetWithVendorProfile here = all.printers.get_preset_with_vendor_profile(p);
                json v = {{"name", p.name}, {"label", p.config.opt_string("printer_variant")}, {"config", less(p.config, all.printers.default_preset().config)},
                          {"nozzles", p.config.option<ConfigOptionFloats>("nozzle_diameter")->values.size()}, {"prints", json::array()}, {"filaments", json::array()}};
                std::vector<const Preset *> ways, stuffs;
                for (const Preset &q : all.prints)
                    if (!q.is_default && is_compatible_with_printer(all.prints.get_preset_with_vendor_profile(q), here)) ways.push_back(&q);
                for (const Preset &q : all.filaments)
                    if (!q.is_default && is_compatible_with_printer(all.filaments.get_preset_with_vendor_profile(q), here)) stuffs.push_back(&q);
                if (ways.empty() || stuffs.empty()) continue;
                for (const Preset *q : ways) v["prints"].push_back(put(printer["prints"], prints, *q, all.prints.default_preset().config, model.name));
                for (const Preset *q : stuffs) v["filaments"].push_back(put(printer["filaments"], filaments, *q, all.filaments.default_preset().config, model.name));
                json no = json::object();
                for (const Preset *w : ways)
                    for (const Preset *s : stuffs)
                        if (!is_compatible_with_print(all.filaments.get_preset_with_vendor_profile(*s), all.prints.get_preset_with_vendor_profile(*w), here))
                            no[w->name].push_back(filaments[s->name]);
                if (!no.empty()) v["not"] = std::move(no);
                const auto usual = [](const std::vector<const Preset *> &all, std::string name, std::vector<std::string> or_else = {}) {
                    // Some makers have it in quotes.
                    if (name.size() > 1 && name.front() == '"' && name.back() == '"') name = name.substr(1, name.size() - 2);
                    for (const Preset *p : all) if (p->name == name) return p->name;
                    // The named one may not fit this nozzle, but mostly one of the same name does, for another printer or nozzle.
                    or_else.insert(or_else.begin(), trimmed(name, ""));
                    for (const std::string &other : or_else)
                        for (const Preset *p : all)
                            if (!other.empty() && trimmed(p->name, "") == other) return p->name;
                    return all.front()->name;
                };
                v["print"] = usual(ways, p.config.opt_string("default_print_profile"));
                const auto *f = p.config.option<ConfigOptionStrings>("default_filament_profile");
                v["filament"] = usual(stuffs, f && !f->values.empty() ? f->values.front() : "", {"Prusament PLA", "Generic PLA", "PLA"});
                printer["variants"].push_back(std::move(v));
                ++variants;
            }
            if (printer["variants"].empty()) { std::cerr << "Left out: " << model.name << "\n"; continue; }
            // The nozzle that most printers have
            for (size_t k = 0; k < printer["variants"].size(); ++k)
                if (printer["variants"][k]["label"] == "0.4") { printer["usual"] = k; break; }
            const std::string id = printer["id"];
            if (!ids.insert(id).second) throw std::runtime_error("Two printers are called " + id);
            std::ofstream(to + "/printers/" + id + ".json") << printer.dump();
            list.push_back({{"id", id}, {"name", shown(model.name)}, {"maker", vendor.name}});
        }
    }
    std::sort(list.begin(), list.end(), [](const json &a, const json &b) {
        const auto key = [](const json &p) { return std::make_pair(boost::to_lower_copy(p["maker"].get<std::string>()), boost::to_lower_copy(p["name"].get<std::string>())); };
        return key(a) < key(b);
    });
    std::ofstream(to + "/printers.json") << list.dump();
    std::cout << list.size() << " printers with " << variants << " nozzles\n";
}

} // namespace prusa
