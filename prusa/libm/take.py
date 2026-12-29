"""Takes the functions that the engine calls out of glibc's source: take.py <glibc> <file to write>"""
import re, sys
root, out = sys.argv[1:]
D, F = 'sysdeps/ieee754/dbl-64/', 'sysdeps/ieee754/flt-32/'
# Name, files that keep plain numbers, files whose numbers know that they are products
PARTS = [
    ('branred', [D + 'mydefs.h', D + 'branred.h', D + 'branred.c'], []),
    ('sincos', [D + 'mydefs.h', D + 'usncs.h', D + 'sincostab.c'], [D + 's_sin.c']),
    ('atan', [D + 'mydefs.h', D + 'uatan.tbl', D + 'atnat.h'], [D + 'dla.h', D + 's_atan.c']),
    ('tan', [D + 'mydefs.h', D + 'utan.tbl', D + 'utan.h'], [D + 'dla.h', D + 's_tan.c']),
    ('atan2', [D + 'mydefs.h', D + 'uatan.tbl', D + 'atnat2.h'], [D + 'dla.h', D + 'e_atan2.c']),
    ('asin', [D + 'mydefs.h', D + 'asincos.tbl', D + 'root.tbl', D + 'powtwo.tbl', D + 'uasncs.h'], [D + 'e_asin.c']),
    ('exp', [D + 'math_config.h', D + 'e_exp_data.c'], [D + 'e_exp.c']),
    ('exp2', [D + 'math_config.h', D + 'e_exp_data.c', D + 'e_exp2.c'], []),
    ('log', [D + 'math_config.h', D + 'e_log_data.c'], [D + 'e_log.c']),
    ('log2', [D + 'math_config.h', D + 'e_log2_data.c'], [D + 'e_log2.c']),
    ('pow', [D + 'math_config.h', D + 'e_exp_data.c', D + 'e_pow_log_data.c'], [D + 'e_pow.c']),
    ('sincosf', [F + 'math_config.h'], [F + 'sincosf_poly.h', F + 's_sincosf.h', F + 's_sincosf_data.c', F + 's_sinf.c', F + 's_cosf.c']),
    ('powf', [F + 'math_config.h', F + 'e_exp2f_data.c', F + 'e_powf_log2_data.c'], [F + 'e_powf.c']),
    # These are the same with and without fused steps.
    ('hypot', [D + 'math_config.h', D + 'e_hypot.c'], []), ('cbrt', [D + 's_cbrt.c'], []), ('hypotf', [F + 'e_hypotf.c'], []),
    ('acosf', [F + 'e_acosf.c'], []), ('asinf', [F + 'e_asinf.c'], []), ('tanf', [F + 'math_config.h', F + 'sincosf_poly.h', F + 's_sincosf.h', F + 's_sincosf_data.c', F + 'k_tanf.c', F + 's_tanf.c'], []),
    ('atan2f', [F + 's_atanf.c', F + 'e_atan2f.c'], []),
]

def text(name):
    try:
        s = open(f'{root}/{name}').read()
    except FileNotFoundError:
        s = open(f'{root}/sysdeps/ieee754/dbl-64/{name.split("/")[-1]}').read()
    s = re.sub(r'^[ \t]*#[ \t]*include.*$', '', s, flags=re.M)
    # A product that goes into a step of its own too is not taken apart for the sums that it is in.
    for whole in set(re.findall(r'__builtin_fma \([^;]*?-(\w+)\)', s)):
        if re.search(rf'\b{whole} = [^;]*\*[^;]*;', s):
            s = re.sub(rf'\b{whole} = ([^;]*\*[^;]*);', rf'{whole} = Num (\1).plain ();', s)
    # Nor is one that is made before a branch and added behind it.
    if name.endswith('e_atan2.c'):
        s = re.sub(r'zz = (u \* v \* \(d3\.d[^;]*);', r'zz = Num (\1).plain ();', s)
    if name.endswith('e_asin.c'):
        s = re.sub(r'\bz = (0\.5\*[^;]*);', r'z = Num (\1).plain ();', s)
        asin, acos = s.split('__ieee754_acos(double x)', 1)
        acos = acos.replace('(y+cc)*p', 'Num ((y+cc)*p).plain ()').replace('p*(y+cc)', 'Num (p*(y+cc)).plain ()')
        s = f'{asin}__ieee754_acos(double x){acos}'
    if name.endswith(('e_exp.c', 'e_pow.c')):
        s = s.replace('y = scale + scale * tmp;\n  if', 'y = scale + (scale * tmp).plain ();\n  if').replace('lo = scale - y + scale * tmp;', 'lo = scale - y + (scale * tmp).plain ();')
    s = s.replace('__builtin_fma ', 'fused ').replace('z = x * y; zz = DLA_FMS', 'z = (x * y).plain(); zz = DLA_FMS')
    s = re.sub(r' \? ([^:;?]+) : (1\.0|DBL_MIN);', r' ? Real (\1) : Real (\2);', s)
    s = re.sub(r'^libm_alias_\w+ .*$', '', s, flags=re.M)
    # These are in glibc.cpp.
    s = re.sub(r'^(attribute_hidden )?(double|float) __math_\w+ \([^;{]*\);', '', s, flags=re.M)
    s = re.sub(r'^[ \t]*(extern |static )?(int|int4)\s+(SECTION\s+)?__branred ?\([^;{]*\)( attribute_hidden)?;', 'using f_branred::__branred;', s, flags=re.M)
    if name.endswith('k_tanf.c'):
        s = re.sub(r'\bpio4(lo)?\b', r'quarter\1', s)
    if name.endswith('s_sin.c'):
        s = re.sub(r'extern const union.*?__sincostab attribute_hidden;', '', s, flags=re.S)
    return f'// ---- {name}\n{s}\n'

with open(out, 'w') as f:
    f.write('// Made by take.py from glibc 2.39 (LGPL 2.1 or later)\n')
    for name, plain, own in PARTS:
        both = ''.join(text(p) for p in plain), ''.join(text(p) for p in own)
        if not own:
            f.write('#undef __FP_FAST_FMA\n')
        f.write(f'namespace gl {{ namespace f_{name} {{\n{both[0]}')
        if own:
            f.write(f'#define double Num\n#define double_t Num\n{both[1]}#undef double\n#undef double_t\n')
        if name == 'branred':
            f.write('static inline int __branred(double x, Num *a, Num *b) { double p, q; const int n = __branred(x, &p, &q); *a = p; *b = q; return n; }\n')
        f.write('}}\n')
        if not own:
            f.write('#define __FP_FAST_FMA 1\n')
        # Each file brings macros of its own.
        for m in sorted(set(re.findall(r'^[ \t]*#[ \t]*define[ \t]+(\w+)', ''.join(both), flags=re.M))):
            f.write(f'#undef {m}\n')
