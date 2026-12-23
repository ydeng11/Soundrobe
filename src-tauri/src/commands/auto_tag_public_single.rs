//! Derive field estimates from verified remix uploads and archived one-track releases.
use super::*;
use crate::infra::hash::Sha256;
use dom_query::Document;
use reqwest::Url;
use std::future::Future;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

fn slug(value: &str) -> String {
    value
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

fn same_caption(left: &str, right: &str) -> bool {
    fn words(value: &str) -> String {
        crate::infra::text::comparison_text(value)
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
    words(left) == words(right)
}

fn upload(
    body: &str,
    url: &str,
    title: &str,
    remixer: &str,
    seconds: f64,
) -> Option<(String, Value)> {
    let doc = Document::from(body);
    let scripts = doc.select("script");
    let mut sounds = scripts
        .iter()
        .filter_map(|s| {
            let text = s.text();
            let (_, data) = text.split_once("window.__sc_hydration = ")?;
            let rows: Vec<Value> = serde_json::from_str(data.trim().trim_end_matches(';')).ok()?;
            Some(
                rows.into_iter()
                    .filter(|r| r["hydratable"] == "sound")
                    .map(|r| r["data"].clone()),
            )
        })
        .flatten();
    let sound = sounds.next()?;
    let user = &sound["user"];
    let published = OffsetDateTime::parse(sound["display_date"].as_str()?, &Rfc3339).ok()?;
    let created = OffsetDateTime::parse(sound["created_at"].as_str()?, &Rfc3339).ok()?;
    let duration = sound["duration"].as_u64()? as f64 / 1000.;
    if sounds.next().is_some()
        || sound["kind"] != "track"
        || sound["permalink_url"] != url
        || sound["id"].as_u64()? == 0
        || sound["user_id"].as_u64()? != user["id"].as_u64()?
        || user["verified"] != true
        || !exact_artist_identity(user["username"].as_str()?, remixer)
        || !same_caption(sound["title"].as_str()?, title)
        || !seconds.is_finite()
        || (duration - seconds).abs() > 1.
        || created != published
        || published > OffsetDateTime::now_utc()
        || published.year() < 2000
    {
        return None;
    }
    Some((
        published.year().to_string(),
        json!({"scope":"documented-circulation","published":sound["display_date"],
        "title":sound["title"],"uploader":user["username"],"userId":user["id"],"trackId":sound["id"],"sourceSeconds":duration}),
    ))
}

fn capture(index: &[u8], prefix: &str) -> Option<(String, Url)> {
    let rows: Vec<[String; 2]> = serde_json::from_slice(index).ok()?;
    if rows.first()? != &["timestamp", "original"] || rows.len() > 7 {
        return None;
    }
    // Inspect at most one archived product per single; a title hit alone cannot fill a field.
    let [stamp, original] = rows.get(1)?;
    if stamp.len() != 14 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let original = Url::parse(original).ok()?;
    let id = original.path().strip_prefix(prefix)?;
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_digit())
        || original.host_str() != Some("itunes.apple.com")
        || !matches!(original.scheme(), "http" | "https")
        || original.port().is_some()
        || !original.username().is_empty()
        || original.password().is_some()
        || original.query().is_some()
        || original.fragment().is_some()
    {
        return None;
    }
    Some((
        stamp.clone(),
        Url::parse(&format!("https://web.archive.org/web/{stamp}/{original}")).ok()?,
    ))
}

fn archive_art(src: &str, stamp: &str) -> Option<Url> {
    let inner = src.strip_prefix(&format!("https://web.archive.org/web/{stamp}im_/"))?;
    let image = Url::parse(inner).ok()?;
    if !matches!(image.scheme(), "http" | "https")
        || !image.host_str()?.ends_with(".mzstatic.com")
        || !image.username().is_empty()
        || image.password().is_some()
        || image.port().is_some()
        || image.query().is_some()
        || image.fragment().is_some()
    {
        return None;
    }
    Url::parse(src).ok()
}

fn archived_single(
    body: &str,
    title: &str,
    artist: &str,
    seconds: f64,
    stamp: &str,
) -> Option<(String, Url)> {
    let doc = Document::from(body);
    let product = doc.select("#left-stack .lockup.product.album.music");
    let heading = doc.select("#title h1").text();
    let album = heading.trim().strip_suffix(" - Single")?;
    let songs = doc.select(".track-list.album.music table.tracklist-table tbody tr");
    if product.length() != 1
        || songs.length() != 1
        || !same_caption(album, title)
        || !exact_artist_identity(&songs.attr("preview-artist")?, artist)
        || !same_caption(&songs.attr("preview-title")?, title)
        || songs.attr("preview-album")?.as_ref() != heading.trim()
    {
        return None;
    }
    let duration = songs
        .select("td.time")
        .attr("sort-value")?
        .parse::<u32>()
        .ok()? as f64
        / 1000.;
    if !seconds.is_finite()
        || (duration - seconds).abs() > 8.
        || (duration - seconds).abs() > seconds * 0.05
    {
        return None;
    }
    let genres = product.select("li.genre a");
    let mut labels = genres
        .iter()
        .map(|a| a.text().trim().to_owned())
        .filter(|g| !g.eq_ignore_ascii_case("Music"));
    let genre = labels.next()?;
    if labels.next().is_some() || !Field::Genre.valid(&json!(genre)) || genre.len() > 80 {
        return None;
    }
    let mut covers = product
        .select("img.artwork")
        .iter()
        .filter_map(|img| {
            let expected = format!("{}, {}", heading.trim(), songs.attr("preview-artist")?);
            (img.attr("alt")?.as_ref() == expected).then_some(())?;
            Some((
                img.attr("width")?.parse::<u32>().ok()?,
                archive_art(&img.attr("src")?, stamp)?,
            ))
        })
        .collect::<Vec<_>>();
    covers.sort_by_key(|(width, _)| *width);
    Some((genre, covers.pop()?.1))
}

// Wayback can serve the same cover from its nearest capture. Never follow a change of asset.
fn art_redirect(from: &Url, to: &Url) -> bool {
    fn asset(url: &Url) -> Option<&str> {
        let tail = url.as_str().strip_prefix("https://web.archive.org/web/")?;
        let (timestamp, original) = tail.split_once("im_/")?;
        if timestamp.len() != 14 || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        archive_art(url.as_str(), timestamp)?;
        Some(original)
    }
    asset(from).is_some_and(|original| asset(to) == Some(original))
}

type Download = (Vec<u8>, u16, String);
pub(in super::super) async fn fetch(url: Url) -> Result<Download, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, reqwest::Error>> = OnceLock::new();
    let http = CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() == 1
                        && art_redirect(&attempt.previous()[0], attempt.url())
                    {
                        attempt.follow()
                    } else {
                        attempt.stop()
                    }
                }))
                // This client calls musicbrainz.org/ws/2, which requires a contact.
                .user_agent(crate::state::providers::USER_AGENT)
                .build()
        })
        .as_ref()
        .map_err(|_| "client_unavailable")?;
    super::distributor_year::fetch_receipted(http, url, &[]).await
}

