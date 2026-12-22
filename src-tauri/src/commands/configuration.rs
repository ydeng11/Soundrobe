//! `config:get` / `config:set` — parity owner for the `configuration` group.
//!
//! Mirrors `electron/main.ts` `config:get`/`config:set` handlers backed by
//! [`crate::state::config::ConfigState`] (the live, managed config). Parity:
//!   - `config_get` returns the **redacted** renderer view, or `{}` on internal
//!     error — Electron's handler catches and returns an empty object; it never
//!     rejects, so this command returns the value directly (no `Result`).
//!   - `config_set` writes the camelCase key to disk + refreshes, and rejects
//!     with the reason when [`ConfigState::try_set`] refuses or cannot save
//!     the value, as the server's `config:set` does.

use serde_json::json;
#[cfg(feature = "desktop")]
use serde_json::Value;
#[cfg(feature = "desktop")]
use tauri::State;

use crate::error::ApiError;
use crate::infra::is_not_redacted;
use crate::infra::openrouter::{LlmEndpoint, OpenRouterClient};
#[cfg(feature = "desktop")]
use crate::infra::tag_catalog::{suggestions, TagSuggestion};
#[cfg(feature = "desktop")]
use crate::state::assistant::AssistantServicesState;
use crate::state::config::ConfigState;

/// `getConfig()` — redacted renderer view. Sync because `ConfigState` is a
/// `Mutex` snapshot (no async work); never rejects so renderer `try/catch` is a
/// no-op (matches Electron, which catches and returns / logs).
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn config_get(state: State<'_, ConfigState>) -> Value {
    state.redacted()
}

/// Return supported tag names for the Settings autocomplete. The catalog is
/// deterministic and local; it never asks the LLM to invent tag keys.
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn tag_suggestions(query: String) -> Vec<TagSuggestion> {
    suggestions(&query)
}

/// `setConfig(key, value)` — persist a renderer camelCase key and refresh.
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn config_set(
    state: State<'_, ConfigState>,
    assistant: State<'_, AssistantServicesState>,
    key: String,
    value: Value,
) -> Result<(), ApiError> {
    set_config_and_sync_assistant(&state, &assistant, &key, &value)
}

#[cfg(feature = "desktop")]
fn set_config_and_sync_assistant(
    state: &ConfigState,
    assistant: &AssistantServicesState,
    key: &str,
    value: &Value,
) -> Result<(), ApiError> {
    state
        .try_set(key, value)
        .map_err(|error| ApiError::Message(error.to_string()))?;
    if key == "llmModel" {
        let model = state.raw().llm_model.unwrap_or_default();
        assistant.update_config_value(key, &Value::String(model));
    }
    Ok(())
}

/// Test an LLM connection by sending a minimal prompt to the specified
/// provider/model combination.  Returns the responding model name on success.
///
/// When `api_key` is empty the command resolves credentials from the
/// persistent config (file/env).  When `provider` is absent the command
/// falls back to the stored config value.  This lets users test an
/// already-configured key without re-entering it in Settings.
#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn test_llm_connection(
    api_key: String,
    model: String,
    provider: Option<String>,
    base_url: Option<String>,
    config: State<'_, ConfigState>,
) -> Result<serde_json::Value, ApiError> {
    test_llm_connection_at(
        &api_key,
        &model,
        provider.as_deref(),
        base_url.as_deref(),
        &config,
    )
    .await
}

