import { fileURLToPath, URL } from "node:url";

import { defineConfig } from "vitest/config";

// Unit tests only (pure functions and small components). End-to-end and
// accessibility checks run in Playwright against the dev stack.
export default defineConfig({
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  esbuild: {
    jsx: "automatic",
  },
  test: {
    environment: "jsdom",
    globals: true,
    include: ["tests/**/*.test.{ts,tsx}", "src/**/*.test.{ts,tsx}"],
    setupFiles: ["tests/setup.ts"],
  },
});
