// Random whole numbers as GCC's library makes them out of the same bits. See gnu_sort.hpp.
#pragma once
#define uniform_int_distribution llvm_uniform_int_distribution
#include_next <__random/uniform_int_distribution.h>
#undef uniform_int_distribution
#include <cstdint>
#include <type_traits>

_LIBCPP_BEGIN_NAMESPACE_STD
template<class T = int> class uniform_int_distribution : public llvm_uniform_int_distribution<T>
{
    using Base = llvm_uniform_int_distribution<T>;

public:
    using Base::Base;
    using typename Base::param_type;
    uniform_int_distribution() = default;
    template<class G> T operator()(G &bits) { return (*this)(bits, this->param()); }
    template<class G> T operator()(G &bits, const param_type &p)
    {
        const uint64_t most = uint64_t(G::max()) - uint64_t(G::min()), range = uint64_t(p.b()) - uint64_t(p.a());
        if (range >= most) return Base::operator()(bits, p);
        if (most == UINT64_MAX) return T(below<unsigned __int128, uint64_t>(bits, range + 1) + uint64_t(p.a()));
        if (most == UINT32_MAX) return T(below<uint64_t, uint32_t>(bits, uint32_t(range + 1)) + uint64_t(p.a()));
        return Base::operator()(bits, p);
    }

private:
    template<class Wide, class Half, class G> static Half below(G &bits, Half range)
    {
        Wide product = Wide(bits()) * Wide(range);
        Half low     = Half(product);
        if (low < range)
            for (const Half least = Half(-range) % range; low < least; low = Half(product)) product = Wide(bits()) * Wide(range);
        return Half(product >> (sizeof(Half) * 8));
    }
};
_LIBCPP_END_NAMESPACE_STD
