# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

- The **Artists** list in the browser workspace can now change the library on disk. **Add artist** makes a new artist folder, also in an empty library. Dragging an album onto another artist moves its folder there, together with its unsaved edits, and dragging it back undoes it. Tags are not changed by a move, so change **Album artist** yourself if it should name the new artist. An album is never merged into or written over another of the same name, and an artist left without albums is kept.
- **Refresh** in the browser workspace now re-reads the artists and albums as well as the open folder, so albums that were added, renamed or moved on disk show up in the list. Expanded artists, the open album, its selection and unsaved edits are kept. If the open album or artist was moved or removed, it is closed and a message says so. Before, **Refresh** re-read only the open folder, and a moved album then read "This folder has no music".
- On a phone the browser workspace now keeps what you are working on in view. Choosing an album closes the artist list and shows its first track; tapping a track, **Prev**, **Next** and the footer's counts of unsaved files keep the whole row above the editor. With nothing selected the editor no longer covers the table, the navigation labels stay on one line, the artist search box is full height again, and touch screens are no longer told to Shift-click or press ⌘S.
- On a small laptop the browser workspace now keeps the tracks in view while you edit them. In a window at most 820px high the tag editor moves beside the table from a narrower width, so a 1366x768 or 1280x720 screen shows five tracks where it showed one row or none. **Prev**, **Next**, Alt+Up/Down and **Deselect the hidden tracks** scroll the table to the selected track, and the editor's **Save** row stays on screen without covering the field you are in. Double-clicking a cell now scrolls the editor to its field, which could stay hidden below the screen.
- Editing several tracks in the browser workspace now says what it reaches. When a filter or **Needs attention** hides some of the selected rows, the editor says how many and offers to deselect them; the row menu, **More tags** and the delete prompt state the same count. Emptying a field now says, under that field and before you save, that **Save** will remove the tag and from how many files. The line "Blank fields stay as they are", which was not true of a field the files share, now reads "Only the fields you change are written."
- The browser workspace's track table now shows what you typed before you save it. An unsaved value is written in italic behind a pencil, a value that **Save** would remove is struck through, and the row says **Unsaved**; point at it to see which tags changed or why a save failed, and at a value to see what the file holds. Rows keep their places, and sorting, filters and **Needs attention** go on reading the files until you save. A long title now wraps onto a second line in its row, saved or not, and to three lines at the top of the editor, which says **Missing title** instead of showing the file name. Rows are announced by title and file name.
- The browser workspace now shows missing tags where you look for them. A blank title, artist, album, year or genre reads **Missing** in its cell, and a track without a title reads **Missing title** above its file name. With **Needs attention** on, a line says why files are listed, such as "6 missing genre, 2 missing year, 1 missing title". With several tracks selected, a field that some of them lack stays marked and says on how many, and the editor's footer names what is missing, titles included. Sorting and filters still treat these cells as empty.
- The tag editor's footer in the browser workspace now says which files it means. Unsaved files outside the selection are counted on their own line, which names every other album, and each count selects those files or opens that album. **Cancel** acts on the selected files only, and **Discard all unsaved** asks before dropping everything. A saved or failed message names the files it is about: saving a file that is not selected says so, and a failed save stays findable and can be retried after you move on. A file that has left the disk is reported, with a way to discard its changes, and **Save** no longer counts it.
- The browser workspace no longer throws away unsaved tag edits. They are kept when you open another album, artist or library, or when Monitoring opens an album, and **Save** writes them all. The browser warns before a reload or closed tab would lose them, **Cancel** reverts only the selected files, and deleting files says when unsaved changes go with them. Renaming files with **Convert** keeps their edits, and a file that has since left the disk no longer stops the others from being saved. A "saved" message now goes when you open another folder or change the selection, and a failed save is no longer reported once its edits are gone.
- **Album artist** in the browser workspace is now a list, like **Artist**: every name the file lists has its own chip that can be renamed, removed or added. The album artist credit is then written as those names joined with " & ", by the editor and by **More tags** alike. Before, the editor showed one text box, editing it left any further name in place, and **More tags** wrote only the first name as the credit. **Album** now spans the editor panel too.
- **Convert** in the browser workspace now opens on the file-name preset that fits the files, such as **Track - Title** for `01 - So What.flac`. Before, it always opened on **Track Title**, which gave such a file the title "- So What". Before you press **Convert**, it also says how many files do not fit the pattern and will not be changed, and how many would get a value that starts with a separator such as "-" or "_"; the button counts only the files that fit. Converting a new **Album artist** now replaces the list of album artists too, so an MP3, WAV or M4A file no longer keeps the old names beside the new one.
- A column's filter box in the track table now stays open while you type. It follows its funnel button when the list or the page scrolls, and closes only once you scroll the button out of view or behind the tag editor. Before, filtering a scrolled list closed the box after the first letter.
- The browser workspace's track table now gives the columns different widths again, as intended: Track is the widest and Year among the narrowest, so much more of each title shows. Before, every column you had not resized was as wide as the others.
- The desktop app now needs macOS 13.3 or later. Before, it named no minimum and also opened on older systems. Its new styling library needs the web view that came with macOS 13.3. It looks the same as before. The web service is not affected.

## [0.1.12] - 2026-12-24

This is the first version published as a container image, `ghcr.io/ydeng11/soundrobe`.

- Running Soundrobe from its source code now means running the web service: `just dev <library>` serves one library in the browser with live reload, and `just build`, `just test` and `just check` cover the service only. The desktop app's commands start with `desktop-`, such as `just desktop-dev` and `just desktop-dist mac`.
- The browser workspace is a smaller download: about 40% less script and half the styles, because it no longer carries the desktop app's code. Nothing looks or works differently.
- Settings changes, deleting from the library, Monitoring actions and assistant commands made in the browser now wait for automatic tagging to finish, and are refused with "another auto-tag operation is already running; try again when it finishes". The server meant to hold them back already, but never recognised the command names the browser sends, so they could run beside a tagging run and write the same release. The same applies under the other long operations (audit, organizer, lyrics, assistant): browser tag saves are refused while one of those runs.
- Tag edits in the browser now work during automatic tagging on every album except the one the run is working on at that moment. Saving that album is refused with "this album is being auto-tagged; try again when it finishes", and nothing in it is written. A run that reaches an album while a browser save is writing to it waits for the save, then reads the saved tags. Before, nothing kept a browser save and the run from writing the same album at the same time. This covers tag saves, **More tags**, file renames, and cover changes.
- **Convert → tags to file name** keeps a tag that contains "/" or "\\" inside one file name, writing it as "_" (for example "AC_DC Live.flac"). Before, a title such as "AC/DC Live" moved the file into a new folder named after the part before the slash.
- **Number tracks** now numbers each disc from 1. Tracks are grouped by their disc number when every track has one, and otherwise by folder (`CD1`, `CD2`). Before, numbering an album with disc folders ran one sequence across all discs, so the first track of disc 2 became track 2.
- **More tags** writes other tags back under the name the file already uses, such as `MusicBrainz Album Type` or `replaygain_track_gain`, instead of rewriting every name in capitals when one tag is edited. Taggers that match ID3 TXXX names exactly see them again.
- When **More tags** cannot read a file's other tags, it now says they cannot be changed and offers only the standard fields. Before, adding a tag after such a failure saved a list without the unread tags, which deleted them (MusicBrainz and Discogs IDs, ReplayGain, labels and comments).
- Deleting an album or artist from the Artists tree no longer throws away unsaved edits in the album you have open.
- **Edit tags** in Monitoring now asks before Escape or the close button discards unsaved edits, as **More tags** already did.
- Ctrl/Cmd+S on Monitoring, Staging or Settings no longer saves unsaved workspace edits you cannot see.
- An album you **Mark done**, or a staging release that changes state, no longer reappears in its old state when a refresh that started earlier answers late.
- **Test connection** for AI fallback no longer sends the saved API key to an endpoint typed in the form but not saved. Enter the key again to test a different endpoint.
- Changing the AI endpoint (the provider or base URL that requests go to) now clears the saved API key, and Settings in the browser workspace asks you to enter the key again. Before, the saved key went to whichever endpoint was saved next, even one set from the browser, which never shows the key. Saving an unchanged endpoint keeps the key, including a new provider and base URL that still send requests to the same address. The desktop assistant also stops using the old key once the endpoint changes, including a change made from the browser workspace. A new key entered in Settings, on the desktop or in the browser workspace, is saved in the same step as the endpoint shown beside it, so it is stored for that endpoint even if another window changes the endpoint at the same moment. While the key comes from the `LLM_API_KEY` environment variable, Settings can move the endpoint only together with a key entered for the new endpoint. Settings cannot change a provider or base URL set by `LLM_PROVIDER` or `LLM_BASE_URL`; Settings says so, and the value must be changed where the variable is set. An empty `LLM_API_KEY`, `LLM_PROVIDER` or `LLM_BASE_URL` now counts as unset, so it neither blocks the change nor hides the saved value. If you set `LLM_BASE_URL=` empty to override a base URL saved in Settings, clear that base URL in Settings instead.
- The saved AI API key is now only sent to the endpoint it was saved for. `config.yaml` records that endpoint as `llm_api_key_base_url` beside the key. If the endpoint changes any other way, such as by editing `config.yaml` or by removing an `LLM_PROVIDER` or `LLM_BASE_URL` override, AI features treat the key as missing until you enter it again. A key saved by an earlier version counts as saved for the provider and base URL saved beside it in `config.yaml`, and the next change to any setting records that endpoint. If `LLM_PROVIDER` or `LLM_BASE_URL` points somewhere else, enter the key again in Settings.
- A key in `LLM_API_KEY` is now only sent to the endpoint that `LLM_PROVIDER` and `LLM_BASE_URL` name, or to OpenRouter when neither is set. Before, it went to whatever endpoint `config.yaml` named, including one saved from the browser workspace through a server that shares the `~/.soundrobe` folder. When `config.yaml` names another endpoint, a key saved in Settings for that endpoint is used instead; without one, AI features report no key and the log says that `LLM_API_KEY` is not used. If you set `LLM_API_KEY` and chose the provider in Settings, set `LLM_PROVIDER` (and `LLM_BASE_URL` for a custom endpoint) beside it, or return Settings to the endpoint the key is for. Leading and trailing spaces in `LLM_API_KEY` are now ignored.
- Audit AI checks now go to the AI provider and base URL saved in Settings. Before, they always went to OpenRouter, sending it a key saved for OpenAI, Anthropic or a custom endpoint.
- A setting value can no longer contain a line break (which could add a second, unrelated line to `config.yaml`), and a saved value containing a double quote now reads back unchanged.
- Saving a setting now replaces `config.yaml` in one step. A crash, a killed process or a full disk during a save leaves the previous settings in place, and an app or server sharing the folder never reads a half-written file. Before, the file was emptied and then written, so an interrupted save could lose the saved AI key or the endpoint it is bound to. The new text is first written to a hidden file in the same folder, such as `.config.yaml.<id>.tmp`, and then renamed over `config.yaml`, so a save now needs write permission on that folder. A hidden file left behind by a crash can be deleted. A `config.yaml` that is a symbolic link, for example into a dotfiles folder, stays a link: the file it points to is replaced in its own folder, and that folder is created if it is missing (before, such a save failed). The file keeps its permission bits, so an existing `config.yaml` that others can read stays readable to them; only a `config.yaml` that Soundrobe creates is readable by its owner alone. A read-only `config.yaml` is still refused. Because the file is replaced rather than rewritten, hard links to it, a different owner or group, and extended attributes or ACLs on it are not kept.
- A setting is no longer saved over a `config.yaml` that Soundrobe cannot read, such as one holding text in an encoding other than UTF-8 (GBK or Latin-1, say) or one that can be written but not read. The save now fails and the file is left as it was. Before, the file was taken as empty, so the save kept only the new setting and dropped the saved AI key and the endpoint it is bound to.
- Artist aliases that audit and auto-tag learn are no longer lost when `artist-aliases.json` cannot be read or parsed, for example after a hand edit left a stray comma or the file was saved in an encoding other than UTF-8. Learning a new alias now fails, the log says why, and the file is left as it was; an empty file still counts as holding no aliases. Before, such a file was taken as empty, so the next learned alias replaced every saved one. The file is also now replaced in one step, as `config.yaml` is, so a crash during a save leaves the saved aliases in place, and a second save running at the same moment never reads it half-written. Saving it now needs write permission on its folder; a symbolic link stays a link and the file keeps its permission bits, but hard links, a different owner or group, and extended attributes or ACLs are not kept.
- The desktop window's saved size and position (`window-state.json`) are now replaced in one step, as `config.yaml` is, so a crash or a quit during a save no longer leaves an empty file that opens the next window at the default size. The same notes about folder permission, links and permission bits apply.
- The server's background-tagging settings and run history (`background-tagging.json`) and its staging ledger (`staging.json`) are saved the same way. Two processes sharing the data folder, such as the desktop app and a server, no longer fail each other's saves with "No such file or directory"; a failed save no longer leaves `background-tagging.json.tmp` or `staging.json.tmp` behind; the file is flushed to disk before it replaces the old one; a symbolic link stays a link; and the file keeps its permission bits.
- A `background-tagging.json` that cannot be parsed, including one holding text that is not UTF-8, is now moved aside to `background-tagging.corrupt-<time>` when the server starts, and the log names both files. One the server cannot read at all, for example because a network volume returned an error at startup, is left where it is: the server refuses to save settings or record runs over it until it restarts, and logs why. In both cases the server starts with background tagging off, so a nightly sweep that the operator had turned off does not run over every library; turn it on again in Settings once the file is dealt with. A missing file still starts with the usual defaults (background tagging on, nightly). A background-tagging settings change that cannot be saved no longer takes effect anyway; before, it applied until the next restart despite the error. Before, the next settings change or finished run overwrote the file either way, losing the schedule, folders and run history it held. When the file is a symbolic link, the file it points to is the one moved aside, in its own folder, and the link stays.
- A staging ledger (`staging.json`) that the server cannot read, for example because of its permissions or a network volume error, is now left where it is, and staging is paused until the server restarts and can read it: the Staging page lists what waits in the staging folder, but nothing is prepared, imported or moved. Before, the server started with an empty ledger and its first save overwrote the unread one. A ledger that cannot be parsed is still moved aside. Ledgers set aside are now named like `staging.corrupt-20261222T101500.123456789Z`, with no `:`, instead of `staging.corrupt-2026-12-22T10:15:00.123456789Z`; a linked ledger is set aside in its own folder and the link stays.
- When Soundrobe has to reset one of its own files, or cannot use one, it now says so where it matters instead of only in the log. Monitoring tells you when the background-tagging settings were reset or cannot be read (tagging is then off) and when learned artist names are not being saved; Staging tells you when the list of staged releases was reset or cannot be read; Settings and Monitoring tell you when `config.yaml` cannot be read, in which case Soundrobe runs on default settings and cannot save changes to them; the desktop app tells you about `config.yaml` and learned artist names. Each message names the file and what to do. One about a reset can be dismissed in the browser you use; one about a file that cannot be used stays until it can.
- Releases waiting in staging no longer disappear from the Staging page when the staging ledger is reset. Everything found in the staging folder, including interrupted downloads and releases with no known artist, is listed again as **Needs a check**, and nothing is imported, moved or deleted on its own. **Check again**, or **Check all again**, looks at a release as at a new download (damaged audio, copies, duplicates of what the library or staging holds) before it can be approved. One that passes waits for your approval, even when the server imports clean releases automatically.
- Saving an MP3 or WAV file that has lyrics no longer deletes tags that ID3v2.3 cannot hold: sort names (artist, album, title), mood, disc subtitle, produced notice, release and encoding dates, and volume adjustment. It also no longer cuts the original release date to its year or files musicians under producers. Soundrobe saves files with lyrics as ID3v2.3 because some older players read lyrics only from it; a file that holds one of these tags is now saved as ID3v2.4 instead. Tags an earlier save deleted do not come back.
- MP3 and WAV files whose tag holds a date that does not exist, such as 1999-13-45, or an ID3v2.3 day and month written the wrong way round, can be saved again. The year now shows, and a save keeps the part that is a date (1999). Before, the year read as empty in an MP3, every save of a file without lyrics failed, and a save of a file with lyrics deleted the date.
- A Monkey's Audio (APE) file saved by an earlier version, with several album artists together in `ALBUM ARTIST`, now shows all of them. Before, only the first showed, and saving the album artists again dropped the others. The browser's album view now also shows every artist of such a file.
- **Retry** on a staged release that failed to import from the place where it waits now tries it again. Before, the release dropped off the Staging page and its folder stayed behind.
- Cover Art Archive images are now downloaded over HTTPS. The archive lists `http://` image links, so cover bytes were fetched unencrypted.
- MusicBrainz lookups made while researching single releases now identify Soundrobe with its project URL, as MusicBrainz requires.
- Staging on the Linux server image now repairs a FLAC whose only damage is stray bytes after its audio, keeping the original in `_originals`, and reports a truncated or mid-stream-damaged track as "stops at N% of its audio". Before, the image's `flac` 1.4 worded its errors differently from the `flac` 1.5 Soundrobe was tested with, so both kinds of track held their release as "cannot be decoded" and stray bytes were never repaired. A track whose audio does not match its stored MD5 is still held as "cannot be decoded".
- Security updates to bundled libraries: SQLite 3.55 (before 3.54, a crafted database and write-ahead-log pair could return stale memory), the ZIP reader the desktop updater uses, TLS (rustls, root certificates), JSON parsing, URL parsing, the async runtime, zstd, and the development server and build tools.
- Text read from a web page now keeps the whole symbol when the page writes a rare one by its HTML name, such as `&NotEqualTilde;`. Before, the second half of about 90 two-part symbols was dropped.
- HTTPS certificates of metadata, cover, lyrics and AI providers are now checked against the certificate authorities installed on the computer, instead of a list built into Soundrobe. A network that inspects HTTPS with its own authority now works once the system trusts that authority. The server image already installs the system authorities (`ca-certificates`); a custom image without them can no longer reach the providers.
- MP3 and WAV files whose ID3v2.3 tag holds a full date in the year field (such as 1999-03-02) now show their year. This includes files Soundrobe saved itself with lyrics, which use ID3v2.3. Before, the year read as empty, and the next save of any other tag deleted it. A save now keeps the date, in ID3v2.3's separate year and day-and-month fields.
- Saving a full date such as 1999-03-02 to an MP3 or WAV file that has lyrics (which Soundrobe saves as ID3v2.3) now stores the year as ID3v2.3 defines it: 1999 in the year field and the day and month (0203) in their own field. Before, the whole date went in the year field, which ID3v2.3 limits to four digits, so a player that reads that field as written showed "1999-03-02" or no year, and the next Soundrobe save changed the file again.
- Saving a new year or date to an MP3 or WAV file whose ID3v2.3 tag also holds a time of day now removes that time. Before, the old time stayed, and players such as ffprobe joined it to the new date, showing 2001-05-06 10:30 for a date saved as 2001-05-06.
- Saving a date that has the same year as the stored one, such as 1999-03-02 over 1999 or 1999 over 1999-03-02, now changes the file in every format. Before, the save reported success but most files kept the old date, because only the years were compared. Saving the date a file already holds still leaves it untouched.
- Saving a year and month without a day, such as 1999-03, to an MP3 or WAV file that has lyrics now keeps the month. ID3v2.3, which Soundrobe otherwise uses for files with lyrics, cannot hold a month without a day, so such a file is saved as ID3v2.4. Before, the month was lost.
- Saving a new date to an MP3 or WAV file now also removes ID3v2.3's free-text recording dates (such as "4th-7th June"), which described the old date. Saving a new date to a FLAC, OGG, Opus or APE file, or clearing it, now also removes a date another tagger stored as `YEAR`.
- An MP3 or WAV file now refuses a date its tag cannot hold, such as 1999-13-45, and says which forms work. Before, such a save could report success while the year disappeared, and later saves of that file failed.
- Auto-tag and album search no longer shorten a full date to its year when the release they apply has that same year, and no longer save the year "0" that Discogs sends when it does not know one.
- Auto-tag now repairs the artist list of Monkey's Audio (APE) files, as it does for other formats, when the file lists a joined credit such as "Lead feat. Guest" as one artist. An APE file saved by an earlier version, with the credit and the names together in `ARTIST`, now shows only the names in its artist list.
- Saving a FLAC, OGG or Opus file no longer reorders the tags it leaves alone. Before, a save could swap a track's remixers, so the second one was listed first, and the next save could change the order again.
- Editing a track's artists in the browser editor, in the Artist field or in More tags, now also updates the Artist tag that other players such as Navidrome show. Before, only the artist list changed, so other players kept showing the old artist on FLAC, OGG, Opus, MP3 and APE files. One artist is saved as the Artist tag as it is; several are joined with " & ", such as "The Killers & Toni Halliday"; removing every artist clears it.
- Saving a Monkey's Audio (APE) file now keeps the artist credit, such as "Lead Artist feat. Guest", as the only value of `ARTIST` and stores the artist and album artist lists in their own `ARTISTS` and `ALBUMARTISTS` items, as FLAC, OGG and Opus files do. Before, the credit and the names were saved together in `ARTIST`, so Soundrobe read the credit back as one more artist and Navidrome listed it as an artist of its own. Also, saving only the artist list replaced the credit, and every album artist after the first was lost. APE files saved before this change read as they did until their artists are saved again. That save leaves only the credit in `ARTIST` and `ALBUM ARTIST`, including on files whose artist lists already read correctly, so Navidrome stops listing the credit as an extra artist.
- Changing only the track or disc number of a Monkey's Audio (APE) file now keeps its total, and changing only the total now saves it. APE stores both in one field (such as `3/12`); before, saving a new number deleted the total, and saving only a total did nothing.
- Track and disc totals now show for a FLAC file that holds no audio frames, and for an OGG Vorbis file Soundrobe can only partly read, when the totals are stored as their own tags: `TRACKTOTAL` and `DISCTOTAL` (as Soundrobe saves them), or `TOTALTRACKS` and `TOTALDISCS`. Before, both totals read as empty, even right after Soundrobe saved them, while other players showed them.
- When a file cannot be read, the error now names its format before the reason, for example "failed to parse Flac file: file missing "fLaC" stream marker". A few reasons are worded differently, such as "failed to fill whole buffer" for a FLAC cut short.
- Supervised offline mock replays on a heavily loaded Mac no longer end `incomplete`, with receiver exit code 78, after stopping their payload. The process that stops the payload's group could still be running 100 ms after sending the stop signal, and it then exited as though the signal had failed.
- Supervised offline mock replays no longer end `incomplete` when the mock broker becomes ready at the moment the replay starts waiting for it. The replay could miss that moment, wait the full 20 seconds, and give up.
- Offline `--durable-mock` replays whose mock broker fails to start now stop that broker and fail with the startup error. Before, a readiness file that could not be parsed crashed the replay, and a startup timeout, mode mismatch or refused owner lease left the replay waiting on that broker, which exits only once its run ends.
- Offline `--durable-mock` replays whose mock broker cannot be launched, such as an evaluator binary without execute permission, now end `incomplete` and record the launch error in `driver-error.json`. Before, the replay crashed as soon as the launch failed and left no `driver-error.json` or `incomplete` status.
- When the payload of a supervised offline mock replay stops on an error, a native log kept as a file, such as a fault's log from `check-supervision.cjs`, now shows that error. A missing corpus file under `.amp/in/eval-dummies/` is named there. Before, the log recorded only that the payload failed. `run-supervised.cjs` discards this output, so its replays, including the `anchor-running-loss` fault, still end `incomplete` without a reason.
- Supervised offline mock replays on a heavily loaded Mac no longer end `incomplete` as they switch from preparation to execution. A supervision process that the system paused for a moment could compare the execution deadline with a time it had read before that deadline was sent, and reject it.
- The `broker-loss` and `journal-lock` faults of `check-supervision.cjs` now run in a fresh clone, without the generated inputs under `.amp/in/eval-dummies/`. The other faults that start the replay still need them.

