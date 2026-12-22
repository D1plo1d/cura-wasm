// Ties the page together: models in, settings, slicing, and G-code out.

import { Engine } from "./engine.js";
import { View, LINES } from "./view.js";
import { Scene } from "./scene.js";
import { Tools } from "./tools.js";
import { Settings } from "./settings.js";
import { Core } from "./core.js";
import { store } from "./store.js";
import { samplePart, toStl } from "./sample.js";
import { speedTest } from "./speed.js";
import { $, el, toast, duration, plain } from "./dom.js";

const body = document.body;
const get = async (path) => {
    // Not before it is settled that the page stays: loading again would cut this off.
    await window.isolation;
    const r = await fetch(path);
    if (!r.ok) throw new Error("The printers could not be loaded. Check the connection and reload.");
    return r;
};
const data = {
    base: get("data/base.json").then((r) => r.text()),
    materials: get("data/materials.json").then((r) => r.text()),
    printers: get("data/printers.json").then((r) => r.json()),
};

// Whoever waits for these says what went wrong.
for (const d of Object.values(data)) d.catch(() => {});

/** A printer's definition. They are files of their own, or several to a file where the list says so. */
async function printerFile(id) {
    const { file } = (await data.printers).find((p) => p.id === id) || {};
    if (file) return JSON.stringify((await (await get(`data/${file}`)).json())[id]);
    return (await get(`data/printers/${encodeURIComponent(id)}.json`)).text();
}
// Shown as a Claude artifact, the page saves files through the page around it.
let saver = null;
window.claude?.use?.("downloads").then((d) => { saver = d; }, () => {});

let view, scene, tools, core, settings, engine, about, result = null;
const sources = new Map();   // Model id -> { name, data }, to start over after a crash
const stage = (s) => { body.dataset.stage = s; room(); };
const trouble = (text) => { $("trouble").textContent = text || ""; $("trouble").hidden = !text; };
const said = (e) => trouble(e?.message || String(e));

// ---- The slicer ----------------------------------------------------------------------------

async function start() {
    await window.isolation;
    let e = new Engine();
    try { await e.start(); } catch (why) {
        // Too little memory for threads, perhaps. One core is better than none.
        console.warn(why);
        e.end();
        e = await new Engine().start(1);
    }
    await e.call("open", { base: await data.base, materials: await data.materials });
    return e;
}
let starting = start();
starting.catch(() => {});
/** The slicer, started again if it has crashed */
async function slicer() {
    engine = await starting;
    if (!engine.dead) return engine;
    engine.end();
    starting = start();
    engine = await starting;
    if (store.printer) await loadPrinter();
    const moved = new Map();
    for (const [id, s] of sources) {
        const { id: now } = await engine.call("add", { name: s.name, data: s.data.slice(0) });
        moved.set(id, now);
    }
    const [models, old] = [new Map(view.models), new Map(sources)];
    view.models.clear();
    sources.clear();
    for (const [was, now] of moved) { view.models.set(now, models.get(was)); sources.set(now, old.get(was)); }
    for (const o of scene.objects) o.model = moved.get(o.model);
    return engine;
}

// ---- Printer, filament, quality and settings -------------------------------------------------

async function loadPrinter() {
    const json = await printerFile(store.printer);
    await engine.call("printer", json);
    await engine.call("choose", store.choice);
    await engine.call("changes", store.changes);
}
async function usePrinter(id) {
    store.printer = id;
    await slicer();
    await loadPrinter();
    await describe();
    scene.arrange();
    view.frame();
}
async function describe() {
    about = await (await slicer()).call("describe");
    show();
}
let queue = Promise.resolve();
/** Changes come one after the other, each seeing what the one before did. */
const inTurn = (f) => (queue = queue.then(f).then(() => trouble(), said));

