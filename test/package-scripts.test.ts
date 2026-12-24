// @vitest-environment node
import { describe, expect, it } from "vitest";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { delimiter, dirname, join, resolve } from "node:path";
import { parse } from "yaml";

const __dirname = dirname(fileURLToPath(import.meta.url));

interface PackageJson {
  name: string;
  author: string;
  homepage: string;
  scripts: Record<string, string>;
}

interface WorkflowStep {
  id?: string;
  name?: string;
  if?: string;
  uses?: string;
  run?: string;
  env?: Record<string, string>;
  with?: Record<string, string | number | boolean>;
}

interface ReleaseWorkflow {
  on: {
    push?: { tags?: string[] };
    schedule?: unknown;
    workflow_dispatch?: unknown;
  };
  jobs: Record<
    string,
    {
      if?: string;
      "runs-on"?: string;
      permissions?: Record<string, string>;
      steps: WorkflowStep[];
    }
  >;
}

function namedStep(workflow: ReleaseWorkflow, job: string, name: string): WorkflowStep {
  const step = workflow.jobs[job]?.steps.find((candidate) => candidate.name === name);
  expect(step, `${job} step ${name}`).toBeDefined();
  return step!;
}

function readTestsWorkflow(): ReleaseWorkflow {
  return parse(readFileSync(resolve(__dirname, "../.github/workflows/tests.yml"), "utf8"));
}

