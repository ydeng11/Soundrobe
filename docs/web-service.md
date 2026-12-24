# Soundrobe web service

Soundrobe runs as a container: a Rust server that reads and writes the music
files, and a browser workspace that it serves. It is a single-user,
single-process service for a trusted operator behind an HTTPS reverse proxy.
The service has no built-in login; protect access at the network or
reverse-proxy boundary.

## Local container

Copy `.env.web.example` to `.env.web`. Set the public URL, at least one library
bind path, and `SOUNDROBE_UID` and `SOUNDROBE_GID` to the account that owns the
library. The example names the latest published image; to run your own build, run
`docker build -t soundrobe:local .` and set `SOUNDROBE_IMAGE` to
`soundrobe:local`. Create
the `SOUNDROBE_CONFIG_DIR` folder as that account too: Docker would create it as
root, and the service could not write to it. Then validate and start the Compose
stack:

```sh
docker compose --env-file .env.web -f docker-compose.yml config --quiet
docker compose --env-file .env.web -f docker-compose.yml up -d
curl --fail http://127.0.0.1:8080/healthz
```

The service listens on port `8080` in the container. `SOUNDROBE_PORT` changes
the host port; `SOUNDROBE_PUBLIC_URL` must be the browser-visible origin, not
the internal container address. Startup fails if the public URL is missing.

## Libraries and permissions

Every library is mounted as a direct immediate child of `/libraries`. The
directory name becomes the browser-visible library name. Add one Compose bind
mount per root; do not mount a broad parent directory and rely on nested paths.
The container user must have read/write permission on `/config` and every
library bind mount. `SOUNDROBE_UID` and `SOUNDROBE_GID` let a NAS deployment
match the host ownership. The service rejects traversal, symlink escapes, and
cross-library moves.

`/config` contains the persistent configuration, cache, SQLite state, and
aliases. Back it up before upgrades. The container root filesystem is
read-only; only `/config`, library mounts, and the `/tmp` tmpfs are writable.

## Reverse proxy and SSE

Terminate TLS at Nginx Proxy Manager or another reverse proxy and proxy the
same origin to the container. Allow long-lived `/api/v1/events` connections,
disable response buffering for that endpoint, and use a read timeout longer
than the expected assistant or audit operation. No CORS API is exposed;
browser mutations must remain same-origin.

The only public operational endpoint intended for probes is `GET /healthz`.
The application API is open to anyone who can reach the service, so do not
expose the container directly to the Internet without an HTTPS and access-
control boundary.

## Local development

For a local browser-service run, make a directory whose immediate children are
the libraries you want Soundrobe to expose, then start the server on loopback:

```sh
# Replace this with an existing directory that contains your library folders.
just web-local "/path/to/libraries-root"
```

Every folder in that directory becomes a library, and background tagging covers
all of them. When your library sits beside folders that are not music, such as in
`Downloads`, serve it alone:

```sh
just web-library "/path/to/My Library"
```

