// @vitest-environment jsdom
/**
 * Tag-source configuration tests.
 *
 * These encode the safety intent, not just the behaviour. The dangerous
 * failure mode is a save that clears a stored credential, so the redaction
 * rules are asserted directly: a redacted or empty secret must never be sent
 * back to the service, and a connection test must let the service resolve the
 * stored key rather than sending a placeholder.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { SettingsView } from "../../src/web/SettingsView";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import {
  EMPTY_TAG_SOURCES,
  TagSourcesSection,
  buildTagSourceWrites,
  connectionTestKey,
  isRedacted,
  type TagSourceSettings,
} from "../../src/web/TagSourcesSection";

afterEach(cleanup);

const REDACTED = "****abcd";

function settings(overrides: Partial<TagSourceSettings> = {}): TagSourceSettings {
  return { ...EMPTY_TAG_SOURCES, ...overrides };
}

describe("tag source secret handling", () => {
  it("recognises redacted placeholders", () => {
    expect(isRedacted(REDACTED)).toBe(true);
    expect(isRedacted("real-token")).toBe(false);
    expect(isRedacted("")).toBe(false);
  });

  it("never writes a redacted secret back", () => {
    const writes = buildTagSourceWrites(
      settings({
        discogsToken: REDACTED,
        theAudioDbApiKey: REDACTED,
        llmApiKey: REDACTED,
      }),
    );
    const keys = writes.map(([key]) => key);

    expect(keys).not.toContain("discogsToken");
    expect(keys).not.toContain("theAudioDbApiKey");
    expect(keys).not.toContain("llmApiKey");
  });

  it("never writes an empty secret, so saving cannot erase a credential", () => {
    const keys = buildTagSourceWrites(settings()).map(([key]) => key);

    expect(keys).not.toContain("discogsToken");
    expect(keys).not.toContain("theAudioDbApiKey");
    expect(keys).not.toContain("llmApiKey");
  });

  it("writes a newly entered secret", () => {
    const writes = buildTagSourceWrites(settings({ discogsToken: "new-token" }));

    expect(writes).toContainEqual(["discogsToken", "new-token"]);
  });

  it("clears optional non-secret fields with null instead of an empty string", () => {
    const writes = buildTagSourceWrites(settings({ llmProvider: "", llmModel: "" }));
    const byKey = Object.fromEntries(writes);

    expect(byKey.llmProvider).toBeNull();
    expect(byKey.llmModel).toBeNull();
    expect(byKey.llmBaseUrl).toBeNull();
  });

  it("sends a blank key for a redacted credential so the service resolves the stored one", () => {
    expect(connectionTestKey(REDACTED)).toBe("");
    expect(connectionTestKey("live-key")).toBe("live-key");
  });
});

describe("tag sources view", () => {
  function fakeApi(config: Record<string, unknown> = {}) {
    return {
      getConfig: vi.fn(async () => config),
      setConfig: vi.fn(async () => undefined),
      testLlmConnection: vi.fn(async () => undefined),
    };
  }

  it("lists the metadata sources and the AI fallback", async () => {
    render(<TagSourcesSection api={fakeApi() as unknown as Window["api"]} />);

    expect(await screen.findByText("MusicBrainz")).toBeTruthy();
    expect(screen.queryByRole("heading", { level: 1 })).toBeNull();
    expect(await screen.findByText("MusicBrainz")).toBeTruthy();
    expect(screen.getByText("Discogs")).toBeTruthy();
    expect(screen.getByText("TheAudioDB")).toBeTruthy();
    expect(screen.getByText("AI fallback")).toBeTruthy();
    expect(screen.getByText("Always on")).toBeTruthy();
    expect(screen.getByText(/Secondary metadata source, tried after MusicBrainz/i)).toBeTruthy();
    expect(screen.getByText(/Remote artwork lookup after local artwork/i)).toBeTruthy();
  });

  it("reports which sources are already configured", async () => {
    render(
      <TagSourcesSection
        api={fakeApi({ discogsToken: REDACTED, theAudioDbApiKey: "" }) as unknown as Window["api"]}
      />,
    );

    await waitFor(() => expect(screen.getAllByText("Configured")).toHaveLength(1));
    expect(screen.getAllByText("Not configured")).toHaveLength(1);
  });

  it("loads redacted credentials without exposing a usable value", async () => {
    render(<TagSourcesSection api={fakeApi({ llmApiKey: REDACTED }) as unknown as Window["api"]} />);

    const key = (await screen.findByLabelText("AI API key")) as HTMLInputElement;
    expect(key.value).toBe(REDACTED);
  });

  it("saves only the changed fields, keeping the stored secrets intact", async () => {
    const api = fakeApi({ discogsToken: REDACTED, llmProvider: "openai", llmModel: "gpt-4o" });
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    const model = (await screen.findByLabelText("AI model")) as HTMLInputElement;
    fireEvent.change(model, { target: { value: "gpt-4o-mini" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(api.setConfig).toHaveBeenCalled());
    const writtenKeys = api.setConfig.mock.calls.map((call) => call[0]);
    expect(writtenKeys).toEqual(["llmModel"]);
    expect(writtenKeys).toContain("llmModel");
    expect(api.setConfig).toHaveBeenCalledWith("llmModel", "gpt-4o-mini");
  });

  it("retries a failed save with the draft and skips fields already written", async () => {
    const api = fakeApi({ llmModel: "gpt-4o", llmBaseUrl: "https://old.example.org" });
    api.setConfig.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("config write failed"));
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    const model = await screen.findByLabelText("AI model");
    fireEvent.change(model, { target: { value: "gpt-4o-mini" } });
    fireEvent.change(screen.getByLabelText("AI base URL"), { target: { value: "https://new.example.org" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect((await screen.findByRole("alert")).textContent).toContain("config write failed");
    expect(model).toHaveProperty("value", "gpt-4o-mini");
    expect(screen.queryByText("Tag sources saved")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry save" }));
    expect(await screen.findByText("Tag sources saved")).toBeTruthy();
    expect(api.setConfig.mock.calls).toEqual([
      ["llmModel", "gpt-4o-mini"],
      ["llmBaseUrl", "https://new.example.org"],
      ["llmBaseUrl", "https://new.example.org"],
    ]);
  });

  it("writes a new API key only after the endpoint it belongs to is saved", async () => {
    const log: string[] = [];
    const api = fakeApi({ llmModel: "gpt-4o", llmBaseUrl: "https://old.example.org", llmApiKey: REDACTED });
    api.setConfig.mockImplementation(async (key: string) => {
      log.push(`start ${key}`);
      await new Promise((resolve) => setTimeout(resolve, 0));
      log.push(`end ${key}`);
    });
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    await screen.findByLabelText("AI model");
    fireEvent.change(screen.getByLabelText("AI base URL"), { target: { value: "https://new.example.org" } });
    fireEvent.change(screen.getByLabelText("AI API key"), { target: { value: "sk-new" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(log).toContain("end llmApiKey"));
    expect(log.indexOf("start llmApiKey")).toBeGreaterThan(log.indexOf("end llmBaseUrl"));
  });

  it("stores a new API key with the endpoint the page showed", async () => {
    const api = fakeApi({
      llmProvider: "openai",
      llmBaseUrl: "https://api.openai.com/v1",
      llmModel: "gpt-4o",
      llmApiKey: REDACTED,
    });
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    await screen.findByDisplayValue(REDACTED);
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true);
    fireEvent.change(screen.getByLabelText("AI API key"), { target: { value: "sk-new" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText("Tag sources saved")).toBeTruthy();
    expect(api.setConfig.mock.calls).toEqual([
      ["llmProvider", "openai"],
      ["llmBaseUrl", "https://api.openai.com/v1"],
      ["llmApiKey", "sk-new"],
    ]);
  });

  it("shows that the saved API key is gone after only the endpoint changed", async () => {
    const api = fakeApi({ llmModel: "gpt-4o", llmBaseUrl: "https://old.example.org", llmApiKey: REDACTED });
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    await screen.findByLabelText("AI model");
    api.getConfig.mockResolvedValueOnce({ llmModel: "gpt-4o", llmBaseUrl: "https://new.example.org", llmApiKey: null });
    fireEvent.change(screen.getByLabelText("AI base URL"), { target: { value: "https://new.example.org" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText(/enter the API key for the new endpoint/i)).toBeTruthy();
    expect((screen.getByLabelText("AI API key") as HTMLInputElement).value).toBe("");
  });

  it("exposes a load failure with a retry before credentials can be changed", async () => {
    const api = fakeApi({ llmModel: "gpt-4o" });
    api.getConfig.mockRejectedValueOnce(new Error("config unavailable"));
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);
    expect((await screen.findByRole("alert")).textContent).toContain("config unavailable");
    expect(screen.getByRole("button", { name: "Save" })).toHaveProperty("disabled", true);

    fireEvent.click(screen.getByRole("button", { name: "Retry loading sources" }));
    await waitFor(() => expect(screen.getByLabelText("AI model")).toHaveProperty("value", "gpt-4o"));
  });

  it("tests the connection with a blank key when the key is redacted", async () => {
    const api = fakeApi({ llmApiKey: REDACTED, llmModel: "gpt-4o", llmProvider: "openai" });
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    await screen.findByLabelText("AI model");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));

    await waitFor(() => expect(api.testLlmConnection).toHaveBeenCalled());
    expect(api.testLlmConnection.mock.calls[0][0]).toBe("");
  });

  it("disables the connection test until a model is chosen", async () => {
    render(<TagSourcesSection api={fakeApi() as unknown as Window["api"]} />);

    const button = (await screen.findByRole("button", {
      name: "Test connection",
    })) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
  });

  it("reports a connection failure with the service message", async () => {
    const api = fakeApi({ llmModel: "gpt-4o" });
    api.testLlmConnection.mockRejectedValueOnce(new Error("401 unauthorized"));
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);

    await screen.findByLabelText("AI model");
    fireEvent.click(screen.getByRole("button", { name: "Test connection" }));

    expect((await screen.findByText("401 unauthorized")).textContent).toBe("401 unauthorized");
  });
});


describe("AcoustID settings", () => {
  it("preserves masked keys while saving opt-in and accepts a replacement key", async () => {
    const api = { getConfig: vi.fn(async () => ({ acoustidApiKey: "****abcd", acoustidEnabled: false })), setConfig: vi.fn(async () => undefined) };
    render(<TagSourcesSection api={api as unknown as Window["api"]} />);
    const key = await screen.findByLabelText("AcoustID application key");
    fireEvent.click(screen.getByLabelText("Enable AcoustID recognition"));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.setConfig).toHaveBeenCalledWith("acoustidEnabled", true));
    expect(api.setConfig).not.toHaveBeenCalledWith("acoustidApiKey", "****abcd");
    fireEvent.change(key, { target: { value: "new-application-key" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.setConfig).toHaveBeenCalledWith("acoustidApiKey", "new-application-key"));
  });
});

describe("tag sources inside Settings", () => {
  function settingsApi(config: Record<string, unknown> = {}) {
    return {
      getConfig: vi.fn(async () => config),
      setConfig: vi.fn(async () => undefined),
      testLlmConnection: vi.fn(async () => undefined),
    };
  }
  const noop = {
    loadBackground: async () => ({ enabled: false, schedule: "0 0 * * *", directories: [] }) as never,
    loadAppInfo: async () => ({}) as never,
    loadRoots: async () => [],
  };

  it("shows the providers and AI fallback under one Tag sources group", async () => {
    const api = settingsApi();
    render(<SettingsView {...noop} loadConfig={async () => ({})} api={api as unknown as Window["api"]} />);

    const group = await screen.findByTestId("settings-sources");
    expect(within(group).getByRole("heading", { name: "Tag sources" })).toBeTruthy();
    expect(within(group).getByLabelText("Allow online metadata lookups")).toBeTruthy();
    expect(await within(group).findByText("MusicBrainz")).toBeTruthy();
    expect(within(group).getByText("AI fallback")).toBeTruthy();
    expect(screen.queryByText("Metadata sources")).toBeNull();
  });

  it("marks the nav Unsaved while provider fields have a draft, and clears it after Save", async () => {
    const api = settingsApi({ llmModel: "gpt-4o" });
    render(<SettingsView {...noop} loadConfig={async () => ({})} api={api as unknown as Window["api"]} />);

    fireEvent.change(await screen.findByLabelText("AI model"), { target: { value: "gpt-4o-mini" } });
    expect(within(screen.getByTestId("settings-nav-sources")).getByText("Unsaved")).toBeTruthy();
    expect(screen.getByTestId("settings-dirty")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.setConfig).toHaveBeenCalledWith("llmModel", "gpt-4o-mini"));
    await waitFor(() => expect(screen.queryByTestId("settings-dirty")).toBeNull());
  });

  it("keeps provider fields usable when the general settings fail to load", async () => {
    const api = settingsApi({ llmModel: "gpt-4o" });
    render(
      <SettingsView
        {...noop}
        loadConfig={async () => {
          throw new Error("settings down");
        }}
        api={api as unknown as Window["api"]}
      />,
    );

    await screen.findByTestId("settings-load-error");
    const model = (await screen.findByLabelText("AI model")) as HTMLInputElement;
    await waitFor(() => expect(model.value).toBe("gpt-4o"));
    expect(model.disabled).toBe(false);
    expect((screen.getByLabelText("Use Discogs") as HTMLInputElement).disabled).toBe(true);
  });
});
