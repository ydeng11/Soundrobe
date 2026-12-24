// @vitest-environment node
import { describe, expect, it } from "vitest";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parse } from "yaml";
import { namedStep, runShell, type ReleaseWorkflow } from "./helpers/workflow";

const __dirname = dirname(fileURLToPath(import.meta.url));

interface PackageJson {
  name: string;
  author: string;
  homepage: string;
  scripts: Record<string, string>;
}

/** A recipe of the Justfile: its header line and the indented lines under it. */
function readRecipe(name: string): string {
  const justfile = readFileSync(resolve(__dirname, "../Justfile"), "utf8");
  const recipe = justfile.match(new RegExp(`^${name}(?: [^:\\n]*)?:.*\\n(?:(?:[ \\t].*)?\\n)*`, "m"));
  expect(recipe, `recipe ${name}`).not.toBeNull();
  return recipe![0];
}

function readTestsWorkflow(): ReleaseWorkflow {
  return parse(readFileSync(resolve(__dirname, "../.github/workflows/tests.yml"), "utf8"));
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

  it("keeps the Soundrobe identity synchronized across the service's manifests", () => {
    const packageJson = readPackageJson();
    const cargoToml = readFileSync(
      resolve(__dirname, "../src-tauri/Cargo.toml"),
      "utf8",
    );

    expect(packageJson.name).toBe("soundrobe");
    expect(packageJson.author).toBe("Soundrobe Contributors");
    expect(packageJson.homepage).toBe("https://github.com/ydeng11/Soundrobe");
    expect(cargoToml).toMatch(/^name = "soundrobe"$/m);
    expect(cargoToml).toMatch(/^name = "soundrobe_lib"$/m);
    expect(cargoToml).toMatch(/^authors = \["Soundrobe Contributors"\]$/m);
    expect(cargoToml).toMatch(/^homepage = "https:\/\/github\.com\/ydeng11\/Soundrobe"$/m);
  });

  it("does not bring back the Python or Electron application", () => {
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

  it("keeps the service version synchronized between Rust and npm", () => {
    const packageJson = readFileSync(resolve(__dirname, "../package.json"), "utf8");
    const { version } = JSON.parse(packageJson) as { version: string };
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
    expect(cargoToml).toMatch(
      new RegExp(`^version = "${version.replaceAll(".", "\\.")}"$`, "m"),
    );
    expect(providers).toContain('env!("CARGO_PKG_VERSION")');
    expect(lyrics).toContain('env!("CARGO_PKG_VERSION")');
  });

  it("builds the service by default and lets the desktop app leave it out", () => {
    const cargoToml = readFileSync(
      resolve(__dirname, "../src-tauri/Cargo.toml"),
      "utf8",
    );

    expect(cargoToml).toMatch(/^default = \["server"\]$/m);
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

  it("builds the browser workspace without a native Node step", () => {
    const { scripts } = readPackageJson();

    expect(scripts.dev).toBe("vite");
    expect(scripts.build).toBe("tsc && vite build");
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

  it("checks out the history that the evaluation tests read", () => {
    // test_paired_cli.cjs compares provider sources at two pinned commits, which
    // a depth-1 checkout does not contain.
    const workflow = readTestsWorkflow();
    const checkout = workflow.jobs.unit.steps.find((step) =>
      step.uses?.startsWith("actions/checkout@"),
    );
    expect(checkout?.with?.["fetch-depth"], "unit checkout depth").toBe(0);
  });

  // Someone who works on the service should need neither Tauri nor WebdriverIO,
  // and a failure in the paused desktop app should not stop them.
  it("runs the service by default, and the desktop app only by name", () => {
    const everyday = ["_deps-check", "install", "dev", "build", "test", "typecheck", "check"];
    for (const name of everyday) expect(readRecipe(name), name).not.toMatch(/desktop/);
    for (const name of ["dev", "build", "test", "typecheck", "check", "dist"]) {
      expect(readRecipe(`desktop-${name}`), name).toMatch(/desktop/);
    }
    expect(readRecipe("check")).toMatch(/^check: typecheck test$/m);
    expect(readRecipe("desktop-check")).toMatch(/^desktop-check: desktop-typecheck desktop-test$/m);
  });

  it("gates the service and the desktop crate, each on its own", () => {
    // Testing one crate runs none of the other's tests: when the service was
    // built only on request, 466 of its tests lived outside every check. A
    // guardrail is only real if both run and report independently, because a
    // suite that is skipped when its sibling fails cannot fail loudly.
    const { scripts } = readPackageJson();
    const workflow = readFileSync(
      resolve(__dirname, "../.github/workflows/tests.yml"),
      "utf8",
    );

    expect(scripts["test:rust"]).toBe(
      "cargo test --no-fail-fast --manifest-path src-tauri/Cargo.toml",
    );

    // `npm test` runs every suite and reports each; see the test above it.
    expect(readRecipe("test")).toContain("npm test");
    const desktopTests = readRecipe("desktop-test");
    expect(desktopTests).toContain("status=0");
    for (const suite of ["npm test", "npm run test:rust"]) {
      expect(desktopTests).toContain(`${suite} || status=1`);
    }

    // CI reports each crate as its own leg, and runs the one check that
    // follows a provider answer through a real write into the run ledger.
    expect(workflow).toContain("fail-fast: false");
    expect(workflow).toContain("manifest: src-tauri/Cargo.toml");
    expect(workflow).toContain("manifest: desktop/src-tauri/Cargo.toml");
    expect(workflow).toContain("server::tests::background_smoke");
    expect(workflow).toContain("--ignored --nocapture");
    // Synthetic-media controls need both an encoder and an independent decoder.
    const workflowJobs: ReleaseWorkflow = parse(workflow);
    for (const job of ["unit", "rust-tests"]) {
      const dependencies = namedStep(workflowJobs, job, "Install Linux dependencies");
      expect(dependencies.run, `${job} media encoder`).toMatch(/\bffmpeg\b/);
      expect(dependencies.run, `${job} independent FLAC decoder`).toMatch(/\bflac\b/);
    }
    // `npm test` in the unit job runs the service's Rust suite too, so it needs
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

  it("lints both crates on Linux and the service's macOS-only code on macOS", () => {
    // Clippy sees only what the crate and the platform compile. The desktop
    // lint covers neither the server runtime nor its macOS-only supervisor.
    const workflow = readTestsWorkflow();
    const serverLint =
      "cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings";

    expect(namedStep(workflow, "lint", "Run Rust linter").run).toBe(serverLint);
    expect(namedStep(workflow, "lint", "Run Rust linter (desktop)").run).toBe(
      "cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings",
    );
    const macLint = namedStep(workflow, "desktop", "Run Rust linter (service, macOS)");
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
      ["unit", "install-desktop", ["Run desktop renderer tests", "Run desktop type tests"]],
      ["lint", "install", ["Run Rust linter", "Run Rust linter (desktop)", "Run TypeScript checks"]],
      ["rust-tests", "tests", ["Run the offline background-tagging smoke"]],
      ["desktop", "install", ["Run Rust linter (service, macOS)"]],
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
    // The old aliases date from when the desktop app was the only product.
    for (const recipe of ["install", "dev", "build", "test", "typecheck", "check", "dist"]) {
      expect(readRecipe(`fe-${recipe}`)).toContain(`DEPRECATED: use 'just desktop-${recipe}'`);
      expect(readRecipe(`fe-${recipe}`)).toMatch(new RegExp(`^ +just desktop-${recipe}\\b`, "m"));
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
    expect(justfile).toContain("--manifest-path src-tauri/Cargo.toml --bin soundrobe-server");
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
    for (const name of ["desktop-dev", "web-local", "web-library"]) {
      expect(readRecipe(name), name).toContain(
        'AUTO_TAG_ACOUSTID_ENABLED="${AUTO_TAG_ACOUSTID_ENABLED:-true}"',
      );
    }
    expect(readRecipe("dev")).toMatch(/\bjust web-library\b/);

    // A template that copies into .env.local must not silently disable it.
    const envExample = readFileSync(resolve(__dirname, "../.env.example"), "utf8");
    expect(envExample).not.toMatch(/^AUTO_TAG_ACOUSTID_ENABLED=false$/m);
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

});
