// Holds the functions of glibc.cpp against the C library of this PC, on some millions of numbers each:
//   check [millions]
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cstdint>
extern "C" {
double own_sin(double), own_cos(double), own_tan(double), own_atan(double), own_asin(double), own_acos(double), own_exp(double), own_exp2(double), own_log(double),
    own_log2(double), own_cbrt(double), own_atan2(double, double), own_pow(double, double), own_hypot(double, double);
float own_sinf(float), own_cosf(float), own_tanf(float), own_acosf(float), own_asinf(float), own_atan2f(float, float), own_powf(float, float), own_hypotf(float, float);
}
static uint64_t s = 88172645463325252ull;
static double   unit() { s ^= s << 13; s ^= s >> 7; s ^= s << 17; return double(s >> 11) * 0x1p-53; }
// Near zero, in the usual range, whole numbers and large ones
static double any(double wide)
{
    const double u = unit() * 2 - 1;
    switch (int(unit() * 8)) {
    case 0: return std::ldexp(u, -int(unit() * 40));
    case 1: return std::round(u * wide);
    case 2: return std::round(u * 1000) / 1000 * wide;
    case 3: return float(u * wide);
    case 4: return std::ldexp(u, int(unit() * 40));
    default: return u * wide;
    }
}
static int bad = 0;
template<class T, class F, class G, class A> void hold(const char *name, long n, const F &own, const G &theirs, const A &numbers)
{
    long wrong = 0;
    T    shown[2] = {};
    for (long i = 0; i < n; ++i) {
        const T x = T(numbers()), y = T(numbers());
        const T a = own(x, y), b = theirs(x, y);
        if (std::memcmp(&a, &b, sizeof(T)) && !(a != a && b != b)) {
            if (!wrong++) { shown[0] = x; shown[1] = y; }
        }
    }
    if (wrong) { std::printf("%s: %ld of %ld differ, as at %a %a: %a, not %a\n", name, wrong, n, double(shown[0]), double(shown[1]), double(own(shown[0], shown[1])), double(theirs(shown[0], shown[1]))); ++bad; }
    else std::printf("%s: same\n", name);
}
#define ONE(name, T, range) hold<T>(#name, n, [](T x, T) { return own_##name(x); }, [](T x, T) { return ::name(x); }, [] { return range; })
#define TWO(name, T, range) hold<T>(#name, n, [](T x, T y) { return own_##name(x, y); }, [](T x, T y) { return ::name(x, y); }, [] { return range; })
int main(int argc, char **argv)
{
    const long n = (argc > 1 ? std::atol(argv[1]) : 10) * 1000000;
    ONE(sin, double, any(7)); ONE(cos, double, any(7)); ONE(tan, double, any(7)); ONE(atan, double, any(5)); ONE(asin, double, any(1)); ONE(acos, double, any(1));
    ONE(exp, double, any(20)); ONE(exp2, double, any(20)); ONE(log, double, std::fabs(any(20))); ONE(log2, double, std::fabs(any(20))); ONE(cbrt, double, any(100));
    TWO(atan2, double, any(200)); TWO(pow, double, std::fabs(any(6))); TWO(hypot, double, any(200));
    ONE(sinf, float, any(7)); ONE(cosf, float, any(7)); ONE(tanf, float, any(7)); ONE(acosf, float, any(1)); ONE(asinf, float, any(1));
    TWO(atan2f, float, any(200)); TWO(powf, float, std::fabs(any(6))); TWO(hypotf, float, any(200));
    return bad != 0;
}
