import { defineConfig, devices } from "@playwright/test";

/**
 * Tests of the built interface with its mock backend, so `npm run build` comes
 * first. README.md says how to run them in a container.
 */
export default defineConfig({
  testDir: "e2e",
  fullyParallel: true,
  workers: 2,
  reporter: "list",
  use: {
    ...devices["Desktop Chrome"],
    baseURL: "http://localhost:4173",
    viewport: { width: 960, height: 640 },
    locale: "en-US",
    timezoneId: "Asia/Seoul",
  },
  webServer: {
    command: "npm exec vite preview",
    url: "http://localhost:4173",
    reuseExistingServer: true,
  },
});
