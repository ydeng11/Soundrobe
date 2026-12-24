# Contributing to Soundrobe

Thanks for helping improve Soundrobe. The project is under active development,
so small, focused changes with clear verification are especially helpful.

## Before opening an issue or discussion

- Search existing issues and discussions first.
- Use a bug report for reproducible broken behavior.
- Use a feature request for a concrete request that is ready to be tracked.
- Use Discussions for questions, self-hosting and configuration help, early
  ideas, and sharing setups.
- Never include API keys, credentials, private library paths, or unredacted
  logs. Use a copy of real media under `/private/tmp` when reproducing media
  behavior locally.

## Development setup

Soundrobe is a self-hosted web service: a Rust server and a React/TypeScript
workspace, shipped as a container image. The Tauri desktop app it grew out of
lives in `desktop/`, and its releases are paused.

Prerequisites:

- Node.js 22 (22.23.4 or newer), 24 (24.22.1 or newer) or 26 (26.12.1 or newer), and npm
- A stable Rust toolchain (Rust 1.94 or newer)
- `just`

Install dependencies and serve a copy of a library with live reload, keeping its
settings and records apart from your own:

```bash
just install
SOUNDROBE_DATA_DIR=/tmp/soundrobe-dev just dev "/path/to/a copy of a library"
```

Then open `http://localhost:5173`. A library is read-only until you nominate it;
see [Library write authority](web-service.md#library-write-authority).

The service lives at the repository root, and nothing there may depend on
`desktop/` or on Tauri. Workspace code should use the shared `DesktopAPI`
contract, and calls to the server belong in `src/shared/web-adapter.ts`.
Filesystem, HTTP, SQLite, secrets, and metadata I/O stay in the Rust server.

## Tests and quality checks

Run the default local gate before opening a pull request:

```bash
just check
```

Useful targeted checks are:

```bash
just typecheck
just test
cd src-tauri && cargo clippy --all-targets -- -D warnings
```

`just smoke-openrouter` needs a real API key and is separate. Run it when the
change affects AI requests.

### The desktop app

The desktop app compiles `src-tauri/`, `src/shared/` and `src/state/`. After a
change there, check that it still builds and passes its tests. This needs the
Tauri 2 platform dependencies for your operating system:

```bash
just desktop-install
just desktop-check
```

`just desktop-dev` starts it. When a change affects its AI assistant or its native
file dialogs, also run `just smoke-assistant` or `just smoke-cover-picker`. On
GitHub its checks run as **Desktop app** and do not block a pull request.

Ordinary `just desktop-build` and `just desktop-dist` builds do not create updater
artifacts and do not need updater signing credentials. The release workflow
adds `desktop/src-tauri/tauri.updater.conf.json` and supplies the updater signing key
only in GitHub Actions. See [Updater releases](updater-releases.md) before
changing updater configuration, artifact names, or release automation.

Tests should explain the behavior they protect. For metadata changes, preserve
audio payload bytes, provider IDs, per-track credits, multi-disc positions, and
the shared Rust `WriteQueue` and verify readback where applicable.

## Pull requests

1. Create a focused branch from the default branch.
2. Keep unrelated formatting and refactoring out of the change.
3. Describe the user-visible behavior, the implementation boundary, and the
   verification commands in the pull request.
4. Include screenshots or a short recording for UI changes.
5. Update `docs/CHANGELOG.md` under `[Unreleased]` for behavior changes. Test-only,
   documentation-only, refactor, and chore changes do not need a changelog
   entry.
6. Confirm that no secrets, local configuration, generated bundles, or real
   media files are included.

All media writes must use the existing native write queue and atomic validation.
Do not introduce a second desktop backend, Python application path, Electron
preload, or direct renderer filesystem access.

## Documentation changes

Prefer durable user and operator documentation under `docs/`. Keep agent
working artifacts under `.planning/` and do not add root-level planning files.
