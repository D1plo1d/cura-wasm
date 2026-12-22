// Finds a browser: BROWSER=webkit or chromium, CHROME=path of an installed Chrome.
import { createRequire } from "node:module";
import { existsSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const require = createRequire(import.meta.url);
let playwright;
try { playwright = require("playwright"); } catch { playwright = require("/opt/npm-tools/node_modules/playwright"); }

export const kind = process.env.BROWSER || "chromium";
const chrome = process.env.CHROME || "/usr/bin/google-chrome";
/** Safari on an iPhone gives a worker 512 kB of stack, and WebKit on Linux as much as `ulimit` says. */
function smallStack() {
    const file = join(mkdtempSync(join(tmpdir(), "webkit-")), "run.sh");
    writeFileSync(file, `#!/bin/bash\nulimit -s 512\nexec "${playwright.webkit.executablePath()}" "$@"\n`, { mode: 0o755 });
    return file;
}
export const launchAs = (kind) => playwright[kind].launch(kind === "chromium" ? {
    executablePath: existsSync(chrome) ? chrome : undefined,
    args: ["--no-sandbox", "--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"],
} : process.platform === "linux" ? { executablePath: smallStack() } : {});
export const launch = () => launchAs(kind);