async fn document<F, Fut>(
    url: Url,
    get: &F,
    cancelled: &AtomicBool,
    receipts: &mut Vec<Value>,
) -> Result<Vec<u8>, String>
where
    F: Fn(Url) -> Fut,
    Fut: Future<Output = Result<Download, String>>,
{
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let (bytes, status, final_url) = get(url.clone())
        .await
        .inspect_err(|e| receipts.push(json!({"url":url.as_str(),"error":e})))?;
    receipts.push(
        json!({"url":url.as_str(),"httpStatus":status,"finalUrl":final_url,"sha256":format!("{:x}",Sha256::digest(&bytes)),
        "checkedAtUnix":OffsetDateTime::now_utc().unix_timestamp()}),
    );
    if status != 200 {
        return Err("incomplete_document".into());
    }
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    Ok(bytes)
}

fn linked_recording(body: &[u8], upload: &str, local_id: Option<&str>) -> Option<uuid::Uuid> {
    let page: Value = serde_json::from_slice(body).ok()?;
    if page["resource"] != upload {
        return None;
    }
    let ids = page["relations"]
        .as_array()?
        .iter()
        .filter(|r| {
            r["direction"] == "backward"
                && matches!(
                    r["type"].as_str(),
                    Some("download for free" | "purchase for download" | "streaming")
                )
        })
        .map(|r| r["recording"]["id"].as_str()?.parse::<uuid::Uuid>().ok())
        .collect::<Option<BTreeSet<_>>>()?;
    let id = *ids.first()?;
    (ids.len() == 1 && local_id.is_none_or(|value| value.parse::<uuid::Uuid>().ok() == Some(id)))
        .then_some(id)
}

