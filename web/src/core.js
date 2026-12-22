// The layer slider. It draws each layer as long as it takes to print, in the colours of what is
// printed there, so that the slow and the hollow parts of a print can be seen at once.

import { $, plain } from "./dom.js";
import { LINES } from "./view.js";

const ORDER = [1, 2, 3, 6, 7, 10, 5, 8];

export class Core {
    constructor(onLayer) {
        this.onLayer = onLayer;
        this.canvas = $("core");
        const pick = (e) => {
            const r = this.canvas.getBoundingClientRect();
            this.set(Math.round((1 - (e.clientY - r.top) / r.height) * (this.count - 1)));
        };
        this.canvas.onpointerdown = (e) => { this.canvas.setPointerCapture(e.pointerId); pick(e); };
        this.canvas.onpointermove = (e) => { if (e.buttons || e.pointerType === "touch") pick(e); };
        this.canvas.onkeydown = (e) => {
            const by = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1, PageUp: 10, PageDown: -10, Home: -1e9, End: 1e9 }[e.key];
            if (!by) return;
            e.preventDefault();
            this.set(this.layer + by * (e.shiftKey ? 10 : 1));
        };
        this.canvas.onwheel = (e) => { e.preventDefault(); this.set(this.layer - Math.sign(e.deltaY)); };
        new ResizeObserver(() => this.draw()).observe(this.canvas);
        matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => this.draw());
    }

    /** Works out from the path what each layer spends its time on. */
    load(path, layers, height) {
        this.count = layers.length - 1;
        this.height = height;
        this.spent = new Float32Array(this.count * ORDER.length);
        const at = new Int8Array(12).fill(ORDER.length - 1);
        ORDER.forEach((k, i) => { at[k] = i; });
        const bits = new Uint32Array(path.buffer, path.byteOffset, path.length);
        for (let l = 0; l < this.count; l++) {
            for (let i = Math.max(layers[l], 1); i < layers[l + 1]; i++) {
                const p = i * 4, b = bits[p + 3], speed = b >>> 20;
                if (!speed) continue;
                const d = Math.hypot(path[p] - path[p - 4], path[p + 1] - path[p - 3], path[p + 2] - path[p - 2]);
                this.spent[l * ORDER.length + at[Math.min(b & 255, 11)]] += d / speed;
            }
        }
        this.layer = this.count - 1;
        this.canvas.setAttribute("aria-valuemin", 1);
        this.canvas.setAttribute("aria-valuemax", this.count);
        this.draw();
    }
    set(layer) {
        layer = Math.min(Math.max(layer, 0), this.count - 1);
        if (layer === this.layer) return;
        this.layer = layer;
        this.draw();
        this.onLayer(layer);
    }

    draw() {
        const c = this.canvas, ratio = Math.min(devicePixelRatio || 1, 3);
        const [w, h] = [c.clientWidth * ratio, c.clientHeight * ratio].map(Math.round);
        if (!w || !h || !this.count) return;
        if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
        const g = c.getContext("2d"), n = ORDER.length;
        g.clearRect(0, 0, w, h);
        // One bar per layer, or per two pixels where there are more layers than that
        const bars = Math.min(this.count, Math.floor(h / Math.max(2, ratio))), sums = [];
        for (let i = 0; i < bars; i++) {
            const [a, b] = [Math.floor(i * this.count / bars), Math.max(Math.floor((i + 1) * this.count / bars), 1)];
            const s = new Float32Array(n + 1);
            for (let l = a; l < Math.max(b, a + 1); l++) for (let k = 0; k < n; k++) s[k] += this.spent[l * n + k];
            for (let k = 0; k < n; k++) { s[k] /= Math.max(b - a, 1); s[n] += s[k]; }
            sums.push([s, a]);
        }
        // A first layer that takes ten times as long must not flatten all the others.
        const long = sums.map(([s]) => s[n]).sort((a, b) => a - b), full = long[Math.floor(long.length * 0.9)] || 1;
        const each = h / bars, gap = each > 5 * ratio ? ratio : 0;
        sums.forEach(([s, a], i) => {
            const y = h - (i + 1) * each;
            let x = 0;
            const k = Math.min(1, full / s[n]) / full * (w - 6 * ratio);
            g.globalAlpha = a <= this.layer ? 1 : 0.22;
            for (let f = 0; f < n; f++) {
                if (!s[f]) continue;
                g.fillStyle = LINES[ORDER[f]][1];
                g.fillRect(x, y, s[f] * k + 0.5, each - gap + (gap ? 0 : 0.5));
                x += s[f] * k;
            }
        });
        g.globalAlpha = 1;
        const y = h * (1 - (this.layer + 1) / this.count);
        g.fillStyle = getComputedStyle(c).color;
        g.fillRect(0, Math.max(0, Math.min(y - ratio, h - 2 * ratio)), w, 2 * ratio);
        const label = $("scrub-label");
        label.style.top = `${Math.min(Math.max((y / ratio), 14), c.clientHeight - 14)}px`;
        label.textContent = `${this.layer + 1} of ${this.count}`;
        c.setAttribute("aria-valuenow", this.layer + 1);
        c.setAttribute("aria-valuetext", `Layer ${this.layer + 1} of ${this.count}, ${plain(this.height * (this.layer + 1), 2)} mm`);
    }
}
