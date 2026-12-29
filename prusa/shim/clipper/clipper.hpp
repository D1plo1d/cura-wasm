// What PrusaSlicer uses of Clipper 6 (Angus Johnson, Boost licence), with its names. The work is done in crates/prusa-fast.
// As with the original, this is read up to three times: with points of its own, with those of PrusaSlicer, and with heights.
#ifndef clipper_hpp
#define clipper_hpp

#include <functional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include <Eigen/Geometry>
#include <oneapi/tbb/scalable_allocator.h>

#include <fast.h>
#include <memo.h>

#ifdef CLIPPERLIB_NAMESPACE_PREFIX
namespace CLIPPERLIB_NAMESPACE_PREFIX {
#endif
#ifdef CLIPPERLIB_USE_XYZ
namespace ClipperLib_Z {
#else
namespace ClipperLib {
#endif

enum ClipType { ctIntersection, ctUnion, ctDifference, ctXor };
enum PolyType { ptSubject, ptClip };
enum PolyFillType { pftEvenOdd, pftNonZero, pftPositive, pftNegative };
enum JoinType { jtSquare, jtRound, jtMiter };
enum EndType { etClosedPolygon, etClosedLine, etOpenButt, etOpenSquare, etOpenRound };

// MedialAxis asks for this.
#define CLIPPERLIB_INT32
using cInt = int32_t;
#ifdef CLIPPERLIB_USE_XYZ
using IntPoint = Eigen::Matrix<cInt, 3, 1, Eigen::DontAlign>;
using Found    = FastFoundZ;
#else
#ifdef CLIPPERLIB_INTPOINT_TYPE
using IntPoint = CLIPPERLIB_INTPOINT_TYPE;
#else
using IntPoint = Eigen::Matrix<cInt, 2, 1, Eigen::DontAlign>;
#endif
using Found = FastFound;
#endif

template<typename BaseType> using Allocator = tbb::scalable_allocator<BaseType>;
using Path  = std::vector<IntPoint, Allocator<IntPoint>>;
using Paths = std::vector<Path, Allocator<Path>>;

class PolyNode;
using PolyNodes = std::vector<PolyNode *, Allocator<PolyNode *>>;
class PolyNode
{
public:
    virtual ~PolyNode() {}
    Path      Contour;
    PolyNodes Childs;
    PolyNode *Parent = nullptr;
    bool      IsHole() const
    {
        bool hole = true;
        for (const PolyNode *n = Parent; n; n = n->Parent) hole = !hole;
        return hole;
    }
    bool IsOpen() const { return m_IsOpen; }
    int  ChildCount() const { return int(Childs.size()); }

private:
    bool m_IsOpen = false;
    void AddChild(PolyNode &child) { child.Parent = this; Childs.push_back(&child); }
    friend class PolyTree;
};

class PolyTree : public PolyNode
{
public:
    PolyTree() = default;
    PolyTree(PolyTree &&src) { *this = std::move(src); }
    PolyTree &operator=(PolyTree &&src)
    {
        AllNodes = std::move(src.AllNodes);
        Childs   = std::move(src.Childs);
        for (PolyNode *c : Childs) c->Parent = this;
        return *this;
    }
    void   Clear() { AllNodes.clear(); Childs.clear(); }
    int    Total() const;
    // If there is just one outline that nothing is around, what is in it takes its place. Else nothing stays.
    void   RemoveOutermostPolygon();
    void   CopyTo(PolyTree &to) const;
    void   Take(const Found &found);
    size_t Bytes() const;

private:
    PolyTree(const PolyTree &)            = delete;
    PolyTree &operator=(const PolyTree &) = delete;
    std::vector<PolyNode, Allocator<PolyNode>> AllNodes;
};

double      Area(const Path &poly);
inline bool Orientation(const Path &poly) { return Area(poly) >= 0; }
int         PointInPolygon(const IntPoint &pt, const Path &path);
void        PolyTreeToPaths(PolyTree &&polytree, Paths &paths);

struct IntRect { cInt left, top, right, bottom; };

class Clipper
{
public:
    bool AddPath(const Path &path, PolyType kind, bool closed);
    template<typename PathsProvider> bool AddPaths(PathsProvider &&paths, PolyType kind, bool closed)
    {
        bool any = false;
        for (const Path &p : paths) any |= AddPath(p, kind, closed);
        return any;
    }
    void    Clear();
    IntRect GetBounds();
    void    PreserveCollinear(bool value) { m_preserve_collinear = value; }
    void    ReverseSolution(bool value) { m_reverse = value; }
    void    StrictlySimple(bool value) { m_strict = value; }
    bool    Execute(ClipType what, Paths &solution, PolyFillType fill = pftEvenOdd) { return Execute(what, solution, fill, fill); }
    bool    Execute(ClipType what, Paths &solution, PolyFillType subject, PolyFillType clip);
    bool    Execute(ClipType what, PolyTree &solution, PolyFillType fill = pftEvenOdd) { return Execute(what, solution, fill, fill); }
    bool    Execute(ClipType what, PolyTree &solution, PolyFillType subject, PolyFillType clip);
#ifdef CLIPPERLIB_USE_XYZ
    using Fill = std::function<void(const IntPoint &e1bot, const IntPoint &e1top, const IntPoint &e2bot, const IntPoint &e2top, IntPoint &pt)>;
    void ZFillFunction(Fill f) { m_fill = std::move(f); }

private:
    Fill m_fill;
#endif

private:
    Found Run(ClipType what, PolyFillType subject, PolyFillType clip, bool tree);

