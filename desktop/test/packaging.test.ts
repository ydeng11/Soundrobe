// @vitest-environment node
import { describe, expect, it } from "vitest";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { parse } from "yaml";
import { namedStep, runShell, type ReleaseWorkflow } from "../../test/helpers/workflow";

function readPackageJson() {
  return JSON.parse(readFileSync(resolve(__dirname, "../package.json"), "utf8")) as {
    version: string;
    scripts: Record<string, string>;
  };
}

const readTauriConfig = (file = "tauri.conf.json") =>
  JSON.parse(readFileSync(resolve(__dirname, "../src-tauri", file), "utf8"));

describe("desktop app packaging", () => {
  it("keeps the identity that installed apps update by", () => {
    const { productName, identifier, app, bundle } = readTauriConfig();

    expect(productName).toBe("Soundrobe");
    expect(identifier).toBe("com.ihelio.soundrobe");
    expect(app.windows[0]?.title).toBe("Soundrobe");
    expect(bundle.publisher).toBe("Soundrobe Contributors");
    expect(bundle.longDescription).toMatch(/^Soundrobe is /);
  });

  // The app draws with the web view of the installed macOS. Tailwind 4 needs
  // Safari 16.4, which came with 13.3: on older systems parts would go missing.
  it("refuses to open on a macOS whose web view is too old for its styles", () => {
    const plist = readFileSync(resolve(__dirname, "../src-tauri/Info.plist"), "utf8");
    expect(plist).toMatch(/<key>LSMinimumSystemVersion<\/key>\s*<string>13\.3<\/string>/);
  });

  // The app has its own version: the service can move on without it.
  it("keeps the desktop version synchronized across Tauri, Rust, and npm", () => {
    const { version } = readPackageJson();
    const cargoToml = readFileSync(resolve(__dirname, "../src-tauri/Cargo.toml"), "utf8");

    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
    expect(readTauriConfig().version).toBe(version);
    expect(cargoToml).toMatch(new RegExp(`^version = "${version.replaceAll(".", "\\.")}"$`, "m"));
  });

  // The root's build makes the browser workspace, so a hook that ran there
  // would package the web service's pages into the app.
  it("packages the desktop renderer, built by its own commands", () => {
    const { scripts } = readPackageJson();
    const { build } = readTauriConfig();
    const viteConfig = readFileSync(resolve(__dirname, "../vite.config.ts"), "utf8");

    expect(scripts["dev:web"]).toBe("vite");
    expect(scripts["build:web"]).toBe("tsc && vite build");
    expect(build.beforeDevCommand).toBe("npm run dev:web");
    expect(build.beforeBuildCommand).toBe("npm run build:web");
    expect(build.frontendDist).toBe("../dist");
    expect(readTauriConfig("tauri.wdio.conf.json").build.beforeBuildCommand).toBe(
      "npm run build:web -- --mode wdio",
    );
    expect(viteConfig).toContain('ignored: ["**/src-tauri/**"]');
  });

  it("uses Tauri as the desktop development and distribution runtime", () => {
    const { scripts } = readPackageJson();

    expect(scripts.dev).toBe("tauri dev");
    expect(scripts.build).toBe("tauri build");
    expect(scripts.dist).toBe("tauri build");
    expect(scripts["test:rust"]).toBe("cargo test --no-fail-fast --manifest-path src-tauri/Cargo.toml");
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

  it("declares every required unsigned Tauri bundle target", () => {
    const { scripts } = readPackageJson();
    const justfile = readFileSync(resolve(__dirname, "../../Justfile"), "utf8");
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
      /^tauri-plugin-updater = "2\.10\.1"$/m,
    );
    expect(capability).not.toContain("updater:");
  });

  it("publishes a desktop release only for a version that has none", () => {
    const releaseWorkflow = readFileSync(
      resolve(__dirname, "../../.github/workflows/desktop-release.yml"),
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
    // Tauri leaves its own packaging tools, also AppImages, beside the app's.
    expect(publish.with?.files).toContain("release-assets/**/soundrobe-*.AppImage");
    expect(publish.with?.files).not.toContain("release-assets/**/*.AppImage");
    expect(publish.with?.files).toContain("release-assets/**/*.deb");
    expect(publish.with?.files).toContain("release-assets/**/*.sig");
    expect(publish.with?.files).toContain("release-assets/**/*.app.tar.gz");
    expect(publish.with?.files).toContain("release-assets/latest.json");
    expect(publish.with?.fail_on_unmatched_files).toBe(true);
  });

  it("starts Soundrobe in the AppImage check, not one of Tauri's packaging tools", () => {
    const workflow = parse(
      readFileSync(resolve(__dirname, "../../.github/workflows/desktop-release.yml"), "utf8"),
    ) as ReleaseWorkflow;
    const smoke = namedStep(workflow, "bundle", "Smoke Linux AppImage bundle");
    const search = smoke.run?.split("\n").find((line) => line.startsWith("appimage="));
    const root = mkdtempSync(join(tmpdir(), "soundrobe-appimage-"));
    const folder = join(root, "desktop/src-tauri/target/release/bundle/appimage");

    try {
      mkdirSync(join(folder, "tools"), { recursive: true });
      writeFileSync(join(folder, "tools/linuxdeploy-x86_64.AppImage"), "");
      const found = () =>
        execFileSync("bash", ["-c", `${search}\necho "$appimage"`], { cwd: root, encoding: "utf8" }).trim();

      expect(found()).toBe("");
      writeFileSync(join(folder, "soundrobe-1.2.3-linux-x64.AppImage"), "");
      expect(found()).toMatch(/\/appimage\/soundrobe-1\.2\.3-linux-x64\.AppImage$/);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it("runs test-only embedded WebdriverIO coverage on every desktop platform", () => {
    const { scripts } = readPackageJson();
    const workflow = readFileSync(
      resolve(__dirname, "../../.github/workflows/desktop.yml"),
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
  it("is checked whenever the code it takes from the service changes", () => {
    // Nobody working on the service builds the desktop app, so this run is what
    // tells them that they broke it.
    const workflow: ReleaseWorkflow = parse(
      readFileSync(resolve(__dirname, "../../.github/workflows/desktop.yml"), "utf8"),
    );
    const paths = workflow.on.pull_request?.paths;

    expect(workflow.on.push?.paths).toEqual(paths);
    expect(paths).toEqual(
      expect.arrayContaining(["desktop/**", "src-tauri/**", "src/shared/**", "src/state/**"]),
    );
    const { steps } = workflow.jobs.checks;
    const ready = steps.findIndex((step) => step.id === "install");
    for (const [name, command] of [
      ["Run renderer tests", "npm test"],
      ["Run type tests", "npm run typecheck"],
      ["Run Rust tests", "npm run test:rust"],
      [
        "Run Rust linter",
        "cargo clippy --manifest-path desktop/src-tauri/Cargo.toml --all-targets -- -D warnings",
      ],
    ]) {
      const check = namedStep(workflow, "checks", name);
      expect(check.run).toBe(command);
      // One run must show every failure, so no check waits for an earlier one.
      expect(steps.indexOf(check), name).toBeGreaterThan(ready);
      expect(check.if, name).toContain("!cancelled()");
      expect(check.if, name).toContain("steps.install.outcome");
    }
  });


  it("wires auto-tag review state and commands into the desktop runtime", () => {
    const desktop = readFileSync(
      resolve(__dirname, "../src-tauri/src/lib.rs"),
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