const change = (key, value) => inTurn(async () => {
    const all = key === null ? {} : { ...store.changes };
    if (key !== null) { if (value === undefined) delete all[key]; else all[key] = value; }
    store.changes = all;
    await (await slicer()).call("changes", all);
    await describe();
});
const choose = (what) => inTurn(async () => {
    store.choice = { ...store.choice, ...what };
    await (await slicer()).call("choose", what);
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
    materials ??= JSON.parse(await data.materials);
    $("printer-name").textContent = about.printer.name;
    const { choice } = about;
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
    view.color = materials.find((m) => m.id === choice.material)?.color || "#ffc924";
    $("swatch").style.background = view.color;

    const infill = value("infill_sparse_density");
    $("infill").value = infill;
    $("infill-value").textContent = `${plain(infill, 0)}%`;
    $("support").checked = value("support_enable") === true;
    const belt = value("machine_belt") === true;
    const ways = belt ? [["none", "None"], ["brim", "Brim"]] : [["none", "None"], ["skirt", "Skirt"], ["brim", "Brim"], ["raft", "Raft"]];
    $("hold").querySelector(".choices").replaceChildren(...ways.map(([v, name]) => {
        const b = el("button", { role: "radio", onclick: () => change("adhesion_type", v) }, name);
        b.setAttribute("aria-checked", value("adhesion_type") === v);
        return b;
    }));
    settings.show(about);

    const [w, d, h] = ["machine_width", "machine_depth", "machine_height"].map(value);
    view.bed = {
        x: [-w / 2, w / 2], y: belt ? [0, 1e6] : [-d / 2, d / 2], z: belt ? d : h,
        belt: belt ? value("machine_belt_angle") * Math.PI / 180 : 0, round: value("machine_shape") === "elliptic",
    };
    view.steep = Math.sin((value("support_angle") ?? 50) * Math.PI / 180) + 0.001;
    view.draw();
}

async function printerSheet() {
    const all = await data.printers, list = $("printer-list"), field = $("find-printer");
    field.placeholder = `Search ${all.length} printers`;
    const pick = (p) => {
        const b = el("button", { class: "pick", onclick: () => { $("printers").close(); inTurn(() => usePrinter(p.id)); } }, p.name, p.belt ? el("small", {}, "Conveyor belt") : null);
        b.setAttribute("aria-current", p.id === store.printer);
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
            const groups = new Map(), recent = store.recent.map((id) => all.find((p) => p.id === id)).filter(Boolean);
            if (recent.length) groups.set("Used here", recent);
            groups.set("Conveyor belts", all.filter((p) => p.belt));
            for (const p of all) if (!p.belt) groups.set(p.maker, [...groups.get(p.maker) || [], p]);
            list.replaceChildren(...[...groups].flatMap(([maker, some]) => [el("h3", {}, maker), ...some.map(pick)]));
        }
        if (!found.length) list.append(el("p", { class: "none" }, "No printer has that name. Pick “Custom FFF printer” and set its size under All settings, Machine."));
        list.scrollTop = 0;
    };
    field.value = "";
    field.oninput = fill;
    fill();
    $("printers").showModal();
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
    const e = await slicer();
    await queue;
    const { id, triangles } = await e.call("add", { name, data: bytes.slice(0) });
    if (!triangles.length) throw new Error("It has no surfaces in it.");
    sources.set(id, { name, data: bytes });
    view.addModel(id, triangles);
    const o = scene.add(id, name.replace(/\.[^.]+$/, ""));
    // Some files are in metres or inches. The size shows it at once.
    stage("edit");
    pick(o);
    view.frame();
}
function pick(o) {
    view.selected = o;
    tools.update();
    view.draw();
}
function removeObject(o) {
    scene.remove(o);
    if (!scene.objects.some((p) => p.model === o.model)) {
        view.removeModel(o.model);
        sources.delete(o.model);
        engine.call("remove", o.model).catch(() => {});
    }
    pick(null);
    if (!scene.objects.length) stage("empty");
    trouble();
}

// ---- Slicing ---------------------------------------------------------------------------------

let stopping = false;
async function slice() {
    if (body.dataset.stage === "working") {
        // Without shared memory the slicer cannot be told, only ended. It starts again when needed.
        stopping = true;
        if (engine && !engine.stop()) engine.end();
        return;
    }
    if (body.dataset.stage === "done") return save();
    if (!scene.objects.length) return $("file").click();
    trouble();
    const out = scene.outside();
    if (out.length) {
        pick(out[0]);
        return trouble(out.length === scene.objects.length && out.length === 1 ? `${out[0].name} does not fit. Move it, or make it smaller under Size.`
            : `${out.length} of ${scene.objects.length} models do not fit. Move them, or remove some.`);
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
        if (engine.progress === undefined) $("go-label").textContent = `Slicing for ${Math.floor((performance.now() - since) / 1000)} s. Tap to stop`;
        $("go").style.setProperty("--done", engine.progress ?? 1);
    }, 60);
    try {
        await queue;
        const e = await slicer();
        if (stopping) throw new Error("Stopped.");
        const r = await e.call("slice", scene.placed());
        // Safari shares only straight after a tap, so the file has to be there by then.
        r.file = new File([await e.call("gcode")], fileName(), { type: "text/plain" });
        finish(r);
    } catch (e) {
        stage("edit");
        $("go-label").textContent = "Slice";
        if (e.message !== "Stopped.") trouble(engine.dead ? "The slicer ran out of memory or crashed. Try fewer or simpler models." : e.message);
    } finally {
        clearInterval(bar);
        $("go").style.setProperty("--done", 0);
        lock?.release();
    }
}

