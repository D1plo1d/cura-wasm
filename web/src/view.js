// The 3D view: bed or belt, models, and the finished toolpath. Plain WebGL 2, drawn only when
// something changed, so that a phone stays cool.

import { isDark, onTheme } from "./dom.js";

const { sin, cos, min, max, hypot, PI } = Math;
const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const norm = (a) => { const l = hypot(...a) || 1; return a.map((v) => v / l); };

/** Row by row: a 3x3 matrix applied to a point */
export const apply = (m, p) => [0, 3, 6].map((r) => m[r] * p[0] + m[r + 1] * p[1] + m[r + 2] * p[2]);
export const times = (a, b) => [0, 1, 2].flatMap((r) => [0, 1, 2].map((c) =>
    a[r * 3] * b[c] + a[r * 3 + 1] * b[3 + c] + a[r * 3 + 2] * b[6 + c]));
export const turn = (axis, degrees) => {
    const [s, c] = [sin(degrees * PI / 180), cos(degrees * PI / 180)];
    return [[1, 0, 0, 0, c, -s, 0, s, c], [c, 0, s, 0, 1, 0, -s, 0, c], [c, -s, 0, s, c, 0, 0, 0, 1]][axis];
};
/** The turn that brings direction `a` to `b` */
export const turnTo = (a, b) => {
    const v = cross(a, b), c = dot(a, b);
    if (c < -0.99999) return turn(Math.abs(a[0]) < 0.9 ? 0 : 1, 180);
    const k = 1 / (1 + c), [x, y, z] = v;
    return [c + k * x * x, k * x * y - z, k * x * z + y, k * x * y + z, c + k * y * y, k * y * z - x, k * x * z - y, k * y * z + x, c + k * z * z];
};

