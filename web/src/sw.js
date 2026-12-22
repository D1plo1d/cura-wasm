// See isolate.js. The newest version comes from the network; without one, the last that was seen.
const KEEP = "cura-1";
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (e) => e.waitUntil((async () => {
    for (const k of await caches.keys()) if (k !== KEEP) await caches.delete(k);
    await self.clients.claim();
})()));
self.addEventListener("fetch", (e) => {
    const { request } = e;
    if (request.method !== "GET" || new URL(request.url).origin !== location.origin) return;
    e.respondWith((async () => {
        const cache = await caches.open(KEEP);
        let r;
        try {
            r = await fetch(request);
            if (r.ok) e.waitUntil(cache.put(request, r.clone()));
        } catch (error) {
            r = await cache.match(request, { ignoreSearch: request.mode === "navigate" });
            if (!r) throw error;
        }
        if (!r.status || r.type === "opaque" || r.redirected) return r;
        const headers = new Headers(r.headers);
        headers.set("Cross-Origin-Opener-Policy", "same-origin");
        headers.set("Cross-Origin-Embedder-Policy", "require-corp");
        headers.set("Cross-Origin-Resource-Policy", "same-origin");
        return new Response(r.body, { status: r.status, statusText: r.statusText, headers });
    })());
});
