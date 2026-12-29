// The speed test: the sample part on this device, next to the original slicer on a computer.

import { $, el, plain } from "./dom.js";
import { samplePart, toStl } from "./sample.js";

/** Seconds that the original takes for the same part and settings on four cores of a server: see the README. Measured by
 *  `test/versus.mjs` for CuraEngine 5.14.0 on an AMD EPYC 9V45, and by `prusa/test/versus.mjs` for PrusaSlicer 2.9.8 on a 7763 */
export const NATIVE = {
    cura: { seconds: 2.06, name: "Cura engine", choice: { material: "generic_pla", quality: "standard" } },
    prusa: { seconds: 3.87, name: "PrusaSlicer", choice: {} },
};
const TIMES = 5;

export async function speedTest(engine, printerFile, slicer) {
    const { seconds, name, choice } = NATIVE[slicer];
    const text = $("speed-text"), box = $("speed-result");
    box.replaceChildren();
    await engine.call("printer", await printerFile("creality_ender3"));
    await engine.call("choose", choice);
    await engine.call("changes", {});
    const { id } = await engine.call("add", { name: "sample.stl", data: toStl(samplePart()) });
    const took = [];
    try {
        for (let i = 0; i <= TIMES; i++) {
            text.textContent = i ? `Slicing, ${i} of ${TIMES}` : "Warming up";
            took.push((await engine.call("slice", [[id, [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]]])).took / 1000);
        }
    } finally { await engine.call("remove", id).catch(() => {}); }
    const first = took.shift(), own = took.sort((a, b) => a - b)[TIMES >> 1], share = Math.round(seconds / own * 100);
    const cores = engine.threads === 1 ? "one core" : `${engine.threads} cores`;
    text.textContent = `Sliced on ${cores}. The first time took ${plain(first, 2)} s, before the browser had finished compiling.`;
    const most = Math.max(own, seconds);
    const bar = (name, s, mine) => el("div", { class: `bar${mine ? " own" : ""}` }, el("span", {}, name), el("b", {}, `${plain(s, 2)} s`), el("i", { style: `width:${s / most * 100}%` }));
    box.replaceChildren(el("p", { class: "big" }, `${share}%`), el("p", {}, `of the speed of the original ${name} on four cores of a current server`),
        bar("This device", own, true), bar(`Original ${name}, four cores`, seconds));
    $("speed-go").textContent = "Run again";
    return { own, first, share };
}
