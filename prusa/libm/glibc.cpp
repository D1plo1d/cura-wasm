// The original's G-code comes from the C library of Linux, on a processor with fused multiply and add (any PC of the last ten
// years): its sines, powers and so on, to the last bit. Those of WebAssembly's library differ in that bit now and then, and
// then a line goes elsewhere. So these are glibc 2.39's own functions, from its source as get.sh fetched it, compiled so that
// each sum of a product is done in one step wherever GCC does it so. `make -C prusa/libm check` holds them against a PC's.
#include <cerrno>
#include <cfloat>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <limits>

namespace gl {
using namespace std;

#if defined __FMA__
static inline double fused(double a, double b, double c) { return __builtin_fma(a, b, c); }
#else
// In one step with numbers that have only a product and a sum each: Boldo and Melquiond, "Emulation of FMA and correctly
// rounded sums: proved algorithms using rounding to odd"
static inline double fused(double a, double b, double c)
{
    const double p = a * b, big = std::fabs(p);
    if (!(big < 0x1p900 && big > 0x1p-900 && std::fabs(c) < 0x1p900 && std::fabs(a) < 0x1p900 && std::fabs(b) < 0x1p900)) return p == 0 && c != 0 && (a == 0 || b == 0) ? p + c : __builtin_fma(a, b, c);
    const double ga = a * 134217729., gb = b * 134217729., ah = ga - (ga - a), al = a - ah, bh = gb - (gb - b), bl = b - bh;
    const double e  = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
    const auto   sum = [](double x, double y, double &rest) { const double s = x + y, t = s - x; rest = (x - (s - t)) + (y - t); return s; };
    double       ul, tl, r;
    const double uh = sum(c, e, ul), th = sum(p, uh, tl), v = sum(tl, ul, r);
    if (r == 0) return th + v;
    uint64_t bits;
    std::memcpy(&bits, &v, 8);
    if (!(bits & 1)) bits += (r > 0) == (v > 0) ? 1 : -1;
    double odd;
    std::memcpy(&odd, &bits, 8);
    return th + odd;
}
#endif

// A number that knows whether it is a product, for the sum that it may go into
struct Num {
    double v, a, b;
    bool   product;
    Num() = default;
    constexpr Num(double x) : v(x), a(0), b(0), product(false) {}
    constexpr Num(long double x) : Num(double(x)) {}
    constexpr Num(int x) : Num(double(x)) {}
    constexpr Num(long x) : Num(double(x)) {}
    constexpr Num(long long x) : Num(double(x)) {}
    constexpr Num(double x, double y) : v(x * y), a(x), b(y), product(true) {}
    constexpr operator double() const { return v; }
    // For products that something other than a sum uses as well: GCC does not split those up.
    constexpr Num plain() const { return Num(v); }
};
#define BOTH(op, make) \
    static inline Num operator op(Num x, Num y) { make } \
    static inline Num operator op(Num x, double y) { return x op Num(y); } \
    static inline Num operator op(double x, Num y) { return Num(x) op y; } \
    static inline Num operator op(Num x, int y) { return x op Num(y); } \
    static inline Num operator op(int x, Num y) { return Num(x) op y; } \
    static inline Num operator op(Num x, float y) { return x op Num(double(y)); } \
    static inline Num operator op(float x, Num y) { return Num(double(x)) op y; } \
    static inline Num operator op(Num x, long y) { return x op Num(y); } \
    static inline Num operator op(long x, Num y) { return Num(x) op y; }
BOTH(*, return Num(x.v, y.v);)
BOTH(/, return Num(x.v / y.v);)
BOTH(+, return x.product ? Num(fused(x.a, x.b, y.v)) : y.product ? Num(fused(y.a, y.b, x.v)) : Num(x.v + y.v);)
BOTH(-, return x.product ? Num(fused(x.a, x.b, -y.v)) : y.product ? Num(fused(-y.a, y.b, x.v)) : Num(x.v - y.v);)
#undef BOTH
static inline Num operator-(Num x) { return x.product ? Num(-x.a, x.b) : Num(-x.v); }
static inline Num &operator+=(Num &x, Num y) { return x = x + y; }
static inline Num &operator-=(Num &x, Num y) { return x = x - y; }
static inline Num &operator*=(Num &x, Num y) { return x = x * y; }
template<class A, class B, class C> static inline Num fused(A x, B y, C z) { return Num(fused(double(x), double(y), double(z))); }

using Real = double;

// What comes of numbers that have no answer
template<class T> static inline T endless(uint32_t sign) { return sign ? -std::numeric_limits<T>::infinity() : std::numeric_limits<T>::infinity(); }
static inline double __math_oflow(uint32_t sign) { return endless<double>(sign); }
static inline double __math_uflow(uint32_t sign) { return sign ? -0. : 0.; }
static inline double __math_may_uflow(uint32_t sign) { return __math_uflow(sign); }
static inline double __math_divzero(uint32_t sign) { return endless<double>(sign); }
static inline double __math_invalid(double) { return std::numeric_limits<double>::quiet_NaN(); }
static inline double __math_check_oflow(double x) { return x; }
static inline double __math_check_uflow(double x) { return x; }
static inline float  __math_oflowf(uint32_t sign) { return endless<float>(sign); }
static inline float  __math_uflowf(uint32_t sign) { return sign ? -0.f : 0.f; }
static inline float  __math_may_uflowf(uint32_t sign) { return sign ? -0x1.4p-75f * 0x1.4p-75f : 0x1.4p-75f * 0x1.4p-75f; }
static inline float  __math_divzerof(uint32_t sign) { return endless<float>(sign); }
static inline float  __math_invalidf(float) { return std::numeric_limits<float>::quiet_NaN(); }

} // namespace gl