- Monitoring's **Needs review** list can be narrowed to one reason. With **Needs review** chosen under **Releases**, a row of reasons appears beneath it, each with its count (for example **Lookup didn't finish 4**), and choosing one shows what went wrong, what usually fixes it, and one button for the whole group: **Retry all**, **Mark all done** or **Mark all as unofficial**, with the number of albums it reaches. It acts on every album that matches the reason and the search, including ones not shown on the page, and asks you to confirm first. Retry queues the albums for the next background pass; the other two change no files. One album that fails does not stop the rest, and the notice names it. Choosing another status, **Clear filters** or an Overview count returns to all reasons.
- The filter chips in Monitoring (the release states on **Releases** and the levels on **Logs**) now fill grey when the pointer is over them, like the other controls, and the count in the chip darkens with its label. Before, only the border and text changed, so a chip barely showed it could be clicked.
- Albums already in a library when Soundrobe first serves it are no longer retagged by automatic runs. The startup run, the schedule, **Tag now** and watched folders leave them alone, even with **Skip fully tagged** off, and Monitoring lists them as **Already in library**. Albums that arrive afterwards, such as staging imports, are tagged as before. Before, mounting a large existing library had every album looked up again at the next start.
- An album you **Mark done** now stays done after the server restarts or is redeployed. Before, the tagging run that starts with the server looked the album up again, reached the same verdict, and put it back under review. This happened most to albums whose lookup failed (for example when MusicBrainz was unavailable) and to albums with missing track numbers. Runs with **Skip fully tagged** now leave albums you marked done alone; tagging one album on request, or a watched folder whose files change, still runs.
- The **Artists** tree in the workspace now scrolls, so every artist and album in a large library can be reached. Before, the list was cut off at the bottom of the window.
- You can now delete from the browser workspace. Right-click an artist or album in the Artists tree (or press Shift+F10 or the Menu key on it) for **Delete artist…** or **Delete album…**; right-click one or several selected tracks for **Delete N tracks…**; and right-click a release in Monitoring for **Delete album…**. Each asks you to confirm first. Nothing is erased at once: the files move to a hidden `.soundrobe-trash` folder inside their library, and are removed for good after the number of days set in **Settings → System → Keep deleted items for (days)** (1 to 3650, 30 by default). Before, the workspace could not delete media.
- The tag panel now shows and edits every artist and genre of a track, one chip each, instead of one joined text box. Type in a chip to rename it, press × to remove it, and use the box after the chips to add more; with several tracks selected, a value only some of them carry shows how many (for example 1/3), and pressing that count gives the value to the rest. With two or more artists the first is labelled "lead". Blank and repeated values are dropped when you save.
- The track table's **Artists** and **Genres** columns now show every value when the cell has room, for example "Lead, Guest" and "Rock; Pop". Only when the text would be cut does the cell show the first value and a **+N** badge, and hovering the cell lists every value, one per line, in a tooltip styled like the rest of the workspace. Widening the column or the pane brings the full list back. Before, Artists always showed the lead with a badge, and Genres showed the stored string.
- **More tags → Add tag** now offers the desktop editor's broader tag set, grouped as Credits, Release, Track, Sort order, MusicBrainz, Discogs and ReplayGain: Barcode, Catalog number, Release type, Media, Rating, ASIN, Language, Conductor, ReplayGain and more. ID3 frames such as Publisher, Copyright and the sort-order tags appear only when every selected file is MP3 or WAV, and Vorbis-style MusicBrainz and Discogs keys only when none is. Tags read from a file now show these friendly names. Before, it offered five tags.
- Auto-tag now applies the **Tag writing** settings when it can identify only the songs, not the album edition (an AcoustID match, or recording details that agree across editions). The Chinese script setting converts the titles and artists it writes, and the cleanup setting clears the selected Comment, Description, Lyrics, Composer, Remixers and Genre tags in the same write. Album, album artist, year, track and disc numbers, compilation and release or artist IDs stay as they were, because these matches do not establish them. Monitoring lists the tags such a run cleared and kept. Before, these runs ignored both settings.
- An album marked **Review** now says why when you open it in the workspace: the reason in plain words, which tags to check, and a **Details** tooltip with the last run's evidence, such as which catalogues found no match and how confident the AI was. The tags it concerns are highlighted in the track table and the editor, each with a **Why?** tooltip, and **Mark done** closes the review from the album. The review queue's **Acknowledge review** button is renamed **Mark done** to match. **Needs attention** now counts the tracks of an album under review; it used to read 0 when no tag was blank.
- Monitoring opens in about a tenth of a second. It used to take one to five seconds, because every refresh downloaded each run's full provider evidence, tens of megabytes on a long history. Evidence now loads when you press **Show evidence** on a release in a run.
- **Running now** in Monitoring has a **Cancel** button that stops the tagging run. Albums it has already written keep their tags.
- Monitoring refreshes itself every 30 seconds instead of every 5, and **Auto refresh** in the header sets it to 15 seconds, 1 minute, 5 minutes or off. An automatic refresh no longer turns the Refresh button into "Refreshing…" or reloads the log view.
- **Tag now** says why it has nothing to do. When the covered folders hold no albums, it says no album folders were found; when every album is already fully tagged, it says so and points to **Skip fully tagged** in Settings → Automation. Both used to read "no directories are available for background tagging".
- **Edit in Settings** on Monitoring's schedule is now **Edit schedule** and opens the schedule under Settings → Automation, not the first Settings page.
- Monitoring's **Operations** tab is gone; the runs it listed are under Running now and Recent runs.
- The counts in Monitoring's side rail share one font size, so "On", "in 10h 50m" and "218" line up.
- The application log is now `soundrobe.log` in the data directory. An existing `auto-tagger.log` is renamed to it on first start, so its history stays visible in Monitoring.

