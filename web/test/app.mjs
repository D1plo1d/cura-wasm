// Uses the app as people do, on a phone and on a desktop: node web/test/app.mjs
// SHOTS=folder keeps screenshots. ONLY=words runs the tests with them in their names.
import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { inflateRawSync } from "node:zlib";
import { launch, kind } from "./browser.mjs";

const shots = process.env.SHOTS;
if (shots) await mkdir(shots, { recursive: true });
const serve = (env) => new Promise((ok) => {
    const s = spawn(process.execPath, [fileURLToPath(new URL("../serve.mjs", import.meta.url))], { env: { ...process.env, PORT: "0", ...env } });
    s.stdout.once("data", (d) => ok({ url: String(d).trim(), stop: () => s.kill() }));
});
const phone = { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true, acceptDownloads: true };
const small = { ...phone, viewport: { width: 320, height: 568 } };
const desktop = { viewport: { width: 1360, height: 820 }, acceptDownloads: true };

const browser = await launch();
let failed = 0;
async function test(name, options, plain, f) {
    if (process.env.ONLY && !name.includes(process.env.ONLY)) return;
    const server = await serve(plain ? { PLAIN: "1" } : {});
    const context = await browser.newContext(options), page = await context.newPage(), errors = [];
    page.setDefaultTimeout(60000);
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (m) => m.type() === "error" && !page.offline && errors.push(m.text()));
    page.shot = async (n) => {
        if (!shots) return;
        await page.waitForTimeout(500);
        await page.screenshot({ path: `${shots}/${name.replaceAll(" ", "-")}-${n}.png` });
    };
    const start = performance.now();
    try {
        await page.goto(server.url + (options.query || ""));
        await page.waitForSelector("body[data-ready]");
        await f(page, context, server);
        assert.deepEqual(errors, []);
        console.log(`ok    ${kind}: ${name}, ${((performance.now() - start) / 1000).toFixed(1)} s`);
    } catch (e) {
        failed++;
        console.log(`FAIL  ${kind}: ${name}\n${e.stack}\n${errors.join("\n")}`);
        console.log("state:", await page.evaluate(() => [document.body.dataset.stage, ...["trouble", "time", "amounts", "toast", "go"].map((i) => document.getElementById(i).textContent)].join(" | ")).catch(String));
        await page.shot("failed").catch(() => {});
    }
    await context.close();
    server.stop();
}
const stage = (page, s) => page.waitForSelector(`body[data-stage=${s}]`);
const text = (page, id) => page.textContent(id);
async function gcode(page) {
    const [d] = await Promise.all([page.waitForEvent("download"), page.click("#go")]);
    return { name: d.suggestedFilename(), text: await readFile(await d.path(), "utf8") };
}
/** Nothing may stick out of the screen, and everything to press has to be large enough. */
async function fits(page) {
    const bad = await page.evaluate(() => {
        const out = [];
        for (const e of document.querySelectorAll("button, select, input, a, h1, h2, p, output")) {
            const r = e.getBoundingClientRect();
            if (!r.width || !e.checkVisibility() || e.closest(".scroll")) continue;
            const box = e.closest("#panel")?.getBoundingClientRect() || { left: 0, right: innerWidth };
            if (r.left < box.left - 1 || r.right > box.right - (e.closest("#panel") ? 8 : 0) + 1) out.push(`${e.id || e.textContent} is cut off`);
            if (r.left < -1 || r.right > innerWidth + 1) out.push(`${e.id || e.textContent} is off the screen`);
            if (e.matches("button, select") && r.height < 28) out.push(`${e.id || e.textContent} is ${r.height} px high`);
        }
        return out;
    });
    assert.deepEqual(bad, []);
}
async function pickPrinter(page, words, name) {
    await page.click("#printer");
    await page.fill("#find-printer", words);
    await page.shot("printers");
    await page.click(`.pick:has-text("${name}")`);
    await page.waitForFunction((n) => document.querySelector("#printer-name").textContent.includes(n), name);
}

