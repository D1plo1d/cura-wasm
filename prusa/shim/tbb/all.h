#pragma once
#include "pool.h"
#include <algorithm>
#include <any>
#include <cstdlib>
#include <deque>
#include <functional>
#include <initializer_list>
#include <iterator>
#include <map>
#include <mutex>
#include <memory>
#include <thread>
#include <type_traits>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

#define TBB_VERSION_MAJOR 2021
#define TBB_VERSION_MINOR 5
#define TBB_INTERFACE_VERSION 12050

namespace tbb {

struct split {};

template<class T> class blocked_range
{
public:
    using const_iterator = T;
    using size_type      = std::size_t;
    blocked_range(T begin, T end, size_type grain = 1) : m_end(end), m_begin(begin), m_grain(grain ? grain : 1) {}
    T         begin() const { return m_begin; }
    T         end() const { return m_end; }
    size_type size() const { return m_begin < m_end ? size_type(m_end - m_begin) : 0; }
    size_type grainsize() const { return m_grain; }
    bool      empty() const { return !(m_begin < m_end); }
private:
    T         m_end, m_begin;
    size_type m_grain;
};

template<class R, class C = R> class blocked_range2d
{
public:
    blocked_range2d(R rb, R re, C cb, C ce) : m_rows(rb, re), m_cols(cb, ce) {}
    const blocked_range<R> &rows() const { return m_rows; }
    const blocked_range<C> &cols() const { return m_cols; }
private:
    blocked_range<R> m_rows;
    blocked_range<C> m_cols;
};

struct auto_partitioner {};
struct simple_partitioner {};
struct static_partitioner {};
struct affinity_partitioner {};
struct task_group_context { void cancel_group_execution() {} bool is_group_execution_cancelled() const { return false; } };

inline size_t own_piece(size_t size, size_t grain)
{
    return std::max<size_t>(std::max<size_t>(grain, 1), size / (size_t(own::threads()) * 8));
}

template<class T, class F, class... Rest> void parallel_for(const blocked_range<T> &range, const F &f, Rest &&...)
{
    const size_t size = range.size(), piece = own_piece(size, range.grainsize());
    if (size == 0) return;
    if (own::threads() == 1 || size <= piece) { f(range); return; }
    own_each((size + piece - 1) / piece, [&](size_t i) {
        const size_t from = i * piece, to = std::min(size, from + piece);
        f(blocked_range<T>(T(range.begin() + from), T(range.begin() + to), range.grainsize()));
    });
}
// The only loops of this kind are a few cells wide.
template<class R, class C, class F, class... Rest> void parallel_for(const blocked_range2d<R, C> &range, const F &f, Rest &&...) { f(range); }
template<class I, class F, class = std::enable_if_t<std::is_integral_v<I>>> void parallel_for(I from, I to, const F &f)
{
    parallel_for(blocked_range<I>(from, to), [&](const blocked_range<I> &r) { for (I i = r.begin(); i < r.end(); ++i) f(i); });
}
template<class I, class F, class = std::enable_if_t<std::is_integral_v<I>>> void parallel_for(I from, I to, I step, const F &f)
{
    if (from < to)
        parallel_for(I(0), I((to - from - 1) / step + 1), [&](I i) { f(I(from + i * step)); });
}
template<class It, class F> void parallel_for_each(It begin, It end, const F &f)
{
    std::vector<It> all;
    for (It it = begin; it != end; ++it) all.push_back(it);
    own_each(all.size(), [&](size_t i) { f(*all[i]); });
}
template<class C, class F> void parallel_for_each(C &c, const F &f) { parallel_for_each(std::begin(c), std::end(c), f); }

// In order and on one thread. With sums of floats the result of TBB's depends on how it happened to split the range.
template<class T, class V, class F, class J, class... Rest>
V parallel_reduce(const blocked_range<T> &range, const V &init, const F &f, const J &, Rest &&...) { return range.empty() ? init : f(range, init); }
template<class T, class B, class... Rest> void parallel_reduce(const blocked_range<T> &range, B &body, Rest &&...) { if (!range.empty()) body(range); }
template<class... A> auto parallel_deterministic_reduce(A &&...a) { return parallel_reduce(std::forward<A>(a)...); }

template<class It, class L> void parallel_sort(It begin, It end, const L &less) { std::sort(begin, end, less); }
template<class It> void parallel_sort(It begin, It end) { std::sort(begin, end); }

template<class... F> void parallel_invoke(const F &...f)
{
    const std::function<void()> all[] = {std::cref(f)...};
    own_each(sizeof...(f), [&](size_t i) { all[i](); });
}

// The tasks are begun by wait().
class task_group
{
public:
    ~task_group() { if (!m_tasks.empty()) { try { wait(); } catch (...) {} } }
    template<class F> void run(F &&f) { m_tasks.emplace_back(std::make_shared<std::decay_t<F>>(std::forward<F>(f))); }
    void wait()
    {
        std::vector<Task> tasks;
        tasks.swap(m_tasks);
        own_each(tasks.size(), [&](size_t i) { tasks[i].call(); });
    }
    template<class F> void run_and_wait(F &&f) { run(std::forward<F>(f)); wait(); }
    void cancel() { m_tasks.clear(); }
private:
    struct Task {
        template<class F> Task(std::shared_ptr<F> f) : call([f] { (*f)(); }) {}
        std::function<void()> call;
    };
    std::vector<Task> m_tasks;
};
inline bool is_current_task_group_canceling() { return false; }

namespace this_task_arena {
inline int  max_concurrency() { return own::threads(); }
inline int  current_thread_index() { return own::index(); }
template<class F> auto isolate(F &&f) { return f(); }
}
class task_arena
{
public:
    explicit task_arena(int = -1, unsigned = 1) {}
    template<class F> auto execute(F &&f) { return f(); }
    int max_concurrency() const { return own::threads(); }
};
class global_control
{
public:
    enum parameter { max_allowed_parallelism, thread_stack_size };
    global_control(parameter, size_t) {}
};

class task_scheduler_observer
{
public:
    virtual ~task_scheduler_observer() = default;
    virtual void on_scheduler_entry(bool) {}
    virtual void on_scheduler_exit(bool) {}
    void observe(bool = true) {}
};
template<class T> class enumerable_thread_specific
{
public:
    T   &local() { std::lock_guard<std::mutex> l(m_lock); return m_all[own::index()]; }
    auto begin() { return m_all.begin(); }
    auto end() { return m_all.end(); }
private:
    std::mutex       m_lock;
    std::map<int, T> m_all;
};

class spin_mutex
{
public:
    void lock() { for (int n = 0; m_taken.exchange(true, std::memory_order_acquire); ++n) if (n > 64) std::this_thread::yield(); }
    bool try_lock() { return !m_taken.exchange(true, std::memory_order_acquire); }
    void unlock() { m_taken.store(false, std::memory_order_release); }
    class scoped_lock
    {
    public:
        scoped_lock() = default;
        explicit scoped_lock(spin_mutex &m) { acquire(m); }
        ~scoped_lock() { release(); }
        scoped_lock(const scoped_lock &) = delete;
        void acquire(spin_mutex &m) { m.lock(); m_of = &m; }
        void release() { if (m_of) m_of->unlock(); m_of = nullptr; }
    private:
        spin_mutex *m_of = nullptr;
    };
private:
    std::atomic<bool> m_taken{false};
};
using mutex = std::mutex;

template<class T> using scalable_allocator      = std::allocator<T>;
template<class T> using cache_aligned_allocator = std::allocator<T>;

// Growing is safe with other threads, and what is in it does not move.
template<class T, class = void> class concurrent_vector : public std::deque<T>
{
public:
    using Base = std::deque<T>;
    using typename Base::iterator;
    using Base::Base;
    concurrent_vector() = default;
    void reserve(size_t) {}
    concurrent_vector(const concurrent_vector &o) : Base(o) {}
    concurrent_vector(concurrent_vector &&o) : Base(std::move(o)) {}
    concurrent_vector &operator=(const concurrent_vector &o) { Base::operator=(o); return *this; }
    concurrent_vector &operator=(concurrent_vector &&o) { Base::operator=(std::move(o)); return *this; }
    iterator push_back(const T &v) { std::lock_guard<spin_mutex> l(m_lock); Base::push_back(v); return std::prev(Base::end()); }
    iterator push_back(T &&v) { std::lock_guard<spin_mutex> l(m_lock); Base::push_back(std::move(v)); return std::prev(Base::end()); }
    template<class... A> iterator emplace_back(A &&...a) { std::lock_guard<spin_mutex> l(m_lock); Base::emplace_back(std::forward<A>(a)...); return std::prev(Base::end()); }
private:
    spin_mutex m_lock;
};

// Looking up and adding are safe with other threads; walking over it is not.
template<class Base> class own_locked : public Base
{
public:
    using typename Base::iterator;
    using typename Base::const_iterator;
    using typename Base::key_type;
    using Base::Base;
    own_locked() = default;
    own_locked(const own_locked &o) : Base(o) {}
    own_locked(own_locked &&o) : Base(std::move(o)) {}
    own_locked &operator=(const own_locked &o) { Base::operator=(o); return *this; }
    own_locked &operator=(own_locked &&o) { Base::operator=(std::move(o)); return *this; }
    iterator       find(const key_type &k) { std::lock_guard<spin_mutex> l(m_lock); return Base::find(k); }
    const_iterator find(const key_type &k) const { std::lock_guard<spin_mutex> l(m_lock); return Base::find(k); }
    size_t         count(const key_type &k) const { std::lock_guard<spin_mutex> l(m_lock); return Base::count(k); }
    template<class V> auto insert(V &&v) { std::lock_guard<spin_mutex> l(m_lock); return Base::insert(std::forward<V>(v)); }
    template<class I> void insert(I a, I b) { std::lock_guard<spin_mutex> l(m_lock); Base::insert(a, b); }
    template<class... A> auto emplace(A &&...a) { std::lock_guard<spin_mutex> l(m_lock); return Base::emplace(std::forward<A>(a)...); }
    void           unsafe_erase(const key_type &k) { Base::erase(k); }
protected:
    mutable spin_mutex m_lock;
};
template<class K, class V, class H = std::hash<K>, class E = std::equal_to<K>> class concurrent_unordered_map : public own_locked<std::unordered_map<K, V, H, E>>
{
public:
    using Base = own_locked<std::unordered_map<K, V, H, E>>;
    using Base::Base;
    V &operator[](const K &k) { std::lock_guard<spin_mutex> l(this->m_lock); return std::unordered_map<K, V, H, E>::operator[](k); }
    V &at(const K &k) { std::lock_guard<spin_mutex> l(this->m_lock); return std::unordered_map<K, V, H, E>::at(k); }
};
template<class K, class H = std::hash<K>, class E = std::equal_to<K>> using concurrent_unordered_set = own_locked<std::unordered_set<K, H, E>>;

// Pipelines: a chain of steps that things go through one after the other. A serial step takes them in order.
enum class filter_mode { parallel, serial_in_order, serial_out_of_order };
class flow_control
{
public:
    void stop() { m_stopped = true; }
    bool m_stopped = false;
};
struct own_step {
    bool                                              parallel;
    std::function<std::any(std::any &, flow_control &)> run;
};
template<class In, class Out> class filter
{
public:
    std::vector<own_step> steps;
};
template<class T> struct own_box { std::shared_ptr<T> v; };
template<class In, class Out, class F> filter<In, Out> make_filter(filter_mode mode, F f)
{
    filter<In, Out> made;
    made.steps.push_back({mode == filter_mode::parallel, [f](std::any &in, flow_control &flow) -> std::any {
        auto call = [&]() -> decltype(auto) {
            if constexpr (std::is_void_v<In>) return f(flow);
            else return f(std::move(*std::any_cast<own_box<In> &>(in).v));
        };
        if constexpr (std::is_void_v<Out>) { call(); return {}; }
        else return own_box<Out>{std::make_shared<Out>(call())};
    }});
    return made;
}
template<class A, class B, class C> filter<A, C> operator&(const filter<A, B> &a, const filter<B, C> &b)
{
    filter<A, C> both;
    both.steps = a.steps;
    both.steps.insert(both.steps.end(), b.steps.begin(), b.steps.end());
    return both;
}
void own_pipeline(size_t tokens, const std::vector<own_step> &steps);
template<class... Rest> void parallel_pipeline(size_t tokens, const filter<void, void> &f, Rest &&...) { own_pipeline(tokens, f.steps); }

} // namespace tbb
inline void *scalable_malloc(size_t n) { return std::malloc(n); }
inline void  scalable_free(void *p) { std::free(p); }
namespace oneapi { namespace tbb = ::tbb; }
