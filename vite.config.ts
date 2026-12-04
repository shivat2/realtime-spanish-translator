import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  envPrefix: ["VITE_"],
  build: {
    target: ["es2021", "chrome105", "safari13"],
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("/node_modules/katex/")) return "math";
          if (id.includes("/node_modules/highlight.js/") || id.includes("/node_modules/lowlight/")) return "highlighting";
        },
      },
    },
  },
  test: { environment: "jsdom" }
});
