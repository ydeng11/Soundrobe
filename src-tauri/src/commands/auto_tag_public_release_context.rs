//! Reviewed public references supply context for model estimates, never tag values.
use super::*;
use crate::infra::hash::Sha256;

const SONY: &str = "https://www.sonymusic.co.jp/artist/Beyonce/info/370535";
const CNN: &str = "https://cnnpressroom.blogs.cnn.com/2011/05/05/beyonces-god-bless-the-usa-premiered-on-piers-morgan-tonight/";
const PROGRAM: &str = "118162";
const TITLE: &str = "God Bless The USA";
const ARTIST: &str = "Beyoncé";

fn key(value: &str) -> String {
    crate::infra::text::comparison_text(value).to_lowercase().chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>()
        .split_whitespace().collect::<Vec<_>>().join(" ")
}

fn eligible(track: &TrackCandidate) -> bool {
    track.title.as_deref().is_some_and(|s| key(s) == key(TITLE))
        && track.length.is_some_and(|s| s.is_finite() && s > 0.0 && s <= 7200.0)
        && super::licensed_context::local_credit(track).is_some_and(|names|
            names.len() == 1 && exact_artist_identity(&names[0], ARTIST))
}

fn capture(pattern: &str, body: &str) -> Option<String> {
    Some(Regex::new(pattern).ok()?.captures(body)?.get(1)?.as_str().to_owned())
}

