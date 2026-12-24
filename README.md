# <img src="docs/assets/design/logo-final-2026-07-28/soundrobe-s-inline.png" alt="S" width="26" height="32" valign="middle">oundrobe

[![License: MIT](https://img.shields.io/github/license/ydeng11/Soundrobe)](LICENSE)
[![Tests](https://img.shields.io/github/actions/workflow/status/ydeng11/Soundrobe/tests.yml?branch=main&label=Tests&logo=github)](https://github.com/ydeng11/Soundrobe/actions/workflows/tests.yml)
[![Web service image](https://img.shields.io/github/actions/workflow/status/ydeng11/Soundrobe/web-service.yml?label=Image&logo=docker)](https://github.com/ydeng11/Soundrobe/actions/workflows/web-service.yml)
[![CodeQL](https://img.shields.io/github/actions/workflow/status/ydeng11/Soundrobe/codeql.yml?branch=main&label=CodeQL&logo=github)](https://github.com/ydeng11/Soundrobe/actions/workflows/codeql.yml)
[![Commit activity](https://img.shields.io/github/commit-activity/m/ydeng11/Soundrobe)](https://github.com/ydeng11/Soundrobe/commits/main)

Soundrobe is a self-hosted web service for preparing and maintaining
Navidrome-friendly music libraries. It runs in a container next to your music
and you use it in the browser: edit tags, let it tag new albums in the
background, check new downloads before they enter the library, and fetch missing
artwork.

> **Status: under heavy development.** Soundrobe is useful today, but its UI,
> provider behavior, and supported workflows are still changing. Always work
> on a backup or copy of your music library and review changes before asking
> Navidrome to rescan it.

## Run it

Soundrobe needs Docker with Compose, a music folder it may write to, and a folder
for its own data. In a copy of this repository, run:

```bash
cp .env.web.example .env.web
mkdir -p data/soundrobe
```

In `.env.web`, set:

- `SOUNDROBE_PUBLIC_URL` to the exact address you will open in the browser, such
  as `http://localhost:8080`
- `SOUNDROBE_LIBRARY_1_PATH` to your music folder
- `SOUNDROBE_UID` and `SOUNDROBE_GID` to the account that owns that folder; on that
  account, `id -u` and `id -g` show them. If it is not the account you are using
  now, also give it the data folder: `sudo chown <uid>:<gid> data/soundrobe`

A library is read-only until you allow this copy of Soundrobe to write to it. Do
that once, then start the service:

```bash
docker compose --env-file .env.web run --rm soundrobe --nominate-library /libraries/music
docker compose --env-file .env.web up -d
```

This runs the latest published image. To run your own build, use
`docker build -t soundrobe:local .` and set `SOUNDROBE_IMAGE` to `soundrobe:local`.

The service has no login of its own, so keep it on a private network or behind a
reverse proxy that asks for one. [Web service](docs/web-service.md) covers this,
HTTPS, more libraries, updates, the staging area and background tagging.

## Documentation

- [Changelog](docs/CHANGELOG.md) — release history and per-version changes.
- [Security](docs/SECURITY.md) — security policy and how to report a
  vulnerability.
- [Contributing](docs/CONTRIBUTING.md) — development setup, testing, and
  contribution guidelines.
- [Web service](docs/web-service.md) — running, updating and operating the
  container.
- [Updater releases](docs/updater-releases.md) — how the desktop app is released.

## What makes Soundrobe different

- **Automation:** Soundrobe derives hints from the folder, existing tags, and
  filenames, then resolves the release through its local cache/dataset and the
  enabled MusicBrainz, Discogs, and optional LLM providers. It can do this for an
  album you pick or, on a schedule, for new albums in the background. Accepted
  candidates can update tags, lyrics, and artwork as one workflow.
- **Monitoring:** Every album the background run touched is listed with what
  happened to it. Albums it was not sure about wait there for you, with the
  reason and the tags to check.
- **Staging:** Drop raw downloads, archives or disc images into an inbox outside
  the library. Soundrobe unpacks and checks them, points out damaged audio and
  duplicates, tags them, and moves them into the library once approved.
- **Artwork downloading:** Prefer artwork already in the album folder or
  embedded in a track. When it is missing, Soundrobe can use configured remote
  providers to save normalized album artwork as `cover.jpg` and artist
  artwork as `artist.jpg` in the artist folder.

## Start with a good library structure

Organize files before tagging. The recommended starting point is:

```text
/Music/
└── Artist/
    ├── artist.jpg                 # optional artist artwork
    └── Album/
        ├── 01 - Track One.flac
        ├── 02 - Track Two.flac
        └── cover.jpg              # optional album artwork
```

Soundrobe works best when one album is in one folder and tracks are directly
inside that folder. In other words, start with `/artist/album/track` (where
`track` is the audio filename). It also understands common `Artist - Album`
folder names and multi-disc folders such as `CD1` or `Disc 2`, but a regular
`Artist/Album/` hierarchy is the least ambiguous input.

This structure is a workflow convention, not a replacement for tags:
[Navidrome organizes music from embedded metadata rather than from folders](https://www.navidrome.org/docs/usage/library/tagging/).
Soundrobe uses the folders as strong evidence when preparing those tags.

## Navidrome-oriented tags

For every track, aim to have consistent values for:

- `TITLE`
- `ARTIST` and plural `ARTISTS` when there are multiple performers
- `ALBUM`
- `ALBUMARTIST` and plural `ALBUMARTISTS` when applicable
- `TRACKNUMBER`
- `DISCNUMBER` for multi-disc albums
- `DATE`/year, `GENRE`, and compilation metadata when known

Keep the album and album-artist values consistent across all tracks in an
album. For compilations, use `Various Artists` and the compilation flag as
appropriate. Soundrobe preserves individual collaborator values in plural
artist fields where the format supports them; this avoids hiding multiple
artists inside one display string.

### Tag format support by file type

Soundrobe reads the native tag format(s) of each supported file type and
rewrites metadata in the format shown below.

| File type | Tags read | Tags written |
| --- | --- | --- |
| MP3 | ID3v1 (fallback), ID3v2.2, ID3v2.3, ID3v2.4 | ID3v2.4 |
| WAV | ID3v2.2, ID3v2.3, ID3v2.4, RIFF `LIST INFO` | ID3v2.4 (in the RIFF `ID3 ` chunk) |
| FLAC | Vorbis comments | Vorbis comments |
| OGG / Opus | Vorbis comments | Vorbis comments |
| M4A / MP4 | MPEG-4 `ilst` | MPEG-4 `ilst` |
| APE | APEv2 | APEv2 |
| AIFF | ID3v2, RIFF `LIST INFO` | — (read-only) |

- Loading or refreshing an album only reads its files. An MP3 or WAV file with
  an ID3v2.2 or ID3v2.3 tag keeps that version until a change to it is saved.
- Saving a change to an MP3 or WAV file writes its tag as ID3v2.4. A tag with
  lyrics is written as ID3v2.3 instead, because some older players read lyrics
  only from that version.
- A tag with lyrics is still saved as ID3v2.4 when ID3v2.3 cannot hold
  everything in it, such as sort names, a mood, a disc subtitle, a full original
  release date, musician credits, or a year and month without a day (`1999-03`).
- ID3v1 values are read as a fallback when ID3v2 does not define a field. MP3
  edits preserve a trailing ID3v1 tag without refreshing it, while APE writes
  remove it.
- AIFF metadata is read-only in Soundrobe; use another tool to tag AIFF files.

## A safe workflow

1. Keep a backup. Put new music into the `Artist/Album/` structure above, or
   into the staging inbox if you use one.
2. Open the album in the workspace and check the tracks Soundrobe found.
3. Use **Find album metadata** on one album first. Check the release it proposes
   and the match for each track before you apply it.
4. Turn on background tagging in **Settings > Automation** when you are happy
   with the results. Then look at **Monitoring** for albums that need a check.
5. Add missing album or artist artwork. Then rescan the library in Navidrome.

## Current limits and expectations

- The library scanner recognizes `.mp3`, `.flac`, `.m4a`, `.mp4`, `.wav`,
  `.ogg`, `.opus`, `.aiff`, and `.ape`. Individual metadata capabilities vary
  by format, so test representative files before a large batch.
- Tracks are expected directly inside an album folder. Deeply nested audio
  files, hidden files, and non-audio files are not part of the normal scan.
- Folder names and filenames are evidence and fallbacks, not guaranteed
  provider truth. A provider may have no exact release, may return a different
  edition, or may be unavailable because remote lookup is disabled, offline,
  rate-limited, or missing credentials. Review candidate matches instead of
  assuming every result is correct.
- LLM output is assistive and can be uncertain. It is intentionally lower
  priority than explicit provider evidence for album and track matching; do
  not use it as a substitute for review on unusual releases.
- Artwork downloading needs usable album metadata and network/provider access
  when no local or embedded artwork exists. An explicit cover removal is
  remembered so automatic artwork work does not immediately restore it.
- Lyrics downloading is optional and only fills missing lyrics; local `.lrc`
  or `.txt` files take precedence. Enable it in settings/configuration if you
  want remote lyrics.
- Writes change files in place. Use a copy for experiments, especially with
  unfamiliar tag formats, and let Navidrome rescan after metadata or file
  moves. Keep debug logs and provider credentials private.

## Development

Prerequisites:

- Node.js 22 and npm
- A stable Rust toolchain
- `just` for the repository commands

Install the dependencies and serve a copy of a library with live reload:

```bash
just install
SOUNDROBE_DATA_DIR=/tmp/soundrobe-dev just dev "/path/to/a copy of a library"
```

Then open <http://localhost:5173>. Without `SOUNDROBE_DATA_DIR` the server uses
your own settings and records in `~/.soundrobe`.

The Rust service is in `src-tauri` (the folder kept its name when the desktop app
moved out), the React workspace is in `src`, and tests live in `test` and beside
the Rust modules they cover. The desktop app is in `desktop`.

## Verification

Run the complete local quality gate of the service:

```bash
just check
```

Useful targeted commands:

```bash
just typecheck
just test
cd src-tauri && cargo clippy --all-targets -- -D warnings
```

A change to `src-tauri` or `src/shared` also reaches the desktop app. Check it with
`just desktop-check`, which needs the platform dependencies of Tauri 2.

Credentialed provider smoke tests are separate from the default offline suite;
see `just --list` for the available gates.

## Configuration

Copy `config.example.yaml` to `~/.soundrobe/config.yaml` and set only the
providers and behavior you use. Secrets can instead be supplied through the
environment variables documented in that example. Environment values take
precedence over the config file, and secrets are never sent to the browser. In
the container the file is `/config/config.yaml`.

The optional local dataset is read from `dataset_path`. If it is absent or
invalid, Soundrobe reports it as unavailable and continues with enabled remote
providers. Useful settings include `remote_lookup_enabled`, `discogs_enabled`,
`lyrics_download_enabled`, `lyrics_api_url`, and `chinese_script`.

For a low-cost OpenRouter setup, start with
`deepseek/deepseek-v4-flash`. OpenRouter currently lists it at
[$0.09/M input and $0.18/M output](https://openrouter.ai/deepseek/deepseek-v4-flash/pricing);
pricing and availability can change, so check the provider page before making
large runs.

## Desktop app

Soundrobe began as a Tauri desktop app. It lives in `desktop` and uses the same
tagging code as the service. **Its releases are paused:** installed copies keep
working and find no newer version. An AI assistant, a tag audit, undo, and
restoring an album after auto-tagging exist only there; Monitoring and Staging
exist only in the web service.

Build it with `just desktop-build`, or for one platform with
`just desktop-dist mac`, `win` or `linux`. These builds are not signed for
in-app updates; see [Updater releases](docs/updater-releases.md).

The app keeps its settings in `~/.soundrobe`. On startup it moves settings from
`~/.auto-tagger`, their old place, and removes that folder only after the move
succeeds.

### Opening it on macOS

Builds after 0.1.12 need macOS 13.3 or later.

The desktop app is tested on macOS only; Windows and Linux builds are not
verified. When you open a downloaded build, macOS Gatekeeper may refuse it and
only offer "Move to Trash". First try Control-click (right-click) the app in Finder and choose
**Open**. If that option is not available, clear the quarantine flag and
re-sign the app locally:

```bash
xattr -dr com.apple.quarantine /Applications/Soundrobe.app
codesign --force --deep -s - /Applications/Soundrobe.app
open /Applications/Soundrobe.app
```

If `open` still fails, re-register the app with LaunchServices and try again:

```bash
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f /Applications/Soundrobe.app
open /Applications/Soundrobe.app
```

Adjust the path if the app is stored elsewhere. This trusts the app only on
your own Mac; distributing it to other users requires Developer ID signing
and notarization.

## License

MIT — see [LICENSE](LICENSE).
