// @vitest-environment jsdom
/**
 * Background tagging, Monitoring and Settings.
 *
 * These tests encode *why* the surface exists rather than just what it renders:
 * an unattended writer must be configurable, its schedule must not be storable
 * in a state where it can never fire, its history must reflect runs that
 * really happened, and a refusal must be visible instead of silent.
 */

import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MonitoringView } from "../../src/web/MonitoringView";
import { SettingsView, SCHEDULE_PRESETS } from "../../src/web/SettingsView";
import { WorkspaceSettingsDrawer } from "../../src/web/WorkspaceSettingsDrawer";
import { TrackTable } from "../../src/web/TrackTable";
import { WebShell } from "../../src/web/WebShell";
import { albumNameOf } from "../../src/web/review";
import type {
  BackgroundTaggingSettings,
  MonitoredRelease,
  MonitoringLog,
  MonitoringStatus,
} from "../../src/shared/web-adapter";
import type { TrackData } from "../../src/shared/desktop-api";

afterEach(() => cleanup());

const webStyles = readFileSync("src/web/web.css", "utf8");

const SETTINGS: BackgroundTaggingSettings = {
  enabled: true,
  schedule: "0 0 * * *",
  directories: [],
  watchEnabled: false,
  skipUnchanged: true,
};

function status(overrides: Partial<MonitoringStatus> = {}): MonitoringStatus {
  return {
    ...SETTINGS,
    nextRunAt: "2026-09-19 0:00:00.0",
    effectiveDirectories: ["/library/Music"],
    running: [],
    recentRuns: [],
    ...overrides,
  };
}

function emptyLog(): MonitoringLog {
  return { path: "/data/soundrobe.log", totalLines: 0, lines: [] };
}

