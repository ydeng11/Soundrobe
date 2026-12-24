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
    // The first versions with oklch(): any lower and the tokens become lab().
    target: ["chrome111", "edge111", "firefox113", "safari15.4"],
  },
});
