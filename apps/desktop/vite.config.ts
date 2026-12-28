import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [svelte()],
  resolve: { alias: { $lib: "/src/lib" } },
  server: {
    port: 5173,
    strictPort: true,
    // The translations live at the root of the repository.
    fs: { allow: ["../.."] },
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    // The oldest web views the application runs in; those of Windows and Linux are kept
    // up to date by the system.
    target: ["chrome111", "safari16.4"],
    // The pages may only load files of their own.
    assetsInlineLimit: 0,
  },
  preview: { port: 4173, strictPort: true },
  test: {
    include: ["src/**/*.test.ts"],
    environment: "node",
  },
});
