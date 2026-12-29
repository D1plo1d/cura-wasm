// std::unordered_map and its kin as GCC's library has them, on 64 bits: which bucket something goes to, when the table grows,
// and with that the order in which one goes through it, and the order of things with equal keys. PrusaSlicer goes through some
// of these tables, so what it prints depends on them. See gnu_sort.hpp too. Written after libstdc++ 13 (GPL 3 with the GCC
// Runtime Library Exception).
#pragma once
#include <__config>
#include <__functional/hash.h>
#include <__functional/operations.h>
#include <__memory/allocator.h>
#include <__utility/pair.h>
#include <__utility/piecewise_construct.h>
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <initializer_list>
#include <iterator>
#include <limits>
#include <stdexcept>
#include <string>
#include <tuple>
#include <type_traits>

namespace gnu {

inline uint64_t hash_bytes(const void *data, size_t size, uint64_t seed = 0xc70f6907u)
{
    constexpr uint64_t mul = 0xc6a4a7935bd1e995ull;
    const auto  mix = [](uint64_t v) { return v ^ (v >> 47); };
    const char *p   = static_cast<const char *>(data), *end = p + (size & ~size_t(7));
    uint64_t    h   = seed ^ (uint64_t(size) * mul), v;
    for (; p != end; p += 8) {
        std::memcpy(&v, p, 8);
        h ^= mix(v * mul) * mul;
        h *= mul;
    }
    if (size & 7) {
        v = 0;
        for (int k = int(size & 7) - 1; k >= 0; --k) v = (v << 8) + (unsigned char)end[k];
        h ^= v;
        h *= mul;
    }
    return mix(mix(h) * mul);
}
// What a hash is on 64 bits
template<class K, class H> uint64_t hash64(const H &h, const K &k)
{
    if constexpr (std::is_same_v<H, std::hash<K>>) {
        if constexpr (std::is_enum_v<K>) return uint64_t(int64_t(std::underlying_type_t<K>(k)));
        else if constexpr (std::is_integral_v<K>) return std::is_signed_v<K> ? uint64_t(int64_t(k)) : uint64_t(k);
        else if constexpr (std::is_same_v<K, double> || std::is_same_v<K, float>) return k != 0 ? hash_bytes(&k, sizeof k) : 0;
        else if constexpr (std::is_same_v<K, std::string>) return hash_bytes(k.data(), k.size());
        else return uint64_t(h(k));
    } else
        return uint64_t(h(k));
}

struct Growth {
    float    load = 1.f;
    uint64_t next = 0;
    uint64_t prime(uint64_t n)
    {
        static constexpr unsigned char few[] = {2, 2, 2, 3, 5, 5, 7, 7, 11, 11, 11, 11, 13, 13};
        static constexpr uint64_t      all[] = {
            17u, 19u, 23u, 29u, 31u, 37u, 41u, 43u, 47u, 53u, 59u, 61u, 67u, 71u, 73u, 79u, 83u, 89u, 97u, 103u, 109u, 113u, 127u, 137u, 139u,
            149u, 157u, 167u, 179u, 193u, 199u, 211u, 227u, 241u, 257u, 277u, 293u, 313u, 337u, 359u, 383u, 409u, 439u, 467u, 503u, 541u,
            577u, 619u, 661u, 709u, 761u, 823u, 887u, 953u, 1031u, 1109u, 1193u, 1289u, 1381u, 1493u, 1613u, 1741u, 1879u, 2029u, 2179u,
            2357u, 2549u, 2753u, 2971u, 3209u, 3469u, 3739u, 4027u, 4349u, 4703u, 5087u, 5503u, 5953u, 6427u, 6949u, 7517u, 8123u, 8783u,
            9497u, 10273u, 11113u, 12011u, 12983u, 14033u, 15173u, 16411u, 17749u, 19183u, 20753u, 22447u, 24281u, 26267u, 28411u, 30727u,
            33223u, 35933u, 38873u, 42043u, 45481u, 49201u, 53201u, 57557u, 62233u, 67307u, 72817u, 78779u, 85229u, 92203u, 99733u, 107897u,
            116731u, 126271u, 136607u, 147793u, 159871u, 172933u, 187091u, 202409u, 218971u, 236897u, 256279u, 277261u, 299951u, 324503u,
            351061u, 379787u, 410857u, 444487u, 480881u, 520241u, 562841u, 608903u, 658753u, 712697u, 771049u, 834181u, 902483u, 976369u,
            1056323u, 1142821u, 1236397u, 1337629u, 1447153u, 1565659u, 1693859u, 1832561u, 1982627u, 2144977u, 2320627u, 2510653u, 2716249u,
            2938679u, 3179303u, 3439651u, 3721303u, 4026031u, 4355707u, 4712381u, 5098259u, 5515729u, 5967347u, 6456007u, 6984629u, 7556579u,
            8175383u, 8844859u, 9569143u, 10352717u, 11200489u, 12117689u, 13109983u, 14183539u, 15345007u, 16601593u, 17961079u, 19431899u,
            21023161u, 22744717u, 24607243u, 26622317u, 28802401u, 31160981u, 33712729u, 36473443u, 39460231u, 42691603u, 46187573u,
            49969847u, 54061849u, 58488943u, 63278561u, 68460391u, 74066549u, 80131819u, 86693767u, 93793069u, 101473717u, 109783337u,
            118773397u, 128499677u, 139022417u, 150406843u, 162723577u, 176048909u, 190465427u, 206062531u, 222936881u, 241193053u,
            260944219u, 282312799u, 305431229u, 330442829u, 357502601u, 386778277u, 418451333u, 452718089u, 489790921u, 529899637u,
            573292817u, 620239453u, 671030513u, 725980837u, 785430967u, 849749479u, 919334987u, 994618837u, 1076067617u, 1164186217u,
            1259520799u, 1362662261u, 1474249943u, 1594975441u, 1725587117u, 1866894511u, 2019773507u, 2185171673u, 2364114217u, 2557710269u,
            2767159799u, 2993761039u, 3238918481u, 3504151727u, 3791104843u, 4101556399u, 4294967291u, 6442450933ull};
        if (n < sizeof few) {
            if (n == 0) return 1;
            next = uint64_t(std::floor(few[n] * double(load)));
            return few[n];
        }
        const uint64_t *p = all;
        while (*p < n) ++p;
        next = uint64_t(std::floor(*p * double(load)));
        return *p;
    }
    uint64_t room(uint64_t n) const { return uint64_t(std::ceil(n / double(load))); }
    // How many buckets there should be before `more` are added, or 0 if there are enough
    uint64_t grown(uint64_t buckets, uint64_t count, uint64_t more)
    {
        if (count + more <= next) return 0;
        const double least = std::max<uint64_t>(count + more, next ? 0 : 11) / double(load);
        if (least >= buckets) return prime(std::max<uint64_t>(uint64_t(std::floor(least)) + 1, buckets * 2));
        next = uint64_t(std::floor(buckets * double(load)));
        return 0;
    }
};

struct Link { Link *next = nullptr; };
template<class V> struct Node : Link {
    V        value;
    uint64_t hash = 0;
    template<class... A> explicit Node(A &&...a) : value(std::forward<A>(a)...) {}
};

// `V`: what is kept, `Get`: its key, `Many`: whether keys may be there more than once
template<class K, class V, class Get, class H, class E, class A, bool Many> class Table
{
    using N = Node<V>;

public:
    template<class R> struct Walk {
        using iterator_category = std::forward_iterator_tag;
        using value_type        = V;
        using difference_type   = std::ptrdiff_t;
        using reference         = R &;
        using pointer           = R *;
        Link *at = nullptr;
        Walk() = default;
        explicit Walk(Link *l) : at(l) {}
        template<class Q, class = std::enable_if_t<std::is_const_v<R> && !std::is_const_v<Q>>> Walk(const Walk<Q> &o) : at(o.at) {}
        reference operator*() const { return static_cast<N *>(at)->value; }
        pointer   operator->() const { return &static_cast<N *>(at)->value; }
        Walk     &operator++() { at = at->next; return *this; }
        Walk      operator++(int) { Walk w = *this; at = at->next; return w; }
        friend bool operator==(const Walk &a, const Walk &b) { return a.at == b.at; }
        friend bool operator!=(const Walk &a, const Walk &b) { return a.at != b.at; }
    };
    static constexpr bool is_set = std::is_same_v<K, V>;
    using key_type             = K;
    using value_type           = V;
    using hasher               = H;
    using key_equal            = E;
    using allocator_type       = A;
    using size_type            = size_t;
    using difference_type      = std::ptrdiff_t;
    using reference            = V &;
    using const_reference      = const V &;
    using pointer              = V *;
    using const_pointer        = const V *;
    using const_iterator       = Walk<const V>;
    using iterator             = std::conditional_t<is_set, const_iterator, Walk<V>>;
    using local_iterator       = iterator;
    using const_local_iterator = const_iterator;
    using Put                  = std::conditional_t<Many, iterator, std::pair<iterator, bool>>;

    Table() = default;
    explicit Table(size_t buckets, const H &h = H(), const E &e = E(), const A & = A()) : m_hash(h), m_same(e) { first_size(buckets); }
    explicit Table(const A &) {}
    template<class I, class = typename std::iterator_traits<I>::iterator_category>
    Table(I a, I b, size_t buckets = 0, const H &h = H(), const E &e = E(), const A & = A()) : m_hash(h), m_same(e)
    {
        if constexpr (Many) {
            first_size(std::max<uint64_t>(m_growth.room(std::distance(a, b)), buckets));
            for (; a != b; ++a) emplace(*a);
        } else {
            first_size(buckets);
            insert(a, b);
        }
    }
    Table(std::initializer_list<V> l, size_t buckets = 0, const H &h = H(), const E &e = E(), const A &a = A()) : Table(l.begin(), l.end(), buckets, h, e, a) {}
    Table(const Table &o) : m_growth(o.m_growth), m_hash(o.m_hash), m_same(o.m_same) { copy(o); }
    Table(Table &&o) noexcept { swap(o); }
    Table &operator=(const Table &o)
    {
        if (this != &o) { Table t(o); swap(t); }
        return *this;
    }
    Table &operator=(Table &&o) noexcept
    {
        if (this != &o) { Table t(std::move(o)); swap(t); }
        return *this;
    }
    Table &operator=(std::initializer_list<V> l) { clear(); insert(l); return *this; }
    ~Table() { drop_all(); drop_buckets(); }

    void swap(Table &o) noexcept
    {
        std::swap(m_first.next, o.m_first.next);
        std::swap(m_buckets, o.m_buckets);
        std::swap(m_bucket_count, o.m_bucket_count);
        std::swap(m_count, o.m_count);
        std::swap(m_growth, o.m_growth);
        std::swap(m_hash, o.m_hash);
        std::swap(m_same, o.m_same);
        std::swap(m_single, o.m_single);
        for (Table *t : {this, &o}) {
            if (t->m_buckets == &this->m_single || t->m_buckets == &o.m_single) t->m_buckets = &t->m_single;
            if (t->m_first.next) t->m_buckets[t->place(t->m_first.next)] = &t->m_first;
        }
    }
    friend void swap(Table &a, Table &b) noexcept { a.swap(b); }

    iterator       begin() { return iterator(m_first.next); }
    iterator       end() { return iterator(nullptr); }
    const_iterator begin() const { return const_iterator(m_first.next); }
    const_iterator end() const { return const_iterator(nullptr); }
    const_iterator cbegin() const { return begin(); }
    const_iterator cend() const { return end(); }
    size_t         size() const { return m_count; }
    bool           empty() const { return m_count == 0; }
    size_t         max_size() const { return std::numeric_limits<size_t>::max() / sizeof(N); }
    size_t         bucket_count() const { return m_bucket_count; }
    float          load_factor() const { return float(m_count) / float(m_bucket_count); }
    float          max_load_factor() const { return m_growth.load; }
    void           max_load_factor(float f) { m_growth = Growth{f, 0}; }
    H              hash_function() const { return m_hash; }
    E              key_eq() const { return m_same; }
    A              get_allocator() const { return A(); }

    iterator       find(const K &k) { return iterator(look(k)); }
    const_iterator find(const K &k) const { return const_iterator(look(k)); }
    bool           contains(const K &k) const { return look(k) != nullptr; }
    size_t         count(const K &k) const
    {
        size_t n = 0;
        for (auto [a, b] = equal_range(k); a != b; ++a) ++n;
        return n;
    }
    std::pair<iterator, iterator> equal_range(const K &k)
    {
        Link *a = look(k);
        return {iterator(a), iterator(a ? after(a, k) : nullptr)};
    }
    std::pair<const_iterator, const_iterator> equal_range(const K &k) const
    {
        Link *a = look(k);
        return {const_iterator(a), const_iterator(a ? after(a, k) : nullptr)};
    }

    template<class... T> Put emplace(T &&...a)
    {
        N *n = new N(std::forward<T>(a)...);
        n->hash = hash64<K, H>(m_hash, Get{}(n->value));
        if constexpr (!Many)
            if (Link *there = look_with(Get{}(n->value), n->hash)) { delete n; return {iterator(there), false}; }
        put(n, 1);
        if constexpr (Many) return iterator(n); else return {iterator(n), true};
    }
    template<class... T> iterator emplace_hint(const_iterator, T &&...a) { return just(emplace(std::forward<T>(a)...)); }
    Put      insert(const V &v) { return insert_one(v, 1); }
    Put      insert(V &&v) { return insert_one(std::move(v), 1); }
    template<class P, class = std::enable_if_t<!is_set && std::is_constructible_v<V, P &&>>> Put insert(P &&p) { return emplace(std::forward<P>(p)); }
    iterator insert(const_iterator, const V &v) { return just(insert(v)); }
    iterator insert(const_iterator, V &&v) { return just(insert(std::move(v))); }
    void     insert(std::initializer_list<V> l) { insert(l.begin(), l.end()); }
    template<class I, class = typename std::iterator_traits<I>::iterator_category> void insert(I a, I b)
    {
        if constexpr (Many) {
            if constexpr (std::is_base_of_v<std::forward_iterator_tag, typename std::iterator_traits<I>::iterator_category>) {
                const uint64_t n = std::distance(a, b);
                if (n == 0) return;
                if (const uint64_t to = m_growth.grown(m_bucket_count, m_count, n)) spread(to);
            }
            for (; a != b; ++a) emplace(*a);
        } else
            for (; a != b; ++a) emplace(*a);
    }

    iterator erase(const_iterator i)
    {
        Link    *n    = i.at;
        uint64_t b    = place(n);
        Link    *prev = m_buckets[b];
        while (prev->next != n) prev = prev->next;
        if (prev == m_buckets[b]) emptied(b, n->next, n->next ? place(n->next) : 0);
        else if (n->next)
            if (const uint64_t other = place(n->next); other != b) m_buckets[other] = prev;
        prev->next = n->next;
        Link *next = n->next;
        delete static_cast<N *>(n);
        --m_count;
        return iterator(next);
    }
    template<class I = iterator, class = std::enable_if_t<!std::is_same_v<I, const_iterator>>> iterator erase(iterator i) { return erase(const_iterator(i)); }
    iterator erase(const_iterator a, const_iterator b)
    {
        while (a != b) a = erase(a);
        return iterator(b.at);
    }
    size_t erase(const K &k)
    {
        auto [a, b] = equal_range(k);
        size_t n = 0;
        // The key may be in what goes.
        for (const_iterator i(a.at), end(b.at); i != end; ++n) i = erase(i);
        return n;
    }
    // Takes over what is not here yet.
    void merge(Table &o)
    {
        static_assert(!Many);
        uint64_t more = o.m_count;
        for (const_iterator i = o.cbegin(); i != o.cend();) {
            const uint64_t h = static_cast<N *>(i.at)->hash;
            if (look_with(Get{}(*i), h)) {
                ++i;
                if (more != 1) --more;
                continue;
            }
            N *n    = new N(*i);
            n->hash = h;
            i       = o.erase(i);
            put(n, more);
            more = 1;
        }
    }
    void merge(Table &&o) { merge(o); }
    void clear() noexcept
    {
        drop_all();
        std::fill(m_buckets, m_buckets + m_bucket_count, nullptr);
        m_first.next = nullptr;
        m_count      = 0;
    }
    void reserve(size_t n) { rehash(size_t(m_growth.room(n))); }
    void rehash(size_t n)
    {
        const uint64_t was = m_growth.next, to = m_growth.prime(std::max<uint64_t>(m_growth.room(m_count + 1), n));
        if (to != m_bucket_count) spread(to); else m_growth.next = was;
    }
    friend bool operator==(const Table &a, const Table &b)
    {
        if (a.size() != b.size()) return false;
        for (const V &v : a) {
            const auto [x, y] = b.equal_range(Get{}(v));
            if (std::find(x, y, v) == y) return false;
        }
        return true;
    }
    friend bool operator!=(const Table &a, const Table &b) { return !(a == b); }

protected:
    static iterator just(const Put &p) { if constexpr (Many) return p; else return p.first; }
    template<class T> Put insert_one(T &&v, uint64_t)
    {
        if constexpr (Many) return emplace(std::forward<T>(v));
        else {
            const uint64_t h = hash64<K, H>(m_hash, Get{}(v));
            if (Link *there = look_with(Get{}(v), h)) return {iterator(there), false};
            N *n    = new N(std::forward<T>(v));
            n->hash = h;
            put(n, 1);
            return {iterator(n), true};
        }
    }
    Link *look(const K &k) const { return m_count ? look_with(k, hash64<K, H>(m_hash, k)) : nullptr; }
    Link *look_with(const K &k, uint64_t h) const
    {
        Link *p = before(m_buckets[h % m_bucket_count], h % m_bucket_count, k, h);
        return p ? p->next : nullptr;
    }
    void put(N *n, uint64_t more)
    {
        if (const uint64_t to = m_growth.grown(m_bucket_count, m_count, more)) spread(to);
        const uint64_t b = n->hash % m_bucket_count;
        if constexpr (Many)
            if (Link *prev = before(m_buckets[b], b, Get{}(n->value), n->hash)) {
                n->next    = prev->next;
                prev->next = n;
                ++m_count;
                return;
            }
        if (m_buckets[b]) {
            n->next            = m_buckets[b]->next;
            m_buckets[b]->next = n;
        } else {
            n->next      = m_first.next;
            m_first.next = n;
            if (n->next) m_buckets[place(n->next)] = n;
            m_buckets[b] = &m_first;
        }
        ++m_count;
    }
    template<class... T> N *put_new(uint64_t h, T &&...a)
    {
        N *n    = new N(std::forward<T>(a)...);
        n->hash = h;
        put(n, 1);
        return n;
    }

private:
    Link     m_first;
    Link    *m_single = nullptr;
    Link   **m_buckets = &m_single;
    uint64_t m_bucket_count = 1;
    uint64_t m_count = 0;
    Growth   m_growth;
    H        m_hash;
    E        m_same;

    uint64_t place(const Link *l) const { return static_cast<const N *>(l)->hash % m_bucket_count; }
    Link *before(Link *prev, uint64_t b, const K &k, uint64_t h) const
    {
        if (!prev) return nullptr;
        for (Link *p = prev->next;; p = p->next) {
            const N *n = static_cast<const N *>(p);
            if (n->hash == h && m_same(k, Get{}(n->value))) return prev;
            if (!p->next || place(p->next) != b) return nullptr;
            prev = p;
        }
    }
    Link *after(Link *a, const K &k) const
    {
        const uint64_t h = static_cast<N *>(a)->hash;
        for (a = a->next; a && static_cast<N *>(a)->hash == h && m_same(k, Get{}(static_cast<N *>(a)->value));) a = a->next;
        return a;
    }
    void emptied(uint64_t b, Link *next, uint64_t next_place)
    {
        if (next && next_place == b) return;
        if (next) m_buckets[next_place] = m_buckets[b];
        if (&m_first == m_buckets[b]) m_first.next = next;
        m_buckets[b] = nullptr;
    }
    Link **rows(uint64_t n)
    {
        if (n == 1) { m_single = nullptr; return &m_single; }
        return new Link *[n]();
    }
    void drop_buckets() { if (m_buckets != &m_single) delete[] m_buckets; }
    void drop_all()
    {
        for (Link *p = m_first.next; p;) { Link *next = p->next; delete static_cast<N *>(p); p = next; }
    }
    void first_size(uint64_t n)
    {
        const uint64_t to = m_growth.prime(n);
        if (to > m_bucket_count) { m_buckets = rows(to); m_bucket_count = to; }
    }
    void copy(const Table &o)
    {
        m_buckets      = rows(o.m_bucket_count);
        m_bucket_count = o.m_bucket_count;
        Link *last     = &m_first;
        for (Link *p = o.m_first.next; p; p = p->next) {
            N *n    = new N(static_cast<const N *>(p)->value);
            n->hash = static_cast<const N *>(p)->hash;
            last->next = n;
            if (Link *&row = m_buckets[place(n)]; !row) row = last;
            last = n;
            ++m_count;
        }
    }
    void spread(uint64_t to)
    {
        Link   **now    = to == 1 ? rows(1) : new Link *[to]();
        Link    *p      = m_first.next, *was = nullptr;
        uint64_t head   = 0, was_at = 0;
        bool     check  = false;
        const auto at = [&](const Link *l) { return static_cast<const N *>(l)->hash % to; };
        const auto mend = [&] {
            if (was->next)
                if (const uint64_t other = at(was->next); other != was_at) now[other] = was;
        };
        m_first.next = nullptr;
        while (p) {
            Link *next = p->next;
            const uint64_t b = at(p);
            if (Many && was && was_at == b) {
                p->next   = was->next;
                was->next = p;
                check     = true;
            } else {
                if (check) { mend(); check = false; }
                if (!now[b]) {
                    p->next      = m_first.next;
                    m_first.next = p;
                    now[b]       = &m_first;
                    if (p->next) now[head] = p;
                    head = b;
                } else {
                    p->next      = now[b]->next;
                    now[b]->next = p;
                }
            }
            was    = p;
            was_at = b;
            p      = next;
        }
        if (check) mend();
        if (to != 1) drop_buckets();
        m_buckets      = now;
        m_bucket_count = to;
    }
};

struct Itself { template<class V> const V &operator()(const V &v) const { return v; } };
struct First { template<class V> const auto &operator()(const V &v) const { return v.first; } };

} // namespace gnu

