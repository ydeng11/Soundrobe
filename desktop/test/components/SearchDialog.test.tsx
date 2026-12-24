// @vitest-environment jsdom
import { describe, it, expect, vi, afterEach, beforeEach } from "vitest";
import React from "react";
import { render, screen, fireEvent, cleanup, waitFor } from "@testing-library/react";
import { SearchDialog } from "../../src/components/SearchDialog";
import type { ReleaseSearchPage, ProviderAlbum } from "../../../src/shared/desktop-api";

afterEach(() => {
  cleanup();
  delete (window as unknown as Record<string, unknown>).api;
});

function makeSearchPage(overrides?: Partial<ReleaseSearchPage>): ReleaseSearchPage {
  return {
    results: [
      {
        provider: "musicbrainz",
        id: "mb-1",
        title: "OK Computer",
        artist: "Radiohead",
        year: "1997",
        trackCount: 12,
        country: "GB",
        formats: ["CD"],
        catalogNumber: undefined,
        barcode: undefined,
      },
      {
        provider: "musicbrainz",
        id: "mb-2",
        title: "Kid A",
        artist: "Radiohead",
        year: "2000",
        trackCount: 10,
        country: "GB",
        formats: ["CD"],
        catalogNumber: undefined,
        barcode: undefined,
      },
    ],
    page: 1,
    pageSize: 10,
    total: 2,
    hasNext: false,
    ...overrides,
  };
}

function makePagedSearchPage(page: number, pageSize = 100, total = 205): ReleaseSearchPage {
  const start = (page - 1) * pageSize;
  const end = Math.min(start + pageSize, total);
  return {
    results: Array.from({ length: Math.max(0, end - start) }, (_, index) => {
      const number = start + index + 1;
      return {
        provider: "musicbrainz" as const,
        id: `mb-${number}`,
        title: `Release ${number}`,
        artist: "Artist",
        year: "2000",
        country: "US",
        formats: ["CD"],
      };
    }),
    page,
    pageSize,
    total,
    hasNext: end < total,
  };
}

function makeProviderAlbum(overrides?: Partial<ProviderAlbum>): ProviderAlbum {
  return {
    id: "mb-1",
    title: "OK Computer",
    artist: "Radiohead",
    artists: ["Radiohead"],
    artistId: "mb-artist-1",
    year: "1997",
    genre: "Alternative",
    tracks: [
      { title: "Airbag", matchTitles: [], artists: [], trackNumber: 1, recordingId: "t1", length: 4 * 60 },
      { title: "Paranoid Android", matchTitles: [], artists: [], trackNumber: 2, recordingId: "t2", length: 6 * 60 },
    ],
    ...overrides,
  };
}

beforeEach(() => {
  window.api = {
    readAlbum: vi.fn().mockResolvedValue({ tracks: Array.from({ length: 12 }, () => ({})) }),
    releaseTrackCount: vi.fn().mockResolvedValue(12),
    searchReleases: vi.fn().mockResolvedValue(makeSearchPage()),
    resolveRelease: vi.fn().mockResolvedValue(makeProviderAlbum()),
  } as unknown as Window["api"];
});

