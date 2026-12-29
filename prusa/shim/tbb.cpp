#include "tbb/all.h"

namespace tbb {
namespace own {

static std::mutex              s_lock;
static std::condition_variable s_more, s_done;
static Job                    *s_top     = nullptr;
static std::atomic<int>        s_workers{0};
static bool                    s_finish  = false;
static thread_local int        s_index   = 0;
static std::atomic<int>        s_named{0};
static std::atomic<int>        s_large{0};

int  threads() { return s_workers.load(std::memory_order_relaxed) + 1; }
int  index() { return s_index; }
void expect(int workers) { s_workers = workers; }

static void help(Job &job)
{
    for (;;) {
        const size_t i = job.next.fetch_add(1, std::memory_order_relaxed);
        if (i >= job.count) return;
        if (job.failed.load(std::memory_order_relaxed)) continue;
        try {
            job.run(job.with, i);
        } catch (...) {
            if (!job.failed.exchange(true)) job.error = std::current_exception();
        }
    }
}

// The newest that still has pieces to give away. Under the lock
static Job *open_job()
{
    Job *job = s_top;
    while (job && job->next.load(std::memory_order_relaxed) >= job->count) job = job->below;
    return job;
}
// Helps with a job of somebody else. Under the lock, which is free meanwhile
static void help(Job &job, std::unique_lock<std::mutex> &l)
{
    ++job.inside;
    l.unlock();
    help(job);
    l.lock();
    if (--job.inside == 0) s_done.notify_all();
}

void run(Job &job)
{
    {
        std::lock_guard<std::mutex> l(s_lock);
        job.below = s_top;
        s_top     = &job;
    }
    if (job.count > 2) s_more.notify_all(); else s_more.notify_one();
    if (s_large.load(std::memory_order_relaxed)) s_done.notify_all();
    if (job.large) ++s_large;
    help(job);
    {
        std::unique_lock<std::mutex> l(s_lock);
        for (Job **at = &s_top; *at; at = &(*at)->below)
            if (*at == &job) { *at = job.below; break; }
        while (job.inside) {
            Job *other = job.large ? open_job() : nullptr;
            if (!other) { s_done.wait(l); continue; }
            help(*other, l);
        }
    }
    if (job.large) --s_large;
    if (job.failed) std::rethrow_exception(job.error);
}

void work()
{
    s_index = ++s_named;
    std::unique_lock<std::mutex> l(s_lock);
    while (!s_finish) {
        if (Job *job = open_job()) help(*job, l); else s_more.wait(l);
    }
}

void finish()
{
    std::lock_guard<std::mutex> l(s_lock);
    s_finish = true;
    s_more.notify_all();
}

} // namespace own

namespace {
// Things on their way: `seq` says which one it is, `step` what comes next for it.
struct Token { size_t seq = 0, step = 0; std::any what; };
struct Pipeline {
    const std::vector<own_step> &steps;
    size_t                       limit;
    std::mutex                   lock;
    std::condition_variable      changed;
    size_t                       flying = 0, made = 0;
    bool                         source_busy = false, over = false, failed = false;
    std::exception_ptr           error;
    std::vector<size_t>          turn;  // Whose turn it is at each serial step
    std::vector<char>            busy;
    std::deque<Token>            waiting;

    bool can_go(const Token &t) const { return steps[t.step].parallel || (!busy[t.step] && turn[t.step] == t.seq); }

    void lane()
    {
        std::unique_lock<std::mutex> l(lock);
        for (;;) {
            if (failed || (over && flying == 0)) { changed.notify_all(); return; }
            // The oldest that can go on, or else a new one
            size_t best = waiting.size();
            for (size_t i = 0; i < waiting.size(); ++i)
                if (can_go(waiting[i]) && (best == waiting.size() || waiting[i].seq < waiting[best].seq)) best = i;
            Token t;
            if (best < waiting.size()) {
                t = std::move(waiting[best]);
                waiting.erase(waiting.begin() + best);
            } else if (!over && !source_busy && flying < limit) {
                source_busy = true;
                ++flying;
                t.seq = made;
            } else {
                changed.wait(l);
                continue;
            }
            for (;;) {
                const own_step &step = steps[t.step];
                const bool      source = t.step == 0;
                if (!source && !step.parallel) busy[t.step] = 1;
                l.unlock();
                flow_control flow;
                std::any     out;
                bool         threw = false;
                try { out = step.run(t.what, flow); } catch (...) {
                    threw = true;
                    std::lock_guard<std::mutex> g(lock);
                    if (!failed) { failed = true; error = std::current_exception(); }
                }
                t.what.reset();
                l.lock();
                if (threw) { changed.notify_all(); return; }
                if (source) {
                    source_busy = false;
                    if (flow.m_stopped) { over = true; --flying; changed.notify_all(); break; }
                    ++made;
                } else if (!step.parallel) {
                    busy[t.step] = 0;
                    ++turn[t.step];
                }
                changed.notify_all();
                t.what = std::move(out);
                if (++t.step == steps.size()) { --flying; break; }
                if (failed) return;
                if (!can_go(t)) { waiting.push_back(std::move(t)); break; }
            }
        }
    }
};
} // namespace

void own_pipeline(size_t tokens, const std::vector<own_step> &steps)
{
    if (own::threads() == 1) {
        for (;;) {
            std::any     what;
            flow_control flow;
            for (size_t i = 0; i < steps.size(); ++i) {
                std::any out = steps[i].run(what, flow);
                if (flow.m_stopped) return;
                what = std::move(out);
            }
        }
    }
    Pipeline p{steps, tokens};
    p.turn.assign(steps.size(), 0);
    p.busy.assign(steps.size(), 0);
    // Most steps take one thread at a time. With several prints the other threads have better things to do than to wait here.
    own_each(std::min({tokens, size_t(own::threads()), size_t(own::s_large.load() ? 3 : 99)}), [&](size_t) { p.lane(); });
    if (p.failed) std::rethrow_exception(p.error);
}

} // namespace tbb
