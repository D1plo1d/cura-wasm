// Holds the slicer. Everything here may take its time without the page noticing.

let wasm, slicer;

/** Shared memory has to say how large it may ever get, and phones refuse to promise much. */
function sharedMemory(initial) {
    for (const pages of [65536, 32768, 16384, 12288, 8192]) {
        try {
            return new WebAssembly.Memory({ initial, maximum: pages, shared: true });
        } catch { /* Try a smaller one. */ }
    }
    throw new Error("There is not enough memory.");
}

const calls = {
    /** `module` comes compiled from the page. The slicer's glue is in front of this script: see build.sh. */
    async load({ threaded, module, extra }) {
        wasm = wasm_bindgen;
        if (!threaded) {
            await wasm({ module_or_path: module, extra });
            return {};
        }
        const memory = sharedMemory(wasm.pages || 64);
        await wasm({ module_or_path: module, memory, extra });
        return { memory, progress: wasm.Slicer.progress_address(), stop: wasm.Slicer.stop_address() };
    },
    threads({ n, ports }) { wasm.take?.(ports); wasm.start_threads(n); },
    open({ base, materials }) { slicer = new wasm.Slicer(base, materials); },
    printer(json) { slicer.set_printer(json); },
    /** How many nozzles of the printer are in use */
    nozzles(n) { slicer.set_nozzles(n); },
    choose({ nozzle = 0, variant = "", material = "", quality = "" }) { slicer.choose(nozzle, variant, material, quality); },
    changes(changes) { slicer.set_changes(JSON.stringify(changes)); },
    nozzleChanges({ nozzle, changes }) { slicer.set_nozzle_changes(nozzle, JSON.stringify(changes)); },
    /** More printers that get files: `[{ printer, quality, nozzles: [{ variant, material }], changes, own }]`.
     *  Each file is the same to the byte as if its printer was the only one. */
    others(list) { slicer.set_others(JSON.stringify(list)); },
    /** What is known of each printer before slicing, the one that is shown first: `{ id, name, quality, nozzles, changed,
     *  values }`, with the settings that `keys` asks for in `values` */
    printers(keys = []) { return JSON.parse(slicer.printers(JSON.stringify(keys))); },
    /** Adds comments with the nozzle and the material, for a print queue. Cura's G-code has none. */
    note(on) { slicer.note_material(!!on); },
    /** `about`: nothing for the whole printer, `{ nozzle }`, or `{ object: { nozzle, own } }` for a model */
    describe(about) { return JSON.parse(slicer.describe(JSON.stringify(about || {}))); },
    add({ name, data }) {
        const id = slicer.add_model(name, new Uint8Array(data));
        return { id, triangles: slicer.triangles(id) };
    },
    /** A model that can be painted, as the other slicer made it */
    addPainted: ({ name, triangles, places, width, height }) => slicer.add_painted(name, triangles, places, width, height),
    remove(id) { slicer.remove_model(id); },
    /** Makes another model that can be painted. `places`: where each corner is on its picture, from 0 to 1 */
    paintable(from) {
        const id = slicer.paintable(from), [width, height] = slicer.picture_size(id);
        return { id, triangles: slicer.triangles(id), width, height, places: slicer.picture_places(id) };
    },
    /** What is painted: see `Painted` in crates/cura-web */
    picture({ id, data }) { slicer.set_picture(id, data); },
    /** With a list as `scene.placed()` gives it there is one file with all models, and this returns what is known of it.
     *  An object can have `places`, one for each printer, as beds differ. With `{ objects, each }` there can be several, for more printers or for each model: `{ files, clear }`. Then
     *  `path`, `gcode` and `bundle` give the rest. `clear`: whether the bed has to be cleared between them */
    slice(job) {
        const start = performance.now(), made = JSON.parse(slicer.slice(JSON.stringify(job)));
        const took = performance.now() - start;
        return Array.isArray(job) ? { ...made.files[0], took, ...calls.path(0) } : { ...made, took };
    },
    path(file) { return { path: slicer.path(file), pathLayers: slicer.path_layers(file) }; },
    gcode(file = 0) { return slicer.gcode(file); },
    /** A print's G-code for all printers in one small file */
    bundle(group) { return slicer.bundle(group); },
    /** What `pack` needs of each file of a print */
    parts(group) {
        const list = slicer.parts(group);
        return typeof list !== "string" ? list
            : JSON.parse(list).map((p) => ({ ...p, gcode: slicer.gcode(p.file), flow: slicer.flow(p.file), areas: slicer.areas(p.file) }));
    },
    /** One small file with those of both slicers. Only PrusaSlicer's worker has this. */
    pack: (parts) => wasm.Slicer.pack(parts),
};

const buffers = (v) => {
    const list = [];
    if (ArrayBuffer.isView(v)) { if (v.buffer instanceof ArrayBuffer) list.push(v.buffer); } else if (v && typeof v === "object") for (const x of Object.values(v)) list.push(...buffers(x));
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