describe("SearchDialog", () => {
  const defaultProps = {
    open: true,
    albumPath: "/music/Album",
    onClose: vi.fn(),
    onSelectRelease: vi.fn(),
  };

  it("compares the complete local album and keeps unknown counts out of exact matches", async () => {
    vi.mocked(window.api.searchReleases).mockResolvedValue(makeSearchPage({
      results: [...makeSearchPage().results, { provider: "musicbrainz", id: "unknown", title: "Unknown edition", formats: [] }],
    }));
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Radiohead" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Track count unknown");
    fireEvent.click(screen.getByLabelText("Same track count (12)"));
    expect(screen.getByText("OK Computer")).toBeTruthy();
    expect(screen.queryByText("Kid A")).toBeNull();
    expect(screen.queryByText("Unknown edition")).toBeNull();
    fireEvent.change(screen.getByLabelText("Filter track count"), { target: { value: "10" } });
    expect((screen.getByLabelText("Same track count (12)") as HTMLInputElement).checked).toBe(false);
    expect(screen.getByText("Kid A")).toBeTruthy();
  });

  it("narrows editions by country, format and catalog number without another search", async () => {
    vi.mocked(window.api.searchReleases).mockResolvedValue(makeSearchPage({
      results: [
        { provider: "musicbrainz", id: "1", title: "Album", country: "GB", formats: ["CD"], catalogNumber: "ABC-123", trackCount: 12 },
        { provider: "musicbrainz", id: "2", title: "Other", country: "US", formats: ["Vinyl"], barcode: "999", trackCount: 10 },
      ],
    }));
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("ABC-123");
    expect(screen.getByLabelText("Filter title, artist, catalog number or barcode")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Filter country"), { target: { value: "GB" } });
    fireEvent.change(screen.getByLabelText("Filter format"), { target: { value: "CD" } });
    fireEvent.change(screen.getByLabelText("Filter title, artist, catalog number or barcode"), { target: { value: "abc-123" } });
    expect(screen.getByText("Album")).toBeTruthy();
    expect(screen.queryByText("Other")).toBeNull();
    fireEvent.click(screen.getByText("Clear filters"));
    expect(screen.getByText("Other")).toBeTruthy();
    expect(window.api.searchReleases).toHaveBeenCalledTimes(1);
  });

  it("loads missing Discogs counts before count filtering and keeps successful counts on retry", async () => {
    vi.mocked(window.api.searchReleases).mockResolvedValue(makeSearchPage({
      results: [
        { provider: "discogs", id: "1", kind: "master", title: "Master edition", formats: ["CD"] },
        { provider: "discogs", id: "1", kind: "release", title: "Release edition", formats: ["CD"] },
      ],
    }));
    vi.mocked(window.api.releaseTrackCount).mockResolvedValueOnce(12).mockRejectedValueOnce(new Error("Unavailable")).mockResolvedValueOnce(10);
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Load track counts for 2 releases");
    fireEvent.click(screen.getByLabelText("Same track count (12)"));
    fireEvent.click(screen.getByText("Load track counts for 2 releases"));
    await screen.findByText(/1 count lookup failed/);
    expect(window.api.releaseTrackCount).toHaveBeenNthCalledWith(1, "discogs", "1", "master");
    expect(window.api.releaseTrackCount).toHaveBeenNthCalledWith(2, "discogs", "1", "release");
    expect(screen.getByText("Master edition")).toBeTruthy();
    fireEvent.click(screen.getByText("Load track counts for 1 release"));
    await waitFor(() => expect(window.api.releaseTrackCount).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(screen.queryByText("Load track counts for 1 release")).toBeNull());
    expect(screen.queryByText("Release edition")).toBeNull();
    expect(window.api.resolveRelease).not.toHaveBeenCalled();
  });

  it("sorts nearest counts first with stable ties and unknown counts last", async () => {
    vi.mocked(window.api.searchReleases).mockResolvedValue(makeSearchPage({ results: [
      { provider: "musicbrainz", id: "u", title: "Unknown", formats: [] },
      { provider: "musicbrainz", id: "a", title: "Eleven", trackCount: 11, formats: [] },
      { provider: "musicbrainz", id: "b", title: "Thirteen", trackCount: 13, formats: [] },
      { provider: "musicbrainz", id: "c", title: "Twelve", trackCount: 12, formats: [] },
    ] }));
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Twelve");
    fireEvent.change(screen.getByLabelText("Sort results"), { target: { value: "closest" } });
    const cards = screen.getAllByRole("button").filter((button) => /Unknown|Eleven|Thirteen|Twelve/.test(button.textContent ?? ""));
    expect(cards.map((card) => card.textContent?.split("tracks")[0])).toEqual(["Twelve12 ", "Eleven11 ", "Thirteen13 ", "UnknownTrack count unknownMB"]);
  });

  it("cancels scheduling and ignores an in-flight count after cancellation", async () => {
    let finish!: (count: number) => void;
    vi.mocked(window.api.searchReleases).mockResolvedValue(makePagedSearchPage(1, 100, 12));
    vi.mocked(window.api.releaseTrackCount).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Load track counts for 12 releases");
    fireEvent.click(screen.getByText("Load track counts for 12 releases"));
    fireEvent.click(screen.getByText("Cancel count loading"));
    finish(12);
    await waitFor(() => expect(screen.getByText("Load track counts for 12 releases")).toBeTruthy());
    expect(window.api.releaseTrackCount).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("12 tracks")).toBeNull();
  });

  it("loads counts beyond the visible page and reuses them after returning to search", async () => {
    vi.mocked(window.api.searchReleases).mockResolvedValue(makePagedSearchPage(1, 100, 12));
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Load track counts for 12 releases");
    fireEvent.click(screen.getByText("Load track counts for 12 releases"));
    await waitFor(() => expect(screen.queryByText(/Loading track counts/)).toBeNull());
    expect(window.api.releaseTrackCount).toHaveBeenCalledTimes(12);
    fireEvent.click(screen.getByTitle("Back to search"));
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Results (12)");
    expect(screen.queryByText(/Load track counts for/)).toBeNull();
    expect(window.api.searchReleases).toHaveBeenCalledTimes(1);
  });

  it("ignores an old album read and count result when the selected album changes", async () => {
    let oldAlbum!: (album: never) => void;
    let oldCount!: (count: number) => void;
    vi.mocked(window.api.readAlbum).mockImplementationOnce(() => new Promise((resolve) => { oldAlbum = resolve; }))
      .mockResolvedValueOnce({ tracks: [{}, {}] } as never);
    vi.mocked(window.api.searchReleases).mockResolvedValue(makePagedSearchPage(1, 100, 1));
    vi.mocked(window.api.releaseTrackCount).mockImplementationOnce(() => new Promise((resolve) => { oldCount = resolve; }));
    const view = render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("Load track counts for 1 release");
    fireEvent.click(screen.getByText("Load track counts for 1 release"));
    view.rerender(<SearchDialog {...defaultProps} albumPath="/music/New" />);
    await screen.findByText("Local album: 2 tracks");
    oldAlbum({ tracks: Array(99).fill({}) } as never);
    oldCount(99);
    await waitFor(() => expect(screen.queryByText(/99 tracks/)).toBeNull());
    expect(screen.getByText("Load track counts for 1 release")).toBeTruthy();
  });

  it("keeps edition filters when returning from release details", async () => {
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("OK Computer");
    fireEvent.click(screen.getByLabelText("Same track count (12)"));
    fireEvent.change(screen.getByLabelText("Filter country"), { target: { value: "GB" } });
    fireEvent.change(screen.getByLabelText("Sort results"), { target: { value: "closest" } });
    fireEvent.click(screen.getByText("OK Computer"));
    await screen.findByText("Tracks (12)");
    fireEvent.click(screen.getByText("Back"));
    expect((screen.getByLabelText("Same track count (12)") as HTMLInputElement).checked).toBe(true);
    expect((screen.getByLabelText("Filter country") as HTMLSelectElement).value).toBe("GB");
    expect((screen.getByLabelText("Sort results") as HTMLSelectElement).value).toBe("closest");
    expect(screen.queryByText("Kid A")).toBeNull();
  });

  it("explains local read failures while keeping manual provider search usable", async () => {
    vi.mocked(window.api.readAlbum).mockRejectedValue(new Error("Album unavailable"));
    render(<SearchDialog {...defaultProps} />);
    await screen.findByText("Local track count unavailable: Album unavailable");
    fireEvent.change(screen.getByPlaceholderText("Artist name"), { target: { value: "Artist" } });
    fireEvent.click(screen.getByText("Search"));
    await screen.findByText("OK Computer");
    expect((screen.getByLabelText("Same track count (unknown)") as HTMLInputElement).disabled).toBe(true);
    expect((screen.getByLabelText("Filter track count") as HTMLSelectElement).disabled).toBe(false);
  });

  it("renders the search form with provider selector", () => {
    render(<SearchDialog {...defaultProps} />);
    expect(screen.getByText("MusicBrainz")).toBeTruthy();
    expect(screen.getByText("Discogs")).toBeTruthy();
    expect(screen.getByPlaceholderText("Artist name")).toBeTruthy();
    expect(screen.getByPlaceholderText("Album title")).toBeTruthy();
  });

  it("renders optional fields: year, country, format, catalog, barcode", () => {
    render(<SearchDialog {...defaultProps} />);
    expect(screen.getByPlaceholderText("e.g. 2004")).toBeTruthy();
    expect(screen.getByPlaceholderText("e.g. US")).toBeTruthy();
    expect(screen.getByPlaceholderText("e.g. CD")).toBeTruthy();
  });

  it("disables search button when both artist and album are empty", () => {
    render(<SearchDialog {...defaultProps} />);
    const btn = screen.getByText("Search") as HTMLButtonElement;
    expect(btn.disabled).toBe(true);
  });

  it("enables search button when artist is filled", () => {
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    expect((screen.getByText("Search") as HTMLButtonElement).disabled).toBe(false);
  });

  it("calls searchReleases on submit and shows results", async () => {
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "OK Computer" },
    });
    fireEvent.click(screen.getByText("Search"));

    await waitFor(() => {
      expect(window.api.searchReleases).toHaveBeenCalledWith(
        expect.objectContaining({ provider: "musicbrainz", artist: "Radiohead", album: "OK Computer" }),
      );
    });
    await waitFor(() => {
      expect(screen.getByText("OK Computer")).toBeTruthy();
      expect(screen.getByText("Kid A")).toBeTruthy();
    });
  });

  it("fetches every provider page once and paginates the cached results locally", async () => {
    const mockSearch = vi.fn().mockImplementation(({ page = 1, pageSize = 100 }) =>
      Promise.resolve(makePagedSearchPage(page, pageSize)),
    );
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));

    await waitFor(() => expect(mockSearch).toHaveBeenCalledTimes(3));
    expect(mockSearch.mock.calls.map(([request]) => request.page)).toEqual([1, 2, 3]);
    expect(mockSearch.mock.calls.every(([request]) => request.pageSize === 100)).toBe(true);
    expect(screen.getByText("Release 1")).toBeTruthy();
    expect(screen.queryByText("Release 11")).toBeNull();
    expect(screen.getByText("Page 1 of 21")).toBeTruthy();

    fireEvent.click(screen.getByText("Next >"));
    expect(screen.getByText("Release 11")).toBeTruthy();
    expect(screen.queryByText("Release 1")).toBeNull();
    expect(mockSearch).toHaveBeenCalledTimes(3);
  });

  it("loads every Discogs page before filtering globally", async () => {
    const mockSearch = vi.fn().mockImplementation(({ page = 1 }) => Promise.resolve({
      results: [
        {
          provider: "discogs" as const,
          id: `dg-${page}-live`,
          title: `Discogs page ${page} live`,
          formats: ["CD"],
        },
        {
          provider: "discogs" as const,
          id: `dg-${page}-studio`,
          title: `Discogs page ${page} studio`,
          formats: ["CD"],
        },
      ],
      page,
      pageSize: 10,
      total: 20,
      hasNext: page < 2,
    }));
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));

    await waitFor(() => expect(screen.getByText("Discogs page 1 live")).toBeTruthy());
    await waitFor(() => expect(mockSearch).toHaveBeenCalledTimes(2));
    const filter = screen.getByLabelText("Filter title, artist, catalog number or barcode");
    expect((screen.getByLabelText("Filter track count") as HTMLSelectElement).disabled).toBe(true);
    fireEvent.change(filter, { target: { value: "studio" } });
    expect(screen.getByText("Discogs page 1 studio")).toBeTruthy();
    expect(screen.queryByText("Discogs page 1 live")).toBeNull();
    expect(screen.getByText("Discogs page 2 studio")).toBeTruthy();
    expect(mockSearch).toHaveBeenLastCalledWith(expect.objectContaining({ page: 2, pageSize: 100 }));
  });

  it("does not offer track-count sorting for Discogs results", async () => {
    window.api.searchReleases = vi.fn().mockResolvedValue({
      results: [{
        provider: "discogs" as const,
        id: "dg-1",
        title: "Album",
        artist: "Artist",
        formats: ["CD"],
      }],
      page: 1,
      pageSize: 100,
      total: 1,
      hasNext: false,
    });
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));

    await waitFor(() => expect(screen.getByText("Album")).toBeTruthy());
    expect((screen.getByLabelText("Filter track count") as HTMLSelectElement).disabled).toBe(true);
    expect(screen.queryByRole("option", { name: "Tracks: most" })).toBeNull();
    expect(screen.queryByRole("option", { name: "Tracks: fewest" })).toBeNull();
  });

  it("combines result filters and sorts the complete catalog locally", async () => {
    window.api.searchReleases = vi.fn().mockResolvedValue({
      results: [
        { provider: "musicbrainz", id: "one", title: "Alpha", artist: "Artist A", year: "2000", trackCount: 10, formats: [] },
        { provider: "musicbrainz", id: "two", title: "Beta", artist: "Artist B", year: "1999", trackCount: 8, formats: [] },
        { provider: "musicbrainz", id: "three", title: "Gamma", artist: "Artist A", year: "2001", trackCount: 12, formats: [] },
        { provider: "musicbrainz", id: "four", title: "Delta", artist: "Other", formats: [] },
      ],
      page: 1,
      pageSize: 100,
      total: 4,
      hasNext: false,
    });
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Alpha")).toBeTruthy());

    fireEvent.change(screen.getByLabelText("Filter title, artist, catalog number or barcode"), {
      target: { value: "Artist A" },
    });
    fireEvent.change(screen.getByLabelText("Filter year"), {
      target: { value: "2001" },
    });
    fireEvent.change(screen.getByLabelText("Filter track count"), {
      target: { value: "12" },
    });
    expect(screen.getByText("Gamma")).toBeTruthy();
    expect(screen.queryByText("Alpha")).toBeNull();
    expect(screen.getByText("Results (1 of 4)")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Filter year"), { target: { value: "" } });
    fireEvent.change(screen.getByLabelText("Filter track count"), { target: { value: "" } });
    fireEvent.change(screen.getByLabelText("Sort results"), {
      target: { value: "year-desc" },
    });
    const cards = screen.getAllByRole("button").filter((button) =>
      ["Gamma", "Alpha"].some((title) => button.textContent?.includes(title)),
    );
    expect(cards[0].textContent).toContain("Gamma");
    expect(cards[1].textContent).toContain("Alpha");
    expect(cards[0].textContent).toContain("12 tracks");
  });

  it("filters all cached release titles without making another provider request", async () => {
    const mockSearch = vi.fn().mockImplementation(({ page = 1, pageSize = 100 }) =>
      Promise.resolve(makePagedSearchPage(page, pageSize)),
    );
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));

    await waitFor(() => expect(mockSearch).toHaveBeenCalledTimes(3));
    fireEvent.click(screen.getByText("Next >"));
    fireEvent.change(screen.getByLabelText("Filter title, artist, catalog number or barcode"), {
      target: { value: "release 205" },
    });

    expect(screen.getByText("Release 205")).toBeTruthy();
    expect(screen.getByText("Results (1 of 205)")).toBeTruthy();
    expect(screen.queryByText("Next >")).toBeNull();
    expect(mockSearch).toHaveBeenCalledTimes(3);

    fireEvent.change(screen.getByLabelText("Filter title, artist, catalog number or barcode"), {
      target: { value: "does not exist" },
    });
    expect(screen.getByText("No cached releases match these filters.")).toBeTruthy();
    expect(mockSearch).toHaveBeenCalledTimes(3);
  });

  it("clears visible results when the dialog closes", async () => {
    const { rerender } = render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());

    rerender(<SearchDialog {...defaultProps} open={false} />);
    rerender(<SearchDialog {...defaultProps} open />);

    await waitFor(() => expect(screen.getByText("Search releases")).toBeTruthy());
    expect(screen.queryByText("OK Computer")).toBeNull();
    expect(screen.queryByLabelText("Filter title, artist, catalog number or barcode")).toBeNull();
  });

  it("reuses a completed MusicBrainz catalog after Back and close/reopen", async () => {
    const mockSearch = vi.fn().mockImplementation(({ page = 1, pageSize = 100 }) =>
      Promise.resolve(makePagedSearchPage(page, pageSize, 101)),
    );
    window.api.searchReleases = mockSearch;
    const { rerender } = render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(mockSearch).toHaveBeenCalledTimes(2));

    fireEvent.click(document.querySelector("[title='Back to search']")!);
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Release 1")).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(2);

    rerender(<SearchDialog {...defaultProps} open={false} />);
    rerender(<SearchDialog {...defaultProps} open />);
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Release 1")).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(2);
  });

  it("does not duplicate an identical search while its request is in flight", async () => {
    let resolveSearch!: (page: ReleaseSearchPage) => void;
    const pendingSearch = new Promise<ReleaseSearchPage>((resolve) => {
      resolveSearch = resolve;
    });
    const mockSearch = vi.fn().mockReturnValue(pendingSearch);
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    const artistInput = screen.getByPlaceholderText("Artist name");
    fireEvent.change(artistInput, { target: { value: "Radiohead" } });

    fireEvent.keyDown(artistInput, { key: "Enter" });
    fireEvent.keyDown(artistInput, { key: "Enter" });

    expect(mockSearch).toHaveBeenCalledTimes(1);
    resolveSearch(makeSearchPage());
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());
  });

  it("caches a completed multi-page catalog and reuses it", async () => {
    const mockSearch = vi.fn().mockImplementation(({ page = 1 }) => Promise.resolve({
      results: [{
        provider: "discogs" as const,
        id: `dg-${page}`,
        title: `Discogs page ${page}`,
        formats: ["CD"],
      }],
      page,
      pageSize: 100,
      total: 3,
      hasNext: page < 3,
    }));
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Discogs page 1")).toBeTruthy());
    await waitFor(() => expect(mockSearch).toHaveBeenCalledTimes(3));

    fireEvent.click(document.querySelector("[title='Back to search']")!);
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Discogs page 1")).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(3);
  });

  it("uses all trimmed search fields and provider to invalidate the latest-query cache", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "  Radiohead  " },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());

    fireEvent.click(document.querySelector("[title='Back to search']")!);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(1);

    const changedFields = [
      ["Artist name", "Muse"],
      ["Album title", "Kid A"],
      ["e.g. 2004", "2000"],
      ["e.g. US", "GB"],
      ["e.g. CD", "Vinyl"],
      ["e.g. CDP 7243...", "CAT-1"],
      ["UPC/EAN", "123456"],
    ] as const;
    for (const [placeholder, value] of changedFields) {
      fireEvent.click(document.querySelector("[title='Back to search']")!);
      fireEvent.change(screen.getByPlaceholderText(placeholder), { target: { value } });
      fireEvent.click(screen.getByText("Search"));
      await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());
    }

    fireEvent.click(document.querySelector("[title='Back to search']")!);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(9);

    fireEvent.click(document.querySelector("[title='Back to search']")!);
    fireEvent.click(screen.getByText("MusicBrainz"));
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(10);
  });

  it("caches a successful empty result", async () => {
    const mockSearch = vi.fn().mockResolvedValue({
      results: [], page: 1, pageSize: 10, total: 0, hasNext: false,
    });
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "Missing Album" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText(/No releases found/)).toBeTruthy());

    fireEvent.click(document.querySelector("[title='Back to search']")!);
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText(/No releases found/)).toBeTruthy());
    expect(mockSearch).toHaveBeenCalledTimes(1);
  });

  it("does not cache a partial MusicBrainz catalog after a later page fails", async () => {
    const mockSearch = vi.fn()
      .mockImplementationOnce(() => Promise.resolve(makePagedSearchPage(1, 100, 101)))
      .mockRejectedValueOnce(new Error("Page 2 failed"))
      .mockImplementation(({ page = 1, pageSize = 100 }) =>
        Promise.resolve(makePagedSearchPage(page, pageSize, 101)),
      );
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Artist" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Page 2 failed")).toBeTruthy());

    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("Results (101)")).toBeTruthy());
    expect(mockSearch.mock.calls.map(([request]) => request.page)).toEqual([1, 2, 1, 2]);
  });

  it("shows empty state when no results", async () => {
    window.api.searchReleases = vi.fn().mockResolvedValue({
      results: [], page: 1, pageSize: 10, total: 0, hasNext: false,
    });
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Unknown Artist" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(screen.getByText(/No releases found/)).toBeTruthy();
    });
  });

  it("shows error state and retry works", async () => {
    window.api.searchReleases = vi.fn().mockRejectedValue(new Error("Network error"));
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(screen.getByText(/Network error/)).toBeTruthy();
    });
    // Retry works
    window.api.searchReleases = vi.fn().mockResolvedValue(makeSearchPage());
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(screen.getByText("OK Computer")).toBeTruthy();
    });
  });

  it("opens detail view when clicking a result", async () => {
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(screen.getByText("OK Computer")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("OK Computer"));
    await waitFor(() => {
      expect(window.api.resolveRelease).toHaveBeenCalledWith("musicbrainz", "mb-1", undefined);
      expect(screen.getByText("Airbag")).toBeTruthy();
    });
  });

  it("ignores a stale detail failure after the dialog closes", async () => {
    let rejectDetail!: (reason?: unknown) => void;
    vi.mocked(window.api.resolveRelease).mockImplementationOnce(() => new Promise((_, reject) => {
      rejectDetail = reject;
    }));
    const view = render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => expect(screen.getByText("OK Computer")).toBeTruthy());
    fireEvent.click(screen.getByText("OK Computer"));
    await waitFor(() => expect(window.api.resolveRelease).toHaveBeenCalled());

    view.rerender(<SearchDialog {...defaultProps} open={false} />);
    rejectDetail(new Error("Stale detail"));
    view.rerender(<SearchDialog {...defaultProps} open />);
    await waitFor(() => expect(screen.getByText("Search releases")).toBeTruthy());
    expect(screen.queryByText("Stale detail")).toBeNull();
  });

  it("back from detail returns to results", async () => {
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(screen.getByText("OK Computer")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("OK Computer"));
    await waitFor(() => {
      expect(screen.getByText("Airbag")).toBeTruthy();
    });
    // Back button
    const backBtn = document.querySelector("[title='Back to results']");
    expect(backBtn).toBeTruthy();
    fireEvent.click(backBtn!);
    await waitFor(() => {
      expect(screen.getByText("OK Computer")).toBeTruthy();
    });
  });

  it("selects a release and calls onSelectRelease", async () => {
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(screen.getByText("OK Computer")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("OK Computer"));
    await waitFor(() => {
      expect(screen.getByText("Airbag")).toBeTruthy();
    });
    fireEvent.click(screen.getByText("Select this release"));
    await waitFor(() => {
      expect(defaultProps.onSelectRelease).toHaveBeenCalledWith(
        expect.objectContaining({ id: "mb-1" }),
        "musicbrainz",
      );
    });
  });

  it("cancels without calling write methods", () => {
    render(<SearchDialog {...defaultProps} />);
    const closeBtn = document.querySelector("[aria-label='Search releases'] button:last-child");
    if (closeBtn) fireEvent.click(closeBtn);
    expect(defaultProps.onClose).toHaveBeenCalled();
    expect(window.api.resolveRelease).not.toHaveBeenCalled();
  });

  it("switches provider label for catalog number", () => {
    render(<SearchDialog {...defaultProps} />);
    // Default is MusicBrainz
    const labels = screen.getAllByText(/Catalog Number/);
    expect(labels.length).toBeGreaterThanOrEqual(1);
    // Switch to Discogs
    fireEvent.click(screen.getByText("Discogs"));
    expect(screen.getByText(/Catalog Number/)).toBeTruthy();
  });

  it("accepts artist-only search on MusicBrainz", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(mockSearch).toHaveBeenCalledWith(
        expect.objectContaining({ artist: "Radiohead", album: undefined }),
      );
    });
  });

  it("accepts album-only search on MusicBrainz", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "OK Computer" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(mockSearch).toHaveBeenCalledWith(
        expect.objectContaining({ album: "OK Computer", artist: undefined }),
      );
    });
  });

  it("accepts artist-only search on Discogs", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Nirvana" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(mockSearch).toHaveBeenCalledWith(
        expect.objectContaining({ artist: "Nirvana", album: undefined }),
      );
    });
  });

  it("sends undefined for blank optional fields", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "OK Computer" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      const call = mockSearch.mock.calls[0][0];
      expect(call.year).toBeUndefined();
      expect(call.country).toBeUndefined();
      expect(call.format).toBeUndefined();
      expect(call.catalogNumber).toBeUndefined();
      expect(call.barcode).toBeUndefined();
    });
  });

  it("sends trim whitespace values", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "  Radiohead  " },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(mockSearch).toHaveBeenCalledWith(
        expect.objectContaining({ artist: "Radiohead" }),
      );
    });
  });

  it("sends undefined for whitespace-only optional fields", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Radiohead" },
    });
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "OK Computer" },
    });
    fireEvent.change(screen.getByPlaceholderText("e.g. 2004"), {
      target: { value: "  " },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      const call = mockSearch.mock.calls[0][0];
      expect(call.year).toBeUndefined();
    });
  });

  it("shows Artist or Album is required hint", () => {
    render(<SearchDialog {...defaultProps} />);
    expect(screen.getByText(/Artist or Album is required/)).toBeTruthy();
    expect(screen.getByText(/All other fields are optional/)).toBeTruthy();
  });

  // ── Discogs-specific ─────────────────────────────────────────

  it("accepts album-only search on Discogs", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "Nevermind" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(mockSearch).toHaveBeenCalledWith(
        expect.objectContaining({ album: "Nevermind", artist: undefined }),
      );
    });
  });

  it("accepts artist+album search on Discogs", async () => {
    const mockSearch = vi.fn().mockResolvedValue(makeSearchPage());
    window.api.searchReleases = mockSearch;
    render(<SearchDialog {...defaultProps} />);
    fireEvent.click(screen.getByText("Discogs"));
    fireEvent.change(screen.getByPlaceholderText("Artist name"), {
      target: { value: "Nirvana" },
    });
    fireEvent.change(screen.getByPlaceholderText("Album title"), {
      target: { value: "Nevermind" },
    });
    fireEvent.click(screen.getByText("Search"));
    await waitFor(() => {
      expect(mockSearch).toHaveBeenCalledWith(
        expect.objectContaining({ artist: "Nirvana", album: "Nevermind" }),
      );
    });
  });
});
