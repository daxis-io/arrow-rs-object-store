self.addEventListener("install", (event) => {
  event.waitUntil(self.skipWaiting());
});

self.addEventListener("activate", (event) => {
  event.waitUntil(self.clients.claim());
});

self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  const bodyErrorCases = new Set([
    "resume-success",
    "missing-etag",
    "weak-etag",
    "changed-etag",
    "missing-resume-etag",
    "weak-resume-etag",
    "resume-200",
    "shifted-range",
    "enclosing-range",
    "changed-size",
    "truncated-exhausted",
  ]);
  const caseName = url.pathname.slice(1);
  if (
    url.origin !== self.location.origin ||
    event.request.method !== "GET" ||
    !bodyErrorCases.has(caseName)
  ) {
    return;
  }

  event.respondWith(
    (async () => {
      const response = await fetch(event.request);
      const failAfter = response.headers.get("X-Test-Body-Error-After");
      if (failAfter === null) return response;

      const bytes = new Uint8Array(await response.arrayBuffer());
      const split = Number.parseInt(failAfter, 10);
      const body = new ReadableStream({
        start(controller) {
          controller.enqueue(bytes.slice(0, split));
          setTimeout(() => controller.error(new Error("deterministic truncated body")), 10);
        },
      });
      return new Response(body, {
        status: response.status,
        statusText: response.statusText,
        headers: response.headers,
      });
    })(),
  );
});
