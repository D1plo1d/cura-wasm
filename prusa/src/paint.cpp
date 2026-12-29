// Painted models. The page paints on a picture on which each triangle has a patch of its own; PrusaSlicer wants the triangles
// cut into smaller ones, each of which is painted or not.
#include <algorithm>
#include <cmath>
#include <cstring>
#include <map>
#include <numeric>
#include <stdexcept>
#include <unordered_map>

#include "slicer.hpp"

namespace prusa {
using namespace Slic3r;

// Longer lines than this are cut in half, so that patches fit on the picture.
static constexpr float  LONG = 40;
// The largest picture that every phone can show
static constexpr size_t MOST = 4096;
// Spare dots around each patch, so that rounding never ends up in another one
static constexpr size_t PAD  = 1;
// How large a dot is in millimetres, if the model is not too large for that
static constexpr float  FINE = 0.25f;

using Corners = std::array<Vec3f, 3>;
static float far(const Vec3f &a, const Vec3f &b) { return (a - b).norm(); }
static int   longest(const Corners &t)
{
    const float d[3] = {far(t[0], t[1]), far(t[1], t[2]), far(t[2], t[0])};
    return int(std::max_element(d, d + 3) - d);
}

std::shared_ptr<Shape> paintable(const Shape &from, Picture &picture)
{
    std::vector<Corners> todo, all;
    for (const auto &t : from.volume().mesh().its.indices) todo.push_back({from.corners[t[0]], from.corners[t[1]], from.corners[t[2]]});
    std::reverse(todo.begin(), todo.end());
    while (!todo.empty()) {
        const Corners t = todo.back();
        todo.pop_back();
        // The longest line first, or else flat triangles would never end. Those that share a line cut it at the same spot.
        const int   k = longest(t);
        const Vec3f a = t[k], b = t[(k + 1) % 3], c = t[(k + 2) % 3];
        if (far(a, b) <= LONG || all.size() + todo.size() > 10000000) { all.push_back(t); continue; }
        const Vec3f m = (a + b) * 0.5f;
        todo.push_back({m, b, c});
        todo.push_back({a, m, c});
    }

    struct Flat { int k; float base, along, up; };
    std::vector<Flat> flat;
    for (const Corners &t : all) {
        const int   k = longest(t);
        const Vec3f a = t[k], b = t[(k + 1) % 3], c = t[(k + 2) % 3];
        const float base = far(a, b);
        if (base == 0) { flat.push_back({k, 0, 0, 0}); continue; }
        const float along = (b - a).dot(c - a) / base;
        flat.push_back({k, base, std::clamp(along, 0.f, base), std::sqrt(std::max(0.f, (c - a).squaredNorm() - along * along))});
    }
    for (float dot = FINE;; dot *= 1.4f) {
        if (dot > 1000) throw std::runtime_error("This model has too many triangles to paint it.");
        const auto size = [&](float d) { return size_t(std::ceil(d / dot)) + 1 + 2 * PAD; };
        size_t     area = 0, wide = 0;
        for (const Flat &f : flat) { area += size(f.base) * size(f.up); wide = std::max(wide, size(f.base)); }
        size_t width = 256;
        while (width < MOST && width * width <= area) width *= 2;
        if (wide > width) continue;
        std::vector<size_t> order(flat.size());
        std::iota(order.begin(), order.end(), size_t(0));
        std::stable_sort(order.begin(), order.end(), [&](size_t a, size_t b) { return size(flat[a].up) > size(flat[b].up); });
        size_t x = 0, y = 0, high = 0;
        std::vector<std::pair<size_t, size_t>> at(flat.size());
        for (size_t i : order) {
            const size_t w = size(flat[i].base), h = size(flat[i].up);
            if (x + w > width) { x = 0; y += high; high = 0; }
            at[i] = {x, y};
            x += w;
            high = std::max(high, h);
        }
        const size_t height = std::max<size_t>(y + high, 1);
        if (height > MOST) continue;
        picture.width = width;
        picture.height = height;
        picture.at.resize(all.size() * 3);
        for (size_t i = 0; i < all.size(); ++i) {
            const auto [k, base, along, up] = flat[i];
            const auto spot = [&, from = at[i]](float u, float w) -> std::array<float, 2> {
                return {(float(from.first + PAD) + 0.5f + u / dot) / float(width), (float(from.second + PAD) + 0.5f + w / dot) / float(height)};
            };
            picture.at[i * 3 + k]           = spot(0, 0);
            picture.at[i * 3 + (k + 1) % 3] = spot(base, 0);
            picture.at[i * 3 + (k + 2) % 3] = spot(along, up);
        }
        picture.dots.assign(width * height, 0);
        break;
    }

    std::vector<Vec3f> corners;
    corners.reserve(all.size() * 3);
    for (const Corners &t : all) corners.insert(corners.end(), t.begin(), t.end());
    return joined(corners, from.object().name, from.object().input_file);
}

std::shared_ptr<Shape> joined(const std::vector<Vec3f> &corners, const std::string &name, const std::string &path)
{
    // Corners at the same place are one.
    indexed_triangle_set its;
    struct Hash { size_t operator()(const std::array<uint32_t, 3> &k) const { return k[0] * 73856093u ^ k[1] * 19349663u ^ k[2] * 83492791u; } };
    std::unordered_map<std::array<uint32_t, 3>, int, Hash> known;
    for (size_t i = 0; i + 2 < corners.size(); i += 3) {
        stl_triangle_vertex_indices f;
        for (int k = 0; k < 3; ++k) {
            const Vec3f             p = corners[i + k] + Vec3f::Zero(); // -0 is 0
            std::array<uint32_t, 3> key;
            std::memcpy(key.data(), p.data(), 12);
            const auto [it, added] = known.emplace(key, int(its.vertices.size()));
            if (added) its.vertices.push_back(p);
            f[k] = it->second;
        }
        its.indices.push_back(f);
    }
    auto shape = std::make_shared<Shape>();
    shape->put(name, path, TriangleMesh(std::move(its)));
    return shape;
}

namespace {
// Cuts a triangle for as long as there are several colours in it, and writes down what comes out as PrusaSlicer reads it:
// four bits for each, 3 for one that is cut into four, or else its state times four.
struct Cutter {
    const Picture             &p;
    const unsigned char      (&to)[256];
    std::vector<unsigned char> out;
    using Spot = std::array<float, 2>;

