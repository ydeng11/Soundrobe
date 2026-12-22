# Soundrobe — Agent Guide

## Project overview

Soundrobe is a Tauri 2 + React desktop app for editing and enriching audio metadata. The maintained application follows the root-level Tauri layout. `package.json`, `Justfile`, `vite.config.ts`, and `src-tauri/tauri.conf.json` define the JavaScript, task-runner, renderer-build, and desktop packaging entry points:

- `src/` — React renderer and the renderer-neutral `DesktopAPI` contract.
- `src/shared/tauri-adapter.ts` and `src/shared/install-desktop-api.ts` — the renderer bridge from `DesktopAPI` calls and startup subscriptions to Tauri `invoke` and events.
- `src-tauri/src/commands/` — Tauri commands and orchestration.
- `src-tauri/src/state/` — managed configuration, tasks, caches, providers, and write queue.
- `src-tauri/src/infra/` — tag I/O, HTTP, SQLite, artwork, logging, encoding, and OpenRouter.
- `test/` — renderer component/state/adapter tests, repository/package-script contracts, script tests, and shared media fixtures.
- `e2e-tauri/` — WebdriverIO workflows against the built native app; credentialed and real-display smokes are selected explicitly.
- `src-tauri` inline `#[cfg(test)]` modules — Rust unit and integration contracts.
- `scripts/` — standalone media/library utilities dispatched through `scripts/toolbox.sh`; its CommonJS runtime is separate from the ESM application.
- `docs/` — operator documentation, release procedures, matching notes, and product assets under `docs/assets/`.
- `.github/workflows/tests.yml` and `.github/workflows/release.yml` — required unit/type/desktop checks and versioned release-bundle publishing.

## Agent-generated documentation

Keep agent working artifacts in the hidden `.planning/` tree. Use `.planning/` and its existing `phases/`, `quick/`, `research/`, `debug/`, and `milestones/` directories for structured planning; use `.planning/plans/` for standalone plans, `.planning/goals/` for goals and their interview/facts artifacts, and `.planning/handoffs/` for completed or session handoffs. Put design proposals in `.planning/design/`.

Keep durable user- or operator-facing documentation and product design assets in `docs/`. Do not create new root `PLAN.md`, `CONTEXT.md`, `plans/`, `goals/`, `docs/plans/`, or `docs/handoffs/` paths for agent artifacts.

Tauri is the only application backend. Do not reintroduce Python application code, Electron, native Node modules, an Electron preload, or a second desktop backend.

## Stack and boundaries

- Desktop: Tauri 2 / Rust
- Renderer: React 19 / TypeScript / Vite / Tailwind
- Metadata: Lofty plus bounded format-specific Rust readers and writers
- Storage: rusqlite, using existing files in place
- HTTP: reqwest with Rustls
- Native bridge: Tauri commands for request/response and Tauri events for pushed progress
- Tests: Cargo test, Vitest, and WebdriverIO with the Tauri driver

Renderer code should use the shared `DesktopAPI` contract. Keep direct Tauri `invoke` and `listen` calls inside the bridge modules under `src/shared/`; do not leak Tauri transport details into components or state. Tauri commands receive renderer requests and wire services, while filesystem access, HTTP, SQLite, secrets, and tag I/O remain in the native process. Pure deterministic logic should remain independently testable.

All media writes must go through the shared Rust `WriteQueue`; never create a parallel writer or bypass atomic validation. Register every new command in the Tauri `generate_handler!` list, expose it through the existing adapter contract, and fail explicitly when a command or format is unsupported.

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

From the repository root:

- `just install` — install renderer and Tauri CLI dependencies
- `just dev` — run Tauri with Vite HMR
- `just build` — build the Tauri app/bundle
- `just test` — run renderer and Rust tests
- `just typecheck` — TypeScript typecheck
- `just check` — typecheck plus all tests
- `just smoke-openrouter` — credentialed native OpenRouter schema/response gate
- `just smoke-assistant-ai` — credentialed ignored Rust assistant behavior tests
- `just smoke-group-albums` — credentialed ignored assistant grouping test
- `just smoke-assistant` — credentialed packaged assistant loopback through WebdriverIO
- `just smoke-cover-picker` — macOS native picker cancellation gate
- `just model [model-name]` — inspect or update `LLM_MODEL` in `.env.local`
- `just dist mac|win|linux` — build an unsigned macOS, Windows, or Linux bundle
- `just dist-mac-intel` — cross-build deterministic Intel macOS bundles

The npm scripts are useful when a task needs one layer directly:

- `npm run dev:web` / `npm run build:web` — run or build the Vite renderer used by Tauri.
- `npm run build:e2e` — build the no-bundle Tauri app with the `wdio` feature.
- `npm run test:web` / `npm run test:rust` — run the selected Vitest or Cargo suites.
- `npm run test:e2e` — build and run the WebdriverIO native-app suite.
- `npm run test:watch` — run the focused renderer tests in watch mode.
- `npm run preview` — serve the built renderer with Vite.
- `npm run dist:mac` / `npm run dist:win` / `npm run dist:linux` — invoke the platform-specific Tauri bundle targets.

The standalone toolbox script has its own command-specific help and tests:

- `scripts/toolbox.sh <command> -h` — inspect `cue-split`, `dsf-to-flac`, `slice-iso`, `unrar`, `doctor`, `corpus`, `corruption-report`, or `aggregate-checkpoint`.
- `npx vitest run test/scripts` — run the toolbox and standalone utility tests.

The deprecated `fe-*` forms remain compatibility aliases and delegate to the
canonical commands with a deprecation notice.

Targeted checks:

- `npm run test:web`
- `npm run test:e2e`
- `npm run typecheck`
- `cd src-tauri && cargo test <filter>`
- `cd src-tauri && cargo clippy --all-targets -- -D warnings`

`just check` is the deterministic default gate and does not run credentialed or real-display smoke tests. Run the relevant smoke explicitly when changing OpenRouter, assistant loopback, native dialogs, or packaged-app integration.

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
- When cutting a release (see `docs/release-checklist.md`), move the
  `[Unreleased]` entries into a new dated section for the released version and
  start a fresh, empty `[Unreleased]` heading on top.

## Configuration, persistence, and logs

The root `.env.local` is ignored by Git and loaded by `just` for local commands. Use it for development-only process environment variables such as `LLM_API_KEY` and `LLM_MODEL`; never commit it, print its values, or expose them through renderer responses. User-editable application settings are stored in `~/.soundrobe/config.yaml`, with process environment precedence handled by the Rust config state. An AI key is bound to the endpoint it was supplied for: `LLM_API_KEY` from the environment is sent only to the endpoint `LLM_PROVIDER` / `LLM_BASE_URL` name (OpenRouter when both are unset), and a key saved in Settings is bound to the base URL saved with it (`llm_api_key_base_url`) and is sent nowhere else. On startup, the app migrates the legacy `~/.auto-tagger` directory into `.soundrobe` before reading configuration.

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

For active-app troubleshooting, inspect the Tauri process, the current debug log, config, cache tables, and Vite at `http://localhost:5173/`. Use copied real media under `/private/tmp` for live read/write validation; never mutate the original music library during verification.

## Metadata invariants

- Preserve per-track artist credits, provider IDs, multi-disc positions, duplicate track numbers, and audio payload bytes.
- Vorbis keys may be uppercase on disk even though readers normalize them.
- Cover resolution order is local → Cover Art Archive → Discogs → TheAudioDB; cover suppression must be honored.
- Local lyrics take precedence over optional remote lyrics.
- Assistant mutations are preview-first and require explicit approval.
- Config secrets stay in the native process and renderer responses remain redacted.
