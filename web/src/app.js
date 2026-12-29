// Ties the page together: models in, settings, slicing, and G-code out.

import { Side } from "./side.js";
import { View, LINES } from "./view.js";
import { Scene } from "./scene.js";
import { Tools } from "./tools.js";
import { Settings } from "./settings.js";
import { Core } from "./core.js";
import { store } from "./store.js";
import { KINDS, HOLD } from "./kinds.js";
import { samplePart, toStl } from "./sample.js";
import { speedTest } from "./speed.js";
import { Painter } from "./paint.js";
import { zip } from "./zip.js";
import { $, el, toast, duration, plain } from "./dom.js";

const body = document.body;
const sources = new Map();   // Model id -> { name, data, painted }, for whichever slicer needs it
const sides = Object.fromEntries(Object.keys(KINDS).map((name) => [name, new Side(name, sources, (id) => view.models.get(id))]));
/** The slicer of the printer that is shown. The other one only starts once a printer of it gets files too. */
let side = sides[store.slicer], { kind } = side;
side.start();
// Shown as a Claude artifact, the page saves files through the page around it.
let saver = null;
window.claude?.use?.("downloads").then((d) => { saver = d; }, () => {});

let view, scene, tools, painter, core, settings, about, result = null;
/** The nozzle whose filament the panel shows */
let nozzle = 0;
const stage = (s) => { body.dataset.stage = s; room(); };
const trouble = (text) => { $("trouble").textContent = text || ""; $("trouble").hidden = !text; };
const said = (e) => trouble(e?.message || String(e));

// ---- The slicer ----------------------------------------------------------------------------

const models = (id) => view.models.get(id);
const slicer = () => side.ready();
/** All that have a printer to slice for, the one of the shown printer first */
const inUse = () => [side, ...Object.values(sides).filter((s) => s !== side && store.others.some((o) => o.slicer === s.name))];

// ---- Printer, filament, quality and settings -------------------------------------------------

/** Lets the slicers know that something was chosen. */
async function load() {
    for (const s of Object.values(sides)) {
        s.stale = true;
        // One that nobody needs any more gives its memory back.
        if (!inUse().includes(s)) s.end();
    }
    await slicer();
}
/** Goes on with a printer of the other slicer. The models stay. */
function useSlicer(name) {
    // Settings of single models have other names there.
    for (const o of scene.objects) {
        o.kept[side.name] = o.own;
        o.own = o.kept[name] || {};
    }
    store.slicer = name;
    side = sides[name];
    kind = side.kind;
}
/** Goes on with the other slicer and the printer that was last used there. */
async function switchSlicer(name) {
    const { printers } = sides[name].data, known = (id) => printers.then((all) => all.some((p) => p.id === id));
    const last = store.of(name).printer;
    await usePrinter((await known(last)) ? last : KINDS[name].usual, name);
}
async function usePrinter(id, name = store.slicer) {
    if (body.dataset.stage === "done" && name !== store.slicer) edit();
    const was = { slicer: store.slicer, id: store.printer }, same = (o) => o.slicer === name && o.id === id;
    // One that was among the others changes places with the one that was shown.
    if (store.others.some(same)) store.others = store.others.map((o) => (same(o) ? was : o)).filter((o) => !same(o));
    if (name !== store.slicer) useSlicer(name);
    store.printer = id;
    nozzle = 0;
    settings.who = {};
    await load();
    await describe();
    scene.arrange();
    view.frame();
}
async function describe() {
    about = await side.call("describe");
    nozzle = Math.min(nozzle, about.nozzles.length - 1);
    for (const o of scene.objects) o.nozzle = Math.min(o.nozzle, about.nozzles.length - 1);
    await show();
    await look(settings.who);
}
/** Shows the settings of the whole printer, a nozzle, or a model. */
async function look(who) {
    if (who.nozzle >= about.nozzles.length) who = {};
    settings.who = who;
    const { object } = who, one = object ? { object: { nozzle: object.nozzle, own: object.own } } : who.nozzle === undefined ? null : who;
    settings.show(one ? await side.call("describe", one) : about);
}
let queue = Promise.resolve();
/** Changes come one after the other, each seeing what the one before did. */
const inTurn = (f) => (queue = queue.then(f).then(() => trouble(), said));

