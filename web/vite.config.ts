import { fileURLToPath, URL } from "node:url";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  // Dev only: the API runs separately (default `[api].bind`); same-origin in production.
  server: {
    proxy: {
      "/api": { target: process.env.BB_API_ORIGIN ?? "http://127.0.0.1:8000", changeOrigin: false },
      "/admin/api": {
        target: process.env.BB_API_ORIGIN ?? "http://127.0.0.1:8000",
        changeOrigin: false,
      },
    },
  },
  build: {
    rollupOptions: {
      input: {
        public: fileURLToPath(new URL("./index.html", import.meta.url)),
        admin: fileURLToPath(new URL("./admin.html", import.meta.url)),
      },
      output: {
        manualChunks(id) {
          if (id.includes("cytoscape")) {
            return "cytoscape";
          }
          return undefined;
        },
      },
    },
  },
});
