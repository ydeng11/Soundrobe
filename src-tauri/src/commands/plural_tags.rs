use std::collections::HashMap;

use crate::commands::mutations::{Patch, StringList, TrackPatch};
use crate::commands::tracks::TrackData;

pub(crate) struct PluralTag {
    pub txxx: &'static str,
    pub id3_purged_frames: &'static [&'static str],
    pub vorbis: &'static str,
    pub comment_aliases: &'static [&'static str],
    pub ape_purged: &'static [&'static str],
    pub itunes_freeform: &'static str,
    pub patch: fn(&TrackPatch) -> &Patch<StringList>,
    pub track: fn(&mut TrackData) -> &mut Vec<String>,
}

pub(crate) const ARTISTS: PluralTag = PluralTag {
    txxx: "ARTISTS",
    id3_purged_frames: &[],
    vorbis: "ARTISTS",
    comment_aliases: &[],
    ape_purged: &[],
    itunes_freeform: "ARTISTS",
    patch: |patch| &patch.artists,
    track: |track| &mut track.artists,
};

pub(crate) const ALBUM_ARTISTS: PluralTag = PluralTag {
    txxx: "ALBUMARTISTS",
    id3_purged_frames: &[],
    vorbis: "ALBUMARTISTS",
    comment_aliases: &["ALBUM ARTISTS"],
    ape_purged: &[],
    itunes_freeform: "ALBUMARTISTS",
    patch: |patch| &patch.album_artists,
    track: |track| &mut track.album_artists,
};

pub(crate) const REMIXERS: PluralTag = PluralTag {
    txxx: "REMIXER",
    id3_purged_frames: &["TPE4"],
    vorbis: "REMIXER",
    comment_aliases: &["MIXARTIST"],
    ape_purged: &["MixArtist"],
    itunes_freeform: "REMIXER",
    patch: |patch| &patch.remixers,
    track: |track| &mut track.remixers,
};

pub(crate) const PLURAL_TAGS: [PluralTag; 3] = [ARTISTS, ALBUM_ARTISTS, REMIXERS];

/// ID3 TXXX lists are NUL multi-strings: Navidrome keeps a ";"-joined
/// ARTISTS or ALBUMARTISTS value as one artist. `split_list` still reads ";".
pub(crate) const LIST_SEPARATOR: &str = "\0";

pub(crate) fn split_list(text: &str) -> Vec<String> {
    text.split([';', '\0'])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub(crate) fn canonical_txxx(description: &str) -> Option<&'static str> {
    PLURAL_TAGS
        .iter()
        .map(|row| row.txxx)
        .find(|txxx| txxx.eq_ignore_ascii_case(description))
}

impl PluralTag {
    pub(crate) fn values_in<'a>(
        &self,
        items: &'a HashMap<String, Vec<String>>,
    ) -> Option<&'a Vec<String>> {
        std::iter::once(self.vorbis)
            .chain(self.comment_aliases.iter().copied())
            .find_map(|key| items.get(key))
    }
}