describe("Monitoring", () => {
  it("orients an operator before they choose a monitoring view", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    expect(await screen.findByRole("heading", { level: 1, name: "Monitoring" })).toBeTruthy();
    expect(screen.getByText(/Track background tagging and review albums that need attention/i)).toBeTruthy();
    expect(screen.getByText("Release status includes tag scans. Run details show what was verified during each recorded run.")).toBeTruthy();
  });

  it("sets text tiles such as Next run apart from count tiles so the value stays on one line", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => ({ ...status(), nextRunAt: "2999-01-01T00:00:00.000Z" })}
        loadReleases={async () => ({ releases: [{ path: "/library/A/B", status: "needs_review" }] })}
        readLog={async () => emptyLog()}
      />,
    );

    const nextRun = await screen.findByTestId("monitoring-tile-next-run");
    expect(nextRun.querySelector(".sr-summary__value")?.classList.contains("sr-summary__value--text")).toBe(true);
    const count = await screen.findByTestId("monitoring-tile-needs_review");
    expect(count.querySelector(".sr-summary__value")?.classList.contains("sr-summary__value--text")).toBe(false);
  });

  it("shows a retry for a failed refresh and keeps the last known context", async () => {
    const loadStatus = vi.fn(async () => status()).mockRejectedValueOnce(new Error("Status unavailable"));
    render(<MonitoringView refreshMs={0} loadStatus={loadStatus}
      loadReleases={async () => ({ releases: [] })} readLog={async () => emptyLog()} />);

    expect((await screen.findByRole("alert")).textContent).toContain("Status unavailable");
    expect(screen.getByTestId("monitoring-tile-enabled").textContent).toContain("Unknown");
    fireEvent.click(screen.getByRole("button", { name: "Retry refresh" }));
    await screen.findByTestId("monitoring-freshness");

    loadStatus.mockRejectedValueOnce(new Error("Offline"));
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect((await screen.findByRole("alert")).textContent).toContain("Offline");
    expect(screen.getByTestId("monitoring-tile-enabled").textContent).toContain("On");
  });

  it("keeps AI-written releases visible until the operator acknowledges review", async () => {
    const albumPath = "/library/Music/Artist/Album";
    let acknowledged = false;
    const markReviewed = vi.fn(async () => {
      acknowledged = true;
    });

    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: acknowledged ? [] : [{ path: albumPath, status: "needs_review" }],
        })}
        markReviewed={markReviewed}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    fireEvent.click(await screen.findByTestId(`release-review-${albumPath}`));
    await waitFor(() => expect(markReviewed).toHaveBeenCalledWith(albumPath));
    await waitFor(() =>
      expect(screen.queryByTestId(`release-review-${albumPath}`)).toBeNull(),
    );
  });

  // "Needs review" with no explanation leaves the operator guessing, and forty
  // raw codes are no better. The row names one of seven plain groups; the
  // specific reason and the raw code stay reachable for support in the details.
  it("says why a release needs review, in a plain group, with the code in the details", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [
            { path: "/library/A/One", status: "needs_review", reason: "provider_incomplete" },
            { path: "/library/A/Two", status: "needs_review" },
          ],
        })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    const groups = await screen.findAllByTestId("release-group");
    expect(groups.map((group) => group.textContent)).toEqual(["Lookup didn't finish", "Needs a look"]);

    fireEvent.focus(screen.getAllByRole("button", { name: /Details/ })[0]);
    expect(screen.getByTestId("release-reason").textContent).toBe(
      "Catalogue search did not finish; it can be resumed",
    );
    expect(screen.getByTestId("release-code").textContent).toBe("provider_incomplete");
  });

  // The screen is where the diagnosis reaches the operator: the specific
  // sentence shows, with the raw code kept for support.
  it("shows the specifics of a layout finding", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [
            {
              path: "/library/The killer/Hot Fuss",
              status: "needs_review",
              reason: "provider_incomplete",
              finding: {
                kind: "artistFolderMisspelt",
                folder: "The killer",
                providerArtist: "The Killers",
              },
            },
          ],
        })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    fireEvent.focus(await screen.findByRole("button", { name: /Details/ }));
    const finding = await screen.findByTestId("release-finding");
    expect(finding.textContent).toBe(
      'Artist folder "The killer" may be misspelt; the catalogue says "The Killers"',
    );
    // The finding is a likely cause, not the run's verdict: the run's own
    // reason stays on screen beside it.
    expect(screen.getByTestId("release-code").textContent).toBe("provider_incomplete");
    expect(screen.getByTestId("release-reason")).toBeTruthy();
  });

  // With no run reason the server sends the finding's own code; wording it a
  // second time under the specific sentence would only repeat it.
  it("does not repeat a layout finding as its own reason", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [
            {
              path: "/library/Odd/Deep/Album",
              status: "needs_review",
              reason: "unplaceable_path",
              finding: { kind: "unplaceablePath" },
            },
          ],
        })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    fireEvent.focus(await screen.findByRole("button", { name: /Details/ }));
    await screen.findByTestId("release-finding");
    expect(screen.queryByTestId("release-reason")).toBeNull();
  });

  const conflicted = {
    path: "/library/Kean/Live",
    status: "needs_review" as const,
    reason: "ambiguous_edition",
    finding: { kind: "albumArtistConflict" as const, expected: "Kean", found: ["Keane"] },
  };

  async function openReleases(
    releases: MonitoredRelease[],
    actions: Partial<React.ComponentProps<typeof MonitoringView>> = {},
  ) {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases })}
        readLog={async () => emptyLog()}
        {...actions}
      />,
    );
    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    await screen.findAllByTestId("release-row");
  }

  // This write replaces tags in every file of the folder. One stray click on
  // the list must not do it, and the operator has to see what is replaced.
  it("writes the album artist only after the operator opens the fix and approves it", async () => {
    const setAlbumArtist = vi.fn(async () => ({ tracksWritten: 1 }));
    await openReleases([conflicted], { setAlbumArtist });
    expect(screen.queryByTestId("release-set-album-artist")).toBeNull();

    fireEvent.click(screen.getByTestId(`release-resolve-${conflicted.path}`));
    expect(setAlbumArtist).not.toHaveBeenCalled();
    expect(screen.getByTestId("release-resolve-panel").textContent).toContain("Keane");

    fireEvent.click(screen.getByTestId("release-set-album-artist"));
    await waitFor(() => expect(setAlbumArtist).toHaveBeenCalledWith(conflicted.path, "Kean"));
    await waitFor(() => expect(screen.queryByTestId("release-resolve-panel")).toBeNull());
  });

  const heldByAi = {
    path: "/library/Avril Lavigne/Head Above Water",
    status: "needs_review" as const,
    reason: "ai_fallback",
    proposal: {
      runId: "run-7",
      confidence: 0.78,
      tracks: [
        {
          file: "01 head above water.flac",
          title: "Head Above Water",
          artist: "Avril Lavigne & We The Kings",
          artists: ["Avril Lavigne", "We The Kings"],
        },
      ],
    },
  };

  // The model was unsure, so a person decides. They must see what would be
  // written before approving, and the approval names the run they saw.
  it("applies a held AI proposal only after showing what it would write", async () => {
    const applyAiProposal = vi.fn(async () => ({ tracksWritten: 1 }));
    await openReleases([heldByAi], { applyAiProposal });
    fireEvent.click(screen.getByTestId(`release-resolve-${heldByAi.path}`));
    const panel = screen.getByTestId("release-resolve-panel").textContent;
    expect(panel).toContain("78%");
    expect(panel).toContain("01 head above water.flac");
    expect(panel).toContain("Head Above Water — Avril Lavigne & We The Kings");
    expect(applyAiProposal).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId("release-apply-ai-proposal"));
    await waitFor(() => expect(applyAiProposal).toHaveBeenCalledWith(heldByAi.path, "run-7"));
    await waitFor(() => expect(screen.queryByTestId("release-resolve-panel")).toBeNull());
  });

  it("offers no AI approval for an album without a held proposal", async () => {
    await openReleases([conflicted]);
    fireEvent.click(screen.getByTestId(`release-resolve-${conflicted.path}`));
    expect(screen.queryByTestId("release-apply-ai-proposal")).toBeNull();
  });

  // The four actions are the whole decision: take the suggestion, try again
  // later, fix it by hand, or call it done. Each must reach its own command.
  it("accepts a held AI proposal straight from the row, as the run it was shown", async () => {
    const applyAiProposal = vi.fn(async () => ({ tracksWritten: 1 }));
    await openReleases([heldByAi], { applyAiProposal });
    fireEvent.click(screen.getByRole("button", { name: "Accept" }));
    await waitFor(() => expect(applyAiProposal).toHaveBeenCalledWith(heldByAi.path, "run-7"));
  });

  it("opens the fix for an Accept on a finding instead of changing anything", async () => {
    const setAlbumArtist = vi.fn(async () => ({ tracksWritten: 1 }));
    await openReleases([conflicted], { setAlbumArtist });
    fireEvent.click(screen.getByRole("button", { name: "Accept" }));
    expect(screen.getByTestId("release-resolve-panel")).toBeTruthy();
    expect(setAlbumArtist).not.toHaveBeenCalled();
  });

  it("offers no Accept when nothing is proposed and nothing is fixable", async () => {
    await openReleases([{ path: "/library/A/One", status: "needs_review", reason: "provider_incomplete" }]);
    expect(screen.queryByRole("button", { name: "Accept" })).toBeNull();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
  });

  it("retries one album and says it is queued for the next pass", async () => {
    const retryRelease = vi.fn(async () => ({}));
    await openReleases([conflicted], { retryRelease });
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(retryRelease).toHaveBeenCalledWith(conflicted.path));
    expect(await screen.findByText(/next background pass/)).toBeTruthy();
  });

  it("marks a review done through the acknowledgement command", async () => {
    const markReviewed = vi.fn(async () => ({}));
    await openReleases([conflicted], { markReviewed });
    fireEvent.click(screen.getByRole("button", { name: "Mark done" }));
    await waitFor(() => expect(markReviewed).toHaveBeenCalledWith(conflicted.path));
  });

  // Fixing tags used to mean leaving Monitoring for Workspace. The dialog keeps
  // the operator on the review list they are working through.
  it("opens the album edit dialog for Edit tags instead of navigating away", async () => {
    const onOpenAlbum = vi.fn();
    const api = {
      readDirectory: vi.fn(async () => ({ path: conflicted.path, name: "B", subdirs: [], tracks: [], audioCount: 0 })),
      listDirectory: vi.fn(async () => []),
      getCoverDataUrl: vi.fn(async () => null),
      writeTracks: vi.fn(),
      readExtraTags: vi.fn(),
    };
    await openReleases([conflicted], { onOpenAlbum, api });
    fireEvent.click(screen.getByRole("button", { name: "Edit tags" }));

    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain(albumNameOf(conflicted.path));
    expect(api.readDirectory).toHaveBeenCalledWith(conflicted.path);
    expect(onOpenAlbum).not.toHaveBeenCalled();
  });

  it("offers Edit tags even where albums cannot be opened in the workspace", async () => {
    await openReleases([conflicted]);
    expect(screen.getByRole("button", { name: "Edit tags" })).toBeTruthy();
  });

  // The tooltip is the operator's whole basis for deciding, so it must be
  // reachable without a mouse, say what each action does, and load the last
  // run's evidence only once someone looks.
  it("opens the details on focus with evidence loaded once, and closes on Escape", async () => {
    const loadEvidence = vi.fn(async () => ({
      path: heldByAi.path,
      runId: "run-7",
      evidence: { providerAttempts: [{ provider: "musicbrainz", status: "no_match" }] },
    }));
    await openReleases([heldByAi], { loadEvidence });
    expect(loadEvidence).not.toHaveBeenCalled();
    const trigger = screen.getByRole("button", { name: /Details/ });
    fireEvent.focus(trigger);

    const tip = await screen.findByRole("tooltip");
    expect(trigger.getAttribute("aria-describedby")).toBe(tip.id);
    expect(tip.textContent).toContain("AI guessed the tags");
    expect(tip.textContent).toContain("78%");
    expect(tip.textContent).toContain("Head Above Water");
    expect(tip.textContent).toContain("Accept:");
    expect(tip.textContent).toContain("Mark done:");
    await waitFor(() => expect(tip.textContent).toContain("musicbrainz: no_match"));

    fireEvent.keyDown(trigger, { key: "Escape" });
    expect(screen.queryByRole("tooltip")).toBeNull();
    fireEvent.focus(trigger);
    await screen.findByRole("tooltip");
    expect(loadEvidence).toHaveBeenCalledTimes(1);
  });

  // The details are pinned to the window, so a page scroll would leave them
  // floating over another row; reading a long body must not close it.
  it("closes the details when the page scrolls, but not when the details scroll", async () => {
    await openReleases([heldByAi]);
    const trigger = screen.getByRole("button", { name: /Details/ });
    fireEvent.focus(trigger);
    const tip = await screen.findByRole("tooltip");

    fireEvent.scroll(tip);
    expect(screen.queryByRole("tooltip")).not.toBeNull();
    fireEvent.scroll(window);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("says so when the evidence cannot be loaded, rather than leaving the details empty", async () => {
    const loadEvidence = vi.fn(async () => {
      throw new Error("worker unavailable");
    });
    await openReleases([conflicted], { loadEvidence });
    fireEvent.focus(screen.getByRole("button", { name: /Details/ }));
    expect(await screen.findByText(/worker unavailable/)).toBeTruthy();
  });

  const misspelt = {
    path: "/library/The killer/Hot Fuss",
    status: "needs_review" as const,
    finding: {
      kind: "artistFolderMisspelt" as const,
      folder: "The killer",
      providerArtist: "The Killers",
    },
  };
  const renamePlan = {
    moves: [{ from: "/library/The killer", to: "/library/The Killers" }],
    albums: ["Hot Fuss", "Sam's Town"],
  };

  // Renaming an artist folder moves albums the operator did not click on. They
  // must be listed first, and what is approved is the list that was shown.
  it("moves folders only after showing every album the move takes along", async () => {
    const planFolders = vi.fn(async () => renamePlan);
    const moveFolders = vi.fn(async () => ({ path: "/library/The Killers/Hot Fuss" }));
    await openReleases([misspelt], { planFolders, moveFolders });
    expect(planFolders).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId(`release-resolve-${misspelt.path}`));
    const move = await screen.findByTestId("release-move-folders");
    const panel = screen.getByTestId("release-resolve-panel").textContent;
    expect(panel).toContain("The killer → The Killers");
    expect(panel).toContain("Sam's Town");
    expect(moveFolders).not.toHaveBeenCalled();
    fireEvent.click(move);
    await waitFor(() => expect(moveFolders).toHaveBeenCalledWith(misspelt.path, renamePlan));
    await waitFor(() => expect(screen.queryByTestId("release-resolve-panel")).toBeNull());
  });

  // An artist can have dozens of albums; naming each would bury the result.
  it("sums up a move of several folders by where they went", async () => {
    const moves = ["Hot Fuss", "Sawdust"].map((name) => ({
      from: `/library/Killers/${name}`,
      to: `/library/The Killers/${name}`,
    }));
    const planFolders = vi.fn(async () => ({ moves, albums: ["Hot Fuss", "Sawdust"] }));
    const moveFolders = vi.fn(async () => ({}));
    await openReleases([misspelt], { planFolders, moveFolders });
    fireEvent.click(screen.getByTestId(`release-resolve-${misspelt.path}`));
    fireEvent.click(await screen.findByTestId("release-move-folders"));
    expect(await screen.findByText(/^Moved 2 albums to The Killers;/)).toBeTruthy();
  });

  // Either side can hold the typo, and only the operator knows which. Offering
  // just the tag write would push a misspelt folder name into every file.
  it("offers the folder rename beside the tag write when the tags suggest one", async () => {
    const planFolders = vi.fn(async () => renamePlan);
    const unclear = {
      path: "/library/Kings of Leone/Youth",
      status: "needs_review" as const,
      finding: {
        kind: "albumArtistConflict" as const,
        expected: "Kings of Leone",
        found: ["Kings of Leon"],
        folderRename: "Kings of Leon",
      },
    };
    await openReleases([unclear, conflicted], { planFolders });
    fireEvent.click(screen.getByTestId(`release-resolve-${unclear.path}`));
    expect(await screen.findByTestId("release-move-folders")).toBeTruthy();
    expect(screen.getByTestId("release-set-album-artist")).toBeTruthy();

    fireEvent.click(screen.getByTestId(`release-resolve-${conflicted.path}`));
    expect(screen.getByTestId("release-set-album-artist")).toBeTruthy();
    expect(screen.queryByTestId("release-move-folders")).toBeNull();
    expect(planFolders).toHaveBeenCalledTimes(1);
  });

  // A refusal means the folders changed. Offering the same plan again would be
  // refused again, and the operator has not seen the new one.
  it("shows the new plan after a move was refused", async () => {
    const newer = { ...renamePlan, albums: ["Hot Fuss", "Sam's Town", "Sawdust"] };
    const planFolders = vi.fn(async () => newer).mockResolvedValueOnce(renamePlan);
    const moveFolders = vi.fn(async () => {
      throw new Error("the folders have changed since the preview");
    });
    await openReleases([misspelt], { planFolders, moveFolders });
    fireEvent.click(screen.getByTestId(`release-resolve-${misspelt.path}`));
    fireEvent.click(await screen.findByTestId("release-move-folders"));
    expect(await screen.findByText(/Sawdust/)).toBeTruthy();
    expect(screen.getByText("the folders have changed since the preview")).toBeTruthy();
  });

  // When the right place is taken there is nothing to approve, and the operator
  // needs to know which folder is in the way.
  it("says why when the folder cannot be moved, and offers no move", async () => {
    const planFolders = vi.fn(async () => {
      throw new Error("/library/The Killers/Hot Fuss already exists");
    });
    await openReleases([misspelt], { planFolders });
    fireEvent.click(screen.getByTestId(`release-resolve-${misspelt.path}`));
    expect(await screen.findByText(/Hot Fuss already exists/)).toBeTruthy();
    expect(screen.queryByTestId("release-move-folders")).toBeNull();
    expect(screen.getByTestId("release-mark-stems")).toBeTruthy();
  });

  // The server only accepts the value of an album artist conflict, so offering
  // the write for any other reason would be a button that always fails.
  it("offers only the marks when no album artist conflict was found", async () => {
    const markRelease = vi.fn(async () => ({}));
    const release = { path: "/library/Bootlegs/Live", status: "needs_review" as const };
    await openReleases([release], { markRelease });
    fireEvent.click(screen.getByTestId(`release-resolve-${release.path}`));
    expect(screen.queryByTestId("release-set-album-artist")).toBeNull();
    fireEvent.click(screen.getByTestId("release-mark-stems"));
    await waitFor(() => expect(markRelease).toHaveBeenCalledWith(release.path, "stems"));
  });

  // A refused write leaves the tags as they were; closing the panel would look
  // like success.
  it("keeps the fix open and says why when it is refused", async () => {
    const setAlbumArtist = vi.fn(async () => {
      throw new Error("this album's finding has changed");
    });
    await openReleases([conflicted], { setAlbumArtist });
    fireEvent.click(screen.getByTestId(`release-resolve-${conflicted.path}`));
    fireEvent.click(screen.getByTestId("release-set-album-artist"));
    expect(await screen.findByText("this album's finding has changed")).toBeTruthy();
    expect(screen.getByTestId("release-resolve-panel")).toBeTruthy();
  });

  // Marking takes an album out of tagging for good, so the list has to show
  // which albums those are and offer the way back.
  it("names a marked release and lets the operator take the mark off", async () => {
    const markRelease = vi.fn(async () => ({}));
    const release = {
      path: "/library/Bootlegs/Live",
      status: "marked" as const,
      mark: "unofficial" as const,
    };
    await openReleases([release], { markRelease });
    expect(screen.getByTestId("release-row").textContent).toContain("Unofficial");
    fireEvent.click(screen.getByTestId(`release-unmark-${release.path}`));
    await waitFor(() => expect(markRelease).toHaveBeenCalledWith(release.path, null));
  });

  // The count is the only trace of albums that were dropped from the list, so
  // it must appear when there are some and stay out of the way otherwise.
  it("mentions hidden album folders only when there are some", async () => {
    const { unmount } = render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [], missingFolders: 2 })}
        readLog={async () => emptyLog()}
      />,
    );
    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    expect((await screen.findByTestId("release-missing-folders")).textContent).toBe(
      "2 album folders no longer exist and are hidden.",
    );
    unmount();

    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [], missingFolders: 0 })}
        readLog={async () => emptyLog()}
      />,
    );
    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    await screen.findByTestId("release-count");
    expect(screen.queryByTestId("release-missing-folders")).toBeNull();
  });

  it("answers one question per tab instead of stacking every section", async () => {
    // Six stacked sections made the reader scroll past four irrelevant ones to
    // reach the one they wanted; each tab now owns exactly one question.
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    for (const id of ["overview", "releases", "logs"]) {
      expect(await screen.findByTestId(`monitoring-tab-${id}`)).toBeTruthy();
    }
    // Overview is the landing tab, so the schedule is readable without a click.
    expect(await screen.findByTestId("monitoring-schedule")).toBeTruthy();
    expect(screen.queryByTestId("monitoring-releases")).toBeNull();
    expect(screen.queryByTestId("monitoring-logs")).toBeNull();

    fireEvent.click(screen.getByTestId("monitoring-tab-releases"));
    expect(await screen.findByTestId("monitoring-releases")).toBeTruthy();
    // And the other panels do not linger behind it.
    expect(screen.queryByTestId("monitoring-schedule")).toBeNull();
  });

  it("reports the schedule that will actually fire and the coverage", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    expect(await screen.findByTestId("monitoring-schedule")).toBeTruthy();
    expect(screen.getByText("0 0 * * *")).toBeTruthy();
    expect(screen.getByText("/library/Music")).toBeTruthy();
    expect(
      screen.getByTestId("monitoring-schedule").querySelector(".sr-technical")?.classList,
    ).toContain("sr-technical--monitoring");
  });

  it("surfaces a refused run instead of silently doing nothing", async () => {
    // The service refuses when tagging is disabled, busy, or has nothing to
    // cover. Swallowing that would look identical to a successful start.
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status({ enabled: false })}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        runNow={async () => {
          throw new Error("background tagging is disabled");
        }}
      />,
    );

    const button = await screen.findByRole("button", { name: "Tag now" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
  });

  it("reports a start that was refused while still enabled", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        runNow={async () => {
          throw new Error("another auto-tag operation is already running");
        }}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Tag now" }));
    expect(
      await screen.findByText("another auto-tag operation is already running"),
    ).toBeTruthy();
  });

  it("renders recorded runs with their outcome", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () =>
          status({
            recentRuns: [
              {
                id: "bg-run-1",
                trigger: "schedule",
                startedAt: "2026-09-19 0:00:00.0",
                finishedAt: "2026-09-19 0:04:00.0",
                status: "completed",
                tagged: 7,
                failed: 0,
                message: "Tagged 7 of 9",
                taskId: "background-auto-tag-1",
                items: [],
                itemsTruncated: false,
              },
            ],
          })
        }
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    expect(await screen.findByTestId("monitoring-runs-table")).toBeTruthy();
    expect(screen.getByText("Tagged 7 of 9")).toBeTruthy();
    // The trigger is labelled per row, so a scheduled run is distinguishable
    // from a manual or watched one.
    expect(within(screen.getByTestId("monitoring-runs-table")).getByText("Schedule")).toBeTruthy();
  });

  it("shows which release a run failed on and why, which the counters cannot say", async () => {
    // "Tagged 1, 1 failed" tells an operator that something went wrong and
    // nothing about what. Without the per-release ledger they would be reading
    // the log file to find out.
    const retryFailed = vi.fn(async () => ({ taskId: "background-auto-tag-9" }));
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () =>
          status({
            recentRuns: [
              {
                id: "bg-run-1",
                trigger: "schedule",
                startedAt: "2026-09-19T00:00:00.000Z",
                finishedAt: "2026-09-19T00:04:00.000Z",
                status: "failed",
                tagged: 1,
                failed: 1,
                message: "Tagged 1, 1 failed: permission denied",
                taskId: null,
                items: [
                  { path: "/library/Album One", status: "healthy", authority: "discogs" },
                  {
                    path: "/library/Album Two",
                    status: "failed",
                    reason: "permission denied",
                  },
                ],
                itemsTruncated: false,
              },
            ],
          })
        }
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        retryFailed={retryFailed}
      />,
    );

    // The ledger is not in the way until it is asked for: the table stays a
    // one-line-per-run summary.
    await screen.findByTestId("monitoring-runs-table");
    expect(screen.queryByTestId("monitoring-run-detail-bg-run-1")).toBeNull();
    fireEvent.click(screen.getByTestId("monitoring-run-items-bg-run-1"));

    const detail = await screen.findByTestId("monitoring-run-detail-bg-run-1");
    expect(within(detail).getByText("Album Two")).toBeTruthy();
    expect(within(detail).getByText("permission denied")).toBeTruthy();
    // The source that supplied the tags is part of the answer to "what happened".
    expect(within(detail).getByText("via discogs")).toBeTruthy();
    // Only the release that needs action is retryable, so the button cannot send
    // the healthy one back through the tagger.
    expect(within(detail).getByText("Retry 1 release")).toBeTruthy();
  });

  it("retries the failed releases of the run it was opened from", async () => {
    const retryFailed = vi.fn(async () => ({ taskId: "background-auto-tag-9" }));
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () =>
          status({
            recentRuns: [
              {
                id: "bg-run-1",
                trigger: "schedule",
                startedAt: "2026-09-19T00:00:00.000Z",
                finishedAt: "2026-09-19T00:04:00.000Z",
                status: "failed",
                tagged: 0,
                failed: 2,
                message: "Tagged 0, 2 failed",
                taskId: null,
                items: [
                  { path: "/library/Album One", status: "failed", reason: "permission denied" },
                  { path: "/library/Album Two", status: "unreadable" },
                ],
                itemsTruncated: false,
              },
            ],
          })
        }
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        retryFailed={retryFailed}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-run-items-bg-run-1"));
    fireEvent.click(await screen.findByTestId("monitoring-run-retry-bg-run-1"));

    // The run id is what scopes the retry; without it the service would fall
    // back to the newest run and could retry something else entirely.
    await waitFor(() => expect(retryFailed).toHaveBeenCalledWith("bg-run-1"));
    // A refusal from the service has to reach the reader, not vanish.
    expect(await screen.findByText(/Retrying the releases that failed/)).toBeTruthy();
  });

  it("says when the ledger dropped releases rather than reading as complete", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () =>
          status({
            recentRuns: [
              {
                id: "bg-run-1",
                trigger: "manual",
                startedAt: "2026-09-19T00:00:00.000Z",
                finishedAt: "2026-09-19T00:04:00.000Z",
                status: "completed",
                tagged: 400,
                failed: 0,
                message: "Tagged 400 of 400",
                taskId: null,
                items: [{ path: "/library/Album One", status: "healthy" }],
                itemsTruncated: true,
              },
            ],
          })
        }
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-run-items-bg-run-1"));
    const summary = await screen.findByTestId("monitoring-run-items-summary");
    expect(summary.textContent).toContain("dropped");
  });

  it("says so when no run has happened rather than showing an empty table", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );
    expect(await screen.findByTestId("monitoring-runs-empty")).toBeTruthy();
  });

  it("classifies surveyed releases so untagged music is visible", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [
            { path: "/library/Album One", status: "needs_tagging" },
            { path: "/library/Album Two", status: "healthy" },
          ],
        })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    const panel = await screen.findByTestId("monitoring-releases");
    // Every surveyed release is listed, so untagged music cannot hide.
    expect(within(panel).getByText("/library/Album One")).toBeTruthy();
    expect(within(panel).getByText("/library/Album Two")).toBeTruthy();
    // The label appears twice by design - once on the count tile, once on the
    // facet - and both must agree on how many albums are in that state.
    expect(screen.getByTestId("release-filter-needs_tagging").textContent).toContain("1");
  });

  it("does not count albums with complete tags as needing tagging", async () => {
    // An album no catalogue lists can never carry a release id. Filing a
    // complete one under "Needs tagging" sends the operator to redo finished
    // work, so complete-but-unconfirmed and accepted albums are named apart.
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [
            { path: "/library/Missing", status: "needs_tagging" },
            { path: "/library/Moved", status: "unverified" },
            { path: "/library/Accepted", status: "unlisted" },
            { path: "/library/Old", status: "existing" },
          ],
        })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    await screen.findByTestId("monitoring-releases");
    expect(screen.getByTestId("release-filter-needs_tagging").textContent).toContain("1");
    expect(screen.getByTestId("release-filter-unverified").textContent).toContain("Not verified");
    expect(screen.getByTestId("release-filter-unlisted").textContent).toContain("Tagged, no catalogue");
    // Albums the library held before Soundrobe first served it are named apart
    // from ones waiting for a run, or the operator hunts for a run that
    // will never come.
    expect(screen.getByTestId("release-filter-existing").textContent).toContain("Already in library");
  });

  it("turns a count into the way to that list, rather than a number to note", async () => {
    // This is the whole point of the overview strip: a reader who sees "1 needs
    // tagging" should be one click from the album, not left to search for it.
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [
            { path: "/library/Album One", status: "needs_tagging" },
            { path: "/library/Album Two", status: "healthy" },
          ],
        })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tile-needs_tagging"));

    // The click lands on the filtered list, not merely on the releases tab.
    const panel = await screen.findByTestId("monitoring-releases");
    expect(within(panel).getByText("/library/Album One")).toBeTruthy();
    expect(within(panel).queryByText("/library/Album Two")).toBeNull();
    expect(screen.getByTestId("release-count").textContent).toContain("Showing 1 of 1");

    // And clearing the filter gives the whole library back.
    fireEvent.click(screen.getByTestId("release-clear"));
    expect(within(await screen.findByTestId("monitoring-releases")).getByText("/library/Album Two")).toBeTruthy();
  });

  it("gives every release row a way into the album it names", async () => {
    // Monitoring can say an album needs attention; without this it can do
    // nothing about it. Reviews edit in the dialog; every other row opens in
    // the Workspace.
    const onOpenAlbum = vi.fn();
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({
          releases: [{ path: "/library/Album One", status: "needs_tagging" }],
        })}
        readLog={async () => emptyLog()}
        onOpenAlbum={onOpenAlbum}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tile-needs_tagging"));
    fireEvent.click(await screen.findByTestId("release-open-/library/Album One"));
    expect(onOpenAlbum).toHaveBeenCalledWith("/library/Album One");
  });

  it("keeps release identity, path, review state and actions together in a mobile-safe row", async () => {
    const albumPath = "/library/Artist/Album One";
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [{ path: albumPath, status: "needs_review" }] })}
        readLog={async () => emptyLog()}
        onOpenAlbum={vi.fn()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    const panel = await screen.findByTestId("monitoring-releases");
    const row = within(panel).getByRole("row", { name: /Album One/ });
    expect(within(row).getByText("Album One")).toBeTruthy();
    expect(within(row).getByText(albumPath)).toBeTruthy();
    expect(within(row).getByText(albumPath).closest("td")).toBe(
      within(row).getByText("Album One").closest("td"),
    );
    expect(within(row).getByText("Needs review")).toBeTruthy();
    expect(within(row).getByRole("button", { name: "Mark done" })).toBeTruthy();
    expect(within(row).getByRole("button", { name: "Edit tags" })).toBeTruthy();
    expect(within(row).getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(within(row).queryByRole("button", { name: "Accept" })).toBeNull();
    expect(within(panel).queryByRole("columnheader", { name: "Path" })).toBeNull();
  });

  it("bounds a large library instead of rendering all of it", async () => {
    // An unbounded list is both a UX problem and a rendering one; a real library
    // surveys into the thousands.
    const many = Array.from({ length: 120 }, (_, index) => ({
      path: `/library/Album ${String(index).padStart(3, "0")}`,
      status: "healthy" as const,
    }));
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: many })}
        readLog={async () => emptyLog()}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    expect(screen.getByTestId("release-count").textContent).toContain("Showing 50 of 120");
    expect(document.querySelectorAll('[data-testid="monitoring-releases"] [data-testid="release-row"]')).toHaveLength(50);

    fireEvent.click(screen.getByTestId("release-show-more"));
    expect(screen.getByTestId("release-count").textContent).toContain("Showing 100 of 120");
  });

  it("shows the log for the selected source", async () => {
    const readLog = vi.fn(async (source: string) =>
      source === "app"
        ? { path: "/data/soundrobe.log", totalLines: 2, lines: ["hello", "world"] }
        : { path: "/data/auto-tag-debug.log", totalLines: 1, lines: ["verbose"] },
    );
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={readLog}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-logs"));
    expect(await screen.findByText(/hello/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Source"), { target: { value: "auto-tag" } });
    expect(await screen.findByText("verbose")).toBeTruthy();
    expect(readLog).toHaveBeenCalledWith("auto-tag", 500);
  });

  it("filters the log by level, so an error is not buried in routine output", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => ({
          path: "/data/soundrobe.log",
          totalLines: 3,
          lines: ["INFO started", "ERROR could not write", "INFO done"],
        })}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-tab-logs"));
    expect(await screen.findByText(/ERROR could not write/)).toBeTruthy();

    // The count on the facet says how much it would show before you commit to it.
    expect(screen.getByTestId("log-level-error").textContent).toContain("1");
    fireEvent.click(screen.getByTestId("log-level-error"));

    const body = await screen.findByTestId("monitoring-log-body");
    expect(body.textContent).toContain("ERROR could not write");
    expect(body.textContent).not.toContain("INFO started");
  });

  it("states the clock the schedule is measured against instead of leaving it to be guessed", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => ({ ...status(), schedule: "0 0 * * *", nextRunAt: "2026-09-20T00:00:00.000Z" })}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    // A five-field expression is not readable, so the page says what it means.
    expect(await screen.findByText("Every day at 00:00")).toBeTruthy();
    expect(screen.getByTestId("monitoring-timezone").textContent).toContain("browser");
  });

  it("shows how long a run took, which the record has always carried", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => ({
          ...status(),
          recentRuns: [
            {
              id: "run-1",
              trigger: "schedule",
              startedAt: "2026-09-19T10:00:00.000Z",
              finishedAt: "2026-09-19T10:01:20.000Z",
              status: "completed",
              tagged: 2,
              failed: 0,
              message: "done",
              taskId: null,
              items: [],
              itemsTruncated: false,
            },
          ],
        })}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    const table = await screen.findByTestId("monitoring-runs-table");
    // Duration is the metric that tells you whether a run crawled or got stuck.
    expect(within(table).getByText("1m 20s")).toBeTruthy();
  });

  it("treats a source with no log yet as an ordinary state", async () => {
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => {
          throw new Error("no auto-tag log yet");
        }}
      />,
    );
    fireEvent.click(await screen.findByTestId("monitoring-tab-logs"));
    expect(await screen.findByTestId("monitoring-log-empty")).toBeTruthy();
  });
});

