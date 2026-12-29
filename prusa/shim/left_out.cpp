// Functions that the engine names but never gets to here: pictures of debugging output, thumbnails (the original's
// command line has none for a model either), and its warning about collisions when objects are printed one by one,
// for which `slicer.cpp` has its own.
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include <jpeglib.h>

#include "libslic3r/ArrangeHelper.hpp"
#include "libslic3r/PNGReadWrite.hpp"

namespace Slic3r {
namespace png {
bool write_rgb_to_file_scaled(const std::string &, size_t, size_t, const std::vector<uint8_t> &, size_t) { return false; }
}
std::optional<std::pair<std::string, std::string>> check_seq_conflict(const Model &, const ConfigBase &) { return {}; }
}

extern "C" {
struct jpeg_error_mgr *jpeg_std_error(struct jpeg_error_mgr *) { std::abort(); }
void jpeg_CreateCompress(j_compress_ptr, int, size_t) { std::abort(); }
void jpeg_mem_dest(j_compress_ptr, unsigned char **, unsigned long *) { std::abort(); }
void jpeg_set_defaults(j_compress_ptr) { std::abort(); }
void jpeg_set_quality(j_compress_ptr, int, boolean) { std::abort(); }
void jpeg_start_compress(j_compress_ptr, boolean) { std::abort(); }
JDIMENSION jpeg_write_scanlines(j_compress_ptr, JSAMPARRAY, JDIMENSION) { std::abort(); }
void jpeg_finish_compress(j_compress_ptr) { std::abort(); }
void jpeg_destroy_compress(j_compress_ptr) { std::abort(); }
}
