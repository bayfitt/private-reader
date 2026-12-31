const CACHE = "private-reader-shell-v24-maqaf-compound-pairing";
const SHELL = [
  "./",
  "./index.html",
  "./styles.css",
  "./app.js",
  "./transliteration.wasm",
  "./layout-wasm/reader_layout_wasm.wasm",
  "./manifest.webmanifest",
  "./icons/reader-native.png",
  "./icons/reader-native-512.png",
  "./fonts/hebrew.ttf",
  "./fonts/hebrew-serif.ttf",
  "./fonts/ezra-sil-sr.ttf",
  "./fonts/ezra-sil.ttf",
  "./fonts/regular.ttf",
  "./fonts/latin-serif.ttf",
  "./fonts/trope-sans.ttf",
  "./fonts/trope-serif.ttf"
];

self.addEventListener("install", event => {
  event.waitUntil(caches.open(CACHE).then(cache => cache.addAll(SHELL)).then(() => self.skipWaiting()));
});

self.addEventListener("activate", event => {
  event.waitUntil(caches.keys().then(keys => Promise.all(keys
    .filter(key => key.startsWith("private-reader-shell-") && key !== CACHE)
    .map(key => caches.delete(key)))).then(() => self.clients.claim()));
});

self.addEventListener("fetch", event => {
  const url = new URL(event.request.url);
  if (event.request.method !== "GET" || url.origin !== self.location.origin ||
      url.pathname.startsWith("/api/") || url.pathname.startsWith("/reader-data/")) return;
  if (!url.pathname.startsWith(self.registration.scope)) return;
  event.respondWith(caches.match(event.request).then(cached => cached || fetch(event.request)));
});
