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
    async load({ threaded }) {
        const name = threaded ? "cura" : "cura_single";
        const [glue, module] = await Promise.all([
            import(`./${name}.js`),
            WebAssembly.compileStreaming(fetch(new URL(`./${name}_bg.wasm`, import.meta.url)))
                .catch(async () => WebAssembly.compile(await (await fetch(new URL(`./${name}_bg.wasm`, import.meta.url))).arrayBuffer())),
        ]);
        wasm = glue;
        if (!threaded) {
            await glue.default({ module_or_path: module });
            return {};
        }
        // The module knows how much it needs to begin with.
        const need = WebAssembly.Module.imports(module).length && 1;
        const memory = need && sharedMemory();
        await glue.default({ module_or_path: module, memory });
        return { module, memory, progress: glue.Slicer.progress_address(), stop: glue.Slicer.stop_address() };
    },
    threads(n) { wasm.start_threads(n); },
    open({ base, materials }) { slicer = new wasm.Slicer(base, materials); },
    printer(json) { slicer.set_printer(json); },
    choose({ variant = "", material = "", quality = "" }) { slicer.choose(variant, material, quality); },
    changes(changes) { slicer.set_changes(JSON.stringify(changes)); },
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
    for (const x of v && typeof v === "object" ? [v, ...Object.values(v)] : []) {
        if (ArrayBuffer.isView(x) && x.buffer instanceof ArrayBuffer) list.push(x.buffer);
    }
    return list;
};

self.onmessage = async ({ data: { id, name, args } }) => {
    try {
        const value = await calls[name](args);
        self.postMessage({ id, value }, buffers(value));
    } catch (e) {
        self.postMessage({ id, error: e?.message || String(e), crash: e instanceof WebAssembly.RuntimeError });
    }
};