This sets `SOUNDROBE_LIBRARY_DIR`, the absolute path of one library, in place of
`SOUNDROBE_LIBRARY_ROOT_DIR`. The folders beside it are not shown, read or tagged,
and albums keep the same paths, so existing reviews and records still apply. The
service refuses to start when both are set. The staging area works with it:
`SOUNDROBE_STAGING_DIR` may sit beside the library, under the same parent, but not
inside it or around it (see [Staging area](#staging-area)).

Either recipe builds the web assets and starts on port 8080. Open either
`http://127.0.0.1:8080` or `http://localhost:8080`; both loopback addresses are
accepted for local browser requests. By default it uses the `~/.soundrobe/` data
directory, which the desktop app uses too, so both share settings and provider
configuration. Set `SOUNDROBE_DATA_DIR` to an isolated directory when testing
configuration changes. You can also override
`SOUNDROBE_LISTEN_ADDR`, `SOUNDROBE_PUBLIC_URL`, or
`SOUNDROBE_ADDITIONAL_ORIGINS` when needed. Stop it with `Ctrl-C`. Do not use
this local HTTP setup as an Internet deployment; use the container setup with
an HTTPS reverse proxy instead.

To work on the browser workspace itself, `just dev "/path/to/My Library"` serves
one library at `http://localhost:5173` and shows changes to `src/` at once. It
starts the same server as `just web-library` and follows the same settings.

## Updates and checks

The repository publishes `ghcr.io/ydeng11/soundrobe:<version>` and `:latest` for
version tags, for amd64 and arm64, after an amd64 container smoke test. The first
one is 0.1.12. Manual workflow runs may
provide an explicit version and always include a commit-SHA tag. Publication
proves the image build and CI smoke test only; it does not verify a particular
NAS, reverse proxy, DNS, or HTTPS deployment.

To update, pull the desired image tag, or build `soundrobe:local` again, and
recreate the service, preserving `/config` and
the library mounts:

```sh
docker compose --env-file .env.web -f docker-compose.yml pull
docker compose --env-file .env.web -f docker-compose.yml up -d
docker compose --env-file .env.web -f docker-compose.yml ps
```

A healthy container proves only that the process answers `/healthz`. It does
not prove NAS bind-mount permissions, DNS, reverse-proxy routing, HTTPS, or
public reachability. Verify those separately after each deployment.

## Library write authority

On macOS and Linux, libraries open in browse-only mode until one Soundrobe
profile is nominated. To let the web service edit a mounted library, run
`soundrobe-server --nominate-library /libraries/Music` with the same data
directory and mounts as the service. For desktop, run
`soundrobe --nominate-library /path/to/Music` as the account that runs
Soundrobe. Nominate the entire library, rather than an album beneath it.
All other Soundrobe profiles can still browse it.

Keep the hidden `.soundrobe-library-authority` file with the library and
the profile data with its nominated writer. Both are required to resume
marker-bound recovery after a restart. The marker coordinates Soundrobe
profiles that support this feature.

For a repeatable two-profile check, the server Rust suite runs
`library_authority_processes` against two local server processes. Run it alone
with:

```sh
cargo test --manifest-path src-tauri/Cargo.toml --test library_authority_processes
```

On macOS and Linux, `npm run test:e2e` in `desktop/` also runs the desktop authority
scenario. To repeat just that scenario after building the embedded WebDriver
app with `npm run build:e2e`, run `npm run test:e2e:authority`. On headless
Linux, run it under `xvfb-run`. Both checks use temporary profiles, copied media,
and seeded interruption checkpoints followed by real app restarts.

## Staging area

The staging area turns raw downloads into library releases without shell
access. Drop an album folder, an archive (zip, tar, tar.gz, rar, 7z), an SACD
ISO or a single-file album image with its CUE or EAC track list into the
`_inbox` folder inside the staging folder. The service prepares each entry in
the background and holds every release on the **Staging** page until you approve
it; an approved release moves into the music library and is queued for
background tagging. Select several waiting releases and press **Approve
selected** to import them one after another; a refused one is reported and the
rest still go.

Staging and the library share one folder structure. A release waiting for
approval already sits at the relative path it will have in the library:
`<Artist>/<Album>`, or `Compilations/<Album>` for an album that belongs to no
single artist. Approving moves it to the same relative path in the library, so
you can read the staging folder as the library as it will be.

It is off until `SOUNDROBE_STAGING_DIR` is set.

| Variable | Meaning |
| --- | --- |
| `SOUNDROBE_STAGING_DIR` | Absolute path of the staging folder. Unset leaves the feature off, and every `staging:*` command answers "staging is not configured". It must not sit under, or contain, what the libraries claim, or the service refuses to start: with `SOUNDROBE_LIBRARY_ROOT_DIR` that is the whole base (a folder under it would be mounted as a library); with `SOUNDROBE_LIBRARY_DIR` it is only the library itself, so a staging folder beside it is allowed. The service creates `_inbox` in it, and refuses to start when `_inbox` is a link or a file. |
| `SOUNDROBE_STAGING_AUTO_IMPORT` | Experimental. `true` imports a clean release (an artist, no clash, no better or equal copy anywhere) without asking, as earlier versions did. Default `false`: a clean release waits as **Ready to import**. Any value other than true/false/yes/no/1/0 stops the service at startup. |
| `SOUNDROBE_STAGING_TARGET` | Id (directory name) of the library root releases import into, as `<root>/<Artist>/<release folder>`, or `<root>/Compilations/<release folder>` when the artist is Various Artists, VA or similar. Defaults to the only root. With several roots and no target the service refuses to start. |

What is in the staging folder:

```text
_inbox/<entry>              raw downloads: the only place scanned for new entries
<Artist>/<Album>/           a release waiting for approval
Compilations/<Album>/       the same, for compilations
.unsorted/<id>/<release>    a waiting release with no known artist
.work/<id>/                 an entry being prepared
.duplicates/<id>/<release>  a duplicate you removed (or, with auto import, the losing edition), never deleted
.originals/<id>/            archives, ISOs, images and CUE files consumed, plus files left behind
```

Only `_inbox` is scanned. A folder you create yourself at `<Artist>/<Album>` is
never adopted, moved, merged into or overwritten: a waiting release that wants
the same path takes the next free name, `<Album> (2)`, and still imports to the
plain name. An artist folder is removed when its last waiting release leaves and
nothing else is in it; one that holds anything else, such as `artist.jpg`, stays.
Entries left at the top level of the staging folder by an earlier version are no
longer picked up: move them into `_inbox`. A release already waiting in
`_review` keeps waiting there and can still be approved.

An entry is picked up once its total size and newest file time are unchanged
across two 20 second polls, so a download still being written is left alone.
That check cannot tell a finished download from one that has stalled (paused,
or pre-allocated and waiting), so an entry that holds a download client's
temporary file (`.part`, `.!qB`, `.crdownload`, `.aria2`, `.tmp`, `.download`,
`.opdownload`) is never picked up until those files are gone. A client that
writes under the final name gives no such signal, so point it at a separate
folder and move completed downloads into `_inbox` (a rename on the
same filesystem is instant and atomic) rather than downloading into it.
**Prepare now** on the Staging page scans straight away, after a two second
settle. Per entry the service:

- extracts archives.
  A password-protected zip is opened with `7z`, so `7z` must be installed for it.
  Split archives (`.part1.rar`, `.rar` with `.r00`, `.7z.001`, `.zip.001`) are
  one archive: the first volume is extracted and every volume moves to
  `.originals` together afterwards. Keep the volumes of one archive in one
  folder: volumes dropped loose in `_inbox` are separate entries and
  cannot be joined. A password-protected archive waits for review as *password required*,
  with a password field on the **Staging** page. The password you enter is tried
  on that archive only, held in memory for that one attempt, and never saved or
  logged. A wrong one sends the archive back to wait with a note saying so;
- converts SACD ISOs to 24-bit FLAC and splits single-file album images by CUE
  or EAC track list;
- imports audio, images, `.log` files and a CUE that matches imported audio.
  Everything else (`.url`, `.docx`, text files, uploader notices such as
  `必读`, `免责声明`, `分享群`, `资源列表`, `更多下载`) stays in `.originals`;
- files a tagged release as `<Artist>/<year> - <album>` from its tags, not
  the download's folder name;
- flags a release that is a copy of one already held, by the audio (see
  [Duplicate releases](#duplicate-releases)), and by its artist and album tags
  and track count when two editions of one album arrive together or the library
  already holds the album. A flagged release waits for you; with auto import on
  the worse edition (more bits, then a higher sample rate, then a rip log wins)
  is parked in `.duplicates` instead;
- sends to review anything it will not guess: editions with different track
  counts, a better edition than the library copy, no artist, or a track list
  it cannot read. A release with no artist waits in `.unsorted`, cannot be
  approved, and shows an **Artist** field: type the name and press **Set
  artist** (`staging:set-artist`) to move it to `<Artist>/<Album>` and have the
  server decide it again. A damaged release with no artist has the field too,
  and stays marked as damaged. Each waiting release says what it was compared with: the
  library copy and both editions' quality, or the other editions' track counts.
  **Approve** imports a release unless its destination folder already exists;
  the service never merges into existing folders.

The **Staging** page opens on **Active**: everything still waiting, failing or
in progress. Imported releases and parked duplicates move to **History**.

Importing writes to the library, so the target root must be nominated like any
other library the web service edits (`soundrobe-server --nominate-library
<root>`, see above). Until it is, the entry fails with that exact command in its
detail; nominate the root and press **Retry**.

A failed entry keeps its files in `.work/<id>` and shows the reason; **Retry**
runs it again. The ledger of statuses is `staging.json` in `/config`; the files
are the rest of the state, so a restart resumes where it stopped.

The server host or container needs `ffmpeg`, `flac`, `7z` (p7zip) and `unar`. The
Dockerfile installs them from Debian bookworm (`ffmpeg`, `flac`, `p7zip-full`, `unar`;
the package names were not build-verified here). SACD ISO conversion also
needs `sacd_extract`, which Debian does not package: install it in the image or
mount it, and point `SOUNDROBE_SACD_EXTRACT_PATH` at it. `SOUNDROBE_7Z_PATH`
and `SOUNDROBE_UNAR_PATH` override those lookups too, as does
`SOUNDROBE_FLAC_PATH` for `flac`. Debian's p7zip cannot
read RAR5; `unar` opens those, including encrypted ones. A missing tool fails
the entry with a message naming it, never silently.

Every FLAC in a prepared release is decode-checked with `flac -t` before the
release can be imported, so a damaged download never enters the library on its
own, even with `SOUNDROBE_STAGING_AUTO_IMPORT=true`. A track that decodes in
full but carries stray bytes after its audio is repaired losslessly: the service
re-encodes it, checks that the new file decodes cleanly to exactly the same
samples, keeps the original under `.originals/<id>` and imports the repaired
file. A track that stops early (an interrupted download) or cannot be decoded is
never repaired or moved. Its release waits on the **Staging** page as
**damaged**, with how much of each track's audio survives; **Approve** imports it
as it is, or replace the download and drop it again.

A release that holds two copies of one track (`Song (1).flac` or
`Song - Copy.flac` beside `Song.flac`, or `Song.mp3` beside `Song.flac`, in the
same folder; the same name on two discs is not a copy) never imports as it is,
even with `SOUNDROBE_STAGING_AUTO_IMPORT=true`, because the copies would become
extra tracks. It waits on the **Staging** page as **duplicate tracks**, naming
each copy and the file it duplicates. **Remove copies** moves the worse copy of
each pair (a lossy copy beside a lossless one, a lower-resolution FLAC, and at
equal quality the longer name) to `.duplicates/<id>/<release>/` under the same
relative path. Nothing is deleted or overwritten, and the request is refused
when no copy is left to move. The release is then decided again like a fresh
one: **Ready to import**, imported at once with auto import on, or parked as a
duplicate of an edition the library already holds. **Approve** keeps the copies
and imports every file.

### Duplicate releases

Two releases are duplicates only when they are the same performance, judged by
the audio and never by names. A release is flagged only when **every** track
pairs with a track of a release already held, so a partial overlap, a
compilation or a deluxe edition that holds more is never flagged against the
smaller album. A track pairs when it is, in order of how sure that is:

- an identical file (the same bytes);
- the same FLAC audio, by the MD5 stored in the FLAC header, which survives
  re-tagging;
- the same performance by Chromaprint fingerprint (`fpcalc`, found like the
  AcoustID one, `AUTO_TAG_FPCALC_PATH`): at its best alignment within about six
  seconds the match covers 90% of the longer track, the whole track differs in
  at most 10% of its bits, no two-second block in more than 16% (5% and 12%
  when the names differ in `feat.`, `remix`, `live`, `edit` and the like), and
  the durations are within five seconds. A duet over the album's backing track
  is another performance, and a noisy rip of the same album is not. Without
  `fpcalc` nothing is flagged by fingerprint.

A new release is compared with the releases of other downloads that wait as
**Ready to import**, and with the library albums listed for the same artist.
The copy that stays is the better one: lossless over lossy, then more bits, a
higher sample rate and a rip log; a lossy copy never stays over a lossless one,
nor a lower-resolution FLAC over a higher one. At equal quality the copy already
in the library or already waiting stays. A better new copy takes the place of a
waiting one, which then waits as its duplicate; a library album is never
replaced this way.

With auto import off (the default) the server never moves a duplicate on its
own. The release waits on the **Staging** page as **Duplicate copy**, grouped
under the copy that stays and naming the evidence (identical files, same FLAC
audio, same performance by fingerprint, or same album and track count), and
you choose:

- **Remove duplicate** (`staging:remove-duplicate`) moves it to
  `.duplicates/<id>/<release>`. Nothing is deleted or overwritten, and the move
  is refused when the copy that stays is no longer there. **Remove the others**
  does this for every copy of a group, and **Remove all duplicates** for the
  whole page after a confirm that counts them.
- **Keep both** (`staging:keep-both`) says the server mistook a different
  recording for a copy. The release becomes **Ready to import** (imported at
  once with auto import on) and is not flagged against that copy again.
- **Keep this** (`staging:keep-this`) makes this release the copy that stays,
  when the one that stays is another release waiting in staging. The other copy
  and every copy that waited on it then wait on this one. It is refused when the
  copy that stays is a library album: replacing one is the upgrade review's job.

**Approve** is not offered on a duplicate, since it would import the copy beside
the one that stays. With auto import on, a duplicate is parked in `.duplicates`
on its own, as before.

Before `7z` or `unar` extracts anything, the service lists the archive (`7z l`,
or `lsar`, which ships with `unar` and is found beside it or through
`SOUNDROBE_LSAR_PATH`) and refuses one that holds a symbolic link, a hard link,
an absolute path or a `..` path. Such an archive fails with a message naming the
member and nothing is extracted, because the extractor would write through the
link outside the work folder.

In Compose, bind-mount the staging folder outside `/libraries`, for example
`/volume1/downloads/soundrobe-staging:/staging:rw`, and set
`SOUNDROBE_STAGING_DIR=/staging`; download clients then write to its `_inbox`
folder. With `SOUNDROBE_LIBRARY_DIR` the staging folder may instead be a
sibling of the library under the same mounted parent. The container user needs
write permission on it, and it should share a filesystem with the library so
imports are renames.

## Background tagging

The service tags unattended as well as on demand. An operator configures it from
**Settings → Background tagging** and watches the result on **Monitoring**; both
are ordinary browser pages, so nothing here needs shell access.

### Schedule

Runs are driven by a five-field crontab (`minute hour day month weekday`)
evaluated in the container's local time, so `0 0 * * *` means local midnight and
not midnight UTC. The usual forms are supported: `*`, `*/n` steps, ranges
(`9-17`), lists (`15,45`), and both `0` and `7` for Sunday. When both day fields
are restricted, a date matches if *either* matches, which is standard cron
behaviour.

The preset list is the reference product's own: every 1, 3 and 10 minutes,
hourly, every 2 hours, daily at midnight, plus a custom expression. An expression that
cannot be parsed is refused with the reason and the stored schedule is left
alone, so a typo can never leave background tagging unable to run.

The scheduler evaluates every 20 seconds and fires each slot once. A slot whose
minute has already passed still runs late rather than being dropped, but only
one missed slot is caught up per evaluation, so a service that was stopped for a
week does not start a week of backlog. A due slot is retired as it is reported;
its discovered albums are checkpointed even when another operation holds the
tagging lock, then resume without an unbounded in-memory retry. Individual
queued albums and review flags are checkpointed in `~/.soundrobe/worker.db`; provider
catalog pages and release details remain in the resumable `~/.soundrobe/cache.db`.
A restart converts an interrupted item back to pending work instead of losing it or
starting concurrent duplicate work.

### What gets tagged

By default every mounted library is covered. Adding folder paths scopes runs to
those folders, and a configured folder that no longer exists is dropped rather
than failing the run. "Only tag releases with incomplete tags" (on by default)
skips a release whose tracks all carry a title, artist and album **and** a
provider identifier, which is the same test the startup sweep always used.

Enabling "Tag music as it appears in the covered folders" makes the service tag
newly added music. Detection uses each release folder's change time, so a
watched folder does not cause a full library rescan on every tick, and a run
started this way covers only the arrivals, not the library.

Turning watching on takes a baseline first: everything already present is
recorded as known, so switching the setting on does not queue the whole library.
Consequently a release that appears in the same moment watching is enabled is
treated as pre-existing; the next scheduled run still covers it because it is
untagged, and it is never tagged twice.

### Albums already in the library

The first time Soundrobe serves a library root, it records every album folder
the root holds. Startup, scheduled, **Tag now** and watch runs leave those
albums alone, whatever **Skip fully tagged** says, and Monitoring lists them as
**Already in library**. This lets you mount a large, finished library and have
staging add to it without a retag of everything in it. An album that arrives
later, whether imported from staging or copied in, is tagged as usual, and a
release staging imports to a recorded path counts as new.

To tag one of these albums anyway, open it in the Workspace and use **Search**.
The `album:auto-tag` and `monitoring:retry-release` commands also tag a single
album they name and are not filtered; Monitoring does not offer **Retry** for an
album that is already in the library. If **Tag now** finds only recorded albums
it says so. The record is taken once per root and is never refreshed, so albums added
to a root before its first start with this version are recorded then. Renaming
an artist folder outside Soundrobe keeps its albums recorded, but renaming an
album folder is not followed: Soundrobe sees a new album and tags it.

### Renaming folders yourself

Renaming an artist folder outside Soundrobe, or moving all its albums into
another artist folder, keeps their reviews, marks and write records. The check
runs at startup, on every 20-second evaluation, when Monitoring loads and before
a run starts. Records move only when exactly one folder in the same library
holds every album recorded under the missing one and none of those albums has
records there yet. Otherwise they stay under the old name, hidden from
Monitoring's list, and are used again if the folder returns. Renaming a single
album folder is not followed. No file is changed.

An album deleted from the artist does not stop a later match, provided
Soundrobe saw the artist folder without it at one of these checks before the
rename. Its records are kept and move along with the others. If any artist
folder holds an album by the same name, the deleted one still has to match,
since it may have been moved there.

### Editing while a run works

Tag edits in the browser keep working while a run works through the library.
These are tag saves, **More tags**, renaming a file, and setting, removing or
downloading a cover. The one exception is the album the run is working on at
that moment, including its disc folders. A save to that album is refused with
"this album is being auto-tagged; try again when it finishes", and nothing in it
is written. If the run reaches an album while a save is writing to it, the run
waits for the save to finish and then reads the saved tags.

Every other change waits for the run to end: settings, deleting from the
library, Monitoring actions such as setting an album artist or moving folders,
and assistant commands. They are refused with "another auto-tag operation is
already running; try again when it finishes".

### Observing it

`~/.soundrobe/background-tagging.json` holds the settings and last 50 runs, while
`~/.soundrobe/worker.db` holds resumable album checkpoints and review flags.
Together they are the durable record of background tagging. **Monitoring** is the single
page for all of it: a strip of counts that stays visible, over three tabs — Overview,
Releases and Logs. **Running now** on Overview lists each run in progress with a
**Cancel** button; albums the run has already written keep their tags. **Edit schedule**
opens the schedule under Settings → Automation.

The page refreshes itself every 30 seconds while it is open. **Auto refresh** in the
header changes that to 15 seconds, 1 minute, 5 minutes or off, and the browser remembers
the choice. An automatic refresh changes only the numbers that moved; **Refresh** says
"Refreshing…" only when you press it.

The strip is the overview and every count in it is a way in: clicking *Needs review 5*
opens the Releases tab filtered to those five albums, and each row has an **Open**
button that loads that album into the Workspace. Monitoring reports the problem and
takes you to where it is fixed; after checking the tags, either surface can
acknowledge the review so the durable flag clears.

The **Releases** tab filters by tagging state and searches by path, and pages in 50 at
a time so a library of thousands does not have to render at once. The **Logs** tab
follows the selected file while you watch it, filters by level with counts, and
searches lines.

Times are shown in the browser's timezone and labelled as such; the schedule itself
runs in the service's local time. The run history is the last 50 runs, which the page
says rather than leaving you to discover it.

Its log source selector covers two files in the service data directory:

| Source | File | Contents |
| --- | --- | --- |
| Application log | `soundrobe.log` (renamed from `auto-tagger.log` on first start) | What the service process did, including each scheduled start. |
| Auto-tag trace | `auto-tag-debug-YYYY-MM-DD.log` | Verbose per-release tracing, written only while debug logging is on. |

A source with no file yet reports that plainly instead of showing an empty log.
Provider outages, rate-limit exhaustion, and incomplete artist catalogs remain
explicit deferred outcomes; they do not become guessed misses or trigger the AI
fallback. A model-only album proposal goes to **Needs review** before any of its
tags are written. That flag is stored in `~/.soundrobe/worker.db`, survives a
restart, and disappears only after the operator presses **Mark done**.
Background tagging is on by default because the service already swept mounted
libraries at startup before it was configurable; turning it off is one switch in
Settings.

### Changing settings

Settings is grouped by the question you arrive with — Metadata sources, Tag writing,
Lyrics, Automation, Assistant, System — with navigation between the groups.

A toggle or a dropdown applies immediately and confirms itself next to the field;
that confirmation expires, so it can never be read as confirming a value that has
since changed. A free-text value — the lyrics service URL, a custom crontab — is held
as a draft with **Save** and **Cancel** and an unsaved-changes warning, because a
half-typed value is not yet a decision.

Anything the service refuses is reported at the field that caused it, which is marked
invalid and focused. Covered folders are checked against the served libraries before
they are accepted: a folder outside every library root could never be read, so it is
refused with the reason instead of being stored and silently never tagged.

### Searching for a release

Search opens for the album in the Workspace and names it. It leads with the release
closest to that album's own track count rather than the provider's order, because the
provider's order is not the album in hand: for a ten-track album the first result was a
twenty-six-track edition that matched none of the ten files, while the ten-track edition
matched all ten. Choosing an order yourself stops the page choosing for you.

Results are rows you compare — year, track count, country and format each have a place —
the whole row is the target, and arrow keys move between rows. Filtering or sorting
returns to the first page, so narrowing a long list cannot leave you looking at nothing.

Nothing is written until you confirm the mapping, and the mapping shows the track total
it will write so a wrong one is visible before it lands.

`Enter` in a query field runs the search.

### Reviewing what tagging could not place

A run that cannot apply an authoritative match leaves the album flagged rather
than guessing, and the Workspace is where those albums are meant to be fixed.
It names them above the file table and marks them `Review` in the folder tree,
both keyed by the service's own per-release classification, so the list is
whatever the last run or startup survey actually decided — the browser infers
nothing from tag contents.

The flag reflects that classification, not a promise that the album is still
broken: an album repaired by hand keeps its flag until the service classifies it
again, and a restart re-derives the list from a fresh startup survey. The
Monitoring page shows every classification, including the failures that the
review list deliberately leaves out, because a failed release is a problem to
retry rather than a tagging decision for a person.

Three tools act on whichever album is open, and all of them write through the
same Rust writer as the rest of the app:

| Tool | Scope | What it does | What it will not do |
| --- | --- | --- | --- |
| Search | The open album | Narrows a query by artist, album, year, country, format, catalog number and barcode; filters, sorts and pages the results; loads per-release track counts on request; then maps each local file to a provider track, including its track total. | Write before the mapping step is confirmed, or write a file left unmapped. |
| Number | Every track in the open album | Writes sequential track numbers and a track total using one of eight ordering rules. | Touch files outside the album. |
| Convert | The selection, or the whole album when nothing is selected | Rewrites tags from file names, one tag from another, or file names from tags, using presets. | Run a pattern whose result equals the value already stored, or rename onto a file that already exists. |

Two details are worth knowing because they are the difference between a tool
that is safe to point at a library and one that is not:

- **Per-file failures are reported, not summarised away.** The writers return
  successes and failures together, so a partly completed run says which files it
  did not change instead of reporting success for the batch.
- **The mapping step is editable.** Each row pairs one local file with one
  provider track, and either side can be changed: re-point a file, edit the
  title, artist, track or disc number that will be written, or set the file to
  "Do not update" to leave it alone. Only the mapped files are written, and
  pointing two files at the same provider track is flagged before you apply.


### Field review for an auto-tag task

`album:auto-tag` accepts an optional `fieldReview` object. The same option is
available as the second argument to `DesktopAPI.autoTagAlbum`. This mode uses
reviewed observations from the caller. An ordinary auto-tag request uses the provider and assistant resolver first.
If the album still needs review and no file has been written, it can gather
file-bound observations from matched tracklists and fill corroborated missing fields.
Album conflicts, cleared fields, and uncertain release years remain held.
Supplemental Apple catalog search runs only when remote lookup is enabled.
The same recording may occur on different media or editions. Automatic disc
number review requires an audio medium tied to a captured release ID, as well
as corroborated positions. Its diagnostics retain candidate disc values when
the file has no verified medium. Year evidence comes from a matching release
ID and still requires independent corroboration.

For a spoken interlude omitted from a corroborated alternate digital program,
ordinary auto-tag can compare a public retailer preview locally. The collector
uses complete tracklists from two catalogs and existing neighboring positions.
It checks the captured issue title, year and medium against the program and
holds a field when an alternate title or tracklist could change its value.
It fills supported position and issue-year fields and retains existing credits.

For an already tagged album, a provider match that supplies none of the missing
fields enters field review before any tag, lyric, or artwork write. A complete
single-medium release family can support a shared disc number without identifying
an exact issue. A radio-edit single can contribute missing artist and position
fields when two complete catalogs, a matching preview, and local B-side evidence
agree. Conflicting issue years stay in review.

The field review request defaults to preview. Supply `observations` as an array
of objects with `fileName`, `inputSha256`, `field`, `value`, `authority`, `source`
and `scope`. The filename is relative to the selected album. Each SHA-256 is
the full digest of that physical file at review time. Use `releaseProgram` for
year, track number, disc number and album artist. Use `recording` for genre.
Authorities are reviewed by the caller. The native task checks that distinct
authorities and source identifiers agree with each other.

The task result contains `fieldReview` decisions with the filename, field,
status, reason, proposed value and sources. To apply reviewed proposals, submit
their observations again with `apply: true`. All source and missing-field
checks run again. Recheck the new task result for `applied`, `held` and
`write_failed`. Applies use the normal library authority and write queue.