for (const [size, options] of [["phone", phone], ["small phone", small], ["desktop", desktop]]) {
    await test(`${size}`, options, false, async (page) => {
        await fits(page);
        await page.shot("start");
        await page.click("#sample");
        await stage(page, "edit");
        await fits(page);
        await page.shot("model");
        if (size !== "desktop") await page.click("#grip");
        await page.click("#support");
        await page.locator("#infill").fill("35");
        await page.click("#hold button:has-text('Brim')");
        await page.waitForFunction(() => document.querySelector("#changed").textContent === "3 changed");
        await fits(page);
        await page.shot("settings");
        await page.click("#all");
        await page.fill("#find-setting", "layer height");
        await page.fill("#s-layer_height", "0,28");
        await page.keyboard.press("Tab");
        await page.waitForFunction(() => document.querySelector("#changed").textContent === "4 changed");
        await page.fill("#s-layer_height", "-1");
        await page.keyboard.press("Tab");
        assert.match(await text(page, ".setting:has(#s-layer_height) .bad"), /At least/);
        await page.shot("all");
        await page.click("#settings [data-close]");
        if (size !== "desktop") await page.click("#grip");
        await page.click("#go");
        await stage(page, "done");
        await fits(page);
        await page.shot("sliced");
        assert.match(await text(page, "#amounts"), /215 layers/);
        const kinds = await page.locator("#legend span").allTextContents();
        assert.deepEqual(kinds, ["Outer wall", "Inner wall", "Top and bottom", "Infill", "Support", "Support interface", "Skirt or brim", "Travel"]);
        const { name, text: g } = await gcode(page);
        assert.equal(name, "Sample vase.gcode");
        assert.match(g, /;LAYER:214\n/);
        assert.match(g, /;TYPE:SKIRT/);
        assert.doesNotMatch(g, /;nozzle_diameter/);
        assert.match(g, /M104 S|M109 S/);
        // The slider goes through the layers
        const b = await page.locator("#core").boundingBox();
        await page.mouse.click(b.x + 20, b.y + b.height / 2);
        assert.match(await text(page, "#scrub-label"), /^10[678] of 215$/);
        await page.shot("layer");
        await page.click("#back");
        await stage(page, "edit");
        await page.reload();
        await page.waitForSelector("body[data-ready]");
        assert.equal(await text(page, "#changed"), "4 changed");
    });
}

await test("belt printer", phone, false, async (page) => {
    await pickPrinter(page, "cr-30", "CR-30");
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("[data-do=copy]");
    await page.fill("#tool-panel .field", "4");
    await page.click("#tool-panel .main");
    await page.shot("copies");
    await page.click("#go");
    await stage(page, "done");
    await page.shot("sliced");
    const { text: g } = await gcode(page);
    // The belt only ever goes forward, and the gantry stays above it.
    let z = -Infinity, printing = false;
    for (const l of g.split("\n")) {
        if (l.startsWith(";LAYER:0")) printing = true;
        if (l.startsWith(";TIME_ELAPSED")) printing = !g.endsWith(l) && printing;
        const m = printing && /^G[01] .*Z(-?[\d.]+)/.exec(l);
        if (m) { assert.ok(+m[1] >= z - 1e-6, l); z = +m[1]; }
    }
    assert.ok(z > 100, `The belt went ${z} mm`);
});

await test("model tools", desktop, false, async (page) => {
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("[data-tool=size]");
    const height = page.locator("#tool-panel .sizes input").nth(2);
    assert.equal(await height.inputValue(), "60");
    await height.fill("30");
    await height.press("Enter");
    assert.equal(await page.locator("#tool-panel .scale input").inputValue(), "50");
    await page.click("[data-tool=turn]");
    await page.locator("#tool-panel .line").first().locator("button").last().click();
    await page.click("[data-tool=size]");
    assert.equal(await page.locator("#tool-panel .sizes input").nth(1).inputValue(), "30");
    // Laying it on its flat end makes it stand again.
    await page.click("[data-tool=turn]");
    await page.click("#flat");
    const v = await page.locator("#canvas").boundingBox();
    await page.shot("lying");
    await page.mouse.click(v.x + v.width * 0.418, v.y + v.height * 0.7);
    await page.click("[data-tool=size]");
    assert.equal(await height.inputValue(), "30");
    await page.locator("#tool-panel .scale input").fill("900");
    await page.locator("#tool-panel .scale input").press("Enter");
    await page.click("#go");
    assert.match(await text(page, "#trouble"), /does not fit/);
    await page.shot("too large");
    await page.click("text=Fill the bed");
    await page.click("[data-do=remove]");
    await stage(page, "empty");
    await page.setInputFiles("#file", { name: "bad.stl", mimeType: "model/stl", buffer: Buffer.from("solid nothing") });
    await page.waitForFunction(() => document.querySelector("#trouble").textContent.includes("could not be opened"));
});

