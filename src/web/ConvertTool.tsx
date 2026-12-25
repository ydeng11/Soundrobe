/**
 * Convert: rewrite tags from file names, one tag from another, or file names
 * from tags.
 *
 * This mirrors the desktop `ConvertDialog` and its apply path in `App.tsx`,
 * including the parts that make it safe to point at a library: the pattern is
 * previewed and validated before the button enables, a result identical to the
 * current value is reported as no change rather than written, a rename refuses
 * to clobber an existing target, and per-file failures are reported instead of
 * letting a partial run look like a clean one.
 *
 * `shared/convert` owns the pattern language, so both apps agree on it. The
 * drawer starts on the filename preset that fits the files in scope, and every
 * number it shows comes from the same per-file conversions that apply writes.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import {
  CONVERT_FIELD_LABELS,
  CONVERT_SOURCE_TAGS,
  DEFAULT_CONVERT_PRESETS,
  buildFilenameFromConvertPattern,
  getConvertSourceValue,
  parseFilenameWithConvertPattern,
  parseTextWithConvertPattern,
  type ConvertDirection,
  type ConvertFieldMap,
  type ConvertPreset,
  type ConvertSourceTag,
  type ConvertTrackData,
} from "../shared/convert";
import { fileNameOf } from "./columns";
import { ToolDrawer, summarizeFailures, useToolRun } from "./ToolDrawer";

export interface ConvertToolProps {
  /** The tracks this run covers: the selection, or the album when none. */
  tracks: TrackData[];
  /** How many of those came from an explicit selection. */
  selectedCount: number;
  api: Window["api"];
  /** `renamed` maps old path to new path for the files a rename run moved. */
  onApplied: (renamed?: ReadonlyMap<string, string>) => Promise<void> | void;
  onClose: () => void;
}

const DIRECTIONS: Array<{ key: ConvertDirection; label: string }> = [
  { key: "filename-to-tags", label: "Filename → Tags" },
  { key: "tag-to-tags", label: "Tag → Tags" },
  { key: "tags-to-filename", label: "Tags → Filename" },
];

function toConvertTrack(track: TrackData): ConvertTrackData {
  return {
    filename: fileNameOf(track.path),
    title: track.title,
    artist: track.artist,
    album: track.album,
    year: track.year,
    track: track.trackNumber,
    genre: track.genre,
    albumArtist: track.albumArtist,
    composer: track.composer,
    comment: track.comment,
    discNumber: track.discNumber,
  };
}

/** The tag values as they stand, so a preview can say "no change". */
function currentValues(track: ConvertTrackData): Record<string, string> {
  return {
    title: track.title ?? "",
    artist: track.artist ?? "",
    album: track.album ?? "",
    year: track.year ?? "",
    genre: track.genre ?? "",
    albumArtist: track.albumArtist ?? "",
    composer: track.composer ?? "",
    comment: track.comment ?? "",
    track: track.track == null ? "" : String(track.track),
    disc: track.discNumber == null ? "" : String(track.discNumber),
  };
}

interface Preview {
  input: string | null;
  output: string | null;
  fields: ConvertFieldMap;
  error: string | null;
  isNoChange: boolean;
}

/** The desktop's preview rules, so the button state means the same thing. */
function buildPreview(
  track: ConvertTrackData,
  direction: ConvertDirection,
  pattern: string,
  sourceTag: ConvertSourceTag,
): Preview {
  const empty: Preview = { input: null, output: null, fields: {}, error: null, isNoChange: false };

  const trimmed = pattern.trim();
  if (!trimmed) {
    return {
      ...empty,
      input: direction === "tag-to-tags" ? getConvertSourceValue(track, sourceTag) : track.filename,
      error:
        direction === "tags-to-filename"
          ? "Enter a template like %{track}% - %{title}%%{ext}%"
          : "Enter a pattern like %{track}% - %{title}%",
    };
  }

  if (direction === "tags-to-filename") {
    const newFilename = buildFilenameFromConvertPattern(trimmed, track);
    return {
      ...empty,
      input: track.filename,
      output: newFilename,
      isNoChange: newFilename === track.filename,
    };
  }

  const sourceValue =
    direction === "filename-to-tags"
      ? track.filename
      : getConvertSourceValue(track, sourceTag);
  if (direction === "tag-to-tags" && !sourceValue.trim()) {
    return {
      ...empty,
      input: sourceValue,
      error: `${CONVERT_FIELD_LABELS[sourceTag] ?? sourceTag} is empty`,
    };
  }

  const parsed =
    direction === "filename-to-tags"
      ? parseFilenameWithConvertPattern(trimmed, track.filename)
      : parseTextWithConvertPattern(trimmed, sourceValue);
  if ("error" in parsed) return { ...empty, input: sourceValue, error: parsed.error };

  const current = currentValues(track);
  const keys = Object.keys(parsed.fields);
  const isNoChange =
    keys.length > 0 && keys.every((key) => current[key] === parsed.fields[key as keyof ConvertFieldMap]);

  return {
    ...empty,
    input: sourceValue,
    output: parsed.displayResult,
    fields: parsed.fields,
    isNoChange,
  };
}