    std::vector<FastPath> m_paths;
    std::vector<IntPoint> m_points;
    bool                  m_preserve_collinear = false, m_reverse = false, m_strict = false;
    // For results that are known already. Whether to look is settled with the first path, as other threads may open or close
    // the store at any time.
    memo::Key m_added{1};
    enum { lUnsettled, lYes, lNo } m_look = lUnsettled;
};
#ifdef CLIPPERLIB_USE_XYZ
using ZFillCallback = Clipper::Fill;
#endif

#ifndef CLIPPERLIB_USE_XYZ
class ClipperOffset
{
public:
    ClipperOffset(double miterLimit = 2.0, double roundPrecision = 0.25, double shortestEdgeLength = 0.) :
        MiterLimit(miterLimit), ArcTolerance(roundPrecision), ShortestEdgeLength(shortestEdgeLength) {}
    void AddPath(const Path &path, JoinType join, EndType end);
    template<typename PathsProvider> void AddPaths(PathsProvider &&paths, JoinType join, EndType end) { for (const Path &p : paths) AddPath(p, join, end); }
    void   Execute(Paths &solution, double delta);
    void   Execute(PolyTree &solution, double delta);
    void   Clear();
    double MiterLimit, ArcTolerance, ShortestEdgeLength;

private:
    bool  Known(int kind, double delta, memo::Key &key) const;
    Found Run(double delta, bool tree) const;

    std::vector<FastLine> m_lines;
    std::vector<IntPoint> m_points;
    // The line with the lowest point of all outlines, or -1, and that point
    int      m_lowest = -1;
    IntPoint m_low;
};
#endif

class clipperException : public std::runtime_error { using std::runtime_error::runtime_error; };

template<typename PathsProvider> inline Paths SimplifyPolygons(PathsProvider &&paths, PolyFillType fill = pftNonZero, bool strictly_simple = true)
{
    Clipper c;
    c.StrictlySimple(strictly_simple);
    c.AddPaths(std::forward<PathsProvider>(paths), ptSubject, true);
    Paths out;
    c.Execute(ctUnion, out, fill, fill);
    return out;
}

} // namespace ClipperLib
#ifdef CLIPPERLIB_NAMESPACE_PREFIX
} // namespace CLIPPERLIB_NAMESPACE_PREFIX
#endif
#endif
