// One print: what is on the bed of one printer, with its settings, made into G-code by PrusaSlicer's engine.
#pragma once
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <vector>

#include "libslic3r/Model.hpp"
#include "libslic3r/PrintConfig.hpp"
#include "libslic3r/GCode/GCodeProcessor.hpp"

namespace prusa {

using Slic3r::DynamicPrintConfig;
using Slic3r::Transform3d;

// A model as it was loaded: an object with one volume and no place
struct Shape {
    std::shared_ptr<Slic3r::Model> model;
    // Its corners just as they were in the file. The engine moves the model to the middle, and moving it back is not always
    // the same to the last bit.
    std::vector<Slic3r::Vec3f>     corners;
    // What is painted on it, a text for each triangle as in a project file: supports, seam, filament
    std::vector<std::string> paint[3];

    // Takes the triangles over.
    void put(const std::string &name, const std::string &path, Slic3r::TriangleMesh &&mesh);
    const Slic3r::ModelObject &object() const { return *model->objects.front(); }
    const Slic3r::ModelVolume &volume() const { return *object().volumes.front(); }
};

// `place`: rows of a turn and size, then a shift, in the coordinates of the bed
struct Part {
    std::shared_ptr<const Shape>            shape;
    Transform3d                             place = Transform3d::Identity();
    std::string                             name;
    Slic3r::ModelVolumeType                 type = Slic3r::ModelVolumeType::MODEL_PART;
    std::map<std::string, std::string>      own;
};

struct Made {
    std::string                             gcode;
    // The same as text, if the printer wants it packed in binary
    std::string                             text;
    double                                  time = 0;
    double                                  times[12] = {};
    double                                  filament = 0, grams = 0;
    std::vector<double>                     filaments, grams_each;
    size_t                                  layers = 0;
    std::vector<float>                      path;
    std::vector<unsigned>                   path_layers;
    std::vector<std::string>                warnings;
};

// The object that these parts make: the first is the model, and the others say something about it.
void add_object(Slic3r::Model &to, const std::vector<const Part *> &parts);

// `progress` is told how far it is, from 0 to 1, and says whether to go on. Throws what went wrong as text.
// `shapes_done(write)` is called once what is left is to write the file, which takes one core: it has to call `write`, and
// may do something else meanwhile.
Made slice(Slic3r::Model &model, const DynamicPrintConfig &config, const std::function<bool(float)> &progress, bool preview = true,
           const std::function<void(const std::function<void()> &)> &shapes_done = {});

// Reads an STL, OBJ or 3MF file. Everything that is in it becomes one model.
std::shared_ptr<Shape> load(const std::string &name, const char *data, size_t size);

// What the settings have to be for the engine after all of them were put together: `finalize_print_config` of its command line
void finish(DynamicPrintConfig &config);

// Files as PrusaSlicer writes them, with the settings in them. For tests, and to go on in PrusaSlicer.
void save_project(const std::string &path, Slic3r::Model &model, const DynamicPrintConfig &config);
void load_project(const std::string &path, Slic3r::Model &model, DynamicPrintConfig &config);

} // namespace prusa
