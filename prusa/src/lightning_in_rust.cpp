// Stands for PrusaSlicer's Fill/FillLightning.cpp and Fill/Lightning, whose work is done in crates/prusa-fast/src/lightning.rs.
#include "in_rust.h"

#ifdef COMPARE
#include "libslic3r/Fill/FillBase.hpp"
#define FillLightning OldFillLightning // As in CMakeLists.txt
#include "libslic3r/Fill/FillLightning.hpp"
#undef FillLightning
#undef slic3r_FillLightning_hpp_
#endif
#include "libslic3r/Fill/FillLightning.hpp"
#include "libslic3r/Exception.hpp"
#include "libslic3r/Flow.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"

namespace Slic3r {
namespace FillLightning {

class Generator {
public:
    FastTrees *trees;
#ifdef COMPARE
    OldFillLightning::GeneratorPtr old;
#endif
    ~Generator() { fast_trees_free(trees); }
};
void GeneratorDeleter::operator()(Generator *p) { delete p; }

GeneratorPtr build_generator(const PrintObject &object, const coordf_t density, const std::vector<FastShape> &areas)
{
    const PrintRegionConfig   &region  = object.shared_regions()->all_regions.front()->config();
    const std::vector<double> &nozzles = object.print()->config().nozzle_diameter.values;
    const double               usual   = Flow::auto_extrusion_width(FlowRole::frInfill, float(*std::max_element(nozzles.begin(), nozzles.end())));
    const ConfigOptionFloatOrPercent &w = region.infill_extrusion_width;
    const float                width   = scaled<float>(w.percent ? usual * 0.01 * w : w != 0. ? w : usual);
    // What is held up spreads at 45 degrees.
    const int32_t              side    = coord_t(scaled<double>(object.config().layer_height.value) * std::tan(M_PI / 4));
    const FastTreeHow          how{coord_t(width * 100. / density), side, side, side};
    return GeneratorPtr(new Generator{fast_trees(areas.data(), areas.size(), &how)});
}
#ifdef COMPARE
GeneratorPtr build_generator(const PrintObject &object, const coordf_t density, const std::function<void()> &cancel)
{
    std::vector<Flat> areas(object.layers().size());
    for (size_t i = 0; i < areas.size(); ++i)
        for (const LayerRegion *r : object.get_layer(int(i))->regions())
            for (const Surface &s : r->fill_surfaces())
                if (s.surface_type == stInternal || s.surface_type == stInternalVoid) areas[i].add(s.expolygon);
    std::vector<FastShape> shapes;
    for (const Flat &f : areas) shapes.push_back(f.shape());
    GeneratorPtr made = build_generator(object, density, shapes);
    made->old = OldFillLightning::build_generator(object, density, cancel);
    return made;
}
#endif

void Filler::_fill_surface_single(const FillParams &params, unsigned int layers, const std::pair<float, Point> &direction, ExPolygon area, Polylines &out)
{
    Flat s;
    s.add(area);
    const FastShape   shape = s.shape();
    const FastPattern how{0, direction.first, fast(direction.second), this->spacing, this->z, params.resolution, double(this->loop_clipping), params.density, params.anchor_length, params.anchor_length_max, 0, 0, 0, {0, 0, 0, 0}};
    const Rows        rows(fast_lightning(this->generator->trees, this->layer_id, &shape, this->overlap, &how));
    if (rows.all.failed) throw InfillFailedException();
    Polylines         lines = rows.lines();
#ifdef COMPARE
    struct Open : OldFillLightning::Filler { using OldFillLightning::Filler::_fill_surface_single; } old;
    static_cast<Fill &>(old) = *this;
    old.generator            = this->generator->old.get();
    Polylines all;
    if (old.generator) {
        old._fill_surface_single(params, layers, direction, area, all);
        check("FillLightning", all, lines);
    }
#endif
    append(out, std::move(lines));
}

} // namespace FillLightning
} // namespace Slic3r
