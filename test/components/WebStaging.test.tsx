// @vitest-environment jsdom
/**
 * The Staging view. These tests encode why the page exists: a person must see
 * what the server prepared, settle what it would not guess, and be told when a
 * refusal (a destination that already exists) kept their library untouched.
 */

import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StagingView } from "../../src/web/StagingView";
import { WebShell } from "../../src/web/WebShell";
import { duplicateGroups, layoutRows, stagingRows, upsertItem } from "../../src/web/staging";
import {
  approveStaging,
  keepStagingBoth,
  keepStagingThis,
  removeStagingCopies,
  removeStagingDuplicate,
  retryStaging,
  setStagingArtist,
  subscribeStagingEvents,
  type StagingEvent,
  type StagingItem,
  type StagingRelease,
  type WebEventSource,
} from "../../src/shared/web-adapter";

afterEach(cleanup);

function release(overrides: Partial<StagingRelease> = {}): StagingRelease {
  return {
    name: "1987 - Faith",
    artist: "George Michael",
    folder: "1987 - Faith",
    tracks: 3,
    bits: 24,
    sampleRate: 88200,
    status: "imported",
    reason: null,
    detail: null,
    destination: "/libraries/music/George Michael/1987 - Faith",
    kept: null,
    canApprove: false,
    path: null,
    ...overrides,
  };
}

function item(overrides: Partial<StagingItem> = {}): StagingItem {
  return {
    id: "a1",
    entry: "George Michael",
    status: "imported",
    reason: null,
    detail: null,
    destination: null,
    kept: null,
    updatedAt: "2026-12-08T10:00:00Z",
    canRetry: false,
    releases: [release()],
    ...overrides,
  };
}

const waiting = item({
  id: "b2",
  entry: "Faith Editions",
  status: "review",
  reason: "duplicate-tracklists-differ",
  updatedAt: "2026-12-08T11:00:00Z",
  releases: [
    release({
      name: "1987 - Faith [SACD]",
      folder: "1987 - Faith [SACD]",
      status: "review",
      reason: "duplicate-tracklists-differ",
      destination: null,
      canApprove: true,
      tracks: 12,
    }),
  ],
});

const failed = item({
  id: "c3",
  entry: "Broken.rar",
  status: "failed",
  detail: "archive error: not a rar",
  updatedAt: "2026-12-08T12:00:00Z",
  canRetry: true,
  releases: [],
});

function view(props: Partial<React.ComponentProps<typeof StagingView>> = {}) {
  return render(
    <StagingView
      refreshMs={0}
      load={async () => ({ items: [item(), waiting, failed], scanning: false })}
      subscribe={() => () => {}}
      {...props}
    />,
  );
}