- Genres that Soundrobe saves are now stored as separate values (one Vorbis comment, ID3 genre value, MP4 genre or APE value per genre), so Navidrome lists a track under each genre instead of one genre such as "Pop, Rock". The genre field shows several genres as "Pop; Rock", and providers' genre lists join the same way. Only ";" separates genres, so names like "Folk, World, & Country" stay whole. Files saved before this change keep their genre as it was until it is edited, and a save that does not touch genre leaves it alone.
- Genres suggested by the AI (AI fallback, genre fill from release notes, the album-wide genre and year guess, field research, and the tag audit) are now asked for as "Pop; Rock", so a suggestion of several genres is saved as separate genres instead of one "Pop, Rock" genre. A genre-fill suggestion that still joins genres with commas is held for review instead of being applied.
- A click on any cell of a track row now selects it and opens it in the editor, in the workspace and in the Monitoring album dialog. Before, only the file name worked and a double-click was needed, which also collapsed a multi-selection to one track. Ctrl/Cmd-click and Shift-click work from any cell, and a double-click on a cell keeps the tracks you selected while moving to that tag in the editor.
- The track table's header can now filter, sort and resize. Each column has a funnel button that keeps the rows whose cell contains the text you type, clicking a header sorts by it, and dragging the handle on a header's right edge (or Left and Right on it, double-click to reset) sets the column width, which is remembered. When the filters hide every track the table offers to clear them.
- Edit tags in Monitoring now shows the same table and editor as the workspace. Click a row to edit just that track, Ctrl/Cmd-click or Shift-click for several, and right-click a row for More tags or to select all tracks (or the disc). The Select all and Select none buttons are gone. The table shows the columns you chose in workspace settings.
- **Tag sources** is no longer a separate page. Its providers (MusicBrainz, AcoustID, Discogs, TheAudioDB) and AI fallback now sit in the **Tag sources** category of Settings, under the online-lookup and Discogs toggles, with their own Save button. The category shows **Unsaved** while credentials are being edited.
- On Monitoring, the **Next run** tile (and other text tiles such as Background tagging) now uses a smaller font and stays on one line instead of wrapping at the large count size.
- Saving an unrelated change on a FLAC, OGG or Opus file, such as a new title, no longer rewrites its track and disc numbers: "03" stays "03" and "1/2" is no longer split into a number and a total. Changing a track or disc number, or its total, still splits a stored "3/12" first, so the half you did not change is kept. A failed save of a Monkey's Audio file no longer leaves a hidden temporary file next to the track.
- Downloading a cover or artist picture when the folder's own `cover.jpg` or `artist.jpg` is already the best source no longer re-saves that file over itself, which lowered its quality and size each time. A cover made from another image or a provider is written whole, so an interrupted download no longer leaves a broken `cover.jpg`. Downloaded covers are also compressed once instead of twice.
- Saving tags keeps a track's file permissions, for example a file shared read-only with other users, instead of resetting them to the default. A save is also flushed to disk before it replaces the track, so a power cut during a save no longer risks leaving an empty file.
- Reverting an auto-tagged album, including resuming an interrupted reversal from Results after a restart, puts each restored cover and track back with the file permissions it had before the run, for example a cover readable only by its owner and group. Before, a restored file kept the permissions of the file it replaced.
- Saving tags on an MP3 or WAV that carries a custom web link (a WXXX tag, such as a Bandcamp page), especially one with lyrics, no longer turns the link into unreadable characters. A link named in other scripts, such as Japanese, stays readable too. Only a link whose name and address both use characters outside Western European text fails to save, with an error naming the link, instead of being damaged.
- Saving More tags on an MP3 or WAV no longer replaces your comment with iTunes' hidden loudness or gapless data (iTunNORM, iTunSMPB); those no longer appear as extra Comment rows. A comment with its own name, such as "ID3v1 Comment", shows as a `COMM:<name>` row that you can edit or delete. Deleting a standard tag row such as publisher (TPUB) or ISRC (TSRC) now removes it from the file instead of it coming back. Web link tags (such as WOAR) stay in their own tag instead of gaining a custom copy, and custom web links now show as `WXXX:<name>`. Rows you did not change keep their stored form, including a comment's spacing and language. Editing one comment changes only that comment, and two comments with the same name in different languages stay separate.
- Saving tags on a FLAC, OGG or Opus file no longer deletes the tags Soundrobe cannot read: a value in a text encoding other than UTF-8 (such as Latin-1 or GBK written by an old tagger), a tag name with non-ASCII characters, a line with no `=`, or an embedded picture that does not decode. They are kept exactly as stored. Setting the same tag in the editor replaces the unreadable one, and removing the cover also removes an undecodable picture. An undecodable picture in the old COVERART form is still dropped.
- Renaming a track, or undoing a rename, no longer replaces another file that already has the new name. The rename is refused with "rename target already exists" (in the web service, a conflict error) and both files stay as they were. Changing only the capitals of a file name still works.
- Saving tags on a Monkey's Audio (.ape) file made by a version older than 3.98, or with unexpected bytes between the audio and its tags, now fails with an error and leaves the file as it was. It could cut off part of the audio before. Saving files larger than 4 GB no longer cuts off their audio.
- Removing a track's embedded cover now removes only the pictures. It used to also drop MusicBrainz IDs from MP3 and WAV files and unknown tags from FLAC files, and to rename FLAC tag keys. The file is now replaced only after its audio is checked unchanged, and covers in Monkey's Audio files are found and removed. WavPack (.wv) and AIFF (.aiff, .aif) covers are removed the same way. Removing a WavPack cover now also finds one kept in the file's APE tag, which it used to report as missing, although Soundrobe still does not show that cover as embedded. Other formats Soundrobe cannot write, such as Musepack or Speex, report that cover removal is not supported.
- Saving tags on a FLAC no longer deletes its embedded cover art when the new tags no longer fit in the space the file had for them, such as after adding long lyrics or notes.
- Selecting an artist in the workspace now lists all of that artist's tracks, album by album and in track order, including tracks in disc folders such as `CD2`. It used to show "0 tracks".
- The workspace folder sidebar is now **Artists**. It lists only artists and their albums: the library row and folders inside an album, such as `Covers`, no longer appear. The breadcrumb above the track list is gone, because the tree already shows where you are.
- The workspace tracks table now leads with the track number and shows the key tags (artists, albums, album artist, year, genres) by default, and the "Tag status" column is removed; whether a file is saved shows in the editor. Column choices saved before this change are reset to the new default.
- Artist, album artist and remixer lists that Soundrobe saves in MP3 and WAV files now show as separate names in Navidrome. They used to be stored as one text such as "A;B", which Navidrome lists as one artist named "A;B". Files saved before this change keep that one-name form until their list is edited again; Soundrobe still reads them as separate names.
- Artist, album artist and remixer lists that another tagger stored as UTF-16 in an MP3 or WAV file now read as the names written, instead of garbled characters or a name with a hidden mark in front. Saving an unrelated change, such as a new title, no longer writes the garbled text back into the file.
- The extra tags editor for MP3 and WAV files shows each album artist and remixer as its own row, as it already did for artists, instead of one row such as "A;B". Saving rows that changed stores them the way the main tag editor does; rows left as they were keep the tag stored as it was.
- MP3 and WAV list tags that another tagger stored the ID3v2.4 way, with several values in one tag, now read as separate names instead of one run-together name, and an unrelated edit, such as a new title or a change to another tag in More tags, leaves them stored as they were.
- Soundrobe now reads and writes remixers as their own list, in the REMIXER tag Navidrome shows as the remixer role, instead of only in Artists. Remixers already stored by other taggers (such as Picard or Mp3tag) are read too, and are replaced rather than kept beside the new value when remixers are changed or cleared. The workspace metadata grid shows a Remixers column, tag cleanup can clear remixers, and undo restores them. Saving a track no longer repeats an artist list that another tagger stored under a differently capitalised tag name.
- The workspace editor no longer has fields for total tracks and total discs, and no longer shows a file's duration, bitrate, sample rate, format and size; the table keeps the duration. They show as "of N" beside Track and Disc and are changed by Number or Find album metadata.
- The workspace can now edit several tracks at once. Select tracks with Shift-click or Ctrl/Cmd-click and the editor shows the tags they share (artist, album artist, album, genre, year, disc), with "Mixed values" where they disagree; a field you leave alone is never written. One track shows its key tags: title, artist, album artist, album, genre, year, track and disc. Edits are kept per file while you move between tracks, Save writes them all in one go, and Cmd/Ctrl+S saves. Prev and Next, or Alt+Up and Alt+Down, step through the tracks, and Escape undoes the field you are in. The table shows each file as "Edited, not saved", "Saving…", "Saved" or "Save failed". The editor sits beside the table on a wide screen and under it on a narrower one.
- A More tags dialog holds every tag the editor does not show: artists, album artists and remixers one credit per line, composer, comment, description, lyrics for a single track, MusicBrainz and Discogs identifiers, and any other tag in the files. It lists only the tags the selected files carry, with no empty rows; Add tag adds any other, such as a composer or comment. For several files each value shows how many of them carry it; changing or removing a value touches only those files, and a new value goes to all of them. Open it from the editor, from the "+N more" chip beside a track's artist, or from the row menu. The table's artist column shows the lead artist with a "+N" count of the other credits.
- Saving More tags on an MP3 or WAV no longer copies standard tags such as the remixer (TPE4) or publisher (TPUB) into a second, custom tag of the same name; they are written back to their own tag.
- Right-click a track, press Shift+F10 or the menu key on it, or long-press it on a touch screen, to open a row menu: More tags, Find album metadata (inside an album), and Select all of the disc or all tracks. Enter or F2 on a track, or a double-click on a cell, moves to that tag in the editor.
- Edit tags on an album waiting for review in Monitoring now opens a full-size dialog on that album instead of switching to the Workspace. It lists the album's tracks beside the tag editor and starts with every track selected, so album-wide fields such as album, year and genre change in one save. Select fewer tracks to narrow the edit; fields the selected tracks disagree on show "Mixed values" and are written only if you change them, while title and track number need a single track. The More tags button opens every other tag the tracks carry, including ones the editor has no field for.
- Monitoring shows seven plain reasons instead of about forty codes for an album waiting on review: "AI guessed the tags. Check them", "Folder may be in the wrong place", "Not sure which version of the album this is", "Track details don't agree", "Couldn't find this album online", "Lookup didn't finish" and "AI isn't set up". Anything else reads "Needs a look". A Details link on each row opens a tooltip with what happened, what usually fixes it, the AI's proposed titles, what the last run found, and what each action does. Each review offers Accept (only when there is an AI suggestion or a folder fix to approve), Retry (queues that one album for the next background pass), Edit tags (opens the album) and Mark done (closes the review without changing files). The exact reason code is kept at the end of the tooltip.
- Monitoring no longer files an album with complete tags under "Needs tagging" just because no catalogue release ID is on it. Such an album shows as "Not verified" until a run confirms it or you close its review. After that it shows as "Tagged, no catalogue", and background runs no longer look it up again on every run, so they make no more AI calls for it. "Needs tagging" now means a title, artist, album, album artist or track number is missing.
- When MusicBrainz answers "busy", auto-tag now waits 2 seconds and then 8 seconds before retrying, instead of the one second MusicBrainz suggests, so short busy spells no longer put albums off until a later run.
- An album that no catalogue lists now gets an album artist. When every track credits the same lead act ("Taio Cruz" or "Taio Cruz feat. Ke$ha"), that act is the album artist; a shared credit such as "Zedd & Kesha" keeps both names. Otherwise the artist folder's name is used, spelled as the tracks credit it. Outside a library layout the album artist is left alone, and it is only written when it differs. An album artist that already names the lead act is kept, so tracks credited "Beyoncé, Cella" do not turn album artist "Beyoncé" into "Beyoncé & Cella". When the lead act is not the artist folder's artist, the album is filed under the wrong artist: Monitoring shows that the album artist disagrees with the folder, and nothing is moved.
- An album that no catalogue lists is read again by the AI, for track titles and artists only, from the file names and existing tags. At confidence 0.85 or more the titles and artists are written and the album waits in Monitoring as "AI-suggested values need review" until you mark it reviewed. Below that, nothing about the tracks is written and the proposal is held. Monitoring shows it under Resolve, with its confidence and each file's proposed title and artist, and Apply AI suggestion writes it as a confident proposal would be written and closes the review. Approval is refused when the album has since been run again or its tracks have changed. The AI never writes the album artist, year, album or provider IDs, and leaves the title and artist of a track that carries a MusicBrainz recording ID unchanged.
- Monitoring says why the AI did not tag an album: no API key is configured, the AI answer was unreadable or failed, it timed out, the run's AI billing circuit is open, or the proposal was held for low confidence. "No AI API key is configured" appears only when none is set.
- Album auto-tag recognises a MusicBrainz release when every track, in order, has the length of your file, even if notes such as "(Bonus Track)", "(Japan)" or a catalogue number keep the names from matching. Notes that may mean another recording, such as "(Inst.)", still count as a difference, and at most one title in five may differ. Such a track keeps your title and artist. Release details are written only when the year and country also agree. MusicBrainz releases are looked up again once after this update.
- An album artist taken from the artist folder is written with the spelling the track artists use, so a folder named `The killers` no longer writes "The killers" beside tracks by "The Killers". Tracks left blank because the two spellings looked like a conflict are now filled.
- Monitoring says "No catalogue release matches this album" when that is why an album waits, instead of "AI suggestion failed validation".
- The "files written" count of a background run includes files where only missing fields were filled in.
- A featured guest on a release is no longer written into the album artist. A single credited "The Killers feat. Toni Halliday" gets the album artist "The Killers"; the guest stays in the track artists. A shared credit such as "Zedd & Kesha" still names both. MusicBrainz and Discogs releases are looked up again once after this update.
- Background runs no longer fail albums with "basic album tag readback did not match the accepted mapping" when their tags were already correct.
- The web service can serve one library folder by itself: set `SOUNDROBE_LIBRARY_DIR`, or run `just web-library <folder>`. Folders beside it are not shown or tagged. It cannot be combined with `SOUNDROBE_LIBRARY_ROOT_DIR`; the service then refuses to start and says why. A staging folder works with it when it sits beside the library, not inside it or around it.
- Staging and the library now share one folder structure. A release waiting for approval sits at the path it will have in the library, `<Artist>/<Album>` or `Compilations/<Album>`, instead of an opaque `_review` folder, and approving moves it to the same relative path. A release with no artist waits in `.unsorted`. A folder you made at `<Artist>/<Album>` is never touched: a waiting release that wants the same path is named `<Album> (2)`. An artist folder is removed once its last waiting release has left and nothing else is in it. Downloads now go in the `_inbox` folder inside the staging folder, which the service creates; entries left at the top level of the staging folder are no longer picked up. The `_duplicates` and `_originals` folders are now `.duplicates` and `.originals`; releases already waiting in `_review` still list and can still be approved.
- A release that waits in staging with no artist can be given one on the Staging page: type the name and press Set artist. It moves to `<Artist>/<Album>` and is decided again like a fresh release, so it can then be approved. A damaged release with no artist can be given one too, and still waits as damaged.
- On a narrow screen the password field on the Staging page is no longer squeezed by its button.
- Staging files a compilation under `Compilations` instead of a `Various Artists` folder, the same place approved moves use. Copies are recognised whether the tags say Various Artists or VA and whichever of those folders the library album is in. Albums already under `Various Artists` stay where they are.
- Monitoring can move a wrongly filed album, under Resolve. A misspelt artist folder is renamed to the catalogue's spelling, or its albums join the correctly named folder when there is one, and a compilation moves to `Compilations`. The exact moves and every album they take along are shown first, and nothing moves until they are approved. A move is refused when anything is already in the new place or the folders have changed since the preview; folders are never merged. Review state, marks and write records follow the albums.
- When every album artist tag agrees on a name that nearly matches the artist folder, such as tags saying "Kings of Leon" in `Kings of Leone`, Resolve also offers to rename the folder to it, beside writing the folder's name into the tags.
- Renaming an artist folder outside the app, in Finder for example, no longer loses what the app knows about its albums. Reviews, marks and write records move to the new name when exactly one folder holds every album recorded under the old one and none of those albums has records there yet. Otherwise they are kept and stay hidden, and return if the folder does. An album deleted before the rename, such as a duplicate, does not stop the others from being followed if the app was running in between. No file is changed.
- An artist whose name a folder cannot hold, such as AC/DC filed as `AC_DC`, is no longer reported as a misspelt folder or an album artist conflict.
- An artist folder with an accented name, such as `Beyoncé`, is no longer reported as a misspelt folder or an album artist conflict when its tags spell the name the same way. macOS stores the accent in folder names differently from tags, and the two now compare as equal. Albums already showing these findings lose them on their next run.
- Monitoring offers fixes for an album that needs review, under Resolve. When its album artist tags disagree with the folder, one button writes the folder's artist to every track and sends the album back for tagging. An album no catalogue lists can be marked as unofficial or as stems: background tagging then leaves it alone, the list shows the mark, and the mark can be removed. Marks change no files.
- When an album waits for review because it is filed wrongly in the library, Monitoring says so and names the specifics: a misspelt or missing-article artist folder against the catalogue name, a compilation filed under an artist folder, album artist tags that disagree with the folder, or a folder whose place in the library does not say who the album artist is. The run's own reason stays on the row beside it. Nothing on disk is moved, renamed or retagged.
- Monitoring shows why each album needs review, in plain words, with the raw code on hover. Albums whose folder no longer exists are no longer listed; a line above the release list says how many are hidden. Nothing on disk is changed.
- When a catalogue match names no album artist, auto-tag credits the library's artist folder, or Various Artists under a compilation folder. It no longer writes a wrapper folder such as `Singles` or a disc folder's parent album as the album artist. When the layout gives no credit, the existing album artist is left unchanged.
- Background tagging no longer counts a release as healthy while any track lacks an album artist, so already-tagged albums with an empty album artist are picked up again.