const MODEL_VS = `#version 300 es
layout(location=0) in vec3 p; layout(location=1) in vec2 place;
uniform mat4 view; uniform mat3 turn; uniform vec3 move;
out vec3 at; out vec2 on;
void main() { at = turn * p + move; on = place; gl_Position = view * vec4(at, 1.); }`;
const MODEL_FS = `#version 300 es
precision highp float; precision highp int; precision highp usampler2D;
in vec3 at; in vec2 on; out vec4 o;
uniform vec3 color, eye, up; uniform float steep, picked, alpha; uniform vec3 lo, hi;
uniform usampler2D picture; uniform int show; uniform vec3 colors[16], marks[5];
void main() {
  vec3 base = color;
  uint dot_ = show > 0 ? texelFetch(picture, ivec2(on * vec2(textureSize(picture, 0))), 0).r : 0u;
  if (dot_ >> 4 > 0u) base = colors[int(dot_ >> 4) - 1];
  vec3 n = normalize(cross(dFdx(at), dFdy(at)));
  vec3 e = normalize(eye - at);
  if (dot(n, e) < 0.) n = -n;
  float l = .50 + .38 * max(dot(n, normalize(vec3(-.35, -.5, .9))), 0.) + .16 * max(dot(n, e), 0.);
  vec3 c = base * l + .05 * pow(max(dot(reflect(-e, n), normalize(vec3(-.35, -.5, .9))), 0.), 24.);
  // Stripes where it would hang in the air
  if (dot(n, up) < -steep && at.z > .15) {
    float s = step(.5, fract((at.x + at.y + at.z) / 2.2));
    c = mix(c, vec3(.93, .33, .16) * (.65 + .35 * l), .35 + .45 * s);
  }
  int seam = int(dot_ & 3u), held = int(dot_ >> 2 & 3u);
  if (held > 0 && (show & 2) > 0) c = mix(c, marks[2 + held] * l, .8);
  if (seam > 0 && (show & 1) > 0) c = mix(c, marks[seam] * l, .85);
  if (any(lessThan(at, lo)) || any(greaterThan(at, hi))) {
    float s = step(.5, fract((gl_FragCoord.x + gl_FragCoord.y) / 14.));
    c = mix(c, vec3(.45, .47, .5), .55 + .3 * s);
  }
  c += picked * (.10 + .22 * pow(1. - max(dot(n, e), 0.), 2.));
  o = vec4(c * alpha, alpha);
}`;
const FLAT_VS = `#version 300 es
layout(location=0) in vec3 p; uniform mat4 view; out vec2 at;
void main() { at = p.xy; gl_Position = view * vec4(p, 1.); }`;
const FLAT_FS = `#version 300 es
precision highp float;
in vec2 at; out vec4 o; uniform vec4 fill, rule; uniform float belt, scale; uniform vec4 box;
float lines(vec2 p, float every) {
  vec2 w = fwidth(p) * scale, g = abs(fract(p / every - .5) - .5) * every;
  vec2 a = 1. - smoothstep(vec2(0.), w * 1.3, g);
  return max(a.x, a.y) * clamp(every / (6. * max(w.x, w.y)), 0., 1.);
}
void main() {
  float g = max(lines(at - box.xy, 10.) * .45, lines(at - box.xy, 50.));
  vec4 c = mix(fill, rule, g * rule.a);
  float fade = 1.;
  if (belt > .5) fade = 1. - smoothstep(box.w - 120., box.w, at.y);
  o = vec4(c.rgb, fill.a * fade);
}`;
// Each stretch of the path is a strip that always faces the eye and is lit like a rounded bead.
const PATH_VS = `#version 300 es
precision highp float; precision highp int;
layout(location=0) in vec3 a; layout(location=1) in vec3 b; layout(location=2) in uint bits;
uniform mat4 view; uniform vec3 eye, up; uniform float height, travel, dim; uniform int current;
uniform vec3 colors[12];
out vec3 normal, side; out float u; flat out vec3 color; out vec3 toEye;
void main() {
  int kind = int(bits & 255u); float w = float((bits >> 8) & 4095u) * .01;
  bool moves = kind == 8 || kind == 9 || kind == 0;
  vec2 q = vec2(gl_VertexID & 1, gl_VertexID >> 1);
  if ((moves && travel < .5) || a == b) { gl_Position = vec4(2., 2., 2., 1.); return; }
  if (moves) w = .12;
  vec3 d = normalize(b - a), p = mix(a, b, q.x);
  vec3 e = normalize(eye - p);
  vec3 s = normalize(cross(d, e)); vec3 f = cross(s, d);
  float h = moves ? w : height;
  float tall = dot(s, up), wide = length(s - up * tall);
  float half_ = .5 * sqrt(w * w * wide * wide + h * h * tall * tall);
  u = q.y * 2. - 1.;
  p += s * u * half_ + d * (q.x * 2. - 1.) * min(w, h) * .4 - up * (moves ? 0. : h * .5);
  side = s; normal = f; toEye = e;
  color = colors[kind];
  if (gl_InstanceID < current) color = mix(color, vec3(dot(color, vec3(.33))), dim) * (1. - dim * .25);
  gl_Position = view * vec4(p, 1.);
}`;
const PATH_FS = `#version 300 es
precision highp float;
in vec3 normal, side, toEye; in float u; flat in vec3 color; out vec4 o;
void main() {
  vec3 n = normalize(normal * sqrt(max(1. - u * u, 0.)) + side * u);
  float l = .46 + .5 * max(dot(n, normalize(vec3(-.35, -.5, .9))), 0.) + .14 * max(dot(n, toEye), 0.);
  o = vec4(color * l, 1.);
}`;

/** What is painted: 1 and 2 for the seam, and 3 and 4 for supports, each wanted and unwanted */
export const MARKS = [null, "#1f9d57", "#c8322b", "#1d8fa6", "#a03a9c"];
/** What is no model, by its role */
const ROLES = { change: "#3f6fe0", fill: "#ee8a2f", support: "#38a7b8", block: "#d0402b" };
const hex = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16) / 255);
/** By the engine's number for each kind of line */
export const LINES = {
    1: ["Outer wall", "#e0523f"], 2: ["Inner wall", "#4fae5b"], 3: ["Top and bottom", "#e8b83a"], 6: ["Infill", "#ee8a2f"],
    7: ["Support", "#38a7b8"], 10: ["Support interface", "#6f86e0"], 5: ["Skirt or brim", "#8fa3ad"], 11: ["Wipe tower", "#b07cc6"],
    8: ["Travel", "#7d8a96"], 9: ["Travel, retracted", "#4a78d6"],
};

