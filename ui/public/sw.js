// Alfred service worker: caches the app shell so the UI opens offline / instantly.
// Never caches anything under api/ (live data, auth, backups). Scope-relative so it works under any path prefix.
// The hub sends text assets br/gzip-encoded (`Vary: accept-encoding`); the Cache API stores the decoded body, so
// cached entries match regardless of encoding (`ignoreVary`).
const CACHE = "alfred-shell-v5";
const MATCH = { ignoreVary: true };
const SCOPE = new URL(self.registration.scope);
const SHELL = ["./", "./index.html", "./manifest.webmanifest", "./icon.svg", "./icon-maskable.svg", "./apple-touch-icon.png", "./icon-192.png", "./theme-init.js"].map(
  (p) => new URL(p, SCOPE).toString(),
);

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((c) => c.addAll(SHELL))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

function isApi(url) {
  return url.pathname.startsWith(SCOPE.pathname + "api/") || url.pathname.includes("/api/");
}

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== SCOPE.origin || !url.pathname.startsWith(SCOPE.pathname) || isApi(url)) return;

  // Navigations: network first (fresh index.html after an update), cached shell when offline.
  if (req.mode === "navigate") {
    event.respondWith(
      fetch(req)
        .then((res) => {
          if (res.ok) {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(new URL("./index.html", SCOPE).toString(), copy));
          }
          return res;
        })
        .catch(() => caches.match(new URL("./index.html", SCOPE).toString(), MATCH).then((r) => r || caches.match(SCOPE.toString(), MATCH))),
    );
    return;
  }

  // Hashed build assets are immutable: cache first. Other shell files: stale-while-revalidate.
  const immutable = url.pathname.includes("/assets/");
  event.respondWith(
    caches.match(req, MATCH).then((cached) => {
      const network = fetch(req)
        .then((res) => {
          if (res.ok && res.type === "basic") {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(req, copy));
          }
          return res;
        })
        .catch(() => cached);
      return immutable && cached ? cached : cached || network;
    }),
  );
});
