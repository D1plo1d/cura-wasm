// Threads need two headers that some hosts, GitHub Pages among them, cannot send. There a service
// worker adds them, and the page loads once more to have them. It also keeps the app for later
// use without a network.
if ("serviceWorker" in navigator && window.isSecureContext && !new URLSearchParams(location.search).has("nosw")) {
    navigator.serviceWorker.register("sw.js").then((r) => {
        const again = () => {
            if (self.crossOriginIsolated || sessionStorage.getItem("isolated")) return;
            sessionStorage.setItem("isolated", "tried");
            location.reload();
        };
        if (navigator.serviceWorker.controller) return;
        const w = r.installing || r.waiting || r.active;
        if (w?.state === "activated") again();
        else navigator.serviceWorker.addEventListener("controllerchange", again);
    }).catch(() => { /* Without it the app still works, on one core. */ });
}
