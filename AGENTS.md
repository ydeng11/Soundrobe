# Soundrobe — Agent Guide

## Project overview

Soundrobe is a self-hosted web service for editing and enriching audio metadata: a Rust server and a React workspace, shipped as a container image. It lives at the repository root. `package.json`, `Justfile`, `vite.config.ts`, `src-tauri/Cargo.toml`, and `Dockerfile` define the JavaScript, task-runner, workspace-build, server-build, and image entry points.

The Tauri desktop app it grew out of lives in `desktop/`. Its releases are paused, but it still builds and is tested, and it uses the service's crate and shared TypeScript. The dependency runs one way: nothing at the root may import from `desktop/` or depend on Tauri. `test/repository-layout.test.ts` and `test/web/bundle.test.ts` enforce this.

The web service:

- `src/web/` — the browser workspace.
- `src/shared/` — the renderer-neutral `DesktopAPI` contract, the workspace's bridge to the server (`web-adapter.ts`), and helpers. Both products load the contract, so keep its name and shape stable.
- `src-tauri/` — the service's Rust crate. It contains no Tauri; the folder kept its name when the desktop app moved out.
- `src-tauri/src/server.rs` — the HTTP API and its command routing.
- `src-tauri/src/commands/` — what a renderer can ask for, and the orchestration behind it.
- `src-tauri/src/state/` — configuration, tasks, caches, providers, and write queue.
- `src-tauri/src/infra/` — tag I/O, HTTP, SQLite, artwork, logging, encoding, and OpenRouter.
- `src-tauri/src/staging/` — unpacking, checking, and importing new downloads.
- `test/` — workspace component and adapter tests, repository/package-script contracts, script tests, and shared media fixtures.
- `src-tauri` inline `#[cfg(test)]` modules and `src-tauri/tests/` — Rust unit and integration contracts.
- `scripts/` — standalone media/library utilities dispatched through `scripts/toolbox.sh`; its CommonJS runtime is separate from the ESM application.
- `docs/` — operator documentation, release procedures, matching notes, and product assets under `docs/assets/`.
- `.github/workflows/tests.yml` and `.github/workflows/web-service.yml` — required checks and image publishing.

The desktop app:

- `desktop/src/` — its React renderer. `desktop/src/shared/tauri-adapter.ts` and `install-desktop-api.ts` bridge `DesktopAPI` calls and startup subscriptions to Tauri `invoke` and events.
- `desktop/src-tauri/` — the crate `soundrobe-desktop`: window, dialogs, menus, updater, AI assistant, and thin Tauri commands over `soundrobe_lib`.
- `desktop/test/` and `desktop/e2e-tauri/` — renderer tests, and WebdriverIO workflows against the built native app; credentialed and real-display smokes are selected explicitly.
- `desktop/package.json` — only the desktop's own packages. React, Vite, and Vitest come from the root install, because shared code uses React hooks and must meet one copy of React.
- `.github/workflows/desktop.yml` and `.github/workflows/desktop-release.yml` — its non-blocking checks, and releases from `desktop-v*` tags.

## Agent-generated documentation

Keep agent working artifacts in the hidden `.planning/` tree. Use `.planning/` and its existing `phases/`, `quick/`, `research/`, `debug/`, and `milestones/` directories for structured planning; use `.planning/plans/` for standalone plans, `.planning/goals/` for goals and their interview/facts artifacts, and `.planning/handoffs/` for completed or session handoffs. Put design proposals in `.planning/design/`.

Keep durable user- or operator-facing documentation and product design assets in `docs/`. Do not create new root `PLAN.md`, `CONTEXT.md`, `plans/`, `goals/`, `docs/plans/`, or `docs/handoffs/` paths for agent artifacts.

The Rust server is the only backend of the web service, and `soundrobe_lib` holds the only implementation of reading, tagging, and writing music. Do not reintroduce Python application code, Electron, native Node modules, an Electron preload, or a second desktop backend.

## Stack and boundaries

