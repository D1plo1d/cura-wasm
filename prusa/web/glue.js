// PrusaSlicer's engine under the same names as the Cura port's, so that worker.js serves both. It goes in front of what
// Emscripten made of prusa/src/wasm.cpp, see build.sh.
// Emscripten would start its threads itself. Safari does not let the slicer's worker do that behind a service worker, so
// the page starts them, and what the module takes for its workers are ports to those: see prusa/web/thread.js.

const prusaPorts = [], prusaKept = [];
self.Worker = class {
    #port = prusaPorts.pop();
    constructor() {
        if (!this.#port) throw new Error("There is no thread left.");
        this.#port.onmessage = (e) => this.onmessage?.(e);
        prusaKept.push(this); // A port that nobody holds may be closed.
    }
    postMessage(message, transfer) { this.#port.postMessage(message, transfer); }
    terminate() { this.#port.close(); }
};

const wasm_bindgen = (() => {
    let m, packer;
    const heap = (Kind, at, n) => new Kind(m.wasmMemory.buffer, at, n);
    /** With the address of a zero-ended text for each argument */
    const texts = (list, use) => {
        const at = list.map((t) => m.stringToNewUTF8(t));
        try { return use(...at); } finally { at.forEach((p) => m._free(p)); }
    };
    const answer = (at) => {
        const a = JSON.parse(m.UTF8ToString(at));
        if ("error" in a) throw new Error(a.error);
        return a.value;
    };
    const call = (name, args = null) => texts([name, JSON.stringify(args)], (n, a) => answer(m._prusa_call(n, a)));
    const given = (data, use) => {
        const at = m._malloc(data.length);
        if (!at) throw new Error("There is not enough memory.");
        heap(Uint8Array, at, data.length).set(data);
        try { return use(at); } finally { m._free(at); }
    };
    /** A copy of one of the lists of `prusa_data` */
    const data = (Kind, what, id) => {
        const to = m._malloc(8);
        m._prusa_data(what, id, to);
        const [at, n] = heap(Uint32Array, to, 2);
        m._free(to);
        return new Kind(heap(Kind, at, n));
    };

    class Slicer {
        set_printer(json) { call("printer", JSON.parse(json)); }
        set_nozzles(n) { call("nozzles", n); }
        choose(nozzle, variant, material, quality) { call("choose", { nozzle, variant, material, quality }); }
        set_changes(json) { call("changes", JSON.parse(json)); }
        set_nozzle_changes(nozzle, json) { call("nozzleChanges", { nozzle, changes: JSON.parse(json) }); }
        set_others(json) { call("others", JSON.parse(json)); }
        printers(keys) { return JSON.stringify(call("printers", JSON.parse(keys))); }
        /** Its G-code says so already. */
        note_material() {}
        describe(about) { return JSON.stringify(call("describe", JSON.parse(about))); }
        add_model(name, bytes) { return texts([name], (n) => given(bytes, (at) => answer(m._prusa_add(n, at, bytes.length)))); }
        add_painted(name, corners, places, width, height) {
            const bytes = (a) => new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
            return texts([name], (n) => given(bytes(corners), (c) => given(bytes(places), (p) => answer(m._prusa_add_painted(n, c, corners.length / 3, p, width, height)))));
        }
        triangles(id) { return data(Float32Array, 0, id); }
        remove_model(id) { call("remove", id); }
        #size;
        paintable(from) {
            const { id, width, height } = call("paintable", from);
            this.#size = [width, height];
            return id;
        }
        picture_size() { return this.#size; }
        picture_places(id) { return data(Float32Array, 1, id); }
        set_picture(id, bytes) { given(bytes, (at) => answer(m._prusa_picture(id, at, bytes.length))); }
        slice(job) { return JSON.stringify(call("slice", JSON.parse(job))); }
        path(file) { return data(Float32Array, 3, file); }
        path_layers(file) { return data(Uint32Array, 4, file); }
        gcode(file) { return data(Uint8Array, 2, file); }
        /** What a `.printpack` needs of each file of a print, for `pack` */
        parts(group) {
            return call("bundle", group).map(({ file, name, about }) => ({ file, name, about: JSON.stringify(about), gcode: data(Uint8Array, 5, file), flow: new Float64Array(), areas: new Float64Array() }));
        }
        bundle(group) { return Slicer.pack(this.parts(group)); }
        /** Files of any slicer in one */
        static pack(files) {
            const p = new WebAssembly.Instance(packer, {}).exports;
            const give = (a) => { const at = p.give(a.byteLength); new Uint8Array(p.memory.buffer).set(new Uint8Array(a.buffer, a.byteOffset, a.byteLength), at); };
            for (const f of files) {
                for (const t of [f.name, f.about]) give(new TextEncoder().encode(t));
                for (const a of [f.gcode, f.flow, f.areas]) give(a);
            }
            const size = p.pack(), at = p.made();
            return new Uint8Array(p.memory.buffer).slice(at, at + size);
        }
        static progress_address() { return m._prusa_progress(); }
        static stop_address() { return m._prusa_stop(); }
    }

    /** `extra`: what crates/pack-web comes to, compiled */
    const start = async ({ module_or_path: module, memory, extra }) => {
        packer = extra;
        m = await prusa_module({
            wasmMemory: memory, print() {}, printErr: (t) => console.warn(t),
            instantiateWasm(imports, done) { WebAssembly.instantiate(module, imports).then((i) => done(i, module), (e) => setTimeout(() => { throw e; })); return {}; },
        });
        return m;
    };
    // The slicer's own worker slices too.
    return Object.assign(start, { pages: 512, Slicer, start_threads: (n) => m._prusa_threads(n + 1), take: (ports) => prusaPorts.push(...ports) });
})();
