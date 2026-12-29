#!/bin/bash
# Fetches PrusaSlicer and the libraries its engine needs into target/prusa, and applies ../prusa/patches.
# The versions of the libraries are the ones that PrusaSlicer pins in its own deps, except for expat, which is newer.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
TO=${1:-$HERE/../target/prusa}
VERSION=version_2.9.8 COMMIT=9d6d124
mkdir -p "$TO/dl" "$TO/dep"; cd "$TO"
if [ ! -d src ]; then
    git clone --quiet --depth 1 -b $VERSION https://github.com/prusa3d/PrusaSlicer src
    [[ $(git -C src rev-parse HEAD) == $COMMIT* ]] || { echo "PrusaSlicer's $VERSION is not the commit this was made for."; exit 1; }
    for p in "$HERE"/patches/*.patch; do [ -e "$p" ] && git -C src apply "$p"; done
fi
one() { # name, checksum, addresses
    local name=$1 sum=$2; shift 2
    [ -d dep/$name ] && return
    local file=dl/$name.${1##*.}
    for url in "$@"; do
        [ -f $file ] || curl -sSfL -o $file "$url" || rm -f $file
        [ -f $file ] && break
    done
    echo "$sum  $file" | sha256sum -c --quiet
    rm -rf tmp; mkdir tmp; unzip -q $file -d tmp || [ $? = 1 ]; mv tmp/* dep/$name; rm -rf tmp
}
one boost 9effa3d7f9d92b8e33e2b41d82f4358f97ff7c588d5918720339f2b254d914c6 https://github.com/boostorg/boost/releases/download/boost-1.83.0/boost-1.83.0.zip
one cgal 29acaeee5a76a95029fac23131bb1c3a4a75df9a0e7e43b465a1f32d0628f45d https://github.com/CGAL/cgal/archive/refs/tags/v5.6.2.zip
one eigen 4815118c085ff1d5a21f62218a3b2ac62555e9b8d7bacd5093892398e7a92c4b https://gitlab.com/libeigen/eigen/-/archive/3.3.7/eigen-3.3.7.zip
one qhull 7bd9b5ffae01e69c2ead52f9a9b688af6c65f9a1da05da0a170fa20d81404c06 https://github.com/qhull/qhull/archive/refs/tags/v8.1-alpha3.zip
one cereal 71642cb54658e98c8f07a0f0d08bf9766f1c3771496936f6014169d3726d9657 https://github.com/USCiLab/cereal/archive/refs/tags/v1.3.0.zip
one bgcode 68f82acf1855227d0db8b2af847638dfba0973dab6f568ce879bbb418b732266 https://github.com/prusa3d/libbgcode/archive/167c8e19a26e74de42bbb3622480ee04a9420394.zip
one heatshrink 2e2db2366bdf36cb450f0b3229467cbc6ea81a8c690723e4227b0b46f92584fe https://github.com/atomicobject/heatshrink/archive/refs/tags/v0.4.1.zip
one zlib 72af66d44fcc14c22013b46b814d5d2514673dda3d115e64b690c1ad636e7b17 https://github.com/madler/zlib/releases/download/v1.3.1/zlib131.zip
one json 34660b5e9a407195d55e8da705ed26cc6d175ce5a6b1fb957e701fb4d5b04022 https://github.com/nlohmann/json/archive/refs/tags/v3.12.0.zip
one expat 7819229589933a60c0f0dac60c784097c42a90b7e2915f7a63fc93390b84919c https://github.com/libexpat/libexpat/archive/refs/tags/R_2_7_1.zip
one nanosvg e859938fbaee4b351bd8a8b3d3c7a75b40c36885ce00b73faa1ce0b98aa0ad34 https://github.com/fltk/nanosvg/archive/abcd277ea45e9098bed752cf9c6875b533c0892f.zip
if [ ! -d dep/glibc ]; then
    # Only its maths, see libm/glibc.cpp: 18 MB for a megabyte, but nothing else has the same last digits.
    F=dl/glibc.tar.xz
    [ -f $F ] || curl -sSfL -o $F http://archive.ubuntu.com/ubuntu/pool/main/g/glibc/glibc_2.39.orig.tar.xz
    echo "f77bd47cf8170c57365ae7bf86696c118adb3b120d3259c64c502d3dc1e2d926  $F" | sha256sum -c --quiet
    rm -rf tmp; mkdir tmp; tar xf $F -C tmp --strip-components=1 --wildcards '*/sysdeps/ieee754/dbl-64' '*/sysdeps/ieee754/flt-32' '*/COPYING.LIB'; mv tmp dep/glibc
fi
mkdir -p dep/heatshrink/inc && ln -sfn .. dep/heatshrink/inc/heatshrink
mkdir -p dep/nanosvg/inc && ln -sfn ../src dep/nanosvg/inc/nanosvg
if [ ! -d dep/boost/inc ]; then
    mkdir dep/boost/inc
    for d in dep/boost/libs/*/include dep/boost/libs/*/*/include; do [ -d $d/boost ] && cp -r $d/boost dep/boost/inc/; done
    for p in "$HERE"/patches/boost/*.patch; do patch -s -p1 --binary -d dep/boost/inc < "$p"; done
fi
if [ ! -d dep/cgal/inc ]; then
    mkdir dep/cgal/inc
    for d in dep/cgal/*/include; do cp -r $d/. dep/cgal/inc/; done
    # Assembly that names a register of x86
    sed -i 's/^# ifdef CGAL_HAS_SSE2$/# if defined CGAL_HAS_SSE2 \&\& !defined __wasm__/' dep/cgal/inc/CGAL/FPU.h
fi
echo "PrusaSlicer and its libraries are in $TO"
