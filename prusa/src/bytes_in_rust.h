// Hands a lot over to Rust at once
#pragma once
#include <cstring>
#include <functional>
#include <string>

#include "in_rust.h"
#include "libslic3r/Config.hpp"
#include "libslic3r/ExtrusionEntity.hpp"
#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/GCode/WipeTower.hpp"

namespace Slic3r {

// Packs what `Stream` in crates/prusa-fast/src/stream.rs unpacks.
struct Bytes {
    std::string s;
    template<class T> void put(T v)
    {
        if constexpr (std::is_same_v<T, bool>) s.push_back(v);
        else s.append(reinterpret_cast<const char *>(&v), sizeof(v));
    }
    void size(size_t n) { put(uint32_t(n)); }
    void text(const std::string &t) { size(t.size()), s.append(t); }
    void point(const Point &p) { put(int32_t(p.x())), put(int32_t(p.y())); }
    void points(const Points &p) { size(p.size()), s.append(reinterpret_cast<const char *>(p.data()), p.size() * sizeof(Point)); }
    void place(const Vec2f &p) { put(p.x()), put(p.y()); }
    template<class List, class F> void list(const List &l, const F &f)
    {
        size(l.size());
        for (const auto &one : l) f(one);
    }
    const uint8_t *data() const { return reinterpret_cast<const uint8_t *>(s.data()); }

    void islands(const ExPolygons &all)
    {
        size_t n = 0;
        for (const ExPolygon &e : all) n += 1 + e.holes.size();
        size(n);
        for (const ExPolygon &e : all) {
            put(false), points(e.contour.points);
            for (const Polygon &h : e.holes) put(true), points(h.points);
        }
    }
    // `types`: with what each is
    void settings(const ConfigBase &c, bool types = false)
    {
        const auto number  = [this](double v, bool percent = false) { put(v), put(percent); };
        const auto numbers = [&](const auto *v) { list(v->values, [&](const auto &v) { number(double(v)); }); };
        list(c.keys(), [&](const std::string &key) {
            const ConfigOption *o = c.option(key);
            text(key);
            if (types) size(size_t(o->type()));
            std::vector<std::string> texts;
            switch (o->type()) {
            case coFloat: size(1), number(o->getFloat()); break;
            case coPercent: size(1), number(o->getFloat(), true); break;
            case coInt: case coEnum: size(1), number(o->getInt()); break;
            case coBool: size(1), number(o->getBool()); break;
            case coFloatOrPercent: { const auto *v = static_cast<const ConfigOptionFloatOrPercent *>(o); size(1), number(v->value, v->percent); break; }
            case coFloats: case coPercents: numbers(static_cast<const ConfigOptionVector<double> *>(o)); break;
            case coInts: numbers(static_cast<const ConfigOptionVector<int> *>(o)); break;
            case coBools: numbers(static_cast<const ConfigOptionVector<unsigned char> *>(o)); break;
            case coFloatsOrPercents: list(static_cast<const ConfigOptionVector<FloatOrPercent> *>(o)->values, [&](const FloatOrPercent &v) { number(v.value, v.percent); }); break;
            case coPoints: { const auto &v = static_cast<const ConfigOptionVector<Vec2d> *>(o)->values; size(v.size() * 2); for (const Vec2d &p : v) number(p.x()), number(p.y()); break; }
            case coString: size(0), texts = {static_cast<const ConfigOptionString *>(o)->value}; break;
            case coStrings: size(0), texts = static_cast<const ConfigOptionVector<std::string> *>(o)->values; break;
            case coEnums: {
                const auto *v = static_cast<const ConfigOptionVectorBase *>(o);
                size(v->size());
                for (size_t i = 0; i < v->size(); ++i) number(static_cast<const ConfigOptionEnumsGeneric *>(o)->values[i]);
                break;
            }
            default: size(0);
            }
            list(texts, [this](const std::string &t) { text(t); });
        });
    }
    void line(const ExtrusionPath &p)
    {
        const ExtrusionAttributes &a = p.attributes();
        uint16_t                   role;
        std::memcpy(&role, &a.role, sizeof(role));
        put(a.mm3_per_mm), put(a.width), put(a.height), put(int32_t(role)), put(a.maybe_self_crossing), put(int32_t(a.perimeter_index ? *a.perimeter_index : -1));
        put(a.overhang_attributes.has_value());
        if (const auto &o = a.overhang_attributes) put(o->start_distance_from_prev_layer), put(o->end_distance_from_prev_layer), put(o->proximity_to_curled_lines);
        points(p.polyline.points);
    }
    // `over`: which nozzles print it to be cleaned, for a collection
    using Over = std::function<void(const ExtrusionEntityCollection &)>;
    void part(const ExtrusionEntity &e, const Over &over)
    {
        const auto lines = [this](const ExtrusionPaths &all) { list(all, [this](const ExtrusionPath &p) { line(p); }); };
        if (const auto *c = dynamic_cast<const ExtrusionEntityCollection *>(&e)) {
            put(int32_t(c->no_sort ? 4 : 5));
            over(*c);
            list(c->entities, [&](const ExtrusionEntity *one) { part(*one); });
        } else if (const auto *l = dynamic_cast<const ExtrusionLoop *>(&e)) put(int32_t(3)), lines(l->paths);
        else if (const auto *m = dynamic_cast<const ExtrusionMultiPath *>(&e)) put(int32_t(2)), lines(m->paths);
        else put(int32_t(e.can_reverse())), line(static_cast<const ExtrusionPath &>(e));
    }
    void part(const ExtrusionEntity &e) { part(e, [this](const ExtrusionEntityCollection &) { size(0); }); }
    void change(const WipeTower::ToolChangeResult &c)
    {
        put(c.print_z), put(c.layer_height), text(c.gcode), place(c.start_pos), place(c.end_pos), put(c.priming), put(c.force_travel), size(c.initial_tool), put(int32_t(c.new_tool));
        list(c.wipe_path, [this](const Vec2f &p) { place(p); });
        list(c.extrusions, [this](const WipeTower::Extrusion &e) { place(e.pos), put(e.width); });
    }
};

} // namespace Slic3r
