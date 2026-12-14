import { defineConfig } from "vite";

export default defineConfig({
  // Same-origin only: the server embeds dist/ next to /api/*.
  server: {
    proxy: {
      "/api": "http://127.0.0.1:8080",
      "/healthz": "http://127.0.0.1:8080",
      "/readyz": "http://127.0.0.1:8080",
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    sourcemap: false,
    // Never inline assets: data-URL inlining would violate the server
    // CSP (default-src 'self').
    assetsInlineLimit: 0,
    target: "es2020",
    // Two entries, one bundle directory: the app SPA (index.html,
    // served on the app origin) and the isolated epub.js reader
    // (reader.html + its epub.js chunk, served only on the reader
    // origin via Host-header routing — see
    // `crates/server/src/reader_origin.rs`). epub.js lands only in
    // the reader chunk, never in the app bundle.
    rollupOptions: {
      input: {
        main: "index.html",
        reader: "reader.html",
      },
    },
  },
});
