// What is remembered on this device: the printers, what was chosen for each, and changed settings.
// In a private window nothing can be kept, and nothing needs to be.

// Each slicer has printers and settings of its own, and so what is remembered is apart too.
const CHOICE = "slicer", OTHERS = "others", SLICERS = ["cura", "prusa"];
const kept = (key) => { try { return localStorage.getItem(key); } catch { return null; /* As it is */ } };
const read = (key) => { try { return JSON.parse(kept(key)); } catch { return null; } };
const keep = (key, value) => { try { localStorage.setItem(key, value); } catch { /* See above. */ } };

let slicer = new URLSearchParams(location.search).get("slicer") || kept(CHOICE);
if (!SLICERS.includes(slicer)) slicer = "cura";
const empty = () => ({ printer: "", choices: {}, changes: {}, nozzles: {}, recent: [], others: [], each: false });
const states = Object.fromEntries(SLICERS.map((s) => [s, { ...empty(), ...read(s) }]));
let state = states[slicer];
// They used to be of one slicer only.
let others = read(OTHERS) || state.others.map((id) => ({ slicer, id }));
others = others.filter((o) => SLICERS.includes(o?.slicer));
const save = () => keep(slicer, JSON.stringify(state));

export const store = {
    /** The one of the printer that is shown */
    get slicer() { return slicer; },
    set slicer(s) {
        const { each } = state;
        slicer = s;
        state = states[s];
        state.each = each;
        keep(CHOICE, s);
    },
    get printer() { return state.printer; },
    set printer(id) {
        state.printer = id;
        state.recent = [id, ...state.recent.filter((r) => r !== id)].slice(0, 5);
        save();
    },
    recent: (s) => states[s].recent,
    get choice() { return state.choices[state.printer] || {}; },
    set choice(c) { state.choices[state.printer] = c; save(); },
    get changes() { return state.changes[state.printer] || {}; },
    set changes(c) { state.changes[state.printer] = c; save(); },
    /** Of each nozzle after the first `{ variant, material, own }`, and `own`, its changed settings, of that too */
    get nozzles() { return state.nozzles[state.printer] || []; },
    set nozzles(n) { state.nozzles[state.printer] = n; save(); },
    /** Everything that was chosen for any printer of slicer `s`, and `printer`, which one was last shown there */
    of(s, id) {
        const { printer, choices, changes, nozzles } = states[s];
        return { printer, choice: choices[id] || {}, changes: changes[id] || {}, nozzles: nozzles[id] || [] };
    },
    /** Printers that get files too, of any slicer: `[{ slicer, id }]` */
    get others() { return others; },
    set others(o) { others = o; keep(OTHERS, JSON.stringify(o)); },
    /** Whether each model gets a file of its own */
    get each() { return state.each; },
    set each(e) { state.each = e; save(); },
};
