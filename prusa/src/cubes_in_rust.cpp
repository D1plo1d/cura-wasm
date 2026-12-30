// Stands for PrusaSlicer's Fill/FillAdaptive.cpp, whose work is done in crates/prusa-fast/src/cubes.rs and rstar.rs.
#include "in_rust.h"

#ifdef COMPARE
#include "libslic3r/Fill/FillBase.hpp"
#define FillAdaptive OldFillAdaptive // As in CMakeLists.txt
#include "libslic3r/Fill/FillAdaptive.hpp"
#undef FillAdaptive
#undef slic3r_FillAdaptive_hpp_
#endif
#include "libslic3r/Fill/FillAdaptive.hpp"
#include "libslic3r/Flow.hpp"
#include "libslic3r/Geometry.hpp"
#include "libslic3r/Layer.hpp"
#include "libslic3r/Print.hpp"
#include "libslic3r/TriangleMesh.hpp"

namespace Slic3r {
namespace FillAdaptive {

struct Octree {
    FastCubes *cubes;
#ifdef COMPARE
    OldFillAdaptive::OctreePtr old;
#endif
    ~Octree() { fast_cubes_free(cubes); }
};
void OctreeDeleter::operator()(Octree *p) { delete p; }

static constexpr double octree_rot[3] = { 5.0 * M_PI / 4.0, Geometry::deg2rad(215.264), M_PI / 6.0 };

Eigen::Quaterniond transform_to_world()
{
    return Eigen::AngleAxisd(octree_rot[2], Vec3d::UnitZ()) * Eigen::AngleAxisd(octree_rot[1], Vec3d::UnitY()) * Eigen::AngleAxisd(octree_rot[0], Vec3d::UnitX());
}

Eigen::Quaterniond transform_to_octree()
{
    return Eigen::AngleAxisd(- octree_rot[0], Vec3d::UnitX()) * Eigen::AngleAxisd(- octree_rot[1], Vec3d::UnitY()) * Eigen::AngleAxisd(- octree_rot[2], Vec3d::UnitZ());
}

OctreePtr build_octree(const indexed_triangle_set &mesh, const std::vector<Vec3d> &more, coordf_t spacing, bool only_overhangs)
{
    const FastMesh                                flat{reinterpret_cast<const float *>(mesh.vertices.data()), reinterpret_cast<const int32_t *>(mesh.indices.data()), nullptr, mesh.vertices.size(), mesh.indices.size()};
    const Vec3d                                   up   = transform_to_octree() * Vec3d(0., 0., 1.);
    const Eigen::Matrix<double, 3, 3, Eigen::RowMajor> turn = transform_to_world().toRotationMatrix();
    auto *made = new Octree{fast_cubes(&flat, reinterpret_cast<const double *>(more.data()), more.size(), spacing, only_overhangs ? up.data() : nullptr, turn.data())};
#ifdef COMPARE
    made->old = OldFillAdaptive::build_octree(mesh, more, spacing, only_overhangs);
#endif
    return OctreePtr(made);
}

std::pair<double, double> adaptive_fill_line_spacing(const PrintObject &print_object)
{
    // Output, spacing for icAdaptiveCubic and icSupportCubic
    double  adaptive_line_spacing = 0.;
    double  support_line_spacing = 0.;

    enum class Tristate {
        Yes,
        No,
        Maybe
    };
    struct RegionFillData {
        Tristate        has_adaptive_infill;
        Tristate        has_support_infill;
        double          density;
        double          extrusion_width;
    };
    std::vector<RegionFillData> region_fill_data;
    region_fill_data.reserve(print_object.num_printing_regions());
    bool                       build_octree                   = false;
    const std::vector<double> &nozzle_diameters               = print_object.print()->config().nozzle_diameter.values;
    double                     max_nozzle_diameter            = *std::max_element(nozzle_diameters.begin(), nozzle_diameters.end());
    double                     default_infill_extrusion_width = Flow::auto_extrusion_width(FlowRole::frInfill, float(max_nozzle_diameter));
    for (size_t region_id = 0; region_id < print_object.num_printing_regions(); ++ region_id) {
        const PrintRegionConfig &config                 = print_object.printing_region(region_id).config();
        bool                     nonempty               = config.fill_density > 0;
        bool                     has_adaptive_infill    = nonempty && config.fill_pattern == ipAdaptiveCubic;
        bool                     has_support_infill     = nonempty && config.fill_pattern == ipSupportCubic;
        double                   infill_extrusion_width = config.infill_extrusion_width.percent ? default_infill_extrusion_width * 0.01 * config.infill_extrusion_width : config.infill_extrusion_width;
        region_fill_data.push_back(RegionFillData({
            has_adaptive_infill ? Tristate::Maybe : Tristate::No,
            has_support_infill ? Tristate::Maybe : Tristate::No,
            config.fill_density,
            infill_extrusion_width != 0. ? infill_extrusion_width : default_infill_extrusion_width
        }));
        build_octree |= has_adaptive_infill || has_support_infill;
    }

    if (build_octree) {
        // Compute the average of above parameters over all layers
        for (const Layer *layer : print_object.layers())
            for (size_t region_id = 0; region_id < layer->regions().size(); ++ region_id) {
                RegionFillData &rd = region_fill_data[region_id];
                if (rd.has_adaptive_infill == Tristate::Maybe && ! layer->regions()[region_id]->fill_surfaces().empty())
                    rd.has_adaptive_infill = Tristate::Yes;
                if (rd.has_support_infill == Tristate::Maybe && ! layer->regions()[region_id]->fill_surfaces().empty())
                    rd.has_support_infill = Tristate::Yes;
            }

        double  adaptive_fill_density           = 0.;
        double  adaptive_infill_extrusion_width = 0.;
        int     adaptive_cnt                    = 0;
        double  support_fill_density            = 0.;
        double  support_infill_extrusion_width  = 0.;
        int     support_cnt                     = 0;

        for (const RegionFillData &rd : region_fill_data) {
            if (rd.has_adaptive_infill == Tristate::Yes) {
                adaptive_fill_density           += rd.density;
                adaptive_infill_extrusion_width += rd.extrusion_width;
                ++ adaptive_cnt;
            } else if (rd.has_support_infill == Tristate::Yes) {
                support_fill_density           += rd.density;
                support_infill_extrusion_width += rd.extrusion_width;
                ++ support_cnt;
            }
        }

        auto to_line_spacing = [](int cnt, double density, double extrusion_width) {
            if (cnt) {
                density         /= double(cnt);
                extrusion_width /= double(cnt);
                return extrusion_width / ((density / 100.0f) * 0.333333333f);
            } else
                return 0.;
        };
        adaptive_line_spacing = to_line_spacing(adaptive_cnt, adaptive_fill_density, adaptive_infill_extrusion_width);
        support_line_spacing  = to_line_spacing(support_cnt, support_fill_density, support_infill_extrusion_width);
    }

    return std::make_pair(adaptive_line_spacing, support_line_spacing);
}

void Filler::_fill_surface_single(const FillParams &params, unsigned int layers, const std::pair<float, Point> &direction, ExPolygon area, Polylines &out)
{
    Flat s;
    s.add(area);
    const FastShape   shape = s.shape();
    const FastPattern how{0, direction.first, fast(direction.second), this->spacing, this->z, params.resolution, double(this->loop_clipping), params.density, params.anchor_length, params.anchor_length_max, 0, 0, 0, {0, 0, 0, 0}};
    Polylines         lines = Rows(fast_cubic(this->adapt_fill_octree->cubes, &shape, &how)).lines();
#ifdef COMPARE
    struct Open : OldFillAdaptive::Filler { using OldFillAdaptive::Filler::_fill_surface_single; } old;
    static_cast<Fill &>(old) = *this;
    old.adapt_fill_octree    = reinterpret_cast<Octree *>(this->adapt_fill_octree->old.get());
    Polylines all;
    old._fill_surface_single(params, layers, direction, area, all);
    check("FillAdaptive", all, lines);
#endif
    append(out, std::move(lines));
}

} // namespace FillAdaptive
} // namespace Slic3r
