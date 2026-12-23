// Holds the slicer. Everything here may take its time without the page noticing.

let wasm, slicer;

/** Shared memory has to say how large it may ever get, and phones refuse to promise much. */
function sharedMemory() {
    for (const pages of [65536, 32768, 16384, 12288, 8192]) {
        try {
            return new WebAssembly.Memory({ initial: 64, maximum: pages, shared: true });
        } catch { /* Try a smaller one. */ }
    }
    throw new Error("There is not enough memory.");
}

const calls = {
    /** `module` comes compiled from the page. The slicer's glue is in front of this script: see build.sh. */
    async load({ threaded, module }) {
        wasm = wasm_bindgen;
        if (!threaded) {
            await wasm({ module_or_path: module });
            return {};
        }
        const memory = sharedMemory();
        await wasm({ module_or_path: module, memory });
        return { memory, progress: wasm.Slicer.progress_address(), stop: wasm.Slicer.stop_address() };
    },
    threads(n) { wasm.start_threads(n); },
    open({ base, materials }) { slicer = new wasm.Slicer(base, materials); },
    printer(json) { slicer.set_printer(json); },
    choose({ variant = "", material = "", quality = "" }) { slicer.choose(variant, material, quality); },
    changes(changes) { slicer.set_changes(JSON.stringify(changes)); },
    /** Adds comments with the nozzle and the material, for a print queue. Cura's G-code has none. */
    note(on) { slicer.note_material(!!on); },
    describe() { return JSON.parse(slicer.describe()); },
    add({ name, data }) {
        const id = slicer.add_model(name, new Uint8Array(data));
        return { id, triangles: slicer.triangles(id) };
    },
    remove(id) { slicer.remove_model(id); },
    slice(placed) {
        const start = performance.now();
        const summary = JSON.parse(slicer.slice(JSON.stringify(placed)));
        summary.took = performance.now() - start;
        return { ...summary, path: slicer.path(), pathLayers: slicer.path_layers() };
    },
    gcode() { return slicer.gcode(); },
};

const buffers = (v) => {
    const list = [];
    for (const x of ArrayBuffer.isView(v) ? [v] : v && typeof v === "object" ? Object.values(v) : []) {
        if (ArrayBuffer.isView(x) && x.buffer instanceof ArrayBuffer) list.push(x.buffer);
    }
    return list;
};

self.onmessage = async ({ data: { id, name, args } }) => {
    try {
        const value = await calls[name](args);
        self.postMessage({ id, value }, buffers(value));
    } catch (e) {
        self.postMessage({ id, error: e?.message || String(e), crash: e instanceof WebAssembly.RuntimeError || e instanceof RangeError });
    }
};
