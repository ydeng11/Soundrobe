//! Corroborate a sourced subset of an archived compilation without inferring a medium.
use super::*;

struct Catalog {
    year: String,
    tracks: Vec<(String, u32)>,
}

fn one_capture<'a>(pattern: &Regex, html: &'a str) -> Option<&'a str> {
    let mut rows = pattern.captures_iter(html);
    let value = rows.next()?.get(1)?.as_str();
    rows.next().is_none().then_some(value)
}

fn plain_key(text: &str) -> String {
    crate::infra::text::comparison_text(text)
        .nfd()
        .filter(|ch| !is_combining_mark(*ch) && !matches!(ch, '\'' | '’' | '‘'))
        .flat_map(char::to_lowercase)
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn archived_title(text: &str) -> String {
    let key = plain_key(text);
    key.strip_suffix(" bonus track").unwrap_or(&key).to_owned()
}

fn parse_catalog(html: &str, album: &str, artist: &str) -> Option<Catalog> {
    use std::sync::LazyLock;
    static BREADCRUMB: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)<ul class="path cfix">(.*?)</ul>"#).unwrap());
    static ARTIST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"<a href="(/download/[^/"?#]+)">([^<]+)</a>"#).unwrap());
    static ALBUM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"<li class="active">([^<]+)</li>"#).unwrap());
    static CARD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)<table class="card-item">(.*?)</table>"#).unwrap());
    static YEAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"Year:\s*<strong>([0-9]{4})</strong>").unwrap());
    static COUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bvar total\s*=\s*([0-9]+)\s*;").unwrap());
    static TABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)<table class="track-table">(.*?)</table>"#).unwrap());
    static ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)<tr\b[^>]*\bid="tr_([0-9]+)"[^>]*>(.*?)</tr>"#).unwrap()
    });
    static TITLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)<td class="txt">\s*([0-9]{1,3})\.\s*<span>([^<]+)</span>\s*</td>"#)
            .unwrap()
    });
    static DURATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<td class="t-c">\s*([0-9]{1,3}):([0-5][0-9])\s*</td>"#).unwrap()
    });

    let path = one_capture(&BREADCRUMB, html)?;
    let mut artist_links = ARTIST.captures_iter(path);
    let artist_link = artist_links.next()?;
    let printed_artist = crate::infra::text::comparison_text(&artist_link[2]);
    let mut expected_link = reqwest::Url::parse("https://www.mp3million.com/download").ok()?;
    expected_link
        .path_segments_mut()
        .ok()?
        .push(&printed_artist);
    if artist_links.next().is_some()
        || !expected_link.path().eq_ignore_ascii_case(&artist_link[1])
        || plain_key(&printed_artist) != plain_key(artist)
        || plain_key(one_capture(&ALBUM, path)?) != plain_key(album)
    {
        return None;
    }
    let year = one_capture(&YEAR, one_capture(&CARD, html)?)?.to_owned();
    let count: usize = one_capture(&COUNT, html)?.parse().ok()?;
    if !(2..=2 * MAX_TRACKS).contains(&count) {
        return None;
    }
    let mut tracks = Vec::new();
    for row in ROW.captures_iter(one_capture(&TABLE, html)?) {
        let body = row.get(2)?.as_str();
        let title = TITLE.captures(body)?;
        let expected = tracks.len() + 1;
        if row[1].parse::<usize>().ok()? != expected || title[1].parse::<usize>().ok()? != expected
        {
            return None;
        }
        let position = DURATION.captures(body)?;
        let seconds = position[1].parse::<u32>().ok()? * 60 + position[2].parse::<u32>().ok()?;
        if seconds == 0 {
            return None;
        }
        tracks.push((title[2].to_owned(), seconds));
    }
    (tracks.len() == count).then_some(Catalog { year, tracks })
}

fn catalogue_title(title: &str, synopsis: &str) -> Option<String> {
    static BILLING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\s*\(feat(?:uring)?\.?\s+([^()]+)\)").unwrap()
    });
    let title = crate::infra::text::comparison_text(title);
    let synopsis = plain_key(synopsis);
    let latin_words = |text: &str| {
        text.split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    for credit in BILLING.captures_iter(&title) {
        let name = plain_key(&credit[1]);
        if name.is_empty()
            || !name.is_ascii()
            || !format!(" {} ", latin_words(&synopsis)).contains(&format!(" {name} "))
        {
            return None;
        }
    }
    Some(archived_title(&BILLING.replace_all(&title, " ")))
}

