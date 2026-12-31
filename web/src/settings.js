// The sheet with every setting of Cura that this printer has, by category or by search.

import { $, el, number, plain } from "./dom.js";

const HIDDEN = new Set(["polygon", "polygons", "extruder", "optional_extruder"]);

export class Settings {
    #rows = new Map(); #about; #shape = "";
    /** Whose settings are shown: nobody's in particular, `{ nozzle }`, or `{ object }` */
    who = {};
    /** `change(key, value)`: a new value, or undefined for the profile's own. `look(who)`, if it can show those of a
     *  nozzle or a model too: has to end in `show` with them */
    constructor(change, look) {
        this.change = change;
        this.look = look;
        $("find-setting").oninput = () => this.#build();
        $("reset-all").onclick = () => change(null);
    }

    show(about) {
        this.#about = about;
        this.all = about.settings.filter((s) => !HIDDEN.has(s.kind));
        const count = this.all.filter((s) => "original" in s).length;
        $("changed").textContent = count ? `${count} changed` : "";
        $("reset-all").hidden = !count;
        if (!$("settings").open) return;
        this.#tabs();
        const shape = this.#kind();
        if (shape !== this.#shape) return this.#build();
        for (const s of this.all) this.#rows.get(s.key)?.update(s);
    }
    #kind() { return `${this.#about.printer.id} ${this.who.nozzle ?? ""} ${this.who.object?.id ?? ""}`; }
    /** All nozzles, or one of them */
    #tabs() {
        const box = $("setting-tabs"), { object, nozzle } = this.who, n = this.#about.nozzles?.length || 1;
        if (!box) return;
        $("settings").querySelector("h2").textContent = object ? object.name : "All settings";
        $("settings").querySelector("header p").hidden = !object;
        box.hidden = n < 2 || !!object;
        box.replaceChildren(...["All extruders", ...Array.from({ length: n }, (_, i) => String(i + 1))].map((name, i) => {
            const b = el("button", { role: "radio", onclick: () => this.look(i ? { nozzle: i - 1 } : {}) }, name);
            b.setAttribute("aria-checked", (nozzle ?? -1) === i - 1);
            return b;
        }));
    }
    open() {
        $("find-setting").value = "";
        $("settings").showModal();
        this.#tabs();
        this.#build();
    }

    #build() {
        this.#shape = this.#kind();
        this.#rows.clear();
        const list = $("setting-list"), words = $("find-setting").value.toLowerCase().split(/\s+/).filter(Boolean);
        if (words.length) {
            const found = this.all.filter((s) => {
                const text = `${s.label} ${s.key.replaceAll("_", " ")}`.toLowerCase();
                return words.every((w) => text.includes(w));
            }).sort((a, b) => (b.enabled && !b.idle) - (a.enabled && !a.idle));
            list.replaceChildren(...found.slice(0, 80).map((s) => this.#row(s, true)));
            if (!found.length) list.append(el("p", { class: "none" }, "No setting has that name. Try a shorter word."));
            return;
        }
        const changed = this.all.filter((s) => "original" in s);
        const groups = this.#about.categories.map(([key, label]) => [label, this.all.filter((s) => s.category === key)]);
        // The machine comes last: it is set once, if ever.
        groups.sort((a, b) => (a[1][0]?.category === "machine_settings") - (b[1][0]?.category === "machine_settings"));
        if (changed.length) groups.unshift(["Changed", changed]);
        list.replaceChildren(...groups.filter(([, s]) => s.some((o) => !o.idle)).map(([label, some]) => {
            const d = el("details", {}, el("summary", {}, label));
            const keys = some.map((s) => s.key);
            d.ontoggle = () => {
                if (d.open && d.childElementCount === 1) {
                    const now = new Map(this.all.map((s) => [s.key, s]));
                    d.append(...keys.map((k) => this.#row(now.get(k), label === "Changed")));
                }
            };
            if (label === "Changed") d.open = true;
            return d;
        }));
    }

    #row(s, always) {
        const id = `s-${s.key}`, set = (v) => this.change(s.key, v);
        let field, put;
        if (s.kind === "bool") {
            field = el("input", { type: "checkbox", id, onchange: () => set(field.checked) });
            field.setAttribute("role", "switch");
            put = (n) => { field.checked = n.value === true; };
        } else if (s.options) {
            field = el("select", { class: "field", id, onchange: () => set(field.value) },
                ...s.options.map(([k, v]) => el("option", { value: k }, v)));
            put = (n) => { field.value = n.value; };
        } else if (s.kind === "float" || s.kind === "int") {
            // Answers to earlier changes come late, and must not take away what is being typed.
            let typing = false;
            field = el("input", { class: "field", id, inputMode: "decimal", autocomplete: "off", onfocus: () => { typing = false; field.select(); }, oninput: () => { typing = true; } });
            field.onchange = () => {
                typing = false;
                const v = number(field.value), n = row.setting;
                let wrong = "";
                if (!Number.isFinite(v) || (s.kind === "int" && !Number.isInteger(v))) wrong = s.kind === "int" ? "This has to be a whole number." : "This has to be a number.";
                else if (n.min !== undefined && v < n.min) wrong = `At least ${plain(n.min)}${n.unit || ""}`;
                else if (n.max !== undefined && v > n.max) wrong = `At most ${plain(n.max)}${n.unit || ""}`;
                bad.textContent = wrong;
                if (!wrong) set(v);
            };
            put = (n) => { if (document.activeElement !== field || !(typing || bad.textContent)) field.value = plain(n.value); };
        } else {
            const long = /gcode/.test(s.key) || String(s.value).includes("\n");
            field = el(long ? "textarea" : "input", { class: "field", id, spellcheck: false, autocomplete: "off", onchange: () => set(field.value) });
            put = (n) => { if (document.activeElement !== field) field.value = n.value; };
        }
        const bad = el("p", { class: "bad" });
        const undo = el("button", { class: "undo", onclick: () => { bad.textContent = ""; set(undefined); } }, "Undo");
        undo.setAttribute("aria-label", `Undo the change to ${s.label}`);
        const about = el("p", { class: "about", hidden: true }, s.idle ? `Not ported yet, so it changes nothing. ${s.about}` : s.about);
        const label = el("button", { class: "label", onclick: () => { about.hidden = !about.hidden; } }, s.label);
        label.setAttribute("aria-label", `${s.label}: what it does`);
        field.setAttribute("aria-label", s.label);
        const long = field.tagName === "TEXTAREA";
        const row = el("div", { class: "setting", style: `padding-left:${always ? 0 : Math.min(s.depth, 4) * 12}px` },
            el("div", { class: "line" }, label, undo, long ? null : field, s.kind === "float" || s.kind === "int" ? el("span", { class: "unit" }, s.unit || "") : null),
            long ? field : null, bad, about);
        row.update = (n) => {
            row.setting = n;
            row.hidden = (!n.enabled || !!n.idle) && !always;
            row.classList.toggle("off", !n.enabled || !!n.idle);
            undo.hidden = !("original" in n);
            put(n);
        };
        row.update(s);
        // The same setting can be in two lists.
        const other = this.#rows.get(s.key);
        this.#rows.set(s.key, other ? { update: (n) => { other.update(n); row.update(n); } } : row);
        return row;
    }
}
