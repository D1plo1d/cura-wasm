#include "clipper.hpp"

#ifdef COMPARE
#include "../../src/clipper_old.h"
#endif

#ifdef CLIPPERLIB_NAMESPACE_PREFIX
namespace CLIPPERLIB_NAMESPACE_PREFIX {
#endif
#ifdef CLIPPERLIB_USE_XYZ
namespace ClipperLib_Z {
#else
namespace ClipperLib {
#endif

using Dot = std::remove_const_t<std::remove_pointer_t<decltype(Found::points)>>;
static_assert(sizeof(IntPoint) == sizeof(Dot));
static const Dot *dots(const std::vector<IntPoint> &p) { return reinterpret_cast<const Dot *>(p.data()); }

int PolyTree::Total() const
{
    // The outermost one is still there when what it had inside has taken its place.
    const int n = int(AllNodes.size());
    return !Childs.empty() && Childs.front() != &AllNodes.front() ? n - 1 : n;
}
void PolyTree::RemoveOutermostPolygon()
{
    if (ChildCount() == 1 && Childs[0]->ChildCount() > 0) {
        PolyNode *outer = Childs.front();
        Childs = std::move(outer->Childs);
        for (PolyNode *c : Childs) c->Parent = this;
    } else
        Clear();
}
void PolyTree::CopyTo(PolyTree &to) const
{
    to.Clear();
    to.AllNodes.reserve(AllNodes.size());
    for (const PolyNode &n : AllNodes) {
        to.AllNodes.emplace_back();
        to.AllNodes.back().Contour  = n.Contour;
        to.AllNodes.back().m_IsOpen = n.m_IsOpen;
    }
    const auto put = [&](const PolyNode &from, PolyNode &at) {
        at.Childs.reserve(from.Childs.size());
        for (const PolyNode *c : from.Childs) at.AddChild(to.AllNodes[c - AllNodes.data()]);
    };
    for (size_t i = 0; i < AllNodes.size(); ++i) put(AllNodes[i], to.AllNodes[i]);
    put(*this, to);
}
void PolyTree::Take(const Found &found)
{
    Clear();
    AllNodes.reserve(found.count);
    const IntPoint *p = reinterpret_cast<const IntPoint *>(found.points);
    for (const FastHead *h = found.heads; h != found.heads + found.count; p += h->points, ++h) {
        AllNodes.emplace_back();
        AllNodes.back().Contour.assign(p, p + h->points);
        AllNodes.back().m_IsOpen = h->open != 0;
    }
    for (uint32_t i = 0; i < found.count; ++i)
        (found.heads[i].parent < 0 ? static_cast<PolyNode &>(*this) : AllNodes[found.heads[i].parent]).AddChild(AllNodes[i]);
}
size_t PolyTree::Bytes() const
{
    size_t n = sizeof(*this);
    for (const PolyNode &p : AllNodes) n += sizeof(p) + p.Contour.capacity() * sizeof(IntPoint) + p.Childs.capacity() * sizeof(void *);
    return n;
}
static void take(const Found &found, Paths &to)
{
    to.clear();
    to.reserve(found.count);
    const IntPoint *p = reinterpret_cast<const IntPoint *>(found.points);
    for (const FastHead *h = found.heads; h != found.heads + found.count; p += h->points, ++h) to.emplace_back(p, p + h->points);
}
static void put(PolyNode &node, Paths &to)
{
    if (!node.Contour.empty()) to.emplace_back(std::move(node.Contour));
    for (PolyNode *c : node.Childs) put(*c, to);
}
void PolyTreeToPaths(PolyTree &&tree, Paths &paths)
{
    paths.clear();
    paths.reserve(tree.Total());
    put(tree, paths);
}

double Area(const Path &poly)
{
#ifdef CLIPPERLIB_USE_XYZ
    std::vector<FastPoint> flat;
    flat.reserve(poly.size());
    for (const IntPoint &p : poly) flat.push_back({p.x(), p.y()});
    return fast_area(flat.data(), flat.size());
#else
    return fast_area(reinterpret_cast<const FastPoint *>(poly.data()), poly.size());
#endif
}
#ifndef CLIPPERLIB_USE_XYZ
int PointInPolygon(const IntPoint &pt, const Path &path) { return fast_inside(reinterpret_cast<const FastPoint *>(&pt), reinterpret_cast<const FastPoint *>(path.data()), path.size()); }
#endif

// ---- Clipper

bool Clipper::AddPath(const Path &path, PolyType kind, bool closed)
{
#ifdef CLIPPERLIB_USE_XYZ
    m_look = lNo;
#endif
    if (m_look == lUnsettled) m_look = memo::store.on() ? lYes : lNo;
    if (m_look == lYes) {
        m_added.word(uint64_t(kind) * 4 + closed * 2 + m_preserve_collinear);
        m_added.list(path);
    }
    m_paths.push_back({int32_t(kind), closed, m_preserve_collinear, uint32_t(path.size())});
    m_points.insert(m_points.end(), path.begin(), path.end());
    return !path.empty();
}
void Clipper::Clear()
{
    m_paths.clear();
    m_points.clear();
    m_added = memo::Key{1};
    m_look  = lUnsettled;
}
Found Clipper::Run(ClipType what, PolyFillType subject, PolyFillType clip, bool tree)
{
    const int32_t fills[2] = {subject, clip};
#ifdef CLIPPERLIB_USE_XYZ
    const auto fill = [](void *f, const FastPointZ *ends, FastPointZ *at) {
        const IntPoint *e = reinterpret_cast<const IntPoint *>(ends);
        (*static_cast<Fill *>(f))(e[0], e[1], e[2], e[3], *reinterpret_cast<IntPoint *>(at));
    };
#ifdef COMPARE
    std::vector<int32_t> heights;
    Fill                 own = std::move(m_fill);
    if (own) m_fill = [&](const IntPoint &a, const IntPoint &b, const IntPoint &c, const IntPoint &d, IntPoint &p) { own(a, b, c, d, p); heights.push_back(p.z()); };
#endif
    const Found found = fast_clip_z(dots(m_points), m_paths.data(), m_paths.size(), what, fills, m_preserve_collinear, m_reverse, m_strict, m_fill ? +fill : nullptr, &m_fill, tree);
#ifdef COMPARE
    old_clip_z(dots(m_points), m_paths.data(), m_paths.size(), what, fills, m_preserve_collinear, m_reverse, m_strict, own ? &heights : nullptr, tree, found);
    m_fill = std::move(own);
#endif
#else
    const Found found = fast_clip(dots(m_points), m_paths.data(), m_paths.size(), what, fills, m_preserve_collinear, m_reverse, m_strict, tree);
#ifdef COMPARE
    old_clip(dots(m_points), m_paths.data(), m_paths.size(), what, fills, m_preserve_collinear, m_reverse, m_strict, tree, found);
#endif
#endif
    return found;
}
#ifndef CLIPPERLIB_USE_XYZ
IntRect Clipper::GetBounds()
{
    memo::Key key = m_added;
    if (m_look == lYes) {
        key.word(10);
        if (const auto known = memo::store.find<IntRect>(key.done())) return *known;
    }
    int32_t at[4];
    fast_bounds(dots(m_points), m_paths.data(), m_paths.size(), at);
    const IntRect r{at[0], at[1], at[2], at[3]};
    if (m_look == lYes) memo::store.keep<IntRect>(key.done(), std::make_shared<const IntRect>(r), sizeof(r));
    return r;
}
static size_t bytes(const Paths &paths)
{
    size_t n = sizeof(paths) + paths.capacity() * sizeof(Path);
    for (const Path &p : paths) n += p.capacity() * sizeof(IntPoint);
    return n;
}
#endif
bool Clipper::Execute(ClipType what, Paths &solution, PolyFillType subject, PolyFillType clip)
{
    solution.clear();
    // Shapes of a few points are done faster than looked up.
    const bool look = m_look == lYes && m_points.size() > 12;
    memo::Key  key  = m_added;
    if (look) {
        key.numbers(2, what, subject, clip, m_reverse, m_strict);
        if (const auto known = memo::store.find<Paths>(key.done())) { solution = *known; return true; }
    }
    for (const FastPath &p : m_paths)
        if (!p.closed && p.points > 1) throw clipperException("Error: PolyTree struct is needed for open path clipping.");
    const Found found = Run(what, subject, clip, false);
    take(found, solution);
#ifndef CLIPPERLIB_USE_XYZ
    if (found.fine && look) memo::store.keep<Paths>(key.done(), std::make_shared<const Paths>(solution), bytes(solution));
#endif
    return found.fine;
}
bool Clipper::Execute(ClipType what, PolyTree &solution, PolyFillType subject, PolyFillType clip)
{
    const bool look = m_look == lYes && m_points.size() > 12;
    memo::Key  key  = m_added;
    if (look) {
        key.numbers(3, what, subject, clip, m_reverse, m_strict);
        if (const auto known = memo::store.find<PolyTree>(key.done())) { known->CopyTo(solution); return true; }
    }
    const Found found = Run(what, subject, clip, true);
    if (found.fine) solution.Take(found);
    if (found.fine && look) {
        auto kept = std::make_shared<PolyTree>();
        solution.CopyTo(*kept);
        memo::store.keep<PolyTree>(key.done(), kept, kept->Bytes());
    }
    return found.fine;
}

// ---- ClipperOffset

#ifndef CLIPPERLIB_USE_XYZ
void ClipperOffset::Clear()
{
    m_lines.clear();
    m_points.clear();
    m_lowest = -1;
}
void ClipperOffset::AddPath(const Path &path, JoinType join, EndType end)
{
    if (path.empty()) return;
    const double least = ShortestEdgeLength > 0. ? ShortestEdgeLength * ShortestEdgeLength : 0.;
    const auto   same  = [&](const IntPoint &a, const IntPoint &b) {
        const double x = double(a.x() - b.x()), y = double(a.y() - b.y());
        return least > 0. ? x * x + y * y < least : a.x() == b.x() && a.y() == b.y();
    };
    size_t n = path.size();
    if (end == etClosedLine || end == etClosedPolygon) while (n > 1 && same(path[n - 1], path[0])) --n;
    const size_t from = m_points.size();
    m_points.push_back(path[0]);
    IntPoint low = path[0];
    for (size_t i = 1; i < n; ++i) {
        const IntPoint p = path[i];
        if (same(p, m_points.back())) continue;
        m_points.push_back(p);
        if (p.y() > low.y() || (p.y() == low.y() && p.x() < low.x())) low = p;
    }
    const size_t count = m_points.size() - from;
    if (end == etClosedPolygon && count < 3) { m_points.resize(from); return; }
    m_lines.push_back({join, end, uint32_t(count)});
    if (end == etClosedPolygon && (m_lowest < 0 || low.y() > m_low.y() || (low.y() == m_low.y() && low.x() < m_low.x()))) {
        m_lowest = int(m_lines.size()) - 1;
        m_low    = low;
    }
}
bool ClipperOffset::Known(int kind, double delta, memo::Key &key) const
{
    if (!memo::store.on()) return false;
    for (const FastLine &l : m_lines) key.numbers(l.corner, l.end, l.points);
    key.list(m_points);
    key.numbers(kind, delta, MiterLimit, ArcTolerance, m_lowest);
    return m_points.size() > 6;
}
Found ClipperOffset::Run(double delta, bool tree) const
{
    const Found found = fast_offset(dots(m_points), m_lines.data(), m_lines.size(), m_lowest, delta, MiterLimit, ArcTolerance, tree);
#ifdef COMPARE
    old_offset(dots(m_points), m_lines.data(), m_lines.size(), delta, MiterLimit, ArcTolerance, tree, found);
#endif
    return found;
}
void ClipperOffset::Execute(Paths &solution, double delta)
{
    memo::Key  key{4};
    const bool look = Known(4, delta, key);
    if (look) if (const auto known = memo::store.find<Paths>(key.done())) { solution = *known; return; }
    take(Run(delta, false), solution);
    if (look) memo::store.keep<Paths>(key.done(), std::make_shared<const Paths>(solution), bytes(solution));
}
void ClipperOffset::Execute(PolyTree &solution, double delta)
{
    memo::Key  key{5};
    const bool look = Known(5, delta, key);
    if (look) if (const auto known = memo::store.find<PolyTree>(key.done())) { known->CopyTo(solution); return; }
    solution.Clear();
    const Found found = Run(delta, true);
    if (found.fine) solution.Take(found);
    // The frame around it
    if (delta <= 0) solution.RemoveOutermostPolygon();
    if (!look) return;
    auto kept = std::make_shared<PolyTree>();
    solution.CopyTo(*kept);
    memo::store.keep<PolyTree>(key.done(), kept, kept->Bytes());
}
#endif

} // namespace ClipperLib
#ifdef CLIPPERLIB_NAMESPACE_PREFIX
} // namespace CLIPPERLIB_NAMESPACE_PREFIX
#endif
