// What is remembered on this device: the printer, what was chosen for it, and changed settings.
// In a private window nothing can be kept, and nothing needs to be.

const KEY = "cura";
const empty = { printer: "", choices: {}, changes: {}, nozzles: {}, recent: [], others: [], each: false };
let state;
try { state = { ...empty, ...JSON.parse(localStorage.getItem(KEY)) }; } catch { state = { ...empty }; }

export const store = {
    get printer() { return state.printer; },
    set printer(id) {
        state.printer = id;
        state.recent = [id, ...state.recent.filter((r) => r !== id)].slice(0, 5);
        keep();
    },
    get recent() { return state.recent; },
    get choice() { return state.choices[state.printer] || {}; },
    set choice(c) { state.choices[state.printer] = c; keep(); },
    get changes() { return state.changes[state.printer] || {}; },
    set changes(c) { state.changes[state.printer] = c; keep(); },
    /** Of each nozzle after the first `{ variant, material, own }`, and `own`, its changed settings, of that too */
    get nozzles() { return state.nozzles[state.printer] || []; },
    set nozzles(n) { state.nozzles[state.printer] = n; keep(); },
    /** Everything that was chosen for any printer, as the slicer takes it */
    setup(id) {
        const { quality, ...first } = state.choices[id] || {}, more = state.nozzles[id] || [];
        return {
            quality, changes: state.changes[id] || {}, own: more.map((n) => n.own || {}),
            // Without a list it is not said how many are in use.
            nozzles: more.map(({ variant, material }, k) => (k ? { variant, material } : first)), first,
        };
    },
    /** Printers that get files too, by id */
    get others() { return state.others; },
    set others(o) { state.others = o; keep(); },
    /** Whether each model gets a file of its own */
    get each() { return state.each; },
    set each(e) { state.each = e; keep(); },
};
function keep() {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch { /* See above. */ }
}
