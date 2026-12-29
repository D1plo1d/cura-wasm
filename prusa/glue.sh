#!/bin/bash
# Puts the workers' scripts together, with Emscripten's part in them: see web/src/engine.js.
cd "$(dirname "$0")/../web"
for n in prusa prusa_single; do
    [ -f dist/$n.js ] || continue
    cat src/prusa.glue.js dist/$n.js src/worker.js > dist/$n.worker.js
    [ $n = prusa ] && cat src/prusa.thread.js dist/$n.js > dist/$n.thread.js
    rm dist/$n.js
done
rm -f dist/prusa.glue.js
