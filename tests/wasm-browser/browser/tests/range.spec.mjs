import { expect, test } from "@playwright/test";

const dataBase = "http://127.0.0.1:4174";
const corsBase = "http://127.0.0.1:4173";
const tlsBase = "https://127.0.0.1:4175";

async function state(caseName) {
  const response = await fetch(`${dataBase}/__state?case=${caseName}`);
  return response.json();
}

async function reset(caseName) {
  const response = await fetch(`${dataBase}/__reset?case=${caseName}`, { method: "POST" });
  expect(response.ok).toBeTruthy();
}

async function run(page, caseName, beforeCase) {
  const messages = [];
  const pageErrors = [];
  const onConsole = (message) => {
    if (message.type() === "error") messages.push(message.text());
  };
  const onPageError = (error) => pageErrors.push(error.message);
  page.on("console", onConsole);
  page.on("pageerror", onPageError);
  await page.addInitScript(() => {
    const originalSetTimeout = globalThis.setTimeout.bind(globalThis);
    const originalClearTimeout = globalThis.clearTimeout.bind(globalThis);
    const active = new Map();
    const metrics = { scheduled: [], fired: [], cleared: [] };
    globalThis.setTimeout = (callback, delay = 0, ...args) => {
      const milliseconds = Number(delay);
      let handle;
      handle = originalSetTimeout(() => {
        if (active.delete(handle)) metrics.fired.push(milliseconds);
        callback(...args);
      }, delay);
      active.set(handle, milliseconds);
      metrics.scheduled.push(milliseconds);
      return handle;
    };
    globalThis.clearTimeout = (handle) => {
      const delay = active.get(handle);
      if (active.delete(handle)) metrics.cleared.push(delay);
      originalClearTimeout(handle);
    };
    globalThis.__objectStoreTimerMetrics = {
      snapshot: () => ({ ...metrics, pending: [...active.values()] }),
    };
  });
  await page.goto("/__page");
  await page.evaluate(() => window.objectStoreWasmReady);
  if (beforeCase) await beforeCase(page);
  const outcome = await page.evaluate(
    async ({ base, name }) => {
      try {
        return { ok: true, value: await window.runObjectStoreCase(base, name) };
      } catch (error) {
        return { ok: false, error: error === undefined ? "undefined" : String(error) };
      }
    },
    {
      base:
        caseName === "cors-rejection"
          ? corsBase
          : [
                "redirect-http",
                "redirect-https",
                "fetch-install-non-writable",
                "fetch-install-readback-mismatch",
                "fetch-ownership-loss",
                "strict-owned-multiple",
                "allow-http-redirect",
              ].includes(caseName)
            ? tlsBase
            : caseName === "strict-other-scheme"
              ? "ftp://example.invalid"
              : dataBase,
      name: caseName,
    },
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

async function installNonWritableFetch(page) {
  await page.evaluate(() => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, "fetch");
    const originalFetch = globalThis.fetch;
    const metrics = { invocations: 0 };
    const instrumentedFetch = function (...args) {
      metrics.invocations += 1;
      return Reflect.apply(originalFetch, globalThis, args);
    };
    globalThis.__objectStoreFetchMetrics = metrics;
    globalThis.__restoreObjectStoreFetch = () =>
      Object.defineProperty(globalThis, "fetch", descriptor);
    Object.defineProperty(globalThis, "fetch", {
      value: instrumentedFetch,
      writable: false,
      configurable: true,
      enumerable: descriptor?.enumerable ?? true,
    });
  });
}

async function installMisleadingFetchSetter(page) {
  await page.evaluate(() => {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, "fetch");
    const originalFetch = globalThis.fetch;
    const metrics = { invocations: 0 };
    const instrumentedFetch = function (...args) {
      metrics.invocations += 1;
      return Reflect.apply(originalFetch, globalThis, args);
    };
    globalThis.__objectStoreFetchMetrics = metrics;
    globalThis.__restoreObjectStoreFetch = () =>
      Object.defineProperty(globalThis, "fetch", descriptor);
    Object.defineProperty(globalThis, "fetch", {
      get: () => instrumentedFetch,
      set: () => {},
      configurable: true,
      enumerable: descriptor?.enumerable ?? true,
    });
  });
}

async function restoreFetch(page) {
  await page.evaluate(() => globalThis.__restoreObjectStoreFetch?.());
}

async function fetchInvocations(page) {
  return page.evaluate(() => globalThis.__objectStoreFetchMetrics?.invocations ?? 0);
}

async function timerMetrics(page) {
  return page.evaluate(() => globalThis.__objectStoreTimerMetrics.snapshot());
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
  const timers = await timerMetrics(page);
  expect(timers.cleared).toContain(600);
  expect(timers.fired).not.toContain(600);
  expect(timers.pending).toEqual([]);
});

test("a naturally completed retry owns exactly one backoff timer", async ({ page }) => {
  await reset("transient-status");
  expect(await run(page, "transient-status")).toBe("bytes:transient-status");
  const timers = await timerMetrics(page);
  expect(timers.scheduled.filter((delay) => delay === 20)).toHaveLength(1);
  expect(timers.fired.filter((delay) => delay === 20)).toHaveLength(1);
  expect(timers.pending).toEqual([]);
});

