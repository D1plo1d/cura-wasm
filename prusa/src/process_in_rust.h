// A print that Rust makes from its models: see process_in_rust.cpp
#pragma once
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "in_rust.h"

namespace Slic3r {
class GCodeGenerator;
class Model;
class DynamicPrintConfig;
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
#ifdef COMPARE
// Has Rust start from the same model, and says what differs
void compare_start(const Print &print, const Model &model, const DynamicPrintConfig &config, const std::string &why, const std::vector<std::string> &odd);
// The same for all of it, up to the file: `made` packs what `one::compare` reads
struct Bytes;
void compare_slice(const Model &model, const DynamicPrintConfig &config, const std::function<void(Bytes &)> &made);
#endif
// Writes the G-code of a print. Only once
void export_in_rust(Print &print, WholeInRust &whole, const std::string &path, GCodeProcessorResult &result);
} // namespace Slic3r
