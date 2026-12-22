/**
 * Tag source configuration for the browser runtime, shown inside Settings.
 *
 * Music Tag Web exposes a `插件管理` (tag source plugin) page. Soundrobe's
 * equivalent is its metadata source configuration: MusicBrainz needs no
 * credentials, Discogs and TheAudioDB take tokens, and the bounded AI fallback
 * takes an LLM provider.
 *
 * Secret handling follows the renderer contract:
 *  - the service only ever returns redacted secret values (`****…`),
 *  - a redacted or empty value is never written back, so saving an unrelated
 *    field cannot clear a stored credential,
 *  - testing a connection with a redacted key sends a blank key and lets the
 *    service resolve it from its protected snapshot.
 */

import React from "react";
import { llmEndpointSetting, type LlmEndpointSetting } from "../shared/llm-endpoint";

export interface ProviderDefinition {
  label: string;
  baseUrl: string;
  models: string[];
}

/** AI providers that can serve the metadata fallback. */
const AI_PROVIDERS: Record<string, ProviderDefinition> = {
  openai: {
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: ["gpt-4o", "gpt-4o-mini", "gpt-4-turbo"],
  },
  claude: {
    label: "Claude (Anthropic)",
    baseUrl: "https://api.anthropic.com/v1",
    models: ["claude-3-5-sonnet-20241022", "claude-3-opus-20240229"],
  },
  openrouter: {
    label: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    models: ["openai/gpt-4o", "openai/gpt-4o-mini", "anthropic/claude-3-5-sonnet"],
  },
};

export interface TagSourceSettings {
  discogsToken: string;
  acoustidApiKey: string;
  acoustidEnabled: boolean;
  theAudioDbApiKey: string;
  llmProvider: string;
  llmModel: string;
  llmBaseUrl: string;
  llmApiKey: string;
}

export const EMPTY_TAG_SOURCES: TagSourceSettings = {
  discogsToken: "",
  acoustidApiKey: "",
  acoustidEnabled: false,
  theAudioDbApiKey: "",
  llmProvider: "",
  llmModel: "",
  llmBaseUrl: "",
  llmApiKey: "",
};

