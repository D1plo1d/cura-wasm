// The models on the bed: where they stand, how they are turned, and finding room for them.

import { times } from "./view.js";

export const still = [1, 0, 0, 0, 1, 0, 0, 0, 1];
const GAP = 6;

export class Scene {
    objects = [];
    constructor(view) { this.view = view; view.objects = this.objects; }

    /** `like`: an object to copy the turn and size of */
    add(model, name, like) {
        const o = { model, name, spin: like?.spin ?? still, scale: like?.scale ?? [1, 1, 1], x: 0, y: 0 };
        this.fit(o);
        const [x, y] = this.room(o);
        Object.assign(o, { x, y });
        this.fit(o);
        this.objects.push(o);
        return o;
    }
    remove(o) { this.objects.splice(this.objects.indexOf(o), 1); }

    /** Works out the rest from `spin`, `scale` and the middle `x`, `y`. Every model stands on the bed. */
    fit(o) {
        o.turn = times(o.spin, [o.scale[0], 0, 0, 0, o.scale[1], 0, 0, 0, o.scale[2]]);
        const [lo, hi] = o.reach = this.view.extent(o.model, o.turn);
        this.#stand(o, lo, hi);
    }
    /** Only moved: the reach stays */
    move(o, x, y) { o.x = x; o.y = y; this.#stand(o, ...o.reach); }
    #stand(o, lo, hi) {
        o.at = [o.x - (lo[0] + hi[0]) / 2, o.y - (lo[1] + hi[1]) / 2, -lo[2]];
        o.low = lo.map((v, i) => v + o.at[i]);
        o.high = hi.map((v, i) => v + o.at[i]);
    }

    /** The free spot nearest the middle; on a belt, nearest its front */
    room(o, others = this.objects) {
        const b = this.view.bed, [w, d] = [0, 1].map((i) => o.reach[1][i] - o.reach[0][i]);
        const free = (x, y) => others.every((p) =>
            x - w / 2 >= p.high[0] + GAP || x + w / 2 <= p.low[0] - GAP || y - d / 2 >= p.high[1] + GAP || y + d / 2 <= p.low[1] - GAP);
        const mid = (b.x[0] + b.x[1]) / 2, xs = [mid], ys = [b.belt ? b.y[0] + 10 + d / 2 : (b.y[0] + b.y[1]) / 2];
        for (const p of others) {
            xs.push(p.low[0] - GAP - w / 2, p.high[0] + GAP + w / 2, (p.low[0] + p.high[0]) / 2);
            ys.push(p.low[1] - GAP - d / 2, p.high[1] + GAP + d / 2, (p.low[1] + p.high[1]) / 2);
        }
        let best = [xs[0], ys[0]], least = Infinity;
        for (const x of new Set(xs)) {
            for (const y of new Set(ys)) {
                const out = x - w / 2 < b.x[0] || x + w / 2 > b.x[1] || y - d / 2 < b.y[0] || (!b.belt && y + d / 2 > b.y[1]);
                const far = (b.belt ? y * 4 + Math.abs(x - mid) : Math.hypot(x - xs[0], y - ys[0])) + (out ? 1e5 : 0);
                if (far < least && free(x, y)) { least = far; best = [x, y]; }
            }
        }
        return best;
    }
    arrange() {
        const size = (o) => (o.high[0] - o.low[0]) * (o.high[1] - o.low[1]);
        const done = [];
        for (const o of [...this.objects].sort((a, b) => size(b) - size(a))) {
            this.move(o, ...this.room(o, done));
            done.push(o);
        }
    }
    /** What does not fit the printer */
    outside() {
        const b = this.view.bed, top = b.belt ? b.z * Math.sin(b.belt) : b.z, e = 0.05;
        return this.objects.filter((o) => o.low[0] < b.x[0] - e || o.high[0] > b.x[1] + e || o.low[1] < b.y[0] - e
            || (!b.belt && o.high[1] > b.y[1] + e) || o.high[2] > top + e
            || (b.round && Math.hypot(Math.max(-o.low[0], o.high[0]), Math.max(-o.low[1], o.high[1])) > b.x[1] * 1.42));
    }
    placed() { return this.objects.map((o) => [o.model, [...o.turn, ...o.at]]); }
}
