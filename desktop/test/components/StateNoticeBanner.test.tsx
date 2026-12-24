// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StateNoticeBanner } from "../../src/components/StateNoticeBanner";
import type { StateNotice } from "../../../src/shared/desktop-api";

const heldAliases: StateNotice = {
  file: "artist-aliases",
  path: "/data/artist-aliases.json",
  problem: "held",
  reason: "it is not valid JSON",
};

afterEach(cleanup);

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
