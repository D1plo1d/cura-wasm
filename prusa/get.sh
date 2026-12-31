#!/bin/bash
# Fetches the profiles that come with PrusaSlicer into prusa/profiles, for build.sh.
set -e
cd "$(dirname "$0")/.."
VERSION=version_2.9.8 COMMIT=9d6d124 TO=prusa/profiles
[ -d $TO ] && exit
rm -rf target/prusa-git
git -c advice.detachedHead=false clone --quiet --depth 1 --filter=blob:none --sparse --branch $VERSION https://github.com/prusa3d/PrusaSlicer target/prusa-git
[[ $(git -C target/prusa-git rev-parse HEAD) == $COMMIT* ]] || { echo "PrusaSlicer's $VERSION is not the commit this was made for."; exit 1; }
git -C target/prusa-git sparse-checkout set resources/profiles
mv target/prusa-git/resources/profiles $TO
rm -rf target/prusa-git
echo "PrusaSlicer's profiles are in $TO"
