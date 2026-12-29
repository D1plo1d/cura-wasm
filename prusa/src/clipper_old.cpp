#include "clipper_old.h"

#include <atomic>
#include <cstdio>
#include <cstdlib>

#define CLIPPERLIB_NAMESPACE_PREFIX Old
#include OLD_CLIPPER
#undef clipper_hpp
#define CLIPPERLIB_USE_XYZ
#include OLD_CLIPPER

static void check(const char *what, bool same)
{
    static std::atomic<size_t> count{0};
    if (!same) { std::fprintf(stderr, "%s: Rust gives something else\n", what); std::abort(); }
    if (std::getenv("TELL_ALL")) std::fprintf(stderr, "%s: the same, %zu\n", what, ++count);
}
template<class Path, class Dot> static Path path(const Dot *p, size_t n)
{
    using P = typename Path::value_type;
    static_assert(sizeof(P) == sizeof(Dot));
    return Path(reinterpret_cast<const P *>(p), reinterpret_cast<const P *>(p) + n);
}
template<class Path, class Found> struct Same {
    const Found                             &found;
    const typename Path::value_type         *at;
    uint32_t                                 k = 0;
    bool                                     fine = true;
    explicit Same(const Found &f) : found(f), at(reinterpret_cast<const typename Path::value_type *>(f.points)) {}
    void next(const Path &p)
    {
        fine = fine && k < found.count && found.heads[k].points == p.size() && std::memcmp(p.data(), at, p.size() * sizeof(p[0])) == 0;
        if (fine) { at += p.size(); ++k; }
    }
    // The nodes of a tree in the order of Rust's are not at hand, so each has to be there under the right parent.
    template<class Node> bool under(const Node &n, int32_t parent, const std::vector<const typename Path::value_type *> &starts)
    {
        size_t c = 0;
        for (uint32_t i = 0; i < found.count; ++i) {
            if (found.heads[i].parent != parent) continue;
            if (c == n.Childs.size()) return false;
            const Node &o = *n.Childs[c++];
            if (o.Contour.size() != found.heads[i].points || o.IsOpen() != (found.heads[i].open != 0) || std::memcmp(o.Contour.data(), starts[i], o.Contour.size() * sizeof(o.Contour[0])) != 0 || !under(o, int32_t(i), starts)) return false;
        }
        return c == n.Childs.size();
    }
    template<class Node> bool all(const Node &tree)
    {
        std::vector<const typename Path::value_type *> starts;
        for (uint32_t i = 0; i < found.count; at += found.heads[i++].points) starts.push_back(at);
        return under(tree, -1, starts);
    }
};
template<class Lib, class Dot, class Found> static void clip(const char *name, typename Lib::Clipper &c, const Dot *points, const FastPath *paths, size_t count, int what, const int32_t *fills, bool preserve_collinear, bool reverse, bool strict, bool tree, const Found &found)
{
    using Path = typename Lib::Path;
    for (size_t i = 0; i < count; points += paths[i++].points) {
        c.PreserveCollinear(paths[i].preserve_collinear != 0);
        c.AddPath(path<Path>(points, paths[i].points), typename Lib::PolyType(paths[i].kind), paths[i].closed != 0);
    }
    c.PreserveCollinear(preserve_collinear);
    c.ReverseSolution(reverse);
    c.StrictlySimple(strict);
    const auto        op = typename Lib::ClipType(what);
    const auto        a = typename Lib::PolyFillType(fills[0]), b = typename Lib::PolyFillType(fills[1]);
    Same<Path, Found> same(found);
    if (tree) {
        typename Lib::PolyTree t;
        const bool             fine = c.Execute(op, t, a, b);
        check(name, fine == (found.fine != 0) && (!fine || same.all(static_cast<const typename Lib::PolyNode &>(t))));
    } else {
        typename Lib::Paths p;
        const bool          fine = c.Execute(op, p, a, b);
        for (const Path &o : p) same.next(o);
        check(name, fine == (found.fine != 0) && (!fine || (same.fine && same.k == found.count)));
    }
}
#define LIB(name, space) \
    struct name { \
        using Clipper = Old::space::Clipper; using Path = Old::space::Path; using Paths = Old::space::Paths; using PolyTree = Old::space::PolyTree; using PolyNode = Old::space::PolyNode; \
        using PolyType = Old::space::PolyType; using ClipType = Old::space::ClipType; using PolyFillType = Old::space::PolyFillType; \
    };
LIB(Flat, ClipperLib)
LIB(High, ClipperLib_Z)

void old_clip(const FastPoint *points, const FastPath *paths, size_t count, int what, const int32_t *fills, bool preserve_collinear, bool reverse, bool strict, bool tree, const FastFound &found)
{
    Flat::Clipper c;
    clip<Flat>("Clipper", c, points, paths, count, what, fills, preserve_collinear, reverse, strict, tree, found);
}
void old_clip_z(const FastPointZ *points, const FastPath *paths, size_t count, int what, const int32_t *fills, bool preserve_collinear, bool reverse, bool strict, const std::vector<int32_t> *heights, bool tree, const FastFoundZ &found)
{
    High::Clipper c;
    size_t        next = 0;
    using P = Old::ClipperLib_Z::IntPoint;
    if (heights) c.ZFillFunction([&](const P &, const P &, const P &, const P &, P &p) { check("Heights", next < heights->size()); p.z() = (*heights)[next++]; });
    clip<High>("Clipper with heights", c, points, paths, count, what, fills, preserve_collinear, reverse, strict, tree, found);
    check("All heights", !heights || next == heights->size());
}
void old_offset(const FastPoint *points, const FastLine *lines, size_t count, double delta, double miter, double arc, bool tree, const FastFound &found)
{
    using namespace Old::ClipperLib;
    // Points that are too near each other are left out already.
    ClipperOffset c(miter, arc);
    for (size_t i = 0; i < count; points += lines[i++].points) c.AddPath(path<Path>(points, lines[i].points), JoinType(lines[i].corner), EndType(lines[i].end));
    if (!tree) {
        Paths p;
        c.Execute(p, delta);
        Same<Path, FastFound> same(found);
        for (const Path &o : p) same.next(o);
        check("ClipperOffset", same.fine && same.k == found.count);
    }
}
