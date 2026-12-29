#!/bin/bash
# Builds PrusaSlicer's own command line from its unchanged source, to compare with: prusa/original.sh <folder>
# <folder>/out then has `original`, and `steady`, which is the same but for prusa/patches/same-each-time.patch.
# Prusa has no program for Linux to download (only a Flatpak). For Ubuntu 24.04, as root or with sudo.
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
TO=$(mkdir -p "$1" && cd "$1" && pwd)
export LC_ALL=C.UTF-8
SUDO=$([ "$(id -u)" = 0 ] || echo sudo)
$SUDO apt-get update -qq
$SUDO apt-get install -y -qq --no-install-recommends ninja-build cmake g++-13 libgmp-dev libmpfr-dev libglew-dev libgl-dev libcurl4-openssl-dev libdbus-1-dev \
    libexpat1-dev libpng-dev libjpeg-dev zlib1g-dev libz3-dev libnlopt-cxx-dev libcereal-dev libssl-dev nlohmann-json3-dev pkg-config > /dev/null
cd "$TO"
[ -d src ] || git clone --quiet --depth 1 -b version_2.9.8 https://github.com/prusa3d/PrusaSlicer src
# These come from the system, or are only for the window.
NOT="wxWidgets|GLEW|OpenCSG|CURL|OpenSSL|OCCT|Catch2|z3|GMP|MPFR|JPEG|PNG|EXPAT|Cereal|NLopt|json|ZLIB"
cmake -S src/deps -B deps -G Ninja -DCMAKE_BUILD_TYPE=Release -DPrusaSlicer_deps_PACKAGE_EXCLUDES="$NOT" > deps.log
ninja -C deps >> deps.log || { tail -50 deps.log; exit 1; }
IN=$TO/deps/destdir/usr/local
mkdir -p z3
cat > z3/Z3Config.cmake <<'Z'
add_library(z3::libz3 SHARED IMPORTED)
set_target_properties(z3::libz3 PROPERTIES IMPORTED_LOCATION /usr/lib/x86_64-linux-gnu/libz3.so INTERFACE_INCLUDE_DIRECTORIES /usr/include)
set(Z3_LIBRARIES z3::libz3)
set(Z3_FOUND TRUE)
Z
cmake -G Ninja -S src -B build -DCMAKE_BUILD_TYPE=Release -DSLIC3R_GUI=OFF -DSLIC3R_STATIC=ON -DSLIC3R_ENABLE_FORMAT_STEP=OFF -DSLIC3R_ENC_CHECK=OFF -DSLIC3R_BUILD_TESTS=OFF \
    -DPrusaSlicer_BUILD_DEPS=OFF -DCMAKE_PREFIX_PATH="$IN" -DZ3_DIR="$TO/z3" -DCMAKE_C_COMPILER=gcc-13 -DCMAKE_CXX_COMPILER=g++-13 > build.log
ninja -C build prusa-slicer >> build.log || { grep -m20 "error" build.log; tail -20 build.log; exit 1; }
rm -rf out; mkdir -p out/lib
strip -o out/prusa-slicer build/src/prusa-slicer
git -C src apply "$HERE/patches/same-each-time.patch"
ninja -C build prusa-slicer >> build.log || { grep -m20 "error" build.log; tail -20 build.log; exit 1; }
strip -o out/prusa-slicer-steady build/src/prusa-slicer
git -C src apply -R "$HERE/patches/same-each-time.patch"
cp -r src/resources out/
# What Ubuntu does not always have
ldd out/prusa-slicer | awk '/lib(z3|nlopt|mpfr|gmp|png16|jpeg|expat)/ { print $3 }' | xargs -I{} cp -L {} out/lib/
for n in "original prusa-slicer" "steady prusa-slicer-steady"; do
    set -- $n
    printf '#!/bin/bash\nHERE=$(dirname "$(readlink -f "$0")")\nLD_LIBRARY_PATH=$HERE/lib exec "$HERE/%s" "$@"\n' "$2" > out/$1
    chmod +x out/$1
done