const changed = (all, key, value) => {
    if (key === null) return {};
    const { [key]: _, ...rest } = all;
    return value === undefined ? rest : { ...rest, [key]: value };
};
/** Changes a setting of the whole printer. */
const change = (key, value) => changeAll(key === null ? null : { [key]: value });
/** Changes some at once. With nothing, all go back to those of the profile. */
const changeAll = (some) => inTurn(async () => {
    const [[key, value]] = some ? Object.entries(some) : [[null]];
    if (key !== null && key === kind.nozzles) return useNozzles(value ?? 1);
    if (key === null) store.nozzles = store.nozzles.map((n) => ({ ...n, own: {} }));
    if (some) for (const [k, v] of Object.entries(some)) store.changes = changed(store.changes, k, v);
    else store.changes = {};
    await load();
    await describe();
});
/** Changes one of whatever the settings screen shows. */
const changeShown = (key, value) => {
    const { object, nozzle: n } = settings.who;
    if (object) {
        return inTurn(async () => {
            object.own = changed(object.own, key, value);
            await look(settings.who);
            tools.update();
        });
    }
    if (n === undefined) return change(key, value);
    return inTurn(async () => {
        const all = eachNozzle();
        all[n].own = changed(all[n].own, key, value);
        store.nozzles = all;
        await load();
        await describe();
    });
};
const eachNozzle = () => about.nozzles.map(({ variant, material }, k) => ({ variant, material, own: {}, ...store.nozzles[k] }));
async function useNozzles(n) {
    n = Math.min(Math.max(Math.round(n), 1), about.printer.nozzles);
    const all = eachNozzle().slice(0, n);
    while (all.length < n) all.push({ own: {} });
    store.nozzles = all;
    await load();
    await describe();
}
const choose = (what) => inTurn(async () => {
    if (nozzle && !what.quality) {
        const all = eachNozzle();
        Object.assign(all[nozzle], what);
        store.nozzles = all;
    } else store.choice = { ...store.choice, ...what };
    await load();
    await describe();
});

const setting = (key) => about.settings.find((s) => s.key === key);
const value = (key) => setting(key)?.value;

function options(select, list, chosen) {
    select.replaceChildren(...list.map(([v, name]) => el("option", { value: v }, name)));
    select.value = chosen;
}
let materials;
async function show() {
    materials = about.materials || JSON.parse(await side.data.materials);
    document.title = `${kind.name} in the browser`;
    $("printer-name").textContent = about.printer.name;
    const choice = about.nozzles[nozzle], several = about.nozzles.length > 1;
    const color = (id) => materials.find((m) => m.id === id)?.color || "#ffc924";
    view.colors = several ? about.nozzles.map((n) => color(n.material)) : [];
    $("nozzle-row").hidden = !several;
    $("nozzle-row").querySelector(".choices").replaceChildren(...about.nozzles.map((n, i) => {
        const b = el("button", { role: "radio", onclick: () => { nozzle = i; show(); } }, el("i", { class: "swatch", style: `background:${color(n.material)}` }), String(i + 1));
        b.setAttribute("aria-checked", i === nozzle);
        return b;
    }));
    $("others-count").textContent = store.others.length ? `${store.others.length} more` : "";
    options($("quality"), about.qualities, choice.quality);
    options($("variant"), about.variants, choice.variant);
    $("variant-label").textContent = /nozzle|print ?core|hot ?end|tool ?head|extruder/i.test(about.variants_name || "") ? "Nozzle" : about.variants_name || "Nozzle";
    $("variant-row").hidden = about.variants.length < 2;
    $("quality-row").hidden = about.qualities.length < 2;
    const out = new Set(about.exclude_materials), brands = new Map();
    for (const m of materials) if (!out.has(m.id)) brands.set(m.brand, [...brands.get(m.brand) || [], m]);
    const order = [...brands.keys()].sort((a, b) => (b === "Generic") - (a === "Generic") || a.localeCompare(b));
    $("material").replaceChildren(...order.map((b) => el("optgroup", { label: b },
        ...brands.get(b).sort((x, y) => x.name.localeCompare(y.name)).map((m) => el("option", { value: m.id }, m.name)))));
    $("material").value = choice.material;
    view.color = color(about.nozzles[0].material);
    $("swatch").style.background = color(choice.material);

    const infill = kind.infill.get(value);
    $("infill").value = infill;
    $("infill-value").textContent = `${plain(infill, 0)}%`;
    $("support").checked = kind.support.get(value);
    // The buttons stay while there are the same ones, so that none is taken away from under a finger.
    const hold = $("hold").querySelector(".choices"), ways = kind.hold.ways(value);
    if (hold.dataset.ways !== ways.join()) {
        hold.dataset.ways = ways.join();
        hold.replaceChildren(...ways.map((v) => el("button", { role: "radio", value: v, onclick: () => changeAll(kind.hold.set(v, value)) }, HOLD[v])));
    }
    for (const b of hold.children) b.setAttribute("aria-checked", kind.hold.get(value) === b.value);
    const room = roomOn(kind, value);
    if (!result) view.bed = room.bed;
    scene.gap = room.gap;
    view.steep = Math.sin(kind.steep(value) * Math.PI / 180) + 0.001;
    view.draw();
}

