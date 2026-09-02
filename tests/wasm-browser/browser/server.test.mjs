import assert from "node:assert/strict";
import { once } from "node:events";
import { spawn } from "node:child_process";
import test from "node:test";

test("two-origin fixture records exact range and If-Range headers", async (t) => {
  const server = spawn(process.execPath, ["./server.mjs"], { cwd: import.meta.dirname, stdio: ["ignore", "pipe", "pipe"] });
  t.after(() => server.kill("SIGTERM"));
  await once(server.stdout, "data");
  for (let i = 0; i < 50; i += 1) {
    try {
      const health = await fetch("http://127.0.0.1:4173/health");
      if (health.ok) break;
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  const response = await fetch("http://127.0.0.1:4174/initial-success", {
    headers: { Range: "bytes=0-9", "If-Range": '"v1"', Origin: "http://127.0.0.1:4173" },
  });
  assert.equal(response.status, 206);
  assert.equal(await response.text(), "helloworld");
  const state = await fetch("http://127.0.0.1:4174/__state?case=initial-success").then((value) => value.json());
  assert.deepEqual(state.requests, [{ range: "bytes=0-9", ifRange: '"v1"' }]);
});