fn binds_original(
    body: &[u8],
    id: uuid::Uuid,
    upload: &str,
    base: &str,
    artist: &str,
    remixer: &str,
    seconds: f64,
) -> bool {
    let Ok(row) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let Some(relations) = row["relations"].as_array() else {
        return false;
    };
    row["id"] == id.to_string()
        && row["title"].as_str().is_some_and(|s| same_caption(base, s))
        && row["length"]
            .as_u64()
            .is_some_and(|ms| (seconds - ms as f64 / 1000.).abs() <= 1.)
        && row["artist-credit"].as_array().is_some_and(|a| {
            a.len() == 1
                && a[0]["name"]
                    .as_str()
                    .is_some_and(|s| exact_artist_identity(remixer, s))
        })
        && relations.iter().any(|r| {
            r["url"]["resource"] == upload
                && matches!(
                    r["type"].as_str(),
                    Some("download for free" | "purchase for download" | "streaming")
                )
        })
        && relations.iter().any(|r| {
            r["type"] == "remix"
                && r["direction"] == "forward"
                && r["recording"]["title"]
                    .as_str()
                    .is_some_and(|s| same_caption(base, s))
                && r["recording"]["artist-credit"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|a| a["name"].as_str())
                    .is_some_and(|s| exact_artist_identity(s, artist))
        })
}

