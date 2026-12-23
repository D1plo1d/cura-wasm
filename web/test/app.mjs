// Uses the app as people do, on a phone and on a desktop: node web/test/app.mjs
// SHOTS=folder keeps screenshots.
import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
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
    await page.click("[data-do=flat]");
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