const bed = ({ size: [w, d, h], belt, round }) => ({
    x: [-w / 2, w / 2], y: belt ? [0, 1e6] : [-d / 2, d / 2], z: belt ? d : h, belt: belt ? belt * Math.PI / 180 : 0, round,
});
/** The bed of a printer, and how far apart models stand on it. With a file for each model the head needs room around those
 *  that are done. `value(key)`: its settings */
function roomOn(kind, value) {
    const on = kind === KINDS.cura ? value("support_enable") : value("support_material");
    return {
        bed: bed(kind.bed(value)),
        gap: store.each ? Math.max(6, Math.min(kind.head(value), 120) + kind.edge(value) + (/^(true|1)$/i.test(on) ? 10 : 0) + 1) : 6,
    };
}

/** `chosen(id, slicer)`: what to do with the printer that is picked. `slicer`: whose printers there are to pick from. With
 *  `add` it is for one more, and otherwise a tap on the other slicer already goes on with that one. */
async function printerSheet(chosen, slicer = store.slicer, add = false) {
    const all = await sides[slicer].data.printers, list = $("printer-list"), field = $("find-printer");
    const offered = document.documentElement.dataset.slicers?.split(" ") || Object.keys(KINDS);
    $("slicers").hidden = offered.length < 2;
    $("slicers").replaceChildren(...Object.entries(KINDS).filter(([id]) => offered.includes(id)).map(([id, k]) => {
        const go = async () => {
            if (id === slicer) return;
            $("printers").close();
            if (!add) await inTurn(() => switchSlicer(id));
            await printerSheet(chosen, id, add);
        };
        const b = el("button", { role: "radio", onclick: () => go().catch(said) }, k.name);
        b.setAttribute("aria-checked", id === slicer);
        return b;
    }));
    $("slicer-about").textContent = $("slicers").hidden ? "" : KINDS[slicer].about;
    field.placeholder = `Search ${all.length} printers`;
    const pick = (p) => {
        const b = el("button", { class: "pick", onclick: () => { $("printers").close(); chosen(p.id, slicer); } }, p.name, p.belt ? el("small", {}, "Conveyor belt") : null);
        b.setAttribute("aria-current", p.id === store.printer && slicer === store.slicer);
        return b;
    };
    const fill = () => {
        const words = field.value.toLowerCase().split(/[\s-]+/).filter(Boolean), tight = (t) => t.toLowerCase().replace(/[^a-z0-9]/g, "");
        const said = tight(field.value);
        const text = (p) => `${p.maker} ${p.name} ${p.belt ? "belt conveyor" : ""}`.toLowerCase();
        const found = all.filter((p) => words.every((w) => text(p).includes(w)) || tight(text(p)).includes(said));
        if (words.length) {
            // Names with just what was typed come first, and the shortest of them before all.
            const rank = (p) => (tight(p.name).includes(said) ? 0 : tight(text(p)).includes(said) ? 100 : 200) + p.name.length;
            list.replaceChildren(...found.sort((a, b) => rank(a) - rank(b)).map(pick));
        } else {
            const groups = new Map(), recent = store.recent(slicer).map((id) => all.find((p) => p.id === id)).filter(Boolean);
            if (recent.length) groups.set("Used here", recent);
            if (all.some((p) => p.belt)) groups.set("Conveyor belts", all.filter((p) => p.belt));
            for (const p of all) if (!p.belt) groups.set(p.maker, [...groups.get(p.maker) || [], p]);
            list.replaceChildren(...[...groups].flatMap(([maker, some]) => [el("h3", {}, maker), ...some.map(pick)]));
        }
        if (!found.length) list.append(el("p", { class: "none" }, slicer === "cura" ? "No printer has that name. Pick “Custom FFF printer” and set its size under All settings, Machine."
            : "PrusaSlicer brings no printer of that name. Cura may, or pick one like it and set the bed under All settings, Printer."));
        list.scrollTop = 0;
    };
    field.value = "";
    field.oninput = fill;
    fill();
    $("printers").showModal();
}

