// The old GCodeProcessor, for comparing: it is compiled under other names in estimate_old.cpp.
#pragma once
#include <map>
#include <memory>
#include <string>
#include <LibBGCode/binarize/binarize.hpp>

namespace Slic3r {
class Print;
class PrintConfig;
struct OldDone {
    double                   times[2];
    std::map<size_t, double> used, tower, flush;
};
std::shared_ptr<void> old_estimate(const PrintConfig &config, bool silent);
void                  old_estimate_feed(void *old, const std::string &text);
// Changes the file.
OldDone old_estimate_end(void *old, const std::string &file, Print *print, const bgcode::binarize::BinaryData &data);
} // namespace Slic3r