fn text(body: &str) -> String {
    let active = Regex::new(r"(?is)<script\b[^>]*>.*?</script>|<style\b[^>]*>.*?</style>").unwrap();
    let inactive = active.replace_all(body, " ");
    let tags = Regex::new(r"<[^>]*>").unwrap().replace_all(&inactive, " ").into_owned();
    crate::infra::text::comparison_text(&tags).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn primary(url: &str, body: &str) -> Option<Value> {
    let (authority, caption, published, statement, artist) = match url {
        SONY => ("Sony Music", capture(r#"(?s)<h1\b[^>]*class="p-infoHeader__title"[^>]*>(.*?)</h1>"#, body)?,
            capture(r#"<span\b[^>]*class="p-infoHeader__date"[^>]*>([^<]+)</span>"#, body)?.replace('.', "-"),
            capture(r#"(?s)<div\b[^>]*class="p-infoContent"[^>]*>(.*?)</div>"#, body)?, "ビヨンセ"),
        CNN => {
            let article = capture(r#"(?s)<div\b[^>]*\bid="singleBody"[^>]*>(.*)"#, body)?;
            let body = article.as_str();
            let raw = capture(r#"<div\b[^>]*class="tdate"[^>]*>([^<]+)</div>"#, body)?;
            let date = Regex::new(r"(\d)(?:st|nd|rd|th),").unwrap().replace(&raw, "$1,");
            let format = time::format_description::parse_borrowed::<2>("[month repr:long] [day padding:none], [year]").ok()?;
            let date = time::Date::parse(&date, &format).ok()?;
            ("CNN Press Room", capture(r"(?s)<h3\b[^>]*>(.*?)</h3>", body)?, date.to_string(),
                capture(r"(?s)</h3>\s*<p\b[^>]*>(.*?)</p>", body)?, "Beyonce")
        }
        _ => return None,
    };
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    let date = time::Date::parse(&published, &format).ok()?;
    if !(1900..=time::OffsetDateTime::now_utc().year()).contains(&date.year()) { return None; }
    let caption = text(&caption);
    let statement = text(&statement);
    if !format!(" {} ", key(&caption)).contains(&format!(" {} ", key(TITLE)))
        || (!caption.contains(artist) && !statement.contains(artist)) { return None; }
    // Only bounded public article text reaches the model. A caption/date is
    // an announcement context, never proof of the local cut or a native year.
    let end = statement.char_indices().map(|(i, _)| i).take_while(|i| *i <= 400).last().unwrap_or(0);
    let statement = if statement.len() > 400 { &statement[..end] } else { &statement };
    let safe = super::super::album_first::safe_text;
    Some(json!({"authority":authority,"url":url,"caption":safe(Some(&caption))?,
        "published":published,"text":safe(Some(statement))?}))
}

fn alternative(body: &str, seconds: f64) -> Option<Value> {
    let value = super::distributor_year::distributor_json(body)?;
    if value["albumid"] != PROGRAM || !exact_artist_identity(value["artist"].as_str()?, ARTIST)
        || key(value["name"].as_str()?) != key(TITLE) { return None; }
    let rows = value["musiclist"].as_array()?;
    let [row] = rows.as_slice() else { return None; };
    let duration = row["duration"].as_str()?.parse::<f64>().ok()?;
    if key(row["songname"].as_str()?) != key(TITLE)
        || !exact_artist_identity(row["artist"].as_str()?, ARTIST)
        || !duration.is_finite() || !seconds.is_finite() || (duration - seconds).abs() > 1.5 { return None; }
    let date = value["pub"].as_str()?;
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    let parsed = time::Date::parse(date, &format).ok()?;
    if !(1900..=time::OffsetDateTime::now_utc().year()).contains(&parsed.year()) { return None; }
    Some(json!({"provider":"kuwo","sourceId":PROGRAM,"album":crate::infra::text::comparison_text(value["name"].as_str()?),
        "title":TITLE,"performer":ARTIST,"seconds":duration,"date":date,"scope":"related_program_date_unbound_cut"}))
}

pub(in super::super) async fn gather(request: &LookupRequest, missing: &BTreeSet<usize>, cancelled: &AtomicBool, cache: &crate::state::sqlite::CacheState) -> Value {
    let mut contexts = Vec::new();
    let mut attempts = Vec::new();
    let Ok(http) = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Soundrobe/", env!("CARGO_PKG_VERSION"), " public metadata research")).build()
        else { return json!({"contexts":[],"status":"client_unavailable"}); };
    for &index in missing.iter().take(3) {
        let Some(track) = request.tracks.get(index).filter(|t| eligible(t)) else { continue; };
        let Some(input) = track.source.as_ref() else { continue; };
        if crate::commands::auto_tag::RecordingSource::capture(&input.path).ok().as_ref() != Some(input) {
            attempts.push(json!({"track":index,"status":"source_changed"})); continue;
        }
        let mut sources = Vec::new();
        let mut alternatives = Vec::new();
        let mut receipts = Vec::new();
        for url in [SONY, CNN] {
            if cancelled.load(Ordering::Acquire) { break; }
            let fetched = super::distributor_year::fetch(&http, reqwest::Url::parse(url).unwrap(), &[]).await;
            match fetched {
                Ok(bytes) => {
                    let parsed = std::str::from_utf8(&bytes).ok().and_then(|body| primary(url, body));
                    let sha = format!("{:x}", Sha256::digest(&bytes));
                    attempts.push(json!({"track":index,"url":url,"status":if parsed.is_some(){"context"}else{"held"},"sha256":sha}));
                    if let Some(mut source) = parsed {
                        source["sha256"] = json!(sha);
                        receipts.push(json!({"url":url,"bodySha256":sha,"responseBody":std::str::from_utf8(&bytes).ok(),"metadata":source}));
                        sources.push(source);
                    }
                }
                Err(reason) => attempts.push(json!({"track":index,"url":url,"status":"unavailable","reason":reason})),
            }
        }
        if !sources.is_empty() && !cancelled.load(Ordering::Acquire) {
            let mut url = reqwest::Url::parse("https://search.kuwo.cn/r.s").unwrap();
            url.query_pairs_mut().extend_pairs([("stype","albuminfo"),("albumid",PROGRAM),("pn","0"),("rn","50"),("rformat","json"),("encoding","utf8")]);
            match super::distributor_year::fetch(&http, url.clone(), &[]).await {
                Ok(bytes) => {
                    let parsed = std::str::from_utf8(&bytes).ok().and_then(|body| alternative(body, track.length.unwrap()));
                    let sha = format!("{:x}", Sha256::digest(&bytes));
                    attempts.push(json!({"track":index,"url":url.as_str(),"status":if parsed.is_some(){"alternative"}else{"held"},"sha256":sha}));
                    if let Some(mut source) = parsed {
                        source["url"] = json!(url.as_str()); source["sha256"] = json!(sha);
                        receipts.push(json!({"url":url.as_str(),"bodySha256":sha,"responseBody":std::str::from_utf8(&bytes).ok(),"metadata":source}));
                        alternatives.push(source);
                    }
                }
                Err(reason) => attempts.push(json!({"track":index,"url":url.as_str(),"status":"unavailable","reason":reason})),
            }
        }
        if !sources.is_empty() {
            let mut context = json!({"track":index,"title":track.title,"performer":track.artist,
                "seconds":track.length,"sources":sources,"alternatives":alternatives,
                "scope":"commercial_release_context_only_not_original_edition"});
            attach_year_bindings(&mut context, input, &receipts, cache);
            contexts.push(context);
        }
    }
    json!({"contexts":contexts,"attempts":attempts,"scope":"reviewed_references_only_not_web_discovery"})
}

fn attach_year_bindings(context: &mut Value, input: &crate::commands::auto_tag::RecordingSource, receipts: &[Value], cache: &crate::state::sqlite::CacheState) {
    let mut bindings = Vec::new();
    for source in context["sources"].as_array().into_iter().flatten() {
        let mut row = json!({"track":context["track"],"authority":source["authority"],"published":source["published"],"inputSource":input});
        (|| {
            let year = source["published"].as_str()?.get(..4)?;
            let receipt = receipts.iter().find(|receipt| receipt["metadata"] == *source)?;
            let body = receipt["responseBody"].as_str()?;
            let url = source["url"].as_str()?;
            // Reparse actual publisher bytes, not an accepted-looking diagnostic.
            let parsed = primary(url, body)?;
            if parsed["published"] != source["published"] || parsed["authority"] != source["authority"]
                || format!("{:x}",Sha256::digest(body.as_bytes())) != receipt["bodySha256"] { return None; }
            super::super::album_first::bind_year_context(&mut row, input, year,
                super::super::album_first::OrdinaryYearKind::PublicCommercial,
                json!({"authority":source["authority"],"url":source["url"],"published":source["published"]}),
                json!({"reports":receipts,"context":context}), cache);
            Some(())
        })();
        bindings.push(row);
    }
    context["yearBindings"] = json!(bindings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_year_public_report_receipts_bind_actual_bytes_and_derive_the_date() {
        let root=crate::commands::auto_tag::tests::temp_root();let path=root.join("bound.bin");std::fs::write(&path,b"bound source").unwrap();
        let input=crate::commands::auto_tag::RecordingSource::capture(&path).unwrap();
        let cache=crate::state::sqlite::CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        for year in ["2011","2012"] {
            let body=format!(r#"<h1 class="p-infoHeader__title">God Bless The USA | ビヨンセ</h1><span class="p-infoHeader__date">{year}.05.09</span><div class="p-infoContent">ビヨンセ God Bless The USA 米iTunesストア限定で発売。</div>"#);
            let source=primary(SONY,&body).unwrap();
            let receipt=json!({"url":SONY,"responseBody":body,"bodySha256":format!("{:x}",Sha256::digest(body.as_bytes())),"metadata":source});
            let original=json!({"track":0,"sources":[source],"alternatives":[{"date":"2008-01-01","scope":"related_program_date_unbound_cut"}]});
            let mut context=original.clone();attach_year_bindings(&mut context,&input,std::slice::from_ref(&receipt),&cache);
            let row=&context["yearBindings"][0];let key=row["nativeYearReceipt"]["cacheKey"].as_str().unwrap();
            let bound=cache.release_detail("ordinary-year-context-v1",key).unwrap();
            assert_eq!(bound["input"],json!(input));assert_eq!(bound["year"],year);assert_eq!(bound["interpretation"],"commercial-release");
            assert_eq!(bound["source"]["kind"],"public-commercial-report");assert_eq!(bound["proof"]["reports"][0]["responseBody"],body);
            assert_eq!(bound["proof"]["context"]["alternatives"][0]["date"],"2008-01-01");
            for problem in ["missing-body","wrong-body","forged-date","unreviewed-url"] {
                let mut bad=receipt.clone();let mut held=original.clone();
                match problem {
                    "missing-body"=>{bad.as_object_mut().unwrap().remove("responseBody");},
                    "wrong-body"=>bad["responseBody"]=json!("forged accepted-looking text"),
                    "forged-date"=>{held["sources"][0]["published"]=json!("2013-05-09");bad["metadata"]=held["sources"][0].clone();},
                    _=>{held["sources"][0]["url"]=json!("https://unreviewed.example/report");bad["metadata"]=held["sources"][0].clone();},
                }
                attach_year_bindings(&mut held,&input,&[bad],&cache);
                assert_eq!(held["yearBindings"][0]["inputSource"],json!(input));
                assert!(held["yearBindings"][0].get("nativeYearReceipt").is_none(),"{problem} must produce a known same-track hold");
            }
        }
        std::fs::write(&path,b"changed source").unwrap();
        let body=r#"<h1 class="p-infoHeader__title">God Bless The USA | ビヨンセ</h1><span class="p-infoHeader__date">2011.05.09</span><div class="p-infoContent">ビヨンセ God Bless The USA 米iTunesストア限定で発売。</div>"#;
        let source=primary(SONY,body).unwrap();let mut context=json!({"track":0,"sources":[source]});
        attach_year_bindings(&mut context,&input,&[json!({"url":SONY,"responseBody":body,
            "bodySha256":format!("{:x}",Sha256::digest(body.as_bytes())),"metadata":source})],&cache);
        assert!(context["yearBindings"][0].get("nativeYearReceipt").is_none(),"a parsed report cannot bless changed local bytes");
    }

    fn target() -> TrackCandidate {
        TrackCandidate { title: Some("God Bless The USA".into()), artist: Some("Beyoncé".into()),
            filename: Some("Beyoncé-God Bless The USA".into()), length: Some(171.05), ..Default::default() }
    }

    #[test]
    fn reviewed_references_bind_the_complete_credit_and_named_version_not_a_filename_rule() {
        assert!(eligible(&target()), "the reviewed named performance needs public release context even without an exact pressing");
        for (field, value) in [("artist", "Lee Greenwood"), ("title", "God Bless The USA (Remix)"),
            ("filename", "Unknown-God Bless The USA.mp3"), ("filename", "Beyoncé-God Bless The USA (Live).mp3"),
            ("title", "/Users/private/song")] {
            let mut row = target();
            match field { "artist" => row.artist = Some(value.into()), "title" => row.title = Some(value.into()),
                _ => row.filename = Some(value.into()) }
            assert!(!eligible(&row), "different performers, versions or private captions must not acquire the reviewed references");
        }
        let mut row = target(); row.artists = vec!["Beyoncé".into(), "Guest".into()];
        assert!(!eligible(&row), "a captured guest cannot disappear from a solo reference");
    }

    #[test]
    fn primary_documents_supply_their_current_publication_context_without_a_year_constant() {
        for date in ["2011.05.09", "2012.05.09"] {
            let body = format!(r#"<h1 class="p-infoHeader__title">God Bless The USA | ビヨンセ</h1><span class="p-infoHeader__date">{date}</span><div class="p-infoContent">ビヨンセ God Bless The USA 米iTunesストア限定で発売。</div>"#);
            let row = primary(SONY, &body).expect("dated label reporting must reach contextual judgment");
            assert_eq!(row["published"], date.replace('.', "-"));
            assert!(row.get("year").is_none(), "a report is not a native tag recommendation");
            assert!(primary(SONY, &body.replace("God Bless The USA", "Another Song")).is_none());
            assert!(primary(SONY, &body.replace("ビヨンセ", "Other Artist")).is_none());
            assert!(primary(SONY, &body.replace(date, "2011.02.30")).is_none());
        }
        let body = "<div id=\"singleBody\"><div class=\"tdate\">May 5th, 2011</div><h3>Beyonce premieres God Bless the USA</h3><p>The recorded song is available for download on iTunes.</p></div>";
        assert_eq!(primary(CNN, body).unwrap()["published"], "2011-05-05");
        assert!(primary("https://unreviewed.example/report", body).is_none());
        assert!(primary(CNN, &body.replace("available for download on iTunes", "/Users/private/receipt")).is_none());
    }

    #[test]
    fn competing_program_date_remains_a_disclosed_unbound_alternative() {
        let source = json!({"albumid":PROGRAM,"artist":"Beyoncé","name":"God Bless The USA!","pub":"2008-01-01",
            "musiclist":[{"songname":"God Bless The USA","artist":"Beyoncé","duration":"171"}]}).to_string();
        let row = alternative(&source, 171.05).expect("the related program claim must stay visible alongside primary release context");
        assert_eq!(row["date"], "2008-01-01");
        assert_eq!(row["scope"], "related_program_date_unbound_cut");
        assert!(row.get("value").is_none());
        assert!(alternative(&source.replace("Beyoncé", "Other"), 171.05).is_none());
        assert!(alternative(&source, 200.0).is_none());
        assert!(alternative(&source.replace("2008-01-01", "2007-01-01"), 171.05).is_some(), "read the source date rather than fixing an alternative year");
    }

    #[test]
    fn cnn_article_context_ignores_navigation_headings() {
        let body = r#"<h3 class="cath3">CNN</h3><div id="singleBody"><div class="tdate">May 5th, 2011</div><h3>Beyonce premieres God Bless the USA</h3><p>The recording is available on iTunes.</p></div>"#;
        let row = primary(CNN, body).expect("CNN's navigation heading is not the named primary article");
        assert_eq!(row["caption"], "Beyonce premieres God Bless the USA");
    }
}
