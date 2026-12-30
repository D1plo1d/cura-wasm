#include "setup.hpp"

#include <algorithm>
#include <set>
#include <stdexcept>

#include "libslic3r/Preset.hpp"
#include "libslic3r/PresetBundle.hpp"

namespace prusa {
using namespace Slic3r;

std::string own_text(const std::string &key, const json &v)
{
    if (v.is_boolean()) return v.get<bool>() ? "1" : "0";
    if (!v.is_string()) return v.dump();
    // Text comes as it is, with its lines, and not in the form that it has in a profile.
    const ConfigOptionDef *def = FullPrintConfig::defaults().def()->get(key);
    if (def && def->type == coString) return escape_string_cstyle(v.get<std::string>());
    if (def && def->type == coStrings) return escape_strings_cstyle({v.get<std::string>()});
    return v.get<std::string>();
}
static bool belongs(const std::vector<std::string> &keys, const std::string &key) { return std::find(keys.begin(), keys.end(), key) != keys.end(); }

// The text of a setting becomes the setting again, with what it was before as the ground for those that have several values.
void apply(DynamicPrintConfig &to, const json &changes)
{
    for (const auto &[key, value] : changes.items())
        if (to.def()->has(key))
            to.set_deserialize_strict(key, own_text(key, value));
}

static const PresetBundle &defaults()
{
    static const PresetBundle all;
    return all;
}
static DynamicPrintConfig with(DynamicPrintConfig ground, const json &profile)
{
    for (const auto &[key, value] : profile.items())
        ground.set_deserialize_strict(key, value.get<std::string>());
    return ground;
}

Setup::Setup(json p) : printer(std::move(p))
{
    if (!printer["variants"].is_array() || printer["variants"].empty())
        throw std::runtime_error("This is not a printer.");
    const json &all = printer["variants"], &usual = all.at(printer.value("usual", 0));
    nozzles.push_back({usual["name"], usual["filament"]});
    quality = usual["print"];
    choose(json::object());
}
const json &Setup::variant() const
{
    for (const json &v : printer["variants"])
        if (v["name"] == nozzles.front().variant) return v;
    return printer["variants"].front();
}
static const json &named(const json &list, const std::string &name)
{
    for (const json &v : list)
        if (v["name"] == name) return v;
    throw std::runtime_error("There is no " + name + " for this printer.");
}
const json &Setup::print() const { return named(printer["prints"], quality); }
const json &Setup::filament(const std::string &name) const { return named(printer["filaments"], name); }

std::vector<std::string> Setup::qualities() const
{
    std::vector<std::string> out;
    for (const json &k : variant()["prints"]) out.push_back(printer["prints"].at(k.get<size_t>())["name"]);
    return out;
}
std::vector<std::string> Setup::materials() const
{
    std::vector<std::string> out;
    std::set<size_t>         not_these;
    // Few printers have such a list.
    const json &v = variant();
    if (const auto no = v.find("not"); no != v.end() && no->contains(quality))
        for (const json &k : (*no)[quality]) not_these.insert(k.get<size_t>());
    for (const json &k : variant()["filaments"])
        if (!not_these.count(k.get<size_t>())) out.push_back(printer["filaments"].at(k.get<size_t>())["name"]);
    return out;
}
// How many filaments it can hold. The profile says it, as for printers with a changer.
size_t Setup::most() const { return variant().value("nozzles", size_t(1)); }
void   Setup::count(size_t n)
{
    n = std::clamp<size_t>(n, 1, most());
    Choice more = nozzles.front();
    more.own    = json::object();
    nozzles.resize(n, more);
}

void Setup::choose(const json &what)
{
    const auto put = [](std::string &to, const json &from, const char *key) {
        if (from.is_object() && from.contains(key) && from[key].is_string() && !from[key].get_ref<const std::string &>().empty())
            to = from[key];
    };
    put(quality, what, "quality");
    if (what.contains("nozzles") && what["nozzles"].is_array() && !what["nozzles"].empty()) {
        const json &n = what["nozzles"];
        // All extruders of a printer have the same profile.
        if (n.front().is_object()) put(nozzles.front().variant, n.front(), "variant");
        count(n.size());
        for (size_t k = 0; k < nozzles.size(); ++k)
            put(nozzles[k].material, n[k], "material");
    }
    if (what.contains("first")) {
        put(nozzles.front().variant, what["first"], "variant");
        put(nozzles.front().material, what["first"], "material");
    }
    if (what.contains("changes") && what["changes"].is_object()) changes = what["changes"];
    if (what.contains("own") && what["own"].is_array())
        for (size_t k = 0; k < nozzles.size() && k < what["own"].size(); ++k)
            nozzles[k].own = what["own"][k].is_object() ? what["own"][k] : json::object();

    const json &v = variant();
    for (Choice &c : nozzles) c.variant = v["name"];
    if (const auto all = qualities(); !belongs(all, quality)) quality = belongs(all, v["print"]) ? v["print"].get<std::string>() : all.at(0);
    const auto all = materials();
    for (Choice &c : nozzles)
        if (!belongs(all, c.material)) c.material = belongs(all, v["filament"]) ? v["filament"].get<std::string>() : all.at(0);
}

#ifdef COMPARE
extern "C" void fast_setup_differs(const char *text, size_t length, void (*take)(void *, const char *, size_t), void *ctx);
void compare(const char *what, json with, json result)
{
    with["what"]   = what;
    with["result"] = std::move(result);
    const std::string text = with.dump(-1, ' ', false, json::error_handler_t::replace);
    std::string       out;
    fast_setup_differs(text.data(), text.size(), [](void *to, const char *t, size_t n) { static_cast<std::string *>(to)->append(t, n); }, &out);
    if (!out.empty()) std::fprintf(stderr, "%s: something else\n%s\n", what, out.substr(0, 3000).c_str());
}
json texts(const DynamicPrintConfig &config)
{
    json out = json::object();
    for (const std::string &key : config.keys()) out[key] = config.opt_serialize(key);
    return out;
}
json Setup::chosen() const
{
    json all = json::array(), own = json::array();
    for (const Choice &c : nozzles) all.push_back({{"variant", c.variant}, {"material", c.material}}), own.push_back(c.own);
    return {{"printer", printer}, {"choice", {{"quality", quality}, {"nozzles", all}, {"own", own}, {"changes", changes}}}};
}
DynamicPrintConfig Setup::config(bool with_changes, int without) const
{
    json with = chosen(), out;
    with["changes"] = with_changes, with["nozzle"] = without;
    try {
        DynamicPrintConfig made = config_old(with_changes, without);
        compare("config", with, texts(made));
        return made;
    } catch (const std::exception &e) { compare("config", with, {{"error", e.what()}}); throw; }
}
#define config(...) config_old(__VA_ARGS__)
#endif

// `PresetBundle::full_fff_config` with profiles that are not in a bundle
DynamicPrintConfig Setup::config(bool with_changes, int without) const
{
    const PresetBundle      &d     = defaults();
    const DynamicPrintConfig machine = with(d.printers.default_preset().config, variant()["config"]);
    const DynamicPrintConfig way     = with(d.prints.default_preset().config, print()["config"]);
    const size_t             count = machine.option<ConfigOptionFloats>("nozzle_diameter")->values.size();
    std::vector<DynamicPrintConfig> filaments;
    std::vector<std::string>        names;
    for (size_t k = 0; k < count; ++k) {
        // Those that are not in use have the first one's.
        names.push_back((k < nozzles.size() ? nozzles[k] : nozzles.front()).material);
        filaments.push_back(with(d.filaments.default_preset().config, filament(names.back())["config"]));
    }

    DynamicPrintConfig out;
    out.apply(FullPrintConfig::defaults());
    out.apply(way);
    out.apply(d.filaments.default_preset().config);
    out.apply(machine);
    out.apply(d.project_config);
    const auto text = [](const DynamicPrintConfig &c, const char *key) {
        const auto *o = c.option<ConfigOptionString>(key);
        return o ? o->value : std::string();
    };
    std::vector<std::string> for_printers{text(way, "compatible_printers_condition")}, for_prints, inherits{text(way, "inherits")};
    for (const auto &f : filaments) {
        for_printers.push_back(text(f, "compatible_printers_condition"));
        for_prints.push_back(text(f, "compatible_prints_condition"));
        inherits.push_back(text(f, "inherits"));
    }
    inherits.push_back(text(machine, "inherits"));
    // `PresetBundle::update_multi_material_filament_presets`: as many volumes to purge as there are pairs of filaments
    auto        &volumes = out.option<ConfigOptionFloats>("wiping_volumes_matrix")->values;
    const size_t had     = size_t(std::sqrt(volumes.size()) + EPSILON);
    if (count != had) {
        std::vector<double> now;
        for (size_t i = 0; i < count; ++i)
            for (size_t j = 0; j < count; ++j)
                now.push_back(i < had && j < had ? volumes[i * had + j] :
                              i == j ? 0. : machine.opt_float("multimaterial_purging") * filaments[j].option<ConfigOptionPercents>("filament_purge_multiplier")->values.front() / 100.);
        volumes = now;
    }
    if (count <= 1)
        out.apply(filaments.front());
    else
        for (const std::string &key : d.filaments.default_preset().config.keys()) {
            if (key == "compatible_prints" || key == "compatible_printers") continue;
            ConfigOption *to = out.option(key, false);
            if (to->is_scalar()) {
                if (const ConfigOption *from = filaments.front().option(key)) to->set(from);
            } else {
                std::vector<const ConfigOption *> from;
                for (const auto &f : filaments) from.push_back(f.option(key));
                static_cast<ConfigOptionVectorBase *>(to)->set(from);
            }
        }
    for (const char *key : {"compatible_prints", "compatible_prints_condition", "compatible_printers", "compatible_printers_condition", "inherits"})
        out.erase(key);
    for (const char *key : {"perimeter_extruder", "infill_extruder", "solid_infill_extruder", "support_material_extruder", "support_material_interface_extruder"})
        // A few makers have 0 where there has to be a number. For supports it stands for whichever is in use.
        if (auto *o = out.option<ConfigOptionInt>(key)) o->value = std::clamp(o->value, key[0] == 's' && key[1] == 'u' ? 0 : 1, int(count));
    out.option<ConfigOptionString>("print_settings_id", true)->value    = quality;
    out.option<ConfigOptionStrings>("filament_settings_id", true)->values = names;
    out.option<ConfigOptionString>("printer_settings_id", true)->value  = variant()["name"];
    out.option<ConfigOptionString>("physical_printer_settings_id", true)->value.clear();
    const auto some = [&](std::vector<std::string> all, const char *key) {
        if (std::any_of(all.begin(), all.end(), [](const std::string &s) { return !s.empty(); }))
            out.set_key_value(key, new ConfigOptionStrings(std::move(all)));
    };
    some(std::move(for_printers), "compatible_printers_condition_cummulative");
    some(std::move(for_prints), "compatible_prints_condition_cummulative");
    some(std::move(inherits), "inherits_cummulative");
    out.option<ConfigOptionEnumGeneric>("printer_technology", true)->value = ptFFF;

    if (with_changes) apply(out, changes);
    // Those of one nozzle stand at its place in the list.
    for (size_t k = 0; k < nozzles.size(); ++k)
        if (int(k) != without)
            for (const auto &[key, value] : nozzles[k].own.items()) {
                auto *to = dynamic_cast<ConfigOptionVectorBase *>(out.option(key, true));
                if (!to) continue;
                std::unique_ptr<ConfigOption> one(to->clone());
                one->deserialize(own_text(key, value));
                if (to->size() < count) to->resize(count, nullptr);
                to->set_at(one.get(), k, 0);
            }
    return out;
}

#undef config
} // namespace prusa
