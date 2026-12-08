//! Interpret a singleton performer tag only where the credit boundaries have support.
use super::{AlbumLayout, LookupRequest};
use crate::commands::tracks::TrackData;
use regex::Regex;
use std::sync::LazyLock;

static FEATURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring)\s+").unwrap());
static PAREN_FEATURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.+?)\s*\((?:feat\.?|ft\.?|featuring)\s+([^()]+)\)$").unwrap()
});
static JOIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*&\s*|\s+(?:and|with|x|×|vs\.?)\s+").unwrap());

pub(super) fn proposal(track: &TrackData, request: &LookupRequest) -> Option<Vec<String>> {
    if track.artists.len() > 1 {
        return None;
    }
    let display = html_escape::decode_html_entities(track.artist.as_deref()?)
        .trim()
        .to_owned();
    if track
        .artists
        .first()
        .is_some_and(|stored| display != html_escape::decode_html_entities(stored).trim())
    {
        return None;
    }

    let lead = match request.layout.as_ref() {
        Some(AlbumLayout::Artist(artist)) => Some(artist.as_str()),
        _ => None,
    };
    let known = |name: &str| {
        lead.is_some_and(|artist| artist.eq_ignore_ascii_case(name))
            || request.tracks.iter().any(|track| {
                track
                    .artists
                    .iter()
                    .any(|artist| artist.eq_ignore_ascii_case(name))
            })
    };
    let parenthetical = PAREN_FEATURE.replace(&display, "$1 feat. $2");
    let mut result = Vec::new();
    for credit in FEATURE.split(&parenthetical) {
        let parts: Vec<_> = JOIN.split(credit).map(str::trim).collect();
        if parts.iter().any(|name| name.is_empty()) {
            return None;
        }
        // A named remix credit and the artist-level library layout can establish both roles.
        // Other conjunctions need independently listed names, and keep their written order.
        let remixer = parts.iter().position(|name| {
            let suffix = format!(" ({} remix)", name.to_lowercase());
            let title = track.title.as_deref().unwrap_or("").trim().to_lowercase();
            title.ends_with(&suffix)
                || (request.tracks.len() == 1
                    && !title.is_empty()
                    && track.album.as_deref().is_some_and(|album| {
                        album.trim().to_lowercase() == format!("{title}{suffix}")
                    }))
        });
        if parts.len() == 2
            && credit == parenthetical
            && remixer.is_some_and(|i| {
                lead.is_some_and(|artist| artist == parts[1 - i]) && parts[i] != parts[1 - i]
            })
        {
            let i = remixer?;
            result.extend([parts[1 - i], parts[i]]);
        } else if parts.len() > 1 && parts.iter().all(|name| known(name)) {
            result.extend(parts);
        } else {
            result.push(credit.trim());
        }
    }
    (result.len() > 1 && result.iter().all(|part| !part.is_empty()))
        .then(|| result.into_iter().map(String::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::auto_tag::TrackCandidate;

    #[test]
    fn postverify_join_terms_respect_entity_boundaries_and_written_order() {
        let request = LookupRequest {
            tracks: vec![TrackCandidate {
                artists: vec!["Lead".into(), "Guest".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let parse = |display: &str| {
            let mut data = crate::commands::tracks::unreadable_track_data(
                std::path::Path::new("a.wav"),
                0,
                "Track".into(),
            );
            data.artist = Some(display.into());
            data.artists = vec![display.into()];
            proposal(&data, &request)
        };
        for join in [
            " & ",
            "&amp;",
            " AND ",
            " x ",
            " × ",
            " vs. ",
            " with ",
            " ft ",
            " fT. ",
            " feat. ",
            " featuring ",
        ] {
            assert_eq!(
                parse(&format!("Guest{join}Lead")).unwrap(),
                ["Guest", "Lead"],
                "{join}"
            );
        }
        assert_eq!(
            parse("Earth, Wind & Fire (feat. Guest)").unwrap(),
            ["Earth, Wind & Fire", "Guest"]
        );
        for band in [
            "AC/DC",
            "Earth, Wind & Fire",
            "Florence and the Machine",
            "R&B",
            "Withers",
            "Anderson .Paak",
            "Leftfield",
            "X Japan",
        ] {
            assert!(parse(band).is_none(), "{band}");
        }
    }
}
