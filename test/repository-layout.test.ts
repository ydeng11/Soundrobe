// @vitest-environment node
import { describe, expect, it } from "vitest";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";

const repositoryRoot = execFileSync("git", ["rev-parse", "--show-toplevel"], {
  encoding: "utf8",
}).trim();

describe("repository layout", () => {
  it("keeps the active Tauri application on the repository root golden path", () => {
    const requiredRootPaths = [
      "package.json",
      "package-lock.json",
      "index.html",
      "vite.config.ts",
      "tsconfig.json",
      "src",
      "src-tauri",
      "desktop/src-tauri",
      "test",
      "e2e-tauri",
      "data/artist-aliases.json",
    ];

    for (const requiredPath of requiredRootPaths) {
      expect(existsSync(resolve(repositoryRoot, requiredPath)), requiredPath).toBe(true);
    }

    expect(existsSync(resolve(repositoryRoot, "frontend"))).toBe(false);
  });

  it("packages the desktop renderer, not the browser workspace, into the desktop app", () => {
    const tauriConfig = JSON.parse(
      readFileSync(resolve(repositoryRoot, "desktop/src-tauri/tauri.conf.json"), "utf8"),
    ) as { build: { frontendDist: string } };
    const viteConfig = readFileSync(resolve(repositoryRoot, "desktop/vite.config.ts"), "utf8");

    expect(tauriConfig.build.frontendDist).toBe("../dist");
    expect(viteConfig).toContain('ignored: ["**/src-tauri/**"]');
  });

  // The container builds this crate, so anything the desktop app needs from
  // Tauri has to stay on the desktop side of the path dependency.
  it("keeps Tauri and the desktop app out of the service's Rust crate", () => {
    const read = (path: string) => readFileSync(resolve(repositoryRoot, path), "utf8");
    const locked = (path: string) =>
      [...read(path).matchAll(/^name = "([^"]+)"$/gm)].map(([, name]) => name!);
    const shell = (name: string) => /^(tauri|wry|tao|webkit2gtk|soundrobe-desktop)/.test(name);

    expect(locked("src-tauri/Cargo.lock").filter(shell)).toEqual([]);
    expect(locked("desktop/src-tauri/Cargo.lock").filter(shell)).toContain("tauri");
    expect(read("src-tauri/Cargo.toml")).not.toMatch(/tauri[-\w]*\s*=|^desktop\b/m);
    expect(read("desktop/src-tauri/Cargo.toml")).toMatch(
      /^soundrobe = \{ path = "\.\.\/\.\.\/src-tauri", default-features = false \}$/m,
    );
    const sources = readdirSync(resolve(repositoryRoot, "src-tauri/src"), { recursive: true })
      .map((file) => `src-tauri/src/${file}`)
      .filter((file) => file.endsWith(".rs"));
    expect(sources.length).toBeGreaterThan(50);
    expect(sources.filter((file) => /tauri::|feature = "desktop"/.test(read(file)))).toEqual([]);
  });

  it("keeps root utility scripts in their existing CommonJS runtime", () => {
    const scriptsPackage = JSON.parse(
      readFileSync(resolve(repositoryRoot, "scripts/package.json"), "utf8"),
    ) as { type: string };

    expect(scriptsPackage.type).toBe("commonjs");
  });

  it("keeps atomic replacement available to review recovery on every platform", () => {
    const mutations = readFileSync(
      resolve(repositoryRoot, "src-tauri/src/commands/mutations.rs"),
      "utf8",
    );
    const installs = mutations.match(
      /pub\(crate\) fn install_file_atomic\(source: &Path, destination: &Path\)/g,
    );
    const replaces = mutations.match(
      /pub\(crate\) fn replace_file_atomic\(source: &Path, destination: &Path\)/g,
    );

    // Review recovery and covers are sibling command modules that call these
    // helpers on every target. `install_file_atomic` has a Unix and a Windows
    // implementation, and `replace_file_atomic` is one definition shared by
    // both, so each must retain crate visibility and the shared one must not
    // be compiled for a single platform.
    expect(installs).toHaveLength(2);
    expect(replaces).toHaveLength(1);
    expect(mutations).not.toMatch(/#\[cfg\([^\]]*\)\]\npub\(crate\) fn replace_file_atomic\(/);
  });

  it("wires auto-tag review state and commands into the desktop runtime", () => {
    const desktop = readFileSync(
      resolve(repositoryRoot, "desktop/src-tauri/src/lib.rs"),
      "utf8",
    );

    // Opening a library clears the previous review session, and auto-tagging
    // records review snapshots. Missing either the store or a handler prevents
    // the native library workflow from starting.
    expect(desktop).toContain(
      "app.manage(ReviewStore::default());",
    );

    for (const command of [
      "auto_tag_reviews_clear",
      "auto_tag_reviews_list",
      "auto_tag_review_get",
      "auto_tag_review_keep",
      "auto_tag_review_revert",
      "auto_tag_review_artwork",
    ]) {
      expect(desktop).toContain(`commands::auto_tag_review::${command},`);
    }
  });
});

// Agent worktrees and snapshots keep full copies of this repository under
// .claude/ and .amp/. The test scripts filter by path fragments such as
// "test/components", which match inside those copies too, so without an
// exclude `npm run test:web` runs every stale copy and fails on their bugs.
describe("vitest file selection", () => {
  it("runs this repository's tests and none from nested copies under .claude or .amp", () => {
    const probe = "vitest-exclude-probe";
    const copies = [".claude/worktrees", ".amp/in"].map((parent) =>
      resolve(repositoryRoot, parent, probe, "test/components", `${probe}.test.ts`),
    );
    try {
      for (const copy of copies) {
        mkdirSync(dirname(copy), { recursive: true });
        writeFileSync(copy, 'import { it } from "vitest";\nit("probe", () => {});\n');
      }
      const listed = execFileSync(
        process.execPath,
        [resolve(repositoryRoot, "node_modules/vitest/vitest.mjs"), "list", "--filesOnly", probe, "test/repository-layout"],
        { cwd: repositoryRoot, encoding: "utf8" },
      )
        .split("\n")
        .map((line) => line.trim())
        .filter(Boolean);

      expect(listed).toContain("test/repository-layout.test.ts");
      expect(listed.filter((file) => file.includes(probe))).toEqual([]);
    } finally {
      for (const copy of copies) {
        rmSync(resolve(dirname(copy), "../.."), { recursive: true, force: true });
      }
    }
  }, 60_000);
});
