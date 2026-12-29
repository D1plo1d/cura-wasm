// The way in from JavaScript: see prusa/web/glue.js.
#include <cstdlib>
#include <cstring>

#include <emscripten.h>

#include "slicer.hpp"
#include "tbb/pool.h"

#ifdef __EMSCRIPTEN_PTHREADS__
#include <pthread.h>
#endif

static prusa::Slicer      s_slicer;
static std::string        s_answer;
static std::vector<float> s_floats;

template<class F> static const char *answer(const F &f)
{
    nlohmann::json out;
    try {
        out["value"] = f();
    } catch (const std::exception &e) {
        out = {{"error", e.what()[0] ? e.what() : "Something went wrong."}};
    }
    s_answer = out.dump(-1, ' ', false, nlohmann::json::error_handler_t::replace);
    return s_answer.c_str();
}

extern "C" {
EMSCRIPTEN_KEEPALIVE const char *prusa_call(const char *name, const char *args)
{
    return answer([&] { return s_slicer.call(name, nlohmann::json::parse(args)); });
}
EMSCRIPTEN_KEEPALIVE const char *prusa_add(const char *name, const char *data, size_t size)
{
    return answer([&] { return s_slicer.add(name, data, size); });
}
EMSCRIPTEN_KEEPALIVE const char *prusa_add_painted(const char *name, const float *corners, size_t count, const float *places, size_t width, size_t height)
{
    return answer([&] { return s_slicer.add_painted(name, corners, count, places, width, height); });
}
EMSCRIPTEN_KEEPALIVE const char *prusa_picture(unsigned id, const unsigned char *data, size_t size)
{
    return answer([&] { s_slicer.paint(id, data, size); return nlohmann::json(); });
}
// Where something is and how much of it, as two numbers at `to`: 0 the triangles of a model, 1 where they are on its picture,
// 2 the G-code of a file, 3 its path, 4 where the layers begin in that, 5 its G-code as text for a `.printpack`
EMSCRIPTEN_KEEPALIVE void prusa_data(int what, unsigned id, size_t *to)
{
    to[0] = to[1] = 0;
    try {
        const auto put = [&](const auto &list) { to[0] = size_t(list.data()); to[1] = list.size(); };
        if (what == 0) { s_floats = s_slicer.triangles(id); put(s_floats); }
        if (what == 1) { s_floats = s_slicer.places(id); put(s_floats); }
        if (what == 2) put(s_slicer.made(id).gcode);
        if (what == 3) put(s_slicer.made(id).path);
        if (what == 4) put(s_slicer.made(id).path_layers);
        if (what == 5) put(s_slicer.made(id).text.empty() ? s_slicer.made(id).gcode : s_slicer.made(id).text);
    } catch (const std::exception &) {}
}
EMSCRIPTEN_KEEPALIVE void *prusa_progress() { return &prusa::Slicer::progress; }
EMSCRIPTEN_KEEPALIVE void *prusa_stop() { return &prusa::Slicer::stop; }
EMSCRIPTEN_KEEPALIVE void  prusa_threads(int n)
{
#ifdef __EMSCRIPTEN_PTHREADS__
    tbb::own::expect(n - 1);
    pthread_attr_t how;
    pthread_attr_init(&how);
    pthread_attr_setstacksize(&how, 4 << 20);
    for (int i = 1; i < n; ++i) {
        pthread_t t;
        pthread_create(&t, &how, [](void *) -> void * { tbb::own::work(); return nullptr; }, nullptr);
        pthread_detach(t);
    }
    pthread_attr_destroy(&how);
#endif
}
}