/** The printers of all slicers in use, in the order in which they are listed: what each engine knows of them, with `side` */
async function known(keys) {
    const all = [];
    for (const s of inUse()) {
        const some = await s.call("printers", keys(s.kind));
        // The one that is shown comes first, to compare.
        for (const [k, p] of some.entries()) all.push({ ...p, side: s, rank: s === side && !k ? -1 : store.others.findIndex((o) => o.slicer === s.name && o.id === p.id) });
    }
    return all.sort((a, b) => a.rank - b.rank);
}
/** The other printers that get files too */
async function othersSheet() {
    const again = async () => {
        await inTurn(async () => { await load(); await describe(); });
        // It may have been closed meanwhile.
        if ($("others").open) await othersSheet();
    };
    const late = inUse().find((s) => !s.running);
    if (late) $("other-list").append(el("p", { class: "none" }, `Getting ${late.kind.name} ready`));
    const all = await known(() => ["support_enable", "infill_sparse_density", "support_material", "support_material_auto", "fill_density"]);
    const mixed = new Set(all.map((p) => p.side)).size > 1, names = [];
    for (const s of inUse()) if (s.data.materials) names.push(...JSON.parse(await s.data.materials));
    const own = (s) => scene.objects.some((o) => Object.keys((s === side ? o : { own: o.kept[s.name] || {} }).own).length);
    $("other-list").replaceChildren(...all.map(({ id, name, quality, nozzles, changed, values, side: s, rank }) => {
        const plastics = [...new Set(nozzles.map((n) => [...materials, ...names].find((m) => m.id === n.material)?.name || n.material.replace(/ @.*/, "")))].join(" and ");
        const about = [mixed && s.kind.name, quality, plastics, `${plain(Number(s.kind.infill.get((k) => values[k])), 0)}% infill`, s.kind.support.get((k) => values[k]) ? "with supports" : "no supports",
            changed && `${changed} changed setting${changed > 1 ? "s" : ""}`, s !== side && own(side) && !own(s) && "without the models’ own settings"].filter(Boolean).join(", ");
        const text = [name, el("small", {}, about)];
        if (rank < 0) return el("div", { class: "pick" }, el("span", { class: "name" }, ...text));
        const drop = el("button", { class: "round", ariaLabel: `Remove ${name}`, onclick: () => { store.others = store.others.filter((o) => o.id !== id || o.slicer !== s.name); again().catch(said); } });
        drop.innerHTML = '<svg viewBox="0 0 24 24"><path d="m6 6 12 12M18 6 6 18"/></svg>';
        return el("div", { class: "pick" }, el("button", { class: "name", onclick: () => { $("others").close(); inTurn(() => usePrinter(id, s.name)); } }, ...text), drop);
    }));
    $("other-add").onclick = () => printerSheet((id, slicer) => {
        const is = (o) => o.id === id && o.slicer === slicer;
        if (!is({ id: store.printer, slicer: store.slicer }) && !store.others.some(is)) store.others = [...store.others, { slicer, id }].slice(0, 12);
        again().catch(said);
    }, store.slicer, true).catch(said);
    if (!$("others").open) $("others").showModal();
}

// ---- Models ----------------------------------------------------------------------------------

async function addFiles(files) {
    const good = [...files].filter((f) => /\.(stl|obj|3mf)$/i.test(f.name));
    if (!good.length) return toast(files.length ? "Only STL, OBJ and 3MF files can be added" : "No file was dropped");
    for (const f of good) {
        try { await addModel(f.name, await f.arrayBuffer()); } catch (e) {
            trouble(`${f.name} could not be opened. ${e.message}`);
        }
    }
}
async function addModel(name, bytes) {
    trouble();
    if (body.dataset.stage === "done") edit();
    await queue;
    const { id, triangles } = await take(name, bytes);
    view.addModel(id, triangles);
    const o = scene.add(id, name.replace(/\.[^.]+$/, ""));
    count();
    // Some files are in metres or inches. The size shows it at once.
    stage("edit");
    pick(o);
    view.frame();
}
let lastModel = 0;
/** Reads a file. */
async function take(name, data) {
    const id = ++lastModel, triangles = await side.open(id, name, data);
    if (!triangles.length) { side.forget(id); throw new Error("It has no surfaces in it."); }
    sources.set(id, { name, data });
    return { id, triangles };
}
function pick(o) {
    view.selected = o;
    tools.update();
    view.draw();
}
/** Drops a model that no object is made of any more. */
function forget(model) {
    if (scene.objects.some((p) => p.model === model)) return;
    view.removeModel(model);
    sources.delete(model);
    for (const s of Object.values(sides)) s.forget(model);
}
function removeObject(o) {
    for (const p of scene.objects.filter((p) => p.on === o)) { scene.remove(p); forget(p.model); }
    scene.remove(o);
    forget(o.model);
    pick(null);
    if (!scene.objects.length) stage("empty");
    trouble();
    count();
}
/** What only matters with several models */
function count() { $("each-row").hidden = scene.models().length < 2; }

/** Makes a model one that can be painted, apart from copies of it. */
async function paintable(o) {
    const m = models(o.model), shared = scene.objects.some((p) => p !== o && p.model === o.model);
    if (m.picture && !shared) return;
    await queue;
    const id = ++lastModel, { triangles, ...picture } = await side.paintable(id, o.model);
    picture.data = m.picture ? m.picture.data.slice() : new Uint8Array(picture.width * picture.height);
    picture.state = 1;
    sources.set(id, { ...sources.get(o.model), painted: true });
    view.addModel(id, triangles, picture);
    const was = o.model;
    o.model = id;
    forget(was);
}
/** A block in a model, to change what is in it */
async function addBlock(o) {
    const size = Math.max(4, Math.min(20, ...[0, 1, 2].map((i) => (o.high[i] - o.low[i]) / 2))), name = "Block", h = size / 2;
    const quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    const at = (i) => [i & 1 ? h : -h, i & 2 ? h : -h, i & 4 ? size : 0];
    const bytes = toStl(new Float32Array(quads.flatMap(([a, b, c, d]) => [a, b, c, a, c, d]).flatMap(at)));
    const { id, triangles } = await take("block.stl", bytes);
    view.addModel(id, triangles);
    pick(scene.addTo(o, id, name, "change"));
    toast("Move the block to where its settings should go");
}

