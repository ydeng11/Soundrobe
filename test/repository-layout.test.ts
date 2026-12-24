// @vitest-environment node
import { describe, expect, it } from "vitest";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";

const repositoryRoot = execFileSync("git", ["rev-parse", "--show-toplevel"], {
  encoding: "utf8",
}).trim();

describe("repository layout", () => {
  it("keeps the web service at the repository root and the desktop app in its own folder", () => {
    const requiredRootPaths = [
      "package.json",
      "package-lock.json",
      "index.html",
      "vite.config.ts",
      "tsconfig.json",
      "src/web",
      "src/shared",
      "src-tauri",
      "test",
      "data/artist-aliases.json",
      "desktop/package.json",
      "desktop/package-lock.json",
      "desktop/src/App.tsx",
      "desktop/src-tauri",
      "desktop/e2e-tauri",
    ];

    for (const requiredPath of requiredRootPaths) {
      expect(existsSync(resolve(repositoryRoot, requiredPath)), requiredPath).toBe(true);
    }

    expect(existsSync(resolve(repositoryRoot, "frontend"))).toBe(false);
  });

  // The container installs the root packages, so a desktop package here is one
  // more download, and one more advisory, for an image that never runs it.
  it("keeps the desktop app's packages out of the service's package", () => {
    const read = (path: string) =>
      JSON.parse(readFileSync(resolve(repositoryRoot, path), "utf8")) as {
        dependencies?: Record<string, string>;
        devDependencies?: Record<string, string>;
        packages: Record<string, unknown>;
      };
    const declared = (path: string) => {
      const { dependencies, devDependencies } = read(path);
      return Object.keys({ ...dependencies, ...devDependencies });
    };
    const locked = (path: string) =>
      Object.keys(read(path).packages).map((entry) => entry.split("node_modules/").at(-1)!);
    const desktopOnly = (name: string) =>
      /^(@tauri-apps\/|@wdio\/|webdriver|mocha$|tailwindcss$|autoprefixer$)/.test(name);

    expect(declared("package.json").filter(desktopOnly)).toEqual([]);
    expect(locked("package-lock.json").filter(desktopOnly)).toEqual([]);
    expect(declared("desktop/package.json")).toEqual(
      expect.arrayContaining(["@tauri-apps/api", "@tauri-apps/cli", "@wdio/cli", "tailwindcss"]),
    );
    // Shared code uses React hooks, and hooks break when two copies of React
    // are loaded, so the desktop app must use the one installed at the root.
    expect(locked("desktop/package-lock.json").filter((name) => /^react(-dom)?$/.test(name))).toEqual([]);
  });

  // The dependency runs one way: desktop code may load what the service has.
  it("keeps desktop code out of the service's source", () => {
    const sources = readdirSync(resolve(repositoryRoot, "src"), { recursive: true })
      .map((file) => `src/${file}`)
      .filter((file) => /\.tsx?$/.test(file));
    expect(sources.length).toBeGreaterThan(30);
    expect(
      sources.filter((file) =>
        /from "(@tauri-apps|@wdio)\/|\/desktop\/src\//.test(
          readFileSync(resolve(repositoryRoot, file), "utf8"),
        ),
      ),
    ).toEqual([]);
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

  it("sends no secrets, desktop code or copies of the repository to the image build", () => {
    // The build copies everything it is sent. `.env.local` holds the AI key, and
    // `.claude` and `.amp` hold whole worktrees and snapshots: gigabytes.
    const ignored = readFileSync(resolve(repositoryRoot, ".dockerignore"), "utf8").split("\n");
    expect(ignored).toEqual(
      expect.arrayContaining([".env*", ".claude", ".amp", "desktop", "src-tauri/target"]),
    );
  });
});
