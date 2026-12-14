//! Comparison preparation never changes display metadata.
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

pub fn comparison_text(value: &str) -> String {
    html_escape::decode_html_entities(value).nfkc().collect()
}

pub(crate) fn release_annotation_pattern() -> &'static Regex {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)[\[【(（][^\]】)）]*(?:edition|pressing|remaster|deluxe|explicit|digibook|shm(?:[- ]?cd)?|maxi[- ]?single|cd\s*\d+|disc\s*\d+|disk\s*\d+|日本|japan|精選|精选)[^\]】)）]*[\]】)）]",
        )
        .expect("valid release annotation regex")
    })
}

/// A release or artist name reduced to what identifies it: annotations,
/// trailing disc markers, punctuation and case removed.
pub(crate) fn normalized_release_identity(value: &str) -> String {
    let prepared = comparison_text(value);
    let without_annotations = release_annotation_pattern().replace_all(&prepared, " ");
    Regex::new(r"(?i)\s+(?:cd|disc|disk)\s*\d+\s*$")
        .expect("valid trailing disc suffix regex")
        .replace_all(&without_annotations, " ")
        .chars()
        .filter(|character| !matches!(character, '\'' | '’' | '‘'))
        .flat_map(char::to_lowercase)
        .map(|character| {
            if character.is_alphanumeric() || character.is_whitespace() {
                character
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entities_and_unicode_compare_without_losing_recording_versions() {
        assert_eq!(
            comparison_text("B&amp;B &#39;Cafe&#x301;&#39;"),
            "B&B 'Café'"
        );
        assert_eq!(
            comparison_text("Song (Live &amp; Acoustic)"),
            "Song (Live & Acoustic)"
        );
        assert_eq!(
            comparison_text("Unknown &notanentity;"),
            "Unknown &notanentity;"
        );
    }
}