function finish(r) {
    const height = value("layer_height");
    view.setPath(r.path, r.pathLayers, height);
    core.load(r.path, r.pathLayers, height);
    delete r.path;
    result = r;
    $("time").textContent = duration(r.time);
    $("amounts").textContent = `${plain(r.grams, r.grams < 10 ? 1 : 0)} g, ${plain(r.filament / 1000, 2)} m of filament\n${r.layers.toLocaleString()} layers, sliced in ${plain(r.took / 1000, r.took < 9950 ? 1 : 0)} s`;
    const times = [1, 2, 3, 6, 7, 10, 5, 8].map((k) => [k, k === 8 ? r.times[8] + r.times[9] : r.times[k]]).filter(([, t]) => t > 0.5);
    $("legend").replaceChildren(...times.map(([k, t]) => el("li", {}, el("i", { style: `background:${LINES[k][1]}` }), el("span", {}, LINES[k][0]), el("b", {}, duration(t)))));
    $("warnings").replaceChildren(...r.warnings.map((w) => el("li", {}, w)));
    $("go-label").textContent = canShare() ? "Share G-code" : "Save G-code";
    $("scrub").hidden = false;
    stage("done");
    core.draw();
}
function edit() {
    result = null;
    view.setPath(null);
    $("scrub").hidden = true;
    $("go-label").textContent = "Slice";
    stage(scene.objects.length ? "edit" : "empty");
}

const fileName = () => {
    const names = [...new Set(scene.objects.map((o) => o.name))];
    return `${names[0]}${names.length > 1 ? ` and ${names.length - 1} more` : ""}.gcode`.replace(/[\\/:*?"<>|]+/g, "-");
};
/** On a phone a file is of no use in a downloads folder; its share sheet knows where it can go. */
const canShare = () => !saver && matchMedia("(pointer: coarse)").matches && !!navigator.canShare?.({ files: [new File(["G"], "a.gcode", { type: "text/plain" })] });
async function save() {
    const { file } = result;
    if (saver) {
        try {
            await saver.save({ filename: `${file.name}.txt`, data: file });
            toast("Saved. Take .txt off its name before printing");
        } catch (e) { if (e.code !== "declined") trouble(`The file could not be saved here. ${e.message || e.code}`); }
        return;
    }
    if (canShare()) {
        try { return await navigator.share({ files: [file] }); } catch (e) { if (e.name === "AbortError") return; }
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
    const tools = body.dataset.stage === "edit" ? 80 : 0;
    view.inset = wide.matches ? { left, right: p.width, bottom: 0 } : { left, right: 0, bottom: under + tools };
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
    settings = new Settings(change);
    core = new Core((l) => { view.layer = l; view.draw(); });
    tools = new Tools({
        view, scene, remove: removeObject, pick,
        changed: (all) => { trouble(); if (all) view.frame(); view.draw(); },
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
    new ResizeObserver(room).observe($("panel"));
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
    $("printer").onclick = printerSheet;
    $("all").onclick = () => settings.open();
    $("quality").onchange = () => choose({ quality: $("quality").value });
    $("material").onchange = () => choose({ material: $("material").value });
    $("variant").onchange = () => choose({ variant: $("variant").value });
    $("infill").oninput = () => { $("infill-value").textContent = `${$("infill").value}%`; };
    $("infill").onchange = () => change("infill_sparse_density", Number($("infill").value));
    $("support").onchange = () => change("support_enable", $("support").checked);
    $("travel").onchange = () => { view.showTravel = $("travel").checked; view.draw(); };
    $("speed-go").onclick = () => {
        $("speed-go").disabled = true;
        inTurn(async () => {
            const e = await slicer();
            try { await speedTest(e, printerFile); } finally {
                $("speed-go").disabled = false;
                await slicer();
                await loadPrinter();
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

    const known = (await data.printers).some((p) => p.id === store.printer);
    await inTurn(() => usePrinter(known ? store.printer : "creality_ender3"));
    view.frame(true);
    body.dataset.ready = "";
}
run().catch(said);