export class View {
    objects = [];        // { id, model, turn, at: [x, y, z], low, high }
    models = new Map();  // id -> { triangles, vao, count, picture: { width, height, data, texture } }
    bed = { x: [-100, 100], y: [-100, 100], z: 200, belt: 0, round: false };
    color = "#ffc924";
    /** Of the filament in each nozzle, if there are several */
    colors = [];
    /** Which marks of the paint can be seen: 1 for the seam, 2 for supports */
    marks = 3;
    /** While painting: the one that is painted, and what to do with each spot of it that is touched */
    brush = null;
    steep = Math.SQRT1_2;
    selected = null;
    showTravel = false;
    path = null;
    layer = 0;
    onPick = () => {}; onMove = () => {}; onMoved = () => {};
    #cam = { yaw: -0.6, pitch: 0.5, dist: 420, at: [0, 0, 20] };
    #glide = null;

    constructor(canvas) {
        this.canvas = canvas;
        const gl = this.gl = canvas.getContext("webgl2", { antialias: true, alpha: true, premultipliedAlpha: true });
        if (!gl) throw new Error("This browser cannot show 3D.");
        onTheme(() => this.draw());
        this.#programs();
        canvas.addEventListener("webglcontextlost", (e) => e.preventDefault());
        canvas.addEventListener("webglcontextrestored", () => location.reload());
        new ResizeObserver(() => this.draw()).observe(canvas);
        this.#gestures();
    }

