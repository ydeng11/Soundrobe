import React, { useEffect, useState } from "react";
import type {
  AutoTagFieldReviewDecision,
  AutoTagReviewArtwork,
  AutoTagReviewDetail,
} from "../../../src/shared/desktop-api";
import { confirmAction } from "../utils/confirm";

interface Props {
  reviewId: string;
  busy: boolean;
  onActing?: (acting: boolean) => void;
  onRetry: (albumPath: string) => void;
  onSearch: (albumPath: string) => void;
  onChanged: (review: AutoTagReviewDetail) => void | Promise<void>;
  onRecoveryResolved?: (reviewId: string) => void;
}
const buttonClass =
  "rounded-sm border border-border px-3 py-1.5 text-xs hover:bg-surface-hover disabled:opacity-50";
function label(key: string) {
  return key
    .replace(/([a-z])([A-Z])/g, "$1 $2")
    .replace(/_/g, " ")
    .replace(/^./, (c) => c.toUpperCase());
}
function valueText(value: unknown): string {
  if (value === null || value === undefined || value === "") return "—";
  if (Array.isArray(value)) return value.map(valueText).join("\n") || "—";
  if (typeof value === "object")
    return Object.entries(value)
      .map(([key, item]) => `${label(key)}: ${valueText(item)}`)
      .join("\n");
  return String(value);
}
function Artwork({
  reviewId,
  art,
}: {
  reviewId: string;
  art: AutoTagReviewArtwork;
}) {
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState(art.error);
  const [expanded, setExpanded] = useState(false);
  const enlargeRef = React.useRef<HTMLButtonElement>(null);
  const closePreview = () => {
    setExpanded(false);
    enlargeRef.current?.focus();
  };
  useEffect(() => {
    let cancelled = false;
    window.api
      .getAutoTagReviewArtwork(reviewId, art.id)
      .then((result) => {
        if (!cancelled) setUrl(result);
      })
      .catch((err) => {
        if (!cancelled) setError(String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [reviewId, art.id]);
  return (
    <figure className="rounded-sm border border-border p-2 min-w-0">
      {url && (
        <button
          type="button"
          ref={enlargeRef}
          aria-label={`Enlarge ${art.label}`}
          onClick={() => setExpanded(true)}
        >
          <img src={url} alt={art.label} className="h-32 w-40 object-contain" />
        </button>
      )}
      {!url && !error && <p>Loading artwork…</p>}
      {error && (
        <p role="alert" className="text-red-600 break-words">
          Artwork unavailable: {error}
        </p>
      )}
      <figcaption className="break-all text-xs">
        {art.label}
        <br />
        {label(art.source)}
        {art.width && art.height ? ` · ${art.width} × ${art.height}` : ""}
      </figcaption>
      {expanded && url && (
        <div
          role="dialog"
          aria-label="Artwork preview"
          aria-modal="true"
          className="fixed inset-0 z-[70] bg-black/90 flex flex-col items-center justify-center p-6"
          onClick={(event) => {
            event.stopPropagation();
            closePreview();
          }}
          onKeyDown={(event) => {
            if (event.key === "Tab") {
              event.preventDefault();
              event.stopPropagation();
              event.currentTarget.querySelector("button")?.focus();
            }
            if (event.key === "Escape") {
              event.stopPropagation();
              closePreview();
            }
          }}
        >
          <button
            autoFocus
            type="button"
            className="text-white mb-3"
            onClick={closePreview}
          >
            Close artwork
          </button>
          <img
            src={url}
            alt={art.label}
            className="max-h-[85vh] max-w-full object-contain"
          />
        </div>
      )}
    </figure>
  );
}

export function AutoTagReview({
  reviewId,
  busy,
  onRetry,
  onSearch,
  onChanged,
  onActing,
  onRecoveryResolved,
}: Props) {
  const [review, setReview] = useState<AutoTagReviewDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [acting, setActing] = useState(false);
  const [allMetadata, setAllMetadata] = useState(false);
  const [artworkOpen, setArtworkOpen] = useState(false);
  const [recoveryResolved, setRecoveryResolved] = useState(false);
  useEffect(() => {
    let cancelled = false;
    setReview(null);
    setError(null);
    setLoading(true);
    setAllMetadata(false);
    window.api
      .getAutoTagReview(reviewId)
      .then((result) => {
        if (!cancelled) setReview(result);
      })
      .catch((err) => {
        if (!cancelled) setError(String(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [reviewId]);
  async function decide(revert: boolean) {
    if (!review || acting || busy) return;
    if (
      revert &&
      !(await confirmAction(
        "Restore this album’s auto-tag changes, including lyrics and artwork? Later edits will prevent restoration.",
      ))
    )
      return;
    setActing(true);
    onActing?.(true);
    setError(null);
    try {
      const updated = await (revert
        ? window.api.revertAutoTagReview(reviewId)
        : window.api.markAutoTagReviewed(reviewId));
      setReview(updated);
      await onChanged(updated);
    } catch (err) {
      setError(String(err));
      if (revert) {
        try {
          setReview(await window.api.getAutoTagReview(reviewId));
        } catch {
          // Keep the original error and the existing review visible.
        }
      }
    } finally {
      setActing(false);
      onActing?.(false);
    }
  }
  async function keepRecoveryFile(path: string, sha256: string) {
    if (acting || busy || !(await confirmAction(
      `Keep the current contents of ${path}? This closes its interrupted-write review and retains the recovery backup.`,
    ))) return;
    setActing(true);
    onActing?.(true);
    setError(null);
    try {
      const updated = await window.api.keepAutoTagRecoveryFile(reviewId, path, sha256);
      if (updated) {
        setReview(updated);
      } else {
        setRecoveryResolved(true);
        onRecoveryResolved?.(reviewId);
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setActing(false);
      onActing?.(false);
    }
  }
  if (loading) return <p className="p-4">Loading album review…</p>;
  if (recoveryResolved) return <p className="p-4" role="status">The current file was kept. Its interrupted-write review is closed.</p>;
  if (!review)
    return (
      <p role="alert" className="p-4 text-red-600">
        {error ?? "Review unavailable"}
      </p>
    );
  const rawFieldDecisions = review.result?.fieldReview;
  const fieldDecisions: AutoTagFieldReviewDecision[] = Array.isArray(rawFieldDecisions)
    ? rawFieldDecisions
    : [];
  const wroteTracks = typeof review.result?.written === "number" && review.result.written > 0;
  const fieldReviewOnly =
    typeof review.result?.reasonCode === "string" &&
    review.result.reasonCode.startsWith("field_review_");
  const skipped = !fieldReviewOnly && !review.recoveryRequired &&
    review.outcome === "needs_review" && !wroteTracks;
  const candidate = review.result?.candidate;
  const inferredGenre =
    !review.fieldReviews && candidate && typeof candidate === "object" &&
    "assisted_genre" in candidate && candidate.assisted_genre &&
    "genre" in candidate && typeof candidate.genre === "string"
      ? candidate.genre : null;
  const paths = Array.from(
    new Set(
      [...review.before.tracks, ...review.after.tracks, ...(review.fieldReviews ?? [])].map(
        (track) => track.path,
      ),
    ),
  );
  return (
    <section className="p-4 stack-y-4 text-sm" aria-label="Album review">
      <div>
        <h3 className="font-semibold break-all">{review.albumPath}</h3>
        <p>
          {label(review.outcome)} · {label(review.decision)}
        </p>
        {skipped && (
          <p className="text-amber-700">
            No changes written — no authoritative metadata match was available.
          </p>
        )}
        {review.recoveryRequired ? (
          <p className="text-amber-700">{review.canRevert ? "An album reversal was interrupted. Resume it to restore the remaining files." : "Resolve the interrupted write before running auto-tag again."}</p>
        ) : review.recovered ? (
          <p className="text-xs text-text-secondary">This review shows the assisted fields saved by the earlier run.</p>
        ) : fieldReviewOnly && !wroteTracks ? null : (
          <p className="text-xs text-text-muted">
            Full album undo is available until Soundrobe exits.
          </p>
        )}
        {inferredGenre && (
          <p className="text-xs font-medium">
            AI-inferred genre is not provider-verified. Keeping changes acknowledges review, not verification.
          </p>
        )}
      </div>
      {error && (
        <p role="alert" className="text-red-600">
          {error}
        </p>
      )}
      {[...review.errors, ...review.before.errors, ...review.after.errors].map(
        (item, i) => (
          <p role="alert" key={i} className="text-red-600 break-words">
            {item}
          </p>
        ),
      )}
      {review.recoveryRequired && !review.canRevert && (
        <div className="stack-y-2">
          <p>Only files recorded for recovery are shown. Review the current metadata before deciding.</p>
          {review.recoveryFiles?.map((file) => (
            <section key={file.path} className="rounded-sm border border-border p-2">
              <p className="break-all">{file.path}</p>
              {file.currentMetadata && (
                <details>
                  <summary className="cursor-pointer">Current metadata</summary>
                  <pre className="whitespace-pre-wrap break-words text-xs">{valueText(file.currentMetadata)}</pre>
                </details>
              )}
              {file.currentSha256 ? (
                <button type="button" className={buttonClass} disabled={acting || busy}
                  onClick={() => void keepRecoveryFile(file.path, file.currentSha256!)}>
                  Keep current file
                </button>
              ) : <p>{file.unavailableReason ?? "Current file is unavailable for review."}</p>}
            </section>
          ))}
        </div>
      )}
      <div className="flex gap-2 flex-wrap">
        {review.decision !== "reverted" && !review.recoveryRequired && (!fieldReviewOnly || wroteTracks) && (
          <button
            type="button"
            className={buttonClass}
            disabled={
              acting ||
              busy ||
              review.outcome === "running" ||
              review.decision === "kept"
            }
            onClick={() => void decide(false)}
          >
            {skipped ? "Keep current metadata" : "Keep changes"}
          </button>
        )}
        {review.canRevert && (
          <button
            type="button"
            className={buttonClass}
            disabled={acting || busy}
            onClick={() => void decide(true)}
          >
            {review.recoveryRequired ? "Resume album reversal" : "Revert album"}
          </button>
        )}
        {skipped && (
          <>
            <button
              type="button"
              className={buttonClass}
              disabled={acting || busy}
              onClick={() => onRetry(review.albumPath)}
            >
              Retry auto-tag
            </button>
            <button
              type="button"
              className={buttonClass}
              disabled={acting || busy}
              onClick={() => onSearch(review.albumPath)}
            >
              Find release manually
            </button>
          </>
        )}
        {acting && <span role="status">Updating review…</span>}
      </div>
      {review.result && (
        <details open>
          <summary className="font-medium cursor-pointer">
            Matching evidence and diagnostics
          </summary>
          <dl className="grid grid-cols-[minmax(100px,1fr)_3fr] gap-2 mt-2">
            {Object.entries(review.result).filter(([key]) => key !== "fieldReview").map(([key, value]) => (
              <React.Fragment key={key}>
                <dt className="text-text-muted">{label(key)}</dt>
                <dd className="whitespace-pre-wrap break-words min-w-0">
                  {valueText(value)}
                </dd>
              </React.Fragment>
            ))}
          </dl>
        </details>
      )}
      {!review.recovered && <div className="flex gap-2">
        <button
          type="button"
          className={buttonClass}
          aria-pressed={!allMetadata}
          onClick={() => setAllMetadata(false)}
        >
          Changes only
        </button>
        <button
          type="button"
          className={buttonClass}
          aria-pressed={allMetadata}
          onClick={() => setAllMetadata(true)}
        >
          All metadata
        </button>
      </div>}
      {review.decision === "reverted" && (
        <p>
          Restored. The comparison below records what this auto-tag run changed.
        </p>
      )}
      {fieldDecisions.length > 0 && (
        <section aria-label="Field decisions">
          <h4 className="font-semibold">Field review</h4>
          <table className="w-full text-xs">
            <thead>
              <tr>
                <th scope="col" className="text-left">Track</th>
                <th scope="col" className="text-left">Field</th>
                <th scope="col" className="text-left">Decision and evidence</th>
              </tr>
            </thead>
            <tbody>
              {fieldDecisions.map((entry) => (
                <tr key={JSON.stringify([entry.fileName, entry.field])}>
                  <td className="p-1 align-top break-all">{entry.fileName}</td>
                  <td className="p-1 align-top">{label(entry.field)}</td>
                  <td className="p-1 align-top break-all">
                    {label(entry.status)} · {label(entry.reason)}
                    {entry.value !== null && <span className="block">{valueText(entry.value)}</span>}
                    {entry.suggestion && (
                      <div className={entry.suggestion.lowConfidence ? "mt-1 border-l-2 border-amber-500 pl-2" : "mt-1"}>
                        <span className="block font-semibold">
                          AI suggestion · {valueText(entry.suggestion.value)}
                        </span>
                        <span className="block">
                          {entry.suggestion.lowConfidence ? "Low confidence · " : ""}
                          {entry.suggestion.confidence === null
                            ? "Confidence unavailable"
                            : `${Math.round(entry.suggestion.confidence * 100)}%`}
                          {entry.status === "applied"
                            ? entry.value === entry.suggestion.value
                              ? " · Matches written value" : " · Another value applied"
                            : " · Field unchanged"}
                        </span>
                        <span className="block">{entry.suggestion.explanation}</span>
                      </div>
                    )}
                    {entry.sources.map((source) => <span key={source} className="block">{source}</span>)}
                    {entry.research?.evidenceNeeded && (
                      <span className="block">{entry.research.evidenceNeeded}</span>
                    )}
                    {entry.research?.sources.map((source, index) => (
                      <span key={`${source.source}-${index}`} className="block">
                        {[source.date, source.format, source.medium && `Disc ${source.medium}`,
                          source.position && `Track ${source.position}`, source.source].filter(Boolean).join(" · ")}
                      </span>
                    ))}
                    {entry.error && <span className="block">{entry.error}</span>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      )}
      <div className="stack-y-2">
        {paths.map((path) => {
          const fieldReviews = review.fieldReviews?.filter((field) => field.path === path) ?? [];
          const before: Record<string, unknown> =
            review.before.tracks.find((track) => track.path === path) ?? {};
          const after: Record<string, unknown> =
            review.after.tracks.find((track) => track.path === path) ?? {};
          const keys = Array.from(
            new Set([...Object.keys(before), ...Object.keys(after), ...fieldReviews.map((field) => field.field)]),
          ).filter((key) => key !== "path");
          const comparable =
            review.before.tracks.some((track) => track.path === path) &&
            review.after.tracks.some((track) => track.path === path);
          const changed = comparable
            ? keys.filter(
                (key) =>
                  JSON.stringify(before[key] ?? null) !==
                  JSON.stringify(after[key] ?? null),
              )
            : [];
          const visible = allMetadata
            ? keys
            : keys.filter((key) => changed.includes(key) || fieldReviews.some((field) => field.field === key));
          return (
            <details
              key={path}
              open={visible.length > 0}
              className="rounded-sm border border-border p-2"
            >
              <summary className="cursor-pointer break-all">
                {path.split(/[\\/]/).pop()} · {changed.length} changed field
                {changed.length === 1 ? "" : "s"}
              </summary>
              <p className="text-xs text-text-muted break-all my-1">{path}</p>
              {!comparable && (
                <p className="text-amber-700">
                  Complete before/after comparison unavailable for this track.
                </p>
              )}
              {visible.length ? (
                <table className="w-full table-fixed text-xs">
                  <thead>
                    <tr>
                      <th className="text-left w-1/5">Field</th>
                      <th className="text-left">Before auto-tag</th>
                      <th className="text-left">After auto-tag</th>
                    </tr>
                  </thead>
                  <tbody>
                    {visible.map((key) => {
                      const fieldReview = fieldReviews.find((field) => field.field === key);
                      return (
                        <tr
                          key={key}
                          className={
                            fieldReview?.state === "open"
                              ? "border-l-2 border-amber-500 bg-amber-500/10"
                              : changed.includes(key) ? "bg-amber-500/10" : ""
                          }
                        >
                          <th className="text-left align-top p-1 font-normal">
                            {label(key)}
                            {key === "genre" && inferredGenre &&
                              !String(before[key] ?? "").trim() && after[key] === inferredGenre && (
                              <span className="block font-semibold">AI-inferred · unverified</span>
                            )}
                          </th>
                          <td className="align-top p-1 whitespace-pre-wrap break-words">
                            {valueText(fieldReview ? fieldReview.before : before[key])}
                          </td>
                          <td className="align-top p-1 whitespace-pre-wrap break-words">
                            {valueText(fieldReview ? fieldReview.after : after[key])}
                            {fieldReview && (
                              <>
                                <span className="mt-1 block font-semibold">
                                  {fieldReview.state === "open"
                                    ? "AI-assisted · review pending"
                                    : "AI-assisted · reviewed"}
                                </span>
                                <span className="block">{fieldReview.source}</span>
                              </>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              ) : (
                <p>No metadata changes.</p>
              )}
            </details>
          );
        })}
      </div>
      {!review.recovered && <details onToggle={(event) => setArtworkOpen(event.currentTarget.open)}>
        <summary className="font-medium cursor-pointer">
          Artwork — before and after ({review.before.artworks.length} /{" "}
          {review.after.artworks.length})
        </summary>
        {artworkOpen && (
          <div className="grid grid-cols-2 gap-4 mt-2">
            {(["before", "after"] as const).map((side) => (
              <div key={side}>
                <h4 className="font-medium mb-2">{label(side)} auto-tag</h4>
                <div className="flex flex-wrap gap-2">
                  {review[side].artworks.length === 0 ? (
                    <p>No artwork found.</p>
                  ) : (
                    review[side].artworks.map((art, index) => (
                      <Artwork
                        key={`${art.id}-${index}`}
                        reviewId={reviewId}
                        art={art}
                      />
                    ))
                  )}
                </div>
              </div>
            ))}
          </div>
        )}
      </details>}
    </section>
  );
}