- Album auto-tag suggests a year for review, without writing it, when a single-version or guest preview matches the file's audio, or when a distributor asset matches an instrumental. These dates identify the recording or a commercial release, not necessarily the edition you own. A year that other evidence holds as conflicting gets no such suggestion.
- Album auto-tag no longer writes a year the model chose from a programme, circulation report or catalogue occurrence. It offers that year for review. The track takes the year the album's other songs agree on only when that year matches the offered one.
- Album auto-tag can suggest a named remix’s circulation year from a verified uploader and a one-track single’s genre from an archived iTunes listing with matching artwork.

- Auto-tag continues album research when AcoustID disputes a recording. It can fill a supported album credit while the disputed recording ID stays held.

- Auto-tag can share an agreed album artist across tracks. Sharing a genre or stored year requires agreement across distinct songs. A year discovered for a particular recording stays on the matched track. For missing positions it uses filename order and disc folders after catalogue matching.

- Album auto-tag requests confidence alongside genre and year estimates, reports invalid structured responses, and discards truncated completions.
- A malformed year that album auto-tag did not ask the model for no longer discards the model's other answers, such as a requested genre.
- Auto-tag can separate joined performers using featured credits or locally supported artist identities and keep the ordered names in the performer list.
- Auto-tag research can use a cited AI Overview from a matching Google result already displayed in an explicitly connected local browser session.

- Auto-tag uses the artist folder for missing album credits in recognized library layouts. Compilation folders fall back to Various Artists when stronger album-credit evidence is unavailable.
- Auto-tag review shows AI suggestions for missing fields and highlights confidence below 70%. Unsupported suggestions remain available for review while the field on disk stays unchanged.
- Auto-tag performs metadata lookups in Soundrobe and sends the model structured requests with search tools disabled.

- Closest-edition matching keeps fields unresolved when a catalogue recording adds a guest performer or changes the order of captured credits.

- Auto-tag leaves unsupported years blank instead of accepting an unsourced model date, and explains when a year lacks supporting evidence.

- Editing unrelated MP3 tags preserves existing artist-list and custom text frame order, including unchanged frame bytes when the ID3 version and frame flags remain compatible.
- Auto-tag recognizes Discogs' numbered artist-profile suffixes when matching remix credits. A configured base model can propose exact remix-product URLs for independent validation, and missing arrangement context remains visible without hosted search.

- Album auto-tag can reuse complete catalogue evidence within the research request limit before holding an initially oversized album.

- Album-first genre fallback treats distributor catalogue classifications as track-local context, independent of edition selection, and records why a bound label still leaves a genre unresolved.

- Album auto-tag retains source programme classifications for genre estimates and keeps identical artwork from different source URLs tied to separate receipts.

- Album auto-tag prioritizes unsupported years within bounded recording research and reads mixed-encoding download notes without treating corrupted text as source evidence.
- Album auto-tag can use a source-bound individual programme date inside a mixed folder while keeping other recordings eligible for research.

- Album-first auto-tag reports full candidate coverage only when every local recording maps uniquely, while keeping partial candidates eligible for closest-edition review.

- Auto-tagging can retain complete catalogue evidence and repeated diagnostic context from multiple releases within the final research request limit.

- Auto-tagging large albums can use newly found year evidence while retaining complete catalogue details.
- Auto-tag compares bounded remix-programme evidence before estimating a version’s genre and keeps conflicting classifications visible for review.
- Ordinary album auto-tag can research an uncovered remix collaboration for a circulation-year estimate while preserving uncertain cuts and later catalogue appearances.

- Album-first auto-tag can acquire dated public dub-programme context with the configured base model, without requiring hosted web discovery.

- Auto-tag year estimates keep each track tied to its own validated source context, preserving compatible programme and recording-era alternatives while holding unsupported cross-track dates.
- Auto-tag rejects malformed genre suggestions and can recover catalog evidence for named edits, backing arrangements and shortened recordings while keeping estimates separate from exact-release facts.
- Album auto-tagging asks configured OpenRouter models for direct answers within the existing response limits.

- Improved contextual year estimates in mixed live and instrumental albums while keeping mismatched or unsupported evidence references held for review.

- Album-first auto-tag can discover an exact dated public programme for a named dub before asking the assistant to estimate a missing year. The estimate retains competing programme dates and the limitations of a mutable source.

- When a supported public remix tracklist is unavailable, auto-tag can validate an exact archived capture for a broad arrangement genre estimate, retaining the archive attribution and the original lookup failure.

- Public metadata research reports rate limits and defers remaining requests to that source during the current research batch, while keeping unverified tags held.

- Auto-tag holds malformed per-track estimates without discarding separately supported fields. Public metadata research now identifies the Soundrobe client.

- Album-first auto-tag can retain exact remix credits and independently fetched named DJ-program rows for broad arrangement genre estimates. These estimates require a same-track source reference rather than borrowing the original song genre. Compatible single-program dates can also be recovered when only the album caption names the version, while preserving existing credits and tags.

- Auto-tag can use recording-linked release programs to estimate missing dates and classifications for compatible versions, while preserving separate live and instrumental context. In mixed live and instrumental programs, estimates now require evidence for the specific track and field, so uncertain performances can stay blank.

- Ordinary auto-tag can fill missing album credit, positions, and year for a qualified digital single when the captured recording, distributor asset, and linked storefront release agree.

- Ordinary auto-tag can recover track numbers, disc numbers, and years for independently matched MP3s in a mixed-edition folder when the file, storefront, and release evidence agree.

### Added