// ---- Slicing ---------------------------------------------------------------------------------

let stopping = false;
/** The one that slices just now, and which share of all is done before it and is up to it */
let current = null, before = 0, share = 1;
async function slice() {
    if (body.dataset.stage === "working") {
        // Without shared memory the slicer cannot be told, only ended. It starts again when needed.
        stopping = true;
        if (current?.engine && !current.engine.stop()) current.engine.end();
        return;
    }
    if (body.dataset.stage === "done") return save(result.files.filter((f) => !f.error).map((f) => f.saved));
    if (!scene.objects.length) return $("file").click();
    trouble();
    const all = scene.models(), each = store.each && all.length > 1;
    if (!all.length) return trouble("Nothing is there to be printed. Everything on the bed only changes other models.");
    // With a file for each, only their size matters.
    const out = each ? all.filter((o) => !scene.alone(o)) : scene.outside();
    if (out.length) {
        pick(out[0]);
        return trouble(all.length === 1 || each ? `${out[0].name} does not fit. ${each ? "Make" : "Move it, or make"} it smaller under Size.`
            : `${out.length} of ${all.length} models do not fit. Move them, remove some, or make a file for each model.`);
    }
    stopping = false;
    pick(null);
    stage("working");
    $("go-label").textContent = "Stop";
    let lock;
    try { lock = await navigator.wakeLock?.request("screen"); } catch { /* It may dim. */ }
    const since = performance.now();
    const bar = setInterval(() => {
        // One core cannot say how far it is, so it says that it is still at it.
        const far = current?.engine?.progress;
        if (current && far === undefined) $("go-label").textContent = `Slicing for ${Math.floor((performance.now() - since) / 1000)} s. Tap to stop`;
        $("go").style.setProperty("--done", current ? before + share * (far ?? 1) : 0);
    }, 60);
    try {
        await queue;
        const r = await sliceAll(each);
        const good = r.files.filter((f) => !f.error);
        if (!good.length) throw new Error(r.files[0].error);
        // Safari shares only straight after a tap, so the files have to be there by then.
        for (const f of good) f.saved = new File([await f.side.engine.call("gcode", f.file)], fileName(f, r.files), { type: f.ending === "bgcode" ? "application/octet-stream" : "text/plain" });
        await finish(r);
    } catch (e) {
        stage("edit");
        $("go-label").textContent = "Slice";
        if (e.message !== "Stopped.") trouble(side.engine?.dead ? "The slicer ran out of memory or crashed. Try fewer or simpler models." : e.message);
    } finally {
        current = null;
        clearInterval(bar);
        $("go").style.setProperty("--done", 0);
        lock?.release();
    }
}

/** Slices for all printers, with one slicer after the other. As the engines tell it, with `side` for each file */
async function sliceAll(each) {
    const job = scene.job(each), all = await known((k) => k.room), made = [], start = performance.now();
    const places = new Map(all.map((p) => [p, p.rank < 0 ? null : scene.placesOn(roomOn(p.side.kind, (k) => p.values[k]), each)]));
    before = 0;
    for (const s of inUse()) {
        // In the engine's own order
        const mine = s.printers.map((id) => all.find((p) => p.side === s && p.id === id));
        if (!mine.length) continue;
        const objects = job.objects.map((o, i) => {
            const spots = mine.map((p) => places.get(p)?.[i] || o.place);
            return { ...o, place: spots[0], places: spots, own: s === side ? o.own : scene.objects[i].kept[s.name] || {} };
        });
        share = mine.length / all.length;
        current = s;
        if (stopping) throw new Error("Stopped.");
        try { made.push({ s, mine, r: await s.slice({ each, objects }) }); } catch (e) {
            if (stopping || e.message === "Stopped." || all.length === mine.length) throw e;
            // The files of the other slicer are still good.
            made.push({ s, mine, wrong: s.engine?.dead ? "The slicer ran out of memory or crashed." : e.message });
        }
        before += share;
    }
    current = null;
    const good = made.find((m) => m.r), files = [];
    if (!good) throw new Error(made[0].wrong);
    // Each may have found another order for files with one model each, so that of the first one counts.
    const model = (f) => (each ? f.objects.find((i) => !job.objects[i].role) : 0), groups = new Map(good.r.files.map((f) => [model(f), f]));
    const twice = new Set(all.map((p) => p.name).filter((n, i, names) => names.indexOf(n) !== i));
    const called = (p) => (twice.has(p.name) ? `${p.name} (${p.side.kind.name})` : p.name);
    for (const { s, mine, r, wrong } of made) {
        const list = r?.files || [...groups.values()].flatMap((f) => mine.map((p, printer) => ({ printer, objects: f.objects, error: wrong })));
        for (const f of list) {
            const p = mine[f.printer], { group, title } = groups.get(model(f));
            files.push({ ...f, side: s, inside: f.group, group, title, printer: all.indexOf(p), printer_name: called(p) });
        }
    }
    files.sort((a, b) => a.group - b.group || a.printer - b.printer);
    return { files, clear: all.length > 1 || good.r.clear, took: performance.now() - start };
}

