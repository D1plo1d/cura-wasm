// Serves web/dist with the headers that threads need: node web/serve.mjs [port]
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

const root = process.env.ROOT || fileURLToPath(new URL("./dist", import.meta.url));
const types = {
    ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".wasm": "application/wasm",
    ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".webmanifest": "application/manifest+json",
};
const isolated = !process.env.PLAIN;
export const server = createServer(async (q, a) => {
    const path = normalize(decodeURIComponent(new URL(q.url, "http://x").pathname)).replace(/^(\.\.[/\\])+/, "");
    const file = join(root, path.endsWith("/") ? path + "index.html" : path);
    try {
        const body = await readFile(file);
        a.writeHead(200, {
            "content-type": types[extname(file)] || "application/octet-stream", "cache-control": "no-cache",
            ...(isolated && { "cross-origin-opener-policy": "same-origin", "cross-origin-embedder-policy": "require-corp" }),
        });
        a.end(body);
    } catch {
        a.writeHead(404).end("Not found");
    }
}).listen(Number(process.env.PORT ?? process.argv[2] ?? 8080), () => console.log(`http://localhost:${server.address().port}/`));
