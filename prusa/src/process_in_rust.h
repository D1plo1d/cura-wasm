// A print that Rust makes from its models: see process_in_rust.cpp
#pragma once
#include <memory>
#include <string>

#include "in_rust.h"

namespace Slic3r {
class GCodeGenerator;
class Print;
struct GCodeProcessorResult;
struct Meshes;
struct WholeInRust {
    std::unique_ptr<Meshes> own;
    FastWhole              *held{nullptr};

    explicit WholeInRust(Print &print);
    WholeInRust(const WholeInRust &) = delete;
    ~WholeInRust();
};
// Writes the G-code of a print. Only once
void export_in_rust(Print &print, WholeInRust &whole, const std::string &path, GCodeProcessorResult &result);
} // namespace Slic3r