async function finish(r) {
    result = { ...r, each: new Set(r.files.map((f) => f.group)).size > 1, printers: new Set(r.files.map((f) => f.printer)).size > 1 };
    const { files } = result, good = files.filter((f) => !f.error);
    $("file-list").hidden = files.length < 2;
    $("file-list").replaceChildren(...files.flatMap((f, i) => {
        const title = `${f.group + 1}. ${f.title}`, name = result.printers ? f.printer_name : title, small = f.error || `${duration(f.time)}, ${grams(f)}`;
        const first = result.each && result.printers && files[i - 1]?.group !== f.group;
        const open = el("button", { class: "name", disabled: !!f.error, onclick: () => showFile(f).catch(said) }, name, el("small", {}, small));
        f.row = el("li", {}, open);
        if (!f.error) {
            const one = el("button", { class: "round", ariaLabel: `${canShare() ? "Share" : "Save"} ${f.saved.name}`, onclick: () => save([f.saved]) });
            one.innerHTML = canShare() ? '<svg viewBox="0 0 24 24"><path d="M12 15V3M8 7l4-4 4 4M6 11H5v9h14v-9h-1"/></svg>' : '<svg viewBox="0 0 24 24"><path d="M12 3v12M8 11l4 4 4-4M5 20h14"/></svg>';
            f.row.append(one);
        }
        return first ? [el("li", { class: "group" }, title), f.row] : [f.row];
    }));
    // Several files are printed one after the other, or at the same time.
    $("in-turn").hidden = !result.each || result.printers;
    $("in-turn").textContent = r.clear ? "Clear the bed after each file, or print them on several printers at once."
        : "In this order the head keeps clear of the models that are done. Each file still homes the printer first, so leave them on the bed only if it homes beside them.";
    $("bundle").hidden = true;
    const verb = canShare() ? "Share" : "Save";
    $("go-label").textContent = good.length > 1 ? `${verb} ${good.length} files` : `${verb} G-code`;
    $("scrub").hidden = false;
    stage("done");
    await showFile(good[0]);
    if (result.printers) bundle(result).catch(said);
}
const grams = (f) => `${plain(f.grams, f.grams < 10 ? 1 : 0)} g`;
const megabytes = (n) => (n < 1e6 ? `${Math.ceil(n / 1000)} kB` : `${plain(n / 1e6, 1)} MB`);

/** Shows the path and the numbers of one of the files. */
async function showFile(f) {
    const { path, pathLayers } = await f.side.engine.call("path", f.file);
    if (!result) return;
    view.bed = bed(f.bed);
    view.setPath(path, pathLayers, f.layer_height);
    core.load(path, pathLayers, f.layer_height);
    for (const o of result.files) o.row.firstChild.setAttribute("aria-current", o === f);
    $("time").textContent = duration(f.time);
    const took = `${plain(result.took / 1000, result.took < 9950 ? 1 : 0)} s`, n = result.files.length;
    $("amounts").textContent = `${grams(f)}, ${plain(f.filament / 1000, 2)} m of filament\n${f.layers.toLocaleString()} layers, ${n > 1 ? `${n} files ` : ""}sliced in ${took}`;
    const times = [1, 2, 3, 6, 7, 10, 5, 11, 8].map((k) => [k, k === 8 ? f.times[8] + f.times[9] : f.times[k]]).filter(([, t]) => t > 0.5);
    $("legend").replaceChildren(...times.map(([k, t]) => el("li", {}, el("i", { style: `background:${LINES[k][1]}` }), el("span", {}, LINES[k][0]), el("b", {}, duration(t)))));
    $("warnings").replaceChildren(...f.warnings.map((w) => el("li", {}, w)));
    core.draw();
    room();
}

