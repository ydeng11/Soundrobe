import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  server: {
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  test: {
    testTimeout: 15000,
    // .claude/ and .amp/ hold agent worktrees and snapshots: whole copies of
    // this repository whose tests are not this checkout's.
    exclude: ["node_modules/**", "dist/**", "e2e/**", ".claude/**", ".amp/**"],
  },
  plugins: [react()],
  build: {
    outDir: "dist",
    // The desktop app runs in the system webview, which can be older than
    // Vite's default floor (Safari 16.4).
    target: ["es2020", "edge88", "firefox78", "chrome87", "safari14"],
    // The first versions with oklch(): any lower and the tokens become lab().
    cssTarget: ["chrome111", "edge111", "firefox113", "safari15.4"],
  },
});
