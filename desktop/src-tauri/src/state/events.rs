use serde::Serialize;
use serde_json::Value;
use soundrobe_lib::state::events::EventSink;
use tauri::{AppHandle, Emitter};

/// Sends the library's events to the renderer.
pub struct AppEvents(pub AppHandle);

impl EventSink for AppEvents {
    fn emit_value(&self, channel: &str, payload: Value) {
        if let Err(error) = self.0.emit(channel, payload) {
            tracing::warn!(%error, channel, "failed to emit desktop event");
        }
    }
}

pub fn emit_event<T: Serialize>(app: &AppHandle, channel: &str, payload: &T) {
    soundrobe_lib::state::events::emit_event(&AppEvents(app.clone()), channel, payload);
}
