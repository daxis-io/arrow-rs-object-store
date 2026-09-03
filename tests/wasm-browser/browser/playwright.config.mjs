import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests",
  outputDir: "./test-results",
  fullyParallel: false,
  workers: 1,
  timeout: 30_000,
  expect: { timeout: 5_000 },
  webServer: {
    command: "node ./server.mjs",
    url: "http://127.0.0.1:4174/health",
    reuseExistingServer: false,
    timeout: 15_000,
  },
  use: {
    baseURL: "http://127.0.0.1:4174",
    ignoreHTTPSErrors: true,
  },
  projects: [
    { name: "chromium", use: { browserName: "chromium" } },
    { name: "firefox", use: { browserName: "firefox" } },
    { name: "webkit", use: { browserName: "webkit" } },
  ],
});