/** Runs a shell script with stand-in executables first on PATH, as npm and CI do. */
function runShell(
  script: string,
  executables: Record<string, string>,
  env: Record<string, string> = {},
) {
  const bin = mkdtempSync(join(tmpdir(), "package-scripts-"));
  try {
    for (const [name, body] of Object.entries(executables)) {
      writeFileSync(join(bin, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    }
    const result = spawnSync("bash", ["-e", "-c", script], {
      encoding: "utf8",
      env: { ...process.env, ...env, PATH: `${bin}${delimiter}${process.env.PATH}` },
    });
    return { status: result.status, output: result.stdout + result.stderr };
  } finally {
    rmSync(bin, { recursive: true, force: true });
  }
}

function readPackageJson(): PackageJson {
  const packageJsonPath = resolve(__dirname, "../package.json");
  return JSON.parse(readFileSync(packageJsonPath, "utf8")) as PackageJson;
}

describe("package scripts", () => {
  it("declares needs_review auto-tag events in the shared desktop contract", () => {
    const desktopApi = readFileSync(
      resolve(__dirname, "../src/shared/desktop-api.ts"),
      "utf8",
    );

    expect(desktopApi).toMatch(
      /export interface AutoTagEvent[\s\S]*?\| "needs_review"/,
    );
  });

  it("keeps the Soundrobe identity synchronized across app manifests", () => {
    const packageJson = readPackageJson();
    const tauriConfig = JSON.parse(
      readFileSync(resolve(__dirname, "../src-tauri/tauri.conf.json"), "utf8"),
    ) as {
      productName: string;
      identifier: string;
      app: { windows: Array<{ title: string }> };
      bundle: { publisher: string; longDescription: string };
    };
    const cargoToml = readFileSync(
      resolve(__dirname, "../src-tauri/Cargo.toml"),
      "utf8",
    );

    expect(packageJson.name).toBe("soundrobe");
    expect(packageJson.author).toBe("Soundrobe Contributors");
    expect(packageJson.homepage).toBe("https://github.com/ydeng11/Soundrobe");
    expect(tauriConfig.productName).toBe("Soundrobe");
    expect(tauriConfig.identifier).toBe("com.ihelio.soundrobe");
    expect(tauriConfig.app.windows[0]?.title).toBe("Soundrobe");
    expect(tauriConfig.bundle.publisher).toBe("Soundrobe Contributors");
    expect(tauriConfig.bundle.longDescription).toMatch(/^Soundrobe is /);
    expect(cargoToml).toMatch(/^name = "soundrobe"$/m);
    expect(cargoToml).toMatch(/^name = "soundrobe_lib"$/m);
    expect(cargoToml).toMatch(/^authors = \["Soundrobe Contributors"\]$/m);
    expect(cargoToml).toMatch(/^homepage = "https:\/\/github\.com\/ydeng11\/Soundrobe"$/m);
  });

  it("keeps Tauri as the only application and packaging backend", () => {
    const legacyPaths = [
      "tests",
      "pyproject.toml",
      "uv.lock",
      "packaging/homebrew",
      "electron",
      "electron-builder.yml",
      "dist-electron",
      "e2e",
    ];

    for (const legacyPath of legacyPaths) {
      expect(existsSync(resolve(__dirname, "..", legacyPath)), legacyPath).toBe(false);
    }
  });

  it("keeps the app version synchronized across Tauri, Rust, and npm", () => {
    const packageJson = readFileSync(resolve(__dirname, "../package.json"), "utf8");
    const { version } = JSON.parse(packageJson) as { version: string };
    const tauriConfig = JSON.parse(
      readFileSync(resolve(__dirname, "../src-tauri/tauri.conf.json"), "utf8"),
    ) as { version: string };
    const cargoToml = readFileSync(
      resolve(__dirname, "../src-tauri/Cargo.toml"),
      "utf8",
    );
    const providers = readFileSync(
      resolve(__dirname, "../src-tauri/src/state/providers.rs"),
      "utf8",
    );
    const lyrics = readFileSync(
      resolve(__dirname, "../src-tauri/src/commands/lyrics.rs"),
      "utf8",
    );

    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
    expect(tauriConfig.version).toBe(version);
    expect(cargoToml).toMatch(
      new RegExp(`^version = "${version.replaceAll(".", "\\.")}"$`, "m"),
    );
    expect(providers).toContain('env!("CARGO_PKG_VERSION")');
    expect(lyrics).toContain('env!("CARGO_PKG_VERSION")');
  });

  it("uses Tauri as the desktop development and distribution runtime", () => {
    const { scripts } = readPackageJson();

    expect(scripts.dev).toBe("tauri dev");
    expect(scripts.build).toBe("tauri build");
    expect(scripts.dist).toBe("tauri build");
  });

  it("keeps the headless server behind an opt-in Cargo feature", () => {
    const cargoToml = readFileSync(
      resolve(__dirname, "../src-tauri/Cargo.toml"),
      "utf8",
    );
    const rustLib = readFileSync(
      resolve(__dirname, "../src-tauri/src/lib.rs"),
      "utf8",
    );

    expect(cargoToml).toMatch(/^default = \["desktop"\]$/m);
    expect(cargoToml).toMatch(/^desktop = \[/m);
    const serverFeature = cargoToml.match(/^server = \[([^\]]*)\]$/m)?.[1];
    expect(serverFeature).toBeDefined();
    expect(
      serverFeature!
        .split(",")
        .map((entry) => entry.trim().replaceAll('"', "")),
    ).toEqual([
      "dep:axum",
      "dep:tower",
      "dep:tower-http",
      "dep:subtle",
      "dep:tokio-util",
      "dep:futures-util",
      "dep:url",
      "dep:percent-encoding",
    ]);
    expect(cargoToml).toMatch(/^name = "soundrobe-server"$/m);
    expect(cargoToml).toMatch(/^required-features = \["server"\]$/m);
    expect(cargoToml).toMatch(/^tauri = \{[^\n]*optional = true[^\n]*\}$/m);
    expect(rustLib).toContain('cfg(all(feature = "desktop", feature = "server"))');
    expect(rustLib).toContain('compile_error!("desktop and server features are mutually exclusive")');
  });

  it("publishes only smoke-tested multi-architecture web images", () => {
    const workflow = readFileSync(
      resolve(__dirname, "../.github/workflows/web-service.yml"),
      "utf8",
    );

    expect(workflow).toMatch(/^name: Web service image$/m);
    expect(workflow).toContain('tags:\n      - "v*.*.*"');
    expect(workflow).toContain("workflow_dispatch:");
    expect(workflow).toContain("packages: write");
    expect(workflow).toContain("docker/setup-qemu-action@v3");
    expect(workflow).toContain("platforms: linux/amd64");
    expect(workflow).toContain("platforms: linux/amd64,linux/arm64");
    expect(workflow).toContain("Build amd64 smoke-test image");
    expect(workflow).toContain("Smoke-test the image before publication");
    expect(workflow).toContain("--read-only");
    expect(workflow).toContain("--cap-drop ALL");
    expect(workflow).toContain("Publish multi-architecture image");
    expect(workflow).toContain("push: true");
  });

  // Intent: the container serves what build:web writes, so the desktop app must
  // build its renderer with its own command and its own Vite configuration.
  it("builds the browser workspace and the desktop renderer separately", () => {
    const { scripts } = readPackageJson();
    const readTauriBuild = (file: string) =>
      (JSON.parse(readFileSync(resolve(__dirname, "../src-tauri", file), "utf8")) as {
        build: { beforeDevCommand?: string; beforeBuildCommand: string };
      }).build;

    expect(scripts["dev:web"]).toBe("vite");
    expect(scripts["build:web"]).toBe("tsc && vite build");
    expect(scripts["dev:desktop-web"]).toBe("vite --config desktop/vite.config.ts");
    expect(scripts["build:desktop-web"]).toBe("tsc && vite build --config desktop/vite.config.ts");
    expect(readTauriBuild("tauri.conf.json").beforeDevCommand).toBe("npm run dev:desktop-web");
    expect(readTauriBuild("tauri.conf.json").beforeBuildCommand).toBe("npm run build:desktop-web");
    expect(readTauriBuild("tauri.wdio.conf.json").beforeBuildCommand).toBe(
      "npm run build:desktop-web -- --mode wdio",
    );
    expect(scripts["ensure:electron-abi"]).toBeUndefined();
    expect(scripts["rebuild:electron"]).toBeUndefined();
    expect(scripts.postinstall).toBeUndefined();
  });

  it("runs renderer, mock-provider, evaluation, and Rust tests without native Node rebuilds", () => {
    const { scripts } = readPackageJson();

    expect(scripts["test:rust"]).toBe("cargo test --no-fail-fast --manifest-path src-tauri/Cargo.toml");
    expect(scripts["test:mock-provider"]).toBe("vitest run test/scripts/mock-provider-service.test.ts");
    for (const suite of [
      "vitest run test/scripts/review-auto-tag-subset.test.ts test/scripts/build-auto-tag-eval-suite.test.ts",
      "python3 -B scripts/auto-tag-eval-replay/test_paired.py",
      "node --test scripts/auto-tag-eval-replay/test_paired_cli.cjs",
    ]) {
      expect(scripts["test:review-eval"]).toContain(suite);
    }
    expect(scripts["test:native-node"]).toBeUndefined();
  });

  // Intent: one run shows every failure. A chain of `&&` stops at the first
  // failing suite, and the suites after it once went unrun in CI for a month.
  it("runs every npm test suite after one fails, and still fails", () => {
    const { scripts } = readPackageJson();
    const npm = `echo "ran $*"; test "$2" != "$FAILING_SUITE"`;
    const suites = ["test:web", "test:rust", "test:mock-provider", "test:review-eval"];

    for (const failing of suites) {
      const { status, output } = runShell(scripts.test, { npm }, { FAILING_SUITE: failing });
      expect(output.match(/^ran .*$/gm), failing).toEqual(suites.map((suite) => `ran run ${suite}`));
      expect(status, failing).not.toBe(0);
      expect(output, "the last line names what failed").toMatch(
        new RegExp(`Failed suites: ${failing}\\n$`),
      );
    }
    expect(runShell(scripts.test, { npm }, { FAILING_SUITE: "none" }).status).toBe(0);
  });

  it("runs every evaluation suite after one fails, and still fails", () => {
    const { scripts } = readPackageJson();
    const tools = ["vitest", "python3", "node"];
    const executables = Object.fromEntries(
      tools.map((tool) => [tool, `echo "ran ${tool}"; test "$FAILING_TOOL" != ${tool}`]),
    );

    for (const failing of tools) {
      const { status, output } = runShell(scripts["test:review-eval"], executables, {
        FAILING_TOOL: failing,
      });
      expect(output.match(/^ran .*$/gm), failing).toEqual(tools.map((tool) => `ran ${tool}`));
      expect(status, failing).not.toBe(0);
    }
    expect(
      runShell(scripts["test:review-eval"], executables, { FAILING_TOOL: "none" }).status,
    ).toBe(0);
  });

  it("runs both native app checks after one fails, and still fails", () => {
    const { scripts } = readPackageJson();
    const executables = {
      npm: `echo "ran npm $*"; test "$2" != "$FAILING"`,
      wdio: `echo "ran wdio $*"; test wdio != "$FAILING"`,
    };
    const run = (failing: string) => {
      const { status, output } = runShell(scripts["test:e2e"], executables, { FAILING: failing });
      return { status, output, ran: output.match(/^ran .*$/gm) };
    };
    const build = "ran npm run build:e2e";
    const everything = [build, "ran wdio run wdio.conf.ts", "ran npm run test:e2e:authority"];

    for (const [failing, command] of [
      ["wdio", "wdio run wdio.conf.ts"],
      ["test:e2e:authority", "npm run test:e2e:authority"],
    ]) {
      const { status, output, ran } = run(failing);
      expect(ran, failing).toEqual(everything);
      expect(status, failing).not.toBe(0);
      expect(output.trimEnd().split("\n").at(-1), "the last line names what failed").toBe(
        `Failed checks: ${command}`,
      );
    }

    const passing = run("none");
    expect(passing.ran).toEqual(everything);
    expect(passing.status).toBe(0);

    // Neither check means anything against an app that did not build.
    const unbuilt = run("build:e2e");
    expect(unbuilt.ran).toEqual([build]);
    expect(unbuilt.status).not.toBe(0);
  });

  it("checks out the history that the evaluation tests read", () => {
    // test_paired_cli.cjs compares provider sources at two pinned commits, which
    // a depth-1 checkout does not contain.
    const workflow = readTestsWorkflow();
    const checkout = workflow.jobs.unit.steps.find((step) =>
      step.uses?.startsWith("actions/checkout@"),
    );
    expect(checkout?.with?.["fetch-depth"], "unit checkout depth").toBe(0);
  });

  it("gates the headless server runtime, not only the desktop feature", () => {
    // The server runtime is behind a mutually exclusive feature, so the desktop
    // gate never compiles it: 466 tests lived outside every check. A guardrail
    // is only real if both configurations run and report independently, because
    // a suite that is skipped when its sibling fails cannot fail loudly.
    const { scripts } = readPackageJson();
    const justfile = readFileSync(resolve(__dirname, "../Justfile"), "utf8");
    const workflow = readFileSync(
      resolve(__dirname, "../.github/workflows/tests.yml"),
      "utf8",
    );

    expect(scripts["test:rust:server"]).toBe(
      "cargo test --no-fail-fast --manifest-path src-tauri/Cargo.toml --no-default-features --features server",
    );

    // The local gate names each suite so every one runs and reports, as
    // `npm test` does, and adds the server suite.
    const testRecipe = justfile.slice(justfile.indexOf("test: _deps-check"));
    expect(testRecipe).toContain("status=0");
    for (const suite of [
      "test:web",
      "test:rust",
      "test:mock-provider",
      "test:review-eval",
      "test:rust:server",
    ]) {
      expect(testRecipe).toContain(`npm run ${suite} || status=1`);
    }

    // CI reports each configuration as its own leg, and runs the one check that
    // follows a provider answer through a real write into the run ledger.
    expect(workflow).toContain("fail-fast: false");
    expect(workflow).toContain("args: --no-default-features --features server");
    expect(workflow).toContain("server::tests::background_smoke");
    expect(workflow).toContain("--ignored --nocapture");
    // Synthetic-media controls need both an encoder and an independent decoder.
    const workflowJobs: ReleaseWorkflow = parse(workflow);
    for (const job of ["unit", "rust-tests"]) {
      const dependencies = namedStep(workflowJobs, job, "Install Linux dependencies");
      expect(dependencies.run, `${job} media encoder`).toMatch(/\bffmpeg\b/);
      expect(dependencies.run, `${job} independent FLAC decoder`).toMatch(/\bflac\b/);
    }
    // `npm test` in the unit job runs the desktop Rust suite too, so it needs
    // the Rust job's runner and tools: 22.04's flac 1.3 passes a FLAC with
    // trailing junk that the staging checks must reject, and the
    // version-competition test needs fpcalc. Kept by hand, the two drifted.
    expect(workflowJobs.jobs.unit["runs-on"], "unit runner").toBe(
      workflowJobs.jobs["rust-tests"]["runs-on"],
    );
    expect(namedStep(workflowJobs, "unit", "Install Linux dependencies").run).toBe(
      namedStep(workflowJobs, "rust-tests", "Install Linux dependencies").run,
    );
  });

  it("lints the server feature on Linux and its macOS-only code on macOS", () => {
    // Clippy sees only what the feature and the platform compile. The desktop
    // lint covers neither the server runtime nor its macOS-only supervisor.
    const workflow = readTestsWorkflow();
    const serverLint =
      "cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --no-default-features --features server -- -D warnings";

    expect(namedStep(workflow, "lint", "Run Rust linter").run).toBe(
      "cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings",
    );
    expect(namedStep(workflow, "lint", "Run Rust linter (server)").run).toBe(serverLint);
    const macLint = namedStep(workflow, "desktop", "Run Rust linter (server, macOS)");
    expect(macLint.run).toContain(serverLint);
    // Only the ARM leg: the Intel leg already decides how long the run takes.
    expect(macLint.if).toContain("matrix.os == 'macos-latest'");
  });

  it("runs each CI check even when an earlier one failed", () => {
    // A step without a condition is skipped after a failure. Each check waits
    // only for the step that installs what it needs.
    const workflow = readTestsWorkflow();
    const checks: Array<[job: string, after: string, steps: string[]]> = [
      ["unit", "install", ["Run unit tests", "Run type tests", "Build renderer"]],
      ["lint", "install", ["Run Rust linter", "Run Rust linter (server)", "Run TypeScript checks"]],
      ["rust-tests", "tests", ["Run the offline background-tagging smoke"]],
      ["desktop", "install", ["Run Rust linter (server, macOS)"]],
    ];
    for (const [job, after, names] of checks) {
      const { steps } = workflow.jobs[job];
      const ready = steps.findIndex((step) => step.id === after);
      expect(ready, `${job} step with id ${after}`).toBeGreaterThanOrEqual(0);
      for (const name of names) {
        const check = namedStep(workflow, job, name);
        expect(steps.indexOf(check), name).toBeGreaterThan(ready);
        expect(check.if, `${job}: ${name}`).toContain("!cancelled()");
        expect(check.if, `${job}: ${name}`).toContain(`steps.${after}.outcome`);
      }
    }
    expect(namedStep(workflow, "rust-tests", "Run Rust tests").run).toContain("--no-fail-fast");
  });

  it("tells a job that never got a runner from a failed one, and fails for both", () => {
    const workflow = readTestsWorkflow();
    expect(workflow.jobs.required.permissions).toEqual({ actions: "read" });
    const script = namedStep(workflow, "required", "Confirm all tests passed").run!;
    const passed = {
      UNIT_RESULT: "success",
      DESKTOP_RESULT: "success",
      LINT_RESULT: "success",
      RUST_TESTS_RESULT: "success",
    };
    const jobs = (...entries: object[]) => ({
      gh: `cat <<'JSON'\n${JSON.stringify({ jobs: entries })}\nJSON`,
    });
    const lint = { name: "Lint", conclusion: "success", runner_id: 7, steps: [] };
    // As GitHub reported it for run 51237804513.
    const unstarted = { name: "Desktop (macOS ARM)", conclusion: "cancelled", runner_id: 0, steps: [] };
    const interrupted = { ...unstarted, name: "Desktop (Linux)", runner_id: 8 };
    const broken = {
      name: "Desktop (Windows)",
      conclusion: "failure",
      runner_id: 9,
      steps: [
        { name: "Install app dependencies", conclusion: "success" },
        { name: "Run desktop tests", conclusion: "failure" },
      ],
    };
    const itself = { name: "Required tests", conclusion: null, runner_id: 10, steps: [] };

    expect(runShell(script, jobs(lint, itself), passed).status).toBe(0);
    for (const name of Object.keys(passed)) {
      for (const result of ["failure", "cancelled", "skipped"]) {
        const { status } = runShell(script, jobs(lint, itself), { ...passed, [name]: result });
        expect(status, `${name}=${result}`).not.toBe(0);
      }
    }

    const mixed = runShell(script, jobs(lint, unstarted, interrupted, broken, itself), {
      ...passed,
      DESKTOP_RESULT: "failure",
    });
    expect(mixed.status).not.toBe(0);
    expect(mixed.output).toContain("Lint: success");
    expect(mixed.output).toMatch(/Desktop \(macOS ARM\): never started.*no runner/);
    expect(mixed.output).toMatch(/Desktop \(Linux\): cancelled$/m);
    expect(mixed.output).toMatch(/Desktop \(Windows\): failure in "Run desktop tests"/);
    expect(mixed.output).not.toContain("Required tests:");

    // The list only explains the verdict: losing it must not change the verdict.
    const unlisted = { gh: "echo unavailable >&2; exit 1" };
    expect(runShell(script, unlisted, passed).status).toBe(0);
    const blind = runShell(script, unlisted, { ...passed, DESKTOP_RESULT: "cancelled" });
    expect(blind.status).not.toBe(0);
    expect(blind.output).toContain("Could not list the jobs");
    expect(blind.output).toContain("desktop: cancelled");
  });

  it("loads the local dotenv file for the credentialed OpenRouter release gate", () => {
    const justfile = readFileSync(resolve(__dirname, "../Justfile"), "utf8");

    expect(justfile).toContain('set dotenv-path := ".env.local"');
    for (const recipe of ["install", "dev", "build", "test", "typecheck", "check", "dist"]) {
      expect(justfile).toMatch(new RegExp(`^${recipe}(?: [^:]*)?:`, "m"));
      expect(justfile).toContain(`DEPRECATED: use 'just ${recipe}'`);
    }
    expect(justfile).toContain("smoke-openrouter:");
    expect(justfile).toMatch(/^web-local library_root: _deps-check$/m);
    expect(justfile).toContain("SOUNDROBE_LIBRARY_ROOT_DIR=\"$library_root\"");
    expect(justfile).toMatch(/^web-library library: _deps-check$/m);
    expect(justfile).toContain('SOUNDROBE_LIBRARY_DIR="$(cd "$library" && pwd)"');
    expect(justfile).toContain('data_dir="${SOUNDROBE_DATA_DIR:-$HOME/.soundrobe}"');
    expect(justfile).toContain(
      'SOUNDROBE_ADDITIONAL_ORIGINS="${SOUNDROBE_ADDITIONAL_ORIGINS:-http://localhost:8080}"',
    );
    expect(justfile).toContain("--features server --bin soundrobe-server");
    expect(justfile).toContain("fe-smoke-openrouter:");
    expect(justfile).toContain("live_openrouter_returns_schema_constrained_json");
    expect(justfile).toContain("fe-smoke-assistant:");
    expect(justfile).toContain("live-openrouter.spec.ts");
    expect(justfile).toContain("fe-smoke-cover-picker:");
    expect(justfile).toContain("live-cover-picker.spec.ts");
  });

  // Intent: development runs exercise AcoustID recognition by default, while
  // the shipped config default stays off and .env.local can still opt out.
  it("enables AcoustID by default for local dev runs without forcing it", () => {
    const justfile = readFileSync(resolve(__dirname, "../Justfile"), "utf8");
    for (const header of [
      /^dev: _deps-check$/m,
      /^web-local library_root: _deps-check$/m,
      /^web-library library: _deps-check$/m,
    ]) {
      const start = justfile.search(header);
      expect(start, String(header)).toBeGreaterThanOrEqual(0);
      const recipe = justfile.slice(start, justfile.indexOf("\n\n", start));
      expect(recipe, String(header)).toContain(
        'AUTO_TAG_ACOUSTID_ENABLED="${AUTO_TAG_ACOUSTID_ENABLED:-true}"',
      );
    }

    // A template that copies into .env.local must not silently disable it.
    const envExample = readFileSync(resolve(__dirname, "../.env.example"), "utf8");
    expect(envExample).not.toMatch(/^AUTO_TAG_ACOUSTID_ENABLED=false$/m);
  });

  it("declares every required unsigned Tauri bundle target", () => {
    const { scripts } = readPackageJson();
    const justfile = readFileSync(resolve(__dirname, "../Justfile"), "utf8");
    const tauriConfig = JSON.parse(
      readFileSync(resolve(__dirname, "../src-tauri/tauri.conf.json"), "utf8"),
    ) as { bundle: { category: string } };

    expect(scripts["dist:mac"]).toBe("tauri build --bundles app,dmg");
    expect(scripts["dist:win"]).toBe("tauri build --bundles nsis");
    expect(scripts["dist:linux"]).toBe("tauri build --bundles appimage,deb");
    expect(justfile).toContain("fe-dist-mac-intel:");
    expect(justfile).toContain("--target x86_64-apple-darwin");
    expect(tauriConfig.bundle.category).toBe("Music");
  });

  it("keeps updater signing release-only and renderer access behind app commands", () => {
    const tauriConfig = JSON.parse(
      readFileSync(resolve(__dirname, "../src-tauri/tauri.conf.json"), "utf8"),
    ) as {
      bundle: { createUpdaterArtifacts?: boolean };
      plugins: { updater: { endpoints: string[]; pubkey: string } };
    };
    const releaseConfig = JSON.parse(
      readFileSync(
        resolve(__dirname, "../src-tauri/tauri.updater.conf.json"),
        "utf8",
      ),
    ) as { bundle: { createUpdaterArtifacts: boolean } };
    const capability = readFileSync(
      resolve(__dirname, "../src-tauri/capabilities/default.json"),
      "utf8",
    );
    const cargoToml = readFileSync(
      resolve(__dirname, "../src-tauri/Cargo.toml"),
      "utf8",
    );

    expect(tauriConfig.bundle.createUpdaterArtifacts).toBeUndefined();
    expect(releaseConfig.bundle.createUpdaterArtifacts).toBe(true);
    expect(tauriConfig.plugins.updater.endpoints).toEqual([
      "https://github.com/ydeng11/Soundrobe/releases/latest/download/latest.json",
    ]);
    const temporaryKeyMarker = ["__SOUNDROBE", "UPDATER_PUBLIC_KEY__"].join("_");
    expect(tauriConfig.plugins.updater.pubkey).not.toContain(temporaryKeyMarker);
    expect(tauriConfig.plugins.updater.pubkey.length).toBeGreaterThan(80);
    expect(cargoToml).toMatch(
      /^tauri-plugin-updater = \{ version = "2\.10\.1", optional = true \}$/m,
    );
    expect(capability).not.toContain("updater:");
  });

  it("keeps pull request status checks limited to tests", () => {
    const workflow = readFileSync(
      resolve(__dirname, "../.github/workflows/tests.yml"),
      "utf8",
    );

    expect(workflow).toMatch(/^name: Tests$/m);
    expect(workflow).toContain("macOS ARM");
    expect(workflow).toContain("macos-latest");
    expect(workflow).toContain("windows-latest");
    expect(workflow).toContain("ubuntu-22.04");
    expect(workflow).toContain("run: npm test\n");
    expect(workflow).toContain("run: npm run typecheck\n");
    expect(workflow).toContain("npm run test:e2e");
    expect(workflow).toContain("name: Required tests");
    expect(workflow).not.toContain("npm run dist:");
    expect(workflow).not.toContain("createCommitStatus");
  });

  // The web service and the desktop app are versioned apart. Before, a nightly
  // run published desktop bundles whenever the version on main was new, and a
  // `v*` tag published both, so releasing the service shipped the desktop app.
  it("releases each product from its own tag, and the desktop app never on a schedule", () => {
    const read = (name: string): ReleaseWorkflow =>
      parse(readFileSync(resolve(__dirname, "../.github/workflows", name), "utf8"));
    const service = read("web-service.yml");
    const desktop = read("desktop-release.yml");

    expect(service.on.push?.tags).toEqual(["v*.*.*"]);
    expect(desktop.on.push?.tags).toEqual(["desktop-v*.*.*"]);
    expect(Object.keys(desktop.on).sort()).toEqual(["push", "workflow_dispatch"]);
    expect(existsSync(resolve(__dirname, "../.github/workflows/release.yml"))).toBe(false);

    // Installed apps read releases/latest/download/latest.json, so the desktop
    // release has to be the latest one, and the service must not publish one.
    const publish = namedStep(desktop, "publish", "Create GitHub release and upload installers");
    expect(publish.with?.make_latest).toBe(true);
    expect(JSON.stringify(service)).not.toContain("action-gh-release");
  });

  it("refuses a service tag that does not match the service version", () => {
    const service: ReleaseWorkflow = parse(
      readFileSync(resolve(__dirname, "../.github/workflows/web-service.yml"), "utf8"),
    );
    const check = namedStep(service, "publish", "Check that the tag matches the service version");
    const { version } = readPackageJson() as unknown as { version: string };
    const run = (tag: string) =>
      runShell(`cd ${JSON.stringify(resolve(__dirname, ".."))}\n${check.run}`, {}, { PUSHED_TAG: tag });

    expect(check.if).toBe("startsWith(github.ref, 'refs/tags/v')");
    expect(run(`v${version}`).status).toBe(0);
    const wrong = run("v999.0.0");
    expect(wrong.status).not.toBe(0);
    expect(wrong.output).toContain("v999.0.0");
  });

  it("publishes a desktop release only for a version that has none", () => {
    const releaseWorkflow = readFileSync(
      resolve(__dirname, "../.github/workflows/desktop-release.yml"),
      "utf8",
    );
    const parsedWorkflow = parse(releaseWorkflow) as ReleaseWorkflow;
    const macBuild = namedStep(
      parsedWorkflow,
      "bundle",
      "Build signed macOS updater release bundles",
    );
    const otherBuild = namedStep(
      parsedWorkflow,
      "bundle",
      "Build signed updater release bundles",
    );
    const manifest = namedStep(
      parsedWorkflow,
      "publish",
      "Generate and verify updater manifest",
    );
    const publish = namedStep(
      parsedWorkflow,
      "publish",
      "Create GitHub release and upload installers",
    );

    expect(releaseWorkflow).toMatch(/^name: Desktop release$/m);
    expect(releaseWorkflow).toContain("contents: write");
    expect(releaseWorkflow).toContain("PUSHED_TAG");
    expect(releaseWorkflow).toContain("package_version");
    expect(releaseWorkflow).toContain("gh release view");
    expect(releaseWorkflow).toContain("release_needed=true");
    expect(releaseWorkflow).toContain("needs.version.outputs.release_needed == 'true'");
    expect(parsedWorkflow.jobs.bundle?.if).toBe(
      "needs.version.outputs.release_needed == 'true'",
    );
    expect(releaseWorkflow).toContain("macos-arm64");
    expect(releaseWorkflow).toContain("macos-intel");
    expect(releaseWorkflow).toContain("windows-x64");
    expect(releaseWorkflow).toContain("linux-x64");
    expect(releaseWorkflow).toContain("linux-arm64");
    expect(releaseWorkflow).toContain("release_os: macos");
    expect(releaseWorkflow).toContain("release_os: linux");
    expect(releaseWorkflow).toContain("release_arch: arm64");
    expect(releaseWorkflow).toContain("release_arch: intel");
    expect(releaseWorkflow).toContain("release_arch: x64");
    expect(releaseWorkflow).toContain("ubuntu-24.04-arm");
    expect(releaseWorkflow).toContain("Rename macOS release bundles");
    expect(releaseWorkflow).toContain("Rename Windows release bundles");
    expect(releaseWorkflow).toContain("Rename Linux release bundles");
    expect(releaseWorkflow).toContain(
      "soundrobe-${version}-${{ matrix.release_os }}-${{ matrix.release_arch }}.dmg",
    );
    expect(releaseWorkflow).toContain(
      "soundrobe-${version}-${{ matrix.release_os }}-${{ matrix.release_arch }}.AppImage",
    );
    expect(releaseWorkflow).toContain(
      "soundrobe-${version}-${{ matrix.release_os }}-${{ matrix.release_arch }}.deb",
    );
    expect(releaseWorkflow).toContain("release-${{ matrix.artifact }}");
    for (const build of [macBuild, otherBuild]) {
      expect(build.env?.TAURI_SIGNING_PRIVATE_KEY).toBe(
        "${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}",
      );
      expect(build.env?.TAURI_SIGNING_PRIVATE_KEY_PASSWORD).toBe("");
      expect(build.run).toContain("--config src-tauri/tauri.updater.conf.json");
    }
    expect(macBuild.env?.APPLE_SIGNING_IDENTITY).toBe("-");
    expect(macBuild.if).toBe("runner.os == 'macOS'");
    expect(otherBuild.if).toBe("runner.os != 'macOS'");
    expect(releaseWorkflow).toContain("codesign --verify --deep --strict");
    expect(releaseWorkflow).toContain("actions/download-artifact@v4");
    expect(manifest.run).toContain("generate-updater-manifest.mjs");
    expect(manifest.run).toContain("date -u +%Y-%m-%dT%H:%M:%SZ");
    expect(manifest.run).toContain("--changelog docs/CHANGELOG.md");
    expect(manifest.run).not.toContain("--notes \"");
    expect(manifest.run).toContain("--output release-assets/latest.json");
    expect(publish.uses).toBe("softprops/action-gh-release@v2");
    expect(publish.with?.files).toContain("release-assets/**/*.dmg");
    expect(publish.with?.files).toContain("release-assets/**/*-setup.exe");
    expect(publish.with?.files).toContain("release-assets/**/*.AppImage");
    expect(publish.with?.files).toContain("release-assets/**/*.deb");
    expect(publish.with?.files).toContain("release-assets/**/*.sig");
    expect(publish.with?.files).toContain("release-assets/**/*.app.tar.gz");
    expect(publish.with?.files).toContain("release-assets/latest.json");
    expect(publish.with?.fail_on_unmatched_files).toBe(true);
  });

  it("runs test-only embedded WebdriverIO coverage on every desktop platform", () => {
    const { scripts } = readPackageJson();
    const workflow = readFileSync(
      resolve(__dirname, "../.github/workflows/tests.yml"),
      "utf8",
    );
    const wdioConfig = readFileSync(resolve(__dirname, "../wdio.conf.ts"), "utf8");
    const workflowSpec = readFileSync(
      resolve(__dirname, "../e2e-tauri/workflows.spec.ts"),
      "utf8",
    );

    expect(scripts["build:e2e"]).toContain("--features wdio");
    expect(scripts["test:e2e:authority"]).toContain("e2e-tauri/library-authority.mts");
    expect(wdioConfig).toContain("driverProvider: \"embedded\"");
    expect(wdioConfig).toContain("./e2e-tauri/workflows.spec.ts");
    expect(wdioConfig).toContain("./e2e-tauri/library-authority.spec.ts");
    expect(wdioConfig).toContain("prepareE2eWorkspace");
    expect(workflowSpec).toContain("reveals the native main window after renderer boot");
    expect(workflowSpec).toContain("preserves absolute paths through the native library pipeline");
    expect(workflowSpec).toContain("previews and applies deterministic assistant organization");
    expect(workflowSpec).toContain("audits and applies deterministic metadata fixes");
    expect(workflowSpec).toContain(
      "leaves an offline album unchanged when no authority is available",
    );
    // Windows CI can take longer than five seconds to finish the native task;
    // keep the terminal-state wait bounded without making it an unbounded hang.
    expect(workflowSpec).toContain("timeout: 30_000");
    expect(workflowSpec).toContain("converts a title into artist and title tags through the renderer");
    expect(workflowSpec).toContain("numbers tracks through the renderer and native batch writer");
    expect(workflow).toContain("npm run test:e2e");
    expect(workflow).toContain("Desktop (${{ matrix.platform }})");
    expect(workflow).toContain("macOS ARM");
    expect(workflow).toContain("macOS Intel");
    expect(workflow).toContain("Windows");
    expect(workflow).toContain("Linux");
    expect(workflow).not.toContain("Smoke macOS app bundle and DMG");
    expect(workflow).not.toContain("Smoke Windows NSIS installer");
    expect(workflow).not.toContain("Smoke Linux AppImage bundle");
    expect(workflow).not.toContain("Smoke Linux deb installer");
  });
});
