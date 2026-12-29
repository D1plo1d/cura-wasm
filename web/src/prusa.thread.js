// One thread of PrusaSlicer's engine. This goes in front of what Emscripten made of it: see build.sh, and prusa.glue.js.
// Emscripten's messages come through a port from the slicer's worker, and the module and the memory from the page.
let prusaPort;
const prusaPage = self.postMessage.bind(self);
self.postMessage = (message, transfer) => prusaPort.postMessage(message, transfer);
self.addEventListener("message", (e) => {
    const { module, memory, port } = e.data;
    e.stopImmediatePropagation();
    // Either compiled, or as bytes for a copy of its own
    const wasmModule = module instanceof WebAssembly.Module ? module : new WebAssembly.Module(module);
    prusaPort = port;
    port.onmessage = ({ data }) => self.onmessage({ data: data.cmd === "load" ? { ...data, wasmModule, wasmMemory: memory } : data });
    prusaPage("ready");
});
