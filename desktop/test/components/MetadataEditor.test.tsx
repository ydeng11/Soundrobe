// @vitest-environment jsdom
import { describe, it, expect, vi, afterEach } from "vitest";
import React from "react";
import { render, screen, fireEvent, cleanup } from "@testing-library/react";

afterEach(() => cleanup());
import { MetadataEditor } from "../../src/components/MetadataEditor";
import type { TrackData } from "../../../src/shared/desktop-api";

function makeTrack(overrides?: Partial<TrackData>): TrackData {
  return {
    path: "/music/song.mp3",
    title: "Test Title",
    artist: "Test Artist",
    artists: [],
    album: "Test Album",
    albumArtist: "Test Album Artist",
    albumArtists: [],
    trackNumber: 1,
    trackTotal: 10,
    discNumber: 1,
    discTotal: 1,
    year: "2023",
    genre: "Rock",
    composer: "Test Composer",
    lyrics: null,
    compilation: null,
    musicbrainzTrackId: "mb-track-123",
    musicbrainzAlbumId: "mb-album-456",
    musicbrainzArtistId: "mb-artist-789",
    hasCover: false,
    sizeBytes: 5000000,
    bitrate: 256000,
    sampleRate: 44100,
    codec: "MP3",
    duration: 240,
    ...overrides,
  };
}

