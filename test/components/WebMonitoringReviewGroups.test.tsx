// @vitest-environment jsdom
/**
 * Narrowing Needs review to one reason and acting on all of it at once.
 *
 * The operator's question is "what is this pile, and can I clear it in one
 * go?". So these tests hold the promises that make one button safe: it says
 * what it does and to how many albums, it asks first, it reaches every album
 * the filters match (not only the page in view), one bad album does not stop
 * the rest, and a filter left behind never silently narrows a later view.
 */

import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MonitoringView } from "../../src/web/MonitoringView";
import type { MonitoredRelease, MonitoringStatus } from "../../src/shared/web-adapter";

afterEach(() => cleanup());

function status(): MonitoringStatus {
  return {
    enabled: true,
    schedule: "0 0 * * *",
    directories: [],
    watchEnabled: false,
    skipUnchanged: true,
    nextRunAt: null,
    effectiveDirectories: ["/library"],
    running: [],
    recentRuns: [],
  };
}

const review = (path: string, reason: string): MonitoredRelease => ({ path, status: "needs_review", reason });

/** Two reviews whose lookup did not finish, one AI guess, one album no catalogue lists, one healthy. */
const MIXED: MonitoredRelease[] = [
  review("/library/Four Tet/Rounds", "provider_unavailable"),
  review("/library/Caribou/Swim", "ai_timeout"),
  review("/library/Burial/Untrue", "ai_fallback"),
  review("/library/Unknown/Live at the Pub", "no_release_match"),
  { path: "/library/Air/Moon Safari", status: "healthy" },
];

async function openReleases(
  releases: MonitoredRelease[],
  actions: Partial<React.ComponentProps<typeof MonitoringView>> = {},
) {
  const loadReleases = vi.fn(async () => ({ releases }));
  render(
    <MonitoringView
      refreshMs={0}
      tickMs={0}
      loadStatus={async () => status()}
      loadReleases={loadReleases}
      readLog={async () => ({ path: "/data/soundrobe.log", totalLines: 0, lines: [] })}
      {...actions}
    />,
  );
  fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
  await screen.findAllByTestId("release-row");
  return { loadReleases };
}

const rowPaths = () => screen.queryAllByTestId("release-row").map((row) => row.getAttribute("data-release-path"));
// The visible label names the group, so a screen reader hears what sighted operators read.
const reasonFilters = () => screen.queryByRole("group", { name: "Needs review because" });

async function chooseGroup(name: RegExp) {
  fireEvent.click(screen.getByTestId("release-filter-needs_review"));
  fireEvent.click(within(reasonFilters()!).getByRole("button", { name }));
}

