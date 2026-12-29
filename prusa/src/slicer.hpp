// What the page calls: models, printers, and slicing for all of them. The calls and what they return are those of the
// Cura port (crates/cura-web/src/lib.rs), so that a page can use either.
#pragma once
#include <atomic>
#include <map>
#include <memory>
#include <string>
#include <vector>

#include "one.hpp"
#include "setup.hpp"

namespace prusa {

struct Picture {
    std::vector<std::array<float, 2>> at;       // Where each corner of each triangle is on it, from 0 to 1
    size_t                            width = 0, height = 0;
    // A byte for each dot. Bits 0 and 1 are for the seam and 2 and 3 for supports, 1 for wanted and 2 for unwanted; the
    // others are one more than the number of the nozzle, or 0 for that of the model.
    std::vector<unsigned char>        dots;
};
// Makes a model with no long lines in it, and a picture that has room for each of its triangles.
std::shared_ptr<Shape> paintable(const Shape &from, Picture &picture);
// A model of triangles, three corners each
std::shared_ptr<Shape> joined(const std::vector<Slic3r::Vec3f> &corners, const std::string &name, const std::string &path);
// The same shape with what is on the picture as paint on its triangles
std::shared_ptr<Shape> painted(const Shape &shape, const Picture &picture, int own, int nozzles);

class Slicer
{
public:
    static std::atomic<float>    progress;
    static std::atomic<unsigned> stop;

    // For tests: sees each print before it is made
    std::function<void(size_t, Slic3r::Model &, const DynamicPrintConfig &)> watch;

    // By name, with everything as JSON. Throws what went wrong.
    json                       call(const std::string &name, const json &args);
    unsigned                   add(const std::string &name, const char *data, size_t size);
    // One that another slicer has made paintable, with `count` corners and where each is on the picture
    unsigned                   add_painted(const std::string &name, const float *corners, size_t count, const float *places, size_t width, size_t height);
    std::vector<float>         triangles(unsigned id) const;
    std::vector<float>         places(unsigned id) const;
    void                       paint(unsigned id, const unsigned char *data, size_t size);
    const Made                &made(size_t file) const { return m_made.at(file).made; }

private:
    struct Thing { std::shared_ptr<Shape> shape; std::string name; std::shared_ptr<Picture> picture; };
    struct Object {
        size_t                index;
        unsigned              thing;
        Transform3d           place;      // From the middle of the bed
        std::string           name;
        int                   nozzle;
        json                  own;
        Slic3r::ModelVolumeType type;
        double                reach[2][3];
    };
    struct Ready { std::vector<Object> objects; std::vector<std::vector<size_t>> groups; DynamicPrintConfig config; };
    struct File { size_t setup, group; Made made; };

    std::vector<Object>        objects(const json &list, size_t printer) const;
    static std::vector<std::vector<size_t>> groups(const std::vector<Object> &objects, bool each);
    static std::pair<std::vector<size_t>, bool> order(const std::vector<Object> &objects, const std::vector<std::vector<size_t>> &groups, const DynamicPrintConfig &config);
    void                       fill(Slic3r::Model &model, const Setup &setup, const Ready &ready, size_t group) const;
    json                       slice(const json &job);
    json                       about(const json &keys) const;
    json                       bundle(size_t group) const;
    void                       summary(json &to, const Setup &setup, const DynamicPrintConfig &config, const Made &made) const;
    Setup                     &first();

    std::vector<Setup>         m_setups;
    std::map<unsigned, Thing>  m_things;
    unsigned                   m_next = 1;
    std::vector<File>          m_made;
    std::vector<std::string>   m_names;
};

} // namespace prusa
