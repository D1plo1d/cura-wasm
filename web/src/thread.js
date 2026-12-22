// One thread of the slicer, whose glue is in front of this script: see build.sh.
self.onmessage = ({ data: { module, memory } }) => {
    wasm_bindgen.initSync({ module, memory });
    self.postMessage("ready");
    wasm_bindgen.run_thread();
};
