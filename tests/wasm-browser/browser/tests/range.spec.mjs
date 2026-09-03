import { expect, test } from "@playwright/test";

const dataBase = "http://127.0.0.1:4174";
const corsBase = "http://127.0.0.1:4173";

async function state(caseName) {
  const response = await fetch(`${dataBase}/__state?case=${caseName}`);
  return response.json();
}

async function reset(caseName) {
  const response = await fetch(`${dataBase}/__reset?case=${caseName}`, { method: "POST" });
  expect(response.ok).toBeTruthy();
}

async function run(page, caseName) {
  const messages = [];
  const pageErrors = [];
  const onConsole = (message) => {
    if (message.type() === "error") messages.push(message.text());
  };
  const onPageError = (error) => pageErrors.push(error.message);
  page.on("console", onConsole);
  page.on("pageerror", onPageError);
  await page.goto("/__page");
  await page.evaluate(() => window.objectStoreWasmReady);
  const outcome = await page.evaluate(
    async ({ base, name }) => {
      try {
        return { ok: true, value: await window.runObjectStoreCase(base, name) };
      } catch (error) {
        return { ok: false, error: error === undefined ? "undefined" : String(error) };
      }
    },
    { base: caseName === "cors-rejection" ? corsBase : dataBase, name: caseName },
  );
  page.off("console", onConsole);
  page.off("pageerror", onPageError);
  const unexpected = messages.filter(
    (message) =>
      !/(Failed to load resource|CORS|cross-origin|Access-Control-Allow-Origin|ServiceWorker intercepted.*unexpected error|NS_BINDING_ABORTED|Load failed|network error|ERR_)/i.test(
        message,
      ),
  );
  expect(unexpected).toEqual([]);
  const unexpectedPageErrors = pageErrors.filter(
    (message) =>
      !/deterministic truncated body/i.test(message) &&
      (caseName !== "cors-rejection" || !/access control|cross-origin|CORS/i.test(message)),
  );
  expect(unexpectedPageErrors).toEqual([]);
  if (!outcome.ok) {
    throw new Error(
      `WASM case ${caseName} failed: ${outcome.error}; console=${JSON.stringify(messages)}; pageErrors=${JSON.stringify(pageErrors)}`,
    );
  }
  return outcome.value;
}

const typedCases = [
  "missing-etag",
  "weak-etag",
  "changed-etag",
  "missing-resume-etag",
  "weak-resume-etag",
  "resume-200",
  "shifted-range",
  "enclosing-range",
  "changed-size",
  "missing-content-range",
  "malformed-content-range",
  "wrong-content-length",
  "encoded-response",
  "truncated-exhausted",
];

test("initial exact range and transient status retain exact headers", async ({ page }) => {
  for (const caseName of ["initial-success", "transient-status"]) {
    await reset(caseName);
    expect(await run(page, caseName)).toBe(`bytes:${caseName}`);
    const observed = await state(caseName);
    expect(observed.requests.every((request) => request.range === "bytes=0-9")).toBeTruthy();
    expect(observed.requests.every((request) => request.ifRange === null)).toBeTruthy();
    expect(observed.requests).toHaveLength(caseName === "transient-status" ? 2 : 1);
  }
});

test("safe body retry resumes exact bytes with If-Range", async ({ page }) => {
  await reset("resume-success");
  expect(await run(page, "resume-success")).toBe("bytes:resume-success");
  const observed = await state("resume-success");
  expect(observed.requests).toEqual([
    { range: "bytes=0-9", ifRange: null },
    { range: "bytes=5-9", ifRange: '"v1"' },
  ]);
});

for (const caseName of typedCases) {
  test(`unsafe ${caseName} response has a public typed classification`, async ({ page }) => {
    await reset(caseName);
    expect(await run(page, caseName)).toBe(`typed:${caseName}`);
  });
}

test("browser CORS rejection is honestly opaque and non-retryable", async ({ page }) => {
  await reset("cors-rejection");
  expect(await run(page, "cors-rejection")).toBe("opaque:cors-rejection");
  const observed = await state("cors-rejection");
  expect(observed.corsDenied + observed.preflights).toBeGreaterThan(0);
  expect(observed.requests.length).toBeLessThanOrEqual(1);
  if (observed.requests.length === 1) {
    expect(observed.requests[0]).toEqual({ range: "bytes=0-9", ifRange: null });
  }
});

test("dropping before headers aborts the fetch", async ({ page }) => {
  await reset("cancel-before-headers");
  expect(await run(page, "cancel-before-headers")).toBe("cancelled-before-headers");
  const observed = await state("cancel-before-headers");
  expect(observed.requests).toHaveLength(1);
  expect(observed.aborts).toBeGreaterThan(0);
});

test("dropping the body stream aborts the fetch", async ({ page }) => {
  await reset("cancel-mid-body");
  expect(await run(page, "cancel-mid-body")).toBe("cancelled-mid-body");
  const observed = await state("cancel-mid-body");
  expect(observed.requests).toHaveLength(1);
  expect(observed.requests[0]).toEqual({ range: "bytes=0-131071", ifRange: null });
  expect(observed.aborts).toBeGreaterThan(0);
});

test("dropping during backoff suppresses later requests", async ({ page }) => {
  await reset("cancel-during-backoff");
  expect(await run(page, "cancel-during-backoff")).toBe("cancelled-during-backoff");
  const observed = await state("cancel-during-backoff");
  expect(observed.requests).toHaveLength(1);
});

for (const caseName of ["timeout-before-headers", "timeout-mid-body"]) {
  test(`configured timeout aborts ${caseName}`, async ({ page }) => {
    await reset(caseName);
    expect(await run(page, caseName)).toBe(`timeout:${caseName}`);
    const observed = await state(caseName);
    expect(observed.requests).toHaveLength(1);
    expect(observed.aborts).toBeGreaterThan(0);
  });
}

test("browser rejects a transparently decoded full GET before exposing bytes", async ({ page }) => {
  await reset("encoded-full-response");
  expect(await run(page, "encoded-full-response")).toBe("typed:encoded-full-response");
  const observed = await state("encoded-full-response");
  expect(observed.requests).toEqual([{ range: null, ifRange: null }]);
});
