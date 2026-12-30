// What the settings screen shows. Which settings there are, their order, and when each of them has a say, all come from
// the source of PrusaSlicer's window: see pages.py.
#include <cmath>
#include <map>
#include <set>

#include "libslic3r/Preset.hpp"
#include "one.hpp"
#include "setup.hpp"

namespace prusa {
using namespace Slic3r;

json as_json(const ConfigOption &o, size_t k)
{
    const auto number = [](double v) { return std::isfinite(v) ? json(v) : json("nil"); };
    if (const auto *v = dynamic_cast<const ConfigOptionVectorBase *>(&o)) {
        if (v->empty()) return "";
        k = k < v->size() ? k : 0;
        if (v->nullable() && v->is_nil(k)) return "nil";
        switch (o.type()) {
        case coFloats:
        case coPercents: return number(static_cast<const ConfigOptionVector<double> &>(o).values[k]);
        case coInts: return static_cast<const ConfigOptionVector<int> &>(o).values[k];
        case coBools: return static_cast<const ConfigOptionVector<unsigned char> &>(o).values[k] != 0;
        case coStrings: return static_cast<const ConfigOptionStrings &>(o).values[k];
        case coPoints: return o.serialize();
        default: return v->vserialize()[k];
        }
    }
    switch (o.type()) {
    case coFloat:
    case coPercent: return number(static_cast<const ConfigOptionFloat &>(o).value);
    case coInt: return static_cast<const ConfigOptionInt &>(o).value;
    case coBool: return static_cast<const ConfigOptionBool &>(o).value;
    case coString: return static_cast<const ConfigOptionString &>(o).value;
    default: return o.serialize();
    }
}

struct Place { const char *kind, *page, *group, *key; };
static const Place PLACES[] = {
#include "pages.inc"
};
// What the window adds in ways of its own, a button for the bed and loops over names
static const Place BED = {"printer", "General", "Size and coordinates", "bed_shape"}, FILAMENT[] = {
#define P(key) {"filament", "Filament Overrides", "", "filament_" key}
    P("retract_length"), P("retract_lift"), P("travel_ramping_lift"), P("travel_max_lift"), P("travel_slope"), P("travel_lift_before_obstacle"),
    P("retract_lift_above"), P("retract_lift_below"), P("retract_speed"), P("deretract_speed"), P("retract_restart_extra"), P("retract_before_travel"),
    P("retract_layer_change"), P("wipe"), P("retract_before_wipe"), P("retract_length_toolchange"), P("retract_restart_extra_toolchange"), P("seam_gap_distance"),
#undef P
    {"filament", "Temperature", "", "idle_temperature"},
}, PRINTER[] = {
#define P(key) {"printer", "Machine limits", "", "machine_" key}
    P("max_feedrate_x"), P("max_feedrate_y"), P("max_feedrate_z"), P("max_feedrate_e"),
    P("max_acceleration_x"), P("max_acceleration_y"), P("max_acceleration_z"), P("max_acceleration_e"),
    P("max_acceleration_extruding"), P("max_acceleration_retracting"), P("max_acceleration_travel"),
    P("max_jerk_x"), P("max_jerk_y"), P("max_jerk_z"), P("max_jerk_e"), P("max_junction_deviation"),
    P("min_extruding_rate"), P("min_travel_rate"),
#undef P
#define P(key) {"printer", "Single extruder MM setup", "", key}
    P("cooling_tube_retraction"), P("cooling_tube_length"), P("parking_pos_retraction"), P("extra_loading_move"), P("high_current_on_filament_swap"), P("multimaterial_purging"),
#undef P
};
static std::vector<Place> places()
{
    std::vector<Place> out, last;
    std::set<std::string> there;
    const auto add = [&](std::vector<Place> &to, const Place &p) { if (there.insert(p.key).second) to.push_back(p); };
    add(last, BED);
    for (const Place &p : PLACES) add(std::string(p.kind) == "printer" ? last : out, p);
    for (const Place &p : FILAMENT) add(out, p);
    for (const Place &p : PRINTER) add(last, p);
    out.insert(out.end(), last.begin(), last.end());
    return out;
}

// `ConfigManipulation::toggle_print_fff_options`: which settings have a say with the others as they are
static std::set<std::string> idle(DynamicPrintConfig all)
{
    std::set<std::string> out;
    const auto            toggle_field = [&](const std::string &key, bool on) { if (on) out.erase(key); else out.insert(key); };
    DynamicPrintConfig   *config = &all;
#include "rules.inc"
    return out;
}

#ifdef COMPARE
static json tell_old(const Setup &setup, int nozzle, const json *own);
json tell(const Setup &setup, int nozzle, const json *own)
{
    json with = setup.chosen();
    with["nozzle"] = nozzle;
    if (own) with["own"] = *own;
    try {
        DynamicPrintConfig all = setup.config();
        if (own) apply(all, *own);
        finish(all);
    } catch (const std::exception &) {}
    try {
        json out = tell_old(setup, nozzle, own);
        compare("tell", with, out);
        return out;
    } catch (const std::exception &e) { compare("tell", with, {{"error", e.what()}}); throw; }
}
#define tell tell_old
static
#endif
json tell(const Setup &setup, int nozzle, const json *own)
{
    const size_t       n     = size_t(std::max(nozzle, 0)) < setup.nozzles.size() ? size_t(std::max(nozzle, 0)) : 0;
    DynamicPrintConfig now   = setup.config();
    // Without the changes that can be taken back here
    DynamicPrintConfig plain = own ? now : nozzle < 0 ? setup.config(false) : setup.config(true, int(n));
    json               changed;
    if (own) {
        apply(now, *own);
        changed = *own;
    } else
        changed = nozzle < 0 ? setup.changes : setup.nozzles[n].own;
    now.normalize_fdm();
    const auto        off     = idle(now);
    const ConfigDef  &def     = *now.def();
    static const std::set<std::string> per_object = [] {
        std::set<std::string> keys;
        for (const auto &list : {PrintObjectConfig::defaults().keys(), PrintRegionConfig::defaults().keys()}) keys.insert(list.begin(), list.end());
        return keys;
    }();

    json categories = json::array(), settings = json::array();
    std::set<std::string> there;
    static const std::vector<Place> all = places();
    for (const Place &p : all) {
        const ConfigOptionDef *d = def.get(p.key);
        const ConfigOption    *o = now.option(p.key);
        if (!d || !o || d->printer_technology == ptSLA || std::string(p.page) == "Dependencies") continue;
        const bool filament = std::string(p.kind) == "filament", many = !d->is_scalar();
        if (own ? !per_object.count(p.key) : nozzle >= 0 && !(filament && many)) continue;
        // A printer's own settings come last, as they are set once if ever.
        const std::string machine = std::string(p.kind) == "printer" ? "machine_settings" : "";
        const std::string category = !machine.empty() ? (std::string(p.page) == "Custom G-code" ? "machine_gcode" : machine) : std::string(p.kind) + "/" + p.page;
        const std::string label = !machine.empty() ? (category == machine ? "Printer" : "Printer: custom G-code") :
                                  filament && std::string(p.page) != "Filament" ? std::string("Filament: ") + p.page : p.page;
        if (there.insert(category).second) categories.push_back({category, label});
        std::string name = d->full_label.empty() ? d->label : d->full_label;
        // In the window some only have a name together with what they stand next to, as "Min" after "Layer height limits".
        if (d->full_label.empty() && name.find(' ') == std::string::npos && *p.group) name = std::string(p.group) + ": " + name;
        json s = {{"key", p.key}, {"label", name}, {"about", d->tooltip}, {"unit", d->sidetext == "%" ? "%" : d->sidetext},
                  {"category", category}, {"depth", 0}, {"value", as_json(*o, n)}, {"enabled", !off.count(p.key)}};
        if (d->sidetext.size() > 12) s["unit"] = "";
        const bool closed = d->enum_def && d->enum_def->has_values();
        switch (d->type) {
        case coFloat: case coFloats: case coPercent: case coPercents: s["kind"] = d->nullable ? "str" : "float"; break;
        case coInt: case coInts: s["kind"] = d->nullable || closed ? "str" : "int"; break;
        case coBool: case coBools: s["kind"] = d->nullable ? "str" : "bool"; break;
        case coEnum: case coEnums: s["kind"] = "enum"; break;
        default: s["kind"] = "str";
        }
        if (d->type == coEnum || d->type == coEnums) {
            s["options"] = json::array();
            for (size_t k = 0; closed && k < d->enum_def->values().size(); ++k) s["options"].push_back({d->enum_def->value(int(k)), d->enum_def->label(int(k))});
        }
        if (d->nullable) s["about"] = d->tooltip + (d->tooltip.empty() ? "" : "\n\n") + "\"nil\" leaves it to the printer.";
        if (s["kind"] == "float" || s["kind"] == "int") {
            if (d->min > -FLT_MAX / 2 && d->min != INT_MIN) s["min"] = d->min;
            if (d->max < FLT_MAX / 2 && d->max != INT_MAX) s["max"] = d->max;
        }
        if (changed.contains(p.key))
            if (const ConfigOption *was = plain.option(p.key)) s["original"] = as_json(*was, n);
        // One for normal and one for quiet printing
        if (std::string(p.key).rfind("machine_m", 0) == 0 && many) {
            s["kind"] = "str";
            s["value"] = o->serialize();
            if (s.contains("original")) s["original"] = plain.option(p.key)->serialize();
        }
        settings.push_back(std::move(s));
    }

    const auto names = [](const json &list, const std::vector<std::string> &some) {
        json out = json::array();
        for (const std::string &name : some)
            for (const json &p : list)
                if (p["name"] == name) out.push_back({name, p["label"]});
        return out;
    };
    json variants = json::array(), nozzles = json::array(), materials = json::array();
    for (const json &v : setup.printer["variants"]) variants.push_back({v["name"], v["label"]});
    const auto choice = [&](const Choice &c) { return json{{"variant", c.variant}, {"material", c.material}, {"quality", setup.quality}}; };
    for (const Choice &c : setup.nozzles) nozzles.push_back(choice(c));
    for (const std::string &name : setup.materials()) {
        const json &f = setup.filament(name);
        materials.push_back({{"id", name}, {"name", f["label"]}, {"brand", f["brand"]}, {"type", f["type"]}, {"color", f["color"]}, {"density", f["density"]}});
    }
    return {{"slicer", "prusa"},
            {"printer", {{"id", setup.printer["id"]}, {"name", setup.printer["name"]}, {"maker", setup.printer["maker"]}, {"nozzles", setup.most()}}},
            {"variants", variants}, {"variants_name", "Nozzle size"}, {"qualities", names(setup.printer["prints"], setup.qualities())}, {"exclude_materials", json::array()},
            {"materials", materials}, {"choice", choice(setup.nozzles[n])}, {"nozzles", nozzles}, {"categories", categories}, {"settings", settings}};
}

} // namespace prusa