    #programs() {
        const gl = this.gl;
        const make = (vs, fs) => {
            const p = gl.createProgram();
            for (const [t, s] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
                const sh = gl.createShader(t);
                gl.shaderSource(sh, s); gl.compileShader(sh);
                if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(sh));
                gl.attachShader(p, sh);
            }
            gl.linkProgram(p);
            const u = {};
            for (let i = 0; i < gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS); i++) {
                const { name } = gl.getActiveUniform(p, i);
                u[name.replace("[0]", "")] = gl.getUniformLocation(p, name);
            }
            return { p, u };
        };
        this.modelProgram = make(MODEL_VS, MODEL_FS);
        this.flatProgram = make(FLAT_VS, FLAT_FS);
        this.pathProgram = make(PATH_VS, PATH_FS);
        this.bedVao = gl.createVertexArray();
        this.bedBuffer = gl.createBuffer();
        gl.bindVertexArray(this.bedVao);
        gl.bindBuffer(gl.ARRAY_BUFFER, this.bedBuffer);
        gl.enableVertexAttribArray(0);
        gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 0, 0);
        this.pathVao = gl.createVertexArray();
        // For models without paint
        this.blank = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, this.blank);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8UI, 1, 1, 0, gl.RED_INTEGER, gl.UNSIGNED_BYTE, new Uint8Array(4));
    }

    /** `picture`: `{ width, height, places, data }` of a model that can be painted */
    addModel(id, triangles, picture) {
        const gl = this.gl, vao = gl.createVertexArray(), buffer = gl.createBuffer();
        gl.bindVertexArray(vao);
        gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
        gl.bufferData(gl.ARRAY_BUFFER, triangles, gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0);
        gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 0, 0);
        const m = { triangles, vao, buffer, count: triangles.length / 3 };
        if (picture) {
            m.places = gl.createBuffer();
            gl.bindBuffer(gl.ARRAY_BUFFER, m.places);
            gl.bufferData(gl.ARRAY_BUFFER, picture.places, gl.STATIC_DRAW);
            gl.enableVertexAttribArray(1);
            gl.vertexAttribPointer(1, 2, gl.FLOAT, false, 0, 0);
            const texture = gl.createTexture();
            gl.bindTexture(gl.TEXTURE_2D, texture);
            for (const k of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, k, gl.NEAREST);
            for (const k of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, k, gl.CLAMP_TO_EDGE);
            m.picture = { ...picture, texture };
            this.models.set(id, m);
            return this.showPicture(id);
        }
        this.models.set(id, m);
    }
    /** Brings what was painted to the screen. `boxes`: only those parts, `[x, y, width, height]` each */
    showPicture(id, boxes) {
        const gl = this.gl, { width, height, data, texture } = this.models.get(id).picture;
        gl.bindTexture(gl.TEXTURE_2D, texture);
        gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
        if (!boxes) gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8UI, width, height, 0, gl.RED_INTEGER, gl.UNSIGNED_BYTE, data);
        gl.pixelStorei(gl.UNPACK_ROW_LENGTH, width);
        for (const [x, y, w, h] of boxes || []) {
            gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, x);
            gl.pixelStorei(gl.UNPACK_SKIP_ROWS, y);
            gl.texSubImage2D(gl.TEXTURE_2D, 0, x, y, w, h, gl.RED_INTEGER, gl.UNSIGNED_BYTE, data);
        }
        for (const k of [gl.UNPACK_SKIP_PIXELS, gl.UNPACK_SKIP_ROWS, gl.UNPACK_ROW_LENGTH]) gl.pixelStorei(k, 0);
        gl.pixelStorei(gl.UNPACK_ALIGNMENT, 4);
        this.draw();
    }
    removeModel(id) {
        const m = this.models.get(id);
        if (!m) return;
        this.gl.deleteBuffer(m.buffer);
        if (m.picture) { this.gl.deleteBuffer(m.places); this.gl.deleteTexture(m.picture.texture); }
        this.gl.deleteVertexArray(m.vao);
        this.models.delete(id);
    }
    /** How far a model reaches when turned by `m` */
    extent(id, m) {
        const t = this.models.get(id).triangles, lo = [1e9, 1e9, 1e9], hi = [-1e9, -1e9, -1e9];
        for (let i = 0; i < t.length; i += 3) {
            for (let r = 0; r < 3; r++) {
                const v = m[r * 3] * t[i] + m[r * 3 + 1] * t[i + 1] + m[r * 3 + 2] * t[i + 2];
                if (v < lo[r]) lo[r] = v;
                if (v > hi[r]) hi[r] = v;
            }
        }
        return [lo, hi];
    }

    setPath(path, layers, height) {
        const gl = this.gl;
        if (this.pathBuffer) gl.deleteBuffer(this.pathBuffer);
        this.pathBuffer = null;
        this.path = path && { layers, height, count: path.length / 4 };
        if (path) {
            this.pathBuffer = gl.createBuffer();
            gl.bindVertexArray(this.pathVao);
            gl.bindBuffer(gl.ARRAY_BUFFER, this.pathBuffer);
            gl.bufferData(gl.ARRAY_BUFFER, path, gl.STATIC_DRAW);
            for (const [i, at] of [[0, 0], [1, 16]]) {
                gl.enableVertexAttribArray(i);
                gl.vertexAttribPointer(i, 3, gl.FLOAT, false, 16, at);
                gl.vertexAttribDivisor(i, 1);
            }
            gl.enableVertexAttribArray(2);
            gl.vertexAttribIPointer(2, 1, gl.UNSIGNED_INT, 16, 28);
            gl.vertexAttribDivisor(2, 1);
            this.layer = layers.length - 2;
        }
        this.draw();
    }

    /** Moves the camera so that everything fits. */
    frame(now = false) {
        const lo = [1e9, 1e9, 0], hi = [-1e9, -1e9, 0];
        for (const o of this.objects) for (let i = 0; i < 3; i++) { lo[i] = min(lo[i], o.low[i]); hi[i] = max(hi[i], o.high[i]); }
        const b = this.bed, far = b.belt ? 160 : b.y[1];
        if (!this.objects.length) { lo[0] = b.x[0]; hi[0] = b.x[1]; lo[1] = b.y[0]; hi[1] = far; hi[2] = 10; }
        const size = max(hypot(...sub(hi, lo)), 60) * (this.objects.length ? 1.25 : 0.92);
        const to = { at: [0, 1, 2].map((i) => (lo[i] + hi[i]) / 2), dist: size / 2 / Math.tan(0.35) / min(1, this.#aspect() * 1.15) };
        this.#go(to, now);
    }
    /** From straight above, or one of the sides */
    look(yaw, pitch) { this.#go({ yaw, pitch }); }
    #go(to, now) {
        const from = { ...this.#cam, at: [...this.#cam.at] };
        if (now || matchMedia("(prefers-reduced-motion: reduce)").matches) { Object.assign(this.#cam, to); return this.draw(); }
        const start = performance.now();
        const step = (t) => {
            if (this.#glide !== step) return;
            const k = min((t - start) / 320, 1), e = 1 - (1 - k) ** 3, mix = (a, b) => a + (b - a) * e;
            for (const key in to) this.#cam[key] = key === "at" ? from.at.map((v, i) => mix(v, to.at[i])) : mix(from[key], to[key]);
            this.draw();
            if (k < 1) requestAnimationFrame(step); else this.#glide = null;
        };
        this.#glide = step;
        requestAnimationFrame(step);
    }

    /** Room taken by the panel over the canvas, so that the model sits in the free part */
    inset = { left: 0, right: 0, bottom: 0 };
    #aspect() {
        const c = this.canvas;
        return max(c.clientWidth - this.inset.right - this.inset.left, 50) / max(c.clientHeight - this.inset.bottom, 50);
    }
    #matrices() {
        const { yaw, pitch, dist, at } = this.#cam;
        const back = [cos(pitch) * sin(yaw), -cos(pitch) * cos(yaw), sin(pitch)];
        const eye = at.map((v, i) => v + back[i] * dist);
        const right = [cos(yaw), sin(yaw), 0], up = cross(back, right);
        const c = this.canvas, [w, h] = [c.clientWidth || 1, c.clientHeight || 1];
        const free = [max(w - this.inset.right - this.inset.left, 50), max(h - this.inset.bottom, 50)];
        // The view angle belongs to the free part; the rest of the canvas just sees more.
        const f = 1 / Math.tan(0.35), sy = f * free[1] / h, sx = f * free[1] / w;
        const [ox, oy] = [(this.inset.left - this.inset.right) / w, this.inset.bottom / h];
        const near = max(dist / 200, 0.5), far = dist * 6 + 3000;
        const A = (far + near) / (near - far), B = 2 * far * near / (near - far);
        const V = [right, up, back].map((r) => [...r, -dot(r, eye)]);
        const m = new Float32Array(16);
        for (let i = 0; i < 4; i++) {
            m[i * 4] = sx * V[0][i] - ox * V[2][i];
            m[i * 4 + 1] = sy * V[1][i] - oy * V[2][i];
            m[i * 4 + 2] = A * V[2][i] + (i === 3 ? B : 0);
            m[i * 4 + 3] = -V[2][i];
        }
        return { m, eye, right, up, back, sx, sy, ox, oy };
    }
    /** The line of sight through a spot on the canvas */
    #ray(x, y) {
        const c = this.canvas.getBoundingClientRect(), v = this.#matrices();
        const nx = ((x - c.left) / c.width * 2 - 1 - v.ox) / v.sx, ny = (1 - (y - c.top) / c.height * 2 - v.oy) / v.sy;
        return { from: v.eye, to: norm([0, 1, 2].map((i) => v.right[i] * nx + v.up[i] * ny - v.back[i])) };
    }
    /** What is at a spot on the canvas. What changes a model comes before that, as it is seen through it. `only`: one object */
    hit(x, y, only) {
        if (only) return this.#hit(x, y, [only]);
        const some = (roles) => this.objects.filter((o) => !o.role !== roles);
        return this.#hit(x, y, some(true)) || this.#hit(x, y, some(false));
    }
    #hit(x, y, objects) {
        const { from, to } = this.#ray(x, y);
        let best = null;
        for (const o of objects) {
            // First the box, then every triangle
            let t0 = 0, t1 = 1e9;
            for (let i = 0; i < 3; i++) {
                const a = (o.low[i] - from[i]) / to[i], b = (o.high[i] - from[i]) / to[i];
                t0 = max(t0, min(a, b)); t1 = min(t1, max(a, b));
            }
            if (t0 > t1) continue;
            const t = this.models.get(o.model).triangles, m = o.turn;
            const p = new Float64Array(9);
            for (let i = 0; i < t.length; i += 9) {
                for (let k = 0; k < 9; k += 3) {
                    const [a, b, c] = [t[i + k], t[i + k + 1], t[i + k + 2]];
                    p[k] = m[0] * a + m[1] * b + m[2] * c + o.at[0] - from[0];
                    p[k + 1] = m[3] * a + m[4] * b + m[5] * c + o.at[1] - from[1];
                    p[k + 2] = m[6] * a + m[7] * b + m[8] * c + o.at[2] - from[2];
                }
                const e1x = p[3] - p[0], e1y = p[4] - p[1], e1z = p[5] - p[2], e2x = p[6] - p[0], e2y = p[7] - p[1], e2z = p[8] - p[2];
                const px = to[1] * e2z - to[2] * e2y, py = to[2] * e2x - to[0] * e2z, pz = to[0] * e2y - to[1] * e2x;
                const d = e1x * px + e1y * py + e1z * pz;
                if (Math.abs(d) < 1e-12) continue;
                const u = -(p[0] * px + p[1] * py + p[2] * pz) / d;
                if (u < 0 || u > 1) continue;
                const qx = -p[1] * e1z + p[2] * e1y, qy = -p[2] * e1x + p[0] * e1z, qz = -p[0] * e1y + p[1] * e1x;
                const v = (to[0] * qx + to[1] * qy + to[2] * qz) / d;
                if (v < 0 || u + v > 1) continue;
                const s = (e2x * qx + e2y * qy + e2z * qz) / d;
                if (s > 0 && (!best || s < best.t)) {
                    best = { t: s, object: o, normal: norm(cross([e1x, e1y, e1z], [e2x, e2y, e2z])), at: from.map((f, i) => f + to[i] * s), to };
                }
            }
        }
        return best;
    }

    #gestures() {
        const c = this.canvas, on = new Map();
        let drag = null, pinch = null, moved = 0;
        c.addEventListener("contextmenu", (e) => e.preventDefault());
        const plane = (x, y, z) => {
            const { from, to } = this.#ray(x, y);
            const t = (z - from[2]) / to[2];
            return t > 0 ? [from[0] + to[0] * t, from[1] + to[1] * t] : null;
        };
        c.addEventListener("pointerdown", (e) => {
            c.setPointerCapture(e.pointerId);
            on.set(e.pointerId, [e.clientX, e.clientY]);
            this.#glide = null;
            moved = 0;
            pinch = null;
            if (on.size === 1) {
                const hit = this.path ? null : this.hit(e.clientX, e.clientY);
                drag = { hit, pan: e.button === 2 || e.button === 1 || e.shiftKey };
                if (this.brush) {
                    const at = drag.pan ? null : this.hit(e.clientX, e.clientY, this.brush.object);
                    drag.paints = !!at;
                    // Beside the model a finger turns the view as ever.
                    if (at) this.brush.touch(at);
                } else if (hit && !drag.pan) drag.start = plane(e.clientX, e.clientY, hit.at[2]), drag.was = [...hit.object.at];
            } else drag = null;
        });
        c.addEventListener("pointermove", (e) => {
            if (!on.has(e.pointerId)) return;
            const [x, y] = on.get(e.pointerId), [dx, dy] = [e.clientX - x, e.clientY - y];
            on.set(e.pointerId, [e.clientX, e.clientY]);
            moved += Math.abs(dx) + Math.abs(dy);
            if (on.size >= 2) {
                const [a, b] = [...on.values()];
                const now = { d: hypot(a[0] - b[0], a[1] - b[1]), x: (a[0] + b[0]) / 2, y: (a[1] + b[1]) / 2 };
                if (pinch) {
                    this.#cam.dist = min(max(this.#cam.dist * pinch.d / max(now.d, 1), 8), 6000);
                    this.#pan(now.x - pinch.x, now.y - pinch.y);
                }
                pinch = now;
            } else if (drag?.paints) {
                // Between two events a finger gets far.
                const wide = (this.brush?.size || 1) / (this.#cam.dist * 0.73) * (c.clientHeight - this.inset.bottom);
                const steps = min(Math.ceil(hypot(dx, dy) / max(wide / 4, 2)), 8);
                for (let k = 1; k <= steps; k++) {
                    const at = this.hit(x + dx * k / steps, y + dy * k / steps, this.brush?.object);
                    if (at && this.brush) this.brush.touch(at);
                }
                return;
            } else if (drag && moved > (e.pointerType === "mouse" ? 3 : 8)) {
                if (drag.start) {
                    const p = plane(e.clientX, e.clientY, drag.hit.at[2]);
                    if (p) this.onMove(drag.hit.object, drag.was[0] + p[0] - drag.start[0], drag.was[1] + p[1] - drag.start[1]);
                } else if (drag.pan) this.#pan(dx, dy);
                else {
                    this.#cam.yaw -= dx * 0.008;
                    this.#cam.pitch = min(max(this.#cam.pitch + dy * 0.008, -0.6), 1.5607);
                }
            }
            this.draw();
        });
        const up = (e) => {
            if (!on.delete(e.pointerId)) return;
            if (this.brush) { /* Nothing is picked. */ } else if (e.type === "pointerup" && drag && moved <= (e.pointerType === "mouse" ? 3 : 8)) this.onPick(drag.hit);
            else if (drag?.start && moved > 8) this.onMoved(drag.hit.object);
            drag = null;
            pinch = null;
        };
        c.addEventListener("pointerup", up);
        c.addEventListener("pointercancel", up);
        c.addEventListener("wheel", (e) => {
            e.preventDefault();
            this.#cam.dist = min(max(this.#cam.dist * Math.exp(e.deltaY * (e.ctrlKey ? 0.01 : 0.0012)), 8), 6000);
            this.draw();
        }, { passive: false });
        c.addEventListener("dblclick", () => this.frame());
    }
    #pan(dx, dy) {
        const { right, up } = this.#matrices(), k = this.#cam.dist * 0.73 / max(this.canvas.clientHeight - this.inset.bottom, 50);
        this.#cam.at = this.#cam.at.map((v, i) => v - right[i] * dx * k + up[i] * dy * k);
    }

    #due = false;
    draw() {
        if (this.#due) return;
        this.#due = true;
        requestAnimationFrame(() => { this.#due = false; this.#paint(); });
    }
    #paint() {
        const gl = this.gl, c = this.canvas, ratio = min(devicePixelRatio || 1, 2);
        const [w, h] = [Math.round(c.clientWidth * ratio), Math.round(c.clientHeight * ratio)];
        if (!w || !h) return;
        if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
        gl.viewport(0, 0, w, h);
        gl.clearColor(0, 0, 0, 0);
        gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        gl.enable(gl.DEPTH_TEST);
        const { m, eye } = this.#matrices(), dark = isDark(), b = this.bed;
        const up = b.belt ? [0, sin(b.belt), cos(b.belt)] : [0, 0, 1];

        // Bed
        let p = this.flatProgram;
        gl.useProgram(p.p);
        gl.uniformMatrix4fv(p.u.view, false, m);
        const [x0, x1] = b.x, y0 = b.y[0], y1 = b.belt ? max(400, ...this.objects.map((o) => o.high[1] + 200)) : b.y[1], z = -0.05;
        let corners = [x0, y0, z, x1, y0, z, x1, y1, z, x0, y1, z];
        if (b.round) corners = Array.from({ length: 96 }, (_, i) => [cos(i / 48 * PI) * x1, sin(i / 48 * PI) * y1, z]).flat();
        gl.bindVertexArray(this.bedVao);
        gl.bindBuffer(gl.ARRAY_BUFFER, this.bedBuffer);
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(corners), gl.DYNAMIC_DRAW);
        const below = eye[2] < 0;
        gl.uniform4fv(p.u.fill, dark ? [0.19, 0.225, 0.26, below ? 0.35 : 1] : [0.965, 0.975, 0.98, below ? 0.35 : 1]);
        gl.uniform4fv(p.u.rule, dark ? [0.36, 0.41, 0.46, 1] : [0.70, 0.75, 0.79, 1]);
        gl.uniform4f(p.u.box, (x0 + x1) / 2, b.belt ? 0 : (y0 + y1) / 2, 0, y1);
        gl.uniform1f(p.u.belt, b.belt ? 1 : 0);
        gl.uniform1f(p.u.scale, 1);
        gl.enable(gl.BLEND);
        gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
        if (!below) gl.drawArrays(gl.TRIANGLE_FAN, 0, corners.length / 3);
        gl.disable(gl.BLEND);

        if (this.path) {
            p = this.pathProgram;
            gl.useProgram(p.p);
            gl.uniformMatrix4fv(p.u.view, false, m);
            gl.uniform3fv(p.u.eye, eye);
            gl.uniform3fv(p.u.up, up);
            gl.uniform1f(p.u.height, this.path.height);
            gl.uniform1f(p.u.travel, this.showTravel ? 1 : 0);
            const colors = new Float32Array(36);
            for (const k in LINES) colors.set(hex(LINES[k][1]), k * 3);
            gl.uniform3fv(p.u.colors, colors);
            const l = this.path.layers, last = this.layer >= l.length - 2;
            gl.uniform1f(p.u.dim, last ? 0 : 0.55);
            gl.uniform1i(p.u.current, l[this.layer] - 1);
            gl.bindVertexArray(this.pathVao);
            const count = min(l[this.layer + 1], this.path.count) - 1;
            if (count > 0) gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, count);
        } else {
            p = this.modelProgram;
            gl.useProgram(p.p);
            gl.uniformMatrix4fv(p.u.view, false, m);
            gl.uniform3fv(p.u.eye, eye);
            gl.uniform3fv(p.u.up, up);
            gl.uniform1f(p.u.steep, this.steep);
            const top = b.belt ? b.z * sin(b.belt) : b.z;
            gl.uniform3f(p.u.lo, x0 - 0.01, y0 - 0.01, -0.5);
            gl.uniform3f(p.u.hi, x1 + 0.01, b.belt ? 1e6 : y1 + 0.01, top + 0.01);
            const colors = new Float32Array(48);
            for (let i = 0; i < 16; i++) colors.set(hex(this.colors[i] || this.color), i * 3);
            gl.uniform3fv(p.u.colors, colors);
            gl.uniform3fv(p.u.marks, new Float32Array(MARKS.flatMap((c) => (c ? hex(c) : [0, 0, 0]))));
            gl.uniform1i(p.u.picture, 0);
            gl.uniform1f(p.u.alpha, 1);
            const one = (o) => {
                const g = this.models.get(o.model), t = o.turn;
                gl.uniform3fv(p.u.color, hex(ROLES[o.role] || this.colors[o.nozzle] || this.color));
                gl.uniform1i(p.u.show, g.picture && !o.role ? 4 | this.marks : 0);
                gl.bindTexture(gl.TEXTURE_2D, g.picture?.texture || this.blank);
                gl.uniformMatrix3fv(p.u.turn, false, [t[0], t[3], t[6], t[1], t[4], t[7], t[2], t[5], t[8]]);
                gl.uniform3fv(p.u.move, o.at);
                gl.uniform1f(p.u.picked, o === this.selected ? 1 : 0);
                gl.bindVertexArray(g.vao);
                gl.drawArrays(gl.TRIANGLES, 0, g.count);
            };
            const others = this.objects.filter((o) => o.role);
            this.objects.filter((o) => !o.role).forEach(one);
            if (others.length) {
                // They are seen through the model they are in, and it through them.
                gl.uniform1f(p.u.steep, 2);
                gl.enable(gl.BLEND);
                gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
                gl.enable(gl.CULL_FACE);
                gl.depthMask(false);
                for (const [test, alpha] of [[gl.ALWAYS, 0.28], [gl.LEQUAL, 0.35]]) {
                    gl.depthFunc(test);
                    gl.uniform1f(p.u.alpha, alpha);
                    others.forEach(one);
                }
                gl.depthFunc(gl.LESS);
                gl.depthMask(true);
                gl.disable(gl.CULL_FACE);
                gl.disable(gl.BLEND);
            }
        }
        gl.bindVertexArray(null);
    }
}