    unsigned char at(float x, float y) const
    {
        const size_t u = size_t(std::clamp(x, 0.f, float(p.width - 1))), v = size_t(std::clamp(y, 0.f, float(p.height - 1)));
        return to[p.dots[v * p.width + u]];
    }
    void leaf(unsigned state)
    {
        if (state < 3) { out.push_back((unsigned char) (state << 2)); return; }
        out.push_back(0b1100);
        out.push_back((unsigned char) (state - 3));
    }
    // Whether all dots in it are the same
    bool one(const Spot (&t)[3], unsigned &state) const
    {
        const auto [x0, x1] = std::minmax({t[0][0], t[1][0], t[2][0]});
        const auto [y0, y1] = std::minmax({t[0][1], t[1][1], t[2][1]});
        const auto side = [](const Spot &a, const Spot &b, float x, float y) { return (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]); };
        const float turn = side(t[0], t[1], t[2][0], t[2][1]) < 0 ? -1.f : 1.f;
        state = at((t[0][0] + t[1][0] + t[2][0]) / 3, (t[0][1] + t[1][1] + t[2][1]) / 3);
        for (float y = std::floor(y0) + 0.5f; y <= y1; ++y)
            for (float x = std::floor(x0) + 0.5f; x <= x1; ++x)
                if (side(t[0], t[1], x, y) * turn >= 0 && side(t[1], t[2], x, y) * turn >= 0 && side(t[2], t[0], x, y) * turn >= 0 && at(x, y) != state)
                    return false;
        return true;
    }
    void cut(const Spot (&t)[3], int deep)
    {
        unsigned state;
        const auto  length = [](const Spot &a, const Spot &b) { return std::hypot(a[0] - b[0], a[1] - b[1]); };
        const float most   = std::max({length(t[0], t[1]), length(t[1], t[2]), length(t[2], t[0])});
        if (one(t, state) || most < 1.5f || deep == 9) return leaf(state);
        const auto  mid = [](const Spot &a, const Spot &b) { return Spot{(a[0] + b[0]) / 2, (a[1] + b[1]) / 2}; };
        const Spot  a = mid(t[0], t[1]), b = mid(t[1], t[2]), c = mid(t[2], t[0]);
        out.push_back(3);
        // Its children come last to first: see `TriangleSelector::perform_split` and `deserialize`.
        cut({a, b, c}, deep + 1);
        cut({b, t[2], c}, deep + 1);
        cut({a, t[1], b}, deep + 1);
        cut({t[0], a, c}, deep + 1);
    }
};
} // namespace

std::shared_ptr<Shape> painted(const Shape &shape, const Picture &picture, int own, int nozzles)
{
    auto out   = std::make_shared<Shape>();
    out->model = shape.model;
    out->corners = shape.corners;
    unsigned used = 0;
    for (unsigned char d : picture.dots) used |= d;
    const size_t count = shape.volume().mesh().its.indices.size();
    // Supports, the seam, and the nozzles from the fourth bit on. A nozzle's state is its number, from 1.
    const auto wanted = [](unsigned v) { return (unsigned char) (v == 1 ? 1 : v == 2 ? 2 : 0); };
    for (int what = 0; what < 3; ++what) {
        if (what == 0 ? !(used & 12) : what == 1 ? !(used & 3) : !(used >> 4) || nozzles < 2) continue;
        unsigned char to[256];
        for (unsigned d = 0; d < 256; ++d)
            to[d] = what == 0 ? wanted(d >> 2 & 3) : what == 1 ? wanted(d & 3) : (unsigned char) ((d >> 4) && int(d >> 4) != own + 1 ? std::min(int(d >> 4), nozzles) : 0);
        auto &list = out->paint[what];
        list.resize(count);
        for (size_t i = 0; i < count; ++i) {
            Cutter       c{picture, to, {}};
            Cutter::Spot t[3];
            for (int k = 0; k < 3; ++k) t[k] = {picture.at[i * 3 + k][0] * float(picture.width), picture.at[i * 3 + k][1] * float(picture.height)};
            c.cut(t, 0);
            if (c.out.size() == 1 && c.out[0] == 0) continue;
            // As text it is written from the end.
            std::string text;
            for (auto it = c.out.rbegin(); it != c.out.rend(); ++it) text += "0123456789ABCDEF"[*it];
            list[i] = std::move(text);
        }
        if (std::all_of(list.begin(), list.end(), [](const std::string &s) { return s.empty(); })) list.clear();
    }
    return out;
}

} // namespace prusa