/** What a direction converts with: a preset, or what the person made of one. */
interface Choice {
  presetLabel: string;
  pattern: string;
  sourceTag: ConvertSourceTag;
}

/** One file in scope as the choice converts it. `output` is null when it does not fit. */
type FileConversion = Preview & { track: TrackData; leadingSeparator: boolean };

/** Filename presets, safest first: an equal fit goes to the earlier one. */
const FILENAME_PRESET_ORDER = ["Track - Title", "Track Title", "Artist - Title", "Track - Artist - Title"];

const startsWithSeparator = (value: string) => /^[-–—_]/.test(value);

/** The preset that reads the most of these names cleanly. */
function fitConvertPreset(names: readonly string[]): ConvertPreset {
  const fits = (preset: ConvertPreset, name: string) => {
    const parsed = parseFilenameWithConvertPattern(preset.pattern, name);
    if ("error" in parsed) return false;
    // "01 - So What" is a numbered title, not a song by an artist called 01.
    if (preset.label === "Artist - Title" && /^\d+$/.test(parsed.fields.artist ?? "")) return false;
    return !Object.values(parsed.fields).some(startsWithSeparator);
  };
  return FILENAME_PRESET_ORDER
    .map((label) => DEFAULT_CONVERT_PRESETS.find((preset) => preset.label === label)!)
    .map((preset) => ({ preset, count: names.filter((name) => fits(preset, name)).length }))
    .reduce((best, next) => (next.count > best.count ? next : best)).preset;
}

function choiceOf(preset: ConvertPreset): Choice {
  return { presetLabel: preset.label, pattern: preset.pattern, sourceTag: preset.sourceTag ?? "title" };
}

/** Where a direction starts until the person picks a preset or types. */
function autoChoice(direction: ConvertDirection, tracks: readonly TrackData[]): Choice {
  return choiceOf(
    direction === "filename-to-tags"
      ? fitConvertPreset(tracks.map((track) => fileNameOf(track.path)))
      : DEFAULT_CONVERT_PRESETS.find((preset) => preset.direction === direction)!,
  );
}

function convertAll(
  { pattern, sourceTag }: Choice,
  direction: ConvertDirection,
  tracks: readonly TrackData[],
): FileConversion[] {
  return tracks.map((track) => {
    const preview = buildPreview(toConvertTrack(track), direction, pattern, sourceTag);
    return { ...preview, track, leadingSeparator: Object.values(preview.fields).some(startsWithSeparator) };
  });
}

/** What a run would leave alone or damage, said before it is pressed. `noun` names what was read. */
function reviewConvert(conversions: readonly FileConversion[], noun: string): string[] {
  const lines: string[] = [];
  const total = conversions.length;
  const unfit = conversions.filter((conversion) => conversion.output === null).length;
  // A single file that does not fit already has the preview's error.
  if (total > 1 && unfit === total) {
    lines.push(`None of the ${total} ${noun} fit this pattern. Choose another preset or type a pattern.`);
  } else if (total > 1 && unfit > 0) {
    lines.push(
      `${unfit} of ${total} ${noun} ${unfit === 1 ? "does" : "do"} not fit this pattern. ` +
        `${unfit === 1 ? "That file" : "Those files"} will not be changed.`,
    );
  }
  const separated = conversions.filter((conversion) => conversion.leadingSeparator);
  if (separated.length > 0) {
    const [key, value] = Object.entries(separated[0].fields).find(([, text]) => startsWithSeparator(text))!;
    lines.push(
      `${separated.length} ${separated.length === 1 ? "file" : "files"} would get a value that starts ` +
        `with a separator, such as “${value}” for ${CONVERT_FIELD_LABELS[key]}.`,
    );
  }
  return lines;
}

/**
 * The patch for one file. Track and disc are numbers to the writer. A new album artist takes
 * its list with it: MP3, WAV and MP4 files keep a list the patch leaves out.
 */
function toWriteFields(fields: ConvertFieldMap, track: TrackData): Record<string, unknown> {
  const patch: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(fields)) {
    if (value === undefined) continue;
    if (key === "track") {
      const track = Number.parseInt(value, 10);
      if (Number.isFinite(track)) patch.trackNumber = track;
    } else if (key === "disc") {
      const disc = Number.parseInt(value, 10);
      if (Number.isFinite(disc)) patch.discNumber = disc;
    } else {
      patch[key] = value;
      if (key === "albumArtist" && value !== track.albumArtist) patch.albumArtists = [value];
    }
  }
  return patch;
}