/** All files of a ZIP without compression of its own, by name */
async function unzip(page) {
    const [d] = await Promise.all([page.waitForEvent("download"), page.click("#go")]);
    assert.equal(d.suggestedFilename(), "G-code.zip");
    const b = await readFile(await d.path()), out = {};
    for (let at = b.readUInt32LE(b.length - 6), n = b.readUInt16LE(b.length - 12); n; n--) {
        const [how, size, name, from] = [b.readUInt16LE(at + 10), b.readUInt32LE(at + 20), b.readUInt16LE(at + 28), b.readUInt32LE(at + 42)];
        const start = from + 30 + b.readUInt16LE(from + 26), data = b.subarray(start, start + size);
        out[b.toString("utf8", at + 46, at + 46 + name)] = (how ? inflateRawSync(data) : data).toString();
        at += 46 + name;
    }
    return out;
}
const stroke = async (page, from, to) => {
    await page.mouse.move(...from);
    await page.mouse.down();
    await page.mouse.move(...to, { steps: 12 });
    await page.mouse.up();
};

for (const [size, options, x, y] of [["phone", phone, 195, 180], ["desktop", desktop, 502, 270]]) {
    await test(`paint and blocks, ${size}`, options, false, async (page) => {
        await page.click("#sample");
        await stage(page, "edit");
        await page.click("[data-tool=paint]");
        await page.waitForTimeout(600);
        await stroke(page, [x, y - 50], [x, y + 50]);
        await page.shot("seam");
        await fits(page);
        await page.click("#tool-panel button:has-text('Supports')");
        await stroke(page, [x - 20, y - 40], [x + 20, y - 40]);
        await page.click("[data-tool=own]");
        await page.click("#add-block");
        await fits(page);
        await page.shot("block");
        await page.click("#own-settings");
        await page.fill("#find-setting", "infill density");
        await page.fill("#s-infill_sparse_density", "80");
        await page.keyboard.press("Tab");
        await page.waitForSelector(".setting:has(#s-infill_sparse_density) .undo:not([hidden])");
        await page.click("#settings [data-close]");
        assert.match(await text(page, "#own-settings"), /1 changed/);
        await page.click("#go");
        await stage(page, "done");
        await page.shot("sliced");
        const { text: g } = await gcode(page);
        assert.match(g, /;TYPE:SUPPORT/);
        // Where the outer walls begin, as seen from the middle of the bed: on the side that was painted
        const way = [];
        let at = null, z = 0, wall = false;
        for (const l of g.split("\n")) {
            const [, , px, py] = /^G[01]( F\S+)? X(\S+) Y(\S+)/.exec(l) || [], [, pz] = /^G[01] .*Z(\S+)/.exec(l) || [];
            if (px) at = [px - 117.5, py - 117.5];
            if (pz) z = Number(pz);
            if (l === ";TYPE:WALL-OUTER" && !wall && z > 43 && z < 52) way.push(Math.atan2(at[1], at[0]) * 180 / Math.PI);
            if (l.startsWith(";LAYER")) wall = false; else if (l === ";TYPE:WALL-OUTER") wall = true;
        }
        const near = way.filter((a) => Math.abs(a + 124) < 40).length;
        assert.ok(way.length > 30 && near > way.length * 0.8, `${near} of ${way.length}: ${way.slice(0, 9)}`);
    });
}

await test("several extruders", phone, false, async (page) => {
    await pickPrinter(page, "ultimaker s5", "S5");
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("[data-tool=own]");
    await page.click("#tool-panel .choices button >> nth=1");
    await fits(page);
    await page.shot("own");
    await page.click("#grip");
    await page.click("#all");
    await page.click("#setting-tabs button >> nth=2");
    await page.waitForSelector("#setting-tabs button:last-child[aria-checked=true]");
    await page.fill("#find-setting", "wall line count");
    await page.fill("#s-wall_line_count", "4");
    await page.keyboard.press("Tab");
    await page.waitForSelector(".setting:has(#s-wall_line_count) .undo:not([hidden])");
    await page.click("#setting-tabs button >> nth=1");
    await page.waitForFunction(() => document.querySelector("#s-wall_line_count").value !== "4");
    await page.shot("tabs");
    await page.click("#settings [data-close]");
    await page.click("#go");
    await stage(page, "done");
    const { text: g } = await gcode(page);
    assert.match(g, /^T1$/m);
    assert.doesNotMatch(g, /^T0$/m);
    await page.reload();
    await page.waitForSelector("body[data-ready]");
    assert.equal(await page.locator("#nozzle-row button").count(), 2);
});

