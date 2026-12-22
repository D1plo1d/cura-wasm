// Finds a browser: BROWSER=webkit or chromium, CHROME=path of an installed Chrome.
import { createRequire } from "node:module";
import { existsSync } from "node:fs";

const require = createRequire(import.meta.url);
let playwright;
try { playwright = require("playwright"); } catch { playwright = require("/opt/npm-tools/node_modules/playwright"); }

export const kind = process.env.BROWSER || "chromium";
const chrome = process.env.CHROME || "/usr/bin/google-chrome";
export const launchAs = (kind) => playwright[kind].launch(kind === "chromium" ? {
    executablePath: existsSync(chrome) ? chrome : undefined,
    args: ["--no-sandbox", "--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"],
} : {});
export const launch = () => launchAs(kind);
