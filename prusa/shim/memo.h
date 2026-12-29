// Work that comes up again: with several printers in a set, or in layers that are alike, the same shapes are cut, offset
// and filled with the same numbers. A result is kept under all that goes into it, and is just what working it out again
// would give; nothing is ever taken from what is merely alike. So a file cannot depend on which other printers there are.
#pragma once
#include <atomic>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>
#include <type_traits>
#include <unordered_map>
#include <vector>

namespace memo {

/// All that goes into a result, down to 128 bits
class Key
{
public:
    explicit Key(unsigned kind) : kind(kind), a(kind * P1 + P5), b(~kind * P2 + P4) {}
    void word(uint64_t w)
    {
        a = turned(a + w * P2, 31) * P1;
        b = turned((b ^ w) * P3, 29) + a;
    }
    void bytes(const void *from, size_t n)
    {
        const char *p = static_cast<const char *>(from);
        word(n);
        for (; n >= 8; n -= 8, p += 8) { uint64_t w; std::memcpy(&w, p, 8); word(w); }
        if (n) { uint64_t w = 0; std::memcpy(&w, p, n); word(w); }
    }
    template<class T> void number(T v)
    {
        static_assert(std::is_arithmetic_v<T> || std::is_enum_v<T>);
        uint64_t w = 0;
        std::memcpy(&w, &v, sizeof(v));
        word(w);
    }
    template<class... T> void numbers(T... v) { (number(v), ...); }
    /// A list of plain values without gaps between them
    template<class V> void list(const V &v) { bytes(v.data(), v.size() * sizeof(*v.data())); }
    /// A list of such lists
    template<class V> void lists(const V &v) { word(v.size()); for (const auto &one : v) list(one); }

    struct Done { uint64_t a, b; unsigned kind; bool operator==(const Done &o) const { return a == o.a && b == o.b; } };
    Done done() const
    {
        const auto mix = [](uint64_t v) { v ^= v >> 33; v *= P2; v ^= v >> 29; v *= P3; return v ^ (v >> 32); };
        return {mix(a + turned(b, 17)), mix(b ^ turned(a, 41)), kind};
    }

private:
    static uint64_t turned(uint64_t v, int n) { return v << n | v >> (64 - n); }
    static constexpr uint64_t P1 = 0x9E3779B185EBCA87ull, P2 = 0xC2B2AE3D27D4EB4Full, P3 = 0x165667B19E3779F9ull, P4 = 0x85EBCA77C2B2AE63ull, P5 = 0x27D4EB2F165667C5ull;
    unsigned kind;
    uint64_t a, b;
};

class Store
{
public:
    /// How many bytes to keep. None: nothing is looked up or kept.
    void open(size_t most) { clear(); m_most = most; }
    void close() { open(0); }
    bool on() const { return m_most.load(std::memory_order_relaxed) != 0; }

    template<class T> std::shared_ptr<const T> find(const Key::Done &key)
    {
        Part &p = part(key);
        std::lock_guard<std::mutex> lock(p.mutex);
        const auto i = p.kept.find(key);
        if (i == p.kept.end()) { ++p.new_ones[key.kind % KINDS]; return {}; }
        ++p.again[key.kind % KINDS];
        return std::static_pointer_cast<const T>(i->second);
    }
    template<class T> void keep(const Key::Done &key, std::shared_ptr<const T> what, size_t bytes)
    {
        bytes += 96;
        if (m_bytes.fetch_add(bytes, std::memory_order_relaxed) + bytes > m_most.load(std::memory_order_relaxed)) {
            m_bytes.fetch_sub(bytes, std::memory_order_relaxed);
            return;
        }
        Part &p = part(key);
        std::lock_guard<std::mutex> lock(p.mutex);
        if (!p.kept.emplace(key, std::move(what)).second) m_bytes.fetch_sub(bytes, std::memory_order_relaxed);
    }
    void clear()
    {
        for (Part &p : m_parts) {
            std::lock_guard<std::mutex> lock(p.mutex);
            p.kept.clear();
            std::memset(p.again, 0, sizeof(p.again)); std::memset(p.new_ones, 0, sizeof(p.new_ones));
        }
        m_bytes = 0;
    }
    static constexpr unsigned KINDS = 16;
    size_t bytes() const { return m_bytes; }
    size_t again(unsigned kind) const { size_t n = 0; for (const Part &p : m_parts) n += p.again[kind]; return n; }
    size_t new_ones(unsigned kind) const { size_t n = 0; for (const Part &p : m_parts) n += p.new_ones[kind]; return n; }

private:
    struct Hash { size_t operator()(const Key::Done &k) const { return size_t(k.a); } };
    struct Part { std::mutex mutex; std::unordered_map<Key::Done, std::shared_ptr<const void>, Hash> kept; size_t again[KINDS] = {}, new_ones[KINDS] = {}; };
    Part &part(const Key::Done &k) { return m_parts[k.b % 32]; }
    Part                m_parts[32];
    std::atomic<size_t> m_most{0}, m_bytes{0};
};
// Emptied whenever the next printer has nothing in common with the last
inline Store store;
// For what depends on the model alone
inline Store lasting;

} // namespace memo
