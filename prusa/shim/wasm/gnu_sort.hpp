// The original is built with GCC, and its standard library decides in which order things end up that a comparison finds
// equal (or cannot rank, as some of PrusaSlicer's own comparisons do). WebAssembly has LLVM's library, which puts them in
// other orders, and then lines are printed in others too. So these take the same steps as GCC's: introsort down to 16, then
// insertion sort; merge sort from runs of 7; and its kind of heap. Written after libstdc++ 13 (GPL 3 with the GCC Runtime
// Library Exception), whose comments are the place to read about them.
#pragma once
#include <__config>
#include <__iterator/iterator_traits.h>
#include <__algorithm/iter_swap.h>
#include <__algorithm/move.h>
#include <__algorithm/move_backward.h>
#include <__functional/operations.h>
#include <__memory/uninitialized_algorithms.h>
#include <__utility/move.h>
#include <cstddef>
#include <new>

namespace gnu {

template<class I> using value = typename std::iterator_traits<I>::value_type;
template<class I> using step  = typename std::iterator_traits<I>::difference_type;

// ---- Heaps
template<class I, class D, class T, class C> void push_up(I first, D hole, D top, T what, C &less)
{
    D parent = (hole - 1) / 2;
    while (hole > top && less(*(first + parent), what)) {
        *(first + hole) = std::move(*(first + parent));
        hole   = parent;
        parent = (hole - 1) / 2;
    }
    *(first + hole) = std::move(what);
}
template<class I, class D, class T, class C> void adjust(I first, D hole, D size, T what, C &less)
{
    const D top = hole;
    D       child = hole;
    while (child < (size - 1) / 2) {
        child = 2 * (child + 1);
        if (less(*(first + child), *(first + (child - 1)))) --child;
        *(first + hole) = std::move(*(first + child));
        hole = child;
    }
    if ((size & 1) == 0 && child == (size - 2) / 2) {
        child = 2 * (child + 1);
        *(first + hole) = std::move(*(first + (child - 1)));
        hole = child - 1;
    }
    push_up(first, hole, top, std::move(what), less);
}
template<class I, class C> void pop_to(I first, I last, I to, C &less)
{
    value<I> what = std::move(*to);
    *to = std::move(*first);
    adjust(first, step<I>(0), step<I>(last - first), std::move(what), less);
}
template<class I, class C> void make_heap(I first, I last, C &less)
{
    if (last - first < 2) return;
    const step<I> size = last - first;
    for (step<I> parent = (size - 2) / 2;; --parent) {
        value<I> what = std::move(*(first + parent));
        adjust(first, parent, size, std::move(what), less);
        if (parent == 0) return;
    }
}
template<class I, class C> void sort_heap(I first, I last, C &less)
{
    while (last - first > 1) { --last; pop_to(first, last, last, less); }
}
template<class I, class C> void select(I first, I middle, I last, C &less)
{
    gnu::make_heap(first, middle, less);
    for (I i = middle; i < last; ++i)
        if (less(*i, *first)) pop_to(first, middle, i, less);
}

// ---- Sorting
template<class I, class C> void insert(I last, C &less)
{
    value<I> what = std::move(*last);
    I        next = last;
    --next;
    while (less(what, *next)) { *last = std::move(*next); last = next; --next; }
    *last = std::move(what);
}
template<class I, class C> void insertion(I first, I last, C &less)
{
    if (first == last) return;
    for (I i = first + 1; i != last; ++i)
        if (less(*i, *first)) {
            value<I> what = std::move(*i);
            std::move_backward(first, i, i + 1);
            *first = std::move(what);
        } else
            insert(i, less);
}
template<class I, class C> I partition(I first, I last, C &less)
{
    const I a = first + 1, b = first + (last - first) / 2, c = last - 1;
    if (less(*a, *b)) {
        if (less(*b, *c)) std::iter_swap(first, b);
        else if (less(*a, *c)) std::iter_swap(first, c);
        else std::iter_swap(first, a);
    } else if (less(*a, *c)) std::iter_swap(first, a);
    else if (less(*b, *c)) std::iter_swap(first, c);
    else std::iter_swap(first, b);
    const I pivot = first;
    for (++first;; ++first) {
        while (less(*first, *pivot)) ++first;
        --last;
        while (less(*pivot, *last)) --last;
        if (!(first < last)) return first;
        std::iter_swap(first, last);
    }
}
template<class D> D twice_log(D n)
{
    D l = 0;
    while (n > 1) { n >>= 1; ++l; }
    return l * 2;
}
template<class I, class C> void intro(I first, I last, step<I> depth, C &less)
{
    while (last - first > 16) {
        if (depth == 0) {
            gnu::select(first, last, last, less);
            gnu::sort_heap(first, last, less);
            return;
        }
        --depth;
        const I cut = gnu::partition(first, last, less);
        intro(cut, last, depth, less);
        last = cut;
    }
}
template<class I, class C> void sort(I first, I last, C &less)
{
    if (first == last) return;
    intro(first, last, twice_log(last - first), less);
    if (last - first > 16) {
        insertion(first, first + 16, less);
        for (I i = first + 16; i != last; ++i) insert(i, less);
    } else
        insertion(first, last, less);
}
template<class I, class C> void nth(I first, I at, I last, C &less)
{
    if (first == last || at == last) return;
    step<I> depth = twice_log(last - first);
    while (last - first > 3) {
        if (depth == 0) {
            gnu::select(first, at + 1, last, less);
            std::iter_swap(first, at);
            return;
        }
        --depth;
        const I cut = gnu::partition(first, last, less);
        if (cut <= at) first = cut; else last = cut;
    }
    insertion(first, last, less);
}

// ---- Stable sorting, with room for half of it
template<class A, class B, class O, class C> O merge(A a, A a_end, B b, B b_end, O to, C &less)
{
    while (a != a_end && b != b_end) {
        if (less(*b, *a)) { *to = std::move(*b); ++b; } else { *to = std::move(*a); ++a; }
        ++to;
    }
    return std::move(b, b_end, std::move(a, a_end, to));
}
template<class A, class B, class D, class C> void merge_all(A first, A last, B to, D size, C &less)
{
    while (last - first >= 2 * size) {
        to = gnu::merge(first, first + size, first + size, first + 2 * size, to, less);
        first += 2 * size;
    }
    size = D(last - first) < size ? D(last - first) : size;
    gnu::merge(first, first + size, first + size, last, to, less);
}
template<class I, class P, class C> void merge_sort(I first, I last, P room, C &less)
{
    const step<I> size = last - first;
    step<I>       run  = 7;
    I             i    = first;
    for (; last - i >= run; i += run) insertion(i, i + run, less);
    insertion(i, last, less);
    while (run < size) {
        merge_all(first, last, room, run, less);
        run *= 2;
        merge_all(room, room + size, first, run, less);
        run *= 2;
    }
}
template<class I, class C> void stable(I first, I last, C &less)
{
    using T = value<I>;
    if (first == last) return;
    const step<I> size = last - first, half = (size + 1) / 2;
    struct Room {
        T *at; step<I> made = 0;
        ~Room() { for (step<I> k = 0; k < made; ++k) at[k].~T(); ::operator delete(at); }
    } room{static_cast<T *>(::operator new(half * sizeof(T)))};
    // Things to assign to, made as GCC makes them: the first is handed along.
    ::new (static_cast<void *>(room.at)) T(std::move(*first));
    for (room.made = 1; room.made < half; ++room.made) ::new (static_cast<void *>(room.at + room.made)) T(std::move(room.at[room.made - 1]));
    *first = std::move(room.at[half - 1]);
    const I middle = first + half;
    merge_sort(first, middle, room.at, less);
    merge_sort(middle, last, room.at, less);
    T *const b = room.at;
    if (half <= last - middle) {
        T *a = b, *a_end = std::move(first, middle, b);
        I  r = middle, to = first;
        while (a != a_end && r != last) {
            if (less(*r, *a)) { *to = std::move(*r); ++r; } else { *to = std::move(*a); ++a; }
            ++to;
        }
        if (a != a_end) std::move(a, a_end, to);
    } else {
        T *r_end = std::move(middle, last, b);
        I  to = last, a = middle;
        if (r_end == b) return;
        T *r = r_end;
        --a; --r;
        for (;;) {
            if (less(*r, *a)) {
                *--to = std::move(*a);
                if (first == a) { std::move_backward(b, ++r, to); return; }
                --a;
            } else {
                *--to = std::move(*r);
                if (b == r) return;
                --r;
            }
        }
    }
}

} // namespace gnu

