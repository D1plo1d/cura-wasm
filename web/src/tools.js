// The buttons for the model that is picked: turn, size, lay flat, paint, its own settings, copies, remove.

import { $, el, number, plain, toast } from "./dom.js";
import { times, turn, turnTo } from "./view.js";
import { still } from "./scene.js";
import { KINDS } from "./paint.js";

/** What a model can be there for */
export const ROLES = [["", "Print it"], ["change", "Change settings inside it"], ["fill", "Change infill inside it"], ["support", "Print it as support"], ["block", "Keep supports out of it"]];
/** A few buttons of which one is chosen */
const choices = (list, chosen, pick, label) => {
    const box = el("div", { class: "choices", role: "radiogroup", ariaLabel: label });
    box.append(...list.map(([name, v, color]) => {
        const b = el("button", { role: "radio", onclick: () => { for (const o of box.children) o.setAttribute("aria-checked", o === b); pick(v); } },
            color ? el("i", { class: "swatch", style: `background:${color}` }) : null, name);
        b.setAttribute("aria-checked", v === chosen);
        return b;
    }));
    return box;
};

export class Tools {
    #open = null; flat = false;
    /** `painter`, `nozzles()`, which gives the colour of the filament in each, and `settings(o)`, which shows those of a
     *  model, are only needed if there are buttons for them. */
    constructor({ view, scene, changed, remove, pick, painter, nozzles, settings, addBlock }) {
        Object.assign(this, { view, scene, changed, remove, pick, painter, nozzles, settings, addBlock });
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
        for (const b of $("tool-row").children) if (b.dataset.tool === "paint") b.hidden = !!o?.role;
        this.show(o?.role && this.#open === "paint" ? null : this.#open);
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
        if (this.painter?.object && (which !== "paint" || this.painter.object !== o)) this.painter.stop();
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
        const back = el("button", { class: "quiet small", onclick: () => { o.spin = still; this.#refit(o); } }, "As in the file");
        // Where that has no button of its own
        if ([...$("tool-row").children].some((b) => b.dataset.do === "flat")) return [...lines, back];
        return [...lines, el("div", { class: "pair" }, el("button", { class: "quiet small", id: "flat", onclick: () => this.#tapFlat(true) }, "Lay a side flat"), back)];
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

    _paint(o) {
        const p = this.painter, colors = this.nozzles(), box = $("tool-panel");
        const kinds = Object.entries(KINDS).filter(([k]) => k !== "filament" || colors.length > 1);
        if (!kinds.some(([k]) => k === p.kind)) p.set("seam", 1);
        if (p.object !== o) p.start(o).catch((e) => { toast(e.message); if (this.#open === "paint") this.show(null); });
        const again = () => box.replaceChildren(...this._paint(o));
        const ways = p.kind === "filament" ? [...colors.map((c, i) => [String(i + 1), i + 1, c]), ["Erase", 0]] : KINDS[p.kind].ways;
        const size = el("input", { type: "range", min: 1, max: 30, step: 1, value: p.size, ariaLabel: "Brush size", oninput: () => { p.size = Number(size.value); out.textContent = `${p.size} mm`; } });
        const out = el("output", {}, `${p.size} mm`);
        const note = { seam: "Where layers may begin and end", support: "Where supports go, even with supports off", filament: "Printed by this extruder" }[p.kind];
        return [choices(kinds.map(([k, v]) => [v.name, k]), p.kind, (k) => { p.set(k, 1); again(); }, "What to paint"),
            choices(ways, p.way, (w) => p.set(p.kind, w), KINDS[p.kind].name),
            el("div", { class: "brush" }, "Brush", size, out),
            el("div", { class: "foot" }, el("small", {}, note), el("button", { class: "quiet small", onclick: () => p.clear() }, "Clear"))];
    }

    _own(o) {
        const box = $("tool-panel"), again = () => { this.#refit(o); this.update(); box.replaceChildren(...this._own(o)); };
        const colors = this.nozzles(), changed = Object.keys(o.own).length, out = [];
        const role = el("select", { class: "field", id: "role", onchange: () => { o.role = role.value; if (!o.role) o.on = null; again(); } }, ...ROLES.map(([v, name]) => el("option", { value: v }, name)));
        role.value = o.role;
        out.push(el("label", { class: "pick" }, "Use", role));
        if (o.role) {
            const lift = el("input", { class: "field", value: plain(o.lift, 2), inputMode: "decimal", onfocus: () => lift.select(), onchange: () => { const v = number(lift.value); if (Number.isFinite(v)) o.lift = v; again(); } });
            out.push(el("label", { class: "pick" }, "Above the bed, mm", lift));
        }
        if (colors.length > 1 && o.role !== "block") out.push(el("div", { class: "pick" }, "Extruder", choices(colors.map((c, i) => [String(i + 1), i, c]), o.nozzle, (n) => { o.nozzle = n; this.changed(); }, "Extruder")));
        if (o.role !== "block") {
            out.push(el("button", { class: "quiet small", id: "own-settings", onclick: () => this.settings(o) }, changed ? `Its own settings, ${changed} changed` : "Its own settings"));
        }
        if (!o.role) out.push(el("button", { class: "quiet small", id: "add-block", onclick: () => this.addBlock(o) }, "Add a block that changes a part"));
        return out;
    }

    _copy(o) {
        const field = el("input", { class: "field", value: "1", inputMode: "numeric", ariaLabel: "How many copies" });
        const step = (d) => { field.value = Math.max(1, (Math.round(number(field.value)) || 1) + d); };
        const add = () => {
            const n = Math.min(Math.max(Math.round(number(field.value)) || 1, 1), 500);
            for (let i = 0; i < n; i++) this.scene.copy(o);
            this.show(null);
            this.changed(true);
            const out = this.scene.outside().length;
            toast(out ? `${n === 1 ? "Copied" : `Added ${n} copies`}, but ${out} do not fit on the bed` : n === 1 ? "Copied" : `Added ${n} copies`);
        };
        return [el("div", { class: "line" }, el("span"), el("button", { onclick: () => step(-1), ariaLabel: "Fewer" }, "−"), field, el("button", { onclick: () => step(1), ariaLabel: "More" }, "+")),
            el("button", { class: "main small", onclick: add }, "Add copies")];
    }
}
