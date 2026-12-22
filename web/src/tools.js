// The buttons for the model that is picked: turn, size, lay flat, copies, remove.

import { $, el, number, plain, toast } from "./dom.js";
import { times, turn, turnTo } from "./view.js";
import { still } from "./scene.js";

export class Tools {
    #open = null; flat = false;
    constructor({ view, scene, changed, remove, pick }) {
        Object.assign(this, { view, scene, changed, remove, pick });
        for (const b of $("tool-row").children) {
            b.onclick = () => {
                const o = view.selected, { tool, do: act } = b.dataset;
                if (!o) return;
                if (tool) return this.show(this.#open === tool ? null : tool);
                if (act === "remove") return remove(o);
                if (act === "copy") return this.show(this.#open === "copy" ? null : "copy");
                this.#tapFlat(!this.flat);
            };
        }
    }

    /** Shows the right buttons for what is picked now. */
    update() {
        const o = this.view.selected;
        $("tools").hidden = !o;
        if (!o) { this.#open = null; this.#tapFlat(false); }
        this.show(this.#open);
    }
    #tapFlat(on) {
        this.flat = on;
        if (on) { this.#open = null; toast("Tap the side that should lie on the bed"); this.show(null); }
        this.#pressed();
    }
    #pressed() {
        for (const b of $("tool-row").children) {
            b.setAttribute("aria-pressed", b.dataset.tool ? b.dataset.tool === this.#open : b.dataset.do === "flat" ? this.flat : b.dataset.do === "copy" && this.#open === "copy");
        }
    }
    /** A side of a model was tapped while "Lay flat" was on. */
    lay(hit) {
        this.flat = false;
        hit.object.spin = times(turnTo(hit.normal, [0, 0, -1]), hit.object.spin);
        this.#refit(hit.object);
        this.#pressed();
    }
    #refit(o) { this.scene.fit(o); this.changed(); }

    show(which) {
        this.#open = which;
        this.#pressed();
        const box = $("tool-panel"), o = this.view.selected;
        box.hidden = !which || !o;
        if (box.hidden) return;
        box.replaceChildren(...this[`_${which}`](o));
    }

    _turn(o) {
        const by = (axis, degrees) => { o.spin = times(turn(axis, degrees), o.spin); this.#refit(o); };
        const lines = ["X", "Y", "Z"].map((name, axis) => {
            const field = el("input", { class: "field", value: "90", inputMode: "decimal", ariaLabel: `Degrees around ${name}` });
            const go = (sign) => { const v = number(field.value); if (Number.isFinite(v)) by(axis, sign * v); };
            return el("div", { class: "line" }, el("b", {}, name),
                el("button", { onclick: () => go(-1), ariaLabel: `Turn back around ${name}` }, "−"), field,
                el("button", { onclick: () => go(1), ariaLabel: `Turn around ${name}` }, "+"));
        });
        return [...lines, el("button", { class: "quiet small", onclick: () => { o.spin = still; this.#refit(o); } }, "As in the file")];
    }

    _size(o) {
        const box = $("tool-panel"), again = () => { this.#refit(o); box.replaceChildren(...this._size(o)); };
        const size = [0, 1, 2].map((i) => o.high[i] - o.low[i]);
        // Sizes are those of the turned model; one factor for all keeps its shape.
        const by = (k) => { if (k > 0 && Number.isFinite(k)) o.scale = o.scale.map((s) => s * k); again(); };
        const fields = ["Width", "Depth", "Height"].map((name, i) => {
            const f = el("input", { class: "field", value: plain(size[i], 2), inputMode: "decimal", onfocus: () => f.select(), onchange: () => by(number(f.value) / size[i]) });
            return el("label", {}, `${name}, mm`, f);
        });
        const all = el("input", { class: "field", value: plain(o.scale[0] * 100, 1), inputMode: "decimal", ariaLabel: "Scale in percent",
            onfocus: () => all.select(), onchange: () => by(number(all.value) / 100 / o.scale[0]) });
        const fit = () => {
            const b = this.view.bed, top = b.belt ? b.z * Math.sin(b.belt) : b.z;
            const room = [b.x[1] - b.x[0], b.belt ? Infinity : b.y[1] - b.y[0], top].map((v) => v - 1);
            this.scene.move(o, 0, b.belt ? o.y : 0);
            by(Math.min(...size.map((s, i) => room[i] / s)));
        };
        return [el("div", { class: "sizes" }, ...fields),
            el("div", { class: "scale" }, "Scale, %", all, el("button", { class: "quiet small", onclick: fit }, "Fill the bed"))];
    }

    _copy(o) {
        const field = el("input", { class: "field", value: "1", inputMode: "numeric", ariaLabel: "How many copies" });
        const step = (d) => { field.value = Math.max(1, (Math.round(number(field.value)) || 1) + d); };
        const add = () => {
            const n = Math.min(Math.max(Math.round(number(field.value)) || 1, 1), 500);
            for (let i = 0; i < n; i++) this.scene.add(o.model, o.name, o);
            this.show(null);
            this.changed(true);
            const out = this.scene.outside().length;
            toast(out ? `${n === 1 ? "Copied" : `Added ${n} copies`}, but ${out} do not fit on the bed` : n === 1 ? "Copied" : `Added ${n} copies`);
        };
        return [el("div", { class: "line" }, el("span"), el("button", { onclick: () => step(-1), ariaLabel: "Fewer" }, "−"), field, el("button", { onclick: () => step(1), ariaLabel: "More" }, "+")),
            el("button", { class: "main small", onclick: add }, "Add copies")];
    }
}
