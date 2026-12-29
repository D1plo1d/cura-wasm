// One of the slicers with all that it has to know of the page: its printers, what was chosen for them, and the models.

import { Engine } from "./engine.js";
import { store } from "./store.js";
import { KINDS } from "./kinds.js";

const get = async (path) => {
    // Not before it is settled that the page stays: loading again would cut this off.
    await window.isolation;
    const r = await fetch(path);
    if (!r.ok) throw new Error("The printers could not be loaded. Check the connection and reload.");
    return r;
};

export class Side {
    /** The page's number of each model in the engine, with the engine's own, and which state of its picture it has */
    #has = new Map();
    #data; #starting = null; #turn = Promise.resolve();
    /** The ids of the printers that the engine has, in its order */
    printers = [];
    /** Whether something was chosen that the engine does not know yet */
    stale = true;
    engine = null;

    /** `models`: the page's, `id -> { name, data, painted }`, and `shown(id)`: `{ triangles, picture }` of each */
    constructor(name, models, shown) { Object.assign(this, { name, kind: KINDS[name], models, shown }); }

    /** The list of printers and what goes with it. Loaded once it is needed */
    get data() {
        if (this.#data) return this.#data;
        const at = this.kind.data, d = { at, printers: get(`${at}printers.json`).then((r) => r.json()) };
        // PrusaSlicer's printers bring their filaments along.
        if (this.name === "cura") for (const f of ["base", "materials"]) d[f] = get(`${at}${f}.json`).then((r) => r.text());
        // Whoever waits for these says what went wrong, and the next one may have more luck.
        for (const p of Object.values(d)) p.catch?.(() => { this.#data = null; });
        return (this.#data = d);
    }
    /** A printer's definition. They are files of their own, or several to a file where the list says so. */
    async printerFile(id) {
        const { file } = (await this.data.printers).find((p) => p.id === id) || {};
        if (file) return JSON.stringify((await (await get(`${this.data.at}${file}`)).json())[id]);
        return (await get(`${this.data.at}printers/${encodeURIComponent(id)}.json`)).text();
    }

    async #start() {
        await window.isolation;
        const { base, materials } = this.data;
        let e = new Engine(this.name);
        try { await e.start(); } catch (why) {
            // Too little memory for threads, perhaps. One core is better than none.
            console.warn(why);
            e.end();
            e = await new Engine(this.name).start(1);
        }
        await e.call("open", { base: await base, materials: await materials });
        return e;
    }
    /** Starts the engine ahead of time. */
    start() {
        this.#starting = this.#start();
        this.#starting.catch(() => {});
    }
    /** The engine, started again if it has crashed, with all printers and models */
    ready() {
        // One after the other, so that nothing is brought up to date twice
        const r = this.#turn.then(() => this.#ready());
        this.#turn = r.catch(() => {});
        return r;
    }
    async #ready() {
        if (!this.#starting) this.start();
        try { this.engine = await this.#starting; } catch (e) { this.#starting = null; throw e; }
        if (this.engine.dead) {
            this.end();
            this.start();
            this.engine = await this.#starting;
        }
        if (this.stale) await this.#load();
        for (const [id, m] of this.models) if (!this.#has.has(id)) await this.#add(id, m);
        return this.engine;
    }
    async call(name, args) { return (await this.ready()).call(name, args); }
    end() {
        this.engine?.end();
        this.#starting?.then((e) => e.end(), () => {});
        this.#starting = this.engine = null;
        this.#has.clear();
        this.printers = [];
        this.stale = true;
    }

    get running() { return !!this.engine; }
    /** Whether the printer that is shown is one of this slicer's */
    get first() { return store.slicer === this.name; }
    /** Gives the engine its printers with everything that was chosen for them: the one that is shown, if it has that, and
     *  the others that get files. Nothing goes over from one to another: a file has to be the same whichever printers it was
     *  made together with. */
    async #load() {
        const known = new Set((await this.data.printers).map((p) => p.id));
        const ids = [...(this.first ? [store.printer] : []), ...store.others.filter((o) => o.slicer === this.name).map((o) => o.id)].filter((id) => known.has(id));
        const { engine } = this, [id, ...others] = ids;
        this.stale = false;
        this.printers = ids;
        if (id === undefined) return;
        await engine.call("printer", await this.printerFile(id));
        const { choice, changes, nozzles } = store.of(this.name, id);
        if (nozzles.length) await engine.call("nozzles", nozzles.length);
        await engine.call("choose", choice);
        for (const [k, { variant, material, own }] of nozzles.entries()) {
            if (k) await engine.call("choose", { nozzle: k, variant, material });
            await engine.call("nozzleChanges", { nozzle: k, changes: own || {} });
        }
        await engine.call("changes", changes);
        const list = [];
        for (const id of others) {
            const { choice: { quality, ...first }, changes, nozzles } = store.of(this.name, id);
            list.push({
                printer: JSON.parse(await this.printerFile(id)), quality, changes, own: nozzles.map((n) => n.own || {}), first,
                // Without a list it is not said how many are in use.
                nozzles: nozzles.map(({ variant, material }, k) => (k ? { variant, material } : first)),
            });
        }
        await engine.call("others", list);
    }

    // ---- Models

    async #add(id, { name, data, painted }) {
        if (painted) {
            // As it is on the screen, since the slicers do not lay the same picture out alike
            const { triangles, picture: { places, width, height } } = this.shown(id);
            this.#has.set(id, { own: await this.engine.call("addPainted", { name, triangles, places, width, height }), painted: 0 });
        } else this.#has.set(id, { own: (await this.engine.call("add", { name, data: data.slice(0) })).id });
    }
    /** Reads a file for the page, which gives it the number `id`. */
    async open(id, name, data) {
        const { id: own, triangles } = await (await this.ready()).call("add", { name, data: data.slice(0) });
        this.#has.set(id, { own });
        return triangles;
    }
    /** Makes one like it that can be painted: its triangles and `{ width, height, places }` */
    async paintable(id, from) {
        const e = await this.ready(), { id: own, ...made } = await e.call("paintable", this.#has.get(from).own);
        this.#has.set(id, { own, painted: 0 });
        return made;
    }
    async forget(id) {
        const m = this.#has.get(id);
        this.#has.delete(id);
        if (m && this.engine && !this.engine.dead) await this.engine.call("remove", m.own).catch(() => {});
    }

    /** Slices `job`, whose models have the page's numbers. */
    async slice(job) {
        const e = await this.ready();
        for (const id of new Set(job.objects.map((o) => o.model))) {
            const { picture } = this.shown(id), m = this.#has.get(id);
            if (!picture || m.painted === picture.state) continue;
            await e.call("picture", { id: m.own, data: picture.data.slice() });
            m.painted = picture.state;
        }
        return e.call("slice", { ...job, objects: job.objects.map((o) => ({ ...o, model: this.#has.get(o.model).own })) });
    }
}
