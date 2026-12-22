export const $ = (id) => document.getElementById(id);

/** An element: `el("p", { class: "a" }, "text", child)`. Text is always text, never markup. */
export function el(tag, props = {}, ...children) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(props)) {
        if (k === "class") e.className = v;
        else if (k === "style") e.style.cssText = v;
        else if (k.startsWith("on") || k in e) e[k] = v;
        else if (v !== undefined) e.setAttribute(k, v);
    }
    e.append(...children.filter((c) => c != null));
    return e;
}

let hide;
export function toast(text) {
    const t = $("toast");
    t.textContent = text;
    t.classList.add("on");
    clearTimeout(hide);
    hide = setTimeout(() => t.classList.remove("on"), 2600);
}

export function duration(s) {
    const m = Math.max(1, Math.round(s / 60)), h = Math.floor(m / 60), d = Math.floor(h / 24);
    if (d) return `${d} d ${h % 24} h`;
    return h ? `${h} h ${m % 60} min` : `${m} min`;
}
/** A number as people write it: no trailing zeros, no rounding noise */
export const plain = (v, digits = 4) => String(+Number(v).toFixed(digits));
export const number = (text) => {
    const t = String(text).trim().replace(",", ".");
    return t === "" ? NaN : Number(t);
};

const night = matchMedia("(prefers-color-scheme: dark)"), root = document.documentElement;
/** Dark or light, as the device has it or as a page around this one asks */
export const isDark = () => (root.dataset.theme ? root.dataset.theme === "dark" : night.matches);
export function onTheme(f) {
    night.addEventListener("change", f);
    new MutationObserver(f).observe(root, { attributeFilter: ["data-theme"] });
}
