// Only so that the thumbnails' code compiles: there are none to pack, as in the original's command line.
#pragma once
#include <cstddef>
#include <cstdlib>
struct jpeg_error_mgr {};
struct jpeg_compress_struct { jpeg_error_mgr *err; unsigned image_width, image_height; int input_components, in_color_space; };
enum { JCS_EXT_RGBA = 0, TRUE = 1 };
template<class... A> void own_no_jpeg(A...) { std::abort(); }
inline jpeg_error_mgr *jpeg_std_error(jpeg_error_mgr *e) { return e; }
#define jpeg_create_compress own_no_jpeg
#define jpeg_mem_dest own_no_jpeg
#define jpeg_set_defaults own_no_jpeg
#define jpeg_set_quality own_no_jpeg
#define jpeg_start_compress own_no_jpeg
#define jpeg_write_scanlines own_no_jpeg
#define jpeg_finish_compress own_no_jpeg
#define jpeg_destroy_compress own_no_jpeg
