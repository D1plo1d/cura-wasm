// What is remembered on this device: the printer, what was chosen for it, and changed settings.
// In a private window nothing can be kept, and nothing needs to be.

const KEY = "cura";
const empty = { printer: "", choices: {}, changes: {}, recent: [] };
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
};
function keep() {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch { /* See above. */ }
}