await test("a file for each model and printer", phone, false, async (page) => {
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("[data-tool=size]");
    await page.locator("#tool-panel .scale input").fill("40");
    await page.locator("#tool-panel .scale input").press("Enter");
    await page.click("[data-do=copy]");
    await page.click("#tool-panel .main");
    await page.click("#each-row");
    await page.click("#go");
    await stage(page, "done");
    await fits(page);
    await page.shot("each");
    assert.match(await text(page, "#in-turn"), /In this order/);
    let files = await unzip(page);
    assert.deepEqual(Object.keys(files), ["1 Sample vase.gcode", "2 Sample vase.gcode"]);
    for (const g of Object.values(files)) assert.ok(g.includes("G28") && g.endsWith(";End of Gcode\n"));
    const alone = { "Creality Ender-3": Object.values(files) };
    // Other printers too, of other kinds
    await page.click("#back");
    await page.click("#grip");
    await page.click("#others-row");
    for (const [k, name] of ["prusa i3 mk3", "cr-30"].entries()) {
        await page.click("#other-add");
        await page.fill("#find-printer", name);
        await page.locator("#printer-list .pick").first().click();
        await page.waitForSelector(`#other-list .pick:nth-child(${k + 2})`);
    }
    assert.match(await text(page, "#other-list .pick:nth-child(2)"), /PLA.*no supports/);
    await page.shot("others");
    await page.click("#others [data-close]");
    await page.click("#go");
    await stage(page, "done");
    await page.waitForSelector("#bundle:not([hidden])");
    await fits(page);
    await page.shot("printers");
    files = await unzip(page);
    assert.equal(Object.keys(files).length, 6);
    assert.ok(Object.entries(files).every(([n, g]) => /Prusa/.test(n) === /Prusa/.test(/TARGET_MACHINE.NAME:(.*)/.exec(g)[1])), Object.keys(files).join());
    const [d] = await Promise.all([page.waitForEvent("download"), page.click("#bundle")]);
    assert.match(d.suggestedFilename(), /zip$/); // Two prints, each in a file for all printers
    // Every file is the same as with its printer alone.
    await page.click("#back");
    await page.click("#others-row");
    while (await page.locator("#other-list .round").count()) {
        const n = await page.locator("#other-list .round").count();
        await page.locator("#other-list .round").first().click();
        await page.waitForFunction((n) => document.querySelectorAll("#other-list .round").length < n, n);
    }
    await page.click("#others [data-close]");
    for (const [name, find] of [["Prusa", "prusa i3 mk3"], ["CR-30", "cr-30"]]) {
        await page.click("#printer");
        await page.fill("#find-printer", find);
        await page.locator("#printer-list .pick").first().click();
        await page.waitForFunction((n) => document.querySelector("#printer").textContent.includes(n), name);
        await page.click("#go");
        await stage(page, "done");
        alone[name] = Object.values(await unzip(page));
        await page.click("#back");
    }
    for (const [name, two] of Object.entries(alone)) {
        const mine = Object.entries(files).filter(([n]) => n.includes(name)).map(([, g]) => g);
        assert.equal(mine.length, 2, name);
        assert.ok(mine.every((g, k) => g === two[k]), `${name} gets another file among others than alone`);
    }
});

// PrusaSlicer's engine under the same app
const prusa = { ...phone, query: "?slicer=prusa" };
const layers = (g) => g.match(/^;LAYER_CHANGE$/gm).length;

await test("PrusaSlicer, phone", phone, false, async (page) => {
    // Chosen where the printers are
    await page.click("#printer");
    await page.click("#slicers button:has-text('PrusaSlicer')");
    await page.waitForFunction(() => document.querySelector("#slicer-about").textContent.includes("2.9.8"));
    await page.shot("slicers");
    await page.fill("#find-printer", "prusa mini");
    await page.locator("#printer-list .pick").first().click();
    await page.waitForFunction(() => document.querySelector("#printer-name").textContent.includes("MINI"));
    await page.click("#sample");
    await stage(page, "edit");
    await fits(page);
    await page.shot("model");
    await page.click("#grip");
    await page.click("#support");
    await page.locator("#infill").fill("35");
    await page.click("#hold button:has-text('Brim')");
    await page.waitForFunction(() => /changed/.test(document.querySelector("#changed").textContent));
    await fits(page);
    await page.shot("settings");
    await page.click("#all");
    await page.fill("#find-setting", "layer height");
    await page.fill("#s-layer_height", "0,25");
    await page.keyboard.press("Tab");
    await page.waitForSelector(".setting:has(#s-layer_height) .undo:not([hidden])");
    await page.shot("all");
    await page.click("#settings [data-close]");
    await page.click("#go");
    await stage(page, "done");
    await fits(page);
    await page.shot("sliced");
    const kinds = await page.locator("#legend span").allTextContents();
    for (const k of ["Outer wall", "Inner wall", "Infill", "Support", "Travel"]) assert.ok(kinds.includes(k), `${k} in ${kinds}`);
    const [d] = await Promise.all([page.waitForEvent("download"), page.click("#go")]);
    assert.equal(d.suggestedFilename(), "Sample vase.bgcode"); // As the maker has it for this printer
    assert.equal((await readFile(await d.path())).subarray(0, 4).toString(), "GCDE");
    await page.click("#back");
    await page.reload();
    await page.waitForSelector("body[data-ready]");
    assert.match(await text(page, "#printer-name"), /MINI/);
    // Cura is as it was left.
    await page.click("#printer");
    await page.click("#slicers button:has-text('Cura')");
    await page.waitForFunction(() => document.querySelector("#printer-name").textContent.includes("Ender-3"));
});