- The web service has a staging area. Set `SOUNDROBE_STAGING_DIR` to a folder outside the music library and drop downloads in it: album folders, archives (including password-protected RAR, 7z and zip files, whose password the **Staging** page asks for and never saves), SACD ISOs, and single-file album images with a CUE or EAC track list (including an image renamed together with its CUE after ripping, while the sheet still names the old file; a ripper's placeholder names such as "Unknown Artist", "未知艺术家" or "Track01" are ignored, so such a release waits for an artist instead of importing under the placeholder). The service extracts, converts and splits them, flags a release that is a copy of one the library or the page already holds, judged by the audio (identical files, the same FLAC audio, or the same performance by fingerprint, never a partial overlap or a different version such as a duet) and by artist, album and track count, and holds each clean release on the **Staging** page as **Ready to import**. Approving it, or several at once with **Approve selected**, imports it as `<Artist>/<year> - <album>` into the library root named by `SOUNDROBE_STAGING_TARGET` (the only root by default) and queues it for background tagging. A flagged duplicate waits on the page, grouped under the copy that stays, for you to **Remove duplicate**, **Keep both** or **Keep this**, or to **Remove all duplicates** at once; nothing moves, and nothing is deleted, until you choose. Set `SOUNDROBE_STAGING_AUTO_IMPORT=true` (experimental) to import clean releases without asking, and to park the worse duplicate in `_duplicates` on its own. Uploader notices and ad files stay out of the library. Anything ambiguous waits on the new **Staging** page with the evidence behind it, such as the library copy it was compared with, where you can approve or retry it; imported and parked releases move to the page's **History**. Every FLAC is decode-checked first: a track with only stray bytes after its audio is repaired losslessly, with the original kept in `_originals`, while a truncated or undecodable track holds its release for approval instead of importing it. A release holding two copies of a track (`Song (1).flac`, `Song - Copy.flac`, or `Song.mp3` beside `Song.flac`) waits on the page instead of importing the copies as extra tracks, and **Remove copies** moves the worse copy of each pair aside. `ffmpeg`, `flac`, `7z`, `unar`, `fpcalc` (to compare audio by fingerprint) and, for ISOs, `sacd_extract` must be on the server.

- With an OpenRouter `:online` model, album-first auto-tag can research an unclassified named mix, including one named in a same-title album with complete recording credits, when provider catalogs have no compatible recording entry.

- Album-first auto-tag can use a compatible single-recording program to estimate a missing year for a credited collaboration with a blank album artist.

- Album-first auto-tag can research a missing year using bounded public reporting when a remix or cover is named in the track or a same-title album. A supported estimate retains the publication date, cited version and any difference from the stored performer credit.
- When recording-context lookups have limited capacity, album-first auto-tag gives priority to tracks whose missing year or genre still lacks compatible evidence.

- Album-first auto-tag can fit larger research requests by omitting optional catalogue properties without values, while retaining complete tracklists and field evidence.

- Album-first auto-tag can estimate a missing year and genre for a live track when complete catalogue records agree on the named programme and a compatible timed occurrence. The genre estimate uses a specific style from a release that names the track. It can use the corroborated performer credit when the album-artist tag is blank.

- Album-first auto-tag can use a barcode-linked DVD or Blu-ray chapter to estimate a missing year when the programme, performer, live arrangement and duration agree. The estimate leaves audio positions and existing tags intact.

- Album-first auto-tag can estimate a broad genre from a well-identified recording when catalogs omit its genre. MusicBrainz artist genre votes can provide additional context when the recording has a matching solo credit.

- Album-first auto-tag can use bounded web search with an OpenRouter `:online` model to research the genre of an identified recording when local catalog evidence leaves it unclassified. Research requests ask for a strict structured response. Unrequested date suggestions cannot block a valid missing-genre estimate; malformed requested values remain held and are reported explicitly.

- Album-first year estimates can use reviewed public release announcements while retaining competing source-program dates and the uncertainty about the original edition.

- Album-first estimates can use dated licensed catalog occurrences after a native preview match, with exact-version and underlying-recording context kept distinct from source-edition facts.

- Album-first research can use bounded, exact-recording catalog metadata as circulation and genre context; these estimates remain separate from verified source-edition facts.
- An unresolved per-track year can stay blank while other supported album credits and estimates proceed.

- Album-first estimates can use a uniquely compatible named distributor recording program, including sparse karaoke and solo/remix programs, while retaining their source and date interpretation.
- Album-first auto-tag can choose a supported local compilation or companion album credit and separate year estimates per track without changing existing performer credits.
- A duplicate recording with conflicting stored positions can still receive an independent year estimate when its other identity metadata and captured album years agree; the position conflict remains visible.

- Offline provider comparisons accept identical frozen provider implementations without requiring obsolete receipt-change pins; differing implementations retain the existing compatibility checks.

- Album-first year estimates can consider an explicitly dated local album note when its artist and full album title agree. The date remains an unverified claim, and the note text stays local.

- Album-first auto-tag can use a compatible distributor compilation program as research context for missing-year estimates while preserving the distinction from verified release facts.

- Auto-tag retains completed guest recordings as corroborating context when another recording still lacks a year, without changing their tags.
- Opt-in album-first year estimates support a single-track release with complete album, title, and duration context; hosted requests require a four-digit year.

- Opt-in album-first genre estimates can choose a classification already supported by the catalogs when those catalogs disagree. Receipts retain the alternatives and identify the choice as an estimate.

- Album-first genre and year estimates receive the current field-review evidence and unresolved catalog alternatives as context.

- The opt-in album-first auto-tag profile fills blank fields with provider matches, library ordering, and optional album-level estimates. Task receipts identify the origin of those fills.

- Ordinary auto-tag can verify a missing year from a captured recording and complete, corroborating digital release tracklists before escalating to the assistant.

- Ordinary auto-tag can recover track numbers and years for exact vocal MP3 assets in split distributor programs when an independent dated tracklist confirms each occurrence.

- Ordinary auto-tag can recover positions and years for source-bound archived compilations when two catalogs agree on the numbered program.

- Ordinary auto-tag can recover a named digital remix single’s year when the artwork, licensed preview, and matching Apple and Deezer product records agree.

- Ordinary auto-tag can fill the year of a named single remix when its exact Kuwo MP3 asset and artwork are corroborated by an official dated remix tracklist.

- When an AI model is configured, ordinary auto-tag can research unresolved fields with bounded provider lookups. Verified recordings start with a recording-ID browse that presents new candidates and exact comparison rows up front. Field review shows competing release positions and the evidence needed to resolve them.

- Hosted field research compares local, Discogs, and MusicBrainz durations in milliseconds, preserving fractional-second differences.

- Ordinary auto-tag can recover the track number of a source-bound collaborative single when its complete distributor program, an independent single-track promo, and a licensed preview agree.

- Ordinary auto-tag can recover an instrumental track number when the exact distributor asset, a corroborating promo tracklist, and a licensed recording preview agree.

- Ordinary auto-tag can verify a missing track number in a mixed deluxe folder from a captured guest recording ID and a positioned catalog preview. Release year and disc number remain held when the distributor asset cannot be bound.

- MusicBrainz Blu-ray tracklists retain audio when the complete tracklist marks which recordings are video.

- Auto-tag retries temporary MusicBrainz failures while acquiring complete single-medium release groups. It can reuse a recent complete inventory when current discovery confirms the same group and the tracklist request is temporarily unavailable.

- Ordinary auto-tag can recover a missing track number and release year for an exact distributor asset in a mixed deluxe folder when independent digital issue evidence and a recording preview agree.

- Ordinary auto-tag can recover missing positions and years for individually verified tracks from a sourced album when the distributor and storefront agree on the full dated program and artwork.

- Ordinary auto-tag can fill missing edition tags for a named club mix edit when the original distributor notes, artwork, exact occurrence and licensed preview agree.

- Album-content matches leave unresolved release years and disc numbers blank and preserve each file's existing release year.

- Auto-tag can recover a missing album credit and year for corroborated guest versions without assuming the track or disc position of a different release.

- Ordinary auto-tag can recover a missing release year when a complete catalog program matches the original distributor’s artwork and track list, and another storefront corroborates the year and recording.

- Ordinary auto-tag can fill a missing album artist for a named mix edit when a verified storefront preview and an independent release credit agree.

- Ordinary auto-tag can fill a missing disc number on a verified standalone digital single when the recording, linked storefront tracklist, and local release artwork match.

- Ordinary auto-tag can fill positions that agree across verified remix single programs. It can also resolve conflicting track numbers when the original distributor matches every local file to the complete digital tracklist.

- Ordinary auto-tag can recover missing positions from corroborated single-medium release families and recover radio-edit single fields when the published program, local companion metadata, and a preview match.

- Ordinary auto-tag leaves existing tags and artwork alone when a provider match supplies none of an album's remaining fields.

- Ordinary auto-tag keeps model-only album proposals in review until their fields have source evidence.

- Ordinary auto-tag can fill missing positions and issue years for edition-exclusive interludes when complete digital tracklists, existing album context, and a local preview comparison agree.

- Auto-tag can preview and apply individual missing fields backed by two reviewed sources. Each decision reports its evidence or the reason it was held. Ordinary auto-tag gathers these observations from matched provider tracklists, including Apple catalog search, when a whole-album write is unavailable.

- On macOS and Linux, libraries stay browse-only until a Soundrobe profile is nominated to write. Other profiles can browse, and interrupted writes and album reversals stay tied to the nominated profile.
- An interrupted album reversal can be resumed from Results after restart, with original files and artwork restored from a durable recovery manifest.

- Interrupted auto-tag writes can be resolved per file by keeping the reviewed current contents. The recovery backup remains available.

- Auto-tag Results highlights assisted fields on the exact tracks that changed and keeps pending reviews across restarts. Startup verifies recorded writes without rewriting audio and holds auto-tagging for albums with unresolved writes.

- Offline auto-tag replay can compare frozen baseline and candidate builds on the same reviewed selection across three metadata profiles and cold/warm caches. A small safety selection covers multi-track mappings, sibling versions, and unsupported remaster claims that must not write. Compact reports retain improvements, regressions, wrong matches, abstentions, missing fixtures, skips, and process failures, with separate metadata-readback and write-safety checks. Incomplete physical exports cannot pass no-write controls. Malformed ancillary fields, including skip status, retain incomplete reports. Unavailable readback does not imply a wrong match. Failed partial writes still report independently observed wrong content and excluded release IDs without counting unchanged bad input tags as new wrong matches. Hosted and model calls remain disabled.
- Owner-authorized offline evaluations can complete supervised preparation, tagging, readback and scoring with disposable keys and fake credentials. A withheld answer can complete an observation without accepting a tag; a disconnected response remains incomplete. Completion requires observed receiver exit, and independent auditing rejects non-public source substitutions before reading them. Hosted calls remain disabled, and scripted results receive no real-model quality credit.
- Offline owner-signing controls bind approvals to the current frozen evaluation and independently pinned owner key. A separate signature audit checks the checkpoint and signed scope without claiming human presence, completed execution or model quality. Disposable-key offline checkpoint signing requires explicit signed execution intent; automatic hosted signing and hosted calls remain disabled.
- Native-prepared evaluation controls can load owner-only bootstrap and signed approval files without exposing signing material or reading credentials before admission. Public fixture signing and mock success validation reject native-prepared runs; hosted calls remain disabled even after approval.
- Offline supervised evaluations can bind a different public response to native HTTP, worker provenance, media readback and independent scoring checks. A native approval-verifier file check rejects known fixture keys without provisioning real approval trust or enabling hosted calls.
- Offline hosted-transport controls exercise a single bounded HTTP attempt and independently audit accepted, withheld and rejected response receipts without retaining raw replies in general logs. Explicit native-loopback rehearsals can carry these receipts through supervised workers, readback and mock scoring. Live dispatch remains disabled, and these controls do not establish real-model quality or billing safety.
- Disabled hosted-evaluation rehearsals can carry separate test approval trust, public settings and text-price evidence through native bootstrap, owner-only fake credential files, workers, readback and scoring. Offline audits distinguish injected native responses from fixture wire arrivals; the launcher still cannot activate live calls.
- Offline broker rehearsals can bind a prepared DeepSeek request to separate test approval trust, reject changed input or response identity, and retain exact bounded response receipts. Reopening without the native verifier cannot restore authority; live calls remain disabled.
- File-only model-evaluation preflight preserves the configured DeepSeek alias, checks supplied public hosting metadata and exports a credential-free native request plan. Reports distinguish estimated text costs from a billing ceiling and never authorize live calls.
- Bounded offline assistance reuses the app's AI-provider request interface while explicitly disabling reasoning, streaming and provider fallback. Fake credentials, one-attempt dispatch and loopback-only routing remain enforced; live calls and development settings are unchanged.
- Offline mock assistance now requires a single-use signed test approval, keeps fake credentials inside the broker, and excludes raw model replies from general diagnostics and fixture inventories. It does not enable live inference or provision real user trust.
- Supervised offline mock replay now stops at fixed logical-growth and cumulative-write limits, retains every requested slot when recording fails, and cannot resume incomplete runs. These limits do not enable live calls or bound physical disk traffic.
- Offline six-job mock replay can use independent native supervision with fixed preparation/execution deadlines, retained incomplete membership, and witnessed completion after actual payload and supervisor exit. Lost completion recording remains incomplete; this does not enable live calls.
- An explicit offline mock replay mode shares durable reservations and failure accounting across preparation, native jobs and replacement fixtures. It denies resumed runs and reconciles loopback arrivals without enabling live calls or real credentials.
- Mock-only tagging replay can compare disabled and assisted cold runs on retained disposable files, keep failed observations in scoring, and export compact fixture accounting. Live calls remain disabled.
- Offline tagging evaluation can score frozen user-accepted genre alternatives separately from catalog agreement and acoustic accuracy, while retaining failed and unavailable observations. Live models remain disabled.
- A separate mock-only assistance evaluator can check frozen request approvals, shared attempt limits, and source bindings without enabling live models. Catalog-value scoring keeps unavailable decisions and unscorable musical genre separate from successful fills.
- Concrete Discogs release diagnostics retain bounded originating response snapshots through cache reloads. Offline replay can explain narrowly scoped primary-artist name correspondence, while missing original credits or user decisions remain insufficient. These observations do not change matching, eligibility, or tag writes.
- Discogs candidate diagnostics retain primary artists' credited-name variants with their source release and artist identifiers. These observations do not change artist matching, donor eligibility, or tag writes.
- Offline tagging replay can export hash-bound prewrite and provider observations without authorizing tag changes. Catalog support, unresolved versions, incomplete mappings, and performer conflicts remain separate from edition or acoustic identity.
- The offline tagging evaluation inventory includes CJK artist libraries, difficult Curated Beyoncé albums, partial editions and independent soundtrack/instrumental compilations, with frozen input checks and batch-level development and holdout partitions. Silent dummy tracks can be generated without original audio. Unreviewed inputs remain outside scored accuracy.
- Provider-backed evaluation answers now cover 51 positive cases and 539 tracks, including CJK artist aliases and Billie Eilish holdout cases. Ordinary and remixed versions remain separate, and the soundtrack without enough version and duration evidence stays unscored.
- The offline inventory can preview per-file recovery hypotheses alongside current tags and retained catalog evidence. It preserves every file, version qualifier, and conflicting title or position in review, without network requests, tag writes, approval, or folder completion.
- Auto-tagging recognizes compatible exact FLAC copies without deleting or renaming files. Every copy keeps its own credits; conflicting titles, recording IDs, versions, or embedded positions stay in review. Album completion counts release-track occurrences separately from physical files.
- The inventory can discover recording-specific catalog leads under an explicitly selected artist and version, preserving partial credits and competing alternatives in an isolated resumable cache. Networking requires an explicit opt-in; catalog hits never become verified tags by themselves.
- Selected audio-pair diagnostics include per-channel window measurements and quiet unmatched material at a declared fixed offset, without changing matching thresholds or reuse eligibility.
- Inventory review questions group byte-identical unresolved files for investigation while retaining every physical file, alternative, unknown count and stop/reopen condition. Grouping and user approval do not create recording proof.

- The offline inventory can export core-only reuse proposals for selected donor/recipient pairs with exact complete checksum-verified FLAC audio and current independently rooted recording receipts. It retains source/proof lineage, blocks conflicting selected donor labels, and leaves files, verification, grouping and worker state unchanged; there is no apply operation.

- Strict recording-core tagging retains per-file source-bound write/readback receipts across restarts in both desktop and server runs. Replaced inputs cannot inherit an earlier source's proof, and supported metadata-boundary repairs remain compatible. The offline inventory distinguishes current proof from pending, changed and legacy evidence, and candidate observations retain partial billing, duration and fresh-response provenance without relaxing identification rules.

- The offline inventory can optionally export source-bound exact PCM, digital-zero boundary and bidirectional exact-overlap diagnostics for selected pairs, without changing identification decisions or writing media. It rejects proven WAV truncation, replaced source-directory bindings and non-regular manifests, and retains available diagnostics when decoding fails or is cancelled. Unsupported, changed or incomplete inputs remain explicit.

- An offline artist-library inventory exports physical-file accounting and a ranked evidence worklist as JSON or Markdown. It prioritizes one-file identification blockers and keeps historical replay coverage separate from current verification, without querying providers or writing tags.

- Folders with AcoustID-verified titles and artist credits on every file can finish with an unresolved edition. Recording-only tagging preserves existing album grouping, and run details identify this completion scope.

- On macOS and Linux, duplicate-track comparison can recover FLAC audio rejected by the fingerprint tool when optional FFmpeg decoding reproduces the file’s complete lossless checksum. Damaged or unverifiable audio remains in review.
- Checksum-verified FLAC recovery also supports native 24-bit mono and stereo audio without reducing its precision.

- Monitoring shows competing recording titles, ordered artist credits, identifiers, scores and provider failures, with explicit limits on displayed evidence.

- Monitoring separates complete folders from files written, and reports verified title/artist, album and edition coverage without treating older missing evidence as zero.
- AcoustID matching retains competing recording evidence, checks authoritative durations before resolving ties, and recognizes verified live/remix disambiguation while preserving version wording. High-scoring unidentified or unavailable competitors remain in review.
- Duplicate encodings can match across codec differences using full-duration fingerprints with checks for local edits. A conflicting duplicate group no longer blocks unrelated tracks.
- Recording and edition details survive restarts. Explicit retries examine the next bounded group of uncached candidates, while crowded release memberships no longer discard a useful recording identity or imply a unique pressing.

- Auto-tag run history now retains provider failures, recording evidence, effective configuration fingerprints and separate file/release coverage for review after restart.
- Strong recording recognition can enrich partial albums and personal collections while preserving unresolved editions, versions and credits. Compatible duplicate encodings can share a verified release mapping.

- Optional AcoustID audio recognition can identify complete albums and track positions when ordinary metadata lookups cannot. Ambiguous or incomplete matches remain marked for review. Configure its application key in Tag sources or provider settings.

- Browser Settings takes a free-text value — the lyrics service URL, a custom crontab —
  as a draft with Save and Cancel and an "unsaved changes" warning, rather than saving
  whatever was typed so far or losing it on navigation.

- The browser Workspace now shows which albums background tagging left needing
  review: they are named above the file table and marked in the folder tree, so
  a flagged album can be opened where it is listed instead of only being found
  by running a scan again.
- The browser Workspace gained Search, Number and Convert for the album being
  viewed, with the desktop app's behaviour rather than a reduced version of it.
  Search narrows a provider query by artist, album, year, country, format,
  catalog number and barcode, filters, sorts and pages the results, loads
  per-release track counts on request, and finishes in a mapping step where each
  local file can be re-pointed at a different provider track, hand-edited, or
  left out of the write. Number writes sequential track numbers across the whole
  open album using the desktop's ordering rules. Convert rewrites tags from file
  names, one tag from another, or file names from tags, using the desktop's
  presets, and refuses a run whose result would be identical to what is already
  there.
- Soundrobe can now run as a self-hosted web service: a password-protected
  browser dashboard manages mounted music libraries through the existing Rust
  metadata pipeline.
- Background tagging can be scheduled. The service evaluates a crontab in the
  operator's local time and starts unattended tagging runs on it, with the
  reference product's quick presets (every minute through daily at midnight)
  plus a custom expression. An unusable expression is refused rather than
  stored, so a schedule can never be saved in a state where it silently never
  fires. A report is visible under Monitoring.
- Covered folders can be watched, so music added to them is tagged
  automatically. Detection uses the folder's change time, so a watched folder
  does not trigger a full library rescan, and a run started this way covers only
  the new arrivals.
- A Monitoring page shows whether background tagging is on, the crontab and its
  next run, which folders are actually covered, in-progress runs with their
  live step, the outcome of recent runs, the tagging state of each release the
  service surveyed, and the service's own log.
- A Settings page exposes the background-tagging controls (enable, schedule,
  covered folders, watching, and whether to skip already-complete releases)
  beside the application settings (online lookups, Discogs, lyrics download and
  lyrics service URL, Chinese script conversion, assistant autonomy and debug
  logging) and the running version.
- A Workspace settings drawer controls whether the file-details editor is shown
  and which metadata columns the file table displays. These are per-browser
  preferences that survive a reload, and the file-name column cannot be hidden
  because it identifies the rows.
- The service writes its own log to `auto-tagger.log`, so Monitoring shows what
  the running service did without attaching to its stdout.
- The service scans mounted libraries, maintains a health index for releases
  already tagged, automatically processes only releases that need tagging,
  and leaves failed or ambiguous releases in the review queue for user input.
- Docker and Compose deployment files provide a hardened non-root service,
  persistent configuration, direct per-library mounts, and a health endpoint.
- `just web-local <libraries-root>` now builds and starts the browser service
  on loopback for local development, using the standalone app's settings by
  default while still allowing an isolated data directory override.
- The browser service now supports the `directory:read` command, returning a
  folder's subdirectories and parsed tracks in one round trip so the workspace
  can browse and list a folder without a request per file.

### Changed

- Assisted genre fills now require a matching label in one affirmative `Genre:` or `Genres:` line from the same retrieved Discogs release notes; descriptive or conflicting notes leave the field unfilled for review.
- Assisted genre writes now stop before changing media if recovery-directory synchronization fails.
- Monitoring and Settings keep navigation beside the active view on desktop. Tag sources displays metadata providers beside AI fallback settings. Failed loads can be retried, and unsuccessful saves keep the remaining edits available.
- The browser workspace places a track inspector beside the album list on desktop and below it on mobile. You can filter artists and albums, find tracks with missing tags or failed writes, and retry a failed save with the draft still in place. Successful saves update the selected file from the saved tags.
- Reviewed, hash-checked catalog title localizations can resolve filename-only tracks while retaining canonical provider display titles and source receipts. Aliases apply only to their reviewed release and track occurrence with compatible durations; conflicting live, mix and remaster claims remain blocked.
- Auto-tagging retains provider release remaster evidence and recognizes wave-delimited version tags before falling back to filenames. Explicit version conflicts cannot be bypassed by recording IDs or shorter title matches, and a local remaster-year claim requires matching provider evidence. Catalog support still does not verify the local audio's mastering.
- Auto-tagging searches album-specific Discogs releases and versions before browsing an artist's broader catalog, so crowded catalogs do not consume the lookup budget before a matching album version can be checked.
- When an exact edition cannot be established, auto-tagging can finish basic album tags from a fully aligned provider tracklist. It preserves per-track artist credits, numbers files in folder order, and leaves release and recording IDs unset. A complete provider's evidence remains usable when unrelated Discogs discovery reaches its detail limit; outages, other incomplete discovery and conflicting track evidence still prevent this fallback. Run details distinguish basic-tag completion from edition or acoustic verification.
- Complete album auto-tag writes retain collaborators and ordered artist lists while keeping Album Artist shared. Track numbers follow local file order even when a confirmed edition orders bonus tracks differently; manual selected-track edits and recording-only recovery keep their existing numbering behavior.
- Matched provider titles retain supported instrumental and skit labels when shorter local titles omit them.
- Matched titles no longer retain a known artist prefix when the provider confirms the unprefixed title, including simplified/traditional Chinese artist names.
- Pipe-separated collaborator credits no longer duplicate performers already named by the matched release.
- Filename-only tagging reads year/month folder prefixes and artist folders above Single containers correctly, removes known collaborative artist prefixes, and preserves remix and performance labels in album hints. Artist matching recognizes simplified/traditional Chinese names, and basic album tags retain a validated Chinese display name instead of replacing it with an English alias.
- Filename-only tagging also finds artists above nested Albums, keep and annotated multi-CD containers, separates catalog-labelled Deluxe and Misprint suffixes from album names, and cleans artist prefixes after provider aliases resolve. CJK artist lookups can use an exact provider alias when the primary-name search is empty. Unique, duration-supported track comparisons tolerate word-spacing differences without changing display titles or accepting version conflicts.

- Conflicting folder countries no longer prevent recording-only tagging when multiple fully aligned releases unanimously agree on every recording's title, artist credits and identity. Edition details stay unresolved, and incomplete provider discovery still prevents these writes.

- Live track titles and ordered artist credits can be verified without choosing a recording ID when every acoustic candidate agrees on the title, credits and explicit live annotation, and the written title preserves its supported live label. Verification remains stable on retry after guest credits are added.

- AcoustID retries continue through crowded recording candidates without increasing lookup limits. Failed details retain their reason and retry eligibility, and time-limited runs retain progress while deferring writes until validation finishes.
- Ambiguous recording IDs can now supply title and artist when every viable recording agrees and all audio, duration, credit and version checks pass. Recording IDs and edition details stay unresolved. Filename remix connectors are accepted only when the complete embedded and provider titles agree.

- Temporary provider outages now defer affected background albums with bounded retries. An AI billing failure stops further AI requests in that run, including genre requests, and explains the required service action.
- Incomplete albums and ambiguous editions remain marked for review; shared verified fields can be written without choosing a release ID or track positions. HTML entities and Unicode are normalized for comparison while display text and recording versions remain intact.

- Browser Workspace now keeps its folder, filter and track selection while navigating. It identifies a library folder separately from an album, keeps review albums in a closed bounded list, and docks the selected track editor below the table.
- Browser pages now keep their primary navigation labels visible on narrow screens and reset the active page's scroll position when navigation changes. Monitoring, Sources and Settings content can scroll to the bottom on mobile.
- Monitoring, Tag sources and Settings now lead with a clear page title and purpose. Release rows pair album names with their full paths and keep status and actions reachable on phones; source saving and Settings section links stay available while scrolling.
- Each Settings submenu item now opens its own settings page, with unsaved drafts preserved when switching categories.
- Auto-tagging now ranks locally discovered editions by total track count before fetching release details, continues discovery when pagination totals are missing, honors provider retry delays, and asks for review when a folder has no usable artist or album identity.
- Background tagging now resumes provider catalog discovery and queued album work from SQLite after a restart; provider outages or incomplete catalogs remain deferred instead of triggering guessed AI tags, cancelled work stays stopped until retried, interrupted runs are closed visibly, and AI-written metadata is durably marked for review before files change and remains flagged until acknowledged in Monitoring or Workspace.
- The browser service no longer prompts for a password or maintains a login session; access is controlled by the deployment boundary instead.
- Tagging cleanup can now clear a validated set of ID3/Navidrome-supported tags (including Comment and Description) in the same write as new metadata. Desktop and web Settings autocomplete only supported tags, explicitly label selected tags as cleared, and use an × control to remove them; Monitoring reports the tags kept and cleared when a run finishes.
- Browser Workspace's Refresh button now retries the selected library after an initial directory load failure instead of becoming a no-op.
- Browser Workspace now shows all loaded tracks in the selected artist folder when no specific album is open; selecting an album still narrows the table to that album.
- Browser Search results are rows you compare rather than one run-on line: year, track
  count, country and format each get their own place, the whole row is the target, and
  arrow keys move between rows.
- Browser Search now leads with the release closest to the album's own track count
  instead of the provider's own order. Measured: the first provider result for a
  ten-track album was a twenty-six-track edition that matched none of its ten files,
  while the ten-track edition matched all ten. Choosing an order yourself stops the page
  choosing one for you.
- Browser Search now moves through Search, Select release, and Match tracks as three
  visible steps. It shows one step at a time, keeps the album context visible, gives
  release candidates a clearer match summary, and presents each local file beside the
  remote track and values that will be written. The wide comparison drawer remains
  usable on a phone, with actions kept in view.

- The browser service's **Monitoring** page is now four tabs — Overview, Releases,
  Operations, Logs — under a strip of counts that stays visible. Every count that has
  a list behind it is a button: "Needs review 5" is how you get to those five albums.
  The Releases tab filters by state and searches by path, and each row opens the album
  in the Workspace, so a problem reported here can be fixed from here. The previous
  version stacked six sections on one page and every count was inert.
- Monitoring now shows how long each run took, how long ago it started, and how long
  until the next run, instead of only absolute timestamps. The record has always
  carried this.
- Monitoring's log viewer is live: it follows the log while you watch it, filters by
  level (error, warning, info, debug) with counts, and searches lines. It previously
  loaded once and never changed — precisely when a run in progress made you want it.
- Monitoring says which clock its times are shown in, and that the schedule runs in
  the service's local time. A schedule's timezone was previously left to be guessed.
- The browser **Settings** page is grouped into six named sections — Metadata sources,
  Tag writing, Lyrics, Automation, Assistant, System — with navigation between them and
  a description under every setting.
- Desktop Settings now highlights each editable option and puts its longer explanation in an
  accessible tooltip.
- Browser Settings now keeps its section navigation visible while scrolling, moves keyboard
  focus to the selected section, exposes the current location, and stacks fields and actions
  cleanly on narrow screens.
- Settings now explains a crontab expression in words ("Every day at 00:00"), and says
  so plainly when it cannot be sure rather than guessing at a schedule's meaning.
- Browser-workspace polling now pauses while the tab is not visible.

- The browser service's Operation log is now a section of the Monitoring page rather
  than a destination of its own. Both answer the same question — what has the
  background tagger been doing — so the navigation now has four entries instead of
  five, and everything about a tagging run is on one page.
- Browser-workspace text now carries a line height paired to its size, taken from the
  reference, whose own text sets a leading on every size. Text blocks read slightly
  looser than before; the file table's row, header and column geometry is unchanged.
- Browser-workspace status colours (success, warning, danger) now come from the
  reference's measured theme values instead of approximations read off screenshots,
  so success, warning and danger read slightly differently. The secondary accent was
  corrected the same way. Its value was wrong in a way that mattered: it was a
  different hue and chroma, not a rounding difference.
- Browser-workspace interactive states are now driven by tokens ported from the
  reference's own theme rather than by values invented per rule: hover uses the
  reference's base-300 surface, and the selected row, the active navigation item
  and the active folder-tree row share the reference's neutral fill with its
  neutral-content text, so a selected row is now unmistakable and legible rather
  than a 10% accent tint.
- The browser runtime now mounts its own application instead of reusing the standalone app's composition. It shares the Rust backend, the `DesktopAPI` contract and the state helpers, but not the desktop window chrome or layout.
- The browser Workspace now follows Music Tag Web V2's tagging layout: a floating header, a folder tree beside a track detail editor, and a ten-column file table (Cover, File Name, Title, Artists, Albums, Album Artist, Lyrics, LRC, Year, Genres) sized to the reference's measured column widths and row density.
- The browser file table now fills the width of its pane while keeping the reference's column proportions, instead of holding a fixed width. Hiding columns re-splits the pane between the columns that remain, and the table never narrows past the reference column widths, so a narrower pane scrolls rather than compressing text.
- The browser file details editor no longer lists the file name. It is not editable, and the file table already shows it as its own column.
- The browser track detail editor is grouped into Basic, Media, Lyric, Category, Metadata and Technical Information sections, and reports read-only duration, bitrate, sample rate, format and file size.
- The browser service now reports tagging operations in an Operation log with status, progress, outcome counts and cancellation.
- Browser navigation covers the tagging surfaces: Workspace, Monitoring, Operation log, Tag sources and Settings. The previous library, home and activity browser views are replaced by these tagging-focused destinations.
- Background tagging is now configurable and observable instead of an unconditional sweep on every service start. It still runs once at startup, and every run is recorded with its trigger, outcome and counts. The schedule and run history live in `~/.soundrobe/background-tagging.json`.
- Background runs now record what they did release by release: each run keeps the release path, its outcome, the reason it needs attention, and which source supplied the tags, and Monitoring shows that list per run. The ledger keeps failures and reviews and drops later successes when a run covers more releases than it stores, and says when it did.
- Monitoring can re-run the releases a background run left needing action. Only those releases are tagged; releases the run already tagged, and paths that no longer exist, are left alone. A retry with no run named retries the most recent run that finished, so asking while another run is in progress reports the run that is actually happening instead of "nothing left to retry".

### Fixed

- Opt-in album-first tagging can use an AI-selected closest edition when catalogs disagree, then fill remaining gaps with labelled estimates and local ordering. Receipts distinguish these choices from independently verified release facts and preserve existing tags.

- Album-first assistant fallback focuses on missing genre and year fields and considers track classifications separately when a shared album genre does not fit the evidence. Alternate accent spellings retain conflicting genre classifications for opt-in estimates without establishing release positions.

- Ordinary auto-tag can recover a collaborative deluxe track’s position from an exact distributor asset and matching release evidence while holding conflicting disc assignments.

- Ordinary auto-tag can recover a source-bound deluxe track’s position and year when another dated digital issue corroborates the surrounding first-medium tracklist and the licensed preview matches.

- Album-first auto-tag requires a matching performer credit before filling a missing album artist from a named artist folder. Tracks by unrelated performers stay in review when release evidence is missing.

- Ordinary field review preserves competing audio positions and distinguishes audio CDs from video bonus media. A missing disc number stays in review until a matching local release and medium can be corroborated. Alternate accent spellings can expose conflicting track positions.

- Partial album matches no longer fill a missing disc number from a local default.

- Offline replay now scores the reviewed “7/11” album credit against Beyoncé’s MusicBrainz release credit. The damaged artist-folder spelling previously caused a false failure.

- Content-only auto-tagging keeps a shared `(Deluxe)` suffix when the provider supplies the matching base album title and the edition remains unresolved.
- Auto-tagging retains the ordered album performers on jointly credited releases, including content-only matches. Track performer credits stay separate.
- Auto-tagging restores separate performer entries from a combined credit when the matched release corroborates every performer. The displayed credit and billing order are preserved.
- Cancelling a request no longer lets another queued edit overlap its still-running disk write.
- Later ordinary track, artwork, lyric, audit, and organizer edits now protect earlier review history, including byte-identical writes. On Unix, hard-linked recovery targets are refused rather than risking an edit through an untracked alias.
- Media edits, artwork and lyrics changes, organizer and audit actions, and update installation now report an unavailable write lock without starting the affected write or consuming a pending update. Background tagging records a failed checkpoint if the lock disappears before completion.
- Auto-tag matching ignores top-level bracketed bare year annotations when comparing titles, so a filename year no longer blocks the correct remix. Nested live-performance years, named remix/remaster years, and incompatible versions remain distinct.
- Offline owner-evaluation audits reject non-public source files before reading their contents, even when their paths are signed. The shared offline transport remains available to Linux server tests; owner-only launch support stays macOS-only and hosted calls stay disabled.
- Mock-only evaluation revokes new admissions when stop is requested, even while journal work is stalled, and withholds grants whose commits return after stop. Consumed operations are not rolled back or refunded.
- Offline runtime-diagnostic comparison rejects altered original primary claims, duplicate primary comments, and missing, duplicated or misattributed diagnostic rows before excluding observations. Matching, eligibility and tag writes are unchanged.
- Album-content tagging retains a preserved collaborator display and artist list even when multiple performers share one list entry, rather than replacing them with the album-artist presentation.
- Automatic tagging preserves captured per-file track/disc numbering and totals instead of replacing them with file order or file count. Missing track positions still use file-order numbering. Coherent existing collaborator displays and lists retain their spelling, order, and relationships when performer identities are unchanged.
- AI metadata fallback rejects titles that erase conflicting local live, remix, or remaster evidence, rather than treating high model confidence as permission to write them.
- Auto-tag discovery recognizes apostrophe variants of album names and retains fuller, independently aligned provider performer credits without replacing the selected edition. Incompatible collaborator credits stay in review without writes.
- Auto-tagging fills missing genre from compatible provider evidence before using optional AI assistance, for both resolved editions and content-only matches. Existing per-file genre choices and explicit cleanup remain authoritative. Provider genre retains its source receipt; AI-only fills remain marked unverified. Incompatible recordings cannot donate genre.
- Auto-tagged genres inferred by AI retain provider-backed track identity, preserve existing per-file genres, and require review. Content-only album matches use the same missing-genre assistance without claiming a resolved edition. Provider genres also preserve per-file choices unless genre cleanup was explicitly requested. Album review labels the inferred genre as unverified, including after acknowledgment, rather than reporting that no changes were written.
- Clearing an MP3's disc total preserves its disc number instead of replacing it with the track number.
- Offline evaluation no longer reports correctly written tags as a write failure when the selected release has a different disc layout from the reviewed edition. Exact-edition accuracy remains unresolved unless the reviewed identity and layout match.
- Offline auto-tag evaluation no longer aborts on codec-only album folders with no parsed hints, and scored reports now show native cold/warm release identities and detect identity changes correctly.
- Offline auto-tag fixtures now cover current MusicBrainz artist browsing and the advertised Discogs catalog pages for Enya and Eminem, with corrected artist lookup identities instead of missing-page or placeholder responses.
- Offline reviewed-case evaluation can replay the MusicBrainz and Discogs release details and exact searches reached after artist browsing and folder identity cleanup, replacing uncaptured placeholders and missing requests with genuine provider responses. Unrecorded requests still fail explicitly, and reviewed answers are unchanged.
- Offline evaluation recognizes Storms In Africa's reviewed edition through MusicBrainz's explicit Discogs link, without changing the accepted answers.
- Offline evaluation verifies permitted recording-only writes without treating unresolved editions as matches, rejects unrelated metadata changes, and avoids stale fixture-server connections between replay phases.
- Folder-based tagging separates leading dates and annotated release-format labels from album titles, recognizes named disc folders, and finds the artist above explicitly marked box-set containers instead of searching for the box title as an artist.
- Folder-based tagging preserves Germany edition annotations when comparing releases, so Wild Child's German edition is not left ambiguous with Japanese and Korean releases.
- Auto-tagging reserves exact recording-ID matches before other tracks can claim the same provider rows through stale titles.
- Artist release browsing checks exact album identities before substring matches, so short titles such as `4` are not buried behind unrelated releases within the discovery limit.
- Tagging through an existing recording ID retains a local studio-version or performance qualifier when the provider supplies only the same base title, instead of shortening titles such as `Grown Woman (Studio Version)`.
- Provider-backed tagging preserves existing cross-provider artist IDs when no fresh artist lookup is needed. Browser album readback exposes stored MusicBrainz and Discogs IDs, and desktop MP3 readback exposes stored Discogs IDs, instead of reporting them as missing.
- AI fallback tagging now receives existing ordered performer lists and distinguishes collaboration credits from single-act band names, reducing joined artist-list entries without blindly splitting ampersands or promoting remixers to performers. Desktop and browser album readback also preserve stored album-artist lists instead of collapsing them into the display credit.
- Auto-tagging recognizes indexed album folders with year and audio-quality suffixes, instead of treating their library index and sample format as part of the album title. Existing album tags and provider acceptance checks remain unchanged.
- Titles recovered from filenames retain live, instrumental and version qualifiers instead of losing them when a provider lists only the base song title.
- Reuse proposals now retain conflicting current independent recording proof even when a selected source cannot donate its metadata, such as a verified live title whose raw provider title omits the qualifier. Donation requirements remain unchanged.
- MP3 recording IDs now remain readable and persist when recognition adds an ID to a track whose title and artist already match.
- Desktop library loading, auto-tag results, and review actions now work in the native app instead of being unavailable after the tagging migration.
- Browser Settings section links no longer trap the page at the selected section. The main pane remains scrollable, and the sticky navigation can focus another section.
- Background tagging no longer loses music added while a run is in progress. A watched album that could not start because another tagging operation held the lock is queued and retried on the next poll, instead of being remembered as seen and never tagged until its folder changed again.
- Field hints in the browser workspace were laid out in the label gutter instead of
  under the control they describe, so "Required, unless an album is given" was squeezed
  into a 104-pixel column and wrapped to three lines in Search, and the Chinese-script
  note to seven lines in Settings, while the space beside them sat empty. Hints now sit
  under their control at full width, one step smaller and quieter than the value.
- Setting names on the browser Settings page were cut off: nine of twelve had to fit a
  104-pixel label gutter, and "Let the assistant apply its own actions without
  confirmation" read as "Let the assistant apply its own ac…". Labels now wrap, in a
  gutter wide enough for a real field name.
- A checkbox setting's name sat inside the label gutter alongside its box, cramping both
  into one narrow column. Those fields now use the whole row.
- A field's hint sat the same distance below its control as fields sit from each other,
  so it read as belonging to the field below it.

- Browser Search lost your place when you filtered the results: narrowing while on a
  later page showed an empty list with the pager hidden and no way back. It now returns
  to the first page, which is what the desktop app already did.
- Pressing Enter in a Browser Search field did nothing. It now runs the search, as the
  desktop app does.
- "Same track count as this album" could claim a filter it was not applying: ticking the
  box and then editing the Tracks field left it ticked while filtering by a different
  number. The box now reflects the value it stands for.
- Browser Search wrote a track total taken from the provider with no field to see or
  correct it. The mapping table now shows it.
- The browser's tool dialogs never took focus, so a keyboard user stayed outside the
  dialog they had just opened and focus was not returned on close.
- Loading track counts disabled every "Use release" button for as long as it ran, which
  can be a hundred provider requests — a release already on screen could not be chosen.
- The Search dialog's outcome line appeared below the entire result list, and was not
  announced to screen readers. It now reads first and is announced.
- The Search dialog never named the album it was searching for.

- Browser Settings could confirm a change that was no longer true: the "saved"
  message was cleared only by the *next* save, so it stayed on screen indefinitely.
  Confirmations now belong to the field that changed and expire on their own.
- Browser Monitoring showed a release list of unbounded length; a library of thousands
  of albums rendered thousands of rows. The list is now bounded and pages in.
- Browser Settings accepted a covered folder that no library could read — outside every
  served directory, or not a directory at all — which would have been configured and
  then silently never tagged. It is now checked and refused with the reason.
- Browser Settings reported an unusable crontab in a page-level banner at the top, far
  from the field that caused it. The reason now appears at the field, which is marked
  invalid and focused.
- Saving one setting in the browser Settings page disabled every other control until it
  finished. Only the field being saved is now busy.
- The browser service's log viewer never refreshed after the page loaded.

- Browser-workspace badges and chips were hard to read: the brand badge, the header
  mark, the status chips and the informational badge all painted the accent colour on
  its own 10% tint, which measures 2.49:1. They now use a darker step of the same hue
  (4.60:1 on the tint, 5.02:1 on a card). The folder-tree expander was darker still —
  1.59:1 — because it kept its own colour inside a selected row instead of following
  the row's text, which is now fixed.
- The browser workspace's primary button was hard to read: its white label sat at
  2.72:1 on the reference's primary fill, and hovering it emptied the button into a
  pale tint at 2.49:1. The label is now a dark colour on the same fill - 5.39:1, and
  5.82:1 when hovered - and the hover lightens rather than darkens, so the label
  never loses contrast at the moment it is pressed.
- De-emphasised browser-workspace text was too faint to read comfortably. The muted
  role sat at 2.33:1 against the page while carrying labels, table headers, notes
  and technical readouts; it now meets the 4.5:1 floor. Status badge and banner
  labels were worse: warning on its own tint was 1.90:1, and the notice and error
  banners were 2.66:1 and 2.56:1, so status text now uses a darkened step of each
  status hue while the status colour itself remains for fills and borders. The
  status tints are now built the way the reference builds them, as the status colour
  at its own alpha, instead of values sampled from screenshots.
- Hovering a browser-workspace control gave no visible feedback: hover painted the
  same colour as the page background, so navigation items, folder-tree rows and
  buttons looked identical hovered and idle. They now use a colour taken from the
  reference's own theme.
- Eleven focusable browser-workspace controls - the ten file-name cells and the
  breadcrumb buttons - had no visible focus ring of their own and fell back to the
  browser default. They now use the same focus ring as every other control.
- The self-hosted service can read a release's provider track count. The command
  existed for the desktop app only, so the browser search could neither show nor
  filter on provider track counts.
- Browser Number and Convert report the files a writer refused instead of
  reporting success for a partly completed run.
- Auto-tag reviews now journal queued track writes, so a review that changed a
  file is revertible again. Queued writes previously bypassed the recovery
  journal, which left the review reporting that it had nothing to undo while
  holding changes the user could not revert, and skipped the full-file recovery
  backup.
- Local browser-service sign-in accepts both standard loopback addresses.
- Switching mounted browser-service roots clears the previous library while the
  replacement scan is in progress or reports an error.
- Browser Settings now keeps saving unavailable until configuration loads
  successfully, tests protected provider credentials after a masked key is
  cleared, and sorts the browser Format column by codec.

## [Desktop 0.1.12] - 2026-12-24

The desktop app's releases pause after this one. Soundrobe goes on as a web service that you run in a container and use in the browser.

- The desktop app now waits for your answer before it deletes files, reverts several changes, restores an album, keeps a file after an interrupted write, or discards unsaved extra tags. Before, it went ahead while the question was still open, so files were permanently deleted even if you pressed Cancel. Every desktop release up to 0.1.11 has this problem.
- Desktop Settings now shows why a setting was refused or could not be saved and stays open. Before, it closed as if every setting had been saved.
- Undoing a change to the year in the desktop app now puts the whole date back, such as 1999-03-02. Before, a single or batch edit, a manual search result or an audit fix that was undone left only the year, 1999, and a save that changed only the month and day offered no undo.
- The Linux desktop app builds again. A comparison in the auto-tag field checks stopped compiling once the Linux toolkit libraries were linked, so a Linux release could not be built.
- This version also has the fixes to reading and saving tags, automatic tagging, album search and saved settings that were made for the web service since 0.1.11.

## [0.1.11] - 2026-09-16

### Fixed

- Auto-tag Results now retains only the most recent batch and is cleared when loading a library or beginning a new auto-tag run.

## [0.1.10] - 2026-09-15

### Changed

- Auto-tag evaluation corpus refreshes accept an explicit source root through `--source-root` or `SOUNDROBE_AUTO_TAG_EVAL_SOURCE_ROOT`, while committed fixture manifests retain only relative paths.
- Reproducibility audits evaluate cold/warm completeness from the retained native replay case set, allowing that set to differ from the selected equivalence sample.

### Fixed

- Auto-tag evaluation audits now fail closed when ground truth is unscored, supplied native profile phases are incomplete, equivalence evidence is empty, or cold/warm replay identities drift.

## [0.1.9] - 2026-09-15

### Added

- A provider-backed representative auto-tag evaluation ledger and offline replay command make edition mappings, hard negatives, and unresolved cases reproducible across the corpus.
- Search shows local and release track totals, offers a same-track-count toggle and closest-count sorting, and can load missing counts on demand with progress, cancellation, and retry.
- Search results show country and catalog number, with country/format filters, catalog-number and barcode text matching, and a clear-filters action.

### Fixed

- Auto-tag now removes a known artist prefix and matching release year from folder-derived album search hints, so decorated folder names can reach their provider edition without overriding tagged album metadata.
- Auto-tag's guarded filename comparison now removes a known artist prefix from the comparison key, so punctuation and Latin-diacritic variants can match a provider track without changing the displayed local title or weakening duration and uniqueness checks.
- Auto-tag recognizes skit labels and Latin accent differences when unique track titles and matching durations confirm the same recording, allowing complete bonus-track editions to match without manual selection.
- Auto-tag ignores known disc and edition suffixes in album names when selecting a complete provider release, so boxed and maxi-single folders can match their corresponding edition without positional-only guesses.
- Auto-tag keeps Discogs CD audio separate from DVD extras when a release detail contains both media groups, so audiovisual bonus content cannot displace the selected audio tracklist.
- FLAC album reads prefer canonical Vorbis comments when a legacy ID3 prefix contains stale metadata, keeping successful writes and readback aligned while preserving unrelated tags.
- Opening a different artist library now clears the previous auto-tag results.
- Search track-count controls become available when counts are loaded, including for Discogs; unavailable counts are explained instead of silently disabling comparison.

## [0.1.8] - 2026-09-10

### Fixed

- Auto-tag searches additional Discogs editions when initial releases do not match. Complete, ordered tracklists can match a reissue or tolerate one timing discrepancy of up to ten seconds; incomplete or conflicting matches still require review.
- Discogs tagging includes featured performers and preserves existing track credits when provider credits only partly overlap.
- Malformed Discogs search responses no longer trigger AI tagging by being mistaken for an empty catalog.

## [0.1.7] - 2026-09-09

### Added

- Auto-tag Results now opens an album review with complete metadata comparisons, lyrics, artwork previews, matching evidence, and retry/manual-search actions. Reviews remain available during the current session.
- Keep or fully revert an album’s auto-tag changes, including artwork and lyrics, from Review or Undo. Recovery checks for later edits before restoring files; keeping changes retains session undo.

### Changed

- **SACD-R DSD extraction** — the media toolbox now decodes sector-packed DSD64
  tracks to 96 kHz FLAC instead of interpreting them as PCM noise, extracts raw
  SACD-R images through `sacd_extract`, and retries transient ISO listings on
  network volumes.
- Raw CD ISO conversion now requires `slice-iso --raw-cd`; failed SACD
  extraction no longer falls back to interpreting the image as PCM audio.

## [0.1.6] - 2026-09-06

### Fixed

- **DeepSeek auto-tag response time** — album corrections using DeepSeek V4
  Flash 0731 on OpenRouter disable extended reasoning and prefer affordable
  providers with faster generation, while retaining metadata validation and
  provider fallback during outages.
- **Auto-tag benchmark resilience** — malformed non-object AI responses are
  recorded as validation failures without aborting remaining benchmark trials.
- **Large-album AI fallback** — automatic tagging now scales structured-output
  capacity with album size and allows longer responses, reducing timeouts and
  truncated metadata for live sets and other high-track-count releases.
- **Provider outage backoff** — MusicBrainz overload responses with a zero retry
  hint now use bounded backoff, and failed batch albums wait before their one
  automatic retry instead of immediately repeating the outage.

## [0.1.5] - 2026-08-31

### Fixed

- **Reliable library auto-tagging** — transient MusicBrainz and Discogs
  failures now use bounded retries, and batch auto-tagging retries only
  provider-unavailable albums once before showing a complete per-album result
  summary.

## [0.1.4] - 2026-08-30

### Fixed

- **Manual release search** — result filtering and sorting now cover the full
  provider catalog, with title/artist, year, and MusicBrainz track-count
  controls; multi-word MusicBrainz artist searches also recover from transient
  provider overload responses.
- **Safer automatic release matching** — auto-tag now keeps embedded album
  tags separate from folder edition hints, rejects conflicting or weak
  provider releases, and avoids copying IDs between unrelated editions.
- **Validated AI fallback** — when every enabled metadata provider confirms
  that no credible release exists, a complete high-confidence AI result can
  update standard tags while clearing stale provider IDs.
- **Fail-closed auto-tagging** — provider outages and invalid, unavailable, or
  low-confidence AI results now leave files unchanged and report a dismissible
  Needs Review warning instead of writing folder-derived metadata; provider
  identity and release-detail failures remain unavailable, selected-disc
  matching stays scoped, and unknown Discogs formats are not guessed.

## [0.1.3] - 2026-08-27

### Fixed

- **Legacy MP3 tag compatibility** — loading an album now upgrades ID3v2.2
  and ID3v2.3 MP3 tags to the supported writable version, repairs recognized
  non-standard dates, and keeps lyric-compatible ID3v2.3 tags unchanged.

## [0.1.2] - 2026-08-26

### Fixed

- **Legacy MP3 duration display** — playable MP3 files with non-standard ID3
  year values now retain their audio duration and metadata instead of appearing
  unreadable with a zero duration.

## [0.1.1] - 2026-08-21

### Added

- **Signed in-app updates** — packaged production builds check once at startup
  and can also check from Settings. Available releases show their version,
  date, and notes before an explicit download; installation reports progress,
  refuses to interrupt protected library work, cannot be bypassed by quitting,
  and can be retried after failure.

### Changed
- **Faster WAV library reads** — embedded lyrics now reuse the WAV metadata
  parse, avoiding a second file open and full Lofty pass while preserving
  large-file metadata-only reads and compatibility fallbacks.

- **Keka-backed RAR extraction** — the media toolbox now prefers Keka’s bundled
  RAR decoder and reports its password or access errors directly.

- **Verifiable updater releases** — the release workflow now signs every
  platform updater bundle, publishes installer-aware `latest.json` metadata
  for macOS ARM/Intel, Windows x64, and Linux x64/ARM64 AppImage and deb
  packages, includes the versioned changelog notes, rejects prereleases, and
  fails when a required artifact or signature is missing.
  
- **Command-level modification history** — metadata edits now appear in a
  20-command session history with explicit Undo and history controls, including
  grouped Extra Tags, auto-tag, assistant, search, conversion, numbering, and
  audit changes that can be reverted to an earlier point without a keyboard
  shortcut.

## [0.1.0] - 2026-08-11

### Changed

- **Reliable embedded lyrics** — lyrics now preserve valid embedded content
  before checking `.lrc`, `.txt`, or LRCLIB sources; strictly reject uncertain
  or malformed text instead of writing mojibake; embed synchronized and plain
  lyrics in Navidrome-compatible tags without modifying sidecar files; and
  report written, preserved, unavailable, unsupported, and failed tracks.

- **Explicit release artifact names** — macOS and Linux GitHub release
  downloads are now named `soundrobe-{version}-{os}-{arch}` (for example
  `soundrobe-0.1.0-macos-arm64.dmg`, `soundrobe-0.1.0-macos-intel.dmg`, or
  `soundrobe-0.1.0-linux-arm64.deb`), so the app name, version, OS, and
  architecture are visible in each filename.

- **Linux ARM64 releases** — the release pipeline now builds and publishes
  ARM64 AppImage and deb packages alongside the existing x64 ones.

- WAV files whose terminal ID3 chunk omits its optional RIFF padding byte can
  now be edited without changing their PCM audio.

- Pull requests now report a single required test result, while cross-platform
  release bundles are built nightly only when the app version is unpublished.

Work since the 1.0.0 milestone. This period covers the migration of the
project from the legacy Python CLI to the current Tauri 2 desktop application
**Soundrobe**, followed by the hardening of that application toward its first
desktop release.

### Added

- **Offline assistant organization previews** — unambiguous requests to group
  files into album folders now create a preview without requiring an LLM
  connection.

- **Isolated advisor consultations** — project agents can explicitly consult a
  separate Codex or Claude session with bounded evidence, filtered environment
  access, and no workspace tools before the main agent decides how to proceed.

- **New-conversation button in the AI Assistant** — the panel header now has
  a "New chat" button that starts a fresh conversation (same reset as the
  `/clear` command), disabled while a request is in flight.

- **Multi-disc cue-splitting** — `cue-split` now detects folders holding
  multiple CUE sheets (2CD/3CD sets) and slices each disc into its own
  subfolder under `<album>-tracks/<disc>` with `disc=N/M` tags, instead of
  overwriting tracks when discs restart at track 01.

- **Unified media toolbox script** — `scripts/toolbox.sh` is now the single
  entry point for media/library utilities: cue-splitting (FLAC/WAV album
  images per CUE sheet, with image copies and optional doctor health check),
  DSF/DSD-to-FLAC conversion, audio ISO slicing (K2HD SACD and raw CD), RAR
  extraction, and the FLAC doctor/QA pipeline. The `doctor` command renders
  an HTML corruption report automatically whenever it saves a scan report.

- **Tauri 2 desktop application** — Rust backend with a React/TypeScript
  renderer, replacing the legacy Python CLI and the intermediate Electron
  prototype. Renderer code talks to the native process exclusively through the
  shared `DesktopAPI` contract, and all media writes are serialized through a
  shared Rust write queue with atomic validation.
- **Auto-tag pipeline** — folder hints → exact provider IDs / artist release
  browsing → MusicBrainz → Discogs → conditional LLM fallback, with genre
  fill, per-track artist credit preservation, multi-disc and compilation
  handling, provider-ID persistence (MusicBrainz + Discogs), and
  Simplified/Traditional Chinese artist matching.
- **Manual release search** — MusicBrainz/Discogs search dialog with release
  preview and an explicit confirm-to-write step.
- **AI Assistant** — LLM-driven assistant with a native tool protocol
  (`metadata.patch`, `metadata.transform`, `files.transform`,
  `auto_numbering_tracks`), deterministic routing, durable task state, session
  persistence, self-review, and approval-gated, preview-first mutations.
- **Cover and artwork** — resolution in the order local → Cover Art Archive →
  Discogs → TheAudioDB, artist artwork, embedded-cover removal and
  suppression, stale-cache invalidation, and an in-memory cover cache with
  preload for fast track selection.
- **Lyrics** — LRCLIB fetch and album lyrics download with encoding repair;
  local lyrics take precedence over remote ones.
- **Batch editing** — origin-scoped extra-tags editor, per-track write
  resilience with structured results, configurable write concurrency,
  worker-backed write queue, and undo restricted to successful writes.
- **Format support** — atomic readers/writers for MP3, FLAC, M4A/MP4,
  OGG/Opus, APEv2, WAV, and AIFF; FLAC covers stored as native `PICTURE`
  blocks; legacy UTF-16 MP3 artwork; WAV reads prefer ID3v2 over LIST INFO.
- **Configuration** — unified `~/.soundrobe/config.yaml` with environment
  precedence and secret redaction, LLM provider selection with a test
  connection, `AUTO_TAG_CHINESE_SCRIPT` for Simplified/Traditional conversion,
  and configurable write concurrency. Existing `~/.auto-tagger` application
  data is migrated into the new directory on startup.
- **Diagnostics** — real-write probe that tests the write path against a copy
  of a track, and a volume write-probe command.
- **UI** — tabbed settings, audit panel with findings highlighted in the track
  grid, redesigned Convert dialog with presets and live preview, ctrl-click
  track selection, right-click context menu, refreshed app icons, and an
  explicit Apply Changes button for right-panel metadata edits.
- **Local dataset** — optional MusicMoveArr dataset lookup with read-only
  status reporting.
- **Platform packaging** — macOS (Apple Silicon and Intel) app/DMG, Windows
  NSIS, and Linux AppImage/deb bundles validated by a CI matrix.

### Changed

- **AI Assistant side sheet** — the assistant now uses Soundrobe's native
  light and dark styling, a responsive overlay layout, context-aware composer,
  prompt suggestions, clearer progress states, and streamlined review cards
  for approval-gated changes.

- **Application rewritten** — the project moved from the Python `auto-tag`
  CLI to the Tauri desktop application; the intermediate Electron prototype
  was dropped in favor of the native Rust shell.
- **Configuration path** — the canonical configuration and application-data
  directory is now `~/.soundrobe`; existing `~/.auto-tagger` data is migrated
  there before the legacy directory is removed.

### Fixed

- **Manual Track Match artist and genre consistency** — provider collaborator
  identities now survive track mapping and reassignment, edited collaborative
  credits produce repeated artist tags, and missing provider genre is resolved
  when available or explicitly preserved when unavailable.

- **Canonical CJK artist credits during auto-tagging** — verified provider
  aliases now resolve back to the trusted folder artist across strong and weak
  track matches, while preserving genuine collaborators and only using unique
  track identities—scoped by disc whenever multi-disc evidence exists—to align
  alphabetically enumerated files.

- **Cover removal priority** — removing album artwork now selects the highest-
  priority standard cover name consistently, regardless of filesystem directory
  enumeration order.

- **Windows album selection** — album filters and album-scoped track actions now
  work correctly with native Windows backslash paths.

- **Complete MusicBrainz artist searches** — manual Search now resolves artist
  aliases to the exact MusicBrainz artist, loads every matching release page,
  lets users filter the cached release titles, and reuses an identical completed
  search after returning to the form or reopening the dialog without additional
  provider requests.

- **Discogs release title filtering** — manual Search now provides the same
  release-title filter for the currently loaded Discogs results page.

- **Faster AI Assistant applies** — approved standard metadata/tag batches now
  write album folders concurrently using the configured write limit, show
  preflight, writing, and verification progress, and still finish only after
  native readback confirms the requested changes.

- **Safer AI Assistant approvals** — file-operation previews now show their
  exact source and destination paths, approved moves refuse newly occupied
  destinations, dependent plan steps enforce approval order, and ordinary
  answers ending in a question no longer trigger the clarification-loop guard.
- **Auto-tag folder years** — release years at the start of a quoted album
  title are now detected even when the artist name precedes the title.

- **Faster WAV library reads** — standard WAV metadata loading now seeks past
  PCM audio and reads only chunk headers and metadata, while padded and
  malformed files retain the compatibility parser.

- **Faster metadata reads** — Opus, M4A/MP4, AIFF, and Monkey's Audio
  property/tag fallbacks now seek around encoded audio instead of loading the
  complete file, while unusual layouts retain their compatibility readers.

- **Faster metadata writes** — WAV writes reuse one loaded source, stream
  LIST/INFO cleanup, and compare PCM in bounded blocks; common FLAC edits now
  update only the metadata prefix; MP4 and OGG/Opus validation avoids cloning
  encoded audio and reuses already loaded bytes for local staging. Batch writes
  now use four folder workers by default after controlled local and SMB tests.

- **Auto-tag genre fallback** — structured LLM genre responses now retain
  numeric confidence values serialized as text, allow longer repair responses,
  and explicitly disclose when genre inference fails or remains below the
  confidence threshold instead of ending with a silent missing genre.

- **Assistant IME input** — confirming a candidate with Enter in Chinese and
  other input methods no longer sends the message prematurely, including the
  post-composition Enter sequence emitted by macOS WebKit.

- Batch edit: tag changes are no longer written when you click anywhere
  inside the batch editor panel — edits persist only when the Apply changes
  button is clicked, matching the single-track inspector.

- Manual release search: confirming a track match now writes the exact
  disc/track numbers and titles shown in the match table, honors the
  Simplified/Traditional Chinese script setting like auto-tag, keeps manual
  assignments and unused-track counts stable while writing, and leaves rows
  set to "Do not update" entirely untouched. Track totals from MusicBrainz
  and Discogs are now per disc (e.g. 14/14 for a two-CD set) instead of the
  whole-release count.
- A candidate without a year no longer removes an existing year tag when
  writing auto-tag or manual-search results; a year is written only when the
  matched release provides one.

- Manual MusicBrainz release search: resolving a release that exists no
  longer reports "MusicBrainz release not found" when the failure is a
  transient network error or a MusicBrainz rate limit — the dialog now shows
  the actual HTTP status (including the `Retry-After` hint when present)
  instead of claiming the release is missing.

- Assistant folder-derived metadata: instructions like "set album based on
  their folder name" now derive each track's album from its containing
  folder instead of writing the instruction text as a literal tag value. The
  preview shows the derived per-track values, verification re-checks the
  folder source after writing, and one identical literal value planned across
  many different folders raises a preview and post-write warning.

- WAV metadata: garbled LIST INFO reads, trailing junk/null-byte padding,
  over-eager orphan-tail repair, and reads preferring ID3v2 over stale LIST
  INFO.
- FLAC integrity: ghost Vorbis Comment blocks, stray APEv2 tags, ID3v2
  prefixes, the 20 MB block-size limit with broken-chain detection, and audio
  offset preservation during metadata rewrites.
- Auto-tag matching: `feat.` tracks with missing titles, album-subtitle
  poisoning, `leading_cjk` collisions, accidental `Various Artists`
  overwrites, artist-only fallback regressions, and direct MBID lookups with
  mismatched folder names.
- Batch writes: masked per-track failures, silently ignored disc fields, and
  SMB volume failures (data-only copy instead of `fs::copy`).
- Assistant reliability: false completions, LLM timeouts, malformed JSON,
  planned-action verbosity, and low-confidence candidate rejection.
- Assistant folder grouping: the assistant can now group tracks into album
  folders via the new `files.relocate` tool (destination derived from a tag
  field or filename transformation), and it stops asking the same clarifying
  question repeatedly — after a user answers, it either creates an approval
  preview or states the limitation.
- Assistant no longer guesses an action after a clarifying question stays
  unanswered: if the model repeats a question the user already answered, the
  app refuses to run a guessed mutating tool and asks the user to pick an
  option instead.
- Assistant `plan.create` now shows its real step schema to the model and to
  validation (it previously fell through to an empty schema), so multi-step
  requests like "group tracks into albums by the title before (" produce a
  valid two-step preview instead of repeatedly failing argument validation.
- Assistant tool guidance for `metadata.transform`/`files.relocate` now
  documents the regex_extract capture-group requirement and the {value}-only
  destination placeholder, so grouping by a title prefix no longer silently
  skips paren-less tracks or creates placeholder-named folders.
- Assistant title-based album grouping: `metadata.transform` regex extraction
  now writes the captured value even when it equals the whole source string,
  so setting the album to the title before '(' works for paren-less original
  tracks too (previously only version-suffixed tracks such as `(伴奏)` were
  fixed, or the request reported no changes at all). No-change tool results
  now state how many tracks were scanned, skipped, or already correct, and
  the assistant's clarification guard recognizes Chinese questions ending in
  the full-width `？`.
- Undo: auto-tag and batch writes are now correctly undoable.
- Tag hygiene: stale TXXX album-artist aliases shadowing TPE2 and leftover
  Vorbis ALBUMARTIST variants are cleared before writes.
- Configuration: `AUTO_TAG_CHINESE_SCRIPT` validated at load, concurrent
  config writes serialized, API-key credential flow fixed, and the configured
  lyrics URL honored for single-track fetches.
- UI: stale invoke callbacks after page reload, rapid right-click promise
  rejection, and optimistic updates shown before writes complete.

### Removed

- **Legacy `grill-with-docs` agent skill** — the retired planning interview
  workflow is no longer installed in the project skill catalog.

- Standalone `fix-medium` toolbox command and its obsolete
  `fix-medium-flac-tracks.js` implementation.
- Legacy Python CLI and Electron prototype artifacts (2026-07-18).

## [1.0.0] - 2026-05-10

Initial release milestone of the legacy Python `auto-tag` CLI for
Navidrome-oriented libraries:

- `tag` and `batch` commands with `--dry-run`, `--interactive`, and `--yolo`
  modes.
- Album matching via MusicBrainz, Discogs, and beets, with smart compilation
  detection and Chinese folder-name parsing.
- Health reports (`--health-report`) with cover-art checks.
- ReplayGain calculation and ffprobe-based audio validation.
- Local MusicMoveArr dataset lookup.

[Unreleased]: https://github.com/ydeng11/Soundrobe/compare/v0.1.10...HEAD
[0.1.10]: https://github.com/ydeng11/Soundrobe/releases/tag/v0.1.10
[0.1.3]: https://github.com/ydeng11/Soundrobe/releases/tag/v0.1.3
[0.1.2]: https://github.com/ydeng11/Soundrobe/releases/tag/v0.1.2
[0.1.1]: https://github.com/ydeng11/Soundrobe/releases/tag/v0.1.1
[0.1.0]: https://github.com/ydeng11/Soundrobe/releases/tag/v0.1.0
[1.0.0]: https://github.com/ydeng11/Soundrobe/releases/tag/v1.0
