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
import { stagingRows, upsertItem } from "../../src/web/staging";
import {
  approveStaging,
  retryStaging,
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

describe("Staging transport", () => {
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
