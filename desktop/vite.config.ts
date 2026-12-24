import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  root: import.meta.dirname,
  server: {
    // Vite serves only this folder by default, and the shared code is above it.
    fs: { allow: [".."] },
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  test: {
    testTimeout: 15000,
    include: ["test/**/*.test.{ts,tsx}"],
  },
  plugins: [react()],
  build: {
    outDir: "dist",
    // The desktop app runs in the system webview, which can be older than
    // Vite's default floor (Safari 16.4).
    target: ["es2020", "edge88", "firefox78", "chrome87", "safari14"],
    // The stylesheet has always been built for newer webviews than the script.
    cssTarget: ["chrome111", "edge111", "firefox113", "safari15.4"],
  },
});
