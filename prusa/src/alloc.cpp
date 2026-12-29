// Memory for WebAssembly: Emscripten's own allocator, which keeps close to what is in use but lets one thread in at a time,
// with a few small pieces kept at hand for each thread. That is most of what the engine asks for. (mimalloc, which
// Emscripten also has, took five times the memory, and a phone's browser ends a page for that.)
#include <cerrno>
#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <malloc.h>

extern "C" {
void  *emscripten_builtin_malloc(size_t);
void   emscripten_builtin_free(void *);
void  *emscripten_builtin_calloc(size_t, size_t);
void  *emscripten_builtin_realloc(void *, size_t);
void  *emscripten_builtin_memalign(size_t, size_t);

namespace {
constexpr size_t STEP = 16, LARGEST = 512, KINDS = LARGEST / STEP + 1;
struct Piece { Piece *next; };
struct Shelf { Piece *top = nullptr; unsigned count = 0; };
thread_local Shelf shelves[KINDS];
// More of the smallest
constexpr unsigned most(size_t kind) { return kind <= 4 ? 512 : kind <= 12 ? 128 : 32; }
}

void *malloc(size_t n)
{
    if (n <= LARGEST) {
        const size_t kind = n ? (n + STEP - 1) / STEP : 1;
        Shelf &s = shelves[kind];
        if (Piece *p = s.top) {
            s.top = p->next;
            --s.count;
            return p;
        }
        return emscripten_builtin_malloc(kind * STEP);
    }
    return emscripten_builtin_malloc(n);
}

void free(void *p)
{
    if (!p) return;
    const size_t kind = malloc_usable_size(p) / STEP;
    if (kind > 0 && kind < KINDS) {
        Shelf &s = shelves[kind];
        if (s.count >= most(kind)) {
            // Half of them go back, for the other threads.
            for (unsigned i = 0, n = s.count / 2; i < n; ++i) {
                Piece *q = s.top;
                s.top = q->next;
                emscripten_builtin_free(q);
            }
            s.count -= s.count / 2;
        }
        Piece *q = static_cast<Piece *>(p);
        q->next = s.top;
        s.top = q;
        ++s.count;
        return;
    }
    emscripten_builtin_free(p);
}

void *calloc(size_t n, size_t each)
{
    size_t all;
    if (__builtin_mul_overflow(n, each, &all)) { errno = ENOMEM; return nullptr; }
    if (all > LARGEST) return emscripten_builtin_calloc(n, each);
    void *p = malloc(all);
    if (p) std::memset(p, 0, all);
    return p;
}
void *realloc(void *p, size_t n)
{
    if (!p) return malloc(n);
    if (n == 0) { free(p); return nullptr; }
    const size_t had = malloc_usable_size(p);
    if (n <= had && had <= LARGEST + STEP) return p;
    if (had > LARGEST && n > LARGEST) return emscripten_builtin_realloc(p, n);
    void *q = malloc(n);
    if (!q) return nullptr;
    std::memcpy(q, p, had < n ? had : n);
    free(p);
    return q;
}
void *memalign(size_t to, size_t n) { return emscripten_builtin_memalign(to, n); }
void *aligned_alloc(size_t to, size_t n) { return emscripten_builtin_memalign(to, n); }
int   posix_memalign(void **out, size_t to, size_t n)
{
    void *p = emscripten_builtin_memalign(to, n);
    if (!p) return ENOMEM;
    *out = p;
    return 0;
}
}
