// Lines of plastic that come from Rust
#pragma once
#include <cstring>

#include "in_rust.h"
#include "libslic3r/ExtrusionEntityCollection.hpp"
#include "libslic3r/Flow.hpp"

namespace Slic3r {

// Makes objects of what Rust gives.
struct Plastic {
    FastPlasticHeld *held;
    FastPlastic      all;
    size_t           part{0}, path{0}, point{0};
    explicit Plastic(FastPlasticHeld *held) : held(held), all(fast_plastic_at(held)) {}
    Plastic(const Plastic &) = delete;
    ~Plastic() { fast_plastic_free(held); }

    void check() const
    {
        if (all.failed == 1) throw FlowErrorNegativeSpacing();
        if (all.failed == 2) throw FlowErrorNegativeFlow();
    }
    template<class Path = ExtrusionPath> Path next_path()
    {
        const FastStroke   &h = all.how[path];
        ExtrusionAttributes a(ExtrusionRole(ExtrusionRoleModifiers(ExtrusionRoleModifier(0))), ExtrusionFlow(h.volume, h.width, h.height));
        static_assert(sizeof(a.role) == sizeof(h.role));
        std::memcpy(&a.role, &h.role, sizeof(h.role));
        a.maybe_self_crossing = h.crossing != 0;
        if (h.wall >= 0) a.perimeter_index = uint16_t(h.wall);
        const Point *p = reinterpret_cast<const Point *>(all.points);
        Polyline     l;
        l.points.assign(p + point, p + all.ends[path]);
        point = all.ends[path++];
        return Path(std::move(l), a);
    }
    ExtrusionPaths paths(int count)
    {
        ExtrusionPaths out;
        out.reserve(count);
        while (count-- > 0) out.emplace_back(next_path());
        return out;
    }
    ExtrusionEntity *next()
    {
        const auto &[kind, count] = all.parts[part++];
        switch (kind) {
        case 0:  return count ? new ExtrusionPath(next_path()) : new ExtrusionPathOriented(next_path<ExtrusionPathOriented>());
        case 1:  { auto *row = new ExtrusionMultiPath(); row->paths = paths(count); return row; }
        case 2:  return new ExtrusionLoop(paths(count), elrDefault);
        case 3:  return new ExtrusionLoop(paths(count), elrContourInternalPerimeter);
        default:
            auto *some    = new ExtrusionEntityCollection();
            some->no_sort = kind == 4;
            some->entities.reserve(count);
            for (int i = 0; i < count; ++i) some->entities.emplace_back(next());
            return some;
        }
    }
};
inline FastFlow flat(const Flow &f) { return {f.width(), f.height(), f.spacing(), f.nozzle_diameter(), f.bridge()}; }

#ifdef COMPARE
// All there is to know about lines of plastic
inline void tell(const ExtrusionEntity &e, std::vector<double> &out)
{
    const auto path = [&out](const ExtrusionPath &p) {
        const ExtrusionAttributes &a = p.attributes();
        uint16_t                   role;
        std::memcpy(&role, &a.role, sizeof(role));
        append(out, {double(p.size()), a.mm3_per_mm, a.width, a.height, double(role), double(a.maybe_self_crossing), a.perimeter_index ? *a.perimeter_index : -1.});
        for (const Point &q : p.polyline.points) append(out, {double(q.x()), double(q.y())});
    };
    if (const auto *c = dynamic_cast<const ExtrusionEntityCollection *>(&e)) {
        append(out, {4. + !c->no_sort, double(c->entities.size())});
        for (const ExtrusionEntity *one : c->entities) tell(*one, out);
    } else if (const auto *l = dynamic_cast<const ExtrusionLoop *>(&e)) {
        append(out, {2. + (l->loop_role() == elrContourInternalPerimeter), double(l->paths.size())});
        for (const ExtrusionPath &p : l->paths) path(p);
    } else if (const auto *m = dynamic_cast<const ExtrusionMultiPath *>(&e)) {
        append(out, {1., double(m->paths.size())});
        for (const ExtrusionPath &p : m->paths) path(p);
    } else {
        append(out, {0., double(e.can_reverse())});
        path(static_cast<const ExtrusionPath &>(e));
    }
}
#endif

} // namespace Slic3r