await test("PrusaSlicer, several printers", prusa, false, async (page) => {
    await pickPrinter(page, "ender-3", "Ender-3");
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("[data-tool=size]");
    await page.locator("#tool-panel .scale input").fill("40");
    await page.locator("#tool-panel .scale input").press("Enter");
    await page.click("#go");
    await stage(page, "done");
    const alone = await gcode(page);
    assert.equal(alone.name, "Sample vase.gcode");
    assert.match(alone.text, /^; generated by PrusaSlicer 2\.9\.8/);
    assert.ok(alone.text.endsWith("; prusaslicer_config = end\n"));
    assert.match(await text(page, "#amounts"), new RegExp(`${layers(alone.text)} layers`));
    await page.click("#back");
    await page.click("#grip");
    await page.click("#others-row");
    for (const [k, name] of ["mk3s", "kobra"].entries()) {
        await page.click("#other-add");
        await page.fill("#find-printer", name);
        await page.locator("#printer-list .pick").first().click();
        await page.waitForSelector(`#other-list .pick:nth-child(${k + 2})`);
    }
    await page.shot("others");
    await page.click("#others [data-close]");
    await page.click("#go");
    await stage(page, "done");
    await page.waitForSelector("#bundle:not([hidden])");
    await fits(page);
    await page.shot("printers");
    const files = await unzip(page), dateless = (g) => g.replace(/^; generated by.*/, "");
    assert.equal(Object.keys(files).length, 3);
    const same = Object.entries(files).find(([n]) => n.includes("Ender-3"));
    assert.equal(dateless(same[1]), dateless(alone.text), "The Ender-3 gets another file among others than alone");
    const [d] = await Promise.all([page.waitForEvent("download"), page.click("#bundle")]);
    assert.match(d.suggestedFilename(), /\.printpack$/);
});

await test("PrusaSlicer, one core", { ...prusa, query: "?nosw&slicer=prusa" }, true, async (page) => {
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("#go");
    await stage(page, "done");
});

await test("stop and go on", desktop, false, async (page) => {
    await page.click("#sample");
    await stage(page, "edit");
    // Enough to do that it is still busy when it is told to stop
    await page.click("[data-do=copy]");
    await page.fill("#tool-panel .field", "7");
    await page.click("#tool-panel .main");
    await page.click("#go");
    await stage(page, "working");
    await page.waitForTimeout(300);
    await page.click("#go");
    await stage(page, "edit");
    await page.click("#go");
    await stage(page, "done");
});

await test("one core", { ...phone, query: "?nosw" }, true, async (page) => {
    assert.equal(await page.evaluate(() => self.crossOriginIsolated), false);
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("#go");
    await stage(page, "working");
    await page.click("#go");
    await stage(page, "edit");
    await page.click("#go");
    await stage(page, "done");
    assert.match(await text(page, "#amounts"), /300 layers/);
});

await test("host without the headers", phone, true, async (page) => {
    // The service worker makes the page isolated, unless it is told not to.
    await page.waitForFunction(() => self.crossOriginIsolated);
    await page.waitForSelector("body[data-ready]");
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("#go");
    await stage(page, "done");
    assert.match(await text(page, "#amounts"), /300 layers/);
});

await test("without a network", phone, true, async (page, context, server) => {
    await page.waitForFunction(() => self.crossOriginIsolated);
    await page.waitForSelector("body[data-ready]");
    await page.reload();
    await page.waitForSelector("body[data-ready]");
    server.stop();
    page.offline = true;
    await page.reload();
    await page.waitForSelector("body[data-ready]");
    await page.click("#sample");
    await stage(page, "edit");
    await page.click("#go");
    await stage(page, "done");
});

await browser.close();
process.exit(failed ? 1 : 0);
