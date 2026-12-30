#include "estimate_old.h"
#include "libslic3r/GCode/GCodeProcessor.cpp"

namespace Slic3r {

std::shared_ptr<void> old_estimate(const PrintConfig &config, bool silent)
{
    auto p = std::make_shared<GCodeProcessor>();
    p->reset();
    p->initialize_result_moves();
    p->apply_config(config);
    p->enable_stealth_time_estimator(silent);
    return p;
}
void    old_estimate_feed(void *old, const std::string &text) { static_cast<GCodeProcessor *>(old)->process_buffer(text); }
OldDone old_estimate_end(void *old, const std::string &file, Print *print, const bgcode::binarize::BinaryData &data)
{
    auto &p = *static_cast<GCodeProcessor *>(old);
    p.initialize(file);
    p.set_print(print);
    p.get_binary_data() = data;
    p.finalize(true);
    const auto &s = p.get_result().print_statistics;
    return {{s.modes[0].time, s.modes[1].time}, s.volumes_per_extruder, s.wipe_tower_per_extruder, s.flush_per_extruder};
}

} // namespace Slic3r
