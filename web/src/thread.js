// One thread of the slicer.
import { initSync, run_thread } from "./cura.js";

self.onmessage = ({ data: { module, memory } }) => {
    initSync({ module, memory });
    self.postMessage("ready");
    run_thread();
};