/** The files of one print in one. The slicer that made them all does it on all cores. */
async function onePack(some) {
    const { side: s, inside } = some[0];
    if (some.every((f) => f.side === s)) return s.engine.call("bundle", inside);
    const parts = [];
    for (const s of new Set(some.map((f) => f.side))) {
        const mine = some.filter((f) => f.side === s);
        for (const p of await s.engine.call("parts", mine[0].inside)) parts.push([mine.find((f) => f.file === p.file), p]);
    }
    parts.sort(([a], [b]) => a.printer - b.printer);
    return sides.prusa.engine.call("pack", parts.map(([f, p]) => ({ ...p, name: f.printer_name })), parts.flatMap(([, p]) => [p.gcode, p.flow, p.areas].map((a) => a.buffer)));
}
/** For each print one small file with the G-code for all printers in it */
async function bundle(r) {
    const packed = [];
    let whole = 0;
    for (const group of new Set(r.files.filter((f) => !f.error).map((f) => f.group))) {
        const some = r.files.filter((f) => f.group === group && !f.error);
        packed.push(new File([await onePack(some)], safe(`${some[0].title}.printpack`), { type: "application/octet-stream" }));
        whole += some.reduce((n, f) => n + f.bytes, 0);
    }
    if (result !== r) return;
    const small = packed.reduce((n, f) => n + f.size, 0);
    $("bundle").hidden = false;
    $("bundle").querySelector(".value").textContent = megabytes(small);
    $("bundle").querySelector("small").textContent = `For a print queue that picks the printer later. As separate files it is ${megabytes(whole)}.`;
    $("bundle").onclick = () => save(packed);
}
function edit() {
    result = null;
    view.setPath(null);
    $("scrub").hidden = true;
    $("go-label").textContent = "Slice";
    stage(scene.objects.length ? "edit" : "empty");
    show();
}