// What glibc's files expect to find
#define SECTION
#define LITTLE_ENDI
#define CN 134217729.0
#define HIGH_ORDER_BIT_IS_SET_FOR_SNAN 0
#define USE_FMAX_BUILTIN 0
#define USE_FMIN_BUILTIN 0
#undef __FP_FAST_FMA
#define __FP_FAST_FMA 1
#define attribute_hidden
#define libc_hidden_proto(x)
#define libm_alias_double(a, b)
#define libm_alias_float(a, b)
#define libm_alias_finite(a, b)
#define strong_alias(a, b)
#define weak_alias(a, b)
#define hidden_def(x)
#define versioned_symbol(...)
#define libm_alias_double_no_compat(a, b)
#define __set_errno(x) ((void)0)
#define SET_RESTORE_ROUND_53BIT(x) ((void)0)
#define SET_RESTORE_ROUND(x) ((void)0)
#define math_check_force_underflow(x) ((void)0)
#define math_check_force_underflow_nonneg(x) ((void)0)
#define math_narrow_eval(x) (x)
#define math_opt_barrier(x) (x)
#define math_force_eval(x) ((void)(x))
#define __always_inline inline
#define __glibc_unlikely(x) __builtin_expect(!!(x), 0)
#define __glibc_likely(x) __builtin_expect(!!(x), 1)
#undef issignaling
#define issignaling(x) 0
#define LIBM_SVID_COMPAT 0
#define __frexp frexp
#define __ldexp ldexp
#define LOW_HALF 0
#define HIGH_HALF 1
#define EXTRACT_WORDS64(i, d) do { double x_ = (d); std::memcpy(&(i), &x_, 8); } while (0)
#define INSERT_WORDS64(d, i) do { int64_t i_ = (i); double x_; std::memcpy(&x_, &i_, 8); (d) = x_; } while (0)
#define EXTRACT_WORDS(h, l, d) do { double x_ = (d); int64_t i_; std::memcpy(&i_, &x_, 8); (h) = int32_t(i_ >> 32); (l) = uint32_t(i_); } while (0)
#define GET_FLOAT_WORD(i, d) do { float x_ = (d); std::memcpy(&(i), &x_, 4); } while (0)
#define SET_FLOAT_WORD(d, i) do { uint32_t i_ = uint32_t(i); std::memcpy(&(d), &i_, 4); } while (0)

#include "parts.inc"

extern "C" {
#define ONE(name, part, theirs) double name(double x) { return gl::part::theirs(x); }
#define ONEF(name, part, theirs) float name(float x) { return gl::part::theirs(x); }
#define TWO(name, part, theirs) double name(double x, double y) { return gl::part::theirs(x, y); }
#define TWOF(name, part, theirs) float name(float x, float y) { return gl::part::theirs(x, y); }
#ifndef OWN
#define OWN(name) name
#endif
ONE(OWN(sin), f_sincos, __sin)
ONE(OWN(cos), f_sincos, __cos)
ONE(OWN(tan), f_tan, __tan)
ONE(OWN(atan), f_atan, __atan)
TWO(OWN(atan2), f_atan2, __ieee754_atan2)
ONE(OWN(asin), f_asin, __ieee754_asin)
ONE(OWN(acos), f_asin, __ieee754_acos)
ONE(OWN(exp), f_exp, __exp)
ONE(OWN(exp2), f_exp2, __exp2)
ONE(OWN(log), f_log, __log)
ONE(OWN(log2), f_log2, __log2)
TWO(OWN(pow), f_pow, __pow)
TWO(OWN(hypot), f_hypot, __hypot)
ONE(OWN(cbrt), f_cbrt, __cbrt)
ONEF(OWN(sinf), f_sincosf, __sinf)
ONEF(OWN(cosf), f_sincosf, __cosf)
ONEF(OWN(tanf), f_tanf, __tanf)
ONEF(OWN(acosf), f_acosf, __ieee754_acosf)
ONEF(OWN(asinf), f_asinf, __ieee754_asinf)
TWOF(OWN(atan2f), f_atan2f, __ieee754_atan2f)
TWOF(OWN(powf), f_powf, __powf)
TWOF(OWN(hypotf), f_hypotf, __hypotf)
}