describe("Needs review reason groups", () => {
  it("offers the reasons only once Needs review is in view, each with its count", async () => {
    await openReleases(MIXED);
    expect(reasonFilters()).toBeNull();

    fireEvent.click(screen.getByTestId("release-filter-needs_review"));
    const groups = within(reasonFilters()!);
    expect(groups.getByRole("button", { name: /All reasons\s*4/ }).getAttribute("aria-pressed")).toBe("true");
    expect(groups.getByRole("button", { name: /Lookup didn't finish\s*2/ })).toBeTruthy();
    expect(groups.getByRole("button", { name: /AI guessed the tags\. Check them\s*1/ })).toBeTruthy();
    // An empty group is noise: nothing here is about folders.
    expect(groups.queryByRole("button", { name: /Folder may be in the wrong place/ })).toBeNull();
  });

  it("offers no bulk button until one reason is chosen, because each reason has its own action", async () => {
    await openReleases(MIXED);
    fireEvent.click(screen.getByTestId("release-filter-needs_review"));
    expect(screen.queryByTestId("review-bulk")).toBeNull();
    expect(screen.getByTestId("review-scope").textContent).toContain("Pick a reason");
  });

  it("narrows the rows to the chosen reason and explains what it means and what usually fixes it", async () => {
    await openReleases(MIXED);
    await chooseGroup(/Lookup didn't finish/);

    expect(rowPaths()).toEqual(["/library/Four Tet/Rounds", "/library/Caribou/Swim"]);
    expect(
      within(reasonFilters()!).getByRole("button", { name: /Lookup didn't finish/ }).getAttribute("aria-pressed"),
    ).toBe("true");
    const brief = screen.getByTestId("review-group-brief");
    expect(brief.textContent).toContain("did not answer in time");
    expect(brief.textContent).toContain("queued for the next background pass");
  });

  it("names the action and how many albums it reaches, and does nothing until the operator confirms", async () => {
    const retryRelease = vi.fn(async () => undefined);
    await openReleases(MIXED, { retryRelease });
    await chooseGroup(/Lookup didn't finish/);

    fireEvent.click(screen.getByRole("button", { name: "Retry all (2 albums)" }));
    expect(retryRelease).not.toHaveBeenCalled();
    const confirm = screen.getByRole("dialog", { name: "Retry 2 albums?" });
    expect(confirm.textContent).toContain("next background pass");
    // Nothing is written now, but the pass itself may write: the operator should not read "safe forever".
    expect(confirm.textContent).toContain("Tags may change when it runs");

    expect(document.activeElement).toBe(within(confirm).getByRole("button", { name: "Retry 2 albums" }));

    fireEvent.keyDown(confirm, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(retryRelease).not.toHaveBeenCalled();
    // A keyboard user lands back where they started, not at the top of the page.
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Retry all (2 albums)" }));
  });

  it("acts on every matching album, including the ones paged out of view, then refreshes once", async () => {
    const stuck = Array.from({ length: 55 }, (_, index) => review(`/library/Stuck/Album ${index + 1}`, "provider_retryable"));
    const others = [review("/library/Burial/Untrue", "ai_fallback")];
    const retryRelease = vi.fn(async () => undefined);
    const { loadReleases } = await openReleases([...stuck, ...others], { retryRelease });
    await chooseGroup(/Lookup didn't finish/);
    expect(rowPaths()).toHaveLength(50);

    fireEvent.click(screen.getByRole("button", { name: "Retry all (55 albums)" }));
    const confirm = screen.getByRole("dialog", { name: "Retry 55 albums?" });
    expect(confirm.textContent).toContain("5 not shown on this page");
    const loadsBefore = loadReleases.mock.calls.length;
    fireEvent.click(within(confirm).getByRole("button", { name: "Retry 55 albums" }));

    await waitFor(() => expect(screen.getByTestId("monitoring-notice").textContent).toBe("Queued 55 albums for the next background pass."));
    expect(retryRelease.mock.calls.map(([path]) => path)).toEqual(stuck.map((release) => release.path));
    expect(loadReleases.mock.calls.length - loadsBefore).toBe(1);
  });

  it("acts only on what the search leaves, and says so before acting", async () => {
    const markRelease = vi.fn(async () => undefined);
    await openReleases(
      [review("/library/Unknown/Live at the Pub", "no_release_match"), review("/library/DJ Shadow/Bootleg Mix", "missing_identity")],
      { markRelease },
    );
    await chooseGroup(/Couldn't find this album online/);
    fireEvent.change(screen.getByTestId("release-search"), { target: { value: "bootleg" } });

    fireEvent.click(screen.getByRole("button", { name: "Mark all as unofficial (1 album)" }));
    const confirm = screen.getByRole("dialog", { name: "Mark 1 album as unofficial?" });
    expect(confirm.textContent).toContain("“bootleg”");
    expect(confirm.textContent).toContain("No files change");
    fireEvent.click(within(confirm).getByRole("button", { name: "Mark 1 album as unofficial" }));

    await waitFor(() => expect(markRelease).toHaveBeenCalledTimes(1));
    expect(markRelease).toHaveBeenCalledWith("/library/DJ Shadow/Bootleg Mix", "unofficial");
  });

  it("keeps going past an album that fails and names it in the outcome", async () => {
    const markReviewed = vi.fn(async (path: string) => {
      if (path.endsWith("Kid A Mnesia")) throw new Error("folder is gone");
    });
    await openReleases(
      [
        review("/library/Radiohead/Kid A Mnesia", "ambiguous_edition"),
        review("/library/Radiohead/OK Computer OKNOTOK", "ambiguous_edition"),
        review("/library/Bjork/Vespertine", "edition_unresolved"),
      ],
      { markReviewed },
    );
    await chooseGroup(/Not sure which version/);
    fireEvent.click(screen.getByRole("button", { name: "Mark all done (3 albums)" }));
    // The same reasons offer Accept per album; the bulk button must not be mistaken for it.
    expect(screen.getByRole("dialog").textContent).toContain("No AI suggestion is accepted, no folder is moved");
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Mark 3 albums done" }));

    const notice = await screen.findByRole("alert");
    expect(notice.textContent).toBe("Marked 2 albums done. 1 failed: Kid A Mnesia (folder is gone).");
    expect(markReviewed).toHaveBeenCalledTimes(3);
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Mark all done (3 albums)" })),
    );
  });

  it("shows the run is busy and refuses a second run until the first has finished", async () => {
    let release!: () => void;
    const markReviewed = vi.fn(() => new Promise<void>((resolve) => { release = resolve; }));
    await openReleases([review("/library/Burial/Untrue", "ai_fallback")], { markReviewed });
    await chooseGroup(/AI guessed/);
    fireEvent.click(screen.getByRole("button", { name: "Mark all done (1 album)" }));
    const confirmButton = within(screen.getByRole("dialog")).getByRole("button", { name: "Mark 1 album done" });
    fireEvent.click(confirmButton);
    fireEvent.click(confirmButton);

    const working = await screen.findByRole("button", { name: /Working… 0 of 1/ });
    expect((working as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByTestId("review-scope").getAttribute("aria-busy")).toBe("true");
    expect(markReviewed).toHaveBeenCalledTimes(1);
    release();
    await screen.findByText("Marked 1 album done.");
  });

  it("withdraws the question when the search leaves nothing to act on", async () => {
    const retryRelease = vi.fn(async () => undefined);
    await openReleases(MIXED, { retryRelease });
    await chooseGroup(/Lookup didn't finish/);
    fireEvent.click(screen.getByRole("button", { name: "Retry all (2 albums)" }));
    expect(screen.getByRole("dialog")).toBeTruthy();

    fireEvent.change(screen.getByTestId("release-search"), { target: { value: "no such album" } });
    // A confirm that would answer "Retry 0 albums" is a promise with nothing behind it.
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(retryRelease).not.toHaveBeenCalled();
  });

  it("forgets the reason when the operator leaves Needs review, clears filters, or comes back from the Overview tile", async () => {
    await openReleases(MIXED);

    await chooseGroup(/AI guessed/);
    fireEvent.click(screen.getByTestId("release-filter-all"));
    fireEvent.click(screen.getByTestId("release-filter-needs_review"));
    expect(within(reasonFilters()!).getByRole("button", { name: /All reasons/ }).getAttribute("aria-pressed")).toBe("true");
    expect(rowPaths()).toHaveLength(4);

    fireEvent.click(within(reasonFilters()!).getByRole("button", { name: /AI guessed/ }));
    fireEvent.click(screen.getByTestId("release-clear"));
    expect(reasonFilters()).toBeNull();
    expect(rowPaths()).toHaveLength(5);

    await chooseGroup(/AI guessed/);
    fireEvent.click(screen.getByTestId("monitoring-tile-needs_review"));
    expect(rowPaths()).toHaveLength(4);
    expect(screen.queryByTestId("review-group-brief")).toBeNull();
  });

  it("returns to all reasons once a bulk action has emptied the chosen group", async () => {
    let releases = MIXED;
    const markReviewed = vi.fn(async (path: string) => {
      releases = releases.filter((release) => release.path !== path);
    });
    render(
      <MonitoringView
        refreshMs={0}
        tickMs={0}
        loadStatus={async () => status()}
        loadReleases={async () => ({ releases })}
        readLog={async () => ({ path: "/data/soundrobe.log", totalLines: 0, lines: [] })}
        markReviewed={markReviewed}
      />,
    );
    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    await screen.findAllByTestId("release-row");
    await chooseGroup(/AI guessed/);
    fireEvent.click(screen.getByRole("button", { name: "Mark all done (1 album)" }));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Mark 1 album done" }));

    await screen.findByText("Marked 1 album done.");
    await waitFor(() => expect(rowPaths()).toHaveLength(3));
    const allReasons = within(reasonFilters()!).getByRole("button", { name: /All reasons\s*3/ });
    expect(allReasons.getAttribute("aria-pressed")).toBe("true");
    // The button that ran is gone with its group; focus goes where the view now stands.
    await waitFor(() => expect(document.activeElement).toBe(allReasons));
  });

  it("styles the reason row from tokens alone", () => {
    const css = readFileSync("src/web/web.css", "utf8");
    const rules = css.match(/\.sr-review-(scope|brief|confirm)[^{]*\{[^}]*\}/g) ?? [];
    expect(rules.length).toBeGreaterThan(0);
    for (const rule of rules) expect(rule).not.toMatch(/#[0-9a-f]{3,8}\b|oklch\(|rgb\(/i);
  });
});