describe("Settings", () => {
  it("explains which settings save immediately and which keep an explicit draft", async () => {
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    expect(await screen.findByRole("heading", { level: 1, name: "Settings" })).toBeTruthy();
    expect(screen.getByText(/Most toggles and preset choices save when changed/i)).toBeTruthy();
    expect(screen.getByText(/Lyrics URL and a custom schedule keep a draft until you save/i)).toBeTruthy();
  });

  it("keeps settings controls disabled after a failed load and retries on request", async () => {
    const loadConfig = vi.fn(async () => ({})).mockRejectedValueOnce(new Error("Settings unavailable"));
    render(<SettingsView loadBackground={async () => SETTINGS} loadConfig={loadConfig} />);
    expect((await screen.findByTestId("settings-load-error")).textContent).toContain("Settings unavailable");
    const input = screen.getByLabelText(/Allow online metadata lookups/);
    expect(input.matches(":disabled")).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Retry loading settings" }));
    await waitFor(() => expect(input.matches(":disabled")).toBe(false));
    expect(loadConfig).toHaveBeenCalledTimes(2);
  });

  it("gives every checkbox setting the whole row for its name", async () => {
    // A checkbox field's label *is* its control, and these labels are sentences:
    // inside the label gutter "Let the assistant apply its own actions without
    // confirmation" was ellipsised to "Let the assistant apply its own ac…".
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    await screen.findByTestId("settings");
    for (const [group, id] of [
      ["sources", "setting-remote-lookup"],
      ["sources", "setting-discogs"],
      ["lyrics", "setting-lyrics"],
      ["automation", "setting-background-enabled"],
      ["automation", "setting-watch"],
      ["automation", "setting-skip-unchanged"],
      ["assistant", "setting-assistant"],
      ["system", "setting-debug"],
    ]) {
      fireEvent.click(screen.getByTestId(`settings-nav-${group}`));
      const box = document.getElementById(id) as HTMLInputElement;
      expect(box, id).toBeTruthy();
      expect(box.closest(".sr-field")?.className, id).toContain("sr-field--stacked");
    }
  });

  it("suggests supported cleanup tags and shows the tags that will remain", async () => {
    const saveConfig = vi.fn(async () => undefined);
    const suggestTags = vi.fn(async (query: string) => {
      if (query.toLowerCase().includes("desc")) {
        return [{ id: "description", label: "Description", frame: "TXXX:DESCRIPTION", source: "ID3 / Navidrome" }];
      }
      return [
        { id: "comment", label: "Comment", frame: "COMM", source: "ID3 / Navidrome" },
        { id: "description", label: "Description", frame: "TXXX:DESCRIPTION", source: "ID3 / Navidrome" },
        { id: "title", label: "Title", frame: "TIT2", source: "ID3 / Navidrome" },
      ];
    });
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({ clearTagsEnabled: true, clearTags: ["comment"] })}
        saveConfig={saveConfig}
        suggestTags={suggestTags}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-writing"));

    const input = await screen.findByRole("combobox", { name: "Selected tags will be cleared" });
    expect(screen.getByText("Selected tags will be cleared")).toBeTruthy();
    expect(screen.getByTestId("settings-kept-tags").textContent).toContain("Description");
    fireEvent.change(input, { target: { value: "desc" } });
    const suggestion = await screen.findByRole("option", { name: "Description" });
    fireEvent.click(suggestion);

    await waitFor(() =>
      expect(saveConfig).toHaveBeenCalledWith("clearTags", ["comment", "description"]),
    );
    expect(screen.getByTestId("settings-clear-tag-list").textContent).toContain("Description");
    expect(
      screen.getByRole("button", { name: "Remove Description from clear list" }),
    ).toBeTruthy();
    expect(suggestTags).toHaveBeenCalledWith("desc");
  });

  it("loads the stored schedule and marks a matching preset", async () => {
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1.2.3", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));

    const preset = (await screen.findByLabelText("Schedule")) as HTMLSelectElement;
    expect(preset.value).toBe("0 0 * * *");
    expect(screen.getByText("1.2.3")).toBeTruthy();
  });

  it("offers the reference preset set including a custom expression", () => {
    // These are the reference's own values, read from its bundle: */1, */3,
    // */10, hourly, every 2 hours, daily, custom. Substituting a different
    // cadence would silently stop being the reference's preset list.
    const values = SCHEDULE_PRESETS.map((preset) => preset.value);
    expect(values).toEqual([
      "*/1 * * * *",
      "*/3 * * * *",
      "*/10 * * * *",
      "0 * * * *",
      "0 */2 * * *",
      "0 0 * * *",
      "custom",
    ]);
  });

  it("saves a preset immediately so the schedule is never left ambiguous", async () => {
    const saveBackground = vi.fn(async () => ({ ...SETTINGS, schedule: "*/5 * * * *" }));
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        saveBackground={saveBackground}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));

    fireEvent.change(await screen.findByLabelText("Schedule"), {
      target: { value: "*/10 * * * *" },
    });
    await waitFor(() =>
      expect(saveBackground).toHaveBeenCalledWith({ schedule: "*/10 * * * *" }),
    );
  });

  it("shows the service's reason when a crontab is unusable", async () => {
    render(
      <SettingsView
        loadBackground={async () => ({ ...SETTINGS, schedule: "*/5 * * * *" })}
        loadConfig={async () => ({})}
        saveBackground={async () => {
          throw new Error(
            "cron expression needs 5 fields (minute hour day month weekday), got 2",
          );
        }}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));
    fireEvent.change(await screen.findByLabelText("Schedule"), {
      target: { value: "custom" },
    });
    fireEvent.change(screen.getByLabelText("Crontab expression"), {
      target: { value: "0 0" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save schedule" }));

    // The reason appears at the field that caused it and is marked invalid, so
    // the reader does not have to hunt a banner at the top of a long page.
    const problem = await screen.findByTestId("settings-error-schedule");
    expect(problem.textContent).toContain("needs 5 fields");
    expect(screen.getByLabelText("Crontab expression").getAttribute("aria-invalid")).toBe("true");
  });

  it("adds and removes covered folders", async () => {
    const saveBackground = vi.fn(async (patch: Partial<BackgroundTaggingSettings>) => ({
      ...SETTINGS,
      ...patch,
    }));
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        saveBackground={saveBackground}
        loadRoots={async () => [{ name: "Music", path: "/music" }]}
        checkDirectory={async () => []}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));

    fireEvent.change(await screen.findByLabelText("Covered folders"), {
      target: { value: "/music/rock" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add folder" }));
    await waitFor(() =>
      expect(saveBackground).toHaveBeenCalledWith({ directories: ["/music/rock"] }),
    );
  });

  it("refuses a folder no library can read, instead of configuring it to never run", async () => {
    // A folder outside every served root can never be read, so accepting it
    // would leave the reader believing it is covered when it silently is not.
    const saveBackground = vi.fn(async (patch: Partial<BackgroundTaggingSettings>) => ({
      ...SETTINGS,
      ...patch,
    }));
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        saveBackground={saveBackground}
        loadRoots={async () => [{ name: "Music", path: "/music" }]}
        checkDirectory={async () => []}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));

    fireEvent.change(await screen.findByLabelText("Covered folders"), {
      target: { value: "/elsewhere/rock" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add folder" }));

    const problem = await screen.findByTestId("settings-error-directories");
    expect(problem.textContent).toContain("/music");
    expect(saveBackground).not.toHaveBeenCalled();
  });

  it("refuses a folder the service cannot read, rather than storing a typo", async () => {
    const saveBackground = vi.fn();
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        saveBackground={saveBackground}
        loadRoots={async () => [{ name: "Music", path: "/music" }]}
        checkDirectory={async () => {
          throw new Error("no such directory");
        }}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));

    fireEvent.change(await screen.findByLabelText("Covered folders"), {
      target: { value: "/music/typo" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add folder" }));

    expect((await screen.findByTestId("settings-error-directories")).textContent).toContain(
      "no such directory",
    );
    expect(saveBackground).not.toHaveBeenCalled();
  });

  it("confirms a change at the field and lets the confirmation go", async () => {
    // The old page-level "saved" message was cleared only by the *next* save, so
    // it could sit there confirming a value that had since changed.
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({ remoteLookupEnabled: false })}
        saveConfig={async () => undefined}
        confirmMs={20}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByLabelText(/Allow online metadata lookups/));
    expect(await screen.findByTestId("settings-saved-remoteLookupEnabled")).toBeTruthy();

    // And it expires on its own, so it cannot outlive the value it describes.
    await waitFor(() =>
      expect(screen.queryByTestId("settings-saved-remoteLookupEnabled")).toBeNull(),
    );
  });

  it("holds a free-text value as a draft until it is saved", async () => {
    // A half-typed URL is not a decision. Saving it on every keystroke would
    // store a value the reader was still writing.
    const saveConfig = vi.fn(async () => undefined);
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({ lyricsApiUrl: "https://lrclib.net" })}
        saveConfig={saveConfig}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-lyrics"));

    const input = (await screen.findByLabelText("Lyrics service URL")) as HTMLInputElement;
    expect(input.value).toBe("https://lrclib.net");

    fireEvent.change(input, { target: { value: "https://example.org" } });
    expect(saveConfig).not.toHaveBeenCalled();
    expect(screen.getByTestId("settings-dirty")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(saveConfig).toHaveBeenCalledWith("lyricsApiUrl", "https://example.org"),
    );
  });

  it("keeps the Lyrics URL draft dirty and retryable after a rejected save", async () => {
    const saveConfig = vi.fn(async () => undefined).mockRejectedValueOnce(new Error("Settings unavailable"));
    render(<SettingsView loadBackground={async () => SETTINGS}
      loadConfig={async () => ({ lyricsApiUrl: "https://lrclib.net" })} saveConfig={saveConfig} />);
    fireEvent.click(await screen.findByTestId("settings-nav-lyrics"));
    const url = screen.getByLabelText("Lyrics service URL");
    fireEvent.change(url, { target: { value: "https://example.org/draft" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect((await screen.findByTestId("settings-error-lyricsApiUrl")).textContent).toContain("Settings unavailable");
    expect(screen.getByTestId("settings-dirty")).toBeTruthy();
    expect(url).toHaveProperty("value", "https://example.org/draft");
    fireEvent.click(screen.getByRole("button", { name: "Retry save" }));
    await screen.findByTestId("settings-saved-lyricsApiUrl");
    expect(screen.queryByTestId("settings-dirty")).toBeNull();
  });

  it("keeps a custom schedule draft when another automation setting saves", async () => {
    const saveBackground = vi.fn(async (patch) => ({ ...SETTINGS, ...patch }));
    render(<SettingsView loadBackground={async () => SETTINGS} loadConfig={async () => ({})}
      saveBackground={saveBackground} />);
    fireEvent.click(await screen.findByTestId("settings-nav-automation"));
    fireEvent.change(await screen.findByLabelText("Schedule"), { target: { value: "custom" } });
    const cron = screen.getByLabelText("Crontab expression");
    fireEvent.change(cron, { target: { value: "0 3 * * *" } });
    fireEvent.click(screen.getByLabelText("Enable background tagging"));

    await screen.findByTestId("settings-saved-background");
    expect(cron).toHaveProperty("value", "0 3 * * *");
    expect(screen.getByTestId("settings-dirty")).toBeTruthy();
  });

  it("catches an unusable URL at the field without a round trip", async () => {
    // The syntax is decidable here, so asking the service would only make the
    // reader wait to learn what the page already knows.
    const saveConfig = vi.fn(async () => undefined);
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        saveConfig={saveConfig}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-lyrics"));

    fireEvent.change(await screen.findByLabelText("Lyrics service URL"), {
      target: { value: "not a url" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect((await screen.findByTestId("settings-error-lyricsApiUrl")).textContent).toContain(
      "https://",
    );
    expect(saveConfig).not.toHaveBeenCalled();
  });

  it("shows only the settings page selected in the submenu", async () => {
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    for (const id of ["sources", "writing", "lyrics", "automation", "assistant", "system"]) {
      const nav = await screen.findByTestId(`settings-nav-${id}`);
      fireEvent.click(nav);
      const pages = screen.getAllByRole("region");
      expect(pages).toHaveLength(1);
      expect(pages[0].id).toBe(`settings-group-${id}`);
      expect(nav.getAttribute("aria-current")).toBe("page");
    }
  });

  it("keeps unsaved drafts when switching settings pages without saving them", async () => {
    const saveConfig = vi.fn(async () => undefined);
    const saveBackground = vi.fn(async () => SETTINGS);
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({ lyricsApiUrl: "https://lrclib.net" })}
        saveConfig={saveConfig}
        saveBackground={saveBackground}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );
    fireEvent.click(await screen.findByTestId("settings-nav-lyrics"));
    fireEvent.change(await screen.findByLabelText("Lyrics service URL"), {
      target: { value: "https://example.org/draft" },
    });
    fireEvent.click(screen.getByTestId("settings-nav-automation"));
    expect(screen.queryByRole("textbox", { name: "Lyrics service URL" })).toBeNull();
    fireEvent.change(await screen.findByLabelText("Schedule"), { target: { value: "custom" } });
    fireEvent.change(screen.getByLabelText("Crontab expression"), { target: { value: "0 3 * * *" } });
    fireEvent.click(screen.getByTestId("settings-nav-lyrics"));
    expect((screen.getByLabelText("Lyrics service URL") as HTMLInputElement).value).toBe("https://example.org/draft");
    fireEvent.click(screen.getByTestId("settings-nav-automation"));
    expect((screen.getByLabelText("Crontab expression") as HTMLInputElement).value).toBe("0 3 * * *");
    expect(saveConfig).not.toHaveBeenCalled();
    expect(saveBackground).not.toHaveBeenCalled();
  });

  it("keeps the settings pane scrollable with its section nav visible", async () => {
    render(
      <WebShell activeView="settings">
        <SettingsView
          loadBackground={async () => SETTINGS}
          loadConfig={async () => ({})}
          loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
        />
      </WebShell>,
    );

    await screen.findByTestId("settings-system");
    expect(screen.getByRole("main").className).toContain("sr-main--settings");
    expect(screen.getByTestId("settings-nav").className).toContain("sr-tabs--settings");
    expect(webStyles).toMatch(/\.sr-main--settings\s*\{[^}]*overflow-y:\s*auto/s);
    expect(webStyles).toMatch(/\.sr-tabs--settings\s*\{[^}]*position:\s*sticky[^}]*top:\s*0/s);
    expect(webStyles).toMatch(/\.sr-pane--settings\s*\{[^}]*overflow:\s*visible/s);
    expect(webStyles).toMatch(/\.sr-tabs--settings\s*\{[^}]*flex-wrap:\s*nowrap/s);
    expect(webStyles).toMatch(/\.sr-tabs--settings\s*\{[^}]*overflow-x:\s*auto/s);
    expect(webStyles).not.toMatch(/\.sr-nav__item span:not\(\.sr-sr-only\)\s*\{[^}]*display:\s*none/s);
  });

  it("moves focus to the selected section and exposes the current location", async () => {
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    const sourcesNav = await screen.findByTestId("settings-nav-sources");
    const automationNav = screen.getByTestId("settings-nav-automation");

    expect(sourcesNav.getAttribute("aria-current")).toBe("page");
    expect(automationNav.getAttribute("aria-current")).toBeNull();

    fireEvent.click(automationNav);

    expect(automationNav.getAttribute("aria-current")).toBe("page");
    expect(sourcesNav.getAttribute("aria-current")).toBeNull();
    const automationHeading = screen.getByRole("heading", { name: "Automation" });
    expect(automationHeading.getAttribute("tabindex")).toBe("-1");
    expect(document.activeElement).toBe(automationHeading);
  });

  it("states what a custom expression means, since five fields are not readable", async () => {
    render(
      <SettingsView
        loadBackground={async () => ({ ...SETTINGS, schedule: "0 3 * * *" })}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));

    expect((await screen.findByTestId("settings-schedule-words")).textContent).toContain(
      "Every day at 03:00",
    );
  });

  it("says that no folder means every library is covered", async () => {
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-automation"));
    expect(await screen.findByTestId("settings-directories-empty")).toBeTruthy();
  });

  it("writes application settings through the real config keys", async () => {
    const saveConfig = vi.fn(async () => undefined);
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({ remoteLookupEnabled: false, chineseScript: "simplified" })}
        saveConfig={saveConfig}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByLabelText(/Allow online metadata lookups/));
    await waitFor(() => expect(saveConfig).toHaveBeenCalledWith("remoteLookupEnabled", true));

    fireEvent.click(screen.getByTestId("settings-nav-writing"));

    // Clearing the script must send null, which is what "leave unchanged" means
    // to the service; an empty string would be an invalid value.
    fireEvent.change(screen.getByLabelText("Chinese script conversion"), {
      target: { value: "" },
    });
    await waitFor(() => expect(saveConfig).toHaveBeenCalledWith("chineseScript", null));
  });

  it("uses the dedicated debug-mode channel", async () => {
    const setDebugMode = vi.fn(async () => undefined);
    render(
      <SettingsView
        loadBackground={async () => SETTINGS}
        loadConfig={async () => ({ debug: false })}
        setDebugMode={setDebugMode}
        loadAppInfo={async () => ({ identifier: "app", version: "1", runtime: "web", dev: false })}
      />,
    );

    fireEvent.click(await screen.findByTestId("settings-nav-system"));

    fireEvent.click(await screen.findByLabelText(/Verbose debug logging/));
    await waitFor(() => expect(setDebugMode).toHaveBeenCalledWith(true));
  });
});

