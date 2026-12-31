#!/bin/bash
# Builds the web app into web/dist: ./build.sh [cura-resources fdm_materials] [prusa-profiles]
# SLICERS="cura" or "prusa" builds only one of them. What it wants of each: prusa/get.sh, and README.md for Cura.
# Needs: Rust with the wasm32-unknown-unknown target's sources (rust-src), wasm-bindgen-cli of the
# version in Cargo.lock, and wasm-opt (npm i -g binaryen) if there is one.
set -e
cd "$(dirname "$0")"
OUT=web/dist
mkdir -p $OUT
export RUSTC_BOOTSTRAP=1
OPT=${WASM_OPT:-$(command -v wasm-opt || true)}
[ -n "$OPT" ] || echo "No wasm-opt: the slicer comes out half as large again."
one() { # name, package, features, linker flags
    echo "== $1"
    CARGO_TARGET_DIR=target/$1 RUSTFLAGS="-C target-feature=$3 $4" \
        cargo build --release --locked --target wasm32-unknown-unknown -p $2 \
        -Zbuild-std=std,panic_abort --config 'profile.release.panic="abort"' --config 'profile.release.debug=0'
    wasm-bindgen --target no-modules --no-typescript --out-dir $OUT --out-name $1 \
        target/$1/wasm32-unknown-unknown/release/${2/-/_}.wasm
    if [ -n "$OPT" ]; then
        "$OPT" -O3 --enable-threads --enable-simd --enable-bulk-memory --enable-mutable-globals \
            --enable-nontrapping-float-to-int --enable-sign-ext --enable-reference-types --enable-multivalue \
            $OUT/$1_bg.wasm -o $OUT/$1_bg.wasm
    fi
}
S=+simd128,+bulk-memory,+nontrapping-fptoint,+sign-ext,+mutable-globals
L="-C link-arg=-zstack-size=4194304"
T="$L -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=4294967296 -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base"
cp -r web/src/* $OUT/
# Workers with the slicer's glue in them (see engine.js)
for s in ${SLICERS:-cura prusa}; do
    one $s $s-web "$S,+atomics" "$T"
    one ${s}_single $s-web "$S" "$L"
    for n in $s ${s}_single; do cat $OUT/$n.js web/src/worker.js > $OUT/$n.worker.js; done
    cat $OUT/$s.js web/src/thread.js > $OUT/$s.thread.js
    rm $OUT/$s.js $OUT/${s}_single.js
done
rm $OUT/worker.js $OUT/thread.js
if [ -n "$2" ]; then
    cargo run --release --locked -p cura-cli -- pack "$1" "$2" printers $OUT/data
    shift 2
fi
if [ -n "$1" ]; then
    cargo run --release --locked -p prusa-cli -- pack "$1" $OUT/prusa
fi
ls -la $OUT/*.wasm