/// Test an LLM connection using a shared config snapshot. The desktop and
/// server transports both call this helper so credential resolution and
/// redaction rules cannot drift between runtimes.
pub async fn test_llm_connection_at(
    api_key: &str,
    model: &str,
    provider: Option<&str>,
    base_url: Option<&str>,
    config: &ConfigState,
) -> Result<serde_json::Value, ApiError> {
    let raw = config.raw();
    // Resolve api_key: explicit (from renderer) → config file/env.
    // Redacted placeholders ("****...") from the UI must be rejected —
    // the real key always lives in ConfigState.
    let uses_saved_key = api_key.is_empty() || !is_not_redacted(api_key);
    let effective_key = if uses_saved_key {
        raw.llm_api_key
            .as_deref()
            .filter(|k| is_not_redacted(k))
            .ok_or_else(|| {
                ApiError::Message(
                    "No API key provided and none configured. Set LLM_API_KEY in Settings or env."
                        .into(),
                )
            })?
            .to_string()
    } else {
        api_key.to_string()
    };
    let effective_model = if model.is_empty() {
        raw.llm_model
            .as_deref()
            .filter(|m| !m.is_empty())
            .ok_or_else(|| {
                ApiError::Message(
                    "No model provided and none configured. Set LLM_MODEL in Settings or env."
                        .into(),
                )
            })?
            .to_string()
    } else {
        model.to_string()
    };
    // Resolve provider + base_url: explicit → config → defaults.
    let effective_provider = provider
        .filter(|p| !p.is_empty())
        .or(raw.llm_provider.as_deref());
    let endpoint = LlmEndpoint::from_config(
        effective_provider,
        base_url
            .filter(|u| !u.is_empty())
            .or(raw.llm_base_url.as_deref()),
    );
    // The renderer never sees the saved key, so it must not be able to have
    // the key delivered anywhere but the endpoint saved with it.
    if uses_saved_key {
        let saved = LlmEndpoint::from_config(raw.llm_provider.as_deref(), raw.llm_base_url.as_deref());
        if !endpoint.same_destination(&saved) {
            return Err(ApiError::Message(
                "Enter the API key to test a different endpoint; the saved key is only sent to the saved endpoint."
                    .into(),
            ));
        }
    }
    let client = OpenRouterClient::at(&effective_key, &effective_model, &endpoint.base_url)
        .with_provider(endpoint.provider)
        .with_generation(0.0, 64)
        .with_timeout(std::time::Duration::from_secs(15));
    let responding_model = client
        .test_connection()
        .await
        .map_err(|e| ApiError::Message(format!("LLM test failed: {e}")))?;
    Ok(json!({"model": responding_model}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::config::EnvMap;
    use std::sync::Arc;

    fn stored(base_url: &str) -> ConfigState {
        let dir = std::env::temp_dir().join(format!("soundrobe-llm-test-{}", uuid::Uuid::new_v4()));
        let env = EnvMap::new()
            .set("LLM_API_KEY", "sk-stored")
            .set("LLM_MODEL", "m")
            .set("LLM_BASE_URL", base_url);
        ConfigState::init_in_with_env(dir, Arc::new(env))
    }

    #[tokio::test]
    async fn the_saved_key_is_never_sent_to_an_endpoint_the_request_names() {
        // Secrets stay native: a caller that cannot read the key must not be
        // able to have it delivered to a server of its choosing.
        let config = stored("http://127.0.0.1:9/v1");
        let error = test_llm_connection_at("", "m", None, Some("https://elsewhere.test/v1"), &config)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Enter the API key"), "{error}");

        let error = test_llm_connection_at("****", "m", Some("anthropic"), Some("https://elsewhere.test"), &config)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Enter the API key"), "{error}");
    }

    #[tokio::test]
    async fn the_saved_key_still_tests_the_saved_endpoint() {
        let config = stored("http://127.0.0.1:9/v1");
        let error = test_llm_connection_at("", "m", None, Some("http://127.0.0.1:9/v1/"), &config)
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("LLM test failed"), "{error}");
    }

    #[tokio::test]
    async fn a_key_saved_for_another_endpoint_is_not_tested_at_the_saved_endpoint() {
        let config =
            crate::state::config::llm_key_saved_for_another_endpoint("http://127.0.0.1:9/v1");

        let error = test_llm_connection_at("", "m", None, None, &config)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("none configured"), "{error}");
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn the_assistant_has_no_key_saved_for_another_endpoint() {
        let config =
            crate::state::config::llm_key_saved_for_another_endpoint("http://127.0.0.1:9/v1");

        let (key, _model) = crate::commands::assistant::resolve_credentials(
            config.raw().llm_api_key.as_deref(),
            None,
            "m",
        );

        assert_eq!(key, None);
    }

    #[cfg(feature = "desktop")]
    struct Desktop {
        config: ConfigState,
        assistant: AssistantServicesState,
    }

    #[cfg(feature = "desktop")]
    impl Desktop {
        fn open(dir: &std::path::Path, env: EnvMap) -> Self {
            Self {
                config: ConfigState::init_in_with_env(dir.to_path_buf(), Arc::new(env)),
                assistant: AssistantServicesState::default(),
            }
        }

        fn save(&self, key: &str, value: Value) -> Result<(), String> {
            set_config_and_sync_assistant(&self.config, &self.assistant, key, &value)
                .map_err(|error| error.to_string())
        }

        fn assistant_key(&self) -> Option<String> {
            let snapshot = self.assistant.snapshot().unwrap();
            crate::commands::assistant::resolve_credentials(
                self.config.raw().llm_api_key.as_deref(),
                None,
                &snapshot.model,
            )
            .0
        }
    }

    #[cfg(feature = "desktop")]
    fn data_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("soundrobe-llm-test-{}", uuid::Uuid::new_v4()))
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn the_assistant_cannot_send_the_saved_key_to_a_new_endpoint() {
        let desktop = Desktop::open(&data_dir(), EnvMap::new());
        desktop
            .save("llmBaseUrl", json!("https://saved.test/v1"))
            .unwrap();
        desktop.save("llmApiKey", json!("sk-saved")).unwrap();
        assert_eq!(desktop.assistant_key().as_deref(), Some("sk-saved"));

        desktop
            .save("llmBaseUrl", json!("https://elsewhere.test/v1"))
            .unwrap();

        assert_eq!(desktop.assistant_key(), None);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn the_assistant_sends_no_key_after_the_server_moves_the_shared_endpoint() {
        let dir = data_dir();
        let desktop = Desktop::open(&dir, EnvMap::new());
        desktop
            .save("llmBaseUrl", json!("https://saved.test/v1"))
            .unwrap();
        desktop.save("llmApiKey", json!("sk-saved")).unwrap();
        let server = ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()));

        server
            .try_set("llmBaseUrl", &json!("https://elsewhere.test/v1"))
            .unwrap();
        desktop.save("llmModel", json!("m")).unwrap();

        assert_eq!(
            desktop.config.raw().llm_base_url.as_deref(),
            Some("https://elsewhere.test/v1")
        );
        assert_eq!(desktop.assistant_key(), None);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn desktop_settings_report_a_refused_setting() {
        let desktop = Desktop::open(&data_dir(), EnvMap::new().set("LLM_API_KEY", "env-key"));

        let error = desktop
            .save("llmBaseUrl", json!("https://elsewhere.test/v1"))
            .unwrap_err();

        assert!(error.contains("LLM_API_KEY"), "{error}");
    }
}
