// The C++ that in_rust.cpp stands for, as CMakeLists.txt has it compiled with COMPARE
std::vector<Polygons>      old_slice_mesh(const indexed_triangle_set &, const std::vector<float> &, const MeshSlicingParams &, std::function<void()>);
std::vector<ColorPolygons> old_slice_mesh(const indexed_triangle_set_with_color &, const std::vector<float> &, const MeshSlicingParams &, std::function<void()>);
Polygons                   old_slice_mesh(const indexed_triangle_set &, float, const MeshSlicingParams &);
std::vector<ExPolygons>    old_slice_mesh_ex(const indexed_triangle_set &, const std::vector<float> &, const MeshSlicingParamsEx &, std::function<void()>);
void                       old_slice_mesh_slabs(const indexed_triangle_set &, const std::vector<float> &, const Transform3d &, std::vector<Polygons> *, std::vector<Polygons> *, std::function<void()>);
ExPolygons                 old_elephant_foot_compensation(const ExPolygons &, const Flow &, double);
