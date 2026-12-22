// The speed test: the sample part on this device, next to Cura's own engine on a computer.

import { $, el, plain } from "./dom.js";
import { samplePart, toStl } from "./sample.js";

/** Seconds that CuraEngine 5.14.0 took for the same part and settings, by its number of threads.
 *  Measured on four cores of an AMD EPYC 9V45 by `test/versus.mjs`; see the README. */
export const NATIVE = { seconds: 2.06, threads: 4 };
const TIMES = 5;

export async function speedTest(engine, get) {
    const text = $("speed-text"), box = $("speed-result");
    box.replaceChildren();
    await engine.call("printer", await (await get("data/printers/creality_ender3.json")).text());
    await engine.call("choose", { material: "generic_pla", quality: "standard" });
    await engine.call("changes", {});
    const { id } = await engine.call("add", { name: "sample.stl", data: toStl(samplePart()) });
    const took = [];
    try {
        for (let i = 0; i <= TIMES; i++) {
            text.textContent = i ? `Slicing, ${i} of ${TIMES}` : "Warming up";
            took.push((await engine.call("slice", [[id, [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]]])).took / 1000);
        }
    } finally { await engine.call("remove", id).catch(() => {}); }
    const first = took.shift(), own = took.sort((a, b) => a - b)[TIMES >> 1], share = Math.round(NATIVE.seconds / own * 100);
    const cores = engine.threads === 1 ? "one core" : `${engine.threads} cores`;
    text.textContent = `Sliced on ${cores}. The first time took ${plain(first, 2)} s, before the browser had finished compiling.`;
    const most = Math.max(own, NATIVE.seconds);
    const bar = (name, s, mine) => el("div", { class: `bar${mine ? " own" : ""}` }, el("span", {}, name), el("b", {}, `${plain(s, 2)} s`), el("i", { style: `width:${s / most * 100}%` }));
    box.replaceChildren(el("p", { class: "big" }, `${share}%`), el("p", {}, "of the speed of the original Cura engine on four cores of a current server"),
        bar("This device", own, true), bar("Original Cura engine, four cores", NATIVE.seconds));
    $("speed-go").textContent = "Run again";
    return { own, first, share };
}