fn corroborated_program(source: &Program, partner: &Catalog) -> bool {
    let mut positions = BTreeSet::new();
    source.release_year() == Some(&partner.year)
        && source.musiclist.iter().all(|song| {
            let Some(position) = song.track.parse::<usize>().ok().filter(|pos| *pos > 0) else {
                return false;
            };
            positions.insert(position)
                && song.release_date == source.issued
                && partner
                    .tracks
                    .get(position - 1)
                    .is_some_and(|(title, seconds)| {
                        catalogue_title(title, &source.info).as_deref()
                            == Some(&archived_title(&song.songname))
                            && song.duration.parse::<u32>().ok() == Some(*seconds)
                    })
        })
}

fn bind_assets<'a>(
    source: &'a Program,
    assets: &[(&LocalTrack, u64, u64)],
) -> Option<Vec<(&'a Song, u32)>> {
    let year = source.release_year()?;
    let mut positions = BTreeSet::new();
    assets
        .iter()
        .map(|(local, bytes, ms)| {
            let title = archived_title(local.track.title.as_deref()?);
            let mut rows = source.musiclist.iter().filter(|song| {
                archived_title(&song.songname) == title
                    && exact_artist_identity(&song.artist, &local.album_artist)
                    && song.duration.parse::<u64>().ok() == Some(ms / 1000)
                    && song.format_info.split(';').any(|format| {
                        format.split(',').any(|part| part == "bitrate:128")
                            && format_size_matches(format, "mp3", *bytes)
                    })
            });
            let row = rows.next()?;
            let pos = row.track.parse().ok().filter(|pos| *pos > 0)?;
            (rows.next().is_none()
                && positions.insert(pos)
                && local
                    .track
                    .tagged_track_number
                    .is_none_or(|current| current == pos)
                && local.year.as_deref().is_none_or(|current| current == year))
            .then_some((row, pos))
        })
        .collect()
}