const safe = (name) => name.replace(/[\\/:*?"<>|]+/g, "-");
/** Files for several printers name them, and those to print one after the other begin with a number. */
function fileName(f, files) {
    const groups = new Set(files.map((o) => o.group)).size, printers = new Set(files.map((o) => o.printer)).size;
    let name = f.title;
    if (groups === 1) {
        const names = [...new Set(scene.models().map((o) => o.name))];
        name = `${names[0]}${names.length > 1 ? ` and ${names.length - 1} more` : ""}`;
    } else name = `${String(f.group + 1).padStart(String(groups).length, "0")} ${name}`;
    return safe(`${name}${printers > 1 ? ` - ${f.printer_name}` : ""}.${f.ending || "gcode"}`);
}
/** On a phone a file is of no use in a downloads folder; its share sheet knows where it can go. */
const canShare = () => !saver && matchMedia("(pointer: coarse)").matches && !!navigator.canShare?.({ files: [new File(["G"], "a.gcode", { type: "text/plain" })] });
async function save(files) {
    if (canShare() && navigator.canShare({ files })) {
        try { return await navigator.share({ files }); } catch (e) { if (e.name === "AbortError") return; }
    }
    let [file] = files;
    if (files.length > 1 || (saver && !file.name.endsWith(".gcode"))) {
        const data = [];
        for (const f of files) data.push([f.name, new Uint8Array(await f.arrayBuffer())]);
        file = new File([await zip(data)], files.length > 1 ? "G-code.zip" : `${file.name}.zip`, { type: "application/zip" });
    }
    if (saver) {
        const plain = file.name.endsWith(".gcode");
        try {
            await saver.save({ filename: plain ? `${file.name}.txt` : file.name, data: file });
            toast(plain ? "Saved. Take .txt off its name before printing" : `Saved ${file.name}`);
        } catch (e) { if (e.code !== "declined") trouble(`The file could not be saved here. ${e.message || e.code}`); }
        return;
    }
    const a = el("a", { href: URL.createObjectURL(file), download: file.name });
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 60000);
    toast(`Saved ${file.name}`);
}

// ---- The page --------------------------------------------------------------------------------

const wide = matchMedia("(min-width: 860px)");
function room() {
    const p = $("panel").getBoundingClientRect();
    const under = wide.matches ? 0 : Math.min(p.height, innerHeight * 0.62);
    document.documentElement.style.setProperty("--under", `${under}px`);
    const left = body.dataset.stage === "done" ? (wide.matches ? 100 : 56) : 0;
    // The model's buttons need their place too.
    const tools = body.dataset.stage === "edit" ? Math.max($("tools").offsetHeight, 70) + 10 : 0;
    view.inset = wide.matches ? { left, right: p.width, bottom: tools > 100 ? tools : 0 } : { left, right: 0, bottom: under + tools };
    view.draw();
}
function tall(on) {
    $("panel").classList.toggle("tall", on);
    $("grip").setAttribute("aria-expanded", on);
    $("grip").setAttribute("aria-label", on ? "Show fewer settings" : "Show more settings");
}
function grip() {
    const g = $("grip");
    let from = null, moved = false;
    g.onpointerdown = (e) => { from = e.clientY; moved = false; g.setPointerCapture(e.pointerId); };
    g.onpointermove = (e) => {
        if (from === null || Math.abs(e.clientY - from) < 24) return;
        tall(e.clientY < from);
        moved = true;
        from = null;
    };
    g.onpointerup = () => { from = null; };
    g.onclick = () => { if (!moved) tall(!$("panel").classList.contains("tall")); };
}

async function run() {
    try { view = new View($("canvas")); } catch (e) { return said(e); }
    scene = new Scene(view);
    settings = new Settings(changeShown, (who) => { settings.who = who; inTurn(() => look(who)); });
    painter = new Painter(view, paintable);
    core = new Core((l) => { view.layer = l; view.draw(); });
    tools = new Tools({
        view, scene, remove: removeObject, pick, painter, addBlock: (o) => addBlock(o).catch(said),
        nozzles: () => (about.nozzles.length > 1 ? view.colors : [view.color]),
        settings: (o) => { settings.who = { object: o }; settings.open(); inTurn(() => look({ object: o })); },
        changed: (all) => { trouble(); count(); if (all) view.frame(); view.draw(); },
    });
    view.onPick = (hit) => {
        if (tools.flat) {
            if (!hit) return;
            tools.lay(hit);
            return pick(hit.object);
        }
        if (!view.path) pick(hit?.object || null);
    };
    view.onMove = (o, x, y) => { if (view.selected !== o) pick(o); scene.move(o, x, y); trouble(); };
    grip();
    const sizes = new ResizeObserver(room);
    for (const id of ["panel", "tools"]) sizes.observe($(id));
    addEventListener("resize", room);
    room();
    stage("empty");

    $("go").onclick = slice;
    $("back").onclick = edit;
    $("open").onclick = $("add").onclick = () => $("file").click();
    $("file").onchange = async () => { const f = [...$("file").files]; $("file").value = ""; await addFiles(f); };
    $("sample").onclick = () => addModel("Sample vase.stl", toStl(samplePart())).catch(said);
    $("fit").onclick = () => view.frame();
    $("more").onclick = () => $("menu").togglePopover();
    $("menu").onclick = (e) => {
        const what = e.target.dataset?.menu;
        $("menu").hidePopover();
        if (what === "arrange") { if (view.path) edit(); scene.arrange(); view.frame(); }
        if (what === "clear") { if (view.path) edit(); for (const o of [...scene.objects]) removeObject(o); }
        if (what === "speed") $("speed").showModal();
    };
    $("printer").onclick = () => printerSheet((id, name) => inTurn(() => usePrinter(id, name))).catch(said);
    $("others-row").onclick = () => othersSheet().catch(said);
    $("all").onclick = () => { settings.who = {}; settings.show(about); settings.open(); };
    $("each").checked = store.each;
    $("each").onchange = () => { store.each = $("each").checked; scene.gap = roomOn(kind, value).gap; scene.arrange(); view.frame(); trouble(); };
    $("quality").onchange = () => choose({ quality: $("quality").value });
    $("material").onchange = () => choose({ material: $("material").value });
    $("variant").onchange = () => choose({ variant: $("variant").value });
    $("infill").oninput = () => { $("infill-value").textContent = `${$("infill").value}%`; };
    $("infill").onchange = () => changeAll(kind.infill.set(Number($("infill").value)));
    $("support").onchange = () => changeAll(kind.support.set($("support").checked));
    $("travel").onchange = () => { view.showTravel = $("travel").checked; view.draw(); };
    $("speed-go").onclick = () => {
        $("speed-go").disabled = true;
        inTurn(async () => {
            const e = await slicer();
            await e.call("others", []);
            try { await speedTest(e, (id) => side.printerFile(id), store.slicer); } finally {
                $("speed-go").disabled = false;
                await load();
            }
        });
    };
    for (const d of document.querySelectorAll("dialog")) {
        d.querySelector("[data-close]").onclick = () => d.close();
        // A tap beside the sheet closes it.
        d.onclick = (e) => {
            const r = d.getBoundingClientRect();
            if (e.target === d && (e.clientY < r.top || e.clientX < r.left || e.clientX > r.right || e.clientY > r.bottom)) d.close();
        };
    }
    let deep = 0;
    addEventListener("dragenter", (e) => { e.preventDefault(); deep++; body.classList.add("dropping"); });
    addEventListener("dragleave", () => { if (--deep <= 0) { deep = 0; body.classList.remove("dropping"); } });
    addEventListener("dragover", (e) => e.preventDefault());
    addEventListener("drop", (e) => { e.preventDefault(); deep = 0; body.classList.remove("dropping"); addFiles(e.dataTransfer.files); });
    addEventListener("keydown", (e) => {
        if (e.target.closest("input, textarea, select, dialog") || !view.selected) return;
        if (e.key === "Delete" || e.key === "Backspace") removeObject(view.selected);
        if (e.key === "Escape") pick(null);
    });

    await inTurn(() => switchSlicer(store.slicer));
    view.frame(true);
    body.dataset.ready = "";
}
run().catch(said);