- Service: Rust / Axum, in a Debian container image
- Workspace: React 19 / TypeScript / Vite, with its own stylesheet
- Desktop app: Tauri 2 / React 19 / Tailwind
- Metadata: Lofty plus bounded format-specific Rust readers and writers
- Storage: rusqlite, using existing files in place
- HTTP: reqwest with Rustls
- Bridge: HTTP commands for request/response and server-sent events for pushed progress; Tauri commands and events in the desktop app
- Tests: Cargo test and Vitest; WebdriverIO with the Tauri driver for the desktop app

Renderer code should use the shared `DesktopAPI` contract. Keep transport calls inside the bridge modules: `fetch` and `EventSource` in `src/shared/web-adapter.ts`, and Tauri `invoke` and `listen` under `desktop/src/shared/`. Do not leak transport details into components or state. Commands receive renderer requests and wire services, while filesystem access, HTTP, SQLite, secrets, and tag I/O remain in the Rust process. Pure deterministic logic should remain independently testable.

All media writes must go through the shared Rust `WriteQueue`; never create a parallel writer or bypass atomic validation. Route every new command in `src-tauri/src/server.rs`, expose it through the existing adapter contract, and fail explicitly when a command or format is unsupported. A command the desktop app needs too also gets a wrapper in `desktop/src-tauri/src/commands/` and an entry in its `generate_handler!` list.

The metadata pipeline remains: folder hints → exact provider IDs / artist release browsing → MusicBrainz → Discogs → conditional LLM fallback. Higher-confidence fields are not overwritten by lower-priority sources. Prefer explicit no-change or unsupported outcomes over a guessed write.

## Frontend consistency

The browser workspace under `src/web/` is a dense utility UI that must match the Music Tag Web V2 reference wherever the reference defines a value. Consistency is held by the token layer and by tests rather than by convention, so this section is short and strict.

Read [docs/browser-ui-guide.md](docs/browser-ui-guide.md) before changing the browser workspace and update it when an approved design decision changes.

`src/web/tokens.css` is the only source of colour, type, and geometry; `src/web/web.css` consumes it. `src/web/columns.ts` is the only source of column widths.

- Do not add a literal colour. The two tolerated literals are the shadow alphas. Prefer a token for any value that repeats or that the reference defines; one-off icon and utility widths are the existing exception.
- Reference-derived values are measured from the reference DOM and kept in `oklch()` as read. Do not convert them to hex, and do not "improve" a value the reference defines. Roles marked *observed* in `tokens.css` are approximations and are the ones worth re-measuring.
- A new state token must be derived from the existing palette or ported from the reference, and its comment must say which. The reference is the source of truth for hover, selected, and active values.
- Every interactive element needs a hover that differs from the surface behind it, a selected treatment that differs from hover, a visible `:focus-visible` ring, and a disabled state. A state that resolves to the surface behind it is a defect, not a style choice.
- Body text needs 4.5:1 against its own background; large text and icons need 3:1. Alpha text roles are the usual offenders. Compute this with a script — never judge it by eye.
- Test the tokens, not just the rendering: a state token must exist and be referenced, and hover must not resolve to the surface token.

Use the `prototype` skill (`.agents/skills/prototype/`) to answer *structural* questions before committing — which affordance signals selection, which layout wins. Run it as variants on the existing route behind `?variant=`. It is the wrong tool for a colour or font-size tweak, and its variants must differ structurally rather than in colour. Because the palette is parity-bound, hold the reference tokens fixed and vary treatment, density, and hierarchy instead.

Use the `frontend-design` skill (`.agents/skills/frontend-design/`) for the detail pass — typography, aesthetic direction, and its stated quality floor: responsive to mobile, visible keyboard focus, reduced motion respected, visually accessible. It is written for work that needs a distinctive visual identity, and it says the brief's own words win. Here the brief is the reference, so the reference wins on every value it defines; apply the skill where the reference is silent, and do not spend its aesthetic-risk budget on new colours.

Changing a reference-derived value is a deliberate divergence: record it in `docs/mtw-parity.md` with the measured before and after. Verify UI work in the browser at 1920×1080 and 390×844 and read the computed styles back; a stylesheet that looks right is not evidence.

## Commands

From the repository root, for the web service:

- `just install` — install its dependencies
- `just dev <library>` — serve one library at `http://localhost:5173` with live reload of `src/`
- `just web-library <folder>` / `just web-local <root>` — build and serve one library, or every library under a folder
- `just build` — build the browser workspace
- `just test` — run its Vitest, Rust, mock-provider, and evaluation tests
- `just typecheck` — TypeScript typecheck
- `just check` — typecheck plus all of its tests
- `just smoke-openrouter` — credentialed OpenRouter schema/response gate
- `just smoke-background` — offline background-tagging run over synthetic media
- `just model [model-name]` — inspect or update `LLM_MODEL` in `.env.local`

These recipes use `~/.soundrobe` unless `SOUNDROBE_DATA_DIR` names another folder.

For the desktop app:

- `just desktop-install` — install its dependencies as well
- `just desktop-dev` — run Tauri with Vite HMR
- `just desktop-build` — build the Tauri app/bundle
- `just desktop-check` — typecheck, renderer tests, and Rust tests
- `just desktop-dist mac|win|linux` — build an unsigned macOS, Windows, or Linux bundle
- `just desktop-dist-mac-intel` — cross-build deterministic Intel macOS bundles
- `just smoke-assistant-ai` — credentialed ignored Rust assistant behavior tests
- `just smoke-group-albums` — credentialed ignored assistant grouping test
- `just smoke-assistant` — credentialed packaged assistant loopback through WebdriverIO
- `just smoke-cover-picker` — macOS native picker cancellation gate

The npm scripts are useful when a task needs one layer directly:

- `npm run dev` / `npm run build` / `npm run preview` — run, build, or preview the browser workspace. `dev` passes `/api` to the server at `SOUNDROBE_LISTEN_ADDR`.
- `npm run test:web` / `npm run test:rust` — run the selected Vitest or Cargo suites.
- `npm run test:watch` — run the workspace tests in watch mode.
- In `desktop/`: `npm test`, `npm run test:rust`, `npm run typecheck`, `npm run build:e2e` (the no-bundle app with the `wdio` feature), and `npm run test:e2e` (build it and run the native suite).

The standalone toolbox script has its own command-specific help and tests:

- `scripts/toolbox.sh <command> -h` — inspect `cue-split`, `dsf-to-flac`, `slice-iso`, `unrar`, `doctor`, `corpus`, `corruption-report`, or `aggregate-checkpoint`.
- `npx vitest run test/scripts` — run the toolbox and standalone utility tests.

The deprecated `fe-*` forms date from when the desktop app was the only product.
They delegate to the `desktop-*` recipes with a deprecation notice.

Targeted checks:

- `npm run test:web`
- `npm run typecheck`
- `cd src-tauri && cargo test <filter>`
- `cd src-tauri && cargo clippy --all-targets -- -D warnings`
- `cd desktop/src-tauri && cargo test <filter>`

`just check` is the deterministic default gate. It covers the web service only, and does not run credentialed or real-display smoke tests. After a change to `src-tauri/`, `src/shared/`, or `src/state/`, also run `just desktop-check`: the desktop app compiles that code. Run the relevant smoke explicitly when changing OpenRouter, assistant loopback, native dialogs, or packaged-app integration.

## Media toolbox scripts

`scripts/toolbox.sh` is the single entry point for media/library utility scripts: the bash tools are embedded as subcommand functions, and the FLAC QA pipeline delegates to the node tools in `scripts/`. Run `scripts/toolbox.sh <command> -h` for command-specific options.

- `cue-split <album-dir>...` — split single-file FLAC/WAV album images into per-track FLACs from the `.cue` sheet; copies album images alongside the tracks. `-r` recursive, `-a` artist mode (`<artist>-processed/`), `-o` custom output, `-f` force re-slice, `-n` dry-run, `--doctor` runs the FLAC doctor over each sliced output. Requires python3, ffmpeg, ffprobe.
- `dsf-to-flac <source_dir> [artist]` — convert DSF (DSD/SACD) files to FLAC with metadata; reads track titles from a GBK-aware track listing and copies album images. Env overrides: `TARGET_RATE`, `LOWPASS_FREQ`, `BITS_PER_SAMPLE`.
- `slice-iso [source_dir]` — slice audio ISO images into FLAC tracks (K2HD SACD UDF with `2C_AUDIO/TRACK*.2CH`, and raw CD PCM); reads titles from 专辑曲目.txt, copies images. `--artist`, `--output`. Requires hdiutil.
- `unrar <dir|--file F>` — extract RAR archives (unar primary, 7z fallback); `-p` password, `-r` recursive, `-o` output dir.
- `doctor <dir> [opts]` — FLAC metadata scan/diagnose/fix; delegates to `fix-flac-metadata.js`, and auto-renders the HTML corruption report next to any saved report (via `generate-corruption-report.js`).
- `corpus [--source DIR] [--dest DIR] [--count N]` — build a reproducible FLAC test corpus; delegates to `build-flac-test-corpus.js`.
- `corruption-report <report> [output.html]` — render a doctor scan into an HTML corruption report; delegates to `generate-corruption-report.js`.
- `aggregate-checkpoint <checkpoint-dir> [output.json]` — merge checkpoint batches into one report JSON; delegates to `aggregate-checkpoint.js`.

