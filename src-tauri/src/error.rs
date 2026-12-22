//! Structured command-error mapping for the renderer facade.
//!
//! Electron handlers throw `new Error(message)`; Tauri 2 rejects `invoke`
//! with the serialized `Err` value. The [`Serialize`](impl Serialize-for-ApiError)
//! impl serializes each error to its [`Display`](std::fmt::Display) string so
//! the Tauri renderer adapter can construct the equivalent `new Error(message)`
//! and preserve the renderer's existing `try/catch` behavior.

use serde::{Serialize, Serializer};

/// All Tauri command failures. New variants are added per slice; each one
/// keeps the Electron-facing message stable while exposing a structured kind
/// for the adapter where parity demands it.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// A slice that is not yet ported. Surfaced loudly (never silently skipped)
    /// so the renderer can distinguish "unimplemented runtime" from real failure.
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("write queue unavailable: {0}")]
    WriteQueue(#[source] std::io::Error),

    #[cfg(any(feature = "desktop", feature = "server"))]
    #[error("Library is browse-only for this profile: {0}")]
    LibraryAuthority(#[from] crate::state::library_authority::AuthorityError),

    #[cfg(feature = "desktop")]
    #[error("tauri error: {0}")]
    Tauri(#[from] tauri::Error),

    /// Lofty names only the file type in its own message and keeps why it
    /// failed in the error's sources, so this holds the whole chain.
    #[error("audio metadata error: {0}")]
    Lofty(String),

    /// A candidate media write failed validation before replacing the source.
    #[error("media safety validation failed: {0}")]
    MediaSafety(String),

    #[error("background write task failed: {0}")]
    WriteTask(String),

    #[error("background read task failed: {0}")]
    ReadTask(String),

    #[error("{0}")]
    UnsupportedFormat(String),

    #[error("{0}")]
    Message(String),

    /// A second modal context menu would overwrite the first request's labels
    /// and resolve the wrong renderer promise, so reject it loudly.
    #[error("track context menu already active")]
    ContextMenuAlreadyActive,

    /// A poisoned native-menu state cannot safely route click events.
    #[error("track context menu state unavailable")]
    ContextMenuStatePoisoned,
}

macro_rules! lofty_error_from {
    ($($error:ty),+ $(,)?) => {$(
        impl From<$error> for ApiError {
            fn from(error: $error) -> Self {
                Self::Lofty(error_chain(&error))
            }
        }
    )+};
}

/// `error` and each of its sources, joined by ": ".
fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    std::iter::successors(Some(error), |error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

lofty_error_from!(
    lofty::error::FileParseError,
    lofty::error::FileEncodingError,
    lofty::ape::error::ApeTagItemValidationError,
    lofty::id3::v2::error::FrameEncodingError,
    lofty::picture::error::PictureParseError,
);

/// Serialize as a plain message string; the adapter wraps it in `new Error(...)`.
impl Serialize for ApiError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::ApiError;

    /// Intent: the rejected value is a string message, matching Electron's
    /// `new Error(...).message`, so the adapter can reproduce the same message.
    #[test]
    fn serializes_to_display_string() {
        let err = ApiError::NotImplemented("library:scan parity");
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(
            json,
            serde_json::Value::String(String::from("not implemented: library:scan parity"))
        );
    }

    /// Intent: the renderer receives only the message, and Lofty keeps why a
    /// file failed in the error's source, so the message must carry that
    /// reason and not just the file type.
    #[test]
    fn lofty_errors_name_why_the_file_failed() {
        use lofty::file::AudioFile;
        use std::error::Error;
        let Err(lofty) = lofty::flac::FlacFile::read_from(
            &mut std::io::Cursor::new(b"not a flac stream".to_vec()),
            lofty::config::ParseOptions::new(),
        ) else {
            panic!("a stream with no fLaC marker parsed");
        };
        let reason = lofty.source().unwrap().to_string();
        let message = ApiError::from(lofty).to_string();
        assert!(message.starts_with("audio metadata error: "), "{message}");
        assert!(message.contains(&reason), "{message:?} lacks {reason:?}");
    }
}
