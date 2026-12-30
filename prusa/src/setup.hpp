// A printer with what was chosen for it, and the settings that come out of that. The data is PrusaSlicer's own vendor
// profiles, made into one file for each printer by `prusa-cli pack`.
#pragma once
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

#include "libslic3r/PrintConfig.hpp"

namespace prusa {

using nlohmann::json;
using Slic3r::DynamicPrintConfig;

struct Choice {
    // The names of the profiles: of the printer with one of its nozzles, and of the filament
    std::string variant, material;
    json        own = json::object();
};

struct Setup {
    json                printer;
    std::string         quality;
    std::vector<Choice> nozzles;
    json                changes = json::object();

    explicit Setup(json printer);
    // `{ quality, nozzles: [{ variant, material }], first: { variant, material }, changes, own: [changes] }`, all of it
    // optional. What does not go together with the printer's nozzle any more goes back to what is usual for that.
    void                choose(const json &what);
    void                count(size_t n);
    size_t              most() const;
    const json         &variant() const;
    const json         &print() const;
    const json         &filament(const std::string &name) const;
    // Names of the profiles that go together with the nozzle, and the filaments with the quality too
    std::vector<std::string> qualities() const, materials() const;
    // The settings as the original puts them together from the three profiles, with the changes on top
    DynamicPrintConfig  config(bool changes = true, int without = -1) const;
#ifdef COMPARE
    DynamicPrintConfig  config_old(bool changes, int without) const;
    json                chosen() const;
#endif
};

// A changed setting as `set_deserialize` reads it, and a setting as the page shows it: number `k` of those that have several values
std::string own_text(const std::string &key, const json &value);
json        as_json(const Slic3r::ConfigOption &option, size_t k);
void        apply(DynamicPrintConfig &to, const json &changes);

// Everything that the settings screen shows. `nozzle`: -1 for the whole printer. `own`: the settings of a model, if it is about one
json tell(const Setup &setup, int nozzle, const json *own);

// Reads PrusaSlicer's `resources/profiles` and writes a file for each printer.
void pack(const std::string &from, const std::string &to);

#ifdef COMPARE
// Has Rust make the same, and says what differs
void compare(const char *what, json with, json result);
json texts(const DynamicPrintConfig &config);
#endif

} // namespace prusa
