// One thread of the slicer, whose glue is in front of this script: see build.sh.
// `module` comes compiled, or as bytes for a copy of its own.
self.onmessage = ({ data: { module, memory } }) => {
    wasm_bindgen.initSync({ module: module instanceof WebAssembly.Module ? module : new WebAssembly.Module(module), memory, thread_stack_size: 4 << 20 });
    self.postMessage("ready");
    wasm_bindgen.run_thread();
};
