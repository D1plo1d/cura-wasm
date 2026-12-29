#!/bin/bash
# Builds PrusaSlicer's engine for the web app into web/dist: prusa/build.sh [tests]
# With "tests" also target/prusa/native/prusa-cli's counterpart in WebAssembly, for prusa/test: target/prusa/prusa/prusa-cli.js
# Needs: prusa/get.sh run before, Emscripten 4.0.9, Binaryen 134 (EM_BINARYEN_ROOT; the one that comes with Emscripten crashes
# on this), CMake, Ninja, a C++ compiler for the computer itself, and Rust with rust-src and the wasm32-unknown-unknown target.
set -e
cd "$(dirname "$0")/.."
OUT=web/dist
# With functions as large as here the optimiser needs a deep stack.
ulimit -s 1000000 2> /dev/null || ulimit -s "$(ulimit -H -s)"
KEPT=$(command -v ccache > /dev/null && echo "-DCMAKE_C_COMPILER_LAUNCHER=ccache -DCMAKE_CXX_COMPILER_LAUNCHER=ccache" || true)
mkdir -p $OUT
# The computer's own program puts the printers together.
cmake -S prusa -B target/prusa/native -G Ninja $KEPT > /dev/null
ninja -C target/prusa/native prusa-cli
target/prusa/native/prusa-cli pack target/prusa/src/resources/profiles $OUT/prusa
for n in prusa prusa_single; do
    [ $n = prusa ] && T=ON || T=OFF
    emcmake cmake -S prusa -B target/prusa/$n -G Ninja -DTHREADS=$T > /dev/null
    ninja -C target/prusa/$n $n
    cp target/prusa/$n/$n.wasm $OUT/${n}_bg.wasm
    cp target/prusa/$n/$n.js $OUT/$n.js
    if [ $n$1 = prusatests ]; then ninja -C target/prusa/$n prusa-cli; fi
done
CARGO_TARGET_DIR=target/pack RUSTFLAGS="-C target-feature=+simd128,+bulk-memory,+nontrapping-fptoint,+sign-ext,+mutable-globals" \
    cargo build --release --locked -p pack-web --target wasm32-unknown-unknown --config 'profile.release.panic="abort"' --config 'profile.release.debug=0'
cp target/pack/wasm32-unknown-unknown/release/pack_web.wasm $OUT/
prusa/glue.sh
