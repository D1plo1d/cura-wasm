// Painting on models: where seams, supports and other filaments should go. Every triangle has a patch of its own on a
// picture, so a brush is a ball: each dot within it takes on what is painted.

/** Where on a dot's byte each kind is, and what can be said about it */
export const KINDS = {
    seam: { name: "Seam", mask: 3, shift: 0, ways: [["Here", 1], ["Not here", 2], ["Erase", 0]], show: 1 },
    support: { name: "Supports", mask: 12, shift: 2, ways: [["Here", 1], ["Not here", 2], ["Erase", 0]], show: 2 },
    filament: { name: "Filament", mask: 240, shift: 4, ways: [], show: 0 },
};
const TILE = 128;

export class Painter {
    /** `ready(o)`: makes a model paintable, if it is not yet */
    constructor(view, ready) { Object.assign(this, { view, ready }); }
    object = null; kind = "seam"; way = 1;
    /** Across, in millimetres */
    size = 6;
    #due = null; #dirty = new Set();

    async start(o) {
        await this.ready(o);
        this.object = o;
        const brush = this;
        this.view.brush = { object: o, touch: (hit) => this.touch(hit), get size() { return brush.size; } };
        this.#look();
    }
    stop() {
        if (!this.object) return;
        this.object = null;
        this.view.brush = null;
        this.view.marks = 3;
        this.view.draw();
    }
    set(kind, way) { this.kind = kind; this.way = way; this.#look(); }
    // Only what is painted now, so that nothing hides under something else
    #look() { this.view.marks = KINDS[this.kind].show; this.view.draw(); }
    get picture() { return this.view.models.get(this.object.model).picture; }

    /** Takes one kind of paint off the whole model. */
    clear() {
        const { data } = this.picture, keep = 255 & ~KINDS[this.kind].mask;
        for (let i = 0; i < data.length; i++) data[i] &= keep;
        this.picture.changed = true;
        this.view.showPicture(this.object.model);
    }

    touch({ at, to }) {
        const o = this.object, m = this.view.models.get(o.model), t = m.triangles, p = m.picture;
        const { width, height, places, data } = p, { mask, shift } = KINDS[this.kind], bits = this.way << shift, keep = 255 & ~mask;
        // Everything as the model itself sees it. Its size is the same in all directions.
        const s = o.scale[0], back = (v) => [0, 1, 2].map((c) => (o.turn[c] * v[0] + o.turn[3 + c] * v[1] + o.turn[6 + c] * v[2]) / (s * s));
        const c = back(at.map((v, i) => v - o.at[i])), eye = back(to), r = this.size / 2 / s, rr = r * r;
        const [cx, cy, cz] = c, [x0, x1, y0, y1, z0, z1] = [cx - r, cx + r, cy - r, cy + r, cz - r, cz + r];
        for (let i = 0, k = 0; i < t.length; i += 9, k += 6) {
            const ax = t[i], bx = t[i + 3], dx = t[i + 6];
            if ((ax < x0 && bx < x0 && dx < x0) || (ax > x1 && bx > x1 && dx > x1)) continue;
            const ay = t[i + 1], by = t[i + 4], dy = t[i + 7];
            if ((ay < y0 && by < y0 && dy < y0) || (ay > y1 && by > y1 && dy > y1)) continue;
            const az = t[i + 2], bz = t[i + 5], dz = t[i + 8];
            if ((az < z0 && bz < z0 && dz < z0) || (az > z1 && bz > z1 && dz > z1)) continue;
            const e = [bx - ax, by - ay, bz - az], f = [dx - ax, dy - ay, dz - az];
            const n = [e[1] * f[2] - e[2] * f[1], e[2] * f[0] - e[0] * f[2], e[0] * f[1] - e[1] * f[0]];
            // What faces away is on the other side of a wall.
            if (n[0] * eye[0] + n[1] * eye[1] + n[2] * eye[2] > 0) continue;
            // In dots, with the middle of each at a whole number
            const u0 = places[k] * width - 0.5, v0 = places[k + 1] * height - 0.5;
            const eu = places[k + 2] * width - 0.5 - u0, ev = places[k + 3] * height - 0.5 - v0;
            const fu = places[k + 4] * width - 0.5 - u0, fv = places[k + 5] * height - 0.5 - v0;
            const det = eu * fv - ev * fu;
            const [left, right] = [Math.min(0, eu, fu), Math.max(0, eu, fu)], [low, high] = [Math.min(0, ev, fv), Math.max(0, ev, fv)];
            const [ua, ub, va, vb] = [Math.round(u0 + left) - 1, Math.round(u0 + right) + 1, Math.round(v0 + low) - 1, Math.round(v0 + high) + 1];
            const flat = Math.abs(det) < 1e-6;
            const du = flat ? [0, 0, 0] : e.map((_, j) => (e[j] * fv - f[j] * ev) / det), dv = flat ? [0, 0, 0] : e.map((_, j) => (f[j] * eu - e[j] * fu) / det);
            let any = false;
            for (let v = va; v <= vb; v++) {
                for (let u = ua; u <= ub; u++) {
                    const a = u - u0, b = v - v0;
                    const x = ax + a * du[0] + b * dv[0] - cx, y = ay + a * du[1] + b * dv[1] - cy, z = az + a * du[2] + b * dv[2] - cz;
                    if (x * x + y * y + z * z > rr) continue;
                    const at = v * width + u;
                    data[at] = (data[at] & keep) | bits;
                    any = true;
                }
            }
            if (!any) continue;
            for (let v = Math.floor(va / TILE); v <= Math.floor(vb / TILE); v++) {
                for (let u = Math.floor(ua / TILE); u <= Math.floor(ub / TILE); u++) this.#dirty.add(v * 1024 + u);
            }
        }
        p.changed = true;
        this.#due ??= requestAnimationFrame(() => {
            this.#due = null;
            const boxes = [...this.#dirty].map((k) => {
                const [x, y] = [(k % 1024) * TILE, Math.floor(k / 1024) * TILE];
                return [x, y, Math.min(TILE, width - x), Math.min(TILE, height - y)];
            }).filter(([, , w, h]) => w > 0 && h > 0);
            this.#dirty.clear();
            if (this.view.models.has(o.model)) this.view.showPicture(o.model, boxes);
        });
    }
}