test("successful headers and body clear their deadline timers", async ({ page }) => {
  await reset("initial-success");
  expect(await run(page, "initial-success")).toBe("bytes:initial-success");
  const timers = await timerMetrics(page);
  expect(timers.cleared.filter((delay) => delay >= 29_000).length).toBeGreaterThanOrEqual(2);
  expect(timers.pending).toEqual([]);

  await reset("read-timeout-cleared");
  expect(await run(page, "read-timeout-cleared")).toBe("bytes:read-timeout-cleared");
  const readTimers = await timerMetrics(page);
  expect(readTimers.cleared).toContain(2_000);
  expect(readTimers.pending).toEqual([]);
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

for (const caseName of ["unsolicited-partial", "unsolicited-full"]) {
  test(`un-ranged GET rejects ${caseName} 206 before exposing bytes`, async ({ page }) => {
    await reset(caseName);
    expect(await run(page, caseName)).toBe(`typed:${caseName}`);
    const observed = await state(caseName);
    expect(observed.requests).toEqual([{ range: null, ifRange: null }]);
  });
}

test("strict browser policy rejects direct HTTP before dispatch", async ({ page }) => {
  await reset("strict-direct-http");
  expect(await run(page, "strict-direct-http")).toBe("policy:strict-direct-http");
  const observed = await state("strict-direct-http");
  expect(observed.requests).toHaveLength(0);
});

test("strict browser policy rejects unsupported schemes before dispatch", async ({ page }) => {
  expect(await run(page, "strict-other-scheme")).toBe("policy:strict-other-scheme");
});

test("allow_http=true permits direct HTTP", async ({ page }) => {
  await reset("read-timeout-cleared");
  expect(await run(page, "allow-http")).toBe("bytes:allow-http");
  const observed = await state("read-timeout-cleared");
  expect(observed.requests).toHaveLength(1);
});

test("non-writable Fetch fails strict wrapper installation without dispatch", async ({ page }) => {
  await reset("redirect-https");
  try {
    expect(await run(page, "fetch-install-non-writable", installNonWritableFetch)).toBe(
      "policy:fetch-install-failure",
    );
    expect(await fetchInvocations(page)).toBe(0);
    const observed = await state("redirect-https");
    expect(observed.requests).toHaveLength(0);
    expect(observed.destinationRequests).toBe(0);
  } finally {
    await restoreFetch(page);
  }
});

test("successful Fetch assignment requires read-back identity", async ({ page }) => {
  await reset("redirect-https");
  try {
    expect(await run(page, "fetch-install-readback-mismatch", installMisleadingFetchSetter)).toBe(
      "policy:fetch-install-failure",
    );
    expect(await fetchInvocations(page)).toBe(0);
    const observed = await state("redirect-https");
    expect(observed.requests).toHaveLength(0);
    expect(observed.destinationRequests).toBe(0);
  } finally {
    await restoreFetch(page);
  }
});

test("strict dispatch fails closed after Fetch ownership is replaced", async ({ page }) => {
  await reset("strict-direct-https");
  await reset("redirect-https");
  const result = await run(page, "fetch-ownership-loss", async (activePage) => {
    await activePage.evaluate(() => {
      const originalFetch = globalThis.fetch;
      const metrics = { invocations: 0 };
      globalThis.__objectStoreFetchMetrics = metrics;
      globalThis.__objectStoreBeforeStrictDispatch = () => {
        globalThis.fetch = function (...args) {
          metrics.invocations += 1;
          return Reflect.apply(originalFetch, globalThis, args);
        };
      };
    });
  });
  expect(result).toBe("policy:fetch-ownership-lost");
  expect(await fetchInvocations(page)).toBe(0);
  expect((await state("strict-direct-https")).requests).toHaveLength(1);
  const observed = await state("redirect-https");
  expect(observed.requests).toHaveLength(0);
  expect(observed.destinationRequests).toBe(0);
});

test("owned strict Fetch validates every request", async ({ page }) => {
  await reset("strict-direct-https");
  await reset("redirect-https");
  expect(await run(page, "strict-owned-multiple")).toBe("policy:strict-owned-multiple");
  expect((await state("strict-direct-https")).requests).toHaveLength(2);
  const observed = await state("redirect-https");
  expect(observed.requests).toHaveLength(1);
  expect(observed.destinationRequests).toBe(0);
});

test("allow_http=true retains Fetch redirect behavior", async ({ page }) => {
  await reset("redirect-https");
  expect(await run(page, "allow-http-redirect")).toBe("bytes:allow-http-redirect");
  const observed = await state("redirect-https");
  expect(observed.requests).toHaveLength(1);
  expect(observed.destinationRequests).toBe(1);
});

for (const caseName of ["redirect-http", "redirect-https"]) {
  test(`strict browser policy rejects ${caseName} before the next hop`, async ({ page }) => {
    await reset(caseName);
    expect(await run(page, caseName)).toBe(`policy:${caseName}`);
    const observed = await state(caseName);
    expect(observed.requests).toHaveLength(1);
    expect(observed.destinationRequests).toBe(0);
  });
}

test("explicit browser connect timeout is rejected before dispatch", async ({ page }) => {
  await reset("explicit-connect-timeout");
  expect(await run(page, "explicit-connect-timeout")).toBe("unsupported:connect-timeout");
  const observed = await state("explicit-connect-timeout");
  expect(observed.requests).toHaveLength(0);
});

test("disabling the overall timeout does not leave a connect-shaped deadline", async ({ page }) => {
  test.setTimeout(15_000);
  await reset("disabled-overall-delayed-headers");
  expect(await run(page, "disabled-overall-delayed-headers")).toBe(
    "bytes:disabled-overall-delayed-headers",
  );
  const observed = await state("disabled-overall-delayed-headers");
  expect(observed.requests).toHaveLength(1);
});
