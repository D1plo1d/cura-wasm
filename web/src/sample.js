// A part of our own to try things with: a fluted, twisted column with a waist and a cap.
// The speed test slices it too, so its shape must not change without new reference times.

/** Triangles, nine numbers each */
export function samplePart(around = 420, up = 260) {
    const height = 60, ring = [];
    for (let k = 0; k <= up; k++) {
        const t = k / up, z = t * height;
        const body = 17 - 6.5 * Math.sin(Math.PI * Math.min(t / 0.8, 1)) ** 2 + (t > 0.8 ? 5 * Math.sin((t - 0.8) / 0.2 * Math.PI) : 0);
        const flute = 1.5 * Math.min(1, t * 8) * Math.min(1, (1 - t) * 8);
        for (let i = 0; i < around; i++) {
            const a = i / around * 2 * Math.PI;
            const r = body + flute * Math.cos(11 * a + t * 5) + 0.35 * flute * Math.sin(3 * a - t * 9);
            ring.push([Math.cos(a) * r, Math.sin(a) * r, z]);
        }
    }
    const out = new Float32Array((up * around * 2 + around * 2) * 9);
    let o = 0;
    const put = (...p) => { for (const v of p) { out.set(v, o); o += 3; } };
    for (let k = 0; k < up; k++) {
        for (let i = 0; i < around; i++) {
            const [a, b] = [ring[k * around + i], ring[k * around + (i + 1) % around]];
            const [c, d] = [ring[(k + 1) * around + i], ring[(k + 1) * around + (i + 1) % around]];
            put(a, b, d, a, d, c);
        }
    }
    for (let i = 0; i < around; i++) {
        put([0, 0, 0], ring[(i + 1) % around], ring[i]);
        put([0, 0, height], ring[up * around + i], ring[up * around + (i + 1) % around]);
    }
    return out;
}

/** The same as a binary STL file */
export function toStl(t) {
    const n = t.length / 9, b = new ArrayBuffer(84 + n * 50), v = new DataView(b);
    v.setUint32(80, n, true);
    for (let i = 0; i < n; i++) for (let k = 0; k < 9; k++) v.setFloat32(96 + i * 50 + k * 4, t[i * 9 + k], true);
    return b;
}