describe("Workspace settings", () => {
  it("drafts changes and only applies them on confirmation", () => {
    const onApply = vi.fn();
    render(
      <WorkspaceSettingsDrawer
        detailsVisible
        visibleColumns={["cover", "fileName", "title"]}
        onApply={onApply}
        onClose={() => {}}
      />,
    );

    fireEvent.click(screen.getByLabelText(/Show file details/));
    expect(onApply).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith(false, ["cover", "fileName", "title"]);
  });

  it("keeps the file-name column, which identifies the row", () => {
    render(
      <WorkspaceSettingsDrawer
        detailsVisible
        visibleColumns={["cover", "fileName"]}
        onApply={() => {}}
        onClose={() => {}}
      />,
    );
    expect(
      (screen.getByRole("button", { name: "Hide File Name" }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it("closes on Escape", () => {
    const onClose = vi.fn();
    render(
      <WorkspaceSettingsDrawer
        detailsVisible
        visibleColumns={["fileName"]}
        onApply={() => {}}
        onClose={onClose}
      />,
    );
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(onClose).toHaveBeenCalled();
  });
});

describe("table column visibility", () => {
  const track: TrackData = {
    path: "/library/01 - Song.flac",
    title: "Song",
    artist: "Artist",
    artists: ["Artist"],
    album: "Album",
    albumArtist: "Artist",
    albumArtists: ["Artist"],
    trackNumber: 1,
    trackTotal: 2,
    discNumber: 1,
    discTotal: 1,
    year: "2026",
    genre: "Rock",
    composer: "",
    comment: "",
    description: "",
    lyrics: null,
    compilation: false,
    musicbrainzTrackId: null,
    musicbrainzAlbumId: null,
    musicbrainzArtistId: null,
    discogsArtistId: null,
    discogsReleaseId: null,
    hasCover: false,
    sizeBytes: 1,
    bitrate: 1,
    sampleRate: 44100,
    codec: "flac",
    duration: 1,
    mtime: 1,
    extraTags: {},
  };

  it("hides a column's header and its cell together", () => {
    const { container } = render(
      <TrackTable
        tracks={[track]}
        selectedPaths={[]}
        onSelectTrack={() => {}}
        visibleColumns={["fileName", "title"]}
      />,
    );
    expect(screen.getByText("File Name")).toBeTruthy();
    expect(screen.queryByText("Genres")).toBeNull();
    // One header and one cell for each visible column, and nothing else.
    expect(container.querySelectorAll("thead th")).toHaveLength(2);
    expect(container.querySelectorAll("tbody td")).toHaveLength(2);
  });

  it("keeps a floor equal to the visible columns' reference widths", () => {
    const { container } = render(
      <TrackTable
        tracks={[track]}
        selectedPaths={[]}
        onSelectTrack={() => {}}
        visibleColumns={["cover", "fileName"]}
      />,
    );
    // Hiding columns lowers the floor by exactly the widths that were removed,
    // so narrow panes still scroll instead of clipping the columns that remain.
    // The measured reference widths are 80 + 174.
    const table = container.querySelector("table") as HTMLTableElement;
    expect(table.style.minWidth).toBe("254px");
  });

  it("fills its pane instead of holding a fixed pixel width", () => {
    const { container } = render(
      <TrackTable tracks={[track]} selectedPaths={[]} onSelectTrack={() => {}} />,
    );
    const table = container.querySelector("table") as HTMLTableElement;
    // A fixed pixel width is what left the table short of a wider pane.
    expect(table.style.width).toBe("");
    expect(table.style.minWidth).toBe("970px");
  });

  it("splits the measured pane between the visible columns in the reference's proportions", () => {
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.classList.contains("sr-table-wrap") ? 508 : 0;
    });
    const { container } = render(
      <TrackTable
        tracks={[track]}
        selectedPaths={[]}
        onSelectTrack={() => {}}
        visibleColumns={["cover", "fileName"]}
      />,
    );
    const widths = [...container.querySelectorAll("colgroup col")].map(
      (col) => (col as HTMLTableColElement).style.width,
    );
    // 80/254 and 174/254 of a 508px pane: the columns have to cover the whole
    // table or the pane would show a gap no matter which columns are visible.
    expect(widths).toEqual(["160px", "348px"]);
    vi.restoreAllMocks();
  });

  it("still renders every measured column by default", () => {
    const { container } = render(
      <TrackTable tracks={[track]} selectedPaths={[]} onSelectTrack={() => {}} />,
    );
    expect(container.querySelectorAll("thead th")).toHaveLength(10);
    expect(container.querySelectorAll("colgroup col")).toHaveLength(10);
  });
});

describe("Monitoring controls", () => {
  // This jsdom has no localStorage; the auto refresh choice is kept there.
  beforeEach(() => {
    const store = new Map<string, string>();
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: {
        getItem: (key: string) => store.get(key) ?? null,
        setItem: (key: string, value: string) => void store.set(key, value),
        removeItem: (key: string) => void store.delete(key),
        clear: () => store.clear(),
      },
    });
  });
  afterEach(() => Reflect.deleteProperty(window, "localStorage"));

  const runningTask = {
    taskId: "background-auto-tag-9",
    status: "running" as const,
    progress: 3,
    total: 196,
    message: "Direct provider ID lookup...",
    result: null,
  };

  it("cancels the tagging run in progress from Running now", async () => {
    // Running now is where an operator watches a run, so it is where the run
    // can be stopped; there is no other list to go looking in.
    const cancelTask = vi.fn(async () => ({ ok: true }));
    const loadStatus = vi.fn(async () => status({ running: [runningTask] }));
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={loadStatus}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        cancelTask={cancelTask}
      />,
    );

    const running = await screen.findByTestId("monitoring-running");
    fireEvent.click(await within(running).findByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(cancelTask).toHaveBeenCalledWith("background-auto-tag-9"));
    // The page reads the run's state again, so the cancellation shows.
    await waitFor(() => expect(loadStatus).toHaveBeenCalledTimes(2));
  });

  it("sends Edit schedule to the schedule editor and lists runs in one place only", async () => {
    // "Edit in Settings" opened the first settings group, not the schedule.
    // The Operations tab repeated what Running now and Recent runs show.
    const onEditSchedule = vi.fn();
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        onEditSchedule={onEditSchedule}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Edit schedule" }));
    expect(onEditSchedule).toHaveBeenCalledOnce();
    expect(screen.queryByText("Edit in Settings")).toBeNull();
    expect(screen.queryByTestId("monitoring-tab-operations")).toBeNull();
  });

  it("refreshes in the background without changing the page", async () => {
    // An automatic refresh used to flip Refresh to "Refreshing…" and disable it
    // on every poll. Only a refresh the operator asked for says it is working.
    let release: (() => void) | null = null;
    const loadStatus = vi.fn(async () => {
      if (loadStatus.mock.calls.length > 1) await new Promise<void>((resolve) => { release = resolve; });
      return status();
    });
    render(
      <MonitoringView
        refreshMs={30}
        loadStatus={loadStatus}
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
      />,
    );

    const refresh = await screen.findByRole("button", { name: "Refresh" });
    await waitFor(() => expect(loadStatus.mock.calls.length).toBeGreaterThan(1));
    expect(refresh.textContent).toBe("Refresh");
    expect((refresh as HTMLButtonElement).disabled).toBe(false);
    release?.();
  });

  it("lets the operator choose how often the page refreshes, and remembers the choice", async () => {
    const props = {
      loadStatus: async () => status(),
      loadReleases: async () => ({ releases: [] }),
      readLog: async () => emptyLog(),
    };
    const { unmount } = render(<MonitoringView {...props} />);
    const select = (await screen.findByLabelText("Auto refresh")) as HTMLSelectElement;
    // Every few seconds was too often to read a page that is mostly history.
    expect(select.value).toBe("30000");
    fireEvent.change(select, { target: { value: "0" } });
    unmount();

    render(<MonitoringView {...props} />);
    expect(((await screen.findByLabelText("Auto refresh")) as HTMLSelectElement).value).toBe("0");
  });

  it("reads a release's run evidence when it is opened rather than with every refresh", async () => {
    // Evidence for a run history runs to tens of megabytes; status leaves it out.
    const loadRunEvidence = vi.fn(async () => ({
      evidence: { providerAttempts: [{ provider: "musicbrainz", status: "unavailable", diagnostic: "HTTP 503" }] },
    }));
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () =>
          status({
            recentRuns: [
              {
                id: "bg-run-7",
                trigger: "manual",
                startedAt: "2026-09-19 0:00:00.0",
                finishedAt: "2026-09-19 0:04:00.0",
                status: "completed",
                tagged: 0,
                failed: 0,
                message: "Complete folders 0, 1 need review",
                taskId: null,
                items: [{ path: "/library/A/B", status: "needs_review" }],
                itemsTruncated: false,
              },
            ],
          })
        }
        loadReleases={async () => ({ releases: [] })}
        readLog={async () => emptyLog()}
        loadRunEvidence={loadRunEvidence}
      />,
    );

    fireEvent.click(await screen.findByTestId("monitoring-run-items-bg-run-7"));
    expect(loadRunEvidence).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Show evidence" }));
    expect(await screen.findByText("musicbrainz: unavailable (HTTP 503)")).toBeTruthy();
    expect(loadRunEvidence).toHaveBeenCalledWith("bg-run-7", "/library/A/B");
  });

  it("gives every count in the rail one type size", () => {
    // "On" and "in 10h 50m" sat at 15px beside 36px counts in the same column.
    expect(webStyles).toMatch(
      /\.sr-monitoring__rail \.sr-summary__value\s*\{[^}]*font-size:\s*var\(--sr-fs-lg\)/,
    );
  });
});

describe("Settings deep link", () => {
  it("opens on the group it is asked for, so Edit schedule lands on the schedule", async () => {
    render(
      <SettingsView
        initialGroup="automation"
        loadBackground={async () => SETTINGS}
        saveBackground={async () => SETTINGS}
        loadConfig={async () => ({})}
        saveConfig={async () => undefined}
        loadAppInfo={async () => ({ version: "1.0.0" }) as never}
        loadRoots={async () => []}
      />,
    );
    expect((await screen.findByTestId("settings-automation")).hidden).toBe(false);
    expect(screen.getByTestId("settings-nav-automation").getAttribute("aria-current")).toBe("page");
  });
});
