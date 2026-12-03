//! Compatible source-program context for estimates, never a factual observation.
use super::*;
use base64::Engine;
use crate::state::sqlite::CacheState;
use sha2::{Digest, Sha256};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

struct ContextTrack<'a> {
    title: &'a str,
    artist: &'a str,
    seconds: f64,
    year: Option<&'a str>,
    mp3_bytes: Option<u64>,
}

fn source_artist(track:&TrackCandidate)->Option<String>{crate::commands::auto_tag::validated_recording_credit(track.artist.as_deref(),&track.artists).map(|names|names.join("&"))}

fn context_title(title: &str) -> String {
    catalog_title(title).replace(['’', '‘'], "'")
}

#[derive(Debug, PartialEq)]
struct BoundProgram {
    rows: Vec<usize>,
    assets: usize,
}

fn bind_program(program: &Program, tracks: &[ContextTrack<'_>]) -> Option<BoundProgram> {
    let year = program.release_year()?;
    let mut used = BTreeSet::new();
    let mut sized = 0;
    let mut matched = Vec::new();
    for local in tracks {
        if !local.seconds.is_finite() || local.seconds <= 0.0
            || local.year.is_some_and(|known| known != year) {
            return None;
        }
        let mut rows = program.musiclist.iter().enumerate().filter(|(_, row)|
            context_title(&row.songname) == context_title(local.title)
                && exact_artist_identity(&row.artist, local.artist)
                && row.duration.parse::<u64>().ok() == Some(local.seconds.floor() as u64)
                && row.release_date == program.issued);
        let (row_index, row) = rows.next()?;
        matched.push(row_index);
        if rows.next().is_some() || !used.insert(&row.musicrid) {
            return None;
        }
        if let Some(bytes) = local.mp3_bytes {
            if !format_size_matches(&row.format_info, "mp3", bytes) {
                return None;
            }
            sized += 1;
        }
    }
    (tracks.len() >= 4 && sized >= 4).then_some(BoundProgram { rows: matched, assets: sized })
}

fn recording_key(value: &str) -> String {
    let prepared = crate::infra::text::comparison_text(value).to_lowercase();
    let folded = prepared
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>();
    let prepared = if folded.is_ascii() { folded } else { prepared };
    prepared
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(in super::super::super) fn program_version_title(album: &str, local: &str, remote: &str) -> bool {
    if recording_key(local) == recording_key(remote) {
        return true;
    }
    let normalized = crate::infra::text::comparison_text(album);
    let mut caption = normalized.trim();
    if caption
        .get(caption.len().saturating_sub(9)..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(" - Single"))
    {
        caption = caption[..caption.len() - 9].trim_end();
    }
    let pair = caption
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once('('))
        .or_else(|| caption.strip_suffix(']').and_then(|s| s.rsplit_once('[')));
    let Some((base, version)) = pair else {
        return false;
    };
    let version = recording_key(version);
    version.split_whitespace().any(|w| {
        matches!(
            w,
            "remix" | "mix" | "version" | "dub" | "instrumental" | "karaoke"
        )
    }) && recording_key(local) == recording_key(base)
        && recording_key(remote) == recording_key(caption)
}

fn recording_credits(left: &str, right: &str) -> bool {
    let split = |value: &str| {
        crate::state::providers::split_artist_name_occurrences(&[
            crate::infra::text::comparison_text(&distributor_single_text(value)),
        ])
        .into_iter()
        .map(|s| recording_key(&s))
        .collect::<Vec<_>>()
    };
    let left = split(left);
    !left.is_empty() && left == split(right)
}

fn bind_single_program(program: &Program, album: &str, track: &ContextTrack<'_>) -> bool {
    let Some(year) = program.release_year() else {
        return false;
    };
    if recording_key(album) != recording_key(&program.name)
        || !recording_credits(track.artist, &program.artist)
        || !track.seconds.is_finite()
        || track.seconds <= 0.0
        || track.year.is_some_and(|v| v != year)
    {
        return false;
    }
    let mut rows = program.musiclist.iter().filter(|row| {
        (recording_key(track.title) == recording_key(&row.songname)
            || program.musiclist.len() == 1
                && program_version_title(album, track.title, &row.songname))
            && recording_credits(track.artist, &row.artist)
            && row.duration.parse::<u64>().ok() == Some(track.seconds.floor() as u64)
            && row.release_date == program.issued
            && track
                .mp3_bytes
                .is_some_and(|bytes| format_size_matches(&row.format_info, "mp3", bytes))
    });
    rows.next().is_some() && rows.next().is_none()
}

fn context(program: &Program, tracks: usize, assets: usize, reason: &str) -> Value {
    let genres = program.genre_tags.as_array().filter(|rows| rows.len() <= 24)
        .into_iter().flatten().filter(|row| row["type"] == "Genre").filter_map(|row| {
            let label = crate::infra::text::comparison_text(row["cat2"].as_str()?);
            crate::commands::auto_tag::album_first::safe_text(Some(&label))
                .filter(|label| label.len() <= 80 && !label.contains('<') && !label.contains('>'))
                .map(str::to_owned)
        }).collect::<BTreeSet<_>>();
    let mut evidence = json!({"provider":"kuwo","releaseId":program.albumid,
        "album":crate::infra::text::comparison_text(&program.name),"artist":program.artist,
        "year":program.release_year(),"reason":reason,"trackCount":program.musiclist.len(),
        "matchedTracks":tracks,"matchedAssets":assets,
        "tracks":program.musiclist.iter().map(|row|json!({
            "title":crate::infra::text::comparison_text(&row.songname),"artist":row.artist,
            "durationMs":row.duration.parse::<f64>().ok().map(|s|s*1000.0),
            "track":row.track.parse::<u32>().ok(),"year":date_year(&row.release_date),
        })).collect::<Vec<_>>()});
    if !genres.is_empty() && genres.len() <= 12 { evidence["catalogGenres"] = json!(genres); }
    evidence
}

pub(super) fn retain_catalog<T>(response: CatalogResponse<T>, cache: &CacheState, url: &str) -> Result<(T, Value), String> {
    let sha256=format!("{:x}",Sha256::digest(response.body.as_bytes()));
    let key=crate::commands::auto_tag::field_sources::source_cache_identity(url,&sha256);
    cache.set_release_detail("album-program-context-v1",&key,&json!({
        "url":url,"body":response.body,"sha256":sha256,"encoding":"utf-8",
        "httpStatus":response.status,"responseUrl":response.response_url
    })).map_err(|_| "source_receipt_unavailable")?;
    Ok((response.data?,json!({"cacheScope":"album-program-context-v1","cacheKey":key,"sha256":sha256,"url":url})))
}

async fn single_context(
    folder: &Path,
    local: &LocalTrack,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<Value, String> {
    if !distributor_file(local) {
        return Ok(Value::Null);
    }
    let source = local
        .track
        .source
        .as_ref()
        .ok_or("missing_context_source")?;
    let Some((bytes, _)) = album_assets::mp3_asset(&source.path)
        .or_else(|| album_assets::exact_128_mp3_asset(&source.path))
    else {
        return Ok(Value::Null);
    };
    let artist=source_artist(&local.track).ok_or("missing_or_conflicting_context_artist")?;
    let track = ContextTrack {
        title: local
            .track
            .title
            .as_deref()
            .ok_or("missing_context_title")?,
        artist: &artist,
        seconds: local.track.length.ok_or("missing_context_duration")?,
        year: local.year.as_deref(),
        mp3_bytes: Some(bytes),
    };
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    // The full recording credit narrows common titles without accepting a
    // truncated first page as a complete inventory.
    let query = format!("{artist} {}", local.album);
    let endpoint=reqwest::Url::parse(KUWO).expect("constant distributor endpoint");
    let mut search_url=endpoint.clone();search_url.query_pairs_mut().extend_pairs(search_program_query(&query,"100"));
    let (listings,search_receipt)=retain_catalog(search_programs_at(&http,&endpoint,&query,"100").await?,services.cache,search_url.as_str())?;
    let mut contexts = Vec::new();
    for listing in listings.into_iter().filter(|row| {
        row["name"]
            .as_str()
            .is_some_and(|name| recording_key(name) == recording_key(&local.album))
            && row["artist"]
                .as_str()
                .is_some_and(|artist| recording_credits(artist, track.artist))
    }) {
        if cancelled.load(Ordering::Acquire) {
            return Ok(Value::Null);
        }
        let id = listing["albumid"]
            .as_str()
            .ok_or("missing_context_program_id")?;
        let mut detail_url=endpoint.clone();detail_url.query_pairs_mut().extend_pairs(program_detail_query(id));
        let (program,program_receipt)=retain_catalog(get_catalog_program_at(&http,&endpoint,id).await?,services.cache,detail_url.as_str())?;
        if !bind_single_program(&program, &local.album, &track) {
            continue;
        }
        let art = cover_url(&program.hts_img).ok_or("untrusted_distributor_artwork")?;
        let artwork=fetch(&http,art.clone(),&[]).await?;
        if linked_single::same_artwork(folder,&artwork).is_none() { continue; }
        let art_sha256=format!("{:x}",Sha256::digest(&artwork));
        let art_key=crate::commands::auto_tag::field_sources::source_cache_identity(art.as_str(),&art_sha256);
        services.cache.set_release_detail("album-program-context-v1",&art_key,&json!({
            "url":art.as_str(),"sha256":art_sha256,"bytesBase64":base64::engine::general_purpose::STANDARD.encode(&artwork)
        })).map_err(|_| "artwork_receipt_unavailable")?;
        let mut evidence = context(&program, 1, 1,
            "compatible_recording_program_context_only_not_original_pressing");
        let row = program.musiclist.iter().find(|row|
            program_version_title(&local.album, track.title, &row.songname)
                && recording_credits(track.artist, &row.artist)
                && row.duration.parse::<u64>().ok() == Some(track.seconds.floor() as u64)
                && row.release_date == program.issued
                && format_size_matches(&row.format_info, "mp3", bytes))
            .ok_or("missing_bound_context_row")?;
        evidence["localBindings"] = json!([{"track":0,"inputSha256":source.content_sha256(),
            "sourceRowId":row.musicrid,"title":crate::infra::text::comparison_text(&row.songname),
            "date":row.release_date,"proof":"ordered_credits_duration_mpeg_asset_and_artwork",
            "mpegBytes":bytes,"seconds":track.seconds,"artist":artist}]);
        evidence["sourceReceipts"]=json!({"search":search_receipt,"program":program_receipt,
            "artwork":{"cacheScope":"album-program-context-v1","cacheKey":art_key,"sha256":art_sha256,"url":art.as_str()}});
        let proof = json!({"sourceReceipts":evidence["sourceReceipts"],
            "sourceRow":{"sourceRowId":row.musicrid,"date":row.release_date,"title":row.songname,
                "artist":row.artist,"seconds":row.duration,"formatInfo":row.format_info}});
        crate::commands::auto_tag::album_first::bind_year_context(
            &mut evidence["localBindings"][0], source, &program.release_year().unwrap(),
            crate::commands::auto_tag::album_first::OrdinaryYearKind::DistributorAsset,
            json!({"provider":"kuwo","releaseId":program.albumid,"sourceRowId":row.musicrid,
                "date":row.release_date,"proof":"ordered_credits_duration_mpeg_asset_and_artwork"}), proof, services.cache);
        contexts.push(evidence);
        if contexts.len() > 3 {
            return Err("excessive_recording_context_alternatives".into());
        }
    }
    // This is a bounded search, not proof that all releases were inspected.
    Ok(json!({"programs":contexts,"searchScope":"bounded_not_exhaustive"}))
}

pub(in super::super::super) async fn gather(
    folder: &Path,
    tracks: &[LocalTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<Value, String> {
    let Some(first) = tracks.first() else { return Ok(Value::Null); };
    if !(tracks.len()==1||(4..=MAX_TRACKS).contains(&tracks.len()))
        || services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
        || !tracks.iter().any(|local| local.fields.iter().any(|field| matches!(field, Field::Year | Field::Genre)))
        || tracks.iter().any(|local| !exact_album_identity(&local.album, &first.album)
            || !exact_artist_identity(&local.album_artist, &first.album_artist)
            || local.musicbrainz_release_id.is_some() || local.discogs_release_id.is_some())
    {
        return Ok(Value::Null);
    }
    if tracks.len()==1{return single_context(folder,first,services,cancelled).await;}
    let Some(note) = local_description(folder) else { return Ok(Value::Null); };
    let artists=tracks.iter().map(|local|source_artist(&local.track)).collect::<Option<Vec<_>>>()
        .ok_or("missing_or_conflicting_context_artist")?;
    let input: Option<Vec<_>> = tracks.iter().zip(&artists).map(|(local,artist)| {
        let source = local.track.source.as_ref()?;
        let mp3 = source.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"));
        Some(ContextTrack {
            title: local.track.title.as_deref()?,
            artist,
            seconds: local.track.length?,
            year: local.year.as_deref(),
            mp3_bytes: if mp3 && distributor_file(local) { Some(source.path.metadata().ok()?.len()) } else { None },
        })
    }).collect();
    let Some(input) = input else { return Ok(Value::Null); };
    if input.iter().filter(|track| track.mp3_bytes.is_some()).count() < 4 {
        return Ok(Value::Null);
    }
    // A capped first page must never stand in for a complete search. This
    // context route requests the existing bounded 100-row complete inventory.
    let (programs, receipts) = same_cover_programs_receipted(folder, first, "100", true, Some(services.cache)).await?;
    let [program] = programs.as_slice() else { return Err("ambiguous_album_context_program".into()); };
    let synopsis = description(&program.info.replace(r"\r\n", "\n"));
    if synopsis.chars().count() < 80 || !note.contains(&synopsis) {
        return Err("album_context_synopsis_unbound".into());
    }
    let binding = bind_program(program, &input).ok_or("album_context_roster_unbound")?;
    if cancelled.load(Ordering::Acquire) { return Ok(Value::Null); }
    // No Observation is emitted. A compatible cohort can inform a library
    // year estimate, but cannot prove the source of every codec or a pressing.
    Ok(bound_program_context(program, tracks, &input, &binding, &note, receipts.get(&program.albumid).cloned().unwrap_or(Value::Null), services.cache))
}

fn bound_program_context(program: &Program, tracks: &[LocalTrack], input: &[ContextTrack<'_>], binding: &BoundProgram,
    synopsis: &str, source_receipts: Value, cache: &CacheState) -> Value {
    let mut evidence = context(program, input.len(), binding.assets,
        "compatible_program_context_only_not_original_pressing");
    let proof = json!({"sourceReceipts":source_receipts,"localSynopsis":synopsis,"localSynopsisSha256":format!("{:x}",Sha256::digest(synopsis.as_bytes())),"catalogueProgram":{"releaseId":program.albumid,"date":program.issued,
        "title":program.name,"artist":program.artist,
        "rows":program.musiclist.iter().map(|row| json!({"sourceRowId":row.musicrid,"date":row.release_date,
            "title":row.songname,"artist":row.artist,"seconds":row.duration,"formatInfo":row.format_info})).collect::<Vec<_>>()},
        "cohort":{"members":binding.rows.len(),"mpegWitnesses":binding.assets,
            "rows":binding.rows,"mpegBytes":input.iter().map(|track|track.mp3_bytes).collect::<Vec<_>>()},
        "binding":"unique_roster_with_matching_native_artwork_and_synopsis"});
    let bindings = tracks.iter().zip(&binding.rows).enumerate().filter_map(|(index,(local,&row_index))| {
        let source = local.track.source.as_ref()?;
        let row = &program.musiclist[row_index];
        let mut bound = json!({"track":index,"sourceRowId":row.musicrid,"title":crate::infra::text::comparison_text(&row.songname),
            "date":row.release_date,"proof":"compatible_cohort_roster_not_single_file_asset"});
        crate::commands::auto_tag::album_first::bind_year_context(&mut bound, source, &program.release_year().unwrap(),
            crate::commands::auto_tag::album_first::OrdinaryYearKind::DistributorCohort,
            json!({"provider":"kuwo","releaseId":program.albumid,"sourceRowId":row.musicrid,"date":row.release_date,
                "proof":"compatible_cohort_roster_not_single_file_asset"}), proof.clone(), cache);
        Some(bound)
    }).collect::<Vec<_>>();
    evidence["localBindings"] = json!(bindings);
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_program_catalog_genres_retain_publisher_labels_without_guessing_track_style() {
        for (body, id, expected) in [
            (include_str!("../../../test/fixtures/tauri/album-context/telephone-program.raw"), "4425002", json!(["舞曲流行Dance Pop"])),
            (include_str!("../../../test/fixtures/tauri/album-context/karaoke-program.raw"), "2167025", json!(["嘻哈Hip Hop", "流行Pop"])),
        ] {
            let program = parse_program(distributor_json(body).unwrap(), id).unwrap();
            let evidence = context(&program, 1, 1, "compatible_recording_program_context_only_not_original_pressing");
            assert_eq!(evidence["catalogGenres"], expected,
                "already acquired programme classifications must reach judgment without substituting the arrangement role for style");
            assert!(evidence.get("genre").is_none(), "programme labels never become a factual track genre");
        }
        let program = parse_program(distributor_json(include_str!("../../../test/fixtures/tauri/album-context/xo-program.raw")).unwrap(), "3889042").unwrap();
        assert!(context(&program, 1, 1, "compatible_recording_program_context_only_not_original_pressing").get("catalogGenres").is_none(),
            "a programme without a classification must not inherit the original song's genre");
    }

    #[test]
    fn programme_receipts_keep_equal_bytes_from_distinct_source_urls_separate() {
        let root=crate::commands::auto_tag::tests::temp_root();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let urls=["https://img1.kuwo.cn/star/albumcover/240/example.jpg","https://img2.kuwo.cn/star/albumcover/240/example.jpg"];
        let first=retain_program_artwork(b"same image",200,urls[0],b"local",&cache).unwrap();
        let second=retain_program_artwork(b"same image",200,urls[1],b"local",&cache).unwrap();
        assert_eq!(first["artwork"]["sha256"],second["artwork"]["sha256"]);
        assert_ne!(first["artwork"]["cacheKey"],second["artwork"]["cacheKey"],"same-image mirrors must not overwrite the earlier request URL's lineage");
        for (pointer,url) in [(&first["artwork"],urls[0]),(&second["artwork"],urls[1])] {
            assert_eq!(cache.release_detail("album-program-context-v1",pointer["cacheKey"].as_str().unwrap()).unwrap()["url"],url);
        }
        let response=||CatalogResponse {data:Ok(json!({"catalog":"metadata"})),body:"identical catalogue bytes".into(),status:200,response_url:"https://search.kuwo.cn/r.s".into()};
        let (_,left)=retain_catalog(response(),&cache,"https://search.kuwo.cn/r.s?query=one").unwrap();
        let (_,right)=retain_catalog(response(),&cache,"https://search.kuwo.cn/r.s?query=two").unwrap();
        assert_eq!(left["sha256"],right["sha256"]);assert_ne!(left["cacheKey"],right["cacheKey"],"catalogue request URLs need the same protection");
    }

    #[test]
    fn optional_programme_genres_omit_unsafe_or_excessive_labels_without_losing_year_context() {
        let base=distributor_json(include_str!("../../../test/fixtures/tauri/album-context/telephone-program.raw")).unwrap();
        let render=|tags:Value| {
            let mut raw=base.clone();raw["tag"]=tags;
            let program=parse_program(raw,"4425002").unwrap();
            context(&program,1,1,"compatible_recording_program_context_only_not_original_pressing")
        };
        for tags in [json!([{"type":"Category","cat2":"Instrumental"}]),json!({"not":"an array"}),
            json!([{"type":"Genre","cat2":"/private/local"}]),json!([{"type":"Genre","cat2":"<script>"}]),
            json!((0..25).map(|_|json!({"type":"Genre","cat2":"Leftfield"})).collect::<Vec<_>>()),
            json!((0..13).map(|i|json!({"type":"Genre","cat2":format!("Style {i:02}")})).collect::<Vec<_>>())] {
            let evidence=render(tags);assert_eq!(evidence["year"],"2013");
            assert!(evidence.get("catalogGenres").is_none(),"optional catalogue metadata must not broaden the trusted class list or destroy dated context");
        }
        assert_eq!(render(json!([{"type":"Genre","cat2":"  Electroacoustic  "},{"type":"Genre","cat2":"Electroacoustic"}]))["catalogGenres"],json!(["Electroacoustic"]),
            "normalization preserves unfamiliar labels rather than mapping all programmes to a favored genre");
    }

    #[test]
    fn ordinary_year_equal_artwork_bytes_preserve_remote_http_and_local_receipts() {
        let root=crate::commands::auto_tag::tests::temp_root();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let pointers=retain_program_artwork(b"identical artwork",203,"https://img.kuwo.cn/cover.jpg",b"identical artwork",&cache).unwrap();
        let remote=&pointers["artwork"];let local=&pointers["localArtwork"];
        assert_ne!(remote["cacheScope"],local["cacheScope"],"equal remote/local bytes must not overwrite the HTTP receipt with a local-only object");
        let remote=cache.release_detail(remote["cacheScope"].as_str().unwrap(),remote["cacheKey"].as_str().unwrap()).unwrap();
        let local=cache.release_detail(local["cacheScope"].as_str().unwrap(),local["cacheKey"].as_str().unwrap()).unwrap();
        assert_eq!(remote["httpStatus"],203);assert_eq!(remote["url"],"https://img.kuwo.cn/cover.jpg");
        assert!(local.get("url").is_none());assert_eq!(remote["bytesBase64"],local["bytesBase64"]);
    }

    #[test]
    fn ordinary_year_cohort_keeps_each_validated_row_and_unsized_member_identity() {
        let raw=include_str!("../../../test/fixtures/tauri/album-context/compatible-compilation.json");
        let program=parse_program(serde_json::from_str(raw).unwrap(),"2583264").unwrap();
        let rows=[("Cater 2 U",246.506,None),("Flaws and All",250.723,Some(4013185)),
            ("Halo",261.669,Some(4188296)),("Hello",256.575,Some(4106795)),("Satellites",188.133,None),
            ("Still In Love (Kissing You)",276.088,Some(4419018)),("T-Shirt",280.346,Some(4487125)),
            ("That’s Why You’re Beautiful",221.466,None),("Until The End Of Time",225.411,Some(3608171))];
        let input=rows.iter().map(|(title,seconds,mp3_bytes)| ContextTrack {
            title,artist:"Beyoncé",seconds:*seconds,year:None,mp3_bytes:*mp3_bytes,
        }).collect::<Vec<_>>();
        let binding=bind_program(&program,&input).unwrap();
        let root=crate::commands::auto_tag::tests::temp_root();
        let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let tracks=rows.iter().enumerate().map(|(index,(title,seconds,_))| {
            let path=root.join(format!("{index}.bin"));std::fs::write(&path,title).unwrap();
            LocalTrack {file_name:format!("{index}.bin"),fields:vec![Field::Year],binding:"fixture".into(),
                album:program.name.clone(),album_artist:program.artist.clone(),year:None,
                musicbrainz_release_id:None,discogs_release_id:None,
                track:TrackCandidate {title:Some((*title).into()),artist:Some("Beyoncé".into()),length:Some(*seconds),
                    source:Some(crate::commands::auto_tag::RecordingSource::capture(&path).unwrap()),..Default::default()}}
        }).collect::<Vec<_>>();
        let context=bound_program_context(&program,&tracks,&input,&binding,"native normalized local synopsis",
            json!({"fixture":"producer proof"}),&cache);
        assert_eq!(context["localBindings"].as_array().unwrap().len(),9);
        for(index,row)in context["localBindings"].as_array().unwrap().iter().enumerate() {
            assert_eq!(row["inputSource"],json!(tracks[index].track.source));
            let key=row["nativeYearReceipt"]["cacheKey"].as_str().unwrap();
            let receipt=cache.release_detail("ordinary-year-context-v1",key).unwrap();
            assert_eq!(receipt["source"]["sourceRowId"],program.musiclist[binding.rows[index]].musicrid);
            assert_eq!(receipt["year"],"2009");assert_eq!(receipt["interpretation"],"program");
            assert_eq!(receipt["proof"]["cohort"]["members"],9);assert_eq!(receipt["proof"]["cohort"]["mpegWitnesses"],6);
            if input[index].mp3_bytes.is_none() {
                assert!(receipt["proof"]["cohort"]["mpegBytes"][index].is_null());
                assert_eq!(receipt["source"]["proof"],"compatible_cohort_roster_not_single_file_asset",
                    "a FLAC roster member receives programme context, never the MPEG witnesses' asset identity");
            }
        }
    }

    #[test]
    fn ordinary_year_catalog_receipt_keeps_received_bytes_status_and_response_url() {
        let root=crate::commands::auto_tag::tests::temp_root();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let body="{ 'catalog': 'original bytes' }";
        let (data,pointer)=retain_catalog(CatalogResponse {data:Ok(json!({"parsed":"data"})),body:body.into(),
            status:203,response_url:"https://search.kuwo.cn/r.s?received=1".into()},&cache,"https://search.kuwo.cn/r.s?requested=1").unwrap();
        assert_eq!(data["parsed"],"data");
        let receipt=cache.release_detail("album-program-context-v1",pointer["cacheKey"].as_str().unwrap()).unwrap();
        assert_eq!(receipt["body"],body);assert_eq!(receipt["httpStatus"],203);
        assert_eq!(receipt["responseUrl"],"https://search.kuwo.cn/r.s?received=1");
        assert_eq!(receipt["sha256"],format!("{:x}",Sha256::digest(body.as_bytes())));
        assert!(retain_catalog(CatalogResponse::<Value> {data:Err("invalid_catalog".into()),body:"malformed".into(),
            status:200,response_url:"https://search.kuwo.cn/r.s".into()},&cache,"https://search.kuwo.cn/r.s").is_err(),
            "retaining failed bytes must never turn an invalid source into an accepted program");
    }

    #[test]
    fn individual_program_asset_does_not_require_or_prove_a_whole_album_roster() {
        let program = parse_program(distributor_json(include_str!(
            "../../../test/fixtures/tauri/album-context/soundtracks-program.json")).unwrap(), "3991664").unwrap();
        let track = ContextTrack {title:"Independent Woman", artist:"Beyoncé",
            seconds:224.261, year:None, mp3_bytes:Some(8_971_493)};
        assert!(bind_single_program(&program, "The Soundtracks Collection", &track),
            "the primary programme row binds one sized recording even when the complete local compilation is unbound");
        assert!(!bind_single_program(&program, "The Soundtracks Collection", &ContextTrack {
            seconds:225.0, ..track
        }));
        assert!(!bind_single_program(&program, "The Soundtracks Collection", &ContextTrack {
            mp3_bytes:Some(8_000_000), ..track
        }));
        assert!(!bind_single_program(&program, "The Soundtracks Collection", &ContextTrack {
            title:"Everything I Do", artist:"Beyoncé&Bilal", seconds:262.374,
            mp3_bytes:Some((10.01 * 1_048_576.0) as u64), ..track
        }), "a matching asset size cannot excuse the source row's missing guest credit");
        assert!(bind_program(&program, &[track]).is_none(),
            "one source-bound asset does not relax the complete-cohort witness requirement");
    }

    #[test]
    fn single_program_source_keeps_structured_guests_and_blocks_contradictory_credits(){
        let mut track=TrackCandidate{artist:Some("Beyoncé".into()),artists:vec!["Beyoncé".into(),"Guest".into()],..Default::default()};
        assert_eq!(source_artist(&track).as_deref(),Some("Beyoncé&Guest"),"the actual single-program acquisition must not drop a captured guest before binding provider rows");
        track.artist=Some("Other".into());assert!(source_artist(&track).is_none());
    }

    #[test]
    fn recording_search_credit_decodes_the_actual_catalog_ampersand() {
        assert!(recording_credits(r"Lady&nbsp;Gaga\\u0026Beyoncé","Lady Gaga&Beyoncé"),
            "the search listing uses literal escaped ampersands while release rows use decoded credits");
        assert!(!recording_credits(r"Beyoncé\\u0026Lady&nbsp;Gaga","Lady Gaga&Beyoncé"));
    }

    #[test]
    fn recording_program_context_accepts_sized_sparse_and_named_single_programs() {
        let cases=[
            (include_str!("../../../test/fixtures/tauri/album-context/telephone-program.json"),"4425002",
                "Telephone (Official Instrumental with Background Vocals)","Telephone(Official Instrumental with Background Vocals)","Lady Gaga&Beyoncé",220.238,8_810_578),
            (include_str!("../../../test/fixtures/tauri/album-context/karaoke-program.json"),"2167025",
                "The Beyoncé Karaoke Songbook","Yes","Beyoncé",263.746,4_220_968),
            (include_str!("../../../test/fixtures/tauri/album-context/partii-program.json"),"3991508",
                "Part II (On The Run) [Solo Version] - Single","Part II (On The Run)","Beyoncé",300.806,4_814_052),
            (include_str!("../../../test/fixtures/tauri/album-context/cella-program.json"),"3889042",
                "XO (Cella Remix)","XO","Cella&Beyoncé",200.046,8_004_962),
        ];
        for(raw,id,album,title,artist,seconds,bytes)in cases {
            let program=parse_program(serde_json::from_str(raw).unwrap(),id).unwrap();
            let track=ContextTrack{title,artist,seconds,year:None,mp3_bytes:Some(bytes)};
            assert!(bind_single_program(&program,album,&track),
                "one independently sized recording may supply estimate-only program context, including a sparse program and a version explicitly named by the full album caption: {album}");
        }
    }

    #[test]
    fn recording_program_context_keeps_versions_credits_years_and_asset_sizes_bound() {
        let raw:Value=serde_json::from_str(include_str!("../../../test/fixtures/tauri/album-context/telephone-program.json")).unwrap();
        let program=parse_program(raw.clone(),"4425002").unwrap();
        let track=ContextTrack{title:"Telephone(Official Instrumental with Background Vocals)",artist:"Lady Gaga&Beyoncé",
            seconds:220.238,year:None,mp3_bytes:Some(8_810_578)};
        for title in ["Telephone (Full Vocal)","Telephone (Piano Cover)","Telephone (Instrumental)"]{
            assert!(!bind_single_program(&program,"Telephone (Official Instrumental with Background Vocals)",&ContextTrack{title,..track}));
        }
        assert!(!bind_single_program(&program,"Telephone (Live)",&track));
        assert!(!bind_single_program(&program,"Telephone (Official Instrumental with Background Vocals)",&ContextTrack{artist:"Beyoncé&Lady Gaga",..track}));
        assert!(!bind_single_program(&program,"Telephone (Official Instrumental with Background Vocals)",&ContextTrack{seconds:221.0,..track}));
        assert!(!bind_single_program(&program,"Telephone (Official Instrumental with Background Vocals)",&ContextTrack{year:Some("2009"),..track}));
        assert!(!bind_single_program(&program,"Telephone (Official Instrumental with Background Vocals)",&ContextTrack{mp3_bytes:Some(8_000_000),..track}));
        let mut duplicate=raw.clone();duplicate["songnum"]=json!("2");
        let mut row=duplicate["musiclist"][0].clone();row["musicrid"]=json!("999");duplicate["musiclist"].as_array_mut().unwrap().push(row);
        assert!(!bind_single_program(&parse_program(duplicate,"4425002").unwrap(),"Telephone (Official Instrumental with Background Vocals)",&track));
        assert!(!program_version_title("夜曲 (Live)","夜曲","夜曲 (Studio)"));
        assert_ne!(recording_key("バラ"),recording_key("ハラ"));
    }

    #[test]
    fn real_mixed_codec_roster_retains_typographic_apostrophes_as_the_same_title() {
        let program=parse_program(serde_json::from_str(include_str!("../../../test/fixtures/tauri/album-context/compatible-compilation.json")).unwrap(),"2583264").unwrap();
        let rows=[("Cater 2 U",246.506,None),("Flaws and All",250.723,Some(4013185)),
            ("Halo",261.669,Some(4188296)),("Hello",256.575,Some(4106795)),("Satellites",188.133,None),
            ("Still In Love (Kissing You)",276.088,Some(4419018)),("T-Shirt",280.346,Some(4487125)),
            ("That’s Why You’re Beautiful",221.466,None),("Until The End Of Time",225.411,Some(3608171))];
        let local:Vec<_>=rows.iter().map(|(title,seconds,mp3_bytes)|ContextTrack {
            title,artist:"Beyoncé",seconds:*seconds,year:None,mp3_bytes:*mp3_bytes,
        }).collect();
        assert_eq!(bind_program(&program,&local).map(|binding| (binding.assets,binding.rows.len())),Some((6,9)),
            "context must preserve all nine compatible recordings, with six format-and-provider-rounded-size MP3 witnesses; typography is not a different recording");
    }

    #[test]
    fn compatible_compilation_context_requires_a_unique_roster_and_multiple_sized_assets() {
        let raw = json!({"albumid":"21","name":"Collection","artist":"Solo","pub":"2009-06-01",
            "hts_img":"","songnum":"5","musiclist":(1..=5).map(|i|json!({
                "albumId":21,"musicrid":format!("{i}"),"songname":format!("Song {i}"),
                "artist":"Solo","duration":"200","track":format!("{i}"),
                "releasedate":"2009-06-01","MINFO":"format:mp3,size:1Mb"})).collect::<Vec<_>>()});
        let program=parse_program(raw,"21").unwrap();
        let mut tracks:Vec<_>=["Song 1","Song 2","Song 3","Song 4","Song 5"].iter().enumerate().map(|(i,title)|ContextTrack {
            title,artist:"Solo",seconds:200.5,year:None,mp3_bytes:(i<4).then_some(1_048_576),
        }).collect();
        assert_eq!(bind_program(&program,&tracks).map(|binding| (binding.assets,binding.rows.len())),Some((4,5)),
            "a compatible mixed-codec subset may inform an estimate after four format-and-provider-rounded-size MP3 witnesses; other rows are not exact asset proofs");
        tracks[0].title="Song 1 (Dub)";assert_eq!(bind_program(&program,&tracks),None);
        tracks[0].title="Song 1";tracks[0].artist="Other";assert_eq!(bind_program(&program,&tracks),None);
        tracks[0].artist="Solo";tracks[0].seconds=202.0;assert_eq!(bind_program(&program,&tracks),None);
        tracks[0].seconds=200.5;tracks[0].year=Some("2010");assert_eq!(bind_program(&program,&tracks),None);
        tracks[0].year=None;tracks[0].mp3_bytes=Some(1);assert_eq!(bind_program(&program,&tracks),None);
        tracks[0].mp3_bytes=None;assert_eq!(bind_program(&program,&tracks),None);
        tracks[0].mp3_bytes=Some(1_048_576);tracks[4].title="Song 1";assert_eq!(bind_program(&program,&tracks),None);
    }
}