describe("MetadataEditor", () => {
  const baseProps = {
    track: makeTrack(),
    dirPath: "/music",
    coverDataUrl: null,
    saving: false,
    onSave: vi.fn(),
    onChangeCover: vi.fn(),
    onRemoveCover: vi.fn(),
  };

  it("displays the filename", () => {
    render(<MetadataEditor {...baseProps} />);
    expect(screen.getByText("song.mp3")).toBeTruthy();
  });

  it("displays tag fields with values", () => {
    render(<MetadataEditor {...baseProps} />);
    expect(screen.getByDisplayValue("Test Title")).toBeTruthy();
    expect(screen.getByDisplayValue("Test Artist")).toBeTruthy();
    expect(screen.getByDisplayValue("Test Album")).toBeTruthy();
    expect(screen.getByDisplayValue("2023")).toBeTruthy();
    expect(screen.getByDisplayValue("1/10")).toBeTruthy();
    expect(screen.getByDisplayValue("Rock")).toBeTruthy();
    expect(screen.getByDisplayValue("Test Composer")).toBeTruthy();
  });

  it("does not render ARTISTS in the metadata panel", () => {
    render(<MetadataEditor {...baseProps} track={makeTrack({ artists: ["foo", "bar"] })} />);

    expect(screen.queryByText("ARTISTS")).toBeNull();
    expect(screen.queryByDisplayValue("foo, bar")).toBeNull();
  });

  it("shows unsaved indicator when a field is edited", () => {
    render(<MetadataEditor {...baseProps} />);
    const titleInput = screen.getByDisplayValue("Test Title");
    fireEvent.change(titleInput, { target: { value: "New Title" } });
    expect(screen.getByText(/Unsaved/i)).toBeTruthy();
  });

  it("clears a stale same-value draft when the selected track refreshes in place", () => {
    const { rerender } = render(
      <MetadataEditor
        {...baseProps}
        track={makeTrack({ album: "WHO CARES" })}
      />,
    );

    const albumInput = screen.getByDisplayValue("WHO CARES");
    fireEvent.change(albumInput, { target: { value: "WHO CARES!" } });
    fireEvent.change(albumInput, { target: { value: "WHO CARES" } });

    rerender(
      <MetadataEditor
        {...baseProps}
        track={makeTrack({ album: "Who Cares?" })}
      />,
    );

    expect(screen.getByDisplayValue("Who Cares?")).toBeTruthy();
    expect(screen.queryByDisplayValue("WHO CARES")).toBeNull();
  });

  it("keeps real unsaved edits when the selected track refreshes in place", () => {
    const { rerender } = render(
      <MetadataEditor
        {...baseProps}
        track={makeTrack({ album: "WHO CARES" })}
      />,
    );

    const albumInput = screen.getByDisplayValue("WHO CARES");
    fireEvent.change(albumInput, { target: { value: "Manual Album" } });

    rerender(
      <MetadataEditor
        {...baseProps}
        track={makeTrack({ album: "Who Cares?" })}
      />,
    );

    expect(screen.getByDisplayValue("Manual Album")).toBeTruthy();
  });

  it("does not call onSave when focus leaves the panel — only the Apply Changes button persists", () => {
    const onSave = vi.fn();
    render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );

    const titleInput = screen.getByDisplayValue("Test Title");
    fireEvent.change(titleInput, { target: { value: "New Title" } });

    const artistInput = screen.getByDisplayValue("Test Artist");
    fireEvent.change(artistInput, { target: { value: "New Artist" } });

    // Simulate focus leaving the panel: blur on the container
    // with relatedTarget outside (null = non-focusable element clicked)
    const container = titleInput.closest('[class*="flex flex-col h-full overflow-y-auto"]');
    expect(container).toBeTruthy();
    fireEvent.blur(container!, { relatedTarget: null });

    // Nothing is persisted until the Apply Changes button is clicked
    expect(onSave).not.toHaveBeenCalled();
  });

  it("calls onSave with changed fields when Apply Changes is clicked", () => {
    const onSave = vi.fn();
    render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );

    const titleInput = screen.getByDisplayValue("Test Title");
    fireEvent.change(titleInput, { target: { value: "New Title" } });

    const artistInput = screen.getByDisplayValue("Test Artist");
    fireEvent.change(artistInput, { target: { value: "New Artist" } });

    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));

    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      title: "New Title",
      artist: "New Artist",
    });
  });

  it("discards unsaved edits when navigating to another track without saving", () => {
    const onSave = vi.fn();
    const { rerender } = render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );

    const titleInput = screen.getByDisplayValue("Test Title");
    fireEvent.change(titleInput, { target: { value: "New Title" } });

    // Navigate to a different track (path changes)
    rerender(
      <MetadataEditor
        {...baseProps}
        onSave={onSave}
        track={makeTrack({ path: "/music/other.mp3", title: "Other Title" })}
      />
    );

    // The draft is discarded and nothing was persisted
    expect(screen.getByDisplayValue("Other Title")).toBeTruthy();
    expect(screen.queryByDisplayValue("New Title")).toBeNull();
    expect(onSave).not.toHaveBeenCalled();
  });

  it("does not call onSave when the component unmounts with unsaved edits", () => {
    const onSave = vi.fn();
    const { unmount } = render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );

    const titleInput = screen.getByDisplayValue("Test Title");
    fireEvent.change(titleInput, { target: { value: "New Title" } });

    unmount();

    // Unmounting must not persist — only the Apply Changes button does
    expect(onSave).not.toHaveBeenCalled();
  });

  it("does not call onSave when focus moves between fields within the panel", () => {
    const onSave = vi.fn();
    render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );

    const titleInput = screen.getByDisplayValue("Test Title");
    const artistInput = screen.getByDisplayValue("Test Artist");

    fireEvent.change(titleInput, { target: { value: "New Title" } });

    // Moving focus from title to artist (both inside the panel)
    // relatedTarget is artistInput which is inside the container
    const container = titleInput.closest('[class*="flex flex-col h-full overflow-y-auto"]');
    expect(container).toBeTruthy();
    fireEvent.blur(titleInput, { relatedTarget: artistInput });

    // onSave should NOT be called
    expect(onSave).not.toHaveBeenCalled();
  });

  it("calls onSave when year is edited and Apply Changes is clicked", () => {
    const onSave = vi.fn();
    render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );

    const yearInput = screen.getByDisplayValue("2023");
    fireEvent.change(yearInput, { target: { value: "1999" } });

    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));

    expect(onSave).toHaveBeenCalledWith({ year: "1999" });
  });

  it("shows saving indicator when saving prop is true", () => {
    render(<MetadataEditor {...baseProps} saving={true} />);
    const savingIndicators = screen.getAllByText(/Saving/i);
    expect(savingIndicators.length).toBeGreaterThanOrEqual(1);
  });

  it("does not show saving or unsaved indicator when saving is false and no edits are pending", () => {
    render(<MetadataEditor {...baseProps} saving={false} />);
    expect(screen.queryByText(/Saving/i)).toBeFalsy();
    expect(screen.queryByText(/Unsaved/i)).toBeFalsy();
  });

  it("shows cover image when coverDataUrl is provided", () => {
    render(
      <MetadataEditor
        {...baseProps}
        coverDataUrl="data:image/jpeg;base64,abc123"
      />
    );
    const img = screen.getByAltText("Cover art");
    expect(img).toBeTruthy();
    expect(img.getAttribute("src")).toBe("data:image/jpeg;base64,abc123");
  });

  it('shows "No cover" when coverDataUrl is null', () => {
    render(<MetadataEditor {...baseProps} coverDataUrl={null} />);
    expect(screen.getByText(/No cover/)).toBeTruthy();
  });

  it("calls onChangeCover when Change button is clicked", () => {
    const onChangeCover = vi.fn();
    render(
      <MetadataEditor {...baseProps} onChangeCover={onChangeCover} />
    );
    const changeButton = screen
      .getAllByRole("button")
      .find((btn) => btn.textContent === "Change");
    expect(changeButton).toBeTruthy();
    if (changeButton) fireEvent.click(changeButton);
    expect(onChangeCover).toHaveBeenCalledOnce();
  });

  it("calls onRemoveCover when Remove button is clicked", () => {
    const onRemoveCover = vi.fn();
    render(
      <MetadataEditor
        {...baseProps}
        coverDataUrl="data:image/jpeg;base64,abc123"
        onRemoveCover={onRemoveCover}
      />
    );
    fireEvent.click(screen.getByText(/Remove/));
    expect(onRemoveCover).toHaveBeenCalledOnce();
  });

  it("displays format details", () => {
    render(<MetadataEditor {...baseProps} />);
    expect(screen.getByText("Codec")).toBeTruthy();
    expect(screen.getByText("Sample Rate")).toBeTruthy();
    expect(screen.getByText("Bitrate")).toBeTruthy();
    expect(screen.getByText("Size")).toBeTruthy();
    expect(screen.getByText("44 kHz")).toBeTruthy();
    expect(screen.getByText("256 kbps")).toBeTruthy();
    expect(screen.getByText("4.8 MB")).toBeTruthy();
  });

  it("displays detailed tags section with MusicBrainz IDs", () => {
    render(<MetadataEditor {...baseProps} />);
    const detailedSections = screen.getAllByText(/MusicBrainz Track ID/);
    expect(detailedSections.length).toBeGreaterThanOrEqual(1);
    expect(detailedSections[0].textContent).toContain("mb-track-123");
    expect(detailedSections[0].textContent).toContain("mb-album-456");
    expect(detailedSections[0].textContent).toContain("mb-artist-789");
  });

  it("handles empty fields gracefully", () => {
    const emptyTrack = makeTrack({
      title: null,
      artist: null,
      album: null,
      year: null,
      trackNumber: null,
      trackTotal: null,
      genre: null,
      composer: null,
    });
    render(<MetadataEditor {...baseProps} track={emptyTrack} />);
    const emptyInputs = screen.getAllByDisplayValue("");
    expect(emptyInputs.length).toBeGreaterThanOrEqual(6);
  });

  it("calls onSave when composer (textarea) is edited and Apply Changes is clicked", () => {
    const onSave = vi.fn();
    render(
      <MetadataEditor {...baseProps} onSave={onSave} />
    );
    const composerInputs = screen.getAllByDisplayValue("Test Composer");
    expect(composerInputs.length).toBeGreaterThanOrEqual(1);
    fireEvent.change(composerInputs[0], { target: { value: "New Composer" } });

    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));

    expect(onSave).toHaveBeenCalledWith({ composer: "New Composer" });
  });

  it("saves an edited field explicitly", () => {
    const onSave = vi.fn();
    render(<MetadataEditor {...baseProps} onSave={onSave} />);

    fireEvent.change(screen.getByDisplayValue("Rock"), {
      target: { value: "Jazz" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));

    expect(onSave).toHaveBeenCalledWith({ genre: "Jazz" });
  });

  describe("download buttons", () => {
    function findButton(name: string) {
      return screen.queryByRole("button", { name });
    }

    it("renders Download button when onDownloadCover is provided", () => {
      render(<MetadataEditor {...baseProps} onDownloadCover={vi.fn()} />);
      expect(findButton("Download")).toBeTruthy();
    });

    it("calls onDownloadCover when Download button is clicked", () => {
      const onDownloadCover = vi.fn();
      render(<MetadataEditor {...baseProps} onDownloadCover={onDownloadCover} />);
      fireEvent.click(findButton("Download")!);
      expect(onDownloadCover).toHaveBeenCalledOnce();
    });

    it("renders Artist button when onDownloadArtistArt is provided", () => {
      render(<MetadataEditor {...baseProps} onDownloadArtistArt={vi.fn()} />);
      expect(findButton("Artist")).toBeTruthy();
    });

    it("calls onDownloadArtistArt when Artist button is clicked", () => {
      const onDownloadArtistArt = vi.fn();
      render(<MetadataEditor {...baseProps} onDownloadArtistArt={onDownloadArtistArt} />);
      fireEvent.click(findButton("Artist")!);
      expect(onDownloadArtistArt).toHaveBeenCalledOnce();
    });

    it("does not render Download or Artist buttons when not provided", () => {
      render(<MetadataEditor {...baseProps} onDownloadCover={undefined} onDownloadArtistArt={undefined} />);
      expect(findButton("Download")).toBeNull();
      expect(findButton("Artist")).toBeNull();
    });
  });

  describe("cover remove button", () => {
    it("does not render Remove button when cover is not present", () => {
      render(<MetadataEditor {...baseProps} coverDataUrl={null} />);
      expect(screen.queryByText(/Remove/)).toBeNull();
    });

    it("hides Remove button after cover is removed via re-render", () => {
      const { rerender } = render(
        <MetadataEditor
          {...baseProps}
          coverDataUrl="data:image/jpeg;base64,abc123"
        />
      );
      expect(screen.getByText(/Remove/)).toBeTruthy();
      expect(screen.getByAltText("Cover art")).toBeTruthy();

      rerender(
        <MetadataEditor
          {...baseProps}
          coverDataUrl={null}
        />
      );
      expect(screen.getByText(/No cover/)).toBeTruthy();
      expect(screen.queryByAltText("Cover art")).toBeNull();
      expect(screen.queryByText(/Remove/)).toBeNull();
    });
  });
});