#[allow(clippy::too_many_arguments)]
async fn resolve<F, Fut>(
    album: &Path,
    title: &str,
    artist: &str,
    local_id: Option<&str>,
    seconds: f64,
    field: Field,
    get: &F,
    cancelled: &AtomicBool,
    receipts: &mut Vec<Value>,
) -> Result<(String, Url, Value), String>
where
    F: Fn(Url) -> Fut,
    Fut: Future<Output = Result<Download, String>>,
{
    if field == Field::Year {
        let (base, remixer, role) =
            super::super::album_first::year_context_version(title).ok_or("no_named_remix")?;
        if role != "remix" {
            return Err("no_named_remix".into());
        }
        let url = Url::parse(&format!(
            "https://soundcloud.com/{}/{}",
            slug(&remixer).replace('-', ""),
            slug(title)
        ))
        .map_err(|_| "invalid_locator")?;
        let body = document(url.clone(), get, cancelled, receipts).await?;
        let (year, mut proof) = upload(
            std::str::from_utf8(&body).map_err(|_| "invalid_document")?,
            url.as_str(),
            title,
            &remixer,
            seconds,
        )
        .ok_or("upload_not_bound")?;
        let cross_credit = !exact_artist_identity(&remixer, artist);
        if cross_credit || local_id.is_some() {
            let mut lookup = Url::parse("https://musicbrainz.org/ws/2/url").unwrap();
            lookup.query_pairs_mut().extend_pairs([
                ("resource", url.as_str()),
                ("inc", "recording-rels"),
                ("fmt", "json"),
            ]);
            let body = document(lookup, get, cancelled, receipts).await?;
            let id = linked_recording(&body, url.as_str(), local_id)
                .ok_or("upload_recording_unresolved")?;
            if cross_credit {
                let recording=Url::parse(&format!("https://musicbrainz.org/ws/2/recording/{id}?inc=recording-rels+artist-credits+url-rels&fmt=json")).unwrap();
                let body = document(recording, get, cancelled, receipts).await?;
                if !binds_original(&body, id, url.as_str(), base, artist, &remixer, seconds) {
                    return Err("original_recording_unresolved".into());
                }
            }
            proof["remixRecordingId"] = json!(id.to_string());
        }
        return Ok((year, url, proof));
    }
    let cover = super::linked_single::folder_artwork(album).ok_or("missing_local_artwork")?;
    let prefix = format!("/us/album/{}-single/id", slug(title));
    let mut index = Url::parse("https://web.archive.org/cdx/search/cdx").unwrap();
    index.query_pairs_mut().extend_pairs([
        ("url", format!("itunes.apple.com{prefix}").as_str()),
        ("matchType", "prefix"),
        ("output", "json"),
        ("fl", "timestamp,original"),
        ("filter", "statuscode:200"),
        ("filter", "mimetype:text/html"),
        ("limit", "6"),
    ]);
    let body = document(index, get, cancelled, receipts).await?;
    let (stamp, url) = capture(&body, &prefix).ok_or("no_archived_single")?;
    let body = document(url.clone(), get, cancelled, receipts).await?;
    let (genre, art) = archived_single(
        std::str::from_utf8(&body).map_err(|_| "invalid_document")?,
        title,
        artist,
        seconds,
        &stamp,
    )
    .ok_or("single_not_bound")?;
    let image = document(art, get, cancelled, receipts).await?;
    super::linked_single::artwork_matches(&cover, &image, false)
        .ok_or("different_release_artwork")?;
    Ok((
        genre,
        url,
        json!({"scope":"single-release-genre","localArtworkSha256":format!("{:x}",Sha256::digest(&cover)),
        "archiveCapture":stamp,"exactAudioCutVerified":false}),
    ))
}

pub(in super::super) async fn research<F, Fut>(
    album: &Path,
    local: &TrackCandidate,
    release: &str,
    field: Field,
    cancelled: &AtomicBool,
    get: F,
) -> Option<(Option<String>, Value)>
where
    F: Fn(Url) -> Fut,
    Fut: Future<Output = Result<Download, String>>,
{
    if !matches!(field, Field::Year | Field::Genre) {
        return None;
    }
    let title = super::super::album_first::safe_text(local.title.as_deref())?;
    let credits = super::licensed_context::local_credit(local)?;
    let [artist] = credits.as_slice() else {
        return None;
    };
    let seconds = local.length.filter(|s| s.is_finite() && *s > 0.)?;
    if !same_caption(title, release) || slug(title).is_empty() {
        return None;
    }
    if field == Field::Year && super::super::album_first::year_context_version(title).is_none() {
        return None;
    }
    let mut receipts = Vec::new();
    let mut diagnostic = json!({"stage":"public_single_field","field":field,"title":title,"localSeconds":seconds,
        "inputSha256":local.source.as_ref()?.content_sha256()});
    let value = match resolve(
        album,
        title,
        artist,
        local.musicbrainz_track_id.as_deref(),
        seconds,
        field,
        &get,
        cancelled,
        &mut receipts,
    )
    .await
    {
        Ok((value, url, proof)) => {
            diagnostic["source"] = json!(url.as_str());
            diagnostic["value"] = json!(value);
            diagnostic["proof"] = proof;
            Some(value)
        }
        Err(reason) => {
            diagnostic["held"] = json!(reason);
            None
        }
    };
    diagnostic["documents"] = json!(receipts);
    Some((value, diagnostic))
}

#[cfg(test)]
#[path = "auto_tag_public_single_tests.rs"]
mod tests;
