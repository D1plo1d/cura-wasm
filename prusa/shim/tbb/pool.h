// What PrusaSlicer uses of oneTBB, on one pool of threads that all prints share. Written for WebAssembly, where the threads
// are the page's workers: they call `tbb::own::work()` and stay in it. With no threads everything runs where it is
// called, so the same code serves a page that is not isolated.
//
// A loop is split into pieces that any thread can take, the one that started it too. Loops within loops go on the same
// list, and threads take from the newest first, so what somebody waits for is done before anything new is begun.
#pragma once
#include <atomic>
#include <condition_variable>
#include <cstddef>
#include <exception>
#include <mutex>

namespace tbb {
namespace own {

struct Job {
    std::atomic<size_t> next{0};
    size_t              count = 0;
    void              (*run)(void *, size_t) = nullptr;
    void               *with = nullptr;
    std::atomic<bool>   failed{false};
    std::exception_ptr  error;
    int                 inside = 0; // Guarded by the pool's lock
    bool                large = false; // Its pieces take long, so the one that waits for them helps with other things meanwhile
    Job                *below = nullptr;
};

// Runs `job.run(job.with, i)` for each i below job.count, on as many threads as come to help
void run(Job &job);
// How many threads take part, the caller included
int  threads();
// Says how many threads will call work(). To be called before the first of them does.
void expect(int workers);
// A thread's life. Returns after `finish()`.
void work();
void finish();
// Which of the threads this is: 0 for one that is not from the pool
int  index();

} // namespace own

template<class F> void own_each(size_t count, const F &f, bool large = false)
{
    if (count == 0) return;
    if (count == 1 || own::threads() == 1) {
        for (size_t i = 0; i < count; ++i) f(i);
        return;
    }
    own::Job job;
    job.count = count;
    job.large = large;
    job.with  = const_cast<void *>(static_cast<const void *>(&f));
    job.run   = [](void *with, size_t i) { (*static_cast<const F *>(with))(i); };
    own::run(job);
}

} // namespace tbb