_LIBCPP_BEGIN_NAMESPACE_STD

template<class K, class T, class H = hash<K>, class E = equal_to<K>, class A = allocator<pair<const K, T>>>
class unordered_map : public ::gnu::Table<K, pair<const K, T>, ::gnu::First, H, E, A, false>
{
    using Base = ::gnu::Table<K, pair<const K, T>, ::gnu::First, H, E, A, false>;

public:
    using mapped_type = T;
    using typename Base::iterator;
    using typename Base::const_iterator;
    using Base::Base;
    unordered_map() = default;
    T &operator[](const K &k) { return try_emplace(k).first->second; }
    T &operator[](K &&k) { return try_emplace(std::move(k)).first->second; }
    T &at(const K &k)
    {
        const auto i = this->find(k);
        if (i == this->end()) throw out_of_range("unordered_map::at");
        return i->second;
    }
    const T &at(const K &k) const { return const_cast<unordered_map *>(this)->at(k); }
    template<class Q, class... X> pair<iterator, bool> try_emplace(Q &&k, X &&...x)
    {
        const uint64_t h = ::gnu::hash64<K, H>(this->hash_function(), k);
        if (auto *there = this->look_with(k, h)) return {iterator(there), false};
        return {iterator(this->put_new(h, piecewise_construct, forward_as_tuple(std::forward<Q>(k)), forward_as_tuple(std::forward<X>(x)...))), true};
    }
    template<class Q, class X> pair<iterator, bool> insert_or_assign(Q &&k, X &&x)
    {
        auto r = try_emplace(std::forward<Q>(k), std::forward<X>(x));
        if (!r.second) r.first->second = std::forward<X>(x);
        return r;
    }
};
template<class K, class T, class H = hash<K>, class E = equal_to<K>, class A = allocator<pair<const K, T>>>
class unordered_multimap : public ::gnu::Table<K, pair<const K, T>, ::gnu::First, H, E, A, true>
{
public:
    using mapped_type = T;
    using ::gnu::Table<K, pair<const K, T>, ::gnu::First, H, E, A, true>::Table;
    unordered_multimap() = default;
};
template<class K, class H = hash<K>, class E = equal_to<K>, class A = allocator<K>>
class unordered_set : public ::gnu::Table<K, K, ::gnu::Itself, H, E, A, false>
{
public:
    using ::gnu::Table<K, K, ::gnu::Itself, H, E, A, false>::Table;
    unordered_set() = default;
};
template<class K, class H = hash<K>, class E = equal_to<K>, class A = allocator<K>>
class unordered_multiset : public ::gnu::Table<K, K, ::gnu::Itself, H, E, A, true>
{
public:
    using ::gnu::Table<K, K, ::gnu::Itself, H, E, A, true>::Table;
    unordered_multiset() = default;
};

_LIBCPP_END_NAMESPACE_STD
