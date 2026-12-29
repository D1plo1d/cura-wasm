#include <memo.h>
#include "fast_more.h"
#include "slicer.hpp"

#include <algorithm>
#include <cfloat>
#include <cmath>
#include <numeric>
#include <stdexcept>
#include <thread>

#include "tbb/all.h"

namespace prusa {
using namespace Slic3r;

std::atomic<float>    Slicer::progress{0};
std::atomic<unsigned> Slicer::stop{0};

static void further(float to)
{
    // Threads report out of order; the bar must not go back.
    for (float now = Slicer::progress; now < to && !Slicer::progress.compare_exchange_weak(now, to);) {}
}

Setup &Slicer::first()
{
    if (m_setups.empty()) throw std::runtime_error("No printer is chosen.");
    return m_setups.front();
}

unsigned Slicer::add(const std::string &name, const char *data, size_t size)
{
    m_things[m_next] = {load(name, data, size), name, nullptr};
    return m_next++;
}

std::vector<float> Slicer::triangles(unsigned id) const
{
    const Shape       &s = *m_things.at(id).shape;
    std::vector<float> out;
    out.reserve(s.volume().mesh().its.indices.size() * 9);
    for (const auto &t : s.volume().mesh().its.indices)
        for (int k = 0; k < 3; ++k) out.insert(out.end(), {s.corners[t[k]].x(), s.corners[t[k]].y(), s.corners[t[k]].z()});
    return out;
}
unsigned Slicer::add_painted(const std::string &name, const float *corners, size_t count, const float *places, size_t width, size_t height)
{
    auto p = std::make_shared<Picture>();
    p->width  = width;
    p->height = height;
    p->at.resize(count);
    std::vector<Vec3f> all(count);
    for (size_t i = 0; i < count; ++i) {
        all[i]   = {corners[i * 3], corners[i * 3 + 1], corners[i * 3 + 2]};
        p->at[i] = {places[i * 2], places[i * 2 + 1]};
    }
    p->dots.assign(width * height, 0);
    m_things[m_next] = {joined(all, name, name), name, p};
    return m_next++;
}
std::vector<float> Slicer::places(unsigned id) const
{
    std::vector<float> out;
    if (const auto &p = m_things.at(id).picture)
        for (const auto &at : p->at) out.insert(out.end(), at.begin(), at.end());
    return out;
}
void Slicer::paint(unsigned id, const unsigned char *data, size_t size)
{
    if (const auto &p = m_things.at(id).picture) {
        p->dots.assign(data, data + size);
        p->dots.resize(p->width * p->height);
    }
}

std::vector<Slicer::Object> Slicer::objects(const json &list, size_t printer) const
{
    std::vector<Object> out;
    for (size_t i = 0; i < list.size(); ++i) {
        const json &p  = list[i];
        const bool  by_name = p.is_object();
        // Beds differ, so there can be a place for each printer.
        const json &at = by_name && p.contains("places") && printer < p["places"].size() ? p["places"][printer] : by_name ? p.at("place") : p.at(1);
        Object o;
        o.index = i;
        o.thing = (by_name ? p.at("model") : p.at(0)).get<unsigned>();
        const auto it = m_things.find(o.thing);
        if (it == m_things.end()) throw std::runtime_error("There is no model " + std::to_string(o.thing) + ".");
        o.place = Transform3d::Identity();
        for (int r = 0; r < 3; ++r) {
            for (int c = 0; c < 3; ++c) o.place(r, c) = at.at(r * 3 + c).get<double>();
            o.place(r, 3) = at.at(9 + r).get<double>();
        }
        o.name   = by_name ? p.value("name", it->second.name) : it->second.name;
        o.nozzle = by_name ? p.value("nozzle", 0) : 0;
        o.own    = by_name && p.contains("own") && p["own"].is_object() ? p["own"] : json::object();
        const std::string role = by_name && p.contains("role") && p["role"].is_string() ? p["role"].get<std::string>() : "";
        if (role.empty() || role == "model") o.type = ModelVolumeType::MODEL_PART;
        else if (role == "change" || role == "fill") o.type = ModelVolumeType::PARAMETER_MODIFIER;
        else if (role == "support") o.type = ModelVolumeType::SUPPORT_ENFORCER;
        else if (role == "block") o.type = ModelVolumeType::SUPPORT_BLOCKER;
        else if (role == "cut") o.type = ModelVolumeType::NEGATIVE_VOLUME;
        else throw std::runtime_error("Object " + std::to_string(i) + " cannot be there for " + role + ".");
        for (int k = 0; k < 3; ++k) { o.reach[0][k] = DBL_MAX; o.reach[1][k] = -DBL_MAX; }
        const auto       &v = it->second.shape->volume();
        const Transform3d all = o.place * v.get_matrix();
        for (const Vec3f &c : v.mesh().its.vertices) {
            const Vec3d q = all * c.cast<double>();
            for (int k = 0; k < 3; ++k) { o.reach[0][k] = std::min(o.reach[0][k], q[k]); o.reach[1][k] = std::max(o.reach[1][k], q[k]); }
        }
        out.push_back(std::move(o));
    }
    return out;
}

static double apart(const double (&a)[2][3], const double (&b)[2][3])
{
    const auto gap = [&](int k) { return std::max({a[0][k] - b[1][k], b[0][k] - a[1][k], 0.}); };
    return std::hypot(gap(0), gap(1));
}

// Which objects are in which file: all in one, or each model alone with everything that has a say in it
std::vector<std::vector<size_t>> Slicer::groups(const std::vector<Object> &objects, bool each)
{
    std::vector<size_t> models, rest, all(objects.size());
    std::iota(all.begin(), all.end(), size_t(0));
    for (size_t k : all) (objects[k].type == ModelVolumeType::MODEL_PART ? models : rest).push_back(k);
    if (!each || models.empty()) return {all};
    std::vector<std::vector<size_t>> out;
    for (size_t k : models) {
        out.push_back({k});
        for (size_t r : rest)
            if (apart(objects[k].reach, objects[r].reach) == 0) out.back().push_back(r);
    }
    return out;
}

// In which order files with one model each can be printed while the finished ones stay on the bed, and whether it has to be
// cleared after each instead. Boxes stand for the models, so it is sooner said that it has to than in the original.
std::pair<std::vector<size_t>, bool> Slicer::order(const std::vector<Object> &objects, const std::vector<std::vector<size_t>> &groups, const DynamicPrintConfig &config)
{
    std::vector<size_t> same(groups.size());
    std::iota(same.begin(), same.end(), size_t(0));
    if (groups.size() < 2) return {same, false};
    const double radius = config.opt_float("extruder_clearance_radius"), height = config.opt_float("extruder_clearance_height");
    double       edge   = 0;
    if (config.opt_int("skirts") > 0) edge = config.opt_float("skirt_distance") + config.opt_int("skirts") * 0.6;
    if (config.opt_enum<BrimType>("brim_type") != btNoBrim) edge = std::max(edge, config.opt_float("brim_width"));
    if (config.opt_bool("support_material")) edge += 5;
    if (config.opt_int("raft_layers") > 0) edge += config.opt_float("raft_first_layer_expansion");
    const auto box = [&](size_t g) -> const Object & { return objects[groups[g].front()]; };
    std::vector<size_t> out = same;
    std::stable_sort(out.begin(), out.end(), [&](size_t a, size_t b) { return box(a).reach[1][2] < box(b).reach[1][2]; });
    bool fine = radius > 0 && height > 0;
    for (size_t i = 0; i < out.size(); ++i) {
        // Nothing passes under the gantry that is higher.
        if (i + 1 < out.size() && box(out[i]).reach[1][2] > height) fine = false;
        for (size_t j = i + 1; j < out.size(); ++j)
            if (apart(box(out[i]).reach, box(out[j]).reach) < std::max(radius, 0.) + 2 * edge) fine = false;
    }
    return fine ? std::make_pair(out, false) : std::make_pair(same, true);
}

void Slicer::fill(Model &model, const Setup &setup, const Ready &ready, size_t group) const
{
    const BoundingBoxf bed(ready.config.option<ConfigOptionPoints>("bed_shape")->values);
    const Vec2d        middle = bed.center();
    const int          nozzles = int(ready.config.option<ConfigOptionFloats>("nozzle_diameter")->values.size());
    const auto part = [&](const Object &o) {
        Part p;
        const Thing &t = m_things.at(o.thing);
        const int    n = std::min(o.nozzle, int(setup.nozzles.size()) - 1);
        p.shape = t.picture && o.type == ModelVolumeType::MODEL_PART ? painted(*t.shape, *t.picture, n, nozzles) : t.shape;
        p.place = Eigen::Translation3d(middle.x(), middle.y(), 0) * o.place;
        p.name  = o.name;
        p.type  = o.type;
        for (const auto &[key, value] : o.own.items()) p.own[key] = own_text(key, value);
        // A part that changes others keeps their nozzle unless it was given one.
        if (nozzles > 1 && (o.type == ModelVolumeType::MODEL_PART || (o.type == ModelVolumeType::PARAMETER_MODIFIER && n > 0)))
            p.own["extruder"] = std::to_string(n + 1);
        return p;
    };
    for (size_t k : ready.groups[group]) {
        const Object &o = ready.objects[k];
        if (o.type != ModelVolumeType::MODEL_PART) continue;
        std::vector<Part> parts{part(o)};
        for (size_t r : ready.groups[group])
            if (ready.objects[r].type != ModelVolumeType::MODEL_PART && apart(o.reach, ready.objects[r].reach) == 0)
                parts.push_back(part(ready.objects[r]));
        std::vector<const Part *> list;
        for (const Part &p : parts) list.push_back(&p);
        add_object(model, list);
    }
}

void Slicer::summary(json &to, const Setup &setup, const DynamicPrintConfig &config, const Made &made) const
{
    const BoundingBoxf bed(config.option<ConfigOptionPoints>("bed_shape")->values);
    const auto        &shape = config.option<ConfigOptionPoints>("bed_shape")->values;
    to.update({{"time", made.time}, {"layers", made.layers}, {"filament", made.filament}, {"times", made.times}, {"filaments", made.filaments},
               {"grams", made.grams}, {"grams_each", made.grams_each}, {"bytes", made.gcode.size()}, {"ending", made.text.empty() ? "gcode" : "bgcode"}, {"warnings", made.warnings},
               {"layer_height", config.opt_float("layer_height")},
               {"bed", {{"size", {bed.size().x(), bed.size().y(), config.opt_float("max_print_height")}}, {"belt", nullptr}, {"round", shape.size() > 8}}}});
}

// Bytes of results to keep for other printers
static constexpr size_t MOST_KEPT = 200'000'000;

json Slicer::slice(const json &job)
{
    m_made.clear();
    first();
    progress = 0;
    const json &list = job.is_array() ? job : job.at("objects");
    const bool  each = job.is_object() && job.value("each", false);
    // Nothing in here knows of the other printers.
    std::vector<Ready> all;
    for (size_t k = 0; k < m_setups.size(); ++k) {
        Ready r;
        r.objects = objects(list, k);
        r.groups  = groups(r.objects, each);
        r.config  = m_setups[k].config();
        finish(r.config);
        all.push_back(std::move(r));
    }
    const auto [turns, clear] = order(all[0].objects, all[0].groups, all[0].config);
    m_names.clear();
    for (size_t g : turns) {
        std::string name;
        for (size_t k : all[0].groups[g])
            if (all[0].objects[k].type == ModelVolumeType::MODEL_PART) { name = all[0].objects[k].name; break; }
        m_names.push_back(name);
    }

    struct Task { size_t turn, setup; Made made; std::string wrong; };
    std::vector<Task>               tasks;
    for (size_t n = 0; n < turns.size(); ++n)
        for (size_t k = 0; k < all.size(); ++k) tasks.push_back({n, k, {}, {}});
    std::vector<std::atomic<float>> far(tasks.size());
    // One print after the other has all cores for its shapes, and finds those that the ones before it had too. The next one
    // starts while the file of the last is written, on another thread: one print within the other would take more stack than
    // Safari has.
    // Those with the same layers have much in common, others nothing, so they go after each other.
    std::vector<std::string> alike;
    for (const Task &t : tasks) {
        std::string s = std::to_string(t.turn);
        for (const char *key : {"nozzle_diameter", "first_layer_height", "layer_height", "raft_layers", "perimeter_extrusion_width", "external_perimeter_extrusion_width"})
            s += "/" + all[t.setup].config.option(key)->serialize();
        alike.push_back(s);
    }
    std::vector<size_t> line(tasks.size());
    std::iota(line.begin(), line.end(), 0);
    std::stable_sort(line.begin(), line.end(), [&](size_t a, size_t b) { return alike[a] < alike[b]; });
    std::vector<size_t> group; // How many of the same layers are still to come, with each in line
    const auto layers = [&](size_t at) { const std::string &s = alike[line[at]]; size_t p = 0; for (int k = 0; k < 5 && p != s.npos; ++k) p = s.find('/', p + 1); return s.substr(0, p); };
    for (size_t at = 0; at < line.size(); ++at) group.push_back(at > 0 && layers(at) == layers(at - 1) ? 1 : at + 1 < line.size() && layers(at) == layers(at + 1) ? 2 : 0);
    const auto tell = [] {
        if (!memo::store.on() || !std::getenv("TELL")) return;
        for (unsigned k = 0; k < memo::store.KINDS; ++k)
            if (memo::store.new_ones(k)) std::fprintf(stderr, "%u: %zu found, %zu new\n", k, memo::store.again(k), memo::store.new_ones(k));
        std::fprintf(stderr, "%zu kB\n", memo::store.bytes() / 1000);
    };
    if (tasks.size() > 1) memo::lasting.open(MOST_KEPT / 4);
    std::function<void(size_t)> from = [&](size_t at) {
        for (bool next = false; at < tasks.size() && !next; ++at) {
            // 2: the first of some, 1: one more of them, 0: one of its own kind
            tell();
            if (group[at] == 2) { memo::store.open(MOST_KEPT); fast_memo(MOST_KEPT / 2); } else if (group[at] == 0) { memo::store.close(); fast_memo(0); }
            const size_t i = line[at];
            Task &t = tasks[i];
            try {
                const Ready &r = all[t.setup];
                Model        model;
                fill(model, m_setups[t.setup], r, turns[t.turn]);
                if (watch) watch(i, model, r.config);
                t.made = prusa::slice(model, r.config, [&](float p) {
                    far[i] = p;
                    further(std::accumulate(far.begin(), far.end(), 0.f, [](float a, const std::atomic<float> &b) { return a + b.load(); }) / float(far.size()));
                    return stop == 0;
                }, true, [&](const std::function<void()> &write) {
                    std::exception_ptr wrong;
                    const auto me = std::this_thread::get_id();
                    tbb::own_each(2, [&](size_t k) {
                        if (k == 0) {
                            try { write(); } catch (...) { wrong = std::current_exception(); }
                        } else if (std::this_thread::get_id() != me) {
                            next = true;
                            from(at + 1);
                        }
                    }, true);
                    if (wrong) std::rethrow_exception(wrong);
                });
                far[i] = 1;
            } catch (const std::exception &e) { t.wrong = e.what()[0] ? e.what() : "This could not be sliced."; }
        }
    };
    from(0);
    tell();
    memo::store.close();
    fast_memo(0);
    memo::lasting.close();

    json files = json::array();
    for (Task &t : tasks) {
        const Setup &s = m_setups[t.setup];
        const Ready &r = all[t.setup];
        json         file = {{"printer", t.setup}, {"printer_id", s.printer["id"]}, {"printer_name", s.printer["name"]}, {"group", t.turn}, {"title", m_names[t.turn]}};
        for (size_t k : r.groups[turns[t.turn]]) file["objects"].push_back(r.objects[k].index);
        if (!t.wrong.empty()) {
            // The one that is shown has to work, and a stop stops all.
            if (t.wrong == "Stopped." || tasks.size() == 1) throw std::runtime_error(t.wrong);
            file["error"] = t.wrong;
        } else {
            summary(file, s, r.config, t.made);
            file["file"] = m_made.size();
            m_made.push_back({t.setup, t.turn, std::move(t.made)});
        }
        files.push_back(std::move(file));
    }
    progress = 1;
    // Files for several printers do not end up on the same bed.
    return {{"files", files}, {"clear", clear || m_setups.size() > 1}};
}

json Slicer::about(const json &keys) const
{
    json out = json::array();
    for (const Setup &s : m_setups) {
        const DynamicPrintConfig config = s.config();
        json values = json::object(), nozzles = json::array();
        for (const json &k : keys) {
            const ConfigOption *o = config.option(k.get<std::string>());
            values[k.get<std::string>()] = o ? as_json(*o, 0) : json();
        }
        size_t changed = s.changes.size();
        for (const Choice &c : s.nozzles) {
            nozzles.push_back({{"variant", c.variant}, {"material", c.material}});
            changed += c.own.size();
        }
        out.push_back({{"id", s.printer["id"]}, {"name", s.printer["name"]}, {"quality", s.print()["label"]}, {"nozzles", nozzles}, {"changed", changed}, {"values", values}});
    }
    return out;
}

// What the `.printpack` says about each file of a print. The worker puts them together with crates/gcode-pack.
json Slicer::bundle(size_t group) const
{
    json out = json::array();
    for (size_t k = 0; k < m_made.size(); ++k) {
        const File &f = m_made[k];
        if (f.group != group) continue;
        const Setup &s = m_setups[f.setup];
        json nozzles = json::array();
        for (const Choice &c : s.nozzles) nozzles.push_back({{"variant", c.variant}, {"material", c.material}});
        out.push_back({{"file", k}, {"name", s.printer["name"]},
                       {"about", {{"printer", s.printer["id"]}, {"print", m_names[group]}, {"quality", s.quality}, {"nozzles", nozzles},
                                  {"time", std::round(f.made.time)}, {"filament", std::round(f.made.filament)}, {"slicer", "PrusaSlicer"}}}});
    }
    return out;
}

json Slicer::call(const std::string &name, const json &a)
{
    if (name == "printer") {
        Setup s(a);
        if (m_setups.empty()) m_setups.push_back(std::move(s)); else m_setups.front() = std::move(s);
    } else if (name == "others") {
        std::vector<Setup> others;
        for (const json &j : a) { others.emplace_back(j.at("printer")); others.back().choose(j); }
        first();
        m_setups.erase(m_setups.begin() + 1, m_setups.end());
        for (Setup &s : others) m_setups.push_back(std::move(s));
    } else if (name == "nozzles") {
        first().count(a.get<size_t>());
    } else if (name == "choose") {
        Setup       &s = first();
        const size_t n = a.value("nozzle", size_t(0));
        json         nozzles = json::array();
        for (size_t k = 0; k < s.nozzles.size(); ++k) nozzles.push_back(json::object());
        if (n < nozzles.size()) nozzles[n]["material"] = a.contains("material") && a["material"].is_string() ? a["material"] : json("");
        // The nozzle's size is that of the whole printer.
        if (a.contains("variant") && a["variant"].is_string()) nozzles[0]["variant"] = a["variant"];
        s.choose({{"quality", a.contains("quality") ? a["quality"] : json("")}, {"nozzles", nozzles}});
    } else if (name == "changes") {
        first().choose({{"changes", a}});
    } else if (name == "nozzleChanges") {
        const size_t n = a.at("nozzle").get<size_t>();
        if (n < first().nozzles.size()) first().nozzles[n].own = a.contains("changes") && a["changes"].is_object() ? a["changes"] : json::object();
    } else if (name == "printers") {
        return about(a.is_array() ? a : json::array());
    } else if (name == "describe") {
        if (a.is_object() && a.contains("object") && a["object"].is_object()) {
            const json own = a["object"].contains("own") && a["object"]["own"].is_object() ? a["object"]["own"] : json::object();
            return tell(first(), a["object"].value("nozzle", 0), &own);
        }
        return tell(first(), a.is_object() && a.contains("nozzle") && a["nozzle"].is_number() ? a["nozzle"].get<int>() : -1, nullptr);
    } else if (name == "remove") {
        m_things.erase(a.get<unsigned>());
    } else if (name == "paintable") {
        const Thing &t = m_things.at(a.get<unsigned>());
        auto         p = std::make_shared<Picture>();
        Thing        made{t.picture ? t.shape : paintable(*t.shape, *p), t.name, t.picture ? std::make_shared<Picture>(*t.picture) : p};
        const json   size = {{"id", m_next}, {"width", made.picture->width}, {"height", made.picture->height}};
        m_things[m_next++] = std::move(made);
        return size;
    } else if (name == "slice") {
        return slice(a);
    } else if (name == "bundle") {
        return bundle(a.get<size_t>());
    } else
        throw std::runtime_error("There is no " + name + ".");
    return json();
}

} // namespace prusa
