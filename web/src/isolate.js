// Threads need two headers that some hosts, GitHub Pages among them, cannot send. There a service
// worker adds them, and the page loads once more to have them. It also keeps the app for later
// use without a network.

/** Done once it is settled whether this page has threads. Never, where it is about to load again. */
window.isolation = (async () => {
    if (!("serviceWorker" in navigator) || !window.isSecureContext || new URLSearchParams(location.search).has("nosw")) return;
    const ready = navigator.serviceWorker.register("sw.js").then(async (r) => {
        const w = r.installing || r.waiting || r.active;
        if (w && w.state !== "activated") await new Promise((ok) => { w.onstatechange = () => w.state === "activated" && ok(); });
    });
    if (self.crossOriginIsolated) return void ready.catch(() => {});
    let tried = true;
    try { tried = sessionStorage.getItem("isolated"); sessionStorage.setItem("isolated", "tried"); } catch { /* Then not */ }
    if (tried) return;
    const late = new Promise((_, no) => { setTimeout(no, 5000); });
    try { await Promise.race([ready, late]); } catch { return; /* Without it the app still works, on one core. */ }
    location.reload();
    await new Promise(() => {});
})();
