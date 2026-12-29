// Functions that the engine names but never gets to here: pictures of debugging output, what kind of computer this is,
// and the original's warning about collisions when objects are printed one by one, for which `slicer.cpp` has its own.
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "libslic3r/ArrangeHelper.hpp"
#include "libslic3r/PNGReadWrite.hpp"
#include "libslic3r/Platform.hpp"

namespace Slic3r {
namespace png {
bool write_rgb_to_file_scaled(const std::string &, size_t, size_t, const std::vector<uint8_t> &, size_t) { return false; }
}
std::optional<std::pair<std::string, std::string>> check_seq_conflict(const Model &, const ConfigBase &) { return {}; }
void           detect_platform() {}
Platform       platform() { return Platform::Linux; }
PlatformFlavor platform_flavor() { return PlatformFlavor::GenericLinux; }
}

#ifdef __EMSCRIPTEN__
#include <pthread.h>
extern "C" int pthread_setname_np(pthread_t, const char *) { return 0; }
#endif