function settingString(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** True when the service returned a redacted placeholder rather than a value. */
export function isRedacted(value: string): boolean {
  return value.startsWith("****");
}

/**
 * Build the `setConfig` writes for a save.
 *
 * Secret keys are only written when the operator entered a new value: a
 * redacted placeholder or an empty string must never reach the service, or
 * saving an unrelated field would erase a stored credential.
 */
export function buildTagSourceWrites(
  settings: TagSourceSettings,
): Array<[string, unknown]> {
  const writes: Array<[string, unknown]> = [];
  for (const [key, value] of [
    ["discogsToken", settings.discogsToken],
    ["acoustidApiKey", settings.acoustidApiKey],
    ["theAudioDbApiKey", settings.theAudioDbApiKey],
  ] as const) {
    if (value && !isRedacted(value)) {
      writes.push([key, value]);
    }
  }
  writes.push(["acoustidEnabled", settings.acoustidEnabled]);
  writes.push(["llmModel", settings.llmModel || null]);
  writes.push([
    "llmEndpoint",
    llmEndpointSetting(settings.llmProvider, settings.llmBaseUrl, settings.llmApiKey),
  ]);
  return writes;
}

/** The settings fields a write saves; it has a change when any of them differs. */
function writtenFields([key, value]: [string, unknown]): Array<keyof TagSourceSettings> {
  if (key !== "llmEndpoint") return [key as keyof TagSourceSettings];
  return "apiKey" in (value as LlmEndpointSetting)
    ? ["llmProvider", "llmBaseUrl", "llmApiKey"]
    : ["llmProvider", "llmBaseUrl"];
}

/**
 * The key to present to a connection test. A redacted key becomes an empty
 * string so the service resolves the stored credential itself.
 */
export function connectionTestKey(llmApiKey: string): string {
  return isRedacted(llmApiKey) ? "" : llmApiKey;
}

export interface TagSourcesSectionProps {
  api?: Window["api"];
  /** Reports unsaved edits so Settings can mark its nav and guard a reload. */
  onDirtyChange?: (dirty: boolean) => void;
}

export function TagSourcesSection({ api = window.api, onDirtyChange }: TagSourcesSectionProps) {
  const [settings, setSettings] = React.useState<TagSourceSettings>(EMPTY_TAG_SOURCES);
  const [savedSettings, setSavedSettings] = React.useState<TagSourceSettings | null>(null);
  const [loading, setLoading] = React.useState(true);
  const pending = React.useRef(false);
  const [saving, setSaving] = React.useState(false);
  const [message, setMessage] = React.useState<string | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [connection, setConnection] = React.useState<
    "idle" | "testing" | "success" | "error"
  >("idle");
  const [connectionError, setConnectionError] = React.useState<string | null>(null);

  const load = React.useCallback(async () => {
    if (pending.current) return;
    pending.current = true;
    setLoading(true);
    setError(null);
    try {
      const config = (await api.getConfig()) as Record<string, unknown>;
      const next = {
        discogsToken: settingString(config.discogsToken),
        acoustidApiKey: settingString(config.acoustidApiKey),
        acoustidEnabled: config.acoustidEnabled === true,
        theAudioDbApiKey: settingString(config.theAudioDbApiKey),
        llmProvider: settingString(config.llmProvider),
        llmModel: settingString(config.llmModel),
        llmBaseUrl: settingString(config.llmBaseUrl),
        llmApiKey: settingString(config.llmApiKey),
      };
      setSettings(next);
      setSavedSettings(next);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      pending.current = false;
      setLoading(false);
    }
  }, [api]);

  React.useEffect(() => {
    void load();
  }, [load]);

  const update = <K extends keyof TagSourceSettings>(key: K, value: TagSourceSettings[K]) => {
    setSettings((current) => ({ ...current, [key]: value }));
    setMessage(null);
    setConnection("idle");
    setConnectionError(null);
  };

  const loaded = savedSettings !== null;
  const writes = buildTagSourceWrites(settings).filter((write) =>
    writtenFields(write).some((field) => settings[field] !== savedSettings?.[field]),
  );
  const dirty = loaded && writes.length > 0;

  React.useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);
  React.useEffect(() => () => onDirtyChange?.(false), [onDirtyChange]);

  const save = async () => {
    if (!dirty || pending.current) return;
    pending.current = true;
    setSaving(true);
    setError(null);
    setMessage(null);
    try {
      for (const write of writes) {
        await api.setConfig(...write);
        const saved = Object.fromEntries(writtenFields(write).map((field) => [field, settings[field]]));
        setSavedSettings((current) => current && { ...current, ...saved });
      }
      let keyCleared = false;
      if (writes.some(([key]) => key === "llmEndpoint")) {
        const llmApiKey = settingString(((await api.getConfig()) as Record<string, unknown>).llmApiKey);
        setSettings((current) => ({ ...current, llmApiKey }));
        setSavedSettings((current) => current && { ...current, llmApiKey });
        keyCleared = Boolean(settings.llmApiKey) && !llmApiKey;
      }
      setMessage(keyCleared ? "Tag sources saved. Enter the API key for the new endpoint." : "Tag sources saved");
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      pending.current = false;
      setSaving(false);
    }
  };

  const testConnection = async () => {
    if (!loaded || !settings.llmModel || pending.current) return;
    pending.current = true;
    setConnection("testing");
    setConnectionError(null);
    try {
      await api.testLlmConnection(
        connectionTestKey(settings.llmApiKey),
        settings.llmModel,
        settings.llmProvider || undefined,
        settings.llmBaseUrl || undefined,
      );
      setConnection("success");
    } catch (reason) {
      setConnection("error");
      setConnectionError(reason instanceof Error ? reason.message : "Connection failed");
    } finally {
      pending.current = false;
    }
  };

  const models = AI_PROVIDERS[settings.llmProvider]?.models ?? [];

  return (
    <div className="sr-tag-sources" data-testid="tag-sources">
      <p className="sr-field__static">
        Provider credentials and the optional AI fallback, which runs only after folder and
        provider evidence. These keep a draft until you save.
      </p>
      <div className="sr-page-actions">
        {dirty && !saving && <span className="sr-freshness">Unsaved changes</span>}
        <button
          type="button"
          className="sr-btn sr-btn--primary"
          disabled={!dirty || saving || connection === "testing"}
          onClick={() => void save()}
        >
          {saving ? "Saving…" : loaded && error ? "Retry save" : "Save"}
        </button>
      </div>

      <div className="sr-page-feedback">
        {loading && <p className="sr-banner sr-banner--loading" role="status">Loading tag sources…</p>}
        {error && (
          <div className="sr-banner sr-banner--error" role="alert">
            <span>{loaded ? "Could not save tag sources." : "Could not load tag sources."} {error}</span>
            {!loaded && <button type="button" className="sr-btn" onClick={() => void load()}>Retry loading sources</button>}
          </div>
        )}
        {message && <p className="sr-banner sr-banner--notice" role="status">{message}</p>}
      </div>

      <fieldset className="sr-sources" disabled={!loaded || saving || connection === "testing"}>
        <div className="sr-section" role="group" aria-labelledby="tag-sources-catalog">
          <h4 id="tag-sources-catalog" className="sr-section__title">Metadata providers</h4>

          <div className="sr-source">
            <div className="sr-source__head">
              <h5 className="sr-source__name">MusicBrainz</h5>
              <span className="sr-badge sr-badge--success">Always on</span>
            </div>
            <p className="sr-source__note">
              Free release data with no credentials required.
            </p>
          </div>

          <div className="sr-source">
            <div className="sr-source__head"><h5 className="sr-source__name">AcoustID</h5></div>
            <p className="sr-source__note">Recognize complete albums from audio when other providers cannot identify them. Requires a registered application key and fpcalc on the service host. Ambiguous matches need review.</p>
            <label className="sr-field sr-field--stacked">
              <span className="sr-field__label"><input type="checkbox" checked={settings.acoustidEnabled} disabled={!loaded || saving} onChange={(event) => update("acoustidEnabled", event.target.checked)} /> Enable AcoustID recognition</span>
            </label>
            <label className="sr-field sr-field--stacked">
              <span className="sr-field__label">Application key</span>
              <input className="sr-input" type="password" autoComplete="off" aria-label="AcoustID application key" value={settings.acoustidApiKey} disabled={!loaded || saving} onChange={(event) => update("acoustidApiKey", event.target.value)} />
            </label>
          </div>

          <div className="sr-source">
            <div className="sr-source__head">
              <h5 className="sr-source__name">Discogs</h5>
              <span
                className={`sr-badge ${savedSettings?.discogsToken ? "sr-badge--success" : "sr-badge--muted"}`}
              >
                {savedSettings?.discogsToken ? "Configured" : "Not configured"}
              </span>
            </div>
            <p className="sr-source__note">
              Secondary metadata source, tried after MusicBrainz. A token is required for lookups.
            </p>
            <label className="sr-field sr-field--stacked">
              <span className="sr-field__label">Personal access token</span>
              <input
                className="sr-input"
                type="password"
                aria-label="Discogs token"
                value={settings.discogsToken}
                onChange={(event) => update("discogsToken", event.target.value)}
              />
            </label>
          </div>

          <div className="sr-source">
            <div className="sr-source__head">
              <h5 className="sr-source__name">TheAudioDB</h5>
              <span
                className={`sr-badge ${savedSettings?.theAudioDbApiKey ? "sr-badge--success" : "sr-badge--muted"}`}
              >
                {savedSettings?.theAudioDbApiKey ? "Configured" : "Not configured"}
              </span>
            </div>
            <p className="sr-source__note">
              Remote artwork lookup after local artwork, Cover Art Archive and Discogs.
            </p>
            <label className="sr-field sr-field--stacked">
              <span className="sr-field__label">API key</span>
              <input
                className="sr-input"
                type="password"
                aria-label="TheAudioDB API key"
                value={settings.theAudioDbApiKey}
                onChange={(event) => update("theAudioDbApiKey", event.target.value)}
              />
            </label>
          </div>
        </div>

        <div className="sr-section" role="group" aria-labelledby="tag-sources-ai">
          <h4 id="tag-sources-ai" className="sr-section__title">AI fallback</h4>
          <p className="sr-source__note">
            Used only for the bounded fallback after folder evidence, exact
            provider IDs, MusicBrainz and Discogs.
          </p>

          <label className="sr-field sr-field--stacked">
            <span className="sr-field__label">Provider</span>
            <select
              className="sr-input"
              aria-label="AI provider"
              value={settings.llmProvider}
              onChange={(event) => {
                const provider = event.target.value;
                const definition = AI_PROVIDERS[provider];
                setSettings((current) => ({
                  ...current,
                  llmProvider: provider,
                  llmBaseUrl: definition?.baseUrl ?? "",
                  llmModel: definition?.models[0] ?? current.llmModel,
                }));
                setMessage(null);
                setConnection("idle");
              }}
            >
              <option value="">Select provider</option>
              {Object.entries(AI_PROVIDERS).map(([key, definition]) => (
                <option key={key} value={key}>
                  {definition.label}
                </option>
              ))}
            </select>
          </label>

          <label className="sr-field sr-field--stacked">
            <span className="sr-field__label">Model</span>
            <input
              className="sr-input"
              aria-label="AI model"
              list="sr-ai-models"
              value={settings.llmModel}
              onChange={(event) => update("llmModel", event.target.value)}
            />
            <datalist id="sr-ai-models">
              {models.map((model) => (
                <option key={model} value={model} />
              ))}
            </datalist>
          </label>

          <label className="sr-field sr-field--stacked">
            <span className="sr-field__label">Base URL</span>
            <input
              className="sr-input"
              aria-label="AI base URL"
              value={settings.llmBaseUrl}
              onChange={(event) => update("llmBaseUrl", event.target.value)}
            />
          </label>

          <label className="sr-field sr-field--stacked">
            <span className="sr-field__label">API key</span>
            <input
              className="sr-input"
              type="password"
              aria-label="AI API key"
              value={settings.llmApiKey}
              onChange={(event) => update("llmApiKey", event.target.value)}
            />
          </label>

          <div className="sr-source__connection">
            <button
              type="button"
              className="sr-btn"
              disabled={connection === "testing" || !settings.llmModel}
              onClick={() => void testConnection()}
            >
              {connection === "testing" ? "Testing…" : connection === "error" ? "Retry connection" : "Test connection"}
            </button>
            {connection === "success" && (
              <span className="sr-badge sr-badge--success" role="status">Connection OK</span>
            )}
            {connection === "error" && (
              <span className="sr-banner sr-banner--error" role="alert">
                {connectionError ?? "Connection failed"}
              </span>
            )}
          </div>
        </div>
      </fieldset>
    </div>
  );
}
