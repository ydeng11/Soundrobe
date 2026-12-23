// @vitest-environment jsdom
/**
 * A state file that was reset or cannot be used changes what the app does:
 * automatic tagging stops, staged releases lose their history, learned names
 * are not kept. Only the log said so. These tests hold the UI to saying it.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StateNotices } from "../../src/web/StateNotices";
import { StateNoticeBanner } from "../../src/components/StateNoticeBanner";
import { MonitoringView } from "../../src/web/MonitoringView";
import { StagingView } from "../../src/web/StagingView";
import type { StateNotice } from "../../src/shared/desktop-api";

const resetTagging: StateNotice = {
  file: "background-tagging",
  path: "/data/background-tagging.json",
  problem: "set-aside",
  movedTo: "/data/background-tagging.corrupt-20261223T101500.0Z",
};
const heldTagging: StateNotice = {
  file: "background-tagging",
  path: "/data/background-tagging.json",
  problem: "held",
  reason: "permission denied",
};
const resetStaging: StateNotice = {
  file: "staging",
  path: "/data/staging.json",
  problem: "set-aside",
  movedTo: "/data/staging.corrupt-20261223T101500.0Z",
};
const heldStaging: StateNotice = {
  file: "staging",
  path: "/data/staging.json",
  problem: "held",
  reason: "permission denied",
};
const heldAliases: StateNotice = {
  file: "artist-aliases",
  path: "/data/artist-aliases.json",
  problem: "held",
  reason: "it is not valid JSON",
};

const banners = () => screen.queryAllByTestId("state-notice").map((node) => node.textContent ?? "");

beforeEach(() => window.localStorage.clear());
afterEach(cleanup);

describe("state notices in the browser workspace", () => {
  it("says what a reset turned off, where the old file is and how to go on", async () => {
    render(<StateNotices files={["background-tagging"]} load={async () => [resetTagging]} />);

    const [text] = await waitFor(() => {
      expect(banners()).toHaveLength(1);
      return banners();
    });
    expect(text).toContain("Background tagging was reset and turned off");
    expect(text).toContain("/data/background-tagging.json");
    expect(text).toContain("/data/background-tagging.corrupt-20261223T101500.0Z");
    expect(text).toContain("Settings > Automation");
  });

  it("shows only the files that affect the page", async () => {
    const load = async () => [resetTagging, resetStaging, heldAliases];
    render(<StateNotices files={["staging"]} load={load} />);

    await waitFor(() => expect(banners()).toHaveLength(1));
    expect(banners()[0]).toContain("The list of staged releases was reset");
    expect(banners()[0]).toContain("nothing was imported, moved or deleted");
  });

  it("keeps a dismissed reset away, and shows the next one", async () => {
    const { unmount } = render(<StateNotices files={["staging"]} load={async () => [resetStaging]} />);
    fireEvent.click(await screen.findByRole("button", { name: /Dismiss/ }));
    expect(banners()).toEqual([]);
    unmount();

    const again = { ...resetStaging, movedTo: "/data/staging.corrupt-20261224T090000.0Z" };
    const load = vi.fn(async () => [resetStaging]);
    const second = render(<StateNotices files={["staging"]} load={load} />);
    await waitFor(() => expect(load).toHaveBeenCalled());
    expect(banners()).toEqual([]);
    second.unmount();

    render(<StateNotices files={["staging"]} load={async () => [again]} />);
    await waitFor(() => expect(banners()).toHaveLength(1));
  });

  it("does not let a held file be dismissed: it stays unused until it is fixed", async () => {
    const load = async () => [heldTagging, heldStaging, heldAliases];
    render(<StateNotices files={["background-tagging", "staging", "artist-aliases"]} load={load} />);

    await waitFor(() => expect(banners()).toHaveLength(3));
    expect(screen.queryByRole("button")).toBeNull();
    expect(banners()[0]).toContain("Background tagging is off");
    expect(banners()[0]).toContain("(permission denied)");
    expect(banners()[1]).toContain("Staging is paused");
    expect(banners()[2]).toContain("Learned artist names are not being saved");
  });

  it("drops a notice when the file is repaired and the window gets focus again", async () => {
    let notices: StateNotice[] = [heldAliases];
    render(<StateNotices files={["artist-aliases"]} load={async () => notices} />);
    await waitFor(() => expect(banners()).toHaveLength(1));

    notices = [];
    fireEvent.focus(window);

    await waitFor(() => expect(banners()).toEqual([]));
  });

  it("keeps what it shows when the notices cannot be read", async () => {
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});
    const load = vi.fn<() => Promise<StateNotice[]>>().mockResolvedValueOnce([heldAliases]);
    load.mockRejectedValue(new Error("offline"));
    render(<StateNotices files={["artist-aliases"]} load={load} />);
    await waitFor(() => expect(banners()).toHaveLength(1));

    fireEvent.focus(window);

    await waitFor(() => expect(logged).toHaveBeenCalled());
    expect(banners()).toHaveLength(1);
    logged.mockRestore();
  });

  it("puts tagging and learned names on Monitoring and the ledger on Staging", async () => {
    window.api = {
      getStateNotices: vi.fn().mockResolvedValue([resetTagging, resetStaging, heldAliases]),
    } as unknown as typeof window.api;
    const never = () => new Promise<never>(() => {});
    const monitoring = render(
      <MonitoringView loadStatus={never} loadReleases={never} readLog={never} refreshMs={0} />,
    );
    await waitFor(() => expect(banners()).toHaveLength(2));
    expect(banners().join()).toContain("Background tagging was reset");
    expect(banners().join()).toContain("Learned artist names");
    monitoring.unmount();

    render(<StagingView load={never} subscribe={() => () => {}} refreshMs={0} />);
    await waitFor(() => expect(banners()).toHaveLength(1));
    expect(banners()[0]).toContain("staged releases was reset");
  });
});

describe("the state notice in the desktop app", () => {
  it("shows what the desktop reports, and nothing when all is well", async () => {
    const getStateNotices = vi.fn().mockResolvedValue([heldAliases]);
    window.api = { getStateNotices } as unknown as typeof window.api;
    render(<StateNoticeBanner />);

    expect((await screen.findByRole("status")).textContent).toContain(
      "Learned artist names are not being saved",
    );

    getStateNotices.mockResolvedValue([]);
    fireEvent.focus(window);
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
  });
});