export function ConvertTool({
  tracks,
  selectedCount,
  api,
  onApplied,
  onClose,
}: ConvertToolProps) {
  const [direction, setDirection] = React.useState<ConvertDirection>(
    DEFAULT_CONVERT_PRESETS[0].direction,
  );
  const [picked, setPicked] = React.useState<Partial<Record<ConvertDirection, Choice>>>({});
  const { busy, error, failures, message, run } = useToolRun();

  // Derived, never stored, so nothing can replace a preset or pattern the person chose.
  const shown = React.useMemo(
    () => picked[direction] ?? autoChoice(direction, tracks),
    [picked, direction, tracks],
  );
  const { presetLabel, pattern, sourceTag } = shown;
  const choose = (change: Partial<Choice>) =>
    setPicked((current) => ({ ...current, [direction]: { ...shown, ...change } }));

  const presetsForDirection = React.useMemo(
    () => DEFAULT_CONVERT_PRESETS.filter((preset) => preset.direction === direction),
    [direction],
  );

  const conversions = React.useMemo(
    () => convertAll(shown, direction, tracks),
    [shown, direction, tracks],
  );
  const renaming = direction === "tags-to-filename";
  const fitting = conversions.filter((conversion) => conversion.output !== null);
  // The first file that fits shows what the pattern does; a rename previews the first file.
  const preview = (renaming ? undefined : fitting[0]) ?? conversions[0];
  const warnings =
    renaming || !pattern.trim()
      ? []
      : reviewConvert(
          conversions,
          direction === "filename-to-tags" ? "file names" : `${CONVERT_FIELD_LABELS[sourceTag].toLowerCase()}s`,
        );

  const canConvert = renaming
    ? preview?.output != null && !preview.isNoChange
    : fitting.some((conversion) => Object.keys(conversion.fields).length > 0 && !conversion.isNoChange);
  const convertCount = renaming ? tracks.length : fitting.length;
  const convertLabel = convertCount > 1 ? `Convert (${convertCount} tracks)` : "Convert";

  const selectPreset = (label: string) => {
    const preset = DEFAULT_CONVERT_PRESETS.find((candidate) => candidate.label === label);
    if (preset) choose(choiceOf(preset));
  };

  const apply = () =>
    run(async () => {
      if (tracks.length === 0) throw new Error("no tracks found to convert");
      const problems: string[] = [];
      let converted = 0;

      if (renaming) {
        const renamed = new Map<string, string>();
        for (const { track, output: newFilename } of conversions) {
          const filename = fileNameOf(track.path);
          if (!newFilename || newFilename === filename) {
            problems.push(`${filename}: no change needed`);
            continue;
          }
          const separator = track.path.lastIndexOf("/");
          const nextPath = `${track.path.slice(0, separator + 1)}${newFilename}`;
          // A rename that overwrites another track is unrecoverable by undo.
          const exists = await api.checkFileExists(nextPath).catch(() => false);
          if (exists) {
            problems.push(`${filename}: target already exists (${newFilename})`);
            continue;
          }
          try {
            await api.renameTrack(track.path, nextPath);
            renamed.set(track.path, nextPath);
            converted += 1;
          } catch (reason) {
            problems.push(
              `${filename}: ${reason instanceof Error ? reason.message : "rename failed"}`,
            );
          }
        }
        await onApplied(renamed);
        return { message: `Renamed ${converted} of ${tracks.length} files.`, failures: problems };
      }

      const updates: Array<{ path: string; fields: Record<string, unknown> }> = [];
      for (const conversion of conversions) {
        const { track } = conversion;
        const filename = fileNameOf(track.path);
        if (conversion.error) {
          problems.push(`${filename}: ${conversion.error}`);
          continue;
        }
        const fields = toWriteFields(conversion.fields, track);
        if (Object.keys(fields).length === 0) {
          problems.push(`${filename}: no fields extracted`);
          continue;
        }
        updates.push({ path: track.path, fields });
      }

      if (updates.length === 0) {
        return {
          message: `Wrote nothing; ${problems.length} file(s) could not be converted.`,
          failures: summarizeFailures("", problems),
        };
      }

      const result = await api.writeTracks(updates);
      await onApplied();
      const rejected = (result.failures ?? []).map(
        (failure) => `${failure.path}: ${failure.error}`,
      );
      return {
        message: `Wrote fields onto ${updates.length - rejected.length} of ${tracks.length} tracks.`,
        failures: summarizeFailures("", [...problems, ...rejected]),
      };
    });

  return (
    <ToolDrawer
      title="Convert names and tags"
      busy={busy}
      error={error}
      errors={failures}
      onClose={onClose}
      testId="convert-drawer"
    >
      <section className="sr-section">
        <h3 className="sr-section__title">Direction</h3>
        <div className="sr-chips" data-testid="convert-directions">
          {DIRECTIONS.map((candidate) => (
            <button
              key={candidate.key}
              type="button"
              className={`sr-btn ${direction === candidate.key ? "sr-btn--primary" : ""}`}
              data-testid={`convert-direction-${candidate.key}`}
              aria-pressed={direction === candidate.key}
              onClick={() => setDirection(candidate.key)}
            >
              {candidate.label}
            </button>
          ))}
        </div>

        <h3 className="sr-section__title">Preset</h3>
        <div className="sr-chips" data-testid="convert-presets">
          {presetsForDirection.map((preset) => (
            <button
              key={preset.label}
              type="button"
              className={`sr-btn ${presetLabel === preset.label ? "sr-btn--primary" : ""}`}
              data-testid={`convert-preset-${preset.label}`}
              title={preset.description}
              aria-pressed={presetLabel === preset.label}
              onClick={() => selectPreset(preset.label)}
            >
              {preset.label}
            </button>
          ))}
        </div>

        {direction === "tag-to-tags" && (
          <div className="sr-field sr-field--stacked">
            <label className="sr-field__label" htmlFor="convert-source">
              Source tag
            </label>
            <select
              id="convert-source"
              className="sr-input"
              data-testid="convert-source"
              value={sourceTag}
              onChange={(event) => choose({ sourceTag: event.target.value as ConvertSourceTag })}
            >
              {CONVERT_SOURCE_TAGS.map((tag) => (
                <option key={tag.key} value={tag.key}>
                  {tag.label}
                </option>
              ))}
            </select>
          </div>
        )}

        <div className="sr-field sr-field--stacked">
          <label className="sr-field__label" htmlFor="convert-pattern">
            {direction === "tags-to-filename" ? "Filename template" : "Pattern"}
          </label>
          <input
            id="convert-pattern"
            className="sr-input"
            data-testid="convert-pattern"
            spellCheck={false}
            placeholder={
              direction === "tags-to-filename"
                ? "%{track}% - %{title}%%{ext}%"
                : "%{track}% - %{title}%"
            }
            value={pattern}
            onChange={(event) => choose({ pattern: event.target.value })}
          />
          <p className="sr-field__static">
            Use placeholders like %&#123;track&#125;% and %&#123;title&#125;% with the
            separators around them. Name templates keep the extension with %&#123;ext&#125;%.
          </p>
        </div>

        <h3 className="sr-section__title">Preview</h3>
        <div className="sr-field" data-testid="convert-preview">
          {!preview ? (
            <p className="sr-field__static">Select a file to convert.</p>
          ) : preview.error ? (
            <p className="sr-field__static sr-field__static--error" data-testid="convert-preview-error">
              {preview.error}
            </p>
          ) : (
            <>
              <p className="sr-field__static">
                From <code>{preview.input}</code>
              </p>
              <p className="sr-field__static">
                To <code>{preview.output}</code>
              </p>
              {Object.keys(preview.fields).length > 0 && (
                <ul className="sr-chips" data-testid="convert-preview-fields">
                  {Object.entries(preview.fields).map(([key, value]) => (
                    <li key={key} className="sr-chip">
                      <span className="sr-cell--muted">{key.toUpperCase()}</span>=
                      <code>{String(value)}</code>
                    </li>
                  ))}
                </ul>
              )}
              {preview.isNoChange && (
                <p className="sr-field__static" data-testid="convert-preview-nochange">
                  No change — the result is identical to the current value.
                </p>
              )}
            </>
          )}
        </div>
        {warnings.map((line) => (
          <p key={line} className="sr-field__static sr-field__static--warning" role="status">
            {line}
          </p>
        ))}

        <p className="sr-field__static">
          {selectedCount > 0
            ? `${selectedCount} selected track(s).`
            : `No selection, so this covers all ${tracks.length} track(s) in the album.`}
        </p>

        <button
          type="button"
          className="sr-btn sr-btn--primary"
          data-testid="convert-apply"
          disabled={busy || !canConvert}
          title={!canConvert && preview?.error ? preview.error : undefined}
          onClick={() => void apply()}
        >
          {busy ? "Converting…" : convertLabel}
        </button>
        {message && (
          <p className="sr-banner sr-banner--notice" data-testid="convert-result">
            {message}
          </p>
        )}
      </section>
    </ToolDrawer>
  );
}
