// The models on the bed: where they stand, how they are turned, and finding room for them.

import { times } from "./view.js";

export const still = [1, 0, 0, 0, 1, 0, 0, 0, 1];
const GAP = 6;
let count = 0;

export class Scene {
    objects = [];
    /** How far apart models should be, if there is room for that */
    gap = GAP;
    constructor(view) { this.view = view; view.objects = this.objects; }

    /** `like`: an object to copy the turn and size of */
    add(model, name, like) {
        // `own`: its settings, `kept`: those that it has for the other slicer, by its name,
        // `role`: what it is there for if it is no model, `lift`: how far above the bed, `on`: the model it belongs to
        const o = {
            id: ++count, model, name, spin: like?.spin ?? still, scale: like?.scale ?? [1, 1, 1], x: 0, y: 0,
            nozzle: like?.nozzle ?? 0, own: { ...like?.own }, kept: { ...like?.kept }, role: like?.role ?? "", lift: like?.lift ?? 0, on: like?.on ?? null,
        };
        this.fit(o);
        const [x, y] = this.room(o);
        Object.assign(o, { x, y });
        this.fit(o);
        this.objects.push(o);
        return o;
    }
    remove(o) { this.objects.splice(this.objects.indexOf(o), 1); }
    models() { return this.objects.filter((o) => !o.role); }
    /** Another one like it, with everything that belongs to it */
    copy(o) {
        const c = this.add(o.model, o.name, o);
        for (const p of this.objects.filter((p) => p.on === o)) {
            const q = this.add(p.model, p.name, p);
            q.on = c;
            this.move(q, c.x + p.x - o.x, c.y + p.y - o.y);
        }
        return c;
    }
    /** Puts something in the middle of a model that is to change it. */
    addTo(o, model, name, role) {
        const p = this.add(model, name);
        Object.assign(p, { role, on: o, lift: (o.high[2] - o.low[2] - (p.high[2] - p.low[2])) / 2 });
        this.move(p, o.x, o.y);
        return p;
    }

    /** Works out the rest from `spin`, `scale` and the middle `x`, `y`. Every model stands on the bed. */
    fit(o) {
        o.turn = times(o.spin, [o.scale[0], 0, 0, 0, o.scale[1], 0, 0, 0, o.scale[2]]);
        const [lo, hi] = o.reach = this.view.extent(o.model, o.turn);
        this.#stand(o, lo, hi);
    }
    /** Only moved: the reach stays */
    move(o, x, y) {
        const [dx, dy] = [x - o.x, y - o.y];
        o.x = x; o.y = y;
        this.#stand(o, ...o.reach);
        for (const p of this.objects) if (p.on === o) this.move(p, p.x + dx, p.y + dy);
    }
    #stand(o, lo, hi) {
        o.at = [o.x - (lo[0] + hi[0]) / 2, o.y - (lo[1] + hi[1]) / 2, -lo[2] + (o.role ? o.lift : 0)];
        o.low = lo.map((v, i) => v + o.at[i]);
        o.high = hi.map((v, i) => v + o.at[i]);
    }

    /** The free spot nearest the middle; on a belt, nearest its front */
    room(o, others = this.objects) {
        const some = others.filter((p) => !p.role), far = this.#room(o, some, this.gap);
        return far.out && this.gap > GAP ? this.#room(o, some, GAP).at : far.at;
    }
    #room(o, others, GAP) {
        const b = this.view.bed, [w, d] = [0, 1].map((i) => o.reach[1][i] - o.reach[0][i]);
        const free = (x, y) => others.every((p) =>
            x - w / 2 >= p.high[0] + GAP || x + w / 2 <= p.low[0] - GAP || y - d / 2 >= p.high[1] + GAP || y + d / 2 <= p.low[1] - GAP);
        const mid = (b.x[0] + b.x[1]) / 2, xs = [mid], ys = [b.belt ? b.y[0] + 10 + d / 2 : (b.y[0] + b.y[1]) / 2];
        for (const p of others) {
            xs.push(p.low[0] - GAP - w / 2, p.high[0] + GAP + w / 2, (p.low[0] + p.high[0]) / 2);
            ys.push(p.low[1] - GAP - d / 2, p.high[1] + GAP + d / 2, (p.low[1] + p.high[1]) / 2);
        }
        let best = [xs[0], ys[0]], least = Infinity, outside = true;
        for (const x of new Set(xs)) {
            for (const y of new Set(ys)) {
                const out = x - w / 2 < b.x[0] || x + w / 2 > b.x[1] || y - d / 2 < b.y[0] || (!b.belt && y + d / 2 > b.y[1]);
                const far = (b.belt ? y * 4 + Math.abs(x - mid) : Math.hypot(x - xs[0], y - ys[0])) + (out ? 1e5 : 0);
                if (far < least && free(x, y)) { least = far; best = [x, y]; outside = out; }
            }
        }
        return { at: best, out: outside };
    }
    arrange() {
        const size = (o) => (o.high[0] - o.low[0]) * (o.high[1] - o.low[1]);
        const done = [];
        for (const o of this.models().sort((a, b) => size(b) - size(a))) {
            this.move(o, ...this.room(o, done));
            done.push(o);
        }
    }
    /** What does not fit the printer */
    outside() {
        return this.models().filter((o) => !this.#inside(o));
    }
    /** Whether a model fits when it has the bed for itself */
    alone(o) {
        const [w, d] = [(o.high[0] - o.low[0]) / 2, (o.high[1] - o.low[1]) / 2], y = this.view.bed.belt ? d + 1 : 0;
        return this.#inside({ low: [-w, y - d, o.low[2]], high: [w, y + d, o.high[2]] });
    }
    #inside(o) {
        const b = this.view.bed, top = b.belt ? b.z * Math.sin(b.belt) : b.z, e = 0.05;
        return !(o.low[0] < b.x[0] - e || o.high[0] > b.x[1] + e || o.low[1] < b.y[0] - e
            || (!b.belt && o.high[1] > b.y[1] + e) || o.high[2] > top + e
            || (b.round && Math.hypot(Math.max(-o.low[0], o.high[0]), Math.max(-o.low[1], o.high[1])) > b.x[1] * 1.42));
    }

    placed() { return this.objects.map((o) => [o.model, [...o.turn, ...o.at]]); }
    /** Where everything goes on another bed: just where it would if that was the only one, and nobody moved anything */
    placesOn({ bed, gap }, each) {
        const s = new Scene({ bed }), twin = new Map(this.objects.map((o) => [o, { ...o }]));
        for (const o of twin.values()) { o.on = twin.get(o.on) ?? null; s.objects.push(o); }
        s.gap = gap;
        s.arrange();
        return s.job(each).objects.map((o) => o.place);
    }
    /** All that the slicer has to know. `each`: every model by itself, so those that are beside the bed go to its middle */
    job(each) {
        const by = new Map(!each ? [] : this.outside().map((o) => [o, [-o.x, this.view.bed.belt ? 0 : -o.y]]));
        return {
            each,
            objects: this.objects.map((o) => {
                const [x, y] = by.get(o) || by.get(o.on) || [0, 0], [a, b, z] = o.at;
                return { model: o.model, place: [...o.turn, a + x, b + y, z], name: o.name, nozzle: o.nozzle, own: o.own, role: o.role };
            }),
        };
    }
}
