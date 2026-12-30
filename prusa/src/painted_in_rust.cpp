// Which parts of layers are painted, which is in Rust now: see crates/prusa-fast/src/painted.rs.
#include "in_rust.h"
#include "libslic3r/Feature/Interlocking/InterlockingGenerator.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Model.hpp"
#include "libslic3r/MultiMaterialSegmentation.hpp"
#include "libslic3r/Print.hpp"

namespace Slic3r {

using Painted = std::vector<std::vector<ExPolygons>>;
#ifdef COMPARE
Painted old_multi_material_segmentation_by_painting(const PrintObject &object, const std::function<void()> &stop);
Painted old_fuzzy_skin_segmentation_by_painting(const PrintObject &object, const std::function<void()> &stop);
Painted segmentation_by_painting(const PrintObject &object, const std::function<ModelVolumeFacetsInfo(const ModelVolume &)> &paint, const size_t colors, const float depth, const float interlock,
    const bool beam, const IncludeTopAndBottomLayers flat, const std::function<void()> &stop);
#endif

// `paint`: which of the paint on a volume
static Painted painted(const PrintObject &object, FacetsAnnotation ModelVolume::*paint, FastPainting how, const std::function<void()> &stop)
{
    std::vector<Flat>       flat;
    std::vector<float>      zs;
    std::vector<FastPaintRegion> regions;
    std::vector<uint32_t>   region_ends;
    for (const Layer *layer : object.layers()) {
        Flat &all = flat.emplace_back();
        for (const LayerRegion *r : layer->regions()) {
            for (const Surface &s : r->slices().surfaces) all.add(s.expolygon);
            const PrintRegionConfig &c = r->region().config();
            const Flow               f = r->flow(frPerimeter);
            regions.push_back({c.perimeter_extruder, c.top_solid_layers, c.bottom_solid_layers, c.gap_fill_enabled.value && c.gap_fill_speed.value > 0, f.width(), f.spacing()});
        }
        region_ends.push_back(uint32_t(regions.size()));
        zs.push_back(float(layer->slice_z));
    }
    std::vector<FastShape> shapes;
    for (const Flat &f : flat) shapes.push_back(f.shape());
    for (size_t i = 0; i < object.num_printing_regions(); ++i) {
        const PrintRegionConfig &c = object.printing_region(i).config();
        how.tops    = std::max(how.tops, c.top_solid_layers.value);
        how.bottoms = std::max(how.bottoms, c.bottom_solid_layers.value);
    }
    struct Body {
        indexed_triangle_set_with_color   mesh;
        std::vector<indexed_triangle_set> faces;
        std::vector<FastMesh>             list;
    };
    std::vector<Body>     bodies;
    std::vector<FastBody> list;
    for (const ModelVolume *v : object.model_object()->volumes) {
        Body &b = bodies.emplace_back();
        b.mesh  = (v->*paint).get_all_facets_strict_with_colors(*v);
        if (how.flat && v->is_model_part())
            for (size_t k = 0; k < how.colors; ++k) b.faces.push_back((v->*paint).get_facets_strict(*v, TriangleStateType(k)));
        for (const indexed_triangle_set &f : b.faces) b.list.push_back(fast(f));
    }
    for (size_t i = 0; i < bodies.size(); ++i) {
        const Body &b = bodies[i];
        list.push_back({{}, fast(b.mesh), b.list.empty() ? nullptr : b.list.data()});
        put(object.trafo_centered() * object.model_object()->volumes[i]->get_matrix(), list.back().place);
    }
    stop();
    const Layers all(fast_painted(shapes.data(), zs.data(), zs.size(), regions.data(), region_ends.data(), list.data(), list.size(), &how));
    stop();
    Painted      out(zs.size(), std::vector<ExPolygons>(how.colors - 1));
    for (size_t k = 0; k < out.size(); ++k)
        for (size_t c = 0; c + 1 < how.colors; ++c) all.get(k * (how.colors - 1) + c, out[k][c]);
    return out;
}

Painted multi_material_segmentation_by_painting(const PrintObject &object, const std::function<void()> &stop)
{
    unsigned nozzles = unsigned(object.print()->config().nozzle_diameter.size());
    for (const FullSpectrum::VirtualExtruder &v : object.print()->virtual_extruders()) nozzles = std::max(nozzles, unsigned(v.id));
    const PrintObjectConfig &c = object.config();
    Painted out = painted(object, &ModelVolume::mm_segmentation_facets,
        {nozzles + 1, float(c.mmu_segmented_region_max_width.value), float(c.mmu_segmented_region_interlocking_depth.value), c.interlocking_beam.value, 1, 0, 0}, stop);
#ifdef COMPARE
    check("multi_material_segmentation_by_painting", old_multi_material_segmentation_by_painting(object, stop), out);
    // The same with other depths, as fuzzy skin has it
    const auto paint = [](const ModelVolume &v) -> ModelVolumeFacetsInfo { return {v.mm_segmentation_facets, v.is_mm_painted(), false}; };
    for (const auto &[depth, lock, flat] : {std::tuple{0.45f, 0.f, 0}, {3.f, 1.f, 1}, {0.f, 0.f, 0}})
        check("segmentation_by_painting", segmentation_by_painting(object, paint, nozzles + 1, depth, lock, false, flat ? IncludeTopAndBottomLayers::Yes : IncludeTopAndBottomLayers::No, stop),
            painted(object, &ModelVolume::mm_segmentation_facets, {nozzles + 1, depth, lock, 0, flat, 0, 0}, stop));
#endif
    return out;
}
Painted fuzzy_skin_segmentation_by_painting(const PrintObject &object, const std::function<void()> &stop)
{
    // Only outer walls are rough, so it need not go deeper.
    float width = 0;
    for (size_t i = 0; i < object.num_printing_regions(); ++i)
        width = std::max(width, object.printing_region(i).flow(object, frExternalPerimeter, object.config().layer_height).width());
    Painted out = painted(object, &ModelVolume::fuzzy_skin_facets, {2, width, 0, 0, 0, 0, 0}, stop);
#ifdef COMPARE
    check("fuzzy_skin_segmentation_by_painting", old_fuzzy_skin_segmentation_by_painting(object, stop), out);
#endif
    return out;
}

// Beams where two materials meet: see crates/prusa-fast/src/beams.rs.
#ifdef COMPARE
struct OldInterlockingGenerator { static void generate_interlocking_structure(PrintObject &object); };
#endif
void InterlockingGenerator::generate_interlocking_structure(PrintObject &object)
{
    const PrintObjectConfig &c = object.config();
    if (!c.interlocking_beam) return;
    const auto                 &nozzles = object.print()->config().nozzle_diameter.values;
    std::vector<FastBeamRegion> regions;
    for (size_t i = 0; i < object.num_printing_regions(); ++i) {
        const PrintRegion &r = object.printing_region(i);
        regions.push_back({int32_t(r.extruder(frExternalPerimeter)), r.flow(object, frExternalPerimeter, 0.1).scaled_width()});
    }
    const FastBeams how{regions.size(), c.interlocking_orientation.value, c.interlocking_beam_layer_count, c.interlocking_depth, c.interlocking_boundary_avoidance,
        scaled<coord_t>(std::max(*std::min_element(nozzles.begin(), nozzles.end()), c.interlocking_beam_width.value))};
    std::vector<Flat>      flat;
    std::vector<FastShape> shapes;
    for (const Layer *l : object.layers()) for (const LayerRegion *r : l->regions()) flat.emplace_back(r->slices().surfaces);
    for (const Flat &f : flat) shapes.push_back(f.shape());
    const Layers all(fast_beams(shapes.data(), shapes.size(), regions.data(), &how));
#ifdef COMPARE
    const auto get = [&object] { std::vector<ExPolygons> all; for (const Layer *l : object.layers()) for (const LayerRegion *r : l->regions()) all.push_back(to_expolygons(r->slices().surfaces)); return all; };
    std::vector<ExPolygons> made(shapes.size());
    for (size_t i = 0; i < made.size(); ++i) all.get(i, made[i]);
    OldInterlockingGenerator::generate_interlocking_structure(object);
    check("interlocking beams", get(), made);
#endif
    size_t i = 0;
    for (Layer *l : object.layers())
        for (LayerRegion *r : l->regions()) {
            ExPolygons one;
            all.get(i++, one);
            r->m_slices.set(std::move(one), stInternal);
        }
}

} // namespace Slic3r
