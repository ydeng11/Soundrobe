//! Desktop commands over `soundrobe_lib::commands::configuration`.

use crate::state::assistant::AssistantServicesState;
use serde_json::Value;
use soundrobe_lib::commands::configuration::test_llm_connection_at;
use soundrobe_lib::error::ApiError;
use soundrobe_lib::infra::tag_catalog::{suggestions, TagSuggestion};
use soundrobe_lib::state::config::ConfigState;
use tauri::State;

/// `getConfig()` — redacted renderer view. Sync because `ConfigState` is a
/// `Mutex` snapshot (no async work); never rejects so renderer `try/catch` is a
/// no-op (matches Electron, which catches and returns / logs).
#[tauri::command]
pub fn config_get(state: State<'_, ConfigState>) -> Value {
    state.redacted()
}

/// Return supported tag names for the Settings autocomplete. The catalog is
/// deterministic and local; it never asks the LLM to invent tag keys.
#[tauri::command]
pub fn tag_suggestions(query: String) -> Vec<TagSuggestion> {
    suggestions(&query)
}

/// `setConfig(key, value)` — persist a renderer camelCase key and refresh.
#[tauri::command]
pub fn config_set(
    state: State<'_, ConfigState>,
    assistant: State<'_, AssistantServicesState>,
    key: String,
    value: Value,
) -> Result<(), ApiError> {
    set_config_and_sync_assistant(&state, &assistant, &key, &value)
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use soundrobe_lib::state::config::EnvMap;
    use std::sync::Arc;

    struct Desktop {
        config: ConfigState,
        assistant: AssistantServicesState,
    }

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

    fn data_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("soundrobe-llm-test-{}", uuid::Uuid::new_v4()))
    }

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

    #[test]
    fn desktop_settings_report_a_refused_setting() {
        let desktop = Desktop::open(&data_dir(), EnvMap::new().set("LLM_API_KEY", "env-key"));

        let error = desktop
            .save("llmBaseUrl", json!("https://elsewhere.test/v1"))
            .unwrap_err();

        assert!(error.contains("LLM_API_KEY"), "{error}");
    }
}
