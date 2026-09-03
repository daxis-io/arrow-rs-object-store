import http from "node:http";
import https from "node:https";
import { readFile } from "node:fs/promises";
import { dirname, extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const root = dirname(fileURLToPath(import.meta.url));
const records = new Map();
const stateFor = (name) => {
  if (!records.has(name)) {
    records.set(name, {
      requests: [],
      preflights: 0,
      aborts: 0,
      corsDenied: 0,
      destinationRequests: 0,
    });
  }
  return records.get(name);
};
const cors = {
  "Access-Control-Allow-Origin": "http://127.0.0.1:4174",
  "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
  "Access-Control-Allow-Headers": "Range, If-Range, Content-Type, User-Agent",
  "Access-Control-Expose-Headers": "Content-Length, Content-Range, ETag, Content-Encoding",
};

function observeAbort(request, response, state) {
  let counted = false;
  const mark = () => {
    if (!counted && !response.writableFinished) {
      counted = true;
      state.aborts += 1;
    }
  };
  request.on("aborted", mark);
  response.on("close", mark);
}

function partial(response, body, start, end, size, etag = '"v1"', extra = {}) {
  response.writeHead(206, {
    ...cors,
    "Content-Length": String(body.length),
    "Content-Range": `bytes ${start}-${end}/${size}`,
    ...(etag === null ? {} : { ETag: etag }),
    ...extra,
  });
  response.end(body);
}

function truncated(response, etag = '"v1"') {
  response.writeHead(206, {
    ...cors,
    "Content-Length": "10",
    "Content-Range": "bytes 0-9/10",
    "X-Test-Body-Error-After": "5",
    ...(etag === null ? {} : { ETag: etag }),
  });
  response.end("helloworld");
}

async function serveStatic(pathname, response) {
  const relative = pathname === "/__page" ? "index.html" : pathname.slice(1);
  if (!relative.startsWith("pkg/") && relative !== "index.html" && relative !== "service-worker.js") return false;
  try {
    const body = await readFile(join(root, relative));
    response.writeHead(200, { "Content-Type": contentTypes.get(extname(relative)) ?? "application/octet-stream", "Content-Length": String(body.length) });
    response.end(body);
  } catch {
    response.writeHead(404, { "Content-Length": "0" });
    response.end();
  }
  return true;
}

const dataServer = http.createServer(async (request, response) => {
  const url = new URL(request.url, "http://127.0.0.1:4174");
  if (url.pathname === "/health") {
    response.writeHead(200, { "Content-Length": "2" });
    response.end("ok");
    return;
  }
  if (await serveStatic(url.pathname, response)) return;
  const name = url.pathname.slice(1);
  const state = stateFor(name);

  if (request.method === "OPTIONS") {
    state.preflights += 1;
    response.writeHead(204, name === "cors-rejection" ? {} : cors);
    response.end();
    return;
  }
  if (url.pathname === "/__reset" && request.method === "POST") {
    const caseName = url.searchParams.get("case");
    records.set(caseName, {
      requests: [],
      preflights: 0,
      aborts: 0,
      corsDenied: 0,
      destinationRequests: 0,
    });
    response.writeHead(204, cors);
    response.end();
    return;
  }
  if (url.pathname === "/__state") {
    const caseName = url.searchParams.get("case");
    const body = JSON.stringify(stateFor(caseName));
    response.writeHead(200, { ...cors, "Content-Type": "application/json", "Content-Length": String(Buffer.byteLength(body)) });
    response.end(body);
    return;
  }
  if (name.startsWith("ambient-")) {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    state.requests.push({
      method: request.method,
      ambient: request.headers["x-ambient"] ?? null,
      override: request.headers["x-ambient-override"] ?? null,
      body: body.toString(),
    });
    const responseBody = `ambient:${name}`;
    response.writeHead(200, {
      ...cors,
      "Content-Type": "text/plain",
      "Content-Length": String(Buffer.byteLength(responseBody)),
    });
    response.end(responseBody);
    return;
  }
  if (request.method !== "GET") {
    response.writeHead(405, { ...cors, "Content-Length": "0" });
    response.end();
    return;
  }

  state.requests.push({
    range: request.headers.range ?? null,
    ifRange: request.headers["if-range"] ?? null,
  });
  observeAbort(request, response, state);
  const attempt = state.requests.length;

  if (name === "redirect-http-target") {
    stateFor("redirect-http").destinationRequests += 1;
    response.writeHead(200, { ...cors, "Content-Length": "10", ETag: '"v1"' });
    response.end("helloworld");
    return;
  }

  if (name === "cancel-before-headers") {
    setTimeout(() => {
      if (!response.destroyed) partial(response, "helloworld", 0, 9, 10);
    }, 1_000);
    return;
  }
  if (name === "timeout-before-headers") {
    setTimeout(() => {
      if (!response.destroyed) partial(response, "helloworld", 0, 9, 10);
    }, 1_000);
    return;
  }
  if (name === "cancel-mid-body") {
    response.socket.setNoDelay(true);
    response.writeHead(206, { ...cors, "Content-Length": "131072", "Content-Range": "bytes 0-131071/131072", ETag: '"v1"' });
    response.flushHeaders();
    response.write(Buffer.alloc(65_536, 0x61));
    setTimeout(() => {
      if (!response.destroyed) response.end(Buffer.alloc(65_536, 0x62));
    }, 2_000);
    return;
  }
  if (name === "timeout-mid-body") {
    response.socket.setNoDelay(true);
    response.writeHead(206, { ...cors, "Content-Length": "131072", "Content-Range": "bytes 0-131071/131072", ETag: '"v1"' });
    response.flushHeaders();
    response.write(Buffer.alloc(65_536, 0x61));
    setTimeout(() => {
      if (!response.destroyed) response.end(Buffer.alloc(65_536, 0x62));
    }, 2_000);
    return;
  }
  if (name === "cancel-during-backoff") {
    response.writeHead(503, { ...cors, "Content-Length": "0" });
    response.end();
    return;
  }
  if (name === "transient-status" && attempt === 1) {
    response.writeHead(503, { ...cors, "Content-Length": "0" });
    response.end();
    return;
  }
  if (name === "initial-success" || name === "transient-status") {
    partial(response, "helloworld", 0, 9, 10);
    return;
  }
  if (name === "encoded-full-response") {
    const body = gzipSync("helloworld");
    response.writeHead(200, {
      ...cors,
      "Content-Length": String(body.length),
      "Content-Encoding": "gzip",
      ETag: '"v1"',
    });
    response.end(body);
    return;
  }
  if (name === "unsolicited-partial") {
    partial(response, "world", 5, 9, 10);
    return;
  }
  if (name === "unsolicited-full") {
    partial(response, "helloworld", 0, 9, 10);
    return;
  }
  if (name === "disabled-overall-delayed-headers") {
    setTimeout(() => {
      if (!response.destroyed) {
        response.writeHead(200, { ...cors, "Content-Length": "10", ETag: '"v1"' });
        response.end("helloworld");
      }
    }, 5_250);
    return;
  }
  if (name === "read-timeout-cleared") {
    response.writeHead(200, { ...cors, "Content-Length": "10", ETag: '"v1"' });
    response.end("helloworld");
    return;
  }

  const retryCases = new Set([
    "resume-success", "changed-etag", "missing-resume-etag", "weak-resume-etag",
    "resume-200", "shifted-range", "enclosing-range", "changed-size", "truncated-exhausted",
  ]);
  if (retryCases.has(name) && attempt === 1) {
    truncated(response);
    return;
  }
  if (name === "missing-etag") {
    truncated(response, null);
    return;
  }
  if (name === "weak-etag") {
    truncated(response, 'W/"v1"');
    return;
  }
  if (name === "resume-success") {
    partial(response, "world", 5, 9, 10);
    return;
  }
  if (name === "changed-etag") {
    partial(response, "world", 5, 9, 10, '"v2"');
    return;
  }
  if (name === "missing-resume-etag") {
    partial(response, "world", 5, 9, 10, null);
    return;
  }
  if (name === "weak-resume-etag") {
    partial(response, "world", 5, 9, 10, 'W/"v1"');
    return;
  }
  if (name === "resume-200") {
    response.writeHead(200, { ...cors, "Content-Length": "5", ETag: '"v1"' });
    response.end("world");
    return;
  }
  if (name === "shifted-range") {
    partial(response, "world", 4, 8, 10);
    return;
  }
  if (name === "enclosing-range") {
    partial(response, "helloworld", 0, 9, 10);
    return;
  }
  if (name === "changed-size") {
    partial(response, "world", 5, 9, 11);
    return;
  }
  if (name === "truncated-exhausted") {
    const start = Number.parseInt(request.headers.range.slice("bytes=".length).split("-")[0], 10);
    const body = "helloworld".slice(start);
    response.writeHead(206, {
      ...cors,
      "Content-Length": String(10 - start),
      "Content-Range": `bytes ${start}-9/10`,
      "X-Test-Body-Error-After": "1",
      ETag: '"v1"',
    });
    response.end(body);
    return;
  }
  if (name === "missing-content-range") {
    response.writeHead(206, { ...cors, "Content-Length": "10", ETag: '"v1"' });
    response.end("helloworld");
    return;
  }
  if (name === "malformed-content-range") {
    response.writeHead(206, { ...cors, "Content-Length": "10", "Content-Range": "bytes nope", ETag: '"v1"' });
    response.end("helloworld");
    return;
  }
  if (name === "wrong-content-length") {
    response.writeHead(206, { ...cors, "Content-Length": "5", "Content-Range": "bytes 0-9/10", ETag: '"v1"' });
    response.end("hello");
    return;
  }
  if (name === "encoded-response") {
    partial(response, "helloworld", 0, 9, 10, '"v1"', { "Content-Encoding": "x-object-store-test" });
    return;
  }
  response.writeHead(404, { ...cors, "Content-Length": "0" });
  response.end();
});

const contentTypes = new Map([[".html", "text/html"], [".js", "text/javascript"], [".wasm", "application/wasm"]]);
const pageServer = http.createServer((request, response) => {
  const url = new URL(request.url, "http://127.0.0.1:4173");
  if (url.pathname === "/health") {
    response.writeHead(200, { "Content-Length": "2" });
    response.end("ok");
    return;
  }
  if (url.pathname === "/cors-rejection") {
    const state = stateFor("cors-rejection");
    if (request.method === "OPTIONS") {
      state.preflights += 1;
      response.writeHead(204);
      response.end();
      return;
    }
    state.requests.push({ range: request.headers.range ?? null, ifRange: request.headers["if-range"] ?? null });
    state.corsDenied += 1;
    response.writeHead(206, {
      "Content-Length": "10",
      "Content-Range": "bytes 0-9/10",
      ETag: '"v1"',
    });
    response.end("helloworld");
    return;
  }
  response.writeHead(404, { "Content-Length": "0" });
  response.end();
});

const tlsOptions = {
  key: await readFile(join(root, "test-key.pem")),
  cert: await readFile(join(root, "test-cert.pem")),
};
const redirectServer = https.createServer(tlsOptions, (request, response) => {
  const url = new URL(request.url, "https://127.0.0.1:4175");
  const name = url.pathname.slice(1);

  if (url.pathname === "/health") {
    response.writeHead(200, { "Content-Length": "2" });
    response.end("ok");
    return;
  }
  if (request.method === "OPTIONS") {
    const state = stateFor(name);
    state.preflights += 1;
    response.writeHead(204, cors);
    response.end();
    return;
  }
  if (name === "redirect-http-target" || name === "redirect-https-target") {
    const source = name === "redirect-http-target" ? "redirect-http" : "redirect-https";
    stateFor(source).destinationRequests += 1;
    response.writeHead(200, { ...cors, "Content-Length": "10", ETag: '"v1"' });
    response.end("helloworld");
    return;
  }
  if (name === "strict-direct-https") {
    const state = stateFor(name);
    state.requests.push({ range: request.headers.range ?? null, ifRange: request.headers["if-range"] ?? null });
    response.writeHead(200, { ...cors, "Content-Length": "10", ETag: '"v1"' });
    response.end("helloworld");
    return;
  }
  if (name === "redirect-http" || name === "redirect-https") {
    const state = stateFor(name);
    state.requests.push({ range: request.headers.range ?? null, ifRange: request.headers["if-range"] ?? null });
    const location = name === "redirect-http"
      ? "http://127.0.0.1:4174/redirect-http-target"
      : "https://127.0.0.1:4175/redirect-https-target";
    response.writeHead(302, { ...cors, Location: location, "Content-Length": "0" });
    response.end();
    return;
  }
  response.writeHead(404, { ...cors, "Content-Length": "0" });
  response.end();
});

pageServer.listen(4173, "127.0.0.1", () => process.stdout.write("page server listening on 4173\n"));
dataServer.listen(4174, "127.0.0.1", () => process.stdout.write("data server listening on 4174\n"));
redirectServer.listen(4175, "127.0.0.1", () => process.stdout.write("redirect server listening on 4175\n"));

function shutdown() {
  pageServer.close();
  dataServer.close();
  redirectServer.close();
}
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