pub(super) async fn gather(
    folder: &Path,
    tracks: &[LocalTrack],
    first: &LocalTrack,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    if !(3..=MAX_TRACKS).contains(&tracks.len())
        || !tracks.iter().any(|local| {
            local.fields.contains(&Field::Year) || local.fields.contains(&Field::TrackNumber)
        })
        || folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| !exact_album_identity(name, &first.album))
    {
        return Ok(evidence);
    }
    let assets: Option<Vec<_>> = tracks
        .iter()
        .map(|local| {
            if !exact_album_identity(&local.album, &first.album)
                || !exact_artist_identity(&local.album_artist, &first.album_artist)
                || !distributor_file(local)
            {
                return None;
            }
            let (bytes, ms) =
                album_assets::exact_128_mp3_asset(&local.track.source.as_ref()?.path)?;
            Some((local, bytes, ms))
        })
        .collect();
    let Some(assets) = assets else {
        return Ok(evidence);
    };
    let Some(note) = local_description(folder) else {
        return Ok(evidence);
    };
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "archive_client_unavailable")?;
    let artist = &first.album_artist;
    let album = &first.album;
    let search = search_programs(&http, &format!("{artist} {album}"), "100").await?;
    let ids: BTreeSet<_> = search
        .iter()
        .filter(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| exact_album_identity(name, album))
                && row["artist"]
                    .as_str()
                    .is_some_and(|name| exact_artist_identity(name, artist))
        })
        .map(|row| {
            row["albumid"]
                .as_str()
                .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
                .ok_or("invalid_archive_distributor_id")
        })
        .collect::<Result<_, _>>()?;
    if ids.len() != 1 || cancelled.load(Ordering::Acquire) {
        return Err("archived_source_program_unbound".into());
    }
    let id = ids.first().unwrap();
    let source = get_program(&http, id).await?;
    let synopsis = description(&source.info);
    if synopsis.chars().count() < 32
        || !note.contains(&synopsis)
        || !exact_artist_identity(&source.artist, artist)
        || !exact_album_identity(&source.name, album)
    {
        return Err("archived_program_synopsis_unbound".into());
    }
    let matches = bind_assets(&source, &assets).ok_or("archived_mp3_assets_unbound")?;
    let cover = album_assets::distributor_artwork(&http, &source).await?;
    if linked_single::same_artwork(folder, &cover).is_none() || cancelled.load(Ordering::Acquire) {
        return Err("archived_program_cover_unbound".into());
    }
    let mut url =
        reqwest::Url::parse("https://www.mp3million.com/download").expect("catalogue origin");
    url.path_segments_mut()
        .expect("hierarchical catalogue URL")
        .push(artist)
        .push(album);
    let page = fetch(&http, url.clone(), &[]).await?;
    let independent = parse_catalog(
        std::str::from_utf8(&page).map_err(|_| "archived_catalog_invalid")?,
        album,
        artist,
    )
    .ok_or("archived_catalog_invalid")?;
    if !corroborated_program(&source, &independent) || cancelled.load(Ordering::Acquire) {
        return Err("archived_catalog_conflict".into());
    }
    let year = source.release_year().expect("validated program year");
    let distributor = format!("https://www.kuwo.cn/album_detail/{id}");
    let mut witnesses = Vec::new();
    for ((local, _, _), (row, pos)) in assets.iter().zip(matches) {
        for (authority, reference) in [("Kuwo", distributor.as_str()), ("MP3Million", url.as_str())]
        {
            observe(
                local,
                &mut evidence.observations,
                Field::Year,
                json!(year),
                authority,
                reference,
            );
            observe(
                local,
                &mut evidence.observations,
                Field::TrackNumber,
                json!(pos),
                authority,
                reference,
            );
        }
        witnesses
            .push(json!({"fileName":local.file_name,"assetId":row.musicrid,"trackNumber":pos}));
    }
    evidence.diagnostic = json!({"archivedProgram":{"status":"verified_archived_program","albumId":id,
        "reviewedCatalog":url.as_str(),"distributorRows":source.musiclist.len(),"catalogRows":independent.tracks.len(),
        "year":year,"witnesses":witnesses}});
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_program_checks_contiguous_catalogue_and_preserves_sparse_source_positions() {
        let catalog = r#"<ul class="path cfix">
            <li><a href="/download/Trombone">Trombone</a></li>
            <li class="active">Club Mixes</li></ul>
            <table class="card-item"><tr><td><li>Year: <strong>2009</strong></li></td></tr></table>
            <script>var total = 3;</script><table class="track-table">
            <tr id="tr_1"><td class="txt">01. <span>One (Club Mix)</span></td><td class="t-c">3:15</td></tr>
            <tr class="zb" id="tr_2"><td class="txt">02. <span>Two</span></td><td class="t-c">4:12</td></tr>
            <tr id="tr_3"><td class="txt">03. <span>Three (Bonus Track)</span></td><td class="t-c">2:20</td></tr>
            <tr class="alchk"><td>Check all tracks</td></tr>
            </table>"#;
        let source = json!({"albumid":"21","name":"Club Mixes","artist":"Trombone",
        "pub":"2009-02-25","hts_img":"","songnum":"2","musiclist":[
            {"albumId":21,"musicrid":"41","songname":"One (Club Mix)","artist":"Trombone","duration":"195","track":"1","releasedate":"2009-02-25"},
            {"albumId":21,"musicrid":"43","songname":"Three","artist":"Trombone","duration":"140","track":"3","releasedate":"2009-02-25"}
        ]});
        let accepts = |html: &str| {
            let source = parse_program(source.clone(), "21").unwrap();
            let rows = parse_catalog(html, &source.name, &source.artist)?;
            corroborated_program(&source, &rows).then_some(())
        };
        assert_eq!(accepts(catalog), Some(()));
        assert_eq!(accepts(&catalog.replace("03.", "02.")), None);
        assert_eq!(accepts(&catalog.replace("2009", "2010")), None);
        assert_eq!(accepts(&catalog.replace("Club Mix)", "Dub Mix)")), None);
        assert_eq!(
            accepts(&catalog.replace("Club Mix)", "Club Mix) (Clean)")),
            None
        );
        assert_eq!(accepts(&catalog.replace("3:15", "3:14")), None);
        assert_eq!(
            accepts(&catalog.replace("/download/Trombone", "/download/Other")),
            None
        );
        assert_eq!(accepts(&catalog.replace("total = 3", "total = 4")), None);
    }
}
