// @vitest-environment node
import { relative, resolve } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import { build } from "vite";

const root = resolve(__dirname, "../..");

// The container serves this bundle. It must hold the browser workspace and
// nothing of the desktop app, which has its own folder, build and packages.
describe("web bundle", () => {
  let modules: string[];
  let css: string;

  beforeAll(async () => {
    const result = await build({
      root,
      configFile: resolve(root, "vite.config.ts"),
      logLevel: "silent",
      build: { write: false },
    });
    const { output } = Array.isArray(result) ? result[0] : (result as Extract<typeof result, { output: unknown }>);
    modules = output.flatMap((file) =>
      file.type === "chunk" ? file.moduleIds.map((id) => relative(root, id.replace(/^\0/, ""))) : [],
    );
    css = output
      .filter((file) => file.type === "asset" && file.fileName.endsWith(".css"))
      .map((file) => String((file as { source: string | Uint8Array }).source))
      .join("\n");
  }, 60_000);

  it("contains the browser workspace and its server adapter", () => {
    expect(modules).toContain("src/web/WebApp.tsx");
    expect(modules).toContain("src/shared/web-adapter.ts");
  });

  it("contains no Tauri package and no desktop source", () => {
    const desktop = modules.filter(
      (id) =>
        id.includes("@tauri-apps") ||
        id.includes("@wdio") ||
        id.startsWith("desktop/") ||
        id === "src/App.tsx" ||
        id.startsWith("src/components/") ||
        id.includes("tauri-adapter"),
    );
    expect(desktop).toEqual([]);
  });

  it("carries no styles of the desktop app", () => {
    // Desktop styling is Tailwind; its utilities all read these variables.
    expect(css).toContain(".sr-app");
    expect(css).not.toContain("--tw-");
    expect(css).not.toContain(".web-app");
  });
});