describe("Staging view", () => {
  it("shows each release with its status, why it waits and where it went", async () => {
    view();
    const rows = await screen.findAllByTestId("staging-row");
    expect(rows).toHaveLength(2);
    const text = rows.map((row) => row.textContent ?? "");
    expect(text.some((t) => t.includes("Needs approval") && t.includes("different track counts"))).toBe(true);
    expect(text.some((t) => t.includes("Failed") && t.includes("archive error: not a rar"))).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "History (1)" }));
    const [done] = screen.getAllByTestId("staging-row");
    expect(done.textContent).toContain("Imported");
    expect(done.textContent).toContain("/libraries/music/George Michael/1987 - Faith");
    expect(done.textContent).toContain("24-bit / 88.2 kHz");
    expect(done.textContent).toContain("3 tracks");
  });

  it("keeps only what needs a person in view and files what is settled under History", async () => {
    const parked = item({
      id: "e5",
      entry: "Faith (another web rip)",
      status: "duplicate",
      releases: [release({ status: "duplicate", destination: null, kept: "/libraries/music/George Michael/1987 - Faith" })],
    });
    const why = "The library copy at /libraries/music/George Michael/1987 - Faith is 16-bit/44.1 kHz without a rip log; this one is 16-bit/44.1 kHz with a rip log.";
    const upgrade = item({
      id: "f6",
      entry: "Faith [EAC]",
      status: "review",
      reason: "upgrades-library",
      releases: [release({ status: "review", reason: "upgrades-library", detail: why, destination: null, canApprove: true })],
    });
    view({ load: async () => ({ items: [item(), parked, upgrade], scanning: false }) });

    const active = await screen.findByRole("button", { name: "Active (1)" });
    const [row] = await screen.findAllByTestId("staging-row");
    expect(active.getAttribute("aria-pressed")).toBe("true");
    expect(row.textContent).toContain("better edition");
    expect(row.textContent).toContain(why);

    fireEvent.click(screen.getByRole("button", { name: "History (2)" }));
    const settled = screen.getAllByTestId("staging-row").map((r) => r.textContent ?? "");
    expect(settled).toHaveLength(2);
    expect(settled.some((t) => t.includes("Imported"))).toBe(true);
    expect(settled.some((t) => t.includes("Duplicate parked"))).toBe(true);
  });

  it("says nothing needs attention when everything has settled", async () => {
    view({ load: async () => ({ items: [item()], scanning: false }) });
    expect((await screen.findByTestId("staging-settled")).textContent).toContain("Nothing needs your attention");
    expect(screen.getByRole("button", { name: "History (1)" })).toBeTruthy();
  });

  it("offers Approve only where a person can settle it and Retry only on what failed", async () => {
    view();
    await screen.findAllByTestId("staging-row");
    expect(screen.getAllByRole("button", { name: /^Approve /i })).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Approve George Michael - 1987 - Faith [SACD]" })).toBeTruthy();
    expect(screen.getAllByRole("button", { name: /^Retry /i })).toHaveLength(1);
    expect(screen.getByRole("button", { name: "Retry Broken.rar" })).toBeTruthy();
  });

  it("approves the named release, reports where it went and reloads", async () => {
    const approve = vi.fn(async () => ({ destination: "/libraries/music/George Michael/1987 - Faith [SACD]" }));
    const load = vi.fn(async () => ({ items: [waiting], scanning: false }));
    view({ approve, load });
    fireEvent.click(await screen.findByRole("button", { name: /^Approve /i }));

    await waitFor(() => expect(approve).toHaveBeenCalledWith("b2", "1987 - Faith [SACD]"));
    expect((await screen.findByTestId("staging-notice")).textContent).toContain(
      "Imported to /libraries/music/George Michael/1987 - Faith [SACD]",
    );
    await waitFor(() => expect(load.mock.calls.length).toBeGreaterThanOrEqual(2));
  });

  it("surfaces a refused approval and leaves the release waiting", async () => {
    const approve = vi.fn(async () => {
      throw new Error("destination already exists: /libraries/music/George Michael/1987 - Faith");
    });
    view({ approve, load: async () => ({ items: [waiting], scanning: false }) });
    fireEvent.click(await screen.findByRole("button", { name: /^Approve /i }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("destination already exists");
    expect(screen.getByRole("button", { name: /^Approve /i })).toBeTruthy();
  });

  it("holds a clean release as ready to import until a person approves it", async () => {
    const ready = item({
      id: "r1",
      entry: "Faith (web rip)",
      status: "review",
      releases: [release({ status: "review", reason: "ready-to-import", destination: null, canApprove: true })],
    });
    view({ load: async () => ({ items: [ready], scanning: false }) });
    const [row] = await screen.findAllByTestId("staging-row");
    expect(row.textContent).toContain("Ready to import");
    expect(within(row).getByRole("button", { name: /^Approve / })).toBeTruthy();
  });

  it("shows what is damaged in a release and lets a person approve it anyway", async () => {
    const detail = "02 - Song.flac stops at 61% of its audio";
    const damaged = item({
      id: "d1",
      entry: "Faith (web rip)",
      status: "review",
      releases: [release({ status: "review", reason: "damaged-audio", detail, destination: null, canApprove: true })],
    });
    const approve = vi.fn(async () => ({ destination: "/libraries/music/George Michael/1987 - Faith" }));
    view({ approve, load: async () => ({ items: [damaged], scanning: false }) });
    const [row] = await screen.findAllByTestId("staging-row");
    expect(row.textContent).toContain("tracks are damaged");
    expect(row.textContent).toContain("Approve imports it anyway");
    expect(row.textContent).toContain(detail);
    fireEvent.click(within(row).getByRole("button", { name: /^Approve / }));
    await waitFor(() => expect(approve).toHaveBeenCalledWith("d1", "1987 - Faith"));
  });

  it("offers Remove copies where a release holds two copies of a track, and reports what happened", async () => {
    const detail = "02 (1).flac duplicates 02.flac";
    const copies = item({
      id: "k1",
      entry: "Faith (web rip)",
      status: "review",
      releases: [release({ status: "review", reason: "duplicate-tracks", detail, destination: null, canApprove: true })],
    });
    const removeCopies = vi.fn(async () => ({ removed: ["02 (1).flac"], status: "review", reason: "ready-to-import" }));
    const load = vi.fn(async () => ({ items: [copies], scanning: false }));
    view({ removeCopies, load });
    const [row] = await screen.findAllByTestId("staging-row");
    expect(row.textContent).toContain("two copies of a track");
    expect(row.textContent).toContain(detail);
    expect(screen.getAllByRole("button", { name: /^Remove copies/ })).toHaveLength(1);

    fireEvent.click(within(row).getByRole("button", { name: "Remove copies from George Michael - 1987 - Faith" }));

    await waitFor(() => expect(removeCopies).toHaveBeenCalledWith("k1", "1987 - Faith"));
    const notice = await screen.findByTestId("staging-notice");
    expect(notice.textContent).toContain("Moved 1 copy aside");
    expect(notice.textContent).toContain("ready to import");
    await waitFor(() => expect(load.mock.calls.length).toBeGreaterThanOrEqual(2));
    // Keeping the copies is still Approve's job.
    expect(within(row).getByRole("button", { name: /^Approve / })).toBeTruthy();
  });

  it("says when Remove copies imported the release, and when it was refused", async () => {
    const copies = item({
      id: "k1",
      status: "review",
      releases: [release({ status: "review", reason: "duplicate-tracks", destination: null, canApprove: true })],
    });
    const removeCopies = vi
      .fn()
      .mockResolvedValueOnce({
        removed: ["02 (1).flac", "03 (1).flac"],
        status: "imported",
        reason: null,
        destination: "/libraries/music/George Michael/1987 - Faith",
      })
      .mockRejectedValueOnce(new Error("this release no longer holds a copy to remove"));
    view({ removeCopies, load: async () => ({ items: [copies], scanning: false }) });
    const remove = await screen.findByRole("button", { name: /^Remove copies/ });

    fireEvent.click(remove);
    expect((await screen.findByTestId("staging-notice")).textContent).toContain(
      "Moved 2 copies aside. Imported to /libraries/music/George Michael/1987 - Faith.",
    );
    fireEvent.click(remove);
    expect((await screen.findByRole("alert")).textContent).toContain("no longer holds a copy");
  });

  it("offers no Remove copies on a release that holds no copies", async () => {
    view();
    await screen.findAllByTestId("staging-row");
    expect(screen.queryByRole("button", { name: /^Remove copies/ })).toBeNull();
  });

  it("approves every selected release in one step and keeps going past a refusal", async () => {
    const ready = (id: string, name: string) =>
      item({
        id,
        entry: name,
        status: "review",
        releases: [release({ name, folder: name, status: "review", reason: "ready-to-import", destination: null, canApprove: true })],
      });
    const items = [ready("r1", "1987 - Faith"), ready("r2", "1990 - Listen Without Prejudice"), ready("r3", "1996 - Older")];
    const approve = vi.fn(async (id: string) => {
      if (id === "r2") throw new Error("destination already exists");
      return { destination: `/libraries/music/${id}` };
    });
    view({ approve, load: async () => ({ items, scanning: false }) });
    await screen.findAllByTestId("staging-row");
    expect(screen.queryByRole("button", { name: /^Approve selected/ })).toBeNull();

    fireEvent.click(screen.getByRole("checkbox", { name: "Select George Michael - 1987 - Faith" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Select George Michael - 1990 - Listen Without Prejudice" }));
    fireEvent.click(screen.getByRole("button", { name: "Approve selected (2)" }));

    await waitFor(() => expect(approve).toHaveBeenCalledTimes(2));
    expect(approve.mock.calls).toEqual([
      ["r1", "1987 - Faith"],
      ["r2", "1990 - Listen Without Prejudice"],
    ]);
    const notice = await screen.findByTestId("staging-notice");
    expect(notice.textContent).toContain("Imported 1 of 2");
    expect(notice.textContent).toContain("destination already exists");
    expect(notice.getAttribute("role")).toBe("alert");
  });

  it("selects every release that waits for approval at once", async () => {
    const approve = vi.fn(async () => ({}));
    view({ approve });
    await screen.findAllByTestId("staging-row");
    fireEvent.click(screen.getByRole("checkbox", { name: "Select all waiting releases" }));
    fireEvent.click(screen.getByRole("button", { name: "Approve selected (1)" }));
    await waitFor(() => expect(approve).toHaveBeenCalledWith("b2", "1987 - Faith [SACD]"));
    expect(screen.queryByRole("checkbox", { name: /Broken\.rar/ })).toBeNull();
  });

  it("retries a failed item", async () => {
    const retry = vi.fn(async () => ({ queued: true }));
    view({ retry });
    fireEvent.click(await screen.findByRole("button", { name: "Retry Broken.rar" }));
    await waitFor(() => expect(retry).toHaveBeenCalledWith("c3"));
    expect((await screen.findByTestId("staging-notice")).textContent).toContain("Retrying Broken.rar");
  });

  it("asks for a locked archive's password and sends it for that archive only", async () => {
    const locked = item({
      id: "d4",
      entry: "Locked.zip",
      status: "review",
      reason: "password-required",
      canRetry: true,
      releases: [],
    });
    const retry = vi.fn(async () => ({ queued: true }));
    view({ retry, load: async () => ({ items: [locked], scanning: false }) });
    const field = await screen.findByLabelText("Password for Locked.zip");
    expect((field as HTMLInputElement).type).toBe("password");
    const unlock = screen.getByRole("button", { name: "Unlock Locked.zip" });
    expect((unlock as HTMLButtonElement).disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "Retry Locked.zip" })).toBeNull();

    fireEvent.change(field, { target: { value: "hunter2" } });
    fireEvent.submit(field.closest("form")!);
    await waitFor(() => expect(retry).toHaveBeenCalledWith("d4", "hunter2"));
    expect((field as HTMLInputElement).value).toBe("");
    expect(screen.getByTestId("staging-notice").textContent).not.toContain("hunter2");
  });


  it("asks for the artist of a damaged release only when it has none", async () => {
    // Without the field a damaged album with no artist could never be approved.
    const damaged = (name: string, artist: string | null) =>
      release({
        name,
        artist,
        folder: name,
        status: "review",
        reason: "damaged-audio",
        destination: null,
        canApprove: artist !== null,
      });
    const broken = item({
      id: "n8",
      entry: "Broken",
      status: "review",
      reason: "damaged-audio",
      releases: [damaged("Nameless", null), damaged("Known", "Keane")],
    });
    view({ load: async () => ({ items: [broken], scanning: false }) });
    expect(await screen.findByLabelText("Artist for Nameless")).toBeTruthy();
    expect(screen.queryByLabelText(/^Artist for .*Known/)).toBeNull();
  });

  it("asks for the artist of a release that has none and files it under what is typed", async () => {
    const unsorted = item({
      id: "n7",
      entry: "Mystery Album",
      status: "review",
      reason: "no-artist",
      releases: [
        release({
          name: "Mystery Album",
          artist: null,
          folder: "Mystery Album",
          status: "review",
          reason: "no-artist",
          destination: null,
          canApprove: false,
          path: "/staging/.unsorted/n7/Mystery Album",
        }),
      ],
    });
    const setArtist = vi.fn(async () => ({
      status: "review" as const,
      reason: "ready-to-import" as const,
      detail: null,
      destination: null,
      kept: null,
    }));
    view({ setArtist, load: async () => ({ items: [unsorted, waiting], scanning: false }) });
    const field = await screen.findByLabelText("Artist for Mystery Album");
    expect((field as HTMLInputElement).type).toBe("text");
    const button = screen.getByRole("button", { name: "Set artist for Mystery Album" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    expect(screen.queryByLabelText(/^Artist for .*Faith/)).toBeNull();
    expect(screen.queryByRole("button", { name: /Approve Mystery Album/ })).toBeNull();

    fireEvent.change(field, { target: { value: "  Some Band " } });
    fireEvent.submit(field.closest("form")!);
    await waitFor(() => expect(setArtist).toHaveBeenCalledWith("n7", "Some Band", "Mystery Album"));
    expect((field as HTMLInputElement).value).toBe("");
    expect((await screen.findByTestId("staging-notice")).textContent).toContain("ready to import");
  });

  it("scans on demand and says when a scan is already running", async () => {
    const prepareNow = vi.fn(async () => ({ started: true }));
    view({ prepareNow });
    await screen.findAllByTestId("staging-row");
    fireEvent.click(screen.getByRole("button", { name: "Prepare now" }));
    await waitFor(() => expect(prepareNow).toHaveBeenCalledTimes(1));
    expect((await screen.findByTestId("staging-notice")).textContent).toContain("Scanning the staging folder");

    prepareNow.mockResolvedValueOnce({ started: false });
    fireEvent.click(screen.getByRole("button", { name: "Prepare now" }));
    await waitFor(() =>
      expect(screen.getByTestId("staging-notice").textContent).toContain("already running"),
    );
  });

  it("disables Prepare now while the server is scanning", async () => {
    view({ load: async () => ({ items: [], scanning: true }) });
    const button = await screen.findByRole("button", { name: "Scanning…" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
  });

  it("re-enables Prepare now soon after a scan ends, without waiting for the slow poll", async () => {
    // Events carry item changes, not the scan flag, so only a reload can see the scan end.
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const load = vi
        .fn<() => Promise<{ items: StagingItem[]; scanning: boolean }>>()
        .mockResolvedValueOnce({ items: [], scanning: true })
        .mockResolvedValue({ items: [], scanning: false });
      view({ load, refreshMs: 60_000 });
      await screen.findByRole("button", { name: "Scanning…" });
      await act(() => vi.advanceTimersByTimeAsync(2_000));
      expect(await screen.findByRole("button", { name: "Prepare now" })).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("explains a better edition than the library copy without offering a silent replace", async () => {
    const upgrade: StagingItem = {
      ...waiting,
      releases: waiting.releases.map((r) => ({ ...r, reason: "upgrades-library" as const })),
    };
    view({ load: async () => ({ items: [upgrade], scanning: false }) });
    const [row] = await screen.findAllByTestId("staging-row");
    expect(row.textContent).toContain("better edition");
  });

  it("applies pushed staging events without reloading", async () => {
    let push: (event: StagingEvent) => void = () => {};
    const load = vi.fn(async () => ({ items: [item()], scanning: false }));
    view({
      load,
      subscribe: (callback) => {
        push = callback;
        return () => {};
      },
    });
    await screen.findByRole("button", { name: "History (1)" });
    expect(screen.queryByText("Needs approval")).toBeNull();

    act(() => push({ item: waiting }));
    expect(await screen.findByText("Needs approval")).toBeTruthy();
    expect(load).toHaveBeenCalledTimes(1);

    // The same item changing status replaces its row rather than adding one.
    act(() => push({ item: { ...waiting, status: "imported", releases: [release({ name: "1987 - Faith [SACD]" })] } }));
    await waitFor(() => expect(screen.queryByText("Needs approval")).toBeNull());
    expect(screen.getByRole("button", { name: "History (2)" })).toBeTruthy();
  });

  it("keeps a pushed change when a reload that started earlier answers later", async () => {
    let push: (event: StagingEvent) => void = () => {};
    let answerStale: (value: { items: StagingItem[]; scanning: boolean }) => void = () => {};
    const load = vi
      .fn<() => Promise<{ items: StagingItem[]; scanning: boolean }>>()
      .mockResolvedValueOnce({ items: [waiting], scanning: false })
      // Asked before the import finished, so it still lists the release as waiting.
      .mockImplementationOnce(() => new Promise((resolve) => { answerStale = resolve; }))
      .mockImplementation(() => new Promise(() => {}));
    view({
      load,
      refreshMs: 20,
      subscribe: (callback) => {
        push = callback;
        return () => {};
      },
    });
    expect(await screen.findByText("Needs approval")).toBeTruthy();
    await waitFor(() => expect(load.mock.calls.length).toBeGreaterThanOrEqual(2));

    act(() => push({ item: { ...waiting, status: "imported", releases: [release({ name: "1987 - Faith [SACD]" })] } }));
    await waitFor(() => expect(screen.queryByText("Needs approval")).toBeNull());

    await act(async () => {
      answerStale({ items: [waiting], scanning: false });
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
    expect(screen.queryByText("Needs approval")).toBeNull();
  });

  it("explains an unconfigured server instead of showing an error", async () => {
    view({
      load: async () => {
        throw new Error("staging is not configured");
      },
    });
    const empty = await screen.findByTestId("staging-not-configured");
    expect(empty.textContent).toContain("SOUNDROBE_STAGING_DIR");
    expect(screen.queryByRole("alert")).toBeNull();
    expect((screen.getByRole("button", { name: "Prepare now" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("tells an operator what to do with an empty staging folder", async () => {
    view({ load: async () => ({ items: [], scanning: false }) });
    expect((await screen.findByTestId("staging-empty")).textContent).toContain("Drop an album folder");
  });

  it("shows a load failure with a retry", async () => {
    const load = vi
      .fn<() => Promise<{ items: StagingItem[]; scanning: boolean }>>()
      .mockRejectedValueOnce(new Error("Offline"))
      .mockResolvedValue({ items: [item()], scanning: false });
    view({ load });
    expect((await screen.findByRole("alert")).textContent).toContain("Offline");
    fireEvent.click(screen.getByRole("button", { name: "Retry refresh" }));
    expect(await screen.findByRole("button", { name: "History (1)" })).toBeTruthy();
  });
});

describe("Staging view wiring", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("loads the list once when it uses its own transport, not on every render", async () => {
    // A default prop built inline changes identity each render, which re-ran the
    // load, rendered again, and hammered the server until the browser blocked it.
    const fetch = vi.fn(
      async () => new Response(JSON.stringify({ items: [item()], scanning: false }), { status: 200 }),
    );
    vi.stubGlobal("fetch", fetch);
    vi.stubGlobal(
      "EventSource",
      class {
        addEventListener() {}
        close() {}
      },
    );
    render(<StagingView refreshMs={0} />);
    await screen.findByRole("button", { name: "History (1)" });
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(fetch).toHaveBeenCalledTimes(1);
  });
});

describe("Staging rows", () => {
  it("makes one row per release and one for an item that has none yet", () => {
    const rows = stagingRows([item(), failed]);
    expect(rows.map((row) => row.key)).toEqual(["a1/1987 - Faith", "c3"]);
    expect(rows[1]).toMatchObject({ title: "Broken.rar", canRetry: true, canApprove: false });
  });

  it("retries only the part of an item that did not finish", () => {
    const mixed = item({
      status: "failed",
      canRetry: true,
      releases: [release(), release({ name: "B", folder: "B", status: "failed", destination: null })],
    });
    const [done, broken] = stagingRows([mixed]);
    expect([done.canRetry, broken.canRetry]).toEqual([false, true]);
  });

  it("asks for a check of what was found on disk after the ledger was lost, one or all", async () => {
    // Why it matters: nobody knows any more whether these were ready, so they
    // must not look approvable, and a reset lists every release at once.
    const recovered = (id: string, folder: string) =>
      item({
        id,
        entry: `George Michael/${folder}`,
        status: "review",
        reason: "recovered",
        canRetry: true,
        releases: [
          release({ name: folder, folder, status: "review", reason: "recovered", destination: null }),
        ],
      });
    const items = [recovered("r1", "Faith"), recovered("r2", "Older"), { ...failed, id: "f1" }];
    const retry = vi.fn().mockResolvedValue({ queued: true });
    render(
      <StagingView
        load={async () => ({ items, scanning: false })}
        retry={retry}
        subscribe={() => () => {}}
        refreshMs={0}
      />,
    );

    const one = await screen.findByRole("button", { name: "Check George Michael/Faith again" });
    expect(screen.getAllByText("Needs a check")).toHaveLength(2);
    expect(screen.queryByRole("button", { name: /^Approve/ })).toBeNull();
    fireEvent.click(one);
    await waitFor(() => expect(retry.mock.calls).toEqual([["r1"]]));
    await waitFor(() =>
      expect(screen.getByTestId("staging-notice").textContent).toContain("Checking George Michael/Faith"),
    );

    retry.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Check all again (2)" }));
    await waitFor(() => expect(retry.mock.calls).toEqual([["r1"], ["r2"]]));
  });

  it("never hides why an item failed or its Retry behind the releases it already imported", async () => {
    // A retry that fails after some releases were imported leaves the item
    // failed with only Imported release rows; the error and Retry vanished.
    const partly = item({
      id: "d4",
      entry: "Two Albums",
      status: "failed",
      detail: "symbolic link /x/pointer in the download; remove it and retry",
      canRetry: true,
      releases: [release()],
    });
    const rows = stagingRows([partly]);
    expect(rows.map((row) => row.key)).toEqual(["d4", "d4/1987 - Faith"]);
    expect(rows[0]).toMatchObject({
      status: "failed",
      detail: partly.detail,
      canRetry: true,
      releaseName: null,
    });
    expect(rows[1].canRetry).toBe(false);

    view({ load: async () => ({ items: [partly], scanning: false }) });
    await screen.findAllByTestId("staging-row");
    expect(screen.getByText(/symbolic link \/x\/pointer/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry Two Albums" })).toBeTruthy();
  });

  it("does not repeat a failure the failed release row already shows", () => {
    const same = item({
      status: "failed",
      detail: "disk full",
      canRetry: true,
      releases: [release({ status: "failed", detail: "disk full", destination: null })],
    });
    expect(stagingRows([same]).map((row) => row.key)).toEqual(["a1/1987 - Faith"]);
  });

  it("keeps the newest item first when an event replaces one", () => {
    const merged = upsertItem([item(), waiting], { ...item(), updatedAt: "2026-12-08T13:00:00Z" });
    expect(merged.map((entry) => entry.id)).toEqual(["a1", "b2"]);
  });
});

describe("Staging navigation and styling", () => {
  it("adds a Staging destination to the shell", () => {
    const onViewChange = vi.fn();
    render(<WebShell activeView="workspace" onViewChange={onViewChange} />);
    fireEvent.click(within(screen.getByRole("navigation", { name: "Primary" })).getByRole("button", { name: "Staging" }));
    expect(onViewChange).toHaveBeenCalledWith("staging");
  });

  it("reuses the token layer: no literal colour enters the staging rules", () => {
    const css = readFileSync("src/web/web.css", "utf8");
    const staging = css.split("\n").filter((line) => line.includes("sr-main--staging")).join("\n");
    expect(staging).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|oklch\(/i);
    expect(readFileSync("src/web/StagingView.tsx", "utf8")).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|oklch\(/i);
  });
});

const KEPT_PATH = "/staging/George Michael/1987 - Faith";
const LIBRARY_PATH = "/libraries/music/George Michael/1987 - Faith";

/** An album waiting to be imported, and the copies flagged against `kept`. */
function copies(count: number, kept: string = KEPT_PATH) {
  const original = item({
    id: "g7",
    entry: "Faith",
    status: "review",
    reason: "ready-to-import",
    releases: [
      release({
        status: "review",
        reason: "ready-to-import",
        destination: null,
        canApprove: true,
        path: KEPT_PATH,
      }),
    ],
  });
  const flagged = Array.from({ length: count }, (_, n) =>
    item({
      id: `h${n}`,
      entry: `Faith (rip ${n + 1})`,
      status: "review",
      reason: "duplicate-release",
      releases: [
        release({
          name: `Faith (rip ${n + 1})`,
          folder: `Faith (rip ${n + 1})`,
          status: "review",
          reason: "duplicate-release",
          detail: "Evidence: same FLAC audio.",
          destination: null,
          kept,
          canApprove: false,
          path: `/staging/George Michael/Faith (rip ${n + 1})`,
        }),
      ],
    }),
  );
  return [original, ...flagged];
}

describe("Staging duplicates", () => {
  it("groups the copies of one album under the one that stays and marks it Kept", async () => {
    view({ load: async () => ({ items: copies(2), scanning: false }) });
    const group = await screen.findByTestId("staging-duplicate-group");
    expect(group.textContent).toContain("3 copies of one album");
    expect(group.textContent).toContain("keep one, the others move aside");
    const rows = screen.getAllByTestId("staging-row");
    expect(rows).toHaveLength(3);
    expect(rows[0].textContent).toContain("Kept");
    expect(rows[0].textContent).toContain("1987 - Faith");
    for (const copy of rows.slice(1)) {
      expect(copy.textContent).toContain("Faith (rip");
      expect(copy.textContent).toContain("same FLAC audio");
      // Approving is not what settles a copy, so it must not read as waiting for approval.
      expect(copy.textContent).toContain("Duplicate copy");
      expect(copy.textContent).not.toContain("Needs approval");
      expect(within(copy).getByRole("button", { name: /^Keep this/ })).toBeTruthy();
      expect(within(copy).getByRole("button", { name: /^Keep both/ })).toBeTruthy();
      expect(within(copy).getByRole("button", { name: /^Remove duplicate/ })).toBeTruthy();
      // Approving a copy would import it beside the one that stays.
      expect(within(copy).queryByRole("button", { name: /^Approve / })).toBeNull();
      expect(within(copy).queryByRole("checkbox")).toBeNull();
    }
    expect(within(rows[0]).queryByRole("button", { name: /^Remove duplicate/ })).toBeNull();
  });

  it("offers no Keep this when the copy that stays is a library album", async () => {
    const [, ...flagged] = copies(1, LIBRARY_PATH);
    view({ load: async () => ({ items: flagged, scanning: false }) });
    const group = await screen.findByTestId("staging-duplicate-group");
    expect(group.textContent).toContain(LIBRARY_PATH);
    const [copy] = screen.getAllByTestId("staging-row");
    expect(within(copy).queryByRole("button", { name: /^Keep this/ })).toBeNull();
    expect(within(copy).getByRole("button", { name: /^Keep both/ })).toBeTruthy();
    expect(within(copy).getByRole("button", { name: /^Remove duplicate/ })).toBeTruthy();
  });

  it("sends each choice for the release it was made on and says where it stands", async () => {
    const removeDuplicate = vi.fn(async () => ({ status: "duplicate", reason: null, kept: KEPT_PATH }));
    const keepBoth = vi.fn(async () => ({ status: "review", reason: "ready-to-import" }));
    const keepThis = vi.fn(async () => ({ status: "review", reason: "ready-to-import" }));
    view({
      load: async () => ({ items: copies(2), scanning: false }),
      removeDuplicate,
      keepBoth,
      keepThis,
    });
    const [, first, second] = await screen.findAllByTestId("staging-row");

    fireEvent.click(within(first).getByRole("button", { name: /^Remove duplicate/ }));
    await waitFor(() => expect(removeDuplicate).toHaveBeenCalledWith("h0", "Faith (rip 1)"));
    expect((await screen.findByTestId("staging-notice")).textContent).toContain("Moved");

    fireEvent.click(within(second).getByRole("button", { name: /^Keep both/ }));
    await waitFor(() => expect(keepBoth).toHaveBeenCalledWith("h1", "Faith (rip 2)"));
    expect((await screen.findByTestId("staging-notice")).textContent).toContain("ready to import");

    fireEvent.click(within(second).getByRole("button", { name: /^Keep this/ }));
    await waitFor(() => expect(keepThis).toHaveBeenCalledWith("h1", "Faith (rip 2)"));
  });

  it("removes the other copies of a group and carries on past a refusal", async () => {
    const removeDuplicate = vi
      .fn()
      .mockRejectedValueOnce(new Error("the copy it duplicates is no longer there"))
      .mockResolvedValue({ status: "duplicate", reason: null });
    view({ load: async () => ({ items: copies(2), scanning: false }), removeDuplicate });
    const group = await screen.findByTestId("staging-duplicate-group");

    fireEvent.click(within(group).getByRole("button", { name: /^Remove the others/ }));

    await waitFor(() => expect(removeDuplicate).toHaveBeenCalledTimes(2));
    expect(removeDuplicate).toHaveBeenNthCalledWith(1, "h0", "Faith (rip 1)");
    expect(removeDuplicate).toHaveBeenNthCalledWith(2, "h1", "Faith (rip 2)");
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Moved 1 of 2");
    expect(alert.textContent).toContain("no longer there");
  });

  it("asks before removing every duplicate and says how many it will move", async () => {
    const removeDuplicate = vi.fn(async () => ({ status: "duplicate", reason: null }));
    view({ load: async () => ({ items: copies(3), scanning: false }), removeDuplicate });
    const all = await screen.findByRole("button", { name: "Remove all duplicates (3)" });

    fireEvent.click(all);
    const confirm = await screen.findByTestId("staging-remove-all-confirm");
    expect(confirm.textContent).toContain("3 duplicates");
    expect(removeDuplicate).not.toHaveBeenCalled();

    fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByTestId("staging-remove-all-confirm")).toBeNull();
    expect(removeDuplicate).not.toHaveBeenCalled();

    fireEvent.click(await screen.findByRole("button", { name: "Remove all duplicates (3)" }));
    fireEvent.click(
      within(await screen.findByTestId("staging-remove-all-confirm")).getByRole("button", {
        name: "Confirm remove all",
      }),
    );
    await waitFor(() => expect(removeDuplicate).toHaveBeenCalledTimes(3));
    expect((await screen.findByTestId("staging-notice")).textContent).toContain("Moved 3 of 3");
  });

  it("shows no Remove all duplicates when nothing waits as a duplicate", async () => {
    view();
    await screen.findAllByTestId("staging-row");
    expect(screen.queryByRole("button", { name: /^Remove all duplicates/ })).toBeNull();
    expect(screen.queryByTestId("staging-duplicate-group")).toBeNull();
  });

  it("keeps a group whole at the place of its first shown member and leaves other rows alone", () => {
    const rows = stagingRows([...copies(2), waiting]);
    const groups = duplicateGroups(rows);
    expect([...groups.keys()]).toEqual([KEPT_PATH]);
    const [group] = groups.values();
    expect(group.kept?.releaseName).toBe("1987 - Faith");
    expect(group.copies.map((copy) => copy.releaseName)).toEqual(["Faith (rip 1)", "Faith (rip 2)"]);
    const layout = layoutRows(rows, groups);
    expect(layout.map((entry) => entry.kind)).toEqual(["group", "row"]);
  });
});

describe("Staging transport", () => {
  const post = async (call: typeof removeStagingDuplicate, command: string) => {
    const fetch = vi.fn(async () => new Response(JSON.stringify({ status: "duplicate" }), { status: 200 }));
    await call("h0", "Faith (rip 1)", { fetch });
    expect(fetch.mock.calls[0][0]).toBe(`/api/v1/commands/${command}`);
    expect((fetch.mock.calls[0][1] as RequestInit).body).toBe(
      JSON.stringify({ id: "h0", folder: "Faith (rip 1)" }),
    );
  };

  it("posts remove-duplicate, keep-both and keep-this with the folder that names the release", async () => {
    await post(removeStagingDuplicate, "staging%3Aremove-duplicate");
    await post(keepStagingBoth, "staging%3Akeep-both");
    await post(keepStagingThis, "staging%3Akeep-this");
  });

  const ok = () =>
    vi.fn(async () => new Response(JSON.stringify({ ok: true }), { status: 200 }));

  it("posts approve with the folder only when one is named", async () => {
    const fetch = ok();
    await approveStaging("b2", "1987 - Faith [SACD]", { fetch });
    await approveStaging("b2", undefined, { fetch });
    const bodies = fetch.mock.calls.map(([url, init]) => [url, (init as RequestInit).body]);
    expect(bodies).toEqual([
      ["/api/v1/commands/staging%3Aapprove", JSON.stringify({ id: "b2", folder: "1987 - Faith [SACD]" })],
      ["/api/v1/commands/staging%3Aapprove", JSON.stringify({ id: "b2" })],
    ]);
  });

  it("posts remove-copies with the folder that names the release", async () => {
    const fetch = ok();
    await removeStagingCopies("k1", "1987 - Faith", { fetch });
    expect(fetch.mock.calls[0][0]).toBe("/api/v1/commands/staging%3Aremove-copies");
    expect((fetch.mock.calls[0][1] as RequestInit).body).toBe(
      JSON.stringify({ id: "k1", folder: "1987 - Faith" }),
    );
  });

  it("posts set-artist with the artist, and the folder only when one is named", async () => {
    const fetch = ok();
    await setStagingArtist("n7", "Some Band", "Mystery Album", { fetch });
    await setStagingArtist("n7", "Some Band", undefined, { fetch });
    const bodies = fetch.mock.calls.map(([url, init]) => [url, (init as RequestInit).body]);
    expect(bodies).toEqual([
      [
        "/api/v1/commands/staging%3Aset-artist",
        JSON.stringify({ id: "n7", folder: "Mystery Album", artist: "Some Band" }),
      ],
      ["/api/v1/commands/staging%3Aset-artist", JSON.stringify({ id: "n7", artist: "Some Band" })],
    ]);
  });

  it("posts retry by id", async () => {
    const fetch = ok();
    await retryStaging("c3", undefined, { fetch });
    expect(fetch.mock.calls[0][0]).toBe("/api/v1/commands/staging%3Aretry");
    expect((fetch.mock.calls[0][1] as RequestInit).body).toBe(JSON.stringify({ id: "c3" }));
    await retryStaging("d4", "hunter2", { fetch });
    expect((fetch.mock.calls[1][1] as RequestInit).body).toBe(
      JSON.stringify({ id: "d4", password: "hunter2" }),
    );
  });

  it("follows only the staging channel and stops when asked", () => {
    const handlers = new Map<string, (event: { data: string }) => void>();
    const close = vi.fn();
    const eventSource = vi.fn<(url: string) => WebEventSource>(() => ({
      addEventListener: (type, listener) => void handlers.set(type, listener),
      close,
    }));
    const received: StagingEvent[] = [];
    const stop = subscribeStagingEvents((event) => received.push(event), { eventSource });

    expect(eventSource).toHaveBeenCalledWith("/api/v1/events?channels=staging%3Aevent");
    handlers.get("staging:event")?.({ data: JSON.stringify({ item: failed }) });
    expect(received).toEqual([{ item: failed }]);
    stop();
    expect(close).toHaveBeenCalled();
  });
});
