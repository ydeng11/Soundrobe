// @vitest-environment jsdom
import { describe, it, expect, vi, afterEach, beforeEach } from "vitest";
import React from "react";
import { render, screen, fireEvent, cleanup, waitFor } from "@testing-library/react";
import { SettingsModal } from "../../src/components/SettingsModal";

afterEach(() => cleanup());

// Global mock for window.api
const defaultMockConfig = {
  llmModel: "mock-model",
  remoteLookupEnabled: true,
  discogsEnabled: true,
  chineseScript: null,
};

beforeEach(() => {
  window.api = {
    appInfo: vi.fn().mockResolvedValue({
      identifier: "com.ihelio.soundrobe",
      version: "0.1.0",
      runtime: "tauri",
      dev: false,
    }),
    getConfig: vi.fn().mockResolvedValue(defaultMockConfig),
    setConfig: vi.fn().mockResolvedValue(undefined),
    setDebugMode: vi.fn().mockResolvedValue(undefined),
    subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
  } as any;
});

function clickTab(label: string) {
  fireEvent.click(screen.getByRole("tab", { name: label }));
}

describe("SettingsModal", () => {
  it("renders nothing when closed", () => {
    const { container } = render(
      <SettingsModal open={false} onClose={() => {}} />,
    );
    expect(container.innerHTML).toBe("");
  });

  it("shows loading state then providers tab content", async () => {
    const mockGetConfig = vi.fn().mockResolvedValue({
      llmModel: "model-v1",
    });

    window.api = {
      getConfig: mockGetConfig,
      setConfig: vi.fn().mockResolvedValue(undefined),
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={() => {}} />);

    // Should show loading initially
    expect(screen.getByText("Loading…")).toBeTruthy();

    // Wait for config to load
    const llmField = await screen.findByDisplayValue("model-v1");
    expect(llmField).toBeTruthy();
    expect(mockGetConfig).toHaveBeenCalledTimes(1);

    // AI & Providers tab is active by default
    expect(screen.getByRole("tab", { name: "AI & Providers" }).getAttribute("aria-selected")).toBe("true");
  });

  it("shows providers content by default with all provider fields", async () => {
    window.api.getConfig = vi.fn().mockResolvedValue({
      llmModel: "test-model",
      remoteLookupEnabled: true,
      discogsEnabled: false,
    });

    render(<SettingsModal open={true} onClose={() => {}} />);

    // Wait for loading to finish
    const llmField = await screen.findByDisplayValue("test-model");
    expect(llmField).toBeTruthy();

    // AI & Providers fields visible
    expect(
      screen.getByPlaceholderText(
        "sk-… (leave blank to keep current)",
      ),
    ).toBeTruthy();
    // Discogs Token + TheAudioDB API Key have the same placeholder, both on AI & Providers tab
    expect(
      screen.getAllByPlaceholderText(
        "(leave blank to keep current)",
      ).length,
    ).toBe(2);
    expect(screen.getByText("Version 0.1.0")).toBeTruthy();

    // Metadata fields should NOT be visible on the default AI & Providers tab
    expect(screen.queryByText("Auto-download Lyrics")).toBeNull();
  });

  it("switches to metadata tab and shows metadata fields", async () => {
    window.api.getConfig = vi.fn().mockResolvedValue({
      llmModel: "model",
      lyricsDownloadEnabled: true,
    });

    render(<SettingsModal open={true} onClose={() => {}} />);

    await screen.findByDisplayValue("model");

    // Switch to Metadata tab
    clickTab("Metadata");
    expect(screen.getByRole("tab", { name: "Metadata" }).getAttribute("aria-selected")).toBe("true");

    // AI & Providers fields hidden, metadata visible
    expect(screen.queryByPlaceholderText("sk-… (leave blank to keep current)")).toBeNull();
    expect(screen.getByText("Auto-download Lyrics")).toBeTruthy();
  });

  it("switches to advanced tab and shows advanced fields", async () => {
    window.api.getConfig = vi.fn().mockResolvedValue({
      llmModel: "model",
      remoteLookupEnabled: true,
      discogsEnabled: false,
      debug: true,
    });

    render(<SettingsModal open={true} onClose={() => {}} />);

    await screen.findByDisplayValue("model");

    // Switch to Advanced tab
    clickTab("Advanced");
    expect(screen.getByRole("tab", { name: "Advanced" }).getAttribute("aria-selected")).toBe("true");

    expect(screen.getByText("Debug Mode")).toBeTruthy();
  });

  it("checks for updates manually from Advanced settings and shows the result", async () => {
    const onCheckForUpdates = vi.fn().mockResolvedValue(undefined);
    render(
      <SettingsModal
        open={true}
        onClose={() => {}}
        onCheckForUpdates={onCheckForUpdates}
        updateCheckMessage="Soundrobe is up to date."
      />,
    );

    await screen.findByDisplayValue("mock-model");
    clickTab("Advanced");
    fireEvent.click(screen.getByRole("button", { name: "Check for updates" }));

    await waitFor(() => expect(onCheckForUpdates).toHaveBeenCalledTimes(1));
    expect(screen.getByText("Soundrobe is up to date.")).toBeTruthy();
  });

  it("disables manual updates outside packaged production builds", async () => {
    const onCheckForUpdates = vi.fn().mockResolvedValue(undefined);
    render(
      <SettingsModal
        open={true}
        onClose={() => {}}
        onCheckForUpdates={onCheckForUpdates}
        updateSupported={false}
      />,
    );

    await screen.findByDisplayValue("mock-model");
    clickTab("Advanced");
    const button = screen.getByRole("button", { name: "Check for updates" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    expect(
      screen.getByText("Updates are available in packaged production builds."),
    ).toBeTruthy();
  });

  it("preserves values when switching tabs and back", async () => {
    window.api.getConfig = vi.fn().mockResolvedValue({
      llmModel: "gpt-4",
    });

    render(<SettingsModal open={true} onClose={() => {}} />);

    await screen.findByDisplayValue("gpt-4");

    // Switch to Metadata and then back to AI & Providers
    clickTab("Metadata");
    clickTab("AI & Providers");

    // Value should still be there
    expect(screen.getByDisplayValue("gpt-4")).toBeTruthy();
  });

  it("loads chineseScript from config on metadata tab", async () => {
    window.api.getConfig = vi.fn().mockResolvedValue({
      llmModel: "model",
      remoteLookupEnabled: true,
      discogsEnabled: false,
      chineseScript: "simplified",
    });

    render(<SettingsModal open={true} onClose={() => {}} />);

    await screen.findByDisplayValue("model");

    // Switch to Metadata tab where Chinese Script lives
    clickTab("Metadata");

    const select = await screen.findByDisplayValue("Simplified Chinese");
    expect(select).toBeTruthy();
    expect((select as HTMLSelectElement).value).toBe("simplified");
  });

  it("lets desktop users modify cleanup tags and see the kept list", async () => {
    const setConfig = vi.fn().mockResolvedValue(undefined);
    const suggestTagNames = vi.fn(async (query: string) => {
      if (query.toLowerCase().includes("desc")) {
        return [
          {
            id: "description",
            label: "Description",
            frame: "TXXX:DESCRIPTION",
            source: "ID3 / Navidrome",
          },
        ];
      }
      return [
        { id: "comment", label: "Comment", frame: "COMM", source: "ID3 / Navidrome" },
        { id: "description", label: "Description", frame: "TXXX:DESCRIPTION", source: "ID3 / Navidrome" },
        { id: "title", label: "Title", frame: "TIT2", source: "ID3 / Navidrome" },
      ];
    });
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "model",
        clearTagsEnabled: true,
        clearTags: ["comment"],
      }),
      setConfig,
      suggestTagNames,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={() => {}} />);
    await screen.findByDisplayValue("model");
    clickTab("Metadata");

    expect(screen.getByText("Selected tags will be cleared")).toBeTruthy();
    expect(screen.getByTestId("settings-kept-tags").textContent).toContain("Description");
    const input = screen.getByPlaceholderText("Type Comment or Description");
    fireEvent.change(input, { target: { value: "desc" } });
    fireEvent.click(await screen.findByRole("option", { name: "Description" }));

    expect(screen.getByTestId("settings-clear-tag-list").textContent).toContain("Description");
    expect(
      screen.getByRole("button", { name: "Remove Description from clear list" }),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(setConfig).toHaveBeenCalledWith("clearTags", ["comment", "description"]),
    );
  });

  it("keeps settings usable when native version lookup fails", async () => {
    window.api.appInfo = vi.fn().mockRejectedValue(new Error("unavailable"));

    render(<SettingsModal open={true} onClose={() => {}} />);

    expect(await screen.findByDisplayValue("mock-model")).toBeTruthy();
    expect(screen.getByText("Version unavailable")).toBeTruthy();
  });

  it("calls onClose when Cancel is clicked", async () => {
    const onClose = vi.fn();
    render(<SettingsModal open={true} onClose={onClose} />);
    await screen.findByDisplayValue("mock-model");
    const cancelBtn = screen.getByText("Cancel");
    fireEvent.click(cancelBtn);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("saves settings and closes", async () => {
    const onClose = vi.fn();
    const setConfig = vi.fn().mockResolvedValue(undefined);
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "model",
        remoteLookupEnabled: true,
        discogsEnabled: false,
        chineseScript: null,
      }),
      setConfig,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={onClose} />);

    // Wait for load
    await screen.findByDisplayValue("model");

    // Enter new API key (on AI & Providers tab, active by default)
    const apiKeyInput = screen.getByPlaceholderText(
      "sk-… (leave blank to keep current)",
    );
    fireEvent.change(apiKeyInput, {
      target: { value: "sk-or-v1-newkey" },
    });

    // Click Save
    const saveBtn = screen.getByText("Save");
    fireEvent.click(saveBtn);

    // The new key is saved with the endpoint it belongs to
    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("llmEndpoint", {
        provider: null,
        baseUrl: null,
        apiKey: "sk-or-v1-newkey",
      });
    });

    // llmModel should also be saved (unchanged value is also written)
    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("llmModel", "model");
    });

    // chineseScript should be saved as null when unset
    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("chineseScript", null);
    });

    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("assistantAutonomous", false);
    });

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("clears the provider base URL when the provider is reset", async () => {
    const setConfig = vi.fn().mockResolvedValue(undefined);
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "model",
        llmProvider: "openrouter",
        llmBaseUrl: "https://old.example/v1",
      }),
      setConfig,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={() => {}} />);
    await screen.findByDisplayValue("model");

    const provider = screen.getByDisplayValue("OpenRouter") as HTMLSelectElement;
    fireEvent.change(provider, { target: { value: "" } });
    fireEvent.click(screen.getByText("Save"));

    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("llmEndpoint", { provider: null, baseUrl: null });
    });
  });

  it("saves chineseScript as simplified when Simplified Chinese is selected", async () => {
    const onClose = vi.fn();
    const setConfig = vi.fn().mockResolvedValue(undefined);
    window.api = {
      getConfig: vi
        .fn()
        .mockResolvedValue({
          llmModel: "model",
          remoteLookupEnabled: true,
          discogsEnabled: false,
          chineseScript: null,
        }),
      setConfig,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={onClose} />);

    // Wait for load
    await screen.findByDisplayValue("model");

    // Switch to Metadata tab where Chinese Script lives
    clickTab("Metadata");

    // Select Simplified Chinese
    const select = screen.getByDisplayValue(
      "Default (no conversion)",
    ) as HTMLSelectElement;
    fireEvent.change(select, { target: { value: "simplified" } });

    // Click Save
    const saveBtn = screen.getByText("Save");
    fireEvent.click(saveBtn);

    // chineseScript should be saved as "simplified"
    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith(
        "chineseScript",
        "simplified",
      );
    });

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("does not save masked secrets when user did not edit them", async () => {
    const onClose = vi.fn();
    const setConfig = vi.fn().mockResolvedValue(undefined);
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "model",
        llmApiKey: "****b7",
        llmApiKeyConfigured: true,
        discogsToken: "****1234",
        theAudioDbApiKey: "****90",
      }),
      setConfig,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={onClose} />);

    // Wait for load — masked key appears in the input field
    await screen.findByDisplayValue("****b7");

    // Click Save without editing any fields
    const saveBtn = screen.getByText("Save");
    fireEvent.click(saveBtn);

    // Secret fields should NOT be saved because their values are masked
    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("llmEndpoint", { provider: null, baseUrl: null });
      expect(setConfig).not.toHaveBeenCalledWith(
        "llmApiKey",
        expect.any(String),
      );
      expect(setConfig).not.toHaveBeenCalledWith(
        "discogsToken",
        expect.any(String),
      );
      expect(setConfig).not.toHaveBeenCalledWith(
        "theAudioDbApiKey",
        expect.any(String),
      );
    });

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("saves a newly entered real API key", async () => {
    const onClose = vi.fn();
    const setConfig = vi.fn().mockResolvedValue(undefined);
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "model",
        llmApiKey: "****b7",
        llmApiKeyConfigured: true,
        discogsToken: "****1234",
        theAudioDbApiKey: "****90",
      }),
      setConfig,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={onClose} />);

    // Wait for load
    await screen.findByDisplayValue("****b7");

    // Overwrite with a real key
    const apiKeyInput = screen.getByPlaceholderText(
      "sk-… (leave blank to keep current)",
    );
    fireEvent.change(apiKeyInput, {
      target: { value: "sk-or-v1-newkey" },
    });

    // Click Save
    const saveBtn = screen.getByText("Save");
    fireEvent.click(saveBtn);

    // The real key should be saved
    await waitFor(() => {
      expect(setConfig).toHaveBeenCalledWith("llmEndpoint", {
        provider: null,
        baseUrl: null,
        apiKey: "sk-or-v1-newkey",
      });
    });

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("saves a new API key in the same write as the endpoint it belongs to", async () => {
    // Separate writes would let another window move the endpoint between them,
    // and the key would be stored for that endpoint instead.
    const setConfig = vi.fn().mockResolvedValue(undefined);
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "model",
        llmProvider: "openrouter",
        llmApiKey: "****b7",
        llmApiKeyConfigured: true,
      }),
      setConfig,
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={() => {}} />);
    await screen.findByDisplayValue("****b7");
    fireEvent.change(screen.getByDisplayValue("OpenRouter"), { target: { value: "claude" } });
    fireEvent.change(screen.getByPlaceholderText("sk-… (leave blank to keep current)"), {
      target: { value: "sk-ant-new" },
    });
    fireEvent.click(screen.getByText("Save"));

    await waitFor(() =>
      expect(setConfig).toHaveBeenCalledWith(
        "llmEndpoint",
        expect.objectContaining({ provider: "claude", apiKey: "sk-ant-new" }),
      ),
    );
    const keys = setConfig.mock.calls.map(([key]) => key);
    expect(keys.filter((key) => key === "llmEndpoint")).toHaveLength(1);
    expect(keys).not.toContain("llmProvider");
    expect(keys).not.toContain("llmBaseUrl");
    expect(keys).not.toContain("llmApiKey");
  });

  it("stays open and says why when a setting is refused", async () => {
    const onClose = vi.fn();
    window.api.getConfig = vi.fn().mockResolvedValue({ llmModel: "model", llmProvider: "openrouter" });
    window.api.setConfig = vi.fn(async (key: string) => {
      if (key === "llmEndpoint") {
        throw new Error("the LLM API key comes from LLM_API_KEY, which is only sent to the endpoint LLM_PROVIDER and LLM_BASE_URL name; enter a key for the new endpoint or change the endpoint where LLM_API_KEY is set");
      }
    });

    render(<SettingsModal open={true} onClose={onClose} />);
    fireEvent.change(await screen.findByDisplayValue("OpenRouter"), { target: { value: "claude" } });
    fireEvent.click(screen.getByText("Save"));

    expect(await screen.findByText(/comes from LLM_API_KEY/)).toBeTruthy();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("passes empty key to testLlmConnection when displayed key is masked", async () => {
    const testLlmConnection = vi
      .fn()
      .mockResolvedValue({ model: "deepseek/deepseek-v4-flash" });
    window.api = {
      getConfig: vi.fn().mockResolvedValue({
        llmModel: "deepseek/deepseek-v4-flash",
        llmApiKey: "****b7",
        llmApiKeyConfigured: true,
        discogsEnabled: false,
      }),
      setConfig: vi.fn().mockResolvedValue(undefined),
      setDebugMode: vi.fn().mockResolvedValue(undefined),
      testLlmConnection,
      subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    } as any;

    render(<SettingsModal open={true} onClose={vi.fn()} />);

    // Wait for load — masked key and model are displayed
    await screen.findByDisplayValue("****b7");

    // The test connection button should be visible since model is set
    const testBtn = await screen.findByRole("button", {
      name: /test connection/i,
    });
    expect(testBtn).toBeTruthy();
    fireEvent.click(testBtn);

    // Should invoke testLlmConnection with empty key (masked → "")
    await waitFor(() => {
      expect(testLlmConnection).toHaveBeenCalledWith(
        "",
        "deepseek/deepseek-v4-flash",
        undefined,
        undefined,
      );
    });
  });
});
