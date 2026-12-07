/* Tijdsregistratie service worker. Bump CACHE_VERSION to invalidate all caches. */
const CACHE_VERSION = "v5";
const CACHE = `tijdsregistratie-${CACHE_VERSION}`;
const SHELL = [
  "/",
  "/manifest.webmanifest",
  "/icon.svg",
  "/icon-192.png",
  "/icon-512.png",
  "/icon-maskable-512.png",
  "/apple-touch-icon.png",
  "/favicon.ico",
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((cache) => cache.addAll(SHELL))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys
            .filter((key) => key.startsWith("tijdsregistratie-") && key !== CACHE)
            .map((key) => caches.delete(key)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

// Content-hashed files (Dioxus "-dxh<hash>" assets) never change under the same URL: cache-first.
function isImmutableAsset(url) {
  return url.pathname.startsWith("/assets/") && /-dxh[0-9a-f]+\./.test(url.pathname);
}

// Everything else static keeps its URL across builds (e.g. /wasm/app.js and app_bg.wasm, which must
// stay in step with the server-rendered HTML): network-first, cache only as offline fallback.
function isStaticAsset(url) {
  return (
    url.pathname.startsWith("/assets/") ||
    url.pathname.startsWith("/wasm/") ||
    /\.(?:wasm|js|css|png|svg|ico|webp|woff2?|webmanifest)$/.test(url.pathname)
  );
}

async function networkFirstAsset(request) {
  const cache = await caches.open(CACHE);
  try {
    const response = await fetch(request);
    if (response.ok && response.type === "basic") cache.put(request, response.clone());
    return response;
  } catch (err) {
    const cached = await cache.match(request);
    if (cached) return cached;
    throw err;
  }
}

async function networkFirstNavigation(request) {
  const cache = await caches.open(CACHE);
  try {
    const response = await fetch(request);
    if (response.ok && new URL(request.url).pathname === "/") {
      cache.put("/", response.clone());
    }
    return response;
  } catch (err) {
    const cached = await cache.match("/");
    if (cached) return cached;
    throw err;
  }
}

async function cacheFirstWithRefresh(event) {
  const cache = await caches.open(CACHE);
  const cached = await cache.match(event.request);
  const refresh = fetch(event.request)
    .then((response) => {
      if (response.ok && response.type === "basic") {
        cache.put(event.request, response.clone());
      }
      return response;
    })
    .catch(() => undefined);
  if (cached) {
    event.waitUntil(refresh);
    return cached;
  }
  const response = await refresh;
  return response || Response.error();
}

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  // Never cache API / server function traffic, the service worker itself or the generated theme
  // (it changes with the organisation's brand colour).
  if (url.pathname.startsWith("/api/") || url.pathname === "/sw.js" || url.pathname === "/theme.css") return;

  if (request.mode === "navigate") {
    event.respondWith(networkFirstNavigation(request));
  } else if (isImmutableAsset(url)) {
    event.respondWith(cacheFirstWithRefresh(event));
  } else if (isStaticAsset(url)) {
    event.respondWith(networkFirstAsset(request));
  }
});

// Web Push: the server sends {title, body, url, tag} (encrypted by the push service protocol). A
// notification is shown for every push, as the browser requires of a "userVisibleOnly" subscription.
self.addEventListener("push", (event) => {
  let notice = {};
  try {
    notice = event.data ? event.data.json() : {};
  } catch (err) {
    notice = {};
  }
  const title = typeof notice.title === "string" && notice.title ? notice.title : "Tijdsregistratie";
  event.waitUntil(
    self.registration.showNotification(title, {
      body: typeof notice.body === "string" ? notice.body : "",
      tag: typeof notice.tag === "string" ? notice.tag : undefined,
      icon: "/icon-192.png",
      badge: "/icon-192.png",
      data: { url: typeof notice.url === "string" ? notice.url : "/" },
    }),
  );
});

// A tap opens the app: an open window is focused and taken to the url, otherwise a new one opens. Only paths of this
// app are followed, whatever the payload says.
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const requested = event.notification.data && event.notification.data.url;
  const target = new URL(typeof requested === "string" ? requested : "/", self.location.origin);
  const url = target.origin === self.location.origin ? target.href : self.location.origin + "/";
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((windows) => {
      for (const client of windows) {
        if (new URL(client.url).origin === self.location.origin && "focus" in client) {
          return client
            .focus()
            .then((focused) => (focused && "navigate" in focused ? focused.navigate(url) : focused));
        }
      }
      return self.clients.openWindow(url);
    }),
  );
});