The node-backed commands are thin delegates by design: the JS tools must stay standalone files — the doctor forks worker processes by path, and `test/scripts/` runs them directly (see `test/scripts/toolbox.test.ts` for dispatcher and cue-split coverage). Do not fold the node tools into `toolbox.sh`. Script tests: `npx vitest run test/scripts`.

## Changelog

`docs/CHANGELOG.md` follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and documents
user-visible changes between releases.

- Every commit that changes behavior — a `feat`, `fix`, `perf`, breaking
  change, or removed feature — must add or update an entry under
  `[Unreleased]` in the same commit. Test-only, refactor, docs, and chore
  commits that do not change behavior need no entry.
- Entries describe what a user or operator observes; leave internal plumbing,
  commit hashes, and implementation details out.
- When cutting a release of the service, move the `[Unreleased]` entries into a
  new dated section for the released version and start a fresh, empty
  `[Unreleased]` heading on top. A `v<version>` tag publishes its image.
- The desktop app is released on its own, from a `desktop-v<version>` tag and a
  `## [Desktop X.Y.Z] - YYYY-MM-DD` section; see `docs/updater-releases.md`.

## Configuration, persistence, and logs

The root `.env.local` is ignored by Git and loaded by `just` for local commands. Use it for development-only process environment variables such as `LLM_API_KEY` and `LLM_MODEL`; never commit it, print its values, or expose them through renderer responses. User-editable application settings are stored in `~/.soundrobe/config.yaml`, with process environment precedence handled by the Rust config state. An AI key is bound to the endpoint it was supplied for: `LLM_API_KEY` from the environment is sent only to the endpoint `LLM_PROVIDER` / `LLM_BASE_URL` name (OpenRouter when both are unset), and a key saved in Settings is bound to the base URL saved with it (`llm_api_key_base_url`) and is sent nowhere else. On startup, the desktop app migrates the legacy `~/.auto-tagger` directory into `.soundrobe` before reading configuration.

Use existing user data in place; do not reset or migrate formats silently:

- `~/.soundrobe/config.yaml`
- `~/.soundrobe/cache.db`
- `~/.soundrobe/dataset-index.sqlite`
- `~/.soundrobe/artist-aliases.json`
- `~/.soundrobe/background-tagging.json`
- `~/.soundrobe/window-state.json`
- `~/.soundrobe/soundrobe.log`
- `~/.soundrobe/auto-tag-debug-YYYY-MM-DD.log`

The legacy directory is removed only after migration succeeds. If migration
fails, startup fails loudly and the legacy directory remains available for a
retry; the app never silently falls back to reading two directories.

For troubleshooting a running service, inspect the `soundrobe-server` process, the current debug log, config, cache tables, and, under `just dev`, Vite at `http://localhost:5173/`. Use copied real media under `/private/tmp` for live read/write validation; never mutate the original music library during verification.

## Metadata invariants

- Preserve per-track artist credits, provider IDs, multi-disc positions, duplicate track numbers, and audio payload bytes.
- Vorbis keys may be uppercase on disk even though readers normalize them.
- Cover resolution order is local → Cover Art Archive → Discogs → TheAudioDB; cover suppression must be honored.
- Local lyrics take precedence over optional remote lyrics.
- Assistant mutations are preview-first and require explicit approval.
- Config secrets stay in the native process and renderer responses remain redacted.
