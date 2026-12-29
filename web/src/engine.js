// The page's side of the slicer: starts the workers and passes calls on to them.

/** Threads need memory that is shared between workers, which browsers only allow on isolated pages. */
export const canThread = () => self.crossOriginIsolated === true && typeof SharedArrayBuffer === "function";

/** What there is to slice with: the names of the files that build.sh makes, and how many of its threads are the slicer's
 *  worker itself */
const SLICERS = {
    cura: { several: "cura", one: "cura_single", self: 0 },
    prusa: { several: "prusa", one: "prusa_single", self: 1, extra: "pack_web.wasm" },
};

export class Engine {
    #kind; #worker; #calls = new Map(); #next = 1; #threads = []; #progress; #stop; #memory;
    /** Set once the slicer has crashed or was ended; only a new one can go on. */
    dead = false;
    /** How many threads slice, once `start` is done */
    threads = 1;

    /** `slicer`: "cura" or "prusa" */
    constructor(slicer = "cura") { this.#kind = SLICERS[slicer]; }

    /** `threads`: how many to use, or 0 for as many as the device has cores */
    async start(threads = 0) {
        const cores = navigator.hardwareConcurrency || 4;
        this.threads = canThread() ? Math.max(1, Math.min(threads || cores, 32)) : 1;
        const kind = this.#kind, name = this.threads > 1 ? kind.several : kind.one, at = (file) => new URL(file, import.meta.url);
        // The page loads the module, and the workers' scripts import nothing: behind a service worker, which is what
        // makes some hosts' pages isolated, Safari keeps workers from loading anything themselves.
        const load = (file = `${name}_bg.wasm`) => fetch(at(file));
        const compiled = (file) => WebAssembly.compileStreaming(load(file)).catch(async () => WebAssembly.compile(await (await load(file)).arrayBuffer()));
        const [module, extra] = await Promise.all([compiled(), kind.extra && compiled(kind.extra)]);
        // Safari's compiler goes on improving a module while it runs, and now and then crashes the page when several
        // workers share one. With a copy each it does not, but the first slice takes longer.
        const apart = this.threads > 1 && /^Apple/.test(navigator.vendor);
        const own = apart ? await (await load()).arrayBuffer() : module;
        this.#worker = new Worker(at(`${name}.worker.js`));
        this.#worker.onmessage = ({ data }) => this.#answer(data);
        this.#worker.onerror = (e) => this.#fail(e.message || "The slicer could not start.");
        const { memory, progress, stop } = await this.call("load", { threaded: this.threads > 1, module, extra });
        if (this.threads > 1) {
            // The workers are made here and not by the slicer's own worker, which Safari cannot do
            // behind a service worker.
            const more = this.threads - kind.self, ports = [];
            await Promise.all(Array.from({ length: more }, () => new Promise((ok, no) => {
                // The name tells Emscripten's modules what they are.
                const t = new Worker(at(`${name}.thread.js`), { name: "em-pthread" }), { port1, port2 } = new MessageChannel();
                t.onmessage = ok;
                t.onerror = (e) => {
                    const why = e.message || "A thread could not start.";
                    no(new Error(why));
                    // Whoever waits for this thread would wait for ever.
                    this.#fail(why);
                };
                if (kind.self) ports.push(port2);
                t.postMessage({ module: own, memory, port: port1 }, [port1]);
                this.#threads.push(t);
            })));
            this.#memory = memory;
            this.#progress = new Float32Array(memory.buffer, progress, 1);
            this.#stop = new Uint32Array(memory.buffer, stop, 1);
            await this.call("threads", { n: more, ports }, ports);
        }
        return this;
    }

    call(name, args, transfer = []) {
        // Before the message goes out: someone may ask to stop before the slicer has begun.
        if (name === "slice" && this.#stop) this.#stop[0] = 0;
        return new Promise((ok, no) => {
            if (this.dead) return no(new Error("The slicer has stopped."));
            const id = this.#next++;
            this.#calls.set(id, { ok, no });
            this.#worker.postMessage({ id, name, args }, transfer);
        });
    }
    #answer({ id, value, error, crash }) {
        if (crash) this.#threads.forEach((t) => t.terminate());
        this.dead ||= !!crash;
        const c = this.#calls.get(id);
        this.#calls.delete(id);
        if (error !== undefined) c?.no(new Error(error)); else c?.ok(value);
    }
    #fail(message) {
        this.dead = true;
        for (const c of this.#calls.values()) c.no(new Error(message));
        this.#calls.clear();
    }

    /** The bytes the slicer has taken; undefined with one thread */
    get memory() { return this.#memory?.buffer.byteLength; }
    /** From 0 to 1 while slicing; undefined where it cannot be known */
    get progress() { return this.#progress?.[0]; }
    /** Asks a running slice to stop. Says whether it will. */
    stop() {
        if (!this.#stop) return false;
        this.#stop[0] = 1;
        return true;
    }
    end() {
        this.#fail("Stopped.");
        this.#worker?.terminate();
        this.#threads.forEach((t) => t.terminate());
    }
}