namespace std {
template<class I, class C> void sort(I a, I b, C less) { ::gnu::sort(a, b, less); }
template<class I> void sort(I a, I b) { std::less<> l; ::gnu::sort(a, b, l); }
template<class I, class C> void stable_sort(I a, I b, C less) { ::gnu::stable(a, b, less); }
template<class I> void stable_sort(I a, I b) { std::less<> l; ::gnu::stable(a, b, l); }
template<class I, class C> void partial_sort(I a, I m, I b, C less) { ::gnu::select(a, m, b, less); ::gnu::sort_heap(a, m, less); }
template<class I> void partial_sort(I a, I m, I b) { std::less<> l; std::partial_sort(a, m, b, l); }
template<class I, class C> void nth_element(I a, I n, I b, C less) { ::gnu::nth(a, n, b, less); }
template<class I> void nth_element(I a, I n, I b) { std::less<> l; ::gnu::nth(a, n, b, l); }
template<class I, class C> void make_heap(I a, I b, C less) { ::gnu::make_heap(a, b, less); }
template<class I> void make_heap(I a, I b) { std::less<> l; ::gnu::make_heap(a, b, l); }
template<class I, class C> void sort_heap(I a, I b, C less) { ::gnu::sort_heap(a, b, less); }
template<class I> void sort_heap(I a, I b) { std::less<> l; ::gnu::sort_heap(a, b, l); }
template<class I, class C> void push_heap(I a, I b, C less)
{
    ::gnu::value<I> what = std::move(*(b - 1));
    ::gnu::push_up(a, ::gnu::step<I>((b - a) - 1), ::gnu::step<I>(0), std::move(what), less);
}
template<class I> void push_heap(I a, I b) { std::less<> l; std::push_heap(a, b, l); }
template<class I, class C> void pop_heap(I a, I b, C less) { if (b - a > 1) { --b; ::gnu::pop_to(a, b, b, less); } }
template<class I> void pop_heap(I a, I b) { std::less<> l; std::pop_heap(a, b, l); }
} // namespace std
