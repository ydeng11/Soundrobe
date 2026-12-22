import React, { useState, useEffect } from "react";
import type { TagSuggestion } from "../shared/desktop-api";

const TABS = ["providers", "metadata", "advanced"] as const;
type TabId = (typeof TABS)[number];

const TAB_LABELS: Record<TabId, string> = {
  providers: "AI & Providers",
  metadata: "Metadata",
  advanced: "Advanced",
};

interface SettingsState {
  llmApiKey: string;
  llmModel: string;
  llmProvider: string;
  llmBaseUrl: string;
  discogsToken: string;
  acoustidApiKey: string;
  acoustidEnabled: boolean;
  debug: boolean;
  lyricsDownloadEnabled: boolean;
  lyricsApiUrl: string;
  assistantAutonomous: boolean;
  theAudioDbApiKey: string;
  chineseScript: string;
  clearTagsEnabled: boolean;
  clearTags: string[];
}

interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  onCheckForUpdates?: () => Promise<void>;
  updateSupported?: boolean;
  updateChecking?: boolean;
  updateCheckMessage?: string | null;
}

export function SettingsModal({
  open,
  onClose,
  onCheckForUpdates,
  updateSupported = true,
  updateChecking = false,
  updateCheckMessage = null,
}: SettingsModalProps) {
  const [settings, setSettings] = useState<SettingsState>({
    llmApiKey: "",
    llmModel: "",
    llmProvider: "",
    llmBaseUrl: "",
    discogsToken: "",
  acoustidApiKey: "",
  acoustidEnabled: false,
    debug: false,
    lyricsDownloadEnabled: false,
    lyricsApiUrl: "",
    assistantAutonomous: false,
    theAudioDbApiKey: "",
    chineseScript: "",
    clearTagsEnabled: false,
    clearTags: [],
  });
  const [tagDraft, setTagDraft] = useState("");
  const [tagSuggestions, setTagSuggestions] = useState<TagSuggestion[]>([]);
  const [supportedTags, setSupportedTags] = useState<TagSuggestion[]>([]);
  const [keyConfigured, setKeyConfigured] = useState(false);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [appVersion, setAppVersion] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<TabId>("providers");

  useEffect(() => {
    if (!open) return;
    setLoading(true);
    setSaveError(null);
    setAppVersion(null);
    setActiveTab("providers");
    setTagDraft("");
    setTagSuggestions([]);

    if (typeof window.api.appInfo === "function") {
      void window.api
        .appInfo()
        .then((info) => setAppVersion(info.version))
        .catch(() => setAppVersion(null));
    }

    (async () => {
      try {
        const [cfg, tags] = await Promise.all([
          window.api.getConfig(),
          typeof window.api.suggestTagNames === "function"
            ? window.api.suggestTagNames("")
            : Promise.resolve([]),
        ]);
        setSupportedTags(tags);
        setKeyConfigured(!!(cfg.llmApiKeyConfigured as boolean));
        setSettings({
          llmApiKey: (cfg.llmApiKey as string) ?? "",
          llmModel: (cfg.llmModel as string) ?? "",
          llmProvider: (cfg.llmProvider as string) ?? "",
          llmBaseUrl: (cfg.llmBaseUrl as string) ?? "",
          lyricsDownloadEnabled: (cfg.lyricsDownloadEnabled as boolean) ?? false,
          lyricsApiUrl: (cfg.lyricsApiUrl as string) ?? "",
          discogsToken: (cfg.discogsToken as string) ?? "",
          acoustidApiKey: (cfg.acoustidApiKey as string) ?? "",
          acoustidEnabled: cfg.acoustidEnabled === true,
          debug: (cfg.debug as boolean) ?? false,
          assistantAutonomous: (cfg.assistantAutonomous as boolean) ?? false,
          theAudioDbApiKey: (cfg.theAudioDbApiKey as string) ?? "",
          chineseScript: (cfg.chineseScript as string) ?? "",
          clearTagsEnabled: (cfg.clearTagsEnabled as boolean) ?? false,
          clearTags: Array.isArray(cfg.clearTags)
            ? cfg.clearTags.filter((tag): tag is string => typeof tag === "string")
            : [],
        });
      } catch (err) {
        setSaveError(
          err instanceof Error ? err.message : "Failed to load config",
        );
      } finally {
        setLoading(false);
      }
    })();
  }, [open]);

  useEffect(() => {
    const query = tagDraft.trim();
    if (!query || typeof window.api?.suggestTagNames !== "function") {
      setTagSuggestions([]);
      return;
    }
    let active = true;
    void window.api
      .suggestTagNames(query)
      .then((tags) => {
        if (active) setTagSuggestions(tags);
      })
      .catch(() => {
        if (active) setTagSuggestions([]);
      });
    return () => {
      active = false;
    };
  }, [tagDraft]);

  const handleSave = async () => {
    setSaving(true);
    setSaveError(null);

    try {
      // Changing the endpoint clears the saved key, so a new key is written
      // only once the endpoint it belongs to is saved.
      const endpointSaved = Promise.all([
        window.api.setConfig("llmProvider", settings.llmProvider || null),
        window.api.setConfig("llmBaseUrl", settings.llmBaseUrl || null),
      ]).then(() => undefined);
      const promises: Promise<void>[] = [endpointSaved];
      // Secret fields: only save when the value is a real (non-masked) key.
      // The renderer displays a redacted placeholder like "****b7" loaded
      // from getConfig — saving that would overwrite the real key.
      if (settings.llmApiKey && !settings.llmApiKey.startsWith("****")) {
        promises.push(
          endpointSaved.then(() => window.api.setConfig("llmApiKey", settings.llmApiKey)),
        );
      }
      if (settings.discogsToken && !settings.discogsToken.startsWith("****")) {
        promises.push(
          window.api.setConfig("discogsToken", settings.discogsToken),
        );
      }
      if (settings.theAudioDbApiKey && !settings.theAudioDbApiKey.startsWith("****")) {
        promises.push(
          window.api.setConfig("theAudioDbApiKey", settings.theAudioDbApiKey),
        );
      }
      if (settings.acoustidApiKey && !settings.acoustidApiKey.startsWith("****")) {
        promises.push(window.api.setConfig("acoustidApiKey", settings.acoustidApiKey));
      }
      promises.push(window.api.setConfig("acoustidEnabled", settings.acoustidEnabled));
      promises.push(window.api.setConfig("llmModel", settings.llmModel));
      promises.push(window.api.setConfig("lyricsDownloadEnabled", settings.lyricsDownloadEnabled));
      promises.push(window.api.setConfig("lyricsApiUrl", settings.lyricsApiUrl || null));
      promises.push(window.api.setConfig("debug", settings.debug));
      promises.push(window.api.setDebugMode(settings.debug));
      promises.push(window.api.setConfig("assistantAutonomous", settings.assistantAutonomous));
      promises.push(window.api.setConfig("chineseScript", settings.chineseScript || null));
      promises.push(window.api.setConfig("clearTagsEnabled", settings.clearTagsEnabled));
      promises.push(window.api.setConfig("clearTags", settings.clearTags));

      await Promise.all(promises);
      onClose();
    } catch (err) {
      setSaveError(
        err instanceof Error ? err.message : "Failed to save config",
      );
    } finally {
      setSaving(false);
    }
  };

  const keptTagLabels = supportedTags
    .filter((tag) => !settings.clearTags.includes(tag.id))
    .map((tag) => tag.label);

  const addClearTag = (suggestion: TagSuggestion) => {
    if (!settings.clearTags.includes(suggestion.id)) {
      setSettings({ ...settings, clearTags: [...settings.clearTags, suggestion.id] });
    }
    setTagDraft("");
  };

  if (!open) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/20 backdrop-blur-sm">
      <div className="w-[400px] rounded-xl bg-white border border-border shadow-xl shadow-black/10">
        {/* Header */}
        <div className="flex items-center justify-between px-5 py-3.5 border-b border-border/60">
          <div className="flex items-center gap-2.5">
            <svg
              width="18"
              height="18"
              viewBox="0 0 24 24"
              fill="none"
              stroke="#007aff"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z" />
            </svg>
            <h2 className="text-[13px] font-semibold text-text-primary">Settings</h2>
          </div>
          <button
            onClick={onClose}
            className="inline-flex items-center justify-center w-7 h-7 text-text-muted hover:text-text-primary rounded-lg hover:bg-surface-hover transition-all"
          >
            <svg
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M18 6 6 18" />
              <path d="m6 6 12 12" />
            </svg>
          </button>
        </div>

        {/* Tab bar */}
        <div className="flex gap-0.5 p-1 mx-5 mt-4 bg-surface-alt/40 rounded-lg" role="tablist">
          {TABS.map((id) => (
            <button
              key={id}
              role="tab"
              aria-selected={activeTab === id}
              onClick={() => setActiveTab(id)}
              className={`flex-1 px-3 py-1.5 text-[11px] font-medium rounded-md transition-all ${
                activeTab === id
                  ? "bg-white text-text-primary shadow-sm"
                  : "text-text-muted hover:text-text-secondary"
              }`}
            >
              {TAB_LABELS[id]}
            </button>
          ))}
        </div>

        {/* Body */}
        <div className="px-5 py-4 min-h-[180px]">
          {loading ? (
            <div className="flex items-center justify-center py-8">
              <div className="flex items-center gap-2 text-text-muted text-[12px]">
                <svg
                  width="16"
                  height="16"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.5"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  className="animate-spin"
                >
                  <line x1="12" y1="2" x2="12" y2="6" />
                  <line x1="12" y1="18" x2="12" y2="22" />
                  <line x1="4.93" y1="4.93" x2="7.76" y2="7.76" />
                  <line x1="16.24" y1="16.24" x2="19.07" y2="19.07" />
                  <line x1="2" y1="12" x2="6" y2="12" />
                  <line x1="18" y1="12" x2="22" y2="12" />
                  <line x1="4.93" y1="19.07" x2="7.76" y2="16.24" />
                  <line x1="16.24" y1="7.76" x2="19.07" y2="4.93" />
                </svg>
                Loading…
              </div>
            </div>
          ) : (
            <>
              {saveError && <ErrorBanner message={saveError} />}

              {activeTab === "providers" && (
                <div className="space-y-4" role="tabpanel">
                  <FieldRow label="Provider" description="LLM service provider">
                    <select
                      value={settings.llmProvider}
                      onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
                        const provider = e.target.value;
                        const def = PROVIDER_DEFAULTS[provider];
                        const baseUrl = def?.baseUrl ?? "";
                        const defaultModel = def?.models[0] ?? "";
                        setSettings({
                          ...settings,
                          llmProvider: provider,
                          llmBaseUrl: baseUrl,
                          llmModel: defaultModel || settings.llmModel,
                        });
                      }}
                      className={INPUT_CLASS}
                    >
                      <option value="">— Select provider —</option>
                      {PROVIDER_OPTIONS.map((p) => (
                        <option key={p.value} value={p.value}>
                          {p.label}
                        </option>
                      ))}
                    </select>
                  </FieldRow>

                  <FieldRow label="API Key" description="Provider API key">
                    <InputField
                      type="password"
                      value={settings.llmApiKey}
                      onChange={(v) => setSettings({ ...settings, llmApiKey: v })}
                      placeholder="sk-… (leave blank to keep current)"
                    />
                    <p className="text-[10px] text-text-muted/60 mt-1">
                      Can also be set via the <code className="text-[10px] bg-surface-alt/50 px-1 rounded">LLM_API_KEY</code> env var
                    </p>
                  </FieldRow>

                  <ModelSelector
                    provider={settings.llmProvider}
                    model={settings.llmModel}
                    onChange={(model) => setSettings({ ...settings, llmModel: model })}
                  />

                  {(settings.llmProvider === "opencode_go" || settings.llmProvider === "opencode_zen") && (
                    <FieldRow label="Base URL" description="Server endpoint (e.g. http://localhost:8080/v1)">
                      <InputField
                        value={settings.llmBaseUrl}
                        onChange={(v) => setSettings({ ...settings, llmBaseUrl: v })}
                        placeholder={PROVIDER_DEFAULTS[settings.llmProvider]?.baseUrl ?? ""}
                      />
                      <p className="text-[10px] text-text-muted/60 mt-1">
                        Also set via <code className="text-[10px] bg-surface-alt/50 px-1 rounded">LLM_BASE_URL</code> env var
                      </p>
                    </FieldRow>
                  )}

                  <div className="pt-1">
                    <TestConnectionButton
                      apiKey={settings.llmApiKey}
                      model={settings.llmModel}
                      provider={settings.llmProvider}
                      baseUrl={settings.llmBaseUrl}
                      keyConfigured={keyConfigured}
                    />
                  </div>

                  <label className="flex items-center gap-2 text-text-primary">
                    <input type="checkbox" checked={settings.acoustidEnabled} disabled={saving} onChange={(event) => setSettings({ ...settings, acoustidEnabled: event.target.checked })} />
                    Enable AcoustID recognition
                  </label>
                  <FieldRow label="AcoustID application key" description="Registered application key; install fpcalc to recognize complete albums from audio.">
                    <input type="password" aria-label="AcoustID application key" autoComplete="off" value={settings.acoustidApiKey} disabled={saving} onChange={(event) => setSettings({ ...settings, acoustidApiKey: event.target.value })} className={INPUT_CLASS} />
                  </FieldRow>

                  <FieldRow label="Discogs Token" description="Personal access token for Discogs API">
                    <InputField
                      type="password"
                      value={settings.discogsToken}
                      onChange={(v) => setSettings({ ...settings, discogsToken: v })}
                      placeholder="(leave blank to keep current)"
                    />
                  </FieldRow>

                  <FieldRow label="TheAudioDB API Key" description="Optional: theaudiodb.com API key for album art">
                    <InputField
                      type="password"
                      value={settings.theAudioDbApiKey}
                      onChange={(v) => setSettings({ ...settings, theAudioDbApiKey: v })}
                      placeholder="(leave blank to keep current)"
                    />
                  </FieldRow>
                </div>
              )}

              {activeTab === "metadata" && (
                <div className="space-y-4" role="tabpanel">
                  <FieldRow label="Lyrics API URL" description="Base URL for lyrics API (e.g. https://lrclib.net/api)">
                    <InputField
                      value={settings.lyricsApiUrl}
                      onChange={(v) => setSettings({ ...settings, lyricsApiUrl: v })}
                      placeholder="https://lrclib.net/api"
                    />
                  </FieldRow>

                  <ToggleRow
                    label="Auto-download Lyrics"
                    description="Download lyrics from API when no local .lrc/.txt file exists"
                    checked={settings.lyricsDownloadEnabled}
                    onChange={(v) => setSettings({ ...settings, lyricsDownloadEnabled: v })}
                  />

                  <FieldRow label="Chinese Script" description="Enforce Simplified or Traditional Chinese when writing tag text">
                    <select
                      value={settings.chineseScript}
                      onChange={(e) => setSettings({ ...settings, chineseScript: e.target.value })}
                      className={INPUT_CLASS}
                    >
                      <option value="">Default (no conversion)</option>
                      <option value="simplified">Simplified Chinese</option>
                      <option value="traditional">Traditional Chinese</option>
                    </select>
                  </FieldRow>

                  <ToggleRow
                    label="Clear selected tags before writing metadata"
                    description="Only ID3 / Navidrome-supported tags are available."
                    checked={settings.clearTagsEnabled}
                    onChange={(enabled) => setSettings({ ...settings, clearTagsEnabled: enabled })}
                  />

                  {settings.clearTagsEnabled && (
                    <div className="flex flex-col gap-2" data-testid="settings-clear-tags">
                      <label className="text-[11px] font-medium text-text-primary" htmlFor="setting-clear-tag">
                        Selected tags will be cleared
                      </label>
                      <div className="flex gap-1.5">
                        <input
                          id="setting-clear-tag"
                          role="combobox"
                          aria-label="Tags to clear"
                          aria-autocomplete="list"
                          value={tagDraft}
                          onChange={(event) => setTagDraft(event.target.value)}
                          placeholder="Type Comment or Description"
                          className={INPUT_CLASS}
                        />
                      </div>
                      {tagSuggestions.length > 0 && (
                        <div role="listbox" className="flex flex-wrap gap-1">
                          {tagSuggestions.map((suggestion) => (
                            <button
                              key={suggestion.id}
                              type="button"
                              role="option"
                              aria-selected={settings.clearTags.includes(suggestion.id)}
                              disabled={settings.clearTags.includes(suggestion.id)}
                              onClick={() => addClearTag(suggestion)}
                              title={`${suggestion.frame} · ${suggestion.source}`}
                              className="px-2 py-1 text-[10px] rounded-md border border-border bg-surface-alt text-text-secondary hover:bg-surface-hover disabled:opacity-50"
                            >
                              {suggestion.label}
                            </button>
                          ))}
                        </div>
                      )}
                      {settings.clearTags.length > 0 && (
                        <ul className="flex flex-wrap gap-1" data-testid="settings-clear-tag-list">
                          {settings.clearTags.map((tagId) => {
                            const suggestion = supportedTags.find((tag) => tag.id === tagId);
                            return (
                              <li key={tagId} className="flex items-center gap-1 px-2 py-1 text-[10px] rounded-md bg-surface-alt">
                                {suggestion?.label ?? tagId}
                                <button
                                  type="button"
                                  aria-label={`Remove ${suggestion?.label ?? tagId} from clear list`}
                                  title="Remove from clear list"
                                  onClick={() =>
                                    setSettings({
                                      ...settings,
                                      clearTags: settings.clearTags.filter((tag) => tag !== tagId),
                                    })
                                  }
                                  className="inline-flex h-4 w-4 items-center justify-center rounded text-text-muted hover:text-text-primary"
                                >
                                  <svg aria-hidden="true" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                                    <path d="M6 6 18 18M18 6 6 18" />
                                  </svg>
                                </button>
                              </li>
                            );
                          })}
                        </ul>
                      )}
                      <p className="text-[10px] leading-tight text-text-muted" data-testid="settings-kept-tags">
                        Tags kept during tagging: {keptTagLabels.length > 0 ? keptTagLabels.join(", ") : "none"}.
                      </p>
                    </div>
                  )}
                </div>
              )}

              {activeTab === "advanced" && (
                <div className="space-y-4" role="tabpanel">
                  <ToggleRow
                    label="Auto-apply Assistant Actions"
                    description="When enabled, the assistant applies low-risk tag changes without manual approval. Medium/high risk actions still require confirmation."
                    checked={settings.assistantAutonomous}
                    onChange={(v) => setSettings({ ...settings, assistantAutonomous: v })}
                  />
                  <ToggleRow
                    label="Debug Mode"
                    description="Verbose logging to DevTools console and ~/.soundrobe/auto-tag-debug-*.log"
                    checked={settings.debug}
                    onChange={(v) => setSettings({ ...settings, debug: v })}
                  />
                  {onCheckForUpdates && (
                    <div className="flex items-start justify-between gap-3 border-t border-border/60 pt-4">
                      <div>
                        <div className="text-[12px] font-medium text-text-primary">
                          Application updates
                        </div>
                        <div className="mt-0.5 text-[10px] leading-tight text-text-muted">
                          {updateCheckMessage ??
                            (updateSupported
                              ? "Check GitHub Releases for a newer signed version."
                              : "Updates are available in packaged production builds.")}
                        </div>
                      </div>
                      <button
                        type="button"
                        disabled={!updateSupported || updateChecking}
                        onClick={() => void onCheckForUpdates()}
                        className="shrink-0 rounded-lg border border-border px-3 py-1.5 text-[11px] font-medium text-text-secondary hover:bg-surface-hover disabled:cursor-not-allowed disabled:opacity-60"
                      >
                        {updateChecking ? "Checking…" : "Check for updates"}
                      </button>
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-2 px-5 py-3.5 border-t border-border/60 bg-surface-alt/30">
          <span className="text-[10.5px] text-text-muted">
            {appVersion ? `Version ${appVersion}` : "Version unavailable"}
          </span>
          <div className="flex items-center gap-2">
            <button
              onClick={onClose}
              className="px-4 py-1.5 text-[11.5px] font-medium rounded-lg text-text-secondary hover:text-text-primary hover:bg-surface-hover transition-all"
            >
              Cancel
            </button>
            <button
              onClick={handleSave}
              disabled={loading || saving}
              className={`px-4 py-1.5 text-[11.5px] font-medium rounded-lg transition-all ${
                loading || saving
                  ? "bg-accent/20 text-accent/60 cursor-not-allowed"
                  : "bg-accent text-white hover:bg-accent/90 shadow-sm active:scale-[0.97]"
              }`}
            >
              {saving ? (
                <span className="flex items-center gap-1.5">
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    className="animate-spin"
                  >
                    <line x1="12" y1="2" x2="12" y2="6" />
                    <line x1="12" y1="18" x2="12" y2="22" />
                  </svg>
                  Saving…
                </span>
              ) : (
                "Save"
              )}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

// ── Helpers ──────────────────────────────────────────────────────

const INPUT_CLASS =
  "w-full bg-white border border-border rounded-lg px-3 py-1.5 text-[12px] text-text-primary placeholder-text-muted/40 outline-none transition-all focus:border-accent/60 focus:shadow-[0_0_0_3px_rgba(0,122,255,0.2)]";

function FieldRow({
  label,
  description,
  children,
}: {
  label: string;
  description?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-baseline justify-between">
        <label className="text-[11px] font-medium text-text-primary">{label}</label>
        {description && <span className="text-[10px] text-text-muted">{description}</span>}
      </div>
      {children}
    </div>
  );
}

function InputField({
  value,
  onChange,
  placeholder,
  type,
}: {
  value: string;
  onChange: (v: string) => void;
  placeholder?: string;
  type?: string;
}) {
  return (
    <input
      type={type ?? "text"}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={placeholder}
      className={INPUT_CLASS}
    />
  );
}

function ToggleRow({
  label,
  description,
  checked,
  onChange,
}: {
  label: string;
  description: string;
  checked: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between py-0.5">
      <div className="flex flex-col gap-0.5">
        <span className="text-[12px] font-medium text-text-primary">{label}</span>
        <span className="text-[10px] text-text-muted leading-tight">{description}</span>
      </div>
      <button
        onClick={() => onChange(!checked)}
        className={`relative inline-flex h-5 w-9 shrink-0 rounded-full transition-colors ${
          checked ? "bg-accent" : "bg-border"
        }`}
      >
        <span
          className={`absolute top-0.5 left-0.5 inline-block h-4 w-4 rounded-full bg-white shadow-sm transition-transform ${
            checked ? "translate-x-4" : "translate-x-0"
          }`}
        />
      </button>
    </div>
  );
}

function ErrorBanner({ message }: { message: string }) {
  return (
    <div className="bg-red-50 border border-red-200 rounded-lg px-3.5 py-2.5 text-[11px] text-[#ff3b30] flex items-center gap-2">
      <svg
        width="14"
        height="14"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        className="shrink-0"
      >
        <circle cx="12" cy="12" r="10" />
        <line x1="12" y1="8" x2="12" y2="12" />
        <line x1="12" y1="16" x2="12.01" y2="16" />
      </svg>
      {message}
    </div>
  );
}

// ── Provider definitions ─────────────────────────────────────────────

interface ProviderDef {
  label: string;
  baseUrl: string;
  models: string[];
}

const PROVIDER_OPTIONS = [
  { value: "openai", label: "OpenAI" },
  { value: "claude", label: "Claude (Anthropic)" },
  { value: "openrouter", label: "OpenRouter" },
  { value: "opencode_go", label: "OpenCode-Go" },
  { value: "opencode_zen", label: "OpenCode-Zen" },
];

const PROVIDER_DEFAULTS: Record<string, ProviderDef> = {
  openai: {
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: ["gpt-4o", "gpt-4o-mini", "gpt-4-turbo", "gpt-4", "gpt-3.5-turbo"],
  },
  claude: {
    label: "Claude (Anthropic)",
    baseUrl: "https://api.anthropic.com/v1",
    models: [
      "claude-3-5-sonnet-20241022",
      "claude-3-opus-20240229",
      "claude-3-sonnet-20240229",
      "claude-3-haiku-20240307",
    ],
  },
  openrouter: {
    label: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    models: ["openai/gpt-4o", "openai/gpt-4o-mini", "anthropic/claude-3-5-sonnet", "google/gemini-2.0-flash-001", "deepseek/deepseek-chat", "meta-llama/llama-3.3-70b-instruct"],
  },
  opencode_go: {
    label: "OpenCode-Go",
    baseUrl: "http://localhost:8080/v1",
    models: ["default"],
  },
  opencode_zen: {
    label: "OpenCode-Zen",
    baseUrl: "http://localhost:7070/v1",
    models: ["default"],
  },
};

// ── ModelSelector ────────────────────────────────────────────────────

function ModelSelector({
  provider,
  model,
  onChange,
}: {
  provider: string;
  model: string;
  onChange: (v: string) => void;
}) {
  const def = PROVIDER_DEFAULTS[provider];
  const modelId = provider ? `model-input-${provider}` : "model-input";

  return (
    <FieldRow label="Model" description={def ? `${def.label} model — type or pick from suggestions` : "Select a provider first"}>
      <div className="flex gap-1.5">
        <input
          id={modelId}
          list={`${modelId}-list`}
          type="text"
          value={model}
          onChange={(e) => onChange(e.target.value)}
          placeholder={def?.models[0] ?? "gpt-4o, claude-3-5-sonnet, …"}
          className={INPUT_CLASS}
        />
        {def && (
          <datalist id={`${modelId}-list`}>
            {def.models.map((m) => (
              <option key={m} value={m} />
            ))}
          </datalist>
        )}
      </div>
      <p className="text-[10px] text-text-muted/60 mt-1">
        Also set via <code className="text-[10px] bg-surface-alt/50 px-1 rounded">LLM_MODEL</code> env var
      </p>
    </FieldRow>
  );
}

// ── TestConnectionButton ────────────────────────────────────────────

function TestConnectionButton({
  apiKey,
  model,
  provider,
  baseUrl,
  keyConfigured,
}: {
  apiKey: string;
  model: string;
  provider: string;
  baseUrl: string;
  keyConfigured: boolean;
}) {
  const [testing, setTesting] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; message: string } | null>(null);

  const canTest = apiKey || keyConfigured;

  if (!canTest || !model) {
    return (
      <p className="text-[10px] text-text-muted/70 px-0.5">
        {!canTest
          ? keyConfigured
            ? "Enter a model above to test with the stored key."
            : "Set an API key above to test the connection."
          : "Select a model above to test the connection."}
      </p>
    );
  }

  const handleTest = async () => {
    setTesting(true);
    setResult(null);
    try {
      // When the displayed key is a redacted placeholder, send empty string
      // so the backend resolves the real key from its own config.
      const effectiveKey = apiKey.startsWith("****") ? "" : apiKey;
      const resp = await window.api.testLlmConnection(
        effectiveKey,
        model,
        provider || undefined,
        baseUrl || undefined,
      );
      setResult({ ok: true, message: `Connected via ${resp.model}` });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setResult({ ok: false, message: msg });
    } finally {
      setTesting(false);
    }
  };

  return (
    <div className="flex flex-col gap-1.5">
      <button
        onClick={handleTest}
        disabled={testing}
        className={`self-start px-3 py-1.5 text-[11px] font-medium rounded-lg transition-all ${
          testing
            ? "bg-accent/20 text-accent/60 cursor-not-allowed"
            : "bg-surface-alt border border-border/60 text-text-secondary hover:text-text-primary hover:bg-surface-hover active:scale-[0.97]"
        }`}
      >
        {testing ? (
          <span className="flex items-center gap-1.5">
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" className="animate-spin">
              <line x1="12" y1="2" x2="12" y2="6" />
              <line x1="12" y1="18" x2="12" y2="22" />
            </svg>
            Testing…
          </span>
        ) : (
          "Test Connection"
        )}
      </button>
      {result && (
        <div
          className={`flex items-center gap-1.5 text-[11px] px-0.5 ${
            result.ok ? "text-green-600" : "text-[#ff3b30]"
          }`}
        >
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" className="shrink-0">
            {result.ok ? (
              <polyline points="20 6 9 17 4 12" />
            ) : (
              <>
                <circle cx="12" cy="12" r="10" />
                <line x1="15" y1="9" x2="9" y2="15" />
                <line x1="9" y1="9" x2="15" y2="15" />
              </>
            )}
          </svg>
          {result.message}
        </div>
      )}
    </div>
  );
}
